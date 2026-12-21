//! One frame, in order: tick the clock, settle readbacks, advance the camera, derive tables from
//! the data, lay out drawings, sync columns, stream uploads, show the coordinate, give marks word
//! pages for their rows, start transitions, pack the program buffer, write focus words and
//! uniforms, then record the row, text, draw, probe, and query raster passes into the caller's
//! encoder. No pass is recorded before the program buffer is packed, since packing may move a
//! mark's words with copies recorded in the encoder.
//!
//! The frame submits nothing itself except setup that must run before its recorded passes:
//! clearing newly allocated pages and copying buffers that grew.

use web_time::Instant;

use super::columns::Rows;
use super::drawing::Drawn;
use super::marks::Holding;
use super::resources::{MARK_STRIDE, Resources};
use super::staged::Rebuilt;
use super::sync::{Inputs, Source};
use super::trace::{Frames, Window};
use super::transition::{bound, holds_alike, in_place, moved};
use super::variants::{MarkVariants, Stage};
use super::words::Kept;
use super::{Camera, Event, Frame, View, uniforms};
use crate::data::Keyed;
use crate::derive::order::Order;
use crate::expr::compile::{Deps, Extent, Reads, Sharing};
use crate::expr::linear::{Terms, applied, union};
use crate::gpu::Inner;
use crate::scene::mark::MarkKind;
use crate::shader as wgsl;
use crate::{Error, Name, derive};

/// Whether a frame's pages fit in the arena. If some did not, the next frame makes space. `Short`
/// grows the arena or plans less. `Starved` means the arena is full and the plan is already
/// minimal, so the next frame releases the drawn tables of datasets waiting for space.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub(super) enum Room {
    #[default]
    Found,
    Short,
    Starved,
}

/// The most seconds comets travel in one frame, so after a pause they resume instead of jumping.
pub(super) const TRAVEL: f64 = 0.1;

/// The longest comets move on from their rows' travel before it is written again. Shaders multiply
/// each row's flow by the time since, which stays short enough to keep comets precise.
const REWRITE: f64 = 60.0;

/// Seconds the camera holds still before comets come back, and seconds comets take to fade out or
/// in (see `View::comets_travel`).
const REST: f64 = 0.15;
const FADE: f64 = 0.12;

impl View {
    /// Records `frame` of the scene into `encoder`. The caller submits it. Until the view is
    /// [ready](View::ready) for the frame's target, it records nothing and the target keeps its
    /// contents.
    ///
    /// Uploads stream within the GPU's per-frame budget. A mark shows a new data version once all
    /// of its changed pages are on the GPU, and draws the previous version until then.
    ///
    /// Submit the encoder before the view renders again. What a frame reads is written when its
    /// encoder is submitted, so two frames of one view in one submission both draw the later one.
    pub fn render(&mut self, encoder: &mut wgpu::CommandEncoder, frame: &Frame<'_>) {
        self.record(encoder, frame, true);
    }

    /// Records `frame` for a picture. Pictures take no input, so they compile only the pipelines
    /// they draw and update with, never those that probes and queries use.
    pub(crate) fn render_picture(&mut self, encoder: &mut wgpu::CommandEncoder, frame: &Frame<'_>) {
        self.record(encoder, frame, false);
    }

    /// Reports what happened to the device since this view last looked: the errors it raised
    /// outside any scope, then its loss, each once. Gives up a device whose page pool lost its
    /// pages for lack of memory. Returns whether the device is lost.
    pub(crate) fn tell_device(&mut self) -> bool {
        self.gpu.give_up_if_refused();
        self.tell_raised();
        if self.gpu.lost() && !self.told_lost {
            self.told_lost = true;
            self.events.tell(Event::Error(Error::DeviceLost));
        }
        self.gpu.lost()
    }

    /// Reports each error the device raised since this view last looked.
    fn tell_raised(&mut self) {
        let raised = self.gpu.0.raised.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.events.extend(raised.since(self.raised_seen).cloned().map(Event::Error));
        self.raised_seen = raised.next();
    }

    fn record(&mut self, encoder: &mut wgpu::CommandEncoder, frame: &Frame<'_>, input: bool) {
        if self.tell_device() {
            return;
        }
        // Set the frame's size first, so the sources load the tiles this frame shows. Clear the
        // arrival flag before that, so work they start that finishes immediately wakes the next
        // frame.
        self.pixel_ratio = frame.pixel_ratio.max(0.01);
        let ratio = f64::from(self.pixel_ratio);
        self.size = [f64::from(frame.size[0]) / ratio, f64::from(frame.size[1]) / ratio];
        let landed = self.take_landed();
        if !self.ready_for(frame.format, frame.pixel_ratio, input) {
            self.signal.leave(landed);
            return;
        }
        let started = Instant::now();
        let starved = std::mem::take(&mut self.room) == Room::Starved;
        let dt = self.clock.tick(frame.time);
        let gpu = self.gpu.clone();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        if let Some(timer) = &mut self.timer {
            timer.begin(encoder);
        }
        // Runs the callbacks of finished readbacks. A no-op in browsers, which run them themselves.
        let _ = device.poll(wgpu::PollType::Poll);
        // The guides take their room before fits frame what they leave.
        let mut inner = gpu.0.lock();
        inner.atlas.tick();
        self.fonts = crate::host::fonts();
        self.fit_legends();
        self.lay_out_guides(&mut inner);
        drop(inner);
        self.settle();
        self.advance(dt);
        let mut inner = gpu.0.lock();
        // Release before `begin_frame`, which frees the pages before this frame reads any of them.
        if starved {
            self.start_over(&mut inner);
        }
        inner.begin_frame(self.id, device, queue);
        self.update_rows(&mut inner, input);
        let fresh = self.lay_out(encoder, &mut inner);
        // A legend over a field's whole history shows the domain the layout just wrote.
        self.lay_out_guides(&mut inner);
        let (elapsed, step) = self.effect_clock();
        self.write_focus(queue, inner.arena.words(), fresh);
        if let Some(rows) = self.focus.take_lit() {
            self.resources.as_mut().expect("created").write_lit(device, queue, &rows);
        }
        let measure = self.measuring();
        // A picture takes no input. Other frames probe and answer queries once their pipelines
        // have compiled.
        let answers = input && self.can_use(Stage::Input);
        let probe = self.probe_point(answers);
        let query = self.lay_out_lists(answers, self.sorted());
        let projected = self.projected();
        let mut uniform = uniforms::frame(&self.scene, &projected, frame.format.is_srgb(), elapsed, self.at);
        self.comets_travel(&mut uniform, step, input);
        if self.signal.transparent() {
            uniform.background[3] = 0.0;
        }
        uniform.pointer = self.pointer.map_or([-1e9, -1e9], |p| p.point);
        uniform.selecting = u32::from(self.focus.lighting);
        uniform.fitting = u32::from(measure.as_ref().is_some_and(|m| m.rows));
        if let Some(probe) = &probe {
            self.probe_uniform(&mut uniform, probe);
        }
        if let Some((words, _)) = query {
            uniform.query = words;
        }
        let eye = uniforms::eye(&projected, self.size, self.pixel_ratio);
        let (sprites, under) = self.overlay(&mut inner);
        self.lay_out_blocks();
        let (asks, below) = ([measure.is_some(), input], &sprites[..under as usize]);
        let (work, mut marks) = self.choose_still(&mut inner, frame, asks, &uniform, &eye, below);
        if let Some(readback) = self.prepare_rows(encoder, &mut inner, work) {
            self.measuring_started(readback, measure.and_then(|m| m.fit));
        }
        inner.shared_rows.remember(&self.scene, &mut self.marks);
        self.count_found(encoder, &inner);
        let mut drawn = super::passes::Drawn::default();
        let labels = self.label_work(&eye, &uniform);
        let demand = self.stroke_demand(probe.is_some(), labels.is_some_and(|work| work.claim));
        let depth = self.depth_area(probe.as_ref(), query.and_then(|(words, depth)| depth.then_some(words)));
        let prepared = self.prepare_frame(encoder, &mut inner, frame, depth, &demand);
        prepared.locate_uniforms(&mut marks);
        self.write_uniforms(&uniform, &eye, &sprites, &marks);
        self.place_labels(encoder, &mut inner, &eye, labels, &prepared.reads);
        self.draw_slates(encoder, &mut inner, &mut drawn, &uniform);
        self.draw(encoder, &mut inner, &mut drawn, frame, [under, sprites.len() as u32], &prepared);
        (self.stats.draws, self.stats.instances) = (drawn.draws, drawn.instances);
        if let Some(probe) = probe {
            let readback = self.probe(encoder, &mut inner, &probe, &prepared.reads);
            self.probing(probe, readback);
        }
        self.run_query(encoder, &mut inner, &prepared.reads);
        if self.rests_unsighted() {
            self.update_tiles(&mut inner);
        }
        if let Some(timer) = &mut self.timer {
            timer.end(encoder, device);
        }
        #[cfg(target_arch = "wasm32")]
        self.recorded(&mut inner, frame, input);
        self.settle_row_words();
        let atlas = std::mem::take(&mut inner.atlas.errors);
        drop(inner);
        self.tell_errors(atlas);
        self.end(started, input);
    }

