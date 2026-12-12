//! Time tiles: the histories of sampled fields, fetched in spans as the sets drawing them need,
//! from the files [`Snapshot::to_tiles`](crate::Snapshot::to_tiles) writes. Each field a mark reads needs its
//! coarsest spans, which are drawn as placeholders for any span still loading. A line tracing a
//! field needs the spans at the level of detail the plot window draws at, middle first. A mark
//! showing a field at the view's coordinate needs the frames around that coordinate, and until
//! they land, those around the coordinate it showed before (see [`Seeks`]). A drawn span
//! adds its entries to the set's dataset, and a span no longer drawn removes them. A span the
//! trace drew stays until the spans that replace it land, so a trace turning coarser draws the
//! finer spans meanwhile. The files of one manifest never change: a refresh that finds a new
//! manifest starts over, and one that finds the same fetches again only what failed. A live
//! recording (see `live.rs`) grows by appends instead.

mod live;

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use rustc_hash::{FxHashMap, FxHashSet};

use super::Span;
use super::retry::Retry;
use super::sets::{FieldReads, Reading, Updated};
use super::tiling::{Decoding, Kept, Pieces, Requested, Tiling};
use crate::data::{
    Field, FieldIndex, Levels, Listed, MAX_LEVEL, Manifest, Name, Patch, Run, Samples, Snapshot, bucket_frames, detail,
};
use crate::derive::Jobs;
use crate::host::Request;
use crate::{Error, Pending};

// A cached seek can resolve one binary comparison per pass, then its two raw tiles. A trace
// can refine once per summary level. Asynchronous misses resume when their fetch completes.
const MAX_REFINEMENTS: u32 = u64::BITS + 2 + MAX_LEVEL;

/// The spans of one manifest's sampled fields, shared by every set drawing them. Holds the base
/// dataset without their entries, each field's fetched and decoded spans, and how many times a
/// base was opened. For a live recording, its tiles.
pub(crate) struct Fetched {
    live: Option<Arc<Mutex<super::Live>>>,
    manifest: Manifest,
    /// The spans' URL template, and the base's URL, resolved against the manifest's URL.
    url: String,
    base_url: String,
    base: Base,
    /// Each field's spans, by its place among the files: a manifest's list, or for a live
    /// recording the fields that joined it, which views meet as they draw them.
    pub(super) fields: Vec<Tiling<Span>>,
    opened: u64,
}

/// The base dataset, without its sampled fields' entries, as it arrives.
enum Base {
    /// Being fetched, after a fetch that failed with this retry, if any.
    Fetching(Pending<Vec<u8>>, Option<Retry>),
    Landed(Snapshot),
    /// It could not be read: a fetch that failed, fetched again after its retry, or bytes that
    /// are not a dataset, read again only after a refresh.
    Failed(Error, Option<Retry>),
}

impl Fetched {
    /// The spans of a live recording, `live`, whose span template resolves against `url`.
    pub(super) fn live(url: &str, live: Arc<Mutex<super::Live>>) -> Self {
        let state = live.lock().unwrap_or_else(PoisonError::into_inner);
        let manifest = Manifest {
            schema: crate::data::FrameSchema::Current,
            data: String::new(),
            url: state.template.clone(),
            fields: Vec::new(),
        };
        let base = Base::Landed(Snapshot::new(state.recording.snapshot().name().clone()));
        let url = crate::url::resolve(url, &state.template);
        drop(state);
        Self { fields: Vec::new(), manifest, base, live: Some(live), url, base_url: String::new(), opened: 0 }
    }
    /// Opens the fields that `manifest`, fetched from `url`, lists. Their base dataset is fetched
    /// immediately.
    pub(crate) fn open(url: &str, manifest: Manifest, jobs: &Jobs<'_>) -> Fetched {
        let base_url = crate::url::resolve(url, &manifest.data);
        Fetched {
            live: None,
            url: crate::url::resolve(url, &manifest.url),
            base: Base::Fetching(jobs.fetch(&Request::new(base_url.clone())), None),
            base_url,
            fields: manifest.fields.iter().map(|_| Tiling::default()).collect(),
            manifest,
            opened: 0,
        }
    }

    /// Takes `manifest`, fetched again from `url`. One that differs starts over. The same one
    /// fetches the base and the spans that failed again, without waiting for their retry.
    pub(crate) fn refresh(&mut self, url: &str, manifest: Manifest, jobs: &Jobs<'_>) {
        if manifest != self.manifest {
            let opened = self.opened + 1;
            *self = Fetched::open(url, manifest, jobs);
            self.opened = opened;
            return;
        }
        if let Base::Failed(_, retry) = self.base {
            self.base = Base::Fetching(jobs.fetch(&Request::new(self.base_url.clone())), retry);
        }
        for tiling in &mut self.fields {
            tiling.renew(|_| false);
        }
    }

