//! One column of a mark on the GPU: its descriptor, its page table or cursors, the pages it reads,
//! and the inputs it was built from. A join's table lists the rows another table holds for the
//! mark's rows.

use super::drawing::Drawing;
use super::trace::{Plan, TraceWindow};
use super::trace_fit::FitPoints;
use crate::data::{Column, Field, Inverse, Log, PageId, Reference, TraceAxis, Version};
use crate::expr::compile::{JoinUse, Program};
use crate::gpu::Inner;
use crate::gpu::arena::{Ask, PageKey};
use crate::gpu::work::Queue;
use crate::shader as wgsl;
use crate::{Name, Table};
use rustc_hash::FxHashSet;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

pub(super) const WORDS: usize = wgsl::COLUMN_WORDS as usize;

/// The inputs one column's table was built from. When they change, the table is rebuilt.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Stamp {
    Missing,
    /// A field's version, and the id of the order it depends on: the order of a reference's target
    /// table, or the order paged shapes were made in. Otherwise 0.
    Field(Version, u64),
    Sampled(Version, Option<u64>, u32),
    Trace(Version, TraceWindow),
    Join(Built),
}

/// How a mark's columns of its own table page its rows: by the data's pages, or by its drawing's
/// slots, one page of the order per slot.
#[derive(Clone, Copy)]
pub(crate) enum Rows<'a> {
    Own,
    Held(&'a Drawing),
}

impl Rows<'_> {
    /// A stamp of how it pages rows: 0 for the data's own pages.
    pub(super) fn stamp(self) -> u64 {
        match self {
            Rows::Own => 0,
            Rows::Held(drawing) => drawing.layout(),
        }
    }

    /// The row block holding table row `row`: its page of the data, or the slot a drawing holds it
    /// in. `None` for a row the drawing does not hold.
    pub(super) fn block(self, row: u32) -> Option<u32> {
        match self {
            Rows::Own => Some(row >> wgsl::PAGE_BITS),
            Rows::Held(drawing) => drawing.held_row(row).map(|held| held >> wgsl::PAGE_BITS),
        }
    }
}

/// A page written over the page a column reads now, which the GPU holds. When the column's dataset
/// swaps in, the page takes that page's block and uploads only the rows written, so it needs no
/// block of its own and the word naming it never changes. Until then the table it replaces keeps
/// drawing the block as it was. If a table outside the swap pins the block by then, `ask` reserves
/// the page whole instead.
pub(super) struct Rewrite {
    /// The word of the table that holds the block's offset.
    pub(super) at: usize,
    /// The page written over.
    pub(super) from: PageKey,
    /// The rows written since `from`, as ascending runs of offsets into the page.
    pub(super) rows: Vec<Range<u32>>,
    /// The page, with its whole content.
    pub(super) ask: Ask,
}

