//! Which buckets of frames a line of `[x, y]` draws whole. No pixel column holds its frames, which
//! lie wherever their values do, so a line that sits still would draw a segment for every frame on
//! the same pixel. A bucket whose frames, in every row, lie within a pixel each way draws instead as
//! its box's diagonal, from both fields' least to their greatest (see `Shape::Boxes`), which is
//! within a pixel of each of its frames. Elsewhere it draws as its eight entries below, down to
//! frames. The budget may draw wider buckets. A bucket with a gap descends to finer entries,
//! or leaves a gap in each interrupted row when the budget requires that level.
//!
//! An unchanged window shares its run list. Appends reuse the prefix before the first newly
//! completed bucket. Replacing or evicting pages invalidates the cached choices.

use std::{ops::Range, sync::Arc};

use rustc_hash::FxHashMap;

use crate::data::{FramePage, PAGE_ROWS, RowMix, Run, Samples, bucket_frames, join};

/// The shared XY runs and the budget floor that chose them for both coordinates.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Plan {
    pub(crate) runs: Arc<[Run]>,
    pub(crate) floor: u32,
}

/// The last plan and the spread and continuity of the buckets considered for this line.
#[derive(Default)]
pub(crate) struct Quiet {
    buckets: FxHashMap<(u32, u64), Bucket>,
    last: Option<(PlanKey, Arc<[Run]>)>,
}

#[derive(PartialEq)]
struct PlanKey {
    history: [u64; 2],
    frames: Range<u64>,
    choice: Choice,
}

#[derive(Default)]
struct Bucket {
    spread: Option<[f32; 2]>,
    continuous: Option<bool>,
}

impl Quiet {
    /// The runs a line of fields `[x, y]` draws over `frames`, left to right: each bucket whose
    /// frames spread at most `within` across and up in every row, as its box, where the bucket is
    /// whole within `frames`; else its entries below, down to frames. Buckets of level `floor`,
    /// the finest the budget allows, draw continuous rows at any spread.
    pub(crate) fn runs(
        &mut self,
        fields: [&Samples; 2],
        frames: Range<u64>,
        within: impl Into<Option<[f32; 2]>>,
        floor: u32,
    ) -> Arc<[Run]> {
        let frames = fields.iter().fold(frames, |r, f| r.start.max(f.start())..r.end.min(f.end()));
        let key = PlanKey {
            history: fields.map(Samples::append_history),
            frames,
            choice: Choice { within: within.into(), floor },
        };
        if let Some((old, runs)) = &self.last
            && *old == key
        {
            return runs.clone();
        }
        let top =
            if key.choice.within.is_some() { floor.max(fields[0].levels().min(fields[1].levels())) } else { floor };
        let span = bucket_frames(top);
        let mut runs = Vec::new();
        let mut start = key.frames.start;
        if let Some((old, prior)) = &self.last {
            if old.history != key.history {
                self.buckets.clear();
            } else if old.frames.start == start && old.frames.end <= key.frames.end && old.choice == key.choice {
                start = old.frames.end.max(start);
                // A newly completed ancestor can replace a suffix of the previous plan.
                for level in 1..=top {
                    let width = bucket_frames(level);
                    if old.frames.end / width < key.frames.end / width {
                        start = start.min(old.frames.end / width * width).max(key.frames.start);
                    }
                }
                for r in prior.iter().take_while(|r| r.frames().start < start) {
                    let end = r.entries.end.min(start / bucket_frames(r.level));
                    if r.entries.start < end {
                        runs.push(Run { level: r.level, entries: r.entries.start..end });
                    }
                }
            }
        }
        let [x, y] = fields.map(Samples::raw_axis);
        for raw in x.shared_frames(&y, start..key.frames.end) {
            if top == 0 {
                join(&mut runs, raw);
                continue;
            }
            for entry in raw.entries.start / span..raw.entries.end.div_ceil(span) {
                self.visit(fields, (top, entry), &raw.entries, key.choice, &mut runs);
            }
        }
        let runs: Arc<[Run]> = runs.into();
        self.last = Some((key, runs.clone()));
        runs
    }

