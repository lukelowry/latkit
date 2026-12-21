//! A mark's columns on the GPU. Each column the program reads gets a descriptor and a page table of
//! arena offsets. A sampled column instead gets a cursor per page of rows at the shown coordinate.
//!
//! An unpaged table's rows are paged as its data is, and its columns read the data's pages. A paged
//! table's rows are paged by slot, one page of its order per slot. Its columns read pages packed in
//! that order, cached on the GPU by what they were packed from. Its sampled columns instead read the
//! table's own frames through each held row's row in the table, so showing another frame packs
//! nothing. A reference column to a paged table holds the referenced rows' places in that table's
//! order.
//!
//! A column a line traces holds only what is in view: runs of entries, as raw frames while there
//! are at most two per pixel column, otherwise as each pixel column's least and greatest value,
//! read from entries of the level of detail that fits in a column. Where the samples lack those,
//! coarser buckets are shown as placeholders, or else the finer ones available. Each visible point
//! holds its coordinate and a direct value cursor per page of rows.
//!
//! Only columns whose inputs changed are rebuilt, once each. Moving the shown coordinate rebuilds
//! only sampled columns' cursors, and a paged table rebuilds only where its marks' resident pages
//! changed. Rebuilt tables are staged together with those of every other mark of the dataset. The
//! dataset reserves every page they read all at once, or none and waits for space. Once every page
//! has arrived, the view swaps them all in, so a data version, and what a camera move draws, appear
//! complete. Staged tables are rebuilt while they wait only if their inputs change again. A rebuilt
//! column that lists pages reports which pages of rows read changed pages, so only those rows
//! evaluate again. While a mark eases, its geometry column keeps the table it had when the
//! transition began, packed after the rest, so paths morph from it.
//!
//! A page of an unpaged table that was written over the page a column reads now is not uploaded
//! again. When the dataset swaps in, the page takes the block of the page it was written over, and
//! only the rows written upload (see `columns::Rewrite`). Its offset stays, so the column's page table
//! does not change. A page the swap replaces otherwise is freed, since no table reads that version
//! again.
//!
//! This module holds a mark's tables and swaps them in. One column's table is in `columns.rs`,
//! `pages.rs` builds it, `staged.rs` holds rebuilt tables until their pages arrive, and `trace.rs`
//! plans what a trace draws.

use super::columns::{ColumnTable, Join, Rows, Stamp, WORDS, found_for, reference_of};
use super::pages::{Builder, stamp};
use super::staged::Rebuilt;
use super::trace::{Course, Plan, Window};
use super::trace_fit::FitPoints;
use crate::data::{Inverse, Reference, Runs, Version};
use crate::derive::order::Order;
use crate::derive::shapes::PagedShapes;
use crate::derive::{Beside, Derivations};
use crate::expr::compile::{ColumnUse, JoinUse, Program, Reads, Words};
use crate::gpu::Inner;
use crate::gpu::arena::PageKey;
use crate::gpu::work::Queue;
use crate::scene::mark::Style;
use crate::shader as wgsl;
use crate::stamp::stamp_of;
use crate::{Name, Snapshot, Table};
use rustc_hash::FxHashMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Alignment {
    history: [u64; 2],
    points: usize,
}

/// The column tables a mark's program reads: one per program column, then one per join.
#[derive(Default)]
pub(crate) struct Tables {
    pub(super) current: Vec<ColumnTable>,
    /// Each traced column read point by point beside the trace, a separate field its color maps or
    /// the field a line of `[x, y]` draws across the plot, and how many of its leading points have
    /// the timestamps of the trace's. Rechecked from the first rewritten point when either live
    /// trace grows.
    aligned: FxHashMap<u32, Alignment>,
    /// The geometry column's table before it was last rebuilt, kept while the mark eases from it.
    frozen: Option<ColumnTable>,
    joins: Vec<Join>,
    synced: bool,
    /// The row structure of the table last synced. A program that reads no columns tracks only
    /// this.
    structure: Option<Version>,
    /// Incremented whenever a table is swapped in.
    generation: u64,
}

/// What publishing rebuilt tables changed. Bit `i` of `columns` is set for each program column
/// whose table changed. Bit `i` of `data` is set for each whose data changed, not only its paging,
/// and of `valued` for each of those that held a value in some row before: a derived column that
/// held none, such as places before a layout lands, changes without anything to ease from. `blocks`
/// lists the row blocks whose pages changed, or is `None` when every row changed.
pub(crate) struct Published {
    pub(crate) columns: u64,
    pub(crate) data: u64,
    pub(crate) valued: u64,
    pub(crate) blocks: Option<Vec<u32>>,
}

/// A mark's own dataset and table, the tables derived beside it, and, for a paged table, the shapes
/// made one page of its order at a time, keyed by the field each is written as.
pub(crate) struct Source<'a> {
    pub(crate) data: &'a Snapshot,
    pub(crate) table: &'a Table,
    pub(crate) derived: Beside<'a>,
    pub(crate) paged: Vec<(Name, &'a PagedShapes)>,
}

