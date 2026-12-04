//! One open repository: sidebar, history list and status bar, fed by the
//! repository service's events.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Context as _;
use ferris_core::{
    Backup, CommitDetail, DiffSpec, FileDiff, FileState, Head, Oid, RefInfo, RefKind, RepoState,
    StashInfo,
};
use ferris_graph::{ColorId, RowLayout};
use ferris_service::{
    Discard, EventReceiver, GitEnv, GitOp, HistorySnapshot, LogOptions, LogScope, RepoService,
    ResetMode, SequencerAction, StashRef,
};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions::{ShowFileStatus, ShowHistory, ToggleCommandLog};
use crate::assets::icon;
use crate::command_log::{CommandLogEvent, CommandLogView, details, details_text};
use crate::commit_form::CommitTarget;
use crate::commit_menu;
use crate::confirm::{ConfirmDialog, ConfirmEvent};
use crate::controls::{checkbox, segment};
use crate::details;
use crate::diff_view::DiffView;
use crate::discarded;
use crate::file_status::{FileStatusEvent, FileStatusView};
use crate::fonts;
use crate::format::{now_secs, relative_date, thousands};
use crate::graph::{self, Station};
use crate::job_progress::{self, job_progress};
use crate::op_banner;
use crate::op_dialog::{DialogKind, OpDialog, OpDialogEvent};
use crate::side_menu;
use crate::sidebar::{self, Swatch};
use crate::sign_in::Asker;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::toolbar::{self, Command, RepoFacts};
use crate::virtual_list::{ListEvent, RowRenderer, VirtualList};

/// History columns, as on the History board.
const AUTHOR_W: f32 = 150.;
const DATE_W: f32 = 120.;
const SHA_W: f32 = 84.;

/// What a repository tab tells the workspace.
pub enum RepoViewEvent {
    /// Backups to keep in "Recently discarded".
    Discarded(Vec<Backup>),
    /// A commit went in with this message, for Recent.
    Committed(String),
    /// A backup was put back; it leaves "Recently discarded".
    Restored(Backup),
}

impl EventEmitter<RepoViewEvent> for RepoView {}

/// The screen a repository tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    FileStatus,
    History,
    Discarded,
}

pub struct RepoView {
    path: PathBuf,
    screen: Screen,
    file_status: Entity<FileStatusView>,
    /// File Status was just shown: select its first file and focus it at the
    /// next render (once status has loaded).
    show_pending: bool,
    status_loaded: bool,
    /// The open confirm dialog, the discard it guards, and whether it still
    /// needs focus (it opens outside a render).
    confirm: Option<(Entity<ConfirmDialog>, Pending, bool, Subscription)>,
    /// The open toolbar dialog (Pull, Push, New branch, Stash), and whether
    /// it still needs focus.
    op_dialog: Option<(Entity<OpDialog>, bool, Subscription)>,
    /// Focus the commit form's Summary when File Status shows.
    focus_commit: bool,
    /// The running fetch, pull or push, and git's latest progress report.
    job: Option<(GitOp, Option<ferris_core::Progress>)>,
    /// The merge, rebase, … in progress, for the operation banner.
    repo_state: RepoState,
    /// The last reset, to offer undoing it.
    last_reset: Option<ferris_service::ResetRecord>,
    /// The commit running now is to be pushed once it's in.
    push_after_commit: bool,
    /// The sidebar's ref list. It takes focus when a row's menu opens, so
    /// the chosen item's action is dispatched from inside this tab.
    sidebar_focus: FocusHandle,
    /// Answers git's sign-in prompts for this tab.
    asker: Asker,
    /// The dev sign-in prompt was shown.
    dev_prompted: bool,
    /// The snapshot build's scripted restore has run.
    dev_restored: bool,
    /// The snapshot build's scripted double-click has run.
    dev_opened: bool,
    /// The snapshot build's scripted toolbar action has run.
    dev_commanded: bool,
    /// The last failed write, shown at the top until dismissed.
    banner: Option<Banner>,
    /// The command log drawer, when open.
    log: Option<(Entity<CommandLogView>, Subscription)>,
    /// Who commits here, read when the tab opens and on refresh.
    identity: Option<(String, String)>,
    /// The last commit's message, for Amend; read when refs change.
    head_message: Option<String>,
    _file_status_events: Subscription,
    name: SharedString,
    service: RepoService,
    /// The History filters.
    opts: LogOptions,
    head: Option<Head>,
    refs: Arc<Vec<RefInfo>>,
    stashes: Arc<Vec<StashInfo>>,
    /// Line ink of each local branch tip that is in the list.
    tip_inks: HashMap<Oid, usize>,
    /// Sidebar folders the user closed.
    closed: HashSet<String>,
    /// The history walk failed (cleared by a reload).
    history_error: Option<String>,
    /// Loading the selected commit's details or diff failed.
    detail_error: Option<String>,
    history: Arc<HistorySnapshot>,
    list: Entity<VirtualList>,
    /// The selected commit, and its details once loaded.
    selected: Option<Oid>,
    /// A second commit ⌘-clicked to compare with the selected one, and how
    /// many files differ once the range diff has loaded.
    compare: Option<Oid>,
    compare_files: Option<usize>,
    detail: Option<Arc<CommitDetail>>,
    files: Entity<VirtualList>,
    /// The selected commit's file diffs, in the same order as `files`.
    diffs: Vec<Arc<FileDiff>>,
    diff: Entity<DiffView>,
    _events: Task<()>,
    /// Asks the service every so often whether a background fetch is due.
    _auto_fetch: Task<()>,
    _selection: Subscription,
    _file_selection: Subscription,
    /// The settings this view last applied, to see what a change touched.
    applied: crate::settings::Settings,
    _settings: Subscription,
}

/// Height of the details and diff area under the list.
const LOWER_HEIGHT: f32 = 340.;

impl RepoView {
    /// Ask for a diff computed with the person's diff settings.
    fn load_diff(&self, spec: DiffSpec, cx: &App) {
        self.service
            .load_diff(spec, crate::settings::get(cx).diff_options());
    }

    /// Open the repository at `path` and start loading refs and history.
    pub fn open(path: &Path, cx: &mut App) -> anyhow::Result<Entity<Self>> {
        let git = crate::settings::get(cx).git_path.clone();
        let mut env = GitEnv::detect_with(git.as_deref()).context("find git")?;
        let (asker, askpass) = Asker::start();
        env.askpass = askpass;
        let (mut service, events) =
            RepoService::open(path, &env).with_context(|| format!("open {}", path.display()))?;
        if let Err(err) = service.start_watching() {
            // The app still works; it just won't notice outside changes.
            tracing::warn!("not watching {}: {err}", path.display());
        }
        service.reload_refs();
        service.reload_history(history_options());
        service.reload_status();
        service.reload_state();

        let path = service.repository().workdir().unwrap_or(path).to_path_buf();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
            .into();
        Ok(cx.new(|cx| {
            let mut asker = asker;
            asker.attach(|v: &mut Self| &mut v.asker, cx);
            let list = cx.new(|cx| {
                VirtualList::new("history", history_rows(Rc::default()), cx).extendable()
            });
            let selection =
                cx.subscribe(
                    &list,
                    |this: &mut Self, _, event: &ListEvent, cx| match event {
                        ListEvent::Selected(row) => this.on_select(*row, cx),
                        ListEvent::Extend(row) => this.compare_with(*row, cx),
                        ListEvent::Activated(_) => {}
                    },
                );
            let files = cx
                .new(|cx| VirtualList::new("changed-files", details::file_rows(Rc::default()), cx));
            let file_selection =
                cx.subscribe(&files, |this: &mut Self, _, event: &ListEvent, cx| {
                    if let ListEvent::Selected(ix) = event {
                        this.show_file(*ix, cx);
                    }
                });
            let read_blob = Arc::new(service.blob_reader());
            let file_status = cx.new(|cx| FileStatusView::new(path.clone(), read_blob.clone(), cx));
            let file_status_events = cx.subscribe(
                &file_status,
                |this: &mut Self, _, event: &FileStatusEvent, cx| match event {
                    FileStatusEvent::Run(op) => this.service.run_op(op.clone()),
                    FileStatusEvent::Commit { options, push } => {
                        this.push_after_commit = *push;
                        this.service.run_op(GitOp::Commit(options.clone()));
                    }
                    FileStatusEvent::Discard(what) => this.ask_discard(what.clone(), cx),
                    FileStatusEvent::LoadDiff(spec) => this.load_diff(spec.clone(), cx),
                },
            );
            let screen = initial_screen();
            let applied = crate::settings::get(cx).clone();
            service.set_auto_fetch(applied.fetch_every());
            let settings = cx.observe_global::<crate::settings::Settings>(|this: &mut Self, cx| {
                this.settings_changed(cx)
            });
            Self {
                screen,
                file_status,
                show_pending: screen == Screen::FileStatus,
                status_loaded: false,
                confirm: None,
                banner: None,
                dev_restored: false,
                dev_opened: false,
                op_dialog: None,
                dev_commanded: false,
                focus_commit: false,
                job: None,
                repo_state: RepoState::Clean,
                last_reset: None,
                push_after_commit: false,
                sidebar_focus: cx.focus_handle(),
                asker,
                dev_prompted: false,
                log: None,
                identity: service.identity(),
                head_message: service.head_message().ok().flatten(),
                _file_status_events: file_status_events,
                diff: cx.new(|cx| DiffView::new(read_blob, cx)),
                path,
                name,
                service,
                opts: history_options(),
                head: None,
                refs: Arc::default(),
                stashes: Arc::default(),
                tip_inks: HashMap::new(),
                closed: HashSet::new(),
                history_error: None,
                detail_error: None,
                history: Arc::default(),
                list,
                selected: None,
                compare: None,
                compare_files: None,
                detail: None,
                files,
                diffs: Vec::new(),
                _events: pump(events, cx),
                _auto_fetch: auto_fetch_ticks(cx),
                _selection: selection,
                _file_selection: file_selection,
                applied,
                _settings: settings,
            }
        }))
    }

