//! Right-click menus on file rows: a commit's changed files and the File
//! Status lists. Each item is an action from `actions.rs`, shown in a native
//! menu.

use std::path::{Path, PathBuf};

use ferris_core::{FileState, Oid};
use ferris_service::ToolChange;

use crate::actions::{
    BlameFile, CopyText, DiffToolFile, DiscardFile, IgnoreFile, LockFile, LogFile, MergeToolFile,
    OpenFile, ResetFile, ResolveFile, RevealFile, StageFile, StopTrackingFile, TrackLfsFile,
    UnstageFile,
};
use crate::menus::side_menu::{Entry, disabled_if, item};

const HISTORY_READY: bool = true;
const BLAME_READY: bool = true;

/// A file in a commit's changed files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFile {
    pub path: PathBuf,
    pub commit: Oid,
    /// The commit's first parent; `None` for a root commit.
    pub parent: Option<Oid>,
    /// The list is a range between two commits, not one commit's changes.
    pub comparing: bool,
    /// A merge, rebase, … is in progress.
    pub busy: bool,
    /// The file is in the working tree now.
    pub on_disk: bool,
}

/// A row in one of the File Status lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusFile {
    pub path: PathBuf,
    /// In the staged list (else the unstaged one).
    pub staged: bool,
    pub state: FileState,
    /// A rebase is in progress, which swaps git's sides (see `resolve`).
    pub rebasing: bool,
    pub on_disk: bool,
    /// Git sends this file through LFS.
    pub lfs: bool,
}

/// Open in Editor · Reveal in Finder · Copy Path.
fn places(path: &Path, on_disk: bool) -> [Entry; 3] {
    [
        disabled_if(
            item(
                "Open in Editor",
                OpenFile {
                    path: path.to_path_buf(),
                },
            ),
            !on_disk,
        ),
        disabled_if(
            item(
                "Reveal in Finder",
                RevealFile {
                    path: path.to_path_buf(),
                },
            ),
            !on_disk,
        ),
        item(
            "Copy Path",
            CopyText {
                text: path.display().to_string(),
            },
        ),
    ]
}

/// Log Selected… · Annotate Selected…, blaming `rev` ("" for the working
/// tree's version).
fn history(path: &Path, rev: String, known: bool) -> [Entry; 2] {
    [
        disabled_if(
            item(
                "Log Selected…",
                LogFile {
                    path: path.to_path_buf(),
                },
            ),
            !HISTORY_READY || !known,
        ),
        disabled_if(
            item(
                "Annotate Selected…",
                BlameFile {
                    path: path.to_path_buf(),
                    rev,
                },
            ),
            !BLAME_READY || !known,
        ),
    ]
}

pub fn commit_entries(f: &CommitFile) -> Vec<Entry> {
    let path = &f.path;
    let reset = |label: &str, source: Option<Oid>| {
        disabled_if(
            item(
                label,
                ResetFile {
                    path: path.clone(),
                    source: source.map(|id| id.to_string()).unwrap_or_default(),
                },
            ),
            source.is_none() || f.comparing || f.busy,
        )
    };
    let mut out: Vec<Entry> = places(path, f.on_disk).into();
    out.push(Entry::Separator);
    out.push(disabled_if(
        item(
            "Open in External Diff Tool",
            DiffToolFile {
                path: path.clone(),
                change: ToolChange::Commit(f.commit),
            },
        ),
        f.parent.is_none() || f.comparing,
    ));
    out.push(Entry::Separator);
    out.extend(history(path, f.commit.to_string(), true));
    out.push(Entry::Separator);
    out.push(reset("Reset to Commit…", Some(f.commit)));
    out.push(reset("Reset to Parent Commit…", f.parent));
    out
}

