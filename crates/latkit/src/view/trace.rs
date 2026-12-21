//! What a trace draws of a sampled field: the runs of entries in view, the shape each run draws in,
//! and the points of the record ring a mark's rows read them through. A plan that extends the one
//! before it writes only the points that changed.

use crate::data::{Log, Run, Samples, bucket_frames, coordinates, detail, sides};
use crate::shader as wgsl;
use std::ops::Range;
use std::sync::Arc;

/// What a trace shows: the frames it draws, the pixel columns it spans (for a line of `[x, y]`,
/// whose frames no column holds, `u32::MAX`, so tiles fetch frames), the most entries it may hold,
/// how a line steps between frames (`STEP_BEFORE`, `STEP_AFTER`, or 0), and the runs the mark's
/// traces draw where their rows' spread chose them (see `view/quiet.rs`): always for a line of
/// `[x, y]`, and along the axis once the budget draws buckets wider than a pixel column.
/// Otherwise each trace covers its frames at one level.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Window {
    pub(crate) frames: Frames,
    pub(crate) columns: u32,
    pub(crate) most: u64,
    pub(crate) steps: u32,
    pub(crate) quiet: Option<super::quiet::Plan>,
}

/// The frames a trace draws.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Frames {
    /// Those over a plot's x range: from the last at or before its start through the first after
    /// its end, with the window's pixel columns across the range.
    Across([f64; 2]),
    /// Every frame, with the window's pixel columns across their span.
    All,
    /// Each frame at or before an axis coordinate. A line of `[x, y]` draws them wherever its
    /// fields' values lie, so no pixel column holds any.
    Until(f64),
}

/// What of a plot window sets how a trace draws its samples: the frames in view, the level of
/// detail, the levels with entries wider than a pixel column (bit per level), where frames draw as
/// a line and buckets as ranges, a pixel column's width on the axis (0 where no column holds
/// frames), the frame steps, and the runs its rows' spread chose, where it draws such.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct TraceWindow {
    frames: Range<u64>,
    pub(super) level: u32,
    wide: u32,
    width: f64,
    steps: u32,
    pub(super) quiet: Option<super::quiet::Plan>,
}

impl TraceWindow {
    /// Whether a trace drawn across `old` stays as drawn across this window, which shows more
    /// frames after it: the same start, level, column width, and steps.
    pub(super) fn extends(&self, old: &Self) -> bool {
        self.width == old.width
            && self.steps == old.steps
            && self.frames.start == old.frames.start
            && self.frames.end >= old.frames.end
            && self.level == old.level
    }

    /// The window `window` over the frames of `axis`.
    pub(super) fn new(axis: &Samples, window: &Window) -> Self {
        let (frames, span) = match &window.frames {
            Frames::Across(across) => (axis.across(*across), Some(*across)),
            Frames::All => (axis.start()..axis.end(), axis.span()),
            Frames::Until(at) => (axis.start()..axis.through(*at), None),
        };
        let quiet = window.quiet.as_ref();
        let count = frames.end - frames.start;
        let columns = u64::from(window.columns.max(1));
        // Without pixel columns across a span, buckets draw as boxes.
        let mut wide = u32::from(count <= 2 * columns);
        for level in 1..=axis.levels() {
            if span.is_some() && bucket_frames(level).saturating_mul(columns) > count {
                wide |= 1 << level;
            }
        }
        let width = span.map_or(0., |[a, b]| f64::from(((b - a) / columns as f64) as f32));
        Self {
            frames,
            level: quiet.map_or_else(|| detail(count, window.columns, window.most), |plan| plan.floor),
            wide,
            width: width.max(0.),
            steps: window.steps,
            quiet: quiet.cloned(),
        }
    }
}

/// What a traced column draws: runs of entries left to right, and the total point count.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Plan {
    pub(super) runs: Vec<Drawn>,
    pub(crate) points: u32,
    pub(super) steps: u32,
}

