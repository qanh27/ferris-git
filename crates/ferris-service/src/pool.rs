//! A small fixed thread pool. Panics inside a job are caught and reported as a
//! failed job instead of taking the app down.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};

type Job = Box<dyn FnOnce() + Send + 'static>;

pub(crate) struct Pool {
    tx: Sender<Job>,
}

impl Pool {
    pub fn new(threads: usize, name: &str) -> Self {
        let (tx, rx): (Sender<Job>, Receiver<Job>) = unbounded();
        for i in 0..threads.max(1) {
            let rx = rx.clone();
            let spawned = thread::Builder::new()
                .name(format!("{name}-{i}"))
                .spawn(move || {
                    // Ends when the pool (the only sender) is dropped.
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                });
            if let Err(err) = spawned {
                tracing::error!("could not start worker thread: {err}");
            }
        }
        Self { tx }
    }

    /// Run `job`; if it panics, call `on_panic` with the panic message.
    pub fn spawn(
        &self,
        job: impl FnOnce() + Send + 'static,
        on_panic: impl FnOnce(String) + Send + 'static,
    ) {
        let wrapped: Job = Box::new(move || {
            if let Err(panic) = catch_unwind(AssertUnwindSafe(job)) {
                on_panic(panic_message(panic.as_ref()));
            }
        });
        if self.tx.send(wrapped).is_err() {
            tracing::error!("worker pool is shut down; job dropped");
        }
    }
}

/// What a panic said, for the job failure it becomes.
pub(crate) fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}
