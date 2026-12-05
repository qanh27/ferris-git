use std::collections::BTreeMap;

use super::*;
use crate::GitEnv;

/// Our diff rendered the way `git diff` prints hunks (function context after
/// the second `@@` is git's decoration and is not compared).
fn render(files: &[FileDiff]) -> BTreeMap<String, Vec<String>> {
    files
        .iter()
        .map(|f| {
            let key = f
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let mut out = Vec::new();
            if f.binary {
                out.push("binary".to_owned());
            }
            for h in &f.hunks {
                let range = |s: u32, n: u32| {
                    if n == 1 {
                        format!("{s}")
                    } else {
                        format!("{s},{n}")
                    }
                };
                out.push(format!(
                    "@@ -{} +{} @@",
                    range(h.old_start, h.old_lines),
                    range(h.new_start, h.new_lines)
                ));
                for l in &h.lines {
                    let sign = match l.kind {
                        LineKind::Context => ' ',
                        LineKind::Add => '+',
                        LineKind::Delete => '-',
                    };
                    // `str::lines` drops the `\r` of CRLF from git's output; match that.
                    let content = l.content.strip_suffix(b"\r").unwrap_or(&l.content);
                    out.push(format!("{sign}{}", String::from_utf8_lossy(content)));
                    if l.no_newline {
                        out.push("\\ No newline at end of file".to_owned());
                    }
                }
            }
            (key, out)
        })
        .collect()
}

/// `git show -U3` for `rev` against its first parent, keyed by new path.
fn git_hunks(fx: &ferris_testutil::Fixture, rev: &str) -> BTreeMap<String, Vec<String>> {
    parse_git_diff(&fx.git(&[
        "-c",
        "core.quotePath=false",
        "show",
        "--format=",
        "--no-color",
        "--no-ext-diff",
        "-U3",
        "-M",
        "--diff-merges=first-parent",
        rev,
    ]))
}

/// Hunks from `git diff`/`git show` output, keyed by new path.
fn parse_git_diff(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut key = String::new();
    let mut in_hunks = false;
    for l in text.lines() {
        if let Some(header) = l.strip_prefix("diff --git ") {
            key = header
                .rsplit_once(" b/")
                .map(|(_, b)| b.to_owned())
                .unwrap_or_default();
            out.entry(key.clone()).or_default();
            in_hunks = false;
        } else if l.starts_with("Binary files ") {
            out.entry(key.clone())
                .or_default()
                .push("binary".to_owned());
        } else if let Some(rest) = l.strip_prefix("@@ ") {
            in_hunks = true;
            let end = rest.find(" @@").map_or(l.len(), |i| i + 6);
            out.entry(key.clone())
                .or_default()
                .push(l[..end].to_owned());
        } else if l.starts_with("* Unmerged path ") {
            // `git diff` notes conflicted paths outside any hunk.
            in_hunks = false;
        } else if in_hunks {
            out.entry(key.clone()).or_default().push(l.to_owned());
        }
    }
    out
}

fn oid(fx: &ferris_testutil::Fixture, rev: &str) -> Oid {
    Oid::from_hex(fx.git(&["rev-parse", rev]).as_bytes()).unwrap()
}

#[test]
fn hunks_match_git_on_fixtures() {
    for (name, revs) in [
        ("files", vec!["HEAD", "HEAD~1", "HEAD~2"]),
        (
            "branches",
            vec!["HEAD", "HEAD~1", "main~1", "v0.1.0^{commit}"],
        ),
        ("linear", vec!["HEAD", "HEAD~4"]),
        ("criss-cross", vec!["HEAD"]),
    ] {
        let fx = ferris_testutil::fixture(name);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        for rev in revs {
            let ours = render(
                &repo
                    .diff(&DiffSpec::Commit(oid(&fx, rev)), &DiffOptions::default())
                    .unwrap(),
            );
            assert_eq!(ours, git_hunks(&fx, rev), "{name} {rev}");
        }
    }
}

