//! Partial clones (`--filter=blob:none`, …) leave objects on a promisor
//! remote until something needs them. git fetches them on demand; gix
//! can't, so before a read we ask git for the ones that are missing, in one
//! batch, the way git does for its own lazy fetches.

use ferris_core::{DiffSpec, Oid, Result};
use gix::object::tree::diff::ChangeDetached as Change;

use super::diff::tree_changes;
use crate::repository::Repository;
use crate::write::op::{GitOp, OpContext};

/// The remote a partial clone fetches missing objects from; `None` for a
/// full clone.
pub(crate) fn promisor_remote(repo: &gix::Repository) -> Option<String> {
    let config = repo.config_snapshot();
    if let Some(name) = config.string("extensions.partialClone") {
        return Some(name.to_string());
    }
    repo.remote_names()
        .into_iter()
        .map(|name| name.to_string())
        .find(|name| config.boolean(format!("remote.{name}.promisor").as_str()) == Some(true))
}

impl Repository {
    /// Fetch whichever of `ids` aren't here, when this is a partial clone.
    /// A full clone does nothing: a missing object there is a real error,
    /// left for the read to report.
    pub(crate) fn fetch_missing(
        &self,
        repo: &gix::Repository,
        ids: impl IntoIterator<Item = Oid>,
    ) -> Result<()> {
        let Some(remote) = promisor_remote(repo) else {
            return Ok(());
        };
        let mut missing: Vec<Oid> = ids.into_iter().filter(|id| !repo.has_object(id)).collect();
        missing.sort();
        missing.dedup();
        if missing.is_empty() {
            return Ok(());
        }
        self.run_op(
            &GitOp::FetchObjects {
                remote,
                ids: missing,
            },
            &OpContext::default(),
        )?;
        Ok(())
    }

    /// `tree_changes`, fetching first what rename detection reads in a
    /// partial clone: the contents of added and deleted files.
    pub(crate) fn changes(&self, repo: &gix::Repository, spec: &DiffSpec) -> Result<Vec<Change>> {
        if promisor_remote(repo).is_some() {
            let plain = tree_changes(repo, spec, false)?;
            self.fetch_missing(
                repo,
                plain.iter().filter_map(|c| match c {
                    Change::Addition { id, .. } | Change::Deletion { id, .. } => Some(*id),
                    _ => None,
                }),
            )?;
        }
        tree_changes(repo, spec, true)
    }
}
