//! A file's history, following renames. gix has no rename-following log,
//! so this reads `git log --follow`.

use std::path::{Path, PathBuf};

use ferris_core::{ChangeKind, CommitSummary, FileCommit, GitError, Oid, Result, Signature, Time};

use crate::repository::Repository;

/// Record start, then fields: id, parents, author name, email, date,
/// committer name, email, date, subject. Dates are raw (`<secs> <+hhmm>`).
pub(crate) const FORMAT: &str =
    "--format=%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%ad%x1f%cn%x1f%ce%x1f%cd%x1f%s";

impl Repository {
    /// The commits that changed `path`, newest first, following it back
    /// through renames. Each carries the file's path in that commit.
    pub fn file_log(&self, path: &Path) -> Result<Vec<FileCommit>> {
        let out = self.cli.run([
            std::ffi::OsStr::new("--literal-pathspecs"),
            "log".as_ref(),
            // log.showSignature would print signature text before records.
            "--no-show-signature".as_ref(),
            "--follow".as_ref(),
            "-z".as_ref(),
            "--name-status".as_ref(),
            "--date=raw".as_ref(),
            "--no-color".as_ref(),
            FORMAT.as_ref(),
            "--".as_ref(),
            path.as_os_str(),
        ])?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        parse(&String::from_utf8_lossy(&out.stdout))
    }
}

fn bad(what: &str) -> GitError {
    GitError::Other {
        command: "git log --follow".to_owned(),
        stderr: format!("unexpected output: {what}"),
    }
}

fn parse(text: &str) -> Result<Vec<FileCommit>> {
    text.split('\x1e')
        .filter(|r| !r.is_empty())
        .map(parse_record)
        .collect::<Result<Vec<_>>>()
        .map(|v| v.into_iter().flatten().collect())
}

/// A commit as `FORMAT` prints it (without the leading record mark).
pub(crate) fn parse_header(header: &str) -> Result<CommitSummary> {
    let header = header.trim_end_matches(['\0', '\n']);
    let f: Vec<&str> = header.splitn(9, '\x1f').collect();
    let [id, parents, an, ae, ad, cn, ce, cd, subject] = f[..] else {
        return Err(bad("commit header"));
    };
    let oid = |hex: &str| Oid::from_hex(hex.as_bytes()).map_err(|_| bad("commit id"));
    Ok(CommitSummary {
        id: oid(id)?,
        parents: parents.split_whitespace().map(oid).collect::<Result<_>>()?,
        author: signature(an, ae, ad),
        committer: signature(cn, ce, cd),
        summary: subject.to_owned(),
    })
}

/// One commit; `None` when it lists no change to the file (a merge).
fn parse_record(record: &str) -> Result<Option<FileCommit>> {
    let (header, changes) = record.split_once("\0\n").unwrap_or((record, ""));
    let summary = parse_header(header)?;
    let mut fields = changes.split('\0').filter(|s| !s.is_empty());
    let Some(status) = fields.next() else {
        return Ok(None);
    };
    let mut next_path = || fields.next().map(PathBuf::from).ok_or_else(|| bad("path"));
    let (path, change) = match status.as_bytes().first() {
        Some(b'R') | Some(b'C') => {
            let from = next_path()?;
            let to = next_path()?;
            let change = if status.starts_with('R') {
                ChangeKind::Renamed { from }
            } else {
                ChangeKind::Copied { from }
            };
            (to, change)
        }
        Some(b'A') => (next_path()?, ChangeKind::Added),
        Some(b'D') => (next_path()?, ChangeKind::Deleted),
        Some(b'T') => (next_path()?, ChangeKind::TypeChanged),
        _ => (next_path()?, ChangeKind::Modified),
    };
    Ok(Some(FileCommit {
        summary,
        path,
        change,
    }))
}

/// `<seconds> <+hhmm>` as git prints `--date=raw`.
fn signature(name: &str, email: &str, raw: &str) -> Signature {
    let mut parts = raw.split_whitespace();
    let seconds = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let offset = parts
        .next()
        .and_then(|z| {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let digits = z.get(1..5)?;
            let (h, m): (i32, i32) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
            Some(sign * (h * 3600 + m * 60))
        })
        .unwrap_or(0);
    Signature {
        name: name.to_owned(),
        email: email.to_owned(),
        time: Time { seconds, offset },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GitEnv;

    #[test]
    fn follows_a_file_back_through_a_rename() {
        let fx = ferris_testutil::fixture("linear");
        let long: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let write = |name: &str, body: &str| std::fs::write(fx.path().join(name), body).unwrap();
        write("a.txt", &long);
        fx.git(&["add", "a.txt"]);
        fx.git(&["commit", "-qm", "add a"]);
        write("a.txt", &format!("{long}more\n"));
        fx.git(&["commit", "-qam", "edit a"]);
        fx.git(&["mv", "a.txt", "b c.txt"]);
        write("b c.txt", &format!("{long}more\nand more\n"));
        fx.git(&["commit", "-qam", "move a"]);
        write("other.txt", "x\n");
        fx.git(&["add", "other.txt"]);
        fx.git(&["commit", "-qm", "unrelated"]);

        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let log = repo.file_log(Path::new("b c.txt")).unwrap();
        let got: Vec<String> = log
            .iter()
            .map(|c| format!("{} {} {:?}", c.summary.summary, c.path.display(), c.change))
            .collect();
        assert_eq!(
            got,
            [
                "move a b c.txt Renamed { from: \"a.txt\" }",
                "edit a a.txt Modified",
                "add a a.txt Added",
            ]
        );
        // Ids and authors as git has them.
        let ids = fx.git(&["log", "--follow", "--format=%H", "--", "b c.txt"]);
        let ours: Vec<String> = log.iter().map(|c| c.summary.id.to_string()).collect();
        assert_eq!(ours.join("\n"), ids);
        assert_eq!(
            log[0].summary.author.time.seconds.to_string(),
            fx.git(&["log", "-1", "--format=%at", "--", "b c.txt"])
        );
        assert_eq!(log[0].summary.parents.len(), 1);
    }

    #[test]
    fn a_path_git_has_never_seen_has_no_history() {
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        assert!(repo.file_log(Path::new("nope*.txt")).unwrap().is_empty());
    }

    #[test]
    fn offsets_parse_both_ways() {
        assert_eq!(signature("a", "b", "100 +0130").time.offset, 5400);
        assert_eq!(signature("a", "b", "100 -0800").time.offset, -28800);
    }
}
