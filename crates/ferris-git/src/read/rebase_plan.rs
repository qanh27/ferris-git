//! The commits an interactive rebase would replay, for its dialog.

use ferris_core::{Oid, RebaseCommit, Result};

use crate::read::file_log::{FORMAT, parse_header};
use crate::repository::Repository;

impl Repository {
    /// The commits after `base` on HEAD, oldest first (the order a rebase
    /// replays them). Merges are included so the caller can refuse: a
    /// plain `rebase -i` would flatten them.
    pub fn rebase_plan(&self, base: Oid) -> Result<Vec<RebaseCommit>> {
        let out = self.cli.run([
            "log",
            "--no-show-signature",
            "--reverse",
            "--topo-order",
            "--date=raw",
            "--no-color",
            &format!("{FORMAT}%x1d%B"),
            &format!("{base}..HEAD"),
        ])?;
        if !out.success() {
            return Err(crate::errors::classify(&out));
        }
        String::from_utf8_lossy(&out.stdout)
            .split('\x1e')
            .filter(|r| !r.trim().is_empty())
            .map(|record| {
                let (header, message) = record.split_once('\x1d').unwrap_or((record, ""));
                Ok(RebaseCommit {
                    summary: parse_header(header)?,
                    message: message.trim_end().to_owned(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::repository::Repository;

    #[test]
    fn lists_the_commits_after_base_oldest_first() {
        let fx = ferris_testutil::fixture("linear");
        let base = fx.git(&["rev-parse", "HEAD~2"]);
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let plan = repo
            .rebase_plan(ferris_core::Oid::from_hex(base.as_bytes()).unwrap())
            .unwrap();
        let ids: Vec<String> = plan.iter().map(|c| c.summary.id.to_string()).collect();
        assert_eq!(
            ids,
            [
                fx.git(&["rev-parse", "HEAD~1"]),
                fx.git(&["rev-parse", "HEAD"])
            ]
        );
        assert_eq!(
            plan[1].summary.summary,
            fx.git(&["log", "-1", "--format=%s"])
        );
        assert_eq!(plan[1].message, fx.git(&["log", "-1", "--format=%B"]));
    }
}
