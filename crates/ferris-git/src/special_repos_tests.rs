//! Repositories with submodules and with LFS files: no UI of their own yet,
//! but status, commit and pull must work in them as in any other repository.
//! Status is checked both ways it can be read (gix, and `git status` as the
//! fallback), which must agree with each other.

use std::path::{Path, PathBuf};
use std::process::Command;

use ferris_core::FileState::{Modified, Unmodified, Untracked};
use ferris_core::{FileState, StatusEntry};
use ferris_testutil::{Fixture, TempDir, fixture};

use crate::{CommitOptions, GitEnv, GitOp, OpContext, PullMode, Repository};

fn open(path: &Path) -> Repository {
    Repository::open(path, &GitEnv::detect().unwrap()).unwrap()
}

/// `git` in `dir` with the fixture's isolated config (`home`), trimmed stdout.
fn git(dir: &Path, home: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn home(fx: &Fixture) -> PathBuf {
    fx.path().join(".fixture-home")
}

/// Status as `(path, index, worktree)`, after checking gix and `git status`
/// agree.
fn status(repo: &Repository) -> Vec<(String, FileState, FileState)> {
    let gix = repo.status_gix().expect("gix reads the status");
    let cli = repo.status_cli().unwrap();
    assert_eq!(gix, cli, "gix and git status agree");
    let brief = |e: &StatusEntry| (e.path.to_string_lossy().into_owned(), e.index, e.worktree);
    repo.status().unwrap().iter().map(brief).collect()
}

fn commit(repo: &Repository, paths: &[&str], message: &str) {
    let ctx = OpContext::default();
    repo.run_op(
        &GitOp::Stage {
            paths: paths.iter().map(PathBuf::from).collect(),
        },
        &ctx,
    )
    .unwrap();
    repo.run_op(
        &GitOp::Commit(CommitOptions {
            message: format!("{message}\n"),
            ..Default::default()
        }),
        &ctx,
    )
    .unwrap();
}

/// Publish the fixture to a bare repository as its `origin` (tracking
/// `main`), and give back a second clone to make upstream commits in.
fn with_origin(fx: &Fixture, clone_args: &[&str]) -> (TempDir, PathBuf) {
    let home = home(fx);
    let dir = TempDir::new().unwrap();
    let bare = dir.path().join("origin.git");
    let other = dir.path().join("other");
    let (bare_s, other_s) = (bare.to_str().unwrap(), other.to_str().unwrap());
    git(fx.path(), &home, &["clone", "-q", "--bare", ".", bare_s]);
    git(fx.path(), &home, &["remote", "add", "origin", bare_s]);
    git(fx.path(), &home, &["fetch", "-q", "origin"]);
    git(fx.path(), &home, &["branch", "-q", "-u", "origin/main"]);
    let mut args = clone_args.to_vec();
    args.extend(["clone", "-q", bare_s, other_s]);
    git(dir.path(), &home, &args);
    (dir, other)
}

fn pull(repo: &Repository) {
    repo.run_op(
        &GitOp::Pull {
            mode: PullMode::Merge,
        },
        &OpContext::default(),
    )
    .unwrap();
}

#[test]
fn submodule_repo_status_and_commit() {
    let fx = fixture("submodule");
    let repo = open(fx.path());
    assert_eq!(status(&repo), [], "clean with the submodule checked out");

    // Work inside the submodule shows as the submodule being modified.
    std::fs::write(fx.path().join("vendor/lib/lib.txt"), "edited\n").unwrap();
    std::fs::write(fx.path().join("app.txt"), "app 3\n").unwrap();
    assert_eq!(
        status(&repo),
        [
            ("app.txt".into(), Unmodified, Modified),
            ("vendor/lib".into(), Unmodified, Modified),
        ]
    );
    commit(&repo, &["app.txt"], "More app work");
    assert_eq!(
        git(fx.path(), &home(&fx), &["log", "-1", "--format=%s"]),
        "More app work"
    );

    // Moving the submodule to another commit and committing that records it.
    let sub = fx.path().join("vendor/lib");
    git(&sub, &home(&fx), &["checkout", "-q", "lib.txt"]);
    git(&sub, &home(&fx), &["checkout", "-q", "main"]);
    let v2 = git(&sub, &home(&fx), &["rev-parse", "HEAD"]);
    assert_eq!(status(&repo), [("vendor/lib".into(), Unmodified, Modified)]);
    commit(&repo, &["vendor/lib"], "Move lib to v2");
    let recorded = git(fx.path(), &home(&fx), &["ls-tree", "HEAD", "vendor/lib"]);
    assert!(
        recorded.starts_with(&format!("160000 commit {v2}")),
        "{recorded}"
    );
    assert_eq!(status(&repo), []);
}

/// Only untracked files in a submodule: status names it (as git status
/// does), but the unstaged diff leaves it out, as git diff does. Edited
/// tracked content shows in both.
#[test]
fn a_submodule_with_only_untracked_files_has_no_diff() {
    let fx = fixture("submodule");
    let repo = open(fx.path());
    let unstaged = |repo: &Repository| -> Vec<String> {
        repo.diff(
            &ferris_core::DiffSpec::Unstaged { path: None },
            &Default::default(),
        )
        .unwrap()
        .iter()
        .filter_map(|f| f.path().map(|p| p.display().to_string()))
        .collect()
    };
    std::fs::write(fx.path().join("vendor/lib/new.txt"), "new\n").unwrap();
    assert_eq!(git(fx.path(), &home(&fx), &["diff", "--name-only"]), "");
    assert_eq!(unstaged(&repo), Vec::<String>::new());
    std::fs::write(fx.path().join("vendor/lib/lib.txt"), "edited\n").unwrap();
    assert_eq!(
        git(fx.path(), &home(&fx), &["diff", "--name-only"]),
        "vendor/lib"
    );
    assert_eq!(unstaged(&repo), ["vendor/lib"]);
}

#[test]
fn submodule_repo_pulls() {
    let fx = fixture("submodule");
    let home = home(&fx);
    let (_dir, other) = with_origin(&fx, &[]);
    // Upstream edits a file and moves the submodule to v2, without checking
    // the submodule out (a gitlink change only).
    std::fs::write(other.join("app.txt"), "from upstream\n").unwrap();
    let v2 = git(&home.join("lib.git"), &home, &["rev-parse", "main"]);
    git(
        &other,
        &home,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{v2},vendor/lib"),
        ],
    );
    git(
        &other,
        &home,
        &["commit", "-q", "-am", "Upstream: app and lib v2"],
    );
    git(&other, &home, &["push", "-q", "origin", "main"]);

    // Fetching an upstream gitlink change fetches the submodule too ("on
    // demand"); git only allows file:// submodule remotes when told to.
    git(
        fx.path(),
        &home,
        &["config", "protocol.file.allow", "always"],
    );
    let repo = open(fx.path());
    pull(&repo);
    assert_eq!(
        git(fx.path(), &home, &["log", "-1", "--format=%s"]),
        "Upstream: app and lib v2"
    );
    assert_eq!(
        std::fs::read_to_string(fx.path().join("app.txt")).unwrap(),
        "from upstream\n"
    );
    // As after `git pull` on the command line: the submodule stays where it
    // was until it's updated, so it reads as modified.
    assert_eq!(status(&repo), [("vendor/lib".into(), Unmodified, Modified)]);
}

