//! Property test for line staging: random old and new files, random line
//! selections, and the real `git apply` behind each `ApplyTarget`.
//!
//! Each case commits `old`, writes `new` to the working tree, then:
//! 1. stages a random selection and checks the index blob against an
//!    expectation computed straight from the diff lines;
//! 2. unstages a random part of what was staged and checks again, then
//!    unstages the rest: the index must be byte-for-byte `old` again;
//! 3. discards a random selection from the working tree and checks the file.
//!
//! `FERRIS_PROP_CASES` sets the number of cases (500 by default; CI runs
//! 10,000). They are split over four tests so they run in parallel.

use ferris_core::{ApplyTarget, DiffSpec, FileDiff, LineKind};
use ferris_diff::{Rule, Selection, build_patch};
use ferris_git::{GitEnv, GitOp, OpContext, Repository};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestCaseError, TestRunner};

const FILE: &str = "p.txt";
const WORDS: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

#[derive(Debug, Clone)]
struct Case {
    old: Vec<u8>,
    new: Vec<u8>,
    /// Which changed lines to pick at each step, cycled.
    stage: Vec<bool>,
    unstage: Vec<bool>,
    discard: Vec<bool>,
}

/// A file from lines of a small alphabet (so diffs are ambiguous), with or
/// without a final newline.
fn render(lines: &[&str], final_newline: bool) -> Vec<u8> {
    let mut out = lines.join("\n").into_bytes();
    if final_newline && !lines.is_empty() {
        out.push(b'\n');
    }
    out
}

