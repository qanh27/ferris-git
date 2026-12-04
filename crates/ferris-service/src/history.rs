//! The history list model: compact, paged, immutable once published.
//!
//! A page holds up to [`PAGE_ROWS`] commits as parallel arrays (struct of
//! arrays) so per-commit overhead stays small on million-commit repos. Graph
//! edges are not stored: a page keeps a copy of the layout state every
//! [`CHECKPOINT_EVERY`] rows, and [`HistorySnapshot::layout`] replays from the
//! nearest copy for the rows on screen.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use ferris_core::{CommitSummary, Oid};
use ferris_graph::{GraphLayout, RowLayout};

pub const PAGE_ROWS: usize = 5_000;
const CHECKPOINT_EVERY: usize = 256;

/// One commit as the list shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowView<'a> {
    pub id: &'a Oid,
    /// Parents as laid out in the graph (clock-skewed ones dropped).
    pub parents: &'a [Oid],
    pub author: &'a str,
    /// Author time, seconds since the epoch.
    pub time: i64,
    /// The author's UTC offset in seconds, so dates read as they do in git.
    pub offset: i32,
    pub summary: &'a str,
}

#[derive(Debug, Default)]
pub struct HistoryPage {
    first_row: usize,
    ids: Vec<Oid>,
    /// `parents[parent_starts[i]..parent_starts[i + 1]]`; one longer than `ids`.
    parent_starts: Vec<u32>,
    parents: Vec<Oid>,
    authors: Vec<u32>,
    author_names: Vec<Box<str>>,
    times: Vec<i64>,
    offsets: Vec<i32>,
    /// Summaries share one buffer; `summary_ends[i]` is the end of row `i`.
    text: String,
    summary_ends: Vec<u32>,
    /// `(first 8 id bytes, row)` sorted by prefix, for `row_of`.
    by_prefix: Vec<(u64, u32)>,
    /// Layout state before page rows 0, 256, 512, ...
    checkpoints: Vec<GraphLayout>,
    max_width: u16,
}

impl HistoryPage {
    fn len(&self) -> usize {
        self.ids.len()
    }

    fn row(&self, i: usize) -> RowView<'_> {
        let p = self.parent_starts[i] as usize..self.parent_starts[i + 1] as usize;
        let s = if i == 0 {
            0
        } else {
            self.summary_ends[i - 1] as usize
        };
        RowView {
            id: &self.ids[i],
            parents: &self.parents[p],
            author: &self.author_names[self.authors[i] as usize],
            time: self.times[i],
            offset: self.offsets[i],
            summary: &self.text[s..self.summary_ends[i] as usize],
        }
    }

    fn row_of(&self, id: &Oid) -> Option<usize> {
        let key = prefix(id);
        let start = self.by_prefix.partition_point(|(p, _)| *p < key);
        self.by_prefix[start..]
            .iter()
            .take_while(|(p, _)| *p == key)
            .map(|(_, r)| *r as usize)
            .find(|&r| self.ids[r] == *id)
    }

    /// Heap bytes held by this page (capacity, not length).
    fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.ids.capacity() * size_of::<Oid>()
            + self.parent_starts.capacity() * 4
            + self.parents.capacity() * size_of::<Oid>()
            + self.authors.capacity() * 4
            + self.author_names.capacity() * size_of::<Box<str>>()
            + self.author_names.iter().map(|n| n.len()).sum::<usize>()
            + self.times.capacity() * 8
            + self.offsets.capacity() * 4
            + self.text.capacity()
            + self.summary_ends.capacity() * 4
            + self.by_prefix.capacity() * size_of::<(u64, u32)>()
            + self
                .checkpoints
                .iter()
                .map(GraphLayout::heap_bytes)
                .sum::<usize>()
            + self.checkpoints.capacity() * size_of::<GraphLayout>()
    }
}

fn prefix(id: &Oid) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&id.as_bytes()[..8]);
    u64::from_be_bytes(b)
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

    pub fn row(&self, row: usize) -> Option<RowView<'_>> {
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
            let cp = i / CHECKPOINT_EVERY;
            let mut g = page.checkpoints[cp].clone();
            let end = (rows.end - page.first_row).min(page.len());
            for k in cp * CHECKPOINT_EVERY..end {
                let r = page.row(k);
                let l = g.push(*r.id, r.parents);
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

/// Builds pages while the walk streams. Lives on the worker thread.
#[derive(Default)]
pub(crate) struct HistoryBuilder {
    snapshot: HistorySnapshot,
    page: HistoryPage,
    author_ix: HashMap<String, u32>,
    layout: GraphLayout,
    /// Everything laid out so far, to drop clock-skewed parents. Dropped with
    /// the builder once the walk ends.
    seen: HashSet<Oid>,
}

impl HistoryBuilder {
    pub fn new() -> Self {
        let mut b = Self::default();
        b.page.parent_starts.push(0);
        b
    }

    /// Add a commit. Returns a snapshot to publish when a page fills up.
    pub fn push(&mut self, c: CommitSummary) -> Option<HistorySnapshot> {
        let page = &mut self.page;
        let i = page.len();
        if i.is_multiple_of(CHECKPOINT_EVERY) {
            page.checkpoints.push(self.layout.clone());
        }
        self.seen.insert(c.id);
        let parents: Vec<Oid> = c
            .parents
            .iter()
            .copied()
            .filter(|p| !self.seen.contains(p))
            .collect();
        let row = self.layout.push(c.id, &parents);
        page.max_width = page.max_width.max(row.width);

        page.by_prefix.push((prefix(&c.id), i as u32));
        page.ids.push(c.id);
        page.parents.extend_from_slice(&parents);
        page.parent_starts.push(page.parents.len() as u32);
        let next = page.author_names.len() as u32;
        let author = *self
            .author_ix
            .entry(c.author.name)
            .or_insert_with_key(|name| {
                page.author_names.push(name.as_str().into());
                next
            });
        page.authors.push(author);
        page.times.push(c.author.time.seconds);
        page.offsets.push(c.author.time.offset);
        page.text.push_str(&c.summary);
        page.summary_ends.push(page.text.len() as u32);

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
        page.by_prefix.sort_unstable();
        shrink(&mut page);
        self.snapshot.len += page.len();
        self.snapshot.pages.push(Arc::new(page));
        self.page.parent_starts.push(0);
        // Author names are interned per page, so each page stands alone.
        self.author_ix.clear();
        self.snapshot.clone()
    }
}

fn shrink(p: &mut HistoryPage) {
    p.ids.shrink_to_fit();
    p.parent_starts.shrink_to_fit();
    p.parents.shrink_to_fit();
    p.authors.shrink_to_fit();
    p.author_names.shrink_to_fit();
    p.times.shrink_to_fit();
    p.offsets.shrink_to_fit();
    p.text.shrink_to_fit();
    p.summary_ends.shrink_to_fit();
    p.by_prefix.shrink_to_fit();
    p.checkpoints.shrink_to_fit();
}
