use std::collections::{BTreeSet, HashMap};

use proptest::prelude::*;

use super::*;

fn oid(n: u32) -> Oid {
    let mut bytes = [0u8; 20];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    Oid::from_bytes_or_panic(&bytes)
}

fn layout(commits: &[(u32, Vec<u32>)]) -> Vec<RowLayout> {
    let mut g = GraphLayout::new();
    commits
        .iter()
        .map(|(id, ps)| {
            let ps: Vec<Oid> = ps.iter().map(|&p| oid(p)).collect();
            g.push(oid(*id), &ps)
        })
        .collect()
}

/// Columns alive at the bottom of a row / top of a row.
fn bottom(row: &RowLayout) -> BTreeSet<u16> {
    row.edges
        .iter()
        .filter(|e| e.kind != EdgeKind::In)
        .map(|e| e.to)
        .collect()
}
fn top(row: &RowLayout) -> BTreeSet<u16> {
    row.edges
        .iter()
        .filter(|e| e.kind != EdgeKind::Out)
        .map(|e| e.from)
        .collect()
}

/// Structural invariants every layout must satisfy.
fn check_invariants(commits: &[(u32, Vec<u32>)], rows: &[RowLayout]) {
    let row_of: HashMap<u32, usize> = commits
        .iter()
        .enumerate()
        .map(|(i, (c, _))| (*c, i))
        .collect();
    for (r, row) in rows.iter().enumerate() {
        // Every top column has exactly one edge starting from it.
        let tops: Vec<u16> = row
            .edges
            .iter()
            .filter(|e| e.kind != EdgeKind::Out)
            .map(|e| e.from)
            .collect();
        assert_eq!(
            tops.len(),
            top(row).len(),
            "row {r}: two edges leave one top column"
        );
        // Lines may join (a merge parent another lane already waits for), but a
        // passing lane is never also a target of the node's first parent.
        assert!(
            row.edges
                .iter()
                .filter(|e| e.kind == EdgeKind::Out && e.to == row.node_lane)
                .count()
                <= 1,
            "row {r}: node column targeted twice"
        );
        // A passing lane never crosses the node.
        assert!(
            row.edges
                .iter()
                .all(|e| e.kind != EdgeKind::Pass || e.from != row.node_lane),
            "row {r}: a lane passes through the node"
        );
        // Rows connect: bottom of r == top of r+1.
        if let Some(next) = rows.get(r + 1) {
            assert_eq!(bottom(row), top(next), "rows {r}/{} don't connect", r + 1);
        }
        // Each parent that appears later is reached: the out-edge column leads,
        // through pass edges only, into that parent's node.
        let (_, parents) = &commits[r];
        let outs: Vec<u16> = row
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Out)
            .map(|e| e.to)
            .collect();
        assert_eq!(
            outs.len(),
            parents.len(),
            "row {r}: one out edge per parent"
        );
        for (col, p) in outs.iter().zip(parents) {
            let Some(&pr) = row_of.get(p) else { continue };
            let mut c = *col;
            for (k, mid) in rows.iter().enumerate().take(pr).skip(r + 1) {
                let pass = mid
                    .edges
                    .iter()
                    .any(|e| e.kind == EdgeKind::Pass && e.from == c);
                assert!(pass, "row {r} parent {p}: column {c} broken at row {k}");
                c = mid
                    .edges
                    .iter()
                    .find(|e| e.kind == EdgeKind::Pass && e.from == c)
                    .map_or(c, |e| e.to);
            }
            let target = &rows[pr];
            let reaches = target.node_lane == c
                || target
                    .edges
                    .iter()
                    .any(|e| e.kind == EdgeKind::In && e.from == c);
            assert!(
                reaches,
                "row {r} parent {p}: column {c} doesn't reach row {pr}"
            );
        }
    }
}

#[test]
fn linear_history_is_one_column() {
    let commits = vec![(3, vec![2]), (2, vec![1]), (1, vec![])];
    let rows = layout(&commits);
    assert!(rows.iter().all(|r| r.node_lane == 0 && r.width == 1));
    assert!(rows.iter().all(|r| r.node_color == rows[0].node_color));
    check_invariants(&commits, &rows);
}

#[test]
fn merge_opens_second_lane_and_closes_it() {
    // 4 = merge(3, 2); 3 -> 1; 2 -> 1
    let commits = vec![(4, vec![3, 2]), (3, vec![1]), (2, vec![1]), (1, vec![])];
    let rows = layout(&commits);
    assert_eq!(rows[0].node_lane, 0);
    assert_eq!(rows[2].node_lane, 1, "side branch sits in column 1");
    assert_eq!(rows[3].node_lane, 0, "the fork point is back on column 0");
    assert_ne!(
        rows[2].node_color, rows[0].node_color,
        "side branch has its own colour"
    );
    // Like `git log --graph`'s `|/`: once 2 is drawn, its line joins column 0,
    // which already waits for 1, instead of running down beside it.
    assert!(
        rows[2]
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Out && e.from == 1 && e.to == 0),
        "side branch bends into column 0"
    );
    assert_eq!(rows[3].width, 1, "one lane reaches the fork point");
    check_invariants(&commits, &rows);
}