#[test]
fn file_level_details() {
    let fx = ferris_testutil::fixture("files");
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let files = repo
        .diff(&DiffSpec::Commit(oid(&fx, "HEAD")), &DiffOptions::default())
        .unwrap();
    let get = |p: &str| {
        files
            .iter()
            .find(|f| f.path().is_some_and(|x| x.ends_with(p)))
            .unwrap()
    };
    let rename = get("new_name.txt");
    assert_eq!(
        rename.status,
        ChangeKind::Renamed {
            from: "old_name.txt".into()
        }
    );
    assert!(rename.hunks.is_empty(), "a pure rename has no hunks");
    assert!(get("image.bin").binary);
    let run = get("run.sh");
    assert_eq!(
        (run.old_mode, run.new_mode),
        (Some(0o100644), Some(0o100755))
    );
    let crlf = get("crlf.txt");
    let changed = crlf.hunks[0]
        .lines
        .iter()
        .find(|l| l.kind == LineKind::Add)
        .unwrap();
    assert_eq!(
        changed.content, b"b changed\r",
        "the \\r is kept for patches"
    );
    assert_eq!(changed.text(), "b changed", "but not shown");
    assert_eq!((crlf.additions(), crlf.deletions()), (1, 1));

    // Blob ids match git's, and `blob` returns the content.
    let new_id = crlf.new_id.unwrap();
    assert_eq!(new_id, oid(&fx, "HEAD:crlf.txt"));
    assert_eq!(crlf.old_id.unwrap(), oid(&fx, "HEAD~1:crlf.txt"));
    assert_eq!(
        repo.blob(new_id).unwrap(),
        // The fixture has autocrlf off, so the work tree holds HEAD's bytes.
        std::fs::read(fx.path().join("crlf.txt")).unwrap()
    );
    assert!(
        repo.blob(oid(&fx, "HEAD")).is_err(),
        "a commit is not a blob"
    );
}

#[test]
fn range_diff_spans_several_commits() {
    let fx = ferris_testutil::fixture("linear");
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let files = repo
        .diff(
            &DiffSpec::Range {
                from: oid(&fx, "HEAD~3"),
                to: oid(&fx, "HEAD"),
            },
            &DiffOptions::default(),
        )
        .unwrap();
    let expected = fx.git(&["diff", "--name-only", "HEAD~3", "HEAD"]);
    let names: Vec<String> = files
        .iter()
        .map(|f| f.path().unwrap().display().to_string())
        .collect();
    assert_eq!(names.join("\n"), expected.trim());
}

#[test]
fn range_diff_matches_git_diff_between_two_commits() {
    for (name, from, to) in [
        ("linear", "HEAD~4", "HEAD"),
        ("linear", "HEAD", "HEAD~3"),
        ("files", "HEAD~2", "HEAD"),
        ("branches", "main~1", "v0.1.0^{commit}"),
        ("criss-cross", "HEAD~2", "HEAD"),
    ] {
        let fx = ferris_testutil::fixture(name);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let ours = render(
            &repo
                .diff(
                    &DiffSpec::Range {
                        from: oid(&fx, from),
                        to: oid(&fx, to),
                    },
                    &DiffOptions::default(),
                )
                .unwrap(),
        );
        let theirs = parse_git_diff(&fx.git(&[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "-U3",
            "-M",
            from,
            to,
        ]));
        assert_eq!(ours, theirs, "{name} {from}..{to}");
    }
}

#[test]
fn nearby_changes_share_a_hunk_and_far_ones_do_not() {
    let old: String = (1..=30).map(|i| format!("{i}\n")).collect();
    // Changes at lines 5 and 11 (gap 5 <= 6): one hunk. Line 25: its own hunk.
    let new: String = (1..=30)
        .map(|i| match i {
            5 | 11 | 25 => format!("changed {i}\n"),
            _ => format!("{i}\n"),
        })
        .collect();
    let h = hunks(old.as_bytes(), new.as_bytes(), &DiffOptions::default());
    assert_eq!(h.len(), 2);
    assert_eq!((h[0].old_start, h[0].old_lines), (2, 13));
    assert_eq!((h[1].old_start, h[1].old_lines), (22, 7));
}

