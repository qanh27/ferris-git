use std::path::PathBuf;

use ferris_core::{ChangeKind, DiffLine, FileDiff, Hunk, LineKind};

use super::{PatchError, Rule, Selection, build_patch};

/// A hunk from `" a"`, `"-b"`, `"+c"` lines; a trailing `$` marks "no newline
/// at end of file". Line numbers and counts are filled in.
fn hunk(old_start: u32, new_start: u32, spec: &[&str]) -> Hunk {
    let (mut o, mut n) = (old_start, new_start);
    let mut lines = Vec::new();
    for s in spec {
        let (sign, rest) = s.split_at(1);
        let (text, no_newline) = match rest.strip_suffix('$') {
            Some(t) => (t, true),
            None => (rest, false),
        };
        let (kind, old_no, new_no) = match sign {
            " " => (LineKind::Context, Some(o), Some(n)),
            "-" => (LineKind::Delete, Some(o), None),
            "+" => (LineKind::Add, None, Some(n)),
            _ => panic!("bad line {s:?}"),
        };
        if old_no.is_some() {
            o += 1;
        }
        if new_no.is_some() {
            n += 1;
        }
        lines.push(DiffLine {
            kind,
            old_no,
            new_no,
            content: text.as_bytes().to_vec(),
            no_newline,
        });
    }
    let old_lines = o - old_start;
    let new_lines = n - new_start;
    Hunk {
        old_start: if old_lines == 0 {
            old_start - 1
        } else {
            old_start
        },
        old_lines,
        new_start: if new_lines == 0 {
            new_start - 1
        } else {
            new_start
        },
        new_lines,
        lines,
    }
}

fn file(hunks: Vec<Hunk>) -> FileDiff {
    FileDiff {
        old_path: Some(PathBuf::from("f.txt")),
        new_path: Some(PathBuf::from("f.txt")),
        status: ChangeKind::Modified,
        old_mode: Some(0o100644),
        new_mode: Some(0o100644),
        old_id: None,
        new_id: None,
        binary: false,
        hunks,
    }
}

/// Text from lines; `$` at the end means no final newline.
fn text(lines: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        match l.strip_suffix('$') {
            Some(t) if i == lines.len() - 1 => out.extend_from_slice(t.as_bytes()),
            _ => {
                out.extend_from_slice(l.as_bytes());
                out.push(b'\n');
            }
        }
    }
    out
}

fn numbered(n: u32) -> Vec<String> {
    (1..=n).map(|i| i.to_string()).collect()
}

/// A strict `patch`: every context and removed line must match exactly, at
/// exactly the position the header names. `reverse` swaps the sides.
fn apply(content: &[u8], patch: &[u8], reverse: bool) -> Vec<u8> {
    // Lines with their newline (the last may lack one).
    let mut src: Vec<Vec<u8>> = content
        .split_inclusive(|b| *b == b'\n')
        .map(<[u8]>::to_vec)
        .collect();
    let text = String::from_utf8(patch.to_vec()).unwrap();
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut pos = 0usize; // next unread line of `src`
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        let Some(range) = l.strip_prefix("@@ -") else {
            continue;
        };
        let (old, rest) = range.split_once(" +").unwrap();
        let new = rest.split_once(" @@").unwrap().0;
        let parse = |r: &str| -> (usize, usize) {
            match r.split_once(',') {
                Some((s, n)) => (s.parse().unwrap(), n.parse().unwrap()),
                None => (r.parse().unwrap(), 1),
            }
        };
        let ((os, on), (ns, nn)) = (parse(old), parse(new));
        let (from_start, from_n) = if reverse { (ns, nn) } else { (os, on) };
        let first = if from_n == 0 {
            from_start
        } else {
            from_start - 1
        };
        assert!(first >= pos, "hunks out of order");
        out.extend(src[pos..first].iter().cloned());
        pos = first;
        // The other side's start must name where the hunk lands.
        let (to_start, to_n) = if reverse { (os, on) } else { (ns, nn) };
        let lands = if to_n == 0 { out.len() } else { out.len() + 1 };
        assert_eq!(
            to_start, lands,
            "hunk lands at line {lands}, header says {to_start}"
        );
        let (mut seen_from, mut seen_to) = (0, 0);
        while let Some(&body) = lines.peek() {
            let Some(sign) = body.chars().next() else {
                break;
            };
            if !matches!(sign, ' ' | '+' | '-') {
                break;
            }
            lines.next();
            let mut line = body.as_bytes()[1..].to_vec();
            if lines.peek() == Some(&"\\ No newline at end of file") {
                lines.next();
            } else {
                line.push(b'\n');
            }
            let sign = match (sign, reverse) {
                ('+', true) => '-',
                ('-', true) => '+',
                (s, _) => s,
            };
            match sign {
                ' ' | '-' => {
                    assert_eq!(
                        String::from_utf8_lossy(&src[pos]),
                        String::from_utf8_lossy(&line),
                        "line {} doesn't match",
                        pos + 1
                    );
                    pos += 1;
                    seen_from += 1;
                    if sign == ' ' {
                        out.push(line);
                        seen_to += 1;
                    }
                }
                _ => {
                    out.push(line);
                    seen_to += 1;
                }
            }
        }
        assert_eq!((seen_from, seen_to), (from_n, to_n), "header counts");
    }
    out.extend(src.drain(pos..));
    out.concat()
}

