//! Per-repository service: jobs, snapshots, watcher, events.
//!
//! Framework-agnostic: the UI sends commands by calling methods and receives
//! [`Event`]s on a channel. Data is published as immutable `Arc` snapshots, so
//! the UI reads them without locks or copies.

mod autofetch;
mod clone;
mod history;
pub mod hosting;
mod pool;
mod row_text;
pub mod ssh_keys;
mod watcher;

use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use ferris_core::{
    Backup, CommitDetail, DiffSpec, FileDiff, GitError, Head, Oid, Progress, RefInfo, RepoState,
    Result, StashInfo, StatusEntry, SubmoduleInfo,
};
use ferris_git::{CancelToken, Repository, progress_sink};
use parking_lot::{Mutex, RwLock};

pub use autofetch::AUTO_FETCH_EVERY;
pub use clone::{CloneEvent, CloneJob, name_from_url};
pub use history::{HistorySnapshot, PAGE_ROWS, RowView};
pub use row_text::{RowText, RowTexts};
// The app talks to the service only; these are the git-layer types it needs.
pub use crossbeam_channel::Receiver as EventReceiver;
pub use ferris_git::askpass;
pub use ferris_git::credential::{self, Login};
pub use ferris_git::{
    CloneOptions, CommandLogEntry, CommitOptions, ConflictSide, Discard, GitEnv, GitOp, LogOptions,
    LogScope, MergeMode, OpContext, PatchDestination, PatchSource, PullMode, RebaseAction,
    RebaseStep, ResetMode, ResetRecord, SEARCH_LIMIT, Sequence, SequencerAction, StashRef,
    ToolChange,
};

use history::HistoryBuilder;
use pool::Pool;

/// What changed. The UI re-reads the matching snapshot.
#[derive(Debug, Clone)]
pub enum Event {
    RefsChanged(Arc<Vec<RefInfo>>),
    /// A new page arrived, or the walk finished (`complete`).
    HistoryChanged(Arc<HistorySnapshot>),
    /// The working copy's status changed (sent only when it really differs).
    StatusChanged(Arc<Vec<StatusEntry>>),
    /// Details for a commit asked for with `load_commit`.
    CommitLoaded(Arc<CommitDetail>),
    /// Row text asked for with [`RowTexts::request`] is in the cache.
    RowTextLoaded,
    /// File diffs asked for with `load_diff`.
    DiffLoaded {
        spec: DiffSpec,
        files: Arc<Vec<FileDiff>>,
    },
    /// An op from `run_op` succeeded.
    OpFinished(GitOp),
    /// A background fetch from `auto_fetch_tick` succeeded. Not an
    /// `OpFinished`: it isn't the user's write.
    AutoFetched,
    /// A network op (fetch, pull, push) reported progress.
    Progress(GitOp, Progress),
    /// A network op was cancelled with `cancel_job`; nothing to report.
    OpCancelled(GitOp),
    /// A merge, rebase, cherry-pick, revert, `am` or bisect started or
    /// ended; also the answer to `reload_state`. Until then it is Clean.
    RepoStateChanged(RepoState),
    /// `reset` moved the branch; `from` is where to reset back to undo it.
    /// Its backups (a hard reset) are also sent as `Discarded`.
    ResetDone(ResetRecord),
    /// Files were saved before being discarded or overwritten; the app keeps
    /// them as "Recently discarded".
    Discarded(Vec<Backup>),
    /// A backup was written back to its path.
    Restored(Backup),
    /// `checkout` would overwrite these local changes, so nothing happened.
    /// The app offers `stash_then_switch` or cancel.
    CheckoutBlocked {
        op: GitOp,
        paths: Vec<std::path::PathBuf>,
    },
    /// A write stopped on conflicts (a merge, cherry-pick, stash apply…);
    /// the conflicted files are left for the user to resolve. Sent instead
    /// of `JobFailed`.
    Conflicted {
        job: &'static str,
        /// The op that stopped, for a write that runs one. Writes queue, so
        /// the op running isn't always the one the user last asked for.
        op: Option<GitOp>,
        paths: Vec<std::path::PathBuf>,
        /// The git run that stopped.
        command: Option<CommandLogEntry>,
    },
    /// A background job failed; `error` is shown in a banner with details.
    JobFailed {
        job: &'static str,
        /// The op that failed, for a write that runs one.
        op: Option<GitOp>,
        error: String,
        /// For a failed write: the git run that failed, as the command log
        /// has it, for the banner's details.
        command: Option<CommandLogEntry>,
    },
}

pub struct RepoService {
    inner: Arc<Inner>,
    watcher: Option<watcher::Watcher>,
}

/// Dropping the service shuts it down; jobs already queued hold `Inner`
/// and run, but send to no one.
impl Drop for RepoService {
    fn drop(&mut self) {
        self.shut_down();
    }
}

