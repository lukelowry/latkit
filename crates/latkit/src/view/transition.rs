//! Transitions: a mark whose options, static data, or rows change eases from its previous state.
//!
//! When a transition starts, each row's shown state is frozen into the mark's frozen words at the
//! row's new index: from the same index when no row moved, or gathered by id when rows were added,
//! removed, or reordered. Rows that left are frozen after the new rows and fade out there.
//!
//! While the mark eases, its channels write its settled words, once per change. Each frame the
//! clock moves, the ease pass writes every row's shown state from its frozen and settled words by
//! the mark's progress, and sets which rows fade. So draws, probes, and bounds read eased state
//! without knowing a transition runs, and no channel runs just to ease. When no row matches one
//! shown before, as when another dataset replaces the drawn one, every row enters with its
//! evaluated state and only fades in.
//!
//! The frozen and settled words are paged like the state, and kept only while a transition runs. A
//! stroke's geometry column keeps its table from the start of the transition, and its paths morph
//! from it point by point.
//!
//! Without an ease, a flowing mark whose rows moved still begins a zero-length transition: it shows
//! the new state at once, and its comets carry their travel over to the rows' new places.
//!
//! A transition eases only the row blocks whose rows change. When values change and no row moves,
//! the transition lists the blocks written. The frame it starts in freezes every row once, into
//! the frozen and the settled words alike, so the settled words hold each row's state and channels
//! evaluate only what changed. From then on the ease pass covers the listed blocks alone. A block
//! whose rows evaluate while the transition runs joins it, and a change that begins another
//! transition freezes only the blocks eased. When it ends, only those blocks evaluate their final
//! state. Rows that moved, a new scene, and domains fitted over every row ease every block.

use std::sync::Arc;

use super::View;
use super::clock::Clock;
use super::drawing::{Drawing, Holds};
use super::marks::{Holding, Shown};
use super::pending::Blocks;
use super::variants::Stage;
use super::words::Kept;
use crate::data::{RowIds, Table};
use crate::gpu::Inner;
use crate::scene::mark::MarkKind;
use crate::shader::{self as wgsl, PAGE_ROWS};

/// A running transition: its start on the view's clock, its length in seconds, and the row blocks
/// it eases. Rows of other blocks show their state, which nothing changed.
pub(crate) struct Transition {
    start: f64,
    seconds: f64,
    pub(crate) blocks: Blocks,
}

/// What the frame a transition starts in freezes. Every frame begins with none.
pub(crate) struct Freeze {
    /// Where the transition's remap words start, which a raster pass freezes it from, or `NONE`
    /// in a frame that starts none.
    pub(crate) remap: u32,
    /// Whether rows froze at new places, so their comets follow them.
    pub(crate) carry: bool,
    /// The row blocks frozen: every block of a transition that finds none running, otherwise the
    /// blocks the transition eases.
    pub(crate) blocks: Blocks,
    /// Whether the frozen rows are written to the settled words too, so those hold every row's
    /// state and channels evaluate only what changed.
    pub(crate) settles: bool,
}

impl Default for Freeze {
    fn default() -> Freeze {
        Freeze { remap: wgsl::NONE, carry: false, blocks: Blocks::default(), settles: false }
    }
}

/// A transition waiting for the frame that freezes it.
pub(crate) struct Begin {
    /// Each new row's old row, then each exit's old row, when rows moved. `None` when every row
    /// kept its index.
    sources: Option<Vec<u32>>,
    /// Whether no new row matches one shown before, so rows only fade in and out.
    fades: bool,
    /// The row blocks whose rows change: those written, when no row moved, else every block.
    blocks: Blocks,
}

impl Transition {
    /// Eased progress on `clock`, from 0 to 1. A zero-length transition is at 1 from the start.
    pub(crate) fn motion(&self, clock: &Clock) -> f32 {
        if self.seconds <= 0.0 { 1.0 } else { clock.eased(self.start, self.seconds) as f32 }
    }

    fn done(&self, clock: &Clock) -> bool {
        clock.done(self.start, self.seconds)
    }
}

