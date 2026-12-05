//! Mutating operations. Each is a [`GitOp`] value: the same data is run, shown
//! in the command log, and used for confirm-dialog text.

pub mod clone;
pub mod discard;
pub mod flow;
pub mod lfs;
pub mod op;
pub mod reset;
