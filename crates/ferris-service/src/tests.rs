use std::time::Duration;

use ferris_core::{DiffSpec, Oid};
use ferris_graph::GraphLayout;

use super::*;

const WAIT: Duration = Duration::from_secs(30);

/// The next event, skipping `StatusChanged` (every write sends one; the
/// tests that care about it collect them on their own).
fn next_event(rx: &Receiver<Event>) -> Event {
    loop {
        match rx.recv_timeout(WAIT).unwrap() {
            Event::StatusChanged(_) => continue,
            event => return event,
        }
    }
}

fn service(fixture: &str) -> (ferris_testutil::Fixture, RepoService, Receiver<Event>) {
    let fx = ferris_testutil::fixture(fixture);
    let env = GitEnv::detect().unwrap();
    let (svc, rx) = RepoService::open(fx.path(), &env).unwrap();
    // As if watching, without a watcher's events: writes then send only
    // their own. (`unwatched_writes_reload_refs_and_history` covers the
    // other case.)
    svc.inner
        .watching
        .store(true, std::sync::atomic::Ordering::SeqCst);
    (fx, svc, rx)
}

/// With no watcher (it failed to start), a write reloads refs and
/// history itself, or a commit would never show in the graph.
#[test]
fn unwatched_writes_reload_refs_and_history() {
    let fx = ferris_testutil::fixture("linear");
    let (svc, rx) = RepoService::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
    svc.run_op(GitOp::Stage { paths: vec![] });
    let (mut refs, mut history) = (false, false);
    while !(refs && history) {
        match next_event(&rx) {
            Event::RefsChanged(_) => refs = true,
            Event::HistoryChanged(s) if s.complete => history = true,
            Event::JobFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
}

/// Wait for the history walk to finish; returns every snapshot received.
fn history_events(rx: &Receiver<Event>) -> Vec<Arc<HistorySnapshot>> {
    let mut snaps = Vec::new();
    loop {
        match next_event(rx) {
            Event::HistoryChanged(s) => {
                let done = s.complete;
                snaps.push(s);
                if done {
                    return snaps;
                }
            }
            Event::JobFailed { job, error, .. } => panic!("{job} failed: {error}"),
            Event::Conflicted { job, paths, .. } => panic!("{job} conflicted: {paths:?}"),
            Event::RefsChanged(_)
            | Event::RowTextLoaded
            | Event::CommitLoaded(_)
            | Event::DiffLoaded { .. }
            | Event::OpFinished(_)
            | Event::AutoFetched
            | Event::StatusChanged(_)
            | Event::Discarded(_)
            | Event::Restored(_)
            | Event::Progress(..)
            | Event::OpCancelled(_)
            | Event::RepoStateChanged(_)
            | Event::ResetDone(_)
            | Event::CheckoutBlocked { .. } => {}
        }
    }
}

#[test]
fn opening_a_fixture_publishes_refs_and_history() {
    let (_fx, svc, rx) = service("branches");
    svc.reload_refs();
    svc.reload_history(LogOptions::default());
    let mut refs = None;
    let mut history = None;
    while refs.is_none() || history.is_none() {
        match next_event(&rx) {
            Event::RefsChanged(r) => refs = Some(r),
            Event::HistoryChanged(h) if h.complete => history = Some(h),
            Event::HistoryChanged(_)
            | Event::RowTextLoaded
            | Event::CommitLoaded(_)
            | Event::DiffLoaded { .. }
            | Event::OpFinished(_)
            | Event::AutoFetched
            | Event::StatusChanged(_)
            | Event::Discarded(_)
            | Event::Restored(_)
            | Event::Progress(..)
            | Event::OpCancelled(_)
            | Event::RepoStateChanged(_)
            | Event::ResetDone(_)
            | Event::CheckoutBlocked { .. } => {}
            Event::JobFailed { job, error, .. } => panic!("{job} failed: {error}"),
            Event::Conflicted { job, paths, .. } => panic!("{job} conflicted: {paths:?}"),
        }
    }
    let refs = refs.unwrap();
    assert!(refs.iter().any(|r| r.short_name == "main"));
    let history = history.unwrap();
    assert_eq!(history.len(), 9);
    let text = svc.row_texts().get(&history.row(0).unwrap().id).unwrap();
    assert_eq!(
        &*text.summary, "Add askpass helper",
        "the walk kept the first rows' text"
    );
    assert_eq!(&*text.author, "Fixture Author");
    assert_eq!(svc.history().len(), 9, "the latest snapshot is readable");
    assert_eq!(svc.refs().len(), refs.len());
    assert!(matches!(svc.head(), Some(Head::Branch { ref name, .. }) if name == "main"));
    assert!(svc.stashes().is_empty(), "branches has no stash");
}

#[test]
fn history_streams_in_pages_and_matches_git_log() {
    let (fx, svc, rx) = service("big");
    svc.reload_history(LogOptions::default());
    let snaps = history_events(&rx);
    // 11,000 commits: pages at 5k and 10k, then the complete one.
    let lens: Vec<usize> = snaps.iter().map(|s| s.len()).collect();
    assert_eq!(lens, vec![PAGE_ROWS, 2 * PAGE_ROWS, 11_000]);
    assert!(!snaps[0].complete && snaps[2].complete);

    let all = snaps.last().unwrap();
    let expected: Vec<String> = fx
        .git(&["log", "--format=%H", "--branches", "--tags", "HEAD"])
        .lines()
        .map(str::to_owned)
        .collect();
    let ours: Vec<String> = (0..all.len())
        .map(|i| all.row(i).unwrap().id.to_string())
        .collect();
    assert_eq!(ours, expected);

    // Lookups work in every page.
    for row in [0, 4_999, 5_000, 10_999] {
        let id = all.row(row).unwrap().id;
        assert_eq!(all.row_of(&id), Some(row));
    }
}

#[test]
fn layout_replay_matches_one_pass_layout() {
    let (_fx, svc, rx) = service("big");
    svc.reload_history(LogOptions::default());
    let all = history_events(&rx).pop().unwrap();
    let mut g = GraphLayout::new();
    let one_pass: Vec<_> = (0..all.len())
        .map(|i| {
            let r = all.row(i).unwrap();
            g.push(r.id, &r.parents)
        })
        .collect();
    // Windows inside a page, across a checkpoint, and across a page boundary.
    for range in [0..40, 120..140, 4_990..5_010, 10_960..11_000, 0..11_000] {
        assert_eq!(
            all.layout(range.clone()),
            one_pass[range.clone()],
            "{range:?}"
        );
    }
    assert_eq!(all.max_width(), 2);
}

#[test]
fn a_new_reload_supersedes_the_old_one() {
    let (fx, svc, rx) = service("big");
    svc.reload_history(LogOptions::default());
    svc.reload_history(LogOptions {
        first_parent_only: true,
        ..Default::default()
    });
    let snaps = history_events(&rx);
    let expected = fx
        .git(&[
            "log",
            "--first-parent",
            "--format=%H",
            "--branches",
            "--tags",
            "HEAD",
        ])
        .lines()
        .count();
    let last = snaps.last().unwrap();
    assert_eq!(last.len(), expected, "first-parent history only");
    // Give a cancelled walk time to try publishing a stale page.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(svc.history().len(), expected, "no stale page replaced it");
}

#[test]
fn missing_repository_is_an_error() {
    let env = GitEnv::detect().unwrap();
    assert!(RepoService::open(Path::new("/definitely/not/here"), &env).is_err());
}

#[test]
fn a_panicking_job_becomes_a_job_failure() {
    let (_fx, svc, rx) = service("linear");
    svc.run("boom", |_| panic!("kaboom"));
    match next_event(&rx) {
        Event::JobFailed { job, error, .. } => {
            assert_eq!(job, "boom");
            assert!(error.contains("kaboom"));
        }
        other => panic!("expected a job failure, got {other:?}"),
    }
}

/// A write that panics part way may have changed files: status is read
/// again all the same.
#[test]
fn a_panicking_write_still_reloads_status() {
    let (fx, svc, rx) = service("linear");
    let file = fx.path().join("written-then-panicked.txt");
    run_write(&svc.inner, "op", move |_| {
        std::fs::write(&file, "half done\n").unwrap();
        panic!("kaboom")
    });
    let mut failed = false;
    let mut status = false;
    while !(failed && status) {
        match rx.recv_timeout(WAIT).unwrap() {
            Event::JobFailed { job, error, .. } => {
                assert_eq!(job, "op");
                assert!(error.contains("kaboom"), "{error}");
                failed = true;
            }
            Event::StatusChanged(s) => {
                status = s
                    .iter()
                    .any(|e| e.path.ends_with("written-then-panicked.txt"))
            }
            _ => {}
        }
    }
}

#[test]
fn a_commit_from_the_terminal_reloads_history_once() {
    let (fx, mut svc, rx) = service("branches");
    svc.reload_history(LogOptions::default());
    history_events(&rx);
    svc.start_watching().unwrap();
    // FSEvents can deliver events from before the watch started; let them pass.
    std::thread::sleep(Duration::from_millis(500));
    while rx.try_recv().is_ok() {}

    fx.git(&["commit", "-q", "--allow-empty", "-m", "From the terminal"]);

    let first = history_events(&rx);
    assert_eq!(first.len(), 1, "one HistoryChanged for a small repo");
    assert_eq!(first[0].len(), 10);
    let top = svc.row_texts().get(&first[0].row(0).unwrap().id).unwrap();
    assert_eq!(&*top.summary, "From the terminal");
    // No second reload trickles in after the debounce.
    let late = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(1_000)).ok())
        .filter(|e| matches!(e, Event::HistoryChanged(_)))
        .count();
    assert_eq!(late, 0, "exactly one HistoryChanged");
}

