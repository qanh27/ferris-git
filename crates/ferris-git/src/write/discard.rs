//! Discarding working-tree changes, always with a backup first, and putting a
//! backup back.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ferris_core::{ApplyTarget, Backup, FileState, GitError, Oid, Patch, Result};

use super::op::{ConflictSide, GitOp, OpContext};
use crate::repository::{Repository, other};

/// What to throw away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discard {
    /// Whole files: tracked ones go back to their staged content, untracked
    /// ones are deleted.
    Files {
        tracked: Vec<PathBuf>,
        untracked: Vec<PathBuf>,
    },
    /// Selected lines or hunks, from `ferris_diff::build_patch` on the
    /// unstaged diff with `Rule::KeepUnselectedNew`.
    Lines(Patch),
    /// One file, index and working tree, back to how it is in a commit
    /// (Reset to Commit / Reset to Parent Commit on a commit's file).
    FromCommit { path: PathBuf, source: Oid },
    /// A conflicted file replaced by the built-in merge's result, staged.
    Resolved { path: PathBuf, content: String },
    /// Conflicted files replaced by one side's version (or removed, when
    /// that side deleted them), staged. Hand edits made so far are lost.
    TakeSide {
        paths: Vec<PathBuf>,
        side: ConflictSide,
    },
}

impl Discard {
    /// The ops that do the discard, in order. Their descriptions are what the
    /// confirm dialog shows and what the backups are labelled with.
    pub fn ops(&self) -> Vec<GitOp> {
        match self {
            Discard::Files { tracked, untracked } => [
                (!tracked.is_empty()).then(|| GitOp::Discard {
                    paths: tracked.clone(),
                }),
                (!untracked.is_empty()).then(|| GitOp::DeleteUntracked {
                    paths: untracked.clone(),
                }),
            ]
            .into_iter()
            .flatten()
            .collect(),
            Discard::Lines(patch) => vec![GitOp::ApplyPatch {
                patch: patch.clone(),
                target: ApplyTarget::WorktreeReverse,
            }],
            Discard::FromCommit { path, source } => vec![GitOp::RestoreFile {
                path: path.clone(),
                source: *source,
            }],
            Discard::Resolved { path, content } => vec![GitOp::WriteResolved {
                path: path.clone(),
                content: content.clone(),
            }],
            Discard::TakeSide { paths, side } => vec![GitOp::TakeSide {
                paths: paths.clone(),
                side: *side,
            }],
        }
    }
}

impl Repository {
    /// Back up every file `what` touches, then discard. If the backup fails,
    /// nothing is discarded. Returns the backups to record.
    pub fn discard(&self, what: &Discard, ctx: &OpContext) -> Result<Vec<Backup>> {
        let backups = self.back_up_for(what, ctx)?;
        self.discard_backed_up(what, ctx)?;
        Ok(backups)
    }

    /// The first half of `discard`: save every file `what` touches. Record
    /// the backups before calling `discard_backed_up`, so a discard that
    /// fails partway still leaves the files it got to recoverable.
    pub fn back_up_for(&self, what: &Discard, ctx: &OpContext) -> Result<Vec<Backup>> {
        let mut backups = Vec::new();
        for op in &what.ops() {
            let paths: Vec<PathBuf> = match op {
                GitOp::Discard { paths }
                | GitOp::DeleteUntracked { paths }
                | GitOp::TakeSide { paths, .. } => paths.clone(),
                GitOp::ApplyPatch { patch, .. } => vec![patch.path.clone()],
                GitOp::RestoreFile { path, .. } | GitOp::WriteResolved { path, .. } => {
                    vec![path.clone()]
                }
                _ => Vec::new(),
            };
            backups.extend(self.back_up(&paths, &op.description(), ctx)?);
            // Restoring from a commit replaces the index entry too.
            if let GitOp::RestoreFile { path, .. } = op {
                let staged = self.staged_apart(std::slice::from_ref(path))?;
                backups.extend(self.back_up_staged(&staged, &op.description())?);
            }
        }
        Ok(backups)
    }

    /// The second half of `discard`. Only after `back_up_for`.
    pub fn discard_backed_up(&self, what: &Discard, ctx: &OpContext) -> Result<()> {
        for op in &what.ops() {
            self.run_op(op, ctx)?;
        }
        Ok(())
    }

