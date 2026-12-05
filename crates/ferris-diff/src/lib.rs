//! Diff model and patch building for partial staging.
//!
//! One function, [`build_patch`], turns a file diff and a selection of its
//! changed lines into a patch. The [`Rule`] says which side the patch keeps:
//!
//! - [`Rule::KeepUnselectedOld`]: stage lines. Built from the unstaged diff
//!   (index → worktree) and applied forward to the index.
//! - [`Rule::KeepUnselectedNew`]: unstage or discard lines. Built from the
//!   staged diff (or the unstaged one, to discard) and applied in reverse.
//!
//! Context lines are always kept; patches never need `--unidiff-zero`.

pub mod merge;
mod words;
pub use words::{MAX_LINE as WORD_DIFF_MAX_LINE, changed_words};

use std::collections::HashSet;
use std::path::Path;

use ferris_core::{ChangeKind, DiffLine, FileDiff, LineKind, Patch};

/// Which side of the diff the patch is applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// Unselected `+` lines are dropped and unselected `-` lines become
    /// context: the patch takes the old side to old + selected changes.
    KeepUnselectedOld,
    /// Unselected `-` lines are dropped and unselected `+` lines become
    /// context: reversed, the patch takes the new side to new − selected changes.
    KeepUnselectedNew,
}

/// Changed lines picked by the user, as `(hunk, line)` indexes into the diff.
/// Context lines in a selection are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    lines: HashSet<(usize, usize)>,
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one line.
    pub fn with_line(mut self, hunk: usize, line: usize) -> Self {
        self.lines.insert((hunk, line));
        self
    }

    /// Every changed line of one hunk.
    pub fn hunk(diff: &FileDiff, hunk: usize) -> Self {
        let mut s = Self::new();
        if let Some(h) = diff.hunks.get(hunk) {
            for (i, l) in h.lines.iter().enumerate() {
                if l.kind != LineKind::Context {
                    s.lines.insert((hunk, i));
                }
            }
        }
        s
    }

    /// Every changed line of the file.
    pub fn all(diff: &FileDiff) -> Self {
        let mut s = Self::new();
        for h in 0..diff.hunks.len() {
            s.lines.extend(Self::hunk(diff, h).lines);
        }
        s
    }

    pub fn contains(&self, hunk: usize, line: usize) -> bool {
        self.lines.contains(&(hunk, line))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatchError {
    #[error("binary files can't be staged by line")]
    Binary,
    #[error(
        "a file that became a symlink, or a symlink that became a file, can't be staged by line"
    )]
    TypeChanged,
    #[error("no changed lines are selected")]
    NothingSelected,
}

/// Build the patch for `selection` under `rule`. Hunk headers are recounted;
/// hunks left with no change are dropped.
pub fn build_patch(
    diff: &FileDiff,
    selection: &Selection,
    rule: Rule,
) -> Result<Patch, PatchError> {
    if diff.binary {
        return Err(PatchError::Binary);
    }
    if diff.type_changed() {
        return Err(PatchError::TypeChanged);
    }
    let changed =
        |h: usize, i: usize, l: &DiffLine| l.kind != LineKind::Context && selection.contains(h, i);
    let total: usize = diff
        .hunks
        .iter()
        .map(|h| {
            h.lines
                .iter()
                .filter(|l| l.kind != LineKind::Context)
                .count()
        })
        .sum();
    let picked: usize = diff
        .hunks
        .iter()
        .enumerate()
        .map(|(h, hunk)| {
            hunk.lines
                .iter()
                .enumerate()
                .filter(|(i, l)| changed(h, *i, l))
                .count()
        })
        .sum();
    if picked == 0 {
        return Err(PatchError::NothingSelected);
    }
    let whole_file = picked == total;

    let mut body = Vec::new();
    // How far the side being changed has moved, from earlier hunks.
    let mut delta: i64 = 0;
    for (h, hunk) in diff.hunks.iter().enumerate() {
        let mut lines: Vec<(u8, &DiffLine, bool)> = Vec::new();
        for (i, l) in hunk.lines.iter().enumerate() {
            let selected = changed(h, i, l);
            let sign = match (l.kind, rule, selected) {
                (LineKind::Context, _, _) => b' ',
                (LineKind::Add, _, true) => b'+',
                (LineKind::Delete, _, true) => b'-',
                // The kept side has this line: it stays, as context.
                (LineKind::Delete, Rule::KeepUnselectedOld, false)
                | (LineKind::Add, Rule::KeepUnselectedNew, false) => b' ',
                // The kept side never had it: drop it.
                (LineKind::Add, Rule::KeepUnselectedOld, false)
                | (LineKind::Delete, Rule::KeepUnselectedNew, false) => continue,
            };
            lines.push((sign, l, l.no_newline));
        }
        if lines.iter().all(|(sign, _, _)| *sign == b' ') {
            continue;
        }
        let lines = fix_missing_newlines(lines);
        let count =
            |signs: &[u8]| lines.iter().filter(|(s, _, _)| signs.contains(s)).count() as i64;
        let (old_lines, new_lines) = (count(b" -"), count(b" +"));
        // Unified format: a side with no lines names the line before it, so
        // work in "line before the hunk" terms and convert back.
        let before = |start: u32, n: u32| i64::from(if n == 0 { start } else { start - 1 });
        let start = |before: i64, n: i64| if n == 0 { before } else { before + 1 };
        let (old_start, new_start) = match rule {
            Rule::KeepUnselectedOld => {
                let b = before(hunk.old_start, hunk.old_lines);
                (start(b, old_lines), start(b + delta, new_lines))
            }
            Rule::KeepUnselectedNew => {
                let b = before(hunk.new_start, hunk.new_lines);
                (start(b - delta, old_lines), start(b, new_lines))
            }
        };
        delta += new_lines - old_lines;
        body.extend_from_slice(
            format!(
                "@@ -{} +{} @@\n",
                range(old_start, old_lines),
                range(new_start, new_lines)
            )
            .as_bytes(),
        );
        for (sign, l, no_newline) in lines {
            body.push(sign);
            body.extend_from_slice(&l.content);
            body.push(b'\n');
            if no_newline {
                body.extend_from_slice(b"\\ No newline at end of file\n");
            }
        }
    }

    let mut text = header(diff, rule, whole_file);
    text.extend_from_slice(&body);
    Ok(Patch {
        path: kept_path(diff, rule).cloned().unwrap_or_default(),
        text,
    })
}

