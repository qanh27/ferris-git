//! Working-copy status: what `git status --porcelain=v2 -uall` reports, one
//! entry per path, read with gix. `git status` itself is the fallback when gix
//! can't read the repository.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ferris_core::{ConflictKind, FileState, GitError, Result, StatusEntry};
use gix::bstr::{BString, ByteSlice};
use gix::status::index_worktree::Item as WorktreeItem;
use gix::status::plumbing::index_as_worktree::{Change, Conflict, EntryStatus};

use crate::repository::{Repository, other};

impl Repository {
    /// Staged, unstaged, untracked and conflicted files, sorted by path.
    /// Untracked files are listed one by one (never collapsed to a folder);
    /// ignored files are left out.
    pub fn status(&self) -> Result<Vec<StatusEntry>> {
        self.status_gix().or_else(|_| self.status_cli())
    }

    pub(crate) fn status_gix(&self) -> Result<Vec<StatusEntry>> {
        let repo = self.gix.to_thread_local();
        let iter = repo
            .status(gix::progress::Discard)
            .map_err(|e| other("status", e))?
            .untracked_files(gix::status::UntrackedFiles::Files)
            .into_iter(None)
            .map_err(|e| other("status", e))?;
        let mut entries = Entries::default();
        for item in iter {
            match item.map_err(|e| other("status", e))? {
                gix::status::Item::TreeIndex(change) => entries.staged(change),
                gix::status::Item::IndexWorktree(item) => entries.worktree(item),
            }
        }
        Ok(entries.finish())
    }

    pub(crate) fn status_cli(&self) -> Result<Vec<StatusEntry>> {
        // git status refreshes the index's stat data when it can; that write
        // would wake the watcher, which reads status again, and so on.
        let out = self.cli.run_with(
            crate::cli::Request::new(["status", "--porcelain=v2", "-z", "-uall"])
                .env("GIT_OPTIONAL_LOCKS", "0"),
        )?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        parse_porcelain_v2(&out.stdout)
    }
}

/// Entries keyed by path, so the index and worktree halves of one file meet.
#[derive(Default)]
struct Entries(BTreeMap<BString, StatusEntry>);

impl Entries {
    fn at(&mut self, path: &[u8]) -> &mut StatusEntry {
        self.0.entry(path.into()).or_insert_with(|| StatusEntry {
            path: to_path(path),
            index: FileState::Unmodified,
            worktree: FileState::Unmodified,
            renamed_from: None,
            conflict: None,
        })
    }

    /// Untracked on disk. A path whose deletion is staged keeps that (`D` and
    /// `??` in git's terms, after "stop tracking").
    fn untracked(&mut self, path: &[u8]) {
        let e = self.at(path);
        e.worktree = FileState::Untracked;
        if e.index == FileState::Unmodified {
            e.index = FileState::Untracked;
        }
    }

    /// HEAD to index.
    fn staged(&mut self, change: gix::diff::index::Change) {
        use gix::diff::index::ChangeRef;
        match change {
            ChangeRef::Addition { location, .. } => self.at(&location).index = FileState::Added,
            ChangeRef::Deletion { location, .. } => self.at(&location).index = FileState::Deleted,
            ChangeRef::Modification {
                location,
                previous_entry_mode,
                entry_mode,
                ..
            } => {
                self.at(&location).index = if kind(previous_entry_mode) == kind(entry_mode) {
                    FileState::Modified
                } else {
                    FileState::TypeChanged
                };
            }
            ChangeRef::Rewrite {
                source_location,
                location,
                copy,
                ..
            } => {
                let entry = self.at(&location);
                if copy {
                    entry.index = FileState::Added;
                } else {
                    entry.index = FileState::Renamed;
                    entry.renamed_from = Some(to_path(&source_location));
                }
            }
        }
    }

