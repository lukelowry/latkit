//! Slates: how a plot draws its traces. Each trace mark draws its rows into a texture of its own,
//! and frames show that texture, so a frame costs the columns that changed, not every segment of
//! every row.
//!
//! A slate is a ring of pixel columns along the plot's axis. Column `c` counts target pixels from
//! the axis's zero at the slate's scale, and lives at texture column `c` modulo the texture's
//! width, so it stays where it was drawn while the plot's range slides past it. The columns of one
//! width are a page, which draws through a camera of its own: a column's pixels then depend on the
//! scale, the value range, and the page, never on where the range lies, and a slate brought up
//! to date column by column equals one drawn whole.
//!
//! Each frame draws the columns the range newly shows, and those whose segments changed: where the
//! trace's plan differs from the plan they were drawn from, as frames arrive or time tile spans
//! land, leave, or refresh. A strip of columns draws the segments that reach into it, clipped to
//! it, and one segment more at each side so every joint in it has both its neighbors. What the
//! trace's newest frames add draws whole in the frame they land, whatever the frame's draw
//! allowance (see [`Budget`](crate::Budget)): a batch of frames bounds it.
//!
//! When the scale, the value range, the size, or how the rows paint changes, or samples whose
//! values may differ anywhere replace those drawn (see `Samples::lineage`), every column draws
//! again. Past the allowance that spreads over frames: the slate shown stays, stretched to the new
//! range and kept up with the trace, while the next one fills, and takes its place once whole. A
//! first slate past the allowance shows once whole too.
//!
//! A slate never shows less than it did the frame before while its mark has more to draw. It
//! shows what it holds while the mark's data is on its way, and a trace that replaces another on
//! the plot takes that one's slate, so the picture before stays until the new rows draw whole.

use std::ops::Range;
use std::sync::Arc;

use super::camera::{Area, Camera, Projected};
use super::passes::{Drawn, Work, offset};
use super::resources::{MARK_STRIDE, Resources};
use super::trace::{Course, Plan};
use super::variants::{Draw, MarkVariants};
use super::{Frame, View};
use crate::Space;
use crate::expr::compile::{Deps, Reads};
use crate::gpu::Inner;
use crate::gpu::pipelines::{Projection, Variant};
use crate::gpu::retired::Retired;
use crate::scene::mark::Mark;
use crate::shader::{self as wgsl, Shader};
use crate::stamp::stamp_of;

/// How many of a plan's first points may start the run it shares with the plan before it.
const FIRST: u32 = 8;

/// The most frames a slate takes to draw every column again: each frame draws at least this
/// fraction of them, however little the frame's allowance leaves.
const SPREAD: i64 = 32;

/// The projection a slate's columns draw through: target pixels per axis unit, the value range,
/// where marks draw and the view's size in CSS pixels, and the pixel ratio.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Look {
    scale: f64,
    y: [f64; 2],
    area: Area,
    size: [f64; 2],
    ratio: f32,
}

impl Look {
    /// The look of a plot showing `x` and `y` in `area` of a view of `size` CSS pixels. The scale
    /// is rounded to an `f32`, so rounding in the range's ends as it slides leaves it alone.
    /// `None` when the range or the area has no width.
    pub(super) fn of(x: [f64; 2], y: [f64; 2], area: Area, size: [f64; 2], ratio: f32) -> Option<Look> {
        let room = (area[2] - area[0]) * f64::from(ratio);
        let scale = f64::from((room / (x[1] - x[0])) as f32);
        let whole = scale.is_finite() && scale > 0.0 && room >= 1.0 && x[0].is_finite() && size[0] >= 1.0;
        whole.then_some(Look { scale, y, area, size, ratio })
    }

    /// The target's size in pixels. A slate's ring is as long as the target is wide.
    fn pixels(&self) -> [u32; 2] {
        self.size.map(|css| (css * f64::from(self.ratio)).round().max(1.0) as u32)
    }

    fn ring(&self) -> i64 {
        i64::from(self.pixels()[0])
    }

    /// Target pixels from the target's left edge to where marks draw.
    fn left(&self) -> f64 {
        self.area[0] * f64::from(self.ratio)
    }

    /// The column at the target's left edge when the range starts at `x0`: the nearest whole one.
    pub(super) fn first(&self, x0: f64) -> i64 {
        (x0 * self.scale - self.left()).round() as i64
    }

    /// The camera whose target shows column `first` at its left edge.
    pub(super) fn camera(&self, first: i64) -> Camera {
        let x0 = (first as f64 + self.left()) / self.scale;
        let across = (self.area[2] - self.area[0]) * f64::from(self.ratio) / self.scale;
        Camera::Plot { x: [x0, x0 + across], y: Some(self.y), follow: None }
    }

    /// The target row of value 0 and the target pixels per value, counted down the target.
    fn rows(&self) -> [f64; 2] {
        let ratio = f64::from(self.ratio);
        let per = (self.area[3] - self.area[1]) * ratio / (self.y[1] - self.y[0]);
        [self.area[1] * ratio + self.y[1] * per, -per]
    }
}

/// Whether `mark` draws through a slate in `space`: a trace on a plot across the axis coordinate.
/// A trace of `[x, y]` runs back and forth across the plot, so no strip of columns holds a run of
/// its segments, and it draws straight into the frame.
pub(super) fn slated(mark: &Mark, space: &Space) -> bool {
    mark.path(space) == wgsl::PATH_TRACE && mark.draws_rows() && !mark.traces_x()
}

/// A single span of columns.
fn only(columns: Range<i64>) -> Vec<Range<i64>> {
    std::iter::once(columns).collect()
}

impl Course {
    fn segments(&self) -> u32 {
        self.plan.points.saturating_sub(1)
    }

    /// The columns segment `k` can paint at `scale`, a stroke reaching `reach` columns from its
    /// line. `None` for a segment that draws nothing.
    fn span(&self, k: u32, scale: f64, reach: i64) -> Option<Range<i64>> {
        let (a, b) = self.across.read(|xs| (xs[k as usize] * scale, xs[k as usize + 1] * scale));
        (a.is_finite() && b.is_finite()).then(|| a.min(b).floor() as i64 - reach..a.max(b).floor() as i64 + reach + 1)
    }

    /// The columns segments `segments` can paint.
    fn over(&self, segments: Range<u32>, scale: f64, reach: i64) -> Option<Range<i64>> {
        segments.filter_map(|k| self.span(k, scale, reach)).reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
    }

    /// The greatest coordinate any point draws at, NaN when it draws none.
    fn end(&self) -> f64 {
        if self.plan.rises() {
            return self.across.last().unwrap_or(f64::NAN);
        }
        self.across.read(|xs| xs.iter().copied().filter(|x| x.is_finite()).fold(f64::NAN, f64::max))
    }

