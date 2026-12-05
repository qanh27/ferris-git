//! Incremental commit-graph lane layout.
//!
//! Feed commits in topological order (children before parents) to
//! [`GraphLayout::push`]; each call returns the [`RowLayout`] for that row.
//! The layout is incremental: pushing a second page continues exactly where the
//! first stopped, so paging gives the same result as laying out everything at once.
//!
//! Model: a *lane* is a column that is waiting for a specific commit. A row has
//! a top half (from the row above to the commit's node) and a bottom half (from
//! the node to the row below). A freed column is reused by the next new lane
//! (leftmost first); if none needs it, lanes to its right shift left one column
//! per row, the way `git log --graph` closes gaps, so lines bend gently.
//!
//! Commit-time order can show a parent before one of its children when clocks
//! are skewed. The caller drops such parents before calling `push` (it knows
//! which rows exist); a line towards a commit already above would wait forever.
//!
//! `GraphLayout` is small and `Clone`: callers keep a copy every N rows and
//! replay `push` from the nearest copy to get the layout of visible rows,
//! instead of storing every row's edges.

use ferris_core::Oid;

/// Stable colour id for a line. The UI maps it onto the theme's inks.
pub type ColorId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    /// A lane that passes this row without touching the commit: top `from` to
    /// bottom `to` (they differ by one when the lane shifts left to close a gap).
    Pass,
    /// A lane that ends in this row's node (top `from` to node).
    In,
    /// A line leaving the node towards a parent (node to bottom `to`).
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub kind: EdgeKind,
    /// Column at the top of the row (`Pass`, `In`) or the node column (`Out`).
    pub from: u16,
    /// Column at the bottom of the row (`Pass`, `Out`) or the node column (`In`).
    pub to: u16,
    pub color: ColorId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLayout {
    /// Column of this row's commit.
    pub node_lane: u16,
    /// Colour of this row's commit (the line it sits on).
    pub node_color: ColorId,
    pub edges: Vec<Edge>,
    /// Number of columns in use in this row (for sizing the graph column).
    pub width: u16,
}

#[derive(Debug, Clone, Copy)]
struct Lane {
    /// The first bytes of `waiting_for`: every row compares its id with
    /// every open lane, and comparing whole ids was most of the layout time
    /// on wide graphs.
    key: u64,
    waiting_for: Oid,
    color: ColorId,
}

impl Lane {
    fn waits_for(&self, key: u64, id: &Oid) -> bool {
        self.key == key && self.waiting_for == *id
    }
}

fn key_of(id: &Oid) -> u64 {
    let mut b = [0u8; 8];
    for (d, s) in b.iter_mut().zip(id.as_bytes()) {
        *d = *s;
    }
    u64::from_le_bytes(b)
}

/// Incremental layout state. One per history view; reset when the filter changes.
#[derive(Debug, Default, Clone)]
pub struct GraphLayout {
    lanes: Vec<Option<Lane>>,
    next_color: ColorId,
}

impl GraphLayout {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lay out the next commit. `parents` in git order (first parent first),
    /// without parents that were already laid out (clock skew).
    pub fn push(&mut self, id: Oid, parents: &[Oid]) -> RowLayout {
        self.push_inner(id, parents, true)
    }

    /// [`Self::push`] for a row that won't be drawn: the same layout state,
    /// and the row's width, without its pass-through edges (one per open
    /// lane, so the bulk of the work on wide graphs).
    pub fn push_width(&mut self, id: Oid, parents: &[Oid]) -> u16 {
        self.push_inner(id, parents, false).width
    }

    fn push_inner(&mut self, id: Oid, parents: &[Oid], pass_edges: bool) -> RowLayout {
        let mut edges = Vec::new();
        let key = key_of(&id);
        // Every lane open above this row has an edge in it (In or Pass)
        // starting in its column; trimmed, so the last one is open.
        let open_above = self.lanes.len() as u16;

        // 1. Lanes waiting for this commit end in its node.
        let waiting: Vec<usize> = self
            .lanes
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.filter(|l| l.waits_for(key, &id)).map(|_| i))
            .collect();

        let (node, node_color) = match waiting.first() {
            Some(&first) => {
                let color = self.lanes[first].map_or(0, |l| l.color);
                (first, color)
            }
            None => {
                // A branch tip nothing was waiting for: new line.
                let slot = self.free_slot();
                (slot, self.new_color())
            }
        };

        for &i in &waiting {
            let color = self.lanes[i].map_or(node_color, |l| l.color);
            edges.push(edge(EdgeKind::In, i, node, color));
            self.lanes[i] = None;
        }

