use std::path::{Path, PathBuf};

use ferris_core::{
    ChangeKind, DiffLine, DiffOptions, DiffSpec, FileDiff, GitError, Hunk, LineKind, Oid, Result,
};
use gix::diff::blob::{Algorithm, InternedInput, TokenSource, diff_with_slider_heuristics};
use gix::object::tree::EntryKind;
use gix::object::tree::diff::ChangeDetached as Change;

use crate::repository::{Repository, other};

/// git looks for a NUL byte in this many leading bytes to call a file binary.
const BINARY_PROBE: usize = 8000;

impl Repository {
    /// A blob's bytes, for highlighting whole files.
    pub fn blob(&self, id: Oid) -> Result<Vec<u8>> {
        let repo = self.local();
        self.fetch_missing(&repo, [id])?;
        let object = repo.find_object(id).map_err(|_| GitError::NotFound {
            what: format!("blob {id}"),
        })?;
        if object.kind != gix::object::Kind::Blob {
            return Err(GitError::NotFound {
                what: format!("blob {id}"),
            });
        }
        Ok(object.detach().data)
    }

    /// The one diff entry point: commits and ranges compare trees; staged and
    /// unstaged compare HEAD, the index and the working tree.
    pub fn diff(&self, spec: &DiffSpec, opts: &DiffOptions) -> Result<Vec<FileDiff>> {
        let repo = self.local();
        let described: Vec<Described> = match spec {
            DiffSpec::Commit(_) | DiffSpec::Range { .. } => self.described_changes(&repo, spec)?,
            DiffSpec::Stash {
                commit,
                include_untracked,
            } => {
                let mut changes = self.described_changes(&repo, &DiffSpec::Commit(*commit))?;
                if *include_untracked {
                    // A stash made with untracked files has them as a
                    // parentless third parent.
                    let third = repo
                        .find_commit(*commit)
                        .map_err(|_| GitError::NotFound {
                            what: format!("stash {commit}"),
                        })?
                        .parent_ids()
                        .nth(2)
                        .map(|p| p.detach());
                    if let Some(third) = third {
                        changes.extend(self.described_changes(&repo, &DiffSpec::Commit(third))?);
                    }
                }
                changes
            }
            // gix can't diff an index with sparse entries (a sparse index,
            // as Scalar clones use): ask git then.
            DiffSpec::Staged { path } => working::staged(&repo, path.as_deref())
                .or_else(|_| self.staged_cli(path.as_deref()))?,
            DiffSpec::Unstaged { path } => working::unstaged(&repo, path.as_deref())?,
        };
        self.fetch_missing(
            &repo,
            described
                .iter()
                .flat_map(|d| [&d.old, &d.new])
                .flatten()
                .filter(|side| side.mode.kind() != EntryKind::Commit)
                .filter_map(|side| match side.source {
                    Source::Object(id) => Some(id),
                    Source::Disk(_) => None,
                }),
        )?;
        let mut files = Vec::with_capacity(described.len());
        let mut filters = None;
        let mut no_diff = NoDiffAttr::new(&repo);
        for d in described {
            let forced_binary = no_diff.check(&d.path());
            files.push(file_diff(&repo, &mut filters, d, opts, forced_binary)?);
        }
        files.sort_by(|a, b| a.path().cmp(&b.path()));
        Ok(files)
    }
}

impl Repository {
    /// A commit's or range's changed files. In a partial clone without
    /// trees (`--filter=tree:0`) gix can't walk trees it doesn't have; git
    /// fetches them as it goes, so it is asked then.
    pub(crate) fn described_changes(
        &self,
        repo: &gix::Repository,
        spec: &DiffSpec,
    ) -> Result<Vec<Described>> {
        match self.changes(repo, spec) {
            Ok(changes) => Ok(changes.into_iter().filter_map(describe).collect()),
            Err(err) if crate::read::promisor::promisor_remote(repo).is_none() => Err(err),
            Err(_) => self.tree_diff_cli(repo, spec),
        }
    }

