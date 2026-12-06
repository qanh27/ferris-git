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
    ResetMode, RowText, RowTexts, SequencerAction, StashRef,
};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gpui_kit::base::input::{InputEvent, InputState};

use crate::actions::{
    JumpToCommit, ShowFileStatus, ShowHistory, ShowRepoSettings, ToggleCommandLog,
};
use crate::assets::icon;
use crate::dialogs::confirm::{ConfirmDialog, ConfirmEvent};
use crate::dialogs::op_dialog::{DialogKind, OpDialog, OpDialogEvent};
use crate::dialogs::rebase_dialog::{RebaseDialog, RebaseDialogEvent};
use crate::dialogs::sign_in::Asker;
use crate::fonts;
use crate::format::{now_secs, relative_date, thousands};
use crate::menus::commit_menu;
use crate::menus::side_menu;
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::blame_view::{BlameEvent, BlameView};
use crate::views::command_log::{CommandLogEvent, CommandLogView, details, details_text};
use crate::views::commit_form::CommitTarget;
use crate::views::details;
use crate::views::diff_view::DiffView;
use crate::views::discarded;
use crate::views::file_history::{FileHistoryEvent, FileHistoryView};
use crate::views::file_status::{FileStatusEvent, FileStatusView};
use crate::views::graph::{self, Station};
use crate::views::repo_settings::{RepoSettingsEvent, RepoSettingsView};
use crate::views::search_view::{SearchEvent, SearchView};
use crate::views::sidebar::{self, Swatch};
use crate::views::toolbar::{self, Command, RepoFacts};
use crate::widgets::controls::{checkbox, segment};
use crate::widgets::job_progress::{self, job_progress};
use crate::widgets::op_banner;
use crate::widgets::virtual_list::{ListEvent, RowRenderer, VirtualList};

mod history_rows;
mod panes;

use history_rows::*;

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
    /// This repository's issue-tracker link rules changed.
    IssueLinks(Vec<crate::issue_links::IssueLink>),
}

impl EventEmitter<RepoViewEvent> for RepoView {}

/// The screen a repository tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    FileStatus,
    History,
    Discarded,
    /// One file's commits (Log Selected…).
    FileHistory,
    /// Who last changed each line of a file (Annotate Selected…).
    Blame,
    /// Commits matching a message, author, id, path or content.
    Search,
    /// Remotes, identity and the config file.
    Settings,
}

impl RepoView {
    /// The tab is closing: stop its background work. Returns whether writes
    /// are still to finish, whose events (backups to keep) must be heard.
    pub fn close(&self) -> bool {
        self.service.shut_down();
        self.is_writing()
    }

    /// A write is queued or running; its events are still to come.
    pub fn is_writing(&self) -> bool {
        self.service.is_writing()
    }