/// What a trace draws: its plan, where each of the plan's points draws on the axis (NaN where it
/// breaks the line), and the lineage of the samples it reads (see `Samples::lineage`).
#[derive(Clone)]
pub(crate) struct Course {
    pub(crate) plan: Arc<Plan>,
    pub(crate) across: Log<f64>,
    pub(crate) lineage: u64,
}

/// One run of a plan: its entries, its first point, and how the entries become points.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Drawn {
    pub(super) run: Run,
    pub(super) first: u32,
    pub(super) shape: Shape,
}

/// How a run's entries become points.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Shape {
    /// A line through frames, with a corner between frames when the mark steps.
    Lines,
    /// Original frame offsets retained by both axes of a smooth XY trace.
    Selected(Arc<[u32]>),
    /// Each pixel column's least and greatest, one above the other, for entries narrower than a
    /// column. Lists each column's first entry in the run, with the bits of the coordinate at the
    /// column's middle.
    Columns(Log<(u32, u64)>),
    /// Each bucket's least and greatest over the coordinates it spans, for buckets wider than a
    /// pixel column: least along the bottom from each bucket's first frame to its last, up the
    /// last bucket's right side, a break, up the first bucket's left side, then greatest along the
    /// top. Nothing draws between a bucket's ends but its range, so a change draws no earlier and
    /// no later than the bucket that holds it. A bucket standing in for entries yet to load
    /// reaches only as far as the runs beside it leave frames undrawn: the bits of the coordinate
    /// its first end draws at, and its last, where a neighbor holds some of its frames.
    Ranges([Option<u64>; 2]),
    /// Each bucket's least then its greatest, where no pixel column holds entries. A line of
    /// `[x, y]` draws a bucket from each field's least to its greatest, its color's too: the
    /// diagonal of the box its frames lie in. A bucket its rows' spread chose lies within a pixel
    /// each way, so the diagonal is within a pixel of each of its frames. One the budget calls for
    /// may span more.
    Boxes,
}

/// Where a point draws on the axis: at an entry's coordinate (a frame's own, or a bucket's first
/// (0) or last (1) frame's), or at a coordinate, given as its bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum At {
    Entry(u64, u8),
    Coordinate(u64),
}

/// A point of a plan: its run, where it draws, the entries whose values it reads, and whether it
/// draws their least (0) or their greatest (1).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Point {
    pub(super) run: usize,
    pub(super) at: At,
    pub(super) entries: Range<u64>,
    pub(super) side: usize,
}

impl Point {
    /// The first entry needed by either this point's coordinate or its values.
    pub(super) fn first_entry(&self) -> u64 {
        match self.at {
            At::Entry(e, _) => e.min(self.entries.start),
            At::Coordinate(_) => self.entries.start,
        }
    }
}

impl Drawn {
    /// Writes the changed points' coordinates and returns the run of entries needed for their values.
    pub(super) fn coordinates(
        &self,
        axis: &Samples,
        first: usize,
        points: &[Option<Point>],
        across: &mut [f64],
    ) -> Run {
        let mut run = self.run.clone();
        if first > self.first as usize
            && let Some(at) = points.iter().flatten().map(Point::first_entry).min()
        {
            run.entries.start = at;
        }
        let per = coordinates(run.level);
        let (ends, _) = axis.read(&run, &[]);
        for (x, point) in across.iter_mut().zip(points) {
            *x = match point.as_ref().map(|p| p.at) {
                Some(At::Entry(entry, which)) => {
                    ends[(entry - run.entries.start) as usize * per + usize::from(which).min(per - 1)]
                }
                Some(At::Coordinate(bits)) => f64::from_bits(bits),
                None => f64::NAN,
            };
        }
        run
    }