    fn tree_diff_cli(&self, repo: &gix::Repository, spec: &DiffSpec) -> Result<Vec<Described>> {
        let mut args: Vec<String> = ["diff-tree", "-r", "-z", "--raw", "--no-abbrev", "-M"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        match spec {
            DiffSpec::Commit(id) => {
                let commit = crate::repository::find_commit(repo, *id)?;
                match crate::repository::parent_ids(repo, &commit).first() {
                    Some(parent) => args.push(parent.to_string()),
                    None => args.push("--root".to_owned()),
                }
                args.push(id.to_string());
            }
            DiffSpec::Range { from, to } => {
                args.push(from.to_string());
                args.push(to.to_string());
            }
            _ => return Err(other("diff trees", "not a commit or range diff")),
        }
        let out = self.cli.run_with(crate::cli::Request::new(args))?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        Ok(parse_raw(&out.stdout))
    }

    /// HEAD → index from `git diff --cached --raw`, for an index gix can't
    /// diff. Conflicted and intent-to-add entries are left out, as in
    /// `working::staged`.
    fn staged_cli(&self, limit: Option<&Path>) -> Result<Vec<Described>> {
        let mut args: Vec<std::ffi::OsString> =
            ["diff", "--cached", "--raw", "-z", "-M", "--no-abbrev"]
                .into_iter()
                .map(Into::into)
                .collect();
        if let Some(path) = limit {
            args.push("--".into());
            let mut spec = std::ffi::OsString::from(":(literal)");
            spec.push(path.as_os_str());
            args.push(spec);
        }
        let out = self.cli.run_with(crate::cli::Request::new(args))?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        Ok(parse_raw(&out.stdout))
    }
}

/// `git diff --raw -z --no-abbrev` records: `:<mode> <mode> <id> <id>
/// <status>`, then one path, or two for a rename or copy.
fn parse_raw(stdout: &[u8]) -> Vec<Described> {
    use std::os::unix::ffi::OsStrExt as _;
    let side = |mode: &str, id: &str| {
        let mode = u32::from_str_radix(mode, 8).ok().filter(|m| *m != 0)?;
        let mode = gix::object::tree::EntryMode::try_from(mode).ok()?;
        let id = Oid::from_hex(id.as_bytes())
            .ok()
            .filter(|id| !id.is_null())?;
        Some(Side::object(mode, id))
    };
    let mut out = Vec::new();
    let mut fields = stdout.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(meta) = fields.next() {
        let meta = String::from_utf8_lossy(meta);
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old_id, new_id, status] = parts[..] else {
            continue;
        };
        let to_path = |b: &[u8]| PathBuf::from(std::ffi::OsStr::from_bytes(b));
        let first = fields.next().map(to_path);
        let letter = status.chars().next().unwrap_or(' ');
        let second = matches!(letter, 'R' | 'C')
            .then(|| fields.next().map(to_path))
            .flatten();
        let (old, new) = (side(old_mode, old_id), side(new_mode, new_id));
        let (old_path, new_path, status) = match (letter, first, second) {
            ('A', Some(p), _) if new.is_some() => (None, Some(p), ChangeKind::Added),
            ('D', Some(p), _) => (Some(p), None, ChangeKind::Deleted),
            ('M', Some(p), _) if new.is_some() => (Some(p.clone()), Some(p), ChangeKind::Modified),
            ('T', Some(p), _) => (Some(p.clone()), Some(p), ChangeKind::TypeChanged),
            ('R', Some(from), Some(to)) => {
                (Some(from.clone()), Some(to), ChangeKind::Renamed { from })
            }
            ('C', Some(from), Some(to)) => {
                (Some(from.clone()), Some(to), ChangeKind::Copied { from })
            }
            // Unmerged, intent-to-add (no staged blob), or unknown.
            _ => continue,
        };
        out.push(Described {
            old_path,
            new_path,
            status,
            old,
            new,
        });
    }
    out
}

/// Tree-level changes for a commit or range, with rename detection as the
/// repository configures it (`diff.renames`, on by default) when `renames`
/// is set. Use `Repository::changes`, which works in partial clones too.
pub(crate) fn tree_changes(
    repo: &gix::Repository,
    spec: &DiffSpec,
    renames: bool,
) -> Result<Vec<Change>> {
    let tree_of = |id: Oid| {
        crate::repository::find_commit(repo, id)?
            .tree()
            .map_err(|e| other("read tree", e))
    };
    let (old, new) = match spec {
        DiffSpec::Commit(id) => {
            let commit = crate::repository::find_commit(repo, *id)?;
            let parent = crate::repository::parent_ids(repo, &commit)
                .first()
                .copied();
            (parent.map(tree_of).transpose()?, tree_of(*id)?)
        }
        DiffSpec::Range { from, to } => (Some(tree_of(*from)?), tree_of(*to)?),
        DiffSpec::Staged { .. } | DiffSpec::Unstaged { .. } | DiffSpec::Stash { .. } => {
            return Err(other("diff trees", "not a commit or range diff"));
        }
    };
    let options = if renames {
        None
    } else {
        Some(gix::diff::Options::default().with_rewrites(None))
    };
    repo.diff_tree_to_tree(old.as_ref(), Some(&new), options)
        .map_err(|e| other("diff trees", e))
}