/// How rows moved from `old` to `new`: each new row's old row (`NONE` if it entered), and the old
/// rows that left. `None` when every row kept its index.
pub(crate) fn remap(old: &Table, new: &Table) -> Option<(Vec<u32>, Vec<u32>)> {
    if old.structure == new.structure && old.order == new.order {
        return None;
    }
    if old.order == new.order && new.len() >= old.len() {
        // Rows keep their index, except in rewritten pages: there a row whose id changed enters,
        // and the row it replaced leaves.
        let mut sources: Vec<u32> = (0..new.len()).map(|r| if r < old.len() { r as u32 } else { wgsl::NONE }).collect();
        let mut exits = Vec::new();
        for block in rewritten(old, new).unwrap_or_default() {
            let rows = (block * PAGE_ROWS) as usize..(((block + 1) * PAGE_ROWS) as usize).min(old.len());
            for r in rows.filter(|&r| old.ids.key(r) != new.ids.key(r)) {
                sources[r] = wgsl::NONE;
                if old.ids.key(r).is_some() {
                    exits.push(r as u32);
                }
            }
        }
        return Some((sources, exits));
    }
    // Each row is looked up by id in the other table, from the smaller side.
    let mut sources = vec![wgsl::NONE; new.len()];
    let mut exits = Vec::new();
    if old.len() <= new.len() {
        for o in 0..old.len() {
            match old.ids.key(o).and_then(|key| new.row(key)) {
                Some(r) => sources[r] = o as u32,
                None => exits.push(o as u32),
            }
        }
    } else {
        let mut kept = vec![false; old.len()];
        for (r, source) in sources.iter_mut().enumerate() {
            if let Some(o) = new.ids.key(r).and_then(|key| old.row(key)) {
                kept[o] = true;
                *source = o as u32;
            }
        }
        exits.extend((0..old.len()).filter(|&o| !kept[o]).map(|o| o as u32));
    }
    Some((sources, exits))
}

/// The row blocks of `new` holding rows that `old` did not hold at the same index, assuming every
/// other row kept its index: blocks whose id pages changed, and blocks past `old`'s rows. `None`
/// when the ids cannot tell, as between counted and listed ids.
pub(crate) fn rewritten(old: &Table, new: &Table) -> Option<Vec<u32>> {
    let pages = |len: usize| (len as u32).div_ceil(PAGE_ROWS);
    match (&old.ids, &new.ids) {
        (RowIds::Count(a), RowIds::Count(b)) if b >= a => Some((*a / PAGE_ROWS..pages(*b as usize)).collect()),
        (RowIds::Listed(a), RowIds::Listed(b)) if b.len() >= a.len() => {
            let (a, b) = (a.pages(), b.pages());
            Some((0..b.len()).filter(|&p| a.get(p).is_none_or(|page| page.id != b[p].id)).map(|p| p as u32).collect())
        }
        _ => None,
    }
}

/// How held rows moved from `old` to `new`: each new held row's old held row (`NONE` if it
/// entered), and the old drawn rows that left. `None` when every row kept its held row, as in a
/// paged table whose order is unchanged, regardless of what the camera draws.
pub(crate) fn moved(old: &Holding, new: &Holding) -> Option<(Vec<u32>, Vec<u32>)> {
    if old.origin != new.origin {
        // Another dataset of the same name: every row enters, and every row drawn leaves.
        return Some((vec![wgsl::NONE; held(new) as usize], drawn(old)));
    }
    match (&old.drawing, &new.drawing) {
        (None, None) => remap(&old.table, &new.table),
        (Some(a), Some(b)) if a.order.id() == b.order.id() && old.table.order == new.table.order => None,
        _ => Some(follow(old, new)),
    }
}

/// Held rows: the table's rows, or its drawing's live held rows.
fn held(holding: &Holding) -> u32 {
    holding.drawing.as_ref().map_or(holding.table.len() as u32, |d| d.live())
}

/// The held rows `holding` draws, except those fading out with their tiles.
fn drawn(holding: &Holding) -> Vec<u32> {
    match &holding.drawing {
        None => (0..holding.table.len() as u32).collect(),
        Some(drawing) => drawing
            .runs
            .iter()
            .filter(|run| run.fade != wgsl::FADE_OUT)
            .flat_map(|run| run.held..run.held + run.len)
            .collect(),
    }
}