    /// Apply changed settings: the fetch interval, and diffs computed again
    /// when the diff options changed.
    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let now = crate::settings::get(cx).clone();
        if now.fetch_every() != self.applied.fetch_every() {
            self.service.set_auto_fetch(now.fetch_every());
        }
        if now.diff_options() != self.applied.diff_options() {
            if let Some(spec) = self.compare_spec() {
                self.load_diff(spec, cx);
            } else if let Some(id) = self.selected {
                self.load_diff(DiffSpec::Commit(id), cx);
            }
            if self.status_loaded {
                self.load_diff(DiffSpec::Staged { path: None }, cx);
                self.load_diff(DiffSpec::Unstaged { path: None }, cx);
            }
        }
        self.applied = now;
        cx.notify();
    }

    pub fn name(&self) -> SharedString {
        self.name.clone()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The commit list's focus handle; focused on open so arrows work at once.
    pub fn history_focus(&self, cx: &App) -> FocusHandle {
        self.list.read(cx).focus_handle(cx)
    }

    /// What to focus when this tab comes forward: the list of the screen it
    /// shows. `None` for Recently discarded, which has no list.
    pub fn screen_focus(&self, cx: &App) -> Option<FocusHandle> {
        match self.screen {
            Screen::History => Some(self.history_focus(cx)),
            Screen::FileStatus => Some(self.file_status.read(cx).list_focus(cx)),
            Screen::Discarded => None,
        }
    }

    /// Every discard goes through here: it opens the confirm dialog, and
    /// only its Confirmed runs the discard.
    fn ask_discard(&mut self, what: Discard, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| ConfirmDialog::discard(&what, cx));
        let sub = cx.subscribe(&dialog, |this, _, event: &ConfirmEvent, cx| {
            if let Some((_, Pending::Discard(what), _, _)) = this.confirm.take()
                && *event == ConfirmEvent::Confirmed
            {
                this.service.discard(what);
            }
            // Back to the file lists.
            this.show_pending = this.screen == Screen::FileStatus;
            cx.notify();
        });
        self.confirm = Some((dialog, Pending::Discard(what), true, sub));
        cx.notify();
    }

    /// A checkout was blocked by local changes: offer to stash them.
    fn ask_stash_checkout(&mut self, op: GitOp, paths: &[PathBuf], cx: &mut Context<Self>) {
        let branch = op.switches_to().unwrap_or_default().to_owned();
        let dialog = cx.new(|cx| ConfirmDialog::stash_and_checkout(&branch, paths, cx));
        let sub = cx.subscribe(&dialog, |this, _, event: &ConfirmEvent, cx| {
            if let Some((_, Pending::StashCheckout(op), _, _)) = this.confirm.take()
                && *event == ConfirmEvent::Confirmed
            {
                this.service.stash_then_switch(op);
            }
            cx.notify();
        });
        self.confirm = Some((dialog, Pending::StashCheckout(op), true, sub));
        cx.notify();
    }

    /// Dev aid (snapshot builds): `FERRIS_SNAPSHOT_OPEN=<ref>` double-clicks
    /// that sidebar ref once, when the refs first load.
    fn dev_open(&mut self) {
        if !cfg!(feature = "snapshot") || self.dev_opened {
            return;
        }
        let Ok(full) = std::env::var("FERRIS_SNAPSHOT_OPEN") else {
            return;
        };
        self.dev_opened = true;
        let head = match &self.head {
            Some(Head::Branch { name, .. }) => Some(name.clone()),
            _ => None,
        };
        let Some(r) = self.refs.iter().find(|r| r.short_name == full) else {
            return;
        };
        let swatch = match r.kind {
            RefKind::RemoteBranch { .. } => Swatch::Remote,
            RefKind::Tag => Swatch::Tag,
            _ => Swatch::Missing,
        };
        let locals: Vec<&str> = self
            .refs
            .iter()
            .filter(|r| r.kind == RefKind::LocalBranch)
            .map(|r| r.short_name.as_str())
            .collect();
        let current = head.as_deref() == Some(full.as_str());
        if let Some(open) = sidebar::open_action(swatch, &full, current, &locals) {
            self.open_ref(open);
        }
    }

    /// Double-click on a sidebar ref.
    fn open_ref(&mut self, open: sidebar::Open) {
        match open {
            sidebar::Open::Checkout(branch) => self.service.switch(GitOp::Checkout { branch }),
            sidebar::Open::Track(remote_branch) => self
                .service
                .switch(GitOp::TrackRemoteBranch { remote_branch }),
        }
    }

    fn toggle_log(&mut self, cx: &mut Context<Self>) {
        if self.log.take().is_none() {
            let view = cx.new(|_| CommandLogView::new());
            let sub = cx.subscribe(&view, |this, _, event: &CommandLogEvent, cx| {
                let CommandLogEvent::Close = event;
                this.log = None;
                cx.notify();
            });
            self.log = Some((view, sub));
            self.refresh_log(cx);
        }
        cx.notify();
    }

    fn refresh_log(&mut self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.log {
            let entries = self.service.command_log();
            view.update(cx, |v, cx| v.set_entries(entries, cx));
        }
    }

    /// Open the log at the banner's run.
    fn reveal_in_log(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.banner.as_ref().and_then(|b| b.command.clone()) else {
            return;
        };
        if self.log.is_none() {
            self.toggle_log(cx);
        }
        if let Some((view, _)) = &self.log {
            view.update(cx, |v, cx| v.reveal(&entry, cx));
        }
    }

    /// Unresolved files in the last status.
    fn conflicts(&self) -> usize {
        self.service.status().map_or(0, |s| {
            s.iter()
                .filter(|e| e.index == FileState::Conflicted || e.worktree == FileState::Conflicted)
                .count()
        })
    }

    fn op_banner(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let content = op_banner::content(self.repo_state, self.conflicts())?;
        let view = cx.entity().downgrade();
        Some(op_banner::op_banner(t, &content, move |action, _, cx| {
            let _ = view.update(cx, |this, cx| this.sequencer(action, cx));
        }))
    }

    /// Select row `ix` and open its commit menu at `position`.
    fn commit_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.history.row(ix) else {
            return;
        };
        let id = *row.id;
        let is_merge = row.parents.len() > 1;
        self.list.update(cx, |list, cx| list.select(ix, cx));
        // Menu actions go to the focused element; the list passes them up.
        window.focus(&self.list.focus_handle(cx), cx);
        let (head_id, branch) = match &self.head {
            Some(Head::Branch { name, target }) => (Some(*target), Some(name.clone())),
            Some(Head::Detached { target }) => (Some(*target), None),
            _ => (None, None),
        };
        let target = commit_menu::Target {
            id,
            is_head: head_id == Some(id),
            is_merge,
            busy: self.repo_state != RepoState::Clean,
            branch,
        };
        commit_menu::show(&target, position, window, cx);
    }

    /// The Merge dialog into `into`, offering every other branch.
    fn merge_kind(&self, into: String, preset: Option<String>) -> DialogKind {
        let mut branches: Vec<(bool, String)> = self
            .refs
            .iter()
            .filter(|r| matches!(r.kind, RefKind::LocalBranch | RefKind::RemoteBranch { .. }))
            .map(|r| (r.kind != RefKind::LocalBranch, r.short_name.clone()))
            .filter(|(_, n)| *n != into && !n.ends_with("/HEAD"))
            .collect();
        // Local branches first, for the dialog's suggestions.
        branches.sort_by_key(|(remote, _)| *remote);
        let branches = branches.into_iter().map(|(_, n)| n).collect();
        DialogKind::Merge {
            into,
            branches,
            preset,
        }
    }

    /// "3f2a1c9 Fix the parser" for a commit in the loaded history.
    fn commit_label(&self, id: Oid) -> String {
        let short = id.to_hex_with_len(7).to_string();
        match self.history.row_of(&id).and_then(|ix| self.history.row(ix)) {
            Some(row) => format!("{short} {}", row.summary),
            None => short,
        }
    }

    fn current_branch(&self) -> Option<String> {
        match &self.head {
            Some(Head::Branch { name, .. }) => Some(name.clone()),
            _ => None,
        }
    }

    pub fn commit_action(
        &mut self,
        action: CommitAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CommitAction::Checkout(id) => {
                let short = id.to_hex_with_len(7).to_string();
                let stays = self
                    .current_branch()
                    .map(|b| format!(" {b} stays where it is."))
                    .unwrap_or_default();
                let dialog = cx.new(|cx| {
                    ConfirmDialog::ask(
                        format!("Check out {short} without a branch?"),
                        format!(
                            "New commits made there belong to no branch until you make one.{stays}"
                        ),
                        "Check Out",
                        cx,
                    )
                });
                self.ask_with(dialog, GitOp::CheckoutCommit { commit: id }, cx);
            }
            CommitAction::BranchHere(id) => {
                let kind = DialogKind::Branch {
                    from: self.commit_label(id),
                    at: String::new(),
                    existing: self.names_of(RefKind::LocalBranch),
                    start: Some(id.to_string()),
                };
                self.open_op_dialog(kind, window, cx);
            }
            CommitAction::TagHere(id) => {
                let kind = DialogKind::Tag {
                    context: format!("From {}", self.commit_label(id)),
                    target: id.to_string(),
                    existing: self.names_of(RefKind::Tag),
                };
                self.open_op_dialog(kind, window, cx);
            }
            CommitAction::CherryPick(id) => self.service.run_op(GitOp::CherryPick { commit: id }),
            CommitAction::Revert(id) => self.service.run_op(GitOp::Revert { commit: id }),
            CommitAction::Reset(id, ResetMode::Hard) => {
                let branch = self.current_branch().unwrap_or_else(|| "HEAD".to_owned());
                self.ask(
                    format!(
                        "Reset {branch} to {} and discard changes?",
                        id.to_hex_with_len(7)
                    ),
                    format!(
                        "Commits after it leave {branch}, and changed files are saved to Recently discarded. Undo puts the commits back."
                    ),
                    "Reset",
                    GitOp::Reset {
                        target: id,
                        mode: ResetMode::Hard,
                    },
                    cx,
                );
            }
            CommitAction::Reset(id, mode) => self.service.reset(id, mode),
            CommitAction::CopyMessage(id) => self.copy_message(id, cx),
        }
    }

    /// The details already hold the selected commit's message; any other
    /// is read off the UI thread. A failure goes in the banner.
    fn copy_message(&mut self, id: Oid, cx: &mut Context<Self>) {
        if let Some(detail) = self.detail.as_ref().filter(|d| d.summary.id == id) {
            cx.write_to_clipboard(ClipboardItem::new_string(detail.message.clone()));
            return;
        }
        let read = self.service.message_reader();
        let job = cx.background_executor().spawn(async move { read(id) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| match result {
                Ok(message) => cx.write_to_clipboard(ClipboardItem::new_string(message)),
                Err(err) => {
                    tracing::warn!("could not read {id}: {err}");
                    this.banner = Some(Banner {
                        message: format!("Couldn't copy the message: {err}"),
                        command: None,
                        open: false,
                        conflict: false,
                    });
                    cx.notify();
                }
            })
        })
        .detach();
    }

    fn names_of(&self, kind: RefKind) -> Vec<String> {
        self.refs
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.short_name.clone())
            .collect()
    }

    /// The strip offering to undo the last reset.
    fn reset_strip(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let record = self.last_reset.clone()?;
        let branch = self.current_branch().unwrap_or_else(|| "HEAD".to_owned());
        let text = format!("Reset {branch} to {}.", record.to.to_hex_with_len(7));
        Some(op_banner::reset_strip(
            t,
            text,
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.last_reset = None;
                this.service.undo_reset(record.clone());
                cx.notify();
            }),
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.last_reset = None;
                cx.notify();
            }),
        ))
    }

    /// Continue, skip or abort what's in progress; abort asks first.
    pub fn sequencer(&mut self, action: SequencerAction, cx: &mut Context<Self>) {
        let Some(sequence) = ferris_service::Sequence::of(self.repo_state) else {
            return;
        };
        let op = GitOp::Sequencer { sequence, action };
        if action == SequencerAction::Abort {
            let (question, note, button) = op_banner::abort_wording(sequence);
            self.ask(question, note, button, op, cx);
        } else {
            self.service.run_op(op);
        }
    }

    fn banner(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let b = self
            .banner
            .as_ref()
            .filter(|b| !(b.conflict && self.repo_state != RepoState::Clean))?;
        let text_button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .tab_index(0)
                .h(px(26.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(metrics::RADIUS)
                .border_2()
                .border_color(transparent_black())
                .focus_visible(|s| s.border_color(t.cobalt))
                .text_color(t.muted)
                .cursor_pointer()
                .hover(|s| s.bg(t.rule))
                .child(label)
        };
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(t.rule)
                .child(
                    div()
                        // 40px for one line; a longer message (a sign-in
                        // hint with its fix) wraps rather than being cut.
                        .min_h(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(10.))
                        .bg(t.raised)
                        .border_l_4()
                        .border_color(t.danger)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(t.text)
                                // Sign-in fixes quote commands with `--` flags.
                                .font(fonts::ui_literal(FontWeight::NORMAL))
                                .child(b.message.clone()),
                        )
                        .when(b.command.is_some(), |d| {
                            d.child(
                                text_button(
                                    "banner-details",
                                    if b.open {
                                        "Hide details"
                                    } else {
                                        "Show details"
                                    },
                                )
                                .on_click(cx.listener(
                                    |this, _: &ClickEvent, _, cx| {
                                        if let Some(b) = &mut this.banner {
                                            b.open = !b.open;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .child(
                            text_button("banner-dismiss", "Dismiss").on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.banner = None;
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .when_some(b.command.as_ref().filter(|_| b.open), |d, entry| {
                    d.child(
                        div()
                            .id("banner-details-body")
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .p(px(14.))
                            .bg(t.panel)
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(10.))
                            .child(details(t, entry))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.))
                                    .child(
                                        text_button("banner-log", "Show in command log").on_click(
                                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                                this.reveal_in_log(cx)
                                            }),
                                        ),
                                    )
                                    .child({
                                        let text = details_text(entry);
                                        text_button("banner-copy", "Copy").on_click(
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    text.clone(),
                                                ))
                                            },
                                        )
                                    }),
                            ),
                    )
                }),
        )
    }

    /// Dev aid (snapshot builds): `FERRIS_SNAPSHOT_RESTORE=1` restores the
    /// newest backup once, as if its Restore was clicked.
    fn dev_restore(&mut self, backups: &[Backup]) {
        if cfg!(feature = "snapshot")
            && !self.dev_restored
            && std::env::var_os("FERRIS_SNAPSHOT_RESTORE").is_some()
            && let Some(newest) = backups.first()
        {
            self.dev_restored = true;
            self.service.restore(newest.clone());
        }
    }

    /// What the toolbar shows for this repository.
    pub fn facts(&self) -> RepoFacts {
        let upstream = match &self.head {
            Some(Head::Branch { name, .. }) => self
                .refs
                .iter()
                .find(|r| r.kind == RefKind::LocalBranch && r.short_name == *name)
                .and_then(|r| r.upstream.as_ref())
                .map(|u| {
                    let short = u
                        .name
                        .strip_prefix("refs/remotes/")
                        .unwrap_or(&u.name)
                        .to_owned();
                    (short, u.ahead, u.behind)
                }),
            _ => None,
        };
        RepoFacts {
            head: self.head.clone(),
            upstream,
            remotes: self.service.remotes().to_vec(),
            changes: self.service.status().map_or(0, |s| s.len()),
            state: self.repo_state,
        }
    }

    /// A toolbar action, from its button, the menu or its shortcut. Does
    /// nothing when the toolbar shows it disabled.
    pub fn command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let facts = self.facts();
        if toolbar::state(command, Some(&facts)).enabled.is_err() {
            return;
        }
        let branch = facts.branch().unwrap_or_default().to_owned();
        let kind = match command {
            Command::Commit => {
                self.focus_commit = true;
                self.show_screen(Screen::FileStatus, cx);
                return;
            }
            Command::Fetch => {
                self.start(
                    GitOp::Fetch {
                        remote: None,
                        prune: false,
                    },
                    cx,
                );
                return;
            }
            Command::Pull => {
                let (upstream, _, behind) = facts.upstream.clone().unwrap_or_default();
                DialogKind::Pull {
                    branch,
                    upstream,
                    behind,
                    configured: self.service.pull_is_configured(),
                }
            }
            Command::Push => DialogKind::Push {
                remote: facts.push_remote().unwrap_or("origin").to_owned(),
                upstream: facts.upstream.as_ref().map(|u| u.0.clone()),
                ahead: facts.upstream.as_ref().map_or(0, |u| u.1),
                behind: facts.upstream.as_ref().map_or(0, |u| u.2),
                branch,
            },
            Command::Merge => self.merge_kind(branch, None),
            Command::Branch => {
                let (from, at) = match &facts.head {
                    Some(Head::Branch { name, target }) => {
                        (name.clone(), target.to_hex_with_len(7).to_string())
                    }
                    Some(Head::Detached { target }) => (
                        "a detached HEAD".to_owned(),
                        target.to_hex_with_len(7).to_string(),
                    ),
                    _ => (String::new(), String::new()),
                };
                DialogKind::Branch {
                    from,
                    at,
                    start: None,
                    existing: self
                        .refs
                        .iter()
                        .filter(|r| r.kind == RefKind::LocalBranch)
                        .map(|r| r.short_name.clone())
                        .collect(),
                }
            }
            Command::Stash => DialogKind::Stash {
                changes: facts.changes,
            },
        };
        self.open_op_dialog(kind, window, cx);
    }

    fn open_op_dialog(&mut self, kind: DialogKind, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| OpDialog::new(kind, window, cx));
        let sub = cx.subscribe(&dialog, |this, _, event: &OpDialogEvent, cx| {
            this.op_dialog = None;
            match event {
                OpDialogEvent::Run(op) => this.start(op.clone(), cx),
                OpDialogEvent::ConfirmForce(op) => this.ask_force_push(op.clone(), cx),
                OpDialogEvent::Cancelled => {}
            }
            cx.notify();
        });
        self.op_dialog = Some((dialog, true, sub));
        cx.notify();
    }

    /// A sidebar context menu action. Each one arrives as an action from
    /// `actions.rs`, forwarded by the workspace.
    pub fn side_action(&mut self, action: SideAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            SideAction::Checkout(name) => self.open_ref(sidebar::Open::Checkout(name)),
            SideAction::Track(remote_branch) => self.open_ref(sidebar::Open::Track(remote_branch)),
            SideAction::BranchFrom(start) => {
                let Some(target) = self
                    .refs
                    .iter()
                    .find(|r| r.short_name == start)
                    .map(|r| r.target)
                else {
                    return;
                };
                let kind = DialogKind::Branch {
                    from: start.clone(),
                    at: target.to_hex_with_len(7).to_string(),
                    existing: self
                        .refs
                        .iter()
                        .filter(|r| r.kind == RefKind::LocalBranch)
                        .map(|r| r.short_name.clone())
                        .collect(),
                    start: Some(start),
                };
                self.open_op_dialog(kind, window, cx);
            }
            SideAction::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            SideAction::Merge(name) => {
                let facts = self.facts();
                if toolbar::state(Command::Merge, Some(&facts))
                    .enabled
                    .is_err()
                {
                    return;
                }
                let into = facts.branch().unwrap_or_default().to_owned();
                let kind = self.merge_kind(into, Some(name));
                self.open_op_dialog(kind, window, cx);
            }
            SideAction::DeleteBranch(name) => self.ask(
                format!("Delete branch {name}?"),
                "Git refuses if it has commits no other branch has; nothing is lost then."
                    .to_owned(),
                "Delete branch",
                GitOp::DeleteBranch { name, force: false },
                cx,
            ),
            SideAction::FetchRemote(name) => self.start(
                GitOp::Fetch {
                    remote: Some(name),
                    prune: false,
                },
                cx,
            ),
            SideAction::PushTag { remote, name } => {
                if !remote.is_empty() {
                    self.start(GitOp::PushTag { remote, name }, cx);
                }
            }
            SideAction::DeleteTag(name) => self.ask(
                format!("Delete tag {name}?"),
                "Only the local tag. A pushed tag stays on the remote.".to_owned(),
                "Delete tag",
                GitOp::DeleteTag { name },
                cx,
            ),
            SideAction::ApplyStash(index) => {
                if let Some((stash, _)) = self.stash_ref(index) {
                    self.service.run_op(GitOp::StashApply {
                        stash,
                        index: false,
                    });
                }
            }
            SideAction::PopStash(index) => {
                if let Some((stash, _)) = self.stash_ref(index) {
                    self.service.run_op(GitOp::StashPop { stash });
                }
            }
            SideAction::DropStash(index) => {
                if let Some((stash, message)) = self.stash_ref(index) {
                    self.ask(
                        format!("Drop stash@{{{index}}}?"),
                        format!("{message}. The changes are deleted."),
                        "Drop",
                        GitOp::StashDrop { stash },
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    /// The stash at `index` as the sidebar shows it, and its message.
    fn stash_ref(&self, index: usize) -> Option<(StashRef, String)> {
        self.stashes.iter().find(|s| s.index == index).map(|s| {
            (
                StashRef {
                    index,
                    commit: s.target,
                },
                s.message.clone(),
            )
        })
    }

    /// Ask with a danger confirm, then run `op`.
    fn ask(
        &mut self,
        question: String,
        note: String,
        action: &'static str,
        op: GitOp,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| ConfirmDialog::danger(question, note, action, cx));
        self.ask_with(dialog, op, cx);
    }

    /// Show `dialog`; confirming runs `op`.
    fn ask_with(&mut self, dialog: Entity<ConfirmDialog>, op: GitOp, cx: &mut Context<Self>) {
        let sub = cx.subscribe(&dialog, |this, _, event: &ConfirmEvent, cx| {
            if let Some((_, Pending::Run(op), _, _)) = this.confirm.take()
                && *event == ConfirmEvent::Confirmed
            {
                this.service.run_op(op);
            }
            cx.notify();
        });
        self.confirm = Some((dialog, Pending::Run(op), true, sub));
        cx.notify();
    }

    /// Dev aid (snapshot builds): `FERRIS_SNAPSHOT_COMMAND=pull|push|fetch|
    /// branch|stash|commit` runs that toolbar action once everything loaded.
    fn dev_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(feature = "snapshot") || self.dev_commanded || self.head.is_none() {
            return;
        }
        if !self.status_loaded {
            return;
        }
        let command = std::env::var("FERRIS_SNAPSHOT_COMMAND").unwrap_or_default();
        // `commit-<what>:<row>` sends a history menu action for that row,
        // through the window as the native menu does, once history loaded.
        // `compare:<a>,<b>` selects row a and ⌘-clicks row b.
        if let Some(rest) = command.strip_prefix("compare:") {
            let rows = rest
                .split_once(',')
                .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)));
            let Some((a, b)) = rows.filter(|(a, b)| self.history.row(*a.max(b)).is_some()) else {
                return;
            };
            self.dev_commanded = true;
            self.list.update(cx, |list, cx| list.select(a, cx));
            self.on_select(a, cx);
            self.compare_with(b, cx);
            return;
        }
        if let Some(rest) = command.strip_prefix("commit-") {
            let Some((what, row)) = rest.split_once(':') else {
                return;
            };
            let Some(id) = row
                .parse::<usize>()
                .ok()
                .and_then(|ix| self.history.row(ix))
                .map(|r| r.id.to_string())
            else {
                return;
            };
            self.dev_commanded = true;
            let action: Box<dyn gpui_kit::Action> = match what {
                "checkout" => Box::new(crate::actions::CheckoutCommit { id }),
                "branch" => Box::new(crate::actions::BranchHere { id }),
                "tag" => Box::new(crate::actions::TagHere { id }),
                "pick" => Box::new(crate::actions::CherryPickCommit { id }),
                "revert" => Box::new(crate::actions::RevertCommit { id }),
                "soft" => Box::new(crate::actions::ResetHere {
                    id,
                    mode: ResetMode::Soft,
                }),
                "mixed" => Box::new(crate::actions::ResetHere {
                    id,
                    mode: ResetMode::Mixed,
                }),
                "hard" => Box::new(crate::actions::ResetHere {
                    id,
                    mode: ResetMode::Hard,
                }),
                _ => return,
            };
            window.focus(&self.list.focus_handle(cx), cx);
            window.dispatch_action(action, cx);
            return;
        }
        // `op-continue|op-skip|op-abort` press the operation banner's button
        // once the state has loaded.
        if let Some(action) = command.strip_prefix("op-") {
            if self.repo_state == RepoState::Clean {
                return;
            }
            self.dev_commanded = true;
            let action = match action {
                "continue" => SequencerAction::Continue,
                "skip" => SequencerAction::Skip,
                _ => SequencerAction::Abort,
            };
            self.sequencer(action, cx);
            return;
        }
        self.dev_commanded = true;
        // `side-drop` and `side-branch-from:<ref>` send a sidebar menu
        // action through the window, as the native menu does.
        match std::env::var("FERRIS_SNAPSHOT_COMMAND").as_deref() {
            Ok("side-drop") => {
                window.focus(&self.sidebar_focus, cx);
                window.dispatch_action(Box::new(crate::actions::DropStash { index: 0 }), cx);
                return;
            }
            Ok(side @ ("resolve-mine" | "resolve-theirs")) => {
                let choice = if side == "resolve-mine" {
                    crate::resolve::Choice::Mine
                } else {
                    crate::resolve::Choice::Theirs
                };
                let rebasing = matches!(self.repo_state, RepoState::Rebasing { .. });
                let first = self.service.status().and_then(|s| {
                    s.iter()
                        .find(|e| e.conflict.is_some())
                        .map(|e| e.path.clone())
                });
                if let Some(path) = first {
                    self.service.run_op(GitOp::TakeSide {
                        paths: vec![path],
                        side: crate::resolve::git_side(choice, rebasing),
                    });
                }
                return;
            }
            Ok("side-apply") => {
                window.focus(&self.sidebar_focus, cx);
                window.dispatch_action(Box::new(crate::actions::ApplyStash { index: 0 }), cx);
                return;
            }
            Ok(other) if other.starts_with("side-merge:") => {
                let name = other.trim_start_matches("side-merge:").to_owned();
                window.focus(&self.sidebar_focus, cx);
                window.dispatch_action(Box::new(crate::actions::MergeBranch { name }), cx);
                return;
            }
            Ok(other) if other.starts_with("side-branch-from:") => {
                let start = other.trim_start_matches("side-branch-from:").to_owned();
                window.focus(&self.sidebar_focus, cx);
                window.dispatch_action(Box::new(crate::actions::BranchFrom { start }), cx);
                return;
            }
            _ => {}
        }
        let command = match std::env::var("FERRIS_SNAPSHOT_COMMAND").as_deref() {
            Ok("commit") => Command::Commit,
            Ok("pull") => Command::Pull,
            Ok("push") => Command::Push,
            Ok("fetch") => Command::Fetch,
            Ok("branch") => Command::Branch,
            Ok("stash") => Command::Stash,
            Ok("merge") => Command::Merge,
            _ => return,
        };
        self.command(command, window, cx);
    }

    /// Run an op from the toolbar; a network op shows in the status bar
    /// until it ends.
    fn start(&mut self, op: GitOp, cx: &mut Context<Self>) {
        if op.is_network() {
            self.job = Some((op.clone(), None));
        }
        self.service.run_op(op);
        cx.notify();
    }

    fn ask_force_push(&mut self, op: GitOp, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| ConfirmDialog::force_push(&op, cx));
        let sub = cx.subscribe(&dialog, |this, _, event: &ConfirmEvent, cx| {
            if let Some((_, Pending::ForcePush(op), _, _)) = this.confirm.take()
                && *event == ConfirmEvent::Confirmed
            {
                this.start(op, cx);
            }
            cx.notify();
        });
        self.confirm = Some((dialog, Pending::ForcePush(op), true, sub));
        cx.notify();
    }

    fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = screen;
        self.show_pending = true;
        cx.notify();
    }

    pub fn reload(&mut self) {
        self.history_error = None;
        self.detail_error = None;
        self.identity = self.service.identity();
        self.service.reload_refs();
        self.service.reload_status();
        self.service.reload_state();
        self.service.reload_history(self.opts.clone());
    }

    fn set_filter(&mut self, opts: LogOptions, cx: &mut Context<Self>) {
        if self.opts.scope == opts.scope
            && self.opts.include_remotes == opts.include_remotes
            && self.opts.first_parent_only == opts.first_parent_only
        {
            return;
        }
        self.opts = opts;
        self.service.reload_history(self.opts.clone());
        cx.notify();
    }

    /// ⌘-click: compare the selected commit with the one at `row`.
    /// ⌘-clicking either of the two again ends it.
    fn compare_with(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(id) = self.history.row(row).map(|r| *r.id) else {
            return;
        };
        let Some(selected) = self.selected else {
            self.list.update(cx, |list, cx| list.select(row, cx));
            return;
        };
        if id == selected || self.compare == Some(id) {
            self.end_compare(cx);
            return;
        }
        self.compare = Some(id);
        self.compare_files = None;
        self.detail_error = None;
        self.diffs.clear();
        self.diff.update(cx, |d, cx| d.set_file(None, cx));
        self.files.update(cx, |files, cx| {
            files.set_renderer(details::file_rows(Rc::default()), cx);
            files.set_len(0, cx);
        });
        if let Some(spec) = self.compare_spec() {
            self.load_diff(spec, cx);
        }
        self.refresh_rows(cx);
        cx.notify();
    }

    /// The two commits being compared, older → newer (further down the list
    /// is older).
    fn compare_spec(&self) -> Option<DiffSpec> {
        let (a, b) = (self.selected?, self.compare?);
        let (ra, rb) = (self.history.row_of(&a)?, self.history.row_of(&b)?);
        let (from, to) = if ra > rb { (a, b) } else { (b, a) };
        Some(DiffSpec::Range { from, to })
    }

    /// Back to the selected commit's own details.
    fn end_compare(&mut self, cx: &mut Context<Self>) {
        if self.compare.take().is_none() {
            return;
        }
        self.compare_files = None;
        if let Some(row) = self.selected.take().and_then(|id| self.history.row_of(&id)) {
            self.on_select(row, cx);
        }
        self.refresh_rows(cx);
        cx.notify();
    }

    fn on_select(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(id) = self.history.row(row).map(|r| *r.id) else {
            return;
        };
        if self.selected != Some(id) {
            // Selecting another commit ends a comparison.
            if self.compare.take().is_some() {
                self.compare_files = None;
                self.refresh_rows(cx);
            }
            self.selected = Some(id);
            self.detail_error = None;
            self.diffs.clear();
            self.diff.update(cx, |d, cx| d.set_file(None, cx));
            self.service.load_commit(id);
            self.load_diff(DiffSpec::Commit(id), cx);
            cx.notify();
        }
    }

    /// The compared or selected commit left the history: end the comparison
    /// (a blank lower pane otherwise) and clear details that no row has.
    fn drop_missing_commits(&mut self, cx: &mut Context<Self>) {
        let history = self.history.clone();
        let gone = |id: Option<Oid>| id.is_some_and(|id| history.row_of(&id).is_none());
        if gone(self.compare) {
            self.end_compare(cx);
        }
        if gone(self.selected) {
            self.selected = None;
            self.detail = None;
            self.detail_error = None;
            self.diffs.clear();
            self.files.update(cx, |files, cx| files.set_len(0, cx));
            self.diff.update(cx, |d, cx| d.set_file(None, cx));
            cx.notify();
        }
    }

    /// Show the `ix`th changed file in the diff pane, once diffs are loaded.
    fn show_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        let file = self.diffs.get(ix).cloned();
        self.diff.update(cx, |d, cx| d.set_file(file, cx));
    }

    /// Select a commit and scroll it into view. Returns false if it is not in
    /// the list (filtered out, or not loaded yet).
    pub fn select_commit(&mut self, id: Oid, cx: &mut Context<Self>) -> bool {
        let Some(row) = self.history.row_of(&id) else {
            return false;
        };
        self.list.update(cx, |list, cx| list.select(row, cx));
        true
    }

    fn on_event(&mut self, event: ferris_service::Event, cx: &mut Context<Self>) {
        use ferris_service::Event;
        // A write that went through clears the error banner.
        let wrote = matches!(
            event,
            Event::OpFinished(_) | Event::Discarded(_) | Event::Restored(_)
        );
        match event {
            Event::RefsChanged(refs) => {
                self.refs = refs;
                self.head_message = self.service.head_message().ok().flatten();
                self.stashes = self.service.stashes();
                self.head = self.service.head();
                self.refresh_rows(cx);
                self.dev_open();
            }
            Event::Progress(op, progress) => {
                if let Some((running, last)) = &mut self.job
                    && *running == op
                {
                    *last = Some(progress);
                    cx.notify();
                }
            }
            Event::ResetDone(record) => {
                self.last_reset = Some(record);
                cx.notify();
            }
            Event::RepoStateChanged(state) => {
                self.repo_state = state;
                let rebasing = matches!(state, RepoState::Rebasing { .. });
                self.file_status
                    .update(cx, |v, cx| v.set_rebasing(rebasing, cx));
                cx.notify();
            }
            Event::AutoFetched => {
                // It may have asked for a sign-in, which worked.
                self.asker.dismiss();
                if let Some(login) = self.asker.take_login() {
                    self.service.store_login(login);
                }
            }
            Event::OpCancelled(op) => {
                if self.job.as_ref().is_some_and(|(running, _)| *running == op) {
                    self.job = None;
                    cx.notify();
                }
                self.asker.dismiss();
                self.asker.forget_login();
            }
            Event::HistoryChanged(history) => {
                self.history = history;
                self.refresh_rows(cx);
                // Once the walk is complete, a commit not in it is gone (a
                // reset, a filter), not just unloaded yet.
                if self.history.complete {
                    self.drop_missing_commits(cx);
                }
            }
            Event::DiffLoaded { spec, files } if Some(&spec) == self.compare_spec().as_ref() => {
                let changes = details::changes_of(&files);
                let len = changes.len();
                self.compare_files = Some(len);
                self.diffs = files.iter().cloned().map(Arc::new).collect();
                self.files.update(cx, |list, cx| {
                    list.set_renderer(details::file_rows(Rc::new(changes)), cx);
                    list.set_len(len, cx);
                    list.select(0, cx);
                });
                self.show_file(0, cx);
            }
            // Answers for a commit that is no longer selected are dropped.
            Event::CommitLoaded(detail)
                if Some(detail.summary.id) == self.selected && self.compare.is_none() =>
            {
                let len = detail.changes.len();
                self.files.update(cx, |files, cx| {
                    files.set_renderer(details::file_rows(Rc::new(detail.changes.clone())), cx);
                    files.set_len(len, cx);
                    files.select(0, cx);
                });
                self.detail = Some(detail);
            }
            Event::DiffLoaded { spec, files }
                if Some(&spec) == self.selected.map(DiffSpec::Commit).as_ref()
                    && self.compare.is_none() =>
            {
                self.diffs = files.iter().cloned().map(Arc::new).collect();
                let ix = self.files.read(cx).selected().unwrap_or(0);
                self.show_file(ix, cx);
            }
            Event::DiffLoaded {
                spec: spec @ (DiffSpec::Staged { .. } | DiffSpec::Unstaged { .. }),
                files,
            } => {
                self.file_status
                    .update(cx, |v, cx| v.set_diffs(&spec, &files, cx));
            }
            Event::CommitLoaded(_) | Event::DiffLoaded { .. } => {}
            // Dev aid (snapshot builds): FERRIS_SNAPSHOT_HOLD_STATUS=1 never
            // takes the status, to show File Status loading.
            Event::StatusChanged(_)
                if cfg!(feature = "snapshot")
                    && std::env::var_os("FERRIS_SNAPSHOT_HOLD_STATUS").is_some() => {}
            Event::StatusChanged(status) => {
                self.status_loaded = true;
                self.file_status
                    .update(cx, |v, cx| v.set_status(&status, cx));
                // The whole-list diffs give the counts and the diff pane.
                self.load_diff(DiffSpec::Staged { path: None }, cx);
                self.load_diff(DiffSpec::Unstaged { path: None }, cx);
            }
            Event::OpFinished(GitOp::Commit(options)) => {
                // Undoing the reset now would move the branch off this commit.
                self.last_reset = None;
                self.file_status.update(cx, |v, cx| v.committed(cx));
                if std::mem::take(&mut self.push_after_commit)
                    && let Some(push) = toolbar::push_after_commit_op(&self.facts())
                {
                    self.start(push, cx);
                }
                cx.emit(RepoViewEvent::Committed(options.message));
            }
            Event::Restored(backup) => cx.emit(RepoViewEvent::Restored(backup)),
            Event::OpFinished(op) => {
                // The next write after a reset ends the offer to undo it.
                if !matches!(op, GitOp::Reset { .. }) {
                    self.last_reset = None;
                }
                if self.job.as_ref().is_some_and(|(running, _)| *running == op) {
                    self.job = None;
                }
                if op.is_network() {
                    self.asker.dismiss();
                    // Signed in and it worked: now save the login if asked.
                    if let Some(login) = self.asker.take_login() {
                        self.service.store_login(login);
                    }
                }
            }
            Event::Discarded(backups) => cx.emit(RepoViewEvent::Discarded(backups)),
            Event::CheckoutBlocked { op, paths } => self.ask_stash_checkout(op, &paths, cx),
            Event::Conflicted {
                job,
                paths,
                command,
            } => {
                tracing::info!("{job} stopped on {} conflicts", paths.len());
                if job == "op" {
                    self.job = None;
                    self.push_after_commit = false;
                    self.asker.dismiss();
                    self.asker.forget_login();
                    self.file_status.update(cx, |v, cx| v.commit_failed(cx));
                }
                self.banner = Some(Banner {
                    message: conflict_message(paths.len()),
                    command,
                    open: false,
                    conflict: true,
                });
            }
            Event::JobFailed {
                job,
                error,
                command,
            } => {
                tracing::error!("{job} failed: {error}");
                // Writes run one at a time, so a failed op while a network
                // job shows is that job.
                if job == "op" {
                    self.job = None;
                    // A failed commit pushes nothing.
                    self.push_after_commit = false;
                    self.asker.dismiss();
                    self.asker.forget_login();
                }
                match job {
                    "history" => self.history_error = Some(error),
                    // Background fetches fail quietly (offline, say); a
                    // fetch the user asks for reports in the banner.
                    "auto-fetch" => {}
                    // A commit's details; a working-tree diff ("working
                    // diff") goes in the banner below.
                    "commit" | "diff" => self.detail_error = Some(error),
                    // Writes and the status and refs loads go in the banner.
                    _ => {
                        if job == "op" {
                            self.file_status.update(cx, |v, cx| v.commit_failed(cx));
                        }
                        // Dev aid (snapshot builds): FERRIS_SNAPSHOT_DETAILS=1
                        // opens the details and the log at that run.
                        let show = cfg!(feature = "snapshot")
                            && std::env::var_os("FERRIS_SNAPSHOT_DETAILS").is_some();
                        self.banner = Some(Banner {
                            message: banner_message(&error),
                            command,
                            open: show,
                            conflict: false,
                        });
                        if show {
                            self.reveal_in_log(cx);
                        }
                    }
                }
            }
        }
        if wrote {
            self.banner = None;
        }
        self.refresh_log(cx);
        cx.notify();
    }

    /// Hand the list a renderer over the latest history, refs and HEAD.
    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let head = match &self.head {
            Some(Head::Branch { target, .. } | Head::Detached { target }) => Some(*target),
            _ => None,
        };
        let head_branch = match &self.head {
            Some(Head::Branch { name, .. }) => Some(name.as_str()),
            _ => None,
        };
        let current = head
            .and_then(|id| self.history.row_of(&id))
            .and_then(|row| self.history.layout(row..row + 1).pop())
            .map(|l| l.node_color);
        let data = Rc::new(Rows {
            history: self.history.clone(),
            pills: pills(&self.refs, head_branch),
            head,
            current,
            cache: RefCell::default(),
            compare: self.compare,
            menu: Some({
                let view = cx.entity().downgrade();
                Rc::new(move |ix, position, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| this.commit_menu(ix, position, window, cx));
                })
            }),
        });
        self.tip_inks = self
            .refs
            .iter()
            .filter(|r| r.kind == RefKind::LocalBranch)
            .filter_map(|r| {
                let row = self.history.row_of(&r.target)?;
                let layout = self.history.layout(row..row + 1).pop()?;
                Some((r.target, layout.node_color as usize))
            })
            .collect();
        let len = self.history.len();
        // The list remembers a row number; the details pane a commit. Keep
        // the highlight on that commit when rows shift under it.
        let row = self.selected.and_then(|id| self.history.row_of(&id));
        let spoken = {
            let history = self.history.clone();
            Rc::new(move |ix| {
                history
                    .row(ix)
                    .map(|r| {
                        format!(
                            "{}, {}, {}, {}",
                            r.summary,
                            r.author,
                            relative_date(r.time, r.offset, now_secs()),
                            r.id.to_hex_with_len(7)
                        )
                    })
                    .unwrap_or_default()
                    .into()
            }) as crate::virtual_list::RowLabel
        };
        self.list.update(cx, |list, cx| {
            list.set_renderer(history_rows(data), cx);
            list.set_a11y("Commits", spoken);
            list.set_len(len, cx);
            list.keep_selection_at(row, cx);
        });
    }

    /// The upstream of the checked-out branch, if it has one.
    fn head_branch(&self) -> Option<&RefInfo> {
        let Some(Head::Branch { name, .. }) = &self.head else {
            return None;
        };
        self.refs
            .iter()
            .find(|r| r.kind == RefKind::LocalBranch && &r.short_name == name)
    }
}