pub fn status_entries(f: &StatusFile) -> Vec<Entry> {
    let path = &f.path;
    let untracked = f.state == FileState::Untracked;
    let conflicted = f.state == FileState::Conflicted;
    let deleted = f.state == FileState::Deleted;
    let mut out = Vec::new();
    if f.staged {
        out.push(item("Unstage", UnstageFile { path: path.clone() }));
    } else {
        if !conflicted {
            out.push(item("Stage", StageFile { path: path.clone() }));
        }
        out.push(item(
            "Discard…",
            DiscardFile {
                path: path.clone(),
                untracked,
            },
        ));
    }
    if conflicted {
        use crate::resolve::{Choice, git_side};
        let resolve = |choice| ResolveFile {
            path: path.clone(),
            side: git_side(choice, f.rebasing),
        };
        out.push(item("Resolve Using Mine", resolve(Choice::Mine)));
        out.push(item("Resolve Using Theirs", resolve(Choice::Theirs)));
        out.push(item(
            "Open in Merge Tool",
            MergeToolFile { path: path.clone() },
        ));
    }
    out.push(Entry::Separator);
    out.extend(places(path, f.on_disk && !deleted));
    out.push(Entry::Separator);
    out.push(disabled_if(
        item(
            "Open in External Diff Tool",
            DiffToolFile {
                path: path.clone(),
                change: if f.staged {
                    ToolChange::Staged
                } else {
                    ToolChange::Unstaged
                },
            },
        ),
        untracked || conflicted,
    ));
    out.push(Entry::Separator);
    out.extend(history(path, String::new(), !untracked));
    out.push(Entry::Separator);
    out.push(disabled_if(
        item(
            "Ignore…",
            IgnoreFile {
                path: path.clone(),
                tracked: !untracked,
            },
        ),
        conflicted,
    ));
    out.push(disabled_if(
        item("Stop Tracking…", StopTrackingFile { path: path.clone() }),
        untracked,
    ));
    out.push(Entry::Separator);
    if f.lfs {
        // A lock names a file the server knows: one that was committed.
        let lock = |label: &str, lock| {
            disabled_if(
                item(
                    label,
                    LockFile {
                        path: path.clone(),
                        lock,
                    },
                ),
                untracked,
            )
        };
        out.push(lock("Lock", true));
        out.push(lock("Unlock", false));
    } else {
        out.push(disabled_if(
            item("Track with LFS…", TrackLfsFile { path: path.clone() }),
            conflicted,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferris_service::ConflictSide;

    /// "Label" or "(Label)" when disabled; "—" for separators.
    fn labels(entries: Vec<Entry>) -> Vec<String> {
        entries
            .into_iter()
            .map(|e| match e {
                Entry::Item {
                    label, disabled, ..
                } if disabled => format!("({label})"),
                Entry::Item { label, .. } => label,
                Entry::Separator => "—".into(),
            })
            .collect()
    }

    fn oid(n: u8) -> Oid {
        Oid::from_hex(format!("{n:040x}").as_bytes()).unwrap()
    }

    fn commit_file() -> CommitFile {
        CommitFile {
            path: "src/a.rs".into(),
            commit: oid(2),
            parent: Some(oid(1)),
            comparing: false,
            busy: false,
            on_disk: true,
        }
    }

    #[test]
    fn a_commits_file_menu_in_order() {
        assert_eq!(
            labels(commit_entries(&commit_file())),
            [
                "Open in Editor",
                "Reveal in Finder",
                "Copy Path",
                "—",
                "Open in External Diff Tool",
                "—",
                "Log Selected…",
                "Annotate Selected…",
                "—",
                "Reset to Commit…",
                "Reset to Parent Commit…",
            ]
        );
    }

    #[test]
    fn root_commits_comparisons_and_deleted_files_disable_what_cant_apply() {
        let root = CommitFile {
            parent: None,
            on_disk: false,
            ..commit_file()
        };
        let got = labels(commit_entries(&root));
        for off in [
            "(Open in Editor)",
            "(Reveal in Finder)",
            "(Open in External Diff Tool)",
            "(Reset to Parent Commit…)",
        ] {
            assert!(got.contains(&off.to_string()), "{off} in {got:?}");
        }
        assert!(got.contains(&"Reset to Commit…".to_string()));

        let comparing = CommitFile {
            comparing: true,
            ..commit_file()
        };
        let got = labels(commit_entries(&comparing));
        assert!(got.contains(&"(Reset to Commit…)".to_string()));
        assert!(got.contains(&"(Open in External Diff Tool)".to_string()));
    }

    #[test]
    fn reset_items_carry_their_source() {
        let sources: Vec<String> = commit_entries(&commit_file())
            .into_iter()
            .filter_map(|e| match e {
                Entry::Item { action, .. } => action
                    .as_any()
                    .downcast_ref::<ResetFile>()
                    .map(|r| r.source.clone()),
                Entry::Separator => None,
            })
            .collect();
        assert_eq!(sources, [oid(2).to_string(), oid(1).to_string()]);
    }

    fn status_file(staged: bool, state: FileState) -> StatusFile {
        StatusFile {
            path: "a.txt".into(),
            staged,
            state,
            rebasing: false,
            on_disk: true,
            lfs: false,
        }
    }

    #[test]
    fn file_status_menus_for_each_kind_of_row() {
        assert_eq!(
            labels(status_entries(&status_file(false, FileState::Modified))),
            [
                "Stage",
                "Discard…",
                "—",
                "Open in Editor",
                "Reveal in Finder",
                "Copy Path",
                "—",
                "Open in External Diff Tool",
                "—",
                "Log Selected…",
                "Annotate Selected…",
                "—",
                "Ignore…",
                "Stop Tracking…",
                "—",
                "Track with LFS…",
            ]
        );
        let lfs = labels(status_entries(&StatusFile {
            lfs: true,
            ..status_file(false, FileState::Modified)
        }));
        assert_eq!(
            lfs[lfs.len() - 2..],
            ["Lock".to_string(), "Unlock".to_string()]
        );
        let staged = labels(status_entries(&status_file(true, FileState::Added)));
        assert_eq!(staged[..2], ["Unstage".to_string(), "—".to_string()]);

        let untracked = labels(status_entries(&status_file(false, FileState::Untracked)));
        for off in ["(Open in External Diff Tool)", "(Stop Tracking…)"] {
            assert!(untracked.contains(&off.to_string()), "{off}");
        }

        let conflicted = labels(status_entries(&status_file(false, FileState::Conflicted)));
        assert_eq!(
            conflicted[..5],
            [
                "Discard…",
                "Resolve Using Mine",
                "Resolve Using Theirs",
                "Open in Merge Tool",
                "—"
            ]
            .map(String::from)
        );
    }

    #[test]
    fn mine_and_theirs_swap_during_a_rebase() {
        let side_of = |rebasing: bool, label: &str| {
            status_entries(&StatusFile {
                rebasing,
                ..status_file(false, FileState::Conflicted)
            })
            .into_iter()
            .find_map(|e| match e {
                Entry::Item {
                    label: l, action, ..
                } if l == label => action
                    .as_any()
                    .downcast_ref::<ResolveFile>()
                    .map(|r| r.side),
                _ => None,
            })
        };
        assert_eq!(
            side_of(false, "Resolve Using Mine"),
            Some(ConflictSide::Ours)
        );
        assert_eq!(
            side_of(true, "Resolve Using Mine"),
            Some(ConflictSide::Theirs)
        );
    }
}
