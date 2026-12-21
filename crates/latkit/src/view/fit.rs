//! Fits: moving the camera to frame what is drawn.
//!
//! A box fits at once, as does anything whose extent the CPU already knows: tiles have the bounds of
//! every row they draw. Anything else is measured
//! on the GPU, read back, and framed a frame or two later. A plot without a value range measures
//! its traces whenever they or the camera change. It grows its range with headroom so the axes
//! stay still. A fit, or a camera that gives up its value range, measures them afresh, and the
//! plot shows the range it had until then.
//!
//! A fit measures once positions settle in every space: data has streamed, shapes are
//! triangulated, any layout has placed the rows, and vertices have eased to their places. Until
//! then it asks for no frames, since the work it waits on wakes the view. A fit with nothing to
//! frame waits the same way, and frames the rows that arrive later. A newer fit replaces one being
//! read back, and extents measured for another scene are measured again. A fit waits for the
//! pipelines of the marks it measures. Edges between vertices are not measured, so a view is framed
//! and fetches its tiles while their pipelines compile.

use super::View;
use super::camera::Bounds;
use super::event::Fit;
use super::marks::Shown;
use super::trace_fit::PlotExtent;
use super::variants::Stage;
use crate::derive::Working;
use crate::gpu::readback::Readback;
use crate::gpu::shaders as wgsl;
use crate::scene::mark::MarkKind;
use crate::{Camera, Pending, Resolver, Rows, Space};

#[derive(Default)]
pub(crate) struct Fitting {
    /// A fit waiting for its frame.
    pub(crate) wanted: Option<Fit>,
    /// Why the wanted fit cannot measure yet, if it cannot.
    stalled: Option<Stall>,
    /// The extents being read back, the scene version they were measured in, and the fit they are
    /// measured for.
    reading: Working<(u64, Option<Fit>), Readback>,
    /// Whether a plot's traces changed since they were last measured.
    pub(crate) plot_due: bool,
    /// Whether the next measure of a plot's traces replaces its value range, where another grows it.
    pub(crate) plot_fresh: bool,
    /// Even a data-only transform needs the GPU when a finite endpoint overflows.
    plot_gpu: bool,
    /// Callers waiting for the fit asked for to apply: each gets the camera it framed, or `None`
    /// when a camera move or another fit replaced it.
    answers: Vec<Resolver<Option<Camera>>>,
    /// A reveal asked for while another fit was due, and its callers. It follows that fit.
    next: Option<(Fit, Vec<Resolver<Option<Camera>>>)>,
}

/// Why a fit cannot measure yet. Either way it asks for no frames: what it waits for wakes the view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stall {
    /// Positions have not settled: data, shapes, a layout, or eased vertices are on their way.
    Work,
    /// Nothing is drawn to frame.
    Empty,
}

impl Fitting {
    /// Takes over the callers waiting on `old`'s fit, as when the view moves to a new device. The
    /// fit asked for there is asked for here, so this view's fit answers them.
    pub(crate) fn adopt(&mut self, old: &mut Fitting) {
        self.answers.append(&mut old.answers);
        if let Some(next) = old.next.take() {
            self.next = Some(next);
        }
    }

    /// Whether extents are being read back.
    pub(crate) fn reading(&self) -> bool {
        self.reading.busy()
    }

    /// Whether a fit is waiting to be measured. Always false while extents are being read back, and
    /// while the fit waits for positions to settle or for rows to frame.
    pub(crate) fn due(&self) -> bool {
        self.wanted.is_some() && self.stalled.is_none() && !self.reading.busy()
    }

    /// Whether a fit is about to move the camera: one waiting for something to frame, or its
    /// extents being read back.
    pub(crate) fn framing(&self) -> bool {
        (self.wanted.is_some() && self.stalled != Some(Stall::Empty))
            || self.reading.context().is_some_and(|(_, fit)| fit.is_some())
    }

    /// The fit asked for that has yet to apply, if any: waiting for its frame, or being read back.
    pub(super) fn asked(&self) -> Option<&Fit> {
        self.wanted.as_ref().or_else(|| self.reading.context().and_then(|(_, fit)| fit.as_ref()))
    }

    /// Sets `fit` as the wanted fit, replacing any fit waiting or being read back.
    fn want(&mut self, fit: Fit) {
        self.cancel();
        self.wanted = Some(fit);
    }