    /// The runs of points whose segments draw `columns` in full: every segment that can paint
    /// them, and one more at each side, whose joint with it then has both its neighbors. The
    /// outer segments' own far joints lie outside the columns.
    fn pieces(&self, columns: &Range<i64>, scale: f64, reach: i64) -> Vec<Range<u32>> {
        let mut pieces: Vec<Range<u32>> = Vec::new();
        self.across.read(|xs| {
            self.plan.sections(|points| {
                let start = points.start as usize;
                let part = &xs[start..points.end as usize];
                let (lo, hi) = if part.len() <= 2 {
                    (0, part.len().saturating_sub(1))
                } else {
                    let lo = part
                        .partition_point(|x| (x * scale).floor() < columns.start.saturating_sub(reach) as f64)
                        .saturating_sub(1);
                    let hi = part.partition_point(|x| (x * scale).floor() < columns.end.saturating_add(reach) as f64);
                    (lo, hi.min(part.len() - 1))
                };
                for i in lo..hi {
                    let (a, b) = (part[i] * scale, part[i + 1] * scale);
                    if !a.is_finite()
                        || !b.is_finite()
                        || a.min(b).floor() as i64 - reach >= columns.end
                        || a.max(b).floor() as i64 + reach < columns.start
                    {
                        continue;
                    }
                    let k = (start + i) as u32;
                    let points = k.saturating_sub(1)..(k + 3).min(self.plan.points);
                    match pieces.last_mut() {
                        Some(last) if points.start <= last.end => last.end = last.end.max(points.end),
                        _ => pieces.push(points),
                    }
                }
            });
        });
        pieces
    }

    /// The columns that draw differently from `before`, under samples of the same lineage: those
    /// its changed segments can paint, and those the segments of `before` it no longer draws
    /// could. A segment draws the same when its points and the points beside them are the same
    /// points in both. The plans share a run of points from near their start, what a slide or an
    /// append keeps, and one at their end, what a span landing within the range leaves past it.
    fn changed(&self, before: &Course, scale: f64, reach: i64) -> Vec<Range<i64>> {
        if Arc::ptr_eq(&self.plan, &before.plan) {
            return Vec::new();
        }
        let (now, old) = (&self.plan, &before.plan);
        if let Some((kept, old_high, new_high)) = now.band_prefix(old) {
            return [(self, new_high), (before, old_high)]
                .into_iter()
                .flat_map(|(course, high)| {
                    [kept..high, high + kept..course.segments()]
                        .into_iter()
                        .filter_map(move |range| course.over(range, scale, reach))
                })
                .collect();
        }
        let prefix = now.prefix(old);
        if prefix > 0 && (prefix == old.points || (now.rises() && old.rises() && prefix + 2 >= old.points)) {
            let from = prefix.saturating_sub(2);
            return self
                .over(from..self.segments(), scale, reach)
                .into_iter()
                .chain(before.over(from..before.segments(), scale, reach))
                .collect();
        }
        // The segments both draw alike, in runs: the first in each plan, and how many.
        let mut alike: Vec<(u32, u32, u32)> = Vec::new();
        // Where the first shared run starts in each: at one of the first points of either. A
        // plan's very first points can be its own, as a pixel column the range's end cuts short is.
        let find = |in_plan: &Plan, of: &Plan, k: u32| {
            let id = of.identity(k)?;
            (0..in_plan.points).find(|&j| in_plan.identity(j).as_ref() == Some(&id))
        };
        let first = |points: u32| 0..points.min(FIRST);
        let anchor = first(now.points)
            .find_map(|k| find(old, now, k).map(|j| (k, j)))
            .or_else(|| first(old.points).find_map(|j| find(now, old, j).map(|k| (k, j))));
        // Where it ends in each.
        let (mut k1, mut j1) = (0, 0);
        if let Some((k0, j0)) = anchor {
            let most = (now.points - k0).min(old.points - j0);
            let shared = (0..most).take_while(|&i| now.identity(k0 + i) == old.identity(j0 + i)).count() as u32;
            (k1, j1) = (k0 + shared, j0 + shared);
            // Its segments whose four points lie in it, and at an end both plans share, those
            // beside it.
            let from = if k0 == 0 && j0 == 0 { 0 } else { k0 + 1 };
            let to = if k1 == now.points && j1 == old.points { k1.saturating_sub(1) } else { k1.saturating_sub(2) };
            if to > from {
                alike.push((from, from + j0 - k0, to - from));
            }
        }
        // The run both end with, past the first: its segments from its second point on, since
        // each reads the point before it.
        let room = (now.points - k1).min(old.points - j1);
        let tail = (1..=room).take_while(|&i| now.identity(now.points - i) == old.identity(old.points - i)).count();
        if let Some(n) = (tail as u32).checked_sub(2).filter(|&n| n > 0) {
            alike.push((now.points - n - 1, old.points - n - 1, n));
        }
        let mut spans = Vec::new();
        let (mut k, mut j) = (0, 0);
        for (a, b, n) in alike {
            spans.extend(self.over(k..a, scale, reach));
            spans.extend(before.over(j..b, scale, reach));
            (k, j) = (a + n, b + n);
        }
        spans.extend(self.over(k..self.segments(), scale, reach));
        spans.extend(before.over(j..before.segments(), scale, reach));
        spans
    }
}

/// What a slate keeps for each pixel.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Content {
    /// The color its rows painted there, as any draw leaves it. Drawing it is exact, and a row
    /// that changes color draws every column again.
    Colors,
    /// Which rows cover it, and how much (see `draw/rows.wesl`): the frame colors them from what
    /// they hold now, so a row that changes color draws nothing. What lies beneath a pixel's top
    /// row shows in the next row's color.
    Rows,
}

/// The format of the textures a slate of rows keeps: a row's name survives only bytes stored as
/// written.
pub(super) const ROWS: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// What a layer's pixels were drawn from: the look, a stamp of how the mark paints its rows, the
/// samples' lineage, and what it keeps for each pixel.
#[derive(Clone, Copy, PartialEq)]
struct Basis {
    look: Look,
    paint: u64,
    lineage: u64,
    content: Content,
}

/// A texture rows draw into. One of colors has the group that shows it. One of rows has a second
/// texture, for the row beneath each pixel's top one. Its textures are retired when it goes, as
/// every texture latkit stops using is (see `gpu/retired.rs`).
struct Textures {
    view: wgpu::TextureView,
    group: Option<wgpu::BindGroup>,
    under: Option<wgpu::TextureView>,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    owned: Vec<wgpu::Texture>,
    retired: Retired,
}

impl Drop for Textures {
    fn drop(&mut self) {
        for texture in self.owned.drain(..) {
            self.retired.retire(texture);
        }
    }
}

/// One drawing of a mark's rows: the columns `held` of its ring, drawn from `basis` and `course`.
struct Layer {
    textures: Textures,
    basis: Basis,
    /// Its columns were painted over several versions. It can be shown, but must be replaced
    /// by a layer painted entirely at the settled version.
    mixed: bool,
    /// What it was last drawn from. `None` before its first draw, and for a layer another mark
    /// drew, which shows as that mark left it.
    course: Option<Course>,
    held: Range<i64>,
    /// The columns it holds that its course draws differently, which wait to draw again.
    stale: Vec<Range<i64>>,
    /// The greatest axis coordinate it drew a point at.
    tail: f64,
    /// Whether its texture holds nothing yet: its first pass clears it.
    blank: bool,
}