/// Snapshot builds can start on another screen: `FERRIS_SCREEN=status` or
/// `FERRIS_SCREEN=discarded`.
fn initial_screen() -> Screen {
    if !cfg!(feature = "snapshot") {
        return Screen::History;
    }
    match std::env::var("FERRIS_SCREEN").as_deref() {
        Ok("status") => Screen::FileStatus,
        Ok("discarded") => Screen::Discarded,
        _ => Screen::History,
    }
}

/// The last failed write or load, for the error banner.
struct Banner {
    message: String,
    /// The git run that failed, if it was one.
    command: Option<ferris_service::CommandLogEntry>,
    open: bool,
    /// A write that stopped on conflicts. Hidden while an operation is part
    /// way, as the operation banner says it.
    conflict: bool,
}

/// The banner's line for a write that stopped on conflicts with no
/// operation left part way (a squash merge, a stash apply).
fn conflict_message(files: usize) -> String {
    match files {
        1 => "Stopped on a conflict in 1 file. Fix it, then stage it.".to_owned(),
        n => format!("Stopped on conflicts in {n} files. Fix each file, then stage it."),
    }
}

/// The banner's one line: the error's first line, capitalised.
fn banner_message(error: &str) -> String {
    let first = error.lines().next().unwrap_or_default().trim();
    let mut chars = first.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => "Something went wrong".to_owned(),
    }
}