    /// Index to worktree, and untracked files.
    fn worktree(&mut self, item: WorktreeItem) {
        match item {
            WorktreeItem::Modification {
                rela_path, status, ..
            } => {
                let state = match status {
                    EntryStatus::Conflict { summary, .. } => {
                        let e = self.at(&rela_path);
                        e.index = FileState::Conflicted;
                        e.worktree = FileState::Conflicted;
                        e.conflict = Some(conflict_kind(summary));
                        return;
                    }
                    EntryStatus::Change(Change::Removed) => FileState::Deleted,
                    EntryStatus::Change(Change::Type { .. }) => FileState::TypeChanged,
                    EntryStatus::Change(
                        Change::Modification { .. } | Change::SubmoduleModification(_),
                    ) => FileState::Modified,
                    // `git add -N`: git shows it as added in the worktree.
                    EntryStatus::IntentToAdd => FileState::Added,
                    // Only the stat changed; the content is the same.
                    EntryStatus::NeedsUpdate(_) => return,
                };
                self.at(&rela_path).worktree = state;
            }
            WorktreeItem::DirectoryContents { entry, .. } => {
                if entry.status == gix::dir::entry::Status::Untracked {
                    self.untracked(&entry.rela_path);
                }
            }
            // Worktree rename tracking is off (as in `git status`), so these
            // don't arrive; if they do, the new path is still untracked.
            WorktreeItem::Rewrite { dirwalk_entry, .. } => {
                self.untracked(&dirwalk_entry.rela_path);
            }
        }
    }

    fn finish(self) -> Vec<StatusEntry> {
        let mut entries: Vec<StatusEntry> = self
            .0
            .into_values()
            .filter(|e| e.index != FileState::Unmodified || e.worktree != FileState::Unmodified)
            .collect();
        // The same order as `parse_porcelain_v2`, so the two compare directly.
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        entries
    }
}

/// Git paths are bytes; on Unix every byte string is a valid path.
fn to_path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// File, symlink, submodule: a change between these is a type change.
fn kind(mode: gix::index::entry::Mode) -> u8 {
    use gix::index::entry::Mode;
    if mode.contains(Mode::SYMLINK) {
        1
    } else if mode.contains(Mode::COMMIT) {
        2
    } else {
        0
    }
}

fn state(c: u8) -> Result<FileState> {
    Ok(match c {
        b'.' => FileState::Unmodified,
        b'M' => FileState::Modified,
        b'A' | b'C' => FileState::Added,
        b'D' => FileState::Deleted,
        b'R' => FileState::Renamed,
        b'T' => FileState::TypeChanged,
        b'U' => FileState::Conflicted,
        other => return Err(bad(format!("unknown status letter {:?}", other as char))),
    })
}

fn bad(msg: String) -> GitError {
    GitError::Other {
        command: "git status --porcelain=v2".into(),
        stderr: msg,
    }
}

fn conflict_kind(c: Conflict) -> ConflictKind {
    match c {
        Conflict::BothModified => ConflictKind::BothModified,
        Conflict::BothAdded => ConflictKind::BothAdded,
        Conflict::BothDeleted => ConflictKind::BothDeleted,
        Conflict::AddedByUs => ConflictKind::AddedByUs,
        Conflict::AddedByThem => ConflictKind::AddedByThem,
        Conflict::DeletedByUs => ConflictKind::DeletedByUs,
        Conflict::DeletedByThem => ConflictKind::DeletedByThem,
    }
}

