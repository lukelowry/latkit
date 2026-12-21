//! Shown marks: a scene's mark, its program compiled against its data, and its GPU state.

use std::sync::Arc;

use super::drawing::Drawing;
use super::ends::End;
use super::sync::Tables;
use super::transition::{Begin, Transition};
use super::words::{Kept, Words};
use crate::data::{Table, Version};
use crate::expr::compile::{Deps, Reads};
use crate::gpu::Inner;
use crate::gpu::shaders as wgsl;
use crate::scene::compile::{self, Compiled};
use crate::scene::mark::{Context, Key, MarkKind, Primitive};
use crate::{Error, Mark, Snapshot};

/// Where each part of a mark's region lies in the program buffer, as absolute word offsets.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Offsets {
    pub(crate) columns: u32,
    pub(crate) ranges: u32,
    pub(crate) code: u32,
    pub(crate) constants: u32,
    pub(crate) ends: u32,
    pub(crate) palette: u32,
    pub(crate) blends: u32,
    /// The runs of held rows it draws. `NONE` without a drawing, when the held rows are the table's
    /// rows.
    pub(crate) runs: u32,
    /// The page table of each kind of per-row words, indexed by `Kept`. `NONE` for a kind the mark
    /// does not keep.
    pub(crate) pages: [u32; 4],
}

impl Offsets {
    /// Where the page table of `kept` lies, or `NONE`.
    pub(crate) fn table(&self, kept: Kept) -> u32 {
        self.pages[kept as usize]
    }
}

impl Default for Offsets {
    fn default() -> Offsets {
        Offsets {
            columns: 0,
            ranges: 0,
            code: 0,
            constants: 0,
            ends: 0,
            palette: 0,
            blends: 0,
            runs: wgsl::NONE,
            pages: [wgsl::NONE; 4],
        }
    }
}

/// The rows a mark's state holds: a version of its table, laid out by a drawing or in table order,
/// and the origin of its dataset. Rows that move are followed by id only within one origin.
#[derive(Clone)]
pub(crate) struct Holding {
    pub(crate) origin: Version,
    pub(crate) table: Table,
    pub(crate) drawing: Option<Arc<Drawing>>,
}

impl Holding {
    /// The table row at held row `h`, if it holds one there.
    pub(crate) fn source_row(&self, h: u32) -> Option<u32> {
        match &self.drawing {
            Some(drawing) => drawing.source(h),
            None => (h < self.table.len() as u32).then_some(h),
        }
    }
}

/// One mark's contribution to a shared domain and the data versions it came from.
#[derive(Clone, Default)]
pub(super) struct DomainSpan {
    pub(super) versions: Vec<Version>,
    pub(super) ends: Option<[f64; 2]>,
}

