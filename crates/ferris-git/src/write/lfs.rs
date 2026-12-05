//! Git LFS: which patterns go through LFS (lines in the top-level
//! .gitattributes, written here as `git lfs track` writes them, so this
//! part works without git-lfs installed), and which files match them.

use std::collections::HashSet;
use std::path::PathBuf;

use ferris_core::{GitError, Result};

use crate::cli::Request;
use crate::errors::classify;
use crate::repository::Repository;
use crate::write::op::{GitOp, OpOutcome};

/// The attributes `git lfs track` gives a pattern.
pub const LFS_ATTRIBUTES: &str = "filter=lfs diff=lfs merge=lfs -text";

/// A pattern as .gitattributes needs it: spaces can't appear raw (they
/// separate attributes), so git-lfs writes them as `[[:space:]]`; a leading
/// `#` would start a comment.
pub fn escape_pattern(pattern: &str) -> String {
    let escaped = pattern.trim().replace(' ', "[[:space:]]");
    match escaped.strip_prefix('#') {
        Some(rest) => format!("\\#{rest}"),
        None => escaped,
    }
}

fn unescape_pattern(written: &str) -> String {
    let plain = written.replace("[[:space:]]", " ");
    match plain.strip_prefix("\\#") {
        Some(rest) => format!("#{rest}"),
        None => plain,
    }
}

/// The pattern of a .gitattributes line that sends files through LFS.
fn lfs_line_pattern(line: &str) -> Option<&str> {
    let mut fields = line.split_whitespace();
    let pattern = fields.next().filter(|p| !p.starts_with('#'))?;
    fields.any(|f| f == "filter=lfs").then_some(pattern)
}

