//! The diff model shared by the git layer (which produces it), `ferris-diff`
//! (which builds patches from line selections) and the UI (which draws it).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{ChangeKind, Oid};

/// A unified-diff patch for one file, ready for `git apply` (`--cached` to
/// stage, `--reverse` to unstage or discard). Built by `ferris_diff::build_patch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    /// The file it changes, for messages and backups.
    pub path: PathBuf,
    pub text: Vec<u8>,
}

/// Where a [`Patch`] is applied, and which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyTarget {
    /// Forward to the index: stage lines.
    Index,
    /// Reversed on the index: unstage lines.
    IndexReverse,
    /// Reversed on the working tree: discard lines.
    WorktreeReverse,
}

/// What to diff. The one entry point for every diff in the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffSpec {
    /// A commit against its first parent (the empty tree for a root commit).
    Commit(Oid),
    /// Any two commits: `from` → `to`.
    Range { from: Oid, to: Oid },
    /// HEAD → index: what the next commit records. `path` limits it to one
    /// file or folder.
    Staged { path: Option<PathBuf> },
    /// Index → working tree: changes not staged yet. Untracked and conflicted
    /// files are not included (as in `git diff`).
    Unstaged { path: Option<PathBuf> },
    /// What a stash holds: its working-tree changes against the commit it
    /// was made on (`git stash show -p`), plus, with `include_untracked`,
    /// the untracked files it saved, as additions.
    Stash {
        commit: Oid,
        include_untracked: bool,
    },
}

/// How diffs are computed (the person's settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffOptions {
    /// Unchanged lines shown around each change (`git diff -U`).
    pub context: u32,
    /// Lines that differ only in whitespace count as unchanged (`git diff
    /// -w`). Hunks built this way show the old side's text for such lines,
    /// so they can't be applied as patches: stage whole files instead.
    pub ignore_whitespace: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            context: 3,
            ignore_whitespace: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// Path before the change (`None` when added).
    pub old_path: Option<PathBuf>,
    /// Path after the change (`None` when deleted).
    pub new_path: Option<PathBuf>,
    pub status: ChangeKind,
    /// Git file modes, e.g. `0o100644`, `0o100755`, `0o120000`.
    pub old_mode: Option<u32>,
    pub new_mode: Option<u32>,
    /// Blob ids of each side (None for the missing side of an add/delete, and
    /// for submodules). Highlighting is cached by these.
    pub old_id: Option<Oid>,
    pub new_id: Option<Oid>,
    /// Either side looks binary (a NUL in the first 8000 bytes, as git checks).
    /// Binary files have no hunks.
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    /// The path to show: the new path, or the old one for deletions.
    pub fn path(&self) -> Option<&PathBuf> {
        self.new_path.as_ref().or(self.old_path.as_ref())
    }

    /// A file became a symlink or the other way round. Its lines can't be
    /// staged apart (as `git add -p` offers no hunks for it): a patch either
    /// changes the type, which `git apply` refuses with the old mode
    /// unchanged, or edits one kind of object with the other's text.
    pub fn type_changed(&self) -> bool {
        const TYPE: u32 = 0o170000;
        matches!(self.status, ChangeKind::TypeChanged)
            || matches!((self.old_mode, self.new_mode), (Some(a), Some(b)) if a & TYPE != b & TYPE)
    }

    /// Lines and hunks can be staged, unstaged or discarded on their own.
    pub fn line_stageable(&self) -> bool {
        !self.binary && !self.type_changed()
    }

    pub fn additions(&self) -> usize {
        self.lines_of(LineKind::Add)
    }

    pub fn deletions(&self) -> usize {
        self.lines_of(LineKind::Delete)
    }

    fn lines_of(&self, kind: LineKind) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == kind)
            .count()
    }
}

/// One `@@ -old_start,old_lines +new_start,new_lines @@` block. Numbers follow
/// the unified diff format: 1-based, and a side with 0 lines gives the line
/// *before* the change (0 at the top of the file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineKind {
    Context,
    Add,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: LineKind,
    /// 1-based line number on the old side (context and deletions).
    pub old_no: Option<u32>,
    /// 1-based line number on the new side (context and additions).
    pub new_no: Option<u32>,
    /// The exact bytes of the line without its `\n` (a `\r` stays), so patches
    /// built from it apply byte for byte.
    pub content: Vec<u8>,
    /// The line had no newline at the end of the file.
    pub no_newline: bool,
}

impl DiffLine {
    /// The line for display (invalid UTF-8 replaced, trailing `\r` dropped).
    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        let bytes = self.content.strip_suffix(b"\r").unwrap_or(&self.content);
        String::from_utf8_lossy(bytes)
    }
}
