//! Cloning, off the UI thread: progress as it goes, and cancel.

use std::path::PathBuf;
use std::thread;

use crossbeam_channel::{Receiver, unbounded};
use ferris_core::{GitError, Progress};
use ferris_git::{CancelToken, CloneOptions, GitEnv, OpContext, clone_repo, progress_sink};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloneEvent {
    Progress(Progress),
    /// Finished; the new working tree.
    Done(PathBuf),
    Failed(String),
    /// Stopped by `CloneJob::cancel`; the half-made folder is gone.
    Cancelled,
}

/// A running clone. Dropping it does not stop the clone; `cancel` does.
pub struct CloneJob {
    cancel: CancelToken,
}

impl CloneJob {
    pub fn start(env: GitEnv, opts: CloneOptions) -> (Self, Receiver<CloneEvent>) {
        let (tx, rx) = unbounded();
        let cancel = CancelToken::new();
        let ctx = OpContext {
            progress: Some({
                let tx = tx.clone();
                progress_sink(move |p| {
                    let _ = tx.send(CloneEvent::Progress(p));
                })
            }),
            cancel: cancel.clone(),
        };
        let spawned = thread::Builder::new().name("clone".into()).spawn({
            let tx = tx.clone();
            move || {
                // A panic must still end the dialog's wait with a failure.
                let run = std::panic::AssertUnwindSafe(|| clone_repo(&env, &opts, &ctx));
                let event = match std::panic::catch_unwind(run) {
                    Ok(Ok(_)) => CloneEvent::Done(opts.into),
                    Ok(Err(GitError::Cancelled)) => CloneEvent::Cancelled,
                    Ok(Err(err)) => CloneEvent::Failed(err.to_string()),
                    Err(_) => CloneEvent::Failed("the clone stopped on an internal error".into()),
                };
                let _ = tx.send(event);
            }
        });
        if let Err(err) = spawned {
            let _ = tx.send(CloneEvent::Failed(format!(
                "could not start the clone: {err}"
            )));
        }
        (Self { cancel }, rx)
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

/// The folder name a clone of `url` gets: its last path part without
/// `.git`, as git picks it.
pub fn name_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let last = trimmed.rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ferris_git::{CloneOptions, GitEnv};

    use super::{CloneEvent, CloneJob, name_from_url};

    #[test]
    fn names_come_from_the_url() {
        for (url, name) in [
            ("https://github.com/rust-lang/rust.git", "rust"),
            ("https://github.com/rust-lang/rust", "rust"),
            ("git@github.com:me/dotfiles.git", "dotfiles"),
            ("git@host:project.git", "project"),
            ("file:///tmp/remote.git/", "remote"),
        ] {
            assert_eq!(name_from_url(url).as_deref(), Some(name), "{url}");
        }
        assert_eq!(name_from_url(""), None);
    }

    #[test]
    fn a_clone_reports_progress_then_done() {
        let fx = ferris_testutil::fixture("linear");
        let into = fx.path().with_extension("cloned");
        let _ = std::fs::remove_dir_all(&into);
        let (_job, rx) = CloneJob::start(
            GitEnv::detect().unwrap(),
            CloneOptions {
                url: format!("file://{}", fx.path().display()),
                into: into.clone(),
                branch: None,
                depth: None,
            },
        );
        let mut progress = 0;
        loop {
            match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                CloneEvent::Progress(_) => progress += 1,
                CloneEvent::Done(path) => {
                    assert_eq!(path, into);
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(progress > 0);
        assert!(into.join(".git").exists());
        let _ = std::fs::remove_dir_all(&into);
    }
}