/// One column on the GPU: its descriptor (whose table offsets are relative to `words`), its page
/// table or cursors in `words`, and the pages it reads. Until its dataset reserves them, `asks`
/// lists the pages it needs, each with the word that receives its offset. After that, `pins` lists
/// its pinned pages, and `missing` the words still waiting for an offset. `rewrites` lists the
/// pages that take over a block when the table swaps in. They wait for nothing.
pub(super) struct ColumnTable {
    /// The layout of the samples its trace reads (see `Samples::layout`), and when the trace grew
    /// in place, its first point not drawn before.
    pub(super) layout: u64,
    pub(super) suffix: Option<u32>,
    pub(super) stamp: Stamp,
    /// Publication that last replaced this column, independent of changes to other columns.
    pub(super) generation: u64,
    /// How it pages its rows: 0 for the data's pages, otherwise the stamp of its drawing's slots.
    pub(super) held: u64,
    pub(super) descriptor: [u32; WORDS],
    pub(super) words: Vec<u32>,
    /// Direct cursors patched when packing: destination word, page-offset word, offset in page.
    pub(super) cursors: Vec<(usize, usize, u32)>,
    pub(super) asks: Vec<(usize, Ask)>,
    pub(super) rewrites: Vec<Rewrite>,
    pub(super) pins: Vec<PageKey>,
    /// The pages its trace pins, kept as the trace grows.
    pub(super) trace_pins: FxHashSet<PageKey>,
    /// Words waiting for a page's offset: the word, the page, and the words the page must hold.
    pub(super) missing: Vec<(usize, PageKey, u32)>,
    /// What a traced column draws, shared with the probes that decode against it.
    pub(super) plan: Option<Arc<Plan>>,
    pub(super) axis: Option<TraceAxis>,
    /// Where each point of a traced column's plan draws on the axis, NaN where it breaks the line,
    /// and the lineage of the samples it reads (see `Samples::lineage`).
    pub(super) across: Log<f64>,
    pub(super) lineage: u64,
    /// The least and greatest value a traced column draws, `NO_EXTENT` if it draws none.
    pub(super) values: [f32; 2],
    /// CPU cursors in logical point order, only for traces with row-dependent bounds or fills.
    pub(super) fit_reads: Vec<FitPoints>,
    /// The most points a geometry column's paths take.
    pub(super) points: u32,
    /// For a column whose rows each read their own page, the page each page of rows reads. `None`
    /// where any change affects every row (cursors, traces, joins).
    pub(super) pages: Option<Vec<Option<PageId>>>,
    /// For a field of another table, the column it pages, which tells the rows written between
    /// this table and the one it replaces.
    pub(super) read: Option<Column>,
    /// Whether any row it reads holds a value. False only for a derived field that holds none, such
    /// as places before a layout lands: its rows draw nothing, so the table that replaces it gives
    /// them their first values, with nothing to ease from.
    pub(super) valued: bool,
}

impl ColumnTable {
    /// How many points of its trace `next` draws as they are, where `next` extends it in place: in
    /// the same ring, which holds all its points.
    pub(super) fn trace_prefix(&self, next: &Plan, blocks: usize) -> Option<u32> {
        let prior = self.plan.as_ref()?;
        let last = &prior.runs.last()?.run;
        let extended = &next.runs.get(prior.runs.len() - 1)?.run;
        let kept = next.prefix(prior);
        (kept > 0
            && kept.saturating_add(2) >= self.words[0]
            && last.level == extended.level
            && last.entries.start == extended.entries.start
            && last.entries.end <= extended.entries.end
            && next.points <= self.words[2]
            && self.words[1] as usize == blocks)
            .then_some(kept)
    }

    /// Whether the pages it lists are the ones it pins, one per page of its table's rows: a column
    /// of an unpaged table's values, or of references to one. A page written over one of them can
    /// take over its block. A drawing's slots hold other rows, and references into a paged table
    /// pin pages of ranks.
    pub(super) fn rewritable(&self) -> bool {
        self.held == 0 && matches!(self.stamp, Stamp::Field(_, 0))
    }

    /// Moves each page it rewrites into the block of the page that page was written over, as the
    /// table swaps in. The block's pin passes to this table.
    pub(super) fn rewrite(&mut self, gpu: &mut Inner, queue: &Queue) {
        let rewrites = std::mem::take(&mut self.rewrites);
        gpu.arena.rewrite(queue, rewrites.iter().map(|rewrite| (rewrite.from, &rewrite.rows[..], &rewrite.ask)));
        self.pins.extend(rewrites.iter().map(|rewrite| rewrite.ask.key));
    }

    /// Releases the pins of this table, which `next` replaced. A page of rows that `next` reads
    /// another version of is freed, since nothing reads this version again, and so are a join's
    /// rows. Any other page stays cached. A page rewritten in place is no longer in the pool under
    /// its old key, so releasing it does nothing.
    pub(super) fn retire(&self, next: &ColumnTable, gpu: &mut Inner) {
        let superseded: FxHashSet<PageId> = match (&self.pages, &next.pages) {
            (Some(pages), Some(now)) if self.rewritable() && next.rewritable() => pages
                .iter()
                .enumerate()
                .filter_map(|(p, page)| page.filter(|page| now.get(p) != Some(&Some(*page))))
                .collect(),
            _ => FxHashSet::default(),
        };
        // A join's rows are pages of its own, made when its tables' rows last changed.
        let join = self.held == 0 && matches!(self.stamp, Stamp::Join(..));
        for &key in &self.pins {
            if join || superseded.contains(&key.page) { gpu.arena.discard(key) } else { gpu.arena.unpin(key) }
        }
    }