fn case() -> impl Strategy<Value = Case> {
    let words = || prop::collection::vec(prop::sample::select(WORDS.to_vec()), 0..16);
    // Edits: 0 keep, 1 delete, 2 replace, 3 insert before.
    let edits = prop::collection::vec((0u8..4, prop::sample::select(WORDS.to_vec())), 0..17);
    let picks = || prop::collection::vec(any::<bool>(), 1..24);
    (
        words(),
        edits,
        words(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        picks(),
        picks(),
        picks(),
    )
        .prop_map(
            |(old, edits, fresh, independent, old_nl, new_nl, stage, unstage, discard)| {
                let new: Vec<&str> = if independent {
                    fresh
                } else {
                    let mut new = Vec::new();
                    for (i, w) in old.iter().enumerate() {
                        match edits.get(i).map_or(0, |e| e.0) {
                            1 => {}
                            2 => new.push(edits[i].1),
                            3 => {
                                new.push(edits[i].1);
                                new.push(w);
                            }
                            _ => new.push(w),
                        }
                    }
                    if let Some((op, w)) = edits.get(old.len())
                        && *op == 3
                    {
                        new.push(w);
                    }
                    new
                };
                Case {
                    old: render(&old, old_nl),
                    new: render(&new, new_nl),
                    stage,
                    unstage,
                    discard,
                }
            },
        )
}

/// Pick changed lines of `diff` by cycling through `picks`; at least one.
fn select(diff: &FileDiff, picks: &[bool]) -> Selection {
    let mut sel = Selection::new();
    let mut k = 0;
    let mut first = None;
    let mut any = false;
    for (h, hunk) in diff.hunks.iter().enumerate() {
        for (i, l) in hunk.lines.iter().enumerate() {
            if l.kind == LineKind::Context {
                continue;
            }
            first.get_or_insert((h, i));
            if picks[k % picks.len()] {
                sel = sel.with_line(h, i);
                any = true;
            }
            k += 1;
        }
    }
    match (any, first) {
        (false, Some((h, i))) => sel.with_line(h, i),
        _ => sel,
    }
}

/// Which side of the diff the result is built on.
#[derive(Clone, Copy, PartialEq)]
enum Base {
    /// Old side plus the selected changes (staging).
    Old,
    /// New side minus the selected changes (unstaging, discarding).
    New,
}

/// The file `selection` should produce, computed from the diff's lines and
/// the base file alone, without `build_patch`.
fn expected(base: &[u8], diff: &FileDiff, sel: &Selection, side: Base) -> Vec<u8> {
    // (content, no final newline) for each line of the base file.
    let base_lines: Vec<(&[u8], bool)> = base
        .split_inclusive(|b| *b == b'\n')
        .map(|l| match l.strip_suffix(b"\n") {
            Some(c) => (c, false),
            None => (l, true),
        })
        .collect();
    let mut out: Vec<(&[u8], bool)> = Vec::new();
    let mut next = 0usize; // next unread base line, 0-based
    for (h, hunk) in diff.hunks.iter().enumerate() {
        let (start, count) = match side {
            Base::Old => (hunk.old_start, hunk.old_lines),
            Base::New => (hunk.new_start, hunk.new_lines),
        };
        // Unified format: an empty side names the line before it.
        let first = if count == 0 { start } else { start - 1 } as usize;
        out.extend_from_slice(&base_lines[next..first]);
        next = first;
        for (i, l) in hunk.lines.iter().enumerate() {
            let picked = sel.contains(h, i);
            let on_base = matches!(
                (l.kind, side),
                (LineKind::Context, _) | (LineKind::Delete, Base::Old) | (LineKind::Add, Base::New)
            );
            // Keep a base line unless picked; add a non-base line if picked.
            if on_base != (picked && l.kind != LineKind::Context) {
                out.push((&l.content, l.no_newline));
            }
            if on_base {
                next += 1;
            }
        }
    }
    out.extend_from_slice(&base_lines[next..]);
    let mut text = Vec::new();
    let last = out.len().saturating_sub(1);
    for (i, (content, no_newline)) in out.iter().enumerate() {
        text.extend_from_slice(content);
        if !(i == last && *no_newline) {
            text.push(b'\n');
        }
    }
    text
}

struct World {
    fx: ferris_testutil::Fixture,
    repo: Repository,
}

impl World {
    fn new() -> Self {
        let fx = ferris_testutil::fixture("linear");
        #[allow(clippy::unwrap_used)]
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        Self { fx, repo }
    }

    fn one(&self, spec: DiffSpec) -> Result<Option<FileDiff>, TestCaseError> {
        let mut files = self
            .repo
            .diff(&spec, &ferris_core::DiffOptions::default())
            .map_err(|e| TestCaseError::fail(format!("diff: {e}")))?;
        prop_assert!(files.len() <= 1, "{files:?}");
        Ok(files.pop())
    }

    /// The index blob of FILE, read through the staged diff (HEAD is `old`).
    fn index(&self, old: &[u8]) -> Result<Vec<u8>, TestCaseError> {
        match self.one(DiffSpec::Staged { path: None })? {
            None => Ok(old.to_vec()),
            Some(d) => {
                let id = d
                    .new_id
                    .ok_or_else(|| TestCaseError::fail("no index blob"))?;
                self.repo
                    .blob(id)
                    .map_err(|e| TestCaseError::fail(format!("blob: {e}")))
            }
        }
    }

    fn apply(
        &self,
        diff: &FileDiff,
        sel: &Selection,
        rule: Rule,
        target: ApplyTarget,
    ) -> Result<(), TestCaseError> {
        let patch = build_patch(diff, sel, rule)
            .map_err(|e| TestCaseError::fail(format!("build_patch: {e}")))?;
        let text = String::from_utf8_lossy(&patch.text).into_owned();
        check_headers(&text)?;
        self.repo
            .run_op(&GitOp::ApplyPatch { patch, target }, &OpContext::default())
            .map(|_| ())
            .map_err(|e| TestCaseError::fail(format!("{target:?} failed: {e}\n{text}")))
    }

    fn run(&self, c: &Case) -> Result<(), TestCaseError> {
        let path = self.fx.path().join(FILE);
        let write = |bytes: &[u8]| {
            std::fs::write(&path, bytes).map_err(|e| TestCaseError::fail(e.to_string()))
        };
        write(&c.old)?;
        self.fx.git(&["add", FILE]);
        self.fx
            .git(&["commit", "-q", "--allow-empty", "--no-verify", "-m", "old"]);
        write(&c.new)?;
        let Some(unstaged) = self.one(DiffSpec::Unstaged { path: None })? else {
            prop_assert_eq!(&c.old, &c.new, "no diff, yet the files differ");
            return Ok(());
        };

        // 1. Stage.
        let sel = select(&unstaged, &c.stage);
        let want = expected(&c.old, &unstaged, &sel, Base::Old);
        self.apply(&unstaged, &sel, Rule::KeepUnselectedOld, ApplyTarget::Index)?;
        let staged_blob = self.index(&c.old)?;
        prop_assert_eq!(lossy(&staged_blob), lossy(&want), "stage");

        // 2. Unstage part, then the rest: back to `old`.
        if let Some(staged) = self.one(DiffSpec::Staged { path: None })? {
            let sel = select(&staged, &c.unstage);
            let want = expected(&staged_blob, &staged, &sel, Base::New);
            self.apply(
                &staged,
                &sel,
                Rule::KeepUnselectedNew,
                ApplyTarget::IndexReverse,
            )?;
            prop_assert_eq!(lossy(&self.index(&c.old)?), lossy(&want), "unstage part");
            if let Some(rest) = self.one(DiffSpec::Staged { path: None })? {
                let all = Selection::all(&rest);
                self.apply(
                    &rest,
                    &all,
                    Rule::KeepUnselectedNew,
                    ApplyTarget::IndexReverse,
                )?;
            }
        }
        prop_assert_eq!(lossy(&self.index(&c.old)?), lossy(&c.old), "unstage all");

        // 3. Discard from the working tree.
        if let Some(unstaged) = self.one(DiffSpec::Unstaged { path: None })? {
            let sel = select(&unstaged, &c.discard);
            let want = expected(&c.new, &unstaged, &sel, Base::New);
            self.apply(
                &unstaged,
                &sel,
                Rule::KeepUnselectedNew,
                ApplyTarget::WorktreeReverse,
            )?;
            let on_disk = std::fs::read(&path).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(lossy(&on_disk), lossy(&want), "discard");
        }
        Ok(())
    }
}

/// `git apply --recount` recounts hunk sizes and git finds hunks at an
/// offset, so neither catches a wrong header. Check them here: each hunk's
/// counts match its lines, and its two starts are apart by exactly what
/// earlier hunks added or removed.
fn check_headers(patch: &str) -> Result<(), TestCaseError> {
    let parse = |r: &str| -> Option<(i64, i64)> {
        match r.split_once(',') {
            Some((s, n)) => Some((s.parse().ok()?, n.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let mut delta = 0i64;
    let mut lines = patch.lines().peekable();
    while let Some(l) = lines.next() {
        let Some(rest) = l.strip_prefix("@@ -") else {
            continue;
        };
        let header = rest.split_once(" @@").map(|h| h.0).unwrap_or_default();
        let Some(((os, on), (ns, nn))) = header
            .split_once(" +")
            .and_then(|(o, n)| Some((parse(o)?, parse(n)?)))
        else {
            return Err(TestCaseError::fail(format!("bad header {l}\n{patch}")));
        };
        let (mut old, mut new) = (0, 0);
        while let Some(body) = lines.peek() {
            match body.as_bytes().first() {
                Some(b' ') => (old, new) = (old + 1, new + 1),
                Some(b'-') => old += 1,
                Some(b'+') => new += 1,
                Some(b'\\') => {}
                _ => break,
            }
            lines.next();
        }
        prop_assert_eq!((old, new), (on, nn), "counts in {}\n{}", l, patch);
        let before = |s: i64, n: i64| if n == 0 { s } else { s - 1 };
        prop_assert_eq!(
            before(ns, nn) - before(os, on),
            delta,
            "starts in {}\n{}",
            l,
            patch
        );
        delta += nn - on;
    }
    Ok(())
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn run_cases(share: u32) {
    let total: u32 = std::env::var("FERRIS_PROP_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let cases = (total / 4).max(1) + u32::from(share < total % 4);
    let world = World::new();
    let mut runner = TestRunner::new(Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(e) = runner.run(&case(), |c| world.run(&c)) {
        panic!("{e}");
    }
}

#[test]
fn line_staging_round_trips_1() {
    run_cases(0);
}

#[test]
fn line_staging_round_trips_2() {
    run_cases(1);
}

#[test]
fn line_staging_round_trips_3() {
    run_cases(2);
}

#[test]
fn line_staging_round_trips_4() {
    run_cases(3);
}