    /// The number of points it takes when frames step as `steps`.
    pub(super) fn points(&self, steps: u32) -> u32 {
        let n = self.run.len() as u32;
        match &self.shape {
            Shape::Columns(columns) => 2 * columns.len() as u32,
            Shape::Boxes => 2 * n,
            Shape::Ranges(_) => 4 * n + 3,
            Shape::Selected(indices) => indices.len() as u32,
            Shape::Lines if steps == 0 => n,
            Shape::Lines => (2 * n).saturating_sub(1),
        }
    }
}

impl Plan {
    /// Calls `visit` with each run of points whose coordinates rise, in drawing order, and with
    /// each segment that joins two runs.
    pub(super) fn sections(&self, mut visit: impl FnMut(Range<u32>)) {
        let mut end = 0;
        for drawn in &self.runs {
            let start = drawn.first;
            if start == end && start > 0 {
                visit(start - 1..start + 1);
            }
            end = start + drawn.points(self.steps);
            if matches!(drawn.shape, Shape::Ranges(_)) {
                // The bottom and the right side, then the left side and the top.
                let gap = start + 2 * drawn.run.len() as u32 + 1;
                visit(start..gap);
                visit(gap + 1..end);
            } else {
                visit(start..end);
            }
        }
    }

    /// For ranges grown from `old`: how many segments at the start of each side draw as they did,
    /// and where the greatest side starts in `old` and in this plan. Each side takes two points a
    /// bucket, and its last joint changes as entries arrive.
    pub(super) fn band_prefix(&self, old: &Self) -> Option<(u32, u32, u32)> {
        let a = old.runs.first()?;
        let b = self.runs.first()?;
        if a.first != 0
            || b.first != 0
            || a.run.level != b.run.level
            || a.run.entries.start != b.run.entries.start
            || a.run.entries.end > b.run.entries.end
            || !matches!((&a.shape, &b.shape), (Shape::Ranges(old), Shape::Ranges(new)) if old[0] == new[0])
        {
            return None;
        }
        let n = a.run.len() as u32;
        (n > 1).then_some((2 * n - 2, 2 * n + 2, 2 * b.run.len() as u32 + 2))
    }

    /// Whether its points' coordinates rise throughout, as one run of frames or of pixel columns
    /// does, so a binary search finds the points over a range of columns.
    pub(super) fn rises(&self) -> bool {
        matches!(self.runs.as_slice(), [d] if d.run.level == 0 || matches!(d.shape, Shape::Columns(_)))
    }

    /// How many of its first points draw as `old`'s do, where it grew from `old` by appended entries.
    pub(super) fn prefix(&self, old: &Plan) -> u32 {
        if self.steps != old.steps {
            return 0;
        }
        let mut prefix = 0;
        for (new, old) in self.runs.iter().zip(&old.runs) {
            if new == old {
                prefix = old.first + old.points(self.steps);
                continue;
            }
            if new.first != old.first
                || new.run.level != old.run.level
                || new.run.entries.start != old.run.entries.start
                || new.run.entries.end < old.run.entries.end
            {
                break;
            }
            let kept = match (&new.shape, &old.shape) {
                (Shape::Lines, Shape::Lines) => old.points(self.steps),
                (Shape::Selected(a), Shape::Selected(b)) => {
                    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count() as u32
                }
                (Shape::Columns(a), Shape::Columns(b)) => 2 * b.common(a).saturating_sub(1) as u32,
                (Shape::Boxes, Shape::Boxes) => 2 * (old.run.len() as u32).saturating_sub(1),
                (Shape::Ranges(a), Shape::Ranges(b)) if a[0] == b[0] => 2 * (old.run.len() as u32).saturating_sub(1),
                _ => 0,
            };
            prefix = new.first + kept;
            break;
        }
        prefix
    }
    /// A point's stable identity across overlapping windows. Run indices themselves change
    /// when an earlier run leaves, so identify its level and absolute entries instead.
    pub(super) fn key(&self, point: u32) -> Option<(u32, At, u64, usize)> {
        let p = self.point(point)?;
        Some((self.runs[p.run].run.level, p.at, p.entries.start, p.side))
    }

