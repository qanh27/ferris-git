use std::ops::ControlFlow;

use ferris_core::{CommitSummary, Oid, Result, Signature, Time};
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
        let mut failed = None;
        date_order_walk(
            &repo,
            tips,
            opts.first_parent_only,
            &mut |id, parents| match repo.find_commit(id) {
                Ok(commit) => visit(summarize(id, to_parents(parents.iter().copied()), &commit)),
                Err(e) => {
                    failed = Some(other("read commit", e));
                    ControlFlow::Break(())
                }
            },
        )?;
        failed.map_or(Ok(()), Err)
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
        date_order_walk(&repo, tips, opts.first_parent_only, &mut visit)
    }

    fn tips(&self, repo: &gix::Repository, opts: &LogOptions) -> Result<Vec<Oid>> {
        // In git's order for `--all`: refs by name, then HEAD. Commits with
        // equal times come out in the order they were queued, so this order
        // shows in the list.
        let head = repo.head_id().ok().map(|id| id.detach());
        if opts.scope == LogScope::CurrentBranch {
            return Ok(head.into_iter().collect());
        }
        let mut tips = Vec::new();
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
        if opts.include_remotes
            && let Ok(iter) = platform.remote_branches()
        {
            add(iter);
        }
        if let Ok(iter) = platform.tags() {
            add(iter);
        }
        tips.extend(head);
        // The walk skips a commit it has queued already.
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
    subject(&message_of(commit))
}