const POINTER: &str = "version https://git-lfs.github.com/spec/v1\n";

#[test]
fn lfs_files_go_through_the_filter() {
    let fx = fixture("lfs");
    let home = home(&fx);
    let repo = open(fx.path());
    assert_eq!(
        status(&repo),
        [],
        "content in the work tree, pointer committed"
    );

    std::fs::write(fx.path().join("big.bin"), b"PNG\0big binary v2\n").unwrap();
    std::fs::write(fx.path().join("new.bin"), b"PNG\0new\n").unwrap();
    assert_eq!(
        status(&repo),
        [
            ("big.bin".into(), Unmodified, Modified),
            ("new.bin".into(), Untracked, Untracked),
        ]
    );
    commit(&repo, &["big.bin", "new.bin"], "Update the binaries");
    for path in ["big.bin", "new.bin"] {
        let blob = git(
            fx.path(),
            &home,
            &["cat-file", "-p", &format!("HEAD:{path}")],
        );
        assert!(
            blob.starts_with(POINTER),
            "{path} committed as a pointer: {blob}"
        );
    }
    assert_eq!(status(&repo), []);
}

#[test]
fn lfs_repo_pulls_content() {
    let fx = fixture("lfs");
    let home = home(&fx);
    let filter = home.join("lfs-filter");
    let clean = format!("filter.lfs-standin.clean=\"{}\" clean", filter.display());
    let smudge = format!("filter.lfs-standin.smudge=\"{}\" smudge", filter.display());
    let (_dir, other) = with_origin(&fx, &["-c", &clean, "-c", &smudge]);
    for (key, cmd) in [("clean", "clean"), ("smudge", "smudge")] {
        let value = format!("\"{}\" {cmd}", filter.display());
        git(
            &other,
            &home,
            &["config", &format!("filter.lfs-standin.{key}"), &value],
        );
    }
    assert_eq!(
        std::fs::read(other.join("big.bin")).unwrap(),
        b"PNG\0big binary v1\n",
        "the clone has the content"
    );
    std::fs::write(other.join("big.bin"), b"PNG\0from upstream\n").unwrap();
    git(&other, &home, &["commit", "-q", "-am", "Upstream binary"]);
    git(&other, &home, &["push", "-q", "origin", "main"]);

    let repo = open(fx.path());
    pull(&repo);
    assert_eq!(
        std::fs::read(fx.path().join("big.bin")).unwrap(),
        b"PNG\0from upstream\n",
        "pulled through the smudge filter"
    );
    assert_eq!(status(&repo), []);
}

