//! Status time on a real repository, clean and with edits, as the File Status
//! screen reads it (gix with the CLI fallback rules of `Repository::status`).
//!
//! cargo run --release -p ferris-git --example status_bench -- <repo>
use std::time::Instant;

use ferris_git::{GitEnv, Repository};

fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    let env = GitEnv::detect().unwrap_or_else(|e| panic!("{e}"));
    let repo =
        Repository::open(std::path::Path::new(&path), &env).unwrap_or_else(|e| panic!("{e}"));
    let mut times = Vec::new();
    let mut entries = 0;
    for _ in 0..5 {
        let t = Instant::now();
        entries = repo.status().unwrap_or_else(|e| panic!("{e}")).len();
        times.push(t.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "entries={entries} median_ms={:.1} min_ms={:.1} max_ms={:.1}",
        times[2], times[0], times[4]
    );
}
