//! History search: `git log` with one filter, over every branch.

use std::ffi::OsString;

use ferris_core::{CommitSummary, Oid, Result, SearchMode};

use super::file_log::{FORMAT, parse_header};
use crate::repository::Repository;

/// Results stop here; the screen says when the list is cut short.
pub const SEARCH_LIMIT: usize = 500;

impl Repository {
    /// The commit `text` names: a full or short id, a branch, a tag, or
    /// other revision syntax (`HEAD~2`). `None` when it names nothing or
    /// a short id is ambiguous.
    pub fn resolve_commit(&self, text: &str) -> Result<Option<Oid>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let out = self.cli.run([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{text}^{{commit}}"),
        ])?;
        if !out.success() {
            return Ok(None);
        }
        Ok(Oid::from_hex(out.stdout_str().trim().as_bytes()).ok())
    }

    /// Commits on any branch matching `text` as `mode` says, newest first,
    /// at most `SEARCH_LIMIT + 1` (one more than shown, to tell a full list
    /// from a cut one). Empty text finds nothing.
    pub fn search(
        &self,
        mode: SearchMode,
        text: &str,
        include_remotes: bool,
    ) -> Result<Vec<CommitSummary>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut args: Vec<OsString> = [
            "log",
            "--no-show-signature",
            "-z",
            "--date=raw",
            "--no-color",
            FORMAT,
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        match mode {
            SearchMode::Commit => {
                // Only hex: anything else would be read as revision syntax.
                if !text.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Ok(Vec::new());
                }
                let Some(id) = self.resolve_commit(text)? else {
                    return Ok(Vec::new());
                };
                args.extend(["-1".into(), "--no-walk".into(), id.to_string().into()]);
            }
            _ => {
                // What History walks, so every result has a row to jump
                // to: not `--all`, which takes in the stash, notes,
                // `git maintenance`'s prefetch refs, `refs/original` and
                // hidden remotes. (HEAD may not exist yet.)
                args.extend(["--branches".into(), "--tags".into()]);
                if include_remotes {
                    args.push("--remotes".into());
                }
                args.extend([
                    "--ignore-missing".into(),
                    "HEAD".into(),
                    format!("-n{}", SEARCH_LIMIT + 1).into(),
                ]);
                match mode {
                    SearchMode::Message => {
                        args.extend(["-i".into(), "-F".into(), format!("--grep={text}").into()])
                    }
                    SearchMode::Author => {
                        args.extend(["-i".into(), "-F".into(), format!("--author={text}").into()])
                    }
                    SearchMode::Content => args.push(format!("-S{text}").into()),
                    SearchMode::Path => args.extend(["--".into(), text.into()]),
                    SearchMode::Commit => {}
                }
            }
        }
        let out = self.cli.run(args)?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        String::from_utf8_lossy(&out.stdout)
            .split('\x1e')
            .filter(|r| !r.trim_matches(['\0', '\n']).is_empty())
            .map(parse_header)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GitEnv;

    #[test]
    fn names_resolve_to_commits() {
        let fx = ferris_testutil::fixture("linear");
        fx.git(&["tag", "-a", "-m", "v", "v1", "HEAD~1"]);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let id = |rev: &str| repo.resolve_commit(rev).unwrap().map(|o| o.to_string());
        let head = fx.git(&["rev-parse", "HEAD"]);
        assert_eq!(id(&head[..7]), Some(head.clone()));
        assert_eq!(id(&fx.git(&["branch", "--show-current"])), Some(head));
        assert_eq!(
            id(" v1 "),
            Some(fx.git(&["rev-parse", "HEAD~1"])),
            "an annotated tag peels"
        );
        assert_eq!(id("no-such-thing"), None);
        assert_eq!(id("--all"), None, "never an option");
        assert_eq!(id(""), None);
    }

    #[test]
    fn each_mode_finds_what_git_log_finds() {
        let fx = ferris_testutil::fixture("linear");
        std::fs::write(fx.path().join("src.rs"), "fn needle() {}\n").unwrap();
        fx.git(&["add", "src.rs"]);
        fx.git(&[
            "-c",
            "user.name=Grace Hopper",
            "-c",
            "user.email=grace@navy.mil",
            "commit",
            "-qm",
            "Add the NEEDLE function",
            "--author=Grace Hopper <grace@navy.mil>",
        ]);
        let needle = fx.git(&["rev-parse", "HEAD"]);
        // On another branch, so only --all finds it.
        fx.git(&["checkout", "-qb", "side"]);
        std::fs::write(fx.path().join("notes.md"), "needle\n").unwrap();
        fx.git(&["add", "notes.md"]);
        fx.git(&["commit", "-qm", "notes"]);
        let notes = fx.git(&["rev-parse", "HEAD"]);
        fx.git(&["checkout", "-q", "-"]);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let ids = |mode, text: &str| -> Vec<String> {
            repo.search(mode, text, true)
                .unwrap()
                .into_iter()
                .map(|c| c.id.to_string())
                .collect()
        };
        assert_eq!(
            ids(SearchMode::Message, "needle"),
            std::slice::from_ref(&needle)
        );
        assert_eq!(
            ids(SearchMode::Author, "GRACE"),
            std::slice::from_ref(&needle)
        );
        assert_eq!(
            ids(SearchMode::Commit, &needle[..8]),
            std::slice::from_ref(&needle)
        );
        assert_eq!(ids(SearchMode::Path, "*.md"), std::slice::from_ref(&notes));
        // Both, in git's own order (the fixture's dates tie).
        let git_order = fx.git(&["log", "--all", "-Sneedle", "--format=%H"]);
        assert_eq!(ids(SearchMode::Content, "needle").join("\n"), git_order);
        assert_eq!(git_order.lines().count(), 2);
        // A stash's commits ("WIP on main") have no row in History.
        std::fs::write(fx.path().join("src.rs"), "changed\n").unwrap();
        fx.git(&["stash", "-q"]);
        assert!(ids(SearchMode::Message, "WIP on").is_empty(), "no stash");
        // Nothing, rather than an error, for text git can't match.
        assert!(ids(SearchMode::Commit, "HEAD~1").is_empty());
        assert!(ids(SearchMode::Commit, "ffffffff").is_empty());
        assert!(ids(SearchMode::Message, "  ").is_empty());
        // Regex characters are plain text.
        assert!(ids(SearchMode::Message, "N.EDLE").is_empty());
        let found = repo.search(SearchMode::Message, "needle", true).unwrap();
        assert_eq!(found[0].summary, "Add the NEEDLE function");
        assert_eq!(found[0].author.name, "Grace Hopper");
        // A commit only a hidden ref has (`git maintenance` prefetch, or a
        // remote while History hides remotes) has no row: not found.
        fx.git(&["update-ref", "refs/prefetch/remotes/origin/x", &notes]);
        fx.git(&["update-ref", "refs/remotes/origin/y", &notes]);
        fx.git(&["branch", "-qD", "side"]);
        assert!(
            repo.search(SearchMode::Path, "*.md", false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            repo.search(SearchMode::Path, "*.md", true).unwrap().len(),
            1
        );
    }
}
