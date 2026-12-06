//! Every user action, defined once. Menus, the toolbar, context menus and
//! keyboard shortcuts all bind to these; nothing defines its own.

use gpui_kit::{Action, App, KeyBinding, Menu, MenuItem, actions};

use crate::views::toolbar::Command;

actions!(
    ferris,
    [
        Quit,
        RevealLogs,
        Refresh,
        FocusNext,
        FocusPrev,
        Commit,
        Pull,
        Push,
        Fetch,
        NewBranch,
        Merge,
        Stash,
        OpenTerminal,
        OpenInEditor,
        RevealInFinder,
        OpenRepo,
        CloneRepo,
        NewTab,
        CloseTab,
        ShowFileStatus,
        ShowHistory,
        JumpToCommit,
        ShowRepoSettings,
        OpenRepoConfig,
        AddSubmodule,
        AddWorktree,
        PruneWorktrees,
        GitFlow,
        PullLfs,
        PushLfs,
        CreateChangesPatch,
        ApplyPatchFile,
        ToggleStage,
        UnstageSelected,
        ClearSelection,
        Cancel,
        Confirm,
        ToggleCommandLog,
        OpenSettings,
        About
    ]
);

// Sidebar context menu actions: they name the branch, tag, remote or stash
// they act on.

/// Check out a local branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct CheckoutBranch {
    pub name: String,
}

/// Check out the local branch for a remote branch, making it when missing.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct TrackBranch {
    pub remote_branch: String,
}

/// Open the New branch dialog starting at `start` (a branch or tag).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct BranchFrom {
    pub start: String,
}

/// Put `text` on the clipboard.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct CopyText {
    pub text: String,
}

/// Ask, then delete a local branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct DeleteBranch {
    pub name: String,
}

/// Ask, then delete a branch on its remote (`origin/feat`).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct DeleteRemoteBranch {
    pub name: String,
}

/// Open the Merge dialog with this branch chosen.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct MergeBranch {
    pub name: String,
}

/// Fetch one remote.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct FetchRemote {
    pub name: String,
}

/// Push a tag to a remote.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct PushTag {
    pub remote: String,
    pub name: String,
}

/// Ask, then delete a local tag.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct DeleteTag {
    pub name: String,
}

/// Apply a stash, keeping it.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ApplyStash {
    pub index: usize,
}

/// Apply a stash and drop it.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct PopStash {
    pub index: usize,
}

/// Ask, then drop a stash.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct DropStash {
    pub index: usize,
}

// History context menu actions: they name the commit (full hex id).

/// Ask, then check out a commit without a branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct CheckoutCommit {
    pub id: String,
}

/// Open the New branch dialog starting at a commit.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct BranchHere {
    pub id: String,
}

/// Open the New tag dialog at a commit.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct TagHere {
    pub id: String,
}

/// Cherry-pick a commit onto the current branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct CherryPickCommit {
    pub id: String,
}

/// Revert a commit with a new one.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct RevertCommit {
    pub id: String,
}

/// Reset the current branch to a commit; `Hard` asks first.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ResetHere {
    pub id: String,
    pub mode: ferris_service::ResetMode,
}

/// Copy a commit's whole message.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct CopyMessage {
    pub id: String,
}

// File context menu actions (`file_menu`): they name the file, relative to
// the repository, and what to do with it.

/// Open a file of the working tree in the editor.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct OpenFile {
    pub path: std::path::PathBuf,
}

/// Show a file of the working tree in Finder.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct RevealFile {
    pub path: std::path::PathBuf,
}

/// Open a file's change in the external diff tool.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct DiffToolFile {
    pub path: std::path::PathBuf,
    pub change: ferris_service::ToolChange,
}

/// Show the commits that changed a file (File history).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct LogFile {
    pub path: std::path::PathBuf,
}

/// Show who last changed each line of a file (Blame), at a commit's id, or
/// the working tree's version when `rev` is empty.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct BlameFile {
    pub path: std::path::PathBuf,
    pub rev: String,
}

/// Ask, then rebase the current branch onto `onto` (a branch name or a
/// commit id).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct RebaseOnto {
    pub onto: String,
}

/// Open the interactive rebase dialog for the commits after `id`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct RebaseInteractively {
    pub id: String,
}

