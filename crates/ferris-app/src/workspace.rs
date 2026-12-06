//! The window root: repo tabs in the title bar, the labelled toolbar, and the
//! active repository below.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::actions;
use crate::actions::{
    ApplyStash, BranchFrom, CheckoutBranch, CloneRepo, CloseTab, Commit, CopyText, DeleteBranch,
    DeleteRemoteBranch, DeleteTag, DropStash, Fetch, FetchRemote, FocusNext, FocusPrev, Merge,
    NewBranch, NewTab, OpenInEditor, OpenRepo, OpenTerminal, PopStash, Pull, Push, PushTag,
    Refresh, RevealInFinder, Stash, TrackBranch, repo_command,
};
use crate::assets::icon;
use crate::dialogs::clone_dialog::{CloneDialog, CloneDialogEvent};
use crate::fonts;
use crate::repo_view::{CommitAction, FileAction, RepoView, RepoViewEvent, SideAction};
use crate::state::{self, AppState};
use crate::theme::{self, Theme, fonts as type_scale, metrics};
use crate::views::commit_form::RecentMessages;
use crate::views::discarded::DiscardedFiles;
use crate::views::toolbar::{self, Command};

mod browser;

/// What a tab's close button does.
type CloseHandler = Box<dyn Fn(&mut Window, &mut App)>;

/// Space left of the tabs for the traffic lights.
const TRAFFIC_LIGHTS_W: f32 = 84.;
/// Tooltip for write actions while the app is read-only (M1).
const NOT_YET: &str = "Not available in this version";

pub struct Workspace {
    repos: Vec<Entity<RepoView>>,
    /// Closed tabs whose writes are still running: kept, off screen, until
    /// they finish, so their backups still reach Recently discarded.
    closing: Vec<Entity<RepoView>>,
    active: usize,
    /// A "New tab" start page is open (and active).
    start_open: bool,
    /// The start page's scroll position, which its scrollbar follows.
    start_scroll: ScrollHandle,
    state: AppState,
    /// None: state is not saved (snapshot builds).
    state_path: Option<PathBuf>,
    /// The banner under the toolbar, e.g. "Not a Git repository: …".
    error: Option<String>,
    /// The clone dialog, whether it still needs focus, and its events.
    clone: Option<(Entity<CloneDialog>, bool, Subscription)>,
    /// The dev clone hook ran.
    dev_cloned: bool,
    focus: FocusHandle,
    _appearance: Subscription,
    browser: browser::Browser,
}

impl Workspace {
    /// Keep what every tab reports: backups go to "Recently discarded",
    /// commit messages to Recent.
    fn watch(&mut self, repo: &Entity<RepoView>, cx: &mut Context<Self>) {
        cx.subscribe(repo, |this, repo, event: &RepoViewEvent, cx| {
            match event {
                RepoViewEvent::Discarded(backups) => {
                    let workdir = repo.read(cx).path().to_path_buf();
                    this.state.record_discarded(&workdir, backups);
                    cx.set_global(DiscardedFiles(this.state.discarded.clone()));
                }
                RepoViewEvent::Restored(backup) => {
                    let workdir = repo.read(cx).path().to_path_buf();
                    this.state.forget_discarded(&workdir, backup);
                    cx.set_global(DiscardedFiles(this.state.discarded.clone()));
                }
                RepoViewEvent::Committed(message) => {
                    this.state.record_message(message);
                    cx.set_global(RecentMessages(this.state.messages.clone()));
                }
                RepoViewEvent::IssueLinks(rules) => {
                    let workdir = repo.read(cx).path().to_path_buf();
                    if rules.is_empty() {
                        this.state.issue_links.remove(&workdir);
                    } else {
                        this.state.issue_links.insert(workdir, rules.clone());
                    }
                    cx.set_global(crate::issue_links::IssueLinks(
                        this.state.issue_links.clone(),
                    ));
                }
            }
            this.persist(cx);
        })
        .detach();
        // The toolbar reads the tab's facts (badges, what is enabled), so
        // redraw whenever the tab changes.
        cx.observe(repo, |_, _, cx| cx.notify()).detach();
    }

