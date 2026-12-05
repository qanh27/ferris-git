//! The history's right-click menu for a commit. Each item is an action from
//! `actions.rs`, shown in a native menu.

use ferris_core::Oid;
use ferris_service::ResetMode;

use crate::actions::{
    ArchiveCommit, BranchHere, CheckoutCommit, CherryPickCommit, CopyMessage, CopyText,
    CreateCommitPatch, RebaseInteractively, RebaseOnto, ResetHere, RevertCommit, TagHere,
};
use crate::menus::side_menu::{Entry, item};

/// The commit that was right-clicked, and what the repository allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: Oid,
    /// HEAD is at this commit.
    pub is_head: bool,
    pub is_merge: bool,
    /// A merge, rebase, … is in progress.
    pub busy: bool,
    /// The checked-out branch; `None` when detached or unborn.
    pub branch: Option<String>,
}

fn disabled_if(entry: Entry, off: bool) -> Entry {
    crate::menus::side_menu::disabled_if(entry, off)
}

pub fn entries(t: &Target) -> Vec<Entry> {
    let id = t.id.to_string();
    let onto = t.branch.as_deref().unwrap_or("HEAD");
    let reset = |label: String, mode| {
        disabled_if(
            item(
                label,
                ResetHere {
                    id: id.clone(),
                    mode,
                },
            ),
            t.is_head || t.busy || t.branch.is_none(),
        )
    };
    let reset_label = |how: &str| match &t.branch {
        Some(b) => format!("Reset {b} to Here, {how}"),
        None => format!("Reset to Here, {how}"),
    };
    vec![
        disabled_if(
            item("Check Out Commit…", CheckoutCommit { id: id.clone() }),
            t.is_head,
        ),
        item("New Branch Here…", BranchHere { id: id.clone() }),
        item("New Tag Here…", TagHere { id: id.clone() }),
        Entry::Separator,
        disabled_if(
            item(
                format!("Cherry-pick onto {onto}"),
                CherryPickCommit { id: id.clone() },
            ),
            // A merge needs -m to say which side; git refuses without.
            t.is_head || t.is_merge || t.busy,
        ),
        disabled_if(
            item("Revert Commit", RevertCommit { id: id.clone() }),
            t.is_merge || t.busy,
        ),
        disabled_if(
            item(
                format!("Rebase {onto} onto This Commit…"),
                RebaseOnto { onto: id.clone() },
            ),
            t.is_head || t.busy || t.branch.is_none(),
        ),
        disabled_if(
            item(
                "Rebase Children Interactively…",
                RebaseInteractively { id: id.clone() },
            ),
            t.is_head || t.busy || t.branch.is_none(),
        ),
        Entry::Separator,
        reset(reset_label("Keep Changes Staged"), ResetMode::Soft),
        reset(reset_label("Keep Changes Unstaged"), ResetMode::Mixed),
        reset(
            format!("{}…", reset_label("Discard Changes")),
            ResetMode::Hard,
        ),
        Entry::Separator,
        // format-patch skips merges: there would be nothing to save.
        disabled_if(
            item("Create Patch…", CreateCommitPatch { id: id.clone() }),
            t.is_merge,
        ),
        item("Archive…", ArchiveCommit { id: id.clone() }),
        item("Copy SHA", CopyText { text: id.clone() }),
        item("Copy Message", CopyMessage { id }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            id: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
            is_head: false,
            is_merge: false,
            busy: false,
            branch: Some("main".into()),
        }
    }

    /// (label, action name, disabled), separators as "—".
    fn items(t: &Target) -> Vec<(String, &'static str, bool)> {
        entries(t)
            .into_iter()
            .map(|e| match e {
                Entry::Item {
                    label,
                    action,
                    disabled,
                } => (label, action.name(), disabled),
                Entry::Separator => ("—".into(), "", false),
            })
            .collect()
    }

    #[test]
    fn the_menu_reads_as_specced_and_every_item_is_an_action() {
        let all = items(&target());
        let labels: Vec<&str> = all.iter().map(|i| i.0.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Check Out Commit…",
                "New Branch Here…",
                "New Tag Here…",
                "—",
                "Cherry-pick onto main",
                "Revert Commit",
                "Rebase main onto This Commit…",
                "Rebase Children Interactively…",
                "—",
                "Reset main to Here, Keep Changes Staged",
                "Reset main to Here, Keep Changes Unstaged",
                "Reset main to Here, Discard Changes…",
                "—",
                "Create Patch…",
                "Archive…",
                "Copy SHA",
                "Copy Message",
            ]
        );
        for (label, action, disabled) in &all {
            if label != "—" {
                assert!(action.starts_with("ferris::"), "{label}: {action}");
                assert!(!disabled, "{label}");
            }
        }
    }

    fn off(t: &Target) -> Vec<String> {
        items(t).into_iter().filter(|i| i.2).map(|i| i.0).collect()
    }

    #[test]
    fn items_that_cannot_apply_are_disabled() {
        let head = Target {
            is_head: true,
            ..target()
        };
        assert_eq!(
            off(&head),
            [
                "Check Out Commit…",
                "Cherry-pick onto main",
                "Rebase main onto This Commit…",
                "Rebase Children Interactively…",
                "Reset main to Here, Keep Changes Staged",
                "Reset main to Here, Keep Changes Unstaged",
                "Reset main to Here, Discard Changes…",
            ]
        );
        let merge = Target {
            is_merge: true,
            ..target()
        };
        assert_eq!(
            off(&merge),
            ["Cherry-pick onto main", "Revert Commit", "Create Patch…"]
        );
        let busy = Target {
            busy: true,
            ..target()
        };
        assert_eq!(
            off(&busy).len(),
            7,
            "cherry-pick, revert, two rebases, three resets"
        );
        let detached = Target {
            branch: None,
            ..target()
        };
        let d = items(&detached);
        assert_eq!(d[4].0, "Cherry-pick onto HEAD");
        assert_eq!(d[6].0, "Rebase HEAD onto This Commit…");
        assert!(d[6].2, "nothing to rebase when detached");
        assert!(d[7].2, "nor interactively");
        assert_eq!(d[9].0, "Reset to Here, Keep Changes Staged");
        assert!(d[9].2 && d[10].2 && d[11].2);
    }
}