/// Select a commit in History.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ShowCommit {
    pub id: String,
}

/// Ask, then put a file back to how it is in commit `source`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ResetFile {
    pub path: std::path::PathBuf,
    pub source: String,
}

/// Stage one file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct StageFile {
    pub path: std::path::PathBuf,
}

/// Unstage one file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct UnstageFile {
    pub path: std::path::PathBuf,
}

/// Ask, then discard one file's unstaged changes (delete it when untracked).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct DiscardFile {
    pub path: std::path::PathBuf,
    pub untracked: bool,
}

/// Ask, then take a file out of the index, keeping it on disk.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct StopTrackingFile {
    pub path: std::path::PathBuf,
}

/// Run a custom action by name, on a commit and a file when given.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct RunCustomAction {
    pub name: String,
    pub sha: Option<String>,
    pub file: Option<std::path::PathBuf>,
}

/// Save a commit's files as a .zip or .tar.gz.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ArchiveCommit {
    pub id: String,
}

/// Save a commit as a patch file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct CreateCommitPatch {
    pub id: String,
}

/// Open the Track with LFS dialog for a file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct TrackLfsFile {
    pub path: std::path::PathBuf,
}

/// Take or give back an LFS lock on a file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct LockFile {
    pub path: std::path::PathBuf,
    pub lock: bool,
}

/// Ask, then break someone else's LFS lock on a file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ForceUnlockFile {
    pub path: std::path::PathBuf,
    pub owner: String,
}

/// Ask, then remove a linked work tree.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct RemoveWorktree {
    pub path: std::path::PathBuf,
}

/// Open a repository folder in its own tab: a submodule (relative to the
/// repository) or a work tree (absolute).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct OpenInNewTab {
    pub path: std::path::PathBuf,
}

/// Check a submodule out at its recorded commit; `init` clones it first.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct UpdateSubmodule {
    pub path: std::path::PathBuf,
    pub init: bool,
}

/// Copy a submodule's URL from .gitmodules into this repository's config.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct SyncSubmodule {
    pub path: std::path::PathBuf,
}

/// Open the Ignore dialog for a file.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct IgnoreFile {
    pub path: std::path::PathBuf,
    /// In the index: ignoring it also stops tracking it.
    pub tracked: bool,
}

/// Resolve a conflicted file with one side, in git's terms (the menu has
/// already turned Mine / Theirs into it).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct ResolveFile {
    pub path: std::path::PathBuf,
    pub side: ferris_service::ConflictSide,
}

/// Open a conflicted file in the merge tool.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = ferris, no_json)]
pub struct MergeToolFile {
    pub path: std::path::PathBuf,
}

// List navigation, handled by `VirtualList` when it has focus.
actions!(
    list,
    [
        SelectPrev,
        SelectNext,
        SelectFirst,
        SelectLast,
        SelectPageUp,
        SelectPageDown,
        Activate,
        // Grow the diff's line selection by one changed line.
        ExtendPrev,
        ExtendNext
    ]
);

/// Key context of a focused `VirtualList`.
pub const LIST_CONTEXT: &str = "VirtualList";
/// Key context of a stageable `DiffView`.
pub const DIFF_CONTEXT: &str = "DiffView";
/// Key context of the confirm dialog.
pub const CONFIRM_CONTEXT: &str = "ConfirmDialog";
/// Key context of the commit form.
pub const COMMIT_CONTEXT: &str = "CommitForm";
/// Key context of the Settings window.
pub const SETTINGS_CONTEXT: &str = "Settings";

/// A repository action as the toolbar, the Repository menu and the keyboard
/// all offer it: one action each, so they can't drift apart.
pub struct RepoCommand {
    pub command: Command,
    pub label: &'static str,
    pub key: &'static str,
    pub action: fn() -> Box<dyn Action>,
}