#[test]
fn additions_to_an_empty_file_and_missing_final_newline() {
    let h = hunks(b"", b"a\nb", &DiffOptions::default());
    assert_eq!(
        (
            h[0].old_start,
            h[0].old_lines,
            h[0].new_start,
            h[0].new_lines
        ),
        (0, 0, 1, 2)
    );
    assert!(h[0].lines[1].no_newline);
    assert!(!h[0].lines[0].no_newline);
}

/// Small deterministic generator so the cases are reproducible.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// Repetitive lines (braces, blanks) make the diff ambiguous on purpose.
fn random_pair(rng: &mut Lcg) -> (Vec<u8>, Vec<u8>) {
    const WORDS: [&str; 6] = ["}", "", "    x", "fn a() {", "y", "z"];
    let mut old: Vec<&str> = (0..10 + rng.next(40))
        .map(|_| WORDS[rng.next(6) as usize])
        .collect();
    let mut new = old.clone();
    for _ in 0..1 + rng.next(6) {
        let at = rng.next(new.len() as u64 + 1) as usize;
        match rng.next(3) {
            0 => new.insert(at, WORDS[rng.next(6) as usize]),
            1 if at < new.len() => {
                new.remove(at);
            }
            _ if at < new.len() => new[at] = WORDS[rng.next(6) as usize],
            _ => {}
        }
    }
    if rng.next(4) == 0 {
        old.push("no newline");
    }
    let mut join = |v: &[&str]| {
        let mut s = v.join("\n").into_bytes();
        if rng.next(2) == 0 && !s.ends_with(b"no newline") {
            s.push(b'\n');
        }
        s
    };
    let (o, n) = (join(&old), join(&new));
    (o, n)
}

/// Rebuild one side of the file from the hunks and the other side.
fn apply(source: &[u8], hunks: &[Hunk], forward: bool) -> Vec<u8> {
    let src = lines(source);
    let mut out = Vec::new();
    let mut at = 0usize;
    for h in hunks {
        let (start, count) = if forward {
            (h.old_start, h.old_lines)
        } else {
            (h.new_start, h.new_lines)
        };
        let begin = if count == 0 {
            start as usize
        } else {
            start as usize - 1
        };
        for l in &src[at..begin] {
            out.extend_from_slice(l);
        }
        at = begin;
        for l in &h.lines {
            let (keep, consume) = match (l.kind, forward) {
                (LineKind::Context, _) => (true, true),
                (LineKind::Add, true) | (LineKind::Delete, false) => (true, false),
                (LineKind::Delete, true) | (LineKind::Add, false) => (false, true),
            };
            if consume {
                at += 1;
            }
            if keep {
                out.extend_from_slice(&l.content);
                if !l.no_newline {
                    out.push(b'\n');
                }
            }
        }
    }
    for l in &src[at..] {
        out.extend_from_slice(l);
    }
    out
}

#[test]
fn hunks_rebuild_both_sides_exactly() {
    let mut rng = Lcg(7);
    for case in 0..500 {
        let (old, new) = random_pair(&mut rng);
        let h = hunks(&old, &new, &DiffOptions::default());
        assert_eq!(
            apply(&old, &h, true),
            new,
            "case {case}: old + hunks != new"
        );
        assert_eq!(
            apply(&new, &h, false),
            old,
            "case {case}: new - hunks != old"
        );
    }
}

