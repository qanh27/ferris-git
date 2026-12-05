//! Partial (blobless) clones: file contents arrive on demand. gix can't
//! fetch them, so reads that need a missing blob fall back to git, which
//! fetches it from the promisor remote.

#![allow(clippy::unwrap_used)]

use ferris_core::{DiffOptions, DiffSpec, Oid};
use ferris_git::{GitEnv, Repository};

/// A blobless clone of the `linear` fixture whose last commit edits a file,
/// moves one, and moves and edits another (a rename found by content), and the fixture it was cloned from (kept alive: it is
/// the promisor remote).
fn blobless() -> (ferris_testutil::Fixture, ferris_testutil::TempDir, Oid) {
    filtered("blob:none")
}

/// The same, cloned with `--filter=<filter>`.
fn filtered(filter: &str) -> (ferris_testutil::Fixture, ferris_testutil::TempDir, Oid) {
    let fx = ferris_testutil::fixture("linear");
    let long: String = (1..=20).map(|i| format!("line {i}\n")).collect();
    std::fs::write(fx.path().join("long.txt"), &long).unwrap();
    fx.git(&["add", "long.txt"]);
    fx.git(&["commit", "-qm", "long"]);
    fx.git(&["mv", "long.txt", "longer.txt"]);
    std::fs::write(fx.path().join("longer.txt"), format!("{long}line 21\n")).unwrap();
    std::fs::write(fx.path().join("file1.txt"), "content 1\nmore\n").unwrap();
    fx.git(&["mv", "file2.txt", "moved.txt"]);
    fx.git(&["commit", "-qam", "edit and move"]);
    fx.git(&["config", "uploadpack.allowFilter", "true"]);
    let dir = ferris_testutil::TempDir::new().unwrap();
    let clone = dir.path().join("clone");
    let source = format!("file://{}", fx.path().display());
    fx.git(&[
        "clone",
        "-q",
        "--no-checkout",
        &format!("--filter={filter}"),
        &source,
        clone.to_str().unwrap(),
    ]);
    let head = fx.git(&["rev-parse", "HEAD"]);
    (fx, dir, Oid::from_hex(head.as_bytes()).unwrap())
}

#[test]
fn commit_details_and_diffs_of_a_blobless_clone() {
    let (_fx, dir, head) = blobless();
    let clone = dir.path().join("clone");
    let repo = Repository::open(&clone, &GitEnv::detect().unwrap()).unwrap();

    let detail = repo.commit(head).unwrap();
    let shown: Vec<_> = detail
        .changes
        .iter()
        .map(|c| format!("{:?} {}", c.status, c.path.display()))
        .collect();
    assert_eq!(
        shown,
        [
            "Modified file1.txt",
            "Renamed { from: \"long.txt\" } longer.txt",
            "Renamed { from: \"file2.txt\" } moved.txt",
        ]
    );

    let diffs = repo
        .diff(&DiffSpec::Commit(head), &DiffOptions::default())
        .unwrap();
    let file1 = diffs
        .iter()
        .find(|d| d.path().is_some_and(|p| p.ends_with("file1.txt")))
        .unwrap();
    assert_eq!(file1.additions(), 1);
    // Whole files, for highlighting.
    let id = file1.old_id.unwrap();
    assert_eq!(repo.blob(id).unwrap(), b"content 1\n");
}

/// A treeless clone (`--filter=tree:0`): older commits' trees are fetched
/// on demand too, so their details and diffs show as git shows them.
#[test]
fn older_commits_of_a_treeless_clone() {
    let (fx, dir, _) = filtered("tree:0");
    let clone = dir.path().join("clone");
    let repo = Repository::open(&clone, &GitEnv::detect().unwrap()).unwrap();
    let older = Oid::from_hex(fx.git(&["rev-parse", "HEAD~1"]).as_bytes()).unwrap();
    let detail = repo.commit(older).unwrap();
    let shown: Vec<_> = detail
        .changes
        .iter()
        .map(|c| c.path.display().to_string())
        .collect();
    assert_eq!(shown, ["long.txt"]);
    let files = repo
        .diff(&DiffSpec::Commit(older), &DiffOptions::default())
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].additions(), 20);
}