pub const REPO_COMMANDS: [RepoCommand; 7] = [
    RepoCommand {
        command: Command::Commit,
        label: "Commit",
        key: "cmd-k",
        action: || Box::new(Commit),
    },
    RepoCommand {
        command: Command::Pull,
        label: "Pull",
        key: "cmd-shift-l",
        action: || Box::new(Pull),
    },
    RepoCommand {
        command: Command::Push,
        label: "Push",
        key: "cmd-shift-p",
        action: || Box::new(Push),
    },
    RepoCommand {
        command: Command::Fetch,
        label: "Fetch",
        key: "cmd-shift-f",
        action: || Box::new(Fetch),
    },
    RepoCommand {
        command: Command::Branch,
        label: "Branch",
        key: "cmd-shift-b",
        action: || Box::new(NewBranch),
    },
    RepoCommand {
        command: Command::Merge,
        label: "Merge",
        key: "cmd-shift-m",
        action: || Box::new(Merge),
    },
    RepoCommand {
        command: Command::Stash,
        label: "Stash",
        key: "cmd-shift-s",
        action: || Box::new(Stash),
    },
];

pub fn repo_command(command: Command) -> &'static RepoCommand {
    REPO_COMMANDS
        .iter()
        .find(|c| c.command == command)
        .unwrap_or(&REPO_COMMANDS[0])
}

/// The menu bar: the app menu and Repository, built from the same table.
/// The menu bar; the Repository menu lists `custom` actions.
pub fn menus(custom: &[crate::windows::custom_actions::CustomAction]) -> Vec<Menu> {
    vec![
        Menu::new("ferris-git").items([
            MenuItem::action("About ferris-git", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit ferris-git", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("Open…", OpenRepo),
            MenuItem::action("Clone…", CloneRepo),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
        ]),
        Menu::new("View").items([
            MenuItem::action("File Status", ShowFileStatus),
            MenuItem::action("History", ShowHistory),
            MenuItem::action("Jump to Commit…", JumpToCommit),
            MenuItem::separator(),
            MenuItem::action("Command Log", ToggleCommandLog),
            MenuItem::action("Refresh", Refresh),
        ]),
        Menu::new("Repository").items(
            repo_menu_items()
                .into_iter()
                .chain([
                    MenuItem::separator(),
                    MenuItem::action("Create Patch from Changes…", CreateChangesPatch),
                    MenuItem::action("Apply Patch…", ApplyPatchFile),
                    MenuItem::separator(),
                    MenuItem::action("Git Flow…", GitFlow),
                ])
                .chain(custom_actions_menu(custom))
                .chain([
                    MenuItem::action("Add Submodule…", AddSubmodule),
                    MenuItem::action("Add Worktree…", AddWorktree),
                    MenuItem::action("Forget Missing Worktrees", PruneWorktrees),
                    MenuItem::action("Download LFS Files", PullLfs),
                    MenuItem::action("Upload LFS Files", PushLfs),
                    MenuItem::action("Repository Settings…", ShowRepoSettings),
                    MenuItem::separator(),
                    MenuItem::action("Open in Terminal", OpenTerminal),
                    MenuItem::action("Open in Editor", OpenInEditor),
                    MenuItem::action("Reveal in Finder", RevealInFinder),
                ]),
        ),
        Menu::new("Help").items([MenuItem::action("Reveal Logs", RevealLogs)]),
    ]
}

fn repo_menu_items() -> Vec<MenuItem> {
    REPO_COMMANDS
        .iter()
        .map(|c| MenuItem::Action {
            name: menu_label(c.command).into(),
            action: (c.action)(),
            os_action: None,
            checked: false,
            disabled: false,
        })
        .collect()
}

fn menu_label(command: Command) -> &'static str {
    match command {
        Command::Commit => "Commit…",
        Command::Pull => "Pull…",
        Command::Push => "Push…",
        Command::Fetch => "Fetch",
        Command::Branch => "New Branch…",
        Command::Merge => "Merge…",
        Command::Stash => "Stash Changes…",
    }
}

