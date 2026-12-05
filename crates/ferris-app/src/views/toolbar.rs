//! When each toolbar action is available, why not when it isn't, and the
//! Pull/Push count badges. Pure, from what the repository tab knows.

use ferris_core::{Head, RepoState};

/// What the toolbar needs to know about the open repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoFacts {
    pub head: Option<Head>,
    /// The current branch's upstream: (`origin/main`, ahead, behind).
    pub upstream: Option<(String, u32, u32)>,
    pub remotes: Vec<String>,
    pub changes: usize,
    /// A merge, rebase, … part way.
    pub state: RepoState,
}

impl RepoFacts {
    /// The checked-out branch, if any (not detached, not unborn).
    pub fn branch(&self) -> Option<&str> {
        match &self.head {
            Some(Head::Branch { name, .. }) => Some(name),
            _ => None,
        }
    }

    /// Where a push goes: the upstream's remote, else `origin`, else the
    /// first remote.
    pub fn push_remote(&self) -> Option<&str> {
        // The longest match: with remotes `origin` and `origin/fork`,
        // `origin/fork/main` is on the second.
        if let Some((up, ..)) = &self.upstream
            && let Some(remote) = self
                .remotes
                .iter()
                .filter(|r| {
                    up.strip_prefix(r.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
                })
                .max_by_key(|r| r.len())
        {
            return Some(remote);
        }
        self.remotes
            .iter()
            .find(|r| *r == "origin")
            .or_else(|| self.remotes.first())
            .map(String::as_str)
    }
}

/// The toolbar's repository actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Commit,
    Pull,
    Push,
    Fetch,
    Branch,
    Merge,
    Stash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolState {
    /// `Err(why)` when disabled, shown as the tooltip.
    pub enabled: Result<(), &'static str>,
    /// A count badge; 0 shows none.
    pub badge: u32,
}

pub const NO_REPO: &str = "Open a repository first";

/// Why pulling, pushing or stashing waits while `state` is in progress.
pub fn busy_reason(state: RepoState) -> Option<&'static str> {
    Some(match state {
        RepoState::Clean => return None,
        RepoState::Merging => "Finish or abort the merge first",
        RepoState::Rebasing { .. } => "Finish or abort the rebase first",
        RepoState::CherryPicking => "Finish or abort the cherry-pick first",
        RepoState::Reverting => "Finish or abort the revert first",
        RepoState::ApplyingMailbox => "Finish or abort applying the patches first",
        RepoState::Bisecting => "Finish the bisect first",
    })
}

/// The status bar's words for `state`: "Merging", "Rebasing 2/3".
pub fn state_label(state: RepoState) -> Option<String> {
    Some(match state {
        RepoState::Clean => return None,
        RepoState::Merging => "Merging".to_owned(),
        RepoState::Rebasing { step, total } if step > 0 && total > 0 => {
            format!("Rebasing {step}/{total}")
        }
        RepoState::Rebasing { .. } => "Rebasing".to_owned(),
        RepoState::CherryPicking => "Cherry-picking".to_owned(),
        RepoState::Reverting => "Reverting".to_owned(),
        RepoState::ApplyingMailbox => "Applying patches".to_owned(),
        RepoState::Bisecting => "Bisecting".to_owned(),
    })
}

pub fn state(command: Command, facts: Option<&RepoFacts>) -> ToolState {
    let off = |why| ToolState {
        enabled: Err(why),
        badge: 0,
    };
    let on = |badge| ToolState {
        enabled: Ok(()),
        badge,
    };
    let Some(f) = facts else {
        return off(NO_REPO);
    };
    let unborn = matches!(f.head, Some(Head::Unborn { .. }));
    if matches!(
        command,
        Command::Pull | Command::Push | Command::Stash | Command::Merge
    ) && let Some(why) = busy_reason(f.state)
    {
        return off(why);
    }
    match command {
        Command::Commit => on(0),
        Command::Fetch if f.remotes.is_empty() => off("No remotes"),
        Command::Fetch => on(0),
        Command::Pull | Command::Push if f.branch().is_none() => off("Check out a branch first"),
        Command::Pull => match &f.upstream {
            None => off("No upstream branch. Push it first"),
            Some((_, _, behind)) => on(*behind),
        },
        Command::Push if f.remotes.is_empty() => off("No remote to push to. Add one first"),
        Command::Push => match &f.upstream {
            // Behind with nothing ahead: only a force push does anything,
            // and the dialog offers it.
            Some((_, 0, 0)) => off("Nothing to push"),
            Some((_, ahead, _)) => on(*ahead),
            None => on(0),
        },
        Command::Merge if f.branch().is_none() => off("Check out a branch first"),
        Command::Merge => on(0),
        Command::Branch if unborn => off("Make a first commit first"),
        Command::Branch => on(0),
        Command::Stash if unborn => off("Make a first commit first"),
        Command::Stash if f.changes == 0 => off("No changes to stash"),
        Command::Stash => on(0),
    }
}