    fn update_rows(&mut self, inner: &mut Inner, input: bool) {
        self.settle_labels(inner);
        self.derive(inner);
        self.tell_failures();
        self.answer_arranging();
        // Pictures, picks and hover inspect the original trace records.
        let simplify = input && self.pointer.is_none() && !self.queries.due() && !self.probing.due();
        self.stream(inner, simplify);
        self.show_coordinates();
    }

    fn settle_row_words(&mut self) {
        for shown in &mut self.marks {
            shown.before = shown.held();
            shown.words.settle();
            shown.freeze = super::transition::Freeze::default();
            if let Some(slate) = &mut shown.slate {
                (slate.version, slate.shaped) = (shown.version, shown.place_version);
            }
        }
    }

    /// Reports this frame's errors. Those of the view's derivations, and of the jobs and fetches it
    /// started, are its own. The atlas serves every view, so its errors, `atlas`, reach every view,
    /// each once.
    fn tell_errors(&mut self, atlas: Vec<Error>) {
        self.events.extend(self.derived.take_errors().into_iter().map(Event::Error));
        let failed = std::mem::take(&mut *self.job_errors.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        self.events.extend(failed.into_iter().map(Event::Error));
        for error in atlas {
            self.gpu.raise(error);
        }
        self.tell_raised();
    }

    /// Takes what landed since the last frame. A scene set since swaps in once the pipelines its
    /// frames draw with have landed. Returns whether work landed.
    fn take_landed(&mut self) -> bool {
        let landed = self.signal.take();
        self.swap_when_ready(true);
        landed
    }

    /// Moves each mark's comets on by `step` seconds, and gives shaders in `uniform` how far comets
    /// show. A mark's comets stand at their rows' travel plus their flow times its `flow_time`, the
    /// seconds since that travel was written, so frames move them with no pass over their rows. The
    /// travel pass writes that time into the rows, as the mark's `flow_step`, at the flows they
    /// still hold: before anything rewrites the rows comets ride, and every [`REWRITE`] seconds.
    ///
    /// In a frame the user steers (`input`), comets rest while the camera moves by anything but an
    /// orbit: they fade out over [`FADE`] seconds as they slow to a stop, and once the camera has
    /// held still for [`REST`] seconds, they fade back in and travel on. A mark whose comets show
    /// nothing, transparent or too small to see, rests on its own and keeps its place while other
    /// marks' comets travel (see [`View::rest_unseen_comets`]). Hidden, comets cost a frame
    /// nothing. Pictures and videos, and reduced motion, keep them.
    fn comets_travel(&mut self, uniform: &mut wgsl::Frame, step: f64, input: bool) {
        let fades = input && self.moves();
        let resting = fades && self.rig.moved_at.is_some_and(|at| self.clock.now() - at < REST);
        let most = if fades { step / FADE } else { 1.0 };
        let unseen = self.rest_unseen_comets();
        let toward = if resting || unseen { 0.0 } else { 1.0 };
        self.comets_shown += (toward - self.comets_shown).clamp(-most, most);
        uniform.flow_shown = self.comets_shown as f32;
        for mark in &mut self.marks {
            mark.flow_step = 0.0;
            if mark.drawable() && mark.mark.flows() {
                if !mark.comets_rest {
                    mark.flow_time += step * self.comets_shown;
                }
                if mark.flow_time > 0.0 && (mark.flow_time >= REWRITE || mark.rewrites_comets()) {
                    mark.flow_step = std::mem::take(&mut mark.flow_time) as f32;
                }
            }
        }
    }

    /// The effect time for this frame, and the seconds comets travel to reach it. Channels reading
    /// the clock evaluate again only when it moves, so a frame redrawn at the same instant (as a
    /// shot draws while it waits) evaluates none of them. Under reduced motion the effect time
    /// stays at its first value. A shot's fixed time overrides both.
    fn effect_clock(&mut self) -> (f64, f64) {
        let held = !self.moves() && !self.effect_time.is_nan();
        let elapsed = self.signal.elapsed().unwrap_or_else(|| if held { self.effect_time } else { self.clock.now() });
        // Comets travel the clock's step since the last frame: none on the first frame or when time
        // runs backward, and at most `TRAVEL`.
        let travel = if self.effect_time.is_nan() { 0.0 } else { (elapsed - self.effect_time).clamp(0.0, TRAVEL) };
        if self.effect_time != elapsed {
            self.effect_time = elapsed;
            for shown in &mut self.marks {
                shown.dirty_rows(shown.channels_reading(Deps::TIME), None);
            }
        }
        (elapsed, travel)
    }

    /// Writes the coordinate each mark's dataset shows into the constant its program reads it from
    /// (see [`coordinate`](crate::coordinate)). Where it moved, the channels reading it evaluate
    /// again.
    fn show_coordinates(&mut self) {
        for shown in &mut self.marks {
            let Some(at) = shown.compiled.as_ref().and_then(|c| c.program.coordinate) else { continue };
            let coordinate = (self.derived.tiles.shown(&shown.mark.style().data, self.at) as f32).to_bits();
            if std::mem::replace(&mut shown.constants[at as usize], coordinate) != coordinate {
                shown.packed = false;
                shown.dirty_rows(shown.channels_reading(Deps::COORDINATE), None);
            }
        }
    }

    /// Writes each domain over every value into the marks that map through it: from the least to
    /// the greatest that every mark mapping the same input through the same colormap spans, so a
    /// quantity spread across tables shares one scale. Where its ends moved, what reads them
    /// evaluates again.
    fn share_domains(&mut self) {
        let mut shared: Vec<(std::sync::Arc<Sharing>, [f64; 2])> = Vec::new();
        for shown in &self.marks {
            let Some(compiled) = &shown.compiled else { continue };
            for (extent, span) in compiled.program.extents.iter().zip(&shown.spans) {
                let (Some(sharing), Some(span)) = (&extent.shared, span.ends) else { continue };
                match shared.iter_mut().find(|(s, _)| s == sharing) {
                    Some((_, all)) => *all = union(*all, span),
                    None => shared.push((sharing.clone(), span)),
                }
            }
        }
        for shown in &mut self.marks {
            let Some(compiled) = &shown.compiled else { continue };
            let mut moved = 0;
            for extent in &compiled.program.extents {
                let Some(sharing) = &extent.shared else { continue };
                let all = shared.iter().find(|(s, _)| s == sharing).map_or([0., 1.], |(_, ends)| *ends);
                let (at, ends) = (extent.constant as usize, extent.ends(all).map(f32::to_bits));
                if shown.constants[at + 1..at + 3] != ends {
                    shown.constants[at + 1..at + 3].copy_from_slice(&ends);
                    moved |= Reads::column(extent.column as usize);
                }
            }
            if moved != 0 {
                shown.packed = false;
                shown.columns_changed(moved, None);
            }
        }
    }

    /// Ends a frame begun at `started`. Reports what it still waits on, records its stats, and
    /// requests the next frame if work remains (as work arriving between frames does). A frame
    /// without `input` (a picture's) requests no frame for probes and queries, which only input
    /// frames run.
    fn end(&mut self, started: Instant, input: bool) {
        let area = self.area();
        if area != self.told_area {
            self.told_area = area;
            self.events.tell(Event::Area(area));
        }
        let domains = self.domains();
        if domains != self.told_domains {
            self.events.tell(Event::Domains(domains.clone()));
            self.told_domains = domains;
        }
        let waiting = self.under_way();
        if waiting != self.waiting {
            self.waiting = waiting;
            self.events.tell(Event::Waiting(waiting));
        }
        if waiting.is_empty() {
            for resolver in self.completing.drain(..) {
                resolver.resolve(Ok(()));
            }
        }
        (self.changed, self.played) = (false, false);
        self.stats.frames += 1;
        self.stats.cpu_ms = started.elapsed().as_secs_f32() * 1000.0;
        if self.due(input) {
            self.signal.ask();
        }
    }

    /// Lays out the frame: each mark's word pages, starting transitions, edge end attachments,
    /// fitted domains and the buffers sized for them, the program buffer, and labels. Returns
    /// whether any focus word pages are new.
    fn lay_out(&mut self, encoder: &mut wgpu::CommandEncoder, inner: &mut Inner) -> bool {
        let gpu = self.gpu.clone();
        let device = &gpu.0.device;
        // Comets in position units place themselves along a path in those units. On a plane seen
        // straight down, the screen only scales and turns positions, so every distance along is
        // measured in units too, once, and the draw scales it: a zoom or pan measures nothing.
        // Everything else measures along a path in CSS pixels on screen.
        let flat = matches!(self.scene.space, crate::Space::Plane(_)) && !self.deep();
        for i in 0..self.marks.len() {
            let geodesic = self.geodesic(&self.marks[i]);
            let theme = self.marks[i].mark.theme_or(&self.scene.theme);
            let (fans, units) = (theme.edge.fans(), matches!(theme.flow.spacing, crate::Length::Units(_)));
            let shown = &mut self.marks[i];
            (shown.geodesic, shown.fans) = (geodesic, fans);
            shown.along_units = (units && shown.mark.flows()) || (flat && shown.measures_paths());
        }
        self.resources.get_or_insert_with(|| Resources::new(device, gpu.0.queue.retired()));
        let fresh = self.fit_words(inner);
        self.fit_easing(inner);
        inner.arena.clear(device, &gpu.0.queue);
        self.transitions(inner);
        self.attach_ends();
        // An endpoint may have changed even if the edge table did not.
        let mut detached = false;
        for shown in &mut self.marks {
            if shown.pending.unresolved.listed() != Some(&[]) {
                detached |= shown.words.detach();
            }
        }
        if detached {
            self.fit_words(inner);
        }
        if inner.shared_rows.reuse(&self.scene, &mut self.marks, &mut inner.arena) {
            self.attach_ends();
        }
        let domains = self.place_domains();
        let marks = self.marks.len();
        let uniforms = self.uniform_blocks() * (marks + 1) + self.stroke_markers();
        let resources = self.resources.as_mut().expect("created");
        resources.fit(device, marks as u64, uniforms as u64, domains);
        self.pack(encoder, inner);
        self.lay_out_labels(inner);
        fresh
    }

    /// Gives every mark state pages, and focus pages once selection, hover, or a row fit needs
    /// them. Focus pages then stay allocated to keep later interactions allocation-free. Rows
    /// in new state pages evaluate from scratch. Returns whether any focus word pages are new.
    fn fit_words(&mut self, inner: &mut Inner) -> bool {
        let gpu = self.gpu.clone();
        let device = (&gpu.0.device, &gpu.0.queue);
        let (mut fresh, mut short, mut changed) = (false, false, false);
        let focus = self.focus.needs_pages();
        for shown in &mut self.marks {
            if shown.pending.dirty != 0 || shown.begin.is_some() || shown.transition.is_some() || shown.mark.flows() {
                shown.words.detach();
            }
            let rows = shown.page_rows();
            for (kept, width) in shown.kept_widths(focus) {
                let Some(fitted) = shown.words.fit(kept, &rows, width, device, &mut inner.arena) else {
                    short = true;
                    continue;
                };
                if !fitted.changed {
                    continue;
                }
                shown.packed = false;
                changed = true;
                fresh |= kept == Kept::Focus;
                // Rows in new state pages evaluate every channel, writing every word first.
                if kept == Kept::State {
                    shown.slots_bound(&fitted.new);
                    shown.pending.fresh.extend(&fitted.new);
                }
            }
        }
        if short {
            self.found_no_room(inner);
        }
        if changed {
            self.hold_to_share(inner);
        }
        fresh
    }

    /// Records that some pages did not fit in the arena. Marks missing pages draw nothing until the
    /// next frame makes space. If the arena can grow, or the plan can shrink (it shrinks here),
    /// that is `Short`. Otherwise it is `Starved`, which releases the drawn tables of datasets
    /// waiting for space, unless an earlier release freed nothing (`limited`).
    fn found_no_room(&mut self, inner: &Inner) {
        let room = if !inner.arena.full() || self.planning.overflowed() {
            Room::Short
        } else if self.limited {
            Room::Found
        } else {
            Room::Starved
        };
        self.room = self.room.max(room);
    }

    /// Releases the drawn tables of each dataset waiting for space, when the arena is full and the
    /// plan is already minimal. Their marks draw nothing until the staged tables upload into the
    /// freed space. If nothing was released, the view's data does not fit the budget. It reports a
    /// `Limit` error once and waits for a new data version to publish.
    fn start_over(&mut self, inner: &mut Inner) {
        let mut freed = false;
        for shown in &mut self.marks {
            if !self.staged.contains_key(&shown.mark.style().data) || shown.holding.take().is_none() {
                continue;
            }
            shown.release(inner);
            (shown.rows, shown.exits, shown.before) = (0, 0, 0);
            (shown.begin, shown.transition) = (None, None);
            shown.packed = false;
            freed = true;
        }
        for (key, drawn) in self.drawings.iter_mut() {
            if self.staged.contains_key(&key.0) {
                drawn.current = None;
            }
        }
        if !freed {
            self.limited = true;
            let reason = "the view does not fit the GPU's budget, even drawing as little as possible";
            self.events.tell(Event::Error(Error::Limit(reason.into())));
        }
    }

    /// Keeps the view's GPU memory within its budget share. Counts each page its tables pin once,
    /// plus the marks' word pages, minus idle pages. Idle pages stay only while there is space and
    /// go first when the plan shrinks. Only a plan that left out rows a paged table needs can
    /// shrink, so a view without one counts nothing, however often its data publishes.
    fn hold_to_share(&mut self, inner: &Inner) {
        let capped = self.choices.values().any(|c| c.capped);
        if !capped {
            return;
        }
        let mut pins: Vec<crate::gpu::arena::PageKey> = self.marks.iter().flat_map(|m| m.tables.pins()).collect();
        pins.sort_unstable_by_key(|key| (key.page, key.low, key.words as u8));
        pins.dedup();
        let pages: u64 = pins.into_iter().map(|key| inner.arena.bytes_of(key)).sum();
        let words: u64 = self.marks.iter().map(|m| m.words.bytes()).sum();
        let idle: f64 = self
            .drawings
            .iter()
            .filter_map(|(key, drawn)| Some(self.planning.page_bytes(key, drawn.current.as_ref()?.idle.len() as u32)))
            .sum();
        let needed = ((pages + words) as f64 - idle).max(0.0);
        self.planning.held(needed as u64, capped);
    }

    /// Takes the results that arrived since the last frame: GPU timing, fits, probes, queries, and
    /// the intents and key steps waiting on picks.
    fn settle(&mut self) {
        let device = &self.gpu.0.device;
        if let Some(ms) = self.timer.as_mut().and_then(|timer| timer.landed(device)) {
            self.stats.gpu_ms = ms;
        }
        self.settle_fit();
        self.settle_probe();
        self.settle_query();
        self.settle_gestures();
    }

    /// Reports the failures when they changed. Runs after the frame takes the latest data versions,
    /// so a dataset filled between frames reports nothing about the version before. Failures change
    /// only with the scene, the data, or a tile fetch.
    fn tell_failures(&mut self) {
        let due = std::mem::take(&mut self.scene_failures_due)
            | self.derived.tiles.take_failures_due()
            | self.marks.iter().any(|m| m.failures != m.told);
        if !due {
            return;
        }
        for shown in &mut self.marks {
            shown.told.clone_from(&shown.failures);
        }
        let failures: Vec<Error> = self.failures().collect();
        if failures != self.told_failures {
            self.events.tell(Event::Failures(failures.clone()));
            self.told_failures = failures;
        }
    }

    /// Derives tables from the data and scene alone, handing the host the work that scales with
    /// the data. First come the orders of paged tables and the ranges of them the camera needs. These
    /// come from the tables' pyramids or, for tables of vector tiles, from the vector tiles drawn.
    /// Every other derivation follows.
    fn derive(&mut self, inner: &mut Inner) {
        let host = inner.host.clone();
        let projected = self.projected();
        let earth = matches!(self.scene.space, crate::Space::Earth(_));
        let placing = earth || matches!(self.scene.space, crate::Space::Plane(_));
        let sight = derive::sight::Sight { projected: &projected, size: self.size, earth };
        let (waker, counters) = (self.waker.clone(), self.gpu.0.counters.clone());
        let errors = self.job_errors.clone();
        let mut jobs = derive::Jobs::new(host.as_deref(), &waker, &counters, &errors);
        self.trace_entries = self.planning.trace_entries();
        let ask = derive::tiled::Ask {
            data: &self.snapshots,
            plans: self.planning.plans(),
            tiles: &self.derived.tiles,
            sight: placing.then_some(&sight),
            earth,
        };
        let mut tiled = std::mem::take(&mut self.derived.tiled);
        self.choices = tiled.update(&ask, &mut jobs);
        self.derived.tiled = tiled;
        self.derived.tiles.choose(self.planning.plans(), &mut self.choices);
        let paged = self.paged();
        let mut derived = std::mem::take(&mut self.derived);
        let input = derive::Input { paged: Some(&paged), ..self.derive_input() };
        if derived.update(&input, &mut jobs) {
            self.changed = true;
        }
        self.derived = derived;
    }

    /// Updates every tile set to what the camera and plot window need, from the GPU's tile cache
    /// and the pieces that arrived since. Tiles fetch and decode as they arrive. A camera a fit is
    /// about to place needs no earth tiles.
    pub(super) fn update_tiles(&mut self, inner: &mut Inner) {
        let host = inner.host.clone();
        let projected = self.projected();
        let earth = matches!(self.scene.space, crate::Space::Earth(_));
        let sight = derive::sight::Sight { projected: &projected, size: self.size, earth };
        self.sighted = Some((self.camera, self.unplaced()));
        let reading = self.reading();
        let asked = crate::tiles::Asked { sight: (earth && !self.unplaced()).then_some(&sight), reading: &reading };
        let (waker, counters) = (self.waker.clone(), self.gpu.0.counters.clone());
        let errors = self.job_errors.clone();
        let jobs = derive::Jobs::new(host.as_deref(), &waker, &counters, &errors);
        let mut tiles = std::mem::take(&mut self.derived.tiles);
        tiles.update(&self.derive_input(), &asked, &mut inner.tiles, &jobs);
        self.derived.tiles = tiles;
    }

    /// Whether the camera rests where the tiles did not update for. A frame updates them before it
    /// moves the camera, so a fit that places it, a flight that lands, and the last of the pending
    /// motion leave them a frame behind with no frame to follow. The frame then updates them again
    /// as it ends: the pieces the camera needs are fetched at once, and the view waits for them.
    /// While the camera still moves, the next frame's update follows it.
    fn rests_unsighted(&self) -> bool {
        let moving = self.rig.easing() || (self.rig.orbit != 0.0 && self.moves());
        !moving && !self.derived.tiles.is_empty() && self.sighted != Some((self.camera, self.unplaced()))
    }

    /// The input derivations read this frame.
    fn derive_input(&self) -> derive::Input<'_> {
        derive::Input { scene: &self.scene, scene_version: self.scene_version, data: &self.snapshots, paged: None }
    }