    /// Drops the fit about to move the camera, keeping a plot's measure of its traces.
    fn cancel(&mut self) {
        self.wanted = None;
        self.stalled = None;
        if self.reading.context().is_some_and(|(_, fit)| fit.is_some()) {
            self.reading.cancel();
        }
        answer(&mut self.answers, None);
    }
}

/// Resolves every caller in `answers` to `camera`.
fn answer(answers: &mut Vec<Resolver<Option<Camera>>>, camera: Option<Camera>) {
    for answer in answers.drain(..) {
        answer.resolve(Ok(camera));
    }
}

/// Whether `fit` frames the rows `shown` draws: any fit but one of other tables.
fn fits_table(fit: Option<&Fit>, shown: &Shown) -> bool {
    let style = shown.mark.style();
    match fit {
        Some(Fit::Tables(tables)) => tables.iter().any(|(data, table)| *data == style.data && *table == style.table),
        _ => true,
    }
}

/// What this frame measures: whether only rows marked for a fit count, and the fit it serves.
pub(crate) struct Measure {
    pub(crate) rows: bool,
    pub(crate) fit: Option<Fit>,
}

impl View {
    /// Frames what `fit` names, keeping pitch and bearing, and replacing any fit not yet applied.
    /// A reveal asked for while another fit is due follows that fit instead. It applies once
    /// positions settle: data has streamed, shapes are triangulated, any layout has placed the
    /// rows, and vertices have eased to their places. With nothing drawn to frame, it frames the
    /// rows that arrive later. Marks of tiles, which draw where the camera looks, frame nothing. A
    /// fit frames the earth at most at zoom 16, which is also where it frames a single point. Until
    /// the first fit applies, frames show only the background, and the view fetches no tiles.
    /// [`framed`](View::framed) says when it applies.
    pub fn fit(&mut self, fit: Fit) {
        if matches!(fit, Fit::Reveal(_)) && self.fitting.asked().is_some_and(|f| !matches!(f, Fit::Reveal(_))) {
            if let Some((_, mut replaced)) = self.fitting.next.replace((fit, Vec::new())) {
                answer(&mut replaced, None);
            }
            return;
        }
        self.focus.fitting = match &fit {
            Fit::Rows(rows) => Rows::flatten(rows.iter().cloned()),
            Fit::Reveal(row) => vec![row.clone()],
            _ => Vec::new(),
        };
        self.focus.dirty = true;
        self.fitting.want(fit);
        self.wake();
    }