/// Stage `sel` of `diff` onto `old`, and unstage `sel` from `new`; both must
/// give `staged`/`unstaged`.
fn check(
    diff: &FileDiff,
    sel: &Selection,
    (old, new): (&[u8], &[u8]),
    (staged, unstaged): (&[u8], &[u8]),
) {
    let stage = build_patch(diff, sel, Rule::KeepUnselectedOld).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&apply(old, &stage.text, false)),
        String::from_utf8_lossy(staged),
        "stage:\n{}",
        String::from_utf8_lossy(&stage.text)
    );
    let unstage = build_patch(diff, sel, Rule::KeepUnselectedNew).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&apply(new, &unstage.text, true)),
        String::from_utf8_lossy(unstaged),
        "unstage:\n{}",
        String::from_utf8_lossy(&unstage.text)
    );
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

#[test]
fn single_line() {
    // 1..10, line 5 replaced by "five".
    let old_l = numbered(10);
    let mut new_l = old_l.clone();
    new_l[4] = "five".into();
    let d = file(vec![hunk(
        2,
        2,
        &[" 2", " 3", " 4", "-5", "+five", " 6", " 7", " 8"],
    )]);
    let (old, new) = (text(&refs(&old_l)), text(&refs(&new_l)));
    // Only the added line: 5 stays and "five" is added after it.
    let both = text(&["1", "2", "3", "4", "5", "five", "6", "7", "8", "9", "10"]);
    check(
        &d,
        &Selection::new().with_line(0, 4),
        (&old, &new),
        (
            &both,
            &text(&["1", "2", "3", "4", "6", "7", "8", "9", "10"]),
        ),
    );
    // Only the removed line.
    check(
        &d,
        &Selection::new().with_line(0, 3),
        (&old, &new),
        (
            &text(&["1", "2", "3", "4", "6", "7", "8", "9", "10"]),
            &both,
        ),
    );
}

#[test]
fn whole_hunk_and_the_patch_text() {
    let d = file(vec![hunk(
        2,
        2,
        &[" 2", " 3", " 4", "-5", "+five", " 6", " 7", " 8"],
    )]);
    let (old, new) = (text(&refs(&numbered(10))), {
        let mut l = numbered(10);
        l[4] = "five".into();
        text(&refs(&l))
    });
    check(&d, &Selection::hunk(&d, 0), (&old, &new), (&new, &old));
    let patch = build_patch(&d, &Selection::hunk(&d, 0), Rule::KeepUnselectedOld).unwrap();
    assert_eq!(
        String::from_utf8(patch.text).unwrap(),
        "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n\
         @@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n"
    );
}