    /// Fetches and decodes in progress.
    pub(crate) fn under_way(&self) -> usize {
        usize::from(matches!(self.base, Base::Fetching(..))) + self.fields.iter().map(Tiling::under_way).sum::<usize>()
    }

    /// Takes the base dataset once it arrives: a patch applied to an empty dataset. Each set draws
    /// it under the tiles' name, so the patch need not name one. A fetch that failed runs again
    /// after its retry, and a cancelled one at once.
    fn settle(&mut self, jobs: &Jobs<'_>) {
        let fetch = |url: &str, retry| Base::Fetching(jobs.fetch(&Request::new(url.to_owned())), retry);
        match &self.base {
            Base::Fetching(pending, last) => {
                let last = *last;
                let Some(landed) = pending.take() else { return };
                self.base = match landed {
                    Ok(bytes) => {
                        let patch = Patch::from_bytes(&bytes);
                        let base = patch.and_then(|patch| {
                            Snapshot::new(patch.data.clone().unwrap_or_else(|| Name::from("base"))).applied(patch)
                        });
                        base.map_or_else(
                            |error| Base::Failed(error.at(self.manifest.data.as_str()), None),
                            Base::Landed,
                        )
                    }
                    Err(Error::Cancelled) => fetch(&self.base_url, last),
                    Err(error) => Base::Failed(error, Some(Retry::after(last, jobs.waker()))),
                };
            }
            Base::Failed(_, Some(retry)) if retry.due() => self.base = fetch(&self.base_url, Some(*retry)),
            Base::Landed(_) | Base::Failed(..) => {}
        }
    }
}

/// What a set draws of one field: each span drawn, with the tick it landed at.
type FieldSpans = FxHashMap<Span, u64>;

/// The spans a set draws of a live recording's field, in order, with the entries drawn of each.
type Selection = Vec<(Span, Range<u64>)>;

/// What one set draws of time tiles: the base it draws, whether its dataset holds that base yet,
/// and for each field by table and name, the spans it draws.
pub(crate) struct Drawing {
    /// The recording's version, what was read, and the bits of the coordinate shown at the last
    /// update that left nothing loading.
    settled: Option<(crate::data::Version, Reading, Option<u64>)>,
    /// For each field of a live recording the set's dataset holds, by table and name, its file and
    /// the spans drawn.
    selected: FxHashMap<(Name, Name), (usize, Selection)>,
    opened: u64,
    based: bool,
    fields: FxHashMap<(Name, Name), FieldSpans>,
}

impl Drawing {
    pub(crate) fn new(fetched: &Fetched) -> Drawing {
        Drawing {
            settled: None,
            selected: FxHashMap::default(),
            opened: fetched.opened,
            based: false,
            fields: FxHashMap::default(),
        }
    }

    /// Spans drawn.
    pub(crate) fn drawn(&self) -> usize {
        self.fields.values().map(FieldSpans::len).sum::<usize>()
            + self.selected.values().map(|(_, spans)| spans.len()).sum::<usize>()
    }

    /// Updates `data`, set `set`'s dataset `name`, to what `reading` reads of it while the set
    /// shows coordinate `shown`, from what `fetched` holds, and says what it found.
    pub(crate) fn update(
        &mut self,
        set: u64,
        name: &Name,
        data: &mut Snapshot,
        (reading, shown): (&Reading, Option<f64>),
        fetched: &mut Fetched,
        jobs: &Jobs<'_>,
    ) -> Updated {
        fetched.settle(jobs);
        if let Some(live) = fetched.live.clone() {
            return self.update_live(set, name, data, (reading, shown), fetched, jobs, &live);
        }
        // Once a new base arrives, the set draws it from scratch. Until then it keeps drawing what
        // it drew, and the view keeps the version before until each wanted span draws something.
        let mut updated = Updated::default();
        if self.opened != fetched.opened {
            if matches!(fetched.base, Base::Fetching(..)) {
                return Updated::loading();
            }
            *self = Drawing::new(fetched);
            updated.rebased = true;
        }
        if !self.based {
            match &fetched.base {
                Base::Fetching(..) => return Updated::loading(),
                Base::Failed(error, _) => return Updated { failure: Some(error.clone()), ..updated },
                Base::Landed(base) => {
                    *data = base.renamed(name.clone());
                    for listed in &fetched.manifest.fields {
                        data.sampled(&listed.table, &listed.field, |samples| {
                            samples.reads(listed.frames.clone());
                            samples.recorded = recorded_bounds(listed);
                            true
                        });
                    }
                    self.based = true;
                    updated.changed = true;
                }
            }
        }
        let Fetched { manifest, url, fields, .. } = fetched;
        for (k, listed) in manifest.fields.iter().enumerate() {
            let reads = reading.reads(name, &listed.table, &listed.field);
            let tiling = &mut fields[k];
            let field = (listed.table.clone(), listed.field.clone());
            if reads == FieldReads::default() {
                if let Some(mut spans) = self.fields.remove(&field) {
                    tiling.release(set);
                    updated.changed |= draw(&mut spans, tiling, &[], listed, data);
                }
                continue;
            }
            let drawn_spans = self.fields.entry(field).or_default();
            let rows = data.table(&listed.table).map_or(0, crate::data::Table::len);
            let mut at = At { url: url.as_str(), field: k, listed, rows };
            // Drawn spans may locate the window more precisely, which may need finer spans. Repeat
            // until the wanted spans stop changing, so a placeholder is never mistaken for data.
            let (mut asked, mut last) = (None, None);
            for _ in 0..=MAX_REFINEMENTS {
                let samples = sampled(data, listed);
                let seeks = Seeks::of(reading, shown, name, listed);
                let wanted = listed.wanted(name, samples, reads, reading, &seeks.all);
                if asked.as_ref() == Some(&wanted) {
                    break;
                }
                let drawn = tiling.update(set, &wanted, 0, &mut at, jobs);
                updated.changed |= draw(drawn_spans, tiling, &drawn.keys, listed, data);
                last = Some((drawn, seeks));
                asked = Some(wanted);
            }
            if let Some((drawn, seeks)) = &last {
                updated.add(drawn);
                updated.seeking |= drawn.standing_in && !seeks.landed(listed, sampled(data, listed));
            }
        }
        updated
    }
}