    /// The box of positions that fits have framed, which the camera's limits stay near: its least
    /// and greatest x, y, and elevation. A fit to everything replaces it, and a fit to part grows
    /// it. `None` on a plot, and until a fit frames one.
    pub fn bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        self.rig.bounds.map(|bounds| (bounds.min, bounds.max))
    }

    /// Resolves once the last fit asked for applies, to the camera it framed, or to `None` when a
    /// camera move or another fit replaces it, or no fit is due.
    pub fn framed(&mut self) -> Pending<Option<Camera>> {
        let (pending, resolver) = Pending::new();
        let asked = self.fitting.asked().is_some();
        match &mut self.fitting.next {
            Some((_, answers)) => answers.push(resolver),
            None if asked => self.fitting.answers.push(resolver),
            None => resolver.resolve(Ok(None)),
        }
        pending
    }

    /// Applies a box fit, a plot's fit to its traces' span, or measured extents that arrived.
    pub(super) fn settle_fit(&mut self) {
        // A fit asked for while a scene is incoming frames that scene.
        if !self.sized() || self.incoming.is_some() {
            return;
        }
        match &self.fitting.wanted {
            &Some(Fit::Bounds { min, max }) => {
                self.fitting.wanted = None;
                self.frame_box(min, max, 0.0, false);
                self.applied();
            }
            Some(Fit::All) if self.fits_trace_span() => {
                if let Some(span) = self.traced_span() {
                    self.fitting.wanted = None;
                    // The traces are measured again, wherever the camera was, and the plot shows
                    // the value range it had until then.
                    self.fitting.plot_due = true;
                    self.fitting.plot_fresh = true;
                    self.wake();
                    self.move_camera(Camera::Plot { x: span, y: None, follow: None });
                    self.applied();
                }
            }
            _ => {}
        }
        let Some((_, (scene, fit), bytes)) = self.fitting.reading.landed() else { return };
        // Extents measured for another scene's marks are measured again.
        if scene != self.scene_version {
            if self.fitting.wanted.is_none() {
                self.fitting.wanted = fit;
            }
            return;
        }
        if let Ok(bytes) = bytes {
            self.measured(&crate::wire::words(&bytes), fit.as_ref());
        }
        if fit.is_some() {
            self.applied();
        }
    }

    /// Drops a fit not yet applied, and a reveal following it, as a camera set or flown afterwards
    /// replaces them.
    pub(super) fn cancel_fit(&mut self) {
        self.fitting.cancel();
        if let Some((_, mut answers)) = self.fitting.next.take() {
            answer(&mut answers, None);
        }
        self.fitted();
    }

    /// Answers the callers of the fit that just applied with the camera it framed, and asks for a
    /// reveal that followed it.
    fn applied(&mut self) {
        self.fitted();
        let camera = self.rig.destination().unwrap_or(self.camera);
        answer(&mut self.fitting.answers, Some(camera));
        if let Some((fit, answers)) = self.fitting.next.take() {
            self.fit(fit);
            self.fitting.answers = answers;
        }
    }

    /// Clears the rows marked for a fit once it framed them.
    fn fitted(&mut self) {
        if !self.focus.fitting.is_empty() {
            self.focus.fitting.clear();
            self.focus.dirty = true;
        }
    }

    /// What this frame measures, if anything: a fit whose marks are drawn, or a plot's traces.
    pub(super) fn measuring(&mut self) -> Option<Measure> {
        if self.fitting.reading.busy() || !self.sized() || self.incoming.is_some() {
            return None;
        }
        // A plot with traces fits everything to their whole span once their data is available.
        // Measuring instead would frame only what is drawn up to the coordinate shown.
        if self.fits_trace_span() {
            return None;
        }
        // Positions settle once data has streamed, shapes are triangulated and bent, any layout has
        // placed the rows, and vertices have eased to their places.
        let easing =
            self.marks.iter().any(|m| m.kind() == MarkKind::Vertices && (m.transition.is_some() || m.begin.is_some()));
        let settled = !self.derived.placing() && !self.derived.shaping() && !easing;
        let all = matches!(self.fitting.wanted, Some(Fit::All | Fit::Tables(_)));
        // Fitting everything uses a paged table's row bounds, regardless of what is drawn. A mark
        // with no rows has nothing to frame. It only delays a fit while no mark has rows. Marks of
        // vector tiles count toward no fit. A mark the fit measures has joined the frames, which
        // evaluate the rows it measures. One it does not measure adds only its reach, so the fit
        // waits for its rows and not for its pipelines.
        let compiled = || self.marks.iter().filter(|m| m.compiled.is_some() && self.counts(m));
        let staged = |m: &Shown| self.staged.get(&m.mark.style().data).is_some_and(|s| !s.is_empty());
        let held = |m: &Shown| if m.measured() { m.drawable() } else { m.loaded() };
        let drawn = |m: &Shown| (held(m) && !staged(m)) || (all && self.tiled_bounds(m).is_some());
        let empty = |m: &Shown| m.tables.synced() && m.held() == 0;
        let ready = compiled().any(&drawn) && compiled().all(|m| drawn(m) || empty(m)) && settled;
        if let Some(fit) = self.fitting.wanted.clone().filter(|f| !matches!(f, Fit::Bounds { .. })) {
            if let Some(b) = self.known(&fit, ready) {
                self.fitting.wanted = None;
                self.fitting.stalled = None;
                let margin = self
                    .marks
                    .iter()
                    .filter(|m| m.mark.active_glow().is_some())
                    .map(|m| self.visual_reach(&m.mark))
                    .fold(0.0, f64::max);
                self.frame_fit([b[0], b[1], 0.0], [b[2], b[3], 0.0], margin, Some(&fit));
                self.applied();
                return None;
            }
            // Rows are measured once the passes measuring them have compiled.
            if ready && !self.can_use(Stage::Fit) {
                return None;
            }
            if !ready {
                // Nothing to frame: every mark fits measure has failed, or has synced and holds no
                // rows. Rows arriving wake the view.
                let nothing = settled
                    && self
                        .marks
                        .iter()
                        .filter(|m| m.measured() && self.counts(m))
                        .all(|m| m.failed() || (m.compiled.is_some() && empty(m)));
                self.fitting.stalled = Some(if nothing { Stall::Empty } else { Stall::Work });
                return None;
            }
            self.fitting.wanted = None;
            self.fitting.stalled = None;
            return Some(Measure { rows: matches!(fit, Fit::Rows(_) | Fit::Reveal(_)), fit: Some(fit) });
        }
        let auto = matches!(self.camera, Camera::Plot { y: None, .. });
        let lines = self.marks.iter().any(|m| m.kind() == MarkKind::Lines);
        if auto && self.fitting.plot_due && lines {
            let extent = self.plot_extent();
            let gpu = matches!(extent, PlotExtent::NeedsGpu);
            if gpu && !self.fitting.plot_gpu {
                self.wake();
            }
            self.fitting.plot_gpu = gpu;
            match extent {
                PlotExtent::Ready([lo, hi]) => {
                    self.fitting.plot_due = false;
                    if lo <= hi {
                        self.fit_values(f64::from(lo), f64::from(hi));
                    }
                }
                PlotExtent::NeedsGpu if ready && self.can_use(Stage::Fit) => {
                    self.fitting.plot_due = false;
                    return Some(Measure { rows: false, fit: None });
                }
                PlotExtent::Pending | PlotExtent::NeedsGpu => {}
            }
        }
        None
    }

    /// Whether the fit wanted fits a plot's x range to the axis span its traces cover, which it
    /// knows without measuring. Lines of `[x, y]` measure the values they draw across it instead.
    fn fits_trace_span(&self) -> bool {
        matches!(self.scene.space, Space::Plot(_))
            && matches!(self.fitting.wanted, Some(Fit::All))
            && self.traces()
            && !self.scene.traces_x()
    }

    /// Whether a fit will measure rows on the GPU: one asked for that is not a box, or a plot's value
    /// range following marks whose bound depends on GPU state. Its passes are then as
    /// urgent as drawing.
    pub(super) fn measures(&self) -> bool {
        let asked = self.fitting.wanted.as_ref().is_some_and(|fit| !matches!(fit, Fit::Bounds { .. }))
            && !self.fits_trace_span();
        let traced = matches!(self.camera, Camera::Plot { y: None, .. })
            && self.marks.iter().any(|m| m.kind() == MarkKind::Lines)
            && (self.fitting.plot_gpu
                || self.marks.iter().any(|m| m.measured() && matches!(m.plot_fit(), PlotFit::Gpu)));
        asked || traced
    }

    fn plot_extent(&mut self) -> PlotExtent {
        if self.marks.iter().any(|m| m.measured() && m.held() > 0 && matches!(m.plot_fit(), PlotFit::Gpu)) {
            return PlotExtent::NeedsGpu;
        }
        let mut bounds = crate::data::NO_EXTENT;
        for mark in self.marks.iter_mut().filter(|m| m.measured() && m.held() > 0) {
            let extent = match mark.plot_fit() {
                PlotFit::Gpu => return PlotExtent::NeedsGpu,
                PlotFit::Uniform([gain, offset]) => {
                    let Some(drawing) = mark.compiled.as_ref().map(|c| &c.drawing) else { return PlotExtent::Pending };
                    // The values its trace draws, and those of the field it fills to.
                    let Some(raw) = mark.tables.values(drawing.trace) else { return PlotExtent::Pending };
                    let raw = mark.tables.values(drawing.fill).map_or(raw, |fill| crate::data::widen(raw, fill));
                    super::trace_fit::transformed(raw, [gain, offset]).map_or(PlotExtent::NeedsGpu, PlotExtent::Ready)
                }
                PlotFit::Rows => {
                    let (Some(compiled), Some(holding), Some(fit)) =
                        (&mark.compiled, &mark.holding, &mut mark.trace_fit)
                    else {
                        return PlotExtent::Pending;
                    };
                    fit.measure(&mark.tables, &compiled.drawing, holding)
                }
            };
            match extent {
                PlotExtent::Ready(row) => bounds = crate::data::widen(bounds, row),
                other => return other,
            }
        }
        PlotExtent::Ready(bounds)
    }

    /// Whether a fit is due and can measure: the view is not limited, the passes measuring rows
    /// have compiled, and no scene is incoming, which the fit is then for. A compile landing wakes
    /// the view.
    pub(super) fn measure_due(&self) -> bool {
        self.fitting.due() && !self.limited && self.can_use(Stage::Fit) && self.incoming.is_none()
    }

    pub(super) fn measuring_started(&mut self, readback: Readback, fit: Option<Fit>) {
        self.fitting.reading.start(0, readback, (self.scene_version, fit));
    }

    /// Frames the extents measured for `fit`, or fits a plot's value range to its traces.
    fn measured(&mut self, words: &[u32], fit: Option<&Fit>) {
        let stride = wgsl::EXTENT_WORDS as usize;
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut margin = 0.0_f64;
        for (i, shown) in self.marks.iter().enumerate() {
            if !fits_table(fit, shown) || !self.counts(shown) {
                continue;
            }
            // A stroke reaches half its width from its path, its halo beyond that, and its markers
            // half their size, whether or not the fit measures its rows, or it has joined the frames.
            if shown.loaded() {
                margin = margin.max(self.visual_reach(&shown.mark));
            }
            if !shown.measured() {
                continue;
            }
            if let Some([w, s, e, n]) =
                self.tiled_bounds(shown).filter(|_| matches!(fit, Some(Fit::All | Fit::Tables(_))))
            {
                lo = [lo[0].min(w), lo[1].min(s), lo[2].min(0.0)];
                hi = [hi[0].max(e), hi[1].max(n), hi[2].max(0.0)];
                continue;
            }
            let Some(e) = words.get(stride * i..stride * (i + 1)) else { break };
            if e[3] == 0 {
                continue;
            }
            for k in 0..3 {
                lo[k] = lo[k].min(f64::from(crate::order::from_number32(!e[k])));
                hi[k] = hi[k].max(f64::from(crate::order::from_number32(e[3 + k])));
            }
            if e[6] != 0 {
                let glow = if shown.kind() == MarkKind::Vertices {
                    shown.mark.active_glow().map_or(0.0, |g| g.radius)
                } else {
                    0.0
                };
                margin = margin.max(f64::from(crate::order::from_number32(e[6]) + glow));
            }
        }
        self.frame_fit(lo, hi, margin, fit);
    }

    /// The box `fit` frames, if known without measuring, as `[min x, min y, max x, max y]`: for
    /// `Fit::All` once every mark is `ready` and only tiled tables are measured, their bounds.
    fn known(&self, fit: &Fit, ready: bool) -> Option<[f64; 4]> {
        let union = |a: [f64; 4], b: [f64; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
        let measured = || self.marks.iter().filter(|m| m.measured() && self.counts(m));
        let gpu = measured().any(|m| m.drawable() && self.tiled_bounds(m).is_none());
        if !ready || gpu || !matches!(fit, Fit::All) {
            return None;
        }
        measured().filter_map(|m| self.tiled_bounds(m)).reduce(union)
    }

    /// Known screen-space margin for fitting strokes and glowing points, including a stroke's
    /// halo and its along-path markers. Measured point sizes can increase this margin.
    fn visual_reach(&self, mark: &crate::Mark) -> f64 {
        use crate::Length::Px;
        let theme = mark.theme_or(&self.scene.theme);
        let glow = mark.active_glow().map_or(0.0, |g| g.radius);
        let (width, halo) = match mark {
            crate::Mark::Edges(_) => (theme.edge.width, theme.edge.halo),
            crate::Mark::Lines(_) => (theme.line.width, theme.line.halo),
            crate::Mark::Vertices(v) if glow > 0.0 => {
                let px = |size: &crate::Size| {
                    let [least, most] = size.px(1.0).unwrap_or_default();
                    match &*size.expr.0 {
                        crate::expr::Node::Number(n) if !size.units => (*n as f32).clamp(least, most),
                        _ => least,
                    }
                };
                let half = if let Some(s) = &v.size {
                    let [x, y] = s.each_ref().map(px);
                    0.5 * if v.bearing.is_some() { x.hypot(y) } else { x.max(y) }
                } else {
                    v.radius.as_ref().map_or(theme.vertex.radius, px)
                };
                return f64::from(half + glow);
            }
            crate::Mark::Vertices(_) | crate::Mark::Areas(_) => return 0.0,
        };
        let halo = if let Px(halo) = halo { halo.max(0.0) } else { 0.0 };
        let marker = |marker: &crate::StrokeMarker| match &marker.size {
            None => 2.0 * theme.vertex.radius,
            Some(size) => {
                let [least, _] = size.px(1.0).unwrap_or_default();
                match &*size.expr.0 {
                    crate::expr::Node::Number(px) if !size.units => least.max(*px as f32),
                    _ => least,
                }
            }
        };
        let markers = mark.stroke_markers().iter().map(marker).fold(0.0, f32::max);
        let width = if glow > 0.0 {
            mark.stroke().map(|stroke| stroke.widest(width)).filter(|w| w.is_finite()).unwrap_or(width)
        } else {
            width
        };
        f64::from((0.5 * width + halo.max(glow)).max(0.5 * markers))
    }

    /// Frames `lo..hi` as `fit` asks, keeping `margin` CSS pixels clear around it. With no fit, fits
    /// a plot's value range. For `Fit::Reveal`, centers the camera on the row if it is out of view.
    /// Otherwise frames the box.
    fn frame_fit(&mut self, lo: [f64; 3], hi: [f64; 3], margin: f64, fit: Option<&Fit>) {
        if lo[0] > hi[0] {
            return;
        }
        match fit {
            None => self.fit_values(lo[1], hi[1]),
            // Lines of `[x, y]` fit the values they draw across the plot as they fit those up it,
            // which go on fitting the values in view.
            Some(Fit::All) if self.scene.traces_x() => {
                let x = headroom(lo[0], hi[0], self.min_span(|plot| &plot.x));
                self.move_camera(Camera::Plot { x, y: None, follow: None });
                self.fitting.plot_fresh = true;
                self.fit_values(lo[1], hi[1]);
            }
            Some(Fit::Reveal(_)) => {
                let middle = [lo[0].midpoint(hi[0]), lo[1].midpoint(hi[1]), lo[2].midpoint(hi[2])];
                let view = self.projected();
                let area = self.edges();
                let inside = view
                    .screen(view.world(middle))
                    .is_some_and(|s| s[0] >= area[0] && s[0] <= area[2] && s[1] >= area[1] && s[1] <= area[3]);
                if !inside {
                    let camera = self.camera.centered(&self.projected(), middle);
                    self.fly_to(camera, None);
                }
            }
            Some(fit) => self.frame_box(lo, hi, margin, matches!(fit, Fit::All | Fit::Tables(_))),
        }
    }

    /// Whether fits frame what `shown` draws: not marks of vector tiles, whose rows follow the
    /// camera.
    fn counts(&self, shown: &Shown) -> bool {
        !self.derived.tiles.vector(&shown.mark.style().data)
    }

    /// The bounds of every row of `shown`'s paged table, regardless of which tiles are drawn.
    fn tiled_bounds(&self, shown: &Shown) -> Option<[f64; 4]> {
        let style = shown.mark.style();
        self.derived.tiled.bounds(&style.data, &style.table)
    }

    /// Frames the box `min..max` at once with `margin` CSS pixels clear around it, within the
    /// camera's zoom and pan limits. The first fit of any kind sets the box that narrows the
    /// limits. A fit to everything replaces that box, and a fit to part of it grows the box and
    /// never shrinks it.
    fn frame_box(&mut self, min: [f64; 3], max: [f64; 3], margin: f64, everything: bool) {
        let camera = self.camera.framing(&self.scene.space, min, max, self.size, self.edges(), margin);
        self.rig.hold();
        let framed = match camera {
            Camera::Map { zoom, .. } => Some(Bounds { min, max, zoom: [zoom; 2] }),
            Camera::Plot { .. } => None,
        };
        self.rig.bounds = match (self.rig.bounds, framed) {
            _ if everything => framed,
            (Some(bounds), Some(framed)) => Some(bounds.with(framed)),
            (bounds, framed) => bounds.or(framed),
        };
        self.placed = true;
        self.move_camera(camera);
    }

    /// Grows the value range a plot shows to hold `lo..hi` with 12% headroom on each side, and at
    /// least the y axis's `min_span`. Shrinks it once the values fill less than a third of it,
    /// unless it is that least range. A range asked for afresh is `lo..hi` with that headroom.
    fn fit_values(&mut self, lo: f64, hi: f64) {
        let least = self.min_span(|plot| &plot.y);
        let holds = !std::mem::take(&mut self.fitting.plot_fresh)
            && self.plot_y.is_some_and(|[a, b]| {
                lo >= a && hi <= b && ((hi - lo) * 3.0 >= b - a || b - a <= least * (1.0 + 1e-9))
            });
        if !holds {
            self.plot_y = Some(headroom(lo, hi, least));
            self.wake();
        }
    }

    /// The least range a fit shows on the plot's axis that `axis` picks, or 0.
    fn min_span(&self, axis: impl Fn(&crate::Plot) -> &crate::Axis) -> f64 {
        match &self.scene.space {
            Space::Plot(plot) => axis(plot).min_span.unwrap_or(0.0).max(0.0),
            _ => 0.0,
        }
    }

    /// Whether a mark traces a sampled field.
    fn traces(&self) -> bool {
        self.marks.iter().any(|shown| matches!(&shown.mark, crate::Mark::Lines(lines) if lines.trace.is_some()))
    }

    /// The axis range a plot's traces span, widened to a unit range around a single point, and to
    /// at least the x axis's `min_span`.
    fn traced_span(&self) -> Option<[f64; 2]> {
        let least = self.min_span(|plot| &plot.x);
        let spans = self.marks.iter().filter_map(|shown| {
            let crate::Mark::Lines(lines) = &shown.mark else { return None };
            let style = shown.mark.style();
            let table = self.snapshot(&style.data)?.table(&style.table)?;
            match table.field_named(&lines.traced())? {
                crate::data::Field::Sampled(samples, _) => samples.span(),
                _ => None,
            }
        });
        spans
            .reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
            .map(|[a, b]| at_least(if b > a { [a, b] } else { [a - 0.5, a + 0.5] }, least))
    }
}

