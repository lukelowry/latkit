//! Which buckets of frames a line of `[x, y]` draws whole. No pixel column holds its frames, which
//! lie wherever their values do, so a line that sits still would draw a segment for every frame on
//! the same pixel. A bucket whose frames, in every row, lie within a pixel each way draws instead as
//! its box's diagonal, from both fields' least to their greatest (see `Shape::Boxes`), which is
//! within a pixel of each of its frames. Elsewhere it draws as its eight entries below, down to
//! frames. The budget may draw buckets of a level whatever they span (see `detail`).
//!
//! A complete bucket's frames never change while its fields keep their lineage, so how far its rows
//! spread is worked out across them once and kept. Choosing the buckets then costs the entries it
//! visits, not every row's values.

use std::ops::Range;

use rustc_hash::FxHashMap;

use crate::data::{NO_EXTENT, PAGE_ROWS, Run, Samples, bucket_frames};

/// What a line of `[x, y]` keeps to choose its buckets: the lineages of the fields it last read,
/// and the widest any row spreads over each bucket it visited, across the plot and up it.
#[derive(Default)]
pub(crate) struct Quiet {
    lineages: [u64; 2],
    spreads: FxHashMap<(u32, u64), [f32; 2]>,
    /// The first frame the spreads were kept for. Buckets wholly before it are forgotten.
    start: u64,
}

impl Quiet {
    /// The runs a line of fields `[x, y]` draws over `frames`, left to right: each bucket whose
    /// frames spread at most `within` across and up in every row, as its box, where the bucket is
    /// whole within `frames`; else its entries below, down to frames. Buckets of level `floor`,
    /// the finest the budget allows, draw whatever they span. Frames neither field holds break the
    /// line.
    pub(crate) fn runs(&mut self, fields: [&Samples; 2], frames: Range<u64>, within: [f32; 2], floor: u32) -> Vec<Run> {
        let lineages = fields.map(Samples::lineage);
        if lineages != self.lineages {
            self.spreads.clear();
            self.lineages = lineages;
        }
        if frames.start > self.start {
            self.spreads.retain(|&(level, entry), _| (entry + 1).saturating_mul(bucket_frames(level)) > frames.start);
            self.start = frames.start;
        }
        let top = fields[0].levels().min(fields[1].levels());
        let span = bucket_frames(top);
        let mut runs = Vec::new();
        for entry in frames.start / span..frames.end.div_ceil(span) {
            self.visit(fields, (top, entry), &frames, Choice { within, floor }, &mut runs);
        }
        runs
    }

    fn visit(&mut self, fields: [&Samples; 2], (level, entry): (u32, u64), frames: &Range<u64>, choice: Choice, runs: &mut Vec<Run>) {
        let span = bucket_frames(level);
        let covers = entry.saturating_mul(span)..(entry + 1).saturating_mul(span);
        if covers.end <= frames.start || covers.start >= frames.end {
            return;
        }
        let held = |level: u32, entry: u64| fields.iter().all(|samples| samples.held(level, entry));
        if level == 0 {
            if held(0, entry) {
                join(runs, Run { level, entries: entry..entry + 1 });
            }
            return;
        }
        let whole = covers.start >= frames.start && covers.end <= frames.end;
        // A bucket whose entries below are missing, as while tiles load, stands in for them.
        let finer = (entry * 8..entry * 8 + 8).any(|below| held(level - 1, below));
        if whole && held(level, entry) && (level <= choice.floor || !finer || self.still(fields, (level, entry), choice.within)) {
            join(runs, Run { level, entries: entry..entry + 1 });
            return;
        }
        for below in entry * 8..entry * 8 + 8 {
            self.visit(fields, (level - 1, below), frames, choice, runs);
        }
    }

    /// Whether every row's frames over bucket `(level, entry)` spread at most `within` across and
    /// up.
    fn still(&mut self, fields: [&Samples; 2], bucket: (u32, u64), within: [f32; 2]) -> bool {
        let spread = *self.spreads.entry(bucket).or_insert_with(|| fields.map(|samples| spread(samples, bucket)));
        spread[0] <= within[0] && spread[1] <= within[1]
    }
}

/// How a line chooses its buckets: the most their frames may spread across and up, and the level
/// whose buckets draw whatever they span.
#[derive(Clone, Copy)]
struct Choice {
    within: [f32; 2],
    floor: u32,
}

/// The widest any row's values spread over bucket `(level, entry)` of `samples`.
fn spread(samples: &Samples, bucket: (u32, u64)) -> f32 {
    let mut rows = vec![NO_EXTENT; PAGE_ROWS];
    let mut widest = 0f32;
    for block in 0..samples.blocks() {
        rows.fill(NO_EXTENT);
        samples.fold(block, bucket, &mut rows);
        for &[least, greatest] in &rows {
            if least <= greatest {
                widest = widest.max(greatest - least);
            }
        }
    }
    widest
}

/// Appends `run` to `runs`, merging it into the last run where it continues that run's level.
fn join(runs: &mut Vec<Run>, run: Run) {
    match runs.last_mut() {
        Some(last) if last.level == run.level && last.entries.end == run.entries.start => {
            last.entries.end = run.entries.end;
        }
        _ => runs.push(run),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Values;

    /// A field of `rows` rows over frames at 0, 1, 2, ..., each row's value at frame `f` given
    /// by `value(row, f)`.
    fn field(rows: usize, frames: usize, value: impl Fn(usize, usize) -> f32) -> Samples {
        let at: Vec<f64> = (0..frames).map(|f| f as f64).collect();
        let values: Vec<f64> = (0..frames).flat_map(|f| (0..rows).map(move |r| (f, r))).map(|(f, r)| f64::from(value(r, f))).collect();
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
        assert_eq!(runs, [Run { level: 0, entries: 0..frames as u64 }], "a line moving a unit a frame draws its frames");
    }

    #[test]
    fn a_bucket_draws_whole_only_within_the_frames_shown_and_the_budget_draws_its_floor() {
        let still = field(1, 1024, |_, _| 0.0);
        let runs = Quiet::default().runs([&still, &still], 0..100, [1.0, 1.0], 0);
        assert!(runs.iter().all(|r| r.frames().end <= 100), "nothing past the coordinate shown: {runs:?}");
        assert_eq!(runs.last().map(|r| r.frames().end), Some(100));
        let moving = field(1, 1024, |_, f| f as f32);
        let runs = Quiet::default().runs([&moving, &moving], 0..1024, [0.5, 0.5], 2);
        assert_eq!(runs, [Run { level: 2, entries: 0..16 }], "past its budget, buckets of the floor whatever they span");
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
}
