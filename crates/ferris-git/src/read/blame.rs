//! Who last changed each line: `git blame --porcelain`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ferris_core::{Blame, BlameCommit, BlameLine, GitError, Oid, Result, Signature, Time};

use crate::repository::Repository;

impl Repository {
    /// Blame `path` as of commit `rev`, or the working tree's version when
    /// `rev` is `None` (uncommitted lines get the all-zero id).
    pub fn blame(&self, path: &Path, rev: Option<Oid>) -> Result<Blame> {
        let rev = rev.map(|id| id.to_string());
        let mut args: Vec<&std::ffi::OsStr> = vec![
            "--literal-pathspecs".as_ref(),
            "blame".as_ref(),
            "--porcelain".as_ref(),
        ];
        if let Some(rev) = &rev {
            args.push(rev.as_ref());
        }
        args.push("--".as_ref());
        args.push(path.as_os_str());
        let out = self.cli.run(args)?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        parse(&String::from_utf8_lossy(&out.stdout))
    }
}

fn bad(what: &str) -> GitError {
    GitError::Other {
        command: "git blame --porcelain".to_owned(),
        stderr: format!("unexpected output: {what}"),
    }
}

#[derive(Default)]
struct Fields {
    name: String,
    email: String,
    seconds: i64,
    tz: String,
    summary: String,
    path: PathBuf,
    previous: Option<(Oid, PathBuf)>,
}

fn parse(text: &str) -> Result<Blame> {
    let mut blame = Blame::default();
    let mut index: HashMap<Oid, usize> = HashMap::new();
    // The commit of the group being read, its headers so far, and its line.
    let mut current: Option<(Oid, u32)> = None;
    let mut fields = Fields::default();
    for row in text.split('\n') {
        if let Some(code) = row.strip_prefix('\t') {
            let (id, line) = current.take().ok_or_else(|| bad("line before header"))?;
            let commit = match index.get(&id) {
                Some(&ix) => ix,
                None => {
                    let f = std::mem::take(&mut fields);
                    blame.commits.push(BlameCommit {
                        id,
                        author: Signature {
                            name: f.name,
                            email: f.email.trim_matches(['<', '>']).to_owned(),
                            time: Time {
                                seconds: f.seconds,
                                offset: offset(&f.tz),
                            },
                        },
                        summary: f.summary,
                        path: f.path,
                        previous: f.previous,
                    });
                    index.insert(id, blame.commits.len() - 1);
                    blame.commits.len() - 1
                }
            };
            blame.lines.push(BlameLine {
                commit,
                line,
                text: code.to_owned(),
            });
            continue;
        }
        if row.is_empty() {
            continue;
        }
        if current.is_none() {
            // `<id> <orig line> <final line> [<group size>]`
            let mut parts = row.split(' ');
            let id = parts
                .next()
                .and_then(|h| Oid::from_hex(h.as_bytes()).ok())
                .ok_or_else(|| bad("commit id"))?;
            let line = parts
                .nth(1)
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| bad("line number"))?;
            current = Some((id, line));
            continue;
        }
        let (key, value) = row.split_once(' ').unwrap_or((row, ""));
        match key {
            "author" => fields.name = value.to_owned(),
            "author-mail" => fields.email = value.to_owned(),
            "author-time" => fields.seconds = value.parse().unwrap_or(0),
            "author-tz" => fields.tz = value.to_owned(),
            "summary" => fields.summary = value.to_owned(),
            "filename" => fields.path = unquote(value),
            "previous" => {
                fields.previous = value.split_once(' ').and_then(|(id, path)| {
                    Some((Oid::from_hex(id.as_bytes()).ok()?, unquote(path)))
                })
            }
            _ => {}
        }
    }
    Ok(blame)
}