/// The coordinates marks sample one field at: those the view shows now (`at`), which are what the
/// set waits for, and with them those it showed before (`all`), whose frames it keeps until the
/// new ones land.
pub(super) struct Seeks {
    at: Vec<f64>,
    pub(super) all: Vec<f64>,
}

impl Seeks {
    /// The seeks of field `listed` of dataset `name`, for a set showing coordinate `shown`.
    pub(super) fn of(reading: &Reading, shown: Option<f64>, name: &Name, listed: &Listed) -> Seeks {
        let lags = reading.lags(name, &listed.table, &listed.field);
        let last = || listed.index.last;
        let sampled_at = |at| {
            lags.clone()
                .map(move |lag| crate::data::SamplePoint::coordinate(Some(at), lag, last).unwrap_or(f64::INFINITY))
        };
        let at: Vec<_> = sampled_at(reading.at).collect();
        let mut all = at.clone();
        if let Some(shown) = shown.filter(|shown| shown.to_bits() != reading.at.to_bits()) {
            all.extend(sampled_at(shown));
        }

        Seeks { at, all }
    }

    /// Whether `samples` show all a read of the field ever will at each coordinate the view shows
    /// now.
    pub(super) fn landed(&self, listed: &Listed, samples: Option<&Samples>) -> bool {
        self.at.iter().all(|&at| settled(&listed.frames, samples, at))
    }
}

/// The frame a read at `at` shows of a field over `frames`, where `samples` hold it and the frame
/// after it, which the read mixes toward.
fn held_at(frames: &Range<u64>, samples: &Samples, at: f64) -> Option<u64> {
    let frame = samples.frame_at(at)?;
    (frame + 1 == frames.end || samples.at(frame + 1).is_some_and(|next| at < next)).then_some(frame)
}

/// Whether a read at `at` of a field over `frames` shows all it ever will from `samples`: they hold
/// its frame and the one after, or nothing is recorded that early.
fn settled(frames: &Range<u64>, samples: Option<&Samples>, at: f64) -> bool {
    if frames.is_empty() || at.is_nan() {
        return true;
    }
    samples.is_some_and(|samples| {
        held_at(frames, samples, at).is_some()
            || samples.recorded.is_some_and(|([first, _], _)| at < first)
            || samples.at(frames.start).is_some_and(|first| at < first)
    })
}

/// Makes field `listed` in `data` hold exactly the entries of spans `drawn`, sharing the pages
/// `tiling` decoded each into, so every set draws a span from the same pages. `spans` records when
/// each span landed. A span fetched again leaves and arrives in one change, so it never blinks. A
/// manifest's spans never change, so the samples keep their lineage (see `Samples::lineage`)
/// through every change, and a plot draws again only the columns a span's entries reach (see
/// `view/slate.rs`). Returns whether it changed.
fn draw(spans: &mut FieldSpans, tiling: &Tiling<Span>, drawn: &[Span], listed: &Listed, data: &mut Snapshot) -> bool {
    let current = |span: &Span, landed: u64| drawn.contains(span) && tiling.landed(span) == landed;
    let gone: Vec<Span> = spans.iter().filter(|(s, landed)| !current(s, **landed)).map(|(s, _)| *s).collect();
    let arrived: Vec<Span> =
        drawn.iter().filter(|s| spans.get(s).is_none_or(|landed| *landed != tiling.landed(s))).copied().collect();
    if gone.is_empty() && arrived.is_empty() {
        return false;
    }
    let changed = data.sampled(&listed.table, &listed.field, |samples| {
        let before = samples.clone();
        for span in &gone {
            samples.remove(&listed.run(*span));
        }
        for span in &arrived {
            if let Some(source) = tiling.samples(span) {
                samples.borrow_run(source, &listed.run(*span));
            }
        }
        if !before.is_empty() {
            samples.same_lineage(&before);
        }
        samples.recorded = recorded_bounds(listed);
        true
    });
    if changed {
        for span in &gone {
            spans.remove(span);
        }
        spans.extend(arrived.iter().map(|s| (*s, tiling.landed(s))));
    }
    changed
}

