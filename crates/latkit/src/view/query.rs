//! Queries: every row within a radius of a point, every row in a box, and where a row lies on
//! screen.
//!
//! Each mark's probe program answers on the GPU, through the geometry the frame drew. The result is
//! read back a frame or two later and decoded against that frame. A query's results for each mark
//! follow the probe's words in the probe buffer: a hit count and capacity followed by the hits, or
//! a bit per row. Hits arrive in any order and are sorted before they are returned. A mark that
//! found more hits than it kept is queried again with space for all of them. One query runs at a
//! time. The rest wait in order, and a query nobody awaits any more is skipped.

use std::collections::VecDeque;

use rustc_hash::FxHashSet;

use super::View;
use super::event::{Hit, Trigger};
use super::probe::Drew;
use crate::derive::Working;
use crate::gpu::Inner;
use crate::gpu::readback::Readback;
use crate::gpu::shaders as wgsl;
use crate::{Pending, Resolver, Row};

/// Hits kept per mark on the first try. Hits past these are counted but not kept, and the query
/// runs again with space for them.
const HITS: u32 = 1024;

/// The raster operation answering a query.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Hits,
    Boxed,
    Locate,
}

/// A query for the GPU.
pub(crate) enum Ask {
    /// Every row within `radius` CSS pixels of `point`, keeping up to `room` hits of each mark.
    Hits { point: [f32; 2], radius: f32, room: u32, reply: Resolver<Vec<Hit>> },
    /// Every row in the box between two corners. The rows become the selection, with `trigger` as
    /// its cause.
    Boxed { corners: [[f32; 2]; 2], trigger: Trigger },
    /// Where a row lies on screen.
    Locate { row: Row, reply: Resolver<Option<[f32; 2]>> },
}

impl Ask {
    /// Whether nobody awaits its answer any more. A box query selects rows, so it always runs.
    fn cancelled(&self) -> bool {
        match self {
            Ask::Hits { reply, .. } => reply.is_cancelled(),
            Ask::Locate { reply, .. } => reply.is_cancelled(),
            Ask::Boxed { .. } => false,
        }
    }

    /// The frame uniform's query words for it.
    fn words(&self, marks: &[usize], view: &View) -> [f32; 4] {
        match self {
            Ask::Hits { point, radius, .. } => [point[0], point[1], *radius, 0.0],
            Ask::Boxed { corners: [a, b], .. } => [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])],
            Ask::Locate { row, .. } => {
                let index = marks.first().and_then(|&i| view.row_index(i, row)).unwrap_or(u32::MAX);
                [f32::from_bits(index), 0.0, 0.0, 0.0]
            }
        }
    }

    /// The raster operation answering it.
    fn kind(&self) -> Kind {
        match self {
            Ask::Hits { .. } => Kind::Hits,
            Ask::Boxed { .. } => Kind::Boxed,
            Ask::Locate { .. } => Kind::Locate,
        }
    }

    /// How many hits or rows it keeps of a mark with `instances` instances and `rows` rows, and the
    /// words that takes.
    fn room(&self, instances: u32, rows: u32) -> (u32, u32) {
        match self {
            Ask::Hits { room, .. } => {
                let kept = instances.min(*room);
                (kept, 4 + kept * wgsl::HIT_WORDS)
            }
            Ask::Boxed { .. } => (rows, rows.div_ceil(32).next_multiple_of(4)),
            Ask::Locate { .. } => (0, 0),
        }
    }
}

/// Where a query's results for mark `mark` lie: from probe-buffer word `at`, with space for `room`
/// hits or rows.
#[derive(Clone, Copy)]
struct Found {
    mark: usize,
    at: u32,
    room: u32,
}

/// The query this frame runs: the query, where each mark's results go, and the words they take
/// after the probe's.
struct Running {
    ask: Ask,
    found: Vec<Found>,
    words: u32,
}

/// What reading a query's answer needs: the query, where each mark's results are, and what its
/// frame drew.
struct Reading {
    ask: Ask,
    found: Vec<Found>,
    drew: Drew,
}

#[derive(Default)]
pub(crate) struct Queries {
    waiting: VecDeque<Ask>,
    running: Option<Running>,
    /// The query whose answer the GPU is copying back.
    reading: Working<Reading, Readback>,
}

impl Queries {
    /// Takes over `old`'s queries, in order, as when the view moves to a new device. The one being
    /// read back there, and the one running, can no longer land, so they run again here first.
    pub(crate) fn adopt(&mut self, old: &mut Queries) {
        let again = old.reading.abandon().map(|reading| reading.ask);
        let again = again.into_iter().chain(old.running.take().map(|running| running.ask));
        let mut waiting: VecDeque<Ask> = again.chain(old.waiting.drain(..)).collect();
        waiting.append(&mut self.waiting);
        self.waiting = waiting;
    }