/// Default shortcuts. User-remappable shortcuts come later (M5).
pub fn bind_keys(cx: &mut App) {
    for c in &REPO_COMMANDS {
        match KeyBinding::load(c.key, (c.action)(), None, false, None, cx) {
            Ok(binding) => cx.bind_keys([binding]),
            Err(err) => tracing::error!("bad shortcut {}: {err}", c.key),
        }
    }
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("escape", Cancel, Some(SETTINGS_CONTEXT)),
        KeyBinding::new("cmd-r", Refresh, None),
        KeyBinding::new("cmd-o", OpenRepo, None),
        KeyBinding::new("cmd-shift-n", CloneRepo, None),
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-shift-c", ToggleCommandLog, None),
        KeyBinding::new("cmd-1", ShowFileStatus, None),
        KeyBinding::new("cmd-2", ShowHistory, None),
        KeyBinding::new("cmd-l", JumpToCommit, None),
        KeyBinding::new("cmd-shift-,", ShowRepoSettings, None),
        // In the File Status lists; other lists ignore them.
        KeyBinding::new("space", ToggleStage, Some(LIST_CONTEXT)),
        KeyBinding::new("backspace", UnstageSelected, Some(LIST_CONTEXT)),
        KeyBinding::new("escape", ClearSelection, Some(DIFF_CONTEXT)),
        KeyBinding::new("up", SelectPrev, Some(DIFF_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-up", ExtendPrev, Some(DIFF_CONTEXT)),
        KeyBinding::new("shift-down", ExtendNext, Some(DIFF_CONTEXT)),
        KeyBinding::new("space", ToggleStage, Some(DIFF_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(CONFIRM_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(COMMIT_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(CONFIRM_CONTEXT)),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrev, None),
        KeyBinding::new("up", SelectPrev, Some(LIST_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(LIST_CONTEXT)),
        KeyBinding::new("home", SelectFirst, Some(LIST_CONTEXT)),
        KeyBinding::new("cmd-up", SelectFirst, Some(LIST_CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(LIST_CONTEXT)),
        KeyBinding::new("cmd-down", SelectLast, Some(LIST_CONTEXT)),
        KeyBinding::new("pageup", SelectPageUp, Some(LIST_CONTEXT)),
        KeyBinding::new("pagedown", SelectPageDown, Some(LIST_CONTEXT)),
        KeyBinding::new("enter", Activate, Some(LIST_CONTEXT)),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &OpenSettings, cx| crate::windows::settings_window::open(cx));
    cx.on_action(|_: &About, cx| crate::windows::about_window::open(cx));
    cx.on_action(|_: &RevealLogs, _| crate::logs::reveal());
}

/// "Custom Actions", a submenu of every action run on the repository;
/// none until one is added in Settings.
fn custom_actions_menu(
    custom: &[crate::windows::custom_actions::CustomAction],
) -> Option<MenuItem> {
    if custom.is_empty() {
        return None;
    }
    Some(MenuItem::submenu(Menu::new("Custom Actions").items(
        custom.iter().map(|a| {
            MenuItem::action(
                a.name.clone(),
                RunCustomAction {
                    name: a.name.clone(),
                    sha: None,
                    file: None,
                },
            )
        }),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Not a glob: `gpui_kit::*` exports a `test` macro that would shadow `#[test]`.
    use gpui_kit::{
        Context, FocusHandle, InteractiveElement, IntoElement, Render, Styled, TestAppContext,
        Window, div,
    };

    struct Probe {
        focus: FocusHandle,
        refreshed: usize,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.focus)
                .on_action(cx.listener(|this, _: &Refresh, _, _| this.refreshed += 1))
                .size_full()
        }
    }

    #[gpui_kit::test]
    fn shortcut_dispatches_to_focused_view(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Probe {
                focus,
                refreshed: 0,
            }
        });
        cx.simulate_keystrokes("cmd-r");
        assert_eq!(probe.read_with(cx, |p, _| p.refreshed), 1);
    }

    /// Records the app-wide actions that reach it.
    struct Globals {
        focus: FocusHandle,
        seen: Vec<&'static str>,
    }

    impl Render for Globals {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut d = div().track_focus(&self.focus).size_full();
            macro_rules! record {
                ($($a:ident),*) => {$(
                    d = d.on_action(cx.listener(|this, a: &$a, _, _| this.seen.push(a.name())));
                )*};
            }
            record!(
                ShowFileStatus,
                ShowHistory,
                JumpToCommit,
                Refresh,
                ToggleCommandLog,
                OpenRepo,
                CloneRepo,
                NewTab,
                CloseTab,
                OpenSettings
            );
            d
        }
    }

    /// The shortcuts in the feature spec that aren't toolbar commands (those
    /// are checked below; Space and ⌫ in the file lists and ⌘↩ in the
    /// message box are tested with their views).
    #[gpui_kit::test]
    fn every_app_shortcut_sends_its_action(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (globals, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Globals {
                focus,
                seen: Vec::new(),
            }
        });
        for (keys, action) in [
            ("cmd-1", ShowFileStatus.name()),
            ("cmd-2", ShowHistory.name()),
            ("cmd-l", JumpToCommit.name()),
            ("cmd-r", Refresh.name()),
            ("cmd-shift-c", ToggleCommandLog.name()),
            ("cmd-o", OpenRepo.name()),
            ("cmd-shift-n", CloneRepo.name()),
            ("cmd-t", NewTab.name()),
            ("cmd-w", CloseTab.name()),
            ("cmd-,", OpenSettings.name()),
        ] {
            cx.simulate_keystrokes(keys);
            let seen = globals.read_with(cx, |g, _| g.seen.last().copied());
            assert_eq!(seen, Some(action), "{keys}");
        }
    }

    /// Every action in a menu, by name, submenus included.
    fn menu_actions(items: &[MenuItem], out: &mut Vec<&'static str>) {
        for item in items {
            match item {
                MenuItem::Action { action, .. } => out.push(action.name()),
                MenuItem::Submenu(menu) => menu_actions(&menu.items, out),
                _ => {}
            }
        }
    }

    /// Menu audit: every app action is in the menu bar, except the ones
    /// that only make sense where focus is (named here, with why).
    #[test]
    fn every_app_action_is_in_a_menu() {
        let mut in_menus = Vec::new();
        for menu in menus(&[]) {
            menu_actions(&menu.items, &mut in_menus);
        }
        let contextual = [
            // Focus movement and list keys.
            FocusNext.name(),
            FocusPrev.name(),
            // File list keys (Space / ⌫) for the selected rows; the file's
            // own checkbox does the same.
            ToggleStage.name(),
            UnstageSelected.name(),
            // Diff line selection, confirm dialogs and the commit form.
            ClearSelection.name(),
            Cancel.name(),
            Confirm.name(),
        ];
        let all = [
            Quit.name(),
            RevealLogs.name(),
            Refresh.name(),
            Commit.name(),
            Pull.name(),
            Push.name(),
            Fetch.name(),
            NewBranch.name(),
            Merge.name(),
            Stash.name(),
            OpenTerminal.name(),
            OpenInEditor.name(),
            RevealInFinder.name(),
            OpenRepo.name(),
            CloneRepo.name(),
            NewTab.name(),
            CloseTab.name(),
            ShowFileStatus.name(),
            ShowHistory.name(),
            ToggleCommandLog.name(),
            OpenSettings.name(),
            About.name(),
        ];
        for name in all {
            assert!(in_menus.contains(&name), "{name} has no menu item");
        }
        for name in contextual {
            assert!(!in_menus.contains(&name), "{name} is contextual");
        }
        let mut seen = in_menus.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), in_menus.len(), "no action twice: {in_menus:?}");
    }

    /// Records every repository action that reaches it.
    struct Sink {
        focus: FocusHandle,
        seen: Vec<&'static str>,
    }

    impl Render for Sink {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut d = div().track_focus(&self.focus).size_full();
            macro_rules! record {
                ($($a:ident),*) => {$(
                    d = d.on_action(cx.listener(|this, a: &$a, _, _| this.seen.push(a.name())));
                )*};
            }
            record!(Commit, Pull, Push, Fetch, NewBranch, Merge, Stash);
            d
        }
    }

    #[gpui_kit::test]
    fn toolbar_menu_and_keys_send_the_same_action(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (sink, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Sink {
                focus,
                seen: Vec::new(),
            }
        });
        let menu = repo_menu_items();
        assert_eq!(menu.len(), REPO_COMMANDS.len());
        for (c, item) in REPO_COMMANDS.iter().zip(&menu) {
            let toolbar = (c.action)().name();
            let MenuItem::Action { action, .. } = item else {
                panic!("{} is not an action item", c.label);
            };
            assert_eq!(action.name(), toolbar, "menu item for {}", c.label);
            cx.simulate_keystrokes(c.key);
            let seen = sink.read_with(cx, |s, _| s.seen.last().copied());
            assert_eq!(seen, Some(toolbar), "shortcut {} for {}", c.key, c.label);
        }
        assert_eq!(sink.read_with(cx, |s, _| s.seen.len()), REPO_COMMANDS.len());
    }
}