/// How a layer is brought up to date.
#[derive(Clone, Copy, PartialEq)]
enum Keep {
    /// Every column it holds draws as the course draws it.
    Exact,
    /// It shows stretched until a layer at the frame's look replaces it. Under the samples'
    /// lineage it still draws the columns whose segments changed. Across another, whose values may
    /// differ anywhere, it follows the trace's newest end, and draws no column it holds before
    /// that again.
    Newest,
}

/// Columns of one page that a frame draws, and the runs of points whose segments draw them.
struct Strip {
    columns: Range<i64>,
    pieces: Vec<Range<u32>>,
}

impl Layer {
    fn scale(&self) -> f64 {
        self.basis.look.scale
    }

    /// The columns of this layer's ring that show the axis span columns `columns` of `look` do,
    /// the newest ring's length of them at most.
    fn showing(&self, columns: &Range<i64>, look: &Look) -> Range<i64> {
        let ratio = self.scale() / look.scale;
        let end = (columns.end as f64 * ratio).ceil() as i64;
        let start = (columns.start as f64 * ratio).floor() as i64;
        start.max(end - self.basis.look.ring())..end
    }

    /// Brings columns `wanted` up to `course`, and returns the strips to draw. What the trace's
    /// newest frames add draws whole, whatever `left` allows: the columns newer than it holds and
    /// those it holds that the course draws differently, from the point it last drew newest on.
    /// Then the other columns it holds that the course draws differently, newest first, and those
    /// older than it holds draw the segments `left` allows, and at least a [`SPREAD`]th of the
    /// columns. The columns it holds that still wait stay stale, and show as they were drawn. Each
    /// row draws a strip's segments, so `rows` rows cost that many times its segments.
    fn update(
        &mut self,
        course: &Course,
        wanted: Range<i64>,
        keep: Keep,
        reach: i64,
        rows: u64,
        left: &mut u64,
    ) -> Vec<Strip> {
        let (scale, ring) = (self.scale(), self.basis.look.ring());
        // The columns that draw differently, and the column the newest frames draw from: where it
        // last drew newest, under the same samples or following the newest end across others.
        let tail = self.tail.is_finite().then(|| (self.tail * scale).floor() as i64 - reach);
        let (changed, newest) = match &self.course {
            Some(before) if before.lineage == course.lineage => (course.changed(before, scale, reach), tail),
            Some(_) if keep == Keep::Newest => (tail.map_or_else(Vec::new, |from| only(from..i64::MAX)), tail),
            Some(_) | None => (only(i64::MIN..i64::MAX), None),
        };
        self.stale.extend(changed);
        self.held = self.held.start.max(wanted.start)..self.held.end.min(wanted.end);
        if self.held.end <= self.held.start {
            self.held = wanted.end..wanted.end;
        }
        let held = self.held.clone();
        let mut stale: Vec<Range<i64>> = std::mem::take(&mut self.stale)
            .into_iter()
            .map(|s| s.start.max(held.start)..s.end.min(held.end))
            .filter(|s| s.end > s.start)
            .collect();
        crate::order::by_key(&mut stale, |s| crate::order::signed(s.start));
        let mut merged: Vec<Range<i64>> = Vec::new();
        for span in stale {
            match merged.last_mut() {
                Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
                _ => merged.push(span),
            }
        }
        // Each span to draw, whether it draws from its older end, and whether it draws whole: what
        // the newest frames add, then the other stale spans newest first, then the older columns.
        // The newer columns draw on from those held, and the older ones toward them, so the columns
        // held stay one run.
        let from = newest.unwrap_or(i64::MAX);
        let added = merged.iter().filter(|s| s.end > from).map(|s| (s.start.max(from)..s.end, false, true));
        let stale = merged.iter().rev().filter(|s| s.start < from).map(|s| (s.start..s.end.min(from), false, false));
        let newer = held.end..wanted.end;
        let whole = newer.start >= from;
        let spans = [(newer, true, whole)].into_iter().chain(added).chain(stale);
        let spans = spans.chain([(wanted.start..held.start, false, false)]).collect::<Vec<_>>();
        let mut least = ((wanted.end - wanted.start + SPREAD - 1) / SPREAD).max(1);
        let mut strips = Vec::new();
        for (columns, oldest, whole) in spans.into_iter().filter(|(columns, ..)| columns.end > columns.start) {
            let part = |n: i64| if oldest { columns.start..columns.start + n } else { columns.end - n..columns.end };
            let cost = |n: i64| {
                let pieces = course.pieces(&part(n), scale, reach);
                pieces.iter().map(|p| u64::from(p.end - p.start - 1)).sum::<u64>() * rows
            };
            let all = columns.end - columns.start;
            let (mut low, mut high) = (all, all);
            if !whole && cost(all) > *left {
                low = 0;
                while low < high {
                    let middle = low + (high - low + 1) / 2;
                    if cost(middle) <= *left { low = middle } else { high = middle - 1 }
                }
            }
            let n = low.max(least.min(all));
            least -= n.min(least);
            if n > 0 {
                *left = left.saturating_sub(cost(n));
                // A strip lies in one page, and draws only the segments that reach its columns.
                let drawn = part(n);
                let mut start = drawn.start;
                while start < drawn.end {
                    let end = drawn.end.min((start.div_euclid(ring) + 1) * ring);
                    strips.push(Strip { columns: start..end, pieces: course.pieces(&(start..end), scale, reach) });
                    start = end;
                }
            }
            match (columns.start >= held.start && columns.end <= held.end, oldest) {
                // What is left of a stale span waits.
                (true, _) if n < all => self.stale.push(columns.start..columns.end - n),
                (true, _) => {}
                (false, true) => self.held.end += n,
                (false, false) => self.held.start -= n,
            }
        }
        self.course = Some(course.clone());
        if !strips.is_empty() {
            self.tail = course.end();
        }
        strips
    }

    /// Whether it holds every column of `wanted` as its course draws them.
    fn whole(&self, wanted: &Range<i64>) -> bool {
        self.held == *wanted && self.stale.is_empty()
    }
}