    /// Lays out the lists buffer: the marks' segment lists, and in `sorted` frames their draw
    /// orders. If the frame `answers` queries, takes this frame's query, returning its words and
    /// whether it reads depth. A replaced buffer starts empty, so every list is made again.
    fn lay_out_lists(&mut self, answers: bool, sorted: bool) -> Option<([f32; 4], bool)> {
        self.lay_out_lists_buffer(sorted);
        let device = &self.gpu.0.device;
        self.resources.as_mut().expect("created").fit_lists(device, u64::from(self.list_words));
        if answers { self.next_query() } else { None }
    }

    /// Writes the frame's uniform, its eye, what changed of the marks' uniforms, and the overlay's
    /// sprites.
    fn write_uniforms(&mut self, frame: &wgsl::Frame, eye: &wgsl::Eye, sprites: &[wgsl::Sprite], marks: &[u8]) {
        let gpu = self.gpu.clone();
        let (device, queue) = (&gpu.0.device, &gpu.0.queue);
        let resources = self.resources.as_mut().expect("created");
        queue.write_buffer(&resources.frame, 0, bytemuck::bytes_of(frame));
        queue.write_buffer(resources.eye(), 0, bytemuck::bytes_of(eye));
        resources.write_marks(queue, marks);
        resources.fit_sprites(device, sprites.len());
        if !sprites.is_empty() {
            resources.sprites().write(queue, 0, bytemuck::cast_slice(sprites));
        }
    }

