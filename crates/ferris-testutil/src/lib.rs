//! Test-only helpers. Never a dependency of production crates (use it under
//! `[dev-dependencies]` only).
//!
//! Fixture repos are built from shell scripts in `tests/fixtures/` so they are
//! reviewable text, deterministic (fixed authors and dates), and never committed
//! as binary blobs.

use std::path::{Path, PathBuf};
use std::process::Command;

pub use tempfile::TempDir;

/// Root of the workspace (where `tests/fixtures/` lives).
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// A fixture repo living in a temp dir that is deleted on drop.
#[derive(Debug)]
pub struct Fixture {
    dir: TempDir,
}

impl Fixture {
    /// Path of the repository's working tree.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    fn command(&self, args: &[&str]) -> Command {
        let home = self.path().join(".fixture-home");
        let mut cmd = Command::new("git");
        cmd.args(args)
            .current_dir(self.path())
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
            .env("LC_ALL", "C");
        cmd
    }

    /// Run `git` that may fail (a merge that stops on conflicts, say);
    /// whether it succeeded.
    #[allow(clippy::expect_used)]
    pub fn git_try(&self, args: &[&str]) -> bool {
        self.command(args)
            .output()
            .expect("failed to spawn git")
            .status
            .success()
    }

    /// Run `git` in the fixture with the same isolated config the script used,
    /// returning trimmed stdout. Panics on failure: this is test code.
    #[allow(clippy::expect_used)]
    pub fn git(&self, args: &[&str]) -> String {
        let out = self.command(args).output().expect("failed to spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }
}

/// Build the fixture named `name` (`tests/fixtures/<name>.sh`) in a fresh temp dir.
/// Panics if the script is missing or fails: this is test code.
#[allow(clippy::expect_used)]
pub fn fixture(name: &str) -> Fixture {
    let script = workspace_root()
        .join("tests/fixtures")
        .join(format!("{name}.sh"));
    assert!(script.exists(), "no fixture script at {}", script.display());
    let dir = tempfile::Builder::new()
        .prefix(&format!("ferris-fixture-{name}-"))
        .tempdir()
        .expect("failed to create temp dir");
    let out = Command::new("bash")
        .arg(&script)
        .arg(dir.path())
        .output()
        .expect("failed to run fixture script");
    assert!(
        out.status.success(),
        "fixture {name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Fixture { dir }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_fixture_has_five_commits() {
        let fx = fixture("linear");
        let log = fx.git(&["log", "--format=%s"]);
        assert_eq!(log.lines().count(), 5);
        assert_eq!(log.lines().next(), Some("Commit 5"));
    }

    #[test]
    fn fixtures_are_deterministic() {
        let a = fixture("linear").git(&["rev-parse", "HEAD"]);
        let b = fixture("linear").git(&["rev-parse", "HEAD"]);
        assert_eq!(a, b);
    }
}