impl<'a> Source<'a> {
    /// The source of a mark drawing `style`'s table: its dataset among `all`, and the tables
    /// `derived` holds beside it, without paged shapes, which only syncing reads. `None` until the
    /// dataset has the table.
    pub(crate) fn of(style: &Style, all: &'a [Snapshot], derived: &'a Derivations) -> Option<Source<'a>> {
        let data = all.iter().find(|d| *d.name() == style.data)?;
        let table = data.table(&style.table)?;
        Some(Source { data, table, derived: derived.beside(&style.data, &style.table), paged: Vec::new() })
    }

    /// The shapes written as field `name`, made one page of the drawn order at a time.
    pub(super) fn paged(&self, name: &Name) -> Option<&'a PagedShapes> {
        self.paged.iter().find(|(field, _)| field == name).map(|&(_, shapes)| shapes)
    }

    /// The dataset and table `column` reads: the mark's own, another one among `all` joined by id,
    /// or the derived table beside the mark's own that holds the field.
    pub(crate) fn table_of(&self, column: &ColumnUse, all: &'a [Snapshot]) -> Option<(&'a Name, &'a Table)> {
        if column.derived {
            let mut beside = self.derived.iter().flatten();
            let table = beside.find(|t| t.field_named(&column.name).is_some()).copied().or(self.derived[0])?;
            return Some((self.data.name(), table));
        }
        match &column.from {
            None => Some((self.data.name(), self.table)),
            Some((data, table)) => {
                let data = all.iter().find(|d| d.name() == data)?;
                Some((data.name(), data.table(table)?))
            }
        }
    }
}

/// What a sync reads besides the mark's own rows: every dataset, the shown coordinate, the tile
/// sets, which say what coordinate a tiled dataset shows meanwhile, the trace window, and the
/// order of each paged table in the mark's dataset.
pub(crate) struct Inputs<'a> {
    pub(super) fit_rows: bool,
    pub(super) bounds: [u32; 2],
    pub(crate) all: &'a [Snapshot],
    pub(crate) at: f64,
    pub(crate) tiles: &'a crate::tiles::TileSets,
    pub(crate) window: Window,
    pub(crate) orders: &'a [(Name, Order)],
}

impl Inputs<'_> {
    /// The coordinate sampled fields of dataset `data` are read at.
    pub(super) fn at_of(&self, data: &Name) -> f64 {
        self.tiles.shown(data, self.at)
    }

    /// The order of table `table` in the mark's dataset, if that table is paged.
    fn order_of(&self, table: &Name) -> Option<&Order> {
        self.orders.iter().find(|(name, _)| name == table).map(|(_, order)| order)
    }

    /// The order `column` gives the rows of `reference` their places in: that of the referenced
    /// table, when it is paged and the column reads places (`Words::Bits`) for a mark of the
    /// reference's own table. `None` for the rows as their table lists them.
    pub(super) fn rank_of(&self, column: &ColumnUse, reference: &Reference) -> Option<&Order> {
        self.order_of(&reference.to).filter(|_| column.from.is_none() && column.words == Words::Bits)
    }
}

