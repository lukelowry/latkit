//! Probes: the nearest row under a point.
//!
//! Raster passes run over what the frame drew, and its result is read back a frame or two later.
//! One probe is in flight at a time, and a newer point waits for it. The answer is decoded against
//! the frame that drew it (its marks' held rows and its camera), regardless of changes since.

use std::sync::Arc;

use super::Projected;
use super::event::{Hit, Sample};
use super::gestures::Gesture;
use super::marks::{Holding, Shown};
use super::trace::Plan;
use super::{Device, View};
use crate::derive::Working;
use crate::gpu::readback::Readback;
use crate::shader as wgsl;
use crate::{Camera, Name, Row, wire};

/// A hit, with its depth (for dragging) and, for an edge, the nearer endpoint: 0 for the first,
/// 1 for the second.
#[derive(Clone, Debug)]
pub(crate) struct Probed {
    pub(crate) hit: Hit,
    pub(crate) depth: f32,
    pub(crate) end: u32,
}

/// What a probe found under its point.
#[derive(Clone, Debug, Default)]
pub(crate) struct Answer {
    pub(crate) hit: Option<Probed>,
}

/// The marks' held rows and the camera of the frame that answered a probe.
#[derive(Clone)]
pub(crate) struct Drew {
    marks: Arc<[Held]>,
    projected: Projected,
}

/// One mark as its frame drew it: its dataset, table, and name, whether selection picks its rows,
/// the rows its state held, and, for a trace, its field and plan.
struct Held {
    data: Name,
    table: Name,
    name: Option<Name>,
    selects: bool,
    holding: Option<Holding>,
    traced: Option<(Name, Arc<Plan>)>,
}

impl Drew {
    /// The row at held row `held` of mark `i`.
    pub(super) fn row(&self, i: usize, held: u32) -> Option<Row> {
        let mark = self.marks.get(i)?;
        let holding = mark.holding.as_ref()?;
        let r = holding.source_row(held)?;
        let id = holding.table.ids.id(r as usize)?;
        Some(Row { data: mark.data.clone(), table: mark.table.clone(), id })
    }

    /// Decodes the same hit record for a pick, hover, or keyboard step.
    pub(super) fn hit(&self, i: usize, entry: &[u32; wgsl::HIT_WORDS as usize]) -> Option<Hit> {
        let [held, distance, part, x, y, depth, value, offset, t, across, ..] = *entry;
        let row = self.row(i, held)?;
        let point = [x, y].map(f32::from_bits);
        let depth = f32::from_bits(depth);
        Some(Hit {
            row,
            mark: self.marks.get(i)?.name.clone(),
            index: i,
            point,
            position: self.projected.position(self.projected.unproject(point.map(f64::from), f64::from(depth))),
            distance: (distance as f32 / 64.0 - wgsl::PROBE_INSIDE).max(0.0),
            sample: self.sample(i, part, offset, f32::from_bits(t), [value, across].map(f32::from_bits)),
        })
    }

    /// Whether a box's selection picks mark `i`'s rows.
    pub(super) fn selects(&self, i: usize) -> bool {
        self.marks.get(i).is_some_and(|m| m.selects)
    }

    /// Resolves a hit on mark `i`'s trace `t` of the way along a segment whose nearer end is point
    /// `point`, its value given by its entry `offset`, to the frame there and the axis coordinate
    /// at the hit. `value` and `across` are what the line draws at the hit, up the plot and across.
    fn sample(&self, i: usize, point: u32, offset: u32, t: f32, [value, across]: [f32; 2]) -> Option<Sample> {
        if !value.is_finite() {
            return None;
        }
        let mark = self.marks.get(i)?;
        let (field, plan) = mark.traced.as_ref()?;
        let (level, _, entries, _) = plan.identity(point)?;
        let index = entries.start.checked_add(u64::from(offset)).filter(|i| entries.contains(i))?;
        let table = &mark.holding.as_ref()?.table;
        let crate::data::Field::Sampled(samples, _) = table.field_named(field)? else { return None };
        // The segment runs from its first point to the next.
        let first = point.checked_sub(u32::from(t > 0.5))?;
        let at =
            |point| plan.coordinate(point, |level, entry, which| samples.coordinate(level, entry, u32::from(which)));
        let at = match (at(first), at(first + 1)) {
            (Some(a), Some(b)) => a + (b - a) * f64::from(t),
            (a, b) => a.or(b)?,
        };
        // A bucket stands for all its frames: its first, and how many.
        let frames = crate::data::bucket_frames(level);
        let across = across.is_finite().then_some(f64::from(across));
        Some(Sample { frame: index * frames, frames, at, value: f64::from(value), across })
    }
}