    /// Restore the saved tabs, then open `paths` (from the command line or the
    /// dock) after them; the last one opened becomes active.
    pub fn new(paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let choice = |cx: &App| crate::settings::get(cx).theme;
        cx.set_global(theme_for(window.appearance(), choice(cx)));
        let appearance = cx.observe_window_appearance(window, move |_, window, cx| {
            cx.set_global(theme_for(window.appearance(), choice(cx)));
            window.refresh();
        });
        cx.observe_global_in::<crate::settings::Settings>(window, move |_, window, cx| {
            let theme = theme_for(window.appearance(), choice(cx));
            if theme.appearance != crate::theme::current(cx).appearance {
                cx.set_global(theme);
            }
            cx.notify();
        })
        .detach();
        let state_path = state::default_path();
        let state = state_path.as_deref().map(state::load).unwrap_or_default();
        cx.set_global(RecentMessages(state.messages.clone()));
        cx.set_global(crate::issue_links::IssueLinks(state.issue_links.clone()));
        cx.set_global(DiscardedFiles(state.discarded.clone()));
        let mut this = Self {
            repos: Vec::new(),
            closing: Vec::new(),
            active: 0,
            start_open: false,
            start_scroll: ScrollHandle::new(),
            state_path,
            error: None,
            clone: None,
            dev_cloned: false,
            browser: browser::Browser::default(),
            focus: cx.focus_handle(),
            _appearance: appearance,
            state: state.clone(),
        };
        // The saved active tab, counted among the tabs that did reopen.
        let mut active = None;
        for (ix, path) in state.tabs.iter().enumerate() {
            // A saved tab that no longer opens is dropped; it stays in
            // recents. Say why, or a wrong git setting closes every tab
            // without a word.
            match RepoView::open(path, cx) {
                Ok(repo) => {
                    this.watch(&repo, cx);
                    this.repos.push(repo);
                    if ix <= state.active {
                        active = Some(this.repos.len() - 1);
                    }
                }
                Err(err) => {
                    tracing::warn!("could not reopen {}: {err:#}", path.display());
                    this.state.keep_recent(path);
                    this.error.get_or_insert_with(|| open_problem(path, &err));
                }
            }
        }
        // If the active tab didn't reopen, the one before it; else the first.
        this.active = active.unwrap_or(0);
        for path in paths {
            this.open_path(path, window, cx);
        }
        this.persist(cx);
        this.focus_active(window, cx);
        this
    }

    fn active_repo(&self) -> Option<&Entity<RepoView>> {
        if self.start_open {
            return None;
        }
        self.repos.get(self.active)
    }

