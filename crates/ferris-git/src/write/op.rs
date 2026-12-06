use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ferris_core::{
    ApplyTarget, ExternalTool, FlowKind, GitError, IdentityKey, Oid, Patch, RepoState, Result,
    ToolCommand,
};

use crate::cli::{CancelToken, Request};
use crate::errors::classify;
use crate::repository::Repository;

/// Every mutating or network operation, as plain data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOp {
    /// Add paths to the index; no paths means every change, untracked included.
    Stage {
        paths: Vec<PathBuf>,
    },
    /// Take paths out of the index (back to HEAD); no paths means everything.
    Unstage {
        paths: Vec<PathBuf>,
    },
    /// Remove paths from the index but keep the files.
    StopTracking {
        paths: Vec<PathBuf>,
    },
    Commit(CommitOptions),
    /// Save files' bytes as blobs (`hash-object -w --no-filters`) before they
    /// are discarded; stdout lists the ids in order.
    BackUp {
        paths: Vec<PathBuf>,
    },
    /// Put tracked files back to their staged content (unstaged changes go).
    Discard {
        paths: Vec<PathBuf>,
    },
    /// Delete untracked files.
    DeleteUntracked {
        paths: Vec<PathBuf>,
    },
    /// Apply a line or hunk patch from `ferris_diff::build_patch`: stage,
    /// unstage or discard, by target.
    ApplyPatch {
        patch: Patch,
        target: ApplyTarget,
    },
    /// A new branch at `start` (a branch, tag or commit; HEAD when `None`),
    /// checked out when `checkout`.
    CreateBranch {
        name: String,
        start: Option<String>,
        checkout: bool,
    },
    /// Switch to a local branch.
    Checkout {
        branch: String,
    },
    RenameBranch {
        from: String,
        to: String,
    },
    /// `force` deletes a branch whose commits are on no other branch; the
    /// app asks first. Without it, that case fails as `NotFullyMerged`.
    DeleteBranch {
        name: String,
        force: bool,
    },
    /// Track `upstream` (like `origin/main`), or stop tracking with `None`.
    SetUpstream {
        branch: String,
        upstream: Option<String>,
    },
    /// A local branch named after `remote_branch` (`origin/x` makes `x`),
    /// tracking it, checked out.
    TrackRemoteBranch {
        remote_branch: String,
    },
    /// Put local changes on the stash.
    StashPush {
        message: String,
        include_untracked: bool,
        keep_index: bool,
    },
    /// Put a stash's changes back; `index` restores what was staged as
    /// staged. The stash stays.
    StashApply {
        stash: StashRef,
        index: bool,
    },
    /// Apply a stash and drop it. On a conflict the stash is kept.
    StashPop {
        stash: StashRef,
    },
    /// Delete a stash. The app asks first.
    StashDrop {
        stash: StashRef,
    },
    /// A new branch at the commit the stash was made on, checked out, with
    /// the stash applied and dropped.
    StashBranch {
        name: String,
        stash: StashRef,
    },
    /// A tag at `target` (HEAD when `None`): annotated when there is a
    /// message, lightweight when not.
    CreateTag {
        name: String,
        target: Option<String>,
        message: Option<String>,
    },
    DeleteTag {
        name: String,
    },
    PushTag {
        remote: String,
        name: String,
    },
    DeleteRemoteTag {
        remote: String,
        name: String,
    },
    /// Delete branch `name` on `remote`, and its remote-tracking branch
    /// here. The app asks first.
    DeleteRemoteBranch {
        remote: String,
        name: String,
    },
    AddRemote {
        name: String,
        url: String,
    },
    SetRemoteUrl {
        name: String,
        url: String,
    },
    RemoveRemote {
        name: String,
    },
    /// Write a patch file (`dest`, absolute).
    CreatePatch {
        source: PatchSource,
        dest: PathBuf,
    },
    /// A new work tree at `path` (absolute) on `branch`: the branch is made
    /// from HEAD when `new_branch`, else an existing one is checked out
    /// there.
    WorktreeAdd {
        path: PathBuf,
        branch: String,
        new_branch: bool,
    },
    /// Remove a linked work tree. Git refuses when it has changes,
    /// untracked files or is locked; ignored files (`.env`, build output)
    /// are deleted with it, which the confirm dialog says.
    WorktreeRemove {
        path: PathBuf,
    },
    /// Forget work trees whose folders are gone.
    WorktreePrune,
    /// Save `commit`'s files as an archive (`dest`, absolute); the format
    /// comes from its extension: .zip, .tar.gz (.tgz) or .tar.
    Archive {
        commit: Oid,
        dest: PathBuf,
    },
    /// Apply a patch file (`file`, absolute).
    ApplyPatchFile {
        file: PathBuf,
        to: PatchDestination,
    },
    /// Set up git-flow on these branches; the development branch is made
    /// from production when missing, then checked out.
    FlowInit {
        production: String,
        development: String,
    },
    /// Start a flow branch (`feature/login`) from `base`, and check it out.
    FlowStart {
        kind: FlowKind,
        branch: String,
        base: String,
    },
    /// Finish a flow branch as git-flow does: merge it into production and
    /// tag it (releases and hotfixes), merge it into development, delete it.
    FlowFinish {
        kind: FlowKind,
        branch: String,
        production: String,
        development: String,
        tag: Option<String>,
    },
    /// Send files matching `pattern` through LFS (a line in the top-level
    /// .gitattributes), or stop.
    LfsTrack {
        pattern: String,
    },
    LfsUntrack {
        pattern: String,
    },
    /// Download the LFS files the checkout needs.
    LfsPull,
    /// Upload every local LFS file `remote` lacks.
    LfsPush {
        remote: String,
    },
    LfsLock {
        path: PathBuf,
    },
    /// `force` breaks someone else's lock.
    LfsUnlock {
        path: PathBuf,
        force: bool,
    },
    /// Clone `url` into `path` as a new submodule, staged.
    SubmoduleAdd {
        url: String,
        path: PathBuf,
    },
    /// Check submodules out at their recorded commits, cloning (`init`)
    /// those not yet here. No paths: every submodule.
    SubmoduleUpdate {
        paths: Vec<PathBuf>,
        init: bool,
    },
    /// Copy submodule URLs from .gitmodules into this repository's config.
    SubmoduleSync {
        paths: Vec<PathBuf>,
    },
    /// Write `content` to a conflicted file and stage it (the built-in
    /// merge's Save). Goes through `Discard::Resolved`, which backs the
    /// file up first.
    WriteResolved {
        path: PathBuf,
        content: String,
    },
    /// Set `user.name` or `user.email` in this repository's own config, or
    /// with `None` remove it so the global one applies.
    SetIdentity {
        key: IdentityKey,
        value: Option<String>,
    },
    /// Push `branch` to the same name on `remote`. `set_upstream` makes it
    /// track what it was pushed to; `tags` pushes every tag too. `force`
    /// overwrites the remote branch only if it is still where this
    /// repository last saw it (`--force-with-lease --force-if-includes`);
    /// the app asks first.
    Push {
        remote: String,
        branch: String,
        set_upstream: bool,
        tags: bool,
        force: bool,
        /// The branch on the remote, when it isn't named like `branch`
        /// (a branch made from `origin/main` and tracking it).
        remote_branch: Option<String>,
    },
    /// Pull the current branch from its upstream.
    Pull {
        mode: PullMode,
    },
    /// Fetch one remote, or every remote with `None`. `prune` drops
    /// remote-tracking branches whose branch is gone from the remote.
    Fetch {
        remote: Option<String>,
        prune: bool,
    },
    /// Go on with, skip a step of, or abort the operation in progress.
    Sequencer {
        sequence: Sequence,
        action: SequencerAction,
    },
    /// Merge `branch` (a branch, tag or commit) into the current branch.
    Merge {
        branch: String,
        mode: MergeMode,
    },
    /// Move the current branch to `target`. Use `Repository::reset_to`,
    /// which backs up what a hard reset would lose.
    Reset {
        target: Oid,
        mode: ResetMode,
    },
    /// Apply `commit`'s change onto the current branch as a new commit.
    CherryPick {
        commit: Oid,
    },
    /// Undo `commit`'s change with a new commit.
    Revert {
        commit: Oid,
    },
    /// Check out a commit itself, leaving no branch checked out.
    CheckoutCommit {
        commit: Oid,
    },
    /// Settle conflicted files with one side's version and stage them. A
    /// file that side doesn't have (deleted there, or added only on the
    /// other side) is removed.
    TakeSide {
        paths: Vec<PathBuf>,
        side: ConflictSide,
    },
    /// Open the merge tool on a conflicted file and wait for it to close;
    /// git stages the file if the tool saved it.
    MergeTool {
        path: PathBuf,
        tool: ExternalTool,
    },
    /// Open a file's change in the diff tool and wait for it to close.
    /// Changes nothing.
    DiffTool {
        path: PathBuf,
        change: ToolChange,
        tool: ExternalTool,
    },
    /// Put one file in the index and working tree back to how it is in
    /// `source` (`restore --staged --worktree`), removing it when `source`
    /// doesn't have it. Run through `Discard::FromCommit`, which backs the
    /// file up first.
    RestoreFile {
        path: PathBuf,
        source: Oid,
    },
    /// Replay the current branch's commits on top of `onto` (a branch, tag
    /// or commit id). Conflicts stop it part way; the operation banner
    /// continues, skips or aborts it.
    Rebase {
        onto: String,
    },
    /// `git rebase -i <base>` with these steps for the commits after it.
    /// A backup ref (`BEFORE_REBASE_REF`) keeps where the branch was.
    RebaseInteractive {
        base: Oid,
        steps: Vec<RebaseStep>,
    },
    /// Add `pattern` to the repository's top-level `.gitignore` (once), then
    /// take `untrack` out of the index so the pattern applies to them.
    Ignore {
        pattern: String,
        untrack: Vec<PathBuf>,
    },
    /// Fetch objects a partial clone left on its promisor remote, by id
    /// (what git runs itself when it needs one).
    FetchObjects {
        remote: String,
        ids: Vec<Oid>,
    },
}

/// Which change of a file the diff tool shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolChange {
    /// Working tree against the index.
    Unstaged,
    /// Index against HEAD.
    Staged,
    /// What a commit did to it, against its first parent.
    Commit(Oid),
}

/// One side of a conflict, in git's words: `Ours` is HEAD's version,
/// Where the branch was before the last interactive rebase.
pub const BEFORE_REBASE_REF: &str = "refs/ferris/before-rebase";

/// What an interactive rebase does with one commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    /// Pick it with the step's new message.
    Reword,
    /// Fold into the commit before, joining the messages.
    Squash,
    /// Fold into the commit before, keeping that one's message.
    Fixup,
    /// Pick it, then stop so it can be amended.
    Edit,
    Drop,
}

impl RebaseAction {
    pub const ALL: [RebaseAction; 6] = [
        RebaseAction::Pick,
        RebaseAction::Reword,
        RebaseAction::Squash,
        RebaseAction::Fixup,
        RebaseAction::Edit,
        RebaseAction::Drop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RebaseAction::Pick => "Pick",
            RebaseAction::Reword => "Reword",
            RebaseAction::Squash => "Squash",
            RebaseAction::Fixup => "Fixup",
            RebaseAction::Edit => "Edit",
            RebaseAction::Drop => "Drop",
        }
    }

    /// Folds into the commit before it.
    pub fn folds(self) -> bool {
        matches!(self, RebaseAction::Squash | RebaseAction::Fixup)
    }
}

/// One line of an interactive rebase, in the order they are replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseStep {
    pub action: RebaseAction,
    pub id: Oid,
    /// The new message, for `Reword`.
    pub message: Option<String>,
}

/// The todo file for `steps`. Rewords pick, then amend with a message file
/// (`message_file(i)`), so git never needs an editor.
pub fn rebase_todo(steps: &[RebaseStep], message_file: impl Fn(usize) -> PathBuf) -> String {
    let mut todo = String::new();
    for (i, step) in steps.iter().enumerate() {
        let word = match step.action {
            RebaseAction::Pick | RebaseAction::Reword => "pick",
            RebaseAction::Squash => "squash",
            RebaseAction::Fixup => "fixup",
            RebaseAction::Edit => "edit",
            RebaseAction::Drop => "drop",
        };
        todo.push_str(&format!("{word} {}\n", step.id));
        if step.action == RebaseAction::Reword {
            let file = shell_quote(&message_file(i).to_string_lossy());
            todo.push_str(&format!(
                "exec git commit --amend --allow-empty --cleanup=whitespace -F {file}\n"
            ));
        }
    }
    todo
}

/// `s` in single quotes for `sh`.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `Theirs` the one coming in. (During a rebase, HEAD is the branch being
/// rebased onto, so `Ours` is theirs to the person rebasing.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    Ours,
    Theirs,
}

impl ConflictSide {
    fn flag(self) -> &'static str {
        match self {
            ConflictSide::Ours => "--ours",
            ConflictSide::Theirs => "--theirs",
        }
    }

    /// The index stage holding this side's version.
    fn stage(self) -> &'static str {
        match self {
            ConflictSide::Ours => "2",
            ConflictSide::Theirs => "3",
        }
    }
}

/// A stash by its place in the list (`stash@{index}`) and its commit. The
/// commit is checked before the op runs, so a list that has shifted since
/// it was read never makes an op hit a different stash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StashRef {
    pub index: usize,
    pub commit: Oid,
}

impl StashRef {
    fn name(&self) -> String {
        format!("stash@{{{}}}", self.index)
    }
}

/// What a reset keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// Keep the index and the working tree: the undone commits' changes
    /// end up staged.
    Soft,
    /// Keep the working tree; the undone changes end up unstaged.
    Mixed,
    /// Make the index and the working tree match `target`.
    Hard,
}

/// How a merge joins the histories.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MergeMode {
    /// Fast-forward when it can, else a merge commit.
    #[default]
    Default,
    /// Always a merge commit.
    NoFastForward,
    /// Stage the combined changes for one ordinary commit; no merge commit.
    Squash,
    /// Only a fast-forward; refuse otherwise.
    FastForwardOnly,
}

/// A multi-step operation that can stop part way for the person to act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sequence {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// `git am`.
    Mailbox,
}

impl Sequence {
    /// The sequence `state` is part way through; `None` for a clean repo
    /// or a bisect (which has no continue/skip/abort).
    pub fn of(state: RepoState) -> Option<Sequence> {
        match state {
            RepoState::Merging => Some(Sequence::Merge),
            RepoState::Rebasing { .. } => Some(Sequence::Rebase),
            RepoState::CherryPicking => Some(Sequence::CherryPick),
            RepoState::Reverting => Some(Sequence::Revert),
            RepoState::ApplyingMailbox => Some(Sequence::Mailbox),
            RepoState::Clean | RepoState::Bisecting => None,
        }
    }

    /// Whether git offers `action` here: a merge is one step, so it has no skip.
    pub fn allows(self, action: SequencerAction) -> bool {
        !(self == Sequence::Merge && action == SequencerAction::Skip)
    }

    fn command(self) -> &'static str {
        match self {
            Sequence::Merge => "merge",
            Sequence::Rebase => "rebase",
            Sequence::CherryPick => "cherry-pick",
            Sequence::Revert => "revert",
            Sequence::Mailbox => "am",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Sequence::Merge => "merge",
            Sequence::Rebase => "rebase",
            Sequence::CherryPick => "cherry-pick",
            Sequence::Revert => "revert",
            Sequence::Mailbox => "patch series",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequencerAction {
    /// Commit the resolved step and carry on.
    Continue,
    /// Drop the current step and carry on.
    Skip,
    /// Stop and put everything back as it was before the operation began.
    Abort,
}

/// How a pull joins the remote's commits with the local ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PullMode {
    /// What the repository's `pull.rebase` / `pull.ff` say.
    #[default]
    Configured,
    Merge,
    Rebase,
    FastForwardOnly,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitOptions {
    pub message: String,
    pub amend: bool,
    pub sign_off: bool,
    /// Skip the pre-commit and commit-msg hooks.
    pub no_verify: bool,
}

/// Receives progress lines (git's stderr) while an op runs.
pub type ProgressSink = Arc<dyn Fn(&str) + Send + Sync>;

/// A sink that hands on only the lines that are progress, parsed.
pub fn progress_sink(on: impl Fn(ferris_core::Progress) + Send + Sync + 'static) -> ProgressSink {
    Arc::new(move |line: &str| {
        if let Some(p) = crate::progress::parse(line) {
            on(p);
        }
    })
}

/// What every op gets: somewhere to report progress, and a way to stop.
#[derive(Clone, Default)]
pub struct OpContext {
    pub progress: Option<ProgressSink>,
    pub cancel: CancelToken,
}

impl std::fmt::Debug for OpContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpContext")
            .field("progress", &self.progress.is_some())
            .field("cancel", &self.cancel)
            .finish()
    }
}

/// A finished op.
#[derive(Debug, Clone)]
pub struct OpOutcome {
    pub command_line: String,
    pub stdout: String,
    pub stderr: String,
    pub duration: Duration,
}

