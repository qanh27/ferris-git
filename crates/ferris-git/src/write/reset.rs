//! Resetting the current branch, with what a hard reset would lose saved
//! first and the old HEAD returned so the reset can be undone.

use std::path::PathBuf;

use ferris_core::{Backup, FileState, GitError, Head, Oid, Result};

use super::op::{GitOp, OpContext, ResetMode};
use crate::repository::Repository;

/// What a reset needs to be undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetRecord {
    /// Where HEAD was: reset back to it to undo.
    pub from: Oid,
    pub to: Oid,
    pub mode: ResetMode,
    /// The branch that was reset; `None` on a detached HEAD.
    pub branch: Option<String>,
    /// Changed files a hard reset overwrote, saved first.
    pub backups: Vec<Backup>,
}

impl Repository {
    /// Reset the current branch to `target`. For a hard reset, every file
    /// with staged or unstaged changes is backed up first, and so is every
    /// untracked file `target` tracks (git overwrites those without
    /// asking); if that fails, nothing is reset. Other untracked files are
    /// left alone, as git does.
    pub fn reset_to(&self, target: Oid, mode: ResetMode, ctx: &OpContext) -> Result<ResetRecord> {
        let (from, branch) = match self.head()? {
            Head::Branch { target, name } => (target, Some(name)),
            Head::Detached { target } => (target, None),
            Head::Unborn { .. } => {
                return Err(GitError::NotFound {
                    what: "a commit to reset from".to_owned(),
                });
            }
        };
        let op = GitOp::Reset { target, mode };
        let backups = if mode == ResetMode::Hard {
            let status = self.status()?;
            let mut changed: Vec<PathBuf> = status
                .iter()
                .filter(|e| {
                    e.worktree != FileState::Untracked
                        && (e.index != FileState::Unmodified || e.worktree != FileState::Unmodified)
                })
                .map(|e| e.path.clone())
                .collect();
            let untracked: Vec<&PathBuf> = status
                .iter()
                .filter(|e| e.worktree == FileState::Untracked)
                .map(|e| &e.path)
                .collect();
            if !untracked.is_empty() {
                let tracked = self.tree_paths(target)?;
                changed.extend(
                    untracked
                        .into_iter()
                        .filter(|p| tracked.contains(p.as_path()))
                        .cloned(),
                );
            }
            changed.sort();
            changed.dedup();
            self.back_up(&changed, &op.description(), ctx)?
        } else {
            Vec::new()
        };
        self.run_op(&op, ctx)?;
        Ok(ResetRecord {
            from,
            to: target,
            mode,
            branch,
            backups,
        })
    }
}

impl Repository {
    /// Undo `record`: reset back to where the branch was. Refused when HEAD
    /// has moved since (another branch checked out, a commit made), as it
    /// would move the wrong branch or drop the new commits.
    pub fn undo_reset_to(&self, record: &ResetRecord, ctx: &OpContext) -> Result<ResetRecord> {
        let (now, branch) = match self.head()? {
            Head::Branch { target, name } => (Some(target), Some(name)),
            Head::Detached { target } => (Some(target), None),
            Head::Unborn { .. } => (None, None),
        };
        if now != Some(record.to) || branch != record.branch {
            return Err(GitError::Other {
                command: GitOp::Reset {
                    target: record.from,
                    mode: record.mode,
                }
                .command_line(),
                stderr: "HEAD has moved since the reset, so undoing it now would move the wrong commits. Reset from the History instead.".to_owned(),
            });
        }
        self.reset_to(record.from, record.mode, ctx)
    }

