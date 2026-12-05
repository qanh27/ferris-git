//! The transit-map graph column: 4px round-capped lines that bend only at 45
//! degrees, station ticks for commits, interchange rings for merges and HEAD.

use ferris_graph::{ColorId, EdgeKind, RowLayout};
use gpui_kit::*;

use crate::theme::{Theme, metrics};

/// x of lane 0's centre, as on the board (lanes at 18, 33, 48, ...).
const FIRST_LANE_X: f32 = 18.;
/// Space right of the last lane.
const RIGHT_PAD: f32 = 9.;
/// The column is never narrower than three lanes.
const MIN_LANES: u16 = 3;
/// Nor wider than twenty: a history with hundreds of parallel lines (git's
/// own has 188) would otherwise push the other columns out of the window.
/// Lanes past it are clipped at the column's edge.
const MAX_LANES: u16 = 20;

/// Width of the graph column for a history whose widest row has `lanes` lanes.
pub fn column_width(lanes: u16) -> f32 {
    FIRST_LANE_X
        + RIGHT_PAD
        + metrics::GRAPH_LANE_SPACING.as_f32() * f32::from(lanes.clamp(MIN_LANES, MAX_LANES))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Station {
    Commit,
    Merge,
    Head,
}

/// One row of the graph. `current` is the colour of the checked-out branch's
/// line, drawn at full ink; other lines use the theme's reduced opacity.
pub fn graph_cell(
    layout: RowLayout,
    station: Station,
    current: Option<ColorId>,
    width: f32,
    t: Theme,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(bounds, &layout, station, current, &t, window)
            })
        },
    )
    .w(px(width))
    .h(metrics::ROW_HEIGHT)
    .flex_none()
}

fn lane_x(bounds: &Bounds<Pixels>, lane: u16) -> Pixels {
    bounds.origin.x + px(FIRST_LANE_X) + metrics::GRAPH_LANE_SPACING * f32::from(lane)
}

/// Points of an edge's polyline. A lane change of `k` columns takes `k * 15`
/// px of height, which is exactly 45 degrees with 15px lanes; horizontal runs
/// cover the rest at the node's height.
fn edge_points(
    bounds: &Bounds<Pixels>,
    layout: &RowLayout,
    kind: EdgeKind,
    from: u16,
    to: u16,
) -> Vec<Point<Pixels>> {
    let top = bounds.origin.y;
    let half = metrics::ROW_HEIGHT / 2.;
    let mid = top + half;
    let bottom = top + metrics::ROW_HEIGHT;
    let node = layout.node_lane;
    let step = metrics::GRAPH_LANE_SPACING;
    let toward = |lane: u16, target: u16| -> Pixels {
        // One lane closer to `target` than `lane`.
        match lane.cmp(&target) {
            std::cmp::Ordering::Less => lane_x(bounds, lane) + step,
            std::cmp::Ordering::Greater => lane_x(bounds, lane) - step,
            std::cmp::Ordering::Equal => lane_x(bounds, lane),
        }
    };
    match kind {
        EdgeKind::Pass if from == to => {
            vec![
                point(lane_x(bounds, from), top),
                point(lane_x(bounds, to), bottom),
            ]
        }
        // Straight down to mid-row, then one 45-degree step into the new lane.
        EdgeKind::Pass => vec![
            point(lane_x(bounds, from), top),
            point(lane_x(bounds, from), mid),
            point(lane_x(bounds, to), bottom),
        ],
        EdgeKind::In if from == node => vec![
            point(lane_x(bounds, from), top),
            point(lane_x(bounds, node), mid),
        ],
        // Diagonal from the top of the lane, then along to the node.
        EdgeKind::In => vec![
            point(lane_x(bounds, from), top),
            point(toward(from, node), mid),
            point(lane_x(bounds, node), mid),
        ],
        EdgeKind::Out if to == node => vec![
            point(lane_x(bounds, node), mid),
            point(lane_x(bounds, to), bottom),
        ],
        // Along from the node, then a diagonal down into the parent's lane.
        EdgeKind::Out => vec![
            point(lane_x(bounds, node), mid),
            point(toward(to, node), mid),
            point(lane_x(bounds, to), bottom),
        ],
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    layout: &RowLayout,
    station: Station,
    current: Option<ColorId>,
    t: &Theme,
    window: &mut Window,
) {
    // Other lines first, so the current branch's line sits on top.
    let mut edges: Vec<_> = layout.edges.iter().collect();
    edges.sort_by_key(|e| Some(e.color) == current);
    for e in edges {
        let points = edge_points(&bounds, layout, e.kind, e.from, e.to);
        let mut b = PathBuilder::stroke(metrics::GRAPH_LINE_WIDTH);
        b.move_to(points[0]);
        for p in &points[1..] {
            b.line_to(*p);
        }
        let mut color = t.lane_ink(e.color as usize).line;
        if Some(e.color) != current {
            color.a *= t.other_line_alpha;
        }
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    }

    let centre = point(
        lane_x(&bounds, layout.node_lane),
        bounds.origin.y + metrics::ROW_HEIGHT / 2.,
    );
    let circle = |r: Pixels| Bounds::new(point(centre.x - r, centre.y - r), size(r * 2., r * 2.));
    match station {
        // Porcelain tick with a 2px panel halo.
        Station::Commit => {
            let r = metrics::STATION_RADIUS + px(2.);
            window.paint_quad(quad(
                circle(r),
                r,
                t.station,
                px(2.),
                t.panel,
                Default::default(),
            ));
        }
        // Interchange rings: panel fill, station-colour stroke.
        Station::Merge | Station::Head => {
            let (r, stroke) = if station == Station::Head {
                (metrics::HEAD_RING_RADIUS, px(3.5))
            } else {
                (metrics::MERGE_RING_RADIUS, px(3.))
            };
            // The stroke is centred on the radius, as on the board.
            let outer = r + stroke / 2.;
            window.paint_quad(quad(
                circle(outer),
                outer,
                t.panel,
                stroke,
                t.station,
                Default::default(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-imports gpui_kit's `test` macro, which would shadow `#[test]`.
    use super::{EdgeKind, RowLayout, column_width, edge_points};
    use crate::theme::metrics;
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn column_grows_by_one_lane_spacing_past_three_lanes() {
        assert_eq!(column_width(1), 72.);
        assert_eq!(column_width(3), 72.);
        assert_eq!(column_width(4), 87.);
        assert_eq!(column_width(20), 327.);
        assert_eq!(column_width(188), 327., "capped at twenty lanes");
    }

    #[test]
    fn lane_changes_are_45_degrees() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(100.), metrics::ROW_HEIGHT));
        let layout = RowLayout {
            node_lane: 0,
            node_color: 0,
            edges: vec![],
            width: 4,
        };
        for (kind, from, to) in [
            (EdgeKind::Pass, 2, 1),
            (EdgeKind::In, 3, 0),
            (EdgeKind::Out, 0, 3),
        ] {
            let pts = edge_points(&bounds, &layout, kind, from, to);
            for w in pts.windows(2) {
                let (dx, dy) = ((w[1].x - w[0].x).abs(), (w[1].y - w[0].y).abs());
                assert!(
                    dx == px(0.) || dy == px(0.) || dx == dy,
                    "{kind:?} {from}->{to}: segment {:?} -> {:?} is not 0/45/90 degrees",
                    w[0],
                    w[1]
                );
            }
        }
    }
}
