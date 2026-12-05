//! The history list model: compact, paged, immutable once published.
//!
//! A page holds up to [`PAGE_ROWS`] commits as parallel arrays (struct of
//! arrays). Only what the order and the graph need stays in memory: ids,
//! laid-out parents and a sorted index for [`HistorySnapshot::row_of`].
//! Author, date and summary are read from the object store on demand
//! ([`crate::RowTexts`]). Graph edges are not stored either: a page
//! keeps copies of the layout state, spaced by size, and
//! [`HistorySnapshot::layout`] replays from the nearest copy.

use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};
use std::ops::Range;
use std::sync::Arc;

use ferris_core::Oid;
use ferris_graph::{GraphLayout, RowLayout};
use smallvec::SmallVec;

pub const PAGE_ROWS: usize = 5_000;
/// A layout checkpoint at least this often, so replaying a screen is quick.
const CHECKPOINT_EVERY: usize = 256;
/// ... and further apart on wide graphs: a checkpoint's lanes may cost at
/// most this many bytes per row it covers (968 lanes on linux.git would
/// otherwise cost ~110 bytes per commit).
const CHECKPOINT_BYTES_PER_ROW: usize = 8;
/// ... but never further apart than this: drawing a row replays every row
/// since its checkpoint, on the UI thread.
const CHECKPOINT_MAX_GAP: usize = 1_024;

/// One commit as the list knows it without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    pub id: Oid,
    /// Parents as laid out in the graph (clock-skewed ones dropped).
    pub parents: SmallVec<[Oid; 2]>,
}

/// Ids are kept as packed hash bytes: an `Oid` is 33 bytes (it can hold a
/// SHA-256), a SHA-1 hash 20.
#[derive(Debug, Default)]
pub struct HistoryPage {
    first_row: usize,
    /// Bytes per hash: 20, or 32 in a SHA-256 repository.
    hash_len: usize,
    ids: Vec<u8>,
    /// Parent `k` of row `i` is hash `parent_starts[i] + k` in `parents`;
    /// one longer than the rows.
    parent_starts: Vec<u32>,
    parents: Vec<u8>,
    /// Page rows sorted by id, for `row_of`.
    by_id: Vec<u32>,
    /// `(page row, layout state before it)`, the first at row 0.
    checkpoints: Vec<(u32, GraphLayout)>,
    max_width: u16,
}

impl HistoryPage {
    fn len(&self) -> usize {
        self.parent_starts.len().saturating_sub(1)
    }

    fn id_bytes(&self, i: usize) -> &[u8] {
        &self.ids[i * self.hash_len..(i + 1) * self.hash_len]
    }

    fn row(&self, i: usize) -> RowView {
        let w = self.hash_len;
        let p = self.parent_starts[i] as usize..self.parent_starts[i + 1] as usize;
        RowView {
            id: Oid::from_bytes_or_panic(self.id_bytes(i)),
            parents: p
                .map(|k| Oid::from_bytes_or_panic(&self.parents[k * w..(k + 1) * w]))
                .collect(),
        }
    }

    fn row_of(&self, id: &Oid) -> Option<usize> {
        let id = id.as_bytes();
        let at = self
            .by_id
            .partition_point(|&r| self.id_bytes(r as usize) < id);
        let r = *self.by_id.get(at)? as usize;
        (self.id_bytes(r) == id).then_some(r)
    }

    /// The checkpoint at or before page row `i`.
    fn checkpoint(&self, i: usize) -> &(u32, GraphLayout) {
        let at = self.checkpoints.partition_point(|(r, _)| *r as usize <= i);
        &self.checkpoints[at.saturating_sub(1)]
    }

    /// Heap bytes held by this page (capacity, not length).
    fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.ids.capacity()
            + self.parent_starts.capacity() * 4
            + self.parents.capacity()
            + self.by_id.capacity() * 4
            + self
                .checkpoints
                .iter()
                .map(|(_, g)| g.heap_bytes())
                .sum::<usize>()
            + self.checkpoints.capacity() * size_of::<(u32, GraphLayout)>()
    }
}

/// An immutable view of the history loaded so far.
#[derive(Debug, Default, Clone)]
pub struct HistorySnapshot {
    pages: Vec<Arc<HistoryPage>>,
    len: usize,
    /// The walk has finished; no more pages will come.
    pub complete: bool,
}

impl HistorySnapshot {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn page_of(&self, row: usize) -> Option<(&HistoryPage, usize)> {
        let p = self.pages.get(row / PAGE_ROWS)?;
        let i = row - p.first_row;
        (i < p.len()).then_some((p, i))
    }