struct Inner {
    repo: Repository,
    events: Sender<Event>,
    /// Reads: run side by side.
    pool: Pool,
    /// Writes: one thread, so they never overlap and run in the order sent.
    writes: Pool,
    refs: RwLock<Arc<Vec<RefInfo>>>,
    head: RwLock<Option<Head>>,
    stashes: RwLock<Arc<Vec<StashInfo>>>,
    submodules: RwLock<Arc<Vec<SubmoduleInfo>>>,
    commit_template: RwLock<Option<String>>,
    flow: RwLock<Option<ferris_core::FlowConfig>>,
    worktrees: RwLock<Vec<ferris_core::WorktreeInfo>>,
    remotes: RwLock<Arc<Vec<String>>>,
    history: RwLock<Arc<HistorySnapshot>>,
    /// Bumped by every history reload; older walks see it and stop.
    history_generation: AtomicU64,
    /// Author, date and summary of history rows near the screen.
    row_texts: Mutex<row_text::TextCache>,
    /// The filter of the latest history load, reused when the watcher reloads.
    history_opts: Mutex<LogOptions>,
    /// `None` until the first load.
    status: RwLock<Option<Arc<Vec<StatusEntry>>>>,
    /// Bumped as each status load starts; the newest published one is kept so
    /// an older load that finishes late never replaces a newer result.
    status_latest: Latest,
    /// The whole staged and unstaged diffs, numbered as they are asked for:
    /// they reload with every status change (and option change), and an
    /// older one that finishes late must not replace what lines are staged
    /// from.
    staged_diff_latest: Latest,
    unstaged_diff_latest: Latest,
    /// The same, per spec, for every other diff (a commit's, a compare, one
    /// file's): asked again with new options, the older answer can finish
    /// last.
    other_diffs: SpecLatest,
    refs_latest: Latest,
    /// Cancels the network op that is running, if any.
    job_cancel: Mutex<Option<CancelToken>>,
    /// The user's last network op, from when it is asked for: Cancel stops
    /// it even while it waits behind another write.
    queued_cancel: Mutex<Vec<CancelToken>>,
    /// Taken as Clean until read.
    state: Mutex<RepoState>,
    /// Writes queued or running; auto-fetch waits until there are none.
    writes_pending: AtomicUsize,
    /// Shut down: no more auto-fetches or reloads.
    closed: std::sync::atomic::AtomicBool,
    /// The watcher runs, and reloads refs and history when writes change
    /// them; without it, each write reloads them itself.
    watching: std::sync::atomic::AtomicBool,
    auto_fetch: Mutex<autofetch::AutoFetch>,
}

impl RepoService {
    /// Open a repository. Nothing is loaded until `reload_*` is called.
    pub fn open(path: &Path, env: &GitEnv) -> Result<(Self, Receiver<Event>)> {
        let repo = Repository::open(path, env)?;
        Ok(Self::with_repository(repo))
    }

    pub fn with_repository(repo: Repository) -> (Self, Receiver<Event>) {
        let (tx, rx) = unbounded();
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
        let inner = Arc::new(Inner {
            repo,
            events: tx,
            pool: Pool::new(threads, "ferris-repo"),
            writes: Pool::new(1, "ferris-write"),
            refs: RwLock::default(),
            head: RwLock::default(),
            stashes: RwLock::default(),
            submodules: RwLock::default(),
            commit_template: RwLock::default(),
            flow: RwLock::default(),
            worktrees: RwLock::default(),
            remotes: RwLock::default(),
            history: RwLock::default(),
            history_generation: AtomicU64::new(0),
            row_texts: Mutex::default(),
            history_opts: Mutex::default(),
            status: RwLock::default(),
            status_latest: Latest::default(),
            staged_diff_latest: Latest::default(),
            unstaged_diff_latest: Latest::default(),
            other_diffs: SpecLatest::default(),
            refs_latest: Latest::default(),
            writes_pending: AtomicUsize::new(0),
            closed: std::sync::atomic::AtomicBool::new(false),
            watching: std::sync::atomic::AtomicBool::new(false),
            job_cancel: Mutex::new(None),
            queued_cancel: Mutex::new(Vec::new()),
            state: Mutex::new(RepoState::Clean),
            auto_fetch: Mutex::new(autofetch::AutoFetch::new(
                Some(AUTO_FETCH_EVERY),
                Instant::now(),
            )),
        });
        (
            Self {
                inner,
                watcher: None,
            },
            rx,
        )
    }

    pub fn repository(&self) -> &Repository {
        &self.inner.repo
    }

    pub fn refs(&self) -> Arc<Vec<RefInfo>> {
        self.inner.refs.read().clone()
    }

    /// Where HEAD pointed at the last refs reload (`None` before the first).
    pub fn head(&self) -> Option<Head> {
        self.inner.head.read().clone()
    }

    /// The remotes' names as of the last refs load.
    pub fn remotes(&self) -> Arc<Vec<String>> {
        self.inner.remotes.read().clone()
    }

    /// The stash list as of the last refs load, newest first.
    pub fn stashes(&self) -> Arc<Vec<StashInfo>> {
        self.inner.stashes.read().clone()
    }

    /// `commit.template`'s text as of the last refs reload.
    pub fn commit_template(&self) -> Option<String> {
        self.inner.commit_template.read().clone()
    }

    /// The work trees, the main one first; one alone means no linked ones.
    pub fn worktrees(&self) -> Vec<ferris_core::WorktreeInfo> {
        self.inner.worktrees.read().clone()
    }

    /// The git-flow set-up; `None` when git-flow isn't set up here.
    pub fn flow_config(&self) -> Option<ferris_core::FlowConfig> {
        self.inner.flow.read().clone()
    }

