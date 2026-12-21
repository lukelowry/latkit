//! The tables rebuilt for a dataset's marks, held until every page they read has arrived. The
//! dataset reserves all the pages at once, or none and waits for space.

use super::columns::{ColumnTable, Rewrite};
use super::sync::unpin;
use crate::gpu::Inner;
use crate::gpu::arena::{Ask, PageKey};
use crate::gpu::work::Queue;
use crate::shader as wgsl;
use rustc_hash::{FxHashMap, FxHashSet};

/// A mark's rebuilt tables, by index into its current ones, and whether every table was rebuilt,
/// which replaces them all.
pub(crate) struct Rebuilt {
    pub(super) tables: Vec<(usize, ColumnTable)>,
    pub(super) reshape: bool,
}

impl Rebuilt {
    /// Unpins its tables' pages.
    fn release(self, gpu: &mut Inner) {
        for (_, table) in self.tables {
            unpin(&table.pins, gpu);
        }
    }

    /// Whether every page each table reads is resident, filling in the offsets of those that
    /// arrived.
    fn ready(&mut self, gpu: &Inner) -> bool {
        let mut ready = true;
        for (_, table) in &mut self.tables {
            ready &= table.asks.is_empty() && table.resolve(gpu);
        }
        ready
    }
}

/// The tables rebuilt for a dataset's marks since the dataset last published, by mark. They replace
/// the current tables once every page they read has arrived.
#[derive(Default)]
pub(crate) struct Staged {
    marks: Vec<(usize, Rebuilt)>,
    /// Whether a table was discarded since the marks last synced. The next sync rebuilds it, and
    /// the set is not ready before then, so a drawing never swaps in without its tables.
    discarded: bool,
}

/// Replaces staged table `old` with `new`. The pins `old` holds on pages that `new` asks for pass
/// to `new`, so a page still uploading for the one is not dropped before the other reserves it. Its
/// other pages are unpinned.
fn replace(old: ColumnTable, new: &mut ColumnTable, gpu: &mut Inner) {
    let asked: FxHashSet<PageKey> = new.asks.iter().map(|(_, ask)| ask.key).collect();
    for key in old.pins {
        if asked.contains(&key) {
            new.pins.push(key);
        } else {
            gpu.arena.unpin(key);
        }
    }
}

impl Staged {
    /// Mark `mark`'s staged tables, if any.
    pub(crate) fn of(&self, mark: usize) -> Option<&Rebuilt> {
        self.marks.iter().find(|(m, _)| *m == mark).map(|(_, r)| r)
    }

    /// Stages mark `mark`'s `rebuilt` tables. A table rebuilt again replaces its staged version
    /// (see [`replace`]). A full rebuild replaces all of the mark's staged tables.
    pub(crate) fn put(&mut self, mark: usize, mut rebuilt: Rebuilt, gpu: &mut Inner) {
        let Some(at) = self.marks.iter().position(|(m, _)| *m == mark) else {
            self.marks.push((mark, rebuilt));
            return;
        };
        if rebuilt.reshape {
            let old = std::mem::take(&mut self.marks[at].1.tables);
            for (i, table) in old {
                match rebuilt.tables.iter_mut().find(|(j, _)| *j == i) {
                    Some((_, new)) => replace(table, new, gpu),
                    None => unpin(&table.pins, gpu),
                }
            }
            self.marks[at].1 = rebuilt;
            return;
        }
        let staged = &mut self.marks[at].1;
        for (i, mut table) in rebuilt.tables {
            if let Some(k) = staged.tables.iter().position(|(j, _)| *j == i) {
                let (_, old) = staged.tables.swap_remove(k);
                replace(old, &mut table, gpu);
            }
            staged.tables.push((i, table));
        }
    }

    /// Reserves every page the staged tables need, all or none, once the marks have synced. Returns
    /// `false` when the arena has no space for them now. A table that needs a page the arena has
    /// since dropped, and has no content to upload for it, is discarded: the next sync rebuilds it,
    /// and the set waits for it. A page rewritten in place needs nothing reserved while only the
    /// tables it replaces pin the block it takes (see [`settle`](Staged::settle)).
    pub(crate) fn reserve(&mut self, gpu: &mut Inner, device: &wgpu::Device, queue: &Queue) -> bool {
        self.discarded = false;
        self.reserve_pages(gpu, device, queue)
    }

    /// Whether a table was discarded since the marks last synced, which the next frame rebuilds.
    pub(crate) fn discarded(&self) -> bool {
        self.discarded
    }