/// The range a fit shows values `lo..hi` in: 12% headroom on each side, and at least `least`.
fn headroom(lo: f64, hi: f64, least: f64) -> [f64; 2] {
    let pad = match hi - lo {
        spread if spread > 0.0 => spread * 0.12,
        _ if least > 0.0 => 0.0,
        _ => lo.abs().max(1.0) * 0.1,
    };
    at_least([lo - pad, hi + pad], least)
}

/// `[lo, hi]` widened about its middle to span at least `least`.
fn at_least([lo, hi]: [f64; 2], least: f64) -> [f64; 2] {
    if hi - lo >= least {
        return [lo, hi];
    }
    let middle = lo.midpoint(hi);
    [middle - least / 2.0, middle + least / 2.0]
}

impl View {
    /// Whether a frame has given the view a size in both directions. A view without one measures
    /// and fits nothing.
    pub(super) fn sized(&self) -> bool {
        self.size[0] > 0.0 && self.size[1] > 0.0
    }

    /// Whether frames show only the background: the camera has not been placed yet, and a fit is
    /// about to place it. The first frame drawn then shows what the fit frames, not the camera a
    /// view starts with.
    pub(super) fn unplaced(&self) -> bool {
        !self.placed && self.fitting.framing()
    }
}

enum PlotFit {
    Uniform([f32; 2]),
    Rows,
    Gpu,
}

impl Shown {
    fn plot_fit(&self) -> PlotFit {
        if self.exits == 0 && self.trace_fit.is_some() {
            return PlotFit::Rows;
        }
        if let crate::Mark::Lines(lines) = &self.mark
            && lines.fill.is_none()
            && matches!(*self.mark.style().visible.0, crate::expr::Node::Bool(true))
            && let Some(trace) = &lines.trace
            // The values of a field drawn up the plot, not the coordinate.
            && trace.y.field().is_some()
            && let Some(scale) = trace.y.scale()
        {
            return PlotFit::Uniform(scale.map(|v| v as f32));
        }
        PlotFit::Gpu
    }

    /// Whether fits frame this mark's extents: every kind's but edges', which lie between their
    /// vertices unless they pass through bends.
    pub(crate) fn measured(&self) -> bool {
        self.kind().bounds().is_some() || self.path() == wgsl::PATH_BENDS
    }
}