/// What a probe asks: the row under the hover's point, or the row a keys' step finds.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Probe {
    Hover([f32; 2]),
    Step(Step),
}

/// A keys' step: the row nearest `start` toward `way` within 45° (any way when zero), anywhere
/// in view and off the corners' backdrops, passing over held row `skip[1]` of mark `skip[0]`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Step {
    pub(crate) start: [f32; 2],
    pub(crate) way: [f32; 2],
    pub(crate) skip: [u32; 2],
}

#[derive(Default)]
pub(crate) struct Probing {
    /// The next point to probe.
    pub(crate) wanted: Option<[f32; 2]>,
    /// The keys' step to probe next, before any point.
    pub(crate) step: Option<Step>,
    /// The probe being read back: what it asked, and what its frame drew.
    reading: Working<(Probe, Drew), Readback>,
    /// The latest answer and the point it was asked for.
    pub(crate) latest: Option<([f32; 2], Answer)>,
}

impl Probing {
    /// Whether a point or a keys' step is waiting for a frame to probe it. Never while a probe is
    /// being read back.
    pub(crate) fn due(&self) -> bool {
        (self.wanted.is_some() || self.step.is_some()) && !self.reading.busy()
    }

    pub(crate) fn hovered(&self) -> Option<&Probed> {
        self.latest.as_ref().and_then(|(_, answer)| answer.hit.as_ref())
    }

    /// The latest answer, if it was for a point within 2 CSS pixels of `point` and no newer probe
    /// is pending.
    pub(crate) fn at(&self, point: [f32; 2]) -> Option<Answer> {
        let (asked, answer) = self.latest.as_ref()?;
        (self.wanted.is_none() && !self.reading.busy() && near(*asked, point, 2.0)).then(|| answer.clone())
    }
}

pub(crate) fn near(a: [f32; 2], b: [f32; 2], within: f32) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) <= within
}

impl View {
    /// What this frame probes, if it `answers` probes, a keys' step or a point is waiting, and no
    /// probe is in flight. The point under a resting pointer is probed again whenever the frame
    /// changes under it, so a moving frame runs one probe per readback and a still frame runs none.
    pub(super) fn probe_point(&mut self, answers: bool) -> Option<Probe> {
        if (self.changed || self.played || self.easing())
            && matches!(self.gestures.now, Gesture::Idle)
            && self.gestures.keys.at.is_none()
            && let Some(pointer) = self.pointer
        {
            self.probing.wanted.get_or_insert(pointer.point);
        }
        if self.probing.reading.busy() || !answers {
            return None;
        }
        let drawn = self.marks.iter().any(Shown::drawable);
        if let Some(step) = self.probing.step.take() {
            if drawn {
                return Some(Probe::Step(step));
            }
            self.stepped(None);
        }
        // Where nothing is drawn, nothing is under the point, so a press waiting on it goes ahead.
        let point = self.probing.wanted.take()?;
        if !drawn || !self.marks_show_at(point) {
            self.landed(point, Answer::default());
            return None;
        }
        Some(Probe::Hover(point))
    }

