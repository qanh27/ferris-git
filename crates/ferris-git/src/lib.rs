//! Git access for ferris-git.
//!
//! [`Repository`] is the only public entry point. Reads use gix; writes and
//! network operations use the git CLI through one runner. Whether an operation
//! uses gix or the CLI is an internal detail.

pub mod askpass;
mod cli;
pub mod credential;
mod env;
mod errors;
mod progress;
mod read;
mod repository;
mod write;

#[cfg(test)]
mod special_repos_tests;

pub use cli::{CancelToken, CommandLog, LOG_CAPACITY, LogEntry as CommandLogEntry};
pub use env::GitEnv;
pub use progress::parse as parse_progress;
pub use read::log::{LogOptions, LogScope};
pub use read::search::SEARCH_LIMIT;
pub use repository::Repository;
pub use write::clone::{CloneOptions, clone_repo};
pub use write::discard::Discard;
pub use write::op::{
    BEFORE_REBASE_REF, CommitOptions, ConflictSide, GitOp, MergeMode, OpContext, OpOutcome,
    PatchDestination, PatchSource, ProgressSink, PullMode, RebaseAction, RebaseStep, ResetMode,
    Sequence, SequencerAction, StashRef, ToolChange, progress_sink,
};
pub use write::reset::ResetRecord;
