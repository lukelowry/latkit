//! Builds one column's table and asks for each page it reads: a field's pages, pages packed in a
//! paged table's order, a sampled column's cursors, or a trace's records.

use super::columns::{ColumnTable, Join, Rewrite, Rows, Stamp, WORDS, found_for, reference_of};
use super::drawing::{Drawing, Holds};
use super::sync::{Inputs, Source, joined};
use super::trace::{Plan, TraceWindow, Window, trace_plan};
use super::trace_fit::{FitPoints, FitRead};
use crate::data::{Column, Field, Log, Page, PageId, Samples, TraceAxis, Values, sides};
use crate::derive::order::Order;
use crate::derive::shapes::PagedShapes;
use crate::expr::compile::{ColumnUse, JoinUse, Program, Words};
use crate::gpu::Inner;
use crate::gpu::arena::{Ask, Content, PageKey, PathPage, path_pieces};
use crate::gpu::packed::{self, Packing};
use crate::gpu::work::Count;
use crate::shader as wgsl;
use crate::stamp::stamp_of;
use crate::{Name, Snapshot};
use rustc_hash::FxHashSet;
use std::ops::Range;
use std::sync::Arc;

/// The derived column a paged table's held rows name their table rows in. Only latkit names
/// derived columns.
pub(super) const HELD_ROWS: &str = "rows";

/// A column descriptor with `flags`, reading no low parts and no join.
pub(super) fn descriptor(flags: u32) -> [u32; WORDS] {
    let mut d = [0; WORDS];
    d[wgsl::COLUMN_FLAGS as usize] = flags;
    d[wgsl::COLUMN_LOW as usize] = wgsl::NONE;
    d[wgsl::COLUMN_JOIN as usize] = wgsl::NONE;
    d
}

/// The cache key of a column of `table` packed in `drawing`'s order: field `field` as `words`.
pub(super) fn packing(drawing: &Drawing, source: &Source<'_>, table: &Name, field: Name, words: Words) -> Packing {
    Packing {
        order: drawing.order.id(),
        origin: source.data.origin(),
        table: table.clone(),
        field,
        derived: false,
        words,
        low: false,
        reads: 0,
    }
}

pub(super) fn stamp(column: &ColumnUse, source: &Source<'_>, inputs: &Inputs<'_>) -> Stamp {
    if let Some(shapes) = source.paged(&column.name).filter(|_| column.derived) {
        return Stamp::Field(shapes.version, shapes.order);
    }
    let Some((data, table)) = source.table_of(column, inputs.all) else { return Stamp::Missing };
    match table.field_named(&column.name) {
        None => Stamp::Missing,
        Some(Field::Sampled(samples, version)) if column.trace => {
            Stamp::Trace(*version, TraceWindow::new(samples, &inputs.window))
        }
        Some(Field::Sampled(samples, version)) => {
            let point = samples.point(Some(inputs.at_of(data)), f64::from_bits(column.lag), column.step);
            Stamp::Sampled(*version, point.frame, point.t.to_bits())
        }
        Some(Field::Reference(reference)) => {
            Stamp::Field(reference.version, inputs.rank_of(column, reference).map_or(0, Order::id))
        }
        Some(field) => Stamp::Field(field.version(), 0),
    }
}

/// Builds one column's table, requesting each page it reads.
pub(super) struct Builder<'g> {
    pub(super) fit_rows: bool,
    pub(super) measure_values: bool,
    fit_reads: Vec<FitPoints>,
    /// The table this column had, which a trace grown in place builds on.
    pub(super) previous: Option<&'g ColumnTable>,
    layout: u64,
    suffix: Option<u32>,
    words: Vec<u32>,
    cursors: Vec<(usize, usize, u32)>,
    asks: Vec<(usize, Ask)>,
    rewrites: Vec<Rewrite>,
    plan: Option<Arc<Plan>>,
    axis: Option<TraceAxis>,
    across: Log<f64>,
    lineage: u64,
    values: [f32; 2],
    points: u32,
    /// The page each page of rows reads, while every row reads only its own page.
    pages: Option<Vec<Option<PageId>>>,
    /// The page each page of rows reads in the table the GPU draws now, which this one replaces,
    /// when that table pins the pages it lists (see `ColumnTable::rewritable`).
    drawn: Option<&'g [Option<PageId>]>,
    read: Option<Column>,
    /// Whether any row read holds a value. Assumed unless the table reads a derived field that holds
    /// none.
    valued: bool,
    gpu: &'g mut Inner,
}