/// The samples `data` holds for the field `listed` names.
fn sampled<'a>(data: &'a Snapshot, listed: &Listed) -> Option<&'a Samples> {
    match data.table(&listed.table)?.field_named(&listed.field)? {
        Field::Sampled(samples, _) => Some(samples),
        _ => None,
    }
}

fn recorded_bounds(listed: &Listed) -> Option<([f64; 2], Option<[f32; 2]>)> {
    let index = &listed.index;
    let first = index.anchors.first()?;
    (Some(first.0) == listed.levels.first_frame()).then_some(([first.1, index.last?], index.domain))
}

impl Listed {
    /// The spans a view needs of the field, sampled at each of `seeks` (see [`wanted`]).
    fn wanted(
        &self,
        dataset: &Name,
        samples: Option<&Samples>,
        reads: FieldReads,
        reading: &Reading,
        seeks: &[f64],
    ) -> Vec<Span> {
        let mut spans = wanted(&self.frames, samples, reads, reading, seeks, self.chunk, &self.levels, &self.index);
        if reading.requests.is_empty() {
            return spans;
        }
        let mut seen: FxHashSet<Span> = spans.iter().copied().collect();
        let chunk = u64::from(self.chunk);
        for (_, _, _, runs) in
            reading.requests.iter().filter(|(d, t, f, _)| (d, t, f) == (dataset, &self.table, &self.field))
        {
            for run in runs.iter() {
                for index in self
                    .levels
                    .within(run.level, run.entries.clone())
                    .flat_map(|entries| entries.start / chunk..entries.end.div_ceil(chunk))
                {
                    let key = Span { level: run.level as u8, index };
                    if seen.insert(key) {
                        spans.push(key);
                    }
                }
            }
        }
        spans
    }

    /// The entries span `key` covers of the field: `chunk` of its level, up to the last whole
    /// bucket of the field's frames.
    fn run(&self, key: Span) -> Run {
        let level = u32::from(key.level);
        let start = key.index * u64::from(self.chunk);
        let end = start.saturating_add(u64::from(self.chunk)).min(self.frames.end / bucket_frames(level));
        Run { level, entries: start..end }
    }
}