/// A plot trace mark's slate: the layer frames show, and while every column draws again over
/// several frames, the layer that will replace it.
#[derive(Default)]
pub(crate) struct Slate {
    shown: Option<Layer>,
    next: Option<Layer>,
    spare: Option<Textures>,
    /// This frame's strips for the layer shown, and for the next one.
    work: [Vec<Strip>; 2],
    /// Its first uniform among the marks', and how many it takes: the one that shows it, then one
    /// for each page and piece of each strip.
    block: usize,
    blocks: usize,
    /// How the frame shows it (see `draw/slate.wesl`), or `None` when it shows nothing.
    place: Option<[[f32; 4]; 2]>,
    placed: u64,
    /// Whether it shows other than it did last frame.
    pub(crate) changed: bool,
    /// Whether columns are still to draw.
    pub(crate) building: bool,
    /// The versions of its rows' state, and of what places them, that its layers last drew from,
    /// and how many times its rows have painted anew.
    pub(crate) version: u64,
    pub(crate) shaped: u64,
    repaints: u64,
    /// The length of a dash, in CSS pixels, and the slate's opacity:
    /// a selection dims it to its mark's theme's `dim`, and the lit draw then draws the lit rows
    /// over it.
    dash: f32,
    opacity: f32,
    /// Frames in a row that left the spare textures unused.
    idle: u32,
}

/// The frames a spare textures stays unused before it goes.
const SPARE_UNUSED: u32 = 120;

/// What a mark gives its slate to plan a frame from.
struct Traced<'a> {
    course: &'a Course,
    basis: Basis,
    /// Whether the course draws all the mark reads. Otherwise it stands in while data is on its way.
    landed: bool,
    /// The columns a stroke reaches from its line, and the rows that each draw a strip's segments.
    reach: i64,
    rows: u64,
}

/// What a frame gives each slate it plans.
struct Planning<'a> {
    look: Look,
    /// The column at the target's left edge, and the columns marks draw in.
    first: i64,
    wanted: Range<i64>,
    format: wgpu::TextureFormat,
    device: &'a wgpu::Device,
    layout: &'a wgpu::BindGroupLayout,
    retired: &'a Retired,
}

impl Textures {
    fn new(planning: &Planning<'_>, look: &Look, content: Content) -> Textures {
        let size = look.pixels();
        let format = planning.format(content);
        let mut owned = Vec::new();
        let mut texture = || {
            let texture = planning.retired.texture(
                planning.device,
                &wgpu::TextureDescriptor {
                    label: Some("latkit slate"),
                    size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            owned.push(texture);
            view
        };
        let view = texture();
        let group = (content == Content::Colors).then(|| {
            planning.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("latkit slate"),
                layout: planning.layout,
                entries: &[wgpu::BindGroupEntry { binding: 17, resource: wgpu::BindingResource::TextureView(&view) }],
            })
        });
        let under = (content == Content::Rows).then(texture);
        Textures { view, group, under, size, format, owned, retired: planning.retired.clone() }
    }
}

impl Planning<'_> {
    /// The format of a textures of `content`: the frame's for colors, which it shows as stored.
    fn format(&self, content: Content) -> wgpu::TextureFormat {
        match content {
            Content::Colors => self.format,
            Content::Rows => ROWS,
        }
    }
}

impl Slate {
    /// A layer drawn from `basis`, holding nothing: on the spare textures if it fits.
    fn layer(&mut self, planning: &Planning<'_>, basis: Basis) -> Layer {
        let rows = basis.content == Content::Rows;
        let fits = |textures: &Textures| {
            textures.size == basis.look.pixels()
                && textures.format == planning.format(basis.content)
                && textures.under.is_some() == rows
        };
        let textures =
            self.spare.take().filter(fits).unwrap_or_else(|| Textures::new(planning, &basis.look, basis.content));
        Layer {
            textures,
            basis,
            mixed: false,
            course: None,
            held: 0..0,
            stale: Vec::new(),
            tail: f64::NAN,
            blank: true,
        }
    }

    /// Plans this frame's draws from what its mark traces, and how the frame shows the slate.
    fn plan(&mut self, planning: &Planning<'_>, traced: &Traced<'_>, left: &mut u64) {
        let Traced { course, basis, landed, reach, rows } = *traced;
        let wanted = planning.wanted.clone();
        self.work = [Vec::new(), Vec::new()];
        let shows = |layer: &Layer| {
            let within = layer.showing(&wanted, &planning.look);
            layer.held.start < within.end && within.start < layer.held.end
        };
        // A layer of other samples stays until the mark's own have landed: a course that stands in
        // for them never takes its place.
        if !landed
            && self
                .shown
                .as_ref()
                .is_some_and(|layer| shows(layer) && (layer.course.is_none() || layer.basis.lineage != basis.lineage))
        {
            self.spare = self.next.take().map(|next| next.textures).or(self.spare.take());
            self.hold(planning);
            return;
        }
        // A layer of another basis that shows none of the range has nothing to keep showing.
        if self.shown.as_ref().is_some_and(|shown| !shown.matches(basis) && !shows(shown)) {
            self.spare = self.shown.take().map(|old| old.textures).or(self.spare.take());
        }
        // A layer that every column fits the frame's allowance to draw draws whole in place.
        let cost = || {
            let pieces = course.pieces(&wanted, basis.look.scale, reach);
            pieces.iter().map(|p| u64::from(p.end - p.start - 1)).sum::<u64>() * rows
        };
        if self.shown.as_ref().is_none_or(|shown| !shown.matches(basis)) && cost() <= *left {
            self.spare = self.shown.take().map(|old| old.textures).or(self.spare.take());
            self.shown = Some(self.layer(planning, basis));
        }
        if let Some(shown) = self.shown.as_mut().filter(|shown| shown.matches(basis)) {
            self.work[0] = shown.update(course, wanted.clone(), Keep::Exact, reach, rows, left);
            self.spare = self.next.take().map(|next| next.textures).or(self.spare.take());
        } else {
            // The layer shown keeps up with the trace while the next one draws, in its own columns,
            // whatever look it was drawn at: new frames and spans never wait for a whole layer.
            // With none shown, nothing shows until the next one is whole.
            if let Some(shown) = self.shown.as_mut().filter(|shown| shown.course.is_some()) {
                let end = shown.showing(&wanted, &planning.look).end;
                let within = shown.held.start..end.min(shown.held.start + shown.basis.look.ring());
                self.work[0] = shown.update(course, within, Keep::Newest, reach, rows, left);
            }
            // Finish a sweep even while the paint changes. Restart only when the existing
            // columns no longer cover the view or belong to a different source or texture kind.
            let mut next = match self.next.take() {
                Some(mut next)
                    if next.basis.lineage == basis.lineage
                        && next.basis.content == basis.content
                        && (next.basis.paint == basis.paint || landed)
                        && (next.basis.look == basis.look || shows(&next)) =>
                {
                    next.mixed |= next.basis.paint != basis.paint;
                    next
                }
                Some(next) => {
                    self.spare = Some(next.textures);
                    self.layer(planning, basis)
                }
                None => self.layer(planning, basis),
            };
            // A layer started at another look finishes at it, so a range that keeps changing
            // still gets a whole slate every few frames.
            let (within, keep) = if next.basis.look == basis.look {
                (wanted.clone(), Keep::Exact)
            } else {
                (next.showing(&wanted, &planning.look), Keep::Newest)
            };
            self.work[1] = next.update(course, within.clone(), keep, reach, rows, left);
            if next.whole(&within) {
                self.spare = self.shown.replace(next).map(|old| old.textures).or(self.spare.take());
                self.work.swap(0, 1);
                // The old layer's strips drew into a textures no frame shows now.
                self.work[1].clear();
            } else {
                self.next = Some(next);
            }
        }
        self.building = self.next.is_some()
            || self.shown.as_ref().is_none_or(|shown| !shown.matches(basis) || !shown.whole(&wanted));
        self.show(planning);
        self.idle = if self.spare.is_some() && self.next.is_none() { self.idle + 1 } else { 0 };
        if self.idle > SPARE_UNUSED {
            self.spare = None;
        }
    }