    /// The submodules as of the last refs reload.
    pub fn submodules(&self) -> Arc<Vec<SubmoduleInfo>> {
        self.inner.submodules.read().clone()
    }

    pub fn history(&self) -> Arc<HistorySnapshot> {
        self.inner.history.read().clone()
    }

    /// The text of history rows, read on demand.
    pub fn row_texts(&self) -> RowTexts {
        RowTexts {
            inner: self.inner.clone(),
        }
    }

    pub fn reload_refs(&self) {
        reload_refs(&self.inner);
    }

    /// The operation in progress as of the last check.
    pub fn state(&self) -> RepoState {
        *self.inner.state.lock()
    }

    /// Read the repo state and send it as `RepoStateChanged`. After that it
    /// is sent whenever it changes (an op, or the watcher).
    pub fn reload_state(&self) {
        run(&self.inner, "state", |inner| {
            // Read under the lock, as check_state does, so an older read
            // can't publish last.
            let mut known = inner.state.lock();
            let now = inner.repo.state()?;
            *known = now;
            inner.send(Event::RepoStateChanged(now));
            Ok(())
        });
    }

    /// Walk history from scratch with `opts`, publishing each page as it fills.
    /// A newer reload cancels this one.
    pub fn reload_history(&self, opts: LogOptions) {
        reload_history(&self.inner, Some(opts));
    }

    /// Read one commit's message and changed files off the UI thread. The UI
    /// drops answers for a commit that is no longer selected.
    pub fn load_commit(&self, id: Oid) {
        run(&self.inner, "commit", move |inner| {
            let detail = inner.repo.commit(id)?;
            inner.send(Event::CommitLoaded(Arc::new(detail)));
            Ok(())
        });
    }

