//! The tiles of a live recording. Every view draws from the recording's own pages, and fetches the
//! archived spans it needs that the recording no longer holds. A batch plans the window again, at
//! a cost the spans in the window bound, and adds only the entries the set did not hold: an append
//! keeps the samples' lineage and layout, whatever the level, so views draw and upload only what
//! it adds.
use std::collections::hash_map::Entry;
use std::sync::{Mutex, PoisonError};

use super::{At, Drawing, Fetched, MAX_REFINEMENTS, Seeks, Selection, recorded_bounds, sampled};
use crate::data::{Listed, Name, Run, Samples, Snapshot, bucket_frames};
use crate::derive::Jobs;
use crate::tiles::Span;
use crate::tiles::sets::{FieldReads, Reading, Updated};
use crate::tiles::tiling::{Drawn, Kept, Tiling};

impl Drawing {
    /// Updates `data`, set `set`'s dataset `name`, to what `reading` reads of recording `live`
    /// while the set shows coordinate `shown`, as [`update`](Drawing::update) does for a
    /// manifest's spans. The dataset holds the fields the recording holds: one that joins starts
    /// with no entries, and one the recording dropped loses its own.
    #[expect(clippy::too_many_arguments, reason = "the recording and the set drawing it")]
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
        let (recording, head) = {
            let state = live.lock().unwrap_or_else(PoisonError::into_inner);
            let head = state.recording.snapshot();
            let settled = |(version, read, bits): &(_, Reading, _)| {
                *version == head.version() && read == reading && *bits == shown_bits
            };
            if self.settled.as_ref().is_some_and(settled) {
                return Updated::default();
            }
            (state.recording.clone(), head)
        };
        self.settled = None;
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
            if reads == FieldReads::default() {
                fetched.fields[file].release(set);
                selected.clear();
                updated.changed |= keep_bounds(data, listed);
                continue;
            }
            let current = sampled(&head, listed).expect("declared");
            let rows = data.table(&listed.table).expect("declared").len();
            let tiling = &mut fetched.fields[file];
            let mut last_wanted = None;
            let mut last_drawn = None;
            for _ in 0..=MAX_REFINEMENTS {
                let before = sampled(data, listed).expect("declared").clone();
                let seeks = Seeks::of(reading, shown, name, listed);
                let keys = listed.wanted(name, Some(&before), reads, reading, &seeks.all);
                if last_wanted.as_ref() == Some(&keys) {
                    break;
                }
                let span_run = |key| listed.run(key);
                let (mut pages, requests) = locate(&keys, &span_run, [&before, current], recording.archived_at(i));
                last_wanted = Some(keys);
                let mut at = At { url: &fetched.url, field: file, listed, rows };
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
                last_drawn = Some((drawn, seeks));
            }
            if let Some((drawn, seeks)) = last_drawn {
                updated.add(&drawn);
                updated.seeking |= drawn.standing_in && !seeks.landed(listed, sampled(data, listed));
            }
        }
        updated.changed |= self.keep(set, &manifest.fields, data, fetched);
        if updated.changed {
            // The recording keeps what the set draws.
            let mut state = live.lock().unwrap_or_else(PoisonError::into_inner);
            state.recording.set_pins(
                set,
                self.selected.values().flat_map(|(file, selection)| {
                    selection
                        .iter()
                        .map(|(span, entries)| (*file, Run { level: span.level.into(), entries: entries.clone() }))
                }),
            );
        }
        if !updated.standing_in && !updated.renewing && updated.failure.is_none() {
            self.settled = Some((head.version(), reading.clone(), shown_bits));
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

/// For each of `keys`, the first of `sources`, the set's samples and the recording's, that holds
/// its run, or else a request for it when it is archived: before `archived`, per level.
fn locate(
    keys: &[Span],
    run_of: &impl Fn(Span) -> Run,
    sources: [&Samples; 2],
    archived: &[u64],
) -> (Vec<SpanPage>, Vec<Span>) {
    let mut pages = Vec::new();
    let mut requests = Vec::new();
    for &key in keys {
        let run = run_of(key);
        if let Some(source) = sources.into_iter().find(|s| s.contains_run(&run)) {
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
        }
    }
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

/// Makes field `listed` of `data` hold the runs of `pages`, adding only the entries it did not hold.
/// While the spans it requests load, it keeps the spans it drew that cover them. Returns whether it
/// changed.
#[expect(clippy::too_many_arguments, reason = "the field, its selected and requested spans, and the fetched pages")]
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
    crate::order::by_wide_key(&mut pages, |(key, ..)| crate::order::wide(u64::from(key.level), key.index));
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
            next.appended_to(before);
        }
        next.same_lineage(current);
        replace_samples(data, listed, next);
        *selection = selected;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::task::Waker;

    use super::*;
    use crate::{Data, Ids, Patch, Pending, Recording, Table, Tiles};

    #[test]
    fn a_trace_at_a_bucket_level_appends_each_batch_as_its_window_slides() {
        let base = Data::new("d");
        base.apply(Table::new("t", Ids::count(1))).unwrap();
        let mut recording = Recording::new(base.snapshot(), Some(8), 1 << 16).unwrap();
        let tiles = Tiles::live("d", "live.json", (*recording).clone(), "{field}/{level}/{index}".into());
        let mut fetched = Fetched::live("live.json", tiles.live.as_ref().unwrap().clone());
        let mut drawing = Drawing::new(&fetched);
        let mut data = base.snapshot();
        let (counters, errors) = (crate::gpu::work::Counters::default(), Arc::default());
        let jobs = Jobs::new(None, Waker::noop(), &counters, &errors);
        let lineage = |data: &Snapshot| match data.table("t").unwrap().field_named("v") {
            Some(crate::data::Field::Sampled(samples, _)) => samples.lineage(),
            _ => unreachable!("sampled"),
        };
        let mut first = None;
        // Batches of five frames, read 64 frames at a time over four columns: buckets of eight.
        for seq in 1..=40_u64 {
            let at: Vec<_> = ((seq - 1) * 5..seq * 5).map(|frame| frame as f64).collect();
            tiles.advance(&recording.append(seq, Patch::new().append("t", &at, [("v", at.clone())])).unwrap()).unwrap();
            let end = (seq * 5 - 1) as f64;
            let reading = Reading {
                across: Some([end - 63.0, end]),
                columns: 4,
                most: 1000,
                fields: vec![("d".into(), "t".into(), "v".into(), FieldReads::TRACE)],
                ..Reading::default()
            };
            let updated = drawing.update(1, &"d".into(), &mut data, (&reading, None), &mut fetched, &jobs);
            assert!(updated.changed && !updated.standing_in, "batch {seq} draws what the recording holds");
            assert_eq!(*first.get_or_insert(lineage(&data)), lineage(&data), "batch {seq} keeps the lineage");
            let (samples, whole) = (sampled(&data, &recording.listing("", "").fields[0]).unwrap(), seq * 5 / 8);
            let bucket = || Run { level: 1, entries: whole - 1..whole };
            assert!(seq < 8 || samples.contains_run(&bucket()), "batch {seq} reads whole buckets");
            let newest = (seq * 5 % 8 != 0).then_some(crate::Value::Number(end));
            assert_eq!(data.get("t", 0_u64, "v", end), newest, "batch {seq} reads frames past them");
        }
    }

    #[test]
    fn a_set_reads_the_archived_entries_the_recording_kept_and_fetches_the_rest() {
        let base = Data::new("d");
        base.apply(Table::new("t", Ids::count(1))).unwrap();
        // Room for every entry, then for about half of them.
        for (limit, kept) in [(1 << 16, true), (4300, false)] {
            let mut recording = Recording::new(base.snapshot(), Some(8), limit).unwrap();
            let tiles = Tiles::live("d", "live.json", (*recording).clone(), "{field}/{level}/{index}".into());
            // Thirty-two publications land before the set draws a frame.
            for seq in 1..=32 {
                let at: Vec<_> = ((seq - 1) * 8..seq * 8).map(|frame| frame as f64).collect();
                let patch = Patch::new().append("t", &at, [("v", at.clone())]);
                tiles.advance(&recording.append(seq, patch).unwrap()).unwrap();
                let ends = recording.publishable(false);
                tiles.publish(seq, &ends, false).unwrap();
                recording.publish(seq, &ends, false).unwrap();
            }
            let mut fetched = Fetched::live("live.json", tiles.live.as_ref().unwrap().clone());
            let (counters, errors) = (crate::gpu::work::Counters::default(), Arc::default());
            let unresolved = Mutex::new(Vec::new());
            let fetch: crate::tiles::Fetch = Arc::new(move |_| {
                let (pending, resolver) = Pending::new();
                unresolved.lock().unwrap().push(resolver);
                pending
            });
            let jobs = Jobs::new(None, Waker::noop(), &counters, &errors).fetching(Some(&fetch));
            let reading = Reading {
                across: Some([0., 256.]),
                columns: 1000,
                most: 1000,
                fields: vec![("d".into(), "t".into(), "v".into(), FieldReads::TRACE)],
                ..Reading::default()
            };
            let mut data = base.snapshot();
            let updated =
                Drawing::new(&fetched).update(1, &"d".into(), &mut data, (&reading, None), &mut fetched, &jobs);
            assert_eq!(updated.standing_in, !kept, "only released spans are fetched");
            assert_eq!(data.get("t", 0_u64, "v", 0.0), kept.then_some(crate::Value::Number(0.0)));
            assert_eq!(data.get("t", 0_u64, "v", 255.0), Some(crate::Value::Number(255.0)));
        }
    }
}