pub(crate) struct Shown {
    pub(crate) mark: Mark,
    pub(crate) key: Key,
    pub(crate) compiled: Option<Compiled>,
    pub(crate) tables: Tables,
    pub(super) trace_fit: Option<Box<super::trace_fit::RowFit>>,
    /// Rows the mark draws, as of the last published tables.
    pub(crate) rows: u32,
    /// Rows that left and are fading out, held after the live rows.
    pub(crate) exits: u32,
    /// Rows it held when the frame began. A starting transition freezes these.
    pub(crate) before: u32,
    /// The rows its state holds, as of the last published tables.
    pub(crate) holding: Option<Holding>,
    /// How far its paged table's tiles have faded in or out, from 0 to 1.
    pub(crate) reveal: f32,
    /// One slot per compiled reduction. Paged marks and legends share each CPU fit over all rows.
    pub(crate) fitted: Vec<Option<(u64, [u32; 2])>>,
    /// Its per-row words, in pages of the arena.
    pub(crate) words: Words,
    /// The index of its first fitted domain in the domains buffer.
    pub(crate) domains: u32,
    /// The channels to evaluate next frame, as a bit mask. `blocks` holds the row blocks to
    /// evaluate them over, and `reduce` whether fitted domains reduce. Set only through
    /// `dirty_rows` and `all_dirty`, so every dirty channel has row blocks.
    pub(crate) dirty: u32,
    pub(crate) blocks: Blocks,
    pub(crate) reduce: bool,
    /// Row blocks whose state words start over in newly allocated pages. Evaluation writes every
    /// word of their rows before any channel runs.
    pub(crate) fresh: Vec<u32>,
    /// Where this frame's evaluation lists its row blocks in the blocks buffer, and how many.
    pub(crate) block: u32,
    pub(crate) block_count: u32,
    /// The row blocks whose endpoints the end pass resolves next frame: blocks whose rows or
    /// endpoint references changed, and blocks whose rows end at vertices that moved.
    /// `end_block` and `end_block_count` locate this frame's list in the blocks buffer.
    pub(crate) unresolved: Blocks,
    pub(crate) end_block: u32,
    pub(crate) end_block_count: u32,
    /// Whether this frame's ease pass writes the mark's shown state from its frozen and settled
    /// words.
    pub(crate) easing: bool,
    /// The row blocks frozen this frame, when a transition starts: every block of a transition
    /// that finds none running, otherwise the blocks the transition eases. With `settles`, the
    /// frozen rows are written to the settled words too, so those hold every row's state and
    /// channels evaluate only what changed. `freeze_block` and `ease_block` locate the frozen and
    /// the eased blocks in the blocks buffer, or are `NONE` for every block.
    pub(crate) frozen: Blocks,
    pub(crate) settles: bool,
    pub(crate) freeze_block: u32,
    pub(crate) ease_block: u32,
    /// The program's code and constants, with colormap layers, text codes, and the domains spanning
    /// field values filled in. The spans follow the program's extents in order.
    pub(crate) code: Vec<[u32; 4]>,
    pub(crate) constants: Vec<u32>,
    pub(super) spans: Vec<DomainSpan>,
    /// The end table of each endpoint reference: where the vertex rows it references are held.
    pub(crate) ends: Vec<End>,
    /// The mark's region of the program buffer, `[start, capacity]` in words. `offsets` locates its
    /// parts, `packed` is false until the region holds the current words, and `written` holds the
    /// words last written there.
    pub(crate) region: Option<[u32; 2]>,
    pub(crate) offsets: Offsets,
    pub(crate) packed: bool,
    pub(crate) written: Vec<u32>,
    pub(crate) packed_generation: u64,
    /// A transition waiting to start. `transition` is the running one. `remap` is where its remap
    /// words start in the frame it starts, which a raster pass freezes it from (`NONE` in other
    /// frames). `carry` is whether this frame froze rows at new places, so their comets follow
    /// them.
    pub(crate) begin: Option<Begin>,
    pub(crate) transition: Option<Transition>,
    pub(crate) remap: u32,
    pub(crate) carry: bool,
    /// The probe-buffer word where this frame's query writes its result for this mark.
    pub(crate) query: u32,
    /// The list that numbers a stroke mark's segments when rows have different segment counts.
    pub(crate) segments: super::lists::Segments,
    /// For a paged table, where each drawn row's held-row word lies in the lists buffer.
    pub(crate) drawn_rows: super::lists::DrawnRows,
    /// Where its rows stand at different heights, the order it draws its instances in, lowest
    /// first.
    pub(crate) height_order: super::lists::HeightOrder,
    /// Where its comets flow along recorded segments, the slots its comets draw draws, a comet each.
    pub(crate) comets: super::lists::CometSlots,
    /// Whether an edge mark follows great circles.
    pub(crate) geodesic: bool,
    /// Whether the theme's parallel edges fan into their vertices, so a row off its family's middle
    /// draws one more segment at each end.
    pub(crate) fans: bool,
    /// Whether it measures distance along its paths in position units, for comets spaced in them or
    /// on a plane seen straight down, rather than in CSS pixels on screen.
    pub(crate) along_units: bool,
    /// Whether its comets show nothing this frame, transparent or too small to see, so they rest
    /// while other marks' travel: they draw nothing, and nothing places or measures them.
    pub(crate) comets_rest: bool,
    /// Seconds its comets have traveled since their rows' travel was written, and the seconds the
    /// travel pass writes into it this frame (see `View::comets_travel`).
    pub(super) flow_time: f64,
    pub(super) flow_step: f32,
    /// What the lanes of an edge mark's table ask of its list, read when the lane column it draws
    /// was last replaced: `lanes_at` is that column's generation.
    pub(crate) lanes: crate::derive::Laned,
    lanes_at: u64,
    /// Incremented whenever the mark's state is written, so anything derived from it updates.
    /// `place_version` is incremented whenever the channels that place its rows and labels are
    /// written: row positions, sizes, visibility, and label texts. A color that changes every frame
    /// moves no label.
    pub(crate) version: u64,
    pub(crate) place_version: u64,
    /// A stamp of what it drew from last frame, and whether focus words its rows draw with changed
    /// this frame: the selection's, not the hover's (see `View::choose_still`).
    pub(crate) drawn: u64,
    pub(crate) focused: bool,
    /// Revision of existing vertices' source positions, excluding proven append-only changes.
    pub(crate) shape: super::lists::Shape,
    /// The rows its focus draw lights.
    pub(crate) lit: super::focus::Lit,
    /// The slate a trace on a plot draws its rows on (see `view/slate.rs`).
    pub(crate) slate: Option<Box<super::slate::Slate>>,
    /// For a line of `[x, y]`, how far its rows spread over each bucket, which chooses the buckets
    /// it draws whole (see `view/quiet.rs`).
    pub(crate) quiet: super::quiet::Quiet,
    /// Why its options, or the whole mark when it is not compiled, do not fit the data, kept until
    /// the data fits again. `told` holds those the view last reported.
    pub(crate) failures: Vec<Error>,
    pub(crate) told: Vec<Error>,
    /// Whether it has an earlier mark's key, so it draws nothing.
    pub(crate) twin: bool,
    /// Whether it joined the view's frames: its own pipelines landed (see `view/variants.rs`).
    pub(crate) joined: bool,
}