        // 2. Everything else that is alive passes through.
        if pass_edges {
            for (i, lane) in self.lanes.iter().enumerate() {
                if let Some(l) = lane {
                    edges.push(edge(EdgeKind::Pass, i, i, l.color));
                }
            }
        }

        // 3. Parents. The first parent continues the node's line in its column.
        for (n, &parent) in parents.iter().enumerate() {
            if n == 0 {
                self.continue_line(node, node_color, parent, &mut edges);
                continue;
            }
            // A later parent that a lane already waits for joins that lane.
            let existing = self
                .lanes
                .iter()
                .position(|l| l.is_some_and(|l| l.waits_for(key_of(&parent), &parent)));
            match existing {
                Some(j) => {
                    let color = self.lanes[j].map_or(node_color, |l| l.color);
                    edges.push(edge(EdgeKind::Out, node, j, color));
                }
                None => {
                    let j = self.free_slot();
                    let color = self.new_color();
                    self.set_lane(j, parent, color);
                    edges.push(edge(EdgeKind::Out, node, j, color));
                }
            }
        }

        self.close_one_gap(&mut edges);
        self.trim();
        let width = edges
            .iter()
            .map(|e| e.from.max(e.to) + 1)
            .max()
            .unwrap_or(0)
            .max(node as u16 + 1)
            // Pass edges only move left (to the node or past a closed gap),
            // so without them this is their widest point.
            .max(open_above);

        RowLayout {
            node_lane: node as u16,
            node_color,
            edges,
            width,
        }
    }

    /// The node's line continues to its first parent. If another lane already
    /// waits for that parent, the two lines join and the leftmost column
    /// survives, as in `git log --graph`; this keeps at most one lane per commit.
    fn continue_line(&mut self, node: usize, color: ColorId, parent: Oid, edges: &mut Vec<Edge>) {
        let other = self
            .lanes
            .iter()
            .position(|l| l.is_some_and(|l| l.waits_for(key_of(&parent), &parent)));
        match other {
            Some(j) if j < node => {
                // Bend into the lane on the left; the node's column is free.
                edges.push(edge(EdgeKind::Out, node, j, color));
            }
            Some(j) => {
                // The lane on the right bends into the node's column.
                self.lanes[j] = None;
                for e in edges.iter_mut() {
                    if e.kind == EdgeKind::Pass && e.from as usize == j {
                        e.to = node as u16;
                    }
                }
                self.set_lane(node, parent, color);
                edges.push(edge(EdgeKind::Out, node, node, color));
            }
            None => {
                self.set_lane(node, parent, color);
                edges.push(edge(EdgeKind::Out, node, node, color));
            }
        }
    }

    /// Heap bytes held (for memory accounting of saved copies).
    pub fn heap_bytes(&self) -> usize {
        self.lanes.capacity() * std::mem::size_of::<Option<Lane>>()
    }

    /// Number of columns alive below the last pushed row.
    pub fn active_width(&self) -> usize {
        self.lanes.len()
    }

    fn free_slot(&mut self) -> usize {
        match self.lanes.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                self.lanes.push(None);
                self.lanes.len() - 1
            }
        }
    }

    fn set_lane(&mut self, i: usize, waiting_for: Oid, color: ColorId) {
        if i >= self.lanes.len() {
            self.lanes.resize(i + 1, None);
        }
        self.lanes[i] = Some(Lane {
            key: key_of(&waiting_for),
            waiting_for,
            color,
        });
    }

    fn new_color(&mut self) -> ColorId {
        let c = self.next_color;
        self.next_color = self.next_color.wrapping_add(1);
        c
    }

    /// Remove the leftmost free column that has a live lane to its right; the
    /// lanes beyond it move one column left in this row's bottom half.
    fn close_one_gap(&mut self, edges: &mut [Edge]) {
        let Some(gap) = self.lanes.iter().position(Option::is_none) else {
            return;
        };
        if !self.lanes[gap..].iter().any(Option::is_some) {
            return;
        }
        self.lanes.remove(gap);
        let gap = gap as u16;
        for e in edges.iter_mut() {
            // Only bottom ends move: Pass and Out end at the row below.
            if matches!(e.kind, EdgeKind::Pass | EdgeKind::Out) && e.to > gap {
                e.to -= 1;
            }
        }
    }

    fn trim(&mut self) {
        while matches!(self.lanes.last(), Some(None)) {
            self.lanes.pop();
        }
    }
}

fn edge(kind: EdgeKind, from: usize, to: usize, color: ColorId) -> Edge {
    Edge {
        kind,
        from: from as u16,
        to: to as u16,
        color,
    }
}

#[cfg(test)]
mod tests;