/// How rows moved between holdings with different orders: each new held row is traced to its old
/// held row, by index while the table's row order is unchanged, otherwise by id.
fn follow(old: &Holding, new: &Holding) -> (Vec<u32>, Vec<u32>) {
    let same = old.table.order == new.table.order;
    let source = |h: u32| match &new.drawing {
        Some(drawing) => drawing.source(h),
        None => (h < new.table.len() as u32).then_some(h),
    };
    let held_of = |r: usize| match &old.drawing {
        Some(drawing) => drawing.held_row(r as u32),
        None => (r < old.table.len()).then_some(r as u32),
    };
    let mut kept = vec![false; held(old) as usize];
    let sources: Vec<u32> = (0..held(new))
        .map(|h| {
            let Some(r) = source(h).map(|r| r as usize) else { return wgsl::NONE };
            let was = if same {
                (r < old.table.len()).then_some(r)
            } else {
                new.table.ids.key(r).and_then(|key| old.table.row(key))
            };
            let Some(at) = was.and_then(held_of) else { return wgsl::NONE };
            if let Some(k) = kept.get_mut(at as usize) {
                *k = true;
            }
            at
        })
        .collect();
    let exits = drawn(old).into_iter().filter(|&h| !kept.get(h as usize).copied().unwrap_or(false)).collect();
    (sources, exits)
}

/// Whether every new row kept its index or entered.
pub(crate) fn in_place(sources: &[u32]) -> bool {
    sources.iter().enumerate().all(|(r, &s)| s == r as u32 || s == wgsl::NONE)
}

/// The slots of `new` holding rows that `old` did not hold there: slots whose page is new to them,
/// slots whose page gained appended rows, and slots of kept rows that changed.
pub(crate) fn bound(old: Option<&Drawing>, new: &Drawing) -> Vec<u32> {
    let grown = old.map_or(u32::MAX, |old| old.order.len() / PAGE_ROWS);
    let appended = old.is_some_and(|o| o.order.len() != new.order.len());
    (0..new.slot_count())
        .filter(|&s| match new.holds(s) {
            Holds::Free => false,
            held => {
                let alike = old.is_some_and(|o| o.holds_alike(new, s));
                !alike || matches!(held, Holds::Page(page) if appended && page >= grown)
            }
        })
        .map(|s| s as u32)
        .collect()
}

/// Whether two holdings hold the same rows in the same layout: the same origin, row structure, row
/// order, and drawing.
pub(crate) fn holds_alike(a: &Holding, b: &Holding) -> bool {
    let same_drawing = match (&a.drawing, &b.drawing) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        _ => false,
    };
    a.origin == b.origin && a.table.structure == b.table.structure && a.table.order == b.table.order && same_drawing
}

impl Shown {
    /// Takes over `before`'s held rows and their words, as a changed version of the same mark.
    pub(crate) fn inherit(&mut self, before: &mut Shown) {
        self.words = std::mem::take(&mut before.words);
        if self.mark.flows() && before.mark.flows() {
            self.flow_time = before.flow_time;
        }
        self.before = before.before;
        self.rows = before.rows;
        self.holding.clone_from(&before.holding);
        self.version = before.version + 1;
        self.place_version = before.place_version + 1;
        self.shape = std::mem::take(&mut before.shape);
    }

    /// Takes over the slate `before` drew on, as the trace that replaces it on a plot, and shows
    /// it until its own rows draw whole (see `view/slate.rs`).
    pub(crate) fn take_slate(&mut self, before: &mut Shown) {
        self.slate = before.slate.take();
        if let Some(slate) = &mut self.slate {
            slate.pass();
        }
    }