#[test]
fn mixed_selection_across_hunks_recounts_headers() {
    // 1..30: hunk A replaces 5 with two lines, hunk B deletes 20 and 21 and adds x.
    let d = file(vec![
        hunk(
            2,
            2,
            &[" 2", " 3", " 4", "-5", "+5a", "+5b", " 6", " 7", " 8"],
        ),
        hunk(
            17,
            18,
            &[" 17", " 18", " 19", "-20", "-21", "+x", " 22", " 23", " 24"],
        ),
    ]);
    let old_l = numbered(30);
    let mut new_l: Vec<String> = Vec::new();
    for l in &old_l {
        match l.as_str() {
            "5" => new_l.extend(["5a".into(), "5b".into()]),
            "20" => new_l.push("x".into()),
            "21" => {}
            _ => new_l.push(l.clone()),
        }
    }
    let (old, new) = (text(&refs(&old_l)), text(&refs(&new_l)));
    // Pick "+5b" in A, and "-21" and "+x" in B.
    let sel = Selection::new()
        .with_line(0, 5)
        .with_line(1, 4)
        .with_line(1, 5);
    let staged: Vec<String> = old_l
        .iter()
        .flat_map(|l| match l.as_str() {
            "5" => vec!["5".to_owned(), "5b".to_owned()],
            "21" => vec!["x".to_owned()],
            _ => vec![l.clone()],
        })
        .collect();
    let unstaged: Vec<String> = new_l
        .iter()
        .flat_map(|l| match l.as_str() {
            "5b" => vec![],
            "x" => vec!["21".to_owned()],
            _ => vec![l.clone()],
        })
        .collect();
    check(
        &d,
        &sel,
        (&old, &new),
        (&text(&refs(&staged)), &text(&refs(&unstaged))),
    );
}

#[test]
fn first_and_last_line_of_the_file() {
    // First line changed, last line removed.
    let d = file(vec![
        hunk(1, 1, &["-1", "+one", " 2", " 3", " 4"]),
        hunk(7, 7, &[" 7", " 8", " 9", "-10"]),
    ]);
    let old = text(&refs(&numbered(10)));
    let new = text(&["one", "2", "3", "4", "5", "6", "7", "8", "9"]);
    check(
        &d,
        &Selection::new().with_line(0, 0).with_line(0, 1),
        (&old, &new),
        (
            &text(&["one", "2", "3", "4", "5", "6", "7", "8", "9", "10"]),
            &text(&["1", "2", "3", "4", "5", "6", "7", "8", "9"]),
        ),
    );
    check(
        &d,
        &Selection::new().with_line(1, 3),
        (&old, &new),
        (
            &text(&refs(&numbered(9))),
            &text(&["one", "2", "3", "4", "5", "6", "7", "8", "9", "10"]),
        ),
    );
    // A line added before the first one.
    let d = file(vec![hunk(1, 1, &["+zero", " 1", " 2", " 3"])]);
    let new = text(&["zero", "1", "2", "3", "4"]);
    let old = text(&["1", "2", "3", "4"]);
    check(&d, &Selection::hunk(&d, 0), (&old, &new), (&new, &old));
}

#[test]
fn no_newline_at_end_of_file() {
    // "b" had no newline; the change adds the newline and a line "c".
    let d = file(vec![hunk(1, 1, &[" a", "-b$", "+b", "+c"])]);
    let (old, new) = (text(&["a", "b$"]), text(&["a", "b", "c"]));
    // Only "+c": b must gain its newline for c to follow it.
    check(
        &d,
        &Selection::new().with_line(0, 3),
        (&old, &new),
        (&new, &text(&["a", "b"])),
    );
    // Only the newline fix ("-b$" and "+b").
    check(
        &d,
        &Selection::new().with_line(0, 1).with_line(0, 2),
        (&old, &new),
        // Unstaging the newline alone can't leave "b" unterminated mid-file.
        (&text(&["a", "b"]), &text(&["a", "b", "c"])),
    );
    // Everything.
    check(&d, &Selection::hunk(&d, 0), (&old, &new), (&new, &old));

    // The new side ends without a newline.
    let d = file(vec![hunk(1, 1, &[" a", "-b", "+b2$"])]);
    let (old, new) = (text(&["a", "b"]), text(&["a", "b2$"]));
    check(&d, &Selection::hunk(&d, 0), (&old, &new), (&new, &old));
    check(
        &d,
        &Selection::new().with_line(0, 2),
        (&old, &new),
        (&text(&["a", "b", "b2$"]), &text(&["a"])),
    );
}

