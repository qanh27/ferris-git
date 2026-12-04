//! Graph layout over real fixture histories, walked the same way the app does.
// Helpers outside #[test] fns aren't covered by clippy's allow-unwrap-in-tests.
#![allow(clippy::unwrap_used)]

use std::ops::ControlFlow;

use ferris_git::{GitEnv, LogOptions, Repository};
use ferris_graph::{EdgeKind, GraphLayout, RowLayout};

fn rows(fixture: &str) -> Vec<(String, RowLayout)> {
    let fx = ferris_testutil::fixture(fixture);
    let repo = Repository::open(fx.path(), &GitEnv::detect().unwrap()).unwrap();
    let mut layout = GraphLayout::new();
    let mut out = Vec::new();
    repo.walk_log(&LogOptions::default(), |c| {
        out.push((c.summary.clone(), layout.push(c.id, &c.parents)));
        ControlFlow::Continue(())
    })
    .unwrap();
    out
}

fn lanes(rows: &[(String, RowLayout)]) -> Vec<(&str, u16)> {
    rows.iter()
        .map(|(s, r)| (s.as_str(), r.node_lane))
        .collect()
}

#[test]
fn linear_is_one_line() {
    let rows = rows("linear");
    assert!(rows.iter().all(|(_, r)| r.node_lane == 0 && r.width == 1));
    assert!(
        rows.iter()
            .all(|(_, r)| r.node_color == rows[0].1.node_color)
    );
}

#[test]
fn branches_fixture_lanes() {
    let rows = rows("branches");
    assert_eq!(
        lanes(&rows),
        vec![
            ("Add askpass helper", 0),
            ("Invert rule when unstaging", 1),
            ("Build patch from selection", 1),
            ("Merge branch 'feature/graph-lanes'", 0),
            ("Tweak a", 0),
            ("Lane colours", 1),
            ("Lane assignment", 1),
            ("Add a", 0),
            ("Initial commit", 0),
        ]
    );
    assert!(rows.iter().all(|(_, r)| r.width <= 2));
}

#[test]
fn octopus_fans_out_and_back() {
    let rows = rows("octopus");
    assert_eq!(rows[0].0, "Octopus merge");
    let outs = rows[0]
        .1
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Out)
        .count();
    assert_eq!(outs, 3);
    assert_eq!(rows.iter().map(|(_, r)| r.width).max(), Some(3));
    assert_eq!(
        rows.last().map(|(_, r)| r.node_lane),
        Some(0),
        "base is back on column 0"
    );
}

#[test]
fn orphan_criss_cross_and_detached_lay_out() {
    for name in ["orphan", "criss-cross", "detached"] {
        let rows = rows(name);
        assert!(!rows.is_empty(), "{name}");
        assert!(
            rows.iter().all(|(_, r)| r.node_lane < r.width),
            "{name}: node outside the drawn width"
        );
    }
}