/// Why Amend can't be ticked: git refuses to amend with no commit yet, or
/// in the middle of a merge, cherry-pick or revert. (A rebase stopped to
/// edit a commit is when amending is wanted.)
pub fn amend_unavailable(facts: &RepoFacts) -> Option<&'static str> {
    match (&facts.head, facts.state) {
        (Some(Head::Unborn { .. }), _) => Some("No commit to amend yet"),
        (_, RepoState::Merging) => Some("Can't amend during a merge"),
        (_, RepoState::CherryPicking) => Some("Can't amend during a cherry-pick"),
        (_, RepoState::Reverting) => Some("Can't amend during a revert"),
        _ => None,
    }
}

/// The branch a commit lands on: the current one, or the one an unborn
/// HEAD names, which the first commit makes.
fn commit_branch(facts: &RepoFacts) -> Option<&str> {
    match &facts.head {
        Some(Head::Branch { name, .. } | Head::Unborn { name }) => Some(name),
        _ => None,
    }
}

/// Whether "Push after commit" can be ticked, and why not.
pub fn push_after_commit(facts: &RepoFacts) -> Result<(), &'static str> {
    if commit_branch(facts).is_none() {
        return Err("Check out a branch first");
    }
    if facts.remotes.is_empty() {
        return Err("No remote to push to. Add one first");
    }
    Ok(())
}

/// The push that follows a commit: the branch to where it pushes, tracking
/// it there when it has no upstream yet.
pub fn push_after_commit_op(facts: &RepoFacts) -> Option<ferris_service::GitOp> {
    Some(ferris_service::GitOp::Push {
        remote: facts.push_remote()?.to_owned(),
        branch: commit_branch(facts)?.to_owned(),
        set_upstream: facts.upstream.is_none(),
        tags: false,
        force: false,
        remote_branch: upstream_branch(
            facts.push_remote()?,
            facts.upstream.as_ref().map(|u| u.0.as_str()),
        ),
    })
}

/// The branch name on `remote` of `upstream` (`origin/main` gives `main`),
/// when the upstream is on that remote.
pub fn upstream_branch(remote: &str, upstream: Option<&str>) -> Option<String> {
    upstream?
        .strip_prefix(remote)?
        .strip_prefix('/')
        .map(str::to_owned)
}

/// The upstream's name when the branch is not ahead of it, so its last
/// commit is already pushed. `None` with no upstream.
pub fn head_is_pushed(facts: &RepoFacts) -> Option<String> {
    facts
        .upstream
        .as_ref()
        .filter(|(_, ahead, _)| *ahead == 0)
        .map(|(name, _, _)| name.clone())
}

#[cfg(test)]
mod tests {
    use ferris_core::{Head, Oid};

    use super::{Command, NO_REPO, RepoFacts, head_is_pushed, state};

    #[test]
    fn pushed_when_not_ahead_of_the_upstream() {
        assert_eq!(
            head_is_pushed(&on_main(Some((0, 0)))).as_deref(),
            Some("origin/main")
        );
        assert_eq!(
            head_is_pushed(&on_main(Some((0, 3)))).as_deref(),
            Some("origin/main")
        );
        assert_eq!(
            head_is_pushed(&on_main(Some((1, 0)))),
            None,
            "ahead: not pushed yet"
        );
        assert_eq!(head_is_pushed(&on_main(None)), None, "no upstream");
    }

    fn on_main(upstream: Option<(u32, u32)>) -> RepoFacts {
        RepoFacts {
            head: Some(Head::Branch {
                name: "main".into(),
                target: Oid::from_bytes_or_panic(&[1; 20]),
            }),
            upstream: upstream.map(|(a, b)| ("origin/main".into(), a, b)),
            remotes: vec!["upstream".into(), "origin".into()],
            changes: 3,
            state: Default::default(),
        }
    }