#[test]
fn hunks_agree_with_git_on_ambiguous_edits() {
    let fx = ferris_testutil::fixture("empty");
    let mut rng = Lcg(42);
    let (mut same, total) = (0, 100);
    let mut first_diff = None;
    for case in 0..total {
        let (old, new) = random_pair(&mut rng);
        std::fs::write(fx.path().join("old"), &old).unwrap();
        std::fs::write(fx.path().join("new"), &new).unwrap();
        let a = fx.git(&["hash-object", "-w", "old"]);
        let b = fx.git(&["hash-object", "-w", "new"]);
        let text = fx.git(&["diff", "--no-color", "-U3", &a, &b]);
        let theirs: Vec<String> = text
            .lines()
            .skip_while(|l| !l.starts_with("@@"))
            .map(
                |l| match l.strip_prefix("@@ ").and_then(|r| r.find(" @@")) {
                    Some(i) => l[..i + 6].to_owned(),
                    None => l.to_owned(),
                },
            )
            .collect();
        let file = FileDiff {
            old_path: Some("f".into()),
            new_path: Some("f".into()),
            status: ChangeKind::Modified,
            old_mode: None,
            old_id: None,
            new_id: None,
            new_mode: None,
            binary: false,
            hunks: hunks(&old, &new, &DiffOptions::default()),
        };
        let ours = render(&[file]).remove("f").unwrap_or_default();
        if ours == theirs {
            same += 1;
        } else if first_diff.is_none() {
            first_diff = Some(case);
        }
    }
    println!("identical to git diff: {same}/{total} (first difference: case {first_diff:?})");
    assert!(
        same * 100 >= total * 90,
        "only {same}/{total} identical to git"
    );
}

/// `git diff` in the fixture with `args` (`--cached` for staged).
fn git_diff(fx: &ferris_testutil::Fixture, args: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut all = vec![
        "-c",
        "core.quotePath=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "-U3",
    ];
    all.extend_from_slice(args);
    parse_git_diff(&fx.git(&all))
}

/// git prints a type change as a deletion plus an addition under one name;
/// we keep it as one `TypeChanged` file. Compare everything else directly.
fn without(
    mut map: BTreeMap<String, Vec<String>>,
    paths: &[String],
) -> BTreeMap<String, Vec<String>> {
    for p in paths {
        map.remove(p);
    }
    map
}

#[test]
fn staged_and_unstaged_match_git_diff() {
    for name in ["status", "conflict", "files", "linear"] {
        let fx = ferris_testutil::fixture(name);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        for (spec, args) in [
            (DiffSpec::Staged { path: None }, vec!["--cached", "-M"]),
            (DiffSpec::Unstaged { path: None }, vec![]),
        ] {
            let files = repo.diff(&spec, &DiffOptions::default()).unwrap();
            let type_changes: Vec<String> = files
                .iter()
                .filter(|f| f.status == ChangeKind::TypeChanged)
                .map(|f| f.path().unwrap().display().to_string())
                .collect();
            let git = git_diff(&fx, &args);
            // Conflicted paths: git prints "* Unmerged path"; we leave them out.
            let git: BTreeMap<_, _> = git.into_iter().filter(|(k, _)| !k.is_empty()).collect();
            assert_eq!(
                without(render(&files), &type_changes),
                without(git, &type_changes),
                "{name} {spec:?}"
            );
        }
    }
}