    /// Save the current bytes of `paths` as blobs. Only regular files are
    /// saved: a missing file has nothing to lose, and a symlink's target is
    /// one line the diff already shows. Git also clears what is in a
    /// path's way, so that is saved too: the files of a folder where the
    /// path's file goes, and a file where one of its folders goes.
    pub fn back_up(&self, paths: &[PathBuf], reason: &str, ctx: &OpContext) -> Result<Vec<Backup>> {
        let workdir = self.require_workdir()?;
        let files: Vec<(PathBuf, bool)> = in_the_way(workdir, paths)
            .iter()
            .filter_map(|p| {
                let meta = std::fs::symlink_metadata(workdir.join(p)).ok()?;
                meta.is_file().then(|| (p.clone(), executable(&meta)))
            })
            .collect();
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let op = GitOp::BackUp {
            paths: files.iter().map(|(p, _)| p.clone()).collect(),
        };
        let out = self.run_op(&op, ctx)?;
        let ids: Vec<Oid> = out
            .stdout
            .lines()
            .map(|l| Oid::from_hex(l.trim().as_bytes()).map_err(|e| other("back up", e)))
            .collect::<Result<_>>()?;
        if ids.len() != files.len() {
            return Err(other(
                "back up",
                format!("{} ids for {} files", ids.len(), files.len()),
            ));
        }
        let saved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Ok(files
            .into_iter()
            .zip(ids)
            .map(|((path, executable), blob)| Backup {
                path,
                blob,
                executable,
                saved_at,
                reason: reason.to_owned(),
            })
            .collect())
    }

    /// Of `paths`, those whose staged version is neither on disk nor in
    /// HEAD, so an op that resets the index too would lose it: staged then
    /// edited again (`MM`), or staged then deleted (`AD`).
    pub(crate) fn staged_apart(&self, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .status()?
            .into_iter()
            .filter(|e| {
                paths.contains(&e.path)
                    && !matches!(
                        e.index,
                        FileState::Unmodified
                            | FileState::Deleted
                            | FileState::Untracked
                            | FileState::Conflicted
                    )
                    && e.worktree != FileState::Unmodified
            })
            .map(|e| e.path)
            .collect())
    }

    /// Record the staged version of `paths` as backups. The blobs are
    /// already in the object store (staging wrote them); this only keeps
    /// their ids, labelled as the staged version.
    pub(crate) fn back_up_staged(&self, paths: &[PathBuf], reason: &str) -> Result<Vec<Backup>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut args: Vec<std::ffi::OsString> =
            ["--literal-pathspecs", "ls-files", "-s", "-z", "--"]
                .into_iter()
                .map(Into::into)
                .collect();
        args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
        let out = self.cli.run(args)?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        let saved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // `<mode> <id> <stage>\t<path>`; only regular files at stage 0.
        Ok(out
            .stdout_str()
            .split('\0')
            .filter_map(|entry| {
                let (meta, path) = entry.split_once('\t')?;
                let mut meta = meta.split(' ');
                let mode = meta.next()?;
                let id = Oid::from_hex(meta.next()?.as_bytes()).ok()?;
                (meta.next()? == "0" && matches!(mode, "100644" | "100755")).then(|| Backup {
                    path: PathBuf::from(path),
                    blob: id,
                    executable: mode == "100755",
                    saved_at,
                    reason: format!("{reason} (staged version)"),
                })
            })
            .collect())
    }

    /// Write a backup's bytes back to its path. Whatever is there now is
    /// backed up first (and returned) unless it is already the same.
    pub fn restore(&self, backup: &Backup, ctx: &OpContext) -> Result<Option<Backup>> {
        let workdir = self.require_workdir()?;
        let bytes = self.blob(backup.blob).map_err(|_| GitError::NotFound {
            what: format!(
                "the backup of {} (git gc may have removed it)",
                backup.path.display()
            ),
        })?;
        let target = workdir.join(&backup.path);
        let previous = match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_file() => {
                let same = std::fs::read(&target).is_ok_and(|now| now == bytes)
                    && executable(&meta) == backup.executable;
                if same {
                    return Ok(None);
                }
                let reason = format!("Before restoring {}", backup.path.display());
                self.back_up(std::slice::from_ref(&backup.path), &reason, ctx)?
                    .pop()
            }
            Ok(_) => {
                return Err(other(
                    "restore",
                    format!("{} is not a regular file", backup.path.display()),
                ));
            }
            Err(_) => None,
        };
        write_file(&target, &bytes, backup.executable).map_err(|e| other("restore", e))?;
        Ok(previous)
    }

    pub(crate) fn require_workdir(&self) -> Result<&Path> {
        self.workdir()
            .ok_or_else(|| other("discard", "a bare repository has no working tree"))
    }
}

fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

fn write_file(path: &Path, bytes: &[u8], executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bytes)?;
    let mut perms = std::fs::metadata(path)?.permissions();
    let mode = perms.mode();
    perms.set_mode(if executable {
        mode | 0o111
    } else {
        mode & !0o111
    });
    std::fs::set_permissions(path, perms)
}

/// `paths` plus what restoring them would remove: every file under a path
/// that is a folder on disk (not following symlinks), and any file standing
/// where one of a path's parent folders goes. Each once, in order.
fn in_the_way(workdir: &Path, paths: &[PathBuf]) -> Vec<PathBuf> {
    fn files_under(workdir: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(workdir.join(rel)) else {
            return;
        };
        for entry in entries.flatten() {
            let child = rel.join(entry.file_name());
            match entry.file_type() {
                Ok(t) if t.is_dir() => files_under(workdir, &child, out),
                Ok(_) => out.push(child),
                Err(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    for path in paths {
        for ancestor in path.ancestors().skip(1) {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            if std::fs::symlink_metadata(workdir.join(ancestor)).is_ok_and(|m| !m.is_dir()) {
                out.push(ancestor.to_path_buf());
            }
        }
        out.push(path.clone());
        // A nested repository (a submodule) is never removed by git.
        let full = workdir.join(path);
        if std::fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) && !full.join(".git").exists()
        {
            files_under(workdir, path, &mut out);
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ferris_core::DiffSpec;
    use ferris_diff::{Rule, Selection, build_patch};

    use super::Discard;
    use crate::{GitEnv, OpContext, Repository};

    fn open(fx: &ferris_testutil::Fixture) -> Repository {
        Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap()
    }

    #[test]
    fn taking_a_side_backs_up_hand_edits_first() {
        let fx = ferris_testutil::fixture("conflict");
        let repo = open(&fx);
        std::fs::write(
            fx.path().join("both_modified.txt"),
            "half resolved by hand\n",
        )
        .unwrap();
        let backups = repo
            .discard(
                &Discard::TakeSide {
                    paths: vec!["both_modified.txt".into()],
                    side: crate::write::op::ConflictSide::Theirs,
                },
                &OpContext::default(),
            )
            .unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            fx.git(&["cat-file", "-p", &backups[0].blob.to_string()]),
            "half resolved by hand"
        );
        assert_eq!(
            fx.git(&["ls-files", "-u", "both_modified.txt"]),
            "",
            "resolved"
        );
    }

    /// Bytes that filters or line-ending handling would change.
    const TRICKY: &[u8] = b"crlf\r\nno final newline\x00\xff";

    #[test]
    fn file_names_with_glob_characters_touch_only_themselves() {
        let fx = ferris_testutil::fixture("linear");
        let file = |p: &str| fx.path().join(p);
        for name in ["a1.txt", "a[1].txt"] {
            std::fs::write(file(name), "one\n").unwrap();
        }
        fx.git(&["add", "."]);
        fx.git(&["commit", "-qm", "both"]);
        for name in ["a1.txt", "a[1].txt"] {
            std::fs::write(file(name), "edit\n").unwrap();
        }
        let repo = open(&fx);
        let ctx = OpContext::default();
        repo.run_op(
            &crate::GitOp::Stage {
                paths: vec!["a[1].txt".into()],
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(fx.git(&["diff", "--cached", "--name-only"]), "a[1].txt");
        fx.git(&["reset", "-q"]);
        repo.discard(
            &Discard::Files {
                tracked: vec!["a[1].txt".into()],
                untracked: vec![],
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(file("a[1].txt")).unwrap(), "one\n");
        assert_eq!(
            std::fs::read_to_string(file("a1.txt")).unwrap(),
            "edit\n",
            "a1.txt is not a[1].txt"
        );
    }

    /// Git clears what is in the way of a file it puts back: an untracked
    /// folder where the file goes, a file where its folder goes. Both are
    /// saved first.
    #[test]
    fn what_is_in_the_way_is_backed_up() {
        let fx = ferris_testutil::fixture("linear");
        let file = |p: &str| fx.path().join(p);
        std::fs::create_dir(file("d")).unwrap();
        std::fs::write(file("d/x"), "x\n").unwrap();
        fx.git(&["add", "d/x"]);
        fx.git(&["commit", "-qm", "d/x"]);
        // file2.txt is now a folder of notes; d is now a file.
        std::fs::remove_file(file("file2.txt")).unwrap();
        std::fs::create_dir_all(file("file2.txt/deep")).unwrap();
        std::fs::write(file("file2.txt/deep/notes"), "my notes\n").unwrap();
        std::fs::remove_dir_all(file("d")).unwrap();
        std::fs::write(file("d"), "a file now\n").unwrap();
        let repo = open(&fx);
        let backups = repo
            .discard(
                &Discard::Files {
                    tracked: vec!["file2.txt".into(), "d/x".into()],
                    untracked: vec![],
                },
                &OpContext::default(),
            )
            .unwrap();
        let saved: Vec<_> = backups
            .iter()
            .map(|b| {
                (
                    b.path.clone(),
                    fx.git(&["cat-file", "-p", &b.blob.to_string()]),
                )
            })
            .collect();
        assert_eq!(
            saved,
            [
                (PathBuf::from("file2.txt/deep/notes"), "my notes".to_owned()),
                (PathBuf::from("d"), "a file now".to_owned()),
            ]
        );
        assert!(
            file("file2.txt").is_file() && file("d/x").is_file(),
            "put back"
        );
    }

    #[test]
    fn discard_files_then_restore_byte_for_byte() {
        let fx = ferris_testutil::fixture("linear");
        // autocrlf would change the bytes if the backup went through filters.
        fx.git(&["config", "core.autocrlf", "true"]);
        let file = |p: &str| fx.path().join(p);
        std::fs::write(file("file1.txt"), TRICKY).unwrap();
        std::fs::create_dir(file("dir")).unwrap();
        std::fs::write(file("dir/new.sh"), b"#!/bin/sh\necho new\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(file("dir/new.sh"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        std::fs::remove_file(file("file2.txt")).unwrap();
        let repo = open(&fx);
        let ctx = OpContext::default();

        let backups = repo
            .discard(
                &Discard::Files {
                    tracked: vec!["file1.txt".into(), "file2.txt".into()],
                    untracked: vec!["dir/new.sh".into()],
                },
                &ctx,
            )
            .unwrap();
        // The deleted file had nothing to save.
        let saved: Vec<_> = backups
            .iter()
            .map(|b| (b.path.clone(), b.executable, b.reason.as_str()))
            .collect();
        assert_eq!(
            saved,
            [
                (
                    PathBuf::from("file1.txt"),
                    false,
                    "Discard changes to 2 files"
                ),
                (PathBuf::from("dir/new.sh"), true, "Delete dir/new.sh"),
            ]
        );
        // Checked out through autocrlf, as git does.
        assert_eq!(std::fs::read(file("file1.txt")).unwrap(), b"content 1\r\n");
        assert_eq!(std::fs::read(file("file2.txt")).unwrap(), b"content 2\r\n");
        assert!(!file("dir/new.sh").exists());
        assert!(repo.status().unwrap().is_empty(), "clean after discard");

        // file1.txt holds the checked-out text now, which is saved first;
        // dir/new.sh is gone, so there is nothing to save.
        let saved = repo.restore(&backups[0], &ctx).unwrap().unwrap();
        assert_eq!(repo.blob(saved.blob).unwrap(), b"content 1\r\n");
        assert_eq!(repo.restore(&backups[1], &ctx).unwrap(), None);
        assert_eq!(std::fs::read(file("file1.txt")).unwrap(), TRICKY);
        assert_eq!(
            std::fs::read(file("dir/new.sh")).unwrap(),
            b"#!/bin/sh\necho new\n"
        );
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(file("dir/new.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "executable again");
        }
        // Restoring again is a no-op.
        assert_eq!(repo.restore(&backups[0], &ctx).unwrap(), None);
    }

    #[test]
    fn discard_lines_then_restore() {
        let fx = ferris_testutil::fixture("linear");
        let lines = |three: &str, eighteen: &str| -> String {
            (1..=20)
                .map(|i| match i {
                    3 => format!("{three}\n"),
                    18 => format!("{eighteen}\n"),
                    i => format!("{i}\n"),
                })
                .collect()
        };
        let body = lines("3", "18");
        std::fs::write(fx.path().join("n.txt"), &body).unwrap();
        fx.git(&["add", "n.txt"]);
        fx.git(&["commit", "-q", "-m", "n"]);
        let edited = lines("three", "eighteen");
        std::fs::write(fx.path().join("n.txt"), &edited).unwrap();
        let repo = open(&fx);
        let ctx = OpContext::default();

        let diff = repo
            .diff(
                &DiffSpec::Unstaged { path: None },
                &ferris_core::DiffOptions::default(),
            )
            .unwrap()
            .remove(0);
        assert_eq!(diff.hunks.len(), 2);
        // Discard the second hunk: "eighteen" goes back to "18".
        let sel = Selection::hunk(&diff, 1);
        let patch = build_patch(&diff, &sel, Rule::KeepUnselectedNew).unwrap();
        let backups = repo.discard(&Discard::Lines(patch), &ctx).unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].reason, "Discard lines in n.txt");
        assert_eq!(
            std::fs::read_to_string(fx.path().join("n.txt")).unwrap(),
            lines("three", "18")
        );

        // Edit again, then restore: the edit is saved before it is replaced.
        std::fs::write(fx.path().join("n.txt"), "later edit\n").unwrap();
        let previous = repo.restore(&backups[0], &ctx).unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.path().join("n.txt")).unwrap(),
            edited
        );
        assert_eq!(repo.blob(previous.blob).unwrap(), b"later edit\n");
        assert_eq!(previous.reason, "Before restoring n.txt");
    }

    #[test]
    fn the_built_in_merge_saves_stages_and_keeps_the_conflicted_file() {
        use ferris_diff::merge::{Take, merged_text, parse_merge};
        let fx = ferris_testutil::fixture("conflict");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let path = PathBuf::from("both_modified.txt");
        let before = std::fs::read_to_string(fx.path().join(&path)).unwrap();

        let text = repo.conflict_merge(&path).unwrap();
        let regions = parse_merge(&text).unwrap();
        let conflicts = regions
            .iter()
            .filter(|r| matches!(r, ferris_core::MergeRegion::Conflict { .. }))
            .count();
        assert!(conflicts > 0, "{text}");
        // Taking theirs everywhere is what git's own --theirs gives.
        let content = merged_text(&regions, &vec![Some(Take::Theirs); conflicts]);
        let theirs = fx.git(&["show", ":3:both_modified.txt"]);
        assert_eq!(content.trim_end(), theirs);

        let backups = repo
            .discard(
                &Discard::Resolved {
                    path: path.clone(),
                    content: content.clone(),
                },
                &OpContext::default(),
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.path().join(&path)).unwrap(),
            content
        );
        assert_eq!(
            fx.git(&[
                "diff",
                "--name-only",
                "--diff-filter=U",
                "--",
                "both_modified.txt"
            ]),
            "",
            "no longer conflicted"
        );
        assert_eq!(
            fx.git(&["status", "--porcelain", "--", "both_modified.txt"]),
            "M  both_modified.txt"
        );
        // Recovery: the conflicted file, markers and all, comes back.
        assert_eq!(backups.len(), 1);
        repo.restore(&backups[0], &OpContext::default()).unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.path().join(&path)).unwrap(),
            before
        );

        // A side that deleted the file has nothing to merge line by line.
        let deleted = fx.git(&["diff", "--name-only", "--diff-filter=U"]);
        if let Some(other) = deleted.lines().find(|l| l.contains("deleted")) {
            assert!(repo.conflict_merge(std::path::Path::new(other)).is_err());
        }
    }

    #[test]
    fn a_file_goes_back_to_a_commit_and_the_old_version_is_kept() {
        let fx = ferris_testutil::fixture("linear");
        let commit = |name: &str, body: &str| {
            std::fs::write(fx.path().join(name), body).unwrap();
            fx.git(&["add", name]);
            fx.git(&["commit", "-q", "-m", body]);
            fx.git(&["rev-parse", "HEAD"])
        };
        let oid = |hex: String| ferris_core::Oid::from_hex(hex.as_bytes()).unwrap();
        let v1 = oid(commit("f.txt", "v1\n"));
        commit("f.txt", "v2\n");
        let added = oid(commit("new.txt", "new\n"));
        std::fs::write(fx.path().join("f.txt"), "local edit\n").unwrap();
        fx.git(&["add", "f.txt"]);
        std::fs::write(fx.path().join("f.txt"), "local edit, unstaged\n").unwrap();
        let repo = open(&fx);
        let ctx = OpContext::default();

        // Reset to Commit: index and working tree both as in v1.
        let what = Discard::FromCommit {
            path: "f.txt".into(),
            source: v1,
        };
        let backups = repo.discard(&what, &ctx).unwrap();
        assert_eq!(fx.git(&["show", ":f.txt"]), "v1", "index");
        assert_eq!(
            std::fs::read_to_string(fx.path().join("f.txt")).unwrap(),
            "v1\n"
        );
        // The file on disk, and the staged version it was edited from.
        assert_eq!(backups.len(), 2);
        let reason = format!("Reset f.txt to {}", v1.to_hex_with_len(7));
        assert_eq!(backups[0].reason, reason);
        assert_eq!(backups[1].reason, format!("{reason} (staged version)"));
        assert_eq!(
            fx.git(&["cat-file", "-p", &backups[1].blob.to_string()]),
            "local edit"
        );
        // Recovery: the edit comes back from Recently discarded.
        repo.restore(&backups[0], &ctx).unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.path().join("f.txt")).unwrap(),
            "local edit, unstaged\n"
        );

        // Reset to Parent Commit on a file that commit added removes it.
        let parent = oid(fx.git(&["rev-parse", &format!("{added}^")]));
        repo.discard(
            &Discard::FromCommit {
                path: "new.txt".into(),
                source: parent,
            },
            &ctx,
        )
        .unwrap();
        assert!(!fx.path().join("new.txt").exists());
        assert_eq!(
            fx.git(&["status", "--porcelain", "--", "new.txt"]),
            "D  new.txt"
        );
    }

    #[test]
    fn path_ops_refuse_an_empty_path_list() {
        let fx = ferris_testutil::fixture("linear");
        std::fs::write(fx.path().join("stray.txt"), "keep me\n").unwrap();
        let repo = open(&fx);
        for op in [
            crate::GitOp::DeleteUntracked { paths: vec![] },
            crate::GitOp::Discard { paths: vec![] },
            crate::GitOp::BackUp { paths: vec![] },
        ] {
            assert!(repo.run_op(&op, &OpContext::default()).is_err(), "{op:?}");
        }
        // `git clean --` with no paths would have deleted it.
        assert!(fx.path().join("stray.txt").exists());
    }

    #[test]
    fn a_failed_backup_discards_nothing() {
        let fx = ferris_testutil::fixture("linear");
        std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
        let repo = open(&fx);
        // A blob store that refuses writes makes hash-object fail.
        let objects = fx.path().join(".git/objects");
        use std::os::unix::fs::PermissionsExt;
        let lock = |mode| {
            for entry in std::fs::read_dir(&objects).unwrap() {
                let p = entry.unwrap().path();
                // Git may remove a temporary file here between the listing
                // and the chmod (seen on CI); a file that's gone needs no lock.
                match std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    r => r.unwrap(),
                }
            }
            std::fs::set_permissions(&objects, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        lock(0o555);
        let result = repo.discard(
            &Discard::Files {
                tracked: vec!["file1.txt".into()],
                untracked: vec![],
            },
            &OpContext::default(),
        );
        lock(0o755);
        assert!(result.is_err(), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
            "changed\n"
        );
    }
}