/// What a confirm dialog runs on yes.
/// What a history menu item asks for; see `commit_menu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitAction {
    Checkout(Oid),
    BranchHere(Oid),
    TagHere(Oid),
    CherryPick(Oid),
    Revert(Oid),
    Reset(Oid, ResetMode),
    CopyMessage(Oid),
}

/// What a sidebar menu item asks for; see `side_menu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideAction {
    /// Open Merge with this branch chosen.
    Merge(String),
    Checkout(String),
    Track(String),
    BranchFrom(String),
    Copy(String),
    DeleteBranch(String),
    FetchRemote(String),
    PushTag {
        remote: String,
        name: String,
    },
    DeleteTag(String),
    ApplyStash(usize),
    PopStash(usize),
    DropStash(usize),
}

enum Pending {
    Discard(Discard),
    StashCheckout(GitOp),
    ForcePush(GitOp),
    /// A delete or drop from a sidebar menu.
    Run(GitOp),
}

fn history_options() -> LogOptions {
    LogOptions {
        include_remotes: true,
        // Dev aid (snapshot builds): FERRIS_HISTORY_SCOPE=current starts on
        // Current branch, to reach states that need that filter.
        scope: if cfg!(feature = "snapshot")
            && std::env::var("FERRIS_HISTORY_SCOPE").as_deref() == Ok("current")
        {
            LogScope::CurrentBranch
        } else {
            LogScope::AllBranches
        },
        ..Default::default()
    }
}

