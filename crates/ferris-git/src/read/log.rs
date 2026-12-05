use std::ops::ControlFlow;

use ferris_core::{CommitSummary, Oid, Result, Signature, Time};
use gix::revision::walk::Sorting;
pub(crate) use smallvec_compat::to_parents;

use crate::repository::{Repository, other};

/// Which refs the history starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogScope {
    /// Every local branch and tag, HEAD, plus remote branches if enabled.
    #[default]
    AllBranches,
    /// HEAD only.
    CurrentBranch,
}

#[derive(Debug, Clone, Default)]
pub struct LogOptions {
    pub scope: LogScope,
    pub include_remotes: bool,
    pub first_parent_only: bool,
}

impl Repository {
    /// Walk history newest commit-date first (`git log`'s default order),
    /// calling `visit` for each commit until it
    /// returns `ControlFlow::Break`. Commit-time order streams immediately;
    /// `--date-order` needs a full topo pass first (1.8 s before the first row
    /// on linux.git, measured with `examples/walk_bench.rs`). Runs on the caller's thread; the service
    /// calls it from a worker and pages the results to the UI.
    pub fn walk_log(
        &self,
        opts: &LogOptions,
        mut visit: impl FnMut(CommitSummary) -> ControlFlow<()>,
    ) -> Result<()> {
        let repo = self.local();
        let tips = self.tips(&repo, opts)?;
        if tips.is_empty() {
            return Ok(()); // unborn branch, nothing to show
        }
        if opts.first_parent_only {
            return first_parent_walk(&repo, tips, &mut visit);
        }
        let walk = repo
            .rev_walk(tips)
            .sorting(Sorting::ByCommitTime(Default::default()))
            .all()
            .map_err(|e| other("rev-walk", e))?;
        for info in walk {
            let info = info.map_err(|e| other("rev-walk", e))?;
            let commit = info.object().map_err(|e| other("read commit", e))?;
            let parents = to_parents(info.parent_ids.iter().copied());
            if visit(summarize(info.id, parents, &commit)).is_break() {
                break;
            }
        }
        Ok(())
    }

    /// Summaries of `ids`, in order, skipping any that can't be read (the
    /// history list reads row text on demand). Parents are as git stores them.
    pub fn summaries(&self, ids: &[Oid]) -> Vec<CommitSummary> {
        let repo = self.local();
        // Read once: a shallow clone's boundary commits show no parents.
        let boundary = repo.shallow_commits().ok().flatten();
        ids.iter()
            .filter_map(|&id| {
                let commit = repo.find_commit(id).ok()?;
                let parents = if boundary.as_ref().is_some_and(|b| b.contains(&id)) {
                    smallvec::SmallVec::new()
                } else {
                    to_parents(commit.parent_ids().map(|p| p.detach()))
                };
                Some(summarize(id, parents, &commit))
            })
            .collect()
    }