    /// Diff off the UI thread (blobs are read and hunks computed here).
    pub fn load_diff(&self, spec: DiffSpec, opts: ferris_core::DiffOptions) {
        // Named by what it reads, so the app can put a failure where it
        // belongs: a commit's details, or the banner for the working tree.
        let job = match spec {
            DiffSpec::Staged { .. } | DiffSpec::Unstaged { .. } => "working diff",
            _ => "diff",
        };
        fn latest<'a>(inner: &'a Inner, spec: &DiffSpec) -> Option<&'a Latest> {
            match spec {
                DiffSpec::Staged { path: None } => Some(&inner.staged_diff_latest),
                DiffSpec::Unstaged { path: None } => Some(&inner.unstaged_diff_latest),
                _ => None,
            }
        }
        // Numbered when asked for, not when the pool gets to it.
        let generation = match latest(&self.inner, &spec) {
            Some(latest) => latest.begin(),
            None => self.inner.other_diffs.begin(),
        };
        run(&self.inner, job, move |inner| {
            let files = inner.repo.diff(&spec, &opts)?;
            let send = || {
                inner.send(Event::DiffLoaded {
                    spec: spec.clone(),
                    files: Arc::new(files),
                })
            };
            match latest(inner, &spec) {
                Some(latest) => latest.publish(generation, send),
                None => inner.other_diffs.publish(&spec, generation, send),
            }
            Ok(())
        });
    }

    /// Run a mutating op off the UI thread. Success sends `OpFinished`; a
    /// failure sends `JobFailed` with the classified error.
    pub fn run_op(&self, op: GitOp) {
        tracing::info!("op: {}", op.command_line());
        let named = op.clone();
        let queued = op.is_network().then(|| queue_cancellable(&self.inner));
        run_write_for(&self.inner, "op", Some(named), move |inner| {
            // A reset backs up what it would lose and reports where it was.
            if let GitOp::Reset { target, mode } = op {
                let record = inner.repo.reset_to(target, mode, &OpContext::default())?;
                if !record.backups.is_empty() {
                    inner.send(Event::Discarded(record.backups.clone()));
                }
                inner.send(Event::ResetDone(record));
                check_state(inner)?;
                inner.send(Event::OpFinished(op));
                return Ok(());
            }
            // Abort puts every tracked file back as it was before the merge
            // or rebase, conflict fixes included: keep them first.
            if let GitOp::Sequencer {
                action: SequencerAction::Abort,
                ..
            } = op
            {
                let backups = inner.repo.back_up_tracked_changes(
                    Vec::new(),
                    &op.description(),
                    &OpContext::default(),
                )?;
                if !backups.is_empty() {
                    inner.send(Event::Discarded(backups));
                }
            }
            if !op.is_network() {
                return finish_op(inner, op, &OpContext::default());
            }
            // Fetch, pull, push: report progress, and can be cancelled.
            let events = inner.events.clone();
            let reported = op.clone();
            let ctx = OpContext {
                progress: Some(progress_sink(move |p| {
                    let _ = events.send(Event::Progress(reported.clone(), p));
                })),
                cancel: match queued {
                    Some(token) => start_cancellable(inner, token),
                    None => cancellable(inner),
                },
            };
            finish_op(inner, op, &ctx)
        });
    }

    /// Reset the current branch to `target`. A hard reset backs up changed
    /// files first (sent as `Discarded`); then `ResetDone` and `OpFinished`.
    /// (`run_op` with `GitOp::Reset` does the same.)
    pub fn reset(&self, target: Oid, mode: ResetMode) {
        self.run_op(GitOp::Reset { target, mode });
    }

    /// Undo a reset: back to where the branch was, then the saved files
    /// written back (`Restored` for each). Sends `OpFinished`.
    pub fn undo_reset(&self, record: ResetRecord) {
        let named = GitOp::Reset {
            target: record.from,
            mode: record.mode,
        };
        run_write_for(&self.inner, "op", Some(named), move |inner| {
            let ctx = OpContext::default();
            let op = GitOp::Reset {
                target: record.from,
                mode: record.mode,
            };
            // Through `reset_to`, so a hard undo backs up what was edited
            // since the reset instead of overwriting it.
            let undo = inner.repo.undo_reset_to(&record, &ctx)?;
            if !undo.backups.is_empty() {
                inner.send(Event::Discarded(undo.backups));
            }
            for backup in &record.backups {
                if let Some(replaced) = inner.repo.restore(backup, &ctx)? {
                    inner.send(Event::Discarded(vec![replaced]));
                }
                inner.send(Event::Restored(backup.clone()));
            }
            inner.send(Event::OpFinished(op));
            Ok(())
        });
    }

    /// The credential helper git uses for this repository, if any.
    pub fn credential_helper(&self, url: Option<&str>) -> Option<String> {
        self.inner.repo.credential_helper(url).ok().flatten()
    }

    /// Save a login to the Keychain, after the op that asked for it worked.
    pub fn store_login(&self, login: Login) {
        run_write(&self.inner, "keychain", move |inner| {
            inner.repo.store_login("osxkeychain", &login)
        });
    }

    /// Stop the running fetch, pull or push. Git is stopped and the
    /// repository is left as it was before the op's last step.
    /// The repository is being closed: stop the work nobody will see. A
    /// history walk still running ends at its next row, network ops are
    /// cancelled and no auto-fetch starts. Local writes already queued
    /// (a discard, a commit) still run: see [`Self::is_writing`].
    pub fn shut_down(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.history_generation.fetch_add(1, Ordering::SeqCst);
        self.cancel_job();
    }

    /// A write is queued or running. Its events (backups to keep among
    /// them) are still to come.
    pub fn is_writing(&self) -> bool {
        self.inner.writes_pending.load(Ordering::SeqCst) > 0
    }

    /// Cancel the user's network op, queued or running, and whatever
    /// network job runs now (an auto-fetch it waits behind, say).
    pub fn cancel_job(&self) {
        for cancel in self.inner.queued_cancel.lock().iter() {
            cancel.cancel();
        }
        if let Some(cancel) = self.inner.job_cancel.lock().as_ref() {
            cancel.cancel();
        }
    }

    /// Run an op that checks out a branch. Local changes in the way come
    /// back as `CheckoutBlocked`; other failures as `JobFailed`.
    pub fn switch(&self, op: GitOp) {
        run_write_for(&self.inner, "op", Some(op.clone()), move |inner| {
            match inner.repo.run_op(&op, &OpContext::default()) {
                Ok(_) => inner.send(Event::OpFinished(op)),
                Err(GitError::DirtyWorktree { paths }) => {
                    inner.send(Event::CheckoutBlocked { op, paths })
                }
                Err(err) => return Err(err),
            }
            Ok(())
        });
    }

    /// Stash every local change, then run the checkout `op`.
    pub fn stash_then_switch(&self, op: GitOp) {
        run_write_for(&self.inner, "op", Some(op.clone()), move |inner| {
            inner.repo.stash_then_switch(&op, &OpContext::default())?;
            inner.send(Event::OpFinished(op));
            Ok(())
        });
    }

    /// Fetch every `every` in the background, or never with `None`.
    pub fn set_auto_fetch(&self, every: Option<Duration>) {
        self.inner.auto_fetch.lock().set_every(every);
    }

    /// Called now and then by the app with the time; starts a fetch of every
    /// remote when one is due and no other write is queued or running.
    pub fn auto_fetch_tick(&self, now: Instant) {
        if self.inner.closed.load(Ordering::SeqCst) {
            return;
        }
        let busy = self.inner.writes_pending.load(Ordering::SeqCst) > 0;
        if self.inner.auto_fetch.lock().due(now, busy) {
            let op = GitOp::Fetch {
                remote: None,
                prune: false,
            };
            // Cancellable like any fetch: a stalled one would otherwise hold
            // up every write queued behind it. Quiet: no progress, and its
            // own event, so the app doesn't take it for the user's write.
            // Reachable from the moment it is queued, so a cancel or a shut
            // down before it starts stops it too.
            let queued = queue_cancellable(&self.inner);
            run_write(&self.inner, "auto-fetch", move |inner| {
                let ctx = OpContext {
                    progress: None,
                    cancel: start_cancellable(inner, queued),
                };
                let result = inner.repo.run_op(&op, &ctx);
                *inner.job_cancel.lock() = None;
                match result {
                    Ok(_) => inner.send(Event::AutoFetched),
                    Err(GitError::Cancelled) => {}
                    Err(err) => return Err(err),
                }
                Ok(())
            });
        }
    }

    /// The last status loaded; `None` before the first `reload_status`.
    pub fn status(&self) -> Option<Arc<Vec<StatusEntry>>> {
        self.inner.status.read().clone()
    }

    /// Reload status in the background. `StatusChanged` follows only if it
    /// differs from the last one sent. Writes reload it themselves.
    pub fn reload_status(&self) {
        run(&self.inner, "status", load_status);
    }

    /// Back up, then discard. Sends `Discarded` with the backups.
    pub fn discard(&self, what: Discard) {
        run_write(&self.inner, "discard", move |inner| {
            let ctx = OpContext::default();
            // Recorded before anything is discarded: if a later step fails,
            // what the earlier ones discarded is still in the list.
            let backups = inner.repo.back_up_for(&what, &ctx)?;
            if !backups.is_empty() {
                inner.send(Event::Discarded(backups));
            }
            inner.repo.discard_backed_up(&what, &ctx)
        });
    }

    /// Put a backup back. What it replaces is saved first and sent as
    /// `Discarded`, then `Restored`.
    pub fn restore(&self, backup: Backup) {
        run_write(&self.inner, "restore", move |inner| {
            if let Some(previous) = inner.repo.restore(&backup, &OpContext::default())? {
                inner.send(Event::Discarded(vec![previous]));
            }
            inner.send(Event::Restored(backup));
            Ok(())
        });
    }

    /// The repository's `.git/config`, to open in an editor.
    pub fn config_path(&self) -> std::path::PathBuf {
        self.inner.repo.config_path()
    }

    /// Reads Repository Settings from any thread.
    pub fn repo_settings_reader(
        &self,
    ) -> impl Fn() -> Result<ferris_core::RepoSettings> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move || inner.repo.repo_settings()
    }

    /// HEAD's message, to fill the editor when amending (a quick read, so it
    /// is answered directly).
    pub fn head_message(&self) -> Result<Option<String>> {
        self.inner.repo.head_message()
    }

    /// `(name, email)` commits are made as, if configured.
    pub fn identity(&self) -> Option<(String, String)> {
        self.inner.repo.identity()
    }

    /// Whether the repository says how `git pull` joins diverged branches.
    pub fn pull_is_configured(&self) -> bool {
        self.inner.repo.pull_is_configured()
    }

    /// Every git command run for this repository, oldest first.
    pub fn command_log(&self) -> Vec<CommandLogEntry> {
        self.inner.repo.command_log()
    }

    /// Changes whenever a command is logged: compare it before copying the
    /// log.
    pub fn command_log_version(&self) -> u64 {
        self.inner.repo.command_log_sink().recorded()
    }

    /// Records non-git commands (custom actions) in the command log, from
    /// any thread.
    pub fn command_recorder(
        &self,
    ) -> impl Fn(String, std::time::SystemTime, std::time::Duration, Option<i32>, &[u8], &str)
    + Send
    + Sync
    + 'static {
        let inner = self.inner.clone();
        move |line, started, duration, code, stdout, stderr| {
            inner
                .repo
                .command_log_sink()
                .record(line, started, duration, code, stdout, stderr)
        }
    }

    /// Reads commit messages from any thread (Copy Message, off the UI thread).
    pub fn message_reader(&self) -> impl Fn(Oid) -> Result<String> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move |id| inner.repo.message(id)
    }

    /// Reads a file's history from any thread (File history).
    pub fn file_log_reader(
        &self,
    ) -> impl Fn(&std::path::Path) -> Result<Vec<ferris_core::FileCommit>> + Send + Sync + 'static
    {
        let inner = self.inner.clone();
        move |path| inner.repo.file_log(path)
    }

    /// Searches history from any thread (the Search screen).
    pub fn search_reader(
        &self,
    ) -> impl Fn(ferris_core::SearchMode, &str) -> Result<Vec<ferris_core::CommitSummary>>
    + Send
    + Sync
    + 'static {
        let inner = self.inner.clone();
        // Searched where History looks, remotes only when it shows them.
        move |mode, text| {
            let remotes = inner.history_opts.lock().include_remotes;
            inner.repo.search(mode, text, remotes)
        }
    }

    /// Which of the given paths git sends through LFS, from any thread.
    pub fn lfs_paths_reader(
        &self,
    ) -> impl Fn(&[std::path::PathBuf]) -> Result<std::collections::HashSet<std::path::PathBuf>>
    + Send
    + Sync
    + 'static {
        let inner = self.inner.clone();
        move |paths| inner.repo.lfs_paths(paths)
    }

    /// The files locked on the LFS server, from any thread (it asks the
    /// server, so not on every refresh).
    pub fn lfs_locks_reader(
        &self,
    ) -> impl Fn() -> Result<Vec<ferris_core::LfsLock>> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move || inner.repo.lfs_locks()
    }

    /// Re-merges a conflicted file from its three stages, for the built-in
    /// merge, from any thread.
    pub fn conflict_merge_reader(
        &self,
    ) -> impl Fn(&std::path::Path) -> Result<String> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move |path| inner.repo.conflict_merge(path)
    }

    /// Resolves an id, branch, tag or revision to a commit from any thread
    /// (Jump to Commit).
    pub fn resolve_reader(
        &self,
    ) -> impl Fn(&str) -> Result<Option<ferris_core::Oid>> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move |text| inner.repo.resolve_commit(text)
    }

    /// Lists the commits an interactive rebase onto `base` would replay,
    /// from any thread.
    pub fn rebase_plan_reader(
        &self,
    ) -> impl Fn(ferris_core::Oid) -> Result<Vec<ferris_core::RebaseCommit>> + Send + Sync + 'static
    {
        let inner = self.inner.clone();
        move |base| inner.repo.rebase_plan(base)
    }

    /// Blames a file from any thread (Annotate Selected…); `None` blames
    /// the working tree's version.
    pub fn blame_reader(
        &self,
    ) -> impl Fn(&std::path::Path, Option<Oid>) -> Result<ferris_core::Blame> + Send + Sync + 'static
    {
        let inner = self.inner.clone();
        move |path, rev| inner.repo.blame(path, rev)
    }

    /// Diffs from any thread, for screens with their own selection (File
    /// history), so their loads never cross the History tab's.
    pub fn diff_reader(
        &self,
    ) -> impl Fn(&DiffSpec) -> Result<Vec<FileDiff>> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move |spec| inner.repo.diff(spec, &ferris_core::DiffOptions::default())
    }

    /// Reads blobs from any thread (the UI highlights on its own executor).
    pub fn blob_reader(&self) -> impl Fn(Oid) -> Result<Vec<u8>> + Send + Sync + 'static {
        let inner = self.inner.clone();
        move |id| inner.repo.blob(id)
    }

    /// Watch `.git/` and reload refs and history when they change on disk (a
    /// commit from the terminal, another tool's fetch). Stops when the service
    /// is dropped.
    pub fn start_watching(&mut self) -> std::result::Result<(), notify::Error> {
        let inner = self.inner.clone();
        let git_dir = self.inner.repo.git_dir().to_path_buf();
        let common_dir = self.inner.repo.common_dir();
        let workdir = self.inner.repo.workdir().map(Path::to_path_buf);
        self.watcher = Some(watcher::start(
            &git_dir,
            &common_dir,
            workdir.as_deref(),
            move |changes| {
                // Our own writes reload status as they finish; the echo they
                // cause here computes the same status and sends nothing.
                if changes.index || changes.worktree {
                    run(&inner, "status", load_status);
                }
                if changes.state {
                    run(&inner, "state", check_state);
                }
                if changes.refs {
                    reload_refs(&inner);
                    // The saved filter, read under the same lock that numbers
                    // the walk, so a filter the UI sets meanwhile wins.
                    reload_history(&inner, None);
                }
            },
        )?);
        self.inner.watching.store(true, Ordering::SeqCst);
        Ok(())
    }

    #[cfg(test)]
    fn run(&self, job: &'static str, f: impl FnOnce(&Inner) -> Result<()> + Send + 'static) {
        run(&self.inner, job, f);
    }
}