/// A path as blame prints it: C-quoted when it holds `"`, `\\`, a tab, a
/// newline or another control character, even with `core.quotePath=false`.
fn unquote(text: &str) -> PathBuf {
    let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
        return PathBuf::from(text);
    };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.bytes().peekable();
    while let Some(b) = chars.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        match chars.next() {
            Some(b'n') => bytes.push(b'\n'),
            Some(b't') => bytes.push(b'\t'),
            Some(b'r') => bytes.push(b'\r'),
            Some(b'a') => bytes.push(7),
            Some(b'b') => bytes.push(8),
            Some(b'f') => bytes.push(12),
            Some(b'v') => bytes.push(11),
            Some(d @ b'0'..=b'7') => {
                let mut n = u32::from(d - b'0');
                for _ in 0..2 {
                    match chars.peek() {
                        Some(&d @ b'0'..=b'7') => {
                            n = n * 8 + u32::from(d - b'0');
                            chars.next();
                        }
                        _ => break,
                    }
                }
                bytes.push(u8::try_from(n).unwrap_or(b'?'));
            }
            Some(other) => bytes.push(other),
            None => bytes.push(b'\\'),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// `+hhmm` / `-hhmm` in seconds.
fn offset(tz: &str) -> i32 {
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let Some(digits) = tz.get(1..5) else {
        return 0;
    };
    let h: i32 = digits[..2].parse().unwrap_or(0);
    let m: i32 = digits[2..].parse().unwrap_or(0);
    sign * (h * 3600 + m * 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GitEnv;

    #[test]
    fn quoted_paths_are_unquoted() {
        assert_eq!(unquote("plain name.txt"), PathBuf::from("plain name.txt"));
        assert_eq!(unquote(r#""q\"t.txt""#), PathBuf::from("q\"t.txt"));
        assert_eq!(unquote(r#""a\tb\\c""#), PathBuf::from("a\tb\\c"));
        assert_eq!(unquote(r#""caf\303\251""#), PathBuf::from("café"));
    }

    #[test]
    fn blames_each_line_as_git_does() {
        let fx = ferris_testutil::fixture("linear");
        let write = |body: &str| std::fs::write(fx.path().join("b.txt"), body).unwrap();
        write("one\ntwo\nthree\n");
        fx.git(&["add", "b.txt"]);
        fx.git(&["commit", "-qm", "first"]);
        let first = fx.git(&["rev-parse", "HEAD"]);
        write("one\nTWO\nthree\n");
        fx.git(&["commit", "-qam", "second"]);
        let second = fx.git(&["rev-parse", "HEAD"]);
        write("one\nTWO\nthree\nlocal\n");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();

        let blame = repo.blame(Path::new("b.txt"), None).unwrap();
        let rows: Vec<String> = blame
            .lines
            .iter()
            .map(|l| {
                let c = &blame.commits[l.commit];
                let who = if c.id.is_null() {
                    "local".to_owned()
                } else {
                    c.summary.clone()
                };
                format!("{} {} {}", l.line, who, l.text)
            })
            .collect();
        assert_eq!(
            rows,
            [
                "1 first one",
                "2 second TWO",
                "3 first three",
                "4 local local"
            ]
        );
        // Each line's commit, as git's own blame has it.
        let git_ids: Vec<String> = fx
            .git(&["blame", "--porcelain", "--", "b.txt"])
            .lines()
            .filter(|l| l.len() > 40 && !l.starts_with('\t') && l.as_bytes()[40] == b' ')
            .map(|l| l[..40].to_owned())
            .collect();
        let ours: Vec<String> = blame
            .lines
            .iter()
            .map(|l| blame.commits[l.commit].id.to_string())
            .collect();
        assert_eq!(ours, git_ids);
        let second_commit = blame
            .commits
            .iter()
            .find(|c| c.id == Oid::from_hex(second.as_bytes()).unwrap())
            .unwrap();
        assert_eq!(
            second_commit.previous,
            Some((Oid::from_hex(first.as_bytes()).unwrap(), "b.txt".into()))
        );

        // At a commit: the committed version only.
        let at = repo
            .blame(
                Path::new("b.txt"),
                Some(Oid::from_hex(first.as_bytes()).unwrap()),
            )
            .unwrap();
        assert_eq!(at.lines.len(), 3);
        assert_eq!(at.commits.len(), 1);
        assert_eq!(
            at.commits[0].author.email,
            fx.git(&["log", "-1", "--format=%ae", &first])
        );
    }

    #[test]
    fn offsets() {
        assert_eq!(offset("+1100"), 39600);
        assert_eq!(offset("-0330"), -12600);
    }
}