    /// Lays out each paged table's drawing, syncs every mark's columns, uploads the pages they need
    /// within the frame's remaining upload budget, swaps in each dataset whose pages have all
    /// arrived, including those that just did, and shares the domains the marks then map through.
    fn stream(&mut self, inner: &mut Inner, simplify: bool) {
        let gpu = self.gpu.clone();
        self.lay_out_drawings(&mut inner.frame.upload);
        self.sync(inner, simplify);
        let uploaded = inner.arena.pump(&gpu.0.queue, inner.frame.upload);
        inner.frame.upload = inner.frame.upload.saturating_sub(uploaded);
        if self.publish(inner) {
            self.limited = false;
            self.hold_to_share(inner);
        }
        self.share_domains();
    }

    /// Each draw binds its own copy of the mark uniforms, in draw code order.
    /// The comets draw of a mark whose segments have records numbers its instances by its comet
    /// slots, so its copy's `list` is theirs, or `NONE` while it has none. After those come the
    /// copies for the markers along each mark's strokes, in mark order (see
    /// [`marker_uniforms`](View::marker_uniforms)). Last come those of the slates (see
    /// [`slate_uniforms`](View::slate_uniforms)).
    pub(super) fn mark_uniforms(&self) -> Vec<u8> {
        let count = self.marks.len();
        let blocks = self.uniform_blocks();
        let firsts = self.marker_uniforms();
        let mut marks = vec![0_u8; (blocks * count + self.stroke_markers()) * MARK_STRIDE as usize];
        let mut write = |at: usize, uniform: &wgsl::Mark| {
            let at = at * MARK_STRIDE as usize;
            marks[at..at + size_of::<wgsl::Mark>()].copy_from_slice(bytemuck::bytes_of(uniform));
        };
        let projected = self.projected();
        for (i, shown) in self.marks.iter().enumerate() {
            let mut uniform = uniforms::mark(i, shown, &self.labels, &self.clock, &self.scene, &projected);
            if !self.focus.has_words() {
                uniform.focus = wgsl::NONE;
            }
            write(i, &uniform);
            let markings = shown.compiled.as_ref().map_or(&[][..], |compiled| &compiled.drawing.stroke_markers);
            for (k, marking) in markings.iter().enumerate() {
                write(firsts[i] + k, &uniforms::stroke_marker(uniform, marking, &self.scene, &projected));
            }
            if blocks > wgsl::DRAW_OPAQUE as usize {
                uniform.draw = wgsl::DRAW_OPAQUE;
                write(wgsl::DRAW_OPAQUE as usize * count + i, &uniform);
                if shown.mark.draws_coverage() {
                    uniform.draw = wgsl::DRAW_COVERAGE;
                    write(wgsl::DRAW_COVERAGE as usize * count + i, &uniform);
                }
            }
            if shown.mark.flows() {
                uniform.draw = wgsl::DRAW_COMETS;
                if MarkVariants::shown(shown, &self.scene).screen().is_some() {
                    uniform.list = shown.comets.list.map_or(wgsl::NONE, |list| list.header);
                }
                write(wgsl::DRAW_COMETS as usize * count + i, &uniform);
            }
        }
        self.slate_uniforms(&mut marks);
        marks
    }