/// A token for a network op being queued, which `cancel_job` reaches
/// while it waits.
fn queue_cancellable(inner: &Inner) -> CancelToken {
    let token = CancelToken::new();
    inner.queued_cancel.lock().push(token.clone());
    token
}

/// The queued op starts: its token moves to the running job's slot.
fn start_cancellable(inner: &Inner, token: CancelToken) -> CancelToken {
    inner.queued_cancel.lock().retain(|t| !t.same(&token));
    *inner.job_cancel.lock() = Some(token.clone());
    token
}

/// A new cancel token that `cancel_job` reaches.
fn cancellable(inner: &Inner) -> CancelToken {
    let cancel = CancelToken::new();
    *inner.job_cancel.lock() = Some(cancel.clone());
    cancel
}

/// Run `op`, check the repo state (a merge that stops on conflicts fails
/// but starts one), then report the op's own outcome. The op's error wins
/// over a failed state check: it is the one the user needs to see.
fn finish_op(inner: &Inner, op: GitOp, ctx: &OpContext) -> Result<()> {
    let result = inner.repo.run_op(&op, ctx);
    *inner.job_cancel.lock() = None;
    let state = check_state(inner);
    match result {
        Ok(_) => inner.send(Event::OpFinished(op)),
        Err(GitError::Cancelled) => inner.send(Event::OpCancelled(op)),
        Err(err) => {
            if let Err(state) = state {
                tracing::warn!("repo state unreadable after a failed op: {state}");
            }
            return Err(err);
        }
    }
    state
}