    /// Everything that sets what point `point` draws but the values its entries hold: its level,
    /// where it draws, the entries it reads, and its side. `None` where it breaks the line. Two
    /// plans over samples of one lineage draw points that agree in this alike.
    pub(crate) fn identity(&self, point: u32) -> Option<(u32, At, Range<u64>, usize)> {
        let p = self.point(point)?;
        Some((self.runs[p.run].run.level, p.at, p.entries, p.side))
    }

    /// The segments of each row within axis coordinates `lo` to `hi`: from the last point at or
    /// before `lo` through the first at or after `hi`, so the segments crossing either end count.
    /// `at` gives a coordinate of an entry of a level: a frame's own, or a bucket's first (0) or
    /// last (1). A run whose points do not rise along the axis, as ranges of buckets wider than a
    /// pixel column do not, counts whole.
    pub(crate) fn reach(&self, at: impl Fn(u32, u64, u8) -> Option<f64>, [lo, hi]: [f64; 2]) -> Range<u32> {
        let x = |point: u32| self.coordinate(point, &at);
        let (mut first, mut last) = (0, self.points.saturating_sub(1));
        let mut ended = false;
        for drawn in &self.runs {
            let Some(end) = (drawn.first + drawn.points(self.steps)).checked_sub(1) else { continue };
            let (Some(a), Some(b)) = (x(drawn.first), x(end)) else { continue };
            let points = drawn.first..end + 1;
            let rises = drawn.run.level == 0 || matches!(drawn.shape, Shape::Columns(_));
            if a <= lo {
                // The last point at or before `lo`.
                first =
                    if rises { first_past(points.clone(), |k| x(k).is_some_and(|v| v > lo)) - 1 } else { drawn.first };
            }
            if !ended && b >= hi {
                // The first point at or after `hi`.
                last = if rises { first_past(points, |k| x(k).is_some_and(|v| v >= hi)) } else { end };
                ended = true;
            }
        }
        first..last.max(first + 1)
    }

    /// Where point `point` draws on the axis, `None` where it breaks the line. `at` gives a
    /// coordinate of an entry of a level: a frame's own, or a bucket's first (0) or last (1).
    pub(crate) fn coordinate(&self, point: u32, at: impl Fn(u32, u64, u8) -> Option<f64>) -> Option<f64> {
        let p = self.point(point)?;
        match p.at {
            At::Coordinate(bits) => Some(f64::from_bits(bits)),
            At::Entry(entry, which) => at(self.runs[p.run].run.level, entry, which),
        }
    }

    /// Point `point`, or `None` where it breaks the line. Queries and the GPU address plan share
    /// this mapping. Stepped corners draw at one frame with another's value.
    pub(super) fn point(&self, point: u32) -> Option<Point> {
        let i = self.runs.partition_point(|drawn| drawn.first <= point).checked_sub(1)?;
        let Drawn { run, first, shape } = &self.runs[i];
        let (k, n) = (point - first, run.len() as u32);
        if k >= self.runs[i].points(self.steps) {
            return None;
        }
        let entry = |offset: u32| run.entries.start + u64::from(offset);
        let ends = |at: u32, which: u32, value: u32, side: usize| {
            (At::Entry(entry(at), which as u8), entry(value)..entry(value) + 1, side)
        };
        let one = |at: u32, value: u32, side: usize| ends(at, 0, value, side);
        let (at, entries, side) = match shape {
            Shape::Columns(columns) => {
                let column = (k / 2) as usize;
                let ((start, x), end) = columns.read(|v| (v[column], v.get(column + 1).map_or(n, |&(next, _)| next)));
                (At::Coordinate(x), entry(start)..entry(end), (k % 2) as usize)
            }
            // A box runs from its first frame's coordinate to its last's.
            Shape::Boxes => ends(k / 2, k % 2, k / 2, (k % 2) as usize),
            Shape::Selected(indices) => one(indices[k as usize], indices[k as usize], 0),
            Shape::Ranges(reach) => {
                let (bucket, which, side) = match k.checked_sub(2 * n) {
                    None => (k / 2, k % 2, 0),
                    Some(0) => (n - 1, 1, 1),
                    Some(1) => return None,
                    Some(2) => (0, 0, 0),
                    Some(j) => ((j - 3) / 2, (j - 3) % 2, 1),
                };
                let stops = match (bucket, which) {
                    (0, 0) => reach[0],
                    (last, 1) if last == n - 1 => reach[1],
                    _ => None,
                };
                let (at, entries, side) = ends(bucket, which, bucket, side);
                (stops.map_or(at, At::Coordinate), entries, side)
            }
            Shape::Lines => match self.steps {
                wgsl::STEP_AFTER => one(k.div_ceil(2), k / 2, 0),
                wgsl::STEP_BEFORE => one(k / 2, k.div_ceil(2), 0),
                _ => one(k, k, 0),
            },
        };
        Some(Point { run: i, at, entries, side })
    }
}