    fn why(c: Command, f: Option<&RepoFacts>) -> Option<&'static str> {
        state(c, f).enabled.err()
    }

    #[test]
    fn availability_and_badges() {
        use Command::*;
        for c in [Commit, Pull, Push, Fetch, Branch, Stash] {
            assert_eq!(why(c, None), Some(NO_REPO));
        }
        let f = on_main(Some((2, 3)));
        assert_eq!(state(Pull, Some(&f)).badge, 3, "behind");
        assert_eq!(state(Push, Some(&f)).badge, 2, "ahead");
        assert_eq!(f.push_remote(), Some("origin"));
        assert_eq!(
            why(Push, Some(&on_main(Some((0, 0))))),
            Some("Nothing to push")
        );
        assert_eq!(
            state(Push, Some(&on_main(Some((0, 1))))).enabled,
            Ok(()),
            "behind only: a force push can still rewind the remote"
        );
        let new = on_main(None);
        assert_eq!(
            why(Pull, Some(&new)),
            Some("No upstream branch. Push it first")
        );
        assert_eq!(state(Push, Some(&new)).enabled, Ok(()));
        assert_eq!(new.push_remote(), Some("origin"));
        let lone = RepoFacts {
            remotes: vec![],
            changes: 0,
            ..on_main(None)
        };
        assert_eq!(why(Fetch, Some(&lone)), Some("No remotes"));
        assert_eq!(
            why(Push, Some(&lone)),
            Some("No remote to push to. Add one first")
        );
        assert_eq!(why(Stash, Some(&lone)), Some("No changes to stash"));
        let unborn = RepoFacts {
            head: Some(Head::Unborn {
                name: "main".into(),
            }),
            ..on_main(None)
        };
        assert_eq!(
            why(Branch, Some(&unborn)),
            Some("Make a first commit first")
        );
        assert_eq!(why(Pull, Some(&unborn)), Some("Check out a branch first"));
        assert_eq!(why(Commit, Some(&unborn)), None);
    }

    #[test]
    fn unsafe_commands_wait_while_an_operation_is_part_way() {
        use super::{busy_reason, state_label};
        use Command::*;
        use ferris_core::RepoState;
        let merging = RepoFacts {
            state: RepoState::Merging,
            ..on_main(Some((1, 1)))
        };
        for c in [Pull, Push, Stash, Merge] {
            assert_eq!(
                why(c, Some(&merging)),
                Some("Finish or abort the merge first"),
                "{c:?}"
            );
        }
        for c in [Commit, Fetch, Branch] {
            assert_eq!(why(c, Some(&merging)), None, "{c:?}");
        }
        assert_eq!(
            busy_reason(RepoState::Rebasing { step: 2, total: 3 }),
            Some("Finish or abort the rebase first")
        );
        assert_eq!(busy_reason(RepoState::Clean), None);
        assert_eq!(
            state_label(RepoState::Rebasing { step: 2, total: 3 }).as_deref(),
            Some("Rebasing 2/3")
        );
        assert_eq!(state_label(RepoState::Clean), None);
    }

    #[test]
    fn push_after_commit_needs_a_branch_and_a_remote() {
        use super::{push_after_commit, push_after_commit_op};
        use ferris_service::GitOp;
        let branch = Some(Head::Branch {
            name: "main".into(),
            target: Oid::from_hex(b"1111111111111111111111111111111111111111").unwrap(),
        });
        let mut f = RepoFacts {
            head: branch.clone(),
            upstream: None,
            remotes: vec![],
            changes: 0,
            state: Default::default(),
        };
        assert_eq!(
            push_after_commit(&f),
            Err("No remote to push to. Add one first")
        );
        f.remotes = vec!["origin".into()];
        assert_eq!(push_after_commit(&f), Ok(()));
        assert_eq!(
            push_after_commit_op(&f),
            Some(GitOp::Push {
                remote: "origin".into(),
                branch: "main".into(),
                set_upstream: true,
                tags: false,
                force: false,
                remote_branch: None,
            })
        );
        f.upstream = Some(("origin/main".into(), 1, 0));
        assert!(matches!(
            push_after_commit_op(&f),
            Some(GitOp::Push {
                set_upstream: false,
                ..
            })
        ));
        f.head = Some(Head::Detached {
            target: Oid::from_hex(b"1111111111111111111111111111111111111111").unwrap(),
        });
        assert_eq!(push_after_commit(&f), Err("Check out a branch first"));
        assert_eq!(push_after_commit_op(&f), None);
        // A new repository's first commit makes its branch: it can be pushed.
        f.head = Some(Head::Unborn {
            name: "main".into(),
        });
        f.upstream = None;
        assert_eq!(push_after_commit(&f), Ok(()));
        assert!(matches!(
            push_after_commit_op(&f),
            Some(GitOp::Push { branch, set_upstream: true, .. }) if branch == "main"
        ));
    }

    #[test]
    fn amend_waits_for_a_commit_and_a_finished_merge() {
        use super::amend_unavailable;
        use ferris_core::RepoState;
        let mut f = RepoFacts {
            head: Some(Head::Unborn {
                name: "main".into(),
            }),
            upstream: None,
            remotes: vec![],
            changes: 0,
            state: RepoState::Clean,
        };
        assert_eq!(amend_unavailable(&f), Some("No commit to amend yet"));
        f.head = Some(Head::Branch {
            name: "main".into(),
            target: Oid::from_hex(b"1111111111111111111111111111111111111111").unwrap(),
        });
        assert_eq!(amend_unavailable(&f), None);
        f.state = RepoState::Merging;
        assert_eq!(amend_unavailable(&f), Some("Can't amend during a merge"));
        // Stopped to edit a commit in a rebase: amending is the point.
        f.state = RepoState::Rebasing { step: 1, total: 2 };
        assert_eq!(amend_unavailable(&f), None);
    }
}
