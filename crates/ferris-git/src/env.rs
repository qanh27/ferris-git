use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ferris_core::{GitError, Result};

/// The git binary and search path every CLI call uses.
///
/// Apps launched from Finder get a minimal `PATH` (`/usr/bin:/bin:...`), so a
/// Homebrew or MacPorts git would be missed. We search the user's `PATH` first,
/// then the usual install locations, and hand the same `PATH` to git so its
/// helpers (ssh, credential helpers, hooks) are found too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitEnv {
    pub git: PathBuf,
    pub path: OsString,
    /// Where git and ssh send credential prompts; `None` makes them fail
    /// at once instead of waiting on a terminal nobody sees.
    pub askpass: Option<crate::askpass::Askpass>,
}

const EXTRA_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/usr/bin",
];

impl GitEnv {
    /// Find git using the current process's `PATH`.
    pub fn detect() -> Result<Self> {
        Self::detect_in(std::env::var_os("PATH").unwrap_or_default())
    }

    /// Use `git` when it is set and runnable; otherwise find git as
    /// [`detect`](Self::detect) does. The chosen git's folder goes first on
    /// the search path, so its helpers are found before others.
    pub fn detect_with(git: Option<&Path>) -> Result<Self> {
        let mut env = Self::detect()?;
        if let Some(git) = git.filter(|g| is_executable(g)) {
            env.git = git.to_path_buf();
            if let Some(dir) = git.parent() {
                let mut dirs = vec![dir.to_path_buf()];
                dirs.extend(std::env::split_paths(&env.path).filter(|d| d != dir));
                env.path = std::env::join_paths(dirs).map_err(|_| GitError::GitNotFound)?;
            }
        }
        Ok(env)
    }

    /// Whether `path` is a git that runs (`git --version` says "git version").
    pub fn is_git(path: &Path) -> bool {
        if !is_executable(path) {
            return false;
        }
        let env = Self {
            git: path.to_path_buf(),
            path: std::env::var_os("PATH").unwrap_or_default(),
            askpass: None,
        };
        crate::cli::GitCommand::new(env, Path::new("/"))
            .run(["--version"])
            .is_ok_and(|o| o.success() && o.stdout.starts_with(b"git version"))
    }

    /// Find git on `path`, extended with the standard install locations.
    pub fn detect_in(path: OsString) -> Result<Self> {
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        for extra in EXTRA_DIRS {
            let extra = PathBuf::from(extra);
            if !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
        Self::find(dirs)
    }

    fn find(dirs: Vec<PathBuf>) -> Result<Self> {
        let git = dirs
            .iter()
            .map(|d| d.join("git"))
            .find(|p| is_executable(p))
            .ok_or(GitError::GitNotFound)?;
        let path = std::env::join_paths(&dirs).map_err(|_| GitError::GitNotFound)?;
        Ok(Self {
            git,
            path,
            askpass: None,
        })
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_git_is_used_and_a_bad_one_ignored() {
        let found = GitEnv::detect().unwrap();
        let chosen = GitEnv::detect_with(Some(&found.git)).unwrap();
        assert_eq!(chosen.git, found.git);
        let dir = found.git.parent().unwrap();
        assert_eq!(
            std::env::split_paths(&chosen.path).next().as_deref(),
            Some(dir)
        );
        let bad = GitEnv::detect_with(Some(Path::new("/nowhere/git"))).unwrap();
        assert_eq!(bad.git, found.git);
        assert!(GitEnv::is_git(&found.git));
        assert!(!GitEnv::is_git(Path::new("/bin/ls")));
        assert!(!GitEnv::is_git(Path::new("/nowhere/git")));
    }

    #[test]
    fn finds_git_on_a_finder_style_path() {
        // A Finder-launched app sees roughly this PATH.
        let env = GitEnv::detect_in("/usr/bin:/bin:/usr/sbin:/sbin".into()).unwrap();
        assert!(env.git.ends_with("git"));
        let dirs: Vec<PathBuf> = std::env::split_paths(&env.path).collect();
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert_eq!(dirs[0], PathBuf::from("/usr/bin"), "user PATH order wins");
    }

    #[test]
    fn missing_git_is_reported() {
        let err = GitEnv::find(vec![PathBuf::from("/definitely/not/here")]).unwrap_err();
        assert!(matches!(err, GitError::GitNotFound));
    }
}