    /// How many markers the marks' strokes carry in all, each with a uniform of its own.
    pub(super) fn stroke_markers(&self) -> usize {
        self.marks.iter().map(|shown| shown.mark.stroke_markers().len()).sum()
    }

    /// Reserve through the last draw this frame can use. Flat, still scenes only need rows.
    pub(super) fn uniform_blocks(&self) -> usize {
        let last = if self.layered() {
            wgsl::DRAW_COVERAGE
        } else if self.marks.iter().any(|shown| shown.mark.flows()) {
            wgsl::DRAW_COMETS
        } else {
            wgsl::DRAW_ROWS
        };
        last as usize + 1
    }

    /// For each mark, the index of the uniform its first stroke marker's draw binds. A mark's
    /// markers take one each, after every mark's own uniforms.
    pub(super) fn marker_uniforms(&self) -> Vec<usize> {
        let mut next = self.uniform_blocks() * self.marks.len();
        let first = |shown: &super::marks::Shown| {
            let at = next;
            next += shown.mark.stroke_markers().len();
            at
        };
        self.marks.iter().map(first).collect()
    }

    /// What traces show: the plot's x range and as far beyond each end as their strokes reach (see
    /// [`View::trace_pad`]), its width in device pixel columns, and the most entries the plan lets a
    /// trace hold. A line sets how its own trace steps. Past each end, a trace's first and last
    /// segments, which join nothing beyond them, then paint nothing on the plot, so a range that
    /// slides shows every segment as it drew when it came into view (see `view/slate.rs`).
    ///
    /// Lines of `[x, y]` draw the frames there are, up to the coordinate shown on a plot that draws
    /// nothing ahead. No pixel column holds their frames: each line's own runs set how it draws
    /// them (see [`quiet_runs`]), as they do for a line along the axis over its budget.
    fn trace_window(&self) -> Window {
        let most = self.trace_entries;
        if self.scene.traces_x() {
            let ahead = matches!(&self.scene.space, crate::Space::Plot(plot) if plot.ahead) || !self.at.is_finite();
            let frames = Frames::Until(if ahead { f64::INFINITY } else { self.at });
            return Window { frames, columns: u32::MAX, most, steps: 0, quiet: None };
        }
        let area = self.edges();
        let room = (area[2] - area[0]).max(1.0);
        let reach = self.trace_pad();
        let frames = match self.camera {
            Camera::Plot { x, .. } => {
                let pad = reach * (x[1] - x[0]) / room;
                Frames::Across(if pad.is_finite() { [x[0] - pad, x[1] + pad] } else { x })
            }
            Camera::Map { .. } => Frames::All,
        };
        let columns = ((room + 2.0 * reach) * f64::from(self.pixel_ratio)).max(1.0) as u32;
        Window { frames, columns, most, steps: 0, quiet: None }
    }