    fn visit(
        &mut self,
        fields: [&Samples; 2],
        (level, entry): (u32, u64),
        frames: &Range<u64>,
        choice: Choice,
        runs: &mut Vec<Run>,
    ) {
        let span = bucket_frames(level);
        let covers = entry.saturating_mul(span)..(entry + 1).saturating_mul(span);
        if covers.end <= frames.start || covers.start >= frames.end {
            return;
        }
        let held = |level: u32, entry: u64| fields.iter().all(|samples| samples.held(level, entry));
        if level == 0 {
            join(runs, Run { level, entries: entry..entry + 1 });
            return;
        }
        let whole = covers.start >= frames.start && covers.end <= frames.end;
        if whole && held(level, entry) {
            let bucket = self.buckets.entry((level, entry)).or_default();
            let fits = level <= choice.floor
                || choice.within.is_some_and(|within| {
                    let spread = bucket.spread.get_or_insert_with(|| fields.map(|s| s.widest(level, entry)));
                    spread[0] <= within[0] && spread[1] <= within[1]
                });
            if fits
                && (level == choice.floor
                    || *bucket.continuous.get_or_insert_with(|| continuous(fields, level, entry, covers.clone())))
            {
                join(runs, Run { level, entries: entry..entry + 1 });
                return;
            }
        }
        if level <= choice.floor {
            return;
        }
        let first = entry * 8;
        for below in first..first.saturating_add(8) {
            self.visit(fields, (level - 1, below), frames, choice, runs);
        }
    }
}

/// How a line chooses its buckets: the most their frames may spread across and up, and the level
/// whose buckets draw whatever they span.
#[derive(Clone, Copy, PartialEq)]
struct Choice {
    within: Option<[f32; 2]>,
    floor: u32,
}

/// A box can represent a row when both fields are present throughout, or either is absent
/// throughout. An extrema-only tile cannot establish that two values occurred together.
fn continuous(fields: [&Samples; 2], level: u32, entry: u64, frames: Range<u64>) -> bool {
    (0..fields[0].blocks().max(fields[1].blocks())).all(|block| {
        let mix = fields.map(|s| s.row_mix(block, level, entry));
        if mix.iter().any(|m| matches!(m, RowMix::Unknown)) {
            let [x, y] = fields.map(|s| coverage(s, block, frames.clone()));
            return x.iter().zip(y).all(|(&a, b)| a == ABSENT || b == ABSENT || (a == PRESENT && b == PRESENT));
        }
        // A mixed row can only draw a box if its other field is absent throughout.
        mix.iter().enumerate().all(|(i, m)| {
            let RowMix::Mixed(bits) = m else { return true };
            mixed_rows(bits).all(|row| fields[1 - i].entry(block * PAGE_ROWS + row, level, 0, entry).is_none())
        })
    })
}

fn mixed_rows(bits: &[u64]) -> impl Iterator<Item = usize> {
    bits.iter().enumerate().flat_map(|(word, &bits)| {
        let mut remaining = bits;
        std::iter::from_fn(move || {
            if remaining == 0 {
                return None;
            }
            let row = word * 64 + remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            Some(row)
        })
    })
}

/// Preserve complete rows at the budget floor. Both extrema use the same continuity evidence.
/// Pages with no interrupted rows remain shared with other views.
pub(super) fn box_pages(samples: &Samples, block: usize, run: &Run) -> [Vec<(FramePage, Range<u64>)>; 2] {
    let mut sides: [_; 2] = std::array::from_fn(|side| samples.pages(block, run.level, side, run.entries.clone()));
    let span = bucket_frames(run.level);
    let mut exceptions = Vec::new();
    for (page, held) in &sides[0] {
        for entry in held.clone() {
            let bits = match samples.row_mix(block, run.level, entry) {
                RowMix::Uniform => continue,
                RowMix::Mixed(bits) => bits,
                RowMix::Unknown => {
                    let rows = coverage(samples, block, entry * span..(entry + 1) * span);
                    let width = page.per as usize;
                    let mut bits = Vec::new();
                    for row in 0..width {
                        if rows.get(row) != Some(&PRESENT) {
                            bits.resize(row / 64 + 1, 0_u64);
                            bits[row / 64] |= 1 << (row % 64);
                        }
                    }
                    if bits.is_empty() {
                        continue;
                    }
                    bits.into()
                }
            };
            exceptions.push((entry, bits));
        }
    }
    if exceptions.is_empty() {
        return sides;
    }
    for pages in &mut sides {
        for (page, held) in pages {
            let first = exceptions.partition_point(|(entry, _)| *entry < held.start);
            let last = exceptions.partition_point(|(entry, _)| *entry < held.end);
            if first == last {
                continue;
            }
            let width = page.per as usize;
            let offset = |entry| (entry - page.first) as usize * width;
            let mut values = page.read(|v| v[offset(held.start)..offset(held.end)].to_vec());
            for (entry, bits) in &exceptions[first..last] {
                let start = (*entry - held.start) as usize * width;
                for row in mixed_rows(bits).take_while(|&row| row < width) {
                    values[start + row] = f32::NAN;
                }
            }
            *page = FramePage::masked(held.start, width, values);
        }
    }
    sides
}