/// The spans a view needs of a field covering `frames`, nearest first. A point mark needs the
/// raw frames around each coordinate of `seeks` it samples the field at. An indexed field supplies
/// its whole-recording color range and bounds for that seek.
/// A trace needs placeholders and the level of detail its window draws at,
/// middle first, then the finer spans of the frames past that level's whole buckets (see
/// `covering`). That is what the trace draws, so what is fetched is what is drawn. The window's
/// position among the frames comes from the samples already held, as precisely as they allow.
#[expect(clippy::too_many_arguments, reason = "one field: its frames, what is held, and what is read")]
fn wanted(
    frames: &Range<u64>,
    samples: Option<&Samples>,
    reads: FieldReads,
    reading: &Reading,
    seeks: &[f64],
    chunk: u32,
    levels: &Levels,
    index: &FieldIndex,
) -> Vec<Span> {
    let chunk = u64::from(chunk);
    // The spans holding `level`'s entries `entries`.
    let spans = |level: u32, entries: &Range<u64>| {
        (entries.start / chunk..entries.end.div_ceil(chunk)).map(move |index| Span { level: level as u8, index })
    };
    let top = levels.top();
    // A window draws at most a bucket's eight entries per pixel column, within what a trace holds.
    let drawable = reading.most.min(bucket_frames(1) * u64::from(reading.columns.max(1)));
    let placeholders = usize::try_from(drawable.div_ceil(chunk)).unwrap_or(usize::MAX);
    let mut wanted = Vec::new();
    if reads.trace {
        wanted.extend(levels.at(top).iter().flat_map(|&[start, end]| spans(top, &(start..end))).take(placeholders));
    }
    let held = samples.filter(|s| !s.is_empty());
    if reads.sample && !frames.is_empty() {
        for &at in seeks {
            seek(frames, held, at, chunk, levels, index, &mut wanted);
        }
    }
    if reads.trace {
        // Frames past those held may lie in view, where the samples cannot place the window, so
        // there it runs on to the field's first or last frame.
        let mut window = match (held, reading.across) {
            (Some(samples), Some(across)) => {
                let window = samples.across(across);
                let start = if window.start <= samples.start() { frames.start } else { window.start };
                let end = if window.end >= samples.end() { frames.end } else { window.end };
                start..end.max(start)
            }
            _ => frames.clone(),
        };
        if let Some(until) = reading.until.filter(|t| t.is_finite()) {
            if !frames.is_empty() && index.last.is_some_and(|last| until < last) {
                seek(frames, held, until, chunk, levels, index, &mut wanted);
            }
            let end = held.and_then(|s| held_at(frames, s, until)).map(|frame| frame + 1).or_else(|| {
                let next = index.anchors.partition_point(|a| a.1 <= until);
                index.anchors.get(next).map(|a| a.0)
            });
            window.end = end.unwrap_or(window.end).clamp(window.start, window.end);
            // Keep the successor when it starts a new tile so a warm lookup stays exact.
            if !window.is_empty() && window.end < frames.end && window.end.is_multiple_of(chunk) {
                wanted.push(Span { level: 0, index: window.end / chunk });
            }
        }
        // A trace draws from one level: the one whose entries fit a pixel column, or a coarser one
        // when the trace may not hold that many. Fine spans between coarse placeholders would
        // break the line where they overlap.
        let level = if reading.until.is_some() {
            top
        } else {
            detail(window.end - window.start, reading.columns, reading.most).min(top)
        };
        let mut runs = Vec::new();
        covering(levels, window, level, &mut runs);
        for run in &runs {
            if run.level != level {
                continue;
            }
            let indices = run.entries.start / chunk..run.entries.end.div_ceil(chunk);
            let middle = indices.start + (indices.end - indices.start).saturating_sub(1) / 2;
            wanted.extend((0..indices.end - indices.start).map(|offset| {
                let index = if offset % 2 == 0 { middle - offset / 2 } else { middle + offset.div_ceil(2) };
                Span { level: level as u8, index }
            }));
        }
        for run in runs.iter().filter(|run| run.level != level) {
            wanted.extend(spans(run.level, &run.entries));
        }
    }
    let mut seen = FxHashSet::default();
    wanted.retain(|span| {
        let start = span.index * chunk;
        seen.insert(*span) && levels.within(u32::from(span.level), start..start.saturating_add(chunk)).next().is_some()
    });
    wanted
}