#[test]
fn working_copy_details() {
    let fx = ferris_testutil::fixture("status");
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let staged = repo
        .diff(&DiffSpec::Staged { path: None }, &DiffOptions::default())
        .unwrap();
    let unstaged = repo
        .diff(&DiffSpec::Unstaged { path: None }, &DiffOptions::default())
        .unwrap();
    let find = |files: &[FileDiff], p: &str| {
        files
            .iter()
            .find(|f| f.path().is_some_and(|x| x.to_str() == Some(p)))
            .cloned()
    };
    let rename = find(&staged, "renamed.txt").unwrap();
    assert_eq!(
        rename.status,
        ChangeKind::Renamed {
            from: "rename_me.txt".into()
        }
    );
    assert!(rename.new_id.is_some(), "index blobs have ids");
    assert_eq!(
        find(&staged, "type_staged.txt").unwrap().status,
        ChangeKind::TypeChanged
    );
    let link = find(&unstaged, "type_worktree.txt").unwrap();
    assert_eq!(link.status, ChangeKind::TypeChanged);
    assert_eq!(link.new_mode, Some(0o120000));
    assert_eq!(
        link.hunks[0].lines.last().unwrap().content,
        b"keep.txt",
        "the link target"
    );
    let exec = find(&unstaged, "exec.sh").unwrap();
    assert_eq!(
        (exec.old_mode, exec.new_mode),
        (Some(0o100644), Some(0o100755))
    );
    assert!(exec.hunks.is_empty(), "mode only");
    let both = find(&unstaged, "mod_both.txt").unwrap();
    assert!(both.new_id.is_none(), "a working-tree file has no blob id");
    assert_eq!(
        find(&unstaged, "intent.txt").unwrap().status,
        ChangeKind::Added
    );
    assert!(
        find(&staged, "intent.txt").is_none(),
        "intent-to-add is not staged"
    );
    assert!(
        find(&unstaged, "untracked.txt").is_none(),
        "untracked is not a diff"
    );
    // ...unless asked for by name, to show it.
    let one = repo
        .diff(
            &DiffSpec::Unstaged {
                path: Some("untracked.txt".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].status, ChangeKind::Added);
    assert_eq!(one[0].hunks[0].lines[0].content, b"new");
    assert!(
        repo.diff(
            &DiffSpec::Unstaged {
                path: Some("keep.txt".into())
            },
            &DiffOptions::default()
        )
        .unwrap()
        .is_empty(),
        "a clean tracked file is not new"
    );

    // `path` limits the diff to one file or folder.
    let one = repo
        .diff(
            &DiffSpec::Unstaged {
                path: Some("mod_both.txt".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].path().unwrap().to_str(), Some("mod_both.txt"));
    let dir = repo
        .diff(
            &DiffSpec::Unstaged {
                path: Some("dir".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap();
    let names: Vec<_> = dir
        .iter()
        .map(|f| f.path().unwrap().display().to_string())
        .collect();
    assert_eq!(names, ["dir/nested.txt"]);
    let staged_one = repo
        .diff(
            &DiffSpec::Staged {
                path: Some("mod_both.txt".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap();
    assert_eq!(staged_one.len(), 1);
    assert_eq!(staged_one[0].hunks.len(), 1);
}

#[test]
fn stash_diff_matches_git_stash_show() {
    // (The status fixture's intent-to-add file is one `git stash` refuses.)
    for name in ["files", "linear"] {
        let fx = ferris_testutil::fixture(name);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        std::fs::write(fx.path().join("stash-new.txt"), "untracked\nfile\n").unwrap();
        let tracked = "stash-tracked.txt".to_owned();
        let p = fx.path().join(&tracked);
        std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
        fx.git(&["add", &tracked]);
        fx.git(&["commit", "-q", "-m", "tracked"]);
        std::fs::write(&p, "one\n2\nthree\nfour\n").unwrap();
        std::fs::write(fx.path().join("stash-staged.txt"), "staged\n").unwrap();
        fx.git(&["add", "stash-staged.txt"]);
        fx.git(&["stash", "push", "-q", "--include-untracked"]);
        let commit = oid(&fx, "stash@{0}");
        for (include_untracked, args) in [
            (false, vec!["stash", "show", "-p", "-M"]),
            (
                true,
                vec!["stash", "show", "-p", "-M", "--include-untracked"],
            ),
        ] {
            let files = repo
                .diff(
                    &DiffSpec::Stash {
                        commit,
                        include_untracked,
                    },
                    &DiffOptions::default(),
                )
                .unwrap();
            let mut all = vec!["-c", "core.quotePath=false", "-c", "color.ui=false"];
            all.extend_from_slice(&args);
            all.push("stash@{0}");
            let git = parse_git_diff(&fx.git(&all));
            assert!(git.contains_key(&tracked), "{name}: {git:?}");
            assert!(git.contains_key("stash-staged.txt"), "{name}: {git:?}");
            assert_eq!(
                git.contains_key("stash-new.txt"),
                include_untracked,
                "{name}"
            );
            assert_eq!(render(&files), git, "{name} untracked={include_untracked}");
        }
    }
}

/// A commit changing `opts.txt`: real edits at lines 5, 12 and 30,
/// whitespace-only edits at 20 (trailing spaces) and 40 (re-indented).
fn options_fixture() -> (ferris_testutil::Fixture, Repository, Oid) {
    let fx = ferris_testutil::fixture("linear");
    let base: Vec<String> = (1..=50).map(|i| format!("line {i}")).collect();
    std::fs::write(fx.path().join("opts.txt"), base.join("\n") + "\n").unwrap();
    fx.git(&["add", "opts.txt"]);
    fx.git(&["commit", "-q", "-m", "base"]);
    let mut next = base.clone();
    next[4] = "line five".into();
    next[11] = "line twelve".into();
    next[19] = "line 20   ".into();
    next[29] = "line thirty".into();
    next[39] = "    line 40".into();
    std::fs::write(fx.path().join("opts.txt"), next.join("\n") + "\n").unwrap();
    fx.git(&["commit", "-q", "-am", "edit"]);
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let head = oid(&fx, "HEAD");
    (fx, repo, head)
}

fn git_show(fx: &ferris_testutil::Fixture, flags: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut args = vec!["show", "--format=", "--no-color", "--no-ext-diff"];
    args.extend(flags);
    args.push("HEAD");
    parse_git_diff(&fx.git(&args))
}

#[test]
fn context_lines_match_git() {
    let (fx, repo, head) = options_fixture();
    for context in [0, 1, 3, 5, 10] {
        let opts = DiffOptions {
            context,
            ignore_whitespace: false,
        };
        let ours = render(&repo.diff(&DiffSpec::Commit(head), &opts).unwrap());
        let flag = format!("-U{context}");
        assert_eq!(ours, git_show(&fx, &[&flag]), "-U{context}");
    }
}

#[test]
fn ignoring_whitespace_matches_git() {
    let (fx, repo, head) = options_fixture();
    for context in [1, 3] {
        let opts = DiffOptions {
            context,
            ignore_whitespace: true,
        };
        let ours = render(&repo.diff(&DiffSpec::Commit(head), &opts).unwrap());
        let flag = format!("-U{context}");
        let theirs = git_show(&fx, &["-w", &flag]);
        // Same hunks and the same lines added and removed. A line that
        // changed only in whitespace is context: git prints it from the new
        // side, we from the old; only its text may differ.
        let shape = |m: &BTreeMap<String, Vec<String>>| -> Vec<String> {
            m.values()
                .flatten()
                .map(|l| match l.chars().next() {
                    Some(' ') => " context".to_owned(),
                    _ => l.clone(),
                })
                .collect()
        };
        assert_eq!(shape(&ours), shape(&theirs), "-w -U{context}");
        let all: Vec<_> = ours.values().flatten().collect();
        assert!(
            !all.iter()
                .any(|l| l.contains("line 20") && !l.starts_with(' '))
        );
        assert!(
            !all.iter()
                .any(|l| l.contains("line 40") && !l.starts_with(' '))
        );
    }
}

#[test]
fn a_path_with_glob_characters_is_taken_literally() {
    let fx = ferris_testutil::fixture("linear");
    std::fs::write(fx.path().join("a1.txt"), "one\n").unwrap();
    fx.git(&["add", "a1.txt"]);
    fx.git(&["commit", "-qm", "a1"]);
    std::fs::write(fx.path().join("a1.txt"), "changed\n").unwrap();
    std::fs::write(fx.path().join("a[1].txt"), "new\n").unwrap();
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    for spec in [
        DiffSpec::Unstaged {
            path: Some("a[1].txt".into()),
        },
        DiffSpec::Staged {
            path: Some("a[1].txt".into()),
        },
    ] {
        let files = repo.diff(&spec, &DiffOptions::default()).unwrap();
        let names: Vec<_> = files.iter().filter_map(|f| f.path()).collect();
        assert!(
            names.iter().all(|p| p.to_str() == Some("a[1].txt")),
            "{spec:?}: {names:?}"
        );
    }
    fx.git(&["add", "a1.txt"]);
    let staged = repo
        .diff(
            &DiffSpec::Staged {
                path: Some("a[1].txt".into()),
            },
            &DiffOptions::default(),
        )
        .unwrap();
    assert!(staged.is_empty(), "a1.txt is not a[1].txt");
}

/// The `git diff --cached --raw` fallback describes the same changes as
/// the gix index diff it stands in for.
#[test]
fn the_staged_fallback_matches_gix() {
    let fx = ferris_testutil::fixture("linear");
    let file = |p: &str| fx.path().join(p);
    std::fs::write(file("file1.txt"), "changed\n").unwrap();
    std::fs::write(file("new.txt"), "new\n").unwrap();
    fx.git(&["mv", "file2.txt", "moved.txt"]);
    fx.git(&["add", "-A"]);
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let key = |d: Vec<Described>| {
        let mut v: Vec<_> = d
            .into_iter()
            .map(|d| format!("{:?} {:?} {:?}", d.old_path, d.new_path, d.status))
            .collect();
        v.sort();
        v
    };
    let gix = key(working::staged(&repo.local(), None).unwrap());
    let cli = key(repo.staged_cli(None).unwrap());
    assert_eq!(cli, gix);
    assert_eq!(cli.len(), 3, "{cli:?}");
    assert_eq!(
        key(repo.staged_cli(Some(Path::new("new.txt"))).unwrap()).len(),
        1
    );
}

/// A sparse index (Scalar clones turn it on): gix can't diff it, git can.
#[test]
fn the_staged_diff_works_with_a_sparse_index() {
    let fx = ferris_testutil::fixture("linear");
    std::fs::create_dir_all(fx.path().join("d")).unwrap();
    std::fs::create_dir_all(fx.path().join("out")).unwrap();
    std::fs::write(fx.path().join("d/a.txt"), "a\n").unwrap();
    std::fs::write(fx.path().join("out/b.txt"), "b\n").unwrap();
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-qm", "dirs"]);
    fx.git(&["sparse-checkout", "set", "--sparse-index", "d"]);
    std::fs::write(fx.path().join("d/a.txt"), "a changed\n").unwrap();
    fx.git(&["add", "d/a.txt"]);
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let files = repo
        .diff(&DiffSpec::Staged { path: None }, &DiffOptions::default())
        .unwrap();
    assert_eq!(render(&files), {
        let mut want = BTreeMap::new();
        want.insert(
            "d/a.txt".to_owned(),
            vec![
                "@@ -1 +1 @@".to_owned(),
                "-a".to_owned(),
                "+a changed".to_owned(),
            ],
        );
        want
    });
}

/// `binary` and `-diff` in .gitattributes: git prints "Binary files
/// differ" for text files too, so no hunks (and no line staging).
#[test]
fn the_diff_attribute_makes_text_binary() {
    let fx = ferris_testutil::fixture("linear");
    let file = |p: &str| fx.path().join(p);
    std::fs::write(file(".gitattributes"), "*.dat binary\n*.lock -diff\n").unwrap();
    for name in ["x.dat", "y.lock", "z.txt"] {
        std::fs::write(file(name), "one\n").unwrap();
    }
    fx.git(&["add", "-A"]);
    fx.git(&["commit", "-qm", "attrs"]);
    for name in ["x.dat", "y.lock", "z.txt"] {
        std::fs::write(file(name), "two\n").unwrap();
    }
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let files = repo
        .diff(&DiffSpec::Unstaged { path: None }, &DiffOptions::default())
        .unwrap();
    let binary: Vec<(String, bool)> = files
        .iter()
        .map(|f| (f.path().unwrap().display().to_string(), f.binary))
        .collect();
    assert_eq!(
        binary,
        [
            ("x.dat".to_owned(), true),
            ("y.lock".to_owned(), true),
            ("z.txt".to_owned(), false)
        ]
    );
    assert!(fx.git(&["diff", "x.dat"]).contains("Binary files"));
}