/// One column a program reads: a field, or the rows a join maps to.
pub(super) enum Use<'a> {
    Field { column: &'a ColumnUse, join: u32 },
    Join(JoinUse<'a>),
}

impl Tables {
    /// Rebuilds the tables whose inputs changed, for `source` paged as `rows`, with `inputs`.
    /// Changes are measured against the `staged` tables if any, otherwise the current ones. Each
    /// table is built once and requests its pages. `None` when nothing changed.
    pub(crate) fn rebuild(
        &mut self,
        program: &Program,
        source: &Source<'_>,
        rows: Rows<'_>,
        inputs: &Inputs<'_>,
        staged: Option<&Rebuilt>,
        gpu: &mut Inner,
    ) -> Option<Rebuilt> {
        let joins = joins(program);
        // Each join's rows, when the mark's rows are paged as its data is. A drawing holds the rows
        // in its own order, and packs each join's rows in that order instead.
        let built: Vec<usize> = match rows {
            Rows::Own => joins.iter().map(|&join| self.join(join, program, source, inputs.all)).collect(),
            Rows::Held(_) => Vec::new(),
        };
        let fields = program.columns.iter().map(|column| {
            // Without a join, a field reads the row itself, or the column of rows that its
            // reference names.
            let direct = column.through.unwrap_or(wgsl::NONE);
            let join = match column.join() {
                None => direct,
                Some(join) => {
                    let k = joins.iter().position(|j| *j == join).expect("listed");
                    // A join whose rows each read the row they would without it is no join.
                    let alike = built.get(k).is_some_and(|&at| self.joins[at].rows.is_none());
                    if alike { direct } else { (program.columns.len() + k) as u32 }
                }
            };
            Use::Field { column, join }
        });
        let uses: Vec<Use<'_>> = fields.chain(joins.iter().map(|&join| Use::Join(join))).collect();
        // Rebuild every table when there are no tables of this shape yet. If a reshape is already
        // staged, compare against it instead.
        let reshaped = staged.is_some_and(|s| s.reshape && s.tables.len() == uses.len());
        let reshape = !reshaped
            && (!self.synced
                || self.current.len() != uses.len()
                || (uses.is_empty() && self.structure != Some(source.table.structure)));
        self.structure = Some(source.table.structure);
        let held = rows.stamp();
        let mut rebuilt: Vec<(usize, ColumnTable)> = Vec::new();
        for (i, use_) in uses.iter().enumerate() {
            let (stamp, paged) = match use_ {
                Use::Field { column, .. } => {
                    (stamp(column, source, inputs), if column.from.is_none() { held } else { 0 })
                }
                Use::Join((from, through)) => match joined(from, inputs.all) {
                    Some(other) => {
                        let reference = through.and_then(|column| reference_of(program, column, source.table));
                        (Stamp::Join(found_for(source.table, reference, Some(other))), held)
                    }
                    None => (Stamp::Missing, held),
                },
            };
            // The join a field reads through, which changes when its tables come to list the same
            // rows, or stop.
            let join = match use_ {
                Use::Field { join, .. } => *join,
                Use::Join(_) => wgsl::NONE,
            };
            // The staged replacement for table `i` if any, else the current table.
            let waiting = staged.and_then(|s| s.tables.iter().find(|(j, _)| *j == i));
            let latest = waiting.map(|(_, t)| t).or(self.current.get(i));
            let same = |t: &ColumnTable| {
                t.stamp == stamp && t.held == paged && t.descriptor[wgsl::COLUMN_JOIN as usize] == join
            };
            if !reshape && latest.is_some_and(same) {
                continue;
            }
            let mut table = match use_ {
                Use::Field { column, .. } => {
                    let rows = if column.from.is_none() { rows } else { Rows::Own };
                    // The pages the GPU holds for the column now, which this table's pages may have
                    // been written over. A staged table's pages were never drawn.
                    let drawn = self.current.get(i).filter(|t| !reshape && !reshaped && paged == 0 && t.rewritable());
                    let mut builder = Builder::new(gpu, drawn.and_then(|t| t.pages.as_deref()));
                    let bounds = inputs.bounds.contains(&(i as u32));
                    builder.fit_rows = inputs.fit_rows && bounds;
                    builder.measure_values = (bounds && !inputs.fit_rows)
                        || program.extents.iter().any(|d| d.drawn && !d.coordinates && d.column == i as u32);
                    builder.previous =
                        self.current.get(i).filter(|t| !reshape && !reshaped && t.held == paged && t.plan.is_some());
                    let mut descriptor = builder.column(column, source, rows, inputs);
                    descriptor[wgsl::COLUMN_JOIN as usize] = join;
                    builder.finish(stamp, paged, descriptor)
                }
                Use::Join(use_) => {
                    let join = built.get(i - program.columns.len()).map(|&at| &self.joins[at]);
                    let mut builder = Builder::new(gpu, None);
                    let descriptor = builder.join(join, *use_, program, source, rows, inputs.all);
                    builder.finish(stamp, paged, descriptor)
                }
            };
            if let Some(before) = waiting.map(|(_, t)| t).filter(|t| t.suffix.is_none()).or(self.current.get(i)) {
                table.retain_trace(before);
            }
            rebuilt.push((i, table));
        }
        (reshape || !rebuilt.is_empty()).then_some(Rebuilt { tables: rebuilt, reshape })
    }

    /// Swaps in the `rebuilt` tables, whose pages are all resident, and releases the replaced ones.
    /// Pages rewritten in place take over their blocks now, written through `queue` before this
    /// frame's passes read them. The replaced table of the drawing's geometry column stays frozen
    /// instead, for the mark to ease from. `source` is the mark's table as the tables read it,
    /// paged as `rows`, among the datasets `all`.
    #[expect(clippy::too_many_arguments, reason = "one swap, and what it changed for the mark's rows")]
    pub(crate) fn publish(
        &mut self,
        rebuilt: Rebuilt,
        program: &Program,
        drawing: &crate::scene::mark::Drawing,
        source: &Source<'_>,
        rows: Rows<'_>,
        all: &[Snapshot],
        gpu: &mut Inner,
        queue: &Queue,
    ) -> Published {
        let geometry = drawing.geometry;
        let Rebuilt { tables: mut rebuilt, reshape } = rebuilt;
        self.generation += 1;
        for (i, table) in &mut rebuilt {
            table.generation = self.generation;
            table.rewrite(gpu, queue);
            table.finish_trace(self.current.get_mut(*i), *i as u32 == geometry, gpu);
        }
        let joins = joins(program);
        let published = if reshape {
            self.thaw(gpu);
            for table in std::mem::take(&mut self.current) {
                unpin(&table.pins, gpu);
            }
            let mut tables: Vec<Option<ColumnTable>> = Vec::new();
            for (i, table) in rebuilt {
                if tables.len() <= i {
                    tables.resize_with(i + 1, || None);
                }
                tables[i] = Some(table);
            }
            self.current = tables.into_iter().map(|t| t.expect("every table rebuilt")).collect();
            Published { columns: u64::MAX, data: u64::MAX, valued: u64::MAX, blocks: None }
        } else {
            let mut published = Published { columns: 0, data: 0, valued: 0, blocks: Some(Vec::new()) };
            let mut changes: Vec<(usize, Option<Changed>)> = Vec::new();
            for (i, table) in rebuilt {
                changes.push((i, changed(&self.current[i], &table)));
                let bits = match program.columns.get(i) {
                    Some(_) => Reads::column(i),
                    None => columns_from(program, joins[i - program.columns.len()]),
                };
                published.columns |= bits;
                if table.stamp != self.current[i].stamp {
                    published.data |= bits;
                    if self.current[i].valued {
                        published.valued |= bits;
                    }
                }
                let old = std::mem::replace(&mut self.current[i], table);
                if i as u32 == geometry {
                    self.thaw(gpu);
                    self.frozen = Some(old);
                } else {
                    old.retire(&self.current[i], gpu);
                }
            }
            // A field of another table changes the rows reading the rows written there, as the
            // mark's table now names them.
            for (i, change) in changes {
                let more = change.and_then(|change| match change {
                    Changed::Blocks(blocks) => Some(blocks),
                    Changed::Rows(written) => self
                        .via(program.columns.get(i)?, program, source, rows, all)
                        .and_then(|via| readers(&via, &written, source.table, rows)),
                });
                match (published.blocks.as_mut(), more) {
                    (Some(blocks), Some(more)) => blocks.extend(more),
                    _ => published.blocks = None,
                }
            }
            published
        };
        self.synced = true;
        let color = drawing.sampled.filter(|color| !color.coordinates).map(|color| color.column);
        for column in color.into_iter().chain([drawing.trace_x]).filter(|&column| column != wgsl::NONE) {
            self.align(drawing.trace, column);
        }
        published
    }

    /// Drops the frozen geometry table, so the mark stops easing from it.
    pub(crate) fn thaw(&mut self, gpu: &mut Inner) {
        if let Some(table) = self.frozen.take() {
            unpin(&table.pins, gpu);
        }
    }

    /// The column index the frozen geometry table is packed at, if there is one.
    pub(crate) fn frozen(&self) -> Option<u32> {
        self.frozen.as_ref().map(|_| self.current.len() as u32)
    }

    /// How many times tables were swapped in, or rewritten in place.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Publication that last replaced `column`, or 0 when the column is absent.
    pub(crate) fn column_generation(&self, column: u32) -> u64 {
        self.current.get(column as usize).map_or(0, |t| t.generation)
    }

    /// The most points the paths of geometry column `column` take. 0 for other columns.
    pub(crate) fn points(&self, column: u32) -> u32 {
        self.current.get(column as usize).map_or(0, |t| t.points)
    }

    /// Whether program column `column` reads a field its table has.
    pub(crate) fn holds(&self, column: u32) -> bool {
        self.current.get(column as usize).is_some_and(|t| t.stamp != Stamp::Missing)
    }

    /// Exact versions of direct, static columns in table order.
    /// Lanes are read directly while drawing and never enter the evaluated words.
    pub(super) fn static_fields(&self, lane: u32) -> Option<Vec<Version>> {
        self.current
            .iter()
            .enumerate()
            .filter(|(i, _)| *i as u32 != lane)
            .map(|(_, column)| match column.stamp {
                Stamp::Field(version, 0) => Some(version),
                _ => None,
            })
            .collect()
    }

    /// Whether the tables were built at least once.
    pub(crate) fn synced(&self) -> bool {
        self.synced
    }

    /// What the traced column draws.
    pub(crate) fn plan(&self) -> Option<&Arc<Plan>> {
        self.current.iter().find_map(|t| t.plan.as_ref())
    }

    /// What the traced column draws, and where.
    pub(crate) fn course(&self) -> Option<Course> {
        // Every traced column's samples: a line's own, and those of the field it fills to.
        let read: Vec<u64> = self.current.iter().filter(|t| t.plan.is_some()).map(|t| t.lineage).collect();
        self.current.iter().find_map(|t| {
            let plan = t.plan.clone()?;
            Some(Course { plan, across: t.across.clone(), lineage: stamp_of(&read) })
        })
    }

    /// Points the traced column draws.
    pub(crate) fn traced(&self) -> u32 {
        self.plan().map_or(0, |plan| plan.points)
    }

    /// The least and greatest value traced column `column` draws (`NO_EXTENT` for none), or `None`
    /// before it is planned.
    pub(crate) fn values(&self, column: u32) -> Option<[f32; 2]> {
        self.current.get(column as usize).filter(|t| t.plan.is_some()).map(|t| t.values)
    }

    /// The least and greatest axis coordinate traced column `column` draws, or `None` before it is
    /// planned or where it draws none.
    pub(crate) fn coordinates(&self, column: u32) -> Option<[f64; 2]> {
        let table = self.current.get(column as usize).filter(|t| t.plan.is_some())?;
        table.across.read(|across| {
            let mut drawn = across.iter().copied().filter(|x| x.is_finite());
            let first = drawn.next()?;
            Some(drawn.fold([first, first], |[least, greatest], x| [least.min(x), greatest.max(x)]))
        })
    }

    pub(super) fn fit_reads(&self, trace: u32) -> Option<(&[FitPoints], usize, usize)> {
        let table = self.current.get(trace as usize)?;
        let points = table.plan.as_ref()?.points as usize;
        Some((&table.fit_reads, points, table.words[3] as usize))
    }

    /// Rechecks how many leading points of traced column `column` have the timestamps of traced
    /// column `trace`'s, where either was just published. Frames pair in any shape: a pixel
    /// column's point names the frame that gave its value (see `ring_entry`), and the other field's
    /// point reads that frame. A bucket keeps each field's own extremes, which can come from
    /// different frames, so a bucket pairs as a box: its least point reads each field's least, and
    /// its greatest point each field's greatest. A line draws it from the one to the other, colored
    /// from its color's least to its greatest, and a line of `[x, y]` from corner to corner (see
    /// `Shape::Boxes`). Each column owns its own coordinate log.
    pub(super) fn align(&mut self, trace: u32, column: u32) {
        if trace == column {
            return;
        }
        let aligned = self.aligned.entry(column).or_default();
        let pair = self.current.get(trace as usize).zip(self.current.get(column as usize));
        let Some((a, b)) = pair else {
            aligned.points = 0;
            return;
        };
        if a.generation != self.generation && b.generation != self.generation {
            return;
        }
        if a.plan != b.plan {
            aligned.points = 0;
            return;
        }
        let (Some(plan), Some(x), Some(y)) = (&a.plan, &a.axis, &b.axis) else {
            aligned.points = 0;
            return;
        };
        let history = [x.history, y.history];
        let mut start = if aligned.history == history { aligned.points } else { 0 };
        for table in [a, b] {
            if table.generation == self.generation {
                start = start.min(table.suffix.unwrap_or(0) as usize);
            }
        }
        let verified = plan.runs.iter().all(|drawn| {
            let end = drawn.first + drawn.points(plan.steps);
            if end as usize <= start {
                return true;
            }
            let mut run = drawn.run.clone();
            if start > drawn.first as usize
                && let Some(p) = plan.point(start as u32)
            {
                run.entries.start = p.first_entry();
            }
            x.aligned(y, &run)
        });
        *aligned = Alignment { history, points: if verified { plan.points as usize } else { 0 } };
    }

    /// The records of traced column `column`, such as the field a line fills to, and where their
    /// ring starts. `None` unless it is planned as traced column `trace`, the mark's trace, is, and
    /// laid out alike, so one point reads both.
    pub(crate) fn ring(&self, base: u32, trace: u32, column: u32) -> Option<[u32; 2]> {
        let (traced, table) = (self.current.get(trace as usize)?, self.current.get(column as usize)?);
        if traced.plan.as_ref()? != table.plan.as_ref()? {
            return None;
        }
        self.record_ring(base, column, traced, table)
    }

    fn record_ring(&self, base: u32, column: u32, traced: &ColumnTable, table: &ColumnTable) -> Option<[u32; 2]> {
        if traced.words.get(..3)? != table.words.get(..3)? {
            return None;
        }
        let before = self.packed().take(column as usize).map(|t| t.words.len().next_multiple_of(4) as u32).sum::<u32>();
        let at = base + (self.packed().count() * WORDS).next_multiple_of(4) as u32 + before;
        Some([at + 4, *table.words.get(3)?])
    }

    /// The records of traced column `column`, read point by point beside traced column `trace`, the
    /// mark's trace, and where their ring starts: `None` unless each of its points has the
    /// timestamp of the trace's (see [`align`](Tables::align)). The trace always pairs with itself.
    pub(crate) fn aligned_ring(&self, base: u32, trace: u32, column: u32) -> Option<[u32; 2]> {
        let (traced, table) = (self.current.get(trace as usize)?, self.current.get(column as usize)?);
        let points = traced.plan.as_ref()?.points as usize;
        let aligned = trace == column || self.aligned.get(&column).is_some_and(|a| a.points == points);
        if points == 0 || !aligned {
            return None;
        }
        self.record_ring(base, column, traced, table)
    }

    /// Absolute record address of traced column `trace`, the mark's trace, its points per row,
    /// row-block count, capacity, and ring head, or `None` before it is planned. Uniforms carry these
    /// dimensions, avoiding descriptor and header fetches for every vertex.
    pub(crate) fn trace_layout(&self, base: u32, trace: u32) -> Option<[u32; 5]> {
        let table = self.current.get(trace as usize).filter(|t| t.plan.is_some())?;
        let [at, head] = self.record_ring(base, trace, table, table)?;
        Some([at, table.words[0], table.words[1], table.words[2], head])
    }

    /// Words the descriptors and tables take in the program buffer.
    pub(crate) fn len(&self) -> usize {
        (self.packed().count() * WORDS).next_multiple_of(4)
            + self.packed().map(|t| t.words.len().next_multiple_of(4)).sum::<usize>()
    }

    /// The tables packed: the current ones, then the frozen geometry table.
    fn packed(&self) -> impl Iterator<Item = &ColumnTable> + Clone {
        self.current.iter().chain(&self.frozen)
    }

    /// The pages the current and frozen tables pin.
    pub(crate) fn pins(&self) -> impl Iterator<Item = PageKey> + '_ {
        self.packed().flat_map(|t| t.pins.iter().copied())
    }

    /// Passes `write` the words the last publication changed, when it only grew traces in place:
    /// their descriptors and new points, with `base` the program-buffer word of the first
    /// descriptor. Returns false, writing nothing, when it changed more.
    pub(crate) fn trace_changes(&self, previous: u64, base: u32, mut write: impl FnMut(usize, &[u32])) -> bool {
        if self.generation != previous.wrapping_add(1)
            || self.frozen.is_some()
            || !self.current.iter().any(|t| t.generation == self.generation)
            || self.current.iter().any(|t| t.generation == self.generation && t.suffix.is_none())
        {
            return false;
        }
        let mut at = (self.current.len() * WORDS).next_multiple_of(4);
        for (i, table) in self.current.iter().enumerate() {
            if table.generation == self.generation {
                let mut descriptor = table.descriptor;
                descriptor[wgsl::COLUMN_TABLE as usize] += base + at as u32;
                if descriptor[wgsl::COLUMN_LOW as usize] != wgsl::NONE {
                    descriptor[wgsl::COLUMN_LOW as usize] += base + at as u32;
                }
                write(i * WORDS, &descriptor);
                let [points, rows, cap, head] = table.words[..4].try_into().expect("header");
                let first = table.suffix.expect("trace extension");
                write(at, &table.words[..4]);
                for row in 0..rows {
                    let mut logical = first;
                    while logical < points {
                        let slot = (head + logical) & (cap - 1);
                        let n = (points - logical).min(cap - slot);
                        let from = 4 + 4 * (row * cap + slot) as usize;
                        write(at + from, &table.words[from..from + 4 * n as usize]);
                        logical += n;
                    }
                }
            }
            at += table.words.len().next_multiple_of(4);
        }
        true
    }

    /// Appends every descriptor, then every table. `base` is the program-buffer word of the first
    /// descriptor, which makes table offsets absolute.
    pub(crate) fn pack(&self, base: u32, out: &mut Vec<u32>) {
        let start = out.len();
        let descriptors = (self.packed().count() * WORDS).next_multiple_of(4);
        let mut at = base + descriptors as u32;
        for table in self.packed() {
            let mut d = table.descriptor;
            d[wgsl::COLUMN_TABLE as usize] += at;
            if d[wgsl::COLUMN_LOW as usize] != wgsl::NONE {
                d[wgsl::COLUMN_LOW as usize] += at;
            }
            out.extend(d);
            at += table.words.len().next_multiple_of(4) as u32;
        }
        out.resize(start + descriptors, 0);
        for table in self.packed() {
            let start = out.len();
            out.extend(&table.words);
            for &(destination, source, offset) in &table.cursors {
                let page = table.words[source];
                out[start + destination] = if page == wgsl::NONE { wgsl::NONE } else { page + offset };
            }
            out.resize(start + table.words.len().next_multiple_of(4), 0);
        }
    }

    /// Unpins every table and marks the tables unsynced.
    pub(crate) fn release(&mut self, gpu: &mut Inner) {
        self.thaw(gpu);
        for table in self.current.drain(..) {
            unpin(&table.pins, gpu);
        }
        self.aligned.clear();
        self.synced = false;
    }

    /// Where join `join` lies among `joins`. It is built again only when either table's rows came
    /// or went, or the reference it reads through names other ids, so a frame that changes values
    /// builds none.
    fn join(&mut self, join: JoinUse<'_>, program: &Program, source: &Source<'_>, all: &[Snapshot]) -> usize {
        let (from, through) = join;
        let reference = through.and_then(|column| reference_of(program, column, source.table));
        // Through a field that is no reference, no row reads any.
        let other = joined(from, all).filter(|_| through.is_none() || reference.is_some());
        let at = self.joins.iter().position(|built| (&built.from, built.through) == join).unwrap_or(self.joins.len());
        if self.joins.get(at).is_none_or(|built| built.built != found_for(source.table, reference, other)) {
            let join = Join::of(join, source.table, reference, other);
            match self.joins.get_mut(at) {
                Some(stale) => *stale = join,
                None => self.joins.push(join),
            }
        }
        at
    }

    /// How the mark's rows, paged as `rows`, read `column`, a field of another table. `None`
    /// when its join was built for other rows than the tables hold now, or a drawing's rows read
    /// by the ids a reference names, which no list follows back.
    fn via<'a>(
        &'a self,
        column: &ColumnUse,
        program: &Program,
        source: &Source<'a>,
        rows: Rows<'_>,
        all: &'a [Snapshot],
    ) -> Option<Via<'a>> {
        let from = column.from.as_ref()?;
        let reference = column.through.and_then(|rows| reference_of(program, rows, source.table));
        let Some(join) = column.join() else { return Some(Via::Naming(reference?.inverse())) };
        let other = joined(from, all)?;
        if let Rows::Held(_) = rows {
            return column.through.is_none().then_some(Via::Ids(other));
        }
        let built = self.joins.iter().find(|built| (&built.from, built.through) == join)?;
        if built.built != found_for(source.table, reference, Some(other)) {
            return None;
        }
        Some(match (&built.rows, reference) {
            (Some(rows), _) => Via::Naming(rows.naming()),
            (None, Some(reference)) => Via::Naming(reference.inverse()),
            (None, None) => Via::Own,
        })
    }
}