    /// Whether a query is running, or waiting to run with someone still awaiting it.
    pub(crate) fn due(&self) -> bool {
        self.running.is_some() || self.waiting.iter().any(|ask| !ask.cancelled())
    }
}

impl View {
    /// Every row of a pickable mark within `radius` CSS pixels of `point`, nearest first, as the
    /// next frames draw them. None under a title, a legend, or a plot's axes, which clip or cover
    /// the marks.
    pub fn pick(&mut self, point: [f32; 2], radius: f32) -> Pending<Vec<Hit>> {
        if !self.marks_show_at(point) {
            return Pending::ready(Ok(Vec::new()));
        }
        let (answer, reply) = Pending::new();
        self.queries.waiting.push_back(Ask::Hits { point, radius: radius.max(0.0), room: HITS, reply });
        self.wake();
        answer
    }

    /// Where `row` lies on screen, in CSS pixels from the top left, as the next frames draw it.
    /// `None` when no mark draws it in view.
    pub fn screen_of(&mut self, row: &Row) -> Pending<Option<[f32; 2]>> {
        let (answer, reply) = Pending::new();
        self.queries.waiting.push_back(Ask::Locate { row: row.clone(), reply });
        self.wake();
        answer
    }

    /// Selects every row in the box between two screen points, with `trigger` as the cause.
    pub(super) fn select_box(&mut self, corners: [[f32; 2]; 2], trigger: Trigger) {
        self.queries.waiting.push_back(Ask::Boxed { corners, trigger });
        self.wake();
    }

    /// The position of `row` among the rows mark `i` draws, if it draws it.
    pub(super) fn row_index(&self, i: usize, row: &Row) -> Option<u32> {
        let shown = self.marks.get(i)?;
        shown.item_of(self.held_of(i, row)?).filter(|&item| item < shown.rows)
    }

    /// The held row of `row` in mark `i`, if the mark holds it.
    pub(super) fn held_of(&self, i: usize, row: &Row) -> Option<u32> {
        let shown = self.marks.get(i)?;
        let style = shown.mark.style();
        if style.data != row.data || style.table != row.table {
            return None;
        }
        let index = self.snapshot(&style.data)?.table(&style.table)?.row(row.id.as_ref())?;
        shown.held_row(index as u32)
    }

    /// Starts the next query this frame if none is in progress, skipping those nobody awaits.
    /// Reserves space for its results after the probe's words, and returns its query words and
    /// whether it reads depth.
    pub(super) fn next_query(&mut self) -> Option<([f32; 4], bool)> {
        if self.queries.running.is_some() || self.queries.reading.busy() {
            return None;
        }
        let ask = std::iter::from_fn(|| self.queries.waiting.pop_front()).find(|ask| !ask.cancelled())?;
        let marks: Vec<usize> = match &ask {
            Ask::Locate { row, .. } => (0..self.marks.len())
                .filter(|&i| self.marks[i].drawable() && self.row_index(i, row).is_some())
                .take(1)
                .collect(),
            _ => (0..self.marks.len()).filter(|&i| self.marks[i].probed()).collect(),
        };
        if marks.is_empty() {
            // No mark can answer: nothing to ask the GPU.
            match ask {
                Ask::Hits { reply, .. } => reply.resolve(Ok(Vec::new())),
                Ask::Boxed { trigger, .. } => self.reselect(Vec::new(), Some(trigger)),
                Ask::Locate { reply, .. } => reply.resolve(Ok(None)),
            }
            return self.next_query();
        }
        let words = ask.words(&marks, self);
        let mut at = wgsl::PROBE_WORDS;
        let mut found = Vec::with_capacity(marks.len());
        for i in marks {
            let (room, taken) = ask.room(self.marks[i].live_instances(), self.marks[i].live());
            self.marks[i].query = at;
            found.push(Found { mark: i, at, room });
            at += taken;
        }
        let device = &self.gpu.0.device;
        self.resources.as_mut().expect("created").fit_probe(device, at);
        let depth = matches!(ask, Ask::Hits { .. });
        self.queries.running = Some(Running { ask, found, words: at - wgsl::PROBE_WORDS });
        Some((words, depth))
    }