    /// Begins a transition from the mark's current state, with rows moved as `moved` says, if they
    /// moved. `changed` lists the row blocks whose rows changed values, when only those did: the
    /// transition then eases those blocks, and the channels that read the change evaluate there
    /// (see [`columns_changed`](Shown::columns_changed)). Otherwise every row eases and evaluates:
    /// rows moved, the mark itself changed, or a domain is fitted over every row. Does nothing
    /// when the mark showed no rows.
    pub(crate) fn begin(&mut self, moved: Option<(Vec<u32>, Vec<u32>)>, changed: Option<&[u32]>) {
        if self.before == 0 {
            return;
        }
        let fades = moved.as_ref().is_some_and(|(sources, _)| sources.iter().all(|&s| s == wgsl::NONE));
        let sources = moved.map(|(mut sources, exits)| {
            self.exits = exits.len() as u32;
            sources.extend(exits);
            sources
        });
        if sources.is_none() {
            self.exits = 0;
        }
        let mut blocks = match changed.filter(|_| sources.is_none() && self.reductions() == 0) {
            Some(changed) => Blocks::Listed(changed.to_vec()),
            None => Blocks::All,
        };
        // A change that began one earlier this frame eases its blocks too.
        if let Some(waiting) = &self.begin {
            blocks.merge(&waiting.blocks);
        }
        if blocks == Blocks::All {
            self.all_dirty();
        }
        self.begin = Some(Begin { sources, fades, blocks });
    }

    /// Restarts the running transition from the mark's current state, as slots `bound` receive
    /// pages of entering rows. Other rows keep easing toward their settled state, which their
    /// channels already evaluated, and exits keep fading out after the live rows.
    pub(crate) fn restart(&mut self, bound: &[u32]) {
        let mut sources: Vec<u32> = (0..self.live()).collect();
        for &slot in bound {
            let rows = slot * PAGE_ROWS..((slot + 1) * PAGE_ROWS).min(sources.len() as u32);
            sources[rows.start as usize..rows.end as usize].fill(wgsl::NONE);
        }
        // Exits were held after the live rows when the frame began.
        sources.extend(self.before.saturating_sub(self.exits)..self.before);
        self.begin = Some(Begin { sources: Some(sources), fades: false, blocks: Blocks::All });
    }
}

impl View {
    /// Starts every transition beginning this frame, which this frame's raster pass freezes, and
    /// advances the running ones.
    pub(super) fn transitions(&mut self, inner: &mut Inner) {
        // A drag moves rows at once. So does any change until the transition pipelines land, and
        // comets on rows it moved start over.
        let ready = self.can_use(Stage::Changes);
        let seconds = if self.dragging() || !ready { 0.0 } else { self.ease().as_secs_f64() };
        let mut starting: Vec<usize> = (0..self.marks.len()).filter(|&i| self.marks[i].begin.is_some()).collect();
        if seconds == 0.0 {
            // Without an ease, only a flowing mark whose rows moved begins one, for its comets.
            starting.retain(|&i| {
                let shown = &mut self.marks[i];
                let carries = ready
                    && shown.mark.flows()
                    && shown.begin.as_ref().is_some_and(|b| b.sources.is_some() && !b.fades);
                if !carries {
                    shown.begin = None;
                    shown.exits = 0;
                }
                carries
            });
        }
        if !starting.is_empty() {
            let begun = self.write_remap(&starting);
            let start = self.clock.now();
            for (&i, mut blocks) in starting.iter().zip(begun) {
                let shown = &mut self.marks[i];
                // With none running, the frozen and settled words are new: every row is frozen,
                // and unless every row evaluates, written to the settled words as well. A running
                // transition goes on easing its blocks, frozen again from where they are now.
                let running = shown.transition.take();
                shown.freeze.settles = running.is_none() && blocks != Blocks::All;
                if let Some(running) = &running {
                    blocks.merge(&running.blocks);
                }
                shown.freeze.blocks = if running.is_some() { blocks.clone() } else { Blocks::All };
                shown.transition = Some(Transition { start, seconds, blocks });
            }
        }
        for (i, shown) in self.marks.iter_mut().enumerate() {
            let Some(transition) = &shown.transition else { continue };
            // A transition beginning this frame runs through it, as a zero-length one must for its
            // comets.
            if transition.done(&self.clock) && !starting.contains(&i) {
                // One more evaluation writes the final state of every row it eased.
                let done = shown.transition.take().expect("running");
                shown.exits = 0;
                match done.blocks.listed() {
                    Some(blocks) => shown.dirty_rows(shown.every_channel(), Some(blocks)),
                    None => shown.all_dirty(),
                }
                shown.packed = false;
                if shown.tables.frozen().is_some() {
                    shown.tables.thaw(inner);
                }
            } else {
                // Rows ease only when the clock moves. Their channels evaluated once already.
                shown.easing = self.clock.moved();
            }
        }
    }

