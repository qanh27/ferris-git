//! Line staging where git converts line endings (`eol=crlf`, autocrlf):
//! the working tree holds CRLF, the index LF. The unstaged diff must be
//! taken after git's conversion, or every line shows as changed and a
//! staged line carries its `\r` into the index.

#![allow(clippy::unwrap_used)]

use ferris_core::{ApplyTarget, DiffOptions, DiffSpec, LineKind};
use ferris_diff::{Rule, Selection, build_patch};
use ferris_git::{GitEnv, GitOp, OpContext, Repository};

fn setup(attrs: Option<&str>, autocrlf: bool) -> ferris_testutil::Fixture {
    let fx = ferris_testutil::fixture("linear");
    if let Some(attrs) = attrs {
        std::fs::write(fx.path().join(".gitattributes"), attrs).unwrap();
    }
    if autocrlf {
        fx.git(&["config", "core.autocrlf", "true"]);
    }
    std::fs::write(fx.path().join("e.txt"), "one\ntwo\nthree\n").unwrap();
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-q", "-m", "e"]);
    // Check it out again so the working tree gets git's CRLF.
    std::fs::remove_file(fx.path().join("e.txt")).unwrap();
    fx.git(&["checkout", "--", "e.txt"]);
    assert_eq!(
        std::fs::read(fx.path().join("e.txt")).unwrap(),
        b"one\r\ntwo\r\nthree\r\n"
    );
    std::fs::write(fx.path().join("e.txt"), "one\r\nTWO\r\nthree\r\n").unwrap();
    fx
}

fn check(fx: &ferris_testutil::Fixture) {
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let diff = repo
        .diff(
            &DiffSpec::Unstaged {
                path: Some("e.txt".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap()
        .pop()
        .unwrap();
    let changed: Vec<_> = diff
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter(|l| l.kind != LineKind::Context)
        .map(|l| String::from_utf8_lossy(&l.content).into_owned())
        .collect();
    assert_eq!(changed, ["two", "TWO"], "only the edited line, without \\r");

    let patch = build_patch(&diff, &Selection::all(&diff), Rule::KeepUnselectedOld).unwrap();
    repo.run_op(
        &GitOp::ApplyPatch {
            patch,
            target: ApplyTarget::Index,
        },
        &OpContext::default(),
    )
    .unwrap();
    assert_eq!(fx.git(&["show", ":e.txt"]), "one\nTWO\nthree");
    assert!(
        fx.git(&["status", "--porcelain"])
            .lines()
            .all(|l| !l.ends_with("e.txt") || l.starts_with("M ")),
        "fully staged: {}",
        fx.git(&["status", "--porcelain"])
    );
}

/// Discarding the edited line puts back git's CRLF version of it.
fn check_discard(fx: &ferris_testutil::Fixture) {
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let diff = repo
        .diff(
            &DiffSpec::Unstaged {
                path: Some("e.txt".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap()
        .pop()
        .unwrap();
    let patch = build_patch(&diff, &Selection::all(&diff), Rule::KeepUnselectedNew).unwrap();
    repo.run_op(
        &GitOp::ApplyPatch {
            patch,
            target: ApplyTarget::WorktreeReverse,
        },
        &OpContext::default(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(fx.path().join("e.txt")).unwrap(),
        b"one\r\ntwo\r\nthree\r\n"
    );
    assert_eq!(fx.git(&["status", "--porcelain"]), "");
}

#[test]
fn discarding_a_line_keeps_crlf() {
    check_discard(&setup(Some("*.txt text eol=crlf\n"), false));
    check_discard(&setup(None, true));
}

#[test]
fn eol_crlf_attribute() {
    check(&setup(Some("*.txt text eol=crlf\n"), false));
}

#[test]
fn autocrlf() {
    check(&setup(None, true));
}