    /// [`Self::walk_log`] without reading the commits: ids and parents only,
    /// commit times coming from the commit-graph file when there is one.
    /// The history list reads text on demand, so this is all its walk
    /// needs: on linux.git it takes 0.7 s instead of 10.7 s.
    pub fn walk_graph(
        &self,
        opts: &LogOptions,
        mut visit: impl FnMut(Oid, &[Oid]) -> ControlFlow<()>,
    ) -> Result<()> {
        let repo = self.local();
        let tips = self.tips(&repo, opts)?;
        if tips.is_empty() {
            return Ok(());
        }
        if opts.first_parent_only {
            // Its own walk reads each commit anyway (gix can't sort it).
            return first_parent_walk(&repo, tips, &mut |c| visit(c.id, &c.parents));
        }
        let walk = repo
            .rev_walk(tips)
            .sorting(Sorting::ByCommitTime(Default::default()))
            .all()
            .map_err(|e| other("rev-walk", e))?;
        for info in walk {
            let info = info.map_err(|e| other("rev-walk", e))?;
            if visit(info.id, &info.parent_ids).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn tips(&self, repo: &gix::Repository, opts: &LogOptions) -> Result<Vec<Oid>> {
        let mut tips = Vec::new();
        if let Ok(id) = repo.head_id() {
            tips.push(id.detach());
        }
        if opts.scope == LogScope::CurrentBranch {
            return Ok(tips);
        }
        let platform = repo.references().map_err(|e| other("list refs", e))?;
        // Ids in the commit-graph file are commits: no object read needed.
        let graph = repo.commit_graph().ok();
        let mut add = |iter: gix::reference::iter::Iter<'_, '_>| {
            for mut r in iter.flatten() {
                // Tags can point at trees or blobs; only commits start a walk.
                if let Ok(id) = r.peel_to_id()
                    && (graph.as_ref().is_some_and(|g| g.lookup(id).is_some())
                        // Header only: decoding ~1k tag targets cost ~380 ms
                        // on linux.git.
                        || id
                            .header()
                            .is_ok_and(|h| h.kind() == gix::object::Kind::Commit))
                {
                    tips.push(id.detach());
                }
            }
        };
        if let Ok(iter) = platform.local_branches() {
            add(iter);
        }
        if let Ok(iter) = platform.tags() {
            add(iter);
        }
        if opts.include_remotes
            && let Ok(iter) = platform.remote_branches()
        {
            add(iter);
        }
        tips.sort();
        tips.dedup();
        Ok(tips)
    }
}

fn summarize(
    id: Oid,
    parents: smallvec::SmallVec<[Oid; 2]>,
    commit: &gix::Commit<'_>,
) -> CommitSummary {
    CommitSummary {
        id,
        parents,
        author: signature(commit.author()),
        committer: signature(commit.committer()),
        summary: summary_of(commit),
    }
}

/// The subject line, as `git log --format=%s` gives it.
pub(crate) fn summary_of(commit: &gix::Commit<'_>) -> String {
    match latin1_message(commit) {
        Some(text) => text
            .trim_start()
            .split("\n\n")
            .next()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" "),
        None => commit
            .message()
            .map(|m| m.summary().to_string())
            .unwrap_or_default(),
    }
}

/// The whole message as text. Like git, a message in Latin-1 (the
/// `encoding` header git writes for `i18n.commitEncoding`) is converted;
/// anything else is read as UTF-8, invalid bytes replaced.
pub(crate) fn message_of(commit: &gix::Commit<'_>) -> String {
    latin1_message(commit).unwrap_or_else(|| commit.message_raw_sloppy().to_string())
}

/// The message decoded from Latin-1, when the commit says it is in Latin-1
/// and isn't valid UTF-8 anyway. Latin-1 bytes are the first 256 code
/// points, so no table is needed. Other encodings aren't converted.
fn latin1_message(commit: &gix::Commit<'_>) -> Option<String> {
    let decoded = commit.decode().ok()?;
    let encoding = decoded.encoding?;
    let latin1 = ["iso-8859-1", "iso8859-1", "latin1", "latin-1"]
        .iter()
        .any(|e| encoding.eq_ignore_ascii_case(e.as_bytes()));
    let raw: &[u8] = decoded.message;
    (latin1 && std::str::from_utf8(raw).is_err())
        .then(|| raw.iter().map(|&b| char::from(b)).collect())
}

/// `git log --first-parent` order: newest commit time first, following only
/// first parents. gix ignores the sort order in first-parent mode and goes
/// breadth-first, so this mode has its own small walk.
fn first_parent_walk(
    repo: &gix::Repository,
    tips: Vec<Oid>,
    visit: &mut impl FnMut(CommitSummary) -> ControlFlow<()>,
) -> Result<()> {
    use std::collections::{BinaryHeap, HashSet};

    let mut seen: HashSet<Oid> = HashSet::new();
    let mut queue = BinaryHeap::new();
    let mut push = |id: Oid, queue: &mut BinaryHeap<(i64, Oid)>| -> Result<()> {
        if seen.insert(id) {
            let commit = repo.find_commit(id).map_err(|e| other("read commit", e))?;
            let time = commit.time().map(|t| t.seconds).unwrap_or(0);
            queue.push((time, id));
        }
        Ok(())
    };
    for tip in tips {
        push(tip, &mut queue)?;
    }
    while let Some((_, id)) = queue.pop() {
        let commit = repo.find_commit(id).map_err(|e| other("read commit", e))?;
        let first = crate::repository::parent_ids(repo, &commit)
            .first()
            .copied();
        if visit(summarize(id, first.into_iter().collect(), &commit)).is_break() {
            break;
        }
        if let Some(parent) = first {
            push(parent, &mut queue)?;
        }
    }
    Ok(())
}

pub(crate) fn signature<E>(sig: std::result::Result<gix::actor::SignatureRef<'_>, E>) -> Signature {
    match sig {
        Ok(s) => {
            let s = s.trim();
            let time = s.time().unwrap_or_default();
            Signature {
                name: s.name.to_string(),
                email: s.email.to_string(),
                time: Time {
                    seconds: time.seconds,
                    offset: time.offset,
                },
            }
        }
        Err(_) => Signature {
            name: String::new(),
            email: String::new(),
            time: Time {
                seconds: 0,
                offset: 0,
            },
        },
    }
}

mod smallvec_compat {
    use ferris_core::Oid;
    use smallvec::SmallVec;