/// What swapping a table in changed: row blocks of the mark, or rows of the other table whose
/// field the table pages.
pub(super) enum Changed {
    Blocks(Vec<u32>),
    Rows(Runs),
}

/// What differs between table `before` and table `now`, which replaces it. A field of another
/// table gives the rows written there. Any other table pages the mark's rows, and gives the pages
/// that differ. `None` when either lists no pages (see `ColumnTable::pages`), so every row changed.
pub(super) fn changed(before: &ColumnTable, now: &ColumnTable) -> Option<Changed> {
    if let (Some(then), Some(read)) = (&before.read, &now.read) {
        return Some(Changed::Rows(read.written_since(then)));
    }
    let (Some(old), Some(new)) = (&before.pages, &now.pages) else { return None };
    let pages = (0..old.len().max(new.len())).filter(|&p| old.get(p) != new.get(p));
    Some(Changed::Blocks(pages.map(|p| p as u32).collect()))
}

/// How a mark's rows read the rows of another table.
pub(super) enum Via<'a> {
    /// Each reads the row in its own place: a join of tables listing the same ids in the same
    /// order.
    Own,
    /// The rows reading each row are listed: a reference field's, or a join's whose rows the
    /// data pages.
    Naming(&'a Inverse),
    /// Each reads the row that shares its id: a join whose rows a drawing holds.
    Ids(&'a Table),
}

/// The row blocks of `table`, paged as `rows`, whose rows read any of rows `written` of another
/// table `via` a reference or a join. It follows the rows written to the rows reading them and
/// never visits the table. `None` when every row counts as reading them: every block has such a
/// row, every row read was written, or a drawing would look up more than a page of rows.
pub(super) fn readers(via: &Via<'_>, written: &Runs, table: &Table, rows: Rows<'_>) -> Option<Vec<u32>> {
    let naming = match via {
        Via::Own => {
            let pages = |run: &Range<u32>| run.start >> wgsl::PAGE_BITS..=(run.end - 1) >> wgsl::PAGE_BITS;
            let mut blocks: Vec<u32> = written.ranges().iter().flat_map(pages).collect();
            blocks.dedup();
            return Some(blocks);
        }
        Via::Naming(naming) if written.len() >= naming.targets() => return None,
        Via::Naming(naming) => Some(*naming),
        Via::Ids(_) => None,
    };
    let count = match rows {
        Rows::Own => table.len().div_ceil(wgsl::PAGE_ROWS as usize),
        Rows::Held(drawing) => drawing.slot_count(),
    };
    // The data's pages place a row with a shift. A drawing looks it up.
    let mut left = match rows {
        Rows::Own => table.len(),
        Rows::Held(_) => wgsl::PAGE_ROWS as usize,
    };
    let (mut reads, mut found) = (vec![false; count], 0);
    // Counts one row followed, which `row` of the table reads if any.
    let mut follow = |row: Option<u32>| {
        left = left.checked_sub(1)?;
        if let Some(block) = row.and_then(|row| rows.block(row))
            && let Some(read) = reads.get_mut(block as usize)
            && !*read
        {
            *read = true;
            found += 1;
        }
        (found < count).then_some(())
    };
    match (naming, via) {
        (Some(naming), _) => {
            for run in written.ranges() {
                naming.over(run.clone()).iter().try_for_each(|&row| follow(Some(row)))?;
            }
        }
        (None, Via::Ids(other)) => {
            let own = |row: u32| other.ids.key(row as usize).and_then(|key| table.row(key));
            written.iter().try_for_each(|row| follow(own(row).map(|row| row as u32)))?;
        }
        (None, _) => {}
    }
    Some((0..count as u32).filter(|&block| reads[block as usize]).collect())
}

pub(super) fn unpin(pins: &[PageKey], gpu: &mut Inner) {
    for &key in pins {
        gpu.arena.unpin(key);
    }
}

/// The distinct joins the program's columns read through, in first-read order (see
/// [`ColumnUse::join`]).
pub(super) fn joins(program: &Program) -> Vec<JoinUse<'_>> {
    let mut joins: Vec<JoinUse<'_>> = Vec::new();
    for join in program.columns.iter().filter_map(ColumnUse::join) {
        if !joins.contains(&join) {
            joins.push(join);
        }
    }
    joins
}