impl Shown {
    pub(crate) fn new(mark: Mark) -> Shown {
        Shown {
            key: mark.key(),
            mark,
            compiled: None,
            tables: Tables::default(),
            trace_fit: None,
            rows: 0,
            exits: 0,
            before: 0,
            holding: None,
            reveal: 1.0,
            fitted: Vec::new(),
            words: Words::default(),
            domains: 0,
            dirty: 0,
            blocks: Blocks::default(),
            reduce: false,
            fresh: Vec::new(),
            block: 0,
            block_count: 0,
            unresolved: Blocks::default(),
            end_block: 0,
            end_block_count: 0,
            easing: false,
            frozen: Blocks::default(),
            settles: false,
            freeze_block: wgsl::NONE,
            ease_block: wgsl::NONE,
            code: Vec::new(),
            constants: Vec::new(),
            spans: Vec::new(),
            ends: Vec::new(),
            region: None,
            offsets: Offsets::default(),
            packed: false,
            written: Vec::new(),
            packed_generation: 0,
            begin: None,
            transition: None,
            remap: wgsl::NONE,
            carry: false,
            query: wgsl::NONE,
            segments: super::lists::Segments::default(),
            comets: super::lists::CometSlots::default(),
            drawn_rows: super::lists::DrawnRows::default(),
            height_order: super::lists::HeightOrder::default(),
            geodesic: false,
            fans: false,
            along_units: false,
            comets_rest: false,
            flow_time: 0.0,
            flow_step: 0.0,
            lanes: crate::derive::Laned::default(),
            lanes_at: 0,
            version: 0,
            place_version: 0,
            drawn: 0,
            focused: false,
            shape: super::lists::Shape::default(),
            lit: super::focus::Lit::default(),
            slate: None,
            quiet: super::quiet::Quiet::default(),
            failures: Vec::new(),
            told: Vec::new(),
            twin: false,
            joined: false,
        }
    }

    /// A mark with an earlier mark's key, which draws nothing.
    pub(crate) fn twin(mark: Mark) -> Shown {
        let mut shown = Shown::new(mark);
        shown.twin = true;
        shown.failures.push(crate::scene::twin());
        shown
    }

    /// Whether it draws nothing because it does not fit the data.
    pub(crate) fn failed(&self) -> bool {
        self.compiled.is_none() && !self.failures.is_empty()
    }

    pub(crate) fn kind(&self) -> MarkKind {
        self.key.kind
    }

    /// Live held rows, not counting exits. Every per-row word belongs to a held row. An unpaged
    /// table's held rows are its rows. A paged table holds a page of rows per slot.
    pub(crate) fn live(&self) -> u32 {
        self.drawing().map_or(self.rows, |d| d.live())
    }

    /// The drawing of its paged table, as last published.
    pub(crate) fn drawing(&self) -> Option<&Arc<Drawing>> {
        self.holding.as_ref().and_then(|h| h.drawing.as_ref())
    }

    /// The table row at held row `h`.
    pub(crate) fn source_row(&self, h: u32) -> Option<u32> {
        self.holding.as_ref()?.source_row(h)
    }

    /// The held row of table row `r`, if the mark holds it.
    pub(crate) fn held_row(&self, r: u32) -> Option<u32> {
        match self.drawing() {
            Some(drawing) => drawing.held_row(r),
            None => (r < self.rows).then_some(r),
        }
    }

    /// The position of held row `h` among the rows the mark draws, if it draws it.
    pub(crate) fn item_of(&self, h: u32) -> Option<u32> {
        match self.drawing() {
            Some(drawing) => drawing.item_of(h),
            None => (h < self.rows).then_some(h),
        }
    }

    /// Rows it draws that are not fading out with their tiles.
    pub(crate) fn steady_rows(&self) -> u32 {
        self.drawing().map_or(self.rows, |d| d.items - d.leaving_items)
    }