fn check_state(inner: &Inner) -> Result<()> {
    // Read under the lock: two checks at once (a write's and the watcher's)
    // then publish in the order they read, so the last read wins.
    let mut known = inner.state.lock();
    let now = inner.repo.state()?;
    if *known != now {
        *known = now;
        inner.send(Event::RepoStateChanged(now));
    }
    Ok(())
}

fn reload_refs(inner: &Arc<Inner>) {
    if inner.closed.load(Ordering::SeqCst) {
        return;
    }
    run(inner, "refs", |inner| {
        // Refs reload after every write and on every watcher change, so two
        // can overlap: without this an older read could land last.
        let generation = inner.refs_latest.begin();
        let head = inner.repo.head()?;
        let refs = Arc::new(inner.repo.refs()?);
        let stashes = Arc::new(inner.repo.stashes()?);
        let remotes = Arc::new(inner.repo.remotes()?);
        // A submodule list that can't be read shouldn't hide the refs.
        let submodules = Arc::new(inner.repo.submodules().unwrap_or_else(|e| {
            tracing::warn!("couldn't list submodules: {e}");
            Vec::new()
        }));
        let template = inner.repo.commit_template().unwrap_or_else(|e| {
            tracing::warn!("commit template: {e}");
            None
        });
        let worktrees = inner.repo.worktrees().unwrap_or_else(|e| {
            tracing::warn!("couldn't list work trees: {e}");
            Vec::new()
        });
        let flow = inner.repo.flow_config().unwrap_or_else(|e| {
            tracing::warn!("git-flow config: {e}");
            None
        });
        inner.refs_latest.publish(generation, || {
            *inner.submodules.write() = submodules;
            *inner.commit_template.write() = template;
            *inner.flow.write() = flow;
            *inner.worktrees.write() = worktrees;
            *inner.head.write() = Some(head);
            *inner.remotes.write() = remotes;
            *inner.stashes.write() = stashes;
            *inner.refs.write() = refs.clone();
            inner.send(Event::RefsChanged(refs));
        });
        Ok(())
    });
}

