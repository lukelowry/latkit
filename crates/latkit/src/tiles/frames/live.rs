//! The tiles of a live recording. Every view draws from the recording's own pages, and fetches the
//! archived spans it needs that the recording no longer holds.
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

use super::{At, Drawing, Fetched, MAX_REFINEMENTS, recorded_bounds, sampled};
use crate::data::{Listed, Name, Run, Samples, Snapshot, bucket_frames, detail};
use crate::derive::Jobs;
use crate::tiles::Span;
use crate::tiles::sets::{FieldReads, Reading, Updated};
use crate::tiles::tiling::{Drawn, Kept, Tiling};

impl Drawing {
    /// Starts `data` as the recording's dataset named `name`, with each of `fields` holding no
    /// entries yet.
    fn open_live(&mut self, data: &mut Snapshot, head: &Snapshot, name: &Name, fields: &[Listed]) {
        *data = head.renamed(name.clone());
        for listed in fields {
            data.sampled(&listed.table, &listed.field, |s| {
                *s = Samples::over(listed.frames.clone());
                s.recorded = recorded_bounds(listed);
                true
            });
        }
        self.selected.resize_with(fields.len(), Vec::new);
        self.based = true;
    }
    /// Updates `data`, set `set`'s dataset `name`, to what `reading` reads of recording `live`,
    /// as [`update`](Drawing::update) does for a manifest's spans.
    #[allow(clippy::too_many_arguments, reason = "the recording and the set drawing it")]
    pub(super) fn update_live(
        &mut self,
        set: u64,
        name: &Name,
        data: &mut Snapshot,
        reading: &Reading,
        fetched: &mut Fetched,
        jobs: &Jobs<'_>,
        live: &Mutex<super::super::Live>,
    ) -> Updated {
        let (recording, previous, head) = {
            let state = live.lock().unwrap_or_else(PoisonError::into_inner);
            let head = state.recording.snapshot();
            if self.settled.as_ref().is_some_and(|(v, r)| *v == head.version() && r == reading) {
                return Updated::default();
            }
            (state.recording.clone(), state.previous.clone(), head)
        };
        let same_window = self.settled.take().is_some_and(|(_, r)| r == *reading);
        let manifest = recording.listing("", "");
        let mut updated = Updated::default();
        if !self.based {
            self.open_live(data, &head, name, &manifest.fields);
            updated.changed = true;
        }
        for (i, listed) in manifest.fields.iter().enumerate() {
            let reads = reading.reads(name, &listed.table, &listed.field);
            if reads == FieldReads::default() && listed.index.is_some() {
                fetched.fields[i].release(set);
                self.selected[i].clear();
                updated.changed |= keep_bounds(data, listed);
                continue;
            }
            let current = sampled(&head, listed).expect("declared");
            let recent = previous.as_ref().and_then(|p| sampled(&p.head, listed));
            let rows = data.table(&listed.table).expect("declared").len();
            let sees_head =
                reading.across.is_none_or(|[lo, hi]| recording.last()[i].is_some_and(|t| lo <= t && t <= hi));
            if (reads.trace || reads.history)
                && sees_head
                && let Some(p) = &previous
            {
                fetched.promote(i, listed, rows, p, &recording.archived()[i]);
            }
            let tiling = &mut fetched.fields[i];
            if same_window && reads == FieldReads::TRACE {
                let before = sampled(data, listed).expect("declared");
                if before.end() == listed.frames.end {
                    continue;
                }
                let bounds = before.at(0).zip(recording.last()[i]);
                if reading.across.is_none_or(|[lo, hi]| bounds.is_some_and(|(a, b)| lo <= a && b <= hi))
                    && detail(listed.frames.end, reading.columns, reading.most) == 0
                    && let Some(next) =
                        extend_window(before, current, recent, &mut self.selected[i], manifest.chunk, listed.levels)
                {
                    replace_samples(data, listed, next);
                    updated.changed = true;
                    continue;
                }
            }
            let mut last_wanted = None;
            let mut last_drawn = None;
            for _ in 0..=MAX_REFINEMENTS {
                let before = sampled(data, listed).expect("declared").clone();
                let keys = listed.wanted(Some(&before), reads, reading, manifest.chunk);
                if last_wanted.as_ref() == Some(&keys) {
                    break;
                }
                let span_run = |key| archive_run(key, manifest.chunk, listed.frames.end);
                let sources = [Some(&before), Some(current), recent];
                let (mut pages, requests) = locate(&keys, &span_run, sources, &recording.archived()[i]);
                last_wanted = Some(keys);
                let archive = Some((listed, rows, manifest.chunk));
                let mut at = At { url: &fetched.url, field: recording.file_id(i), archive };
                let mut drawn = tiling.update(set, &requests, 0, &mut at, jobs);
                for &key in &drawn.keys {
                    let run = span_run(key);
                    if let Some(samples) = tiling.samples(&key) {
                        pages.push((key, run, samples.clone()));
                    }
                }
                updated.changed |= install_selection(
                    &mut self.selected[i],
                    data,
                    listed,
                    current,
                    &before,
                    &requests,
                    &span_run,
                    &mut drawn,
                    pages,
                );
                last_drawn = Some(drawn);
            }
            if let Some(drawn) = last_drawn {
                updated.add(&drawn);
            }
        }
        if !updated.standing_in && !updated.renewing && updated.failure.is_none() {
            self.settled = Some((head.version(), reading.clone()));
        }
        // The set now owns its selected pages, including any standing in while history loads.
        if let Some(handoff) = &previous {
            live.lock().unwrap_or_else(PoisonError::into_inner).took(set, Some(handoff));
        }
        updated
    }
}