#[test]
fn new_and_deleted_files() {
    let mut added = file(vec![hunk(1, 1, &["+a", "+b", "+c"])]);
    added.old_path = None;
    added.old_mode = None;
    added.status = ChangeKind::Added;
    let p = build_patch(
        &added,
        &Selection::new().with_line(0, 1),
        Rule::KeepUnselectedOld,
    )
    .unwrap();
    let text_ = String::from_utf8(p.text).unwrap();
    assert!(text_.starts_with("diff --git a/f.txt b/f.txt\nnew file mode 100644\n--- /dev/null\n+++ b/f.txt\n@@ -0,0 +1 @@\n+b\n"), "{text_}");

    let mut deleted = file(vec![hunk(1, 1, &["-a", "-b"])]);
    deleted.new_path = None;
    deleted.new_mode = None;
    deleted.status = ChangeKind::Deleted;
    let whole = String::from_utf8(
        build_patch(
            &deleted,
            &Selection::hunk(&deleted, 0),
            Rule::KeepUnselectedOld,
        )
        .unwrap()
        .text,
    )
    .unwrap();
    assert!(
        whole.contains("deleted file mode 100644\n--- a/f.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@"),
        "{whole}"
    );
    // Staging one removed line of a deleted file edits the file, it doesn't delete it.
    let part = String::from_utf8(
        build_patch(
            &deleted,
            &Selection::new().with_line(0, 0),
            Rule::KeepUnselectedOld,
        )
        .unwrap()
        .text,
    )
    .unwrap();
    assert!(
        part.contains("--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1 @@\n-a\n b\n"),
        "{part}"
    );
}

#[test]
fn mode_changes_only_with_the_whole_file() {
    let mut d = file(vec![hunk(1, 1, &["-a", "+b"])]);
    d.new_mode = Some(0o100755);
    let whole = String::from_utf8(
        build_patch(&d, &Selection::all(&d), Rule::KeepUnselectedOld)
            .unwrap()
            .text,
    )
    .unwrap();
    assert!(whole.contains("old mode 100644\nnew mode 100755\n"));
    let mut d2 = d.clone();
    d2.hunks = vec![hunk(1, 1, &["-a", "+b", " c", "-d"])];
    let part = String::from_utf8(
        build_patch(
            &d2,
            &Selection::new().with_line(0, 3),
            Rule::KeepUnselectedOld,
        )
        .unwrap()
        .text,
    )
    .unwrap();
    assert!(!part.contains("mode"));
}

#[test]
fn errors_and_quoting() {
    let mut d = file(vec![hunk(1, 1, &["-a", "+b"])]);
    assert_eq!(
        build_patch(&d, &Selection::new(), Rule::KeepUnselectedOld),
        Err(PatchError::NothingSelected)
    );
    assert_eq!(
        build_patch(
            &d,
            &Selection::new().with_line(5, 5),
            Rule::KeepUnselectedOld
        ),
        Err(PatchError::NothingSelected)
    );
    d.new_path = Some(PathBuf::from("a \"q\"\tb.txt"));
    d.old_path = d.new_path.clone();
    let t = String::from_utf8(
        build_patch(&d, &Selection::all(&d), Rule::KeepUnselectedOld)
            .unwrap()
            .text,
    )
    .unwrap();
    assert!(t.contains("--- a/\"a \\\"q\\\"\\tb.txt\""), "{t}");
    d.binary = true;
    assert_eq!(
        build_patch(&d, &Selection::all(&d), Rule::KeepUnselectedOld),
        Err(PatchError::Binary)
    );
    // A regular file that became a symlink: whole file only.
    d.binary = false;
    d.old_mode = Some(0o100644);
    d.new_mode = Some(0o120000);
    assert!(!d.line_stageable());
    assert_eq!(
        build_patch(&d, &Selection::all(&d), Rule::KeepUnselectedOld),
        Err(PatchError::TypeChanged)
    );
    // Only the executable bit: still by line.
    d.new_mode = Some(0o100755);
    assert!(d.line_stageable());
}

#[test]
fn paths_are_quoted_as_git_quotes_them() {
    use std::path::Path;
    assert_eq!(super::quote(Path::new("src/café.rs")), "src/café.rs");
    assert_eq!(super::quote(Path::new("a\"b")), r#""a\"b""#);
    assert_eq!(super::quote(Path::new("tab\there")), r#""tab\there""#);
}

/// Unquoted, a non-UTF-8 name would be mangled and name another file.
#[cfg(unix)]
#[test]
fn a_non_utf8_path_is_quoted_byte_for_byte() {
    use std::os::unix::ffi::OsStrExt;
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(b"caf\xe9.txt"));
    assert_eq!(super::quote(path), r#""caf\351.txt""#);
}
