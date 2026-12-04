//! History loading through the service: time to the first page event, time to
//! the complete history, and memory held by the list model.
//!
//! cargo run --release -p ferris-service --example history_bench -- <repo>

use std::path::PathBuf;
use std::time::Instant;

use ferris_git::{GitEnv, LogOptions, Repository};
use ferris_service::{Event, RepoService};

fn main() {
    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: history_bench <repo>");
        std::process::exit(2);
    };
    let repo = match GitEnv::detect().and_then(|env| Repository::open_any(&path, &env)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let start = Instant::now();
    let (svc, rx) = RepoService::with_repository(repo);
    svc.reload_history(LogOptions::default());
    let mut first = None;
    let snapshot = loop {
        match rx.recv() {
            Ok(Event::HistoryChanged(s)) => {
                first.get_or_insert((start.elapsed(), s.len()));
                if s.complete {
                    break s;
                }
            }
            Ok(Event::JobFailed { error, .. }) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
            Ok(_) => {}
            Err(_) => std::process::exit(1),
        }
    };
    let total = start.elapsed();
    let (first_at, first_len) = first.unwrap_or_default();
    // Layout of one screen near the end, from the nearest checkpoint.
    let t = Instant::now();
    let n = snapshot.len();
    let screen = snapshot.layout(n.saturating_sub(40)..n);
    let screen_us = t.elapsed().as_micros();
    println!(
        "repo={} commits={n} first_event_ms={} first_event_rows={first_len} complete_ms={} model_bytes_per_commit={} max_lanes={} screen_layout_us={screen_us} rows={}",
        path.display(),
        first_at.as_millis(),
        total.as_millis(),
        snapshot.heap_bytes() / n.max(1),
        snapshot.max_width(),
        screen.len(),
    );
}