impl GitOp {
    /// For people: the command log, and confirm dialogs ("Stop tracking 3 files?").
    pub fn description(&self) -> String {
        match self {
            GitOp::Stage { paths } => format!("Stage {}", targets(paths, "all changes")),
            GitOp::Unstage { paths } => format!("Unstage {}", targets(paths, "all changes")),
            GitOp::StopTracking { paths } => {
                format!("Stop tracking {}", targets(paths, "every file"))
            }
            GitOp::Commit(o) => {
                let subject = o.message.lines().next().unwrap_or("").trim();
                let mut text = if o.amend {
                    format!("Amend the last commit: \"{subject}\"")
                } else {
                    format!("Commit \"{subject}\"")
                };
                let flags: Vec<&str> = [(o.sign_off, "signed off"), (o.no_verify, "hooks skipped")]
                    .into_iter()
                    .filter_map(|(on, f)| on.then_some(f))
                    .collect();
                if !flags.is_empty() {
                    text.push_str(&format!(" ({})", flags.join(", ")));
                }
                text
            }
            GitOp::BackUp { paths } => format!("Back up {}", targets(paths, "nothing")),
            GitOp::Discard { paths } => {
                format!("Discard changes to {}", targets(paths, "nothing"))
            }
            GitOp::DeleteUntracked { paths } => format!("Delete {}", targets(paths, "nothing")),
            GitOp::ApplyPatch { patch, target } => {
                let verb = match target {
                    ApplyTarget::Index => "Stage",
                    ApplyTarget::IndexReverse => "Unstage",
                    ApplyTarget::WorktreeReverse => "Discard",
                };
                format!("{verb} lines in {}", patch.path.display())
            }
            GitOp::CreateBranch {
                name,
                start,
                checkout,
            } => {
                let from = start
                    .as_deref()
                    .map_or(String::new(), |s| format!(" from {s}"));
                let then = if *checkout { " and check it out" } else { "" };
                format!("Create branch {name}{from}{then}")
            }
            GitOp::Checkout { branch } => format!("Check out {branch}"),
            GitOp::RenameBranch { from, to } => format!("Rename branch {from} to {to}"),
            GitOp::DeleteBranch { name, force: false } => format!("Delete branch {name}"),
            GitOp::DeleteBranch { name, force: true } => {
                format!("Delete branch {name}, including commits on no other branch")
            }
            GitOp::SetUpstream {
                branch,
                upstream: Some(up),
            } => format!("Make {branch} track {up}"),
            GitOp::SetUpstream {
                branch,
                upstream: None,
            } => format!("Stop {branch} tracking its upstream"),
            GitOp::TrackRemoteBranch { remote_branch } => {
                format!("Check out {remote_branch} as a local branch")
            }
            GitOp::StashApply { stash, index } => format!(
                "Apply {}{}",
                stash.name(),
                if *index {
                    ", keeping staged changes staged"
                } else {
                    ""
                }
            ),
            GitOp::StashPop { stash } => format!("Pop {}", stash.name()),
            GitOp::StashDrop { stash } => format!("Drop {}", stash.name()),
            GitOp::StashBranch { name, stash } => {
                format!("Create branch {name} from {}", stash.name())
            }
            GitOp::StashPush { message, .. } if message.is_empty() => "Stash changes".to_owned(),
            GitOp::StashPush { message, .. } => format!("Stash changes: \"{message}\""),
            GitOp::CreateTag {
                name,
                target,
                message,
            } => {
                let kind = if message.is_some() {
                    "annotated tag"
                } else {
                    "tag"
                };
                let at = target
                    .as_deref()
                    .map_or(String::new(), |t| format!(" at {t}"));
                format!("Create {kind} {name}{at}")
            }
            GitOp::DeleteTag { name } => format!("Delete tag {name}"),
            GitOp::PushTag { remote, name } => format!("Push tag {name} to {remote}"),
            GitOp::DeleteRemoteTag { remote, name } => {
                format!("Delete tag {name} from {remote}")
            }
            GitOp::DeleteRemoteBranch { remote, name } => {
                format!("Delete branch {name} from {remote}")
            }
            GitOp::AddRemote { name, url } => format!("Add remote {name} ({url})"),
            GitOp::SetRemoteUrl { name, url } => format!("Point remote {name} at {url}"),
            GitOp::RemoveRemote { name } => format!("Remove remote {name}"),
            GitOp::SetIdentity {
                key,
                value: Some(v),
            } => {
                format!("Set {} for this repository to {v}", key.config_key())
            }
            GitOp::SetIdentity { key, value: None } => {
                format!("Use the global {} in this repository", key.config_key())
            }
            GitOp::WriteResolved { path, .. } => {
                format!("Save the merged {} and stage it", path.display())
            }
            GitOp::SubmoduleAdd { url, path } => {
                format!("Add submodule {} from {url}", path.display())
            }
            GitOp::CreatePatch { source, dest } => {
                let what = match source {
                    PatchSource::Commits { count: 1, tip } => {
                        format!("commit {}", tip.to_hex_with_len(7))
                    }
                    PatchSource::Commits { count, tip } => {
                        format!("{count} commits up to {}", tip.to_hex_with_len(7))
                    }
                    PatchSource::WorkingCopy => "the uncommitted changes".to_owned(),
                };
                format!("Save {what} as a patch in {}", dest.display())
            }
            GitOp::ApplyPatchFile { file, to } => {
                let name = file.file_name().map_or_else(
                    || file.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                match to {
                    PatchDestination::WorkingCopy => format!("Apply {name} to the working copy"),
                    PatchDestination::Staged => format!("Apply {name} and stage it"),
                    PatchDestination::Commits => format!("Apply {name} as commits"),
                }
            }
            GitOp::FlowInit {
                production,
                development,
            } => format!("Set up git-flow: releases on {production}, development on {development}"),
            GitOp::FlowStart { branch, base, .. } => format!("Start {branch} from {base}"),
            GitOp::FlowFinish {
                kind,
                branch,
                production,
                development,
                tag,
            } => match (kind.releases(), tag) {
                (false, _) => format!("Finish {branch}: merge it into {development} and delete it"),
                (true, Some(tag)) => format!(
                    "Finish {branch}: merge it into {production} and {development}, tag it {tag}, and delete it"
                ),
                (true, None) => format!(
                    "Finish {branch}: merge it into {production} and {development}, and delete it"
                ),
            },
            GitOp::WorktreeAdd {
                path,
                branch,
                new_branch,
            } => format!(
                "Add a work tree at {} on {}{branch}",
                path.display(),
                if *new_branch { "a new branch " } else { "" }
            ),
            GitOp::WorktreeRemove { path } => format!("Remove the work tree at {}", path.display()),
            GitOp::WorktreePrune => "Forget work trees whose folders are gone".to_owned(),
            GitOp::Archive { commit, dest } => format!(
                "Save {}'s files as {}",
                commit.to_hex_with_len(7),
                dest.file_name().map_or_else(
                    || dest.display().to_string(),
                    |n| n.to_string_lossy().into_owned()
                )
            ),
            GitOp::LfsTrack { pattern } => format!("Track {pattern} with LFS"),
            GitOp::LfsUntrack { pattern } => format!("Stop tracking {pattern} with LFS"),
            GitOp::LfsPull => "Download LFS files".to_owned(),
            GitOp::LfsPush { remote } => format!("Upload LFS files to {remote}"),
            GitOp::LfsLock { path } => format!("Lock {}", path.display()),
            GitOp::LfsUnlock { path, force: false } => format!("Unlock {}", path.display()),
            GitOp::LfsUnlock { path, force: true } => {
                format!("Break the lock on {}", path.display())
            }
            GitOp::SubmoduleUpdate { paths, init } => {
                let which = submodule_names(paths);
                if *init {
                    format!("Initialize and update {which}")
                } else {
                    format!("Update {which} to the recorded commit")
                }
            }
            GitOp::SubmoduleSync { paths } => {
                format!("Sync the URL of {}", submodule_names(paths))
            }
            GitOp::Push {
                remote,
                branch,
                set_upstream,
                tags,
                force,
                remote_branch,
            } => {
                let verb = if *force { "Force-push" } else { "Push" };
                let extras: Vec<&str> = [(*set_upstream, "and track it"), (*tags, "with all tags")]
                    .into_iter()
                    .filter_map(|(on, s)| on.then_some(s))
                    .collect();
                let extras = if extras.is_empty() {
                    String::new()
                } else {
                    format!(" {}", extras.join(", "))
                };
                match remote_branch {
                    Some(to) if to != branch => {
                        format!("{verb} {branch} to {remote}/{to}{extras}")
                    }
                    _ => format!("{verb} {branch} to {remote}{extras}"),
                }
            }
            GitOp::Pull { mode } => match mode {
                PullMode::Configured => "Pull".to_owned(),
                PullMode::Merge => "Pull, merging".to_owned(),
                PullMode::Rebase => "Pull, rebasing local commits".to_owned(),
                PullMode::FastForwardOnly => "Pull, fast-forward only".to_owned(),
            },
            GitOp::CherryPick { commit } => {
                format!(
                    "Cherry-pick {} onto the current branch",
                    commit.to_hex_with_len(7)
                )
            }
            GitOp::Revert { commit } => {
                format!("Revert {} with a new commit", commit.to_hex_with_len(7))
            }
            GitOp::CheckoutCommit { commit } => format!(
                "Check out {} without a branch (detached HEAD)",
                commit.to_hex_with_len(7)
            ),
            GitOp::TakeSide { paths, side } => format!(
                "Resolve {} with {} version",
                targets(paths, "every conflict"),
                match side {
                    ConflictSide::Ours => "our",
                    ConflictSide::Theirs => "their",
                }
            ),
            GitOp::MergeTool { path, .. } => {
                format!("Open {} in the merge tool", path.display())
            }
            GitOp::DiffTool { path, .. } => {
                format!("Open {} in the diff tool", path.display())
            }
            GitOp::RestoreFile { path, source } => {
                format!("Reset {} to {}", path.display(), source.to_hex_with_len(7))
            }
            GitOp::Rebase { onto } => format!("Rebase onto {onto}"),
            GitOp::RebaseInteractive { base, steps } => format!(
                "Rebase {} interactively onto {}",
                match steps.len() {
                    1 => "1 commit".to_owned(),
                    n => format!("{n} commits"),
                },
                base.to_hex_with_len(7)
            ),
            GitOp::Ignore { pattern, untrack } if untrack.is_empty() => {
                format!("Ignore {pattern}")
            }
            GitOp::Ignore { pattern, untrack } => format!(
                "Ignore {pattern} and stop tracking {}",
                targets(untrack, "nothing")
            ),
            GitOp::FetchObjects { remote, ids } => match ids.len() {
                1 => format!("Download 1 missing object from {remote}"),
                n => format!("Download {n} missing objects from {remote}"),
            },
            GitOp::Reset { target, mode } => {
                let short = target.to_hex_with_len(7);
                match mode {
                    ResetMode::Soft => {
                        format!("Reset the current branch to {short}, keeping changes staged")
                    }
                    ResetMode::Mixed => {
                        format!("Reset the current branch to {short}, keeping changes unstaged")
                    }
                    ResetMode::Hard => {
                        format!("Reset the current branch to {short}, discarding changes")
                    }
                }
            }
            GitOp::Merge { branch, mode } => match mode {
                MergeMode::Default => format!("Merge {branch} into the current branch"),
                MergeMode::NoFastForward => {
                    format!("Merge {branch} into the current branch with a merge commit")
                }
                MergeMode::Squash => format!("Squash {branch} into staged changes"),
                MergeMode::FastForwardOnly => {
                    format!("Fast-forward the current branch to {branch}")
                }
            },
            GitOp::Sequencer { sequence, action } => {
                let noun = sequence.noun();
                match action {
                    SequencerAction::Continue => format!("Continue the {noun}"),
                    SequencerAction::Skip => format!("Skip this step of the {noun}"),
                    SequencerAction::Abort => format!("Abort the {noun}, restoring where it began"),
                }
            }
            GitOp::Fetch { remote, prune } => {
                let from = remote.as_deref().unwrap_or("all remotes");
                let prune = if *prune {
                    ", pruning deleted branches"
                } else {
                    ""
                };
                format!("Fetch from {from}{prune}")
            }
        }
    }

    /// The branch this op checks out, if it checks one out.
    /// Talks to a remote: reports progress and can take a while.
    pub fn is_network(&self) -> bool {
        matches!(
            self,
            GitOp::Fetch { .. }
                | GitOp::FetchObjects { .. }
                | GitOp::Pull { .. }
                | GitOp::Push { .. }
                | GitOp::PushTag { .. }
                | GitOp::DeleteRemoteTag { .. }
                | GitOp::DeleteRemoteBranch { .. }
                | GitOp::SubmoduleAdd { .. }
                | GitOp::SubmoduleUpdate { .. }
                | GitOp::LfsPull
                | GitOp::LfsPush { .. }
                | GitOp::LfsLock { .. }
                | GitOp::LfsUnlock { .. }
        )
    }

    /// The stash an op works on.
    pub fn stash(&self) -> Option<&StashRef> {
        match self {
            GitOp::StashApply { stash, .. }
            | GitOp::StashPop { stash }
            | GitOp::StashDrop { stash }
            | GitOp::StashBranch { stash, .. } => Some(stash),
            _ => None,
        }
    }

    /// The branch a checkout op leaves checked out. `remotes` splits a
    /// remote branch to track (`team/x/feat` gives `feat` with a remote
    /// `team/x`), as git does.
    pub fn switches_to<S: AsRef<str>>(&self, remotes: &[S]) -> Option<&str> {
        match self {
            GitOp::Checkout { branch } => Some(branch),
            GitOp::CreateBranch {
                name,
                checkout: true,
                ..
            } => Some(name),
            GitOp::TrackRemoteBranch { remote_branch } => {
                ferris_core::split_remote_branch(remote_branch, remotes).map(|(_, local)| local)
            }
            _ => None,
        }
    }

    /// Names that git would read as an option. Branch commands take no `--`
    /// before a name, so these are refused before git runs.
    fn bad_name(&self) -> Option<&str> {
        let names: Vec<&str> = match self {
            GitOp::CreateBranch { name, start, .. } => std::iter::once(name.as_str())
                .chain(start.as_deref())
                .collect(),
            GitOp::Checkout { branch } => vec![branch],
            GitOp::RenameBranch { from, to } => vec![from, to],
            GitOp::DeleteBranch { name, .. } => vec![name],
            GitOp::SetUpstream { branch, upstream } => std::iter::once(branch.as_str())
                .chain(upstream.as_deref())
                .collect(),
            GitOp::TrackRemoteBranch { remote_branch } => vec![remote_branch],
            GitOp::StashBranch { name, .. } => vec![name],
            GitOp::CreateTag { name, target, .. } => std::iter::once(name.as_str())
                .chain(target.as_deref())
                .collect(),
            GitOp::DeleteTag { name } | GitOp::RemoveRemote { name } => vec![name],
            GitOp::PushTag { remote, name }
            | GitOp::DeleteRemoteTag { remote, name }
            | GitOp::DeleteRemoteBranch { remote, name } => vec![remote, name],
            GitOp::AddRemote { name, url } | GitOp::SetRemoteUrl { name, url } => vec![name, url],
            GitOp::Fetch {
                remote: Some(remote),
                ..
            }
            | GitOp::LfsPush { remote } => vec![remote],
            GitOp::Push { remote, branch, .. } => vec![remote, branch],
            GitOp::Merge { branch, .. } => vec![branch],
            GitOp::Rebase { onto } => vec![onto],
            GitOp::WorktreeAdd { branch, .. } => vec![branch],
            GitOp::FlowInit {
                production,
                development,
            } => vec![production, development],
            GitOp::FlowStart { branch, base, .. } => vec![branch, base],
            GitOp::FlowFinish {
                branch,
                production,
                development,
                tag,
                ..
            } => [branch, production, development]
                .into_iter()
                .map(String::as_str)
                .chain(tag.as_deref())
                .collect(),
            _ => Vec::new(),
        };
        names
            .into_iter()
            .find(|n| n.is_empty() || n.starts_with('-'))
    }

    /// The git arguments and stdin.
    fn invocation(&self) -> (Vec<OsString>, Option<Vec<u8>>) {
        // Paths are file names, never patterns: without this, staging `a*.txt`
        // would stage `ab.txt` too, and `:x` would be read as pathspec magic.
        let plain = |args: &[&str]| args.iter().map(OsString::from).collect();
        match self {
            GitOp::Stage { paths } if paths.is_empty() => (plain(&["add", "-A"]), None),
            GitOp::Stage { paths } => (with_paths(&["add"], paths), None),
            // Path-limited, so a merge, cherry-pick or revert in progress
            // stays in progress (a bare `reset` ends it).
            GitOp::Unstage { paths } if paths.is_empty() => {
                (plain(&["reset", "-q", "--", "."]), None)
            }
            GitOp::Unstage { paths } => (with_paths(&["reset", "-q"], paths), None),
            GitOp::StopTracking { paths } if paths.is_empty() => {
                (plain(&["rm", "--cached", "-r", "-q", "--", "."]), None)
            }
            GitOp::StopTracking { paths } => {
                (with_paths(&["rm", "--cached", "-r", "-q"], paths), None)
            }
            GitOp::Commit(o) => {
                let mut args = vec!["commit", "-F", "-"];
                if o.amend {
                    args.push("--amend");
                }
                if o.sign_off {
                    args.push("--signoff");
                }
                if o.no_verify {
                    args.push("--no-verify");
                }
                (plain(&args), Some(o.message.clone().into_bytes()))
            }
            // Paths here are file names already; hash-object takes no pathspecs.
            GitOp::BackUp { paths } => (
                ["hash-object", "-w", "--no-filters", "--"]
                    .into_iter()
                    .map(OsString::from)
                    .chain(paths.iter().map(|p| p.as_os_str().to_owned()))
                    .collect(),
                None,
            ),
            GitOp::Discard { paths } => (with_paths(&["checkout", "-q"], paths), None),
            GitOp::DeleteUntracked { paths } => (with_paths(&["clean", "-f", "-q"], paths), None),
            // `--recount` trusts the lines over the hunk headers, as a
            // safety net; the patch comes in on stdin.
            GitOp::ApplyPatch { patch, target } => {
                let args: &[&str] = match target {
                    ApplyTarget::Index => &["apply", "--cached", "--recount", "-"],
                    ApplyTarget::IndexReverse => {
                        &["apply", "--cached", "--reverse", "--recount", "-"]
                    }
                    ApplyTarget::WorktreeReverse => &["apply", "--reverse", "--recount", "-"],
                };
                (plain(args), Some(patch.text.clone()))
            }
            GitOp::CreateBranch {
                name,
                start,
                checkout,
            } => {
                let mut args = if *checkout {
                    vec!["switch", "-q", "-c", name]
                } else {
                    vec!["branch", name]
                };
                args.extend(start.as_deref());
                (plain(&args), None)
            }
            // The trailing `--` makes git read the name as a branch, never a path.
            GitOp::Checkout { branch } => (plain(&["checkout", "-q", branch, "--"]), None),
            GitOp::RenameBranch { from, to } => (plain(&["branch", "-m", from, to]), None),
            GitOp::DeleteBranch { name, force } => (
                plain(&["branch", if *force { "-D" } else { "-d" }, name]),
                None,
            ),
            GitOp::SetUpstream {
                branch,
                upstream: Some(up),
            } => (
                vec![
                    "branch".into(),
                    format!("--set-upstream-to={up}").into(),
                    branch.into(),
                ],
                None,
            ),
            GitOp::SetUpstream {
                branch,
                upstream: None,
            } => (plain(&["branch", "--unset-upstream", branch]), None),
            GitOp::TrackRemoteBranch { remote_branch } => {
                (plain(&["switch", "-q", "--track", remote_branch]), None)
            }
            GitOp::StashApply { stash, index } => {
                let name = stash.name();
                let mut args = vec!["stash", "apply"];
                if *index {
                    args.push("--index");
                }
                args.push(&name);
                (plain(&args), None)
            }
            GitOp::StashPop { stash } => (plain(&["stash", "pop", &stash.name()]), None),
            GitOp::StashDrop { stash } => (plain(&["stash", "drop", "-q", &stash.name()]), None),
            GitOp::StashBranch { name, stash } => {
                (plain(&["stash", "branch", name, &stash.name()]), None)
            }
            GitOp::StashPush {
                message,
                include_untracked,
                keep_index,
            } => {
                let mut args = vec!["stash", "push", "-q"];
                if *include_untracked {
                    args.push("--include-untracked");
                }
                if *keep_index {
                    args.push("--keep-index");
                }
                if !message.is_empty() {
                    args.extend(["-m", message]);
                }
                (plain(&args), None)
            }
            GitOp::CreateTag {
                name,
                target,
                message,
            } => {
                let mut args = match message {
                    Some(_) => vec!["tag", "-a", name, "-F", "-"],
                    None => vec!["tag", name],
                };
                args.extend(target.as_deref());
                (plain(&args), message.clone().map(String::into_bytes))
            }
            GitOp::DeleteTag { name } => (plain(&["tag", "-d", name]), None),
            // Full ref names, so a branch of the same name is never pushed.
            GitOp::PushTag { remote, name } => (
                vec![
                    "push".into(),
                    remote.into(),
                    format!("refs/tags/{name}").into(),
                ],
                None,
            ),
            GitOp::DeleteRemoteTag { remote, name } => (
                vec![
                    "push".into(),
                    remote.into(),
                    "--delete".into(),
                    format!("refs/tags/{name}").into(),
                ],
                None,
            ),
            // The full ref name, so a tag of the same name is never deleted.
            GitOp::DeleteRemoteBranch { remote, name } => (
                vec![
                    "push".into(),
                    remote.into(),
                    "--delete".into(),
                    format!("refs/heads/{name}").into(),
                ],
                None,
            ),
            GitOp::AddRemote { name, url } => (plain(&["remote", "add", name, url]), None),
            GitOp::SetRemoteUrl { name, url } => (plain(&["remote", "set-url", name, url]), None),
            GitOp::RemoveRemote { name } => (plain(&["remote", "remove", name]), None),
            GitOp::Push {
                remote,
                branch,
                set_upstream,
                tags,
                force,
                remote_branch,
            } => {
                let mut args: Vec<OsString> = vec!["push".into(), "--progress".into()];
                if *set_upstream {
                    args.push("--set-upstream".into());
                }
                if *tags {
                    args.push("--tags".into());
                }
                if *force {
                    args.push("--force-with-lease".into());
                    args.push("--force-if-includes".into());
                }
                args.push(remote.into());
                // Full ref names, so a tag with the branch's name never
                // gets in the way.
                let to = remote_branch.as_deref().unwrap_or(branch);
                args.push(format!("refs/heads/{branch}:refs/heads/{to}").into());
                (args, None)
            }
            GitOp::Pull { mode } => {
                let mut args = vec!["pull", "--progress"];
                args.extend(match mode {
                    PullMode::Configured => None,
                    PullMode::Merge => Some("--no-rebase"),
                    PullMode::Rebase => Some("--rebase"),
                    PullMode::FastForwardOnly => Some("--ff-only"),
                });
                (plain(&args), None)
            }
            GitOp::CherryPick { commit } => (plain(&["cherry-pick", &commit.to_string()]), None),
            GitOp::Revert { commit } => {
                (plain(&["revert", "--no-edit", &commit.to_string()]), None)
            }
            GitOp::CheckoutCommit { commit } => (
                plain(&["checkout", "-q", "--detach", &commit.to_string()]),
                None,
            ),
            // `run_op` splits this by what each file has; this is the
            // common case, for the log and confirms.
            GitOp::TakeSide { paths, side } => {
                (with_paths(&["checkout", side.flag()], paths), None)
            }
            GitOp::MergeTool { path, tool } => (
                tool_args("mergetool", tool.merge_command(), &[], path),
                None,
            ),
            GitOp::DiffTool { path, change, tool } => {
                // Against the first parent, as the diff view shows it.
                // (`<id>^!` would exclude every parent of a merge, asking
                // for a combined diff, and difftool then opens nothing.)
                let (parent, commit) = match change {
                    ToolChange::Commit(id) => (format!("{id}^1"), id.to_string()),
                    _ => (String::new(), String::new()),
                };
                let extra: &[&str] = match change {
                    ToolChange::Unstaged => &[],
                    ToolChange::Staged => &["--cached"],
                    ToolChange::Commit(_) => &[parent.as_str(), commit.as_str()],
                };
                (
                    tool_args("difftool", tool.diff_command(), extra, path),
                    None,
                )
            }
            GitOp::Rebase { onto } => (plain(&["rebase", onto]), None),
            GitOp::SetIdentity {
                key,
                value: Some(v),
            } => (
                plain(&["config", "--local", "--", key.config_key(), v]),
                None,
            ),
            GitOp::SetIdentity { key, value: None } => (
                plain(&["config", "--local", "--unset-all", key.config_key()]),
                None,
            ),
            // `run_op` writes the output to `dest`.
            GitOp::CreatePatch { source, .. } => match source {
                PatchSource::Commits { tip, count } => {
                    let count = format!("-{count}");
                    let tip = tip.to_string();
                    (
                        plain(&["format-patch", "--stdout", "--binary", &count, &tip]),
                        None,
                    )
                }
                // Plain a/ b/ prefixes and real bytes, whatever the user's diff
                // config says, so `git apply` takes the patch back.
                PatchSource::WorkingCopy => (
                    plain(&[
                        "diff",
                        "--binary",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--src-prefix=a/",
                        "--dst-prefix=b/",
                        "HEAD",
                        // Or a file named HEAD makes the argument ambiguous.
                        "--",
                    ]),
                    None,
                ),
            },
            GitOp::ApplyPatchFile { file, to } => {
                let base: &[&str] = match to {
                    PatchDestination::WorkingCopy => &["apply"],
                    PatchDestination::Staged => &["apply", "--index"],
                    PatchDestination::Commits => &["am", "--3way"],
                };
                let mut args: Vec<OsString> = base.iter().map(OsString::from).collect();
                args.push("--".into());
                args.push(file.as_os_str().to_owned());
                (args, None)
            }
            GitOp::WorktreeAdd {
                path,
                branch,
                new_branch,
            } => {
                let mut args: Vec<OsString> = vec!["worktree".into(), "add".into()];
                if *new_branch {
                    args.extend(["-b".into(), branch.into(), "--".into(), path.into()]);
                } else {
                    args.extend(["--".into(), path.into(), branch.into()]);
                }
                (args, None)
            }
            GitOp::WorktreeRemove { path } => {
                let mut args: Vec<OsString> =
                    ["worktree", "remove", "--"].map(OsString::from).into();
                args.push(path.as_os_str().to_owned());
                (args, None)
            }
            GitOp::WorktreePrune => (plain(&["worktree", "prune"]), None),
            GitOp::Archive { commit, dest } => {
                let (format, folder) = archive_format(dest).unwrap_or(("zip", String::new()));
                let mut args: Vec<OsString> = vec![
                    "archive".into(),
                    format!("--format={format}").into(),
                    format!("--prefix={folder}/").into(),
                    "-o".into(),
                    dest.as_os_str().to_owned(),
                    commit.to_string().into(),
                ];
                if folder.is_empty() {
                    args.remove(2);
                }
                (args, None)
            }
            GitOp::FlowStart { branch, base, .. } => {
                (plain(&["checkout", "-b", branch, base]), None)
            }
            // Several commands, which `run_op` runs in turn (and
            // `command_line` lists); this is the first.
            GitOp::FlowInit { production, .. } => (
                plain(&["config", "--local", "gitflow.branch.master", production]),
                None,
            ),
            GitOp::FlowFinish {
                kind,
                production,
                development,
                ..
            } => {
                let into = if kind.releases() {
                    production
                } else {
                    development
                };
                (plain(&["checkout", into]), None)
            }
            // Written by `run_op` itself, as `git lfs track` would.
            GitOp::LfsTrack { pattern } => (plain(&["lfs", "track", "--", pattern]), None),
            GitOp::LfsUntrack { pattern } => (plain(&["lfs", "untrack", "--", pattern]), None),
            GitOp::LfsPull => (plain(&["lfs", "pull"]), None),
            GitOp::LfsPush { remote } => (plain(&["lfs", "push", "--all", remote]), None),
            GitOp::LfsLock { path } => {
                let mut args: Vec<OsString> = ["lfs", "lock", "--"].map(OsString::from).into();
                args.push(path.as_os_str().to_owned());
                (args, None)
            }
            GitOp::LfsUnlock { path, force } => {
                let mut args: Vec<OsString> = vec!["lfs".into(), "unlock".into()];
                if *force {
                    args.push("--force".into());
                }
                args.push("--".into());
                args.push(path.as_os_str().to_owned());
                (args, None)
            }
            GitOp::SubmoduleAdd { url, path } => {
                let mut args: Vec<OsString> =
                    ["submodule", "add", "--progress", "--", url.as_str()]
                        .map(OsString::from)
                        .into();
                args.push(path.as_os_str().to_owned());
                (args, None)
            }
            GitOp::SubmoduleUpdate { paths, init } => {
                let mut args: Vec<OsString> = vec!["submodule".into(), "update".into()];
                args.push("--progress".into());
                if *init {
                    args.push("--init".into());
                }
                args.push("--".into());
                args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
                (args, None)
            }
            GitOp::SubmoduleSync { paths } => {
                let mut args: Vec<OsString> =
                    ["submodule", "sync", "--"].map(OsString::from).into();
                args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
                (args, None)
            }
            // The file is written by `run_op`; git only stages it.
            GitOp::WriteResolved { path, .. } => {
                (with_paths(&["add"], std::slice::from_ref(path)), None)
            }
            // The todo and the editor are set up by `run_op`.
            GitOp::RebaseInteractive { base, .. } => {
                (plain(&["rebase", "-i", &base.to_string()]), None)
            }
            // Written by `run_op` itself; git only untracks.
            GitOp::Ignore { untrack, .. } => {
                (with_paths(&["rm", "--cached", "-r", "-q"], untrack), None)
            }
            // The ids go in on stdin. No negotiation: we know exactly what
            // we want, and the filter keeps the fetch to those objects.
            GitOp::FetchObjects { remote, ids } => (
                plain(&[
                    "-c",
                    "fetch.negotiationAlgorithm=noop",
                    "fetch",
                    remote,
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--recurse-submodules=no",
                    "--filter=blob:none",
                    "--stdin",
                ]),
                Some(
                    ids.iter()
                        .map(|id| format!("{id}\n"))
                        .collect::<String>()
                        .into_bytes(),
                ),
            ),
            GitOp::RestoreFile { path, source } => {
                let source = format!("--source={source}");
                (
                    with_paths(
                        &["restore", &source, "--staged", "--worktree"],
                        std::slice::from_ref(path),
                    ),
                    None,
                )
            }
            GitOp::Reset { target, mode } => {
                let flag = match mode {
                    ResetMode::Soft => "--soft",
                    ResetMode::Mixed => "--mixed",
                    ResetMode::Hard => "--hard",
                };
                let target = target.to_string();
                (plain(&["reset", "-q", flag, &target]), None)
            }
            GitOp::Merge { branch, mode } => {
                let mut args = vec!["merge", "--no-edit"];
                args.extend(match mode {
                    MergeMode::Default => None,
                    MergeMode::NoFastForward => Some("--no-ff"),
                    MergeMode::Squash => Some("--squash"),
                    MergeMode::FastForwardOnly => Some("--ff-only"),
                });
                args.push(branch);
                (plain(&args), None)
            }
            GitOp::Sequencer { sequence, action } => {
                let flag = match action {
                    SequencerAction::Continue => "--continue",
                    SequencerAction::Skip => "--skip",
                    SequencerAction::Abort => "--abort",
                };
                (plain(&[sequence.command(), flag]), None)
            }
            GitOp::Fetch { remote, prune } => {
                let mut args = vec!["fetch", "--progress"];
                if *prune {
                    args.push("--prune");
                }
                match remote {
                    Some(r) => args.push(r),
                    None => args.push("--all"),
                }
                (plain(&args), None)
            }
        }
    }

    /// The command line it runs, as the command log shows it.
    pub fn command_line(&self) -> String {
        match self {
            GitOp::WriteResolved { path, .. } => format!(
                "write {}; {}",
                path.display(),
                crate::cli::command_line(&self.invocation().0)
            ),
            GitOp::LfsTrack { pattern } => {
                format!("append {pattern} to .gitattributes for LFS")
            }
            GitOp::FlowInit {
                production,
                development,
            } => format!(
                "git config gitflow.branch.master {production}; git config gitflow.branch.develop {development}; git branch {development} {production} (if missing); git checkout {development}"
            ),
            GitOp::FlowFinish {
                kind,
                branch,
                production,
                development,
                tag,
            } => crate::write::flow::steps_line(&crate::write::flow::finish_steps(
                *kind,
                branch,
                production,
                development,
                tag.as_deref(),
            )),
            GitOp::CreatePatch { dest, .. } => format!(
                "{} > {}",
                crate::cli::command_line(&self.invocation().0),
                dest.display()
            ),
            GitOp::LfsUntrack { pattern } => {
                format!("remove {pattern} from .gitattributes")
            }
            GitOp::Ignore { pattern, untrack } => {
                let append = format!("append {pattern} to .gitignore");
                if untrack.is_empty() {
                    append
                } else {
                    format!(
                        "{append}; {}",
                        crate::cli::command_line(&self.invocation().0)
                    )
                }
            }
            _ => crate::cli::command_line(&self.invocation().0),
        }
    }
}

/// "f.txt", "3 files", or `all` when there are none.
/// `base -- paths`, paths read as file names, never patterns: without this,
/// staging `a*.txt` would stage `ab.txt` too, and `:x` would be read as
/// pathspec magic.
/// `git difftool` / `git mergetool` on one file. A preset's command is
/// handed to git as a `ferris` tool for this run only (`-c`), leaving the
/// person's own git config alone; without one, git's configured tool opens.
fn tool_args(
    sub: &str,
    command: Option<ToolCommand>,
    extra: &[&str],
    path: &PathBuf,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut base = vec![sub, "--no-prompt"];
    if let Some(c) = command {
        args.extend(["-c".into(), format!("{sub}.ferris.cmd={}", c.cmd).into()]);
        if sub == "mergetool" {
            let trust = format!("mergetool.ferris.trustExitCode={}", c.trust_exit_code);
            args.extend(["-c".into(), trust.into()]);
        }
        base.push("--tool=ferris");
    }
    base.extend(extra);
    args.extend(with_paths(&base, std::slice::from_ref(path)));
    args
}

/// What a patch file is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchSource {
    /// The `count` commits ending at `tip`, as mail `git am` can apply.
    Commits { tip: Oid, count: usize },
    /// Staged and unstaged changes to tracked files, against HEAD.
    WorkingCopy,
}