    /// Writes what this frame probes into `frame`: the hover's point and radius, or a keys' step,
    /// which reaches every row in view.
    pub(super) fn probe_uniform(&self, frame: &mut wgsl::Frame, probe: &Probe) {
        match probe {
            Probe::Hover(point) => {
                frame.probe = *point;
                frame.probe_radius = self.probe_radius();
            }
            Probe::Step(step) => {
                let [w, h] = self.size;
                frame.probe = step.start;
                // The step may start off screen, where the row it starts from now lies.
                frame.probe_radius = (2.0 * w.hypot(h)) as f32;
                frame.probe_way = step.way;
                frame.probe_skip = step.skip;
                frame.probe_area = self.drawn_area().unwrap_or([0.0, 0.0, w, h]).map(|v| v as f32);
                frame.probe_covers = 0;
                for (cover, backdrop) in frame.probe_cover.iter_mut().zip(self.guides.backdrops()) {
                    *cover = backdrop.map(|v| v as f32);
                    frame.probe_covers += 1;
                }
            }
        }
    }

    /// Depth is sampled at marker centers and stroke centerlines. Include their
    /// full reach, even for a query just outside an oversized marker.
    pub(super) fn depth_area(&self, probe: Option<&Probe>, query: Option<[f32; 4]>) -> Option<super::camera::Area> {
        let point = match probe {
            Some(Probe::Step(_)) => return Some([0.0, 0.0, self.size[0], self.size[1]]),
            Some(Probe::Hover([x, y])) => Some([*x, *y, self.probe_radius(), 0.0]),
            None => None,
        };
        let [x, y, r, _] = point.or(query)?;
        let widest = self
            .marks
            .iter()
            .filter(|m| m.probed())
            .map(|m| {
                let theme = m.mark.theme_or(&self.scene.theme);
                match &m.mark {
                    crate::Mark::Vertices(v) => v.size.as_ref().map_or_else(
                        || v.radius.as_ref().map_or(theme.vertex.radius, crate::Size::widest),
                        |[w, h]| w.widest().max(h.widest()) / 2.0,
                    ),
                    crate::Mark::Edges(e) => e.stroke.widest(theme.edge.width) / 2.0,
                    crate::Mark::Lines(l) => l.stroke.widest(theme.line.width) / 2.0,
                    crate::Mark::Areas(_) => 0.0,
                }
            })
            .fold(0.0_f32, f32::max);
        if !widest.is_finite() || self.easing() {
            return Some([0.0, 0.0, self.size[0], self.size[1]]);
        }
        let around = |x: f32, y: f32, radius: f32| {
            let reach = f64::from(radius + widest) + 2.0 / f64::from(self.pixel_ratio);
            let (x, y) = (f64::from(x), f64::from(y));
            [x - reach, y - reach, x + reach, y + reach]
        };
        let [l, t, r, b] = around(x, y, r);
        let Some([x, y, radius, _]) = query else { return Some([l, t, r, b]) };
        let [u, v, w, h] = around(x, y, radius);
        Some([l.min(u), t.min(v), r.max(w), b.max(h)])
    }

    /// The instances of mark `i` that a probe covers: for one `around` a point within a radius,
    /// those that can reach it (see [`reach`](View::reach)), and otherwise every instance. Returns
    /// the reach and the number of instances.
    pub(super) fn reached(&self, i: usize, around: Option<([f32; 2], f32)>) -> ([u32; 2], u32) {
        let shown = &self.marks[i];
        let reach = around.map_or([0, 0], |(point, radius)| self.reach(i, point, radius));
        let count = if reach[1] == 0 { shown.counted_instances(shown.live_instances()) } else { shown.rows * reach[1] };
        (reach, count)
    }

