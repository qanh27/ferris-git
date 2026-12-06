//! The sidebar's right-click menus. Each item is an action from
//! `actions.rs`, shown in a native menu.

use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::{Action, App, Pixels, Point, Window};

use crate::actions::{
    ApplyStash, BranchFrom, CheckoutBranch, CopyText, DeleteBranch, DeleteRemoteBranch, DeleteTag,
    DropStash, FetchRemote, ForceUnlockFile, LockFile, MergeBranch, OpenInNewTab, PopStash,
    PruneWorktrees, Push, PushTag, RebaseOnto, RemoveWorktree, SyncSubmodule, TrackBranch,
    UpdateSubmodule,
};
use crate::views::sidebar::Open;

/// The row that was right-clicked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Local {
        name: String,
        current: bool,
    },
    /// `open` is what double-click does (check out, or track).
    Remote {
        name: String,
        open: Option<Open>,
    },
    /// A remote's folder row.
    RemoteName {
        name: String,
    },
    /// `push_to` is the remote a push goes to; `None` with no remote.
    Tag {
        name: String,
        push_to: Option<String>,
    },
    Stash {
        index: usize,
    },
    Submodule {
        path: std::path::PathBuf,
        state: ferris_core::SubmoduleState,
    },
    Worktree(ferris_core::WorktreeInfo),
    LfsLock(ferris_core::LfsLock),
}

pub enum Entry {
    Item {
        label: String,
        action: Box<dyn Action>,
        disabled: bool,
    },
    Separator,
}

pub fn item(label: impl Into<String>, action: impl Action) -> Entry {
    Entry::Item {
        label: label.into(),
        action: Box::new(action),
        disabled: false,
    }
}

pub fn disabled_if(entry: Entry, off: bool) -> Entry {
    match entry {
        Entry::Item { label, action, .. } => Entry::Item {
            label,
            action,
            disabled: off,
        },
        sep => sep,
    }
}