impl<'g> Builder<'g> {
    pub(super) fn new(gpu: &'g mut Inner, drawn: Option<&'g [Option<PageId>]>) -> Builder<'g> {
        Builder {
            fit_rows: false,
            measure_values: true,
            fit_reads: Vec::new(),
            previous: None,
            layout: 0,
            suffix: None,
            words: Vec::new(),
            cursors: Vec::new(),
            asks: Vec::new(),
            rewrites: Vec::new(),
            plan: None,
            axis: None,
            across: Log::default(),
            lineage: 0,
            values: crate::data::NO_EXTENT,
            points: 0,
            pages: Some(Vec::new()),
            drawn,
            read: None,
            valued: true,
            gpu,
        }
    }

    pub(super) fn finish(self, stamp: Stamp, held: u64, descriptor: [u32; WORDS]) -> ColumnTable {
        let Builder {
            fit_rows: _,
            measure_values: _,
            fit_reads,
            previous: _,
            layout,
            suffix,
            words,
            cursors,
            asks,
            rewrites,
            plan,
            axis,
            across,
            lineage,
            values,
            points,
            pages,
            drawn: _,
            read,
            valued,
            gpu: _,
        } = self;
        ColumnTable {
            fit_reads,
            layout,
            suffix,
            stamp,
            generation: 0,
            held,
            descriptor,
            words,
            cursors,
            asks,
            rewrites,
            pins: Vec::new(),
            trace_pins: FxHashSet::default(),
            missing: Vec::new(),
            plan,
            axis,
            across,
            lineage,
            values,
            points,
            pages,
            read,
            valued,
        }
    }

    /// Appends a word for the offset of `page`, page `p` of a column of an unpaged table, read as
    /// `words`. A page written over the one the GPU draws there takes over its block when the
    /// dataset swaps in, so the word holds that block's offset now (see [`Rewrite`]). Any other
    /// page is requested whole. `content` builds the page's upload.
    fn page(&mut self, p: usize, page: &Page, words: Words, low: bool, content: impl FnOnce() -> Content) {
        let (key, need) = (PageKey::of(page.id, words, low), page.values.len() as u32);
        let Some((from, offset, rows)) = self.written_over(p, page, key, need) else {
            return self.push(key, need, content);
        };
        let ask = Ask { key, need, content: Some(content()) };
        self.rewrites.push(Rewrite { at: self.words.len(), from, rows, ask });
        self.words.push(offset);
    }

    /// The page the GPU draws as page `p` of the column, when `page` was written over it and can
    /// take over its block: its key, where its block lies, and the rows written since. `None` when
    /// the page is new to the column or already resident, when it no longer remembers the page it
    /// was written over, or when that page's block is uploading or too small.
    fn written_over(&self, p: usize, page: &Page, key: PageKey, need: u32) -> Option<(PageKey, u32, Vec<Range<u32>>)> {
        let drawn = (*self.drawn?.get(p)?)?;
        if drawn == page.id || self.gpu.arena.holds(key, 0) {
            return None;
        }
        let from = PageKey { page: drawn, ..key };
        let (offset, _) = self.gpu.arena.block_of(from, need)?;
        Some((from, offset, page.rows_since(drawn)?))
    }

    /// Requests page `key`, holding `need` words, whose offset goes to word `at` once it arrives.
    /// Until then the word is `NONE` and the table waits. `content` builds the upload when the
    /// arena lacks the page.
    fn place(&mut self, at: usize, key: PageKey, need: u32, content: impl FnOnce() -> Content) {
        let content = (!self.gpu.arena.holds(key, need)).then(content);
        self.asks.push((at, Ask { key, need, content }));
        self.words[at] = wgsl::NONE;
    }

    /// Appends a word for page `key`'s offset, which [`place`](Builder::place) fills.
    fn push(&mut self, key: PageKey, need: u32, content: impl FnOnce() -> Content) {
        self.words.push(wgsl::NONE);
        let at = self.words.len() - 1;
        self.place(at, key, need, content);
    }

    /// Records `page` as the page the next page of rows reads.
    fn list(&mut self, page: Option<PageId>) {
        if let Some(pages) = &mut self.pages {
            pages.push(page);
        }
    }

    pub(super) fn column(
        &mut self,
        column: &ColumnUse,
        source: &Source<'_>,
        rows: Rows<'_>,
        inputs: &Inputs<'_>,
    ) -> [u32; WORDS] {
        let mut d = descriptor(if matches!(column.words, Words::Bits | Words::Rows) { wgsl::BITS } else { 0 });
        if let Rows::Held(drawing) = rows
            && let Some(shapes) = source.paged(&column.name).filter(|_| column.derived)
        {
            d[wgsl::COLUMN_ROWS as usize] = drawing.live();
            let packing = packing(drawing, source, &source.table.name, column.name.clone(), Words::Path);
            let pointed = |shapes: &Values| shapes.geometry().is_some_and(|geometry| !geometry.coords().is_empty());
            self.valued = shapes.pages.values().any(|page| pointed(&page.shapes)) || shapes.kept.values().any(pointed);
            self.shaped(shapes, drawing, &packing);
            return d;
        }
        let Some((data, table)) = source.table_of(column, inputs.all) else {
            self.pages = None;
            self.valued = !column.derived;
            return d;
        };
        d[wgsl::COLUMN_ROWS as usize] = table.len() as u32;
        let field = table.field_named(&column.name);
        // A row with no place or shape draws nothing, so a derived field that holds none has
        // nothing to ease from. A missing value of the data draws with the theme's look, which a
        // change eases from.
        self.valued = !column.derived
            || match field {
                Some(Field::Values(values, _)) => values.holds_any(),
                Some(_) => true,
                None => false,
            };
        if column.from.is_some() {
            self.read = match field {
                Some(Field::Values(values, _)) => Some(values.clone()),
                Some(Field::Reference(reference)) => Some(reference.rows.clone()),
                _ => None,
            };
        }
        if let Rows::Held(drawing) = rows {
            d[wgsl::COLUMN_ROWS as usize] = drawing.live();
            // A derived field, such as a layout's `x`, shares its table's name, and may share its name
            // with a field of the data.
            let packing = Packing {
                derived: column.derived,
                ..packing(drawing, source, &table.name, column.name.clone(), column.words)
            };
            self.held(column, data, field, drawing, packing, inputs, &mut d);
            return d;
        }
        match field {
            Some(Field::Values(values, _)) if column.words == Words::Codes => {
                let field = (data, &table.name, &column.name);
                for (p, page) in values.pages().iter().enumerate() {
                    self.list(Some(page.id));
                    // Each page is coded once, resident or not, so the dictionary holds its texts.
                    let codes = self.gpu.dictionaries.field(field.0, field.1, field.2).codes(page);
                    self.page(p, page, Words::Codes, false, || Content::Computed(codes.to_vec()));
                }
            }
            Some(Field::Values(values, _)) if column.words == Words::Path => self.path(values),
            Some(Field::Values(values, _)) => {
                values.pages().iter().for_each(|page| self.list(Some(page.id)));
                self.pages(values, column.words, false);
                if column.low {
                    d[wgsl::COLUMN_LOW as usize] = self.words.len() as u32;
                    self.pages(values, column.words, true);
                }
            }
            Some(Field::Reference(reference)) => {
                reference.rows.pages().iter().for_each(|page| self.list(Some(page.id)));
                match inputs.rank_of(column, reference) {
                    // The referenced rows' places in their table's order.
                    Some(order) => {
                        for (p, page) in reference.rows.pages().iter().enumerate() {
                            let id = self.gpu.packed.ranked(page.id, order.id());
                            let key = PageKey::of(id, Words::Bits, false);
                            let need = page.values.len() as u32;
                            self.push(key, need, || packed::ranked_page(reference, p, order));
                        }
                    }
                    None => self.pages(&reference.rows, Words::Bits, false),
                }
            }
            Some(Field::Sampled(samples, _)) if column.trace => {
                let blocks: Vec<(Samples, usize)> =
                    (0..table.len().div_ceil(wgsl::PAGE_ROWS as usize)).map(|b| (samples.clone(), b)).collect();
                self.trace(&mut d, samples, &blocks, &inputs.window);
            }
            Some(Field::Sampled(samples, _)) => {
                let frame = self.sampled(&mut d, column, samples, inputs.at_of(data));
                self.cursors(samples, frame, table.len().div_ceil(wgsl::PAGE_ROWS as usize), |_| true);
            }
            None => self.pages = None,
        }
        d
    }

    /// Sets descriptor `d` to read sampled `column` at axis coordinate `at`, through a cursor per
    /// page of rows. Returns the frame shown there.
    fn sampled(&mut self, d: &mut [u32; WORDS], column: &ColumnUse, samples: &Samples, at: f64) -> Option<u64> {
        self.pages = None;
        d[wgsl::COLUMN_FLAGS as usize] |= wgsl::SAMPLED | if column.step { wgsl::STEP } else { 0 };
        let point = samples.point(Some(at), f64::from_bits(column.lag), column.step);
        d[wgsl::COLUMN_T as usize] = point.t.to_bits();
        point.frame
    }

    /// A paged table's column: one page packed in the table's order per slot, cached under
    /// `packing`.
    #[expect(clippy::too_many_arguments, reason = "one column's pages in its order")]
    fn held(
        &mut self,
        column: &ColumnUse,
        data: &Name,
        field: Option<&Field>,
        drawing: &Drawing,
        packing: Packing,
        inputs: &Inputs<'_>,
        d: &mut [u32; WORDS],
    ) {
        let slots = drawing.slot_count();
        match field {
            Some(Field::Values(values, _)) if column.words == Words::Codes => {
                let field = (packing.table.clone(), packing.field.clone());
                // Each page is coded when asked for, so the dictionary holds its texts.
                self.held_pages(drawing, &packing, Some(values), |gpu, rows| {
                    let mut codes = gpu.dictionaries.field(data, &field.0, &field.1).rows(values, &rows);
                    codes.resize(wgsl::PAGE_ROWS as usize, wgsl::MISSING);
                    Content::Computed(codes)
                });
            }
            Some(Field::Values(values, _)) if column.words == Words::Path => self.held_path(values, drawing, &packing),
            Some(Field::Values(values, _)) => {
                let words = column.words;
                self.held_pages(drawing, &packing, Some(values), |_, rows| packed::values(values, rows, words, false));
                if column.low {
                    d[wgsl::COLUMN_LOW as usize] = self.words.len() as u32;
                    let low = Packing { low: true, ..packing };
                    let listed = self.pages.take();
                    self.held_pages(drawing, &low, Some(values), |_, rows| packed::values(values, rows, words, true));
                    self.pages = listed;
                }
            }
            Some(Field::Reference(reference)) => {
                // Rows no order ranks are the same words however the column reads them.
                let target = inputs.rank_of(column, reference);
                let packing = Packing { reads: target.map_or(0, Order::id), words: Words::Bits, ..packing };
                self.held_pages(drawing, &packing, Some(&reference.rows), |_, rows| {
                    packed::targets(reference, rows, target)
                });
            }
            Some(Field::Sampled(samples, version)) if column.trace => {
                let packing = Packing { reads: samples.lineage(), ..packing };
                let blocks: Vec<(Samples, usize)> = (0..slots)
                    .map(|s| match slot_key(&packing, drawing, s) {
                        None => (Samples::default(), 0),
                        Some((packing, page)) => {
                            (self.gpu.packed.samples(&packing, page, &drawing.rows(s), samples, *version), 0)
                        }
                    })
                    .collect();
                self.trace(d, samples, &blocks, &inputs.window);
            }
            Some(Field::Sampled(samples, _)) => {
                // Held rows read the table's own frames through each one's table row (`low`), so
                // showing another frame packs nothing.
                let frame = self.sampled(d, column, samples, inputs.at_of(data));
                let reads = drawing.reads();
                self.cursors(samples, frame, reads.len(), |page| reads[page]);
                d[wgsl::COLUMN_LOW as usize] = self.words.len() as u32;
                let rows = Packing { field: HELD_ROWS.into(), words: Words::Rows, derived: true, reads: 0, ..packing };
                self.held_pages(drawing, &rows, None, |_, rows| packed::rows(rows));
            }
            None => self.pages = None,
        }
    }

    /// Appends the page of `packing` in each slot of `drawing`, or `NONE` for a free slot. `pack`
    /// gives the content of a page the pool lacks, from the rows the slot holds. The order's pages
    /// are looked up in one pass over the column, and each page of kept rows separately.
    fn held_pages(
        &mut self,
        drawing: &Drawing,
        packing: &Packing,
        source: Option<&Column>,
        pack: impl Fn(&mut Inner, Arc<[u32]>) -> Content,
    ) {
        let slots = drawing.slot_count();
        let pages: Vec<u32> = (0..slots)
            .filter_map(|s| match drawing.holds(s) {
                Holds::Page(page) => Some(page),
                _ => None,
            })
            .collect();
        let mut ids = self.gpu.packed.pages_of(packing, &drawing.order, source, &pages).into_iter();
        for s in 0..slots {
            let id = match drawing.holds(s) {
                Holds::Free => None,
                Holds::Page(_) => ids.next(),
                Holds::Kept(_) => slot_page(&mut self.gpu.packed, packing, drawing, source, s),
            };
            let Some(id) = id else {
                self.words.push(wgsl::NONE);
                self.list(None);
                continue;
            };
            self.list(Some(id));
            let key = PageKey::of(id, packing.words, packing.low);
            let content = if self.gpu.arena.holds(key, wgsl::PAGE_ROWS) {
                None
            } else {
                // Rows count as packed when the page is, which for most is as it uploads: a
                // page asked again before the pool has room for it packs nothing twice.
                let rows = drawing.rows(s);
                let (held, counters) = (rows.len(), self.gpu.packed.counters());
                Some(pack(self.gpu, rows.into()).counted(held, counters))
            };
            self.asks.push((self.words.len(), Ask { key, need: wgsl::PAGE_ROWS, content }));
            self.words.push(wgsl::NONE);
        }
    }

    /// A join's table: a bits column holding, for each of the mark's rows, the row of the other
    /// table with the same id, or with the id its reference names. `join` holds those rows for a
    /// table paged as its data is. It has none when every row reads the row it would without the
    /// join, and then the table is empty: no field reads through it.
    pub(super) fn join(
        &mut self,
        join: Option<&Join>,
        (from, through): JoinUse<'_>,
        program: &Program,
        source: &Source<'_>,
        rows: Rows<'_>,
        all: &[Snapshot],
    ) -> [u32; WORDS] {
        self.pages = None;
        let mut d = descriptor(wgsl::BITS);
        d[wgsl::COLUMN_ROWS as usize] = source.table.len() as u32;
        if let Rows::Held(drawing) = rows {
            d[wgsl::COLUMN_ROWS as usize] = drawing.live();
            let reference = through.and_then(|column| reference_of(program, column, source.table));
            let Some(other) = joined(from, all).filter(|_| through.is_none() || reference.is_some()) else { return d };
            let named = through.map_or("", |column| program.columns[column as usize].name.as_str());
            let field = format!("{}/{}/{named}", from.0, from.1).into();
            let packing = Packing {
                reads: stamp_of((found_for(source.table, reference, Some(other)), other.order)),
                ..packing(drawing, source, &source.table.name, field, Words::Bits)
            };
            let tables: packed::Joined = Arc::new((source.table.clone(), reference.cloned(), other.clone()));
            self.held_pages(drawing, &packing, None, |_, rows| packed::joined(tables.clone(), rows));
            return d;
        }
        let pages = join.and_then(|join| join.rows.as_ref()).map_or(&[][..], |rows| &rows.pages[..]);
        for (id, words) in pages {
            let key = PageKey::of(*id, Words::Bits, false);
            self.push(key, words.len() as u32, || Content::Computed(words.to_vec()));
        }
        d
    }

    /// Appends a word for each page of `column`, a column of an unpaged table, read as `words`.
    fn pages(&mut self, column: &Column, words: Words, low: bool) {
        for (p, page) in column.pages().iter().enumerate() {
            let values = page.values.clone();
            self.page(p, page, words, low, || Content::Values { values, words, low });
        }
    }

    /// A geometry column's table, in the layout `lib/read.wesl` reads: per page, the block of its
    /// row table (each row's first point), where its blocks of points are listed, its point count,
    /// and its row count, followed by those lists. A page's points take as many blocks as they
    /// need.
    fn path(&mut self, column: &Column) {
        let pages = column.pages();
        self.words.resize(wgsl::PATH_PAGE_WORDS as usize * pages.len(), 0);
        for (p, page) in pages.iter().enumerate() {
            self.list(Some(page.id));
            self.path_page(p, page.id, page.values.len() as u32, || page.points(), || path_pieces(&page.values));
        }
    }

    /// A paged table's geometry column: one page of points per slot, cached under `packing`.
    fn held_path(&mut self, column: &Column, drawing: &Drawing, packing: &Packing) {
        self.words.resize(wgsl::PATH_PAGE_WORDS as usize * drawing.slot_count(), 0);
        for s in 0..drawing.slot_count() {
            let Some(id) = slot_page(&mut self.gpu.packed, packing, drawing, Some(column), s) else {
                self.no_path_page(s);
                continue;
            };
            self.list(Some(id));
            let rows = drawing.rows(s);
            let counters = self.gpu.packed.counters();
            let pieces = || {
                counters.add(Count::Packed, rows.len() as u64);
                path_pieces(&column.pick(&rows))
            };
            self.path_page(s, id, rows.len() as u32, || rows_points(column, &rows), pieces);
        }
    }

    /// A paged table's derived shapes, made one page of its order at a time: those of each resident
    /// page, and of its kept rows individually, in pages cached under `packing` by their contents.
    /// A page draws nothing until its shapes are made.
    fn shaped(&mut self, shapes: &PagedShapes, drawing: &Drawing, packing: &Packing) {
        self.words.resize(wgsl::PATH_PAGE_WORDS as usize * drawing.slot_count(), 0);
        let alike = shapes.order == drawing.order.id();
        for s in 0..drawing.slot_count() {
            let page: Option<(PageId, std::borrow::Cow<'_, Values>)> = match drawing.holds(s) {
                Holds::Page(page) if alike => {
                    shapes.pages.get(&page).map(|p| (p.id, std::borrow::Cow::Borrowed(&p.shapes)))
                }
                Holds::Kept(_) if alike => {
                    let places = drawing.places(s);
                    let kept = places.iter().map(|d| Some((shapes.kept.get(d).and_then(Values::geometry)?, 0)));
                    let kept = Values::of_rows(shapes.depth, kept);
                    let packing =
                        Packing { order: stamp_of((packing.order, places, shapes.version)), ..packing.clone() };
                    let id = self.gpu.packed.page(&packing, &drawing.order, None, 0);
                    Some((id, std::borrow::Cow::Owned(kept)))
                }
                _ => None,
            };
            let Some((id, shaped)) = page else {
                self.no_path_page(s);
                continue;
            };
            self.list(Some(id));
            let rows = shaped.len() as u32;
            let counters = self.gpu.packed.counters();
            let pieces = || {
                counters.add(Count::Packed, u64::from(rows));
                path_pieces(&shaped)
            };
            self.path_page(s, id, rows, || shaped.points(), pieces);
        }
    }

    /// Page `p` of a geometry column's table, holding no rows: no row table and no points.
    fn no_path_page(&mut self, p: usize) {
        let per = wgsl::PATH_PAGE_WORDS as usize;
        self.words[per * p..per * (p + 1)].copy_from_slice(&[wgsl::NONE, 0, 0, 0]);
        self.list(None);
    }

    /// Page `p` (`id`, with `rows` rows) of a geometry column's table: its row table, then its
    /// pieces of points, each keyed by its contents, so a rewritten page uploads only the pieces
    /// whose points changed. `pieces` builds them when the GPU lacks one, and `points` counts the
    /// page's points when its pieces are not cached.
    fn path_page(
        &mut self,
        p: usize,
        id: PageId,
        rows: u32,
        points: impl FnOnce() -> usize,
        pieces: impl FnOnce() -> PathPage,
    ) {
        let per = wgsl::PATH_PAGE_WORDS as usize;
        let arena = &self.gpu.arena;
        let known = self.gpu.pieces.of(id);
        let points = known.as_ref().map_or_else(points, |&(_, points)| points);
        self.points += points as u32;
        let kept = known.map(|(keys, _)| keys).filter(|keys| keys.iter().all(|&key| arena.holds(key, 1)));
        let (keys, mut made) = if let Some(keys) = kept {
            (keys, Vec::new())
        } else {
            let PathPage { rows, pieces } = pieces();
            let made: Vec<Vec<u32>> = std::iter::once(rows).chain(pieces).collect();
            let keys: Arc<[PageKey]> = made.iter().map(|words| PageKey::piece(words)).collect();
            self.gpu.pieces.keep(id, keys.clone(), points);
            (keys, made)
        };
        let listed = self.words.len();
        self.words.resize(listed + keys.len() - 1, wgsl::NONE);
        for (piece, &key) in keys.iter().enumerate() {
            let at = if piece == 0 { per * p } else { listed + piece - 1 };
            let words = made.get_mut(piece).map(std::mem::take).unwrap_or_default();
            self.place(at, key, 1, || Content::Computed(words));
        }
        self.words[per * p + 1] = listed as u32;
        self.words[per * p + 2] = points as u32;
        self.words[per * p + 3] = rows;
    }

    /// A direct address plan for the visible trace. The aligned header holds point and row-block
    /// counts, ring capacity, and head. Each block holds one texel per slot: coordinate high/low,
    /// value address, and a word of the rows in that value's page, how many entries the point
    /// reads there, and whether it draws their greatest. Missing points have no address. Page
    /// offsets follow the records; packing resolves cursors after the dataset reserves its pages
    /// together.
    fn trace(&mut self, d: &mut [u32; WORDS], axis: &Samples, blocks: &[(Samples, usize)], window: &Window) {
        self.axis = Some(axis.trace_axis());
        self.pages = None;
        d[wgsl::COLUMN_FLAGS as usize] |= wgsl::SAMPLED;
        self.layout = stamp_of((axis.layout(), blocks.iter().map(|(s, b)| (s.layout(), *b)).collect::<Vec<_>>()));
        let window = TraceWindow::new(axis, window);
        let before = self.previous.filter(|old| {
            old.layout == self.layout
                && (!self.fit_rows || old.fit_reads.len() == blocks.len())
                && matches!(&old.stamp, Stamp::Trace(_, w) if window.extends(w))
        });
        let plan = trace_plan(axis, &window, blocks, before.and_then(|t| t.plan.as_deref()));
        let points = plan.points as usize;
        let prior = before.and_then(|old| old.trace_prefix(&plan, blocks.len()).map(|kept| (old, kept)));
        self.suffix = prior.map(|(_, k)| k);
        let first = self.suffix.unwrap_or(0) as usize;
        let capacity = prior.map_or_else(|| points.max(1).next_power_of_two(), |(old, _)| old.words[2] as usize);
        let stride = if prior.is_some() { points - first } else { capacity };
        self.words.extend([
            plan.points,
            blocks.len() as u32,
            capacity as u32,
            prior.map_or(0, |(old, _)| old.words[3]),
        ]);
        self.words.resize(4 + 4 * stride * blocks.len(), wgsl::NONE);
        let mapped: Vec<_> = (first as u32..plan.points).map(|p| plan.point(p)).collect();
        let mut reads: Vec<Vec<Option<FitRead>>> =
            if self.fit_rows { (0..blocks.len()).map(|_| vec![None; points - first]).collect() } else { Vec::new() };
        let mut across = vec![f64::NAN; points - first];
        self.values = prior.map_or(crate::data::NO_EXTENT, |(old, _)| old.values);
        for (i, drawn) in plan.runs.iter().enumerate() {
            let end = plan.runs.get(i + 1).map_or(points, |next| next.first as usize);
            let start = first.max(drawn.first as usize);
            if start >= end {
                continue;
            }
            let changed = &mapped[start - first..end - first];
            let run = drawn.coordinates(axis, start, changed, &mut across[start - first..end - first]);
            let stored = sides(run.level);
            for (b, (samples, block)) in blocks.iter().enumerate() {
                // A bucket the budget drew whole leaves out the rows interrupted within it.
                let mask = window.quiet.is_some() && run.level > 0 && run.level <= window.level;
                if self.measure_values && !mask {
                    let extent = samples.extent(*block, run.level, run.entries.clone());
                    self.values = crate::data::widen(self.values, extent);
                }
                let mut masked = mask.then(|| super::quiet::box_pages(samples, *block, &run).into_iter());
                for side in 0..stored {
                    let pages = masked
                        .as_mut()
                        .and_then(Iterator::next)
                        .unwrap_or_else(|| samples.pages(*block, run.level, side, run.entries.clone()));
                    if mask && self.measure_values {
                        for (page, held) in &pages {
                            self.values = crate::data::widen(self.values, page.extent(held.clone()));
                        }
                    }
                    let sources: Vec<_> = pages.iter().map(|(page, held)| self.trace_page(page, held.end)).collect();
                    let mut page_index = 0;
                    for (j, mapped) in changed.iter().enumerate() {
                        let point = start + j;
                        // A frame stores one value, which is both its least and its greatest.
                        let Some(p) = mapped.as_ref().filter(|p| p.side.min(stored - 1) == side) else { continue };
                        let entry = p.entries.start;
                        while pages.get(page_index).is_some_and(|(_, held)| held.end <= entry) {
                            page_index += 1;
                        }
                        let Some((page, held)) = pages.get(page_index).filter(|(_, held)| held.contains(&entry)) else {
                            continue;
                        };
                        let x = across[point - first];
                        let hi = x as f32;
                        let count = (p.entries.end.min(held.end) - entry) as u32;
                        let greatest = if p.side == 1 { wgsl::TRACE_GREATEST } else { 0 };
                        let at = 4 + 4 * (b * stride + point - first);
                        self.words[at..at + 4].copy_from_slice(&[
                            hi.to_bits(),
                            ((x - f64::from(hi)) as f32).to_bits(),
                            wgsl::NONE,
                            page.per | count << wgsl::TRACE_COUNT | greatest,
                        ]);
                        let offset = ((entry - page.first) * u64::from(page.per)) as u32;
                        if let Some(block) = reads.get_mut(b) {
                            block[point - first] = Some(FitRead::new(page.clone(), offset, count, p.side == 1));
                        }
                        self.cursors.push((at + 2, sources[page_index], offset));
                    }
                }
            }
        }
        self.plan = Some(Arc::new(plan));
        self.fit_reads = reads
            .into_iter()
            .enumerate()
            .map(|(b, suffix)| {
                let log = prior.map(|(old, _)| old.fit_reads[b].clone()).unwrap_or_default();
                log.with_suffix(first, &suffix)
            })
            .collect();
        self.across = prior.map_or_else(Log::default, |(old, _)| old.across.clone()).with_suffix(first, &across);
        let read: Vec<u64> = blocks.iter().map(|(samples, _)| samples.lineage()).collect();
        self.lineage = crate::stamp::stamp_of((axis.lineage(), read));
    }

    /// Reserves the page through the last needed entry and returns the word its trace cursors reference.
    fn trace_page(&mut self, page: &crate::data::FramePage, end: u64) -> usize {
        let source = self.words.len();
        let key = PageKey::of(page.id, Words::Values, false);
        let need = ((end - page.first) * u64::from(page.per)) as u32;
        self.push(key, need, || Content::Frames(page.clone()));
        source
    }

    /// A cursor for each of `pages` pages of rows, at `frame` and the frame after it. A page that
    /// `read` rejects reads nothing.
    fn cursors(&mut self, samples: &Samples, frame: Option<u64>, pages: usize, read: impl Fn(usize) -> bool) {
        for block in 0..pages {
            let at = self.cursor_words();
            if !read(block) {
                continue;
            }
            for (k, f) in [frame, frame.map(|f| f + 1)].into_iter().enumerate() {
                let Some((page, base)) = f.and_then(|f| samples.cursor(block, f)) else { continue };
                let key = PageKey::of(page.id, Words::Values, false);
                self.cursor(at, k, key, base, page.per, || Content::Frames(page.clone()));
            }
        }
    }

    /// Appends a cursor's six words, as `lib/read.wesl` reads them: the block and word of the
    /// frame shown, the same for the next frame, and both frames' row counts. Each frame reads
    /// nothing until [`cursor`](Builder::cursor) sets it. Returns where the words start.
    fn cursor_words(&mut self) -> usize {
        let at = self.words.len();
        self.words.extend([wgsl::NONE, 0, wgsl::NONE, 0, 0, 0]);
        at
    }

    /// Sets frame `k` (0 the frame shown, 1 the next) of the cursor at `at` to `rows` rows from
    /// word `base` of page `key`, built by `content` when the arena lacks it.
    fn cursor(&mut self, at: usize, k: usize, key: PageKey, base: u32, rows: u32, content: impl FnOnce() -> Content) {
        self.place(at + 2 * k, key, base + rows, content);
        self.words[at + 2 * k + 1] = base;
        self.words[at + 4 + k] = rows;
    }
}