#[test]
fn commit_details_and_diffs_load_in_the_background() {
    let (fx, svc, rx) = service("branches");
    let head = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
    svc.load_commit(head);
    svc.load_diff(DiffSpec::Commit(head), ferris_core::DiffOptions::default());
    let (mut detail, mut diff) = (None, None);
    while detail.is_none() || diff.is_none() {
        match next_event(&rx) {
            Event::CommitLoaded(d) => detail = Some(d),
            Event::DiffLoaded { spec, files } => {
                assert_eq!(spec, DiffSpec::Commit(head));
                diff = Some(files);
            }
            Event::JobFailed { job, error, .. } => panic!("{job} failed: {error}"),
            Event::Conflicted { job, paths, .. } => panic!("{job} conflicted: {paths:?}"),
            _ => {}
        }
    }
    let detail = detail.unwrap();
    assert_eq!(detail.summary.id, head);
    assert_eq!(detail.summary.summary, "Add askpass helper");
    let paths: Vec<_> = detail.changes.iter().map(|c| c.path.clone()).collect();
    let diff_paths: Vec<_> = diff
        .unwrap()
        .iter()
        .filter_map(|f| f.path().cloned())
        .collect();
    assert_eq!(paths, diff_paths, "details and diff list the same files");
}

/// History events up to and including the walk's failure.
fn history_until_failure(rx: &Receiver<Event>) -> (Vec<Arc<HistorySnapshot>>, String) {
    let mut snaps = Vec::new();
    loop {
        match next_event(rx) {
            Event::HistoryChanged(s) => {
                assert!(!s.complete, "a failing walk never completes");
                snaps.push(s);
            }
            Event::JobFailed { job, error, .. } => {
                assert_eq!(job, "history");
                return (snaps, error);
            }
            Event::RefsChanged(_)
            | Event::RowTextLoaded
            | Event::CommitLoaded(_)
            | Event::DiffLoaded { .. }
            | Event::OpFinished(_)
            | Event::AutoFetched
            | Event::StatusChanged(_)
            | Event::Discarded(_)
            | Event::Restored(_)
            | Event::Progress(..)
            | Event::OpCancelled(_)
            | Event::RepoStateChanged(_)
            | Event::ResetDone(_)
            | Event::Conflicted { .. }
            | Event::CheckoutBlocked { .. } => {}
        }
    }
}