    /// Focus what the active tab shows. The history list is not drawn on
    /// File Status, and focusing it there left every shortcut dead until a
    /// click; with no list (Recently discarded) the window root takes it.
    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .active_repo()
            .and_then(|repo| repo.read(cx).screen_focus(cx))
            .unwrap_or_else(|| self.focus.clone());
        window.focus(&target, cx);
    }

    /// Open a repository in a tab (or switch to its tab). A file opens its folder.
    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path = if path.is_file() {
            path.parent().map(Path::to_path_buf).unwrap_or(path)
        } else {
            path
        };
        let existing = |this: &Self, p: &Path, cx: &App| {
            this.repos
                .iter()
                .position(|r| same_path(r.read(cx).path(), p))
        };
        if let Some(ix) = existing(self, &path, cx) {
            self.switch_to(ix, window, cx);
            return;
        }
        match RepoView::open(&path, cx) {
            Ok(repo) => {
                let workdir = repo.read(cx).path().to_path_buf();
                self.error = None;
                self.state.touch_recent(&workdir);
                // A subfolder of an open repo opens that repo's tab.
                match existing(self, &workdir, cx) {
                    Some(ix) => self.switch_to(ix, window, cx),
                    None => {
                        self.watch(&repo, cx);
                        self.repos.push(repo);
                        self.switch_to(self.repos.len() - 1, window, cx);
                    }
                }
            }
            Err(err) => {
                tracing::warn!("could not open {}: {err:#}", path.display());
                self.error = Some(open_problem(&path, &err));
                cx.notify();
            }
        }
    }

    fn switch_to(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = ix;
        self.start_open = false;
        self.persist(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // ⌘W with a dialog open closes nothing: Esc or the dialog's own
        // buttons answer it first.
        let busy = self.clone.is_some()
            || (!self.start_open
                && self
                    .repos
                    .get(self.active)
                    .is_some_and(|r| r.read(cx).has_dialog()));
        if busy {
            return;
        }
        if self.start_open {
            self.start_open = false;
        } else if self.active < self.repos.len() {
            let closed = self.repos.remove(self.active);
            self.active = self.active.min(self.repos.len().saturating_sub(1));
            if closed.read(cx).close() {
                self.keep_until_written(closed, cx);
            }
        }
        self.persist(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Hold a closed tab until its writes finish, then let it go.
    fn keep_until_written(&mut self, repo: Entity<RepoView>, cx: &mut Context<Self>) {
        const POLL: std::time::Duration = std::time::Duration::from_millis(200);
        self.closing.push(repo.clone());
        cx.spawn(async move |this, cx| {
            // Idle twice in a row: the last write's events have been sent
            // before its count drops, and handled by the next poll.
            let mut idle = 0;
            while idle < 2 {
                cx.background_executor().timer(POLL).await;
                let writing = repo.read_with(cx, |r, _| r.is_writing());
                idle = if writing { 0 } else { idle + 1 };
            }
            this.update(cx, |this, _| this.closing.retain(|r| r != &repo))
                .ok();
        })
        .detach();
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A tab asking something isn't closed: show it, so its dialog is
        // seen, instead.
        if self.repos.get(ix).is_some_and(|r| r.read(cx).has_dialog()) {
            self.switch_to(ix, window, cx);
            return;
        }
        self.start_open = false;
        self.active = ix;
        self.close_active(window, cx);
    }

    /// The folder picker. With `relocate`, the choice replaces that recent entry.
    fn pick(&mut self, relocate: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: relocate.is_none(),
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let relocated = relocate.zip(paths.first().cloned());
                for path in paths {
                    this.open_path(path, window, cx);
                }
                // Only once the chosen folder opened: a wrong pick
                // leaves the entry as it was.
                if let Some((from, to)) = relocated
                    && this.repos.iter().any(|r| same_path(r.read(cx).path(), &to))
                {
                    this.state.relocate(&from, &to);
                    this.persist(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// A history menu item, for the tab it was chosen in.
    fn commit(&mut self, action: CommitAction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(repo) = self.active_repo().cloned() {
            repo.update(cx, |repo, cx| repo.commit_action(action, window, cx));
        }
    }

    /// A file menu item, for the tab it was chosen in.
    fn file(&mut self, action: FileAction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(repo) = self.active_repo().cloned() {
            repo.update(cx, |repo, cx| repo.file_action(action, window, cx));
        }
    }

    /// A file of the active repository, by its path in the repository.
    fn repo_file(&self, path: &Path, cx: &App) -> Option<PathBuf> {
        Some(self.active_repo()?.read(cx).path().join(path))
    }

    /// A sidebar menu item, for the tab it was chosen in.
    fn side(&mut self, action: SideAction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(repo) = self.active_repo().cloned() {
            repo.update(cx, |repo, cx| repo.side_action(action, window, cx));
        }
    }

    /// Show the clone dialog; a finished clone opens in a new tab.
    fn open_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clone.is_some() {
            return;
        }
        let dialog = cx.new(|cx| {
            let mut dialog = CloneDialog::new(window, cx);
            // Dev aid (snapshot builds): `FERRIS_SNAPSHOT_CLONE=<url>` fills
            // the URL; with `FERRIS_SNAPSHOT_CONFIRM=yes` the clone starts.
            if cfg!(feature = "snapshot")
                && let Ok(url) = std::env::var("FERRIS_SNAPSHOT_CLONE")
            {
                dialog.prefill(&url, window, cx);
                if std::env::var("FERRIS_SNAPSHOT_CONFIRM").as_deref() == Ok("yes") {
                    dialog.run(cx);
                }
            }
            dialog
        });
        let sub = cx.subscribe_in(&dialog, window, |this, _, event, window, cx| {
            if let CloneDialogEvent::Cloned(path) = event {
                this.open_path(path.clone(), window, cx);
            }
            this.clone = None;
            this.focus_active(window, cx);
            cx.notify();
        });
        self.clone = Some((dialog, true, sub));
        cx.notify();
    }

    /// Save tabs, the active tab and recents. Failure is logged, not fatal.
    fn persist(&mut self, cx: &App) {
        let Some(path) = &self.state_path else {
            return;
        };
        self.state.tabs = self
            .repos
            .iter()
            .map(|r| r.read(cx).path().to_path_buf())
            .collect();
        self.state.active = self.active;
        if let Err(err) = state::save(path, &self.state) {
            tracing::warn!("could not save {}: {err}", path.display());
        }
    }

    fn title_bar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |id: ElementId, active: bool| {
            div()
                .id(id)
                .group("tab")
                .tab_index(0)
                .h(px(32.))
                .pl(px(16.))
                .pr(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded_tl(metrics::RADIUS)
                .rounded_tr(metrics::RADIUS)
                .border_2()
                .border_color(transparent_black())
                .focus_visible(|s| s.border_color(t.cobalt))
                .when(active, |d| {
                    d.bg(t.bg)
                        .text_color(t.text)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |d| {
                    d.text_color(t.muted)
                        .hover(|s| s.text_color(t.text))
                        .cursor_pointer()
                })
        };
        let close = |id: ElementId, active: bool, on_click: CloseHandler| {
            div()
                .id(id)
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_color(t.muted)
                .text_size(px(14.))
                .tab_index(0)
                .border_2()
                .border_color(transparent_black())
                .when(!active, |d| {
                    d.invisible().group_hover("tab", |s| s.visible())
                })
                // A hidden × still shows itself when Tab reaches it.
                .focus_visible(|s| s.border_color(t.cobalt).visible())
                .hover(|s| s.bg(t.raised).text_color(t.text))
                .active(|s| s.bg(t.rule))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
                .child("×")
        };
        let entity = cx.entity().downgrade();
        let repo_tabs = self.repos.iter().enumerate().map(|(ix, repo)| {
            let active = !self.start_open && ix == self.active;
            let closer = entity.clone();
            tab(
                ElementId::NamedInteger("repo-tab".into(), ix as u64),
                active,
            )
            .on_click(cx.listener(move |this, _, window, cx| this.switch_to(ix, window, cx)))
            .child(repo.read(cx).name())
            .child(close(
                ElementId::NamedInteger("close-tab".into(), ix as u64),
                active,
                Box::new(move |window, cx| {
                    closer
                        .update(cx, |this, cx| this.close_tab(ix, window, cx))
                        .ok();
                }),
            ))
        });
        let start_closer = entity.clone();
        div()
            .h(metrics::TITLEBAR_HEIGHT)
            .flex_none()
            .flex()
            .items_end()
            .gap(px(2.))
            .pl(px(TRAFFIC_LIGHTS_W))
            .bg(t.chrome)
            .window_control_area(WindowControlArea::Drag)
            .children(repo_tabs)
            .when(self.start_open, |d| {
                d.child(tab("start-tab".into(), true).child("New tab").child(close(
                    "close-start".into(),
                    true,
                    Box::new(move |window, cx| {
                        start_closer
                            .update(cx, |this, cx| this.close_active(window, cx))
                            .ok();
                    }),
                )))
            })
            .child(
                div()
                    .id("new-tab")
                    .tab_index(0)
                    .mb(px(2.))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::RADIUS)
                    .border_2()
                    .border_color(transparent_black())
                    .text_color(t.muted)
                    .text_size(px(16.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.raised).text_color(t.text))
                    .focus_visible(|s| s.border_color(t.cobalt))
                    .tooltip(|window, cx| Tooltip::new("New tab").build(window, cx))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(NewTab), cx))
                    .child("+"),
            )
    }

    fn banner(&self, t: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let message = self.error.clone()?;
        Some(
            div()
                .h(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(16.))
                .bg(t.raised)
                .border_b_1()
                .border_color(t.rule)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text)
                        .child(message),
                )
                .child(
                    div()
                        .id("dismiss-error")
                        .tab_index(0)
                        .h(px(26.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(metrics::RADIUS)
                        .border_1()
                        .border_color(t.rule)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.rule))
                        .focus_visible(|s| s.border_color(t.cobalt))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.error = None;
                            cx.notify();
                        }))
                        .child("Dismiss"),
                ),
        )
    }

    fn toolbar(&self, t: &Theme, cx: &App) -> impl IntoElement {
        let facts = self.active_repo().map(|r| r.read(cx).facts());
        let has_repo = facts.is_some();
        let sep = || div().w(px(1.)).h(px(30.)).mx(px(8.)).bg(t.rule);
        let live = |id: &'static str, icon: IconName, command: Command| {
            let c = repo_command(command);
            let state = toolbar::state(command, facts.as_ref());
            let mut tool = Tool::boxed(id, c.label, icon, (c.action)());
            tool.disabled = state.enabled.err();
            tool.badge = state.badge;
            tool
        };
        div()
            .h(metrics::TOOLBAR_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.rule)
            .child(tool(
                t,
                live("commit", IconName::GitCommitHorizontal, Command::Commit).primary(),
            ))
            .child(tool(
                t,
                live("pull", IconName::ArrowDownToLine, Command::Pull),
            ))
            .child(tool(
                t,
                live("push", IconName::ArrowUpFromLine, Command::Push),
            ))
            .child(tool(t, live("fetch", IconName::RefreshCw, Command::Fetch)))
            .child(sep())
            .child(tool(
                t,
                live("branch", IconName::GitBranch, Command::Branch),
            ))
            .child(tool(t, live("merge", IconName::GitMerge, Command::Merge)))
            .child(tool(t, live("stash", IconName::Archive, Command::Stash)))
            .child(sep())
            .child(tool(
                t,
                Tool::new("git-flow", "Git Flow", IconName::GitFork, actions::GitFlow)
                    .enabled(has_repo, toolbar::NO_REPO),
            ))
            .child(div().flex_1())
            .child(tool(
                t,
                Tool::new(
                    "terminal",
                    "Terminal",
                    IconName::SquareTerminal,
                    OpenTerminal,
                )
                .quiet()
                .enabled(has_repo, toolbar::NO_REPO),
            ))
            .child(tool(
                t,
                Tool::new("finder", "Finder", IconName::FolderOpen, RevealInFinder)
                    .quiet()
                    .enabled(has_repo, toolbar::NO_REPO),
            ))
            .child(tool(
                t,
                Tool::new("editor", "Editor", IconName::SquareCode, OpenInEditor)
                    .quiet()
                    .enabled(has_repo, toolbar::NO_REPO),
            ))
    }

    /// Open another app (terminal, editor) off the UI thread; if it fails,
    /// `failure` goes in the banner so the click is never silently lost.
    fn open_in(
        &mut self,
        launch: crate::external::Launch,
        failure: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { launch.run() })
                .await;
            if let Err(err) = result {
                tracing::warn!("{failure} ({err})");
                this.update(cx, |this, cx| {
                    this.error = Some(failure);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Send a toolbar action to the open repository.
    fn command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(repo) = self.active_repo().cloned() {
            repo.update(cx, |repo, cx| repo.command(command, window, cx));
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme::current(cx);
        let mut start_page = self
            .active_repo()
            .is_none()
            .then(|| self.start_page(&t, window, cx));
        if cfg!(feature = "snapshot")
            && !self.dev_cloned
            && std::env::var_os("FERRIS_SNAPSHOT_CLONE").is_some()
        {
            self.dev_cloned = true;
            self.open_clone(window, cx);
        }
        if let Some((dialog, needs_focus, _)) = &mut self.clone
            && *needs_focus
        {
            *needs_focus = false;
            let focus = dialog.read(cx).initial_focus(cx);
            window.focus(&focus, cx);
        }
        // A closed dialog drops its focus handle. With nothing focused, keys
        // stop at the window's root wrapper and never reach our actions, so
        // every shortcut goes dead until a click. Take focus back.
        if window.focused(cx).is_none() {
            self.focus_active(window, cx);
        }
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .text_color(t.text)
            .font(fonts::ui(FontWeight::NORMAL))
            .text_size(px(type_scale::BASE_SIZE))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrev, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|this, _: &OpenRepo, window, cx| this.pick(None, window, cx)))
            .on_action(cx.listener(|this, _: &CloneRepo, window, cx| this.open_clone(window, cx)))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                this.start_open = true;
                // Folders may have come or gone since it last showed.
                this.browser.recheck_missing();
                this.focus_active(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| this.close_active(window, cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                if let Some(repo) = this.active_repo() {
                    repo.update(cx, |repo, _| repo.reload());
                }
            }))
            .on_action(cx.listener(|this, _: &Commit, w, cx| this.command(Command::Commit, w, cx)))
            .on_action(cx.listener(|this, _: &Pull, w, cx| this.command(Command::Pull, w, cx)))
            .on_action(cx.listener(|this, _: &Push, w, cx| this.command(Command::Push, w, cx)))
            .on_action(cx.listener(|this, _: &Fetch, w, cx| this.command(Command::Fetch, w, cx)))
            .on_action(
                cx.listener(|this, _: &NewBranch, w, cx| this.command(Command::Branch, w, cx)),
            )
            .on_action(cx.listener(|this, _: &Stash, w, cx| this.command(Command::Stash, w, cx)))
            .on_action(cx.listener(|this, _: &Merge, w, cx| this.command(Command::Merge, w, cx)))
            .on_action(cx.listener(|this, a: &actions::MergeBranch, w, cx| {
                this.side(SideAction::Merge(a.name.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &CheckoutBranch, w, cx| {
                this.side(SideAction::Checkout(a.name.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &TrackBranch, w, cx| {
                this.side(SideAction::Track(a.remote_branch.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &BranchFrom, w, cx| {
                this.side(SideAction::BranchFrom(a.start.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &CopyText, w, cx| {
                this.side(SideAction::Copy(a.text.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &DeleteBranch, w, cx| {
                this.side(SideAction::DeleteBranch(a.name.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &DeleteRemoteBranch, w, cx| {
                this.side(SideAction::DeleteRemoteBranch(a.name.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &FetchRemote, w, cx| {
                this.side(SideAction::FetchRemote(a.name.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &PushTag, w, cx| {
                let action = SideAction::PushTag {
                    remote: a.remote.clone(),
                    name: a.name.clone(),
                };
                this.side(action, w, cx)
            }))
            .on_action(cx.listener(|this, a: &DeleteTag, w, cx| {
                this.side(SideAction::DeleteTag(a.name.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &ApplyStash, w, cx| {
                this.side(SideAction::ApplyStash(a.index), w, cx)
            }))
            .on_action(cx.listener(|this, a: &PopStash, w, cx| {
                this.side(SideAction::PopStash(a.index), w, cx)
            }))
            .on_action(cx.listener(|this, a: &DropStash, w, cx| {
                this.side(SideAction::DropStash(a.index), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::CheckoutCommit, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::Checkout(id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::BranchHere, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::BranchHere(id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::TagHere, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::TagHere(id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::CherryPickCommit, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::CherryPick(id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::RevertCommit, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::Revert(id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::ResetHere, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::Reset(id, a.mode), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::CopyMessage, w, cx| {
                if let Some(id) = oid(&a.id) {
                    this.commit(CommitAction::CopyMessage(id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::OpenFile, _, cx| {
                if let Some(path) = this.repo_file(&a.path, cx) {
                    let editor = crate::settings::get(cx).tools.editor.clone();
                    let failure = editor.failure();
                    this.open_in(editor.launch(&path), failure, cx);
                }
            }))
            .on_action(cx.listener(|this, a: &actions::RevealFile, _, cx| {
                if let Some(path) = this.repo_file(&a.path, cx) {
                    cx.reveal_path(&path);
                }
            }))
            .on_action(cx.listener(|this, a: &actions::DiffToolFile, w, cx| {
                this.file(FileAction::DiffTool(a.path.clone(), a.change), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::ResetFile, w, cx| {
                if let Some(id) = oid(&a.source) {
                    this.file(FileAction::Reset(a.path.clone(), id), w, cx)
                }
            }))
            .on_action(cx.listener(|this, a: &actions::StageFile, w, cx| {
                this.file(FileAction::Stage(a.path.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::UnstageFile, w, cx| {
                this.file(FileAction::Unstage(a.path.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::DiscardFile, w, cx| {
                this.file(FileAction::Discard(a.path.clone(), a.untracked), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::StopTrackingFile, w, cx| {
                this.file(FileAction::StopTracking(a.path.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::ResolveFile, w, cx| {
                this.file(FileAction::Resolve(a.path.clone(), a.side), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::BlameFile, w, cx| {
                // An empty rev blames the working tree's version.
                let rev = oid(&a.rev);
                if rev.is_some() || a.rev.is_empty() {
                    this.file(FileAction::Blame(a.path.clone(), rev), w, cx)
                }
            }))
            .on_action(
                cx.listener(|this, a: &actions::RebaseInteractively, w, cx| {
                    let Ok(base) = ferris_core::Oid::from_hex(a.id.as_bytes()) else {
                        return;
                    };
                    if let Some(repo) = this.active_repo().cloned() {
                        repo.update(cx, |repo, cx| repo.open_rebase(base, w, cx));
                    }
                }),
            )
            .on_action(cx.listener(|this, a: &actions::OpenInNewTab, w, cx| {
                if let Some(repo) = this.active_repo() {
                    let path = repo.read(cx).path().join(&a.path);
                    this.open_path(path, w, cx);
                }
            }))
            .on_action(cx.listener(|this, a: &actions::UpdateSubmodule, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| {
                        repo.update_submodule(a.path.clone(), a.init, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, a: &actions::SyncSubmodule, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, _| repo.sync_submodule(a.path.clone()));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::CreateCommitPatch, w, cx| {
                let (Some(tip), Some(repo)) = (oid(&a.id), this.active_repo().cloned()) else {
                    return;
                };
                let source = ferris_service::PatchSource::Commits { tip, count: 1 };
                let name = format!("{}.patch", tip.to_hex_with_len(7));
                repo.update(cx, |repo, cx| repo.create_patch(source, name, w, cx));
            }))
            .on_action(cx.listener(|this, a: &actions::ArchiveCommit, w, cx| {
                let (Some(commit), Some(repo)) = (oid(&a.id), this.active_repo().cloned()) else {
                    return;
                };
                repo.update(cx, |repo, cx| repo.archive(commit, w, cx));
            }))
            .on_action(cx.listener(|this, _: &actions::CreateChangesPatch, w, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    let source = ferris_service::PatchSource::WorkingCopy;
                    repo.update(cx, |repo, cx| {
                        repo.create_patch(source, "changes.patch".to_owned(), w, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &actions::ApplyPatchFile, w, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.apply_patch_file(w, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::TrackLfsFile, w, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.track_lfs(a.path.clone(), w, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::LockFile, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, _| repo.lock_file(a.path.clone(), a.lock));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::PullLfs, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, _| repo.pull_lfs());
                }
            }))
            .on_action(cx.listener(|this, _: &actions::PushLfs, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.push_lfs(cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::RunCustomAction, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.run_custom_action(a, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::AddWorktree, w, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.add_worktree(w, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::ForceUnlockFile, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| {
                        repo.ask_force_unlock(a.path.clone(), a.owner.clone(), cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, a: &actions::RemoveWorktree, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.ask_remove_worktree(a.path.clone(), cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::PruneWorktrees, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.prune_worktrees(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::GitFlow, w, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.git_flow(w, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::AddSubmodule, w, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.add_submodule(w, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::RebaseOnto, _, cx| {
                if let Some(repo) = this.active_repo().cloned() {
                    repo.update(cx, |repo, cx| repo.ask_rebase(a.onto.clone(), cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::ShowCommit, _, cx| {
                if let (Some(id), Some(repo)) = (oid(&a.id), this.active_repo().cloned()) {
                    repo.update(cx, |repo, cx| repo.show_commit(id, cx));
                }
            }))
            .on_action(cx.listener(|this, a: &actions::IgnoreFile, w, cx| {
                this.file(FileAction::Ignore(a.path.clone(), a.tracked), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::LogFile, w, cx| {
                this.file(FileAction::Log(a.path.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, a: &actions::MergeToolFile, w, cx| {
                this.file(FileAction::MergeTool(a.path.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealInFinder, _, cx| {
                if let Some(repo) = this.active_repo() {
                    cx.reveal_path(repo.read(cx).path());
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| {
                if let Some(repo) = this.active_repo() {
                    let path = repo.read(cx).path().to_path_buf();
                    let editor = crate::settings::get(cx).tools.editor.clone();
                    let failure = editor.failure();
                    this.open_in(editor.launch(&path), failure, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::OpenRepoConfig, _, cx| {
                if let Some(repo) = this.active_repo() {
                    let path = repo.read(cx).config_path();
                    let editor = crate::settings::get(cx).tools.editor.clone();
                    let failure = editor.failure();
                    this.open_in(editor.launch(&path), failure, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| {
                if let Some(repo) = this.active_repo() {
                    let path = repo.read(cx).path().to_path_buf();
                    // Not git: another app the person works in.
                    let terminal = crate::settings::get(cx).tools.terminal.clone();
                    let failure = terminal.failure();
                    this.open_in(terminal.launch(&path), failure, cx);
                }
            }))
            .child(self.title_bar(&t, cx))
            .child(self.toolbar(&t, cx))
            .children(self.banner(&t, cx))
            .child(
                div()
                    .id("main")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_2()
                    .border_color(transparent_black())
                    .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(t.cobalt))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        for path in paths.paths() {
                            this.open_path(path.clone(), window, cx);
                        }
                    }))
                    .map(|d| match self.active_repo().cloned() {
                        Some(repo) => d.child(repo),
                        None => d.children(start_page.take()),
                    }),
            )
            .when_some(self.clone.as_ref(), |d, (dialog, _, _)| {
                d.child(dialog.clone())
            })
    }
}

/// One toolbar button: icon over label.
struct Tool {
    id: &'static str,
    label: &'static str,
    icon: IconName,
    action: Box<dyn Action>,
    /// `None` when enabled; otherwise the tooltip saying why not.
    disabled: Option<&'static str>,
    primary: bool,
    quiet: bool,
    /// The Pull/Push count; 0 shows none.
    badge: u32,
}

impl Tool {
    /// Write actions start disabled: the app is read-only in this version.
    fn new(id: &'static str, label: &'static str, icon: IconName, action: impl Action) -> Self {
        Self {
            id,
            label,
            icon,
            action: Box::new(action),
            disabled: Some(NOT_YET),
            primary: false,
            quiet: false,
            badge: 0,
        }
    }

    /// A live repository action, enabled as the toolbar rules say.
    fn boxed(
        id: &'static str,
        label: &'static str,
        icon: IconName,
        action: Box<dyn Action>,
    ) -> Self {
        Self {
            id,
            label,
            icon,
            action,
            disabled: None,
            primary: false,
            quiet: false,
            badge: 0,
        }
    }

    fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    /// Terminal and Finder: secondary, in `muted`.
    fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    fn enabled(mut self, enabled: bool, why_not: &'static str) -> Self {
        self.disabled = (!enabled).then_some(why_not);
        self
    }
}

/// What VoiceOver says for a toolbar button: its label, and the count its
/// badge shows ("Pull, 3 behind").
fn tool_name(id: &str, label: &str, badge: u32) -> String {
    match (id, badge) {
        (_, 0) => label.to_owned(),
        ("pull", n) => format!("{label}, {n} behind"),
        ("push", n) => format!("{label}, {n} ahead"),
        (_, n) => format!("{label}, {n}"),
    }
}

fn tool(t: &Theme, tool: Tool) -> impl IntoElement {
    let enabled = tool.disabled.is_none();
    let fg = match (enabled, tool.primary, tool.quiet) {
        (false, _, _) => t.faint,
        (true, true, _) => t.primary_fg,
        (true, false, true) => t.muted,
        (true, false, false) => t.text,
    };
    let base = div()
        .id(tool.id)
        .role(Role::Button)
        .aria_label(tool_name(
            tool.id,
            tool.label,
            if enabled { tool.badge } else { 0 },
        ))
        .when_some(tool.disabled, |d, why| d.aria_description(why))
        .h(metrics::TOOLBAR_BUTTON)
        .min_w(px(64.))
        .px(px(10.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .rounded(metrics::RADIUS)
        // Reserved so the focus ring never shifts the label.
        .border_2()
        .border_color(transparent_black())
        .text_size(px(type_scale::SMALL_SIZE))
        .font_weight(if tool.primary {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .child(
            div()
                .relative()
                .child(icon(tool.icon, 18.).text_color(fg))
                .when(enabled && tool.badge > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-6.))
                            .left(px(12.))
                            .h(px(16.))
                            .min_w(px(16.))
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(t.cobalt)
                            .text_color(t.on_cobalt)
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tool.badge.to_string()),
                    )
                }),
        )
        .child(tool.label);
    match tool.disabled {
        None => {
            let action = tool.action;
            base.tab_index(0)
                .cursor_pointer()
                .focus_visible(|s| s.border_color(t.cobalt))
                .when(tool.primary, |d| d.bg(t.primary_bg))
                .when(!tool.primary, |d| {
                    d.hover(|s| s.bg(t.raised)).active(|s| s.bg(t.rule))
                })
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        }
        Some(why) => base
            .when(tool.primary, |d| d.border_1().border_color(t.rule))
            .tooltip(move |window, cx| Tooltip::new(why).build(window, cx)),
    }
}

/// A `file://` URL from the dock or Finder as a path ("%20" decoded).
pub fn path_from_file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    use std::os::unix::ffi::OsStringExt as _;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// The same folder, allowing for symlinks and trailing slashes.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(x), Ok(y)) if x == y
        )
}

/// Why `path` didn't open, for the banner. Not every failure means "not a
/// repository": git itself may be missing (the Git setting, say).
fn open_problem(path: &Path, err: &anyhow::Error) -> String {
    let shown = display_path(path);
    if !path.exists() {
        return format!("Folder not found: {shown}");
    }
    match err.root_cause().downcast_ref::<ferris_core::GitError>() {
        Some(ferris_core::GitError::NotARepository(_)) => format!("Not a Git repository: {shown}"),
        _ => format!("Couldn't open {shown}: {}", err.root_cause()),
    }
}

/// A path with the home folder shown as `~`.
fn display_path(path: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) => match path.strip_prefix(&home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        },
        None => path.display().to_string(),
    }
}

/// The theme for the window's appearance and the Theme setting.
/// `FERRIS_THEME=midnight|porcelain` overrides both (snapshots).
fn theme_for(appearance: WindowAppearance, choice: crate::settings::ThemeChoice) -> Theme {
    use crate::settings::ThemeChoice;
    match std::env::var("FERRIS_THEME").as_deref() {
        Ok("porcelain") => return Theme::porcelain(),
        Ok("midnight") => return Theme::midnight(),
        _ => {}
    }
    match choice {
        ThemeChoice::Midnight => return Theme::midnight(),
        ThemeChoice::Porcelain => return Theme::porcelain(),
        ThemeChoice::MatchMacos => {}
    }
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Theme::porcelain(),
        _ => Theme::midnight(),
    }
}

/// A commit id from a menu action.
fn oid(hex: &str) -> Option<ferris_core::Oid> {
    ferris_core::Oid::from_hex(hex.as_bytes()).ok()
}

#[cfg(test)]
mod tests {
    use super::path_from_file_url;
    use std::path::PathBuf;

    #[test]
    fn open_problems_name_the_real_cause() {
        use super::open_problem;
        use anyhow::Context as _;
        let dir = ferris_testutil::TempDir::new().unwrap();
        let here = dir.path();
        let not_repo = Err::<(), _>(ferris_core::GitError::NotARepository(here.into()))
            .context("open")
            .unwrap_err();
        assert!(open_problem(here, &not_repo).starts_with("Not a Git repository: "));
        let no_git = anyhow::anyhow!("git not found at /nope/git").context("find git");
        assert_eq!(
            open_problem(here, &no_git),
            format!(
                "Couldn't open {}: git not found at /nope/git",
                super::display_path(here)
            )
        );
        assert!(open_problem(&here.join("gone"), &no_git).starts_with("Folder not found: "));
    }

    #[test]
    fn toolbar_buttons_say_their_badge() {
        use super::tool_name;
        assert_eq!(tool_name("pull", "Pull", 3), "Pull, 3 behind");
        assert_eq!(tool_name("push", "Push", 1), "Push, 1 ahead");
        assert_eq!(tool_name("fetch", "Fetch", 0), "Fetch");
    }

    #[test]
    fn the_theme_setting_overrides_macos() {
        use super::theme_for;
        use crate::settings::ThemeChoice::{MatchMacos, Midnight, Porcelain};
        use crate::theme::Appearance;
        use gpui_kit::WindowAppearance::{Dark, Light};
        if std::env::var_os("FERRIS_THEME").is_some() {
            return;
        }
        for (appearance, choice, want) in [
            (Light, MatchMacos, Appearance::Porcelain),
            (Dark, MatchMacos, Appearance::Midnight),
            (Light, Midnight, Appearance::Midnight),
            (Dark, Porcelain, Appearance::Porcelain),
        ] {
            assert_eq!(theme_for(appearance, choice).appearance, want);
        }
    }

    #[test]
    fn file_urls_decode_to_paths() {
        assert_eq!(
            path_from_file_url("file:///Users/me/My%20Repo/"),
            Some(PathBuf::from("/Users/me/My Repo/"))
        );
        assert_eq!(
            path_from_file_url("file://localhost/tmp/caf%C3%A9"),
            Some(PathBuf::from("/tmp/café"))
        );
        assert_eq!(
            path_from_file_url("file:///a%2"),
            Some(PathBuf::from("/a%2"))
        );
        assert_eq!(path_from_file_url("https://example.invalid/x"), None);
    }
}