    /// A dialog is open over this tab: closing the tab under it would
    /// drop what it is asking (a discard to confirm, a sign-in).
    pub fn has_dialog(&self) -> bool {
        self.confirm.is_some()
            || self.op_dialog.is_some()
            || self.rebase_dialog.is_some()
            || self.asker.is_open()
    }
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
    /// Confirms asked while one was open (a checkout blocked behind a
    /// queued discard, say): shown in turn, never in its place.
    confirm_queue: std::collections::VecDeque<(Entity<ConfirmDialog>, Pending)>,
    /// The open toolbar dialog (Pull, Push, New branch, Stash), and whether
    /// it still needs focus.
    op_dialog: Option<(Entity<OpDialog>, bool, Subscription)>,
    /// The interactive rebase dialog; `bool` as for `op_dialog`.
    rebase_dialog: Option<(Entity<RebaseDialog>, bool, Subscription)>,
    /// Reading the commits for it; replacing it cancels an older read.
    rebase_loading: Task<()>,
    /// History's Jump field; made on first render (it needs the window).
    jump: Option<(Entity<InputState>, Subscription)>,
    /// Focus the Jump field on the next render.
    jump_focus: bool,
    jumping: Task<()>,
    repo_settings: Option<(Entity<RepoSettingsView>, Subscription)>,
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
    /// The command log's version the open drawer shows.
    log_version: Option<u64>,
    /// Who commits here, read when the tab opens and on refresh.
    identity: Option<(String, String)>,
    /// The last commit's message, for Amend; read when refs change.
    head_message: Option<String>,
    _file_status_events: Subscription,
    file_history: Entity<FileHistoryView>,
    /// The screen File history goes back to.
    history_back: Screen,
    _file_history_events: Subscription,
    blame: Entity<BlameView>,
    _blame_events: Subscription,
    /// Made the first time Search opens (its field needs the window).
    search: Option<(Entity<SearchView>, Subscription)>,
    name: SharedString,
    service: RepoService,
    /// The History filters.
    opts: LogOptions,
    head: Option<Head>,
    refs: Arc<Vec<RefInfo>>,
    stashes: Arc<Vec<StashInfo>>,
    submodules: Arc<Vec<ferris_core::SubmoduleInfo>>,
    worktrees: Arc<Vec<ferris_core::WorktreeInfo>>,
    /// Files locked on the LFS server; asked for on open and after lock,
    /// fetch and pull ops, not on every refresh.
    lfs_locks: Arc<Vec<ferris_core::LfsLock>>,
    locks_asked: bool,
    locks_task: Task<()>,
    /// This repository's issue-link rules, compiled; rebuilt when they change.
    linker: std::cell::RefCell<(
        Vec<crate::issue_links::IssueLink>,
        Rc<crate::issue_links::Linker>,
    )>,
    /// Line ink of each local branch tip that is in the list.
    tip_inks: HashMap<Oid, usize>,
    /// Sidebar folders the user opened or closed.
    toggled: HashSet<String>,
    /// Scroll positions of the sidebar's refs, the error banner's details
    /// and Recently discarded, which their scrollbars follow.
    /// The sidebar's refs: only rows in view are built (4,726 remote
    /// branches cost ~170 MB when every row was).
    sidebar_list: ListState,
    /// The rows the list was last told about, to splice only what changed
    /// and keep the scroll position.
    sidebar_rows: Rc<Vec<sidebar::Row>>,
    /// One per row; `None` for rows that aren't Tab stops (headings,
    /// stashes). Kept so Tab can reach rows that aren't drawn yet.
    sidebar_row_focus: Vec<Option<FocusHandle>>,
    /// What `sidebar_rows` was built from.
    sidebar_key: Option<panes::SidebarKey>,
    banner_scroll: ScrollHandle,
    /// The commit message and its details, when they are taller than the pane.
    details_scroll: ScrollHandle,
    discarded_scroll: ScrollHandle,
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
                VirtualList::new(
                    "history",
                    Rc::new(|_, _, _, _| div().into_any_element()),
                    cx,
                )
                .extendable()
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
            let this = cx.weak_entity();
            let file_menu: crate::widgets::virtual_list::RowMenu = Rc::new(move |ix, cx: &App| {
                this.upgrade()
                    .map(|v| v.read(cx).file_menu(ix, cx))
                    .unwrap_or_default()
            });
            let files = cx.new(|cx| {
                VirtualList::new("changed-files", details::file_rows(Rc::default()), cx)
                    .with_menu(file_menu)
            });
            let file_selection =
                cx.subscribe(&files, |this: &mut Self, _, event: &ListEvent, cx| {
                    if let ListEvent::Selected(ix) = event {
                        this.show_file(*ix, cx);
                    }
                });
            let read_blob = Arc::new(service.blob_reader());
            let read_merge = Arc::new(service.conflict_merge_reader());
            let read_lfs = Arc::new(service.lfs_paths_reader());
            let file_status = cx.new(|cx| {
                FileStatusView::new(path.clone(), read_blob.clone(), cx)
                    .with_merge(read_merge)
                    .with_lfs(read_lfs)
            });
            let file_status_events = cx.subscribe(
                &file_status,
                |this: &mut Self, _, event: &FileStatusEvent, cx| match event {
                    FileStatusEvent::Run(op) => this.service.run_op(op.clone()),
                    FileStatusEvent::Commit { options, push } => {
                        this.push_after_commit = *push;
                        this.service.run_op(GitOp::Commit(options.clone()));
                    }
                    FileStatusEvent::Discard(what) => this.ask_discard(what.clone(), cx),
                    FileStatusEvent::SaveResolved { path, content } => {
                        this.save_resolved(path.clone(), content.clone())
                    }
                    FileStatusEvent::Failed(message) => this.fail(message.clone(), cx),
                    FileStatusEvent::LoadDiff(spec) => this.load_diff(spec.clone(), cx),
                },
            );
            let read_log = service.file_log_reader();
            let read_diff = service.diff_reader();
            let file_history = cx.new(|cx| {
                FileHistoryView::new(
                    Arc::new(read_log),
                    Arc::new(read_diff),
                    read_blob.clone(),
                    cx,
                )
            });
            let file_history_events = cx.subscribe(
                &file_history,
                |this: &mut Self, _, event: &FileHistoryEvent, cx| match event {
                    FileHistoryEvent::Back => this.show_screen(this.history_back, cx),
                    FileHistoryEvent::ShowCommit(id) => this.show_commit(*id, cx),
                    FileHistoryEvent::Failed(message) => this.fail(message.clone(), cx),
                },
            );
            let read_blame = service.blame_reader();
            let blame = cx.new(|cx| BlameView::new(Arc::new(read_blame), cx));
            let blame_events = cx.subscribe(
                &blame,
                |this: &mut Self, _, event: &BlameEvent, cx| match event {
                    BlameEvent::Back => this.show_screen(this.history_back, cx),
                    BlameEvent::ShowCommit(id) => this.show_commit(*id, cx),
                    BlameEvent::Failed(message) => this.fail(message.clone(), cx),
                },
            );
            let screen = initial_screen();
            if screen == Screen::FileHistory
                && let Ok(file) = std::env::var("FERRIS_FILE")
            {
                file_history.update(cx, |v, cx| v.open(file.into(), cx));
            }
            if screen == Screen::Blame
                && let Ok(file) = std::env::var("FERRIS_FILE")
            {
                blame.update(cx, |v, cx| v.open(file.into(), None, cx));
            }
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
                confirm_queue: Default::default(),
                banner: None,
                dev_restored: false,
                dev_opened: false,
                op_dialog: None,
                rebase_dialog: None,
                rebase_loading: Task::ready(()),
                jump: None,
                jump_focus: false,
                jumping: Task::ready(()),
                repo_settings: None,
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
                log_version: None,
                identity: service.identity(),
                head_message: service.head_message().ok().flatten(),
                _file_status_events: file_status_events,
                file_history,
                history_back: Screen::History,
                _file_history_events: file_history_events,
                blame,
                _blame_events: blame_events,
                search: None,
                diff: cx.new(|cx| DiffView::new(read_blob, cx)),
                path,
                name,
                service,
                opts: history_options(),
                head: None,
                refs: Arc::default(),
                stashes: Arc::default(),
                submodules: Arc::default(),
                worktrees: Arc::default(),
                lfs_locks: Arc::default(),
                locks_asked: false,
                locks_task: Task::ready(()),
                linker: Default::default(),
                tip_inks: HashMap::new(),
                toggled: HashSet::new(),
                // One extra item: the space under the last row.
                sidebar_list: ListState::new(1, ListAlignment::Top, px(260.)),
                sidebar_rows: Rc::default(),
                sidebar_row_focus: Vec::new(),
                sidebar_key: None,
                banner_scroll: ScrollHandle::new(),
                details_scroll: ScrollHandle::new(),
                discarded_scroll: ScrollHandle::new(),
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
            Screen::FileHistory => Some(self.file_history.read(cx).list_focus(cx)),
            Screen::Blame => Some(self.blame.read(cx).list_focus(cx)),
            // The field takes focus on show; see `render`.
            Screen::Search | Screen::Settings => None,
        }
    }

    /// Every discard goes through here: it opens the confirm dialog, and
    /// only its Confirmed runs the discard.
    fn ask_discard(&mut self, what: Discard, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| ConfirmDialog::discard(&what, cx));
        self.confirm_then(dialog, Pending::Discard(what), cx);
    }

    /// Show a confirm dialog; only its Confirmed runs `pending`.
    /// The built-in merge's Save. The one discard without a dialog: the
    /// person chose a side for every conflict, and the file as it was goes
    /// to Recently discarded first.
    fn save_resolved(&self, path: PathBuf, content: String) {
        self.service.discard(Discard::Resolved { path, content });
    }

    fn confirm_then(
        &mut self,
        dialog: Entity<ConfirmDialog>,
        pending: Pending,
        cx: &mut Context<Self>,
    ) {
        if self.confirm.is_some() {
            self.confirm_queue.push_back((dialog, pending));
            return;
        }
        let sub = cx.subscribe(&dialog, |this, _, event: &ConfirmEvent, cx| {
            let Some((_, pending, _, _)) = this.confirm.take() else {
                return;
            };
            if matches!(pending, Pending::Discard(_)) {
                // Back to the file lists.
                this.show_pending = this.screen == Screen::FileStatus;
            }
            if *event != ConfirmEvent::Confirmed
                && matches!(pending, Pending::Discard(Discard::Lines(_)))
            {
                // Nothing changed: the diff's lines can be used again.
                this.file_status
                    .update(cx, |v, cx| v.diff_still_current(cx));
            }
            if *event == ConfirmEvent::Confirmed {
                match pending {
                    Pending::Discard(what) => this.service.discard(what),
                    Pending::StashCheckout(op) => this.service.stash_then_switch(op),
                    Pending::ForcePush(op) => this.start(op, cx),
                    Pending::Run(op) => this.service.run_op(op),
                }
            }
            if let Some((next, pending)) = this.confirm_queue.pop_front() {
                this.confirm_then(next, pending, cx);
            }
            cx.notify();
        });
        self.confirm = Some((dialog, pending, true, sub));
        cx.notify();
    }

    /// A checkout was blocked by local changes: offer to stash them.
    fn ask_stash_checkout(&mut self, op: GitOp, paths: &[PathBuf], cx: &mut Context<Self>) {
        let branch = op
            .switches_to(&self.service.remotes())
            .unwrap_or_default()
            .to_owned();
        let dialog = cx.new(|cx| ConfirmDialog::stash_and_checkout(&branch, paths, cx));
        self.confirm_then(dialog, Pending::StashCheckout(op), cx);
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
        let remotes = self.service.remotes();
        if let Some(open) = sidebar::open_action(swatch, &full, current, &locals, &remotes) {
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
            self.log_version = None;
            self.refresh_log(cx);
        }
        cx.notify();
    }

    fn refresh_log(&mut self, cx: &mut Context<Self>) {
        // Called after every service event, progress ticks included: copy
        // the log (up to 500 runs) only when something was logged.
        let version = self.service.command_log_version();
        if let Some((view, _)) = &self.log
            && self.log_version != Some(version)
        {
            self.log_version = Some(version);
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
        let id = row.id;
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
        let mut entries = commit_menu::entries(&target);
        entries.extend(crate::windows::custom_actions::entries(
            &crate::settings::get(cx).custom_actions,
            Some(target.id.to_string()),
            None,
        ));
        crate::menus::side_menu::show_entries(entries, position, window, cx);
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
        // Text is cached for rows near the screen, where these commits are.
        match self.row_text(id) {
            Some(text) => format!("{short} {}", text.summary),
            None => short,
        }
    }

    /// A commit's row text, asking for it when it isn't cached (it is
    /// evicted after ~8,000 other rows); `RowTextLoaded` follows.
    fn row_text(&self, id: Oid) -> Option<RowText> {
        let texts = self.service.row_texts();
        let text = texts.get(&id);
        if text.is_none() {
            texts.request([id]);
        }
        text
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
                self.confirm_then(
                    dialog,
                    Pending::Run(GitOp::CheckoutCommit { commit: id }),
                    cx,
                );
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
        match action {
            SequencerAction::Abort => {
                let (question, note, button) = op_banner::abort_wording(sequence);
                self.ask(question, note, button, op, cx);
            }
            // Skip resets the working tree to before this commit: conflict
            // fixes made so far go with it.
            SequencerAction::Skip => self.ask(
                "Skip this commit?".to_owned(),
                "Its changes are left out, and any conflicts you've fixed in it are lost."
                    .to_owned(),
                "Skip Commit",
                op,
                cx,
            ),
            SequencerAction::Continue => self.service.run_op(op),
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
                            .track_scroll(&self.banner_scroll)
                            .child(crate::widgets::controls::scrollbar(t, &self.banner_scroll))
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
                // Push and Pull work with a remote upstream; a local one
                // (`branch.<name>.remote = .`) is only shown in the sidebar.
                .and_then(|u| {
                    let short = u.name.strip_prefix("refs/remotes/")?.to_owned();
                    Some((short, u.ahead, u.behind))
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
            SideAction::DeleteRemoteBranch(full) => {
                let remotes = self.service.remotes();
                let Some((remote, name)) = ferris_core::split_remote_branch(&full, &remotes) else {
                    return;
                };
                let tip = self
                    .refs
                    .iter()
                    .find(|r| {
                        matches!(r.kind, RefKind::RemoteBranch { .. }) && r.short_name == full
                    })
                    .map(|r| r.target.to_hex_with_len(7).to_string());
                let back = tip.map_or(String::new(), |id| {
                    format!(" Its commits stay here at {id}, so pushing that puts it back.")
                });
                let (remote, name) = (remote.to_owned(), name.to_owned());
                self.ask(
                    format!("Delete {name} from {remote}?"),
                    format!("The branch goes for everyone who uses {remote}.{back}"),
                    "Delete from remote",
                    GitOp::DeleteRemoteBranch { remote, name },
                    cx,
                );
            }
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
        self.confirm_then(dialog, Pending::Run(op), cx);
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
        // `search:<text>` opens Search and searches messages for the text.
        // `add-submodule:` opens the Add Submodule dialog.
        // `add-worktree:` opens the Add Worktree dialog.
        if command == "add-worktree:" {
            self.dev_commanded = true;
            self.add_worktree(window, cx);
            return;
        }
        // `custom:<name>` runs that custom action on HEAD.
        if let Some(name) = command.strip_prefix("custom:") {
            self.dev_commanded = true;
            let sha = match &self.head {
                Some(Head::Branch { target, .. } | Head::Detached { target }) => {
                    Some(target.to_string())
                }
                _ => None,
            };
            let action = crate::actions::RunCustomAction {
                name: name.to_owned(),
                sha,
                file: None,
            };
            self.run_custom_action(&action, cx);
            return;
        }
        // `git-flow:` opens Git Flow (set up, or its next step).
        if command == "git-flow:" {
            self.dev_commanded = true;
            self.git_flow(window, cx);
            return;
        }
        if command == "add-submodule:" {
            self.dev_commanded = true;
            self.add_submodule(window, cx);
            return;
        }
        // `merge:<path>` opens the built-in merge on a conflicted file.
        if let Some(path) = command.strip_prefix("merge:") {
            self.dev_commanded = true;
            self.show_screen(Screen::FileStatus, cx);
            self.file_status
                .update(cx, |v, cx| v.dev_merge(path.into(), cx));
            return;
        }
        // `settings:` opens Repository Settings.
        if command == "settings:" {
            self.dev_commanded = true;
            self.open_repo_settings(window, cx);
            return;
        }
        // `jump:<text>` jumps to a commit, as typed in the Jump field.
        if let Some(text) = command.strip_prefix("jump:") {
            self.dev_commanded = true;
            let input = self.jump_input(window, cx);
            input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
            self.jump_to(text.to_owned(), cx);
            return;
        }
        // `rebase-i:<rev>` opens the interactive rebase dialog after <rev>.
        if let Some(rev) = command.strip_prefix("rebase-i:") {
            self.dev_commanded = true;
            match Oid::from_hex(rev.as_bytes()) {
                Ok(base) => self.open_rebase(base, window, cx),
                Err(_) => self.fail(format!("rebase-i: needs a full commit id, not {rev}"), cx),
            }
            return;
        }
        // `rebase:<onto>` asks to rebase the current branch.
        if let Some(onto) = command.strip_prefix("rebase:") {
            self.dev_commanded = true;
            self.ask_rebase(onto.to_owned(), cx);
            return;
        }
        // `ignore:<path>` opens the Ignore dialog for a tracked file.
        // `apply-patch:<absolute path>` opens Apply Patch on that file.
        if let Some(file) = command.strip_prefix("apply-patch:") {
            self.dev_commanded = true;
            let mail = std::fs::read(file).is_ok_and(|b| b.starts_with(b"From "));
            let file = PathBuf::from(file);
            self.open_op_dialog(DialogKind::ApplyPatch { file, mail }, window, cx);
            return;
        }
        // `status:` shows File Status; `lfs-track:<path>` opens Track with LFS.
        if command == "status:" {
            self.dev_commanded = true;
            self.show_screen(Screen::FileStatus, cx);
            return;
        }
        if let Some(path) = command.strip_prefix("lfs-track:") {
            self.dev_commanded = true;
            self.show_screen(Screen::FileStatus, cx);
            self.track_lfs(path.into(), window, cx);
            return;
        }
        if let Some(path) = command.strip_prefix("ignore:") {
            self.dev_commanded = true;
            self.file_action(FileAction::Ignore(path.into(), true), window, cx);
            return;
        }
        if let Some(text) = command.strip_prefix("search:") {
            self.dev_commanded = true;
            self.open_search(window, cx);
            if let Some((search, _)) = &self.search {
                let text = text.to_owned();
                search.update(cx, |v, cx| v.search_for(text, window, cx));
            }
            return;
        }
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
                    self.ask_discard(
                        Discard::TakeSide {
                            paths: vec![path],
                            side: crate::resolve::git_side(choice, rebasing),
                        },
                        cx,
                    );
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
            Ok(other) if other.starts_with("side-delete-remote:") => {
                let name = other.trim_start_matches("side-delete-remote:").to_owned();
                window.focus(&self.sidebar_focus, cx);
                window.dispatch_action(Box::new(crate::actions::DeleteRemoteBranch { name }), cx);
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
    /// A write failed or stopped on conflicts. Writes queue, so it may not
    /// be the one last asked for: only what waited on that op is undone (a
    /// commit queued behind a failed push keeps its form and its push).
    /// With no op named, the running job and any commit are taken to be it.
    fn op_failed(&mut self, op: Option<&GitOp>, cx: &mut Context<Self>) {
        if op.is_none() || op == self.job.as_ref().map(|(running, _)| running) {
            self.job = None;
        }
        if op.is_none_or(GitOp::is_network) {
            self.asker.dismiss();
            self.asker.forget_login();
        }
        if op.is_none_or(|op| matches!(op, GitOp::Commit(_))) {
            // A failed commit pushes nothing.
            self.push_after_commit = false;
            self.file_status.update(cx, |v, cx| v.commit_failed(cx));
        }
    }

    fn start(&mut self, op: GitOp, cx: &mut Context<Self>) {
        if op.is_network() {
            self.job = Some((op.clone(), None));
        }
        self.service.run_op(op);
        cx.notify();
    }

    fn ask_force_push(&mut self, op: GitOp, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| ConfirmDialog::force_push(&op, cx));
        self.confirm_then(dialog, Pending::ForcePush(op), cx);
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
        let Some(id) = self.history.row(row).map(|r| r.id) else {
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
        let Some(id) = self.history.row(row).map(|r| r.id) else {
            return;
        };
        if self.selected != Some(id) {
            // Selecting another commit ends a comparison.
            if self.compare.take().is_some() {
                self.compare_files = None;
                self.refresh_rows(cx);
            }
            // Each commit's message starts at its top.
            self.details_scroll.set_offset(point(px(0.), px(0.)));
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
    pub fn file_action(&mut self, action: FileAction, window: &mut Window, cx: &mut Context<Self>) {
        let tool = || crate::settings::get(cx).tools.diff_and_merge.clone();
        match action {
            FileAction::DiffTool(path, change) => self.service.run_op(GitOp::DiffTool {
                path,
                change,
                tool: tool(),
            }),
            FileAction::MergeTool(path) => {
                self.service.run_op(GitOp::MergeTool { path, tool: tool() })
            }
            FileAction::Reset(path, source) => {
                let dialog = cx.new(|cx| ConfirmDialog::reset_file(&path, source, cx));
                let what = Discard::FromCommit { path, source };
                self.confirm_then(dialog, Pending::Discard(what), cx);
            }
            FileAction::Stage(path) => self.service.run_op(GitOp::Stage { paths: vec![path] }),
            FileAction::Unstage(path) => {
                // A staged rename unstages both of its paths; the new one
                // alone would leave the old path's deletion staged.
                let from = self.file_status.read(cx).staged_rename_source(&path);
                let paths = std::iter::once(path).chain(from).collect();
                self.service.run_op(GitOp::Unstage { paths });
            }
            FileAction::Discard(path, untracked) => {
                let (tracked, untracked) = if untracked {
                    (vec![], vec![path])
                } else {
                    (vec![path], vec![])
                };
                self.ask_discard(Discard::Files { tracked, untracked }, cx);
            }
            FileAction::StopTracking(path) => {
                let dialog = cx.new(|cx| ConfirmDialog::stop_tracking(&path, cx));
                let op = GitOp::StopTracking { paths: vec![path] };
                self.confirm_then(dialog, Pending::Run(op), cx);
            }
            FileAction::Ignore(path, tracked) => {
                // Patterns use `/`, whatever the platform.
                let path = path.to_string_lossy().replace('\\', "/");
                self.open_op_dialog(DialogKind::Ignore { path, tracked }, window, cx);
            }
            FileAction::Log(path) => {
                self.remember_back();
                self.file_history.update(cx, |v, cx| v.open(path, cx));
                self.show_screen(Screen::FileHistory, cx);
            }
            FileAction::Blame(path, rev) => {
                self.remember_back();
                self.blame.update(cx, |v, cx| v.open(path, rev, cx));
                self.show_screen(Screen::Blame, cx);
            }
            // The hand edits so far go to Recently discarded first.
            FileAction::Resolve(path, side) => self.ask_discard(
                Discard::TakeSide {
                    paths: vec![path],
                    side,
                },
                cx,
            ),
        }
    }

    /// The Jump field, made the first time.
    pub(super) fn jump_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some((input, _)) = &self.jump {
            return input.clone();
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Jump to commit, branch or tag (⌘L)")
        });
        let sub = cx.subscribe(&input, |this: &mut Self, input, e: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = e {
                let text = input.read(cx).value().to_string();
                this.jump_to(text, cx);
            }
        });
        self.jump = Some((input.clone(), sub));
        input
    }

    /// Resolve `text` in the background and select its commit in History.
    fn jump_to(&mut self, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let read = self.service.resolve_reader();
        let lookup = text.clone();
        let job = cx.background_executor().spawn(async move { read(&lookup) });
        self.jumping = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| match result {
                Ok(Some(id)) => this.show_commit(id, cx),
                Ok(None) => this.fail(
                    format!("No commit, branch or tag is named {text}. Check the spelling, or type more of the commit ID."),
                    cx,
                ),
                Err(err) => this.fail(format!("Couldn't look up {text}: {err}"), cx),
            })
            .ok();
        });
    }

    /// ⌘L: show History and put the cursor in the Jump field.
    fn focus_jump(&mut self, cx: &mut Context<Self>) {
        self.show_screen(Screen::History, cx);
        self.jump_focus = true;
        cx.notify();
    }

    /// Read the commits after `base` in the background, then open the
    /// interactive rebase dialog for them (or say why not).
    pub fn open_rebase(&mut self, base: Oid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.current_branch() else {
            return;
        };
        let read = self.service.rebase_plan_reader();
        let job = cx.background_executor().spawn(async move { read(base) });
        self.rebase_loading = cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            this.update_in(cx, |this, _, cx| {
                let short = base.to_hex_with_len(7);
                match result {
                    Err(err) => this.fail(format!("Couldn't list the commits after {short}: {err}"), cx),
                    Ok(commits) if commits.is_empty() => {
                        this.fail(format!("No commits after {short} to rebase."), cx)
                    }
                    Ok(commits) if commits.iter().any(|c| c.summary.is_merge()) => this.fail(
                        format!("There are merge commits after {short}. Interactive rebase would flatten them, so it isn't offered."),
                        cx,
                    ),
                    Ok(commits) => this.show_rebase_dialog(base, branch, commits, cx),
                }
            })
            .ok();
        });
    }

    fn show_rebase_dialog(
        &mut self,
        base: Oid,
        branch: String,
        commits: Vec<ferris_core::RebaseCommit>,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| RebaseDialog::new(base, branch, commits, cx));
        let sub = cx.subscribe(&dialog, |this, _, event: &RebaseDialogEvent, cx| {
            this.rebase_dialog = None;
            if let RebaseDialogEvent::Run(op) = event {
                this.start(op.clone(), cx);
            }
            cx.notify();
        });
        self.rebase_dialog = Some((dialog, true, sub));
        cx.notify();
    }

    /// Ask, then rebase the current branch onto `onto` (a branch, or a
    /// commit id, shown short).
    /// Update (or initialize) one submodule. Moving a checkout that was
    /// moved by hand asks first: its commit is left behind, in its reflog.
    pub fn update_submodule(&mut self, path: PathBuf, init: bool, cx: &mut Context<Self>) {
        let op = GitOp::SubmoduleUpdate {
            paths: vec![path.clone()],
            init,
        };
        let moved = self
            .submodules
            .iter()
            .any(|s| s.path == path && s.state == ferris_core::SubmoduleState::Moved);
        if !moved {
            self.service.run_op(op);
            return;
        }
        let shown = path.display().to_string();
        let dialog = cx.new(|cx| {
            ConfirmDialog::ask(
                format!("Update {shown} to the recorded commit?"),
                format!(
                    "{shown} is checked out at another commit. Updating checks out the commit this repository records, so its own HEAD is detached there. The commit it is on now stays in its reflog. Uncommitted changes in it stop the update."
                ),
                "Update",
                cx,
            )
        });
        self.confirm_then(dialog, Pending::Run(op), cx);
    }

    /// This repository's issue-link rules.
    pub fn issue_links(&self, cx: &App) -> Vec<crate::issue_links::IssueLink> {
        cx.try_global::<crate::issue_links::IssueLinks>()
            .and_then(|g| g.0.get(self.path()).cloned())
            .unwrap_or_default()
    }

    /// The compiled rules, compiled again only when they changed.
    pub fn linker(&self, cx: &App) -> Rc<crate::issue_links::Linker> {
        let rules = self.issue_links(cx);
        let mut cache = self.linker.borrow_mut();
        if cache.0 != rules {
            let linker = Rc::new(crate::issue_links::Linker::new(&rules));
            *cache = (rules, linker);
        }
        cache.1.clone()
    }

    pub fn sync_submodule(&mut self, path: PathBuf) {
        self.service
            .run_op(GitOp::SubmoduleSync { paths: vec![path] });
    }

    /// Ask where to save, then write the patch there.
    pub fn create_patch(
        &mut self,
        source: ferris_service::PatchSource,
        suggested: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chosen = cx.prompt_for_new_path(self.path(), Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(dest))) = chosen.await else {
                return;
            };
            this.update(cx, |this, _| {
                this.service.run_op(GitOp::CreatePatch { source, dest })
            })
            .ok();
        })
        .detach();
    }

    /// Ask where to save `commit`'s files; the name's extension picks the
    /// format (.zip, .tar.gz or .tar).
    pub fn archive(&mut self, commit: Oid, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.path().file_name().map_or_else(
            || "archive".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let suggested = format!("{repo}-{}.zip", commit.to_hex_with_len(7));
        let chosen = cx.prompt_for_new_path(self.path(), Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(dest))) = chosen.await else {
                return;
            };
            this.update(cx, |this, _| {
                this.service.run_op(GitOp::Archive { commit, dest })
            })
            .ok();
        })
        .detach();
    }

    /// Pick a patch file, then ask how to apply it.
    pub fn apply_patch_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Apply".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(file) = paths.into_iter().next() else {
                return;
            };
            // format-patch mail starts with its "From <id>" line.
            let mail = std::fs::File::open(&file).is_ok_and(|f| {
                use std::io::Read;
                let mut head = [0u8; 5];
                f.take(5).read_exact(&mut head).is_ok() && &head == b"From "
            });
            this.update_in(cx, |this, window, cx| {
                this.open_op_dialog(DialogKind::ApplyPatch { file, mail }, window, cx)
            })
            .ok();
        })
        .detach();
    }

    pub fn track_lfs(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_string_lossy().replace('\\', "/");
        self.open_op_dialog(DialogKind::LfsTrack { path }, window, cx);
    }

    pub fn lock_file(&mut self, path: PathBuf, lock: bool) {
        self.service.run_op(if lock {
            GitOp::LfsLock { path }
        } else {
            GitOp::LfsUnlock { path, force: false }
        });
    }

    pub fn pull_lfs(&mut self) {
        self.service.run_op(GitOp::LfsPull);
    }

    pub fn push_lfs(&mut self, cx: &mut Context<Self>) {
        match self.facts().push_remote().map(str::to_owned) {
            Some(remote) => self.service.run_op(GitOp::LfsPush { remote }),
            None => self.fail(
                "There's no remote to upload LFS files to. Add one in Repository Settings."
                    .to_owned(),
                cx,
            ),
        }
    }

    /// Git Flow: set it up, or take the next step (start a branch, or
    /// finish the one checked out).
    /// Run custom action `a` off the UI thread; its output goes to the
    /// command log, and a failure to the banner.
    pub fn run_custom_action(
        &mut self,
        a: &crate::actions::RunCustomAction,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = crate::settings::get(cx)
            .custom_actions
            .iter()
            .find(|c| c.name == a.name)
            .cloned()
        else {
            self.fail(
                format!(
                    "There's no custom action named {} now. Add it again in Settings.",
                    a.name
                ),
                cx,
            );
            return;
        };
        let repo = self.path().to_path_buf();
        let (sha, file) = (a.sha.clone(), a.file.clone());
        let record = self.service.command_recorder();
        let job = cx.background_executor().spawn(async move {
            let started = std::time::SystemTime::now();
            let clock = std::time::Instant::now();
            let out = crate::windows::custom_actions::process(
                &action.command,
                &repo,
                sha.as_deref(),
                file.as_deref(),
            )
            .output();
            let line = format!("{}: {}", action.name, action.command);
            let result = match out {
                Ok(o) => {
                    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
                    record(
                        line,
                        started,
                        clock.elapsed(),
                        o.status.code(),
                        &o.stdout,
                        &stderr,
                    );
                    match o.status.success() {
                        true => Ok(()),
                        false => Err(stderr
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .map_or_else(|| o.status.to_string(), |l| l.trim().to_owned())),
                    }
                }
                Err(err) => {
                    record(line, started, clock.elapsed(), None, &[], &err.to_string());
                    Err(err.to_string())
                }
            };
            (action.name, result)
        });
        cx.spawn(async move |this, cx| {
            let (name, result) = job.await;
            this.update(cx, |this, cx| {
                if let Err(why) = result {
                    tracing::warn!("custom action {name} failed: {why}");
                    this.fail(
                        format!("{name} failed: {why}. The command log has its output."),
                        cx,
                    );
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn git_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.names_of(RefKind::LocalBranch);
        let kind = match self.service.flow_config() {
            Some(config) => DialogKind::Flow {
                config,
                current: self.current_branch(),
                existing,
            },
            None => {
                let production = ["main", "master"]
                    .into_iter()
                    .find(|b| existing.iter().any(|e| e == b))
                    .map(str::to_owned)
                    .or_else(|| self.current_branch())
                    .unwrap_or_default();
                DialogKind::FlowInit {
                    branches: existing,
                    production,
                }
            }
        };
        self.open_op_dialog(kind, window, cx);
    }

    pub fn add_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = DialogKind::Worktree {
            workdir: self.path().to_path_buf(),
            branches: self.names_of(RefKind::LocalBranch),
            checked_out: self
                .worktrees
                .iter()
                .filter_map(|w| w.branch.clone())
                .collect(),
        };
        self.open_op_dialog(kind, window, cx);
    }

    pub fn ask_remove_worktree(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| {
            ConfirmDialog::danger(
                format!("Remove the worktree at {}?", path.display()),
                "Its folder is deleted, including ignored files such as .env or build output. Git refuses if it has uncommitted changes or untracked files; its branch and commits stay.".to_owned(),
                "Remove",
                cx,
            )
        });
        self.confirm_then(dialog, Pending::Run(GitOp::WorktreeRemove { path }), cx);
    }

    /// Ask the LFS server for its locks, off the UI thread. Without git-lfs
    /// there are none to show; other failures keep the last list.
    fn load_lfs_locks(&mut self, cx: &mut Context<Self>) {
        // Dev aid (snapshot builds): `FERRIS_SNAPSHOT_LOCKS=path:owner,…`
        // shows those locks, as if the server sent them.
        if cfg!(feature = "snapshot")
            && let Ok(spec) = std::env::var("FERRIS_SNAPSHOT_LOCKS")
        {
            let locks = spec
                .split(',')
                .filter_map(|l| l.split_once(':'))
                .enumerate()
                .map(|(ix, (path, owner))| ferris_core::LfsLock {
                    id: ix.to_string(),
                    path: path.into(),
                    owner: owner.to_owned(),
                    locked_at: String::new(),
                })
                .collect();
            self.lfs_locks = Arc::new(locks);
            self.refresh_rows(cx);
            return;
        }
        let read = self.service.lfs_locks_reader();
        let job = cx.background_executor().spawn(async move { read() });
        self.locks_task = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(locks) => this.lfs_locks = Arc::new(locks),
                    Err(ferris_core::GitError::LfsNotInstalled) => this.lfs_locks = Arc::default(),
                    Err(err) => tracing::warn!("listing LFS locks failed: {err}"),
                }
                this.refresh_rows(cx);
            })
            .ok();
        });
    }

    pub fn ask_force_unlock(&mut self, path: PathBuf, owner: String, cx: &mut Context<Self>) {
        let whose = if owner.is_empty() {
            "the".to_owned()
        } else {
            format!("{owner}'s")
        };
        let dialog = cx.new(|cx| {
            ConfirmDialog::danger(
                format!("Break {whose} lock on {}?", path.display()),
                "Their files aren't changed, but they lose the lock and may find their work conflicts with yours. Ask them first if you can.".to_owned(),
                "Force Unlock",
                cx,
            )
        });
        self.confirm_then(
            dialog,
            Pending::Run(GitOp::LfsUnlock { path, force: true }),
            cx,
        );
    }

    pub fn prune_worktrees(&mut self, cx: &mut Context<Self>) {
        self.start(GitOp::WorktreePrune, cx);
    }

    pub fn add_submodule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workdir = self.path().to_path_buf();
        self.open_op_dialog(DialogKind::Submodule { workdir }, window, cx);
    }

    pub fn ask_rebase(&mut self, onto: String, cx: &mut Context<Self>) {
        let Some(branch) = self.current_branch() else {
            self.fail(
                "Check out a branch to rebase. HEAD is detached, so there is nothing to move."
                    .to_owned(),
                cx,
            );
            return;
        };
        let shown = match Oid::from_hex(onto.as_bytes()) {
            Ok(id) => id.to_hex_with_len(7).to_string(),
            Err(_) => onto.clone(),
        };
        let dialog = cx.new(|cx| {
            ConfirmDialog::ask(
                format!("Rebase {branch} onto {shown}?"),
                format!(
                    "{branch}'s own commits are replayed on top of {shown}. If one conflicts, the rebase stops so you can fix it, then continue or abort. If {branch} was pushed, the next push needs force."
                ),
                "Rebase",
                cx,
            )
        });
        self.confirm_then(dialog, Pending::Run(GitOp::Rebase { onto }), cx);
    }

    /// Show the Search screen, making it the first time.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let read = Arc::new(self.service.search_reader());
            let view = cx.new(|cx| SearchView::new(read, window, cx));
            let sub = cx.subscribe(&view, |this: &mut Self, _, e: &SearchEvent, cx| match e {
                SearchEvent::ShowCommit(id) => this.show_commit(*id, cx),
                SearchEvent::Failed(message) => this.fail(message.clone(), cx),
            });
            self.search = Some((view, sub));
        }
        self.show_screen(Screen::Search, cx);
    }

    /// Show Repository Settings, making the view the first time and
    /// reading the settings again each time.
    pub fn open_repo_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.repo_settings {
            Some((view, _)) => view.update(cx, |v, cx| v.reload(cx)),
            None => {
                let read = Arc::new(self.service.repo_settings_reader());
                let view = cx.new(|cx| RepoSettingsView::new(read, window, cx));
                let sub =
                    cx.subscribe(
                        &view,
                        |this: &mut Self, _, e: &RepoSettingsEvent, cx| match e {
                            RepoSettingsEvent::Run(op) => this.start(op.clone(), cx),
                            RepoSettingsEvent::Remove(name) => {
                                this.ask_remove_remote(name.clone(), cx)
                            }
                            RepoSettingsEvent::Failed(message) => this.fail(message.clone(), cx),
                            RepoSettingsEvent::IssueLinks(rules) => {
                                cx.emit(RepoViewEvent::IssueLinks(rules.clone()));
                                cx.notify();
                            }
                        },
                    );
                let links = self.issue_links(cx);
                view.update(cx, |v, cx| v.set_issue_links(links, cx));
                self.repo_settings = Some((view, sub));
            }
        }
        self.show_screen(Screen::Settings, cx);
    }

    fn ask_remove_remote(&mut self, name: String, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| {
            ConfirmDialog::danger(
                format!("Remove remote {name}?"),
                "Its remote branches disappear from the sidebar. The remote repository itself is not touched.".to_owned(),
                "Remove",
                cx,
            )
        });
        self.confirm_then(dialog, Pending::Run(GitOp::RemoveRemote { name }), cx);
    }

    /// The repository's config file, for Open .git/config in Editor.
    pub fn config_path(&self) -> PathBuf {
        self.service.config_path()
    }

    /// Where File history and Blame go back to: the screen they were
    /// opened from, not each other (Blame Previous Revision stays on Blame).
    fn remember_back(&mut self) {
        if !matches!(self.screen, Screen::FileHistory | Screen::Blame) {
            self.history_back = self.screen;
        }
    }

    /// Select a commit in History.
    pub fn show_commit(&mut self, id: Oid, cx: &mut Context<Self>) {
        self.show_screen(Screen::History, cx);
        if !self.select_commit(id, cx) {
            self.fail(
                format!(
                    "{} isn't in the history list. Show all branches to find it.",
                    id.to_hex_with_len(7)
                ),
                cx,
            );
        }
    }

    /// A message in the error banner.
    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.banner = Some(Banner {
            message,
            command: None,
            open: false,
            conflict: false,
        });
        cx.notify();
    }

    /// The context menu of the selected commit's file `ix`.
    fn file_menu(&self, ix: usize, cx: &App) -> Vec<crate::menus::side_menu::Entry> {
        // The details of the commit whose files are listed: until a newly
        // selected commit's details arrive, the old ones would pair its
        // files with the wrong commit.
        let detail = self
            .detail
            .as_ref()
            .filter(|d| Some(d.summary.id) == self.selected);
        let (Some(detail), Some(diff)) = (detail, self.diffs.get(ix)) else {
            return Vec::new();
        };
        let Some(path) = diff.path() else {
            return Vec::new();
        };
        let mut entries =
            crate::menus::file_menu::commit_entries(&crate::menus::file_menu::CommitFile {
                path: path.clone(),
                commit: detail.summary.id,
                parent: detail.summary.parents.first().copied(),
                comparing: self.compare.is_some(),
                busy: self.repo_state != RepoState::Clean,
                on_disk: self.path.join(path).exists(),
            });
        entries.extend(crate::windows::custom_actions::entries(
            &crate::settings::get(cx).custom_actions,
            Some(detail.summary.id.to_string()),
            Some(path.clone()),
        ));
        entries
    }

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
                self.submodules = self.service.submodules();
                self.worktrees = Arc::new(self.service.worktrees());
                if !std::mem::replace(&mut self.locks_asked, true) {
                    self.load_lfs_locks(cx);
                }
                let head = self.service.head();
                if let Some(Head::Branch { name, .. }) = &head
                    && !matches!(&self.head, Some(Head::Branch { name: was, .. }) if was == name)
                {
                    sidebar::open_folders_of(name, &mut self.toggled);
                }
                self.head = head;
                // Undo only makes sense while HEAD is where the reset left it.
                let head_at = match &self.head {
                    Some(Head::Branch { target, .. } | Head::Detached { target }) => Some(*target),
                    _ => None,
                };
                if self
                    .last_reset
                    .as_ref()
                    .is_some_and(|r| head_at != Some(r.to))
                {
                    self.last_reset = None;
                }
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
            Event::RowTextLoaded => {
                self.list.update(cx, |_, cx| cx.notify());
                // Compare ends read row text too.
                cx.notify();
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
                if matches!(
                    op,
                    GitOp::AddRemote { .. }
                        | GitOp::SetRemoteUrl { .. }
                        | GitOp::RemoveRemote { .. }
                        | GitOp::SetIdentity { .. }
                        | GitOp::LfsTrack { .. }
                        | GitOp::LfsUntrack { .. }
                ) && let Some((view, _)) = &self.repo_settings
                {
                    let added = matches!(op, GitOp::AddRemote { .. });
                    view.update(cx, |v, cx| v.changed(added, cx));
                }
                // The next write after a reset ends the offer to undo it.
                if !matches!(op, GitOp::Reset { .. }) {
                    self.last_reset = None;
                }
                if matches!(
                    op,
                    GitOp::LfsLock { .. }
                        | GitOp::LfsUnlock { .. }
                        | GitOp::LfsPull
                        | GitOp::Fetch { .. }
                        | GitOp::Pull { .. }
                ) {
                    self.load_lfs_locks(cx);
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
                op,
                paths,
                command,
            } => {
                tracing::info!("{job} stopped on {} conflicts", paths.len());
                if job == "op" {
                    self.op_failed(op.as_ref(), cx);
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
                op,
                error,
                command,
            } => {
                tracing::error!("{job} failed: {error}");
                if job == "op" {
                    self.op_failed(op.as_ref(), cx);
                }
                // A line stage or discard that failed changed nothing.
                if matches!(job, "op" | "discard") {
                    self.file_status
                        .update(cx, |v, cx| v.diff_still_current(cx));
                }
                match job {
                    "history" => self.history_error = Some(error),
                    // Background fetches fail quietly (offline, say); a
                    // fetch the user asks for reports in the banner. A
                    // login it asked for failed: never save it.
                    "auto-fetch" => self.asker.forget_login(),
                    // A commit's details; a working-tree diff ("working
                    // diff") goes in the banner below.
                    "commit" | "diff" => self.detail_error = Some(error),
                    // Writes and the status and refs loads go in the banner.
                    _ => {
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
        let texts = self.service.row_texts();
        let data = Rc::new(Rows {
            history: self.history.clone(),
            texts: texts.clone(),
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
                let Some(r) = history.row(ix) else {
                    return SharedString::default();
                };
                let sha = r.id.to_hex_with_len(7);
                match texts.get(&r.id) {
                    Some(t) => format!(
                        "{}, {}, {}, {sha}",
                        t.summary,
                        t.author,
                        relative_date(t.time, t.offset, now_secs()),
                    ),
                    None => format!("Commit {sha}, loading"),
                }
                .into()
            }) as crate::widgets::virtual_list::RowLabel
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

/// Snapshot builds can start on another screen: `FERRIS_SCREEN=status`,
/// `discarded`, `file-history` or `blame` (with `FERRIS_FILE=<path>`).
fn initial_screen() -> Screen {
    if !cfg!(feature = "snapshot") {
        return Screen::History;
    }
    match std::env::var("FERRIS_SCREEN").as_deref() {
        Ok("status") => Screen::FileStatus,
        Ok("discarded") => Screen::Discarded,
        Ok("file-history") => Screen::FileHistory,
        Ok("blame") => Screen::Blame,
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

/// What a file menu item asks for; see `file_menu`. Paths are relative to
/// the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    DiffTool(PathBuf, ferris_service::ToolChange),
    /// Ask, then put the file back to how it is in a commit.
    Reset(PathBuf, Oid),
    Stage(PathBuf),
    Unstage(PathBuf),
    /// Ask, then discard (`true`: the file is untracked, so delete it).
    Discard(PathBuf, bool),
    StopTracking(PathBuf),
    Resolve(PathBuf, ferris_service::ConflictSide),
    MergeTool(PathBuf),
    /// Show the file's history.
    Log(PathBuf),
    /// Blame the file at a commit, or the working tree's version.
    Blame(PathBuf, Option<Oid>),
    /// Open the Ignore dialog (`true`: the file is tracked).
    Ignore(PathBuf, bool),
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
    /// A remote branch's short name, `origin/feat`.
    DeleteRemoteBranch(String),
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
    /// A delete or drop from a sidebar menu, or a detached checkout.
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
                Screen::Discarded | Screen::Settings => self.show_pending = false,
                Screen::Search => {
                    self.show_pending = false;
                    if let Some((search, _)) = &self.search {
                        let input = search.read(cx).input();
                        input.update(cx, |i, cx| i.focus(window, cx));
                    }
                }
                Screen::FileHistory | Screen::Blame => {
                    self.show_pending = false;
                    if let Some(focus) = self.screen_focus(cx) {
                        window.focus(&focus, cx);
                    }
                }
            }
        }
        let backups = discarded::for_repo(cx, &self.path);
        self.dev_restore(&backups);
        let screen = match self.screen {
            Screen::Discarded => {
                let view = cx.entity().downgrade();
                discarded::screen(&t, &self.discarded_scroll, backups, move |backup, cx| {
                    view.update(cx, |this, _| this.service.restore(backup)).ok();
                })
            }
            Screen::FileStatus => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.file_status.clone()),
            Screen::FileHistory => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.file_history.clone()),
            Screen::Blame => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.blame.clone()),
            Screen::Search => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(self.search.as_ref().map(|(v, _)| v.clone())),
            Screen::Settings => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(self.repo_settings.as_ref().map(|(v, _)| v.clone())),
            Screen::History => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.filter_bar(&t, window, cx))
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
        if self.screen == Screen::History && std::mem::take(&mut self.jump_focus) {
            let input = self.jump_input(window, cx);
            input.update(cx, |i, cx| i.focus(window, cx));
        }
        if let Some((dialog, needs_focus, _)) = &mut self.rebase_dialog
            && std::mem::take(needs_focus)
        {
            let focus = dialog.read(cx).initial_focus();
            window.focus(&focus, cx);
        }
        let op_dialog = self.op_dialog.as_ref().map(|(d, ..)| d.clone());
        let rebase_dialog = self.rebase_dialog.as_ref().map(|(d, ..)| d.clone());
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
            |url| service.credential_helper(url),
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
            .on_action(cx.listener(|this, _: &JumpToCommit, _, cx| this.focus_jump(cx)))
            .on_action(cx.listener(|this, _: &ShowRepoSettings, window, cx| {
                this.open_repo_settings(window, cx)
            }))
            .child(self.sidebar(&t, cx))
            .child(main)
            .children(op_dialog)
            .children(rebase_dialog)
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
