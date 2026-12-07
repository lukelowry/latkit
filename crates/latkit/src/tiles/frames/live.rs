//! The tiles of a live recording. Every view draws from the recording's own pages, and fetches the
//! archived spans it needs that the recording no longer holds.
use std::collections::hash_map::Entry;
use std::sync::{Mutex, PoisonError};

use super::{At, Drawing, Fetched, MAX_REFINEMENTS, Seeks, Selection, recorded_bounds, sampled};
use crate::data::{Listed, Name, Run, Samples, Snapshot, bucket_frames, detail};
use crate::derive::Jobs;
use crate::tiles::Span;
use crate::tiles::sets::{FieldReads, Reading, Updated};
use crate::tiles::tiling::{Drawn, Kept, Tiling};

impl Drawing {
    /// Updates `data`, set `set`'s dataset `name`, to what `reading` reads of recording `live`
    /// while the set shows coordinate `shown`, as [`update`](Drawing::update) does for a
    /// manifest's spans. The dataset holds the fields the recording holds: one that joins starts
    /// with no entries, and one the recording dropped loses its own.
    #[allow(clippy::too_many_arguments, reason = "the recording and the set drawing it")]
    pub(super) fn update_live(
        &mut self,
        set: u64,
        name: &Name,
        data: &mut Snapshot,
        (reading, shown): (&Reading, Option<f64>),
        fetched: &mut Fetched,
        jobs: &Jobs<'_>,
        live: &Mutex<super::super::Live>,
    ) -> Updated {
        let shown_bits = shown.map(f64::to_bits);
        let (recording, handoffs, head) = {
            let state = live.lock().unwrap_or_else(PoisonError::into_inner);
            let head = state.recording.snapshot();
            let settled = |(version, read, bits): &(_, Reading, _)| {
                *version == head.version() && read == reading && *bits == shown_bits
            };
            if self.settled.as_ref().is_some_and(settled) {
                return Updated::default();
            }
            (state.recording.clone(), state.handoffs(), head)
        };
        let same_window = self.settled.take().is_some_and(|(_, read, _)| read == *reading);
        let manifest = recording.listing("", "");
        let mut updated = Updated::default();
        if !self.based {
            *data = head.renamed(name.clone());
            self.selected.clear();
            self.based = true;
            updated.changed = true;
        }
        for (i, listed) in manifest.fields.iter().enumerate() {
            let file = recording.file_id(i);
            fetched.reach(file);
            let (selected, joined) = self.selection(file, listed, data);
            updated.changed |= joined;
            let reads = reading.reads(name, &listed.table, &listed.field);
            if reads == FieldReads::default() && listed.index.is_some() {
                fetched.fields[file].release(set);
                selected.clear();
                updated.changed |= keep_bounds(data, listed);
                continue;
            }
            let current = sampled(&head, listed).expect("declared");
            // The heads before the publications since the set's last frame, newest first.
            let recent: Vec<&Samples> = handoffs.iter().rev().filter_map(|h| sampled(&h.head, listed)).collect();
            let rows = data.table(&listed.table).expect("declared").len();
            if reads != FieldReads::default() {
                for handoff in &handoffs {
                    fetched.promote(file, listed, rows, handoff);
                }
            }
            let tiling = &mut fetched.fields[file];
            if same_window && reads == FieldReads::TRACE {
                let before = sampled(data, listed).expect("declared");
                if before.end() == listed.frames.end {
                    continue;
                }
                let bounds = before.at(0).zip(recording.last_at(i));
                if reading.across.is_none_or(|[lo, hi]| bounds.is_some_and(|(a, b)| lo <= a && b <= hi))
                    && detail(listed.frames.end, reading.columns, reading.most) == 0
                    && let Some(next) = extend_window(before, current, &recent, selected, listed.chunk, listed.levels)
                {
                    replace_samples(data, listed, next);
                    updated.changed = true;
                    continue;
                }
            }
            let mut last_wanted = None;
            let mut last_drawn = None;
            let seeks = Seeks::of(reading, shown, name, listed);
            for _ in 0..=MAX_REFINEMENTS {
                let before = sampled(data, listed).expect("declared").clone();
                let keys = listed.wanted(Some(&before), reads, reading, &seeks.all);
                if last_wanted.as_ref() == Some(&keys) {
                    break;
                }
                let span_run = |key| archive_run(key, listed.chunk, listed.frames.end);
                let sources: Vec<&Samples> = [&before, current].into_iter().chain(recent.iter().copied()).collect();
                let (mut pages, requests) = locate(&keys, &span_run, &sources, recording.archived_at(i));
                last_wanted = Some(keys);
                let mut at = At { url: &fetched.url, field: file, archive: Some((listed, rows)) };
                let mut drawn = tiling.update(set, &requests, 0, &mut at, jobs);
                for &key in &drawn.keys {
                    let run = span_run(key);
                    if let Some(samples) = tiling.samples(&key) {
                        pages.push((key, run, samples.clone()));
                    }
                }
                updated.changed |= install_selection(
                    selected, data, listed, current, &before, &requests, &span_run, &mut drawn, pages,
                );
                last_drawn = Some(drawn);
            }
            if let Some(drawn) = last_drawn {
                updated.add(&drawn);
                updated.seeking |= drawn.standing_in && !seeks.landed(listed, sampled(data, listed));
            }
        }
        updated.changed |= self.keep(set, &manifest.fields, data, fetched);
        if !updated.standing_in && !updated.renewing && updated.failure.is_none() {
            self.settled = Some((head.version(), reading.clone(), shown_bits));
        }
        // The set now owns its selected pages, including any standing in while history loads.
        if !handoffs.is_empty() {
            live.lock().unwrap_or_else(PoisonError::into_inner).took(set, Some(&handoffs));
        }
        updated
    }