/// How often the auto-fetch is asked whether it is due.
const AUTO_FETCH_TICK: std::time::Duration = std::time::Duration::from_secs(30);

fn auto_fetch_ticks(cx: &mut Context<RepoView>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(AUTO_FETCH_TICK).await;
            let ticked = this.update(cx, |this, _| {
                this.service.auto_fetch_tick(std::time::Instant::now())
            });
            if ticked.is_err() {
                break;
            }
        }
    })
}

/// Forward service events to the view until either side goes away.
fn pump(events: EventReceiver<ferris_service::Event>, cx: &mut Context<RepoView>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            let rx = events.clone();
            // A blocking receive, so it runs on a background thread.
            let Ok(event) = cx
                .background_executor()
                .spawn(async move { rx.recv() })
                .await
            else {
                break;
            };
            if this
                .update(cx, |this, cx| this.on_event(event, cx))
                .is_err()
            {
                break;
            }
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PillKind {
    /// The checked-out branch sorts first.
    Head,
    Local,
    Remote,
    Tag,
}

#[derive(Debug, Clone)]
struct Pill {
    kind: PillKind,
    label: SharedString,
}

/// Ref pills by the commit they point at.
fn pills(refs: &[RefInfo], head_branch: Option<&str>) -> HashMap<Oid, Vec<Pill>> {
    let mut by_commit: HashMap<Oid, Vec<Pill>> = HashMap::new();
    for r in refs {
        let kind = match &r.kind {
            RefKind::LocalBranch if Some(r.short_name.as_str()) == head_branch => PillKind::Head,
            RefKind::LocalBranch => PillKind::Local,
            // `origin/HEAD` only repeats the remote's default branch.
            RefKind::RemoteBranch { .. } if r.short_name.ends_with("/HEAD") => continue,
            RefKind::RemoteBranch { .. } => PillKind::Remote,
            RefKind::Tag => PillKind::Tag,
            RefKind::Stash | RefKind::Head => continue,
        };
        by_commit.entry(r.target).or_default().push(Pill {
            kind,
            label: r.short_name.clone().into(),
        });
    }
    for pills in by_commit.values_mut() {
        pills.sort_by(|a, b| (a.kind, &a.label).cmp(&(b.kind, &b.label)));
    }
    by_commit
}

/// What the history rows draw from. Rebuilt when history, refs or HEAD change.
#[derive(Default)]
struct Rows {
    history: Arc<HistorySnapshot>,
    pills: HashMap<Oid, Vec<Pill>>,
    head: Option<Oid>,
    /// Colour of the checked-out branch's line.
    current: Option<ColorId>,
    /// Layouts for a window of rows around the screen: `(first row, layouts)`.
    cache: RefCell<(usize, Vec<RowLayout>)>,
    /// Opens the commit menu for a row at a point.
    menu: Option<RowMenu>,
    /// The second commit of a comparison, marked as chosen too.
    compare: Option<Oid>,
}

type RowMenu = Rc<dyn Fn(usize, Point<Pixels>, &mut Window, &mut App)>;

/// What every sidebar row needs, worked out once per draw.
struct SidebarShared<'a> {
    locals: Vec<&'a str>,
    push_to: Option<String>,
}

