use ferris_core::{
    CommitDetail, CommitSummary, DiffSpec, FileChange, GitError, Oid, RepoSettings, Result,
};

use crate::read::diff::describe;

use crate::read::log::{signature, to_parents};
use crate::repository::Repository;

impl Repository {
    /// The configured remotes' names, as `git remote` lists them (a remote
    /// with no branches fetched yet is included).
    pub fn remotes(&self) -> Result<Vec<String>> {
        let out = self.cli.run(["remote"])?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        Ok(out.stdout_str().lines().map(str::to_owned).collect())
    }

    /// Repository Settings: the remotes with their URLs, and `user.name` /
    /// `user.email` from this repository's config and from outside it.
    pub fn repo_settings(&self) -> Result<RepoSettings> {
        // Exit 1 means "not set"; anything else is a real failure.
        let get = |args: &[&str]| -> Result<Vec<String>> {
            let mut all = vec!["config", "-z"];
            all.extend_from_slice(args);
            let out = self.cli.run(all)?;
            match out.exit_code {
                Some(0) => Ok(out
                    .stdout_str()
                    .split('\0')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()),
                Some(1) => Ok(Vec::new()),
                _ => Err(crate::errors::classify(&out)),
            }
        };
        let one = |scope: &str, key: &str| -> Result<Option<String>> {
            Ok(get(&[scope, "--get", key])?.pop())
        };
        let inherited = |key: &str| -> Result<Option<String>> {
            Ok(match one("--global", key)? {
                Some(v) => Some(v),
                None => one("--system", key)?,
            })
        };
        // `-z --get-regexp` prints `key\nvalue` per entry.
        let remotes = get(&["--local", "--get-regexp", r"^remote\..*\.url$"])?
            .into_iter()
            .filter_map(|entry| {
                let (key, url) = entry.split_once('\n')?;
                let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
                Some((name.to_owned(), url.to_owned()))
            })
            .collect();
        Ok(RepoSettings {
            remotes,
            name: one("--local", "user.name")?,
            email: one("--local", "user.email")?,
            inherited_name: inherited("user.name")?,
            inherited_email: inherited("user.email")?,
            lfs_patterns: self.lfs_patterns()?,
        })
    }