    /// Writes the remap words from which the raster pass freezes each starting mark's shown state
    /// into its frozen words, per mark: its state pages as the frame began, how many rows showed,
    /// each new row's old row when rows moved, and where the vertices its endpoints reference
    /// moved, if they did. Returns the row blocks each starting mark's change eases.
    fn write_remap(&mut self, starting: &[usize]) -> Vec<Blocks> {
        let gpu = self.gpu.clone();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let mut words: Vec<u32> = Vec::new();
        // For each starting vertex mark whose rows moved: how many it held, then each one's new
        // row.
        let mut moves = vec![wgsl::NONE; self.marks.len()];
        for &i in starting {
            let m = &self.marks[i];
            let Some(sources) = m.begin.as_ref().and_then(|b| b.sources.as_ref()) else { continue };
            if m.kind() != MarkKind::Vertices {
                continue;
            }
            moves[i] = words.len() as u32;
            let at = words.len() + 1;
            words.push(m.before);
            words.resize(at + m.before as usize, wgsl::NONE);
            for (new, &old) in sources.iter().enumerate() {
                if old < m.before {
                    words[at + old as usize] = new as u32;
                }
            }
        }
        let mut begun = Vec::with_capacity(starting.len());
        for &i in starting {
            let shown = &mut self.marks[i];
            let begin = shown.begin.take().expect("starting");
            let before = shown.words.state_before().clone();
            let width = shown.width();
            // If the row width changed, there is nothing to ease from: every row enters, fading in.
            let sources =
                if before.width == width { begin.sources } else { Some(vec![wgsl::NONE; shown.held() as usize]) };
            shown.freeze.carry = sources.is_some();
            begun.push(if sources.is_some() { Blocks::All } else { begin.blocks });
            let header = words.len();
            words.extend([0; 4]);
            words[header] = words.len() as u32;
            words.extend(before.blocks.iter());
            words[header + 1] = shown.before.min(shown.live());
            words[header + 2] = match sources {
                Some(sources) => {
                    let at = words.len() as u32;
                    words.extend(sources);
                    at
                }
                None => wgsl::NONE,
            };
            // Each endpoint, stored in the kind word of its number, follows its vertex where the
            // vertex mark's rows moved.
            let ends: Vec<(u32, u32)> = (0..shown.ends.len())
                .filter_map(|k| Some((k as u32, moves[shown.ends[k].mark?])))
                .filter(|&(_, moved)| moved != wgsl::NONE)
                .collect();
            words[header + 3] = if ends.is_empty() {
                wgsl::NONE
            } else {
                let at = words.len();
                words.resize(at + shown.stride() as usize, wgsl::NONE);
                for (word, moved) in ends {
                    words[at + word as usize] = moved;
                }
                at as u32
            };
            shown.freeze.remap = header as u32;
        }
        let resources = self.resources.as_mut().expect("created before transitions");
        resources.write_remap(device, queue, &words);
        begun
    }

    /// Allocates frozen and settled words for every held row of each mark whose transition starts
    /// or runs, and frees them once it ends. A transition whose words do not fit in the arena is
    /// cancelled, and its rows show their evaluated state at once.
    pub(super) fn fit_easing(&mut self, inner: &mut Inner) {
        let gpu = self.gpu.clone();
        let device = (&gpu.0.device, &gpu.0.queue);
        for shown in &mut self.marks {
            let easing = shown.begin.is_some() || shown.transition.is_some();
            let rows = shown.page_rows();
            let width = if easing { shown.width() } else { 0 };
            let mut fits = true;
            for kept in [Kept::Frozen, Kept::Settled] {
                match shown.words.fit(kept, &rows, width, device, &mut inner.arena) {
                    Some(fitted) => shown.packed &= !fitted.changed,
                    None => fits = false,
                }
            }
            if easing && !fits {
                for kept in [Kept::Frozen, Kept::Settled] {
                    shown.words.fit(kept, &[], 0, device, &mut inner.arena);
                }
                shown.begin = None;
                shown.transition = None;
                shown.exits = 0;
                shown.all_dirty();
                shown.packed = false;
            }
        }
    }
}