    /// Keep overlapping trace records at their previous physical positions. The logical
    /// window moves through a power-of-two ring; unused records are unreachable and pin no
    /// pages. Packing can then upload only changed texels instead of shifting the window.
    pub(super) fn retain_trace(&mut self, before: &Self) {
        if self.suffix.is_some() {
            return;
        }
        let (Some(plan), Some(old)) = (&self.plan, &before.plan) else { return };
        let (points, rows, capacity) = (self.words[0], self.words[1], self.words[2]);
        let kept = capacity.max(before.words[2]);
        let mask = kept - 1;
        let head = if kept == before.words[2] {
            let first = plan.key(0).and_then(|key| (0..old.points).find(|&p| old.key(p) == Some(key)).map(|p| (0, p)));
            let anchor = first
                .or_else(|| old.key(0).and_then(|key| (0..points).find(|&p| plan.key(p) == Some(key)).map(|p| (p, 0))));
            anchor.map_or(before.words[3], |(new, old)| before.words[3].wrapping_add(old).wrapping_sub(new) & mask)
        } else {
            0
        };
        let end = 4 + 4 * (rows * kept) as usize;
        let source = 4 + 4 * (rows * capacity) as usize;
        let shift = end - source;
        let mut words = vec![wgsl::NONE; end];
        if kept == before.words[2] {
            let common = 4 + 4 * (rows.min(before.words[1]) * kept) as usize;
            words[4..common].copy_from_slice(&before.words[4..common]);
            // Inactive slots retain the exact bytes last packed, including resolved cursors.
            // They need no live page reservation because the visible range cannot read them.
            for &(destination, source, offset) in &before.cursors {
                if destination < common {
                    let page = before.words[source];
                    words[destination] = if page == wgsl::NONE { wgsl::NONE } else { page + offset };
                }
            }
        }
        words[..4].copy_from_slice(&[points, rows, kept, head]);
        let physical = |at: usize| {
            let record = (at - 4) / 4;
            let (row, point) = (record / capacity as usize, record % capacity as usize);
            4 + 4 * (row * kept as usize + ((head as usize + point) & mask as usize)) + (at - 4) % 4
        };
        for row in 0..rows as usize {
            for point in 0..points as usize {
                let from = 4 + 4 * (row * capacity as usize + point);
                let to = physical(from);
                words[to..to + 4].copy_from_slice(&self.words[from..from + 4]);
            }
        }
        words.extend_from_slice(&self.words[source..]);
        for (destination, source, _) in &mut self.cursors {
            *destination = physical(*destination);
            *source += shift;
        }
        for (at, _) in &mut self.asks {
            *at += shift;
        }
        self.words = words;
    }

    /// Fills in the offsets of waiting pages that have arrived. Returns whether none is still
    /// waiting.
    pub(super) fn resolve(&mut self, gpu: &Inner) -> bool {
        let words = &mut self.words;
        self.missing.retain(|&(at, key, need)| match gpu.arena.offset(key, need) {
            Some(offset) => {
                words[at] = offset;
                false
            }
            None => true,
        });
        self.missing.is_empty()
    }

    /// Writes the page offsets its words wait for. A trace that grew in place takes the ring and
    /// the pins of `before`, the table it replaces, and writes its new points into the ring. With
    /// `freeze`, `before` keeps its own.
    pub(super) fn finish_trace(&mut self, before: Option<&mut Self>, freeze: bool, gpu: &mut Inner) {
        if self.plan.is_none() {
            return;
        }
        for (to, source, offset) in self.cursors.drain(..) {
            self.words[to] = match self.words[source] {
                wgsl::NONE => wgsl::NONE,
                base => base + offset,
            };
        }
        let [points, rows, capacity, head] = self.words[..4].try_into().expect("trace header");
        if let Some(first) = self.suffix {
            let old = before.expect("extension of the published table");
            let mut ring = if freeze { old.words.clone() } else { std::mem::take(&mut old.words) };
            let mask = capacity - 1;
            let n = points - first;
            for row in 0..rows {
                for p in first..points {
                    let to = 4 + 4 * (row * capacity + ((head + p) & mask)) as usize;
                    let from = 4 + 4 * (row * n + p - first) as usize;
                    ring[to..to + 4].copy_from_slice(&self.words[from..from + 4]);
                }
            }
            ring[..4].copy_from_slice(&self.words[..4]);
            self.words = ring;
            let mut inherited = if freeze {
                for &key in &old.pins {
                    gpu.arena.pin(key);
                }
                old.pins.clone()
            } else {
                std::mem::take(&mut old.pins)
            };
            self.trace_pins = if freeze { old.trace_pins.clone() } else { std::mem::take(&mut old.trace_pins) };
            for key in self.pins.drain(..) {
                if self.trace_pins.insert(key) {
                    inherited.push(key);
                } else {
                    gpu.arena.unpin(key);
                }
            }
            self.pins = inherited;
        } else {
            self.pins.retain(|&key| {
                if self.trace_pins.insert(key) {
                    true
                } else {
                    gpu.arena.unpin(key);
                    false
                }
            });
        }
        self.words.truncate(4 + 4 * (rows * capacity) as usize);
    }
}

