//! History walk benchmark (ids and parents only, as the app walks).
//!
//! cargo run --release -p ferris-git --example walk_bench -- <repo> [page]
//!
//! Prints time to the first page (default 5000 commits), total walk time and
//! commit count, plus the graph layout cost, as one line of key=value pairs.

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::time::Instant;

use ferris_git::{GitEnv, LogOptions, Repository};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: walk_bench <repo> [page]");
        std::process::exit(2);
    };
    let page: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(5000);

    let start = Instant::now();
    let repo = match GitEnv::detect().and_then(|env| Repository::open_any(&path, &env)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let opened = start.elapsed();

    let mut count = 0usize;
    let mut first_page = None;
    let mut first_row = None;
    let mut layout = ferris_graph::GraphLayout::new();
    let mut layout_time = std::time::Duration::ZERO;
    let mut max_width = 0u16;
    let no_layout = std::env::var_os("BENCH_NO_LAYOUT").is_some();
    let result = repo.walk_graph(&LogOptions::default(), |id, parents| {
        count += 1;
        if count == 1 {
            first_row = Some(start.elapsed());
        }
        let t = Instant::now();
        if !no_layout {
            max_width = max_width.max(layout.push_width(id, parents));
        }
        layout_time += t.elapsed();
        if count == page {
            first_page = Some(start.elapsed());
        }
        ControlFlow::Continue(())
    });
    if let Err(e) = result {
        eprintln!("walk failed: {e}");
        std::process::exit(1);
    }
    let total = start.elapsed();
    println!(
        "repo={} commits={count} open_ms={} first_row_ms={} first_{page}_ms={} total_ms={} layout_ms={} layout_ns_per_row={} max_lanes={max_width}",
        path.display(),
        opened.as_millis(),
        first_row.map_or(0, |d| d.as_millis()),
        first_page.map_or("n/a".into(), |d| d.as_millis().to_string()),
        total.as_millis(),
        layout_time.as_millis(),
        if count > 0 {
            layout_time.as_nanos() / count as u128
        } else {
            0
        },
    );
}