    /// The segments of each row of mark `i` that a probe within `radius` CSS pixels of `point`
    /// reaches, as `[first, count]`, or a count of 0 for every instance. Over a trace, that is the
    /// segments within the radius and half the line's width of the point along the axis, a few of
    /// the thousands each row of a monitor draws.
    pub(super) fn reach(&self, i: usize, point: [f32; 2], radius: f32) -> [u32; 2] {
        let shown = &self.marks[i];
        // A line of `[x, y]` may run anywhere across the plot.
        let (crate::Mark::Lines(lines), Some(plan), Some(holding), false) =
            (&shown.mark, shown.tables.plan(), &shown.holding, shown.mark.traces_x())
        else {
            return [0, 0];
        };
        let (Camera::Plot { x, .. }, Some(crate::data::Field::Sampled(samples, _))) =
            (self.drawn_camera(), holding.table.field_named(&lines.traced()))
        else {
            return [0, 0];
        };
        let segments = shown.segments_per_row();
        let widest = lines.stroke.widest(shown.mark.theme_or(&self.scene.theme).line.width);
        if shown.segments.list.is_some() || !widest.is_finite() || segments == 0 {
            return [0, 0];
        }
        // The point's reach along the axis, a CSS pixel more for rounding.
        let margin = f64::from(radius + widest / 2.0) + 1.0;
        let [left, _, right, _] = self.edges();
        let axis = |px: f64| x[0] + (px - left) / (right - left).max(1e-9) * (x[1] - x[0]);
        let [a, b] = [-margin, margin].map(|offset| axis(f64::from(point[0]) + offset));
        let reach =
            plan.reach(|level, entry, which| samples.coordinate(level, entry, u32::from(which)), [a.min(b), a.max(b)]);
        // Past the last point, the last segment, which lies out of reach.
        let first = reach.start.min(segments - 1);
        let count = reach.end.min(segments).saturating_sub(first).max(1);
        if count >= segments { [0, 0] } else { [first, count] }
    }

    /// The probe radius in CSS pixels: the scene's pick radius, plus 8 for touch.
    pub(super) fn probe_radius(&self) -> f32 {
        let touch = self.pointer.is_some_and(|pointer| pointer.device == Device::Touch);
        self.scene.controls.pick_radius + if touch { 8.0 } else { 0.0 }
    }

    /// Reads back `probe`, stamped with the gesture session it was asked in.
    pub(super) fn probing(&mut self, probe: Probe, readback: Readback) {
        let drew = self.drew();
        self.probing.reading.start(self.gestures.session, readback, (probe, drew));
    }

    /// A record of what this frame drew, for decoding answers about it.
    pub(super) fn drew(&self) -> Drew {
        let marks: Vec<Held> = self
            .marks
            .iter()
            .map(|shown| {
                let style = shown.mark.style();
                let traced = match &shown.mark {
                    crate::Mark::Lines(lines) => lines
                        .trace
                        .as_ref()
                        .and_then(|trace| Some((trace.planned()?.clone(), shown.tables.plan()?.clone()))),
                    _ => None,
                };
                Held {
                    data: style.data.clone(),
                    table: style.table.clone(),
                    name: style.name.clone(),
                    selects: style.interaction.select,
                    holding: shown.holding.clone(),
                    traced,
                }
            })
            .collect();
        Drew { marks: marks.into(), projected: self.projected() }
    }

    /// Hands a finished probe's answer to hover and gestures, unless a cancel or the pointer leaving
    /// started a new session since it was asked. A keys' step goes to the keys, which a cancel
    /// already stopped waiting for it.
    pub(super) fn settle_probe(&mut self) {
        let Some((session, (probe, drew), bytes)) = self.probing.reading.landed() else { return };
        let answer = bytes.map_or_else(|_| Answer::default(), |bytes| answer(&wire::words(&bytes), &drew));
        match probe {
            Probe::Step(_) => self.stepped(answer.hit.map(|probed| probed.hit)),
            Probe::Hover(point) if session == self.gestures.session => self.landed(point, answer),
            Probe::Hover(_) => {}
        }
    }
}

/// Decodes a probe's words against what its frame drew.
fn answer(words: &[u32], drew: &Drew) -> Answer {
    let Some(words) = words.first_chunk::<{ wgsl::PROBE_WORDS as usize }>() else { return Answer::default() };
    let hit = drew
        .hit(words[wgsl::PROBE_MARK as usize] as usize, words.first_chunk().expect("hit record"))
        .map(|hit| Probed { hit, depth: f32::from_bits(words[5]), end: words[2] });
    Answer { hit }
}

impl super::marks::Shown {
    /// Whether probes cover this mark's rows.
    pub(crate) fn probed(&self) -> bool {
        self.drawable() && self.mark.picks() && self.rows > 0
    }
}