/// Finds the raw tile containing the last coordinate at or before `at`, and asks for it and the one
/// after, so a view playing through never waits at a tile's last frame. Each probe compares the
/// exact first coordinate of a tile, which an aligned summary also stores. Keep the probed spans
/// while seeking so a cold read resumes the same binary search as they land. With the first probe
/// it asks for the tile the index places `at` in, as if the frames between two anchors were
/// evenly spaced. Where they are, a cold seek takes one round.
fn seek(
    frames: &Range<u64>,
    samples: Option<&Samples>,
    at: f64,
    chunk: u64,
    levels: &Levels,
    index: &FieldIndex,
    wanted: &mut Vec<Span>,
) {
    let raw = levels.at(0);
    let Some(&[_, end]) = raw.last() else { return };
    let last = (end - 1) / chunk;
    if at == f64::INFINITY {
        wanted.push(Span { level: 0, index: last });
        return;
    }
    let around = |tile: u64| (tile..=(tile + 1).min(last)).map(|index| Span { level: 0, index });
    // During playback the current raw tile usually already holds both sides. It is enough to
    // keep those tiles; the summaries used to find them can leave the cache.
    if let Some(frame) = samples.and_then(|samples| held_at(frames, samples, at)) {
        wanted.extend(around(frame / chunk));
        return;
    }
    let first_raw = raw[0][0];
    let (mut lo, mut hi) = (first_raw / chunk, last);
    let next = index.anchors.partition_point(|a| a.1 <= at);
    if let Some(upper) = index.anchors.get(next) {
        if upper.0 <= first_raw {
            return;
        }
        hi = ((upper.0 - 1) / chunk).min(last);
    }
    if let Some(anchor) = next.checked_sub(1) {
        lo = lo.max(index.anchors[anchor].0 / chunk).min(last);
        let ends = Some(index.anchors[anchor].1).zip(index.anchors.get(anchor + 1).map(|a| a.1).or(index.last));
        if let Some((a, b)) = ends.filter(|(a, b)| lo < hi && a < b) {
            let within = ((at - a) / (b - a)).clamp(0.0, 1.0) * (hi - lo + 1) as f64;
            let guess = lo + (within as u64).min(hi - lo);
            wanted.push(Span { level: 0, index: guess });
            // Once it lands, its first frame tells which side of it `at` lies.
            match samples.and_then(|samples| samples.at(guess * chunk)) {
                Some(first) if first <= at => lo = guess,
                Some(_) if guess > lo => hi = guess - 1,
                _ => {}
            }
        }
    }
    while lo < hi {
        let probe = (lo + (hi - lo).div_ceil(2)) * chunk;
        let i = raw.partition_point(|r| r[1] <= probe);
        let Some(first) = raw.get(i).map(|r| r[0].max(probe)).filter(|&f| f / chunk <= hi) else {
            let Some(previous) = i.checked_sub(1).and_then(|i| raw.get(i)) else { return };
            hi = (previous[1] - 1) / chunk;
            continue;
        };
        let mid = first / chunk;
        let level = (1..=levels.top())
            .rev()
            .find(|&level| {
                let span = bucket_frames(level);
                first.is_multiple_of(span) && levels.within(level, first / span..first / span + 1).next().is_some()
            })
            .unwrap_or(0);
        let entry = first / bucket_frames(level);
        wanted.push(Span { level: level as u8, index: entry / chunk });
        let Some(t) = samples.and_then(|s| s.coordinate(level, entry, 0)) else { return };
        if t <= at {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    wanted.extend(around(lo));
}

/// Covers the window with recorded runs, descending only through gaps in the selected level.
fn covering(levels: &Levels, window: Range<u64>, level: u32, runs: &mut Vec<Run>) {
    if window.is_empty() {
        return;
    }
    let width = bucket_frames(level);
    let mut next = window.start;
    for entries in levels.within(level, window.start / width..window.end.div_ceil(width)) {
        let start = entries.start * width;
        if level > 0 && next < start {
            covering(levels, next..start, level - 1, runs);
        }
        next = entries.end * width;
        runs.push(Run { level, entries });
    }
    if level > 0 && next < window.end {
        covering(levels, next..window.end, level - 1, runs);
    }
}

/// Locates a field's spans: the spans' URL template and the field's place among the files. Each
/// span is decoded as the entries of `listed`, with `rows` rows. An archived span of a live
/// recording holds every entry it covers.
struct At<'a> {
    url: &'a str,
    field: usize,
    listed: &'a Listed,
    rows: usize,
}

impl Pieces<Span> for At<'_> {
    fn is_time_span(&self) -> bool {
        true
    }

    fn request(&mut self, span: Span, _: &Jobs<'_>) -> Requested {
        Requested::Fetch(Request::new(Manifest::span(self.url, self.field, u32::from(span.level), span.index)))
    }

    fn decode(&self, key: Span, _: &[u64], bytes: &Arc<Vec<u8>>, jobs: &Jobs<'_>) -> Decoding {
        let Listed { table, field, .. } = self.listed;
        let span = self.listed.run(key);
        Decoding::TimeSpan(jobs.spawn(crate::host::Job::time_span(
            table,
            field,
            span.level,
            self.listed.levels.within(span.level, span.entries),
            self.rows,
            bytes,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tail_handoff_seeks_the_archived_prefix_after_an_append_and_reopen() {
        let first = 8_u64.pow(7);
        let grid = crate::Data::new("d");
        grid.apply(crate::Table::new("t", crate::Ids::count(1))).unwrap();
        let mut recording = crate::Recording::new(grid.snapshot(), Some(8), 1 << 20).unwrap();
        let tail = crate::FrameRun::raw(first, [first as f64], [5.]);
        recording.append(1, Patch::new().frames("t", "v", tail)).unwrap();
        recording.append(2, Patch::new().append("t", [first as f64 + 1.], [("v", vec![6.])])).unwrap();
        let manifest = recording.manifest("base.latk", "{field}/{level}/{index}.latk");
        let manifest = Manifest::from_bytes(manifest.as_bytes()).unwrap().unwrap();
        let field = &manifest.fields[0];
        assert_eq!(field.index.anchors[0].0, first);
        assert_eq!(field.index.domain, None);
        assert!(recorded_bounds(field).is_none());
        // Resolve cold probes against an archive whose timestamps equal frame numbers.
        let mut samples = Samples::over(field.frames.clone());
        for _ in 0..32 {
            let mut wanted = Vec::new();
            seek(&field.frames, Some(&samples), 19.5, 8, &field.levels, &field.index, &mut wanted);
            for key in wanted {
                let run = field.run(key);
                if samples.contains_run(&run) {
                    continue;
                }
                let width = bucket_frames(run.level);
                let mut times = Vec::new();
                for entry in run.entries.clone() {
                    times.push((entry * width) as f64);
                    if run.level > 0 {
                        times.push(((entry + 1) * width - 1) as f64);
                    }
                }
                let buckets = if run.level == 0 {
                    vec![]
                } else {
                    vec![crate::BucketInfo { signature: [0; 32], mixed: vec![] }; run.len()]
                };
                samples.insert(&run, &times, &vec![1.; times.len()], 1, &buckets).unwrap();
            }
            if held_at(&field.frames, &samples, 19.5) == Some(19) {
                return;
            }
        }
        panic!("the archived raw tile did not land");
    }

    #[test]
    fn a_lagged_read_of_the_latest_seeks_from_the_fields_last_coordinate() {
        let name = Name::from("d");
        let listed = Listed {
            table: "t".into(),
            field: "v".into(),
            chunk: 8,
            levels: Levels::full(&(0..24), 0),
            frames: 0..24,
            index: Arc::new(FieldIndex {
                domain: None,
                stride: 1,
                anchors: [0, 8, 16].map(|f| crate::data::Anchor(f, f as f64)).to_vec(),
                last: Some(23.),
            }),
        };

        let reading = Reading {
            at: f64::INFINITY,
            lags: vec![(name.clone(), listed.table.clone(), listed.field.clone(), 20_f64.to_bits())],
            ..Reading::default()
        };
        let indexed = Seeks::of(&reading, None, &name, &listed);
        assert_eq!(indexed.all, [3.]);
    }

    #[test]
    fn a_table_only_base_draws_only_spans_matching_its_advertised_ranges() {
        let end = 3 * bucket_frames(12);
        let base = Patch::new().set(crate::Table::new("t", crate::Ids::count(1))).to_bytes();
        let mut samples = Samples::default();
        let run = Run { level: 12, entries: 0..1 };
        samples
            .insert(&run, &[10., 20.], &[1., 7.], 1, &[crate::BucketInfo { signature: [1; 32], mixed: vec![] }])
            .unwrap();
        let partial = samples.span_bytes("t", "v", 1, &[run]);
        samples
            .insert(
                &Run { level: 12, entries: 2..3 },
                &[30., 40.],
                &[2., 6.],
                1,
                &[crate::BucketInfo { signature: [2; 32], mixed: vec![] }],
            )
            .unwrap();
        let runs = samples.runs();
        let bucket = samples.span_bytes("t", "v", 1, &runs);
        let listed = Listed {
            table: "t".into(),
            field: "v".into(),
            chunk: 8,
            levels: Levels::of(&runs, 12),
            frames: 0..end,
            index: Arc::new(FieldIndex {
                domain: Some([1., 7.]),
                stride: 1,
                anchors: vec![crate::data::Anchor(0, 10.)],
                last: Some(40.),
            }),
        };
        for (bytes, valid) in [(bucket, true), (partial, false), (Vec::new(), false)] {
            let fetch: crate::tiles::Fetch = Arc::new({
                let base = base.clone();
                move |request: &Request| {
                    Pending::ready(match request.url.as_ref() {
                        "base.latk" => Ok(base.clone()),
                        "12/0.latk" => Ok(bytes.clone()),
                        path => Err(Error::Io(format!("unexpected file {path}").into())),
                    })
                }
            });
            let counters = crate::gpu::work::Counters::default();
            let errors = Arc::default();
            let jobs = Jobs::new(None, std::task::Waker::noop(), &counters, &errors).fetching(Some(&fetch));
            let manifest = Manifest {
                schema: crate::data::FrameSchema::Current,
                data: "base.latk".into(),
                url: "{level}/{index}.latk".into(),
                fields: vec![listed.clone()],
            };
            let mut fetched = Fetched::open("frames.json", manifest, &jobs);
            let mut drawing = Drawing::new(&fetched);
            let mut data = Snapshot::new("d");
            let reading = Reading {
                columns: 1,
                most: 1,
                fields: vec![("d".into(), listed.table.clone(), listed.field.clone(), FieldReads::TRACE)],
                ..Reading::default()
            };
            let mut updated = Updated::default();
            for _ in 0..3 {
                updated = drawing.update(1, &"d".into(), &mut data, (&reading, None), &mut fetched, &jobs);
            }
            assert_eq!(updated.failure.is_none(), valid);
            assert_eq!(updated.standing_in, !valid);
            let samples = sampled(&data, &listed).unwrap();
            assert_eq!(samples.end(), end);
            assert_eq!(samples.coordinate(12, 0, 1), valid.then_some(20.));
            assert_eq!(samples.coordinate(12, 1, 1), None);
            assert_eq!(samples.coordinate(12, 2, 1), valid.then_some(40.));
            let spans = drawing.fields.get_mut(&(listed.table.clone(), listed.field.clone())).unwrap();
            assert_eq!(spans.len(), usize::from(valid));
            assert_eq!(draw(spans, &fetched.fields[0], &[], &listed, &mut data), valid);
            assert!(sampled(&data, &listed).unwrap().is_empty());
        }
    }

    #[test]
    fn every_set_draws_a_span_from_the_pages_it_was_decoded_into_once() {
        let data = crate::Data::new("d");
        data.apply(crate::Table::new("t", crate::Ids::count(2))).unwrap();
        let at: Vec<f64> = (0..64).map(f64::from).collect();
        let values: Vec<f64> = at.iter().flat_map(|&t| [t, -t]).collect();
        data.apply(Patch::new().append("t", &at, [("v", values)])).unwrap();
        let mut files = FxHashMap::default();
        let written = data.snapshot().to_tiles(8, |path, bytes| {
            files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        });
        written.unwrap();
        let manifest: Manifest = serde_json::from_slice(&files["frames.json"]).unwrap();
        let fetch: crate::tiles::Fetch = Arc::new(move |request: &Request| {
            Pending::ready(files.get(&*request.url).cloned().ok_or_else(|| Error::Io("no such file".into())))
        });
        let (counters, errors) = (crate::gpu::work::Counters::default(), Arc::default());
        let jobs = Jobs::new(None, std::task::Waker::noop(), &counters, &errors).fetching(Some(&fetch));
        let mut fetched = Fetched::open("frames.json", manifest, &jobs);
        let reading = Reading {
            across: Some([0., 63.]),
            columns: 1000,
            most: 1000,
            fields: vec![("d".into(), "t".into(), "v".into(), FieldReads::TRACE)],
            ..Reading::default()
        };
        // The pages each of two sets draws the frames from.
        let pages: Vec<Vec<crate::data::PageId>> = [1, 2]
            .into_iter()
            .map(|set| {
                let (mut drawing, mut drawn) = (Drawing::new(&fetched), Snapshot::new(Name::from("d")));
                for _ in 0..16 {
                    let updated = drawing.update(set, &"d".into(), &mut drawn, (&reading, None), &mut fetched, &jobs);
                    if !updated.standing_in && fetched.under_way() == 0 {
                        break;
                    }
                }
                assert_eq!(drawn.get("t", 1_u64, "v", 37.0), Some(crate::Value::Number(-37.0)), "set {set} draws");
                let samples = sampled(&drawn, &fetched.manifest.fields[0]).unwrap();
                let ids = samples.axis_pages(0, 0..64).into_iter().map(|(page, _)| page.id);
                ids.chain(samples.pages(0, 0, 0, 0..64).into_iter().map(|(page, _)| page.id)).collect()
            })
            .collect();
        assert_eq!(pages[0].len(), 16, "eight spans of frames, each a page of coordinates and one of values");
        assert_eq!(pages[0], pages[1], "the sets share the span's pages");
    }

    #[test]
    fn a_trace_fetches_the_one_level_it_draws_from() {
        let traced = |most: u64, level: u8| {
            let reading = Reading { columns: 1000, most, ..Reading::default() };
            let all = wanted(
                &(0..100_000),
                None,
                FieldReads::TRACE,
                &reading,
                &[],
                64,
                &Levels::full(&(0..100_000), 5),
                &FieldIndex::empty(),
            );
            all.into_iter().filter(|span| span.level == level).count()
        };
        // 100,000 frames over 1,000 columns draw from level 2, whose 1,562 whole buckets of 64
        // frames each fit a column, in 25 spans.
        assert_eq!(traced(u64::MAX, 2), 25);
        // A trace that may hold only 512 entries draws from level 3 across the whole window,
        // rather than a middle of level 2 between coarse placeholders.
        assert_eq!(traced(512, 3), 4);
    }

    #[test]
    fn a_sparse_xy_trace_requests_only_occupied_spans_across_large_gaps() {
        let far = 1 << 42;
        let levels = Levels::of(&[Run { level: 0, entries: 1..2 }, Run { level: 0, entries: far..far + 1 }], 0);
        let reading = Reading { columns: 64, most: 1024, until: Some(f64::INFINITY), ..Reading::default() };
        let spans = wanted(&(0..far + 1), None, FieldReads::TRACE, &reading, &[], 8, &levels, &FieldIndex::empty());
        assert_eq!(spans, [Span { level: 0, index: 0 }, Span { level: 0, index: far / 8 }]);
    }

    #[test]
    fn every_frame_a_trace_shows_is_fetched_at_a_level_that_holds_it() {
        // Five whole buckets of 512 frames, and three frames past them that only finer levels hold.
        let frames = 0..512 * 5 + 3;
        let reading = Reading { columns: 4, most: u64::MAX, ..Reading::default() };
        let levels = Levels::full(&frames, 3);
        let wanted = wanted(&frames, None, FieldReads::TRACE, &reading, &[], 8, &levels, &FieldIndex::empty());
        for frame in frames.clone() {
            let fetched = wanted.iter().any(|span| {
                let entry = frame / bucket_frames(u32::from(span.level));
                levels.within(u32::from(span.level), entry..entry + 1).next().is_some() && entry / 8 == span.index
            });
            assert!(fetched, "frame {frame} is fetched: {wanted:?}");
        }
    }
}
