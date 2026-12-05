//! The file pairs behind `DiffSpec::Staged` (HEAD → index) and
//! `DiffSpec::Unstaged` (index → working tree), read from gix status.

use std::path::Path;

use ferris_core::{ChangeKind, Result};
use gix::bstr::BString;
use gix::object::tree::{EntryKind, EntryMode};
use gix::status::index_worktree::Item as WorktreeItem;
use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

use super::{Described, Side, file_type, path};
use crate::repository::other;

/// Limit status to one file or folder. Taken literally: a pathspec is a
/// glob, so `a[1].txt` would otherwise match `a1.txt` and not itself.
fn patterns(limit: Option<&Path>) -> Vec<BString> {
    use std::os::unix::ffi::OsStrExt;
    limit
        .map(|p| {
            let mut spec = BString::from(":(literal)");
            spec.extend_from_slice(p.as_os_str().as_bytes());
            spec
        })
        .into_iter()
        .collect()
}

fn tree_mode(mode: gix::index::entry::Mode) -> Option<EntryMode> {
    mode.to_tree_entry_mode()
}

/// HEAD → index. Conflicted and intent-to-add entries are left out, as
/// `git diff --cached` leaves them out.
pub(crate) fn staged(repo: &gix::Repository, limit: Option<&Path>) -> Result<Vec<Described>> {
    use gix::diff::index::ChangeRef;
    let index = repo.index_or_empty().map_err(|e| other("read index", e))?;
    let skip = |i: usize| {
        index.entries().get(i).is_some_and(|e| {
            e.stage_raw() != 0 || e.flags.contains(gix::index::entry::Flags::INTENT_TO_ADD)
        })
    };
    let iter = repo
        .status(gix::progress::Discard)
        .map_err(|e| other("status", e))?
        .untracked_files(gix::status::UntrackedFiles::None)
        .into_iter(patterns(limit))
        .map_err(|e| other("status", e))?;
    let mut out = Vec::new();
    for item in iter {
        let gix::status::Item::TreeIndex(change) = item.map_err(|e| other("status", e))? else {
            continue;
        };
        let d = match change {
            ChangeRef::Addition {
                location,
                index,
                entry_mode,
                id,
            } => {
                if skip(index) {
                    continue;
                }
                let Some(mode) = tree_mode(entry_mode) else {
                    continue;
                };
                Described {
                    old_path: None,
                    new_path: Some(path(location.as_ref())),
                    status: ChangeKind::Added,
                    old: None,
                    new: Some(Side::object(mode, id.into_owned())),
                }
            }
            ChangeRef::Deletion {
                location,
                entry_mode,
                id,
                ..
            } => {
                let Some(mode) = tree_mode(entry_mode) else {
                    continue;
                };
                Described {
                    old_path: Some(path(location.as_ref())),
                    new_path: None,
                    status: ChangeKind::Deleted,
                    old: Some(Side::object(mode, id.into_owned())),
                    new: None,
                }
            }
            ChangeRef::Modification {
                location,
                previous_entry_mode,
                previous_id,
                index,
                entry_mode,
                id,
                ..
            } => {
                if skip(index) {
                    continue;
                }
                let (Some(old), Some(new)) =
                    (tree_mode(previous_entry_mode), tree_mode(entry_mode))
                else {
                    continue;
                };
                let p = path(location.as_ref());
                Described {
                    old_path: Some(p.clone()),
                    new_path: Some(p),
                    status: if file_type(old) == file_type(new) {
                        ChangeKind::Modified
                    } else {
                        ChangeKind::TypeChanged
                    },
                    old: Some(Side::object(old, previous_id.into_owned())),
                    new: Some(Side::object(new, id.into_owned())),
                }
            }
            ChangeRef::Rewrite {
                source_location,
                source_entry_mode,
                source_id,
                location,
                entry_mode,
                id,
                copy,
                ..
            } => {
                let (Some(old), Some(new)) = (tree_mode(source_entry_mode), tree_mode(entry_mode))
                else {
                    continue;
                };
                let from = path(source_location.as_ref());
                Described {
                    old_path: Some(from.clone()),
                    new_path: Some(path(location.as_ref())),
                    status: if copy {
                        ChangeKind::Copied { from }
                    } else {
                        ChangeKind::Renamed { from }
                    },
                    old: Some(Side::object(old, source_id.into_owned())),
                    new: Some(Side::object(new, id.into_owned())),
                }
            }
        };
        out.push(d);
    }
    Ok(out)
}