    /// A device pixel's size in plot units across and up, or nothing off a plot.
    fn plot_pixel(&self) -> [f64; 2] {
        let Camera::Plot { x, y: Some(y), .. } = self.drawn_camera() else { return [0.0; 2] };
        let [left, top, right, bottom] = self.edges();
        let ratio = f64::from(self.pixel_ratio);
        [(x[1] - x[0]).abs() / ((right - left) * ratio), (y[1] - y[0]).abs() / ((bottom - top) * ratio)]
    }

    /// What marks read of sampled fields, for time tiles to fetch: the plot window, its pixel
    /// columns, and the most entries a trace holds, the coordinate shown, and each field a mark's
    /// program reads, how its marks use it, and how far behind the coordinate they sample it. A
    /// line not compiled yet, as before its dataset arrives, reads the fields it traces. The marks
    /// of a scene set since count too, so tiles given with it load what it draws.
    fn reading(&self) -> crate::tiles::Reading {
        let Window { frames, columns, most, .. } = self.trace_window();
        // Tiles load the frames over a plot's range, and otherwise every frame.
        let until = if let Frames::Until(at) = frames { Some(at) } else { None };
        let across = match frames {
            Frames::Across(across) => Some(across),
            Frames::All | Frames::Until(..) => None,
        };
        let (mut fields, mut lags, mut requests) = (Vec::new(), Vec::new(), Vec::new());
        let incoming = self.incoming.iter().flat_map(|incoming| self.incoming_marks(incoming));
        for shown in self.marks.iter().chain(incoming) {
            let style = shown.mark.style();
            let Some(compiled) = &shown.compiled else {
                if let crate::Mark::Lines(lines) = &shown.mark {
                    let traced = lines.trace.iter().flat_map(crate::Trace::sides).filter_map(|side| side.field());
                    for field in traced {
                        let reads = crate::tiles::FieldReads::TRACE;
                        fields.push((style.data.clone(), style.table.clone(), field.clone(), reads));
                    }
                }
                continue;
            };
            for column in compiled.program.columns.iter().filter(|c| !c.derived) {
                let (data, table) = column.from.clone().unwrap_or_else(|| (style.data.clone(), style.table.clone()));
                let reads = crate::tiles::FieldReads { trace: column.trace, sample: !column.trace };
                if column.sampled && !column.trace {
                    lags.push((data.clone(), table.clone(), column.name.clone(), column.lag));
                }
                if reads.trace && !shown.quiet.requests.is_empty() {
                    requests.push((data.clone(), table.clone(), column.name.clone(), shown.quiet.requests.clone()));
                }
                fields.push((data, table, column.name.clone(), reads));
            }
        }
        let mut reading = crate::tiles::Reading { across, until, columns, most, at: self.at, fields, lags, requests };
        reading.group_fields();
        reading
    }

    /// Syncs every mark's columns to its data and, for a paged table, to its latest drawing. Column
    /// tables whose inputs changed are rebuilt once and staged with their dataset. The dataset
    /// reserves every page they read all at once, or waits for space.
    fn sync(&mut self, inner: &mut Inner, simplify: bool) {
        let at = self.at;
        let window = self.trace_window();
        let pixel = self.plot_pixel();
        // Each paged table's order, by dataset.
        let mut orders: Keyed<Name, Vec<(Name, Order)>> = Keyed::default();
        for ((data, table), drawn) in &self.drawings {
            if let Some(drawing) = drawn.latest() {
                orders.entry(data.clone()).or_default().push((table.clone(), drawing.order.clone()));
            }
        }
        for (i, shown) in self.marks.iter_mut().enumerate() {
            let Some(compiled) = &shown.compiled else { continue };
            let style = shown.mark.style();
            let Some(mut source) = Source::of(style, &self.snapshots, &self.derived) else { continue };
            source.paged = self.derived.paged(&style.data, &style.table);
            let drawing = self.drawings.get(&(style.data.clone(), style.table.clone())).and_then(Drawn::latest);
            let rows = drawing.map_or(Rows::Own, |drawing| Rows::Held(drawing));
            let steps = compiled.drawing.flags & (wgsl::STEP_BEFORE | wgsl::STEP_AFTER);
            let quiet = if matches!(shown.mark, crate::Mark::Lines(_)) {
                shown.quiet.tiled = self.derived.tiles.owns(&style.data)
                    || compiled
                        .program
                        .columns
                        .iter()
                        .any(|c| c.trace && c.from.as_ref().is_some_and(|(data, _)| self.derived.tiles.owns(data)));
                let prior = shown.quiet.requests.clone();
                let reduce = simplify
                    && steps == 0
                    && !shown.mark.dashes()
                    && !shown.mark.flows()
                    && shown.mark.stroke_markers().is_empty()
                    && compiled.drawing.fill == wgsl::NONE
                    && compiled.drawing.sampled.is_none_or(|color| color.coordinates);
                let quiet = quiet_runs(&mut shown.quiet, &shown.mark, source.table, &window, pixel, reduce);
                if !std::sync::Arc::ptr_eq(&prior, &shown.quiet.requests) {
                    self.trace_tiles_changed = true;
                    self.signal.ask();
                }
                quiet
            } else {
                None
            };
            let window = Window { steps, quiet, ..window.clone() };
            let orders = orders.get(&style.data).map_or(&[][..], Vec::as_slice);
            let inputs = Inputs {
                all: &self.snapshots,
                at,
                tiles: &self.derived.tiles,
                window,
                orders,
                fit_rows: shown.trace_fit.is_some(),
                bounds: [compiled.drawing.trace, compiled.drawing.fill],
            };
            let staged = self.staged.get(&style.data).and_then(|s| s.of(i));
            if let Some(rebuilt) = shown.tables.rebuild(&compiled.program, &source, rows, &inputs, staged, inner) {
                self.staged.entry(style.data.clone()).or_default().put(i, rebuilt, inner);
            }
        }
        let gpu = self.gpu.clone();
        let mut short = false;
        for (_, staged) in self.staged.iter_mut() {
            short |= !staged.reserve(inner, &gpu.0.device, &gpu.0.queue);
        }
        if short {
            self.found_no_room(inner);
        }
    }

