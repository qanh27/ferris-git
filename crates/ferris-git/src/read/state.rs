//! Which multi-step operation is in progress, from the files git leaves in
//! the git directory while one is (as `git status` reads them).

use std::path::Path;

use ferris_core::{RepoState, Result};

use crate::Repository;

/// A number git wrote to a one-line file, or `None`.
fn number(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// What `git_dir` shows is in progress. A rebase or `am` comes first: their
/// conflicts can leave other markers (like `CHERRY_PICK_HEAD`) behind too.
pub fn state_of(git_dir: &Path) -> RepoState {
    let merge_dir = git_dir.join("rebase-merge");
    if merge_dir.is_dir() {
        return RepoState::Rebasing {
            step: number(&merge_dir.join("msgnum")).unwrap_or(0),
            total: number(&merge_dir.join("end")).unwrap_or(0),
        };
    }
    let apply_dir = git_dir.join("rebase-apply");
    if apply_dir.is_dir() {
        if apply_dir.join("applying").exists() {
            return RepoState::ApplyingMailbox;
        }
        return RepoState::Rebasing {
            step: number(&apply_dir.join("next")).unwrap_or(0),
            total: number(&apply_dir.join("last")).unwrap_or(0),
        };
    }
    if git_dir.join("MERGE_HEAD").exists() {
        return RepoState::Merging;
    }
    if git_dir.join("CHERRY_PICK_HEAD").exists() {
        return RepoState::CherryPicking;
    }
    if git_dir.join("REVERT_HEAD").exists() {
        return RepoState::Reverting;
    }
    if git_dir.join("BISECT_LOG").exists() {
        return RepoState::Bisecting;
    }
    RepoState::Clean
}

impl Repository {
    /// The operation in progress, if any.
    pub fn state(&self) -> Result<RepoState> {
        Ok(state_of(self.git_dir()))
    }
}

#[cfg(test)]
mod tests {
    use ferris_core::RepoState;

    use crate::{GitEnv, Repository};

    fn state(fixture: &str) -> RepoState {
        let fx = ferris_testutil::fixture(fixture);
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        repo.state().unwrap()
    }

    #[test]
    fn each_fixture_state_is_detected() {
        for (fixture, want) in [
            ("linear", RepoState::Clean),
            ("conflict", RepoState::Merging),
            ("rebasing", RepoState::Rebasing { step: 2, total: 3 }),
            ("cherry-picking", RepoState::CherryPicking),
            ("reverting", RepoState::Reverting),
            ("bisecting", RepoState::Bisecting),
            ("applying-mailbox", RepoState::ApplyingMailbox),
        ] {
            assert_eq!(state(fixture), want, "{fixture}");
        }
    }

    #[test]
    fn an_apply_backend_rebase_counts_its_steps() {
        let fx = ferris_testutil::fixture("rebasing");
        fx.git(&["rebase", "--abort"]);
        assert!(
            !fx.git_try(&["rebase", "--apply", "main"]),
            "stops on the conflict"
        );
        let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
        assert_eq!(
            repo.state().unwrap(),
            RepoState::Rebasing { step: 2, total: 3 }
        );
        fx.git(&["rebase", "--abort"]);
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
    }
}