impl Rows {
    fn layout(&self, ix: usize) -> Option<RowLayout> {
        let mut cache = self.cache.borrow_mut();
        let (start, rows) = &*cache;
        if let Some(l) = ix.checked_sub(*start).and_then(|i| rows.get(i)) {
            return Some(l.clone());
        }
        // Replay a screenful or two at once: rows are drawn one by one, and
        // replaying from a checkpoint per row would repeat the work 40 times.
        let first = ix.saturating_sub(64);
        *cache = (first, self.history.layout(first..ix + 128));
        cache.1.get(ix - first).cloned()
    }
}

fn history_rows(data: Rc<Rows>) -> RowRenderer {
    Rc::new(move |ix, selected, _window, cx| {
        let t = theme::current(cx);
        let (Some(row), Some(layout)) = (data.history.row(ix), data.layout(ix)) else {
            return div().into_any_element();
        };
        let is_head = data.head == Some(*row.id);
        let station = if is_head {
            Station::Head
        } else if row.parents.len() > 1 {
            Station::Merge
        } else {
            Station::Commit
        };
        let ink = t.lane_ink(layout.node_color as usize);
        let pills = data.pills.get(row.id).cloned().unwrap_or_default();
        let width = graph::column_width(data.history.max_width());
        let sha: String = row.id.to_hex_with_len(7).to_string();
        let menu = data.menu.clone();
        let compared = data.compare == Some(*row.id);
        div()
            .when(compared, |d| {
                d.relative()
                    .bg(Rgba {
                        a: t.selection.a * 0.5,
                        ..t.selection
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(4.))
                            .bg(t.cobalt),
                    )
            })
            .when_some(menu, |d, menu| {
                let control_click = menu.clone();
                d.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                    menu(ix, e.position, window, cx)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    move |e: &MouseDownEvent, window, cx| {
                        if e.modifiers.control {
                            cx.stop_propagation();
                            control_click(ix, e.position, window, cx)
                        }
                    },
                )
            })
            .size_full()
            .flex()
            .items_center()
            .pr(px(16.))
            .child(graph::graph_cell(layout, station, data.current, width, t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .overflow_hidden()
                    .children(pills.iter().map(|p| pill(p, ink, &t)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text)
                            .when(is_head || selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(row.summary.to_owned()),
                    ),
            )
            .child(cell(AUTHOR_W, t.muted).child(row.author.to_owned()))
            .child(cell(DATE_W, t.muted).child(relative_date(row.time, row.offset, now_secs())))
            .child(
                cell(SHA_W, t.muted)
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .child(sha),
            )
            .into_any_element()
    })
}

/// Local branches are filled in their line's ink; remotes (cobalt) and tags
/// (muted) are outlined, so a hue is never the only cue.
fn pill(p: &Pill, ink: theme::Ink, t: &Theme) -> Div {
    let base = div()
        .flex_none()
        .h(px(19.))
        .px(px(7.))
        .flex()
        .items_center()
        .rounded(metrics::PILL_RADIUS)
        .border_1()
        .text_size(px(type_scale::SMALL_SIZE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(p.label.clone());
    match p.kind {
        PillKind::Head | PillKind::Local => base
            .bg(ink.pill)
            .border_color(ink.pill)
            .text_color(ink.pill_text),
        PillKind::Remote => base.border_color(t.cobalt).text_color(t.text),
        PillKind::Tag => base.border_color(t.muted).text_color(t.text),
    }
}

fn cell(width: f32, color: Rgba) -> Div {
    div().w(px(width)).flex_none().truncate().text_color(color)
}

fn section_head(t: &Theme, text: &'static str) -> Div {
    div()
        .px(px(8.))
        .pb(px(6.))
        .font(fonts::heading())
        .text_size(px(type_scale::SMALL_SIZE))
        .text_color(t.faint)
        .child(text)
}

/// A sidebar navigation row people can click or Tab to (Enter opens it).
fn nav_button(
    t: &Theme,
    id: &'static str,
    label: &'static str,
    row: Div,
    current: bool,
) -> Stateful<Div> {
    crate::controls::focus_ring(row.id(id), t)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(current)
        .cursor_pointer()
        .when(!current, |d| d.hover(|s| s.bg(t.raised)))
        .active(|s| s.bg(t.rule))
}

fn nav_item(t: &Theme, name: IconName, label: &'static str, current: bool) -> Div {
    div()
        .h(metrics::ROW_HEIGHT)
        .flex()
        .items_center()
        .gap(px(10.))
        // 8px less the focus ring's reserved 2px; reserved on every row so
        // the non-interactive ones line up too.
        .px(px(6.))
        .border_2()
        .border_color(transparent_black())
        .rounded(metrics::RADIUS)
        .text_color(t.text)
        .when(current, |d| {
            d.bg(t.selection).font_weight(FontWeight::SEMIBOLD)
        })
        .child(icon(name, 16.).text_color(t.muted))
        .child(label)
}

impl RepoView {
    fn sidebar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let head_branch = match &self.head {
            Some(Head::Branch { name, .. }) => Some(name.as_str()),
            _ => None,
        };
        let inks = &self.tip_inks;
        let ink_of = |id: &Oid| inks.get(id).copied();
        let rows = sidebar::rows(&sidebar::Refs {
            refs: &self.refs,
            stashes: &self.stashes,
            head_branch,
            ink_of: &ink_of,
            closed: &self.closed,
        });
        // Once per draw, not per row: the sidebar redraws on every service
        // event, progress ticks included.
        let locals: Vec<String> = self.names_of(RefKind::LocalBranch);
        let shared = SidebarShared {
            locals: locals.iter().map(String::as_str).collect(),
            push_to: self.facts().push_remote().map(str::to_owned),
        };
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(ix, row)| self.sidebar_row(ix, row, &shared, t, cx))
            .collect();
        div()
            .w(metrics::SIDEBAR_WIDTH)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.side)
            .border_r_1()
            .border_color(t.rule)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(10.))
                    .pt(px(14.))
                    .child(section_head(t, "WORKSPACE"))
                    .child(
                        nav_item(
                            t,
                            IconName::FileDiff,
                            "File Status",
                            self.screen == Screen::FileStatus,
                        )
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(type_scale::SMALL_SIZE))
                                .text_color(t.faint)
                                .font_weight(FontWeight::NORMAL)
                                .when(self.status_loaded, |d| {
                                    d.child(thousands(self.file_status.read(cx).changed_files()))
                                }),
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-file-status",
                                "File Status",
                                row,
                                self.screen == Screen::FileStatus,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.show_screen(Screen::FileStatus, cx),
                        )),
                    )
                    .child(
                        nav_item(
                            t,
                            IconName::Clock,
                            "History",
                            self.screen == Screen::History,
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-history",
                                "History",
                                row,
                                self.screen == Screen::History,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.show_screen(Screen::History, cx),
                        )),
                    )
                    .child({
                        let count = discarded::for_repo(cx, &self.path).len();
                        nav_item(
                            t,
                            IconName::ArchiveRestore,
                            "Recently discarded",
                            self.screen == Screen::Discarded,
                        )
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(type_scale::SMALL_SIZE))
                                .text_color(t.faint)
                                .font_weight(FontWeight::NORMAL)
                                .when(count > 0, |d| d.child(count.to_string())),
                        )
                        .map(|row| {
                            nav_button(
                                t,
                                "nav-discarded",
                                "Recently discarded",
                                row,
                                self.screen == Screen::Discarded,
                            )
                        })
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.show_screen(Screen::Discarded, cx),
                        ))
                    })
                    .child(nav_item(t, IconName::Search, "Search", false)),
            )
            .child(
                div()
                    .id("sidebar-refs")
                    .track_focus(&self.sidebar_focus)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(10.))
                    .pb(px(14.))
                    .children(rows),
            )
    }

    fn sidebar_row(
        &self,
        ix: usize,
        row: sidebar::Row,
        shared: &SidebarShared,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const ROW: f32 = 26.;
        const INDENT: f32 = 14.;
        // Right-click, or control-click, opens the row's menu.
        let menu = |row: Stateful<Div>, target: side_menu::Target| {
            let left = target.clone();
            let (focus, focus_left) = (self.sidebar_focus.clone(), self.sidebar_focus.clone());
            row.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                window.focus(&focus, cx);
                side_menu::show(&target, e.position, window, cx);
                cx.stop_propagation();
            })
            .on_mouse_down(
                MouseButton::Left,
                move |e: &MouseDownEvent, window, cx| {
                    if e.modifiers.control {
                        window.focus(&focus_left, cx);
                        side_menu::show(&left, e.position, window, cx);
                        cx.stop_propagation();
                    }
                },
            )
        };
        let interactive = |id: ElementId, depth: usize| {
            div()
                .id(id)
                .tab_index(0)
                .h(px(ROW))
                .flex()
                .items_center()
                .gap(px(8.))
                .pl(px(8. + INDENT * depth as f32))
                .pr(px(8.))
                .rounded(metrics::RADIUS)
                .border_2()
                .border_color(transparent_black())
                .cursor_pointer()
                .hover(|s| s.bg(t.raised))
                .active(|s| s.bg(t.rule))
                .focus_visible(|s| s.border_color(t.cobalt))
        };
        match row {
            sidebar::Row::Section(name) => section_head(t, name).pt(px(18.)).into_any_element(),
            sidebar::Row::Folder {
                key,
                name,
                depth,
                open,
            } => {
                let remote = key.strip_prefix("r/").filter(|_| depth == 0).map(|name| {
                    side_menu::Target::RemoteName {
                        name: name.to_owned(),
                    }
                });
                let row = interactive(
                    ElementId::NamedInteger("side-folder".into(), ix as u64),
                    depth,
                );
                match remote {
                    Some(target) => menu(row, target),
                    None => row,
                }
            }
            .text_color(t.muted)
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                if e.modifiers().control {
                    return;
                }
                if !this.closed.remove(&key) {
                    this.closed.insert(key.clone());
                }
                cx.notify();
            }))
            .child(
                icon(
                    if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    12.,
                )
                .text_color(t.muted),
            )
            .child(div().truncate().child(name))
            .into_any_element(),
            sidebar::Row::Ref {
                name,
                full,
                target,
                depth,
                swatch,
                current,
                note,
            } => {
                let open = sidebar::open_action(swatch, &full, current, &shared.locals);
                let in_list = self.history.row_of(&target).is_some();
                let mark = div().w(px(18.)).h(px(5.)).flex_none().rounded(px(2.));
                let mark = match swatch {
                    Swatch::Line(i) => mark.bg(t.lane_ink(i).line),
                    Swatch::Missing => mark.border_1().border_color(t.rule),
                    Swatch::Remote => mark.border_1().border_color(t.cobalt),
                    Swatch::Tag => mark.border_1().border_color(t.muted),
                };
                let menu_target = match swatch {
                    Swatch::Line(_) | Swatch::Missing => side_menu::Target::Local {
                        name: full.clone(),
                        current,
                    },
                    Swatch::Remote => side_menu::Target::Remote {
                        name: full.clone(),
                        open: open.clone(),
                    },
                    Swatch::Tag => side_menu::Target::Tag {
                        name: full.clone(),
                        push_to: shared.push_to.clone(),
                    },
                };
                menu(
                    interactive(ElementId::NamedInteger("side-ref".into(), ix as u64), depth),
                    menu_target,
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.modifiers().control {
                        return;
                    }
                    if event.click_count() >= 2
                        && let Some(open) = open.clone()
                    {
                        this.open_ref(open);
                        return;
                    }
                    if this.select_commit(target, cx) {
                        let focus = this.history_focus(cx);
                        window.focus(&focus, cx);
                    }
                }))
                .when(!in_list, |d| {
                    d.tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Not in the current list")
                            .build(window, cx)
                    })
                })
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if in_list { t.text } else { t.faint })
                        .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(name),
                )
                .when_some(note, |d, note| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(type_scale::SMALL_SIZE))
                            .text_color(t.faint)
                            .child(note),
                    )
                })
                .into_any_element()
            }
            sidebar::Row::Stash { index, message } => menu(
                div().id(ElementId::NamedInteger("side-stash".into(), ix as u64)),
                side_menu::Target::Stash { index },
            )
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .child(
                div()
                    .flex_none()
                    .font(fonts::mono())
                    .text_size(px(type_scale::SMALL_SIZE))
                    .text_color(t.faint)
                    .child(format!("stash@{{{index}}}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.muted)
                    .child(message),
            )
            .into_any_element(),
        }
    }

    fn filter_bar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let o = self.opts.clone();
        let all = o.scope == LogScope::AllBranches;
        let with = |f: fn(&mut LogOptions)| {
            let mut next = o.clone();
            f(&mut next);
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.set_filter(next.clone(), cx)
            })
        };
        div()
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(16.))
            .border_b_1()
            .border_color(t.rule)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(t.muted)
                    .child("Show")
                    .child(
                        div()
                            .flex()
                            .rounded(metrics::RADIUS)
                            .border_1()
                            .border_color(t.rule)
                            .overflow_hidden()
                            .child(
                                segment(t, "show-all", "All branches", all)
                                    .on_click(with(|o| o.scope = LogScope::AllBranches)),
                            )
                            .child(
                                segment(t, "show-current", "Current branch", !all)
                                    .on_click(with(|o| o.scope = LogScope::CurrentBranch)),
                            ),
                    ),
            )
            .child(
                checkbox(
                    t,
                    "remote-branches",
                    "Remote branches",
                    o.include_remotes,
                    all,
                )
                .when(all, |d| {
                    d.on_click(with(|o| o.include_remotes = !o.include_remotes))
                }),
            )
            .child(
                checkbox(
                    t,
                    "first-parent",
                    "First parent only",
                    o.first_parent_only,
                    true,
                )
                .on_click(with(|o| o.first_parent_only = !o.first_parent_only)),
            )
    }

    fn column_header(&self, t: &Theme) -> impl IntoElement {
        let graph_w = graph::column_width(self.history.max_width());
        let head = |w: Option<f32>, text: &'static str| {
            let d = div().child(text);
            match w {
                Some(w) => d.w(px(w)).flex_none(),
                None => d.flex_1(),
            }
        };
        div()
            .h(metrics::ROW_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .pr(px(17.))
            .border_b_1()
            .border_color(t.rule)
            .font(fonts::heading())
            .text_size(px(type_scale::SMALL_SIZE))
            .text_color(t.faint)
            .child(head(Some(graph_w + 1.), "GRAPH").pl(px(17.)))
            .child(head(None, "DESCRIPTION"))
            .child(head(Some(AUTHOR_W), "AUTHOR"))
            .child(head(Some(DATE_W), "DATE"))
            .child(head(Some(SHA_W), "COMMIT"))
    }

    fn commit_target(&self, t: &Theme) -> CommitTarget {
        let (branch, ink) = match &self.head {
            Some(Head::Branch { name, target }) => (
                name.clone(),
                Some(
                    t.lane_ink(self.tip_inks.get(target).copied().unwrap_or(0))
                        .line,
                ),
            ),
            Some(Head::Unborn { name }) => (name.clone(), Some(t.lane_ink(0).line)),
            Some(Head::Detached { target }) => {
                (format!("Detached at {}", target.to_hex_with_len(7)), None)
            }
            None => (String::new(), None),
        };
        CommitTarget {
            identity: self.identity.clone(),
            branch,
            ink,
            staged: 0,
            head_message: self.head_message.clone(),
            push_unavailable: toolbar::push_after_commit(&self.facts()).err(),
            pushed_to: toolbar::head_is_pushed(&self.facts()),
        }
    }

    fn status_bar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let head_ink = match &self.head {
            Some(Head::Branch { target, .. } | Head::Detached { target }) => {
                self.tip_inks.get(target).copied().unwrap_or(0)
            }
            _ => 0,
        };
        let (branch, tracking) = match &self.head {
            Some(Head::Branch { name, .. }) => {
                let tracking = match self.head_branch().and_then(|b| b.upstream.as_ref()) {
                    Some(up) => {
                        let remote = up.name.trim_start_matches("refs/remotes/");
                        match (up.ahead, up.behind) {
                            (0, 0) => format!("Up to date with {remote}"),
                            (a, 0) => format!("{a} ahead of {remote}"),
                            (0, b) => format!("{b} behind {remote}"),
                            (a, b) => format!("{a} ahead, {b} behind {remote}"),
                        }
                    }
                    None => "No upstream branch".to_owned(),
                };
                (name.clone(), tracking)
            }
            Some(Head::Unborn { name }) => (name.clone(), "No commits yet".to_owned()),
            Some(Head::Detached { target }) => (
                format!("Detached at {}", target.to_hex_with_len(7)),
                String::new(),
            ),
            None => (String::new(), String::new()),
        };
        div()
            .h(metrics::STATUSBAR_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(18.))
            .px(px(14.))
            .border_t_1()
            .border_color(t.rule)
            .bg(t.side)
            .text_size(px(12.5))
            .text_color(t.muted)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(t.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!branch.is_empty(), |d| {
                        d.child(
                            div()
                                .w(px(14.))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(t.lane_ink(head_ink).line),
                        )
                    })
                    .child(branch),
            )
            .children(toolbar::state_label(self.repo_state).map(|label| {
                div()
                    .flex_none()
                    .text_color(t.link)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label)
            }))
            .child(tracking)
            .child(div().flex_1())
            .map(|d| match &self.job {
                Some((op, progress)) => d.child(job_progress(
                    t,
                    job_progress::verb(op),
                    progress.as_ref(),
                    cx.listener(|this, _: &ClickEvent, _, _| this.service.cancel_job()),
                )),
                None => d.child(self.history_status(t)),
            })
            .child(
                div()
                    .id("toggle-log")
                    .tab_index(0)
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(metrics::RADIUS)
                    .border_2()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(t.cobalt))
                    .cursor_pointer()
                    .when(self.log.is_some(), |d| d.text_color(t.text).bg(t.raised))
                    .hover(|s| s.bg(t.raised))
                    .active(|s| s.bg(t.rule))
                    .child("Command log")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_log(cx))),
            )
    }

    /// Right side of the status bar: loading progress or the commit count.
    fn history_status(&self, t: &Theme) -> Div {
        let h = &self.history;
        let (text, color) = if self.history_error.is_some() {
            ("History failed to load".to_owned(), t.del_fg)
        } else if !h.complete && h.is_empty() {
            ("Loading history…".to_owned(), t.muted)
        } else if !h.complete {
            (
                format!("Loading history · {} commits", thousands(h.len())),
                t.muted,
            )
        } else if h.is_empty() && self.refs.is_empty() {
            ("No commits".to_owned(), t.faint)
        } else {
            let n = h.len();
            (
                format!("{} commit{}", thousands(n), if n == 1 { "" } else { "s" }),
                t.faint,
            )
        };
        div().flex_none().text_color(color).child(text)
    }
}