    /// Places the layer shown in the frame, once the frame's draws are planned.
    fn show(&mut self, planning: &Planning<'_>) {
        let shown = self.shown.as_ref().filter(|shown| shown.held.end > shown.held.start);
        self.place = shown.map(|shown| shown.placed(planning, self.opacity));
        let placed = stamp_of(self.place.map(|words| words.map(|w| w.map(f32::to_bits))));
        self.changed = self.work.iter().any(|strips| !strips.is_empty()) || placed != self.placed;
        self.placed = placed;
    }

    /// Draws nothing this frame, and shows what it holds: its mark has nothing to draw yet, and
    /// its data is on its way. A layer of rows goes, since the frame colors it from its rows.
    fn hold(&mut self, planning: &Planning<'_>) {
        if self.shown.as_ref().is_some_and(|shown| shown.basis.content == Content::Rows) {
            return self.clear();
        }
        self.work = [Vec::new(), Vec::new()];
        self.building = false;
        self.show(planning);
    }

    /// Shows nothing this frame, and keeps nothing drawn.
    fn clear(&mut self) {
        let shown = self.shown.take().map(|layer| layer.textures);
        *self = Slate { spare: shown.or(self.spare.take()), changed: self.place.is_some(), ..Slate::default() };
    }

    /// Passes to the trace that replaces its mark on the plot, which shows it until its own rows
    /// draw whole. The layer shown stays as its mark left it, if it is one of colors: the frame
    /// colors a layer of rows from its rows, which went with the mark.
    pub(crate) fn pass(&mut self) {
        self.spare = self.next.take().map(|next| next.textures).or(self.spare.take());
        match &mut self.shown {
            Some(shown) if shown.basis.content == Content::Colors => shown.course = None,
            _ => self.clear(),
        }
    }
}

impl Layer {
    fn matches(&self, basis: Basis) -> bool {
        !self.mixed && self.basis == basis
    }

    /// How a frame of `planning` shows this layer, at `opacity`: the words of `draw/slate.wesl`.
    fn placed(&self, planning: &Planning<'_>, opacity: f32) -> [[f32; 4]; 2] {
        let (look, now) = (&self.basis.look, &planning.look);
        let ring = look.ring();
        let exact = look == now;
        // Columns count from a whole number of rings, near the range's start, so they keep their
        // digits as `f32`.
        let across = look.scale / now.scale;
        let base = ((planning.first as f64 * across) / ring as f64).floor() as i64 * ring;
        let ([zero, per], [now_zero, now_per]) = (look.rows(), now.rows());
        let down = per / now_per;
        let place = [across, planning.first as f64 * across - base as f64, down, zero - now_zero * down];
        let held = [(self.held.start - base) as f32, (self.held.end - base) as f32];
        // A slate of rows dims each row where it colors it.
        let opacity = if self.basis.content == Content::Rows { 1.0 } else { opacity };
        [place.map(|v| v as f32), [held[0], held[1], opacity, f32::from(u8::from(exact))]]
    }
}

impl View {
    /// The look of this frame's slates: `None` unless the view is a plot with a range to show.
    pub(super) fn look(&self) -> Option<Look> {
        let Space::Plot(_) = &self.scene.space else { return None };
        let Camera::Plot { x, y, .. } = self.camera else { return None };
        let y = y.or(self.plot_y).unwrap_or([0.0, 1.0]);
        Look::of(x, y, self.edges(), self.size, self.pixel_ratio)
    }

    /// Whether mark `shown` draws through a slate: a trace on a plot.
    pub(super) fn on_slate(&self, shown: &super::marks::Shown) -> bool {
        slated(&shown.mark, &self.scene.space)
    }

    /// Whether what mark `shown` draws is on its way: a source gives its dataset, and the mark
    /// has yet to compile against it, sync its columns, or draw each piece of its tiles the view
    /// wants, where a placeholder stands in. A mark that failed waits for nothing.
    fn awaits(&self, shown: &super::marks::Shown) -> bool {
        let (data, tiles) = (&shown.mark.style().data, &self.derived.tiles);
        let given = self.snapshot(data).is_some() || tiles.owns(data);
        given && !shown.failed() && (shown.compiled.is_none() || !shown.tables.synced() || tiles.standing_in(data))
    }

    /// How many target columns a stroke of `shown` reaches from its line: half its widest width,
    /// its halo and glow, a pixel of antialiased edge, and the pixel a segment runs past a joint.
    pub(super) fn stroke_reach(&self, shown: &super::marks::Shown, projected: &Projected) -> i64 {
        let theme = shown.mark.theme_or(&self.scene.theme);
        let width = shown.mark.stroke().map_or(theme.line.width, |stroke| stroke.widest(theme.line.width));
        let halo = super::uniforms::px(theme.line.halo, &self.scene, projected).max(0.0);
        let glow = shown.mark.active_glow().map_or(0.0, |glow| glow.radius);
        let css = 0.5 * width.clamp(0.75, crate::scene::lines::TRACE_WIDEST) + halo + glow + 1.0;
        (f64::from(css * self.pixel_ratio)).ceil() as i64 + 2
    }

    /// Whether mark `shown` draws a slate of rows: its color reads what moves while its rows stay
    /// where they are (the clock, the pointer, the selection, the camera, a fitted domain, the
    /// coordinate shown, or sampled values there), and nothing it draws needs each pixel's own
    /// color: no glow, halo, marker, blend along its strokes, or color at each sample.
    pub(super) fn rowed(&self, shown: &super::marks::Shown) -> bool {
        let Some(compiled) = shown.compiled.as_ref().filter(|_| self.on_slate(shown)) else { return false };
        let mark = &shown.mark;
        let fills = compiled.drawing.fill != wgsl::NONE || compiled.drawing.fill_value.is_some();
        // Its pipelines decide from the scene whether it colors each sample, as before its trace's
        // first frame, so a slate's do too.
        let plain = !fills
            && !mark.maps_samples()
            && mark.active_glow().is_none()
            && mark.theme_or(&self.scene.theme).line.halo.value() <= 0.0
            && !mark.marked()
            && !mark.blended();
        let moving =
            Deps::SAMPLES | Deps::TIME | Deps::POINTER | Deps::FOCUS | Deps::DOMAIN | Deps::CAMERA | Deps::COORDINATE;
        let colors = shown.channels_named(&["color"]);
        let channels = compiled.program.channels.iter().enumerate();
        plain && channels.filter(|(k, _)| colors & (1 << k) != 0).any(|(_, c)| c.reads.deps.intersects(moving))
    }