    /// The runs of held rows it draws, in the layout `lib/drawn.wesl` reads: the count, then each
    /// run's first drawn row, first held row, and fade. Exits come last, as one steady run. Empty
    /// without a drawing.
    fn runs(&self) -> Vec<u32> {
        let Some(drawing) = self.drawing() else { return Vec::new() };
        let exits = (self.exits > 0).then_some([drawing.items, drawing.live(), 0]);
        let count = drawing.runs.len() + usize::from(exits.is_some());
        let mut words = Vec::with_capacity(1 + count * wgsl::RUN_WORDS as usize);
        words.push(count as u32);
        for run in &drawing.runs {
            words.extend([run.item, run.held, run.fade]);
        }
        words.extend(exits.into_iter().flatten());
        words
    }

    /// Held rows, exits included.
    pub(crate) fn held(&self) -> u32 {
        self.live() + self.exits
    }

    /// Rows with retained state in a page, excluding unused slot padding. Exits follow the
    /// live slots, and sparse endpoint pages include their interior holes to keep addresses stable.
    pub(crate) fn filled(&self, page: u32) -> u32 {
        let start = page * wgsl::PAGE_ROWS;
        if let Some(drawing) = self.drawing().filter(|d| start < d.live()) {
            drawing.filled(page as usize)
        } else {
            self.held().saturating_sub(start).min(wgsl::PAGE_ROWS)
        }
    }

    /// Whether the mark holds its rows: it has a program, held rows with pages of words for them,
    /// and columns synced at least once. Its pipelines may still be compiling.
    pub(crate) fn loaded(&self) -> bool {
        self.compiled.is_some() && self.held() > 0 && self.tables.synced() && self.pages_held()
    }

    /// Whether the mark can evaluate and draw: it joined the view's frames and holds its rows. A
    /// mark holding only the rows that drawn edges end at evaluates them but draws none.
    pub(crate) fn drawable(&self) -> bool {
        self.joined && self.loaded()
    }

    /// Whether its state pages have the current row width and cover every held row.
    pub(crate) fn pages_held(&self) -> bool {
        let state = self.words.pages(Kept::State);
        state.width == self.width() && state.blocks.len() as u32 >= self.held().div_ceil(wgsl::PAGE_ROWS)
    }

    /// The row count of each page of its held rows, as [`page_rows`] lays them out.
    pub(crate) fn page_rows(&self) -> Vec<u32> {
        page_rows(self.live(), self.held(), self.drawing().is_some())
    }

    /// Releases its tables and pages on the GPU, as when the mark is removed.
    pub(crate) fn release(&mut self, gpu: &mut Inner) {
        self.tables.release(gpu);
        self.words.release(&mut gpu.arena);
    }

    /// Words per row that the mark's kind uses.
    pub(crate) fn stride(&self) -> u32 {
        self.kind().stride()
    }

    /// Extra words per row.
    pub(crate) fn extras(&self) -> u32 {
        self.compiled.as_ref().map_or(0, |c| c.drawing.extras)
    }

    /// Words per row: the kind's, then the extras.
    pub(crate) fn width(&self) -> u32 {
        self.stride() + self.extras()
    }

    /// An endpoint's page table and row width, taken from the same packed descriptor that
    /// resolves its rows. A region relocation therefore updates draw uniforms and tables together.
    pub(crate) fn end_layout(&self, end: usize) -> [u32; 2] {
        let Some([start, _]) = self.region.filter(|_| end < self.ends.len()) else {
            return [wgsl::NONE, 0];
        };
        let at = (self.offsets.ends - start) as usize + end * wgsl::END_WORDS as usize;
        [self.written[at + wgsl::END_STATE as usize], self.written[at + wgsl::END_STRIDE as usize]]
    }

    /// Words per row for state and focus pages. Focus begins on demand and keeps its pages
    /// afterwards, so moving the pointer or clearing a selection does not churn allocations.
    pub(crate) fn kept_widths(&self, focus: bool) -> [(Kept, u32); 2] {
        [(Kept::State, self.width()), (Kept::Focus, u32::from(focus || self.words.pages(Kept::Focus).width > 0))]
    }

    /// What its channels and fitted domains read besides its own table's static fields. This picks
    /// their pipeline variant. Before the mark compiles, it reads no joins, samples, or view state.
    pub(crate) fn reads(&self) -> crate::gpu::pipelines::Reads {
        let Some(program) = self.compiled.as_ref().map(|c| &c.program) else {
            return crate::gpu::pipelines::Reads::NONE;
        };
        let viewing = [wgsl::OP_SELECTED, wgsl::OP_HOVERED, wgsl::OP_RELATED, wgsl::OP_POINTER, wgsl::OP_ZOOM];
        crate::gpu::pipelines::Reads {
            joined: program.columns.iter().any(|c| c.from.is_some()),
            timed: program.columns.iter().any(|c| c.sampled),
            viewed: program.code.iter().any(|op| viewing.contains(&op[0])),
        }
    }