/// A `raised` placeholder bar for skeleton rows.
fn bar(t: &Theme, width: DefiniteLength) -> Div {
    div().w(width).h(px(10.)).rounded(px(3.)).bg(t.raised)
}

fn try_again(t: &Theme, cx: &mut Context<RepoView>) -> Stateful<Div> {
    div()
        .id("try-again")
        .tab_index(0)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(metrics::RADIUS)
        .bg(t.raised)
        .border_1()
        .border_color(t.rule)
        .text_color(t.text)
        .cursor_pointer()
        .hover(|s| s.bg(t.rule))
        .focus_visible(|s| s.border_color(t.cobalt))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.reload();
            cx.notify();
        }))
        .child("Try again")
}

/// Error text under a state's headline: mono, `faint`, at most 3 lines.
fn error_detail(t: &Theme, err: &str) -> Div {
    div()
        .w(px(560.))
        .max_h(px(54.))
        .overflow_hidden()
        .text_center()
        .font(fonts::mono())
        .text_size(px(type_scale::SMALL_SIZE))
        .text_color(t.faint)
        .child(err.to_owned())
}

impl RepoView {
    /// The 36px strip above the column heads: an unborn HEAD, or a walk that
    /// failed after some rows arrived.
    fn notice(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.history.is_empty() {
            return None;
        }
        let strip = || {
            div()
                .h(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(16.))
                .bg(t.raised)
                .border_b_1()
                .border_color(t.rule)
                .text_color(t.muted)
        };
        if let Some(err) = &self.history_error {
            return Some(
                strip()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("History stopped loading: {err}")),
                    )
                    .child(try_again(t, cx)),
            );
        }
        match &self.head {
            Some(Head::Unborn { name }) => Some(strip().child(format!(
                "You're on {name}, which has no commits yet. Other branches are shown below."
            ))),
            _ => None,
        }
    }

    /// The list, or the loading, empty or error state in its place.
    fn history_body(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let h = &self.history;
        if !h.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .child(self.list.clone())
                .into_any_element();
        }
        let centred = || {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
        };
        let title = |text: String| {
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(text)
        };
        if let Some(err) = &self.history_error {
            return centred()
                .child(title("Couldn't read this repository's history.".into()))
                .child(error_detail(t, err))
                .child(try_again(t, cx))
                .into_any_element();
        }
        if !h.complete {
            let graph_w = graph::column_width(3);
            let widths = [0.62, 0.45, 0.54, 0.38, 0.58, 0.47, 0.41, 0.6];
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .pt(px(2.))
                .children(widths.iter().map(|w| {
                    div()
                        .h(metrics::ROW_HEIGHT)
                        .flex()
                        .items_center()
                        .pr(px(17.))
                        .child(
                            div()
                                .w(px(graph_w + 1.))
                                .flex_none()
                                .pl(px(17. + 18. - 4.5))
                                .child(div().size(px(9.)).rounded_full().bg(t.raised)),
                        )
                        .child(div().flex_1().child(bar(t, relative(*w))))
                        .child(
                            div()
                                .w(px(AUTHOR_W))
                                .flex_none()
                                .child(bar(t, relative(0.6))),
                        )
                        .child(div().w(px(DATE_W)).flex_none().child(bar(t, relative(0.5))))
                        .child(div().w(px(SHA_W)).flex_none().child(bar(t, relative(0.7))))
                }))
                .into_any_element();
        }
        let (headline, line) = match &self.head {
            Some(Head::Unborn { name }) if self.refs.is_empty() => (
                "No commits yet".to_owned(),
                Some(format!("Commits you make on {name} will show here.")),
            ),
            Some(Head::Unborn { name }) => (format!("{name} has no commits yet."), None),
            _ => ("No commits yet".to_owned(), None),
        };
        centred()
            .child(title(headline))
            .when_some(line, |d, line| {
                d.child(div().text_color(t.muted).child(line))
            })
            .into_any_element()
    }

    /// From and To while two commits are compared.
    fn compare_ends(&self) -> Option<(details::End, details::End)> {
        let Some(DiffSpec::Range { from, to }) = self.compare_spec() else {
            return None;
        };
        let end = |id: Oid| details::End {
            id,
            subject: self
                .history
                .row_of(&id)
                .and_then(|r| self.history.row(r))
                .map(|r| r.summary.to_owned())
                .unwrap_or_default(),
        };
        Some((end(from), end(to)))
    }

    /// Details and diff, under the list.
    fn lower(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let history = self.history.clone();
        let view = cx.entity().downgrade();
        let detail = self
            .detail
            .as_deref()
            .filter(|d| Some(d.summary.id) == self.selected);
        if let Some(err) = &self.detail_error {
            return div()
                .h(px(LOWER_HEIGHT))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .border_t_1()
                .border_color(t.rule)
                .child(div().text_color(t.text).child("Couldn't read this commit."))
                .child(error_detail(t, err));
        }
        div()
            .h(px(LOWER_HEIGHT))
            .flex_none()
            .flex()
            .border_t_1()
            .border_color(t.rule)
            .when(self.selected.is_none(), |d| {
                d.items_center()
                    .justify_center()
                    .text_color(t.muted)
                    .child("Select a commit to see its details.")
            })
            .when_some(self.compare_ends(), |d, (from, to)| {
                let view = cx.entity().downgrade();
                d.child(details::compare_pane(
                    t,
                    &from,
                    &to,
                    self.compare_files,
                    move |_, cx| {
                        view.update(cx, |this, cx| this.end_compare(cx)).ok();
                    },
                    self.files.clone(),
                ))
                .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
            })
            .when(self.selected.is_some() && self.compare.is_none(), |d| {
                d.child(details::pane(
                    t,
                    detail,
                    move |id| history.row_of(id).is_some(),
                    move |id, window, cx| {
                        view.update(cx, |this, cx| {
                            this.select_commit(id, cx);
                            let focus = this.history_focus(cx);
                            window.focus(&focus, cx);
                        })
                        .ok();
                    },
                    self.files.clone(),
                ))
                .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
            })
    }
}