/// Where a patch file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchDestination {
    WorkingCopy,
    /// The working copy and the index.
    Staged,
    /// As commits, with `git am` (it needs mail from `format-patch`).
    Commits,
}

/// "vendor/lib", "2 submodules" or "every submodule".
fn submodule_names(paths: &[PathBuf]) -> String {
    match paths {
        [] => "every submodule".to_owned(),
        [one] => format!("submodule {}", one.display()),
        many => format!("{} submodules", many.len()),
    }
}

fn with_paths(base: &[&str], paths: &[PathBuf]) -> Vec<OsString> {
    std::iter::once("--literal-pathspecs")
        .chain(base.iter().copied())
        .map(OsString::from)
        .chain(std::iter::once("--".into()))
        .chain(paths.iter().map(|p| p.as_os_str().to_owned()))
        .collect()
}

fn targets(paths: &[PathBuf], all: &str) -> String {
    match paths {
        [] => all.to_owned(),
        [one] => one.display().to_string(),
        many => format!("{} files", many.len()),
    }
}

impl Repository {
    /// Run a checkout (`op` switches branch) after putting every local
    /// change (untracked files too) on the stash, for when they are in the
    /// way. If the checkout still fails, the changes are on the stash, not
    /// lost.
    pub fn stash_then_switch(&self, op: &GitOp, ctx: &OpContext) -> Result<()> {
        let remotes = self.remotes().unwrap_or_default();
        let target = op.switches_to(&remotes).ok_or_else(|| GitError::Other {
            command: op.command_line(),
            stderr: "not a checkout".to_owned(),
        })?;
        self.run_op(
            &GitOp::StashPush {
                message: format!("Before checking out {target}"),
                include_untracked: true,
                keep_index: false,
            },
            ctx,
        )?;
        self.run_op(op, ctx)?;
        Ok(())
    }

    /// Run `op`. A failure comes back as the classified `GitError`.
    fn check_stash(&self, stash: &StashRef) -> Result<()> {
        let out = self.cli.run([
            "rev-parse",
            "--verify",
            "-q",
            &format!("{}^{{commit}}", stash.name()),
        ])?;
        if out.success() && stash.commit.to_hex() == out.stdout_str().trim() {
            return Ok(());
        }
        Err(GitError::NotFound {
            what: format!(
                "{} as it was (the stash list changed; reload and try again)",
                stash.name()
            ),
        })
    }

    pub fn run_op(&self, op: &GitOp, ctx: &OpContext) -> Result<OpOutcome> {
        if let Some(name) = op.bad_name() {
            return Err(GitError::Other {
                command: op.command_line(),
                stderr: format!("'{name}' is not a valid name"),
            });
        }
        // `git clean --` with no paths cleans the whole tree, and `checkout
        // --` with none is not a discard: never run these without paths.
        if let GitOp::BackUp { paths } | GitOp::Discard { paths } | GitOp::DeleteUntracked { paths } =
            op
            && paths.is_empty()
        {
            return Err(GitError::Other {
                command: op.command_line(),
                stderr: "no files given".to_owned(),
            });
        }
        if let Some(stash) = op.stash() {
            self.check_stash(stash)?;
        }
        // git reads a name that is both a tag and a branch as the tag, so a
        // merge or rebase of the branch would quietly use the tag instead.
        let named: Vec<&str> = match op {
            GitOp::Merge { branch, .. } => vec![branch],
            GitOp::Rebase { onto } => vec![onto],
            GitOp::CreateBranch {
                start: Some(start), ..
            } => vec![start],
            GitOp::FlowStart { base, .. } => vec![base],
            GitOp::FlowFinish {
                branch,
                production,
                development,
                ..
            } => vec![branch, production, development],
            _ => Vec::new(),
        };
        if let Some(name) = named.into_iter().find(|n| self.is_branch_and_tag(n)) {
            return Err(GitError::Other {
                command: op.command_line(),
                stderr: format!(
                    "'{name}' is both a branch and a tag, and git would use the tag. Rename one of them first."
                ),
            });
        }
        if let GitOp::Sequencer { sequence, action } = op {
            let now = Sequence::of(self.state()?);
            if now != Some(*sequence) || !sequence.allows(*action) {
                return Err(GitError::Other {
                    command: op.command_line(),
                    stderr: match now {
                        None => format!("there is no {} in progress", sequence.noun()),
                        Some(now) if now != *sequence => {
                            format!("a {} is in progress, not a {}", now.noun(), sequence.noun())
                        }
                        Some(_) => format!("a {} has no step to skip", sequence.noun()),
                    },
                });
            }
        }
        if let GitOp::TakeSide { paths, side } = op {
            return self.take_side(paths, *side, ctx);
        }
        if let GitOp::Ignore { pattern, untrack } = op {
            return self.ignore(pattern, untrack, ctx);
        }
        if let GitOp::CreatePatch { dest, .. } = op {
            return self.create_patch(op, dest, ctx);
        }
        if let GitOp::Archive { dest, .. } = op {
            let problem = if !dest.is_absolute() {
                Some("the archive's path must be absolute".to_owned())
            } else if archive_format(dest).is_none() {
                Some("save it as .zip, .tar.gz or .tar".to_owned())
            } else {
                None
            };
            if let Some(stderr) = problem {
                return Err(GitError::Other {
                    command: op.command_line(),
                    stderr,
                });
            }
        }
        if let GitOp::ApplyPatchFile { file, .. } = op
            && !file.is_absolute()
        {
            return Err(GitError::Other {
                command: op.command_line(),
                stderr: "the patch file's path must be absolute".to_owned(),
            });
        }
        if let GitOp::FlowInit {
            production,
            development,
        } = op
        {
            return self.flow_init(op, production, development, ctx);
        }
        if let GitOp::FlowFinish {
            kind,
            branch,
            production,
            development,
            tag,
        } = op
        {
            let steps = crate::write::flow::finish_steps(
                *kind,
                branch,
                production,
                development,
                tag.as_deref(),
            );
            return self.flow_finish(op, &steps, ctx);
        }
        if let GitOp::LfsTrack { pattern } | GitOp::LfsUntrack { pattern } = op {
            return self.lfs_track(op, pattern, matches!(op, GitOp::LfsTrack { .. }));
        }
        if let GitOp::WriteResolved { path, content } = op {
            let workdir = self.require_workdir()?;
            // Writing through a symlink (the file, or a folder on its way)
            // would change the file it points at, perhaps outside the repo.
            let through_link = path
                .ancestors()
                .filter(|a| !a.as_os_str().is_empty())
                .any(|a| {
                    std::fs::symlink_metadata(workdir.join(a))
                        .is_ok_and(|m| m.file_type().is_symlink())
                });
            if through_link {
                return Err(GitError::Other {
                    command: op.command_line(),
                    stderr: format!(
                        "{} is a symbolic link. Resolve it by taking Mine or Theirs.",
                        path.display()
                    ),
                });
            }
            std::fs::write(workdir.join(path), content).map_err(|e| GitError::Other {
                command: op.command_line(),
                stderr: format!("couldn't write {}: {e}", path.display()),
            })?;
        }
        if let GitOp::RebaseInteractive { steps, .. } = op {
            return self.rebase_interactive(op, steps, ctx);
        }
        // `fetch --all` runs a child fetch per remote and does not pass
        // `--progress` on, so it would report nothing: fetch each in turn.
        if let GitOp::Fetch {
            remote: None,
            prune,
        } = op
        {
            let mut last = None;
            for remote in self.remotes()? {
                let one = GitOp::Fetch {
                    remote: Some(remote),
                    prune: *prune,
                };
                last = Some(self.run_op(&one, ctx)?);
            }
            return last.ok_or_else(|| GitError::NotFound {
                what: "a remote to fetch from".to_owned(),
            });
        }
        let (args, stdin) = op.invocation();
        let mut report = |line: &str| {
            if let Some(p) = &ctx.progress {
                p(line);
            }
        };
        let mut req = Request::new(args)
            .cancel(&ctx.cancel)
            .on_stderr_line(&mut report);
        if let Some(input) = stdin {
            req = req.stdin(input);
        }
        let out = self.cli.run_with(req)?;
        if !out.success() {
            return Err(classify(&out));
        }
        Ok(OpOutcome {
            stdout: out.stdout_str(),
            command_line: out.command_line,
            stderr: out.stderr,
            duration: out.duration,
        })
    }

    /// Each file takes `side`'s version and is staged, or is removed when
    /// that side has none. A path that isn't conflicted is refused before
    /// anything changes.
    /// `GitOp::RebaseInteractive`: back up HEAD, write the todo and the
    /// reword messages into the git dir, and have git's sequence editor
    /// copy the todo in place of the one it made.
    fn rebase_interactive(
        &self,
        op: &GitOp,
        steps: &[RebaseStep],
        ctx: &OpContext,
    ) -> Result<OpOutcome> {
        let fail = |stderr: String| GitError::Other {
            command: op.command_line(),
            stderr,
        };
        if steps.is_empty() {
            return Err(fail("no commits to rebase".to_owned()));
        }
        // Checked before anything is written: preparing the plan replaces
        // the message files and the before-rebase ref that a rebase already
        // stopped part way still needs.
        if self.state()? != ferris_core::RepoState::Clean {
            return Err(fail(
                "a merge, rebase or other operation is in progress. Finish or abort it first."
                    .to_owned(),
            ));
        }
        if steps
            .iter()
            .find(|s| s.action != RebaseAction::Drop)
            .is_some_and(|s| s.action.folds())
        {
            return Err(fail(
                "the first kept commit can't be squashed: there is nothing before it to fold into"
                    .to_owned(),
            ));
        }
        if steps.iter().any(|s| {
            s.action == RebaseAction::Reword
                && s.message.as_deref().is_none_or(|m| m.trim().is_empty())
        }) {
            return Err(fail("a reworded commit needs a message".to_owned()));
        }
        // The plan was read when the dialog opened. If HEAD has moved since
        // (a commit made elsewhere, another branch checked out), running it
        // would drop the new commits or rewrite the wrong branch.
        if let GitOp::RebaseInteractive { base, .. } = op {
            let out = self.cli.run(["rev-list", &format!("{base}..HEAD")])?;
            if !out.success() {
                return Err(classify(&out));
            }
            let now: std::collections::HashSet<String> =
                out.stdout_str().lines().map(str::to_owned).collect();
            let planned: std::collections::HashSet<String> =
                steps.iter().map(|s| s.id.to_string()).collect();
            if now != planned {
                return Err(fail(
                    "the branch changed since the plan was made. Open Interactive Rebase again to see its commits now."
                        .to_owned(),
                ));
            }
        }
        let dir = self.git_dir().join("ferris-rebase");
        // Left from a finished rebase; an `exec` may still need them until
        // then, so they are cleared here rather than after.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| fail(format!("couldn't write the plan: {e}")))?;
        let message_file = |i: usize| dir.join(format!("message-{i}"));
        for (i, step) in steps.iter().enumerate() {
            if let Some(message) = step
                .message
                .as_ref()
                .filter(|_| step.action == RebaseAction::Reword)
            {
                std::fs::write(message_file(i), message)
                    .map_err(|e| fail(format!("couldn't write the plan: {e}")))?;
            }
        }
        let todo = dir.join("todo");
        std::fs::write(&todo, rebase_todo(steps, message_file))
            .map_err(|e| fail(format!("couldn't write the plan: {e}")))?;

        let backup = self.cli.run_with(
            Request::new([
                "update-ref",
                "-m",
                "ferris-git: before interactive rebase",
                BEFORE_REBASE_REF,
                "HEAD",
            ])
            .cancel(&ctx.cancel),
        )?;
        if !backup.success() {
            return Err(classify(&backup));
        }
        let (args, _) = op.invocation();
        let editor = format!("cp {}", shell_quote(&todo.to_string_lossy()));
        let out = self.cli.run_with(
            Request::new(args)
                .cancel(&ctx.cancel)
                .env("GIT_SEQUENCE_EDITOR", editor),
        )?;
        if !out.success() {
            return Err(classify(&out));
        }
        Ok(OpOutcome {
            stdout: out.stdout_str(),
            command_line: out.command_line,
            stderr: out.stderr,
            duration: out.duration,
        })
    }

    /// `GitOp::Ignore`: the line goes in first, so a failed untrack leaves
    /// the file ignored-but-tracked (still safe) rather than untracked and
    /// about to be committed as deleted without the ignore.
    fn ignore(&self, pattern: &str, untrack: &[PathBuf], ctx: &OpContext) -> Result<OpOutcome> {
        let started = std::time::Instant::now();
        let op = GitOp::Ignore {
            pattern: pattern.to_owned(),
            untrack: untrack.to_vec(),
        };
        let fail = |stderr: String| GitError::Other {
            command: op.command_line(),
            stderr,
        };
        // Only the start and line ends: a trailing space escaped as `\ `
        // is part of the pattern.
        let pattern = pattern.trim_start().trim_end_matches(['\n', '\r']);
        if pattern.is_empty() || pattern.contains('\n') {
            return Err(fail("the pattern must be one line".to_owned()));
        }
        let workdir = self
            .workdir()
            .ok_or_else(|| fail("a bare repository has no working tree".to_owned()))?;
        let file = workdir.join(".gitignore");
        let mut text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(fail(format!("couldn't read .gitignore: {e}"))),
        };
        if !text.lines().any(|line| line.trim_end() == pattern) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(pattern);
            text.push('\n');
            std::fs::write(&file, text)
                .map_err(|e| fail(format!("couldn't write .gitignore: {e}")))?;
        }
        let (mut stdout, mut stderr) = (String::new(), String::new());
        if !untrack.is_empty() {
            let (args, _) = op.invocation();
            let out = self.cli.run_with(Request::new(args).cancel(&ctx.cancel))?;
            if !out.success() {
                return Err(classify(&out));
            }
            stdout = out.stdout_str();
            stderr = out.stderr;
        }
        Ok(OpOutcome {
            command_line: op.command_line(),
            stdout,
            stderr,
            duration: started.elapsed(),
        })
    }

    fn create_patch(&self, op: &GitOp, dest: &Path, ctx: &OpContext) -> Result<OpOutcome> {
        let started = std::time::Instant::now();
        let fail = |stderr: String| GitError::Other {
            command: op.command_line(),
            stderr,
        };
        if !dest.is_absolute() {
            return Err(fail("the patch file's path must be absolute".to_owned()));
        }
        let (args, _) = op.invocation();
        let out = self.cli.run_with(Request::new(args).cancel(&ctx.cancel))?;
        if !out.success() {
            return Err(classify(&out));
        }
        if out.stdout.is_empty() {
            return Err(fail("there are no changes to put in a patch".to_owned()));
        }
        std::fs::write(dest, &out.stdout)
            .map_err(|e| fail(format!("couldn't write {}: {e}", dest.display())))?;
        Ok(OpOutcome {
            command_line: op.command_line(),
            stdout: String::new(),
            stderr: out.stderr,
            duration: started.elapsed(),
        })
    }

    /// Whether `refs/heads/<name>` and `refs/tags/<name>` both exist.
    fn is_branch_and_tag(&self, name: &str) -> bool {
        let repo = self.local();
        let exists = |full: String| {
            repo.try_find_reference(full.as_str())
                .ok()
                .flatten()
                .is_some()
        };
        exists(format!("refs/heads/{name}")) && exists(format!("refs/tags/{name}"))
    }

    fn take_side(
        &self,
        paths: &[PathBuf],
        side: ConflictSide,
        ctx: &OpContext,
    ) -> Result<OpOutcome> {
        let fail = |stderr: String| GitError::Other {
            command: GitOp::TakeSide {
                paths: paths.to_vec(),
                side,
            }
            .command_line(),
            stderr,
        };
        if paths.is_empty() {
            return Err(fail("no files to resolve".to_owned()));
        }
        let (mut keep, mut remove) = (Vec::new(), Vec::new());
        for path in paths {
            let out = self.cli.run_with(
                Request::new(with_paths(
                    &["ls-files", "-u", "-z"],
                    std::slice::from_ref(path),
                ))
                .cancel(&ctx.cancel),
            )?;
            if !out.success() {
                return Err(classify(&out));
            }
            // `<mode> <id> <stage>\t<path>`, one entry per stage present.
            let stages: Vec<String> = out
                .stdout_str()
                .split('\0')
                .filter_map(|e| e.split('\t').next()?.split(' ').nth(2).map(str::to_owned))
                .collect();
            if stages.is_empty() {
                return Err(fail(format!("{} has no conflict", path.display())));
            }
            if stages.iter().any(|s| s == side.stage()) {
                keep.push(path.clone());
            } else {
                remove.push(path.clone());
            }
        }
        let mut runs: Vec<Vec<OsString>> = Vec::new();
        if !keep.is_empty() {
            runs.push(with_paths(&["checkout", side.flag()], &keep));
            runs.push(with_paths(&["add"], &keep));
        }
        if !remove.is_empty() {
            runs.push(with_paths(&["rm", "-q"], &remove));
        }
        let mut last = None;
        for args in runs {
            let out = self.cli.run_with(Request::new(args).cancel(&ctx.cancel))?;
            if !out.success() {
                return Err(classify(&out));
            }
            last = Some(out);
        }
        // `paths` is not empty, so something ran.
        let Some(out) = last else {
            return Err(fail("nothing to resolve".to_owned()));
        };
        Ok(OpOutcome {
            stdout: out.stdout_str(),
            command_line: out.command_line,
            stderr: out.stderr,
            duration: out.duration,
        })
    }
}

