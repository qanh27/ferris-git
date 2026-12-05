use std::path::{Path, PathBuf};

use ferris_core::{GitError, Oid, Result};

use crate::GitEnv;
use crate::cli::GitCommand;

/// One open repository. Cheap to share across threads (`Send + Sync`); each
/// call makes its own thread-local gix handle.
pub struct Repository {
    pub(crate) gix: gix::ThreadSafeRepository,
    /// Runs git in the working tree (the git dir for a bare repository).
    pub(crate) cli: GitCommand,
    workdir: Option<PathBuf>,
    git_dir: PathBuf,
}

impl std::fmt::Debug for Repository {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repository")
            .field("git_dir", &self.git_dir)
            .finish()
    }
}

impl Repository {
    /// Open the repository at `path` (its working tree or its `.git`
    /// directory). Bare repositories are rejected: every screen but History
    /// needs a working tree.
    pub fn open(path: &Path, env: &GitEnv) -> Result<Self> {
        let repo = Self::open_any(path, env)?;
        if repo.is_bare() {
            return Err(GitError::BareRepository(path.to_path_buf()));
        }
        Ok(repo)
    }

    /// Open any repository, bare ones included, for reading only. Used by the
    /// history benchmarks, which run on bare mirrors of large projects.
    pub fn open_any(path: &Path, env: &GitEnv) -> Result<Self> {
        if !path.exists() {
            return Err(GitError::PathNotFound(path.to_path_buf()));
        }
        let repo = gix::open(path).map_err(|e| {
            // Something that looks like a repository but can't be read
            // (SHA-256, a broken config): say why, not that it isn't one.
            if path.join(".git").exists() || path.join("HEAD").is_file() {
                other(&format!("open {}", path.display()), e)
            } else {
                GitError::NotARepository(path.to_path_buf())
            }
        })?;
        // Refs in a reftable can't be read yet: branches and history would
        // come up empty without a word.
        let storage = repo
            .config_snapshot()
            .string("extensions.refStorage")
            .map(|s| s.to_string());
        if storage.is_some_and(|s| s.eq_ignore_ascii_case("reftable")) {
            return Err(other(
                &format!("open {}", path.display()),
                "this repository keeps its refs in a reftable, which ferris-git can't read yet",
            ));
        }
        let workdir = repo.workdir().map(Path::to_path_buf);
        let git_dir = repo.git_dir().to_path_buf();
        Ok(Self {
            gix: repo.into_sync(),
            cli: GitCommand::new(
                env.clone(),
                workdir.clone().unwrap_or_else(|| git_dir.clone()),
            ),
            workdir,
            git_dir,
        })
    }

    /// Every git command run for this repository, oldest first (bounded).
    pub fn command_log(&self) -> Vec<crate::CommandLogEntry> {
        self.cli.log().entries()
    }

    /// Where a non-git command run for this repository is recorded.
    pub fn command_log_sink(&self) -> &crate::CommandLog {
        self.cli.log()
    }

    /// The working tree, or `None` for a bare repository.
    pub fn workdir(&self) -> Option<&Path> {
        self.workdir.as_deref()
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// The git directory shared by every worktree: where branches, tags and
    /// remote refs live. The same as [`Self::git_dir`] outside a linked
    /// worktree.
    pub fn common_dir(&self) -> PathBuf {
        self.local().common_dir().to_path_buf()
    }

    /// The repository's config file (shared by its worktrees).
    pub fn config_path(&self) -> PathBuf {
        self.local().common_dir().join("config")
    }

    pub fn is_bare(&self) -> bool {
        self.workdir.is_none()
    }

    /// A thread-local gix handle with a small object cache. Measured on git's
    /// own history (83k commits): 4 MiB walks it as fast as 64 MiB did (and
    /// diffs commits as fast) but peaks at 41 MB instead of 116 MB; with no
    /// cache the walk takes nearly twice as long. Each handle has its own
    /// cache, so a big one is paid again by every thread working at once.
    pub(crate) fn local(&self) -> gix::Repository {
        let mut repo = self.gix.to_thread_local();
        repo.object_cache_size_if_unset(4 * 1024 * 1024);
        repo
    }
}

/// A commit by id; a missing one is `NotFound` naming it.
pub(crate) fn find_commit(repo: &gix::Repository, id: Oid) -> Result<gix::Commit<'_>> {
    repo.find_commit(id).map_err(|_| GitError::NotFound {
        what: format!("commit {id}"),
    })
}

/// The parents git uses for `commit`: none at a shallow clone's boundary,
/// whose recorded parents were never fetched.
pub(crate) fn parent_ids(repo: &gix::Repository, commit: &gix::Commit<'_>) -> Vec<Oid> {
    let boundary = repo
        .shallow_commits()
        .ok()
        .flatten()
        .is_some_and(|b| b.iter().any(|c| *c == commit.id));
    if boundary {
        return Vec::new();
    }
    commit.parent_ids().map(|p| p.detach()).collect()
}

/// Map any gix error into our error type, keeping its message.
pub(crate) fn other(context: &str, err: impl std::fmt::Display) -> GitError {
    GitError::Other {
        command: context.to_owned(),
        stderr: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> GitEnv {
        GitEnv::detect().unwrap()
    }

    #[test]
    fn bare_repository_is_rejected_with_a_clear_error() {
        let fx = ferris_testutil::fixture("linear");
        let bare = ferris_testutil::TempDir::new().unwrap();
        let bare_path = bare.path().join("linear.git");
        fx.git(&["clone", "-q", "--bare", ".", bare_path.to_str().unwrap()]);
        let err = Repository::open(&bare_path, &env()).unwrap_err();
        assert!(matches!(err, GitError::BareRepository(_)));
        assert!(err.to_string().contains("working tree"));
        assert!(Repository::open_any(&bare_path, &env()).unwrap().is_bare());
    }

    #[test]
    fn opens_a_fixture() {
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &env()).unwrap();
        let workdir = repo.workdir().unwrap().canonicalize().unwrap();
        assert_eq!(workdir, fx.path().canonicalize().unwrap());
        assert!(!repo.is_bare());
    }

    #[test]
    fn missing_path_is_reported() {
        let err = Repository::open(Path::new("/definitely/not/here"), &env()).unwrap_err();
        assert!(matches!(err, GitError::PathNotFound(_)));
    }

    #[test]
    fn repositories_we_cant_read_say_why() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let reftable = dir.path().join("reftable");
        let sha256 = dir.path().join("sha256");
        for (path, flag) in [
            (&reftable, "--ref-format=reftable"),
            (&sha256, "--object-format=sha256"),
        ] {
            let ok = std::process::Command::new("git")
                .args(["init", "-q", flag])
                .arg(path)
                .status()
                .unwrap()
                .success();
            if !ok {
                continue; // an older git without the format
            }
            let err = Repository::open(path, &GitEnv::detect().unwrap()).unwrap_err();
            assert!(!matches!(err, GitError::NotARepository(_)), "{flag}: {err}");
        }
        let err = Repository::open(&reftable, &GitEnv::detect().unwrap()).unwrap_err();
        assert!(err.to_string().contains("reftable"), "{err}");
    }

    #[test]
    fn plain_folder_is_not_a_repository() {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let err = Repository::open(dir.path(), &env()).unwrap_err();
        assert!(matches!(err, GitError::NotARepository(_)));
    }
}