/// Parse `git status --porcelain=v2 -z` output.
pub(crate) fn parse_porcelain_v2(out: &[u8]) -> Result<Vec<StatusEntry>> {
    let mut records = out.split(|b| *b == 0).filter(|r| !r.is_empty());
    let path = to_path;
    let mut entries = Vec::new();
    while let Some(rec) = records.next() {
        let fields = |n: usize| rec.splitn(n, |b| *b == b' ').collect::<Vec<_>>();
        let xy = |f: &[&[u8]]| -> Result<(FileState, FileState)> {
            match f.get(1) {
                Some(&[x, y]) => Ok((state(*x)?, state(*y)?)),
                _ => Err(bad(format!("bad record {:?}", rec.as_bstr()))),
            }
        };
        let last = |f: &[&[u8]], n: usize| -> Result<PathBuf> {
            f.get(n)
                .map(|p| path(p))
                .ok_or_else(|| bad(format!("bad record {:?}", rec.as_bstr())))
        };
        match rec.first() {
            Some(b'1') => {
                let f = fields(9);
                let (index, worktree) = xy(&f)?;
                entries.push(StatusEntry {
                    path: last(&f, 8)?,
                    index,
                    worktree,
                    renamed_from: None,
                    conflict: None,
                });
            }
            Some(b'2') => {
                let f = fields(10);
                let (index, worktree) = xy(&f)?;
                let from = records
                    .next()
                    .ok_or_else(|| bad("rename without its source path".into()))?;
                entries.push(StatusEntry {
                    path: last(&f, 9)?,
                    index,
                    worktree,
                    // A copy (`C`) is an addition, as gix reports it: its
                    // source is unchanged, and unstaging the pair would
                    // unstage the source's own changes too.
                    renamed_from: (index == FileState::Renamed).then(|| path(from)),
                    conflict: None,
                });
            }
            Some(b'u') => {
                let f = fields(11);
                entries.push(StatusEntry {
                    path: last(&f, 10)?,
                    index: FileState::Conflicted,
                    worktree: FileState::Conflicted,
                    renamed_from: None,
                    conflict: f.get(1).and_then(|xy| ConflictKind::from_code(xy)),
                });
            }
            Some(b'?') => entries.push(StatusEntry {
                path: path(&rec[2..]),
                index: FileState::Untracked,
                worktree: FileState::Untracked,
                renamed_from: None,
                conflict: None,
            }),
            // Ignored files and headers.
            Some(b'!' | b'#') => {}
            _ => return Err(bad(format!("unknown record {:?}", rec.as_bstr()))),
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    // A staged deletion and an untracked file on one path are two records;
    // keep them as one entry, as the gix path does.
    entries.dedup_by(|later, kept| {
        if later.path != kept.path {
            return false;
        }
        let (tracked, untracked) = if kept.worktree == FileState::Untracked {
            (later.clone(), kept.clone())
        } else {
            (kept.clone(), later.clone())
        };
        debug_assert_eq!(untracked.index, FileState::Untracked);
        *kept = StatusEntry {
            worktree: FileState::Untracked,
            ..tracked
        };
        true
    });
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use ferris_core::{ConflictKind, FileState, StatusEntry};

    use super::parse_porcelain_v2;
    use crate::{GitEnv, Repository};

    fn git_status(fx: &ferris_testutil::Fixture) -> Vec<StatusEntry> {
        let out = std::process::Command::new("git")
            .args(["status", "--porcelain=v2", "-z", "-uall"])
            .current_dir(fx.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        parse_porcelain_v2(&out.stdout).unwrap()
    }

    /// gix and the CLI fallback both agree with `git status` on every fixture.
    #[test]
    fn matches_git_status_on_every_fixture() {
        for name in [
            "status", "conflict", "files", "linear", "branches", "empty", "unborn", "orphan",
            "detached", "remotes",
        ] {
            let fx = ferris_testutil::fixture(name);
            let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
            let ours = repo.status_gix().unwrap();
            let cli = repo.status_cli().unwrap();
            let git = git_status(&fx);
            assert_eq!(ours, git, "gix status on {name}");
            assert_eq!(cli, git, "CLI status on {name}");
        }
    }

    #[test]
    fn the_status_fixture_covers_every_case() {
        let fx = ferris_testutil::fixture("status");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let s = repo.status().unwrap();
        let get = |p: &str| {
            s.iter()
                .find(|e| e.path.to_str() == Some(p))
                .unwrap_or_else(|| panic!("{p} missing"))
        };
        use FileState::*;
        let cases = [
            ("mod_staged.txt", Modified, Unmodified),
            ("mod_unstaged.txt", Unmodified, Modified),
            ("mod_both.txt", Modified, Modified),
            ("added.txt", Added, Unmodified),
            ("added_then_deleted.txt", Added, Deleted),
            ("del_staged.txt", Deleted, Unmodified),
            ("del_unstaged.txt", Unmodified, Deleted),
            ("renamed.txt", Renamed, Modified),
            ("type_staged.txt", TypeChanged, Unmodified),
            ("type_worktree.txt", Unmodified, TypeChanged),
            ("exec.sh", Unmodified, Modified),
            ("crlf.txt", Unmodified, Modified),
            ("intent.txt", Unmodified, Added),
            ("café.txt", Unmodified, Modified),
            ("space name.txt", Unmodified, Modified),
            ("dir/nested.txt", Unmodified, Modified),
            ("untracked.txt", Untracked, Untracked),
            ("new_dir/sub/b.txt", Untracked, Untracked),
            ("untracked_again.txt", Deleted, Untracked),
        ];
        for (path, index, worktree) in cases {
            let e = get(path);
            assert_eq!((e.index, e.worktree), (index, worktree), "{path}");
        }
        assert_eq!(
            get("renamed.txt").renamed_from.as_deref(),
            Some(std::path::Path::new("rename_me.txt"))
        );
        assert!(
            s.iter().all(|e| e.path.to_str() != Some("build.log")),
            "ignored"
        );
        assert!(
            s.iter()
                .any(|e| e.path.to_string_lossy().contains("-new.txt")),
            "the NFD-named untracked file"
        );

        let fx = ferris_testutil::fixture("conflict");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let s = repo.status().unwrap();
        let conflicted: Vec<_> = s
            .iter()
            .filter(|e| e.index == Conflicted)
            .map(|e| e.path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            conflicted,
            [
                "both_added.txt",
                "both_modified.txt",
                "deleted_by_them.txt",
                "deleted_by_us.txt"
            ]
        );
        // Each kind matches what `git status` says.
        let porcelain = fx.git(&["status", "--porcelain=v2"]);
        for e in s.iter().filter(|e| e.index == Conflicted) {
            let name = e.path.to_string_lossy();
            let line = porcelain
                .lines()
                .find(|l| l.starts_with("u ") && l.ends_with(&*name))
                .unwrap();
            let code = &line.as_bytes()[2..4];
            assert_eq!(e.conflict, ConflictKind::from_code(code), "{name}");
            assert_eq!(
                e.conflict.unwrap().label().replace(' ', "_"),
                name.trim_end_matches(".txt"),
                "the fixture names each file after its kind"
            );
        }
    }

    #[test]
    fn porcelain_parsing() {
        let out = b"1 .M N... 100644 100644 100644 aa bb a b.txt\0\
2 R. N... 100644 100644 100644 aa bb R100 new\0old\0\
u UU N... 100644 100644 100644 100644 aa bb cc c.txt\0\
? un tracked\0! ignored\0";
        let s = parse_porcelain_v2(out).unwrap();
        let paths: Vec<_> = s
            .iter()
            .map(|e| e.path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(paths, ["a b.txt", "c.txt", "new", "un tracked"]);
        assert_eq!(
            s[2].renamed_from.as_deref(),
            Some(std::path::Path::new("old"))
        );
        let copy =
            parse_porcelain_v2(b"2 C. N... 100644 100644 100644 aa aa C100 copy\0orig\0").unwrap();
        assert_eq!(
            (copy[0].index, copy[0].renamed_from.as_ref()),
            (FileState::Added, None)
        );
        assert!(parse_porcelain_v2(b"1 ?? x\0").is_err());
    }
}