    /// How far past each end of a plot's range its traces are planned, in CSS pixels: as far as
    /// the widest of their strokes reaches, and two target pixels more. 0 without a trace.
    pub(super) fn trace_pad(&self) -> f64 {
        if !matches!(self.scene.space, Space::Plot(_)) {
            return 0.0;
        }
        let projected = self.projected();
        let traces = self.marks.iter().filter(|shown| self.on_slate(shown));
        let reach = traces.map(|shown| self.stroke_reach(shown, &projected) + 2).max().unwrap_or(0);
        reach as f64 / f64::from(self.pixel_ratio)
    }

    /// A stamp of how mark `i` paints its rows into a slate of `content`, apart from where its
    /// trace runs: its uniform, with its theme's look, but for the trace and focus words and where
    /// its words lie, its program's code, the tables of the columns it reads beside the trace, and
    /// the frame's view-wide options and lengths. A slate of colors takes the program's constants
    /// too, and one of rows only the
    /// tables that the channels shaping its rows read.
    fn paint(&self, i: usize, uniform: &wgsl::Frame, projected: &Projected, content: Content) -> u64 {
        let shown = &self.marks[i];
        let Some(compiled) = &shown.compiled else { return 0 };
        let mut mark = super::uniforms::mark(i, shown, &self.labels, &self.clock, &self.scene, projected);
        (mark.mask, mark.remap, mark.focus, mark.focused, mark.pieces) = (0, 0, 0, 0, 0);
        (mark.trace, mark.trace_points, mark.trace_rows, mark.trace_capacity, mark.trace_head) = (0, 0, 0, 0, 0);
        (mark.per_row, mark.fill, mark.fill_head, mark.color_head) = (0, 0, 0, 0);
        // The ring can move without changing a pixel. Losing or gaining sample alignment repaints the history.
        mark.color = u32::from(mark.color != wgsl::NONE);
        (mark.flow_step, mark.flow_time) = (0.0, 0.0);
        (mark.runs, mark.label_metadata, mark.label_positions) = (0, 0, 0);
        // Where its words lie in the GPU's buffers, which moves whenever its program is laid out
        // again, as when a trace outgrows its table. What lies there is stamped here or counts in
        // its version (see `repaints`).
        (mark.row_runs, mark.drawn, mark.state, mark.blends, mark.domains, mark.columns) = (0, 0, 0, 0, 0, 0);
        (mark.ranges, mark.code, mark.constants, mark.ends, mark.from_state, mark.to_state) = (0, 0, 0, 0, 0, 0);
        (mark.palette, mark.list, mark.height_order, mark.geometry, mark.frozen_geometry, mark.lane) =
            (0, 0, 0, 0, 0, 0);
        let columns = &compiled.program.columns;
        let shaping = shown.shaping_channels();
        let shapes = |c: usize| {
            let channels = compiled.program.channels.iter().enumerate();
            channels.filter(|(k, _)| shaping & (1 << k) != 0).any(|(_, ch)| ch.reads.columns & Reads::column(c) != 0)
        };
        let tables: Vec<u64> = (0..columns.len())
            .filter(|&c| !columns[c].trace && (content == Content::Colors || shapes(c)))
            .map(|c| shown.tables.column_generation(c as u32))
            .collect();
        let constants: &[u32] = if content == Content::Colors { &shown.constants } else { &[] };
        // What moves and paints no row differently: the clock and pointer, whose marks paint anew
        // instead, comets, and the grid, which follows the camera.
        let frame = page_frame(uniform, [0.0; 2], [0.0; 2]);
        let frame = wgsl::Frame {
            elapsed: 0.0,
            pointer: [0.0; 2],
            flow_shown: 0.0,
            grid_phase: [0.0; 4],
            grid_step: [0.0; 2],
            grid_fade: 0.0,
            ..frame
        };
        stamp_of((bytemuck::bytes_of(&mark), &shown.code, constants, tables, bytemuck::bytes_of(&frame)))
    }

    /// Whether mark `i` paints its rows anew into a slate of `content` this frame: the frame
    /// writes them or their version changed. A row slate depends only on geometry.
    fn repaints(&self, i: usize, work: &Work, content: Content) -> bool {
        let shown = &self.marks[i];
        let Some(slate) = &shown.slate else { return false };
        if content == Content::Rows {
            return work.reshapes(i, shown) || slate.shaped != shown.place_version;
        }
        work.redraws(i) || slate.version != shown.version
    }

    /// Plans every slate's draws for this frame, and how the frame shows each (see the module).
    /// `uniform` is the frame's, `work` the row work it does, and `input` whether it is drawn for
    /// the screen: a frame drawn for a picture or a video draws every column at once.
    pub(super) fn plan_slates(
        &mut self,
        inner: &mut Inner,
        frame: &Frame<'_>,
        uniform: &wgsl::Frame,
        work: &Work,
        input: bool,
    ) {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        let look = self.look().filter(|_| !self.unplaced());
        for i in 0..self.marks.len() {
            let on_slate = look.is_some() && self.on_slate(&self.marks[i]);
            match (&mut self.marks[i].slate, on_slate) {
                (slate @ None, true) => *slate = Some(Box::default()),
                (slot @ Some(_), false) => *slot = None,
                _ => {}
            }
        }
        let Some(look) = look else { return };
        let Camera::Plot { x, .. } = self.camera else { return };
        let [w, h] = self.size;
        let [left, _, across, _] = super::passes::scissor(self.drawn_area().unwrap_or([0.0, 0.0, w, h]), frame);
        let first = look.first(x[0]);
        let layout = inner.pipelines.pass_layout(device, Shader::Slate);
        let planning = Planning {
            look,
            first,
            wanted: first + i64::from(left)..first + i64::from(left + across),
            format: frame.format,
            device,
            layout: &layout,
            retired: gpu.0.queue.retired(),
        };
        let projected = self.projected();
        let mut allowance = if input { inner.frame.draw } else { u64::MAX };
        let mut block = self.uniform_blocks() * self.marks.len() + self.stroke_markers();
        // Each frame starts at another mark, so one that takes the whole allowance starves none.
        let count = self.marks.len();
        self.slate_turn = self.slate_turn.wrapping_add(1);
        for i in (0..count).map(|k| (k + self.slate_turn) % count) {
            if self.marks[i].slate.is_none() {
                continue;
            }
            let content = if self.rowed(&self.marks[i]) { Content::Rows } else { Content::Colors };
            let paint = self.paint(i, uniform, &projected, content);
            let repaints = self.repaints(i, work, content);
            let reach = self.stroke_reach(&self.marks[i], &projected);
            let theme = self.marks[i].mark.theme_or(&self.scene.theme);
            let dash = super::uniforms::px(theme.dash, &self.scene, &projected);
            let opacity = if uniform.selecting != 0 { theme.focus.dim } else { 1.0 };
            let waits = self.awaits(&self.marks[i]);
            let shown = &mut self.marks[i];
            let rows = u64::from(shown.rows + shown.exits);
            let course = shown.tables.course().filter(|_| shown.drawable() && rows > 0);
            let slate = shown.slate.as_mut().expect("checked");
            (slate.dash, slate.opacity) = (dash, opacity);
            let Some(course) = course else {
                if waits {
                    slate.hold(&planning);
                } else {
                    slate.clear();
                }
                continue;
            };
            slate.repaints += u64::from(repaints);
            let paint = stamp_of((paint, slate.repaints));
            let basis = Basis { look, paint, lineage: course.lineage, content };
            slate.plan(
                &planning,
                &Traced { course: &course, basis, landed: !waits && shown.exits == 0, reach, rows },
                &mut allowance,
            );
        }
        if input {
            inner.frame.draw = allowance;
        }
        for shown in &mut self.marks {
            let Some(slate) = &mut shown.slate else { continue };
            slate.blocks = 1 + slate.work.iter().flatten().map(|strip| strip.pieces.len()).sum::<usize>();
            slate.block = block;
            block += slate.blocks;
        }
        self.resources.as_mut().expect("created").fit_marks(device, block as u64);
    }