/// Rows of the mark's table joined by id to rows of another table: by their own ids, or by the
/// ids a reference field of theirs names.
pub(super) struct Join {
    pub(super) from: (Name, Name),
    /// The program column of the reference whose ids find the rows, or `None` for the rows' own.
    pub(super) through: Option<u32>,
    /// What the rows were found for (see [`found_for`]).
    pub(super) built: Built,
    /// Each row's row of the other table. `None` when every row reads the row it would without
    /// the join: its own, where the tables list the same ids in the same order, or the row its
    /// reference names. Such a join needs no table on the GPU.
    pub(super) rows: Option<JoinRows>,
}

/// What a join's rows are found for: the rows of the mark's table and of the other table, and the
/// ids of the reference they are found through.
pub(super) type Built = (Version, Version, Option<Version>);

/// What the join of `table`'s rows to `other`'s is found for. Without `other`, no row reads any.
pub(super) fn found_for(table: &Table, reference: Option<&Reference>, other: Option<&Table>) -> Built {
    (table.structure, other.map_or(table.structure, |other| other.structure), reference.map(|r| r.version))
}

/// The reference field of `table` whose rows program column `column` holds.
pub(super) fn reference_of<'a>(program: &Program, column: u32, table: &'a Table) -> Option<&'a Reference> {
    match table.field_named(&program.columns.get(column as usize)?.name)? {
        Field::Reference(reference) => Some(reference),
        _ => None,
    }
}

/// A join whose rows read other rows than their own.
#[derive(Default)]
pub(super) struct JoinRows {
    /// The other table's row for each row, in pages of rows. `NONE` where no row has the id.
    pub(super) pages: Vec<(PageId, Arc<[u32]>)>,
    /// The rows reading each row of the other table, listed when a write there first asks.
    naming: OnceLock<Inverse>,
}

impl JoinRows {
    pub(super) fn naming(&self) -> &Inverse {
        self.naming.get_or_init(|| {
            let rows: Vec<u32> = self.pages.iter().flat_map(|(_, rows)| rows.iter().copied()).collect();
            Inverse::new(&rows)
        })
    }
}

impl Join {
    /// The join of `table`'s rows to the rows of `other` with the same ids, or with `reference`,
    /// with the ids it names. Without `other`, no row reads any.
    pub(super) fn of(
        (from, through): JoinUse<'_>,
        table: &Table,
        reference: Option<&Reference>,
        other: Option<&Table>,
    ) -> Join {
        let built = found_for(table, reference, other);
        let join = |rows| Join { from: from.clone(), through, built, rows };
        let Some(other) = other else { return join(Some(JoinRows::default())) };
        let rows: Vec<u32> = (0..table.len())
            .map(|r| table.join_key(r, reference).and_then(|key| other.row(key)).map_or(wgsl::NONE, |row| row as u32))
            .collect();
        let alike = match reference {
            Some(reference) => rows == reference.targets(),
            None => other.len() == rows.len() && rows.iter().enumerate().all(|(r, &o)| o == r as u32),
        };
        if alike {
            return join(None);
        }
        let pages = rows.chunks(wgsl::PAGE_ROWS as usize).map(|chunk| (PageId::next(), Arc::from(chunk))).collect();
        join(Some(JoinRows { pages, naming: OnceLock::new() }))
    }
}