    /// The spans drawn of field `listed`, whose file is `file`, and whether the field just joined
    /// the recording: it then starts in `data` with no entries.
    fn selection(&mut self, file: usize, listed: &Listed, data: &mut Snapshot) -> (&mut Selection, bool) {
        match self.selected.entry((listed.table.clone(), listed.field.clone())) {
            Entry::Occupied(held) => (&mut held.into_mut().1, false),
            Entry::Vacant(joined) => {
                replace_samples(data, listed, Samples::over(listed.frames.clone()));
                (&mut joined.insert((file, Vec::new())).1, true)
            }
        }
    }

    /// Keeps only the fields the recording holds, `held`. Each other leaves `data`, and its spans
    /// leave set `set`. Returns whether any left.
    fn keep(&mut self, set: u64, held: &[Listed], data: &mut Snapshot, fetched: &mut Fetched) -> bool {
        let before = self.selected.len();
        if before != held.len() {
            self.selected.retain(|(table, field), (file, _)| {
                let kept = held.iter().any(|listed| (&listed.table, &listed.field) == (table, field));
                if !kept {
                    fetched.fields[*file].release(set);
                    data.sampled(table, field, |samples| {
                        *samples = Samples::default();
                        true
                    });
                }
                kept
            });
        }
        self.selected.len() != before
    }
}

/// A span, the entries it holds, and samples holding them.
type SpanPage = (Span, Run, Samples);

/// For each of `keys`, the first of `sources` that holds its run, or else a request for it when it
/// is archived: before `archived`, per level.
fn locate(
    keys: &[Span],
    run_of: &impl Fn(Span) -> Run,
    sources: &[&Samples],
    archived: &[u64],
) -> (Vec<SpanPage>, Vec<Span>) {
    let mut pages = Vec::new();
    let mut requests = Vec::new();
    for &key in keys {
        let run = run_of(key);
        if let Some(&source) = sources.iter().find(|s| s.contains_run(&run)) {
            pages.push((key, run, source.clone()));
        } else if run.entries.end <= archived[run.level as usize] {
            requests.push(key);
        }
    }
    (pages, requests)
}