const PRESENT: u8 = 1;
const ABSENT: u8 = 2;

fn coverage(samples: &Samples, block: usize, frames: Range<u64>) -> Vec<u8> {
    let mut rows = Vec::new();
    let mut next = frames.start;
    for (page, held) in samples.pages(block, 0, 0, frames.clone()) {
        let width = page.per as usize;
        if width == 0 {
            continue;
        }
        if held.start > next {
            for row in &mut rows {
                *row |= ABSENT;
            }
        }
        if width > rows.len() {
            rows.resize(width, if held.start > frames.start { ABSENT } else { 0 });
        }
        let offset = |frame| (frame - page.first) as usize * width;
        page.read(|v| {
            for values in v[offset(held.start)..offset(held.end)].chunks_exact(width) {
                for (row, value) in rows.iter_mut().zip(values) {
                    *row |= if value.is_nan() { ABSENT } else { PRESENT };
                }
            }
        });
        for row in &mut rows[width..] {
            *row |= ABSENT;
        }
        next = held.end;
    }
    if next < frames.end {
        for row in &mut rows {
            *row |= ABSENT;
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Values;

    /// A field of `rows` rows over frames at 0, 1, 2, ..., each row's value at frame `f` given
    /// by `value(row, f)`.
    fn field(rows: usize, frames: usize, value: impl Fn(usize, usize) -> f32) -> Samples {
        let at: Vec<f64> = (0..frames).map(|f| f as f64).collect();
        let values: Vec<f64> =
            (0..frames).flat_map(|f| (0..rows).map(move |r| (f, r))).map(|(f, r)| f64::from(value(r, f))).collect();
        let mut samples = Samples::default();
        samples.append(&at, &Values::from(values), rows).expect("appends");
        samples
    }

    #[test]
    fn a_still_line_draws_its_widest_buckets_and_a_moving_one_its_frames() {
        let frames = 4096;
        let still = field(2, frames, |_, _| 1.0);
        let mut quiet = Quiet::default();
        let runs = quiet.runs([&still, &still], 0..frames as u64, [0.5, 0.5], 0);
        assert!(runs.iter().all(|r| r.level >= 3), "still frames draw as buckets: {runs:?}");
        let covered: u64 = runs.iter().map(|r| r.frames().end - r.frames().start).sum();
        assert_eq!(covered, frames as u64, "the buckets cover every frame once");
        let moving = field(2, frames, |row, f| (f * (row + 1)) as f32);
        let runs = Quiet::default().runs([&moving, &still], 0..frames as u64, [0.5, 0.5], 0);
        assert_eq!(
            runs.as_ref(),
            [Run { level: 0, entries: 0..frames as u64 }],
            "a line moving a unit a frame draws its frames"
        );
    }

    #[test]
    fn a_bucket_draws_whole_only_within_the_frames_shown_and_the_budget_draws_its_floor() {
        let still = field(1, 1024, |_, _| 0.0);
        let runs = Quiet::default().runs([&still, &still], 0..100, [1.0, 1.0], 0);
        assert!(runs.iter().all(|r| r.frames().end <= 100), "nothing past the coordinate shown: {runs:?}");
        assert_eq!(runs.last().map(|r| r.frames().end), Some(100));
        let moving = field(1, 1024, |_, f| f as f32);
        let runs = Quiet::default().runs([&moving, &moving], 0..1024, [0.5, 0.5], 2);
        assert_eq!(
            runs.as_ref(),
            [Run { level: 2, entries: 0..16 }],
            "past its budget, buckets of the floor whatever they span"
        );
    }

    #[test]
    fn one_row_that_moves_keeps_every_row_at_its_frames_there() {
        // Row 1 jumps at frame 500 and back at 501. Elsewhere both rows are still.
        let x = field(2, 1024, |row, f| if row == 1 && f == 500 { 10.0 } else { 0.0 });
        let runs = Quiet::default().runs([&x, &x], 0..1024, [1.0, 1.0], 0);
        let at = |frame: u64| runs.iter().find(|r| r.frames().contains(&frame)).map(|r| r.level);
        assert_eq!(at(500), Some(0), "the jump draws its frame: {runs:?}");
        assert!(at(0).is_some_and(|level| level > 0) && at(1000).is_some_and(|level| level > 0));
    }

    #[test]
    fn disjoint_values_split_boxes_and_leave_a_gap_at_the_budget_floor() {
        let x = field(2, 24, |r, f| if r == 1 && (8..16).contains(&f) && f % 2 == 0 { f32::NAN } else { 1.0 });
        let y = field(2, 24, |r, f| if r == 1 && (8..16).contains(&f) && f % 2 == 1 { f32::NAN } else { 2.0 });
        let mut quiet = Quiet::default();
        let runs = quiet.runs([&x, &y], 0..24, [1.0; 2], 0);
        assert_eq!(
            runs.as_ref(),
            [Run { level: 1, entries: 0..1 }, Run { level: 0, entries: 8..16 }, Run { level: 1, entries: 2..3 },]
        );
        let runs = quiet.runs([&x, &y], 0..24, [1.0; 2], 1);
        assert_eq!(runs.as_ref(), [Run { level: 1, entries: 0..3 }]);
        for (field, value) in [(&x, 1.0), (&y, 2.0)] {
            for pages in box_pages(field, 0, &runs[0]) {
                for (page, held) in pages {
                    for entry in held {
                        let i = (entry - page.first) as usize * 2;
                        page.read(|v| {
                            assert_eq!(v[i], value);
                            assert_eq!(v[i + 1].is_nan(), entry == 1);
                        });
                    }
                }
            }
        }
    }

    #[test]
    fn decoded_extrema_need_raw_evidence_and_preserve_missing_rows() {
        let mut x = Samples::default();
        let mut y = Samples::default();
        for f in [&mut x, &mut y] {
            f.insert(&Run { level: 1, entries: 0..1 }, &[0.0, 7.0], &[1.0, 1.0], 1).unwrap();
        }
        let mut quiet = Quiet::default();
        assert!(quiet.runs([&x, &y], 0..8, [1.0; 2], 1).is_empty());
        for (i, f) in [&mut x, &mut y].into_iter().enumerate() {
            let raw: Vec<_> = (0..8).map(|k| if k % 2 == i { 1.0 } else { f32::NAN }).collect();
            f.insert(&Run { level: 0, entries: 0..8 }, &(0..8).map(f64::from).collect::<Vec<_>>(), &raw, 1).unwrap();
        }
        let runs = quiet.runs([&x, &y], 0..8, [1.0; 2], 1);
        assert_eq!(runs.as_ref(), [Run { level: 1, entries: 0..1 }]);
        for field in [&x, &y] {
            assert!(box_pages(field, 0, &runs[0])[0][0].0.read(|values| values[0].is_nan()));
        }
        assert_eq!(quiet.runs([&x, &y], 0..8, [1.0; 2], 0).as_ref(), [Run { level: 0, entries: 0..8 }]);
    }

    #[test]
    fn repeated_draws_share_the_plan_and_appends_match_a_cold_plan() {
        let mut x = field(1, 61, |_, _| 1.0);
        let mut quiet = Quiet::default();
        let first = quiet.runs([&x, &x], 0..61, [1.0; 2], 0);
        assert!(Arc::ptr_eq(&first, &quiet.runs([&x, &x], 0..61, [1.0; 2], 0)));
        for f in 61..134 {
            x.append(&[f as f64], &Values::from(vec![if f == 92 { 5.0 } else { 1.0 }]), 1).unwrap();
            let end = f + 1;
            let updated = quiet.runs([&x, &x], 0..end, [1.0; 2], 0);
            assert_eq!(updated, Quiet::default().runs([&x, &x], 0..end, [1.0; 2], 0), "frame {f}");
        }
    }

    #[test]
    fn residency_changes_invalidate_cached_plans_even_with_the_same_lineage() {
        let mut x = field(1, 64, |_, _| 1.0);
        let lineage = x.lineage();
        let mut quiet = Quiet::default();
        assert!(!quiet.runs([&x, &x], 0..64, [1.0; 2], 0).is_empty());
        x.clear_levels(1);
        assert_eq!(x.lineage(), lineage);
        assert!(quiet.runs([&x, &x], 0..64, [1.0; 2], 0).is_empty());
        let at: Vec<_> = (0..64).map(f64::from).collect();
        x.insert(&Run { level: 0, entries: 0..64 }, &at, &[1.0; 64], 1).unwrap();
        assert_eq!(x.lineage(), lineage);
        assert_eq!(quiet.runs([&x, &x], 0..64, [1.0; 2], 0).as_ref(), [Run { level: 2, entries: 0..1 }]);
    }
}