/// A span, the entries it holds, and samples holding them.
type SpanPage = (Span, Run, Samples);

/// For each of `keys`, the first of `sources` that holds its run, or else a request for it when it
/// is archived: before `archived`, per level.
fn locate(
    keys: &[Span],
    run_of: &impl Fn(Span) -> Run,
    sources: [Option<&Samples>; 3],
    archived: &[u64],
) -> (Vec<SpanPage>, Vec<Span>) {
    let mut pages = Vec::new();
    let mut requests = Vec::new();
    for &key in keys {
        let run = run_of(key);
        if let Some(source) = sources.into_iter().flatten().find(|s| s.contains_run(&run)) {
            pages.push((key, run, source.clone()));
        } else if run.entries.end <= archived[run.level as usize] {
            requests.push(key);
        }
    }
    (pages, requests)
}

impl Fetched {
    /// Keeps the summaries field `i` archived since its last handoff as spans (see
    /// `remember_summaries`), once per handoff.
    fn promote(&mut self, i: usize, listed: &Listed, rows: usize, handoff: &crate::tiles::Handoff, ends: &[u64]) {
        if self.promoted[i] != Some(handoff.head.version()) {
            let source = sampled(&handoff.head, listed).expect("declared");
            remember_summaries(&mut self.fields[i], source, &handoff.archived[i], ends, self.manifest.chunk, rows);
            self.promoted[i] = Some(handoff.head.version());
        }
    }
}

/// The entries span `key` holds of a field over frames up to `end`, in spans of `chunk`.
fn archive_run(key: Span, chunk: u32, end: u64) -> Run {
    let level = u32::from(key.level);
    let start = key.index * u64::from(chunk);
    Run { level, entries: start..start.saturating_add(u64::from(chunk)).min(end / bucket_frames(level)) }
}

/// Sets the samples of field `listed` in `data` to `next`.
fn replace_samples(data: &mut Snapshot, listed: &Listed, mut next: Samples) {
    next.recorded = recorded_bounds(listed);
    data.sampled(&listed.table, &listed.field, |s| {
        *s = next;
        true
    });
}

/// A snapshot still describes every field's time span after its tiles are released.
fn keep_bounds(data: &mut Snapshot, listed: &Listed) -> bool {
    let before = sampled(data, listed).expect("declared");
    if before.is_empty() && before.end() == listed.frames.end && before.recorded == recorded_bounds(listed) {
        return false;
    }
    let mut empty = if before.is_empty() { before.clone() } else { Samples::default() };
    empty.reads(listed.frames.clone());
    replace_samples(data, listed, empty);
    true
}

