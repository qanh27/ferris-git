//! Core domain types for ferris-git.
//!
//! Plain data shared by every crate. No I/O, no git access, no UI.

mod diff;
mod error;
mod redact;
mod tools;
mod types;

pub use diff::*;
pub use error::{AuthProblem, GitError, Result};
pub use redact::redact;
pub use tools::{ExternalTool, ToolCommand};
pub use types::*;

/// Object id. Re-exported from gix so SHA-1 and SHA-256 repos both work.
pub use gix_hash::ObjectId as Oid;
