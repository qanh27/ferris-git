//! Author, date and summary of history rows, read on demand.
//!
//! The history model keeps only ids and parents. The list asks for the text
//! of the rows near the screen; a worker reads those commits from the object
//! store into a bounded cache and sends `Event::RowTextLoaded`. A commit's
//! text never changes, so the cache outlives history reloads.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ferris_core::{CommitSummary, Oid};

use crate::{Event, Inner, run};

/// Rows of text kept: several screens around the viewport, ~1 MB.
const CAPACITY: usize = 8_192;

/// What a history row shows besides the graph and the id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowText {
    pub author: Arc<str>,
    /// Author time, seconds since the epoch.
    pub time: i64,
    /// The author's UTC offset in seconds, so dates read as they do in git.
    pub offset: i32,
    pub summary: Arc<str>,
    /// False for a commit that couldn't be read: no author or date to show.
    pub readable: bool,
}

impl RowText {
    fn of(c: &CommitSummary) -> Self {
        Self {
            author: c.author.name.as_str().into(),
            time: c.author.time.seconds,
            offset: c.author.time.offset,
            summary: c.summary.as_str().into(),
            readable: true,
        }
    }

    /// For a commit that couldn't be read, so its row doesn't wait forever.
    fn unreadable() -> Self {
        Self {
            author: "".into(),
            time: 0,
            offset: 0,
            summary: "Couldn't read this commit".into(),
            readable: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct TextCache {
    texts: HashMap<Oid, RowText>,
    /// Oldest first, for eviction.
    order: VecDeque<Oid>,
    /// Asked for and being read.
    pending: HashSet<Oid>,
    /// Cached as unreadable; read again after the next history load, in case
    /// the failure passed.
    failed: HashSet<Oid>,
}

impl TextCache {
    fn insert(&mut self, id: Oid, text: RowText) {
        if self.texts.insert(id, text).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > CAPACITY {
            if let Some(old) = self.order.pop_front() {
                self.texts.remove(&old);
            }
        }
    }

    /// The ids neither cached nor already being read, now marked pending.
    fn claim(&mut self, ids: impl IntoIterator<Item = Oid>) -> Vec<Oid> {
        ids.into_iter()
            .filter(|id| !self.texts.contains_key(id) && self.pending.insert(*id))
            .collect()
    }

    /// A history load started: let unreadable commits be tried again.
    pub(crate) fn retry_failed(&mut self) {
        let failed = std::mem::take(&mut self.failed);
        if failed.is_empty() {
            return;
        }
        self.texts.retain(|id, _| !failed.contains(id));
        // Their eviction slots go too, or a re-read would be evicted early
        // by its old slot.
        self.order.retain(|id| !failed.contains(id));
    }

    /// Text the history walk read anyway, so the first screen never waits.
    pub(crate) fn prefill(&mut self, commits: &[CommitSummary]) {
        for c in commits {
            self.insert(c.id, RowText::of(c));
        }
    }
}

/// The row text cache of one repository. Cheap to clone; reading is memory
/// only, so the UI thread may call [`RowTexts::get`].
#[derive(Clone)]
pub struct RowTexts {
    pub(crate) inner: Arc<Inner>,
}

impl RowTexts {
    pub fn get(&self, id: &Oid) -> Option<RowText> {
        self.inner.row_texts.lock().texts.get(id).cloned()
    }

    /// Read the text of `ids` in the background, skipping any cached or
    /// already asked for; `Event::RowTextLoaded` follows.
    pub fn request(&self, ids: impl IntoIterator<Item = Oid>) {
        let ids = self.inner.row_texts.lock().claim(ids);
        if ids.is_empty() {
            return;
        }
        run(&self.inner, "row text", move |inner| {
            // Release the claim even if reading panics, or the rows would
            // never be asked for again.
            struct Release<'a>(&'a Inner, &'a [Oid]);
            impl Drop for Release<'_> {
                fn drop(&mut self) {
                    let mut cache = self.0.row_texts.lock();
                    for id in self.1 {
                        cache.pending.remove(id);
                    }
                }
            }
            let _release = Release(inner, &ids);
            let read = inner.repo.summaries(&ids);
            {
                let mut cache = inner.row_texts.lock();
                let mut got: HashSet<Oid> = HashSet::with_capacity(read.len());
                for c in &read {
                    got.insert(c.id);
                    cache.insert(c.id, RowText::of(c));
                }
                for id in ids.iter().filter(|id| !got.contains(*id)) {
                    tracing::warn!("couldn't read commit {id} for the history list");
                    cache.insert(*id, RowText::unreadable());
                    cache.failed.insert(*id);
                }
            }
            inner.send(Event::RowTextLoaded);
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes_or_panic(&[n; 20])
    }

    fn text(s: &str) -> RowText {
        RowText {
            author: "A".into(),
            time: 1,
            offset: 0,
            summary: s.into(),
            readable: true,
        }
    }

    #[test]
    fn the_cache_is_bounded_and_claims_each_id_once() {
        let mut c = TextCache::default();
        assert_eq!(c.claim([oid(1), oid(2)]), [oid(1), oid(2)]);
        assert!(c.claim([oid(1)]).is_empty(), "already pending");
        c.insert(oid(1), text("one"));
        c.pending.clear();
        assert!(c.claim([oid(1)]).is_empty(), "cached");
        assert_eq!(c.claim([oid(2)]), [oid(2)], "released, not cached");

        for n in 0..=CAPACITY {
            let mut id = [0u8; 20];
            id[..8].copy_from_slice(&(n as u64).to_be_bytes());
            id[19] = 7;
            c.insert(Oid::from_bytes_or_panic(&id), text("x"));
        }
        assert_eq!(c.texts.len(), CAPACITY);
        assert!(!c.texts.contains_key(&oid(1)), "oldest evicted first");
    }

    #[test]
    fn a_retried_row_is_not_evicted_by_its_old_slot() {
        let mut c = TextCache::default();
        c.insert(oid(1), RowText::unreadable());
        c.failed.insert(oid(1));
        c.retry_failed();
        assert!(c.order.is_empty() && c.texts.is_empty());
        c.insert(oid(1), text("read now"));
        assert_eq!(c.order.len(), 1);
    }
}