/// Keeps the summaries of `source` archived between `before` and `after`, above level 0, as spans
/// of `tiling`, so a view that turns coarser finds them without fetching. The tile budget counts
/// them, and they go as fetched spans go.
fn remember_summaries(
    tiling: &mut Tiling<Span>,
    source: &Samples,
    before: &[u64],
    after: &[u64],
    chunk: u32,
    rows: usize,
) {
    let chunk = u64::from(chunk);
    for (level, (&start, &end)) in before.iter().zip(after).enumerate().skip(1) {
        for index in start / chunk..end.div_ceil(chunk) {
            let run = Run { level: level as u32, entries: index * chunk..((index + 1) * chunk).min(end) };
            let Some((axis, values)) = run.sizes(rows) else { continue };
            let mut span = Samples::over(run.frames());
            span.borrow_run(source, &run);
            let extents = run.len() * 2 * rows.div_ceil(crate::data::PAGE_ROWS);
            tiling.remember(Span { level: level as u8, index }, span, axis * 8 + values * 4 + extents * 8);
        }
    }
}

/// Makes field `listed` of `data` hold the runs of `pages`, adding only the entries it did not hold.
/// While the spans it requests load, it keeps the spans it drew that cover them. Returns whether it
/// changed.
#[allow(clippy::too_many_arguments, reason = "the field, its selected and requested spans, and the fetched pages")]
fn install_selection(
    selection: &mut Vec<(Span, Range<u64>)>,
    data: &mut Snapshot,
    listed: &Listed,
    current: &Samples,
    before: &Samples,
    requests: &[Span],
    span_run: &impl Fn(Span) -> Run,
    drawn: &mut Drawn<Span>,
    mut pages: Vec<SpanPage>,
) -> bool {
    // Keep what covers the spans that load until they land.
    if drawn.standing_in {
        for (key, entries) in selection.iter() {
            let old = Run { level: u32::from(key.level), entries: entries.clone() };
            let covered = old.frames();
            if requests.iter().any(|key| {
                let need = span_run(*key).frames();
                need.start < covered.end && covered.start < need.end
            }) && !pages.iter().any(|(k, ..)| k == key)
            {
                pages.push((*key, old, before.clone()));
            }
        }
    }
    pages.sort_by_key(|(key, ..)| *key);
    pages.dedup_by_key(|(key, ..)| *key);
    if drawn.bare {
        drawn.bare = requests.iter().any(|key| {
            let need = span_run(*key).frames();
            !pages.iter().any(|(_, run, _)| {
                let held = run.frames();
                held.start < need.end && need.start < held.end
            })
        });
    }
    let selected: Vec<_> = pages.iter().map(|(key, run, _)| (*key, run.entries.clone())).collect();
    if selected != *selection || before.end() != listed.frames.end {
        let old = &*selection;
        let mut replaced = 0;
        for (key, held) in old {
            if !selected
                .binary_search_by_key(key, |(k, _)| *k)
                .is_ok_and(|j| selected[j].1.start == held.start && selected[j].1.end >= held.end)
            {
                replaced |= 1 << key.level;
            }
        }
        let mut next = before.clone();
        if replaced != 0 {
            next.clear_levels(replaced);
        }
        let mut keeps_layout = replaced == 0 && before.layout() != 0;
        for (key, run, source) in &pages {
            let mut add = run.clone();
            if replaced & (1 << key.level) == 0
                && let Ok(j) = old.binary_search_by_key(key, |(k, _)| *k)
            {
                add.entries.start = old[j].1.end;
            }
            if !add.entries.is_empty() {
                keeps_layout &= add.entries.start >= before.end() / bucket_frames(add.level);
                next.borrow_run(source, &add);
            }
        }
        next.reads(listed.frames.clone());
        if keeps_layout {
            next.extends_layout(before);
        }
        next.same_lineage(current);
        replace_samples(data, listed, next);
        *selection = selected;
        return true;
    }
    false
}