/// One changed file, in our terms. Directories are dropped.
pub(crate) struct Described {
    pub old_path: Option<PathBuf>,
    pub new_path: Option<PathBuf>,
    pub status: ChangeKind,
    old: Option<Side>,
    new: Option<Side>,
}

/// One side of a file change: its mode and where its bytes are.
#[derive(Debug, Clone)]
pub(crate) struct Side {
    mode: gix::object::tree::EntryMode,
    source: Source,
}

#[derive(Debug, Clone)]
pub(crate) enum Source {
    /// A blob in the object database (commits and the index).
    Object(Oid),
    /// A file in the working tree, read from disk.
    Disk(PathBuf),
}

impl Side {
    pub(crate) fn object(mode: gix::object::tree::EntryMode, id: Oid) -> Self {
        Self {
            mode,
            source: Source::Object(id),
        }
    }

    pub(crate) fn disk(mode: gix::object::tree::EntryMode, path: PathBuf) -> Self {
        Self {
            mode,
            source: Source::Disk(path),
        }
    }
}

impl Described {
    pub fn path(&self) -> PathBuf {
        self.new_path
            .clone()
            .or_else(|| self.old_path.clone())
            .unwrap_or_default()
    }
}

pub(crate) fn describe(c: Change) -> Option<Described> {
    match c {
        Change::Addition {
            location,
            entry_mode,
            id,
            ..
        } if entry_mode.kind() != EntryKind::Tree => Some(Described {
            old_path: None,
            new_path: Some(path(location.as_ref())),
            status: ChangeKind::Added,
            old: None,
            new: Some(Side::object(entry_mode, id)),
        }),
        Change::Deletion {
            location,
            entry_mode,
            id,
            ..
        } if entry_mode.kind() != EntryKind::Tree => Some(Described {
            old_path: Some(path(location.as_ref())),
            new_path: None,
            status: ChangeKind::Deleted,
            old: Some(Side::object(entry_mode, id)),
            new: None,
        }),
        Change::Modification {
            location,
            previous_entry_mode,
            previous_id,
            entry_mode,
            id,
        } if entry_mode.kind() != EntryKind::Tree => {
            let p = path(location.as_ref());
            let status = if file_type(previous_entry_mode) != file_type(entry_mode) {
                ChangeKind::TypeChanged
            } else {
                ChangeKind::Modified
            };
            Some(Described {
                old_path: Some(p.clone()),
                new_path: Some(p),
                status,
                old: Some(Side::object(previous_entry_mode, previous_id)),
                new: Some(Side::object(entry_mode, id)),
            })
        }
        Change::Rewrite {
            source_location,
            source_entry_mode,
            source_id,
            location,
            entry_mode,
            id,
            copy,
            ..
        } if entry_mode.kind() != EntryKind::Tree => {
            let from = path(source_location.as_ref());
            Some(Described {
                old_path: Some(from.clone()),
                new_path: Some(path(location.as_ref())),
                status: if copy {
                    ChangeKind::Copied { from }
                } else {
                    ChangeKind::Renamed { from }
                },
                old: Some(Side::object(source_entry_mode, source_id)),
                new: Some(Side::object(entry_mode, id)),
            })
        }
        _ => None,
    }
}

pub(crate) fn path(b: &gix::bstr::BStr) -> PathBuf {
    // Non-UTF-8 paths on Windows fall back to a lossy conversion.
    gix::path::from_bstr(b)
        .map(|p| p.into_owned())
        .unwrap_or_else(|_| PathBuf::from(b.to_string()))
}

/// git reports a mode change as T only when the object type changes
/// (file, symlink, submodule); toggling the executable bit is an M.
pub(crate) fn file_type(mode: gix::object::tree::EntryMode) -> EntryKind {
    match mode.kind() {
        EntryKind::BlobExecutable => EntryKind::Blob,
        k => k,
    }
}

/// git's filters for working-tree files, set up on first use.
type Filters<'r> = Option<(
    gix::filter::Pipeline<'r>,
    gix::worktree::IndexPersistedOrInMemory,
)>;