    pub fn row(&self, row: usize) -> Option<RowView> {
        self.page_of(row).map(|(p, i)| p.row(i))
    }

    /// Row index of a commit, if it is loaded.
    pub fn row_of(&self, id: &Oid) -> Option<usize> {
        self.pages
            .iter()
            .find_map(|p| p.row_of(id).map(|i| p.first_row + i))
    }

    /// Widest row so far, in lanes (sizes the graph column).
    pub fn max_width(&self) -> u16 {
        self.pages.iter().map(|p| p.max_width).max().unwrap_or(0)
    }

    /// Graph layout for `rows`, replayed from the nearest checkpoint.
    pub fn layout(&self, rows: Range<usize>) -> Vec<RowLayout> {
        let rows = rows.start..rows.end.min(self.len);
        let mut out = Vec::with_capacity(rows.len());
        let mut row = rows.start;
        while row < rows.end {
            let Some((page, i)) = self.page_of(row) else {
                break;
            };
            let (from, g) = page.checkpoint(i);
            let mut g = g.clone();
            let end = (rows.end - page.first_row).min(page.len());
            for k in *from as usize..end {
                let r = page.row(k);
                let l = g.push(r.id, &r.parents);
                if k >= i {
                    out.push(l);
                }
            }
            row = page.first_row + end;
        }
        out
    }

    /// Approximate heap bytes held by the model.
    pub fn heap_bytes(&self) -> usize {
        self.pages.iter().map(|p| p.heap_bytes()).sum()
    }
}

/// Hashes an id by its first bytes: they are already a cryptographic hash,
/// so hashing them again (std's SipHash) only costs time; ~1.5M inserts and
/// lookups per walk on linux.git.
#[derive(Default)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        // `Oid` hashes its kind tag and then the hash bytes; keep the first
        // 8 bytes of the longest write, the hash itself.
        if let Some(head) = bytes.get(..8) {
            let mut b = [0u8; 8];
            b.copy_from_slice(head);
            self.0 = u64::from_le_bytes(b);
        } else {
            for &x in bytes {
                self.0 = self.0.rotate_left(8) ^ u64::from(x);
            }
        }
    }
}

/// Builds pages while the walk streams. Lives on the worker thread.
#[derive(Default)]
pub(crate) struct HistoryBuilder {
    snapshot: HistorySnapshot,
    page: HistoryPage,
    layout: GraphLayout,
    /// Page row of the last checkpoint.
    last_checkpoint: usize,
    /// Everything laid out so far, to drop clock-skewed parents. Dropped with
    /// the builder once the walk ends.
    seen: HashSet<Oid, BuildHasherDefault<IdHasher>>,
}

impl HistoryBuilder {
    pub fn new() -> Self {
        let mut b = Self::default();
        b.page.parent_starts.push(0);
        b
    }

    /// Add a commit, parents in git order. Returns a snapshot to publish
    /// when a page fills up.
    pub fn push(&mut self, id: Oid, parents: &[Oid]) -> Option<HistorySnapshot> {
        let page = &mut self.page;
        let i = page.len();
        let since = i - self.last_checkpoint;
        let due = since >= CHECKPOINT_MAX_GAP
            || (since >= CHECKPOINT_EVERY
                && since * CHECKPOINT_BYTES_PER_ROW >= self.layout.heap_bytes());
        if i == 0 || due {
            page.checkpoints.push((i as u32, self.layout.clone()));
            self.last_checkpoint = i;
        }
        self.seen.insert(id);
        let parents: Vec<Oid> = parents
            .iter()
            .copied()
            .filter(|p| !self.seen.contains(p))
            .collect();
        let width = self.layout.push_width(id, &parents);
        page.max_width = page.max_width.max(width);
        page.hash_len = id.as_bytes().len();
        page.ids.extend_from_slice(id.as_bytes());
        for p in &parents {
            page.parents.extend_from_slice(p.as_bytes());
        }
        let count = page.parents.len() / page.hash_len;
        page.parent_starts.push(count as u32);

        (page.len() == PAGE_ROWS).then(|| self.seal())
    }

    /// The walk ended: publish what is left and mark the history complete.
    pub fn finish(mut self) -> HistorySnapshot {
        if self.page.len() > 0 {
            self.seal();
        }
        self.snapshot.complete = true;
        self.snapshot
    }

    fn seal(&mut self) -> HistorySnapshot {
        let mut page = std::mem::take(&mut self.page);
        page.first_row = self.snapshot.len;
        let mut by_id: Vec<u32> = (0..page.len() as u32).collect();
        by_id.sort_unstable_by(|&a, &b| page.id_bytes(a as usize).cmp(page.id_bytes(b as usize)));
        page.by_id = by_id;
        shrink(&mut page);
        self.snapshot.len += page.len();
        self.snapshot.pages.push(Arc::new(page));
        self.page.parent_starts.push(0);
        self.last_checkpoint = 0;
        self.snapshot.clone()
    }
}