    /// Swaps in each dataset once all of it is ready and every mark has word pages for its new
    /// rows. A dataset's rebuilt tables and its paged tables' drawings swap in together, so edges
    /// never end at another drawing's vertices and a data version appears all at once. Returns
    /// whether any tables were swapped in.
    fn publish(&mut self, inner: &mut Inner) -> bool {
        let gpu = self.gpu.clone();
        let mut datasets: Vec<Name> =
            self.marks.iter().filter(|m| m.compiled.is_some()).map(|m| m.mark.style().data.clone()).collect();
        crate::order::by_name(&mut datasets, Name::as_str);
        datasets.dedup();
        let now = self.clock.now();
        let mut published = false;
        for name in datasets {
            let marks: Vec<usize> = (0..self.marks.len())
                .filter(|&i| self.marks[i].compiled.is_some() && self.marks[i].mark.style().data == name)
                .collect();
            let (ready, short) = self.staged.get_mut(&name).map_or((true, false), |staged| {
                let reserved = !staged.unreserved();
                let ready = staged.ready(inner, &gpu.0.device, &gpu.0.queue);
                (ready, reserved && staged.unreserved())
            });
            // A page that a rewrite reserved whole just now found no space.
            if short {
                self.found_no_room(inner);
            }
            // Edges whose endpoints are still being placed would end at vertices not resident yet.
            if !ready || self.drawings.iter().any(|(key, drawn)| key.0 == name && drawn.placing()) {
                continue;
            }
            if !marks.iter().all(|&i| self.room_for(i, inner)) {
                self.found_no_room(inner);
                continue;
            }
            let mut staged = self.staged.remove(&name).unwrap_or_default();
            for (key, drawn) in self.drawings.iter_mut() {
                if key.0 == name
                    && let Some(next) = drawn.next.take()
                {
                    if next.fades {
                        drawn.since = now;
                    }
                    drawn.current = Some(next);
                }
            }
            for i in marks {
                let rebuilt = staged.take(i);
                published |= rebuilt.is_some();
                self.took(i, rebuilt, inner);
            }
            staged.release(inner);
        }
        published
    }

    /// Whether mark `i` has word pages for the rows it will hold once its dataset publishes,
    /// allocating any it lacks. Its existing pages stay unchanged until then.
    fn room_for(&mut self, i: usize, inner: &mut Inner) -> bool {
        let shown = &self.marks[i];
        let style = shown.mark.style();
        let key = (style.data.clone(), style.table.clone());
        let drawing = self.drawings.get(&key).and_then(Drawn::latest);
        let live = match drawing {
            Some(drawing) => drawing.live(),
            None => self.snapshot(&key.0).and_then(|d| d.table(&key.1)).map_or(0, |t| t.len() as u32),
        };
        // New pages are sized as they will be once the rows arrive.
        let mut rows = shown.page_rows();
        let had = rows.len();
        rows.extend(super::marks::page_rows(live, live + shown.exits, drawing.is_some()).into_iter().skip(had));
        if rows.len() == had {
            return true;
        }
        let widths = shown.kept_widths(self.focus.needs_pages());
        let gpu = self.gpu.clone();
        let shown = &mut self.marks[i];
        // New publications mark their changed slots in took(). A view leaving
        // shared storage needs a complete copy, including its unchanged slots.
        let detached = shown.words.detach();
        if detached {
            shown.all_dirty();
            shown.packed = false;
        }
        widths.into_iter().all(|(kept, width)| {
            let fitted = shown.words.fit(kept, &rows, width, (&gpu.0.device, &gpu.0.queue), &mut inner.arena);
            if detached
                && kept == Kept::State
                && let Some(fit) = &fitted
            {
                shown.pending.fresh.extend(&fit.new);
            }
            shown.packed &= fitted.as_ref().is_some_and(|f| !f.changed);
            fitted.is_some()
        })
    }

    /// Updates mark `i` after its dataset publishes: its rebuilt tables, its table's drawing, and
    /// the rows they hold. Changed columns dirty the channels reading them. Rows that came, went,
    /// or moved evaluate every channel. Moved rows or changed static values begin a transition.
    fn took(&mut self, i: usize, rebuilt: Option<Rebuilt>, inner: &mut Inner) {
        // During a drag, rows move without easing.
        let easing = !self.ease().is_zero() && !self.dragging();
        let shown = &mut self.marks[i];
        let Some(compiled) = &shown.compiled else { return };
        let program = compiled.program.clone();
        let key = (shown.mark.style().data.clone(), shown.mark.style().table.clone());
        let Some(source) = Source::of(shown.mark.style(), &self.snapshots, &self.derived) else { return };
        let (data, table) = (source.data, source.table);
        let drawing = self.drawings.get(&key).and_then(|d| d.current.clone());
        let rows = drawing.as_deref().map_or(Rows::Own, Rows::Held);
        let queue = &self.gpu.0.queue;
        let published = rebuilt.map(|rebuilt| {
            shown.tables.publish(rebuilt, &program, &compiled.drawing, &source, rows, &self.snapshots, inner, queue)
        });
        let holding = Holding { origin: data.origin(), table: table.clone(), drawing: drawing.clone() };
        if published.is_none() && shown.holding.as_ref().is_some_and(|h| holds_alike(h, &holding)) {
            return;
        }
        let before = shown.holding.take();
        let alike = before.as_ref().is_some_and(|old| holds_alike(old, &holding));
        if shown.kind() == MarkKind::Lines {
            let affects_fit = published.as_ref().is_some_and(|changed| {
                if shown.trace_fit.is_none() {
                    return true;
                }
                let samples = [compiled.drawing.trace, compiled.drawing.trace_x, compiled.drawing.fill]
                    .into_iter()
                    .filter(|&i| i != wgsl::NONE)
                    .fold(0, |bits, i| bits | Reads::column(i as usize));
                changed.columns & samples != 0
                    || program.channels.iter().any(|c| &*c.name == "trace" && c.reads.columns & changed.data != 0)
            });
            self.fitting.plot_due |= !alike || affects_fit;
        }
        // A new vector tile supplies complete triangles and paint together. Its rows replace
        // the previous cover, not an edit that should animate from the old row state.
        let easing = easing && !(shown.kind() == MarkKind::Areas && self.derived.tiles.vector(&key.0));
        let moved = before.as_ref().and_then(|old| moved(old, &holding));
        // A path morphs from its previous shape only while every row keeps its place. Rows that
        // moved, as they do between orders, fade instead.
        let kept = moved.as_ref().is_none_or(|(sources, exits)| exits.is_empty() && in_place(sources));
        // Slots now holding pages of other rows: their rows evaluate every channel.
        let bound = match &drawing {
            Some(new) => bound(before.as_ref().and_then(|h| h.drawing.as_deref()).filter(|_| moved.is_none()), new),
            None => Vec::new(),
        };
        match &before {
            // Rows that came, went, or moved evaluate every channel, constants included: over the
            // rewritten row blocks if every row kept its place, otherwise over every row.
            Some(old) if old.drawing.is_none() && drawing.is_none() => {
                if moved.is_some() || shown.rows != table.len() as u32 {
                    let rewritten = old.table.len() <= table.len() && moved.as_ref().is_none_or(|(s, _)| in_place(s));
                    match rewritten.then(|| super::transition::rewritten(&old.table, table)).flatten() {
                        Some(pages) => shown.rows_rewritten(&pages),
                        None => shown.all_dirty(),
                    }
                }
            }
            Some(_) if moved.is_none() => shown.slots_bound(&bound),
            _ => shown.all_dirty(),
        }
        shown.rows = drawing.as_ref().map_or(table.len() as u32, |d| d.items);
        shown.holding = Some(holding);
        // Without an ease, a flowing mark whose rows moved still begins a zero-length transition,
        // so its comets follow the rows.
        let carries = shown.mark.flows() && moved.is_some();
        // A derived column that held no value gives rows their first: places as a layout lands,
        // triangles as a job shapes them. Those rows drew nothing, so nothing eases.
        let eased = published.as_ref().is_some_and(|p| shown.static_columns(p.data & p.valued));
        if (easing || carries) && shown.before > 0 && (moved.is_some() || eased) {
            shown.begin(moved, published.as_ref().and_then(|p| p.blocks.as_deref()));
        } else if moved.is_some() {
            shown.exits = 0;
        } else if shown.transition.is_some() && !bound.is_empty() {
            // Rows in slots rebound mid-transition enter. The rest keep easing from their current
            // state.
            shown.restart(&bound);
        }
        if !kept || (shown.begin.is_none() && shown.transition.is_none()) {
            shown.tables.thaw(inner);
        }
        // If where rows draw changed, bump the versions so labels and segment lists
        // follow. A changed column alone evaluates the channels reading it, which bump them.
        if !alike {
            shown.version += 1;
            shown.place_version += 1;
        }
        shown.packed = false;
        if let Some(published) = &published {
            shown.columns_changed(published.data, published.blocks.as_deref());
            // A text the scene names takes its code here if no row brought it yet. A row that
            // holds it draws as that text whenever its page uploads.
            for text in &program.texts {
                let column = &program.columns[text.column as usize];
                let code = source.table_of(column, &self.snapshots).map_or(wgsl::NONE, |(d, t)| {
                    let coding = inner.dictionaries.field(d, &t.name, &column.name);
                    coding.with(|dictionary| dictionary.code(&text.text))
                });
                shown.constants[text.constant as usize] = code;
            }
            for (domain, span) in program.extents.iter().zip(&mut shown.spans) {
                if let Some(shared) = &domain.shared {
                    span.update(domain, &shared.0, table, &self.snapshots);
                } else if let Terms::Same(terms) = domain.terms {
                    let drawn = if domain.coordinates {
                        shown.tables.coordinates(domain.column)
                    } else {
                        shown.tables.values(domain.column).filter(|[lo, hi]| lo <= hi).map(|e| e.map(f64::from))
                    };
                    let extent = drawn.map_or([0., 1.], |e| applied(e, terms));
                    let at = domain.constant as usize;
                    shown.constants[at + 1..at + 3].copy_from_slice(&domain.ends(extent).map(f32::to_bits));
                }
            }
        }
        // Rows may have moved under the focus words.
        if !alike {
            self.focus.dirty = true;
        }
    }