    /// Reserves the pages the staged tables still ask for, all or none, as
    /// [`reserve`](Staged::reserve) does.
    fn reserve_pages(&mut self, gpu: &mut Inner, device: &wgpu::Device, queue: &Queue) -> bool {
        let gone = |table: &ColumnTable| {
            table.asks.iter().any(|(_, a)| a.content.is_none() && !gpu.arena.holds(a.key, a.need))
        };
        let mut dropped: Vec<(usize, ColumnTable)> = Vec::new();
        for (_, rebuilt) in &mut self.marks {
            dropped.extend(rebuilt.tables.extract_if(.., |(_, table)| gone(table)));
        }
        self.discarded |= !dropped.is_empty();
        for (_, table) in dropped {
            unpin(&table.pins, gpu);
        }
        self.settle(gpu);
        let mut asks: Vec<Ask> = Vec::new();
        let mut owners: Vec<(usize, usize, usize)> = Vec::new();
        for (m, (_, rebuilt)) in self.marks.iter_mut().enumerate() {
            for (t, (_, table)) in rebuilt.tables.iter_mut().enumerate() {
                for (at, ask) in table.asks.drain(..) {
                    owners.push((m, t, at));
                    asks.push(ask);
                }
            }
        }
        if asks.is_empty() {
            return true;
        }
        let reserved = gpu.arena.reserve(device, queue, &mut asks);
        for ((m, t, at), ask) in owners.into_iter().zip(asks) {
            let table = &mut self.marks[m].1.tables[t].1;
            if reserved {
                table.pins.push(ask.key);
                table.missing.push((at, ask.key, ask.need));
            } else {
                table.asks.push((at, ask));
            }
        }
        reserved
    }

    /// Keeps each rewrite only while the swap would replace every table that pins the page it
    /// writes over, and nothing has made the new page resident or asks for it whole. Marks that
    /// read one field pin its pages together and rewrite them together, so the pins on a page then
    /// equal the staged rewrites naming it. Any other rewrite becomes a page to reserve whole:
    /// another view, or a view drawing a snapshot of the version before, still reads the block.
    /// Returns whether any rewrite became a page to reserve.
    fn settle(&mut self, gpu: &Inner) -> bool {
        let tables = || self.marks.iter().flat_map(|(_, rebuilt)| &rebuilt.tables).map(|(_, table)| table);
        if tables().all(|table| table.rewrites.is_empty()) {
            return false;
        }
        let mut naming: FxHashMap<PageKey, u32> = FxHashMap::default();
        for rewrite in tables().flat_map(|table| &table.rewrites) {
            *naming.entry(rewrite.from).or_default() += 1;
        }
        let asked: FxHashSet<PageKey> = tables().flat_map(|table| &table.asks).map(|(_, ask)| ask.key).collect();
        let sole = |rewrite: &Rewrite| {
            let block = gpu.arena.block_of(rewrite.from, rewrite.ask.need);
            !asked.contains(&rewrite.ask.key)
                && !gpu.arena.holds(rewrite.ask.key, 0)
                && block.is_some_and(|(_, pins)| pins == naming[&rewrite.from])
        };
        let mut asks = false;
        for (_, rebuilt) in &mut self.marks {
            for (_, table) in &mut rebuilt.tables {
                for rewrite in table.rewrites.extract_if(.., |rewrite| !sole(rewrite)) {
                    table.words[rewrite.at] = wgsl::NONE;
                    table.asks.push((rewrite.at, rewrite.ask));
                    asks = true;
                }
            }
        }
        asks
    }

    /// Whether the staged tables can swap in now: none was discarded since the marks synced, every
    /// page each one reads is resident, and each page rewritten in place still has its block to
    /// itself. Fills in the offsets of the pages that arrived. Other datasets reserve pages after
    /// this one does, so the rewrites are checked again here, right before the swap. One that lost
    /// its block reserves its page whole, and the tables wait for it unless it is resident already.
    pub(crate) fn ready(&mut self, gpu: &mut Inner, device: &wgpu::Device, queue: &Queue) -> bool {
        if self.settle(gpu) && !self.reserve_pages(gpu, device, queue) {
            return false;
        }
        let whole = !self.discarded;
        self.marks.iter_mut().fold(whole, |ready, (_, rebuilt)| rebuilt.ready(gpu) && ready)
    }

    /// Whether a staged table still has pages to reserve, for lack of space.
    pub(crate) fn unreserved(&self) -> bool {
        self.marks.iter().flat_map(|(_, rebuilt)| &rebuilt.tables).any(|(_, table)| !table.asks.is_empty())
    }

    /// Removes and returns mark `mark`'s staged tables, to publish them.
    pub(crate) fn take(&mut self, mark: usize) -> Option<Rebuilt> {
        let at = self.marks.iter().position(|(m, _)| *m == mark)?;
        Some(self.marks.swap_remove(at).1)
    }

    /// Drops mark `mark`'s staged tables, after it recompiled or was removed.
    pub(crate) fn forget(&mut self, mark: usize, gpu: &mut Inner) {
        if let Some(rebuilt) = self.take(mark) {
            rebuilt.release(gpu);
        }
    }

    /// Unpins every staged table.
    pub(crate) fn release(self, gpu: &mut Inner) {
        for (_, rebuilt) in self.marks {
            rebuilt.release(gpu);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }
}