/// `git archive`'s format for `dest`'s extension, and the folder the files
/// go in (the file's name without it); `None` for another extension.
fn archive_format(dest: &Path) -> Option<(&'static str, String)> {
    let name = dest.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    let (format, ext) = [
        ("tar.gz", ".tar.gz"),
        ("tgz", ".tgz"),
        ("zip", ".zip"),
        ("tar", ".tar"),
    ]
    .into_iter()
    .find(|(_, ext)| lower.ends_with(ext))?;
    let folder = name[..name.len() - ext.len()].to_owned();
    Some((format, folder))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use ferris_core::{
        ApplyTarget, ExternalTool, FlowConfig, FlowKind, GitError, IdentityKey, Oid, Patch,
        RepoState,
    };

    use super::{
        BEFORE_REBASE_REF, CommitOptions, ConflictSide, GitOp, MergeMode, OpContext, PullMode,
        RebaseAction, RebaseStep, ResetMode, Sequence, SequencerAction, StashRef, ToolChange,
    };
    use super::{PatchDestination, PatchSource};
    use crate::{GitEnv, Repository};

    fn apply(target: ApplyTarget) -> GitOp {
        GitOp::ApplyPatch {
            patch: Patch {
                path: "src/main.rs".into(),
                text: b"diff --git a/src/main.rs b/src/main.rs\n".to_vec(),
            },
            target,
        }
    }

    fn every_variant() -> Vec<GitOp> {
        let one = vec![PathBuf::from("src/main.rs")];
        let three = vec![
            "a.txt".into(),
            "b.txt".into(),
            "dir with space/c.txt".into(),
        ];
        let commit = |amend, sign_off, no_verify| {
            GitOp::Commit(CommitOptions {
                message: "Fix the parser\n\nLonger body.".into(),
                amend,
                sign_off,
                no_verify,
            })
        };
        vec![
            GitOp::Stage { paths: one.clone() },
            GitOp::Stage {
                paths: three.clone(),
            },
            GitOp::Stage { paths: vec![] },
            GitOp::Unstage { paths: one.clone() },
            GitOp::Unstage { paths: vec![] },
            GitOp::StopTracking { paths: three },
            GitOp::StopTracking { paths: vec![] },
            commit(false, false, false),
            commit(true, true, true),
            commit(false, false, true),
            GitOp::BackUp { paths: one.clone() },
            GitOp::Discard {
                paths: vec!["a.txt".into(), "b.txt".into()],
            },
            GitOp::DeleteUntracked { paths: one.clone() },
            apply(ApplyTarget::Index),
            apply(ApplyTarget::IndexReverse),
            apply(ApplyTarget::WorktreeReverse),
            GitOp::CreateBranch {
                name: "feature/login".into(),
                start: None,
                checkout: true,
            },
            GitOp::CreateBranch {
                name: "fix".into(),
                start: Some("1a2b3c4".into()),
                checkout: false,
            },
            GitOp::Checkout {
                branch: "main".into(),
            },
            GitOp::RenameBranch {
                from: "fix".into(),
                to: "hotfix".into(),
            },
            GitOp::DeleteBranch {
                name: "old".into(),
                force: false,
            },
            GitOp::DeleteBranch {
                name: "old".into(),
                force: true,
            },
            GitOp::SetUpstream {
                branch: "main".into(),
                upstream: Some("origin/main".into()),
            },
            GitOp::SetUpstream {
                branch: "main".into(),
                upstream: None,
            },
            GitOp::TrackRemoteBranch {
                remote_branch: "origin/feature".into(),
            },
            GitOp::StashPush {
                message: String::new(),
                include_untracked: false,
                keep_index: false,
            },
            GitOp::StashPush {
                message: "WIP login".into(),
                include_untracked: true,
                keep_index: true,
            },
            GitOp::StashApply {
                stash: stash_ref(0),
                index: true,
            },
            GitOp::StashPop {
                stash: stash_ref(1),
            },
            GitOp::StashDrop {
                stash: stash_ref(2),
            },
            GitOp::StashBranch {
                name: "rescued".into(),
                stash: stash_ref(0),
            },
            GitOp::CreateTag {
                name: "v1.0".into(),
                target: None,
                message: None,
            },
            GitOp::CreateTag {
                name: "v1.1".into(),
                target: Some("1a2b3c4".into()),
                message: Some("Release 1.1".into()),
            },
            GitOp::DeleteTag {
                name: "v1.0".into(),
            },
            GitOp::PushTag {
                remote: "origin".into(),
                name: "v1.0".into(),
            },
            GitOp::DeleteRemoteTag {
                remote: "origin".into(),
                name: "v1.0".into(),
            },
            GitOp::AddRemote {
                name: "upstream".into(),
                url: "git@github.com:org/repo.git".into(),
            },
            GitOp::SetRemoteUrl {
                name: "upstream".into(),
                url: "https://github.com/org/repo.git".into(),
            },
            GitOp::RemoveRemote {
                name: "upstream".into(),
            },
            GitOp::Fetch {
                remote: Some("origin".into()),
                prune: false,
            },
            GitOp::Fetch {
                remote: None,
                prune: true,
            },
            GitOp::Push {
                remote: "origin".into(),
                branch: "feature/login".into(),
                set_upstream: true,
                tags: false,
                force: false,
                remote_branch: None,
            },
            GitOp::Push {
                remote: "origin".into(),
                branch: "main".into(),
                set_upstream: false,
                tags: true,
                force: true,
                remote_branch: None,
            },
            GitOp::Pull {
                mode: PullMode::Configured,
            },
            GitOp::Pull {
                mode: PullMode::Merge,
            },
            GitOp::Pull {
                mode: PullMode::Rebase,
            },
            GitOp::Pull {
                mode: PullMode::FastForwardOnly,
            },
            GitOp::CherryPick {
                commit: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
            },
            GitOp::Revert {
                commit: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
            },
            GitOp::CheckoutCommit {
                commit: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
            },
            GitOp::TakeSide {
                paths: vec!["a.txt".into(), "b.txt".into()],
                side: ConflictSide::Ours,
            },
            GitOp::TakeSide {
                paths: vec!["a.txt".into()],
                side: ConflictSide::Theirs,
            },
            GitOp::MergeTool {
                path: "a.txt".into(),
                tool: ExternalTool::GitConfig,
            },
            GitOp::DiffTool {
                path: "a.txt".into(),
                change: ToolChange::Staged,
                tool: ExternalTool::VsCode,
            },
            GitOp::RestoreFile {
                path: "a.txt".into(),
                source: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
            },
            GitOp::Rebase {
                onto: "main".into(),
            },
            GitOp::SetIdentity {
                key: IdentityKey::Email,
                value: Some("ada@example.com".into()),
            },
            GitOp::WriteResolved {
                path: "src/a.rs".into(),
                content: "x\n".into(),
            },
            GitOp::CreatePatch {
                source: PatchSource::Commits {
                    tip: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
                    count: 1,
                },
                dest: "/tmp/fix.patch".into(),
            },
            GitOp::CreatePatch {
                source: PatchSource::WorkingCopy,
                dest: "/tmp/wip.patch".into(),
            },
            GitOp::ApplyPatchFile {
                file: "/tmp/fix.patch".into(),
                to: PatchDestination::Commits,
            },
            GitOp::ApplyPatchFile {
                file: "/tmp/wip.patch".into(),
                to: PatchDestination::Staged,
            },
            GitOp::WorktreeAdd {
                path: "/src/app-topic".into(),
                branch: "topic".into(),
                new_branch: true,
            },
            GitOp::WorktreeAdd {
                path: "/src/app-old".into(),
                branch: "old".into(),
                new_branch: false,
            },
            GitOp::WorktreeRemove {
                path: "/src/app-old".into(),
            },
            GitOp::WorktreePrune,
            GitOp::Archive {
                commit: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
                dest: "/tmp/proj-1.0.tar.gz".into(),
            },
            GitOp::FlowInit {
                production: "main".into(),
                development: "develop".into(),
            },
            GitOp::FlowStart {
                kind: FlowKind::Feature,
                branch: "feature/login".into(),
                base: "develop".into(),
            },
            GitOp::FlowFinish {
                kind: FlowKind::Feature,
                branch: "feature/login".into(),
                production: "main".into(),
                development: "develop".into(),
                tag: None,
            },
            GitOp::FlowFinish {
                kind: FlowKind::Hotfix,
                branch: "hotfix/1.0.1".into(),
                production: "main".into(),
                development: "develop".into(),
                tag: Some("v1.0.1".into()),
            },
            GitOp::LfsTrack {
                pattern: "*.psd".into(),
            },
            GitOp::LfsUntrack {
                pattern: "*.psd".into(),
            },
            GitOp::LfsPull,
            GitOp::LfsPush {
                remote: "origin".into(),
            },
            GitOp::LfsLock {
                path: "art/hero.psd".into(),
            },
            GitOp::LfsUnlock {
                path: "art/hero.psd".into(),
                force: true,
            },
            GitOp::SubmoduleAdd {
                url: "https://github.com/org/lib.git".into(),
                path: "vendor/lib".into(),
            },
            GitOp::SubmoduleUpdate {
                paths: vec![],
                init: true,
            },
            GitOp::SubmoduleUpdate {
                paths: vec!["vendor/lib".into()],
                init: false,
            },
            GitOp::SubmoduleSync {
                paths: vec!["a".into(), "b".into()],
            },
            GitOp::SetIdentity {
                key: IdentityKey::Name,
                value: None,
            },
            GitOp::RebaseInteractive {
                base: Oid::from_hex(b"1111111111111111111111111111111111111111").unwrap(),
                steps: vec![],
            },
            GitOp::Ignore {
                pattern: "*.log".into(),
                untrack: vec![],
            },
            GitOp::Ignore {
                pattern: "/build/".into(),
                untrack: vec!["build/out.o".into()],
            },
            GitOp::FetchObjects {
                remote: "origin".into(),
                ids: vec![Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap()],
            },
            GitOp::Reset {
                target: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
                mode: ResetMode::Soft,
            },
            GitOp::Reset {
                target: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
                mode: ResetMode::Mixed,
            },
            GitOp::Reset {
                target: Oid::from_hex(b"0123456789abcdef0123456789abcdef01234567").unwrap(),
                mode: ResetMode::Hard,
            },
            GitOp::Merge {
                branch: "feature/login".into(),
                mode: MergeMode::Default,
            },
            GitOp::Merge {
                branch: "feature/login".into(),
                mode: MergeMode::NoFastForward,
            },
            GitOp::Merge {
                branch: "feature/login".into(),
                mode: MergeMode::Squash,
            },
            GitOp::Merge {
                branch: "origin/main".into(),
                mode: MergeMode::FastForwardOnly,
            },
            GitOp::Sequencer {
                sequence: Sequence::Merge,
                action: SequencerAction::Continue,
            },
            GitOp::Sequencer {
                sequence: Sequence::Rebase,
                action: SequencerAction::Skip,
            },
            GitOp::Sequencer {
                sequence: Sequence::Mailbox,
                action: SequencerAction::Abort,
            },
        ]
    }

    #[test]
    fn descriptions_and_command_lines() {
        let text: String = every_variant()
            .iter()
            .map(|op| format!("{}\n    {}\n", op.description(), op.command_line()))
            .collect();
        insta::assert_snapshot!(text);
    }

    fn open(fx: &ferris_testutil::Fixture) -> Repository {
        Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap()
    }

    #[test]
    fn taking_a_side_settles_every_kind_of_conflict() {
        let files = [
            "both_added.txt",
            "both_modified.txt",
            "deleted_by_them.txt",
            "deleted_by_us.txt",
        ];
        for (side, stage) in [(ConflictSide::Ours, 2), (ConflictSide::Theirs, 3)] {
            let fx = ferris_testutil::fixture("conflict");
            let repo = open(&fx);
            // What git holds for that side; `None` where it has no file.
            let expected: Vec<Option<String>> = files
                .iter()
                .map(|f| {
                    let spec = format!(":{stage}:{f}");
                    fx.git_try(&["cat-file", "-e", &spec])
                        .then(|| fx.git(&["cat-file", "-p", &spec]))
                })
                .collect();
            assert!(expected.iter().any(Option::is_none), "a delete to take");
            repo.run_op(
                &GitOp::TakeSide {
                    paths: files.iter().map(Into::into).collect(),
                    side,
                },
                &OpContext::default(),
            )
            .unwrap();
            assert_eq!(fx.git(&["ls-files", "-u"]), "", "{side:?}: none left");
            for (file, want) in files.iter().zip(&expected) {
                // `fx.git` trims its output.
                let on_disk = std::fs::read_to_string(fx.path().join(file))
                    .ok()
                    .map(|s| s.trim_end().to_owned());
                assert_eq!(&on_disk, want, "{side:?} {file} on disk");
                let staged = fx
                    .git_try(&["cat-file", "-e", &format!(":0:{file}")])
                    .then(|| fx.git(&["cat-file", "-p", &format!(":0:{file}")]));
                assert_eq!(&staged, want, "{side:?} {file} staged");
            }
            // The merge can now be finished.
            repo.run_op(
                &sequencer(Sequence::Merge, SequencerAction::Continue),
                &OpContext::default(),
            )
            .unwrap();
            assert_eq!(subject(&fx), "Merge branch 'side'");
        }
    }

    #[test]
    fn taking_a_side_refuses_a_file_with_no_conflict() {
        let fx = ferris_testutil::fixture("conflict");
        let repo = open(&fx);
        let before = fx.git(&["status", "--porcelain=v2"]);
        let err = repo
            .run_op(
                &GitOp::TakeSide {
                    paths: vec!["both_modified.txt".into(), "clean.txt".into()],
                    side: ConflictSide::Ours,
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("clean.txt has no conflict"),
            "{err}"
        );
        assert_eq!(
            fx.git(&["status", "--porcelain=v2"]),
            before,
            "nothing changed"
        );
    }

    #[test]
    fn the_merge_tool_gets_the_conflicted_file() {
        // A stand-in tool that takes "theirs": git runs it with $REMOTE and
        // $MERGED set, and stages the file when it exits 0.
        let fx = ferris_testutil::fixture("conflict");
        fx.git(&["config", "merge.tool", "fake"]);
        fx.git(&[
            "config",
            "mergetool.fake.cmd",
            "cat \"$REMOTE\" > \"$MERGED\"",
        ]);
        fx.git(&["config", "mergetool.fake.trustExitCode", "true"]);
        fx.git(&["config", "mergetool.keepBackup", "false"]);
        let theirs = fx.git(&["cat-file", "-p", ":3:both_modified.txt"]);
        open(&fx)
            .run_op(
                &GitOp::MergeTool {
                    path: "both_modified.txt".into(),
                    tool: ExternalTool::GitConfig,
                },
                &OpContext::default(),
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.path().join("both_modified.txt"))
                .unwrap()
                .trim_end(),
            theirs
        );
        assert!(
            !fx.git(&["ls-files", "-u"]).contains("both_modified.txt"),
            "staged"
        );
    }

    /// Stand-ins for opendiff, ksdiff, bcomp and code, first on `PATH`. Each
    /// call is logged as the tool's name and its arguments, a file argument
    /// as `file <its first line>` (so `$LOCAL` and friends are recognisable by
    /// content). As a merge tool it writes `resolved` to `both_modified.txt`.
    fn fake_tools() -> (ferris_testutil::TempDir, GitEnv) {
        let dir = ferris_testutil::TempDir::new().unwrap();
        let script = r#"#!/bin/bash
here=$(dirname "$0")
{ echo "tool $(basename "$0")"
  for a in "$@"; do
    if [ -f "$a" ]; then echo "file $(head -n 1 "$a")"; else echo "arg $a"; fi
  done; } >>"$here/calls"
for a in "$@"; do
  # Newer than git's backup, as when a person saves later; git checks that
  # for tools whose exit code it doesn't trust.
  case "$a" in both_modified.txt) printf 'resolved\n' >"$a"; touch -t 203001010000 "$a" ;; esac
done
"#;
        for name in ["opendiff", "ksdiff", "bcomp", "code"] {
            let path = dir.path().join(name);
            std::fs::write(&path, script).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut path = std::ffi::OsString::from(dir.path());
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let env = GitEnv::detect_in(path).unwrap();
        (dir, env)
    }

    fn calls(dir: &ferris_testutil::TempDir) -> String {
        let log = dir.path().join("calls");
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(log);
        text.trim_end().to_owned()
    }

    #[test]
    fn each_diff_tool_preset_gets_the_right_arguments() {
        let fx = ferris_testutil::fixture("linear");
        let (bin, env) = fake_tools();
        let repo = Repository::open(fx.path(), &env).unwrap();
        // Staged: HEAD's "content 1" against the index's "staged";
        // unstaged: the index against the work tree's "working".
        std::fs::write(fx.path().join("file1.txt"), "staged\n").unwrap();
        fx.git(&["add", "file1.txt"]);
        std::fs::write(fx.path().join("file1.txt"), "working\n").unwrap();
        let cases = [
            (
                ExternalTool::FileMerge,
                "tool opendiff\nfile staged\nfile working",
            ),
            (
                ExternalTool::Kaleidoscope,
                "tool ksdiff\narg --partial-changeset\narg --relative-path\nfile working\narg --\nfile staged\nfile working",
            ),
            (
                ExternalTool::BeyondCompare,
                "tool bcomp\nfile staged\nfile working",
            ),
            (
                ExternalTool::VsCode,
                "tool code\narg --wait\narg --diff\nfile staged\nfile working",
            ),
            (
                ExternalTool::Custom {
                    diff: r#"bcomp -title "$MERGED" "$LOCAL" "$REMOTE""#.into(),
                    merge: String::new(),
                    trust_exit_code: false,
                },
                "tool bcomp\narg -title\nfile working\nfile staged\nfile working",
            ),
        ];
        for (tool, want) in cases {
            let op = GitOp::DiffTool {
                path: "file1.txt".into(),
                change: ToolChange::Unstaged,
                tool: tool.clone(),
            };
            repo.run_op(&op, &OpContext::default()).unwrap();
            assert_eq!(calls(&bin), want, "{tool:?}");
        }
        // Staged changes compare HEAD with the index.
        let op = GitOp::DiffTool {
            path: "file1.txt".into(),
            change: ToolChange::Staged,
            tool: ExternalTool::VsCode,
        };
        repo.run_op(&op, &OpContext::default()).unwrap();
        assert_eq!(
            calls(&bin),
            "tool code\narg --wait\narg --diff\nfile content 1\nfile staged"
        );
        // A commit's change: its first parent's version against its own.
        let before_text = fx.git(&["show", "HEAD:file2.txt"]);
        std::fs::write(fx.path().join("file2.txt"), "changed\n").unwrap();
        fx.git(&["commit", "-q", "-m", "change file2", "--", "file2.txt"]);
        let id = fx.git(&["rev-parse", "HEAD"]);
        assert!(!before_text.is_empty());
        let first_line = |rev: String| {
            let text = fx.git(&["show", &format!("{rev}:file2.txt")]);
            text.lines().next().unwrap_or_default().to_owned()
        };
        let (before, after) = (first_line(format!("{id}^")), first_line(id.clone()));
        let op = GitOp::DiffTool {
            path: "file2.txt".into(),
            change: ToolChange::Commit(Oid::from_hex(id.as_bytes()).unwrap()),
            tool: ExternalTool::VsCode,
        };
        repo.run_op(&op, &OpContext::default()).unwrap();
        assert_eq!(
            calls(&bin),
            format!("tool code\narg --wait\narg --diff\nfile {before}\nfile {after}")
        );
        assert_eq!(
            fx.git(&["status", "--porcelain"]),
            "MM file1.txt",
            "a diff changes nothing"
        );
    }

    #[test]
    fn each_merge_tool_preset_gets_the_right_arguments() {
        // ours is "main", theirs "side", the base "base"; $MERGED has markers.
        let (local, remote, base, merged) =
            ("file main", "file side", "file base", "file <<<<<<< HEAD");
        let cases = [
            (
                ExternalTool::FileMerge,
                format!(
                    "tool opendiff\n{local}\n{remote}\narg -ancestor\n{base}\narg -merge\n{merged}"
                ),
            ),
            (
                ExternalTool::Kaleidoscope,
                format!(
                    "tool ksdiff\narg --merge\narg --output\n{merged}\narg --base\n{base}\narg --\n{local}\narg --snapshot\n{remote}\narg --snapshot"
                ),
            ),
            (
                ExternalTool::BeyondCompare,
                format!("tool bcomp\n{local}\n{remote}\n{base}\n{merged}"),
            ),
            (
                ExternalTool::VsCode,
                format!("tool code\narg --wait\narg --merge\n{remote}\n{local}\n{base}\n{merged}"),
            ),
            (
                ExternalTool::Custom {
                    diff: String::new(),
                    merge: r#"code --wait "$MERGED""#.into(),
                    trust_exit_code: true,
                },
                format!("tool code\narg --wait\n{merged}"),
            ),
        ];
        for (tool, want) in cases {
            let fx = ferris_testutil::fixture("conflict");
            fx.git(&["config", "mergetool.keepBackup", "false"]);
            let (bin, env) = fake_tools();
            let repo = Repository::open(fx.path(), &env).unwrap();
            let op = GitOp::MergeTool {
                path: "both_modified.txt".into(),
                tool: tool.clone(),
            };
            repo.run_op(&op, &OpContext::default()).unwrap();
            assert_eq!(calls(&bin), want, "{tool:?}");
            assert!(
                !fx.git(&["ls-files", "-u"]).contains("both_modified.txt"),
                "{tool:?}: resolved and staged"
            );
            // The preset is for this run only.
            assert!(!fx.git_try(&["config", "mergetool.ferris.cmd"]), "{tool:?}");
        }
    }

    fn sequencer(sequence: Sequence, action: SequencerAction) -> GitOp {
        GitOp::Sequencer { sequence, action }
    }

    /// Settle every conflict: the merge fixture stages what's there; the
    /// others write `f.txt` first.
    fn resolve(fx: &ferris_testutil::Fixture) {
        if fx.path().join("f.txt").exists() {
            std::fs::write(fx.path().join("f.txt"), "resolved\n").unwrap();
        }
        fx.git(&["add", "-A"]);
    }

    fn subject(fx: &ferris_testutil::Fixture) -> String {
        fx.git(&["log", "-1", "--format=%s"])
    }

    #[test]
    fn sequencer_handles_each_state_and_action() {
        use SequencerAction::{Abort, Continue, Skip};
        // (fixture, sequence, action, HEAD subject after; `None` when refused)
        let cases: &[(&str, Sequence, SequencerAction, Option<&str>)] = &[
            (
                "conflict",
                Sequence::Merge,
                Continue,
                Some("Merge branch 'side'"),
            ),
            ("conflict", Sequence::Merge, Skip, None),
            ("conflict", Sequence::Merge, Abort, Some("Main")),
            ("rebasing", Sequence::Rebase, Continue, Some("Topic 3")),
            ("rebasing", Sequence::Rebase, Skip, Some("Topic 3")),
            ("rebasing", Sequence::Rebase, Abort, Some("Topic 3")),
            (
                "cherry-picking",
                Sequence::CherryPick,
                Continue,
                Some("Side"),
            ),
            ("cherry-picking", Sequence::CherryPick, Skip, Some("Main")),
            ("cherry-picking", Sequence::CherryPick, Abort, Some("Main")),
            (
                "reverting",
                Sequence::Revert,
                Continue,
                Some("Revert \"Two\""),
            ),
            ("reverting", Sequence::Revert, Skip, Some("Three")),
            ("reverting", Sequence::Revert, Abort, Some("Three")),
            (
                "applying-mailbox",
                Sequence::Mailbox,
                Continue,
                Some("Side"),
            ),
            ("applying-mailbox", Sequence::Mailbox, Skip, Some("Main")),
            ("applying-mailbox", Sequence::Mailbox, Abort, Some("Main")),
        ];
        for &(fixture, sequence, action, after) in cases {
            let fx = ferris_testutil::fixture(fixture);
            let repo = open(&fx);
            let before = repo.state().unwrap();
            assert_eq!(Sequence::of(before), Some(sequence), "{fixture}");
            let head_before = fx.git(&["rev-parse", "HEAD"]);
            if action == SequencerAction::Continue {
                resolve(&fx);
            }
            let res = repo.run_op(&sequencer(sequence, action), &OpContext::default());
            let case = format!("{fixture} {action:?}");
            match after {
                None => {
                    assert!(res.is_err(), "{case}: refused");
                    assert_eq!(repo.state().unwrap(), before, "{case}: untouched");
                    assert_eq!(fx.git(&["rev-parse", "HEAD"]), head_before, "{case}");
                }
                Some(subject_after) => {
                    res.unwrap_or_else(|e| panic!("{case}: {e}"));
                    assert_eq!(repo.state().unwrap(), RepoState::Clean, "{case}");
                    assert_eq!(subject(&fx), subject_after, "{case}");
                    assert_eq!(fx.git(&["status", "--porcelain"]), "", "{case}: clean tree");
                }
            }
        }
    }

    #[test]
    fn a_rebase_skip_drops_the_step_and_abort_restores_the_branch() {
        let fx = ferris_testutil::fixture("rebasing");
        let repo = open(&fx);
        repo.run_op(
            &sequencer(Sequence::Rebase, SequencerAction::Skip),
            &OpContext::default(),
        )
        .unwrap();
        let log = fx.git(&["log", "--format=%s"]);
        assert!(!log.contains("Topic 2") && log.contains("Main"), "{log}");

        let fx = ferris_testutil::fixture("rebasing");
        let repo = open(&fx);
        let orig = fx.git(&["rev-parse", "ORIG_HEAD"]);
        repo.run_op(
            &sequencer(Sequence::Rebase, SequencerAction::Abort),
            &OpContext::default(),
        )
        .unwrap();
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), orig);
        assert_eq!(fx.git(&["branch", "--show-current"]), "topic");
    }

    #[test]
    fn continue_with_conflicts_left_fails_and_keeps_the_state() {
        let fx = ferris_testutil::fixture("cherry-picking");
        let repo = open(&fx);
        let err = repo
            .run_op(
                &sequencer(Sequence::CherryPick, SequencerAction::Continue),
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(!err.to_string().is_empty());
        assert_eq!(repo.state().unwrap(), RepoState::CherryPicking);
    }

    #[test]
    fn the_sequencer_refuses_the_wrong_operation() {
        let fx = ferris_testutil::fixture("linear");
        let err = open(&fx)
            .run_op(
                &sequencer(Sequence::Merge, SequencerAction::Abort),
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("no merge in progress"), "{err}");
        let fx = ferris_testutil::fixture("reverting");
        let err = open(&fx)
            .run_op(
                &sequencer(Sequence::CherryPick, SequencerAction::Abort),
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("a revert is in progress"), "{err}");
    }

    fn merge(branch: &str, mode: MergeMode) -> GitOp {
        GitOp::Merge {
            branch: branch.into(),
            mode,
        }
    }

    /// linear, plus `side` one commit ahead of main; with `diverged`, main
    /// also gets a commit (touching another file).
    fn merge_fixture(diverged: bool) -> ferris_testutil::Fixture {
        let fx = ferris_testutil::fixture("linear");
        fx.git(&["switch", "-q", "-c", "side"]);
        std::fs::write(fx.path().join("side.txt"), "side\n").unwrap();
        fx.git(&["add", "side.txt"]);
        fx.git(&["commit", "-q", "-m", "Side"]);
        fx.git(&["switch", "-q", "main"]);
        if diverged {
            std::fs::write(fx.path().join("main.txt"), "main\n").unwrap();
            fx.git(&["add", "main.txt"]);
            fx.git(&["commit", "-q", "-m", "Main"]);
        }
        fx
    }

    /// git takes a name that is both a tag and a branch as the tag: the
    /// merge is refused rather than quietly merging the tag's commit.
    #[test]
    fn a_branch_named_like_a_tag_is_refused() {
        let fx = merge_fixture(true);
        let before = fx.git(&["rev-parse", "HEAD"]);
        fx.git(&["tag", "side", "HEAD~1"]);
        let err = open(&fx)
            .run_op(&merge("side", MergeMode::Default), &OpContext::default())
            .unwrap_err();
        assert!(err.to_string().contains("both a branch and a tag"), "{err}");
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before, "nothing merged");
        // Without the tag it merges.
        fx.git(&["tag", "-d", "side"]);
        open(&fx)
            .run_op(&merge("side", MergeMode::Default), &OpContext::default())
            .unwrap();
        assert_eq!(parents(&fx), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_merged_result_is_not_written_through_a_symlink() {
        let fx = merge_fixture(false);
        let outside = ferris_testutil::TempDir::new().unwrap();
        let target = outside.path().join("target.txt");
        std::fs::write(&target, "untouched\n").unwrap();
        std::os::unix::fs::symlink(&target, fx.path().join("link.txt")).unwrap();
        std::os::unix::fs::symlink(outside.path(), fx.path().join("dir")).unwrap();
        for path in ["link.txt", "dir/target.txt"] {
            let err = open(&fx)
                .run_op(
                    &GitOp::WriteResolved {
                        path: path.into(),
                        content: "merged\n".into(),
                    },
                    &OpContext::default(),
                )
                .unwrap_err();
            assert!(err.to_string().contains("symbolic link"), "{err}");
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched\n");
    }

    #[test]
    fn merge_modes() {
        let ctx = OpContext::default();
        // Default: fast-forwards when it can.
        let fx = merge_fixture(false);
        open(&fx)
            .run_op(&merge("side", MergeMode::Default), &ctx)
            .unwrap();
        assert_eq!(
            fx.git(&["rev-parse", "HEAD"]),
            fx.git(&["rev-parse", "side"])
        );
        // Default when diverged: a merge commit with git's message.
        let fx = merge_fixture(true);
        open(&fx)
            .run_op(&merge("side", MergeMode::Default), &ctx)
            .unwrap();
        assert_eq!(parents(&fx), 2);
        assert_eq!(subject(&fx), "Merge branch 'side'");
        // No fast-forward: a merge commit even when it could fast-forward.
        let fx = merge_fixture(false);
        open(&fx)
            .run_op(&merge("side", MergeMode::NoFastForward), &ctx)
            .unwrap();
        assert_eq!(parents(&fx), 2);
        assert!(fx.path().join("side.txt").exists());
        // Fast-forward only: works when it can ...
        let fx = merge_fixture(false);
        open(&fx)
            .run_op(&merge("side", MergeMode::FastForwardOnly), &ctx)
            .unwrap();
        assert_eq!(subject(&fx), "Side");
        // ... and is refused, changing nothing, when it can't.
        let fx = merge_fixture(true);
        let repo = open(&fx);
        let head = fx.git(&["rev-parse", "HEAD"]);
        assert!(
            repo.run_op(&merge("side", MergeMode::FastForwardOnly), &ctx)
                .is_err()
        );
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
        // Squash: the changes staged, no commit, no merge in progress.
        let fx = merge_fixture(true);
        let repo = open(&fx);
        let head = fx.git(&["rev-parse", "HEAD"]);
        repo.run_op(&merge("side", MergeMode::Squash), &ctx)
            .unwrap();
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(fx.git(&["diff", "--cached", "--name-only"]), "side.txt");
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
    }

    #[test]
    fn a_merge_that_conflicts_stops_with_the_conflicts() {
        for mode in [
            MergeMode::Default,
            MergeMode::NoFastForward,
            MergeMode::Squash,
        ] {
            let fx = ferris_testutil::fixture("conflict");
            fx.git(&["merge", "--abort"]);
            let repo = open(&fx);
            let err = repo
                .run_op(&merge("side", mode), &OpContext::default())
                .unwrap_err();
            assert!(
                matches!(err, GitError::Conflict { .. }),
                "{mode:?}: {err:?}"
            );
            let conflicted = fx.git(&["diff", "--name-only", "--diff-filter=U"]);
            assert!(conflicted.contains("both_modified.txt"), "{mode:?}");
            // A squash leaves no MERGE_HEAD, so no merge is in progress.
            let want = if mode == MergeMode::Squash {
                RepoState::Clean
            } else {
                RepoState::Merging
            };
            assert_eq!(repo.state().unwrap(), want, "{mode:?}");
        }
    }

    #[test]
    fn a_merge_name_that_looks_like_an_option_is_refused() {
        let fx = ferris_testutil::fixture("linear");
        let err = open(&fx)
            .run_op(&merge("--abort", MergeMode::Default), &OpContext::default())
            .unwrap_err();
        assert!(err.to_string().contains("not a valid name"), "{err}");
    }

    /// Every file under the working tree (outside `.git`), with its bytes.
    fn worktree_files(root: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().is_some_and(|n| n == ".git") {
                    continue;
                }
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_path_buf();
                    out.push((rel, std::fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn aborting_leaves_the_worktree_exactly_as_before() {
        // (fixture, how it was stopped, the command that restarts it, sequence)
        let cases: [(&str, &[&str], &[&str], Sequence); 2] = [
            (
                "conflict",
                &["merge", "--abort"],
                &["merge", "side"],
                Sequence::Merge,
            ),
            (
                "rebasing",
                &["rebase", "--abort"],
                &["rebase", "main"],
                Sequence::Rebase,
            ),
        ];
        for (fixture, undo, start, sequence) in cases {
            let fx = ferris_testutil::fixture(fixture);
            fx.git(undo);
            // Untracked files, one ignored-by-nothing at the top, one nested.
            std::fs::write(fx.path().join("notes.txt"), "my notes\n").unwrap();
            std::fs::create_dir_all(fx.path().join("scratch/deep")).unwrap();
            std::fs::write(fx.path().join("scratch/deep/wip.rs"), "fn main() {}\n").unwrap();
            let head = fx.git(&["rev-parse", "HEAD"]);
            let branch = fx.git(&["branch", "--show-current"]);
            let before = worktree_files(fx.path());

            assert!(!fx.git_try(start), "{fixture}: stops on a conflict");
            let repo = open(&fx);
            assert_eq!(Sequence::of(repo.state().unwrap()), Some(sequence));
            assert_ne!(
                worktree_files(fx.path()),
                before,
                "{fixture}: the conflict changed files"
            );

            repo.run_op(
                &GitOp::Sequencer {
                    sequence,
                    action: SequencerAction::Abort,
                },
                &OpContext::default(),
            )
            .unwrap();
            assert_eq!(repo.state().unwrap(), RepoState::Clean, "{fixture}");
            assert_eq!(fx.git(&["rev-parse", "HEAD"]), head, "{fixture}");
            assert_eq!(fx.git(&["branch", "--show-current"]), branch, "{fixture}");
            assert_eq!(
                worktree_files(fx.path()),
                before,
                "{fixture}: byte for byte"
            );
            assert_eq!(
                fx.git(&["status", "--porcelain"]),
                "?? notes.txt\n?? scratch/",
                "{fixture}"
            );
        }
    }

    fn rev(fx: &ferris_testutil::Fixture, rev: &str) -> Oid {
        Oid::from_hex(fx.git(&["rev-parse", rev]).as_bytes()).unwrap()
    }

    #[test]
    fn cherry_pick_and_revert() {
        let ctx = OpContext::default();
        // A clean cherry-pick adds the commit's change on top.
        let fx = merge_fixture(true);
        let repo = open(&fx);
        let side = rev(&fx, "side");
        repo.run_op(&GitOp::CherryPick { commit: side }, &ctx)
            .unwrap();
        assert_eq!(subject(&fx), "Side");
        assert_eq!(
            fx.git(&["show", "--format=", "--name-only", "HEAD"]),
            "side.txt"
        );
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
        // A revert undoes a commit with a new one, keeping git's message.
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let third = rev(&fx, "HEAD~2");
        repo.run_op(&GitOp::Revert { commit: third }, &ctx).unwrap();
        assert_eq!(subject(&fx), "Revert \"Commit 3\"");
        assert!(!fx.path().join("file3.txt").exists());
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
    }

    #[test]
    fn a_conflicting_cherry_pick_stops_and_abort_restores_it() {
        let fx = ferris_testutil::fixture("cherry-picking");
        fx.git(&["cherry-pick", "--abort"]);
        let repo = open(&fx);
        let head = fx.git(&["rev-parse", "HEAD"]);
        let before = worktree_files(fx.path());
        let err = repo
            .run_op(
                &GitOp::CherryPick {
                    commit: rev(&fx, "side"),
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(matches!(err, GitError::Conflict { .. }), "{err:?}");
        assert_eq!(repo.state().unwrap(), RepoState::CherryPicking);
        repo.run_op(
            &GitOp::Sequencer {
                sequence: Sequence::CherryPick,
                action: SequencerAction::Abort,
            },
            &OpContext::default(),
        )
        .unwrap();
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(worktree_files(fx.path()), before);
    }

    #[test]
    fn checking_out_a_commit_detaches_head() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let third = rev(&fx, "HEAD~2");
        repo.run_op(
            &GitOp::CheckoutCommit { commit: third },
            &OpContext::default(),
        )
        .unwrap();
        assert_eq!(
            repo.head().unwrap(),
            ferris_core::Head::Detached { target: third }
        );
        // Then a branch and a tag made at a commit, by its id.
        repo.run_op(
            &GitOp::CreateBranch {
                name: "from-second".into(),
                start: Some(rev(&fx, "HEAD~1").to_string()),
                checkout: false,
            },
            &OpContext::default(),
        )
        .unwrap();
        assert_eq!(rev(&fx, "from-second"), rev(&fx, "HEAD~1"));
    }

    #[test]
    fn rebase_onto_replays_commits_and_abort_restores() {
        let fx = ferris_testutil::fixture("linear");
        let main = fx.git(&["branch", "--show-current"]);
        let commit = |file: &str, body: &str| {
            std::fs::write(fx.path().join(file), body).unwrap();
            fx.git(&["add", file]);
            fx.git(&["commit", "-qm", file]);
        };
        fx.git(&["checkout", "-qb", "topic"]);
        commit("topic.txt", "topic\n");
        fx.git(&["checkout", "-q", &main]);
        commit("main.txt", "main\n");
        fx.git(&["checkout", "-q", "topic"]);
        let repo = open(&fx);
        let ctx = OpContext::default();

        repo.run_op(&GitOp::Rebase { onto: main.clone() }, &ctx)
            .unwrap();
        assert_eq!(
            fx.git(&["rev-parse", "HEAD~1"]),
            fx.git(&["rev-parse", &main])
        );
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "topic.txt");

        // A conflict stops it part way, as a conflict; abort goes back.
        let before = fx.git(&["rev-parse", "HEAD"]);
        fx.git(&["checkout", "-q", &main]);
        commit("topic.txt", "main's version\n");
        fx.git(&["checkout", "-q", "topic"]);
        let err = repo
            .run_op(&GitOp::Rebase { onto: main.clone() }, &ctx)
            .unwrap_err();
        assert!(matches!(err, GitError::Conflict { .. }), "{err:?}");
        assert_eq!(Sequence::of(repo.state().unwrap()), Some(Sequence::Rebase));
        repo.run_op(
            &GitOp::Sequencer {
                sequence: Sequence::Rebase,
                action: SequencerAction::Abort,
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before, "abort restores");

        // A name that would be read as an option is refused.
        assert!(
            repo.run_op(
                &GitOp::Rebase {
                    onto: "--root".into()
                },
                &ctx
            )
            .is_err()
        );
    }

    #[test]
    fn an_interactive_rebase_refuses_a_plan_made_before_head_moved() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let base = Oid::from_hex(fx.git(&["rev-parse", "HEAD~2"]).as_bytes()).unwrap();
        let plan: Vec<RebaseStep> = repo
            .rebase_plan(base)
            .unwrap()
            .into_iter()
            .map(|c| RebaseStep {
                action: RebaseAction::Pick,
                id: c.summary.id,
                message: None,
            })
            .collect();
        // A commit made after the plan was read.
        std::fs::write(fx.path().join("late.txt"), "late\n").unwrap();
        fx.git(&["add", "late.txt"]);
        fx.git(&["commit", "-qm", "Late"]);
        let head = fx.git(&["rev-parse", "HEAD"]);
        let refused = repo.run_op(
            &GitOp::RebaseInteractive { base, steps: plan },
            &OpContext::default(),
        );
        assert!(
            matches!(&refused, Err(GitError::Other { stderr, .. }) if stderr.contains("changed since")),
            "{refused:?}"
        );
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), head, "nothing rewritten");
    }

    /// A rebase already stopped part way needs its message files and its
    /// before-rebase ref: a new plan is refused before touching them.
    #[test]
    fn an_interactive_rebase_waits_for_an_operation_in_progress() {
        let fx = ferris_testutil::fixture("conflict");
        let repo = open(&fx);
        let base = Oid::from_hex(fx.git(&["rev-parse", "HEAD~1"]).as_bytes()).unwrap();
        let head = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
        let refused = repo.run_op(
            &GitOp::RebaseInteractive {
                base,
                steps: vec![RebaseStep {
                    action: RebaseAction::Pick,
                    id: head,
                    message: None,
                }],
            },
            &OpContext::default(),
        );
        assert!(
            matches!(&refused, Err(GitError::Other { stderr, .. }) if stderr.contains("in progress")),
            "{refused:?}"
        );
        assert!(
            fx.git(&["for-each-ref", "refs/ferris"]).is_empty(),
            "nothing written"
        );
    }

    #[test]
    fn interactive_rebase_reorders_rewords_folds_and_can_be_undone() {
        let fx = ferris_testutil::fixture("linear");
        let base = fx.git(&["rev-parse", "HEAD"]);
        let commit = |file: &str| {
            std::fs::write(fx.path().join(file), format!("{file}\n")).unwrap();
            fx.git(&["add", file]);
            fx.git(&["commit", "-qm", file]);
            Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap()
        };
        let (one, two, three, four) = (
            commit("one.txt"),
            commit("two.txt"),
            commit("three.txt"),
            commit("four.txt"),
        );
        let before = fx.git(&["rev-parse", "HEAD"]);
        let repo = open(&fx);
        let ctx = OpContext::default();
        let step = |action, id, message: Option<&str>| RebaseStep {
            action,
            id,
            message: message.map(str::to_owned),
        };
        let base_id = Oid::from_hex(base.as_bytes()).unwrap();
        // A message with a quote and a # line, to check the file is taken as is.
        repo.run_op(
            &GitOp::RebaseInteractive {
                base: base_id,
                steps: vec![
                    step(RebaseAction::Pick, three, None),
                    step(
                        RebaseAction::Reword,
                        one,
                        Some("#42 One's new message\n\nBody"),
                    ),
                    step(RebaseAction::Fixup, two, None),
                    step(RebaseAction::Drop, four, None),
                ],
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(
            fx.git(&["log", "--format=%s", &format!("{base}..HEAD")]),
            "#42 One's new message\nthree.txt"
        );
        assert_eq!(fx.git(&["log", "-1", "--format=%b"]), "Body");
        assert_eq!(
            fx.git(&["show", "--format=", "--name-only", "HEAD"]),
            "one.txt\ntwo.txt",
            "two folded into one"
        );
        assert!(!fx.path().join("four.txt").exists(), "dropped");
        assert_eq!(Sequence::of(repo.state().unwrap()), None);

        // The backup ref keeps where it was; resetting to it undoes it all.
        assert_eq!(fx.git(&["rev-parse", BEFORE_REBASE_REF]), before);
        fx.git(&["reset", "-q", "--hard", BEFORE_REBASE_REF]);
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before);

        // Edit stops part way; abort goes back.
        repo.run_op(
            &GitOp::RebaseInteractive {
                base: base_id,
                steps: vec![
                    step(RebaseAction::Edit, one, None),
                    step(RebaseAction::Pick, two, None),
                    step(RebaseAction::Pick, three, None),
                    step(RebaseAction::Pick, four, None),
                ],
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(Sequence::of(repo.state().unwrap()), Some(Sequence::Rebase));
        repo.run_op(
            &GitOp::Sequencer {
                sequence: Sequence::Rebase,
                action: SequencerAction::Abort,
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before);

        // Plans git would refuse are refused before it starts.
        for steps in [
            vec![step(RebaseAction::Squash, one, None)],
            vec![step(RebaseAction::Reword, one, Some("  "))],
            vec![],
        ] {
            let op = GitOp::RebaseInteractive {
                base: base_id,
                steps,
            };
            assert!(repo.run_op(&op, &ctx).is_err(), "{op:?}");
        }
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before);
    }

    #[test]
    fn ignore_appends_once_and_untracks_a_tracked_file() {
        let fx = ferris_testutil::fixture("linear");
        // No final newline: the pattern must still go on its own line.
        std::fs::write(fx.path().join(".gitignore"), "target").unwrap();
        std::fs::write(fx.path().join("debug.log"), "x\n").unwrap();
        let repo = open(&fx);
        let ctx = OpContext::default();
        let ignore = |pattern: &str, untrack: Vec<PathBuf>| {
            repo.run_op(
                &GitOp::Ignore {
                    pattern: pattern.into(),
                    untrack,
                },
                &ctx,
            )
            .unwrap()
        };
        ignore("*.log", vec![]);
        ignore("*.log", vec![]);
        assert_eq!(
            std::fs::read_to_string(fx.path().join(".gitignore")).unwrap(),
            "target\n*.log\n",
            "added once, on its own line"
        );
        assert_eq!(fx.git(&["check-ignore", "debug.log"]), "debug.log");

        // A tracked file: ignored and out of the index, still on disk.
        let out = ignore("/file1.txt", vec!["file1.txt".into()]);
        assert!(
            out.command_line
                .starts_with("append /file1.txt to .gitignore; git")
        );
        assert_eq!(fx.git(&["ls-files", "--", "file1.txt"]), "");
        assert!(fx.path().join("file1.txt").exists());
        assert_eq!(
            fx.git(&["status", "--porcelain", "--", "file1.txt"]),
            "D  file1.txt"
        );
        // Recovery: put it back in the index and take the line out.
        fx.git(&["reset", "-q", "--", "file1.txt"]);
        assert_eq!(fx.git(&["status", "--porcelain", "--", "file1.txt"]), "");

        let bad = repo.run_op(
            &GitOp::Ignore {
                pattern: "a\nb".into(),
                untrack: vec![],
            },
            &ctx,
        );
        assert!(bad.is_err(), "one line only");

        // A name ending in a space, escaped as git wants: the space stays.
        std::fs::write(fx.path().join("foo "), "x").unwrap();
        ignore("/foo\\ ", vec![]);
        assert_eq!(fx.git(&["status", "--porcelain", "--", "foo "]), "");
    }

    #[test]
    fn run_op_stages_and_commits() {
        let fx = ferris_testutil::fixture("linear");
        std::fs::write(fx.path().join("new.txt"), "new\n").unwrap();
        let repo = open(&fx);
        let ctx = OpContext::default();
        repo.run_op(
            &GitOp::Stage {
                paths: vec!["new.txt".into()],
            },
            &ctx,
        )
        .unwrap();
        assert_eq!(fx.git(&["diff", "--cached", "--name-only"]), "new.txt");
        let done = repo
            .run_op(
                &GitOp::Commit(CommitOptions {
                    message: "Add new.txt\n".into(),
                    ..Default::default()
                }),
                &ctx,
            )
            .unwrap();
        assert!(done.command_line.ends_with("commit -F -"));
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Add new.txt");
    }

    #[test]
    fn failures_are_classified_and_progress_is_reported() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = seen.clone();
        let ctx = OpContext {
            progress: Some(Arc::new(move |l: &str| {
                sink.lock().unwrap().push(l.to_owned())
            })),
            ..Default::default()
        };
        let err = repo
            .run_op(
                &GitOp::Stage {
                    paths: vec!["missing.txt".into()],
                },
                &ctx,
            )
            .unwrap_err();
        assert!(
            matches!(&err, GitError::NotFound { what } if what == "pathspec 'missing.txt'"),
            "{err:?}"
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("did not match")),
            "stderr reached the progress sink"
        );
    }

    #[test]
    fn a_cancelled_op_reports_cancelled() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let ctx = OpContext::default();
        ctx.cancel.cancel();
        let err = repo
            .run_op(&GitOp::Stage { paths: vec![] }, &ctx)
            .unwrap_err();
        assert!(matches!(err, GitError::Cancelled), "{err:?}");
    }

    /// 1..30 committed, then lines 5 and 25 changed in the working tree: two
    /// hunks far apart.
    fn two_hunks() -> (ferris_testutil::Fixture, Repository) {
        let fx = ferris_testutil::fixture("linear");
        let lines = |five: &str, twentyfive: &str| -> String {
            (1..=30)
                .map(|i| match i {
                    5 => format!("{five}\n"),
                    25 => format!("{twentyfive}\n"),
                    i => format!("{i}\n"),
                })
                .collect()
        };
        std::fs::write(fx.path().join("n.txt"), lines("5", "25")).unwrap();
        fx.git(&["add", "n.txt"]);
        fx.git(&["commit", "-q", "-m", "numbers"]);
        std::fs::write(fx.path().join("n.txt"), lines("five", "twenty-five")).unwrap();
        let repo = open(&fx);
        (fx, repo)
    }

    fn one_file(repo: &Repository, spec: ferris_core::DiffSpec) -> ferris_core::FileDiff {
        let mut files = repo
            .diff(&spec, &ferris_core::DiffOptions::default())
            .unwrap();
        assert_eq!(files.len(), 1, "{files:?}");
        files.remove(0)
    }

    fn run_patch(
        repo: &Repository,
        diff: &ferris_core::FileDiff,
        sel: &ferris_diff::Selection,
        rule: ferris_diff::Rule,
        target: ApplyTarget,
    ) {
        let patch = ferris_diff::build_patch(diff, sel, rule).unwrap();
        repo.run_op(&GitOp::ApplyPatch { patch, target }, &OpContext::default())
            .unwrap();
    }

    #[test]
    fn apply_patch_stages_unstages_and_discards() {
        use ferris_core::DiffSpec;
        use ferris_diff::{Rule, Selection};
        let (fx, repo) = two_hunks();
        let unstaged = || one_file(&repo, DiffSpec::Unstaged { path: None });
        let staged = || one_file(&repo, DiffSpec::Staged { path: None });
        let diff = unstaged();
        assert_eq!(diff.hunks.len(), 2);

        // Index: stage the first hunk only.
        run_patch(
            &repo,
            &diff,
            &Selection::hunk(&diff, 0),
            Rule::KeepUnselectedOld,
            ApplyTarget::Index,
        );
        let cached = fx.git(&["diff", "--cached", "-U0"]);
        assert!(
            cached.contains("+five") && !cached.contains("twenty-five"),
            "{cached}"
        );
        let worktree = fx.git(&["diff", "-U0"]);
        assert!(
            worktree.contains("+twenty-five") && !worktree.contains("+five\n"),
            "{worktree}"
        );

        // Index again, by line: stage only the added line of the second hunk,
        // so the index has both 25 and twenty-five.
        let diff = unstaged();
        let add = diff.hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == ferris_core::LineKind::Add)
            .unwrap();
        run_patch(
            &repo,
            &diff,
            &Selection::new().with_line(0, add),
            Rule::KeepUnselectedOld,
            ApplyTarget::Index,
        );
        let index_blob = fx.git(&["show", ":n.txt"]);
        assert!(
            index_blob.contains("five\n6") && index_blob.contains("24\n25\ntwenty-five\n26"),
            "{index_blob}"
        );

        // IndexReverse: unstage everything staged; the index is back at HEAD.
        let s = staged();
        run_patch(
            &repo,
            &s,
            &Selection::all(&s),
            Rule::KeepUnselectedNew,
            ApplyTarget::IndexReverse,
        );
        assert_eq!(fx.git(&["diff", "--cached"]), "");
        assert_eq!(
            std::fs::read_to_string(fx.path().join("n.txt"))
                .unwrap()
                .lines()
                .nth(4),
            Some("five"),
            "the working tree is untouched"
        );

        // WorktreeReverse: discard the second hunk; the first stays.
        let diff = unstaged();
        run_patch(
            &repo,
            &diff,
            &Selection::hunk(&diff, 1),
            Rule::KeepUnselectedNew,
            ApplyTarget::WorktreeReverse,
        );
        let text = std::fs::read_to_string(fx.path().join("n.txt")).unwrap();
        assert!(
            text.contains("\nfive\n") && text.contains("\n25\n") && !text.contains("twenty"),
            "{text}"
        );
        assert_eq!(fx.git(&["diff", "--cached"]), "", "the index is untouched");
    }

    #[test]
    fn a_stale_patch_fails_and_changes_nothing() {
        use ferris_core::DiffSpec;
        use ferris_diff::{Rule, Selection, build_patch};
        let (fx, repo) = two_hunks();
        let diff = one_file(&repo, DiffSpec::Unstaged { path: None });
        let patch = build_patch(&diff, &Selection::all(&diff), Rule::KeepUnselectedOld).unwrap();
        let op = GitOp::ApplyPatch {
            patch,
            target: ApplyTarget::Index,
        };
        repo.run_op(&op, &OpContext::default()).unwrap();
        let before = fx.git(&["diff", "--cached"]);
        let err = repo.run_op(&op, &OpContext::default()).unwrap_err();
        assert!(matches!(&err, GitError::Other { .. }), "{err:?}");
        assert_eq!(fx.git(&["diff", "--cached"]), before);
    }

    fn status(repo: &Repository) -> Vec<(String, FileState, FileState)> {
        repo.status()
            .unwrap()
            .into_iter()
            .map(|e| (e.path.display().to_string(), e.index, e.worktree))
            .collect()
    }

    fn run(repo: &Repository, op: GitOp) {
        repo.run_op(&op, &OpContext::default()).unwrap();
    }

    fn paths(p: &[&str]) -> Vec<PathBuf> {
        p.iter().map(PathBuf::from).collect()
    }

    use ferris_core::FileState::{self, Added, Deleted, Modified, Renamed, Unmodified, Untracked};

    /// A modified, a deleted, a renamed (moved on disk) and a new file.
    fn every_kind() -> (ferris_testutil::Fixture, Repository) {
        let fx = ferris_testutil::fixture("linear");
        std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
        std::fs::remove_file(fx.path().join("file2.txt")).unwrap();
        std::fs::rename(fx.path().join("file3.txt"), fx.path().join("moved.txt")).unwrap();
        std::fs::create_dir(fx.path().join("dir")).unwrap();
        std::fs::write(fx.path().join("dir/new.txt"), "new\n").unwrap();
        let repo = open(&fx);
        (fx, repo)
    }

    fn unstaged_kinds() -> Vec<(String, FileState, FileState)> {
        vec![
            ("dir/new.txt".into(), Untracked, Untracked),
            ("file1.txt".into(), Unmodified, Modified),
            ("file2.txt".into(), Unmodified, Deleted),
            ("file3.txt".into(), Unmodified, Deleted),
            ("moved.txt".into(), Untracked, Untracked),
        ]
    }

    #[test]
    fn stage_and_unstage_files_of_every_kind() {
        let (_fx, repo) = every_kind();
        assert_eq!(status(&repo), unstaged_kinds());
        run(
            &repo,
            GitOp::Stage {
                paths: paths(&[
                    "file1.txt",
                    "file2.txt",
                    "file3.txt",
                    "moved.txt",
                    "dir/new.txt",
                ]),
            },
        );
        assert_eq!(
            status(&repo),
            [
                ("dir/new.txt".into(), Added, Unmodified),
                ("file1.txt".into(), Modified, Unmodified),
                ("file2.txt".into(), Deleted, Unmodified),
                ("moved.txt".into(), Renamed, Unmodified),
            ]
        );
        assert_eq!(
            repo.status().unwrap()[3].renamed_from,
            Some(PathBuf::from("file3.txt")),
            "staging both sides of a move stages a rename"
        );
        // Unstaging a rename takes both of its paths.
        run(
            &repo,
            GitOp::Unstage {
                paths: paths(&["moved.txt", "file3.txt"]),
            },
        );
        run(
            &repo,
            GitOp::Unstage {
                paths: paths(&["file1.txt", "file2.txt", "dir/new.txt"]),
            },
        );
        assert_eq!(status(&repo), unstaged_kinds());
        // A whole folder.
        run(
            &repo,
            GitOp::Stage {
                paths: paths(&["dir"]),
            },
        );
        assert_eq!(status(&repo)[0], ("dir/new.txt".into(), Added, Unmodified));
    }

    #[test]
    fn stage_all_and_unstage_all() {
        let (_fx, repo) = every_kind();
        run(&repo, GitOp::Stage { paths: vec![] });
        assert!(
            status(&repo).iter().all(|(_, _, wt)| *wt == Unmodified),
            "{:?}",
            status(&repo)
        );
        assert_eq!(status(&repo).len(), 4, "the move is one rename");
        run(&repo, GitOp::Unstage { paths: vec![] });
        assert_eq!(status(&repo), unstaged_kinds());
    }

    #[test]
    fn stop_tracking_keeps_the_file() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        run(
            &repo,
            GitOp::StopTracking {
                paths: paths(&["file4.txt"]),
            },
        );
        assert_eq!(
            status(&repo),
            [("file4.txt".into(), Deleted, Untracked)],
            "removed from the index, still on disk"
        );
        assert_eq!(
            std::fs::read_to_string(fx.path().join("file4.txt")).unwrap(),
            "content 4\n"
        );
    }

    #[test]
    fn paths_are_names_not_patterns() {
        let fx = ferris_testutil::fixture("linear");
        for name in ["a*.txt", "ab.txt", ":c.txt", "-d.txt"] {
            std::fs::write(fx.path().join(name), "x\n").unwrap();
        }
        let repo = open(&fx);
        run(
            &repo,
            GitOp::Stage {
                paths: paths(&["a*.txt", ":c.txt", "-d.txt"]),
            },
        );
        assert_eq!(
            status(&repo),
            [
                ("-d.txt".into(), Added, Unmodified),
                (":c.txt".into(), Added, Unmodified),
                ("a*.txt".into(), Added, Unmodified),
                ("ab.txt".into(), Untracked, Untracked),
            ]
        );
        run(
            &repo,
            GitOp::Unstage {
                paths: paths(&["a*.txt"]),
            },
        );
        assert_eq!(status(&repo)[2], ("a*.txt".into(), Untracked, Untracked));
        assert_eq!(status(&repo)[1].1, Added, "only the named file");
    }

    #[test]
    fn staging_works_before_the_first_commit() {
        let fx = ferris_testutil::fixture("unborn");
        std::fs::write(fx.path().join("first.txt"), "1\n").unwrap();
        let repo = open(&fx);
        run(
            &repo,
            GitOp::Stage {
                paths: paths(&["first.txt"]),
            },
        );
        assert_eq!(status(&repo), [("first.txt".into(), Added, Unmodified)]);
        run(
            &repo,
            GitOp::Unstage {
                paths: paths(&["first.txt"]),
            },
        );
        assert_eq!(status(&repo), [("first.txt".into(), Untracked, Untracked)]);
        run(&repo, GitOp::Stage { paths: vec![] });
        run(&repo, GitOp::Unstage { paths: vec![] });
        assert_eq!(status(&repo), [("first.txt".into(), Untracked, Untracked)]);
    }

    fn hook(fx: &ferris_testutil::Fixture, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let dir = fx.path().join(".git/hooks");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn commit(message: &str) -> CommitOptions {
        CommitOptions {
            message: message.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_failing_pre_commit_hook_reaches_the_error() {
        let fx = ferris_testutil::fixture("linear");
        hook(
            &fx,
            "pre-commit",
            "#!/bin/sh\necho 'lint: 2 problems' >&2\necho 'src/a.rs:1 unused' \nexit 1\n",
        );
        std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
        let repo = open(&fx);
        run(&repo, GitOp::Stage { paths: vec![] });
        let head = fx.git(&["rev-parse", "HEAD"]);
        let err = repo
            .run_op(&GitOp::Commit(commit("Change")), &OpContext::default())
            .unwrap_err();
        match &err {
            GitError::HookFailed { output, .. } => {
                assert!(output.contains("lint: 2 problems"), "{output}");
                assert!(output.contains("src/a.rs:1 unused"), "stdout too: {output}");
            }
            other => panic!("{other:?}"),
        }
        // The message the banner shows carries the output.
        let text = err.to_string();
        assert!(
            text.contains("hook stopped it") && text.contains("lint: 2 problems"),
            "{text}"
        );
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), head, "nothing committed");

        // --no-verify skips it.
        repo.run_op(
            &GitOp::Commit(CommitOptions {
                no_verify: true,
                ..commit("Change anyway")
            }),
            &OpContext::default(),
        )
        .unwrap();
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Change anyway");
    }

    #[test]
    fn a_failing_commit_msg_hook_reaches_the_error() {
        let fx = ferris_testutil::fixture("linear");
        hook(
            &fx,
            "commit-msg",
            "#!/bin/sh\ngrep -q '^JIRA-' \"$1\" || { echo 'message must start with JIRA-'; exit 1; }\n",
        );
        std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
        let repo = open(&fx);
        run(&repo, GitOp::Stage { paths: vec![] });
        let err = repo
            .run_op(&GitOp::Commit(commit("No ticket")), &OpContext::default())
            .unwrap_err();
        assert!(
            matches!(&err, GitError::HookFailed { output, .. } if output.contains("must start with JIRA-")),
            "{err:?}"
        );
        run(&repo, GitOp::Commit(commit("JIRA-1 With ticket")));
    }

    #[test]
    fn amend_starts_from_the_previous_message_and_sign_off_adds_a_trailer() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let previous = repo.head_message().unwrap().unwrap();
        assert_eq!(previous, "Commit 5\n");
        let count = fx.git(&["rev-list", "--count", "HEAD"]);
        run(
            &repo,
            GitOp::Commit(CommitOptions {
                message: format!("{}\nMore detail.\n", previous.trim_end()),
                amend: true,
                sign_off: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            fx.git(&["rev-list", "--count", "HEAD"]),
            count,
            "replaced, not added"
        );
        let message = repo.head_message().unwrap().unwrap();
        assert!(message.starts_with("Commit 5\nMore detail.\n"), "{message}");
        assert!(
            message
                .lines()
                .last()
                .unwrap()
                .starts_with("Signed-off-by: "),
            "{message}"
        );
        // Messages keep their exact text: no comment stripping eats a `#` line.
        std::fs::write(fx.path().join("file1.txt"), "x\n").unwrap();
        run(&repo, GitOp::Stage { paths: vec![] });
        run(&repo, GitOp::Commit(commit("Fix #12\n\n# not a comment\n")));
        assert_eq!(
            repo.head_message().unwrap().unwrap(),
            "Fix #12\n\n# not a comment\n"
        );
    }

    #[test]
    fn identity_is_what_commits_are_made_as() {
        let fx = ferris_testutil::fixture("linear");
        fx.git(&["config", "user.name", "Ada Lovelace"]);
        fx.git(&["config", "user.email", "ada@example.com"]);
        assert_eq!(
            open(&fx).identity(),
            Some(("Ada Lovelace".into(), "ada@example.com".into()))
        );
    }

    #[test]
    fn no_head_message_before_the_first_commit() {
        let fx = ferris_testutil::fixture("unborn");
        assert_eq!(open(&fx).head_message().unwrap(), None);
    }

    fn branches(fx: &ferris_testutil::Fixture) -> Vec<String> {
        fx.git(&["branch", "--format=%(refname:short)"])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn current(fx: &ferris_testutil::Fixture) -> String {
        fx.git(&["branch", "--show-current"])
    }

    #[test]
    fn branches_are_created_checked_out_renamed_and_deleted() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let first = fx.git(&["rev-list", "--max-parents=0", "HEAD"]);
        let main = current(&fx);
        run(
            &repo,
            GitOp::CreateBranch {
                name: "from-first".into(),
                start: Some(first.clone()),
                checkout: false,
            },
        );
        assert_eq!(fx.git(&["rev-parse", "from-first"]), first);
        assert_eq!(current(&fx), main, "not checked out");
        run(
            &repo,
            GitOp::CreateBranch {
                name: "feature/x".into(),
                start: None,
                checkout: true,
            },
        );
        assert_eq!(current(&fx), "feature/x");
        assert_eq!(
            fx.git(&["rev-parse", "feature/x"]),
            fx.git(&["rev-parse", &main])
        );
        run(
            &repo,
            GitOp::Checkout {
                branch: main.clone(),
            },
        );
        assert_eq!(current(&fx), main);
        run(
            &repo,
            GitOp::RenameBranch {
                from: "feature/x".into(),
                to: "feature/y".into(),
            },
        );
        let names = branches(&fx);
        assert!(names.contains(&"feature/y".into()) && !names.contains(&"feature/x".into()));
        run(
            &repo,
            GitOp::DeleteBranch {
                name: "feature/y".into(),
                force: false,
            },
        );
        assert!(
            !branches(&fx).contains(&"feature/y".into()),
            "merged: -d is enough"
        );
        let err = repo
            .run_op(
                &GitOp::CreateBranch {
                    name: main.clone(),
                    start: None,
                    checkout: false,
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(matches!(err, GitError::AlreadyExists { .. }), "{err:?}");
    }

    #[test]
    fn an_unmerged_branch_needs_force_to_delete() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let main = current(&fx);
        fx.git(&["switch", "-q", "-c", "work"]);
        std::fs::write(fx.path().join("w.txt"), "w\n").unwrap();
        fx.git(&["add", "w.txt"]);
        fx.git(&["commit", "-q", "-m", "work only"]);
        fx.git(&["switch", "-q", &main]);
        let delete = |force| GitOp::DeleteBranch {
            name: "work".into(),
            force,
        };
        let err = repo
            .run_op(&delete(false), &OpContext::default())
            .unwrap_err();
        assert!(
            matches!(&err, GitError::NotFullyMerged { branch } if branch == "work"),
            "{err:?}"
        );
        assert!(branches(&fx).contains(&"work".into()), "still there");
        let tip = fx.git(&["rev-parse", "work"]);
        let out = repo.run_op(&delete(true), &OpContext::default()).unwrap();
        assert!(!branches(&fx).contains(&"work".into()));
        // Recovery: git reports where the branch was, and a branch made
        // there has every commit back.
        let short = &tip[..7];
        assert!(
            out.stdout.contains(&format!("(was {short}")),
            "{}",
            out.stdout
        );
        run(
            &repo,
            GitOp::CreateBranch {
                name: "work".into(),
                start: Some(short.to_owned()),
                checkout: false,
            },
        );
        assert_eq!(fx.git(&["rev-parse", "work"]), tip);
        assert_eq!(fx.git(&["show", "work:w.txt"]), "w");
    }

    #[test]
    fn a_dropped_stash_can_be_stored_again_from_its_commit() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let f = fx.path().join("file1.txt");
        std::fs::write(&f, "kept safe\n").unwrap();
        run(
            &repo,
            GitOp::StashPush {
                message: "precious".into(),
                include_untracked: false,
                keep_index: false,
            },
        );
        let stash = stash_at(&fx, 0);
        let clean = std::fs::read(&f).unwrap();
        run(&repo, GitOp::StashDrop { stash });
        assert_eq!(stash_count(&fx), 0);
        // Recovery: the op was given the stash's commit (checked before the
        // drop); storing it again brings the stash and its changes back.
        let hex = stash.commit.to_string();
        fx.git(&["stash", "store", "-m", "precious", &hex]);
        assert_eq!(stash_count(&fx), 1);
        assert_eq!(std::fs::read(&f).unwrap(), clean, "untouched until applied");
        run(
            &repo,
            GitOp::StashApply {
                stash: stash_at(&fx, 0),
                index: false,
            },
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "kept safe\n");
    }

    #[test]
    fn upstream_is_set_and_unset() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let main = current(&fx);
        let bare = fx.path().with_extension("remote.git");
        let _ = std::fs::remove_dir_all(&bare);
        fx.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
        fx.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        fx.git(&["fetch", "-q", "origin"]);
        run(
            &repo,
            GitOp::SetUpstream {
                branch: main.clone(),
                upstream: Some(format!("origin/{main}")),
            },
        );
        assert_eq!(
            fx.git(&["rev-parse", "--abbrev-ref", &format!("{main}@{{upstream}}")]),
            format!("origin/{main}")
        );
        run(
            &repo,
            GitOp::SetUpstream {
                branch: main.clone(),
                upstream: None,
            },
        );
        let upstream = fx.git(&[
            "for-each-ref",
            "--format=%(upstream:short)",
            &format!("refs/heads/{main}"),
        ]);
        assert_eq!(upstream, "");
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn names_git_would_read_as_options_are_refused() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let before = branches(&fx);
        for op in [
            GitOp::CreateBranch {
                name: "-D".into(),
                start: None,
                checkout: false,
            },
            GitOp::Checkout {
                branch: "--orphan".into(),
            },
            GitOp::DeleteBranch {
                name: String::new(),
                force: true,
            },
        ] {
            let err = repo.run_op(&op, &OpContext::default()).unwrap_err();
            assert!(matches!(err, GitError::Other { .. }), "{err:?}");
        }
        assert_eq!(branches(&fx), before, "nothing was made");
    }

    /// `main` and `other` both change f.txt; the working tree changes it too,
    /// so checking out `other` would overwrite it. Also an untracked file.
    fn dirty_against_other() -> (ferris_testutil::Fixture, Repository, String) {
        let fx = ferris_testutil::fixture("linear");
        let main = current(&fx);
        std::fs::write(fx.path().join("f.txt"), "base\n").unwrap();
        fx.git(&["add", "f.txt"]);
        fx.git(&["commit", "-q", "-m", "base"]);
        fx.git(&["switch", "-q", "-c", "other"]);
        std::fs::write(fx.path().join("f.txt"), "other\n").unwrap();
        fx.git(&["commit", "-q", "-am", "other"]);
        fx.git(&["switch", "-q", &main]);
        std::fs::write(fx.path().join("f.txt"), "mine, not committed\n").unwrap();
        std::fs::write(fx.path().join("new.txt"), "untracked\n").unwrap();
        let repo = open(&fx);
        (fx, repo, main)
    }

    #[test]
    fn a_dirty_checkout_is_refused_and_changes_nothing() {
        let (fx, repo, main) = dirty_against_other();
        let err = repo
            .run_op(
                &GitOp::Checkout {
                    branch: "other".into(),
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(
            matches!(&err, GitError::DirtyWorktree { paths } if paths == &vec![PathBuf::from("f.txt")]),
            "{err:?}"
        );
        // Cancel: nothing moved, nothing lost.
        assert_eq!(current(&fx), main);
        let read = |p: &str| std::fs::read_to_string(fx.path().join(p)).unwrap();
        assert_eq!(read("f.txt"), "mine, not committed\n");
        assert_eq!(read("new.txt"), "untracked\n");
    }

    #[test]
    fn stash_and_checkout_keeps_every_change_on_the_stash() {
        let (fx, repo, main) = dirty_against_other();
        let checkout = GitOp::Checkout {
            branch: "other".into(),
        };
        repo.stash_then_switch(&checkout, &OpContext::default())
            .unwrap();
        assert_eq!(current(&fx), "other");
        assert_eq!(
            fx.git(&["stash", "list", "--format=%s"]),
            format!("On {main}: Before checking out other")
        );
        // Both changes come back from the stash, untracked file included.
        fx.git(&["switch", "-q", &main]);
        fx.git(&["stash", "pop", "-q"]);
        let read = |p: &str| std::fs::read_to_string(fx.path().join(p)).unwrap();
        assert_eq!(read("f.txt"), "mine, not committed\n");
        assert_eq!(read("new.txt"), "untracked\n");
    }

    #[test]
    fn a_remote_branch_becomes_a_tracking_local_branch() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = fx.path().with_extension("track.git");
        let _ = std::fs::remove_dir_all(&bare);
        fx.git(&["branch", "feature"]);
        fx.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
        fx.git(&["branch", "-D", "feature"]);
        fx.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        fx.git(&["fetch", "-q", "origin"]);
        run(
            &repo,
            GitOp::TrackRemoteBranch {
                remote_branch: "origin/feature".into(),
            },
        );
        assert_eq!(current(&fx), "feature");
        assert_eq!(
            fx.git(&["rev-parse", "--abbrev-ref", "feature@{upstream}"]),
            "origin/feature"
        );
        let _ = std::fs::remove_dir_all(&bare);
    }

    /// A bare clone of `fx` as remote `origin`.
    fn with_origin(fx: &ferris_testutil::Fixture, suffix: &str) -> PathBuf {
        let bare = fx.path().with_extension(suffix);
        let _ = std::fs::remove_dir_all(&bare);
        fx.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
        fx.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        bare
    }

    fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn tags_are_made_pushed_and_deleted_here_and_on_the_remote() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = with_origin(&fx, "tags.git");
        let first = fx.git(&["rev-list", "--max-parents=0", "HEAD"]);
        run(
            &repo,
            GitOp::CreateTag {
                name: "light".into(),
                target: None,
                message: None,
            },
        );
        run(
            &repo,
            GitOp::CreateTag {
                name: "v1.0".into(),
                target: Some(first.clone()),
                message: Some("First release\n\nNotes.".into()),
            },
        );
        assert_eq!(
            fx.git(&["cat-file", "-t", "light"]),
            "commit",
            "lightweight"
        );
        assert_eq!(fx.git(&["cat-file", "-t", "v1.0"]), "tag", "annotated");
        assert_eq!(fx.git(&["rev-parse", "v1.0^{commit}"]), first);
        assert_eq!(
            fx.git(&["tag", "-l", "--format=%(contents)", "v1.0"]),
            "First release\n\nNotes."
        );

        // A branch named like the tag must not be what gets pushed.
        fx.git(&["branch", "v1.0"]);
        let push = |name: &str| GitOp::PushTag {
            remote: "origin".into(),
            name: name.into(),
        };
        run(&repo, push("v1.0"));
        assert_eq!(git_in(&bare, &["tag", "-l"]), "v1.0");
        assert_eq!(git_in(&bare, &["rev-parse", "v1.0^{commit}"]), first);
        assert!(git_in(&bare, &["branch", "--list", "v1.0"]).is_empty());

        run(
            &repo,
            GitOp::DeleteRemoteTag {
                remote: "origin".into(),
                name: "v1.0".into(),
            },
        );
        assert_eq!(git_in(&bare, &["tag", "-l"]), "");
        run(
            &repo,
            GitOp::DeleteTag {
                name: "light".into(),
            },
        );
        assert_eq!(fx.git(&["tag", "-l"]), "v1.0");
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn git_flow_starts_and_finishes_branches_as_git_flow_does() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let main = fx.git(&["branch", "--show-current"]);
        assert_eq!(repo.flow_config().unwrap(), None, "not set up");
        run(
            &repo,
            GitOp::FlowInit {
                production: main.clone(),
                development: "develop".into(),
            },
        );
        let config = repo.flow_config().unwrap().unwrap();
        assert_eq!(config, FlowConfig::new(&main, "develop"));
        assert_eq!(fx.git(&["branch", "--show-current"]), "develop");

        // A feature: started from develop, merged back with a merge commit.
        run(
            &repo,
            GitOp::FlowStart {
                kind: FlowKind::Feature,
                branch: "feature/login".into(),
                base: "develop".into(),
            },
        );
        std::fs::write(fx.path().join("login.txt"), "login\n").unwrap();
        fx.git(&["add", "login.txt"]);
        fx.git(&["commit", "-q", "-m", "Add login"]);
        let finish = |kind: FlowKind, branch: &str, tag: Option<&str>| GitOp::FlowFinish {
            kind,
            branch: branch.into(),
            production: main.clone(),
            development: "develop".into(),
            tag: tag.map(str::to_owned),
        };
        // Refused over uncommitted changes, before anything moves.
        std::fs::write(fx.path().join("login.txt"), "edited\n").unwrap();
        let err = repo
            .run_op(
                &finish(FlowKind::Feature, "feature/login", None),
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(matches!(err, GitError::DirtyWorktree { .. }), "{err:?}");
        assert_eq!(fx.git(&["branch", "--show-current"]), "feature/login");
        fx.git(&["checkout", "-q", "--", "login.txt"]);
        run(&repo, finish(FlowKind::Feature, "feature/login", None));
        assert_eq!(fx.git(&["branch", "--show-current"]), "develop");
        assert_eq!(
            fx.git(&["log", "-1", "--format=%p"]).split(' ').count(),
            2,
            "merge commit"
        );
        assert_eq!(fx.git(&["branch", "--list", "feature/login"]), "");

        // A release: into production and develop, tagged, then deleted.
        run(
            &repo,
            GitOp::FlowStart {
                kind: FlowKind::Release,
                branch: "release/1.0".into(),
                base: "develop".into(),
            },
        );
        std::fs::write(fx.path().join("VERSION"), "1.0\n").unwrap();
        fx.git(&["add", "VERSION"]);
        fx.git(&["commit", "-q", "-m", "Bump to 1.0"]);
        run(
            &repo,
            finish(FlowKind::Release, "release/1.0", Some("v1.0")),
        );
        assert_eq!(fx.git(&["branch", "--show-current"]), "develop");
        assert_eq!(fx.git(&["show", &format!("{main}:VERSION")]), "1.0");
        assert_eq!(fx.git(&["show", "develop:VERSION"]), "1.0");
        assert_eq!(fx.git(&["show", "develop:login.txt"]), "login");
        assert_eq!(fx.git(&["cat-file", "-t", "v1.0"]), "tag", "annotated");
        assert_eq!(
            fx.git(&["rev-parse", "v1.0^{commit}"]),
            fx.git(&["rev-parse", &main])
        );
        assert_eq!(fx.git(&["branch", "--list", "release/1.0"]), "");
    }

    #[test]
    fn worktrees_are_added_listed_removed_and_pruned() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let dir = ferris_testutil::TempDir::new().unwrap();
        let main = fx.git(&["branch", "--show-current"]);
        fx.git(&["branch", "old"]);
        let (new_tree, old_tree) = (dir.path().join("new"), dir.path().join("old tree"));
        run(
            &repo,
            GitOp::WorktreeAdd {
                path: new_tree.clone(),
                branch: "topic".into(),
                new_branch: true,
            },
        );
        run(
            &repo,
            GitOp::WorktreeAdd {
                path: old_tree.clone(),
                branch: "old".into(),
                new_branch: false,
            },
        );
        let list = repo.worktrees().unwrap();
        let branches: Vec<_> = list
            .iter()
            .map(|w| w.branch.clone().unwrap_or_default())
            .collect();
        assert_eq!(branches, [main.as_str(), "topic", "old"]);
        assert!(list[0].is_main && list[0].is_current);
        assert!(!list[1].is_current);
        assert!(new_tree.join("file1.txt").exists());

        // Changes in it: refused, and the file is still there.
        std::fs::write(new_tree.join("wip.txt"), "wip\n").unwrap();
        let err = repo
            .run_op(
                &GitOp::WorktreeRemove {
                    path: new_tree.clone(),
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(!matches!(err, GitError::Cancelled), "{err:?}");
        assert!(new_tree.join("wip.txt").exists());
        std::fs::remove_file(new_tree.join("wip.txt")).unwrap();
        run(
            &repo,
            GitOp::WorktreeRemove {
                path: new_tree.clone(),
            },
        );
        assert!(!new_tree.exists());
        assert_eq!(
            fx.git(&["rev-parse", "--verify", "topic"]).len(),
            40,
            "branch kept"
        );

        // A folder deleted by hand is pruned.
        std::fs::remove_dir_all(&old_tree).unwrap();
        assert!(repo.worktrees().unwrap()[1].prunable);
        run(&repo, GitOp::WorktreePrune);
        assert_eq!(repo.worktrees().unwrap().len(), 1);
    }

    #[test]
    fn archives_hold_a_commits_files_in_a_folder() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let dir = ferris_testutil::TempDir::new().unwrap();
        let head = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
        let tgz = dir.path().join("proj-1.0.tar.gz");
        run(
            &repo,
            GitOp::Archive {
                commit: head,
                dest: tgz.clone(),
            },
        );
        let listed = std::process::Command::new("tar")
            .arg("-tzf")
            .arg(&tgz)
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout);
        assert!(
            listed.lines().any(|l| l == "proj-1.0/file1.txt"),
            "{listed}"
        );
        let zip = dir.path().join("Proj.ZIP");
        run(
            &repo,
            GitOp::Archive {
                commit: head,
                dest: zip.clone(),
            },
        );
        assert_eq!(&std::fs::read(&zip).unwrap()[..2], b"PK");
        let err = repo
            .run_op(
                &GitOp::Archive {
                    commit: head,
                    dest: dir.path().join("proj.rar"),
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains(".zip, .tar.gz or .tar"), "{err}");
        assert!(!dir.path().join("proj.rar").exists());
    }

    #[test]
    fn patches_are_made_and_applied_each_way() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let dir = ferris_testutil::TempDir::new().unwrap();
        let tip = Oid::from_hex(fx.git(&["rev-parse", "HEAD"]).as_bytes()).unwrap();
        let tree = fx.git(&["rev-parse", "HEAD^{tree}"]);
        // Common user settings that change `git diff`'s output: patches
        // must still apply.
        fx.git(&["config", "diff.noprefix", "true"]);
        fx.git(&["config", "diff.mnemonicPrefix", "true"]);

        // A commit as mail, applied back as a commit by `git am`.
        let mail = dir.path().join("commit.patch");
        run(
            &repo,
            GitOp::CreatePatch {
                source: PatchSource::Commits { tip, count: 1 },
                dest: mail.clone(),
            },
        );
        let text = std::fs::read_to_string(&mail).unwrap();
        assert!(text.starts_with("From ") && text.contains("Subject: [PATCH] Commit 5"));
        fx.git(&["reset", "-q", "--hard", "HEAD~1"]);
        run(
            &repo,
            GitOp::ApplyPatchFile {
                file: mail.clone(),
                to: PatchDestination::Commits,
            },
        );
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "Commit 5");
        assert_eq!(fx.git(&["rev-parse", "HEAD^{tree}"]), tree);

        // Uncommitted changes as a diff, applied to the working copy, then
        // undone with the same patch in reverse.
        std::fs::write(fx.path().join("file1.txt"), "changed\n").unwrap();
        let wip = dir.path().join("wip.patch");
        run(
            &repo,
            GitOp::CreatePatch {
                source: PatchSource::WorkingCopy,
                dest: wip.clone(),
            },
        );
        fx.git(&["checkout", "-q", "--", "file1.txt"]);
        run(
            &repo,
            GitOp::ApplyPatchFile {
                file: wip.clone(),
                to: PatchDestination::WorkingCopy,
            },
        );
        assert_eq!(fx.git(&["status", "--porcelain"]), " M file1.txt");
        fx.git(&["apply", "-R", wip.to_str().unwrap()]);
        assert_eq!(fx.git(&["status", "--porcelain"]), "", "recoverable");
        run(
            &repo,
            GitOp::ApplyPatchFile {
                file: wip.clone(),
                to: PatchDestination::Staged,
            },
        );
        assert_eq!(fx.git(&["status", "--porcelain"]), "M  file1.txt");
        fx.git(&["reset", "-q", "--hard"]);

        // Nothing to save, and relative paths, are refused.
        let empty = repo.run_op(
            &GitOp::CreatePatch {
                source: PatchSource::WorkingCopy,
                dest: dir.path().join("none.patch"),
            },
            &OpContext::default(),
        );
        assert!(empty.is_err());
        assert!(!dir.path().join("none.patch").exists());
        for op in [
            GitOp::CreatePatch {
                source: PatchSource::WorkingCopy,
                dest: "rel.patch".into(),
            },
            GitOp::ApplyPatchFile {
                file: "rel.patch".into(),
                to: PatchDestination::WorkingCopy,
            },
        ] {
            assert!(repo.run_op(&op, &OpContext::default()).is_err(), "{op:?}");
        }

        // A mail that conflicts stops `git am` part way; abort restores HEAD.
        fx.git(&["reset", "-q", "--hard", "HEAD~1"]);
        std::fs::write(fx.path().join("file5.txt"), "other\n").unwrap();
        fx.git(&["add", "file5.txt"]);
        fx.git(&["commit", "-q", "-m", "Other file5"]);
        let before = fx.git(&["rev-parse", "HEAD"]);
        let stopped = repo.run_op(
            &GitOp::ApplyPatchFile {
                file: mail,
                to: PatchDestination::Commits,
            },
            &OpContext::default(),
        );
        assert!(stopped.is_err());
        assert_eq!(repo.state().unwrap(), RepoState::ApplyingMailbox);
        run(
            &repo,
            GitOp::Sequencer {
                sequence: super::Sequence::Mailbox,
                action: super::SequencerAction::Abort,
            },
        );
        assert_eq!(repo.state().unwrap(), RepoState::Clean);
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before);
    }

    #[test]
    fn submodules_initialize_update_sync_and_add() {
        use ferris_core::SubmoduleState::*;
        let fx = ferris_testutil::fixture("submodule");
        // git refuses file:// submodule clones unless told.
        fx.git(&["config", "protocol.file.allow", "always"]);
        let repo = open(&fx);
        let states = || -> Vec<(String, ferris_core::SubmoduleState)> {
            repo.submodules()
                .unwrap()
                .into_iter()
                .map(|s| (s.path.display().to_string(), s.state))
                .collect()
        };
        assert_eq!(states(), [("vendor/lib".into(), UpToDate)]);

        // Init clones a submodule that isn't here.
        fx.git(&["submodule", "deinit", "-q", "-f", "vendor/lib"]);
        assert_eq!(states(), [("vendor/lib".into(), NotInitialized)]);
        run(
            &repo,
            GitOp::SubmoduleUpdate {
                paths: vec![],
                init: true,
            },
        );
        assert_eq!(states(), [("vendor/lib".into(), UpToDate)]);
        assert!(fx.path().join("vendor/lib/lib.txt").exists());

        // Update brings a moved checkout back to the recorded commit; the
        // commit it was on stays in the submodule's reflog.
        let sub = |args: &[&str]| {
            let mut all = vec!["-C", "vendor/lib"];
            all.extend_from_slice(args);
            fx.git(&all)
        };
        let recorded = sub(&["rev-parse", "HEAD"]);
        sub(&["checkout", "-q", "main"]);
        let moved_to = sub(&["rev-parse", "HEAD"]);
        assert_eq!(states(), [("vendor/lib".into(), Moved)]);
        run(
            &repo,
            GitOp::SubmoduleUpdate {
                paths: vec!["vendor/lib".into()],
                init: false,
            },
        );
        assert_eq!(states(), [("vendor/lib".into(), UpToDate)]);
        assert_eq!(sub(&["rev-parse", "HEAD"]), recorded);
        assert_eq!(sub(&["rev-parse", "HEAD@{1}"]), moved_to, "recoverable");

        // Sync copies a changed .gitmodules URL into the config.
        let url = "https://example.com/lib.git";
        fx.git(&[
            "config",
            "-f",
            ".gitmodules",
            "submodule.vendor/lib.url",
            url,
        ]);
        run(
            &repo,
            GitOp::SubmoduleSync {
                paths: vec!["vendor/lib".into()],
            },
        );
        assert_eq!(fx.git(&["config", "submodule.vendor/lib.url"]), url);
        fx.git(&["checkout", "-q", "--", ".gitmodules"]);

        // Add clones a new one, staged with its .gitmodules entry. git
        // refuses a file:// clone for a new submodule however the repo is
        // configured, so this git allows it on its command line.
        let wrapper = fx.path().join(".fixture-home/git-allow-file");
        let mut env = GitEnv::detect().unwrap();
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexec '{}' -c protocol.file.allow=always \"$@\"\n",
                env.git.display()
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        env.git = wrapper;
        let repo = Repository::open(fx.path(), &env).unwrap();
        run(
            &repo,
            GitOp::SubmoduleAdd {
                url: "./.fixture-home/lib.git".into(),
                path: "vendor/lib2".into(),
            },
        );
        assert_eq!(
            states(),
            [
                ("vendor/lib".into(), UpToDate),
                ("vendor/lib2".into(), UpToDate)
            ]
        );
        let staged = fx.git(&["diff", "--cached", "--name-only"]);
        assert_eq!(staged, ".gitmodules\nvendor/lib2");
        // An option-looking URL is a URL, not an option.
        assert!(
            repo.run_op(
                &GitOp::SubmoduleAdd {
                    url: "--help".into(),
                    path: "x".into(),
                },
                &OpContext::default()
            )
            .is_err()
        );
        assert!(!fx.path().join("x").exists());
    }

    #[test]
    fn identity_is_set_and_cleared_per_repository() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let local = |k: &str| fx.git(&["config", "--local", "--default", "", "--get", k]);
        run(
            &repo,
            GitOp::SetIdentity {
                key: IdentityKey::Name,
                value: Some("-Ada Lovelace".into()),
            },
        );
        assert_eq!(
            local("user.name"),
            "-Ada Lovelace",
            "a leading dash is a value"
        );
        let settings = repo.repo_settings().unwrap();
        assert_eq!(settings.name.as_deref(), Some("-Ada Lovelace"));
        run(
            &repo,
            GitOp::SetIdentity {
                key: IdentityKey::Name,
                value: None,
            },
        );
        assert_eq!(local("user.name"), "");
        assert_eq!(repo.repo_settings().unwrap().name, None);
    }

    #[test]
    fn remotes_are_added_repointed_and_removed() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let remotes = || fx.git(&["remote", "-v"]);
        run(
            &repo,
            GitOp::AddRemote {
                name: "upstream".into(),
                url: "git@github.com:org/repo.git".into(),
            },
        );
        assert_eq!(
            remotes(),
            "upstream\tgit@github.com:org/repo.git (fetch)\nupstream\tgit@github.com:org/repo.git (push)"
        );
        // A dotted name too: the settings read splits the key correctly.
        fx.git(&["remote", "add", "my.fork", "https://example.com/r.git"]);
        assert_eq!(
            repo.repo_settings().unwrap().remotes,
            [
                (
                    "upstream".to_owned(),
                    "git@github.com:org/repo.git".to_owned()
                ),
                ("my.fork".to_owned(), "https://example.com/r.git".to_owned()),
            ]
        );
        fx.git(&["remote", "remove", "my.fork"]);
        run(
            &repo,
            GitOp::SetRemoteUrl {
                name: "upstream".into(),
                url: "https://github.com/org/repo.git".into(),
            },
        );
        assert_eq!(
            remotes(),
            "upstream\thttps://github.com/org/repo.git (fetch)\nupstream\thttps://github.com/org/repo.git (push)"
        );
        run(
            &repo,
            GitOp::RemoveRemote {
                name: "upstream".into(),
            },
        );
        assert_eq!(remotes(), "");
        let err = repo
            .run_op(
                &GitOp::AddRemote {
                    name: "x".into(),
                    url: "--upload-pack=touch /tmp/pwned".into(),
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(matches!(err, GitError::Other { .. }), "{err:?}");
        assert_eq!(remotes(), "", "refused before git ran");
    }

    #[test]
    fn fetch_one_or_all_remotes_and_prune() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = with_origin(&fx, "fetch.git");
        let main = current(&fx);
        git_in(&bare, &["branch", "gone"]);
        run(
            &repo,
            GitOp::Fetch {
                remote: Some("origin".into()),
                prune: false,
            },
        );
        let tracking = || fx.git(&["branch", "-r", "--format=%(refname:short)"]);
        assert!(
            tracking().lines().any(|b| b == "origin/gone"),
            "{}",
            tracking()
        );
        git_in(&bare, &["branch", "-D", "gone"]);
        run(
            &repo,
            GitOp::Fetch {
                remote: None,
                prune: false,
            },
        );
        assert!(
            tracking().lines().any(|b| b == "origin/gone"),
            "kept without prune"
        );
        run(
            &repo,
            GitOp::Fetch {
                remote: None,
                prune: true,
            },
        );
        assert!(!tracking().lines().any(|b| b == "origin/gone"), "pruned");
        assert!(tracking().lines().any(|b| b == format!("origin/{main}")));
        let _ = std::fs::remove_dir_all(&bare);
    }

    /// A bare remote with enough to send that a fetch takes a moment.
    fn big_remote(fx: &ferris_testutil::Fixture) -> PathBuf {
        let src = fx.path().with_extension("bigsrc");
        let bare = fx.path().with_extension("big.git");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&bare);
        std::fs::create_dir_all(&src).unwrap();
        git_in(&src, &["init", "-q", "-b", "main"]);
        let mut seed: u64 = 7;
        for i in 0..600 {
            let text: String = (0..4000)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    char::from(b'a' + (seed >> 59) as u8)
                })
                .collect();
            std::fs::write(src.join(format!("f{i}.txt")), text).unwrap();
        }
        git_in(&src, &["add", "."]);
        git_in(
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
        git_in(
            &src,
            &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
        );
        let _ = std::fs::remove_dir_all(&src);
        bare
    }

    #[test]
    fn a_fetch_cancelled_midway_leaves_the_repo_valid() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = big_remote(&fx);
        fx.git(&["remote", "add", "big", bare.to_str().unwrap()]);
        let ctx = OpContext::default();
        let cancel = ctx.cancel.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let ctx = OpContext {
            progress: Some(super::progress_sink(move |p| {
                log.lock().unwrap().push(p);
                if p.phase == ferris_core::Phase::Receiving {
                    cancel.cancel();
                }
            })),
            ..ctx
        };
        let fetch = GitOp::Fetch {
            remote: Some("big".into()),
            prune: false,
        };
        let err = repo.run_op(&fetch, &ctx).unwrap_err();
        assert!(matches!(err, GitError::Cancelled), "{err:?}");
        let seen = seen.lock().unwrap();
        assert!(
            seen.iter()
                .any(|p| p.phase == ferris_core::Phase::Receiving && !p.finished),
            "stopped while receiving: {seen:?}"
        );
        // Valid, with nothing half-written, and a fetch afterwards works.
        fx.git(&["fsck", "--no-progress", "--no-dangling"]);
        assert!(fx.git(&["branch", "-r"]).is_empty(), "no ref was updated");
        run(&repo, fetch);
        assert_eq!(
            fx.git(&["rev-parse", "big/main"]),
            git_in(&bare, &["rev-parse", "main"])
        );
        let _ = std::fs::remove_dir_all(&bare);
    }

    /// `fx` tracks a bare `origin`; a second clone has pushed one commit and
    /// `fx` has made one of its own. `same_file` makes both change f.txt.
    fn diverged(same_file: bool) -> (ferris_testutil::Fixture, Repository, PathBuf) {
        let fx = ferris_testutil::fixture("linear");
        let main = current(&fx);
        std::fs::write(fx.path().join("f.txt"), "base\n").unwrap();
        fx.git(&["add", "f.txt"]);
        fx.git(&["commit", "-q", "-m", "base"]);
        let bare = with_origin(&fx, "pull.git");
        fx.git(&["fetch", "-q", "origin"]);
        fx.git(&[
            "branch",
            "-q",
            "--set-upstream-to",
            &format!("origin/{main}"),
        ]);
        let other = fx.path().with_extension("other");
        let _ = std::fs::remove_dir_all(&other);
        git_in(
            fx.path(),
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        let (theirs, ours) = if same_file {
            ("f.txt", "f.txt")
        } else {
            ("theirs.txt", "ours.txt")
        };
        std::fs::write(other.join(theirs), "theirs\n").unwrap();
        git_in(&other, &["add", "."]);
        git_in(
            &other,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "-m",
                "theirs",
            ],
        );
        git_in(&other, &["push", "-q", "origin", &main]);
        let _ = std::fs::remove_dir_all(&other);
        std::fs::write(fx.path().join(ours), "ours\n").unwrap();
        fx.git(&["add", "."]);
        fx.git(&["commit", "-q", "-m", "ours"]);
        let repo = open(&fx);
        (fx, repo, bare)
    }

    fn parents(fx: &ferris_testutil::Fixture) -> usize {
        fx.git(&["rev-list", "--parents", "-n1", "HEAD"])
            .split(' ')
            .count()
            - 1
    }

    fn pull(mode: PullMode) -> GitOp {
        GitOp::Pull { mode }
    }

    #[test]
    fn pull_merges_or_rebases_as_asked() {
        let (fx, repo, bare) = diverged(false);
        run(&repo, pull(PullMode::Merge));
        assert_eq!(parents(&fx), 2, "a merge commit");
        let _ = std::fs::remove_dir_all(&bare);

        let (fx, repo, bare) = diverged(false);
        run(&repo, pull(PullMode::Rebase));
        assert_eq!(parents(&fx), 1, "rebased, no merge");
        assert_eq!(fx.git(&["log", "-2", "--format=%s"]), "ours\ntheirs");
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn pull_follows_the_repository_setting() {
        for (rebase, want_parents) in [("true", 1), ("false", 2)] {
            let (fx, repo, bare) = diverged(false);
            fx.git(&["config", "pull.rebase", rebase]);
            run(&repo, pull(PullMode::Configured));
            assert_eq!(parents(&fx), want_parents, "pull.rebase={rebase}");
            let _ = std::fs::remove_dir_all(&bare);
        }
    }

    #[test]
    fn fast_forward_only_refuses_to_join_diverged_branches() {
        let (fx, repo, bare) = diverged(false);
        let before = fx.git(&["rev-parse", "HEAD"]);
        let err = repo
            .run_op(&pull(PullMode::FastForwardOnly), &OpContext::default())
            .unwrap_err();
        assert!(matches!(err, GitError::Diverged), "{err:?}");
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), before, "unchanged");
        // Without a local commit it fast-forwards.
        fx.git(&["reset", "-q", "--hard", "HEAD~1"]);
        run(&repo, pull(PullMode::FastForwardOnly));
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "theirs");
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn a_conflicting_pull_reports_the_files() {
        for mode in [PullMode::Merge, PullMode::Rebase] {
            let (fx, repo, bare) = diverged(true);
            let err = repo.run_op(&pull(mode), &OpContext::default()).unwrap_err();
            assert!(
                matches!(&err, GitError::Conflict { paths } if paths == &vec![PathBuf::from("f.txt")]),
                "{mode:?}: {err:?}"
            );
            let marker = match mode {
                PullMode::Merge => "MERGE_HEAD",
                _ => "rebase-merge",
            };
            assert!(
                fx.path().join(".git").join(marker).exists(),
                "{mode:?}: left mid-way to resolve"
            );
            let _ = std::fs::remove_dir_all(&bare);
        }
    }

    fn push(branch: &str, set_upstream: bool, tags: bool, force: bool) -> GitOp {
        GitOp::Push {
            remote: "origin".into(),
            branch: branch.into(),
            set_upstream,
            tags,
            force,
            remote_branch: None,
        }
    }

    /// A branch made from `origin/main` under another name pushes to
    /// main, where its upstream is, not to a new branch of its own name.
    #[test]
    fn push_goes_to_the_upstream_branch_of_another_name() {
        let fx = ferris_testutil::fixture("linear");
        let bare = std::env::temp_dir().join(format!("ferris-push-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&bare);
        fx.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
        fx.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        fx.git(&["fetch", "-q", "origin"]);
        fx.git(&["switch", "-q", "-c", "fix", "--track", "origin/main"]);
        fx.git(&["commit", "-q", "--allow-empty", "-m", "Fix"]);
        let repo = open(&fx);
        let op = GitOp::Push {
            remote: "origin".into(),
            branch: "fix".into(),
            set_upstream: false,
            tags: false,
            force: false,
            remote_branch: Some("main".into()),
        };
        assert_eq!(op.description(), "Push fix to origin/main");
        repo.run_op(&op, &OpContext::default()).unwrap();
        let remote = |r: &str| {
            fx.git_try(&[
                "--git-dir",
                bare.to_str().unwrap(),
                "rev-parse",
                "--verify",
                "-q",
                r,
            ])
        };
        assert_eq!(
            fx.git(&[
                "--git-dir",
                bare.to_str().unwrap(),
                "log",
                "-1",
                "--format=%s",
                "main"
            ]),
            "Fix"
        );
        assert!(!remote("refs/heads/fix"), "no new branch");
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn push_a_new_branch_with_upstream_and_tags() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = with_origin(&fx, "push.git");
        fx.git(&["switch", "-q", "-c", "topic"]);
        std::fs::write(fx.path().join("t.txt"), "t\n").unwrap();
        fx.git(&["add", "t.txt"]);
        fx.git(&["commit", "-q", "-m", "topic"]);
        fx.git(&["tag", "v9"]);
        run(&repo, push("topic", true, true, false));
        assert_eq!(
            git_in(&bare, &["rev-parse", "topic"]),
            fx.git(&["rev-parse", "HEAD"])
        );
        assert_eq!(git_in(&bare, &["tag", "-l", "v9"]), "v9", "tags pushed");
        assert_eq!(
            fx.git(&["rev-parse", "--abbrev-ref", "topic@{upstream}"]),
            "origin/topic"
        );
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn a_remote_branch_is_deleted_there_and_here_and_can_be_pushed_back() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = with_origin(&fx, "delete-branch.git");
        let main = current(&fx);
        fx.git(&["branch", "feat", "HEAD~1"]);
        fx.git(&["push", "-q", "origin", "feat"]);
        // A tag of the same name must survive the branch's delete.
        fx.git(&["tag", "feat", "HEAD"]);
        fx.git(&["push", "-q", "origin", "refs/tags/feat"]);
        fx.git(&["fetch", "-q", "origin"]);
        let tip = fx.git(&["rev-parse", "origin/feat"]);
        let delete = |name: &str| GitOp::DeleteRemoteBranch {
            remote: "origin".into(),
            name: name.into(),
        };
        assert!(delete("feat").is_network());
        assert_eq!(
            delete("feat").description(),
            "Delete branch feat from origin"
        );

        run(&repo, delete("feat"));
        let heads = git_in(&bare, &["for-each-ref", "--format=%(refname)"]);
        assert!(!heads.contains("refs/heads/feat"), "{heads}");
        assert!(heads.contains("refs/tags/feat"), "tag kept: {heads}");
        assert!(
            !fx.git_try(&["rev-parse", "--verify", "-q", "refs/remotes/origin/feat"]),
            "remote-tracking branch gone"
        );
        assert_eq!(fx.git(&["rev-parse", "refs/heads/feat"]), tip, "local kept");

        // Recovery: the commits are still here, so pushing puts it back.
        fx.git(&["push", "-q", "origin", &format!("{tip}:refs/heads/feat")]);
        assert_eq!(git_in(&bare, &["rev-parse", "refs/heads/feat"]), tip);

        // The remote's default branch is refused, by name.
        let err = repo
            .run_op(&delete(&main), &OpContext::default())
            .unwrap_err();
        assert!(
            matches!(&err, GitError::DefaultBranchOnRemote { branch } if *branch == main),
            "{err:?}"
        );
        assert!(
            git_in(&bare, &["rev-parse", &main]).len() >= 40,
            "untouched"
        );
        assert!(
            repo.run_op(&delete("--all"), &OpContext::default())
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn a_tag_already_on_the_remote_is_named_in_the_error() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let bare = with_origin(&fx, "tag-exists.git");
        fx.git(&["tag", "v1", "HEAD~1"]);
        run(
            &repo,
            GitOp::PushTag {
                remote: "origin".into(),
                name: "v1".into(),
            },
        );
        let pushed = git_in(&bare, &["rev-parse", "v1"]);
        // Moved here, the remote keeps its own and says why.
        fx.git(&["tag", "-f", "v1", "HEAD"]);
        let err = repo
            .run_op(
                &GitOp::PushTag {
                    remote: "origin".into(),
                    name: "v1".into(),
                },
                &OpContext::default(),
            )
            .unwrap_err();
        assert!(
            matches!(&err, GitError::TagOnRemote { tag } if tag == "v1"),
            "{err:?}"
        );
        assert_eq!(git_in(&bare, &["rev-parse", "v1"]), pushed, "untouched");
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn a_rejected_push_says_pull_first_and_force_needs_a_current_lease() {
        let (fx, repo, bare) = diverged(false);
        let main = current(&fx);
        let remote_tip = git_in(&bare, &["rev-parse", &main]);
        let err = repo
            .run_op(&push(&main, false, false, false), &OpContext::default())
            .unwrap_err();
        assert!(matches!(err, GitError::NonFastForward), "{err:?}");
        assert!(err.to_string().contains("Pull first"), "{err}");
        // The remote moved after our last fetch: even force refuses.
        let err = repo
            .run_op(&push(&main, false, false, true), &OpContext::default())
            .unwrap_err();
        assert!(matches!(err, GitError::LeaseRefused), "{err:?}");
        assert!(err.to_string().contains("Fetch"), "{err}");
        assert_eq!(
            git_in(&bare, &["rev-parse", &main]),
            remote_tip,
            "untouched"
        );
        // Fetched and taken in once, then deliberately dropped: the lease
        // is current, so force overwrites the remote's commit.
        fx.git(&["fetch", "-q", "origin"]);
        fx.git(&["rebase", "-q", &format!("origin/{main}")]);
        fx.git(&["reset", "-q", "--hard", "HEAD~2"]);
        std::fs::write(fx.path().join("ours.txt"), "rewritten\n").unwrap();
        fx.git(&["add", "ours.txt"]);
        fx.git(&["commit", "-q", "-m", "rewritten"]);
        let theirs = fx.git(&["rev-parse", &format!("origin/{main}")]);
        run(&repo, push(&main, false, false, true));
        assert_eq!(
            git_in(&bare, &["rev-parse", &main]),
            fx.git(&["rev-parse", "HEAD"])
        );
        let kept = std::process::Command::new("git")
            .args(["merge-base", "--is-ancestor", &theirs, &main])
            .current_dir(&bare)
            .status()
            .unwrap();
        assert!(!kept.success(), "a real rewrite, not a fast-forward");
        // Recovery: the overwritten commit was fetched before the lease was
        // taken, so it is still here and can be pushed back.
        assert!(fx.git_try(&["cat-file", "-e", &theirs]));
        fx.git(&[
            "push",
            "-q",
            "--force-with-lease",
            "origin",
            &format!("{theirs}:refs/heads/{main}"),
        ]);
        assert_eq!(git_in(&bare, &["rev-parse", &main]), theirs);
        let _ = std::fs::remove_dir_all(&bare);
    }

    fn stash_ref(index: usize) -> StashRef {
        StashRef {
            index,
            commit: ferris_core::Oid::null(gix::hash::Kind::Sha1),
        }
    }

    fn stash_at(fx: &ferris_testutil::Fixture, index: usize) -> StashRef {
        let hex = fx.git(&["rev-parse", &format!("stash@{{{index}}}")]);
        StashRef {
            index,
            commit: ferris_core::Oid::from_hex(hex.as_bytes()).unwrap(),
        }
    }

    fn stash_count(fx: &ferris_testutil::Fixture) -> usize {
        fx.git(&["stash", "list"]).lines().count()
    }

    #[test]
    fn stash_push_apply_pop_drop_and_branch() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        let main = current(&fx);
        let f = fx.path().join("f.txt");
        std::fs::write(&f, "staged\n").unwrap();
        fx.git(&["add", "f.txt"]);
        std::fs::write(fx.path().join("new.txt"), "untracked\n").unwrap();
        run(
            &repo,
            GitOp::StashPush {
                message: "first".into(),
                include_untracked: true,
                keep_index: true,
            },
        );
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "staged\n",
            "index kept"
        );
        assert!(!fx.path().join("new.txt").exists(), "untracked stashed");
        assert!(fx.git(&["stash", "list"]).contains("first"));
        fx.git(&["reset", "-q", "--hard"]);

        // Apply with --index: staged comes back staged; the stash stays.
        run(
            &repo,
            GitOp::StashApply {
                stash: stash_at(&fx, 0),
                index: true,
            },
        );
        assert_eq!(fx.git(&["diff", "--cached", "--name-only"]), "f.txt");
        assert!(fx.path().join("new.txt").exists());
        assert_eq!(stash_count(&fx), 1);
        fx.git(&["reset", "-q", "--hard"]);
        fx.git(&["clean", "-qfd"]);

        // Pop: applied and gone.
        run(
            &repo,
            GitOp::StashPop {
                stash: stash_at(&fx, 0),
            },
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "staged\n");
        assert_eq!(stash_count(&fx), 0);

        // Branch from a stash: on the stash's base, applied, dropped.
        let base = fx.git(&["rev-parse", "HEAD"]);
        run(
            &repo,
            GitOp::StashPush {
                message: "second".into(),
                include_untracked: true,
                keep_index: false,
            },
        );
        std::fs::write(fx.path().join("later.txt"), "later\n").unwrap();
        fx.git(&["add", "later.txt"]);
        fx.git(&["commit", "-q", "-m", "later"]);
        run(
            &repo,
            GitOp::StashBranch {
                name: "rescued".into(),
                stash: stash_at(&fx, 0),
            },
        );
        assert_eq!(current(&fx), "rescued");
        assert_eq!(fx.git(&["rev-parse", "HEAD"]), base);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "staged\n");
        assert_eq!(stash_count(&fx), 0);

        // Drop.
        fx.git(&["switch", "-q", &main]);
        run(
            &repo,
            GitOp::StashPush {
                message: "third".into(),
                include_untracked: true,
                keep_index: false,
            },
        );
        run(
            &repo,
            GitOp::StashDrop {
                stash: stash_at(&fx, 0),
            },
        );
        assert_eq!(stash_count(&fx), 0);
    }

    #[test]
    fn a_conflicting_pop_keeps_the_stash_and_reports_the_file() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        std::fs::write(fx.path().join("f.txt"), "stashed\n").unwrap();
        fx.git(&["add", "f.txt"]);
        fx.git(&["commit", "-q", "-m", "base"]);
        std::fs::write(fx.path().join("f.txt"), "mine\n").unwrap();
        fx.git(&["stash", "-q"]);
        std::fs::write(fx.path().join("f.txt"), "theirs\n").unwrap();
        fx.git(&["commit", "-q", "-am", "theirs"]);
        let stash = stash_at(&fx, 0);
        for op in [
            GitOp::StashApply {
                stash,
                index: false,
            },
            GitOp::StashPop { stash },
        ] {
            let err = repo.run_op(&op, &OpContext::default()).unwrap_err();
            assert!(
                matches!(&err, GitError::Conflict { paths } if paths == &vec![PathBuf::from("f.txt")]),
                "{op:?}: {err:?}"
            );
            assert_eq!(stash_count(&fx), 1, "{op:?}: the stash is kept");
            fx.git(&["reset", "-q", "--hard"]);
        }
    }

    #[test]
    fn a_stale_stash_reference_is_refused() {
        let fx = ferris_testutil::fixture("linear");
        let repo = open(&fx);
        std::fs::write(fx.path().join("f.txt"), "base\n").unwrap();
        fx.git(&["add", "f.txt"]);
        fx.git(&["commit", "-q", "-m", "base"]);
        for text in ["one\n", "two\n"] {
            std::fs::write(fx.path().join("f.txt"), text).unwrap();
            fx.git(&["stash", "-q"]);
        }
        // Read while "two" was stash@{0}; then "two" is popped elsewhere and
        // "one" moves up to stash@{0}.
        let two = stash_at(&fx, 0);
        fx.git(&["stash", "drop", "-q"]);
        let err = repo
            .run_op(&GitOp::StashDrop { stash: two }, &OpContext::default())
            .unwrap_err();
        assert!(matches!(err, GitError::NotFound { .. }), "{err:?}");
        assert_eq!(stash_count(&fx), 1, "\"one\" survives");
    }
}