    /// The `PATH_` code its pipelines are built for, as [`Mark::path`](crate::Mark) decides it.
    pub(crate) fn path(&self) -> u32 {
        self.compiled.as_ref().map_or(wgsl::PATH_ENDS, |c| c.drawing.path)
    }

    /// Traces measure along their screen axis; other dashed or flowing paths accumulate lengths.
    pub(crate) fn measures_paths(&self) -> bool {
        self.path() != wgsl::PATH_TRACE && self.mark.measures_paths()
    }

    /// Whether a list numbers its instances: strokes whose rows have different segment counts
    /// (through a geometry column, along great circles, or fanning into their vertices), and areas,
    /// whose rows have different triangle counts.
    pub(crate) fn listed(&self) -> bool {
        let Some(compiled) = &self.compiled else { return false };
        match self.kind().primitive() {
            Primitive::Strokes => compiled.drawing.geometry != wgsl::NONE || self.curved(),
            Primitive::Triangles => self.path() == wgsl::PATH_GEOMETRY,
            Primitive::Points => false,
        }
    }

    /// Whether its edges take more than one segment between their endpoints without bends: along
    /// great circles, or where parallel edges fan into their vertices. The GPU counts each edge's
    /// segments, and the total is read back to size the segment list.
    pub(crate) fn curved(&self) -> bool {
        matches!(self.path(), wgsl::PATH_ENDS | wgsl::PATH_BENDS) && (self.geodesic || (self.fans && self.laned()))
    }

    /// Reads what its lanes ask of its list again once the lane column it draws is replaced. A
    /// column swaps in on the frame its derivation's table is the one `derived` holds, so the two
    /// agree.
    pub(crate) fn follow_lanes(&mut self, derived: &crate::derive::Derivations) {
        let Some(compiled) = &self.compiled else { return };
        let at = self.tables.column_generation(compiled.drawing.lane);
        if at != self.lanes_at {
            let style = self.mark.style();
            (self.lanes, self.lanes_at) = (derived.laned(&style.data, &style.table), at);
        }
    }

    /// Whether its edges run in lanes beside the other edges joining the same two vertices. A theme
    /// without parallel edges derives no lanes, so none of its marks are.
    pub(crate) fn laned(&self) -> bool {
        let Some(compiled) = &self.compiled else { return false };
        compiled.drawing.lane != wgsl::NONE && self.tables.holds(compiled.drawing.lane)
    }

    /// Instances its list needs space for: every path's segments plus the fans of rows off their
    /// family's middle and the segments along great circles, as last counted, or every area's
    /// triangles.
    pub(crate) fn segment_capacity(&self) -> u32 {
        let rows = (self.rows + self.exits) as usize;
        let Some(compiled) = &self.compiled else { return 1 };
        let points = self.tables.points(compiled.drawing.geometry) as usize;
        if self.kind().primitive() == Primitive::Triangles {
            return (points / 3).max(1) as u32;
        }
        if self.path() == wgsl::PATH_GEOMETRY {
            return points.max(1) as u32;
        }
        let fanned = if self.fans && self.laned() { 2 * self.lanes.aside as usize } else { 0 };
        let pieces = if self.geodesic { (self.segments.found.value as usize).max(rows * 4 + fanned) } else { fanned };
        (points + rows + pieces).max(1) as u32
    }

    /// A bit mask of the channels that place its rows and labels: row position, size, and
    /// visibility, a trace's scale and offset, and label text.
    pub(crate) fn placing_channels(&self) -> u32 {
        let sizes = ["radius", "width", "height", "atLeast", "atMost"];
        self.channels_named(&["position", "elevation", "visible", "trace", "text"]) | self.channels_named(&sizes)
    }

    /// A bit mask of the channels that set where its rows draw and how they are stroked: those
    /// that place them, and a stroke's dash.
    pub(crate) fn shaping_channels(&self) -> u32 {
        self.placing_channels() | self.channels_named(&["dash"])
    }

    /// A bit mask of its channels named any of `names`.
    pub(crate) fn channels_named(&self, names: &[&str]) -> u32 {
        let Some(compiled) = &self.compiled else { return 0 };
        compiled
            .program
            .channels
            .iter()
            .enumerate()
            .fold(0, |mask, (k, c)| if names.contains(&&*c.name) { mask | 1 << k } else { mask })
    }

    /// Whether this frame rewrites the rows its comets ride: their flow evaluates, or a transition
    /// moves them. Their travel catches up first, at the flows it was made at.
    pub(crate) fn rewrites_comets(&self) -> bool {
        let flows = self.dirty & self.channels_named(&["flow"]) != 0;
        self.mark.flows() && (flows || self.remap != wgsl::NONE || self.carry)
    }