/// The first of `range` for which `past` holds, or its end. `past` holds for every value after
/// one it holds for.
pub(super) fn first_past(range: Range<u32>, past: impl Fn(u32) -> bool) -> u32 {
    let (mut low, mut high) = (range.start, range.end);
    while low < high {
        let middle = low + (high - low) / 2;
        if past(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// The plan of a trace across `window`, built anew (see [`trace_plan`]).
#[cfg(test)]
pub(super) fn plan(axis: &Samples, window: &Window, blocks: &[(Samples, usize)]) -> Plan {
    trace_plan(axis, &TraceWindow::new(axis, window), blocks, None)
}

/// What a trace across `window` draws: the runs covering its frames at the level of detail they
/// need, with one point left out between runs that do not meet, which breaks the line.
///
/// Frames draw as they are while that takes no more points than two a pixel column. Past that,
/// entries narrower than a column draw as columns: two points a column, exact to the pixel. Only
/// entries wider than a column, which stand in while finer ones load or when the budget allows no
/// finer, draw as lines through their least and greatest values. Where no column holds entries,
/// as for a line of `[x, y]`, frames draw as they are, and buckets as boxes: those its rows'
/// spread chose (see `view/quiet.rs`), and those the budget calls for.
///
/// A column's entries stop where a value page of any of `blocks` ends, so every row block reads
/// them from one page. Without blocks, the plan is the same but for those stops. Given `before`,
/// the plan of a window this one extends (see `TraceWindow::extends`), it keeps its points and
/// works out only those past them.
pub(super) fn trace_plan(
    axis: &Samples,
    window: &TraceWindow,
    blocks: &[(Samples, usize)],
    before: Option<&Plan>,
) -> Plan {
    let width = window.width;
    let (mut runs, mut point, mut last) = (Vec::new(), 0, None);
    let quiet = window.quiet.as_ref();
    let extended = before.filter(|_| quiet.is_none()).and_then(|old| {
        let [drawn] = old.runs.as_slice() else {
            return None;
        };
        if window.level != 0
            || drawn.run.level != 0
            || drawn.run.entries.start != window.frames.start
            || drawn.run.entries.end > window.frames.end
        {
            return None;
        }
        let suffix = Run { level: 0, entries: drawn.run.entries.end..window.frames.end };
        (suffix.entries.is_empty() || axis.contains_run(&suffix))
            .then(|| vec![Run { level: 0, entries: window.frames.clone() }])
    });
    let covered;
    let selected = if let Some(quiet) = quiet {
        &quiet.runs[..]
    } else {
        covered = extended.unwrap_or_else(|| axis.cover(window.frames.clone(), window.level));
        &covered
    };
    for (i, run) in selected.iter().enumerate() {
        let spanned = run.frames();
        if last.is_some_and(|end| end != spanned.start) {
            point += 1;
        }
        let wide = window.wide & (1 << run.level) != 0;
        let shape = if let Some(indices) = quiet.and_then(|q| q.selected.as_ref()) {
            Shape::Selected(indices.clone())
        } else if run.level == 0 && wide {
            Shape::Lines
        } else if run.level > 0 && (wide || quiet.is_some_and(|q| q.ranges)) {
            // A bucket standing in for entries yet to load reaches only between the runs beside
            // it, which draw the frames of it that they hold.
            let before = i.checked_sub(1).map(|j| &selected[j]).filter(|r| r.frames().end > spanned.start);
            let after = selected.get(i + 1).filter(|r| r.frames().start < spanned.end);
            Shape::Ranges([
                before.and_then(|r| axis.coordinate(r.level, r.entries.end - 1, 1)).map(f64::to_bits),
                after.and_then(|r| axis.coordinate(r.level, r.entries.start, 0)).map(f64::to_bits),
            ])
        } else if width <= 0.0 {
            Shape::Boxes
        } else {
            let prior = before.and_then(|p| p.runs.get(runs.len())).filter(|d| {
                d.run.level == run.level
                    && d.run.entries.start == run.entries.start
                    && d.run.entries.end <= run.entries.end
            });
            let columns = match prior.map(|d| &d.shape) {
                Some(Shape::Columns(c)) => c.clone(),
                _ => Log::default(),
            };
            let offset = columns.last().map_or(0, |(start, _)| start);
            let suffix = Run { level: run.level, entries: run.entries.start + u64::from(offset)..run.entries.end };
            let mut added = columns_of(axis, &suffix, width, &page_ends(blocks, &suffix));
            for (i, _) in &mut added {
                *i += offset;
            }
            Shape::Columns(columns.with_suffix(columns.len().saturating_sub(1), &added))
        };
        last = Some(spanned.end);
        let drawn = Drawn { run: run.clone(), first: point, shape };
        point += drawn.points(window.steps);
        runs.push(drawn);
    }
    Plan { runs, points: point, steps: window.steps }
}

/// Where each pixel column's entries start in `run`, with the bits of the coordinate at the
/// column's middle. A column `width` wide holds the entries whose middles lie in it. Its entries
/// stop at `TRACE_MOST`, the most a point reads, and before each of `ends`, and go on in another
/// column at the same coordinate.
pub(super) fn columns_of(axis: &Samples, run: &Run, width: f64, ends: &[u64]) -> Vec<(u32, u64)> {
    let mut columns: Vec<(u32, u64)> = Vec::new();
    let (mut column, mut held) = (None, 0);
    for (i, x) in axis.middles(run).into_iter().enumerate() {
        let within = (x / width).floor();
        let stops = held == wgsl::TRACE_MOST || ends.binary_search(&(run.entries.start + i as u64)).is_ok();
        if column != Some(within.to_bits()) || stops {
            columns.push((i as u32, ((within + 0.5) * width).to_bits()));
            (column, held) = (Some(within.to_bits()), 0);
        }
        held += 1;
    }
    columns
}

/// The entries of `run` at which a value page of any of `blocks` ends, ascending.
pub(super) fn page_ends(blocks: &[(Samples, usize)], run: &Run) -> Vec<u64> {
    let mut ends: Vec<u64> = Vec::new();
    for (samples, block) in blocks {
        for side in 0..sides(run.level) {
            let pages = samples.pages(*block, run.level, side, run.entries.clone());
            ends.extend(pages.into_iter().map(|(_, held)| held.end));
        }
    }
    ends.sort_unstable();
    ends.dedup();
    ends
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Table;
    use crate::data::Field;

    #[test]
    fn trace_corners_and_breaks_keep_absolute_entries() {
        let first = 1_u64 << 40;
        for (steps, corners) in [
            (0, vec![(0, 0), (1, 1), (2, 2)]),
            (wgsl::STEP_AFTER, vec![(0, 0), (1, 0), (1, 1), (2, 1), (2, 2)]),
            (wgsl::STEP_BEFORE, vec![(0, 0), (0, 1), (1, 1), (1, 2), (2, 2)]),
        ] {
            let n = corners.len() as u32;
            let frames = Drawn { run: Run { level: 0, entries: first..first + 3 }, first: 0, shape: Shape::Lines };
            let buckets =
                Drawn { run: Run { level: 1, entries: 100..102 }, first: n + 1, shape: Shape::Ranges([None; 2]) };
            let plan = Plan { runs: vec![frames, buckets], points: n + 12, steps };
            for (p, (across, value)) in corners.into_iter().enumerate() {
                let point = plan.point(p as u32).expect("a corner");
                assert_eq!(
                    (point.at, point.entries, point.side),
                    (At::Entry(first + across, 0), first + value..first + value + 1, 0)
                );
            }
            assert_eq!(plan.point(n), None, "the point between runs breaks the line");
            // Two buckets: least along the bottom from each bucket's first frame to its last, up
            // the right side, a break, up the left side, then greatest along the top.
            let at = |entry, which, side| Some((At::Entry(entry, which), side));
            let drawn: Vec<_> = (0..11).map(|k| plan.point(n + 1 + k).map(|p| (p.at, p.side))).collect();
            assert_eq!(
                drawn,
                [
                    at(100, 0, 0),
                    at(100, 1, 0),
                    at(101, 0, 0),
                    at(101, 1, 0),
                    at(101, 1, 1),
                    None,
                    at(100, 0, 0),
                    at(100, 0, 1),
                    at(100, 1, 1),
                    at(101, 0, 1),
                    at(101, 1, 1),
                ]
            );
            assert_eq!(plan.point(plan.points), None);
        }
    }

    #[test]
    fn a_jump_draws_at_its_recorded_times_and_a_wide_bucket_as_its_range() {
        use super::super::quiet;
        let volts = quiet::fault(&[]);
        let points = |most: u64| -> Vec<(f64, f64)> {
            let mut planner = quiet::Quiet::default();
            planner.coordinate = Some(0);
            let runs = planner.runs([&volts, &volts], 0..1003, [2f32.powi(-8), 2f32.powi(-9)], 2, most);
            let chosen = quiet::Plan { runs, floor: 2, ranges: true, selected: None };
            let window = Window { frames: Frames::All, columns: 2000, most, steps: 0, quiet: Some(chosen) };
            let plan = plan(&volts, &window, &[]);
            (0..plan.points)
                .filter_map(|p| {
                    let point = plan.point(p)?;
                    let level = plan.runs[point.run].run.level;
                    let at = |level, entry, which: u8| volts.coordinate(level, entry, u32::from(which));
                    Some((plan.coordinate(p, at)?, volts.entry(0, level, point.side, point.entries.start)?))
                })
                .collect()
        };
        let fine = points(u64::MAX);
        // Nothing dips before the fault or after it clears, and the row stays low between.
        assert!(
            fine.iter()
                .all(|&(t, v)| { if (1.0..=1.15).contains(&t) { t == 1.0 || t == 1.15 || v < 0.06 } else { v > 1.0 } })
        );
        // Each edge holds both samples recorded at its time.
        for (t, values) in [(1.0, [1.0392, 0.0565]), (1.15, [0.0565, 1.0342])] {
            for value in values {
                assert!(fine.iter().any(|&(at, v)| at == t && (v - value).abs() < 1e-6), "{value} at {t}");
            }
        }
        // With nothing left of the budget, the fault's bucket draws its range over the times it spans.
        let low: Vec<f64> = points(23).iter().filter(|p| p.1 < 0.06).map(|p| p.0).collect();
        assert_eq!(low, [0.64, 1.25], "its least from its first frame to its last, never at a midpoint");
    }

    #[test]
    fn a_trace_reads_every_frame_in_view_once_a_side_within_its_budget() {
        // One row's history of 20,000 frames, one a second.
        let frames = 20_000_usize;
        let at: Vec<f64> = (0..frames).map(|f| f as f64).collect();
        let flow: Vec<f64> = (0..frames).map(|f| ((f * 7919) % 1000) as f64).collect();
        let data = crate::Data::new("d");
        let line = Table::new("Line", crate::Ids::count(1));
        data.apply(crate::Patch::new().axis("time", "s").replace(line).append("Line", at, [("flow", flow)]))
            .expect("valid");
        let data = data.snapshot();
        let Some(Field::Sampled(samples, _)) = data.table("Line").and_then(|t| t.field_named("flow")) else {
            panic!("a sampled field");
        };
        let columns = 256;
        let (mut lines, mut shared) = (false, false);
        // A few frames a column, the whole history, and the whole history on a small budget.
        for (across, most) in
            [(Some([100.0, 164.0]), u64::MAX), (Some([0.0, 4000.0]), u64::MAX), (None, u64::MAX), (None, 512)]
        {
            let plan = plan(
                samples,
                &Window { frames: across.map_or(Frames::All, Frames::Across), columns, most, steps: 0, quiet: None },
                &[],
            );
            // A hover reaches the segments from the last point at or before its reach along the
            // axis through the first at or after it: a few, where the points rise along the axis.
            let at = |level, entry, which: u8| samples.coordinate(level, entry, u32::from(which));
            let [a, b] = across.unwrap_or([0.0, frames as f64]);
            let band = [0.5, 0.52].map(|t| a + t * (b - a));
            let reach = plan.reach(at, band);
            assert!(reach.start == 0 || plan.coordinate(reach.start, at).is_some_and(|x| x <= band[0]), "{reach:?}");
            assert!(plan.coordinate(reach.end, at).is_none_or(|x| x >= band[1]), "{reach:?}");
            if plan.runs.iter().all(|drawn| drawn.run.level == 0 || matches!(drawn.shape, Shape::Columns(_))) {
                assert!(reach.len() <= 16, "a few segments of {}: {reach:?}", plan.points);
            }
            let wanted = across.map_or(samples.start()..samples.end(), |across| samples.across(across));
            let read: u64 = plan.runs.iter().map(|drawn| drawn.run.len() as u64).sum();
            assert!(read <= most, "{read} entries of {most}");
            assert!(plan.points <= 4 * columns + 8, "about two points a column at most: {}", plan.points);
            // The runs cover the frames in view, left to right.
            let mut next = wanted.start;
            for drawn in &plan.runs {
                let spanned = drawn.run.frames();
                assert!(spanned.start <= next && next < spanned.end, "frames {next}.. follow, not {spanned:?}");
                next = spanned.end;
            }
            assert!(next >= wanted.end, "the last frame in view is read");
            // Each side's points read their run's entries in order, each entry once, so a column
            // shows the least and greatest of exactly the frames in it.
            for drawn in &plan.runs {
                lines |= drawn.shape == Shape::Lines;
                shared |= matches!(drawn.shape, Shape::Columns(_));
                for side in 0..sides(drawn.run.level) {
                    let mut entry = drawn.run.entries.start;
                    for point in (drawn.first..drawn.first + drawn.points(plan.steps)).filter_map(|p| plan.point(p)) {
                        if point.side == side {
                            assert_eq!(point.entries.start, entry, "no entry is skipped or read twice");
                            assert!(point.entries.end - entry <= u64::from(wgsl::TRACE_MOST));
                            entry = point.entries.end;
                        }
                    }
                    assert_eq!(entry, drawn.run.entries.end, "every entry is read");
                }
            }
        }
        assert!(lines && shared, "frames a column apart draw as lines, and those sharing columns as columns");
    }
}