/// "No newline at end of file" may only mark the last line of a side. A
/// partial selection can leave a marked line with lines after it:
/// - a context line (an unstaged `-` the selection appends after) becomes
///   `-line` (marked) plus `+line`, so the line gains its newline;
/// - a `+` or `-` line that is no longer last just loses the mark.
fn fix_missing_newlines(lines: Vec<(u8, &DiffLine, bool)>) -> Vec<(u8, &DiffLine, bool)> {
    let last = |side: u8| lines.iter().rposition(|(s, _, _)| *s == b' ' || *s == side);
    let (last_old, last_new) = (last(b'-'), last(b'+'));
    let mut out = Vec::with_capacity(lines.len() + 1);
    for (i, (sign, l, mark)) in lines.iter().copied().enumerate() {
        let (is_last_old, is_last_new) = (Some(i) == last_old, Some(i) == last_new);
        match sign {
            b' ' if mark && !(is_last_old && is_last_new) => {
                out.push((b'-', l, is_last_old));
                out.push((b'+', l, is_last_new));
            }
            b'-' => out.push((sign, l, mark && is_last_old)),
            b'+' => out.push((sign, l, mark && is_last_new)),
            _ => out.push((sign, l, mark)),
        }
    }
    out
}

fn range(start: i64, n: i64) -> String {
    if n == 1 {
        format!("{start}")
    } else {
        format!("{start},{n}")
    }
}

/// The `diff --git` header. A whole-file selection keeps the diff's own kind
/// (new, deleted, mode change). A partial one edits the file on the kept
/// side, except that a file missing on that side is created (or, reversed,
/// deleted) with just the selected lines.
fn header(diff: &FileDiff, rule: Rule, whole_file: bool) -> Vec<u8> {
    let name = kept_path(diff, rule).map(|p| quote(p)).unwrap_or_default();
    let (a, b) = (format!("a/{name}"), format!("b/{name}"));
    let added = diff.old_path.is_none() || diff.status == ChangeKind::Added;
    let deleted = diff.new_path.is_none() || diff.status == ChangeKind::Deleted;
    let creates = added && (whole_file || rule == Rule::KeepUnselectedOld);
    let removes = deleted && (whole_file || rule == Rule::KeepUnselectedNew);

    let mut h = format!("diff --git {a} {b}\n");
    if creates {
        h += &format!(
            "new file mode {:o}\n--- /dev/null\n+++ {b}\n",
            diff.new_mode.unwrap_or(0o100644)
        );
    } else if removes {
        h += &format!(
            "deleted file mode {:o}\n--- {a}\n+++ /dev/null\n",
            diff.old_mode.unwrap_or(0o100644)
        );
    } else {
        if whole_file
            && let (Some(old), Some(new)) = (diff.old_mode, diff.new_mode)
            && old != new
        {
            h += &format!("old mode {old:o}\nnew mode {new:o}\n");
        }
        h += &format!("--- {a}\n+++ {b}\n");
    }
    h.into_bytes()
}

/// The path on the side the patch is applied to.
fn kept_path(diff: &FileDiff, rule: Rule) -> Option<&std::path::PathBuf> {
    match rule {
        Rule::KeepUnselectedOld => diff.old_path.as_ref().or(diff.new_path.as_ref()),
        Rule::KeepUnselectedNew => diff.new_path.as_ref().or(diff.old_path.as_ref()),
    }
}

/// A path as git writes it in a patch: C-quoted when it has a quote,
/// backslash or control character, or isn't UTF-8 (unquoted, its bytes
/// would be replaced and the patch would name another file).
fn quote(path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    let plain = std::str::from_utf8(bytes).ok().filter(|text| {
        !text
            .bytes()
            .any(|b| b == b'"' || b == b'\\' || b < 0x20 || b == 0x7f)
    });
    if let Some(text) = plain {
        return text.to_owned();
    }
    let mut out = String::from("\"");
    for &b in bytes {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b if !(0x20..0x7f).contains(&b) => out.push_str(&format!("\\{b:03o}")),
            b => out.push(b as char),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests;
