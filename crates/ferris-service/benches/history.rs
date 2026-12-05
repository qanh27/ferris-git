//! History benchmarks on a large real repository (git/git is the reference).
//!
//! FERRIS_BENCH_REPO=/path/to/git cargo bench -p ferris-service --bench history
//!
//! Without FERRIS_BENCH_REPO the benches are skipped. `scripts/bench-compare.py`
//! turns criterion's estimates into a pass/fail against a baseline.
//! `benches/baseline.json` was recorded on git/git v2.47.0 cloned the way the
//! Bench workflow does it; numbers from a different clone or machine are not
//! comparable with it.

use std::ops::ControlFlow;
use std::path::PathBuf;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use ferris_core::Oid;
use ferris_git::{GitEnv, LogOptions, Repository};
use ferris_graph::GraphLayout;

/// Commits read in the walk bench: about what the first screens need.
const WALK_COMMITS: usize = 5_000;
/// Rows laid out in the layout bench.
const LAYOUT_ROWS: usize = 10_000;

fn repo() -> Option<Repository> {
    let path = PathBuf::from(std::env::var_os("FERRIS_BENCH_REPO")?);
    match GitEnv::detect().and_then(|env| Repository::open_any(&path, &env)) {
        Ok(repo) => Some(repo),
        Err(err) => panic!("FERRIS_BENCH_REPO={}: {err}", path.display()),
    }
}

/// Read the first `n` commits in display order; returns how many were read.
fn walk(repo: &Repository, n: usize) -> Vec<(Oid, Vec<Oid>)> {
    let mut out = Vec::with_capacity(n);
    let result = repo.walk_graph(&LogOptions::default(), |id, parents| {
        out.push((id, parents.to_vec()));
        if out.len() >= n {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    if let Err(err) = result {
        panic!("walk failed: {err}");
    }
    out
}

fn history(c: &mut Criterion) {
    let Some(repo) = repo() else {
        eprintln!("FERRIS_BENCH_REPO is not set; skipping the history benches");
        return;
    };
    let commits = walk(&repo, LAYOUT_ROWS);
    assert_eq!(
        commits.len(),
        LAYOUT_ROWS,
        "the bench repo needs at least {LAYOUT_ROWS} commits"
    );

    let mut group = c.benchmark_group("history");
    group.sample_size(20);
    // A 5k walk takes ~35 ms; 20 samples need about 7 s.
    group.measurement_time(std::time::Duration::from_secs(10));
    group.bench_function("walk_first_5k", |b| {
        b.iter(|| walk(&repo, WALK_COMMITS).len())
    });
    group.bench_function("layout_10k_rows", |b| {
        b.iter_batched(
            GraphLayout::new,
            |mut layout| {
                let mut width = 0;
                for (id, parents) in &commits {
                    width = width.max(layout.push(*id, parents).width);
                }
                width
            },
            BatchSize::SmallInput,
        )
    });
    group.finish();
}

criterion_group!(benches, history);
criterion_main!(benches);