#[test]
fn an_unreadable_history_fails_the_history_job() {
    let (_fx, svc, rx) = service("corrupt");
    svc.reload_history(LogOptions::default());
    let (snaps, error) = history_until_failure(&rx);
    assert!(snaps.is_empty(), "no page before the failure");
    assert!(error.contains("could not be found"), "{error}");
}

#[test]
fn a_walk_that_fails_late_keeps_the_pages_it_published() {
    let (_fx, svc, rx) = service("corrupt-deep");
    svc.reload_history(LogOptions::default());
    let (snaps, _) = history_until_failure(&rx);
    assert_eq!(snaps.last().map(|s| s.len()), Some(5_000));
    assert_eq!(svc.history().len(), 5_000);
}

#[test]
fn every_op_adds_one_command_log_entry() {
    let (fx, svc, rx) = service("linear");
    std::fs::write(fx.path().join("a.txt"), "changed\n").unwrap();
    let before = svc.command_log().len();
    let ops = [
        GitOp::Stage {
            paths: vec!["a.txt".into()],
        },
        GitOp::Commit(CommitOptions {
            message: "Change a.txt".into(),
            ..Default::default()
        }),
        // Fails: no such path.
        GitOp::Stage {
            paths: vec!["no-such-file".into()],
        },
    ];
    let mut finished = 0;
    let mut failed = 0;
    for op in ops {
        svc.run_op(op);
        match next_event(&rx) {
            Event::OpFinished(_) => finished += 1,
            Event::JobFailed { job: "op", .. } => failed += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!((finished, failed), (2, 1));
    let log = svc.command_log();
    assert_eq!(log.len() - before, 3, "one entry per op");
    let commands: Vec<&str> = log[before..]
        .iter()
        .map(|e| {
            e.command_line
                .split(" -c core.quotePath=false ")
                .nth(1)
                .unwrap_or("")
        })
        .collect();
    assert_eq!(
        commands,
        [
            "--literal-pathspecs add -- a.txt",
            "commit -F -",
            "--literal-pathspecs add -- no-such-file"
        ]
    );
    assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Change a.txt");
}

#[test]
fn a_discard_that_fails_partway_still_sends_its_backups() {
    use std::os::unix::fs::PermissionsExt;
    let (fx, svc, rx) = service("linear");
    std::fs::write(fx.path().join("file1.txt"), "mine\n").unwrap();
    // `git clean` can't delete a file in a read-only folder, so the second
    // step fails after the first reverted file1.txt.
    let locked = fx.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("new.txt"), "new\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    svc.discard(Discard::Files {
        tracked: vec!["file1.txt".into()],
        untracked: vec!["locked/new.txt".into()],
    });
    let events = drain(&rx, Duration::from_millis(1_000));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        events.iter().any(|e| matches!(e, Event::JobFailed { .. })),
        "{events:?}"
    );
    let saved: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Discarded(b) => Some(b.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        saved
            .iter()
            .any(|b| b.path == std::path::Path::new("file1.txt")),
        "the reverted file is recoverable: {saved:?}"
    );
}

#[test]
fn a_failed_working_tree_diff_is_named_apart_from_commit_diffs() {
    use std::os::unix::fs::PermissionsExt;
    let (fx, svc, rx) = service("linear");
    let file = fx.path().join("file1.txt");
    std::fs::write(&file, "mine\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    svc.load_diff(
        DiffSpec::Unstaged { path: None },
        ferris_core::DiffOptions::default(),
    );
    let events = drain(&rx, Duration::from_millis(1_000));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let jobs: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::JobFailed { job, .. } => Some(*job),
            _ => None,
        })
        .collect();
    assert_eq!(jobs, ["working diff"], "{events:?}");
}