    pub(super) fn stroke_demand(&self, probe: bool, claim: bool) -> Vec<super::passes::StrokeDemand> {
        use super::passes::StrokeDemand;
        let mut demand: Vec<_> = self
            .marks
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if probe && m.probed() {
                    StrokeDemand::Segments
                } else if claim && self.labels.slots(i).is_some() {
                    StrokeDemand::Anchors
                } else {
                    StrokeDemand::None
                }
            })
            .collect();
        if let Some(q) = &self.queries.running {
            for f in &q.found {
                match &q.ask {
                    Ask::Locate { row, .. } if matches!(demand[f.mark], StrokeDemand::None) => {
                        if let Some(i) = self.row_index(f.mark, row) {
                            demand[f.mark] = StrokeDemand::One(i);
                        }
                    }
                    Ask::Locate { .. } => {}
                    _ => demand[f.mark] = StrokeDemand::Segments,
                }
            }
        }
        demand
    }

    /// Records the running query's step over every mark it covers, and the copy of its results.
    pub(super) fn run_query(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        reads: &[crate::gpu::screen::StrokeRead],
    ) {
        let Some(Running { ask, found, words }) = self.queries.running.take() else { return };
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let marks: Vec<_> = found.iter().map(|f| (f.mark, f.room, f.at)).collect();
        let around = match &ask {
            Ask::Hits { point, radius, .. } => Some((*point, *radius)),
            _ => None,
        };
        self.probe_pass(encoder, inner, ask.kind(), &marks, around, reads);
        let (at, count) = match &ask {
            Ask::Locate { .. } => (wgsl::PROBE_LOCATE_X, 4),
            _ => (wgsl::PROBE_WORDS, words),
        };
        let probe = self.resources.as_ref().expect("created before queries").probe();
        let readback = Readback::words(&inner.readbacks, device, encoder, probe, at, count, &self.waker);
        let drew = self.drew();
        self.queries.reading.start(0, readback, Reading { ask, found, drew });
    }

    /// Answers a query whose readback has arrived.
    pub(super) fn settle_query(&mut self) {
        let Some((_, Reading { ask, found, drew }, bytes)) = self.queries.reading.landed() else { return };
        let words = match bytes {
            Ok(bytes) => crate::wire::words(&bytes),
            Err(error) => {
                match ask {
                    Ask::Hits { reply, .. } => reply.resolve(Err(error)),
                    Ask::Locate { reply, .. } => reply.resolve(Err(error)),
                    Ask::Boxed { .. } => {}
                }
                return;
            }
        };
        match ask {
            Ask::Hits { point, radius, room, reply } => {
                // If a mark found more hits than it kept, run again with space for all of them.
                let most = found.iter().map(|f| words_at(&words, f.at, 1).first().copied().unwrap_or(0)).max();
                match most.filter(|&most| most > room) {
                    Some(room) => self.queries.waiting.push_front(Ask::Hits { point, radius, room, reply }),
                    None => reply.resolve(Ok(hits(&found, &words, &drew))),
                }
            }
            Ask::Boxed { trigger, .. } => {
                let mut rows = Vec::new();
                let mut seen = FxHashSet::default();
                for f in found.iter().filter(|f| drew.selects(f.mark)) {
                    for (k, &bits) in words_at(&words, f.at, f.room.div_ceil(32)).iter().enumerate() {
                        let mut bits = bits;
                        while bits != 0 {
                            let index = k as u32 * 32 + bits.trailing_zeros();
                            bits &= bits - 1;
                            if let Some(row) = drew.row(f.mark, index)
                                && seen.insert(row.clone())
                            {
                                rows.push(row);
                            }
                        }
                    }
                }
                self.reselect(rows, Some(trigger));
            }
            Ask::Locate { reply, .. } => {
                let shown = words.get(2).is_some_and(|&w| w != 0);
                let point = shown.then(|| [f32::from_bits(words[0]), f32::from_bits(words[1])]);
                reply.resolve(Ok(point));
            }
        }
        self.wake();
    }
}

/// The hits in `words` for `found`, decoded against `drew`, the frame they came from.
fn hits(found: &[Found], words: &[u32], drew: &Drew) -> Vec<Hit> {
    // Nearest first. Among equals, the mark drawn last comes first.
    // Then by row and position, so the order never depends on which hit arrived first. Each row
    // appears once, at its nearest hit.
    let mut kept: Vec<(usize, &[u32; wgsl::HIT_WORDS as usize])> = found
        .iter()
        .flat_map(|f| {
            let count = words_at(words, f.at, 1).first().map_or(0, |&n| n.min(f.room));
            let entries = words_at(words, f.at + 4, count * wgsl::HIT_WORDS);
            entries.as_chunks().0.iter().map(move |entry| (f.mark, entry))
        })
        .collect();
    // Sort by the minor keys first: each sort is stable, so the last one keeps their order in ties.
    let key = |high: u32, low: u32| u128::from(crate::order::pair(high, low));
    crate::order::by_wide_key(&mut kept, |&(_, entry)| key(entry[3], entry[4]) << 32 | u128::from(entry[5]));
    crate::order::by_wide_key(&mut kept, |&(i, entry)| key(entry[1], !(i as u32)) << 64 | key(!entry[2], entry[0]));
    let mut seen = FxHashSet::default();
    let mut hits = Vec::new();
    for (i, entry) in kept {
        if !seen.insert((i, entry[0])) {
            continue;
        }
        hits.extend(drew.hit(i, entry));
    }
    hits
}

/// `len` words from probe-buffer word `at`, in a query answer read back from past the probe's
/// words.
fn words_at(words: &[u32], at: u32, len: u32) -> &[u32] {
    let start = (at - wgsl::PROBE_WORDS) as usize;
    words.get(start..start + len as usize).unwrap_or(&[])
}
