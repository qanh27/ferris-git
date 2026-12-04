//! Watches `.git/` and the working tree, and turns bursts of file events into
//! one targeted refresh.
//!
//! A single `git commit` touches a dozen files (objects, logs, a lock file, the
//! ref). We classify each path, ignore the noise, and wait until things have
//! been quiet for [`DEBOUNCE`] before reporting what changed.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, unbounded};
use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

pub(crate) const DEBOUNCE: Duration = Duration::from_millis(150);
/// The longest a burst of changes waits before the reload runs anyway.
const MAX_WAIT: Duration = Duration::from_secs(1);

/// What a burst of file events invalidated.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Changes {
    /// HEAD, a branch, tag or remote ref: refs and history are stale.
    pub refs: bool,
    /// The index: status is stale.
    pub index: bool,
    /// A file in the working tree: status is stale.
    pub worktree: bool,
    /// A merge, rebase, cherry-pick, revert or bisect marker: the repo
    /// state may have changed.
    pub state: bool,
}

impl Changes {
    fn any(self) -> bool {
        self.refs || self.index || self.worktree || self.state
    }

    fn add(&mut self, other: Changes) {
        self.refs |= other.refs;
        self.index |= other.index;
        self.worktree |= other.worktree;
        self.state |= other.state;
    }
}

/// Stops watching when dropped.
pub(crate) struct Watcher {
    _inner: RecommendedWatcher,
}

/// What git leaves in the git directory while an operation is part way.
const STATE_MARKERS: [&str; 6] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "rebase-merge",
    "rebase-apply",
];

/// Classify one path inside the git directory.
pub(crate) fn classify(git_dir: &Path, path: &Path) -> Changes {
    let Ok(rel) = path.strip_prefix(git_dir) else {
        return Changes::default();
    };
    if rel.extension().is_some_and(|e| e == "lock") {
        return Changes::default(); // the rename that follows is what counts
    }
    let first = rel.components().next().map(|c| c.as_os_str());
    let refs = rel == Path::new("HEAD")
        || rel == Path::new("packed-refs")
        || first.is_some_and(|c| c == "refs");
    let index = rel == Path::new("index");
    let state = first.is_some_and(|c| STATE_MARKERS.iter().any(|m| c == *m));
    Changes {
        refs,
        index,
        worktree: false,
        state,
    }
}

/// Classify a path from either watch: inside the git directory as above;
/// anywhere else in the working tree, status is stale.
fn classify_any(git_dir: &Path, workdir: Option<&Path>, path: &Path) -> Changes {
    if path.starts_with(git_dir) {
        return classify(git_dir, path);
    }
    Changes {
        worktree: workdir.is_some_and(|w| path.starts_with(w)),
        ..Changes::default()
    }
}

/// Watch `git_dir` and `workdir`; `on_change` runs on the debounce thread
/// after each quiet period.
pub(crate) fn start(
    git_dir: &Path,
    workdir: Option<&Path>,
    on_change: impl Fn(Changes) + Send + 'static,
) -> notify::Result<Watcher> {
    // FSEvents reports real paths (/private/var/...), so compare against the
    // canonical directories.
    let canonical = |p: &Path| -> PathBuf { p.canonicalize().unwrap_or_else(|_| p.to_path_buf()) };
    let git_root = canonical(git_dir);
    let work_root = workdir.map(canonical);
    let (tx, rx) = unbounded::<Changes>();
    let (g, w) = (git_root.clone(), work_root.clone());
    let mut inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        let mut changes = Changes::default();
        for path in &event.paths {
            changes.add(classify_any(&g, w.as_deref(), path));
        }
        if changes.any() {
            let _ = tx.send(changes);
        }
    })?;
    // One recursive watch covers both when `.git` is inside the working tree.
    if let Some(work) = &work_root {
        inner.watch(work, RecursiveMode::Recursive)?;
    }
    if !work_root.as_ref().is_some_and(|w| git_root.starts_with(w)) {
        inner.watch(&git_root, RecursiveMode::Recursive)?;
    }

    thread::Builder::new()
        .name("ferris-watch".into())
        .spawn(move || {
            // Ends when the watcher (holding the only sender) is dropped.
            while let Ok(first) = rx.recv() {
                let mut pending = first;
                // A build writing all the time would otherwise put off the
                // reload until it ends.
                let flush_by = std::time::Instant::now() + MAX_WAIT;
                while std::time::Instant::now() < flush_by {
                    match rx.recv_timeout(DEBOUNCE) {
                        Ok(more) => pending.add(more),
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                on_change(pending);
            }
        })
        .map_err(|e| notify::Error::generic(&e.to_string()))?;
    Ok(Watcher { _inner: inner })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_git_dir_paths() {
        let g = Path::new("/r/.git");
        let c = |p: &str| classify(g, &g.join(p));
        assert!(c("HEAD").refs);
        assert!(c("packed-refs").refs);
        assert!(c("refs/heads/main").refs);
        assert!(c("refs/remotes/origin/feature/x").refs);
        assert!(c("index").index && !c("index").refs);
        assert!(!c("refs/heads/main.lock").any());
        assert!(!c("objects/ab/cdef").any());
        assert!(!c("logs/HEAD").any());
        assert!(!c("COMMIT_EDITMSG").any());
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_LOG",
            "rebase-merge/msgnum",
            "rebase-apply/next",
        ] {
            assert!(c(marker).state && !c(marker).refs, "{marker}");
        }
        assert!(!c("MERGE_MSG").state);
        assert!(!classify(g, Path::new("/elsewhere/HEAD")).any());
    }

    #[test]
    fn working_tree_paths_mark_status_stale() {
        let g = Path::new("/r/.git");
        let w = Some(Path::new("/r"));
        let c = |p: &str| classify_any(g, w, Path::new(p));
        assert!(c("/r/src/main.rs").worktree);
        assert!(c("/r/.git/index").index && !c("/r/.git/index").worktree);
        assert!(!c("/r/.git/objects/ab/cd").any());
        assert!(!c("/other/file").any());
        assert!(
            !classify_any(g, None, Path::new("/r/src/main.rs")).any(),
            "bare"
        );
    }
}