    /// The text of the file `commit.template` names, without its comment
    /// lines; `None` when unset. A file that can't be read is an error (the
    /// caller logs it and starts the form empty).
    pub fn commit_template(&self) -> Result<Option<String>> {
        let out = self
            .cli
            .run(["config", "--path", "--get", "commit.template"])?;
        let path = match out.exit_code {
            Some(0) => out.stdout_str().trim_end_matches(['\n', '\r']).to_owned(),
            Some(1) => return Ok(None),
            _ => return Err(crate::errors::classify(&out)),
        };
        if path.is_empty() {
            return Ok(None);
        }
        // git reads a relative path from the top of the work tree.
        let path = std::path::PathBuf::from(path);
        let path = match self.workdir() {
            Some(top) if path.is_relative() => top.join(path),
            _ => path,
        };
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                return Err(GitError::Other {
                    command: format!("read commit.template {}", path.display()),
                    stderr: e.to_string(),
                });
            }
        };
        Ok(Some(strip_template(&text)))
    }

    /// HEAD's full message, to fill the editor when amending. `None` before
    /// the first commit.
    pub fn head_message(&self) -> Result<Option<String>> {
        let repo = self.local();
        match repo.head_commit() {
            Ok(commit) => Ok(Some(crate::read::log::message_of(&commit))),
            Err(_) if repo.head().is_ok_and(|h| h.is_unborn()) => Ok(None),
            Err(e) => Err(crate::repository::other("read HEAD", e)),
        }
    }

    /// Who commits here: `user.name` and `user.email` as git resolves them
    /// (config and the `GIT_COMMITTER_*` environment). `None` when either is
    /// unset, which makes `git commit` fail.
    pub fn identity(&self) -> Option<(String, String)> {
        let repo = self.local();
        let sig = repo.committer()?.ok()?;
        let (name, email) = (sig.name.to_string(), sig.email.to_string());
        (!name.is_empty() && !email.is_empty()).then_some((name, email))
    }

    /// Whether `pull.rebase`, `pull.ff` or the current branch's
    /// `branch.<name>.rebase` is set. When none is, a plain `git pull` on
    /// diverged branches refuses and asks how to reconcile them.
    pub fn pull_is_configured(&self) -> bool {
        let repo = self.local();
        let config = repo.config_snapshot();
        let branch = repo
            .head_name()
            .ok()
            .flatten()
            .map(|n| n.shorten().to_string());
        ["pull.rebase", "pull.ff"]
            .into_iter()
            .map(str::to_owned)
            .chain(branch.map(|b| format!("branch.{b}.rebase")))
            .any(|key| config.string(key.as_str()).is_some())
    }

    /// One commit's full message, without the tree diff `commit` does.
    pub fn message(&self, id: Oid) -> Result<String> {
        let repo = self.local();
        let commit = crate::repository::find_commit(&repo, id)?;
        Ok(commit.message_raw_sloppy().to_string())
    }

    /// Full message and changed files for one commit. Changes are against the
    /// first parent (the root commit diffs against the empty tree), with rename
    /// detection as configured for the repository (`diff.renames`, default on).
    pub fn commit(&self, id: Oid) -> Result<CommitDetail> {
        let repo = self.local();
        let commit = crate::repository::find_commit(&repo, id)?;
        // None at a shallow clone's boundary, as git shows it.
        let parents = crate::repository::parent_ids(&repo, &commit);
        let message = crate::read::log::message_of(&commit);
        let summary = CommitSummary {
            id,
            parents: to_parents(parents.iter().copied()),
            author: signature(commit.author()),
            committer: signature(commit.committer()),
            summary: crate::read::log::summary_of(&commit),
        };

        let mut files: Vec<FileChange> = self
            .changes(&repo, &DiffSpec::Commit(id))?
            .into_iter()
            .filter_map(describe)
            .map(|d| FileChange {
                path: d.path(),
                status: d.status,
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(CommitDetail {
            summary,
            message,
            changes: files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferris_core::{ChangeKind, GitError};

    /// git converts a Latin-1 message (the `encoding` header) for display,
    /// and amending must not turn its accents into U+FFFD.
    #[test]
    fn latin1_messages_read_as_git_shows_them() {
        let fx = ferris_testutil::fixture("linear");
        let msg = fx.path().join("msg.txt");
        std::fs::write(&msg, b"Caf\xe9 au lait\n\nCr\xe8me.\n").unwrap();
        fx.git(&[
            "-c",
            "i18n.commitEncoding=ISO-8859-1",
            "commit",
            "-q",
            "--allow-empty",
            "-F",
            msg.to_str().unwrap(),
        ]);
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let id = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
        let detail = repo.commit(id).unwrap();
        assert_eq!(detail.summary.summary, "Café au lait");
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Café au lait");
        assert_eq!(
            repo.head_message().unwrap().as_deref(),
            Some("Café au lait\n\nCrème.\n")
        );
    }

    /// Our change list in `git show --name-status` form.
    fn name_status(d: &CommitDetail) -> Vec<String> {
        d.changes
            .iter()
            .map(|c| match &c.status {
                ChangeKind::Added => format!("A\t{}", c.path.display()),
                ChangeKind::Deleted => format!("D\t{}", c.path.display()),
                ChangeKind::Modified => format!("M\t{}", c.path.display()),
                ChangeKind::TypeChanged => format!("T\t{}", c.path.display()),
                ChangeKind::Renamed { from } => {
                    format!("R\t{}\t{}", from.display(), c.path.display())
                }
                ChangeKind::Copied { from } => {
                    format!("C\t{}\t{}", from.display(), c.path.display())
                }
            })
            .collect()
    }

    fn git_name_status(fx: &ferris_testutil::Fixture, rev: &str) -> Vec<String> {
        let out = fx.git(&[
            "-c",
            "core.quotePath=false",
            "show",
            "--first-parent",
            "--format=",
            "--name-status",
            "-M",
            rev,
        ]);
        let mut v: Vec<String> = out
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                // Normalise R100 / C075 similarity scores to the bare letter.
                let mut parts = l.splitn(2, '\t');
                let code = parts.next().unwrap_or_default();
                format!("{}\t{}", &code[..1], parts.next().unwrap_or_default())
            })
            .collect();
        v.sort_by(|a, b| a.rsplit('\t').next().cmp(&b.rsplit('\t').next()));
        v
    }

    #[test]
    fn changed_files_match_git_show() {
        for (name, revs) in [
            ("files", vec!["HEAD", "HEAD~1"]),
            ("branches", vec!["HEAD", "HEAD~1", "main~2"]),
            ("linear", vec!["HEAD", "HEAD~4"]),
        ] {
            let fx = ferris_testutil::fixture(name);
            let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
            for rev in revs {
                let id = Oid::from_hex(fx.git(&["rev-parse", rev]).as_bytes()).unwrap();
                let d = repo.commit(id).unwrap();
                assert_eq!(name_status(&d), git_name_status(&fx, rev), "{name} {rev}");
            }
        }
    }

    #[test]
    fn message_and_merge_parents() {
        let fx = ferris_testutil::fixture("branches");
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let merge = Oid::from_hex(fx.git(&["rev-parse", "v0.1.0^{commit}"]).as_bytes()).unwrap();
        let d = repo.commit(merge).unwrap();
        assert_eq!(d.summary.summary, "Merge branch 'feature/graph-lanes'");
        assert!(d.summary.is_merge());
        assert!(d.message.starts_with("Merge branch"));
        assert_eq!(
            repo.message(merge).unwrap(),
            d.message,
            "same message, no diff"
        );
    }

    #[test]
    fn unknown_commit_is_not_found() {
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let missing = Oid::from_hex(b"0123456789012345678901234567890123456789").unwrap();
        assert!(matches!(
            repo.commit(missing),
            Err(GitError::NotFound { .. })
        ));
    }

    #[test]
    fn pull_is_configured_follows_the_three_keys() {
        let fx = ferris_testutil::fixture("linear");
        let open = || Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let branch = fx.git(&["branch", "--show-current"]);
        let key = format!("branch.{}.rebase", branch.trim());
        for (k, v) in [
            ("pull.rebase", "false"),
            ("pull.ff", "only"),
            (key.as_str(), "true"),
        ] {
            fx.git(&["config", k, v]);
            assert!(open().pull_is_configured(), "{k} is set");
            fx.git(&["config", "--unset", k]);
        }
    }
}

/// A template as the form shows it: comment lines dropped (git drops them
/// from the message too) and trailing blank lines trimmed.
fn strip_template(text: &str) -> String {
    let kept: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    kept.join("\n").trim_end().to_owned()
}

#[cfg(test)]
mod template_tests {
    use crate::{GitEnv, Repository};

    #[test]
    fn the_template_fills_from_the_configured_file() {
        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        // An empty value turns off any template a global config sets.
        fx.git(&["config", "commit.template", ""]);
        assert_eq!(repo.commit_template().unwrap(), None);
        std::fs::write(
            fx.path().join(".gitmessage"),
            "PROJ-: \n\n# Why this change?\nWhy:\n\n# trailing comment\n\n",
        )
        .unwrap();
        // Relative to the work tree, as git reads it.
        fx.git(&["config", "commit.template", ".gitmessage"]);
        assert_eq!(
            repo.commit_template().unwrap().as_deref(),
            Some("PROJ-: \n\nWhy:")
        );
        fx.git(&["config", "commit.template", "missing.txt"]);
        assert!(repo.commit_template().is_err());
    }
}