/// The samples `before` with the frames and coarsest buckets appended since, taken from `current`
/// or `recent`. `None` when the window drew other levels, or the entries are not held, so spans
/// are chosen again.
fn extend_window(
    before: &Samples,
    current: &Samples,
    recent: Option<&Samples>,
    selected: &mut Vec<(Span, Range<u64>)>,
    chunk: u32,
    top: u32,
) -> Option<Samples> {
    let chunk = u64::from(chunk);
    let old = before.end();
    let end = current.end();
    if old == 0 || old / bucket_frames(top) == 0 {
        return None;
    }
    let raw = selected.partition_point(|(s, _)| s.level == 0);
    if raw as u64 != old.div_ceil(chunk) || selected.last()?.0.level != top as u8 {
        return None;
    }
    let mut added = Vec::new();
    for level in [Some(0), (top != 0).then_some(top)].into_iter().flatten() {
        let span = bucket_frames(level);
        let range = old / span..end / span;
        if range.is_empty() {
            continue;
        }
        let run = Run { level, entries: range.clone() };
        let source = [Some(current), recent].into_iter().flatten().find(|s| s.contains_run(&run))?;
        added.push((run, source));
    }
    let mut next = before.clone();
    for (run, source) in added {
        next.borrow_run(source, &run);
        for index in run.entries.start / chunk..run.entries.end.div_ceil(chunk) {
            let key = Span { level: run.level as u8, index };
            let entries = index * chunk..(index + 1).saturating_mul(chunk).min(run.entries.end);
            match selected.binary_search_by_key(&key, |(s, _)| *s) {
                Ok(i) => selected[i].1.end = entries.end,
                Err(i) => selected.insert(i, (key, entries)),
            }
        }
    }
    next.reads(0..end);
    next.extends_layout(before);
    next.same_lineage(current);
    Some(next)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::task::Waker;

    use super::*;
    use crate::{Data, Ids, Patch, Pending, Recording, Table, Tiles};

    #[test]
    fn views_release_the_final_handoff_while_history_is_loading() {
        let base = Data::new("d");
        base.apply(Table::new("t", Ids::count(1))).unwrap();
        let mut recording = Recording::new(base.snapshot(), vec![("t".into(), "v".into())], 8, 1 << 16).unwrap();
        let tiles = Tiles::live("d", "live.json", (*recording).clone(), "{field}/{level}/{index}".into());
        let at: Vec<_> = (0..16).map(f64::from).collect();
        tiles.advance(&recording.append(1, Patch::new().append("t", &at, [("v", at.clone())])).unwrap()).unwrap();
        tiles.publish(1, recording.publishable(false), false).unwrap();
        recording.publish(1, recording.publishable(false), false).unwrap();
        tiles.advance(&recording.append(2, Patch::new().append("t", [16.], [("v", [16.])])).unwrap()).unwrap();
        for set in [1, 2] {
            tiles.refreshes.views.watch(set, Waker::noop());
        }
        tiles.publish(2, recording.publishable(true), true).unwrap();
        let live = tiles.live.as_ref().unwrap();
        let handoff = Arc::downgrade(live.lock().unwrap().previous.as_ref().unwrap());
        let mut fetched = Fetched::live("live.json", live.clone());
        let (counters, errors) = (crate::gpu::work::Counters::default(), Arc::default());
        let unresolved = Mutex::new(Vec::new());
        let fetch: crate::tiles::Fetch = Arc::new(move |_| {
            let (pending, resolver) = Pending::new();
            unresolved.lock().unwrap().push(resolver);
            pending
        });
        let jobs = Jobs::new(None, Waker::noop(), &counters, &errors).fetching(Some(&fetch));
        let reading = Reading {
            across: Some([0., 16.]),
            columns: 100,
            most: 100,
            fields: vec![("d".into(), "t".into(), "v".into(), crate::tiles::FieldReads::TRACE)],
            ..Reading::default()
        };
        for set in [1, 2] {
            let mut drawing = Drawing::new(&fetched);
            let mut data = base.snapshot();
            assert!(drawing.update(set, &"d".into(), &mut data, &reading, &mut fetched, &jobs).standing_in);
            assert_eq!(handoff.upgrade().is_some(), set == 1);
        }
    }
}