/// git's subject: leading blank lines skipped, then the lines up to the
/// first blank one (whitespace only counts as blank), each with trailing
/// whitespace cut, joined by spaces. Leading spaces stay.
fn subject(message: &str) -> String {
    let blank = |l: &&str| l.trim().is_empty();
    message
        .lines()
        .skip_while(blank)
        .take_while(|l| !blank(l))
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join(" ")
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

/// `git log` order: newest commit time first. Equal times come out in the
/// order they were queued, as in git's own queue (gix's breaks ties
/// arbitrarily, so after a rebase, which gives many commits the same second,
/// its order differed from git's). With `first_parent`, only first parents
/// are followed. Parents and times come from the commit-graph file when it
/// has the commit, else from the object; a shallow clone's boundary commits
/// have none.
fn date_order_walk(
    repo: &gix::Repository,
    tips: Vec<Oid>,
    first_parent: bool,
    visit: &mut impl FnMut(Oid, &[Oid]) -> ControlFlow<()>,
) -> Result<()> {
    use std::collections::{BinaryHeap, HashSet};

    struct Queued {
        time: i64,
        seq: u64,
        id: Oid,
        parents: smallvec::SmallVec<[Oid; 2]>,
    }
    impl Ord for Queued {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            // Max-heap: newest first, then the one queued first.
            self.time
                .cmp(&other.time)
                .then_with(|| other.seq.cmp(&self.seq))
        }
    }
    impl PartialOrd for Queued {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }
    impl PartialEq for Queued {
        fn eq(&self, other: &Self) -> bool {
            self.cmp(other).is_eq()
        }
    }
    impl Eq for Queued {}

    let graph = repo.commit_graph().ok();
    let boundary: HashSet<Oid> = repo
        .shallow_commits()
        .ok()
        .flatten()
        .map(|b| b.iter().copied().collect())
        .unwrap_or_default();
    let read = |id: Oid| -> Result<(i64, smallvec::SmallVec<[Oid; 2]>)> {
        let (time, mut parents) = match graph.as_ref().and_then(|g| Some((g, g.commit_by_id(id)?)))
        {
            Some((g, c)) => {
                let parents = c
                    .iter_parents()
                    .map(|p| p.map(|p| g.id_at(p).to_owned()))
                    .collect::<std::result::Result<_, _>>()
                    .map_err(|e| other("read commit-graph", e))?;
                (
                    i64::try_from(c.committer_timestamp()).unwrap_or(i64::MAX),
                    parents,
                )
            }
            None => {
                let commit = repo.find_commit(id).map_err(|e| other("read commit", e))?;
                let time = commit.time().map(|t| t.seconds).unwrap_or(0);
                (time, to_parents(commit.parent_ids().map(|p| p.detach())))
            }
        };
        if boundary.contains(&id) {
            parents.clear();
        } else if first_parent {
            parents.truncate(1);
        }
        Ok((time, parents))
    };

    let mut seen: HashSet<Oid> = HashSet::new();
    let mut queue = BinaryHeap::new();
    let mut seq = 0u64;
    let mut push = |id: Oid, queue: &mut BinaryHeap<Queued>| -> Result<()> {
        if seen.insert(id) {
            let (time, parents) = read(id)?;
            seq += 1;
            queue.push(Queued {
                time,
                seq,
                id,
                parents,
            });
        }
        Ok(())
    };
    for tip in tips {
        push(tip, &mut queue)?;
    }
    while let Some(next) = queue.pop() {
        if visit(next.id, &next.parents).is_break() {
            break;
        }
        for parent in next.parents {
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

    /// Subjects of messages git didn't tidy (`--cleanup=verbatim`, as
    /// imported history has): the same as `git log --format=%s`.
    #[test]
    fn subjects_match_git_on_untidy_messages() {
        let fx = ferris_testutil::fixture("linear");
        let messages = [
            "\n\n  Lead\nmore\n",
            "a\n \nb\n",
            "one\ntwo  \n\nbody\n",
            "  \t\n",
        ];
        for m in messages {
            fx.git(&[
                "commit",
                "-q",
                "--allow-empty",
                "--cleanup=verbatim",
                "-m",
                m,
            ]);
            let repo =
                crate::Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
            let local = repo.local();
            let head = local.head_commit().unwrap();
            // `fx.git` trims its output, so compare git's raw bytes.
            let want = std::process::Command::new("git")
                .args(["log", "-1", "--format=%s"])
                .current_dir(fx.path())
                .output()
                .unwrap()
                .stdout;
            let want = String::from_utf8(want).unwrap();
            assert_eq!(
                super::summary_of(&head),
                want.trim_end_matches('\n'),
                "{m:?}"
            );
        }
    }

    /// After a rebase many commits share one second; git lists those in the
    /// order it queued them, and so must we. Checked against `git log` with
    /// branches, merges, remotes and tags, with and without a commit-graph.
    #[test]
    fn equal_times_come_out_in_git_order() {
        let fx = ferris_testutil::fixture("linear");
        let date = "2026-01-01T00:00:00+00:00";
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(fx.path())
                .envs([("GIT_COMMITTER_DATE", date), ("GIT_AUTHOR_DATE", date)])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        for (i, branch) in ["a", "b", "c"].iter().enumerate() {
            run(&["checkout", "-q", "-b", branch, "main"]);
            for n in 0..4 {
                run(&[
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    &format!("{branch}{n}"),
                ]);
            }
            if i > 0 {
                run(&[
                    "merge",
                    "-q",
                    "--no-ff",
                    "-m",
                    &format!("merge into {branch}"),
                    "a",
                ]);
            }
            run(&["tag", &format!("t{branch}"), "HEAD~1"]);
        }
        run(&["update-ref", "refs/remotes/origin/x", "b~2"]);
        run(&["checkout", "-q", "--detach", "c~1"]);
        let repo = Repository::open(fx.path(), &crate::GitEnv::detect().unwrap()).unwrap();
        for graph_file in [false, true] {
            if graph_file {
                run(&["commit-graph", "write", "--reachable"]);
            }
            for first_parent_only in [false, true] {
                let opts = LogOptions {
                    first_parent_only,
                    include_remotes: true,
                    ..LogOptions::default()
                };
                let mut ours = Vec::new();
                repo.walk_graph(&opts, |id, _| {
                    ours.push(id.to_string());
                    ControlFlow::Continue(())
                })
                .unwrap();
                let mut args = vec![
                    "log",
                    "--format=%H",
                    "--branches",
                    "--remotes",
                    "--tags",
                    "HEAD",
                ];
                if first_parent_only {
                    args.push("--first-parent");
                }
                let want: Vec<String> = run(&args).lines().map(str::to_owned).collect();
                assert_eq!(
                    ours, want,
                    "graph_file={graph_file} first_parent={first_parent_only}"
                );
            }
        }
    }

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
