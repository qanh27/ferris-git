use ferris_core::{Head, Oid, RefInfo, RefKind, Result, StashInfo, Upstream};
use gix::remote::Direction;

use crate::repository::{Repository, other};

impl Repository {
    /// Where HEAD points.
    pub fn head(&self) -> Result<Head> {
        let repo = self.local();
        let head = repo.head().map_err(|e| other("read HEAD", e))?;
        let id = head.id().map(|id| id.detach());
        Ok(match (head.referent_name(), id) {
            (Some(name), Some(target)) => Head::Branch {
                name: name.shorten().to_string(),
                target,
            },
            (Some(name), None) => Head::Unborn {
                name: name.shorten().to_string(),
            },
            (None, Some(target)) => Head::Detached { target },
            (None, None) => return Err(other("read HEAD", "HEAD points nowhere")),
        })
    }

    /// Every branch, remote branch, tag and the stash, sorted by name within kind.
    /// Tags are peeled to their commit. Local branches carry their upstream and
    /// ahead/behind counts when one is configured.
    pub fn refs(&self) -> Result<Vec<RefInfo>> {
        let repo = self.local();
        let platform = repo.references().map_err(|e| other("list refs", e))?;
        let iter = platform.all().map_err(|e| other("list refs", e))?;
        // For `merged`: the commit HEAD is on and the branch it names.
        let head = self.head().ok();
        let (head_id, head_branch) = match &head {
            Some(Head::Branch { name, target }) => {
                (Some(*target), Some(format!("refs/heads/{name}")))
            }
            Some(Head::Detached { target }) => (Some(*target), None),
            _ => (None, None),
        };
        // A remote's name may hold `/`: split remote refs by the real names.
        let remotes: Vec<String> = repo.remote_names().iter().map(|n| n.to_string()).collect();
        let mut out = Vec::new();
        for r in iter {
            let Ok(mut r) = r else { continue };
            let full = r.name().as_bstr().to_string();
            let Some(kind) = kind_of(&full, &remotes) else {
                continue;
            };
            // A ref git can't follow (a dangling target) is skipped, as
            // `git for-each-ref` skips it.
            let Ok(target) = r.peel_to_id() else { continue };
            let target = target.detach();
            let short_name = short_name(&full, &kind);
            let upstream = match kind {
                RefKind::LocalBranch => upstream(&repo, r.name(), target),
                _ => None,
            };
            let merged = kind == RefKind::LocalBranch
                && head_branch.as_deref() != Some(full.as_str())
                && head_id.is_some_and(|h| count_only_in(&repo, target, h) == 0);
            out.push(RefInfo {
                name: full,
                short_name,
                kind,
                target,
                upstream,
                merged,
            });
        }
        out.sort_by(|a, b| {
            rank(&a.kind)
                .cmp(&rank(&b.kind))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(out)
    }
}

impl Repository {
    /// The stash list, newest first, from the `refs/stash` reflog.
    pub fn stashes(&self) -> Result<Vec<StashInfo>> {
        let repo = self.local();
        let Ok(stash) = repo.find_reference("refs/stash") else {
            return Ok(Vec::new());
        };
        let mut log = stash.log_iter();
        let Some(lines) = log.rev().map_err(|e| other("read stash log", e))? else {
            return Ok(Vec::new());
        };
        lines
            .enumerate()
            .map(|(index, line)| {
                let line = line.map_err(|e| other("read stash log", e))?;
                Ok(StashInfo {
                    index,
                    message: line.message.to_string(),
                    target: line.new_oid,
                })
            })
            .collect()
    }
}

fn kind_of(full: &str, remotes: &[String]) -> Option<RefKind> {
    if full.starts_with("refs/heads/") {
        Some(RefKind::LocalBranch)
    } else if let Some(rest) = full.strip_prefix("refs/remotes/") {
        if rest.ends_with("/HEAD") {
            return None; // origin/HEAD is an alias, not a branch
        }
        let (remote, _) = ferris_core::split_remote_branch(rest, remotes)?;
        Some(RefKind::RemoteBranch {
            remote: remote.to_owned(),
        })
    } else if full.starts_with("refs/tags/") {
        Some(RefKind::Tag)
    } else if full == "refs/stash" {
        Some(RefKind::Stash)
    } else {
        None
    }
}

fn short_name(full: &str, kind: &RefKind) -> String {
    let prefix = match kind {
        RefKind::LocalBranch => "refs/heads/",
        RefKind::RemoteBranch { .. } => "refs/remotes/",
        RefKind::Tag => "refs/tags/",
        RefKind::Stash => "refs/",
        RefKind::Head => "",
    };
    full.strip_prefix(prefix).unwrap_or(full).to_owned()
}

fn rank(kind: &RefKind) -> u8 {
    match kind {
        RefKind::Head => 0,
        RefKind::LocalBranch => 1,
        RefKind::RemoteBranch { .. } => 2,
        RefKind::Tag => 3,
        RefKind::Stash => 4,
    }
}

fn upstream(repo: &gix::Repository, name: &gix::refs::FullNameRef, local: Oid) -> Option<Upstream> {
    let tracking_name = match repo
        .branch_remote_tracking_ref_name(name, Direction::Fetch)
        .and_then(Result::ok)
    {
        Some(tracking) => tracking.as_bstr().to_string(),
        // `branch.<name>.remote = .`: it tracks a local branch, which gix
        // doesn't resolve. git shows ahead and behind for it all the same.
        None => {
            let short = name.shorten();
            let config = repo.config_snapshot();
            let remote = config.string(format!("branch.{short}.remote").as_str())?;
            let merge = config.string(format!("branch.{short}.merge").as_str())?;
            if remote.as_slice() != b"." || !merge.starts_with(b"refs/heads/") {
                return None;
            }
            merge.to_string()
        }
    };
    // No tracking ref: the upstream is gone (deleted on the remote, then
    // pruned), as `git status` says. Treated as no upstream, so Push
    // recreates it and sets it again; 0 ahead / 0 behind would read as
    // "nothing to push".
    let remote = repo
        .find_reference(tracking_name.as_str())
        .ok()
        .and_then(|mut r| r.peel_to_id().ok())
        .map(|id| id.detach())?;
    Some(Upstream {
        name: tracking_name,
        ahead: count_only_in(repo, local, remote),
        behind: count_only_in(repo, remote, local),
    })
}

/// Commits reachable from `a` but not from `b` (`git rev-list --count b..a`).
fn count_only_in(repo: &gix::Repository, a: Oid, b: Oid) -> u32 {
    repo.rev_walk([a])
        .with_hidden([b])
        .all()
        .map(|walk| walk.filter(Result::is_ok).count() as u32)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs_of(name: &str) -> (ferris_testutil::Fixture, Vec<RefInfo>) {
        let fx = ferris_testutil::fixture(name);
        let refs = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap())
            .unwrap()
            .refs()
            .unwrap();
        (fx, refs)
    }

    #[test]
    fn matches_for_each_ref() {
        for name in ["branches", "detached", "orphan", "octopus"] {
            let (fx, refs) = refs_of(name);
            let mut ours: Vec<String> = refs
                .iter()
                .map(|r| format!("{} {}", r.name, r.target))
                .collect();
            ours.sort();
            let theirs = fx.git(&["for-each-ref", "--format=%(refname) %(if)%(*objectname)%(then)%(*objectname)%(else)%(objectname)%(end)"]);
            let mut theirs: Vec<String> = theirs.lines().map(str::to_owned).collect();
            theirs.sort();
            assert_eq!(ours, theirs, "fixture {name}");
        }
    }

    /// A branch tracking a local branch (`--set-upstream-to=main`) shows
    /// ahead and behind as git does.
    #[test]
    fn a_local_upstream_is_counted() {
        let fx = ferris_testutil::fixture("linear");
        fx.git(&["branch", "loc", "HEAD~1"]);
        fx.git(&["branch", "--set-upstream-to=main", "loc"]);
        fx.git(&["checkout", "-q", "loc"]);
        fx.git(&["commit", "-q", "--allow-empty", "-m", "local"]);
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let loc = repo
            .refs()
            .unwrap()
            .into_iter()
            .find(|r| r.short_name == "loc")
            .unwrap();
        let counts = fx.git(&["rev-list", "--left-right", "--count", "loc...main"]);
        let up = loc.upstream.expect("an upstream");
        assert_eq!(up.name, "refs/heads/main");
        assert_eq!(format!("{}\t{}", up.ahead, up.behind), counts);
    }

    /// The remote branch was deleted and pruned: git calls the upstream
    /// gone. No counts, so Push isn't "nothing to push".
    #[test]
    fn a_gone_upstream_is_no_upstream() {
        let fx = ferris_testutil::fixture("linear");
        fx.git(&["remote", "add", "origin", "https://example.invalid/r.git"]);
        fx.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        fx.git(&["branch", "--set-upstream-to=origin/main", "main"]);
        fx.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
        assert!(fx.git(&["status", "-sb"]).contains("[gone]"));
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let main = repo
            .refs()
            .unwrap()
            .into_iter()
            .find(|r| r.short_name == "main")
            .unwrap();
        assert_eq!(main.upstream, None);
    }

    /// A remote named `team/x`: its branches belong to it, not to `team`.
    #[test]
    fn a_remote_name_with_a_slash_is_kept_whole() {
        let fx = ferris_testutil::fixture("linear");
        fx.git(&["remote", "add", "team/x", "https://example.invalid/x.git"]);
        fx.git(&["update-ref", "refs/remotes/team/x/feat", "HEAD"]);
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let feat = repo
            .refs()
            .unwrap()
            .into_iter()
            .find(|r| r.short_name == "team/x/feat")
            .unwrap();
        assert_eq!(
            feat.kind,
            RefKind::RemoteBranch {
                remote: "team/x".into()
            }
        );
    }

    #[test]
    fn kinds_and_short_names() {
        let (_fx, refs) = refs_of("branches");
        let names: Vec<(&str, &RefKind)> = refs
            .iter()
            .map(|r| (r.short_name.as_str(), &r.kind))
            .collect();
        assert!(names.contains(&("main", &RefKind::LocalBranch)));
        assert!(names.contains(&("feature/line-staging", &RefKind::LocalBranch)));
        assert!(names.contains(&("v0.1.0", &RefKind::Tag)));
        let (_fx, refs) = refs_of("detached");
        assert!(
            refs.iter()
                .any(|r| r.kind == RefKind::Stash && r.short_name == "stash")
        );
    }

    #[test]
    fn stash_list_matches_git() {
        let fx = ferris_testutil::fixture("detached");
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let stashes = repo.stashes().unwrap();
        let theirs: Vec<String> = fx
            .git(&["stash", "list", "--format=%H %gs"])
            .lines()
            .map(str::to_owned)
            .collect();
        let ours: Vec<String> = stashes
            .iter()
            .map(|s| format!("{} {}", s.target, s.message))
            .collect();
        assert_eq!(ours, theirs);
        assert_eq!(stashes[0].index, 0);
        let none = ferris_testutil::fixture("linear");
        let repo = Repository::open(none.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        assert!(repo.stashes().unwrap().is_empty());
    }

    #[test]
    fn merged_matches_git_branch_merged() {
        for name in ["branches", "remotes", "detached"] {
            let (fx, refs) = refs_of(name);
            let mut ours: Vec<&str> = refs
                .iter()
                .filter(|r| r.merged)
                .map(|r| r.short_name.as_str())
                .collect();
            ours.sort();
            // git lists the current branch too (marked `*`); we leave it out.
            let theirs = fx.git(&[
                "branch",
                "--merged",
                "HEAD",
                "--format=%(HEAD)%(refname:short)",
            ]);
            let mut theirs: Vec<&str> =
                theirs.lines().filter_map(|l| l.strip_prefix(' ')).collect();
            theirs.sort();
            assert_eq!(ours, theirs, "{name}");
        }
    }

    #[test]
    fn head_states() {
        let head = |n| {
            Repository::open(
                ferris_testutil::fixture(n).path(),
                &crate::GitEnv::detect().unwrap(),
            )
            .unwrap()
            .head()
            .unwrap()
        };
        assert!(matches!(head("branches"), Head::Branch { name, .. } if name == "main"));
        assert!(matches!(head("detached"), Head::Detached { .. }));
        assert!(matches!(head("empty"), Head::Unborn { name } if name == "main"));
    }

    #[test]
    fn upstream_ahead_behind() {
        // Clone the branches fixture, then diverge: 1 local commit, 2 upstream commits.
        let origin = ferris_testutil::fixture("branches");
        let clone = ferris_testutil::TempDir::new().unwrap();
        let path = clone.path().join("c");
        origin.git(&[
            "clone",
            "-q",
            origin.path().to_str().unwrap(),
            path.to_str().unwrap(),
        ]);
        let run = |dir: &std::path::Path, args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t.invalid")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t.invalid")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        run(&path, &["commit", "-q", "--allow-empty", "-m", "local"]);
        run(
            origin.path(),
            &["commit", "-q", "--allow-empty", "-m", "up 1"],
        );
        run(
            origin.path(),
            &["commit", "-q", "--allow-empty", "-m", "up 2"],
        );
        run(&path, &["fetch", "-q"]);
        let refs = Repository::open(&path, &crate::GitEnv::detect().unwrap())
            .unwrap()
            .refs()
            .unwrap();
        let main = refs.iter().find(|r| r.name == "refs/heads/main").unwrap();
        let up = main.upstream.as_ref().unwrap();
        assert_eq!(up.name, "refs/remotes/origin/main");
        assert_eq!((up.ahead, up.behind), (1, 2));
    }
}