#[test]
fn an_lfs_repo_without_git_lfs_shows_pointer_files() {
    // A clone made where git-lfs isn't installed: no filter is configured, so
    // the work tree has the pointer files themselves, and they're ordinary
    // files to status and commit.
    let fx = fixture("lfs");
    let home = home(&fx);
    let dir = TempDir::new().unwrap();
    let plain = dir.path().join("plain");
    git(
        dir.path(),
        &home,
        &[
            "clone",
            "-q",
            fx.path().to_str().unwrap(),
            plain.to_str().unwrap(),
        ],
    );
    let content = std::fs::read_to_string(plain.join("big.bin")).unwrap();
    assert!(content.starts_with(POINTER), "{content}");
    let repo = open(&plain);
    assert_eq!(status(&repo), []);
    std::fs::write(plain.join("notes.txt"), "more notes\n").unwrap();
    commit(&repo, &["notes.txt"], "Notes without git-lfs");
    assert_eq!(status(&repo), []);
    assert_eq!(
        git(&plain, &home, &["log", "-1", "--format=%s"]),
        "Notes without git-lfs"
    );
}

/// With `log.showSignature` on, `git log` prints signature text before each
/// signed commit's record; the log readers must not see it.
#[test]
fn signed_commits_read_cleanly_with_log_show_signature_on() {
    let fx = fixture("linear");
    let keys = TempDir::new().unwrap();
    let key = keys.path().join("key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(made.success());
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    let allowed = keys.path().join("allowed");
    std::fs::write(&allowed, format!("* {public}")).unwrap();
    let base = fx.git(&["rev-parse", "HEAD"]);
    fx.git(&["config", "gpg.format", "ssh"]);
    fx.git(&[
        "config",
        "user.signingkey",
        key.with_extension("pub").to_str().unwrap(),
    ]);
    fx.git(&[
        "config",
        "gpg.ssh.allowedSignersFile",
        allowed.to_str().unwrap(),
    ]);
    for n in 1..=2 {
        std::fs::write(fx.path().join("signed.txt"), format!("{n}\n")).unwrap();
        fx.git(&["add", "signed.txt"]);
        fx.git(&["commit", "-q", "-S", "-m", &format!("Signed {n}")]);
    }
    fx.git(&["config", "log.showSignature", "true"]);
    assert!(fx.git(&["log", "-1"]).contains("Good"), "signatures show");

    let repo = open(fx.path());
    let history = repo.file_log(Path::new("signed.txt")).unwrap();
    assert_eq!(history.len(), 2);
    let found = repo
        .search(ferris_core::SearchMode::Message, "Signed", true)
        .unwrap();
    assert_eq!(found.len(), 2);
    let base = ferris_core::Oid::from_hex(base.as_bytes()).unwrap();
    let plan = repo.rebase_plan(base).unwrap();
    let messages: Vec<&str> = plan.iter().map(|c| c.message.trim()).collect();
    assert_eq!(messages, ["Signed 1", "Signed 2"]);
}

#[test]
fn a_shallow_clone_reads_up_to_its_boundary() {
    let fx = fixture("linear");
    let dir = TempDir::new().unwrap();
    let clone = dir.path().join("shallow");
    let out = Command::new("git")
        .args(["clone", "-q", "--depth", "2"])
        .arg(format!("file://{}", fx.path().display()))
        .arg(&clone)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let repo = open(&clone);
    for first_parent_only in [false, true] {
        let opts = crate::LogOptions {
            first_parent_only,
            ..Default::default()
        };
        let mut seen = Vec::new();
        repo.walk_log(&opts, |c| {
            seen.push(c);
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(seen.len(), 2, "first_parent_only {first_parent_only}");
        assert!(seen[1].parents.is_empty(), "no line to a missing parent");
        let mut graph = Vec::new();
        repo.walk_graph(&opts, |id, parents| {
            graph.push((id, parents.to_vec()));
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
        let want: Vec<_> = seen.iter().map(|c| (c.id, c.parents.to_vec())).collect();
        assert_eq!(graph, want, "walk_graph stops at the boundary too");
    }
    // The boundary commit shows as git shows it: everything added.
    let boundary = ferris_core::Oid::from_hex(
        Command::new("git")
            .current_dir(&clone)
            .args(["rev-parse", "HEAD~1"])
            .output()
            .unwrap()
            .stdout
            .trim_ascii(),
    )
    .unwrap();
    let files = repo
        .diff(
            &ferris_core::DiffSpec::Commit(boundary),
            &ferris_core::DiffOptions::default(),
        )
        .unwrap();
    assert!(!files.is_empty());
    assert!(
        files
            .iter()
            .all(|f| f.status == ferris_core::ChangeKind::Added)
    );
    repo.commit(boundary).unwrap();
}