impl Render for RepoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        self.dev_command(window, cx);
        if self.show_pending {
            match self.screen {
                Screen::FileStatus if self.status_loaded => {
                    self.show_pending = false;
                    self.file_status.update(cx, |v, cx| v.on_show(window, cx));
                    if std::mem::take(&mut self.focus_commit) {
                        self.file_status
                            .update(cx, |v, cx| v.focus_commit(window, cx));
                    }
                }
                Screen::FileStatus => {}
                Screen::History => {
                    self.show_pending = false;
                    let focus = self.history_focus(cx);
                    window.focus(&focus, cx);
                }
                Screen::Discarded => self.show_pending = false,
            }
        }
        let backups = discarded::for_repo(cx, &self.path);
        self.dev_restore(&backups);
        let screen = match self.screen {
            Screen::Discarded => {
                let view = cx.entity().downgrade();
                discarded::screen(&t, backups, move |backup, cx| {
                    view.update(cx, |this, _| this.service.restore(backup)).ok();
                })
            }
            Screen::FileStatus => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.file_status.clone()),
            Screen::History => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.filter_bar(&t, cx))
                .children(self.notice(&t, cx))
                .child(self.column_header(&t))
                .child(self.history_body(&t, cx))
                .when(!self.history.is_empty(), |d| d.child(self.lower(&t, cx))),
        };
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.panel)
            .children(self.banner(&t, cx))
            .children(self.op_banner(&t, cx))
            .children(self.reset_strip(&t, cx))
            // The banner and drawer take their room from the screen.
            .child(screen.overflow_hidden())
            .children(self.log.as_ref().map(|(v, _)| v.clone()))
            .child(self.status_bar(&t, cx));
        if self.screen == Screen::FileStatus {
            let target = self.commit_target(&t);
            self.file_status
                .update(cx, |v, cx| v.set_target(target, cx));
        }
        if let Some((dialog, _, needs_focus, _)) = &mut self.confirm
            && std::mem::take(needs_focus)
        {
            let focus = dialog.read(cx).initial_focus();
            window.focus(&focus, cx);
        }
        if let Some((dialog, needs_focus, _)) = &mut self.op_dialog
            && std::mem::take(needs_focus)
        {
            let focus = dialog.read(cx).initial_focus(cx);
            window.focus(&focus, cx);
        }
        let op_dialog = self.op_dialog.as_ref().map(|(d, ..)| d.clone());
        let dialog = self.confirm.as_ref().map(|(d, ..)| d.clone());
        // Dev aid (snapshot builds): FERRIS_SNAPSHOT_PROMPT shows the sign-in
        // dialog for that prompt text, as if git asked.
        if cfg!(feature = "snapshot")
            && !self.dev_prompted
            && self.status_loaded
            && let Ok(text) = std::env::var("FERRIS_SNAPSHOT_PROMPT")
        {
            self.dev_prompted = true;
            self.asker.push_test_prompt(&text);
        }
        let service = &self.service;
        let sign_in = self.asker.overlay(
            |v: &mut Self| &mut v.asker,
            || service.credential_helper(),
            window,
            cx,
        );
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .on_action(cx.listener(|this, _: &ShowFileStatus, _, cx| {
                this.show_screen(Screen::FileStatus, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ShowHistory, _, cx| this.show_screen(Screen::History, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleCommandLog, _, cx| this.toggle_log(cx)))
            .child(self.sidebar(&t, cx))
            .child(main)
            .children(op_dialog)
            .children(dialog)
            .children(sign_in)
    }
}

#[cfg(test)]
mod tests {
    use ferris_core::{AuthProblem, GitError};

    use super::{banner_message, conflict_message};

    #[test]
    fn a_stop_on_conflicts_says_how_many_and_what_next() {
        assert_eq!(
            conflict_message(1),
            "Stopped on a conflict in 1 file. Fix it, then stage it."
        );
        assert_eq!(
            conflict_message(3),
            "Stopped on conflicts in 3 files. Fix each file, then stage it."
        );
    }

    #[test]
    fn an_auth_banner_shows_the_problem_and_the_fix() {
        for (remote, problem, fix) in [
            (
                "https://github.com/a/b.git/",
                AuthProblem::HttpsRejected,
                "personal access token",
            ),
            (
                "https://gitlab.com",
                AuthProblem::HttpsNoCredentials,
                "credential.helper osxkeychain",
            ),
            ("git@github.com", AuthProblem::SshKeyRefused, "ssh-add"),
            (
                "github.com",
                AuthProblem::SshUnknownHost,
                "ssh -T git@github.com",
            ),
        ] {
            let error = GitError::AuthFailed {
                remote: remote.into(),
                problem,
            }
            .to_string();
            let banner = banner_message(&error);
            assert_eq!(banner, error, "nothing cut");
            assert!(banner.contains(fix), "{banner}");
        }
    }
}