impl Repository {
    fn gitattributes(&self) -> Result<(PathBuf, String)> {
        let file = self.require_workdir()?.join(".gitattributes");
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(GitError::Other {
                    command: "read .gitattributes".to_owned(),
                    stderr: e.to_string(),
                });
            }
        };
        Ok((file, text))
    }

    /// The patterns the top-level .gitattributes sends through LFS, as a
    /// person would type them.
    pub fn lfs_patterns(&self) -> Result<Vec<String>> {
        let (_, text) = self.gitattributes()?;
        Ok(text
            .lines()
            .filter_map(lfs_line_pattern)
            .map(unescape_pattern)
            .collect())
    }

    /// Which of `paths` git hands to the LFS filter.
    pub fn lfs_paths(&self, paths: &[PathBuf]) -> Result<HashSet<PathBuf>> {
        if paths.is_empty() {
            return Ok(HashSet::new());
        }
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_os_str().as_encoded_bytes());
            input.push(0);
        }
        let out = self
            .cli
            .run_with(Request::new(["check-attr", "-z", "--stdin", "filter"]).stdin(input))?;
        if !out.success() {
            return Err(classify(&out));
        }
        // NUL-separated triples: path, attribute, value.
        let fields: Vec<&[u8]> = out.stdout.split(|b| *b == 0).collect();
        Ok(fields
            .chunks(3)
            .filter(|c| c.len() == 3 && c[2] == b"lfs")
            .map(|c| PathBuf::from(String::from_utf8_lossy(c[0]).into_owned()))
            .collect())
    }

    /// Track (`add`) or untrack `pattern` in the top-level .gitattributes.
    /// Nothing is staged, as with `git lfs track`.
    pub(crate) fn lfs_track(&self, op: &GitOp, pattern: &str, add: bool) -> Result<OpOutcome> {
        let started = std::time::Instant::now();
        let fail = |stderr: String| GitError::Other {
            command: op.command_line(),
            stderr,
        };
        if pattern.trim().is_empty() || pattern.contains('\n') {
            return Err(fail("the pattern must be one line".to_owned()));
        }
        let written = escape_pattern(pattern);
        let (file, text) = self.gitattributes()?;
        let is_it = |line: &str| lfs_line_pattern(line) == Some(written.as_str());
        let next = if add {
            if text.lines().any(is_it) {
                None
            } else {
                let mut next = text.clone();
                if !next.is_empty() && !next.ends_with('\n') {
                    next.push('\n');
                }
                next.push_str(&format!("{written} {LFS_ATTRIBUTES}\n"));
                Some(next)
            }
        } else {
            let kept: Vec<&str> = text.split_inclusive('\n').filter(|l| !is_it(l)).collect();
            if kept.len() == text.split_inclusive('\n').count() {
                return Err(fail(format!("{pattern} isn't tracked by LFS here")));
            }
            Some(kept.concat())
        };
        if let Some(next) = next {
            std::fs::write(&file, next)
                .map_err(|e| fail(format!("couldn't write .gitattributes: {e}")))?;
        }
        Ok(OpOutcome {
            command_line: op.command_line(),
            stdout: String::new(),
            stderr: String::new(),
            duration: started.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{escape_pattern, lfs_line_pattern, unescape_pattern};

    #[test]
    fn patterns_are_written_as_git_lfs_writes_them() {
        assert_eq!(escape_pattern("*.psd"), "*.psd");
        assert_eq!(
            escape_pattern("art/big file.png"),
            "art/big[[:space:]]file.png"
        );
        assert_eq!(escape_pattern("#tag.bin"), "\\#tag.bin");
        for p in ["*.psd", "art/big file.png", "#tag.bin"] {
            assert_eq!(unescape_pattern(&escape_pattern(p)), p);
        }
        assert_eq!(
            lfs_line_pattern("*.psd filter=lfs diff=lfs merge=lfs -text"),
            Some("*.psd")
        );
        assert_eq!(lfs_line_pattern("*.txt text eol=lf"), None);
        assert_eq!(lfs_line_pattern("# *.psd filter=lfs"), None);
    }

    #[test]
    fn tracking_writes_gitattributes_and_files_match_it() {
        use std::path::PathBuf;

        use crate::{GitEnv, GitOp, OpContext, Repository};

        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let attrs = fx.path().join(".gitattributes");
        std::fs::write(&attrs, "*.txt text eol=lf").unwrap();
        let run = |op: GitOp| repo.run_op(&op, &OpContext::default());
        for pattern in ["*.psd", "art/big file.png", "*.psd"] {
            run(GitOp::LfsTrack {
                pattern: pattern.into(),
            })
            .unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&attrs).unwrap(),
            "*.txt text eol=lf\n\
             *.psd filter=lfs diff=lfs merge=lfs -text\n\
             art/big[[:space:]]file.png filter=lfs diff=lfs merge=lfs -text\n"
        );
        assert_eq!(repo.lfs_patterns().unwrap(), ["*.psd", "art/big file.png"]);

        // Matches as git itself reads the attributes.
        let paths: Vec<PathBuf> = ["a.psd", "art/big file.png", "b.txt", "art/big.png"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let lfs = repo.lfs_paths(&paths).unwrap();
        for path in &paths {
            let git = fx.git(&["check-attr", "filter", "--", path.to_str().unwrap()]);
            assert_eq!(lfs.contains(path), git.ends_with(": filter: lfs"), "{git}");
        }
        assert_eq!(lfs.len(), 2);
        // Nothing staged: as with `git lfs track`.
        assert_eq!(fx.git(&["diff", "--cached", "--name-only"]), "");

        run(GitOp::LfsUntrack {
            pattern: "*.psd".into(),
        })
        .unwrap();
        assert_eq!(repo.lfs_patterns().unwrap(), ["art/big file.png"]);
        assert!(
            std::fs::read_to_string(&attrs)
                .unwrap()
                .starts_with("*.txt text eol=lf\n"),
            "other lines are kept"
        );
        assert!(
            run(GitOp::LfsUntrack {
                pattern: "*.psd".into()
            })
            .is_err()
        );
    }

    /// Without git-lfs the network ops say so plainly. Where it is installed
    /// (CI), this repository has no LFS remote, so pull just fails.
    #[test]
    fn lfs_ops_need_git_lfs() {
        use crate::{GitEnv, GitOp, OpContext, Repository};
        use ferris_core::GitError;

        let fx = ferris_testutil::fixture("linear");
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        let installed = fx.git_try(&["lfs", "version"]);
        let pulled = repo.run_op(&GitOp::LfsPull, &OpContext::default());
        if !installed {
            assert!(
                matches!(pulled, Err(GitError::LfsNotInstalled)),
                "{pulled:?}"
            );
        }
    }
}