    /// Assigns each mark the index of its first fitted domain, dirtying marks whose index moved.
    /// Returns the total number of domains.
    fn place_domains(&mut self) -> u64 {
        let mut domains = 0;
        for shown in &mut self.marks {
            if shown.domains != domains {
                shown.domains = domains;
                shown.all_dirty();
            }
            domains += shown.reductions().next_multiple_of(2);
        }
        u64::from(domains)
    }
}

/// The runs the traces of `mark` draw from `table` in `window`, chosen by how far their rows
/// spread (see `view/quiet.rs`), with `pixel` a device pixel in plot units across and up. A line
/// of `[x, y]` always draws such runs. A line along the axis does once its budget holds fewer
/// entries than the level that fits its pixel columns. Until then, and for any other mark, `None`:
/// each trace covers its frames at one level. Rows at their own scales spread by their values
/// alone. A pixel is rounded down to a power of two, so zooming within one keeps the runs.
fn quiet_runs(
    quiet: &mut super::quiet::Quiet,
    mark: &crate::Mark,
    table: &crate::data::Table,
    window: &Window,
    pixel: [f64; 2],
    simplify: bool,
) -> Option<super::quiet::Plan> {
    use crate::scene::lines::Traced;
    let crate::Mark::Lines(lines) = mark else { return None };
    let trace = lines.trace.as_ref()?;
    let sides = [trace.x.as_ref(), Some(&trace.y)];
    let sampled = |name: &str| match table.field_named(name)? {
        crate::data::Field::Sampled(samples, _) => Some(samples),
        _ => None,
    };
    // A side that draws the coordinate reads it from the other side's samples.
    let planned = sampled(trace.planned()?)?;
    let side = |traced: Option<&Traced>| traced.and_then(Traced::field).map_or(Some(planned), |name| sampled(name));
    let fields = [side(sides[0])?, side(sides[1])?];
    let frames = match window.frames {
        Frames::Until(at) => fields[1].start()..fields[1].through(at),
        Frames::Across(across) => fields[1].across(across),
        Frames::All => fields[1].start()..fields[1].end(),
    };
    let count = frames.end.saturating_sub(frames.start);
    let floor = crate::data::detail(count, window.columns, window.most);
    // A line along the axis that fits its budget draws one level, each pixel column exactly.
    let fits = floor == crate::data::detail(count, window.columns, u64::MAX);
    if trace.x.is_none() && (fits || matches!(window.frames, Frames::Until(_))) {
        quiet.rest();
        return None;
    }
    quiet.coordinate = sides.iter().position(|traced| traced.is_none_or(|t| t.field().is_none()));
    let scale = |traced: Option<&Traced>| traced.map_or(Some([1.0, 0.0]), Traced::scale);
    let within = scale(sides[0]).zip(scale(sides[1])).map(|(x, y)| {
        std::array::from_fn(|i| {
            let within = pixel[i] / [x[0], y[0]][i].abs();
            match within {
                w if w.is_nan() || w <= 0.0 => 0.0,
                w if w.is_infinite() => f32::INFINITY,
                w => w.log2().floor().exp2() as f32,
            }
        })
    });
    let runs = quiet.runs(fields, frames, within, floor, window.most);
    let selected = match (&runs[..], within) {
        ([run], Some(tolerance))
            if simplify && !quiet.tiled && quiet.coordinate.is_none() && run.level == 0 && run.len() >= 128 =>
        {
            quiet.selected(fields, run, tolerance)
        }
        _ => None,
    };
    Some(super::quiet::Plan { runs, floor, ranges: quiet.coordinate.is_some(), selected })
}

impl super::marks::DomainSpan {
    /// Recomputes a mark's extent when its rows, joins, or input values change.
    fn update(
        &mut self,
        domain: &Extent,
        input: &crate::Expr,
        table: &crate::data::Table,
        all: &[crate::data::Snapshot],
    ) {
        let rows = crate::expr::cpu::Rows::new(table, all);
        let mut versions = vec![table.structure];
        let mut read = |f: &crate::expr::FieldRef| {
            if let Some((from, reference)) = rows.source(f) {
                versions.extend(reference.map(|r| r.version));
                versions.push(from.structure);
                versions.extend(from.field_named(&f.name).map(crate::data::Field::version));
            }
        };
        read(&domain.field);
        if let Terms::Rows(terms) = &domain.terms {
            terms.iter().for_each(|term| term.for_each_field(&mut read));
        }
        if self.versions == versions {
            return;
        }
        self.versions = versions;
        self.ends = if rows.sampled(&domain.field) {
            rows.history(&domain.field, domain.coordinates, &domain.terms)
        } else {
            rows.row_extent(input)
        };
    }
}