/// Walk the history again with `opts`, or with the saved filter (`None`).
fn reload_history(inner: &Arc<Inner>, opts: Option<LogOptions>) {
    // A closed tab kept while its writes finish: a new walk would undo
    // the cancel `shut_down` made, for rows no one sees.
    if inner.closed.load(Ordering::SeqCst) {
        return;
    }
    // Numbered and saved together, so the saved filter is the newest walk's.
    let (opts, generation) = {
        let mut saved = inner.history_opts.lock();
        if let Some(opts) = opts {
            *saved = opts;
        }
        (
            saved.clone(),
            inner.history_generation.fetch_add(1, Ordering::SeqCst) + 1,
        )
    };
    run(inner, "history", move |inner| {
        let current = || inner.history_generation.load(Ordering::SeqCst) == generation;
        inner.row_texts.lock().retry_failed();
        let mut builder = HistoryBuilder::new();
        // The walk reads ids and parents only. The first screens' text is
        // read before the first page goes out, so the list never opens on
        // placeholders.
        let mut first = Vec::with_capacity(PREFILL_ROWS);
        let prefill = |ids: &[Oid]| {
            let read = inner.repo.summaries(ids);
            inner.row_texts.lock().prefill(&read);
        };
        let walked = inner.repo.walk_graph(&opts, |id, parents| {
            if !current() {
                return ControlFlow::Break(());
            }
            let page = builder.push(id, parents);
            if first.len() < PREFILL_ROWS {
                first.push(id);
                if first.len() == PREFILL_ROWS {
                    prefill(&first);
                }
            }
            if let Some(page) = page {
                inner.publish_history(generation, page);
            }
            ControlFlow::Continue(())
        });
        match walked {
            Ok(()) => {}
            // Refs moved under a walk a newer one replaces (a gc, a prune):
            // its error is about a list no one will see.
            Err(_) if !current() => return Ok(()),
            Err(err) => return Err(err),
        }
        if first.len() < PREFILL_ROWS {
            prefill(&first);
        }
        inner.publish_history(generation, builder.finish());
        Ok(())
    });
}

/// Rows whose text the history walk keeps for the list's first screens.
const PREFILL_ROWS: usize = 512;

/// Run a read on the shared pool; an error or a panic becomes `Event::JobFailed`.
fn run(
    inner: &Arc<Inner>,
    job: &'static str,
    f: impl FnOnce(&Inner) -> Result<()> + Send + 'static,
) {
    spawn(&inner.pool, inner, job, f);
}

/// The conflicted files status lists, for a conflict whose paths git only
/// gave in free text (rename/delete, file/directory).
fn conflicted_paths(inner: &Inner) -> Vec<std::path::PathBuf> {
    inner
        .repo
        .status()
        .map(|entries| {
            entries
                .into_iter()
                .filter(|e| e.conflict.is_some())
                .map(|e| e.path)
                .collect()
        })
        .unwrap_or_default()
}

/// Run a write on the write queue: one at a time, in the order sent. Status
/// is reloaded after it, failed or not (a failure can still change files).
fn run_write(
    inner: &Arc<Inner>,
    job: &'static str,
    f: impl FnOnce(&Inner) -> Result<()> + Send + 'static,
) {
    run_write_for(inner, job, None, f);
}

/// [`run_write`] for a write running `op`, named in its failure events.
fn run_write_for(
    inner: &Arc<Inner>,
    job: &'static str,
    op: Option<GitOp>,
    f: impl FnOnce(&Inner) -> Result<()> + Send + 'static,
) {
    inner.writes_pending.fetch_add(1, Ordering::SeqCst);
    let shared = inner.clone();
    spawn(&inner.writes, inner, job, move |inner| {
        // Counted down however the job ends, panics included.
        let pending = Pending(&inner.writes_pending);
        let started = std::time::SystemTime::now();
        // Caught here rather than by the pool, so a write that panics part
        // way still reloads status below: it may have changed files.
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(inner)))
            .unwrap_or_else(|panic| {
                Err(GitError::Other {
                    command: job.to_owned(),
                    stderr: format!("panicked: {}", pool::panic_message(panic.as_ref())),
                })
            });
        let result = ran.or_else(|err| {
            // Report it here, with the git run that failed.
            let command = failed_run_since(inner, started);
            inner.send(match err {
                GitError::Conflict { paths } => Event::Conflicted {
                    job,
                    op: op.clone(),
                    paths: if paths.is_empty() {
                        conflicted_paths(inner)
                    } else {
                        paths
                    },
                    command,
                },
                err => Event::JobFailed {
                    job,
                    op: op.clone(),
                    error: err.to_string(),
                    command,
                },
            });
            Ok(())
        });
        // The op is over; reloading status may overlap a fetch.
        drop(pending);
        if let Err(err) = load_status(inner) {
            inner.send(Event::JobFailed {
                job: "status",
                op: None,
                error: err.to_string(),
                command: None,
            });
        }
        // Not watching (it failed to start): nothing else would show what
        // the write did to branches, history or the repository's state.
        if !inner.watching.load(Ordering::SeqCst) {
            reload_refs(&shared);
            reload_history(&shared, None);
            run(&shared, "state", check_state);
        }
        result
    });
}