#[test]
fn two_tips_get_two_lines() {
    let commits = vec![(3, vec![1]), (2, vec![1]), (1, vec![])];
    let rows = layout(&commits);
    assert_eq!(rows[1].node_lane, 1);
    check_invariants(&commits, &rows);
}

#[test]
fn octopus_merge() {
    let commits = vec![
        (5, vec![4, 3, 2]),
        (4, vec![1]),
        (3, vec![1]),
        (2, vec![1]),
        (1, vec![]),
    ];
    let rows = layout(&commits);
    assert_eq!(
        rows[0]
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Out)
            .count(),
        3
    );
    check_invariants(&commits, &rows);
}

#[test]
fn paging_matches_one_shot() {
    let commits = vec![
        (6, vec![5, 4]),
        (5, vec![3]),
        (4, vec![3]),
        (3, vec![2, 1]),
        (2, vec![0]),
        (1, vec![0]),
        (0, vec![]),
    ];
    let all = layout(&commits);
    let mut g = GraphLayout::new();
    let mut paged = Vec::new();
    for chunk in commits.chunks(2) {
        for (id, ps) in chunk {
            let ps: Vec<Oid> = ps.iter().map(|&p| oid(p)).collect();
            paged.push(g.push(oid(*id), &ps));
        }
    }
    assert_eq!(all, paged);
}

/// Random DAGs in topological order: commit i's parents are drawn from
/// commits with a higher index (older), so children always come first.
fn arb_history() -> impl Strategy<Value = Vec<(u32, Vec<u32>)>> {
    (2usize..120).prop_flat_map(|n| {
        proptest::collection::vec(proptest::collection::vec(any::<u32>(), 0..4), n).prop_map(
            move |raw| {
                raw.into_iter()
                    .enumerate()
                    .map(|(i, picks)| {
                        let older = (n - 1 - i) as u32; // number of older commits
                        let mut ps: Vec<u32> = Vec::new();
                        if older > 0 {
                            for (k, p) in picks.into_iter().enumerate() {
                                // Mostly 1 parent, sometimes 0 (root) or 2-3 (merge).
                                if k > 0 && p % 3 != 0 {
                                    continue;
                                }
                                let parent = (i as u32 + 1) + p % older;
                                if !ps.contains(&parent) {
                                    ps.push(parent);
                                }
                            }
                        }
                        (i as u32, ps)
                    })
                    .collect()
            },
        )
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn push_width_matches_push(commits in arb_history()) {
        let (mut full, mut quick) = (GraphLayout::new(), GraphLayout::new());
        for (id, ps) in &commits {
            let ps: Vec<Oid> = ps.iter().map(|&p| oid(p)).collect();
            let row = full.push(oid(*id), &ps);
            prop_assert_eq!(quick.push_width(oid(*id), &ps), row.width);
            prop_assert_eq!(format!("{quick:?}"), format!("{full:?}"));
        }
    }

    #[test]
    fn random_histories_satisfy_invariants(commits in arb_history()) {
        let rows = layout(&commits);
        check_invariants(&commits, &rows);
    }

    #[test]
    fn random_paging_matches_one_shot(commits in arb_history(), page in 1usize..50) {
        let all = layout(&commits);
        let mut g = GraphLayout::new();
        let mut paged = Vec::new();
        for chunk in commits.chunks(page) {
            for (id, ps) in chunk {
                let ps: Vec<Oid> = ps.iter().map(|&p| oid(p)).collect();
                paged.push(g.push(oid(*id), &ps));
            }
        }
        prop_assert_eq!(all, paged);
    }
}

#[test]
fn gaps_close_one_column_per_row() {
    // Three tips; the middle line ends at a root, leaving a gap the right line
    // closes. 12 -> 1, 11 -> 10 (root), 9 -> 8 -> 7 -> 1
    let commits = vec![
        (12, vec![1]),
        (11, vec![10]),
        (9, vec![8]),
        (10, vec![]),
        (8, vec![7]),
        (7, vec![1]),
        (1, vec![]),
    ];
    let rows = layout(&commits);
    check_invariants(&commits, &rows);
    // Root 10 frees column 1, so the line of 8 moves from column 2 to 1.
    let shifted = rows[3]
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Pass && e.from == 2 && e.to == 1);
    assert!(shifted, "the right lane shifts left by one: {:?}", rows[3]);
    assert_eq!(rows[4].node_lane, 1);
}

#[test]
fn a_line_keeps_its_colour_along_first_parents() {
    let commits = vec![
        (5, vec![4, 3]),
        (4, vec![2]),
        (3, vec![2]),
        (2, vec![1]),
        (1, vec![]),
    ];
    let rows = layout(&commits);
    let main = rows[0].node_color;
    for r in [1, 3, 4] {
        assert_eq!(rows[r].node_color, main, "row {r} is on the main line");
    }
    assert_ne!(rows[2].node_color, main);
}