#[test]
fn discard_sends_backups_and_restore_puts_them_back() {
    let (fx, svc, rx) = service("linear");
    std::fs::write(fx.path().join("file1.txt"), "mine\n").unwrap();
    std::fs::write(fx.path().join("new.txt"), "new\n").unwrap();
    svc.discard(Discard::Files {
        tracked: vec!["file1.txt".into()],
        untracked: vec!["new.txt".into()],
    });
    // The backups come first, before anything is discarded...
    let backups = match next_event(&rx) {
        Event::Discarded(b) => b,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(backups.len(), 2);
    // ...and the status reload after the write says the discard is done.
    while !matches!(rx.recv_timeout(WAIT).unwrap(), Event::StatusChanged(_)) {}
    assert_eq!(
        std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
        "content 1\n"
    );
    assert!(!fx.path().join("new.txt").exists());

    // Restoring file1.txt saves what is there now, then writes the backup.
    svc.restore(backups[0].clone());
    match next_event(&rx) {
        Event::Discarded(saved) => assert_eq!(saved[0].reason, "Before restoring file1.txt"),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(next_event(&rx), Event::Restored(_)));
    svc.restore(backups[1].clone());
    assert!(matches!(next_event(&rx), Event::Restored(_)));
    assert_eq!(
        std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(fx.path().join("new.txt")).unwrap(),
        "new\n"
    );
}

fn pre_commit_hook(fx: &ferris_testutil::Fixture, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = fx.path().join(".git/hooks/pre-commit");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn writes_never_overlap_and_run_in_order() {
    let (fx, svc, rx) = service("linear");
    // Each commit's hook marks its start and end, with a pause between.
    let log = fx.path().join("hook.log");
    pre_commit_hook(
        &fx,
        &format!(
            "#!/bin/sh\necho \"start\" >> '{0}'\nsleep 0.2\necho \"end\" >> '{0}'\n",
            log.display()
        ),
    );
    // Sent back to back, without waiting.
    for i in 0..4 {
        svc.run_op(GitOp::Commit(CommitOptions {
            message: format!("Amend {i}"),
            amend: true,
            ..Default::default()
        }));
    }
    for _ in 0..4 {
        match next_event(&rx) {
            Event::OpFinished(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    let marks = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        marks,
        "start\nend\n".repeat(4),
        "no hook started before the last ended"
    );
    assert_eq!(
        fx.git(&["log", "-1", "--format=%s"]),
        "Amend 3",
        "in the order sent"
    );
}

#[test]
fn a_failed_write_carries_its_log_entry() {
    let (fx, svc, rx) = service("linear");
    pre_commit_hook(&fx, "#!/bin/sh\necho 'lint: 2 problems' >&2\nexit 1\n");
    svc.run_op(GitOp::Commit(CommitOptions {
        message: "Blocked".into(),
        amend: true,
        ..Default::default()
    }));
    let (error, command) = match next_event(&rx) {
        Event::JobFailed {
            job: "op",
            error,
            command,
            ..
        } => (error, command.expect("the failed run")),
        other => panic!("unexpected {other:?}"),
    };
    assert!(error.contains("lint: 2 problems"), "{error}");
    let logged = svc
        .command_log()
        .into_iter()
        .rev()
        .find(|e| e.exit_code != Some(0))
        .unwrap();
    assert_eq!(command, logged, "the banner's details are the log entry");
    assert!(command.command_line.contains("commit"));
    assert!(command.output.contains("lint: 2 problems"));
}

#[test]
fn reads_run_while_a_write_is_busy() {
    let (_fx, svc, rx) = service("linear");
    let (release, wait) = crossbeam_channel::bounded::<()>(0);
    run_write(&svc.inner, "op", move |_| {
        let _ = wait.recv_timeout(WAIT);
        Ok(())
    });
    svc.reload_refs();
    match next_event(&rx) {
        Event::RefsChanged(_) => {}
        other => panic!("unexpected {other:?}"),
    }
    release.send(()).unwrap();
}

#[test]
fn a_panicking_write_fails_its_job_and_the_queue_goes_on() {
    let (fx, svc, rx) = service("linear");
    run_write(&svc.inner, "op", |_| panic!("boom"));
    match next_event(&rx) {
        Event::JobFailed {
            job: "op", error, ..
        } => assert!(error.contains("boom"), "{error}"),
        other => panic!("unexpected {other:?}"),
    }
    std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
    svc.run_op(GitOp::Stage { paths: vec![] });
    assert!(matches!(next_event(&rx), Event::OpFinished(_)));
    run(&svc.inner, "refs", |_| panic!("read boom"));
    assert!(matches!(
        next_event(&rx),
        Event::JobFailed { job: "refs", .. }
    ));
    svc.reload_refs();
    assert!(matches!(next_event(&rx), Event::RefsChanged(_)));
}

/// Every event that arrives until `quiet` passes with none.
fn drain(rx: &Receiver<Event>, quiet: Duration) -> Vec<Event> {
    std::iter::from_fn(|| rx.recv_timeout(quiet).ok()).collect()
}

fn status_changes(events: &[Event]) -> Vec<Arc<Vec<ferris_core::StatusEntry>>> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::StatusChanged(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn staging_from_the_app_sends_one_status_change() {
    let (fx, mut svc, rx) = service("linear");
    svc.reload_status();
    assert_eq!(
        status_changes(&drain(&rx, Duration::from_millis(500))).len(),
        1,
        "first load"
    );
    svc.start_watching().unwrap();
    // FSEvents can deliver events from before the watch started; let them pass.
    std::thread::sleep(Duration::from_millis(500));
    drain(&rx, Duration::from_millis(300));

    // An edit made outside the app is seen through the working-tree watch.
    std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
    let outside = status_changes(&drain(&rx, Duration::from_millis(1_500)));
    assert_eq!(outside.len(), 1, "one StatusChanged for an outside edit");
    assert_eq!(outside[0][0].worktree, ferris_core::FileState::Modified);

    // Staging from the app: the op reloads status, and the watcher's echo
    // (the index changed) finds nothing new.
    svc.run_op(GitOp::Stage { paths: vec![] });
    let events = drain(&rx, Duration::from_millis(1_500));
    let changes = status_changes(&events);
    assert_eq!(changes.len(), 1, "one StatusChanged, not two: {events:?}");
    assert_eq!(changes[0][0].index, ferris_core::FileState::Modified);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::OpFinished(_)))
            .count(),
        1
    );
    assert_eq!(svc.status().unwrap(), changes[0]);
}

#[test]
fn an_older_status_load_never_replaces_a_newer_one() {
    let (fx, svc, rx) = service("linear");
    // A load starts on the clean tree...
    let older = svc.inner.status_latest.begin();
    let clean = svc.inner.repo.status().unwrap();
    // ...a newer one sees an edit and publishes first...
    std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
    load_status(&svc.inner).unwrap();
    assert_eq!(
        status_changes(&drain(&rx, Duration::from_millis(200))).len(),
        1
    );
    // ...and the older one, finishing late, is dropped.
    publish_status(&svc.inner, older, clean);
    assert!(drain(&rx, Duration::from_millis(200)).is_empty());
    assert_eq!(svc.status().unwrap().len(), 1, "still the newer status");
}

#[test]
fn latest_drops_a_load_that_started_earlier_but_finished_later() {
    let latest = Latest::default();
    let (a, b) = (latest.begin(), latest.begin());
    let mut seen = Vec::new();
    latest.publish(b, || seen.push("b"));
    latest.publish(a, || seen.push("a"));
    latest.publish(b, || seen.push("b again"));
    assert_eq!(seen, ["b", "b again"]);
}

/// The next event that is not a reload (status, refs, history).
fn next_result(rx: &Receiver<Event>) -> Event {
    loop {
        match rx.recv_timeout(WAIT).unwrap() {
            Event::StatusChanged(_) | Event::RefsChanged(_) | Event::HistoryChanged(_) => continue,
            event => return event,
        }
    }
}

#[test]
fn a_blocked_checkout_is_reported_and_stashing_gets_past_it() {
    let (fx, svc, rx) = service("linear");
    let main = fx.git(&["branch", "--show-current"]);
    std::fs::write(fx.path().join("f.txt"), "base\n").unwrap();
    fx.git(&["add", "f.txt"]);
    fx.git(&["commit", "-q", "-m", "base"]);
    fx.git(&["switch", "-q", "-c", "other"]);
    std::fs::write(fx.path().join("f.txt"), "other\n").unwrap();
    fx.git(&["commit", "-q", "-am", "other"]);
    fx.git(&["switch", "-q", &main]);
    std::fs::write(fx.path().join("f.txt"), "mine\n").unwrap();

    let checkout = GitOp::Checkout {
        branch: "other".into(),
    };
    svc.switch(checkout.clone());
    match next_result(&rx) {
        Event::CheckoutBlocked { op, paths } => {
            assert_eq!(op, checkout);
            assert_eq!(paths, vec![std::path::PathBuf::from("f.txt")]);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(fx.git(&["branch", "--show-current"]), main);

    svc.stash_then_switch(checkout);
    match next_result(&rx) {
        Event::OpFinished(GitOp::Checkout { branch }) => assert_eq!(branch, "other"),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(fx.git(&["branch", "--show-current"]), "other");
    assert_eq!(
        fx.git(&["stash", "list"]).lines().count(),
        1,
        "the change is kept"
    );
}

#[test]
fn auto_fetch_runs_on_the_interval_and_never_during_a_user_op() {
    let (fx, svc, rx) = service("linear");
    let bare = fx.path().with_extension("auto.git");
    let _ = std::fs::remove_dir_all(&bare);
    fx.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    fx.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    let minute = Duration::from_secs(60);
    let t0 = std::time::Instant::now();
    svc.set_auto_fetch(Some(10 * minute));
    let fetched = |rx: &Receiver<Event>| loop {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Event::AutoFetched) => return true,
            Ok(_) => continue,
            Err(_) => return false,
        }
    };
    svc.auto_fetch_tick(t0 + 5 * minute);
    assert!(!fetched(&rx), "not yet");
    // A slow user op is running: the due fetch waits for it.
    pre_commit_hook(&fx, "#!/bin/sh\nsleep 1\n");
    std::fs::write(fx.path().join("n.txt"), "n\n").unwrap();
    fx.git(&["add", "n.txt"]);
    svc.run_op(GitOp::Commit(CommitOptions {
        message: "slow".into(),
        ..Default::default()
    }));
    svc.auto_fetch_tick(t0 + 11 * minute);
    loop {
        match next_result(&rx) {
            Event::OpFinished(GitOp::Commit(_)) => break,
            Event::AutoFetched => panic!("fetched during the commit"),
            _ => {}
        }
    }
    // The app ticks every few seconds; the first idle tick fetches.
    let mut done = false;
    for _ in 0..10 {
        svc.auto_fetch_tick(t0 + 11 * minute);
        if fetched(&rx) {
            done = true;
            break;
        }
    }
    assert!(done, "fetched once idle");
    assert!(!fx.git(&["branch", "-r"]).is_empty(), "origin was fetched");
    svc.set_auto_fetch(None);
    svc.auto_fetch_tick(t0 + 60 * minute);
    assert!(!fetched(&rx), "off");
    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn remotes_load_with_refs_including_one_never_fetched() {
    let (fx, svc, rx) = service("linear");
    fx.git(&["remote", "add", "upstream", "https://example.invalid/x.git"]);
    svc.reload_refs();
    loop {
        if let Event::RefsChanged(_) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            break;
        }
    }
    assert!(
        svc.remotes().iter().any(|r| r == "upstream"),
        "{:?}",
        svc.remotes()
    );
}

/// A bare remote big enough that fetching it takes a moment, added to `fx`
/// as `origin`.
fn big_origin(fx: &ferris_testutil::Fixture) -> std::path::PathBuf {
    let src = fx.path().with_extension("bigsrc");
    let bare = fx.path().with_extension("big.git");
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&bare);
    std::fs::create_dir_all(&src).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    git(&src, &["init", "-q", "-b", "main"]);
    let mut seed: u64 = 7;
    for i in 0..1200 {
        let text: String = (0..3000)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                char::from(b'a' + (seed >> 59) as u8)
            })
            .collect();
        std::fs::write(src.join(format!("f{i}.txt")), text).unwrap();
    }
    git(&src, &["add", "."]);
    git(
        &src,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "commit",
            "-q",
            "-m",
            "big",
        ],
    );
    git(
        &src,
        &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
    );
    let _ = std::fs::remove_dir_all(&src);
    fx.git(&[
        "remote",
        "add",
        "origin",
        &format!("file://{}", bare.display()),
    ]);
    bare
}