    /// A version of where its rows are drawn: `place_version`, or while a transition runs,
    /// `version`, which changes every frame that eases them. The flag says which one it is.
    pub(crate) fn places_drawn(&self) -> (bool, u64) {
        if self.transition.is_some() { (true, self.version) } else { (false, self.place_version) }
    }

    /// Fitted domains the program reduces.
    pub(crate) fn reductions(&self) -> u32 {
        self.compiled.as_ref().map_or(0, |c| c.program.domains.len() as u32)
    }

    /// A bit mask of the channels whose inputs include any of `deps`.
    pub(crate) fn channels_reading(&self, deps: Deps) -> u32 {
        let Some(compiled) = &self.compiled else { return 0 };
        compiled
            .program
            .channels
            .iter()
            .enumerate()
            .fold(0, |mask, (k, c)| if c.reads.deps.intersects(deps) { mask | 1 << k } else { mask })
    }

    /// Marks the channels and domains that read any of `columns` dirty. They evaluate over `blocks`,
    /// the row blocks whose rows read what changed, in their own table or through a join. A fitted
    /// domain reads every row, so with one that changed, every row evaluates.
    pub(crate) fn columns_changed(&mut self, columns: u64, blocks: Option<&[u32]>) {
        let Some(compiled) = &self.compiled else { return };
        let program = &compiled.program;
        let reduce = program.domains.iter().any(|d| d.columns & columns != 0);
        let mut channels = 0;
        for (k, channel) in program.channels.iter().enumerate() {
            if channel.reads.columns & columns != 0 || (reduce && channel.reads.deps.intersects(Deps::DOMAIN)) {
                channels |= 1 << k;
            }
        }
        // Rows whose endpoint references changed resolve their endpoints again.
        let ends = program
            .ends
            .iter()
            .any(|end| end.column != wgsl::NONE && columns & Reads::column(end.column as usize) != 0);
        self.dirty_rows(channels, blocks.filter(|_| !reduce));
        self.reduce |= reduce;
        if ends {
            self.unresolved.add(blocks);
        }
        self.packed = false;
    }

    /// Marks `channels` to evaluate next frame over the row blocks `blocks`, or over every row for
    /// `None`. An empty block list marks nothing.
    pub(crate) fn dirty_rows(&mut self, channels: u32, blocks: Option<&[u32]>) {
        if channels != 0 && blocks.is_none_or(|b| !b.is_empty()) {
            self.dirty |= channels;
            self.blocks.add(blocks);
        }
    }

    /// Whether any of `columns` holds static values that ease when they change: values a channel
    /// that eases reads, or the path a stroke follows. A column only shaders read, such as a lane,
    /// or only a label's text reads, changes at once.
    pub(crate) fn static_columns(&self, columns: u64) -> bool {
        let Some(compiled) = &self.compiled else { return false };
        let program = &compiled.program;
        let geometry = compiled.drawing.geometry;
        let eased = program.channels.iter().filter(|c| c.eases).fold(0, |mask, c| mask | c.reads.columns)
            | if geometry == wgsl::NONE { 0 } else { 1 << geometry.min(63) };
        program.columns.iter().enumerate().any(|(i, c)| !c.sampled && columns & eased & (1 << i.min(63)) != 0)
    }

    /// Rows in row blocks `blocks` were rewritten in place, and every other row is unchanged. Those
    /// blocks evaluate every channel, constants included. A fitted domain reads every row, so with
    /// one, every row evaluates.
    pub(crate) fn rows_rewritten(&mut self, blocks: &[u32]) {
        let Some(compiled) = &self.compiled else { return };
        if !compiled.program.domains.is_empty() {
            return self.all_dirty();
        }
        self.slots_bound(blocks);
    }

    /// Slots `blocks` received pages of other rows. Those blocks evaluate every channel, constants
    /// included, and resolve their endpoints. The data itself is unchanged, so fitted domains stay
    /// valid.
    pub(crate) fn slots_bound(&mut self, blocks: &[u32]) {
        let Some(compiled) = &self.compiled else { return };
        let ends = !compiled.program.ends.is_empty() && !blocks.is_empty();
        self.dirty_rows(self.every_channel(), Some(blocks));
        if ends {
            self.unresolved.add(Some(blocks));
        }
    }

    /// A bit mask of every channel of its program.
    pub(crate) fn every_channel(&self) -> u32 {
        let n = self.compiled.as_ref().map_or(0, |compiled| compiled.program.channels.len());
        if n >= 32 { u32::MAX } else { (1 << n) - 1 }
    }