fn shrink(p: &mut HistoryPage) {
    p.ids.shrink_to_fit();
    p.parent_starts.shrink_to_fit();
    p.parents.shrink_to_fit();
    p.by_id.shrink_to_fit();
    p.checkpoints.shrink_to_fit();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u32) -> Oid {
        let mut b = [0u8; 20];
        b[..4].copy_from_slice(&n.to_be_bytes());
        b[19] = 1;
        Oid::from_bytes_or_panic(&b)
    }

    fn commit(id: u32, parents: &[u32]) -> (Oid, Vec<Oid>) {
        (oid(id), parents.iter().map(|&p| oid(p)).collect())
    }

    /// `width` branches side by side, each a long chain, newest first: every
    /// row carries `width` lanes, like linux.git's widest stretches.
    fn wide(width: u32, depth: u32) -> Vec<(Oid, Vec<Oid>)> {
        let id = |d: u32, b: u32| d * width + b + 1;
        let mut out = Vec::new();
        for d in 0..depth {
            for b in 0..width {
                let parents: Vec<u32> = if d + 1 < depth {
                    vec![id(d + 1, b)]
                } else {
                    vec![]
                };
                out.push(commit(id(d, b), &parents));
            }
        }
        out
    }

    #[test]
    fn checkpoints_on_wide_graphs_cost_a_few_bytes_per_row() {
        let commits = wide(1_000, 12); // 12,000 rows, 1,000 lanes
        let mut b = HistoryBuilder::new();
        for (id, parents) in &commits {
            b.push(*id, parents);
        }
        let all = b.finish();
        assert_eq!(all.len(), commits.len());
        let checkpoint_bytes: usize = all
            .pages
            .iter()
            .flat_map(|p| &p.checkpoints)
            .map(|(_, g)| g.heap_bytes())
            .sum();
        let per_row = checkpoint_bytes / all.len();
        // The byte cap, or on graphs this wide the gap limit (a copy every
        // CHECKPOINT_MAX_GAP rows), plus the copy each page starts with.
        let copy = all
            .pages
            .iter()
            .flat_map(|p| &p.checkpoints)
            .map(|(_, g)| g.heap_bytes())
            .max()
            .unwrap_or(0);
        let bound = CHECKPOINT_BYTES_PER_ROW.max(copy / CHECKPOINT_MAX_GAP) + copy / PAGE_ROWS + 1;
        assert!(per_row <= bound, "{per_row} B/row, bound {bound}");
        let first = &all.pages[0].checkpoints;
        assert!(first.len() < PAGE_ROWS / CHECKPOINT_EVERY, "spaced by size");
        // ...but a row never replays more than the cap.
        for p in &all.pages {
            let mut at: Vec<usize> = p.checkpoints.iter().map(|(r, _)| *r as usize).collect();
            at.push(p.len());
            assert!(at.windows(2).all(|w| w[1] - w[0] <= CHECKPOINT_MAX_GAP));
        }

        // Replaying from the sparser checkpoints still matches one pass.
        let mut g = GraphLayout::new();
        let one_pass: Vec<_> = (0..all.len())
            .map(|i| {
                let r = all.row(i).unwrap();
                g.push(r.id, &r.parents)
            })
            .collect();
        for window in [0..40, 4_990..5_010, 7_777..7_800, 11_960..12_000] {
            assert_eq!(all.layout(window.clone()), one_pass[window]);
        }
        for row in [0, 4_999, 5_000, 11_999] {
            assert_eq!(all.row_of(&all.row(row).unwrap().id), Some(row));
        }
    }

    #[test]
    fn rows_keep_ids_and_parents_as_given() {
        let mut b = HistoryBuilder::new();
        {
            let (id, p) = commit(3, &[2, 1]);
            b.push(id, &p);
        }
        {
            let (id, p) = commit(2, &[1]);
            b.push(id, &p);
        }
        {
            let (id, p) = commit(1, &[]);
            b.push(id, &p);
        }
        let all = b.finish();
        let r = all.row(0).unwrap();
        assert_eq!((r.id, r.parents.to_vec()), (oid(3), vec![oid(2), oid(1)]));
        assert!(all.row(2).unwrap().parents.is_empty());
        assert_eq!(all.row(3), None);
        assert_eq!(all.row_of(&oid(9)), None);
    }
}