    pub fn to_parents(ids: impl Iterator<Item = Oid>) -> SmallVec<[Oid; 2]> {
        ids.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_graph_matches_walk_log() {
        for fx in [
            "linear",
            "branches",
            "criss-cross",
            "octopus",
            "remotes",
            "orphan",
        ] {
            for first_parent_only in [false, true] {
                let opts = LogOptions {
                    first_parent_only,
                    include_remotes: true,
                    ..LogOptions::default()
                };
                let (fx, full) = collect(fx, opts.clone());
                let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
                let mut graph = Vec::new();
                repo.walk_graph(&opts, |id, parents| {
                    graph.push((id, parents.to_vec()));
                    ControlFlow::Continue(())
                })
                .unwrap();
                let want: Vec<_> = full.iter().map(|c| (c.id, c.parents.to_vec())).collect();
                assert_eq!(graph, want, "first_parent_only={first_parent_only}");
            }
        }
    }

    #[test]
    fn summaries_read_the_asked_commits_and_skip_missing_ones() {
        let (fx, all) = collect("linear", LogOptions::default());
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let missing = Oid::from_bytes_or_panic(&[7; 20]);
        let got = repo.summaries(&[all[1].id, missing, all[0].id]);
        assert_eq!(got, vec![all[1].clone(), all[0].clone()]);
    }

    fn collect(fx: &str, opts: LogOptions) -> (ferris_testutil::Fixture, Vec<CommitSummary>) {
        let fx = ferris_testutil::fixture(fx);
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let mut out = Vec::new();
        repo.walk_log(&opts, |c| {
            out.push(c);
            ControlFlow::Continue(())
        })
        .unwrap();
        (fx, out)
    }

    fn git_order(fx: &ferris_testutil::Fixture, args: &[&str]) -> Vec<String> {
        let mut a = vec!["log", "--format=%H %P"];
        a.extend_from_slice(args);
        // %P leaves a trailing space on root commits.
        fx.git(&a)
            .lines()
            .map(|l| l.trim_end().to_owned())
            .collect()
    }

    fn ours(commits: &[CommitSummary]) -> Vec<String> {
        commits
            .iter()
            .map(|c| {
                let mut s = c.id.to_string();
                for p in &c.parents {
                    s.push(' ');
                    s.push_str(&p.to_string());
                }
                s
            })
            .collect()
    }

    #[test]
    fn order_matches_git_on_every_fixture() {
        for name in [
            "linear",
            "branches",
            "octopus",
            "criss-cross",
            "orphan",
            "detached",
            "files",
        ] {
            let (fx, commits) = collect(name, LogOptions::default());
            let expected = git_order(&fx, &["--branches", "--tags", "HEAD"]);
            assert_eq!(ours(&commits), expected, "fixture {name}");
        }
    }

    #[test]
    fn current_branch_only() {
        let (fx, commits) = collect(
            "branches",
            LogOptions {
                scope: LogScope::CurrentBranch,
                ..Default::default()
            },
        );
        assert_eq!(ours(&commits), git_order(&fx, &["HEAD"]));
    }

    #[test]
    fn first_parent_only() {
        let (fx, commits) = collect(
            "branches",
            LogOptions {
                first_parent_only: true,
                ..Default::default()
            },
        );
        assert_eq!(
            commits.iter().map(|c| c.id.to_string()).collect::<Vec<_>>(),
            fx.git(&[
                "log",
                "--first-parent",
                "--format=%H",
                "--branches",
                "--tags",
                "HEAD"
            ])
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        );
    }

    /// Every combination of the History filters gives the same commits, in the
    /// same order, as the matching `git log` flags.
    #[test]
    fn every_filter_combination_matches_git_log() {
        for scope in [LogScope::AllBranches, LogScope::CurrentBranch] {
            for include_remotes in [false, true] {
                for first_parent_only in [false, true] {
                    let opts = LogOptions {
                        scope,
                        include_remotes,
                        first_parent_only,
                    };
                    let (fx, commits) = collect("remotes", opts.clone());
                    let mut args = vec!["log", "--format=%H"];
                    if first_parent_only {
                        args.push("--first-parent");
                    }
                    match scope {
                        LogScope::AllBranches => {
                            args.extend(["--branches", "--tags"]);
                            if include_remotes {
                                args.push("--remotes");
                            }
                        }
                        // The current branch ignores the remotes toggle.
                        LogScope::CurrentBranch => {}
                    }
                    args.push("HEAD");
                    let expected: Vec<String> = fx.git(&args).lines().map(str::to_owned).collect();
                    let got: Vec<String> = commits.iter().map(|c| c.id.to_string()).collect();
                    assert_eq!(got, expected, "{opts:?}");
                }
            }
        }
    }

    /// HEAD on a branch with no commits: other branches still show; the
    /// current-branch view is empty.
    #[test]
    fn unborn_branch_shows_other_branches_only() {
        let (fx, all) = collect("unborn", LogOptions::default());
        assert_eq!(ours(&all), git_order(&fx, &["--branches", "--tags"]));
        assert_eq!(all.len(), 2);
        let (_fx, current) = collect(
            "unborn",
            LogOptions {
                scope: LogScope::CurrentBranch,
                ..Default::default()
            },
        );
        assert!(current.is_empty());
    }

    /// A missing commit object fails the walk with an error, after the
    /// commits before it were delivered.
    #[test]
    fn missing_object_fails_the_walk() {
        let fx = ferris_testutil::fixture("corrupt");
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        let mut seen = 0;
        let result = repo.walk_log(&LogOptions::default(), |_| {
            seen += 1;
            ControlFlow::Continue(())
        });
        assert!(result.is_err(), "walk should fail, saw {seen} commits");
        assert!(seen < 5);
    }

    #[test]
    fn empty_repo_has_no_history() {
        let (_fx, commits) = collect("empty", LogOptions::default());
        assert!(commits.is_empty());
    }

    #[test]
    fn summary_and_author_are_read() {
        let (_fx, commits) = collect("linear", LogOptions::default());
        assert_eq!(commits[0].summary, "Commit 5");
        assert_eq!(commits[0].author.name, "Fixture Author");
        assert_eq!(commits[0].author.time.seconds, 1_767_225_600 + 5 * 60);
    }
}