pub fn entries(target: &Target) -> Vec<Entry> {
    let copy = |name: &str| {
        item(
            "Copy Name",
            CopyText {
                text: name.to_owned(),
            },
        )
    };
    let branch_from = |name: &str| {
        item(
            format!("New Branch from {name}…"),
            BranchFrom {
                start: name.to_owned(),
            },
        )
    };
    let rebase = |name: &str| {
        item(
            "Rebase Current Branch onto This…",
            RebaseOnto {
                onto: name.to_owned(),
            },
        )
    };
    let merge = |name: &str| {
        item(
            "Merge into Current Branch…",
            MergeBranch {
                name: name.to_owned(),
            },
        )
    };
    match target {
        Target::Local { name, current } => vec![
            disabled_if(
                item("Check Out", CheckoutBranch { name: name.clone() }),
                *current,
            ),
            branch_from(name),
            disabled_if(merge(name), *current),
            disabled_if(rebase(name), *current),
            disabled_if(item("Push…", Push), !*current),
            Entry::Separator,
            copy(name),
            Entry::Separator,
            disabled_if(
                item(
                    format!("Delete {name}…"),
                    DeleteBranch { name: name.clone() },
                ),
                *current,
            ),
        ],
        Target::Remote { name, open } => {
            let check_out = match open {
                Some(Open::Checkout(local)) => item(
                    "Check Out",
                    CheckoutBranch {
                        name: local.clone(),
                    },
                ),
                Some(Open::Track(remote_branch)) => item(
                    "Check Out",
                    TrackBranch {
                        remote_branch: remote_branch.clone(),
                    },
                ),
                // Its local branch is already checked out.
                None => disabled_if(
                    item(
                        "Check Out",
                        TrackBranch {
                            remote_branch: name.clone(),
                        },
                    ),
                    true,
                ),
            };
            vec![
                check_out,
                branch_from(name),
                merge(name),
                rebase(name),
                Entry::Separator,
                copy(name),
                Entry::Separator,
                item(
                    format!("Delete {name}…"),
                    DeleteRemoteBranch { name: name.clone() },
                ),
            ]
        }
        Target::RemoteName { name } => vec![
            item(format!("Fetch {name}"), FetchRemote { name: name.clone() }),
            Entry::Separator,
            copy(name),
        ],
        Target::Tag { name, push_to } => vec![
            match push_to {
                Some(remote) => item(
                    format!("Push to {remote}"),
                    PushTag {
                        remote: remote.clone(),
                        name: name.clone(),
                    },
                ),
                None => disabled_if(
                    item(
                        "Push to Remote",
                        PushTag {
                            remote: String::new(),
                            name: name.clone(),
                        },
                    ),
                    true,
                ),
            },
            branch_from(name),
            Entry::Separator,
            copy(name),
            Entry::Separator,
            item(format!("Delete {name}…"), DeleteTag { name: name.clone() }),
        ],
        Target::Stash { index } => vec![
            item("Apply", ApplyStash { index: *index }),
            item("Pop", PopStash { index: *index }),
            Entry::Separator,
            item("Drop…", DropStash { index: *index }),
        ],
        Target::LfsLock(l) => vec![
            item(
                "Unlock",
                LockFile {
                    path: l.path.clone(),
                    lock: false,
                },
            ),
            item(
                "Force Unlock…",
                ForceUnlockFile {
                    path: l.path.clone(),
                    owner: l.owner.clone(),
                },
            ),
            Entry::Separator,
            item(
                "Copy Path",
                CopyText {
                    text: l.path.display().to_string(),
                },
            ),
        ],
        Target::Worktree(w) => vec![
            disabled_if(
                item(
                    "Open in New Tab",
                    OpenInNewTab {
                        path: w.path.clone(),
                    },
                ),
                w.is_current || w.prunable,
            ),
            disabled_if(
                item(
                    "Remove…",
                    RemoveWorktree {
                        path: w.path.clone(),
                    },
                ),
                w.is_main || w.is_current || w.prunable,
            ),
            disabled_if(
                item("Forget Missing Worktrees", PruneWorktrees),
                !w.prunable,
            ),
            Entry::Separator,
            item(
                "Copy Path",
                CopyText {
                    text: w.path.display().to_string(),
                },
            ),
        ],
        Target::Submodule { path, state } => {
            use ferris_core::SubmoduleState::*;
            let fresh = *state == NotInitialized;
            let update = if fresh {
                item(
                    "Initialize",
                    UpdateSubmodule {
                        path: path.clone(),
                        init: true,
                    },
                )
            } else {
                disabled_if(
                    item(
                        "Update to Recorded Commit…",
                        UpdateSubmodule {
                            path: path.clone(),
                            init: false,
                        },
                    ),
                    *state != Moved,
                )
            };
            vec![
                disabled_if(
                    item("Open in New Tab", OpenInNewTab { path: path.clone() }),
                    fresh,
                ),
                update,
                item("Sync URL", SyncSubmodule { path: path.clone() }),
                Entry::Separator,
                item(
                    "Copy Path",
                    CopyText {
                        text: path.display().to_string(),
                    },
                ),
            ]
        }
    }
}

/// Show the menu for `target` at `position`; the chosen item's action is
/// dispatched to the window.
pub fn show(target: &Target, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    show_entries(entries(target), position, window, cx);
}

/// Show `entries` as a native menu at `position`.
pub fn show_entries(
    entries: Vec<Entry>,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut menu = NativeMenu::new();
    for entry in entries {
        menu = match entry {
            Entry::Item {
                label,
                action,
                disabled,
            } => menu.menu_with_disabled(label, disabled, action),
            Entry::Separator => menu.separator(),
        };
    }
    menu.show(position, window, cx);
}

#[cfg(test)]
mod tests {
    use super::{Entry, Target, entries};
    use crate::views::sidebar::Open;