/// Cancel reaches a network op still queued behind another write: it is
/// cancelled when its turn comes, and the write ahead runs on.
#[test]
fn a_queued_fetch_can_be_cancelled() {
    let (fx, svc, rx) = service("linear");
    let _bare = big_origin(&fx);
    let (release, wait) = crossbeam_channel::bounded::<()>(0);
    run_write(&svc.inner, "op", move |_| {
        let _ = wait.recv_timeout(WAIT);
        Ok(())
    });
    let fetch = GitOp::Fetch {
        remote: Some("origin".into()),
        prune: false,
    };
    // A second one queued after it: the first's token isn't lost.
    let second = GitOp::Fetch {
        remote: Some("origin".into()),
        prune: true,
    };
    svc.run_op(fetch.clone());
    svc.run_op(second.clone());
    svc.cancel_job();
    release.send(()).unwrap();
    let mut cancelled = Vec::new();
    while cancelled.len() < 2 {
        match rx.recv_timeout(WAIT).unwrap() {
            Event::OpCancelled(op) => cancelled.push(op),
            Event::OpFinished(_) => panic!("a cancelled fetch ran"),
            Event::JobFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    assert_eq!(cancelled, [fetch, second]);
    assert!(fx.git(&["branch", "-r"]).is_empty(), "nothing fetched");
}

#[test]
fn a_fetch_reports_progress_and_can_be_cancelled() {
    let (fx, svc, rx) = service("linear");
    let bare = big_origin(&fx);
    let fetch = GitOp::Fetch {
        remote: Some("origin".into()),
        prune: false,
    };
    // Cancelled at its first progress report.
    svc.run_op(fetch.clone());
    let mut saw_progress = false;
    loop {
        match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            Event::Progress(op, _) => {
                assert_eq!(op, fetch);
                if !saw_progress {
                    saw_progress = true;
                    svc.cancel_job();
                }
            }
            Event::OpCancelled(op) => {
                assert_eq!(op, fetch);
                break;
            }
            Event::OpFinished(_) => panic!("finished before the cancel took"),
            Event::JobFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    assert!(saw_progress);
    assert!(fx.git(&["branch", "-r"]).is_empty(), "nothing fetched");
    // Run again to the end: progress, then finished.
    svc.run_op(fetch.clone());
    let mut phases = 0;
    loop {
        match rx.recv_timeout(Duration::from_secs(60)).unwrap() {
            Event::Progress(..) => phases += 1,
            Event::OpFinished(op) => {
                assert_eq!(op, fetch);
                break;
            }
            Event::JobFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    assert!(phases > 0);
    assert!(
        fx.git(&["branch", "-r"]).contains("origin/main"),
        "fetched in the end"
    );
    let _ = std::fs::remove_dir_all(&bare);
}

#[test]
fn a_push_reports_progress() {
    let (fx, svc, rx) = service("linear");
    let bare = big_origin(&fx);
    fx.git(&["fetch", "-q", "origin"]);
    fx.git(&["switch", "-q", "-c", "big", "--track", "origin/main"]);
    let mut seed: u64 = 11;
    for i in 0..300 {
        let text: String = (0..3000)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                char::from(b'a' + (seed >> 59) as u8)
            })
            .collect();
        std::fs::write(fx.path().join(format!("new{i}.txt")), text).unwrap();
    }
    fx.git(&["add", "."]);
    fx.git(&["commit", "-q", "-m", "more"]);
    let push = GitOp::Push {
        remote: "origin".into(),
        branch: "big".into(),
        set_upstream: false,
        tags: false,
        force: false,
        remote_branch: None,
    };
    svc.run_op(push.clone());
    let mut reports = 0;
    loop {
        match rx.recv_timeout(Duration::from_secs(60)).unwrap() {
            Event::Progress(op, _) => {
                assert_eq!(op, push);
                reports += 1;
            }
            Event::OpFinished(op) => {
                assert_eq!(op, push);
                break;
            }
            Event::JobFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    assert!(reports > 0, "progress while pushing");
    let _ = std::fs::remove_dir_all(&bare);
}

/// The `RepoStateChanged` events in `events`.
fn states(events: &[Event]) -> Vec<RepoState> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::RepoStateChanged(s) => Some(*s),
            _ => None,
        })
        .collect()
}

#[test]
fn a_merge_started_or_ended_outside_the_app_changes_the_state() {
    let (fx, mut svc, rx) = service("conflict");
    svc.reload_state();
    assert_eq!(
        states(&drain(&rx, Duration::from_millis(500))),
        [RepoState::Merging]
    );
    svc.start_watching().unwrap();
    // FSEvents can deliver events from before the watch started; let them pass.
    std::thread::sleep(Duration::from_millis(500));
    drain(&rx, Duration::from_millis(300));

    fx.git(&["merge", "--abort"]);
    assert_eq!(
        states(&drain(&rx, Duration::from_millis(1_500))),
        [RepoState::Clean]
    );

    assert!(!fx.git_try(&["merge", "side"]), "stops on conflicts");
    assert_eq!(
        states(&drain(&rx, Duration::from_millis(1_500))),
        [RepoState::Merging]
    );
    assert_eq!(svc.state(), RepoState::Merging);
    // Touching the merge's files again without a change sends nothing.
    let merge_head = fx.path().join(".git/MERGE_HEAD");
    let same = std::fs::read(&merge_head).unwrap();
    std::fs::write(&merge_head, same).unwrap();
    assert!(states(&drain(&rx, Duration::from_millis(1_500))).is_empty());
}

#[test]
fn an_op_that_stops_part_way_reports_the_state() {
    let (_fx, svc, rx) = service("cherry-picking");
    svc.reload_state();
    assert_eq!(
        states(&drain(&rx, Duration::from_millis(500))),
        [RepoState::CherryPicking]
    );
    svc.run_op(GitOp::Sequencer {
        sequence: Sequence::CherryPick,
        action: SequencerAction::Abort,
    });
    let events = drain(&rx, Duration::from_millis(1_000));
    assert_eq!(states(&events), [RepoState::Clean], "{events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::OpFinished(_))));
}

#[test]
fn a_write_that_stops_on_conflicts_says_which_files() {
    let (fx, svc, rx) = service("conflict");
    fx.git(&["merge", "--abort"]);
    svc.run_op(GitOp::Merge {
        branch: "side".into(),
        mode: MergeMode::Default,
    });
    let events = drain(&rx, Duration::from_millis(2_000));
    let (paths, command) = events
        .iter()
        .find_map(|e| match e {
            Event::Conflicted {
                job: "op",
                op: Some(GitOp::Merge { .. }),
                paths,
                command,
            } => Some((paths.clone(), command.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Conflicted in {events:?}"));
    assert_eq!(paths.len(), 4, "{paths:?}");
    assert!(command.expect("the git run").command_line.contains("merge"));
    assert!(!events.iter().any(|e| matches!(e, Event::JobFailed { .. })));
    assert_eq!(states(&events), [RepoState::Merging]);
}

/// A closing tab is kept while a write runs (its backups are still to
/// come); once shut down, no auto-fetch starts.
#[test]
fn shut_down_reports_writes_still_running() {
    let (_fx, svc, rx) = service("linear");
    let (release, wait) = crossbeam_channel::bounded::<()>(0);
    run_write(&svc.inner, "discard", move |_| {
        let _ = wait.recv_timeout(WAIT);
        Ok(())
    });
    svc.shut_down();
    assert!(svc.is_writing());
    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while svc.is_writing() {
        assert!(
            std::time::Instant::now() < deadline,
            "the write never ended"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    svc.set_auto_fetch(Some(Duration::from_secs(1)));
    svc.auto_fetch_tick(Instant::now() + Duration::from_secs(3600));
    assert!(
        svc.inner
            .writes_pending
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
    );
    assert!(
        !drain(&rx, Duration::from_millis(300))
            .iter()
            .any(|e| matches!(
                e,
                Event::AutoFetched
                    | Event::JobFailed {
                        job: "auto-fetch",
                        ..
                    }
            )),
        "no auto-fetch after shut down"
    );
}

/// Writes queue: a failure names its op, so the app can tell a failed
/// push from the commit queued behind it.
#[test]
fn a_failed_op_is_named_in_its_failure() {
    let (_fx, svc, rx) = service("linear");
    let bad = GitOp::Merge {
        branch: "no-such-branch".into(),
        mode: MergeMode::Default,
    };
    svc.run_op(bad.clone());
    match next_event(&rx) {
        Event::JobFailed { job: "op", op, .. } => assert_eq!(op, Some(bad)),
        other => panic!("unexpected {other:?}"),
    }
}

/// Abort puts conflicted files back as they were before the merge: a fix
/// made by hand is kept in Recently discarded first.
#[test]
fn abort_backs_up_conflict_fixes() {
    let (fx, svc, rx) = service("conflict");
    std::fs::write(fx.path().join("both_modified.txt"), "fixed by hand\n").unwrap();
    svc.run_op(GitOp::Sequencer {
        sequence: Sequence::Merge,
        action: SequencerAction::Abort,
    });
    let events = drain(&rx, Duration::from_millis(2_000));
    assert!(
        events.iter().any(|e| matches!(e, Event::OpFinished(_))),
        "{events:?}"
    );
    let backup = events
        .iter()
        .filter_map(|e| match e {
            Event::Discarded(b) => Some(b),
            _ => None,
        })
        .flatten()
        .find(|b| b.path == std::path::Path::new("both_modified.txt"))
        .expect("the fix was backed up");
    assert_eq!(
        fx.git(&["cat-file", "-p", &backup.blob.to_string()]),
        "fixed by hand"
    );
    assert!(fx.git(&["status", "--porcelain"]).is_empty(), "aborted");
}

/// git names a rename/delete conflict's paths in free text, so they come
/// from status; the banner must not say "0 files".
#[test]
fn a_conflict_git_names_in_free_text_still_lists_its_files() {
    let (fx, svc, rx) = service("linear");
    fx.git(&["switch", "-q", "-c", "feat"]);
    fx.git(&["mv", "file1.txt", "renamed.txt"]);
    fx.git(&["commit", "-q", "-m", "rename"]);
    fx.git(&["switch", "-q", "-"]);
    fx.git(&["rm", "-q", "file1.txt"]);
    fx.git(&["commit", "-q", "-m", "delete"]);
    drain(&rx, Duration::from_millis(300));
    svc.run_op(GitOp::Merge {
        branch: "feat".into(),
        mode: MergeMode::Default,
    });
    let events = drain(&rx, Duration::from_millis(2_000));
    let paths = events
        .iter()
        .find_map(|e| match e {
            Event::Conflicted { paths, .. } => Some(paths.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Conflicted in {events:?}"));
    assert!(!paths.is_empty(), "{events:?}");
}

#[test]
fn undoing_a_hard_reset_backs_up_edits_made_since() {
    let (fx, svc, rx) = service("linear");
    let target = Oid::from_hex(fx.git(&["rev-parse", "HEAD~2"]).as_bytes()).unwrap();
    svc.reset(target, ResetMode::Hard);
    let record = drain(&rx, Duration::from_millis(1_000))
        .into_iter()
        .find_map(|e| match e {
            Event::ResetDone(r) => Some(r),
            _ => None,
        })
        .unwrap();
    // Work done after the reset, which a hard undo would overwrite.
    std::fs::write(fx.path().join("file1.txt"), "after the reset\n").unwrap();
    svc.undo_reset(record);
    let saved: Vec<_> = drain(&rx, Duration::from_millis(1_000))
        .into_iter()
        .filter_map(|e| match e {
            Event::Discarded(b) => Some(b),
            _ => None,
        })
        .flatten()
        .collect();
    let backup = saved
        .iter()
        .find(|b| b.path == std::path::Path::new("file1.txt"))
        .expect("the edit was backed up");
    assert_eq!(
        fx.git(&["cat-file", "-p", &backup.blob.to_string()]),
        "after the reset"
    );
}

#[test]
fn a_hard_reset_reports_its_backups_and_where_it_came_from() {
    let (fx, svc, rx) = service("linear");
    std::fs::write(fx.path().join("file1.txt"), "edited\n").unwrap();
    let head = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
    let target = Oid::from_hex(fx.git(&["rev-parse", "HEAD~2"]).as_bytes()).unwrap();
    svc.reset(target, ResetMode::Hard);
    let events = drain(&rx, Duration::from_millis(1_000));
    let discarded = events.iter().find_map(|e| match e {
        Event::Discarded(b) => Some(b.clone()),
        _ => None,
    });
    assert_eq!(discarded.map(|b| b.len()), Some(1), "{events:?}");
    let record = events
        .iter()
        .find_map(|e| match e {
            Event::ResetDone(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!((record.from, record.to), (head, target));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::OpFinished(GitOp::Reset { .. })))
    );
    assert_eq!(
        std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
        "content 1\n"
    );

    // Undo: the branch and the edit both come back.
    svc.undo_reset(record);
    let events = drain(&rx, Duration::from_millis(1_000));
    assert!(
        events.iter().any(|e| matches!(e, Event::Restored(_))),
        "{events:?}"
    );
    assert_eq!(fx.git(&["rev-parse", "HEAD"]), head.to_string());
    assert_eq!(
        std::fs::read_to_string(fx.path().join("file1.txt")).unwrap(),
        "edited\n"
    );
}

#[test]
fn a_linked_worktree_sees_a_branch_moved_from_the_main_checkout() {
    let fx = ferris_testutil::fixture("branches");
    let side = ferris_testutil::TempDir::new().unwrap();
    let wt = side.path().join("wt");
    fx.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt-branch",
        wt.to_str().unwrap(),
    ]);
    let env = GitEnv::detect().unwrap();
    let (mut svc, rx) = RepoService::open(&wt, &env).unwrap();
    svc.start_watching().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    while rx.try_recv().is_ok() {}

    // Only the shared git directory changes: refs/heads/moved.
    fx.git(&["branch", "moved", "HEAD"]);

    let seen = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(3_000)).ok())
        .find_map(|e| match e {
            Event::RefsChanged(refs) => Some(refs),
            _ => None,
        })
        .expect("RefsChanged from the shared git directory");
    assert!(seen.iter().any(|r| r.name.contains("moved")), "{seen:?}");
}

#[test]
fn row_text_is_read_on_demand_once() {
    // No history load, so nothing is prefilled.
    let (fx, svc, rx) = service("branches");
    let head = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).trim().as_bytes()).unwrap();
    let missing = Oid::from_bytes_or_panic(&[7; 20]);
    let texts = svc.row_texts();
    assert!(texts.get(&head).is_none());
    texts.request([head, missing]);
    texts.request([head]); // already being read: no second job
    loop {
        match next_event(&rx) {
            Event::RowTextLoaded => break,
            Event::JobFailed { job, error, .. } => panic!("{job} failed: {error}"),
            _ => {}
        }
    }
    let text = texts.get(&head).unwrap();
    assert_eq!(&*text.author, "Fixture Author");
    assert!(!text.summary.is_empty());
    assert_eq!(
        &*texts.get(&missing).unwrap().summary,
        "Couldn't read this commit",
        "an unreadable commit doesn't leave its row waiting"
    );
    assert!(!texts.get(&missing).unwrap().readable);
    assert!(
        std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(300)).ok())
            .all(|e| !matches!(e, Event::RowTextLoaded)),
        "each id is read once"
    );
}

/// Two loads of one commit's diff (new options asked meanwhile): the older
/// finishing last is dropped; another spec's load is not held back by it.
#[test]
fn an_older_diff_of_the_same_spec_is_dropped() {
    let latest = SpecLatest::default();
    let commit = DiffSpec::Commit(Oid::from_bytes_or_panic(&[1; 20]));
    let other = DiffSpec::Commit(Oid::from_bytes_or_panic(&[2; 20]));
    let (old, new, elsewhere) = (latest.begin(), latest.begin(), latest.begin());
    let mut sent = Vec::new();
    latest.publish(&commit, new, || sent.push("new"));
    latest.publish(&commit, old, || sent.push("old"));
    latest.publish(&other, elsewhere, || sent.push("other"));
    assert_eq!(sent, ["new", "other"]);
}