impl Fetched {
    /// Makes room for the spans of the field at `file`.
    fn reach(&mut self, file: usize) {
        if self.fields.len() <= file {
            self.fields.resize_with(file + 1, Tiling::default);
            self.promoted.resize(file + 1, 0);
        }
    }

    /// Keeps the entries of the field at `file` that `handoff`'s publication archived as spans
    /// (see [`remember`]), once per handoff.
    fn promote(&mut self, file: usize, listed: &Listed, rows: usize, handoff: &crate::tiles::Handoff) {
        if self.promoted[file] >= handoff.seq {
            return;
        }
        self.promoted[file] = handoff.seq;
        let row = |coverage: &[(u32, Vec<u64>)]| {
            let at = coverage.binary_search_by_key(&file, |(file, _)| *file as usize).ok()?;
            Some(coverage[at].1.clone())
        };
        let (Some(source), Some(before), Some(after)) =
            (sampled(&handoff.head, listed), row(&handoff.before), row(&handoff.after))
        else {
            return;
        };
        remember(&mut self.fields[file], source, &before, &after, listed.chunk, rows);
    }
}

/// The entries span `key` holds of a field over frames up to `end`, in spans of `chunk`.
pub(super) fn archive_run(key: Span, chunk: u32, end: u64) -> Run {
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

/// Keeps the entries of `source` archived between `before` and `after`, at every level, as spans
/// of `tiling`, so a view that seeks back or turns coarser finds them without fetching. They share
/// the recording's pages, so nothing is copied. The tile budget counts them, and they go as
/// fetched spans go, once no view draws them.
fn remember(tiling: &mut Tiling<Span>, source: &Samples, before: &[u64], after: &[u64], chunk: u32, rows: usize) {
    let chunk = u64::from(chunk);
    for (level, (&start, &end)) in before.iter().zip(after).enumerate() {
        for index in start / chunk..end.div_ceil(chunk) {
            let run = Run { level: level as u32, entries: index * chunk..((index + 1) * chunk).min(end) };
            if !source.contains_run(&run) {
                continue;
            }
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
    selection: &mut Selection,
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
/// or one of `recent`. `None` when the window drew other levels, or the entries are not held, so
/// spans are chosen again.
fn extend_window(
    before: &Samples,
    current: &Samples,
    recent: &[&Samples],
    selected: &mut Selection,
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
        let source = [current].into_iter().chain(recent.iter().copied()).find(|s| s.contains_run(&run))?;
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
        let mut recording = Recording::new(base.snapshot(), Some(8), 1 << 16).unwrap();
        let tiles = Tiles::live("d", "live.json", (*recording).clone(), "{field}/{level}/{index}".into());
        let at: Vec<_> = (0..16).map(f64::from).collect();
        tiles.advance(&recording.append(1, Patch::new().append("t", &at, [("v", at.clone())])).unwrap()).unwrap();
        let ends = recording.publishable(false);
        tiles.publish(1, &ends, false).unwrap();
        recording.publish(1, &ends, false).unwrap();
        tiles.advance(&recording.append(2, Patch::new().append("t", [16.], [("v", [16.])])).unwrap()).unwrap();
        for set in [1, 2] {
            tiles.refreshes.views.watch(set, Waker::noop());
        }
        tiles.publish(2, &recording.publishable(true), true).unwrap();
        let live = tiles.live.as_ref().unwrap();
        let handoff = Arc::downgrade(&live.lock().unwrap().handoffs()[0]);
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
            assert!(drawing.update(set, &"d".into(), &mut data, (&reading, None), &mut fetched, &jobs).standing_in);
            assert_eq!(handoff.upgrade().is_some(), set == 1);
        }
    }
}