    fn all_targets() -> Vec<Target> {
        vec![
            Target::Local {
                name: "main".into(),
                current: true,
            },
            Target::Local {
                name: "feature/x".into(),
                current: false,
            },
            Target::Remote {
                name: "origin/main".into(),
                open: Some(Open::Checkout("main".into())),
            },
            Target::Remote {
                name: "origin/dev".into(),
                open: Some(Open::Track("origin/dev".into())),
            },
            Target::Remote {
                name: "origin/main".into(),
                open: None,
            },
            Target::RemoteName {
                name: "origin".into(),
            },
            Target::Tag {
                name: "v1".into(),
                push_to: Some("origin".into()),
            },
            Target::Tag {
                name: "v1".into(),
                push_to: None,
            },
            Target::Stash { index: 2 },
            Target::Submodule {
                path: "vendor/lib".into(),
                state: ferris_core::SubmoduleState::Moved,
            },
        ]
    }

    /// (label, action name, disabled) for each item.
    fn items(target: &Target) -> Vec<(String, &'static str, bool)> {
        entries(target)
            .into_iter()
            .filter_map(|e| match e {
                Entry::Item {
                    label,
                    action,
                    disabled,
                } => Some((label, action.name(), disabled)),
                Entry::Separator => None,
            })
            .collect()
    }

    #[test]
    fn every_item_is_an_app_action() {
        for target in all_targets() {
            for (label, action, _) in items(&target) {
                assert!(
                    action.starts_with("ferris::"),
                    "{label} in {target:?} sends {action}"
                );
            }
        }
    }

    #[test]
    fn items_that_cannot_apply_are_disabled() {
        let current = items(&Target::Local {
            name: "main".into(),
            current: true,
        });
        let off: Vec<&str> = current
            .iter()
            .filter(|i| i.2)
            .map(|i| i.0.as_str())
            .collect();
        assert_eq!(
            off,
            [
                "Check Out",
                "Merge into Current Branch…",
                "Rebase Current Branch onto This…",
                "Delete main…"
            ]
        );
        let other = items(&Target::Local {
            name: "dev".into(),
            current: false,
        });
        let off: Vec<&str> = other.iter().filter(|i| i.2).map(|i| i.0.as_str()).collect();
        assert_eq!(off, ["Push…"]);
        let tag = items(&Target::Tag {
            name: "v1".into(),
            push_to: None,
        });
        assert!(tag[0].2, "no remote to push a tag to");
        let remote = items(&Target::Remote {
            name: "origin/dev".into(),
            open: Some(Open::Track("origin/dev".into())),
        });
        assert_eq!(
            remote[0],
            ("Check Out".into(), "ferris::TrackBranch", false)
        );
    }

    #[test]
    fn stash_menu_reads_as_specced() {
        let labels: Vec<String> = items(&Target::Stash { index: 0 })
            .into_iter()
            .map(|i| i.0)
            .collect();
        assert_eq!(labels, ["Apply", "Pop", "Drop…"]);
    }

    #[test]
    fn submodule_menu_follows_its_state() {
        use ferris_core::SubmoduleState::*;
        let menu = |state| {
            items(&Target::Submodule {
                path: "vendor/lib".into(),
                state,
            })
            .into_iter()
            .map(|(label, _, off)| (label, off))
            .collect::<Vec<_>>()
        };
        let fresh = menu(NotInitialized);
        assert_eq!(fresh[0], ("Open in New Tab".into(), true));
        assert_eq!(fresh[1], ("Initialize".into(), false));
        assert_eq!(menu(Moved)[1], ("Update to Recorded Commit…".into(), false));
        assert_eq!(
            menu(UpToDate)[1],
            ("Update to Recorded Commit…".into(), true)
        );
        assert_eq!(menu(UpToDate)[0], ("Open in New Tab".into(), false));
    }
}