/// Index → working tree. Untracked and conflicted files are left out;
/// intent-to-add files show as new files, as `git diff` shows them. A `limit`
/// naming one untracked file gives that file as new, so it can be shown.
pub(crate) fn unstaged(repo: &gix::Repository, limit: Option<&Path>) -> Result<Vec<Described>> {
    let Some(workdir) = repo.workdir().map(Path::to_path_buf) else {
        return Ok(Vec::new());
    };
    let iter = repo
        .status(gix::progress::Discard)
        .map_err(|e| other("status", e))?
        .untracked_files(gix::status::UntrackedFiles::None)
        .into_index_worktree_iter(patterns(limit))
        .map_err(|e| other("status", e))?;
    let mut out = Vec::new();
    for item in iter {
        let WorktreeItem::Modification {
            entry,
            rela_path,
            status,
            ..
        } = item.map_err(|e| other("status", e))?
        else {
            continue;
        };
        let Some(index_mode) = tree_mode(entry.mode) else {
            continue;
        };
        let p = path(rela_path.as_ref());
        let on_disk = workdir.join(&p);
        let in_index = Side::object(index_mode, entry.id);
        let d = match status {
            EntryStatus::Change(Change::Removed) => Described {
                old_path: Some(p),
                new_path: None,
                status: ChangeKind::Deleted,
                old: Some(in_index),
                new: None,
            },
            EntryStatus::Change(Change::Type { worktree_mode }) => {
                let Some(mode) = tree_mode(worktree_mode) else {
                    continue;
                };
                Described {
                    old_path: Some(p.clone()),
                    new_path: Some(p),
                    status: ChangeKind::TypeChanged,
                    old: Some(in_index),
                    new: Some(Side::disk(mode, on_disk)),
                }
            }
            EntryStatus::Change(Change::Modification {
                executable_bit_changed,
                ..
            }) => {
                let mode = if !executable_bit_changed {
                    index_mode
                } else if index_mode.kind() == EntryKind::BlobExecutable {
                    EntryKind::Blob.into()
                } else {
                    EntryKind::BlobExecutable.into()
                };
                Described {
                    old_path: Some(p.clone()),
                    new_path: Some(p),
                    status: ChangeKind::Modified,
                    old: Some(in_index.clone()),
                    new: Some(Side::disk(mode, on_disk)),
                }
            }
            // Only untracked files inside it: git status names it, but
            // git diff shows nothing for it.
            EntryStatus::Change(Change::SubmoduleModification(sub)) if only_untracked(&sub) => {
                continue;
            }
            EntryStatus::Change(Change::SubmoduleModification(_)) => Described {
                old_path: Some(p.clone()),
                new_path: Some(p),
                status: ChangeKind::Modified,
                old: Some(in_index.clone()),
                new: Some(in_index),
            },
            EntryStatus::IntentToAdd => Described {
                old_path: None,
                new_path: Some(p),
                status: ChangeKind::Added,
                old: None,
                new: Some(Side::disk(index_mode, on_disk)),
            },
            EntryStatus::Conflict { .. } | EntryStatus::NeedsUpdate(_) => continue,
        };
        out.push(d);
    }
    if out.is_empty()
        && let Some(file) = limit
        && let Some(d) = untracked_file(repo, &workdir, file)?
    {
        out.push(d);
    }
    Ok(out)
}

/// `file` as a new file, if it is on disk (a file or symlink) and not in the
/// index.
fn untracked_file(
    repo: &gix::Repository,
    workdir: &Path,
    file: &Path,
) -> Result<Option<Described>> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let on_disk = workdir.join(file);
    let Ok(meta) = std::fs::symlink_metadata(&on_disk) else {
        return Ok(None);
    };
    let mode: EntryMode = if meta.file_type().is_symlink() {
        EntryKind::Link.into()
    } else if !meta.is_file() {
        return Ok(None);
    } else if meta.permissions().mode() & 0o111 != 0 {
        EntryKind::BlobExecutable.into()
    } else {
        EntryKind::Blob.into()
    };
    let index = repo.index_or_empty().map_err(|e| other("read index", e))?;
    let key = gix::bstr::BStr::new(file.as_os_str().as_bytes());
    if index.entry_index_by_path(key).is_ok() {
        return Ok(None);
    }
    Ok(Some(Described {
        old_path: None,
        new_path: Some(file.to_path_buf()),
        status: ChangeKind::Added,
        old: None,
        new: Some(Side::disk(mode, on_disk)),
    }))
}

/// A submodule at the commit the index records whose only changes are
/// untracked files.
fn only_untracked(sub: &gix::submodule::Status) -> bool {
    use gix::status::index_worktree::Item;
    sub.checked_out_head_id == sub.index_id
        && sub.changes.as_ref().is_some_and(|changes| {
            changes.iter().all(|c| {
                matches!(
                    c,
                    gix::status::Item::IndexWorktree(Item::DirectoryContents { entry, .. })
                        if entry.status == gix::dir::entry::Status::Untracked
                )
            })
        })
}