    /// Every file path in `commit`'s tree.
    fn tree_paths(&self, commit: Oid) -> Result<std::collections::HashSet<PathBuf>> {
        let out = self
            .cli
            .run(["ls-tree", "-r", "-z", "--name-only", &commit.to_string()])?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        Ok(out
            .stdout_str()
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use ferris_core::Oid;

    use super::super::op::{OpContext, ResetMode};
    use crate::{GitEnv, Repository};

    fn oid(fx: &ferris_testutil::Fixture, rev: &str) -> Oid {
        Oid::from_hex(fx.git(&["rev-parse", rev]).as_bytes()).unwrap()
    }

    #[test]
    fn soft_and_mixed_keep_the_changes() {
        let ctx = OpContext::default();
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        repo.reset_to(oid(&fx, "HEAD~2"), ResetMode::Soft, &ctx)
            .unwrap();
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Commit 3");
        assert_eq!(
            fx.git(&["diff", "--cached", "--name-only"]),
            "file4.txt\nfile5.txt"
        );

        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let record = repo
            .reset_to(oid(&fx, "HEAD~1"), ResetMode::Mixed, &ctx)
            .unwrap();
        assert!(record.backups.is_empty());
        assert_eq!(fx.git(&["diff", "--cached", "--name-only"]), "");
        assert_eq!(fx.git(&["status", "--porcelain"]), "?? file5.txt");
    }

    #[test]
    fn undo_is_refused_once_head_has_moved() {
        let ctx = OpContext::default();
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let record = repo
            .reset_to(oid(&fx, "HEAD~1"), ResetMode::Mixed, &ctx)
            .unwrap();
        assert!(record.branch.is_some());
        // A commit made elsewhere after the reset.
        fx.git(&["commit", "-q", "--allow-empty", "-m", "Later"]);
        let head = oid(&fx, "HEAD");
        assert!(repo.undo_reset_to(&record, &ctx).is_err());
        assert_eq!(oid(&fx, "HEAD"), head, "nothing moved");
        // Back where the reset left it, undo works.
        fx.git(&["reset", "-q", "--hard", "HEAD~1"]);
        repo.undo_reset_to(&record, &ctx).unwrap();
        assert_eq!(oid(&fx, "HEAD"), record.from);
    }

    /// git overwrites an untracked file the target tracks without asking:
    /// a file just untracked with Stop Tracking, then edited.
    #[test]
    fn a_hard_reset_backs_up_untracked_files_it_would_overwrite() {
        let ctx = OpContext::default();
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        fx.git(&["rm", "-q", "--cached", "file1.txt"]);
        std::fs::write(fx.path().join("file1.txt"), "my edit\n").unwrap();
        std::fs::write(fx.path().join("other.txt"), "keep\n").unwrap();

        let record = repo
            .reset_to(oid(&fx, "HEAD"), ResetMode::Hard, &ctx)
            .unwrap();
        let saved: Vec<_> = record.backups.iter().map(|b| b.path.clone()).collect();
        assert_eq!(saved, [std::path::PathBuf::from("file1.txt")]);
        assert_ne!(
            std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
            "my edit\n",
            "git overwrote it"
        );
        repo.restore(&record.backups[0], &ctx).unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
            "my edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(fx.path().join("other.txt")).unwrap(),
            "keep\n"
        );
    }

    #[test]
    fn a_hard_reset_can_be_undone_from_its_record() {
        let ctx = OpContext::default();
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let head = oid(&fx, "HEAD");
        // Unsaved work: an edit, a staged new file, and an untracked file.
        std::fs::write(fx.path().join("file1.txt"), "edited\n").unwrap();
        std::fs::write(fx.path().join("staged.txt"), "staged\n").unwrap();
        fx.git(&["add", "staged.txt"]);
        std::fs::write(fx.path().join("untracked.txt"), "mine\n").unwrap();

        let record = repo
            .reset_to(oid(&fx, "HEAD~3"), ResetMode::Hard, &ctx)
            .unwrap();
        assert_eq!(record.from, head);
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Commit 2");
        assert_eq!(fx.git(&["status", "--porcelain"]), "?? untracked.txt");
        let mut saved: Vec<_> = record
            .backups
            .iter()
            .map(|b| b.path.to_string_lossy().into_owned())
            .collect();
        saved.sort();
        assert_eq!(saved, ["file1.txt", "staged.txt"]);
        assert!(
            record.backups[0]
                .reason
                .starts_with("Reset the current branch to ")
        );

        // Recovery: reset back to the recorded HEAD, then restore the backups.
        repo.reset_to(record.from, ResetMode::Hard, &ctx).unwrap();
        assert_eq!(oid(&fx, "HEAD"), head);
        for backup in &record.backups {
            repo.restore(backup, &ctx).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
            "edited\n"
        );
        assert_eq!(
            std::fs::read_to_string(fx.path().join("staged.txt")).unwrap(),
            "staged\n"
        );
        assert_eq!(
            std::fs::read_to_string(fx.path().join("untracked.txt")).unwrap(),
            "mine\n"
        );
    }
}