/// Bits of the program's columns that read through `join`.
pub(super) fn columns_from(program: &Program, join: JoinUse<'_>) -> u64 {
    let reads = program.columns.iter().enumerate().filter(|(_, column)| column.join() == Some(join));
    reads.fold(0, |bits, (i, _)| bits | Reads::column(i))
}

/// The table a join reads.
pub(super) fn joined<'a>((data, table): &(Name, Name), all: &'a [Snapshot]) -> Option<&'a Table> {
    all.iter().find(|d| d.name() == data)?.table(table)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Field;

    #[test]
    fn rows_written_in_another_table_dirty_the_blocks_of_the_rows_reading_them() {
        let page = wgsl::PAGE_ROWS;
        let rows = 2 * page + 10;
        let zeros = |n: u32| vec![0.0_f32; n as usize];
        // The first page of rows names cell 0 and the rows after it cell 1. `Same` lists the rows'
        // ids in their order, and `Reverse` back to front.
        let cells: Vec<u64> = (0..rows).map(|row| u64::from(row >= page)).collect();
        let data = crate::Data::new("d");
        data.apply(
            crate::Patch::new()
                .set(Table::new("Cell", crate::Ids::count(3)).field("v", zeros(3)))
                .set(Table::new("Row", crate::Ids::count(rows)).reference("cell", "Cell", cells))
                .set(Table::new("Same", crate::Ids::count(rows)).field("v", zeros(rows)))
                .set(Table::new("Reverse", (0..u64::from(rows)).rev().collect::<Vec<_>>()).field("v", zeros(rows))),
        )
        .expect("valid");
        let table = |data: &Snapshot, name: &str| data.table(name).expect("the table").clone();
        let values = |table: &Table| match table.field_named("v") {
            Some(Field::Values(values, _)) => values.clone(),
            _ => panic!("a field of values"),
        };
        // The rows of `name` that writing a new value to its rows `ids` changes.
        let wrote = std::cell::Cell::new(0.0_f32);
        let write = |name: &str, ids: Vec<u64>| {
            let before = values(&table(&data.snapshot(), name));
            wrote.set(wrote.get() + 1.0);
            let new = vec![wrote.get(); ids.len()];
            data.apply(Table::new(name, ids).field("v", new)).expect("valid");
            values(&table(&data.snapshot(), name)).written_since(&before)
        };
        let own = table(&data.snapshot(), "Row");
        let reading = |via: &Via<'_>, written: &Runs| readers(via, written, &own, Rows::Own);
        // Through a reference: the rows naming a written row.
        let Some(Field::Reference(reference)) = own.field_named("cell") else { panic!("a reference") };
        let named = Via::Naming(reference.inverse());
        assert_eq!(reading(&named, &write("Cell", vec![0])), Some(vec![0]));
        assert_eq!(reading(&named, &write("Cell", vec![1])), Some(vec![1, 2]));
        assert_eq!(reading(&named, &write("Cell", vec![2])), Some(vec![]), "no row names it");
        assert_eq!(reading(&named, &write("Cell", vec![0, 1])), None, "every row named was written");
        // Through a join: the rows sharing an id with a written row.
        let from = |table: &str| -> (Name, Name) { ("d".into(), table.into()) };
        let (same, reverse) = (table(&data.snapshot(), "Same"), table(&data.snapshot(), "Reverse"));
        let aligned = Join::of((&from("Same"), None), &own, None, Some(&same));
        assert!(aligned.rows.is_none(), "tables listing the same ids in the same order need no rows");
        assert_eq!(reading(&Via::Own, &write("Same", vec![3, u64::from(page) + 5])), Some(vec![0, 1]));
        // `Reverse` holds the last row's id first, so its first row is read from the last block.
        let join = Join::of((&from("Reverse"), None), &own, None, Some(&reverse));
        let listed = Via::Naming(join.rows.as_ref().expect("rows that read other rows").naming());
        let last = write("Reverse", vec![u64::from(rows) - 1]);
        assert_eq!(reading(&listed, &last), Some(vec![2]));
        assert_eq!(reading(&Via::Ids(&reverse), &last), Some(vec![2]), "by id, as a drawing's rows are found");
        // Through a join by the ids a reference names: the rows naming a written row's id.
        let cell = table(&data.snapshot(), "Cell");
        let direct = Join::of((&from("Cell"), Some(0)), &own, Some(reference), Some(&cell));
        assert!(direct.rows.is_none(), "in the table a reference names, its own rows are the join");
        let through = Join::of((&from("Reverse"), Some(0)), &own, Some(reference), Some(&reverse));
        let naming = Via::Naming(through.rows.as_ref().expect("rows that read other rows").naming());
        assert_eq!(reading(&naming, &write("Reverse", vec![0])), Some(vec![0]), "the first page names id 0");
        let every = write("Reverse", (0..u64::from(rows)).collect());
        assert_eq!((reading(&listed, &every), reading(&Via::Ids(&reverse), &every)), (None, None));
    }
}