    /// Marks every channel dirty over every row, and every row's endpoints unresolved.
    pub(crate) fn all_dirty(&mut self) {
        if let Some(compiled) = &self.compiled {
            self.dirty = self.every_channel();
            self.blocks = Blocks::All;
            self.reduce = !compiled.program.domains.is_empty();
            if !compiled.program.ends.is_empty() {
                self.unresolved = Blocks::All;
            }
        }
    }

    /// Compiles the mark against the datasets `all` in `context`, and keeps its failures. It stays
    /// uncompiled while its dataset or table is missing, or with its error when it does not fit.
    pub(crate) fn compile(&mut self, all: &[Snapshot], context: Context<'_>, gpu: &mut Inner) {
        if self.twin {
            return;
        }
        self.tables.release(gpu);
        self.compiled = None;
        self.trace_fit = None;
        self.fitted.clear();
        self.packed = false;
        self.failures = match compile::compile(&self.mark, all, context) {
            Ok(Some(mut compiled)) => {
                if compiled.failures.is_empty() {
                    self.trace_fit = super::trace_fit::RowFit::for_mark(&self.mark, all).map(Box::new);
                }
                self.fitted.resize(compiled.program.domains.len(), None);
                self.code.clone_from(&compiled.program.code);
                self.constants.clone_from(&compiled.program.constants);
                self.spans = vec![DomainSpan::default(); compiled.program.extents.len()];
                let failures = std::mem::take(&mut compiled.failures);
                self.compiled = Some(compiled);
                self.all_dirty();
                failures
            }
            Ok(None) => Vec::new(),
            Err(error) => vec![error],
        };
    }

    /// Whether `data` changes a schema the mark compiled against, or is a dataset an uncompiled
    /// mark reads.
    pub(crate) fn stale(&self, data: &Snapshot) -> bool {
        match &self.compiled {
            None => *data.name() == self.mark.style().data || self.mark.joins().contains(data.name()),
            Some(compiled) => {
                compiled.schemas.iter().any(|(name, schema)| name == data.name() && *schema != data.schema())
            }
        }
    }

    /// Words the mark's program region needs: column descriptors and tables, ranges, code,
    /// constants, end tables, the marker palette, runs, page tables, and blends.
    pub(crate) fn packed_len(&self) -> u32 {
        let Some(compiled) = &self.compiled else { return 0 };
        (self.tables.len()
            + 2 * compiled.program.ranges.len()
            + 4 * self.code.len()
            + self.constants.len()
            + super::ends::words(&self.ends)
            + compiled.drawing.markers.palette.len()
            + self.drawing().map_or(0, |d| 1 + (d.runs.len() + 1) * wgsl::RUN_WORDS as usize)
            + self.words.len()) as u32
            + self.stride()
            + self.extras()
    }

    /// How each word of a row blends while the mark eases toward what its channels evaluate. Stored
    /// numbers and colors interpolate, a position's high words move by their offset, and other
    /// stored words snap to the new value, as does the number of a channel that does not ease. A
    /// word no channel stores keeps its value.
    fn blends(&self) -> Vec<u32> {
        let mut blends = vec![wgsl::BLEND_KEEP; self.width() as usize];
        let mut set = |word: u32, blend: u32| {
            if let Some(b) = blends.get_mut(word as usize) {
                *b = blend;
            }
        };
        let program = self.compiled.as_ref().map(|compiled| &compiled.program);
        let channels = || program.into_iter().flat_map(|program| program.channels.iter().zip(&program.ranges));
        let eases = |at: usize| !channels().any(|(c, &[start, end])| !c.eases && (start..end).contains(&(at as u32)));
        for (at, &[op, word, ..]) in self.code.iter().enumerate() {
            match op {
                wgsl::OP_STORE if eases(at) => set(word, wgsl::BLEND_NUMBER),
                wgsl::OP_STORE_COLOR => set(word, wgsl::BLEND_COLOR),
                wgsl::OP_STORE_POSITION | wgsl::OP_POSITION => {
                    set(word, wgsl::BLEND_POSITION);
                    set(word + 1, wgsl::BLEND_POSITION);
                    set(word + 2, wgsl::BLEND_SNAP);
                    set(word + 3, wgsl::BLEND_SNAP);
                    set(word + wgsl::VERTEX_FLAGS - wgsl::VERTEX_POSITION, wgsl::BLEND_SNAP);
                }
                wgsl::OP_STORE | wgsl::OP_STORE_FLAG | wgsl::OP_STORE_CODE | wgsl::OP_STORE_RANGE => {
                    set(word, wgsl::BLEND_SNAP);
                }
                _ => {}
            }
        }
        // Evaluation writes these for every vertex row: its flags' units and its size range.
        if self.kind() == MarkKind::Vertices {
            set(wgsl::VERTEX_FLAGS, wgsl::BLEND_SNAP);
            set(wgsl::VERTEX_RANGE, wgsl::BLEND_SNAP);
        }
        blends
    }