    /// Whether any slate still has columns to draw.
    pub(super) fn slates_building(&self) -> bool {
        self.marks.iter().any(|shown| shown.slate.as_ref().is_some_and(|slate| slate.building))
    }

    /// Writes the slates' uniforms into `marks`, the marks' uniforms, which holds each mark's own
    /// first: the copy that shows each slate, then a copy for each piece of each strip in each
    /// page it lies in, whose trace is the piece's points.
    pub(super) fn slate_uniforms(&self, marks: &mut Vec<u8>) {
        let size = size_of::<wgsl::Mark>();
        let stride = MARK_STRIDE as usize;
        for (i, shown) in self.marks.iter().enumerate() {
            let Some(slate) = &shown.slate else { continue };
            marks.resize(marks.len().max((slate.block + slate.blocks) * stride), 0);
            let base: wgsl::Mark = bytemuck::pod_read_unaligned(&marks[i * stride..i * stride + size]);
            let mut write = |at: usize, uniform: &wgsl::Mark| {
                marks[at * stride..at * stride + size].copy_from_slice(bytemuck::bytes_of(uniform));
            };
            let mut showing = base;
            if let Some(place) = slate.place {
                showing.markers[0] = place[0].map(f32::to_bits);
                showing.markers[1] = place[1].map(f32::to_bits);
            }
            write(slate.block, &showing);
            let mut at = slate.block + 1;
            let layers = [slate.shown.as_ref(), slate.next.as_ref()];
            for (layer, strips) in layers.into_iter().zip(&slate.work) {
                let Some(layer) = layer else { continue };
                for (page, _, strip) in paged(strips, layer.basis.look.ring()) {
                    for piece in &strip.pieces {
                        let mut uniform = base;
                        uniform.trace_head = base.trace_head.wrapping_add(piece.start);
                        uniform.fill_head = base.fill_head.wrapping_add(piece.start);
                        uniform.color_head = base.color_head.wrapping_add(piece.start);
                        uniform.trace_points = piece.end - piece.start;
                        uniform.per_row = uniform.trace_points - 1;
                        uniform.focus = wgsl::NONE;
                        uniform.phase = layer.phase(page, slate.dash);
                        write(at, &uniform);
                        at += 1;
                    }
                }
            }
        }
    }

    /// Draws this frame's strips into the slates' layers, each layer in passes of its own, before
    /// any pass shows them. A strip clears its columns, then draws its pieces' segments through its
    /// page's camera. A slate of colors takes one pass. One of rows takes two: each pixel's top
    /// row, then into its second texture, that row's coverage and the row beneath it.
    pub(super) fn draw_slates(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        inner: &mut Inner,
        drawn: &mut Drawn,
        uniform: &wgsl::Frame,
    ) {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        if !matches!(self.camera, Camera::Plot { .. }) {
            return;
        }
        let mut slot = 0;
        for i in 0..self.marks.len() {
            let shown = &self.marks[i];
            let Some(slate) = shown.slate.as_ref().filter(|slate| slate.work.iter().any(|s| !s.is_empty())) else {
                continue;
            };
            let variants = MarkVariants::shown(shown, &self.scene);
            let resources = self.resources.as_mut().expect("created before passes");
            let groups = resources.groups(&gpu.0, inner);
            // The area a line fills draws under its strokes.
            let drawing = shown.compiled.as_ref().map(|compiled| &compiled.drawing);
            let fills = drawing.is_some_and(|d| {
                shown.tables.ring(shown.offsets.columns, d.trace, d.fill).is_some() || d.fill_value.is_some()
            });
            let projection = Projection::of(&self.scene.space);
            let mut block = slate.block + 1;
            let layers = [slate.shown.as_ref(), slate.next.as_ref()];
            for (layer, strips) in layers.into_iter().zip(&slate.work) {
                let Some(layer) = layer.filter(|_| !strips.is_empty()) else { continue };
                let (look, textures) = (&layer.basis.look, &layer.textures);
                let first = block;
                block += strips.iter().map(|strip| strip.pieces.len()).sum::<usize>();
                let fills = fills.then(|| Variant::draw(Shader::Fills, textures.format, 1).projection(projection));
                let draws = passes(inner, resources, device, &variants, textures, fills);
                // Each page's camera, written before the passes that draw through it.
                let mut cameras: Vec<(i64, wgpu::BindGroup)> = Vec::new();
                for (page, _, _) in paged(strips, look.ring()) {
                    if cameras.iter().any(|(drawn, _)| *drawn == page) {
                        continue;
                    }
                    let camera = look.camera(page * look.ring());
                    let projected = Projected::new(&self.scene.space, &camera, look.size, look.area, 0.0);
                    let (cx, cy) =
                        (super::camera::split(projected.center[0]), super::camera::split(projected.center[1]));
                    let through = page_frame(uniform, [cx.0, cy.0], [cx.1, cy.1]);
                    let eye = super::uniforms::eye(&projected, look.size, look.ratio);
                    cameras.push((page, resources.page(&gpu.0, inner, slot, &through, &eye)));
                    slot += 1;
                }
                let depth = resources.slate_depth(device, textures.size);
                let wipe = inner.pipelines.render(device, Variant::draw(Shader::Wipe, textures.format, 1));
                let targets = [Some(&textures.view), textures.under.as_ref()];
                for (target, draws) in targets.into_iter().flatten().zip(&draws) {
                    let pass = StripPass {
                        target,
                        depth: &depth,
                        blank: layer.blank,
                        wipe: &wipe,
                        empty: &inner.pipelines.empty,
                        draws,
                        cameras: &cameras,
                        marks: &groups.mark,
                        first,
                        rows: shown.rows + shown.exits,
                    };
                    pass.draw(encoder, drawn, strips, look.ring());
                }
            }
        }
        for shown in &mut self.marks {
            if let Some(slate) = &mut shown.slate {
                for (layer, strips) in [slate.shown.as_mut(), slate.next.as_mut()].into_iter().zip(&slate.work) {
                    if let Some(layer) = layer.filter(|_| !strips.is_empty()) {
                        layer.blank = false;
                    }
                }
            }
        }
    }