/// A working-tree file as git would store it: line endings converted
/// (`eol=crlf`, autocrlf) and clean filters run, as `git diff` compares it.
/// Raw bytes would show every line of a CRLF file as changed, and staging
/// one of them would put its `\r` in the index.
fn disk_as_git<'r>(
    repo: &'r gix::Repository,
    filters: &mut Filters<'r>,
    path: &Path,
) -> Result<Vec<u8>> {
    let (pipeline, index) = match filters {
        Some(f) => f,
        None => filters.insert(
            repo.filter_pipeline(None)
                .map_err(|e| other("read filters", e))?,
        ),
    };
    let rela = repo
        .workdir()
        .and_then(|w| path.strip_prefix(w).ok())
        .unwrap_or(path);
    let file = std::fs::File::open(path).map_err(|e| other("read file", e))?;
    let mut converted = pipeline
        .convert_to_git(file, rela, index)
        .map_err(|e| other("filter file", e))?;
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut converted, &mut out).map_err(|e| other("filter file", e))?;
    Ok(out)
}

/// Files whose `diff` attribute is unset (`-diff`, or the `binary` macro):
/// git shows them as binary whatever their bytes.
struct NoDiffAttr<'r> {
    /// `None` when the attributes couldn't be read: bytes decide then.
    lookup: Option<(gix::AttributeStack<'r>, gix::attrs::search::Outcome)>,
}

impl<'r> NoDiffAttr<'r> {
    fn new(repo: &'r gix::Repository) -> Self {
        use gix::worktree::stack::state::attributes::Source;
        // As `git diff` does: the working tree's .gitattributes first.
        let source = if repo.workdir().is_some() {
            Source::WorktreeThenIdMapping
        } else {
            Source::IdMapping
        };
        let lookup = repo.index_or_empty().ok().and_then(|index| {
            let stack = repo.attributes_only(&index, source).ok()?;
            let outcome = stack.selected_attribute_matches(["diff"]);
            Some((stack, outcome))
        });
        Self { lookup }
    }

    fn check(&mut self, path: &Path) -> bool {
        let Some((stack, outcome)) = &mut self.lookup else {
            return false;
        };
        let Ok(platform) = stack.at_path(path, None) else {
            return false;
        };
        outcome.reset();
        platform.matching_attributes(outcome);
        outcome
            .iter_selected()
            .any(|m| m.assignment.name.as_str() == "diff" && m.assignment.state.is_unset())
    }
}

fn file_diff<'r>(
    repo: &'r gix::Repository,
    filters: &mut Filters<'r>,
    d: Described,
    opts: &DiffOptions,
    forced_binary: bool,
) -> Result<FileDiff> {
    let mut bytes = |side: &Option<Side>| -> Result<Vec<u8>> {
        let Some(side) = side else {
            return Ok(Vec::new());
        };
        // Submodules (commits) have no content to diff here.
        if side.mode.kind() == EntryKind::Commit {
            return Ok(Vec::new());
        }
        match &side.source {
            Source::Object(id) => repo
                .find_object(*id)
                .map(|o| o.detach().data)
                .map_err(|e| other("read blob", e)),
            // A symlink's content is its target, as git stores it.
            Source::Disk(path) if side.mode.kind() == EntryKind::Link => {
                use std::os::unix::ffi::OsStrExt;
                std::fs::read_link(path)
                    .map(|t| t.as_os_str().as_bytes().to_vec())
                    .map_err(|e| other("read link", e))
            }
            Source::Disk(path) => disk_as_git(repo, filters, path),
        }
    };
    let old = bytes(&d.old)?;
    let new = bytes(&d.new)?;
    let binary = forced_binary || is_binary(&old) || is_binary(&new);
    let mode = |s: &Option<Side>| s.as_ref().map(|s| u32::from(s.mode.value()));
    // Only stored blobs have ids; a working-tree file is not in the database.
    let blob_id = |s: &Option<Side>| match s {
        Some(Side {
            mode,
            source: Source::Object(id),
        }) if mode.kind() != EntryKind::Commit => Some(*id),
        _ => None,
    };
    Ok(FileDiff {
        old_mode: mode(&d.old),
        new_mode: mode(&d.new),
        old_id: blob_id(&d.old),
        new_id: blob_id(&d.new),
        hunks: if binary {
            Vec::new()
        } else {
            hunks(&old, &new, opts)
        },
        old_path: d.old_path,
        new_path: d.new_path,
        status: d.status,
        binary,
    })
}

fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(BINARY_PROBE)].contains(&0)
}

/// Lines including their `\n`, matching the tokenizer imara uses for `&[u8]`.
fn lines(data: &[u8]) -> Vec<&[u8]> {
    data.split_inclusive(|&b| b == b'\n').collect()
}

fn line(kind: LineKind, raw: &[u8], old_no: Option<u32>, new_no: Option<u32>) -> DiffLine {
    let (content, no_newline) = match raw.strip_suffix(b"\n") {
        Some(c) => (c.to_vec(), false),
        None => (raw.to_vec(), true),
    };
    DiffLine {
        kind,
        old_no,
        new_no,
        content,
        no_newline,
    }
}

/// Lines with every whitespace byte removed, as tokens, for `-w`.
struct Stripped<'a>(&'a [Vec<u8>]);

impl<'a> TokenSource for Stripped<'a> {
    type Token = &'a [u8];
    type Tokenizer = std::iter::Map<std::slice::Iter<'a, Vec<u8>>, fn(&'a Vec<u8>) -> &'a [u8]>;

    fn tokenize(&self) -> Self::Tokenizer {
        self.0.iter().map(Vec::as_slice)
    }

    fn estimate_tokens(&self) -> u32 {
        self.0.len() as u32
    }
}

fn stripped(lines: &[&[u8]]) -> Vec<Vec<u8>> {
    lines
        .iter()
        .map(|l| {
            l.iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect()
        })
        .collect()
}

/// Unified hunks with `opts.context` lines, merged like xdiff does: changes
/// whose gap is at most twice the context share one hunk.
pub(crate) fn hunks(old: &[u8], new: &[u8], opts: &DiffOptions) -> Vec<Hunk> {
    let (old_lines, new_lines) = (lines(old), lines(new));
    let changes: Vec<_> = if opts.ignore_whitespace {
        let (a, b) = (stripped(&old_lines), stripped(&new_lines));
        let input = InternedInput::new(Stripped(&a), Stripped(&b));
        diff_with_slider_heuristics(Algorithm::Myers, &input)
            .hunks()
            .collect()
    } else {
        let input = InternedInput::new(old, new);
        diff_with_slider_heuristics(Algorithm::Myers, &input)
            .hunks()
            .collect()
    };
    let context_lines = opts.context;

    let mut out = Vec::new();
    let mut i = 0;
    let mut prev_old_end = 0u32;
    while i < changes.len() {
        let mut j = i;
        while j + 1 < changes.len()
            && changes[j + 1].before.start - changes[j].before.end <= 2 * context_lines
        {
            j += 1;
        }
        let (first, last) = (&changes[i], &changes[j]);
        let before = context_lines.min(first.before.start - prev_old_end);
        let after = context_lines.min(old_lines.len() as u32 - last.before.end);
        let (mut o, mut n) = (first.before.start - before, first.after.start - before);
        let (o_start, n_start) = (o, n);

        let mut body = Vec::new();
        let context = |body: &mut Vec<DiffLine>, o: &mut u32, n: &mut u32, count: u32| {
            for _ in 0..count {
                body.push(line(
                    LineKind::Context,
                    old_lines[*o as usize],
                    Some(*o + 1),
                    Some(*n + 1),
                ));
                *o += 1;
                *n += 1;
            }
        };
        for h in &changes[i..=j] {
            let gap = h.before.start - o;
            context(&mut body, &mut o, &mut n, gap);
            for k in h.before.clone() {
                body.push(line(
                    LineKind::Delete,
                    old_lines[k as usize],
                    Some(k + 1),
                    None,
                ));
            }
            for k in h.after.clone() {
                body.push(line(
                    LineKind::Add,
                    new_lines[k as usize],
                    None,
                    Some(k + 1),
                ));
            }
            o = h.before.end;
            n = h.after.end;
        }
        context(&mut body, &mut o, &mut n, after);

        let (old_count, new_count) = (o - o_start, n - n_start);
        // Unified format: a side with no lines names the line before it.
        let start = |s: u32, count: u32| if count == 0 { s } else { s + 1 };
        out.push(Hunk {
            old_start: start(o_start, old_count),
            old_lines: old_count,
            new_start: start(n_start, new_count),
            new_lines: new_count,
            lines: body,
        });
        prev_old_end = last.before.end;
        i = j + 1;
    }
    out
}

#[cfg(test)]
mod tests;
mod working;