    /// Appends the mark's words, which start at program-buffer word `base`, and records each part's
    /// offset.
    pub(crate) fn pack(&mut self, base: u32, out: &mut Vec<u32>) {
        if self.compiled.is_none() {
            return;
        }
        let start = out.len();
        let at = |out: &Vec<u32>| base + (out.len() - start) as u32;
        // Column descriptors start at a whole texel, so a shader reads each in two fetches.
        while !at(out).is_multiple_of(4) {
            out.push(0);
        }
        let columns = at(out);
        self.tables.pack(columns, out);
        self.pack_tail(columns, at(out), out);
        self.packed_generation = self.tables.generation();
    }

    /// Appends to `out` the words that follow the column tables, from program-buffer word `base`,
    /// and notes where each kind starts. `columns` is where the column descriptors start.
    pub(crate) fn pack_tail(&mut self, columns: u32, base: u32, out: &mut Vec<u32>) {
        let compiled = self.compiled.as_ref().expect("compiled mark");
        let start = out.len();
        let at = |out: &Vec<u32>| base + (out.len() - start) as u32;
        let ranges = at(out);
        out.extend(compiled.program.ranges.iter().flatten());
        let code = at(out);
        out.extend(self.code.iter().flatten());
        let constants = at(out);
        out.extend(&self.constants);
        let ends = at(out);
        super::ends::pack(&self.ends, &compiled.program.ends, ends, out);
        let palette = at(out);
        out.extend(&compiled.drawing.markers.palette);
        let blends = at(out);
        out.extend(self.blends());
        let runs = if self.drawing().is_some() { at(out) } else { wgsl::NONE };
        out.extend(self.runs());
        let mut pages = [wgsl::NONE; 4];
        for (kept, blocks) in self.words.tables() {
            pages[kept as usize] = at(out);
            out.extend(blocks);
        }
        self.offsets = Offsets { columns, ranges, code, constants, ends, palette, blends, runs, pages };
    }
}

/// The row blocks (pages of held rows) to process next: all of them, or a list of those that
/// changed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Blocks {
    All,
    Listed(Vec<u32>),
}

impl Default for Blocks {
    fn default() -> Blocks {
        Blocks::Listed(Vec::new())
    }
}

impl Blocks {
    /// Adds the blocks `blocks` names, or every block for `None`.
    pub(crate) fn add(&mut self, blocks: Option<&[u32]>) {
        match (&mut *self, blocks) {
            (Blocks::All, _) => {}
            (Blocks::Listed(listed), Some(more)) => listed.extend_from_slice(more),
            (Blocks::Listed(_), None) => *self = Blocks::All,
        }
    }

    /// Adds every block of `other`, keeping each listed block once.
    pub(crate) fn merge(&mut self, other: &Blocks) {
        match other {
            Blocks::All => *self = Blocks::All,
            Blocks::Listed(more) => self.add(Some(more)),
        }
        if let Blocks::Listed(listed) = self {
            listed.sort_unstable();
            listed.dedup();
        }
    }

    /// The listed blocks, or `None` for every block.
    pub(crate) fn listed(&self) -> Option<&[u32]> {
        match self {
            Blocks::All => None,
            Blocks::Listed(listed) => Some(listed),
        }
    }

    /// The blocks within a mark's `rows` held rows, ascending and without repeats.
    pub(crate) fn of(&self, rows: u32) -> Vec<u32> {
        let count = rows.div_ceil(wgsl::PAGE_ROWS);
        match self {
            Blocks::All => (0..count).collect(),
            Blocks::Listed(listed) => {
                let mut blocks: Vec<u32> = listed.iter().copied().filter(|&b| b < count).collect();
                blocks.sort_unstable();
                blocks.dedup();
                blocks
            }
        }
    }
}

/// The row count of each page of `held` rows, of which the first `live` are not exits. A `paged`
/// table gets a full page per slot, since each slot evaluates as a whole page. An unpaged table's
/// rows are split into pages. Exits follow in either case.
pub(crate) fn page_rows(live: u32, held: u32, paged: bool) -> Vec<u32> {
    (0..held.div_ceil(wgsl::PAGE_ROWS))
        .map(|p| {
            let start = p * wgsl::PAGE_ROWS;
            if paged && start < live { wgsl::PAGE_ROWS } else { held.min(start + wgsl::PAGE_ROWS) - start }
        })
        .collect()
}