struct Pending<'a>(&'a AtomicUsize);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Load status and publish it if it is the newest load and differs from what
/// was sent last.
/// Keeps the newest of several loads of the same thing that run at once on
/// the pool: a load that started earlier but finished later is dropped.
#[derive(Default)]
struct Latest {
    next: AtomicU64,
    published: Mutex<u64>,
}

impl Latest {
    /// Call before reading; the number orders this load against the others.
    fn begin(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Runs `publish` unless a newer load already published. It runs under
    /// the lock, so the events it sends arrive in load order.
    fn publish(&self, generation: u64, publish: impl FnOnce()) {
        let mut published = self.published.lock();
        if generation < *published {
            return;
        }
        *published = generation;
        publish();
    }
}

/// [`Latest`] for many specs: numbers from one counter, the newest
/// published kept per spec (for the few most recent ones).
#[derive(Default)]
struct SpecLatest {
    next: AtomicU64,
    published: Mutex<std::collections::VecDeque<(DiffSpec, u64)>>,
}

impl SpecLatest {
    /// Specs remembered; an older one asked again simply publishes.
    const KEPT: usize = 32;

    fn begin(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn publish(&self, spec: &DiffSpec, generation: u64, publish: impl FnOnce()) {
        let mut published = self.published.lock();
        match published.iter_mut().find(|(s, _)| s == spec) {
            Some((_, newest)) if generation < *newest => return,
            Some((_, newest)) => *newest = generation,
            None => {
                if published.len() == Self::KEPT {
                    published.pop_front();
                }
                published.push_back((spec.clone(), generation));
            }
        }
        publish();
    }
}

fn load_status(inner: &Inner) -> Result<()> {
    let generation = inner.status_latest.begin();
    let status = inner.repo.status()?;
    publish_status(inner, generation, status);
    Ok(())
}

fn publish_status(inner: &Inner, generation: u64, status: Vec<StatusEntry>) {
    inner.status_latest.publish(generation, || {
        let mut current = inner.status.write();
        if current.as_deref() == Some(&status) {
            return;
        }
        let status = Arc::new(status);
        *current = Some(status.clone());
        drop(current);
        inner.send(Event::StatusChanged(status));
    });
}

/// The last git run since `started` on this thread (the write's own, not a
/// read running beside it) that did not succeed.
fn failed_run_since(inner: &Inner, started: std::time::SystemTime) -> Option<CommandLogEntry> {
    let here = std::thread::current().id();
    inner
        .repo
        .command_log()
        .into_iter()
        .rev()
        .filter(|e| e.thread == Some(here))
        .take_while(|e| e.started >= started)
        .find(|e| e.exit_code != Some(0))
}

fn spawn(
    pool: &Pool,
    inner: &Arc<Inner>,
    job: &'static str,
    f: impl FnOnce(&Inner) -> Result<()> + Send + 'static,
) {
    let worker = inner.clone();
    let events = inner.events.clone();
    pool.spawn(
        move || {
            if let Err(err) = f(&worker) {
                worker.send(Event::JobFailed {
                    job,
                    op: None,
                    error: err.to_string(),
                    command: None,
                });
            }
        },
        move |error| {
            let _ = events.send(Event::JobFailed {
                job,
                op: None,
                error,
                command: None,
            });
        },
    );
}

impl Inner {
    fn send(&self, event: Event) {
        // The UI may already be gone; nothing to do then.
        let _ = self.events.send(event);
    }

    /// Publish unless a newer reload has started. Checked under the lock so a
    /// cancelled walk can never overwrite a newer snapshot.
    fn publish_history(&self, generation: u64, snapshot: HistorySnapshot) {
        let snapshot = Arc::new(snapshot);
        let mut slot = self.history.write();
        if self.history_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        *slot = snapshot.clone();
        // Sent under the lock (the channel is unbounded, so this never blocks)
        // so events arrive in the same order as the snapshots were stored.
        self.send(Event::HistoryChanged(snapshot));
    }
}

#[cfg(test)]
mod latest_tests {
    use super::Latest;

    #[test]
    fn a_load_asked_for_earlier_that_finishes_later_is_dropped() {
        let latest = Latest::default();
        let (old, new) = (latest.begin(), latest.begin());
        let mut sent = Vec::new();
        latest.publish(new, || sent.push("new"));
        latest.publish(old, || sent.push("old"));
        assert_eq!(sent, ["new"]);
        let newest = latest.begin();
        latest.publish(newest, || sent.push("newest"));
        assert_eq!(sent, ["new", "newest"]);
    }
}

#[cfg(test)]
mod tests;