/// The cache key for the page in slot `s` of `drawing`, for a column packed as `packing`: a page of
/// the order by its number, or a page of kept rows by the places it holds. `None` for a free slot.
pub(super) fn slot_key(packing: &Packing, drawing: &Drawing, s: usize) -> Option<(Packing, u32)> {
    match drawing.holds(s) {
        Holds::Free => None,
        Holds::Page(page) => Some((packing.clone(), page)),
        Holds::Kept(_) => Some((kept_packing(packing, drawing.kept_places(s)), 0)),
    }
}

/// The cache key for a page of kept rows at `places` of the order, in a column packed as `packing`.
pub(super) fn kept_packing(packing: &Packing, places: &[u32]) -> Packing {
    Packing { order: stamp_of((packing.order, places)), ..packing.clone() }
}

/// The id of the page of `packing` in slot `s` of `drawing`, packed from `source`: a page of its
/// order, or of its kept rows, each cached until one of its rows is written. `None` if free.
pub(super) fn slot_page(
    packed: &mut crate::gpu::packed::Packed,
    packing: &Packing,
    drawing: &Drawing,
    source: Option<&Column>,
    s: usize,
) -> Option<PageId> {
    match drawing.holds(s) {
        Holds::Free => None,
        Holds::Page(page) => Some(packed.page(packing, &drawing.order, source, page)),
        Holds::Kept(_) => {
            Some(packed.kept(&kept_packing(packing, drawing.kept_places(s)), source, &|| drawing.rows(s)))
        }
    }
}