    /// For each mark whose slate shows this frame: the uniform, the shader, and the group that
    /// show it.
    pub(super) fn slate_shows(&mut self, inner: &mut Inner) -> Vec<Option<(usize, Shader, wgpu::BindGroup)>> {
        let gpu = self.gpu.clone();
        let resources = self.resources.as_ref().expect("created before passes");
        let shows = |shown: &super::marks::Shown| {
            let slate = shown.slate.as_ref()?;
            let textures = &slate.place.and(slate.shown.as_ref())?.textures;
            Some(match (&textures.group, &textures.under) {
                (Some(group), _) => (slate.block, Shader::Slate, group.clone()),
                (None, under) => {
                    let under = under.as_ref().expect("a slate of rows");
                    let group =
                        resources.bind(&gpu.0.device, inner, Shader::Rows, &[(17, &textures.view), (18, under)]);
                    (slate.block, Shader::Rows, group)
                }
            })
        };
        self.marks.iter().map(shows).collect()
    }
}

impl Layer {
    /// How far along the axis page `page` starts, in CSS pixels, within one dash of length `dash`:
    /// what keeps dashes whole across the seam between two pages.
    fn phase(&self, page: i64, dash: f32) -> f32 {
        let look = &self.basis.look;
        let start = (page * look.ring()) as f64 / f64::from(look.ratio);
        start.rem_euclid(f64::from(dash.max(1.0))) as f32
    }
}

/// What each pass over `textures` draws with, for a mark of `variants`: one pass for a slate of
/// colors, the area the mark fills (through `fills`) under its strokes, and two for one of rows.
fn passes(
    inner: &mut Inner,
    resources: &mut Resources,
    device: &wgpu::Device,
    variants: &MarkVariants,
    textures: &Textures,
    fills: Option<Variant>,
) -> Vec<Vec<Drawing>> {
    let corners = variants.corners(Draw::Rows);
    let pipeline = |inner: &mut Inner, draw| inner.pipelines.render(device, variants.draw(draw, textures.format, 1));
    if textures.under.is_none() {
        let rows = pipeline(inner, Draw::Rows);
        let group = resources.pass(device, inner, variants.shader(Draw::Rows));
        let fills =
            fills.map(|fills| (inner.pipelines.render(device, fills), resources.pass(device, inner, Shader::Fills), 4));
        return vec![fills.into_iter().chain([(rows, group, corners)]).collect()];
    }
    let top = resources.pass(device, inner, Shader::StrokesTop);
    let over = resources.bind(device, inner, Shader::StrokesCover, &[(17, &textures.view)]);
    let first = (pipeline(inner, Draw::Top), top, corners);
    let beneath =
        [(pipeline(inner, Draw::Cover), over.clone(), corners), (pipeline(inner, Draw::Second), over, corners)];
    vec![vec![first], beneath.into()]
}

/// One pass of a layer's strips into one of its textures: what it draws into and tests depth
/// against, whether the texture holds nothing yet, the pipelines that clear a strip and draw its
/// pieces, each page's camera, and the marks' uniforms, of which the strips' pieces take those
/// from `first` on, in order.
struct StripPass<'a> {
    target: &'a wgpu::TextureView,
    depth: &'a wgpu::TextureView,
    blank: bool,
    wipe: &'a wgpu::RenderPipeline,
    empty: &'a wgpu::BindGroup,
    draws: &'a [Drawing],
    cameras: &'a [(i64, wgpu::BindGroup)],
    marks: &'a wgpu::BindGroup,
    first: usize,
    rows: u32,
}

/// What draws a strip's pieces: a pipeline, its shader's pass group, and the corners of each
/// instance it draws.
type Drawing = (wgpu::RenderPipeline, wgpu::BindGroup, u32);

impl StripPass<'_> {
    /// Records the pass over `strips` of a ring `ring` columns long, counting its draws in `drawn`.
    fn draw(&self, encoder: &mut wgpu::CommandEncoder, drawn: &mut Drawn, strips: &[Strip], ring: i64) {
        let load = if self.blank { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("latkit slate"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: self.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: self.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let height = self.target.texture().height();
        let mut at = self.first;
        for (page, columns, strip) in paged(strips, ring) {
            // Every row of the columns draws: the frame clips the slate to where marks show.
            pass.set_scissor_rect(columns.start, 0, columns.end - columns.start, height);
            if !self.blank {
                pass.set_bind_group(0, self.empty, &[]);
                pass.set_bind_group(1, self.empty, &[]);
                pass.set_pipeline(self.wipe);
                drawn.draw(&mut pass, 3, 1);
            }
            let camera = &self.cameras.iter().find(|(drawn, _)| *drawn == page).expect("written").1;
            pass.set_bind_group(0, camera, &[]);
            for (pipeline, group, corners) in self.draws {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(2, group, &[]);
                for (k, piece) in strip.pieces.iter().enumerate() {
                    pass.set_bind_group(1, self.marks, &[offset(at + k)]);
                    drawn.draw(&mut pass, *corners, self.rows * (piece.end - piece.start - 1));
                }
            }
            at += strip.pieces.len();
        }
    }
}

/// Each of `strips` by the pages of a ring `ring` columns long it lies in: the page, the texture
/// columns its part of that page takes, and the strip.
fn paged(strips: &[Strip], ring: i64) -> impl Iterator<Item = (i64, Range<u32>, &Strip)> {
    strips.iter().flat_map(move |strip| {
        let pages = strip.columns.start.div_euclid(ring)..=(strip.columns.end - 1).div_euclid(ring);
        pages.map(move |page| {
            let from = strip.columns.start.max(page * ring) - page * ring;
            let to = strip.columns.end.min((page + 1) * ring) - page * ring;
            (page, from as u32..to as u32, strip)
        })
    })
}

/// The frame uniform a page draws through: `uniform` centered at `hi` and `lo`, with no selection,
/// probe, or fit, so rows paint as themselves.
fn page_frame(uniform: &wgsl::Frame, hi: [f32; 2], lo: [f32; 2]) -> wgsl::Frame {
    let mut frame = *uniform;
    (frame.center_hi, frame.center_lo) = (hi, lo);
    frame.probe = [-1e9, -1e9];
    frame.query = [0.0; 4];
    frame.probe_radius = 0.0;
    frame.probe_area = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
    frame.probe_cover = [[0.0; 4]; 4];
    frame.probe_way = [0.0; 2];
    frame.probe_skip = [wgsl::NONE; 2];
    frame.probe_covers = 0;
    (frame.selecting, frame.fitting) = (0, 0);
    frame
}