/// The points that rows `rows` of geometry column `column` take, as shaders read them.
pub(super) fn rows_points(column: &Column, rows: &[u32]) -> usize {
    rows.iter()
        .filter_map(|&r| column.at(r as usize))
        .filter(|(values, i)| values.is_valid(*i))
        .map(|(values, i)| values.geometry().map_or(0, |g| g.row_points(i)))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::super::sync::Tables;
    use super::super::trace::{At, Frames, Point, Shape, plan};
    use super::*;
    use crate::Table;
    use crate::data::{Field, Run};

    #[test]
    fn frames_and_buckets_take_another_fields_sample_color_in_any_shape() {
        let gpu = crate::gpu::testing::gpu();
        let mut inner = gpu.0.lock();
        // Frames a column apart, frames sharing two columns, and buckets.
        for (level, columns) in [(0, 1000), (0, 2), (1, 1000)] {
            let mut samples = Samples::default();
            let run = Run { level, entries: 0..64 };
            let (coordinates, values) = run.sizes(1).unwrap();
            let axis: Vec<_> = (0..coordinates).map(|i| i as f64).collect();
            samples
                .insert(
                    &run,
                    &axis,
                    &vec![1.0; values],
                    1,
                    &vec![
                        crate::BucketInfo { signature: [1; 32], mixed: vec![] };
                        if run.level == 0 { 0 } else { run.len() }
                    ],
                )
                .unwrap();
            let mut tables = Tables::default();
            for measure in [false, true] {
                let mut builder = Builder::new(&mut inner, None);
                builder.measure_values = measure;
                let mut d = descriptor(0);
                builder.trace(
                    &mut d,
                    &samples,
                    &[(samples.clone(), 0)],
                    &Window { frames: Frames::All, columns, most: u64::MAX, steps: 0, quiet: None },
                );
                assert_eq!(builder.values, if measure { [1.0, 1.0] } else { crate::data::NO_EXTENT });
                tables.current.push(builder.finish(Stamp::Missing, 0, d));
            }
            tables.align(0, 1);
            assert!(tables.aligned_ring(0, 0, 0).is_some(), "the trace can always color its own extrema");
            assert!(tables.aligned_ring(0, 0, 1).is_some(), "level {level}, {columns} columns");
        }
    }

    #[test]
    fn grouped_frames_with_different_source_times_cannot_share_a_ring() {
        let gpu = crate::gpu::testing::gpu();
        let mut inner = gpu.0.lock();
        let mut tables = Tables::default();
        for shift in [0.0, 0.125] {
            let mut samples = Samples::default();
            let coords: Vec<_> = (0..64).map(|i| f64::from(i) + if i == 5 { shift } else { 0.0 }).collect();
            samples.insert(&Run { level: 0, entries: 0..64 }, &coords, &[1.0; 64], 1, &[]).unwrap();
            let mut builder = Builder::new(&mut inner, None);
            let mut d = descriptor(0);
            builder.trace(
                &mut d,
                &samples,
                &[(samples.clone(), 0)],
                &Window { frames: Frames::All, columns: 2, most: u64::MAX, steps: 0, quiet: None },
            );
            tables.current.push(builder.finish(Stamp::Missing, 0, d));
        }
        assert_eq!(tables.current[0].plan, tables.current[1].plan);
        assert!(matches!(tables.current[0].plan.as_ref().unwrap().runs[0].shape, Shape::Columns(_)));
        tables.align(0, 1);
        assert!(tables.aligned_ring(0, 0, 1).is_none());
    }

    #[test]
    fn direct_trace_cursors_pack_aligned_across_row_pages_steps_and_buckets() {
        let gpu = crate::gpu::testing::gpu();
        let mut inner = gpu.0.lock();
        for level in [0, 1] {
            let first = 1_u64 << 40;
            let rows = wgsl::PAGE_ROWS as usize + 1;
            let mut samples = Samples::from_frame(first << (3 * level));
            for entries in [first..first + 3, first + 5..first + 7] {
                let run = Run { level, entries };
                let coordinates: Vec<_> = run
                    .entries
                    .clone()
                    .flat_map(|e| {
                        let x = 1e12 + (e - first) as f64 * 0.125;
                        if level == 0 { vec![x] } else { vec![x, x + 0.0625] }
                    })
                    .collect();
                let values: Vec<_> = (0..run.len() * rows * crate::data::sides(level))
                    .map(|i| if i == rows - 1 { f32::NAN } else { i as f32 * 0.25 })
                    .collect();
                samples
                    .insert(
                        &run,
                        &coordinates,
                        &values,
                        rows,
                        &vec![
                            crate::BucketInfo { signature: [1; 32], mixed: vec![] };
                            if run.level == 0 { 0 } else { run.len() }
                        ],
                    )
                    .unwrap();
            }
            for steps in [0, wgsl::STEP_BEFORE, wgsl::STEP_AFTER] {
                let mut builder = Builder::new(&mut inner, None);
                let mut d = descriptor(0);
                builder.trace(
                    &mut d,
                    &samples,
                    &[(samples.clone(), 0), (samples.clone(), 1)],
                    &Window { frames: Frames::All, columns: 1000, most: u64::MAX, steps, quiet: None },
                );
                let mut table = builder.finish(Stamp::Missing, 0, d);
                let mut values = vec![0; 17];
                for (at, ask) in &table.asks {
                    let Some(Content::Frames(page)) = &ask.content else { panic!("fresh sample page") };
                    table.words[*at] = values.len() as u32;
                    page.read(|v| values.extend(v.iter().map(|v| v.to_bits())));
                }
                let plan = table.plan.clone().unwrap();
                // A preceding odd-sized table exercises both descriptor and body padding.
                let mut prefix = Builder::new(&mut inner, None);
                prefix.words.extend([1, 2, 3]);
                let mut tables = Tables::default();
                tables.current = vec![prefix.finish(Stamp::Missing, 0, descriptor(0)), table];
                let mut packed = vec![0; 16];
                tables.pack(16, &mut packed);
                assert_eq!(packed.len(), 16 + tables.len());
                let base = packed[16 + WORDS + wgsl::COLUMN_TABLE as usize] as usize;
                assert_eq!(
                    tables.trace_layout(16, 1),
                    Some([base as u32 + 4, packed[base], packed[base + 1], packed[base + 2], packed[base + 3]])
                );
                assert_eq!(base % 4, 0);
                for row in [0, rows - 1] {
                    for point in 0..plan.points {
                        let at = base
                            + 4
                            + 4 * ((row / wgsl::PAGE_ROWS as usize) * packed[base + 2] as usize + point as usize);
                        let cursor = &packed[at..at + 4];
                        let Some(Point { run, at: At::Entry(across, which), entries, side }) = plan.point(point) else {
                            assert_eq!(cursor[2], wgsl::NONE);
                            continue;
                        };
                        let level = plan.runs[run].run.level;
                        let x = f64::from(f32::from_bits(cursor[0])) + f64::from(f32::from_bits(cursor[1]));
                        assert_eq!(x, samples.coordinate(level, across, u32::from(which)).unwrap());
                        let (_, expected) = samples.read(&Run { level, entries }, &[row]);
                        let value = f32::from_bits(values[cursor[2] as usize + row % wgsl::PAGE_ROWS as usize]);
                        assert!(value == expected[side] || (value.is_nan() && expected[side].is_nan()));
                        assert!(row % (wgsl::PAGE_ROWS as usize) < (cursor[3] & wgsl::TRACE_ROWS) as usize);
                    }
                }
            }
        }
    }

    #[test]
    fn moving_trace_windows_keep_records_through_wrap_and_growth() {
        let gpu = crate::gpu::testing::gpu();
        let mut inner = gpu.0.lock();
        let rows = wgsl::PAGE_ROWS as usize + 1;
        let coordinates: Vec<_> = (0..64).map(f64::from).collect();
        let values: Vec<_> = (0..64 * rows).map(|i| i as f32).collect();
        let mut samples = Samples::default();
        samples.append(&coordinates, &Values::from(values), rows).unwrap();
        for steps in [0, wgsl::STEP_BEFORE, wgsl::STEP_AFTER] {
            let mut before: Option<ColumnTable> = None;
            let mut previous = Vec::new();
            for (i, across) in
                [[4.0, 27.0], [5.0, 28.0], [13.0, 36.0], [0.0, 10.0], [0.0, 63.0], [50.0, 63.0], [0.0, 8.0]]
                    .into_iter()
                    .enumerate()
            {
                let mut builder = Builder::new(&mut inner, None);
                let mut descriptor = descriptor(0);
                builder.trace(
                    &mut descriptor,
                    &samples,
                    &[(samples.clone(), 0), (samples.clone(), 1)],
                    &Window { frames: Frames::Across(across), columns: 1000, most: u64::MAX, steps, quiet: None },
                );
                let mut table = builder.finish(Stamp::Missing, 0, descriptor);
                if let Some(old) = &before {
                    table.retain_trace(old);
                }
                let mut contents = vec![0; 17];
                for (at, ask) in &table.asks {
                    let Some(Content::Frames(page)) = &ask.content else { panic!("sample page") };
                    table.words[*at] = contents.len() as u32;
                    page.read(|v| contents.extend(v.iter().map(|v| v.to_bits())));
                }
                let mut tables = Tables::default();
                tables.current = vec![table];
                let mut packed = Vec::new();
                tables.pack(0, &mut packed);
                let [base, points, blocks, capacity, head] = tables.trace_layout(0, 0).unwrap();
                assert_eq!(blocks, 2);
                let plan = tables.plan().unwrap();
                for row in [0, rows - 1] {
                    for point in 0..points {
                        let at = base as usize
                            + 4 * ((row / wgsl::PAGE_ROWS as usize) * capacity as usize
                                + ((head + point) & (capacity - 1)) as usize);
                        let cursor = &packed[at..at + 4];
                        let Some(Point { run, at: At::Entry(across, which), entries, side }) = plan.point(point) else {
                            assert_eq!(cursor[2], wgsl::NONE);
                            continue;
                        };
                        let level = plan.runs[run].run.level;
                        let x = f64::from(f32::from_bits(cursor[0])) + f64::from(f32::from_bits(cursor[1]));
                        assert_eq!(x, samples.coordinate(level, across, u32::from(which)).unwrap());
                        let (_, expected) = samples.read(&Run { level, entries }, &[row]);
                        let value = f32::from_bits(contents[cursor[2] as usize + row % wgsl::PAGE_ROWS as usize]);
                        assert_eq!(value, expected[side]);
                    }
                }
                if i == 1 {
                    assert_ne!(head, 0, "the window advanced inside its existing allocation");
                    let changed = previous.iter().zip(&packed).filter(|(a, b)| a != b).count();
                    assert!(changed <= 32, "only the new records and header change, not the whole window: {changed}");
                }
                previous = packed;
                before = tables.current.pop();
            }
        }
    }

    #[test]
    fn past_its_budget_a_line_of_x_and_y_draws_each_bucket_from_both_fields_least_to_their_greatest() {
        // 4,096 frames of two fields, which a budget of 64 entries reads as buckets of 64 frames.
        let frames = 4096_usize;
        let at: Vec<f64> = (0..frames).map(|f| f as f64).collect();
        let wave = |shift: usize| (0..frames).map(|f| (((f + shift) * 7919) % 1000) as f64).collect::<Vec<_>>();
        let data = crate::Data::new("d");
        let bus = Table::new("Bus", crate::Ids::count(1));
        let patch =
            crate::Patch::new().axis("time", "s").replace(bus).append("Bus", at, [("x", wave(0)), ("y", wave(1))]);
        data.apply(patch).expect("valid");
        let data = data.snapshot();
        let samples = |name: &str| match data.table("Bus").and_then(|t| t.field_named(name)) {
            Some(Field::Sampled(samples, _)) => samples.clone(),
            _ => panic!("a sampled field"),
        };
        let (x, y) = (samples("x"), samples("y"));
        let window =
            Window { frames: Frames::Until(f64::INFINITY), columns: u32::MAX, most: 64, steps: 0, quiet: None };
        let drawn = plan(&y, &window, &[]);
        assert!(drawn.runs.iter().all(|d| d.run.level == 2 && d.shape == Shape::Boxes), "{:?}", drawn.runs);
        assert_eq!(drawn.runs.iter().map(|d| d.run.len()).sum::<usize>(), 64, "within the budget");
        let points: Vec<_> = (0..4).filter_map(|p| drawn.point(p)).map(|p| (p.entries, p.side)).collect();
        assert_eq!(points, [(0..1, 0), (0..1, 1), (1..2, 0), (1..2, 1)], "each bucket's least, then its greatest");
        let gpu = crate::gpu::testing::gpu();
        let mut inner = gpu.0.lock();
        let mut tables = Tables::default();
        for samples in [&y, &x] {
            let mut builder = Builder::new(&mut inner, None);
            let mut d = descriptor(0);
            builder.trace(&mut d, samples, &[(samples.clone(), 0)], &window);
            tables.current.push(builder.finish(Stamp::Missing, 0, d));
        }
        tables.align(0, 1);
        assert!(tables.aligned_ring(0, 0, 1).is_some(), "the two fields' least and greatest are a box's corners");
    }
}
