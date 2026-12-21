//! The uniforms a frame writes for its shaders: the frame's, the eye's, and each mark's.

use glam::{DMat4, DVec3};

use super::camera::{Projected, split};
use super::marks::Shown;
use super::words::Kept;
use crate::scene::mark::MarkKind;
use crate::shader as wgsl;
use crate::{Color, Converge, Grid, Length, Scene, Space, Theme};

fn matrix(m: DMat4) -> [[f32; 4]; 4] {
    m.to_cols_array_2d().map(|c| c.map(|v| v as f32))
}

fn vector(v: DVec3) -> [f32; 4] {
    [v.x as f32, v.y as f32, v.z as f32, 0.0]
}

/// The seconds the sun moves in one step. It crosses the sky by a sixtieth of a degree in a step,
/// which changes no place's daylight (see `lib/daylight.wesl`) by more than about one level of an
/// 8-bit color. So a view playing through time draws its lit marks again once a step, rather than
/// every frame.
const SUN_STEP: f64 = 4.0;

/// The frame uniform for `scene` seen through `projected`, at axis coordinate `at` and `elapsed`
/// seconds on the view's clock. `linear` says the target is sRGB and encodes color itself, so
/// shaders write linear color. Pointer, probe, and focus words start empty. It holds the theme's
/// view-wide values. Each mark's uniform holds the values its theme gives it (see [`look`]).
pub(crate) fn frame(scene: &Scene, projected: &Projected, linear: bool, elapsed: f64, at: f64) -> wgsl::Frame {
    let theme = &scene.theme;
    let (cx, cy) = (split(projected.center[0]), split(projected.center[1]));
    // The sun's position at the earth's daylight instant, advanced by the shown axis coordinate, in
    // steps of `SUN_STEP`.
    let (sun, atmosphere) = match &scene.space {
        Space::Earth(earth) => (
            earth.daylight.map(|t| {
                let seconds = t + if at.is_finite() { at } else { 0.0 };
                crate::scene::sun((seconds / SUN_STEP).round() * SUN_STEP)
            }),
            earth.atmosphere.then(|| theme.earth.atmosphere.to_array()),
        ),
        _ => (None, None),
    };
    let mut frame: wgsl::Frame = bytemuck::Zeroable::zeroed();
    frame.center_hi = [cx.0, cy.0];
    frame.center_lo = [cx.1, cy.1];
    // Match the shader's f32 center while evaluating this view-wide basis only once.
    let (latitude_sin, latitude_cos) = (cy.0 + cy.1).to_radians().sin_cos();
    frame.latitude_sin = latitude_sin;
    frame.latitude_cos = latitude_cos;
    frame.globe_radius = latitude_cos.recip();
    frame.pointer = [-1e9, -1e9];
    frame.probe = [-1e9, -1e9];
    // The hover's probe may find any row.
    frame.probe_area = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
    frame.probe_skip = [wgsl::NONE; 2];
    frame.space = projected.space;
    frame.globe = projected.globe as f32;
    frame.mercator_y = projected.mercator_y as f32;
    frame.elapsed = elapsed as f32;
    frame.flow_shown = 1.0;
    frame.zoom = projected.zoom as f32;
    frame.linear = u32::from(linear);
    frame.background = theme.background.to_array();
    frame.ground = theme.earth.ground.to_array();
    frame.grid_color = theme.grid.color.to_array();
    frame.grid_width = theme.grid.width;
    grid(&mut frame, scene, projected);
    frame.sun = sun.map_or([0.0; 4], |s| [s[0] as f32, s[1] as f32, s[2] as f32, theme.earth.night.clamp(0.0, 1.0)]);
    frame.atmosphere = atmosphere.unwrap_or([0.0; 4]);
    frame
}

/// Sets how `mark` looks as `theme`, a mark's or the scene's, says: its focus, dashes, comets,
/// parallel edges, label halo, and the theme's slots, lengths in CSS pixels at `projected`'s zoom.
fn look(mark: &mut wgsl::Mark, theme: &Theme, scene: &Scene, projected: &Projected) {
    // Hover is tracked either way. The controls only decide whether it glows.
    let glows = scene.controls.hover;
    mark.focus_glow = theme.focus.glow;
    mark.dim = theme.focus.dim;
    mark.grow = if glows { theme.focus.grow } else { 1.0 };
    mark.dash = px(theme.dash, scene, projected);
    // Comet spacing and length keep their own unit. A stroke converts them to pixels as it draws.
    // A mark gives its rows' comets their own width and length over these (see `Values::write`).
    mark.flow_spacing = theme.flow.spacing.value();
    let values = mark.values.as_flattened_mut();
    values[wgsl::VALUE_FLOW_LENGTH as usize] = theme.flow.length.value().to_bits();
    values[wgsl::VALUE_FLOW_WIDTH as usize] = px(theme.flow.width, scene, projected).max(0.0).to_bits();
    mark.flow_unit = match theme.flow.spacing {
        Length::Px(_) => wgsl::FLOW_PX,
        Length::Units(_) => wgsl::FLOW_UNITS,
    };
    // Without parallel edges no lanes are derived, so nothing reads the gap or how they converge.
    let parallel = theme.edge.parallel.unwrap_or_default();
    mark.gap = px(parallel.gap, scene, projected);
    mark.converge = match parallel.converge {
        Converge::Squeeze => wgsl::CONVERGE_SQUEEZE,
        Converge::Fan => wgsl::CONVERGE_FAN,
        Converge::Straight => wgsl::CONVERGE_STRAIGHT,
    };
    mark.text_halo = px(theme.text.halo, scene, projected).max(0.0);
    mark.hover = if glows { theme.focus.hover.to_array() } else { [0.0; 4] };
    // A negative red in the selected color means each row keeps its own color.
    mark.selected = theme.focus.selected.map_or([-1.0, 0.0, 0.0, 0.9], Color::to_array);
    mark.flow = theme.flow.color.to_array();
    mark.theme = theme_slots(theme, scene, projected);
}

/// `length` in CSS pixels at the camera's center, where a length in position units follows the zoom.
pub(super) fn px(length: Length, scene: &Scene, projected: &Projected) -> f32 {
    match length {
        Length::Px(px) => px,
        // On the earth a position unit is a degree, and `px_per_unit` counts radians.
        Length::Units(units) => {
            let degrees = if matches!(scene.space, Space::Earth(_)) { std::f64::consts::PI / 180.0 } else { 1.0 };
            (f64::from(units) * projected.px_per_unit[0] * degrees) as f32
        }
    }
}

/// Sets the grid `frame` draws on `scene`'s ground: its kind, the two steps its lines lie at (see
/// [`grid_steps`]), how far the finer has faded in, and the camera's center as a fraction of each
/// step. Its lines are to be the theme's `grid.spacing` apart at the camera's center.
fn grid(frame: &mut wgsl::Frame, scene: &Scene, projected: &Projected) {
    let (grid, earth) = match &scene.space {
        Space::Plane(plane) => (plane.grid, false),
        Space::Earth(earth) => (earth.grid, true),
        Space::Plot(_) => (Grid::Off, false),
    };
    let (kind, step) = match grid {
        Grid::Off => (wgsl::GRID_OFF, None),
        Grid::Lines { step } => (wgsl::GRID_LINES, step),
        Grid::Dots { step } => (wgsl::GRID_DOTS, step),
    };
    let finest = step.filter(|step| step.is_finite() && *step > 0.0).unwrap_or(if earth { 0.01 } else { 10.0 });
    // CSS pixels per position unit at the camera's center: per degree of longitude on the earth.
    // On the earth `px_per_unit` counts radians.
    let px = projected.px_per_unit[0] * if earth { std::f64::consts::PI / 180.0 } else { 1.0 };
    let spacing = f64::from(scene.theme.grid.spacing).max(1.0);
    let (fine, coarse, fade) = grid_steps(spacing / px, finest, earth);
    let phase = |step: f64| [0, 1].map(|k| (projected.center[k] / step).rem_euclid(1.0) as f32);
    frame.grid_kind = kind;
    frame.grid_step = [fine as f32, coarse as f32];
    frame.grid_fade = fade as f32;
    frame.grid_phase = [phase(fine)[0], phase(fine)[1], phase(coarse)[0], phase(coarse)[1]];
}

/// The two steps a grid's lines lie at where they are to be at least `least` position units apart,
/// the finer then the coarser, and how far the finer has faded in, from 0 to 1.
///
/// The camera's zoom alone picks the steps, so turning or tilting the view changes no line. The
/// finer is the least step at least `least`, and the coarser is the next. Each step is twice the
/// one before, so every coarser line is also a finer one, and the two draw one even grid whose
/// lines lie `least` to twice that apart. The finer fades in as zooming in spreads its lines from
/// `least` apart to twice that, where it becomes the coarser, so no step pops in or out.
fn grid_steps(least: f64, finest: f64, earth: bool) -> (f64, f64, f64) {
    let fine = grid_step(least, finest, earth);
    let doubled = 2.0 * fine;
    let coarse = if earth { doubled.min(90.0_f64.max(finest)) } else { doubled };
    (fine, coarse, (fine / least - 1.0).clamp(0.0, 1.0))
}

/// The least step of a grid at least `least` position units, and none finer than `finest`:
/// `finest` doubled, or on the earth 90° halved. A `finest` past 90° is the earth's one step.
fn grid_step(least: f64, finest: f64, earth: bool) -> f64 {
    // The least of `base` doubled or halved at least `least`.
    let doubled = |base: f64, least: f64| base * ((least / base).log2() - 1e-9).ceil().exp2();
    if earth { doubled(90.0, least.max(finest)).min(90.0).max(finest) } else { doubled(finest, least.max(finest)) }
}

/// The eye uniform: `projected` into a target of `size` CSS pixels at `pixel_ratio`.
pub(crate) fn eye(projected: &Projected, size: [f64; 2], pixel_ratio: f32) -> wgsl::Eye {
    let mut eye: wgsl::Eye = bytemuck::Zeroable::zeroed();
    eye.clip_from_world = matrix(projected.clip_from_world);
    eye.world_from_clip = matrix(projected.world_from_clip);
    eye.position = vector(projected.eye);
    eye.size = [size[0] as f32, size[1] as f32];
    eye.px_per_unit = projected.px_per_unit.map(|v| v as f32);
    eye.pixel_ratio = pixel_ratio;
    eye.parallax = projected.parallax as f32;
    eye
}

/// The values of `theme` in slot order: colors packed, sizes as `f32` bits, and lengths in CSS
/// pixels at `projected`'s zoom.
fn theme_slots(theme: &Theme, scene: &Scene, projected: &Projected) -> [[u32; 4]; 4] {
    let mut slots = [0_u32; wgsl::THEME_SLOTS as usize];
    let edge = theme.edge.color.unwrap_or(theme.vertex.color);
    slots[wgsl::THEME_VERTEX as usize] = theme.vertex.color.packed();
    slots[wgsl::THEME_VERTEX_RADIUS as usize] = theme.vertex.radius.to_bits();
    slots[wgsl::THEME_EDGE as usize] = edge.packed();
    slots[wgsl::THEME_EDGE_WIDTH as usize] = theme.edge.width.to_bits();
    slots[wgsl::THEME_LINE as usize] = theme.line.color.packed();
    slots[wgsl::THEME_LINE_WIDTH as usize] = theme.line.width.to_bits();
    slots[wgsl::THEME_AREA as usize] = theme.area.color.packed();
    slots[wgsl::THEME_TEXT as usize] = theme.text.color.packed();
    slots[wgsl::THEME_MISSING as usize] = theme.missing.packed();
    slots[wgsl::THEME_CLEAR as usize] = 0;
    slots[wgsl::THEME_CORNER as usize] = px(theme.vertex.corner, scene, projected).to_bits();
    slots[wgsl::THEME_EDGE_HALO as usize] = px(theme.edge.halo, scene, projected).max(0.0).to_bits();
    slots[wgsl::THEME_LINE_HALO as usize] = px(theme.line.halo, scene, projected).max(0.0).to_bits();
    slots[wgsl::THEME_LINE_FILL as usize] = theme.line.fill.clamp(0.0, 1.0).to_bits();
    std::array::from_fn(|i| std::array::from_fn(|j| slots[i * 4 + j]))
}

/// The copy of a stroke mark's uniform `mark` that the draw of one of its markers binds: the
/// marker's shape and inputs in place of the mark's, its descriptor first, and a palette that
/// starts at its pictures.
pub(super) fn stroke_marker(
    mut mark: wgsl::Mark,
    marking: &crate::scene::mark::StrokeMarking,
    scene: &Scene,
    projected: &Projected,
) -> wgsl::Mark {
    mark.markers = described(std::slice::from_ref(marking));
    drawn_as(&mut mark, &marking.markers, scene, projected);
    mark.palette += marking.palette;
    mark
}

/// Sets how `mark` draws markers as `markers` says: their kind, shape, and inputs.
fn drawn_as(mark: &mut wgsl::Mark, markers: &crate::scene::mark::Markers, scene: &Scene, projected: &Projected) {
    mark.marker = markers.marker;
    mark.shape = markers.shape;
    mark.corner = markers.corner;
    // A symbol's stroke takes the place of a pie's hole.
    mark.hole = markers.stroke.map_or(markers.hole, |width| px(width, scene, projected).max(0.0));
    // How many inputs in the low byte, and above it the extra word of the first.
    mark.inputs = markers.inputs | markers.input << 8;
}

/// The words describing `markings`, a stroke mark's markers, as its uniform holds them.
fn described(markings: &[crate::scene::mark::StrokeMarking]) -> [[u32; 4]; 8] {
    let mut words = [[0_u32; wgsl::STROKE_MARKER_WORDS as usize]; wgsl::STROKE_MARKERS as usize];
    for (words, marking) in words.iter_mut().zip(markings) {
        *words = marking.words;
    }
    let words = words.as_flattened();
    std::array::from_fn(|i| std::array::from_fn(|j| words[i * 4 + j]))
}

/// Sets `mark`'s easing fields: how each word blends, and while it eases, the page tables of its frozen and
/// settled words and its progress on `clock`.
fn ease(mark: &mut wgsl::Mark, shown: &Shown, clock: &super::clock::Clock) {
    mark.blends = shown.offsets.blends;
    mark.frozen = wgsl::NONE;
    mark.settled = wgsl::NONE;
    mark.motion = 1.0;
    if let Some(transition) = &shown.transition {
        mark.frozen = shown.offsets.table(Kept::Frozen);
        mark.settled = shown.offsets.table(Kept::Settled);
        mark.motion = transition.motion(clock);
    }
}

/// Sets what `mark`, a line on a plot, fills to: the records of the field `drawing` names, where
/// they are laid out as its trace's, or its value. Each row draws either at its trace's scale.
fn fill(mark: &mut wgsl::Mark, shown: &Shown, drawing: &crate::scene::mark::Drawing) {
    if let Some([records, head]) = shown.tables.ring(shown.offsets.columns, drawing.trace, drawing.fill) {
        (mark.fill, mark.fill_head) = (records, head);
    }
    if let Some(value) = drawing.fill_value {
        mark.fill_value = value as f32;
    }
}

/// Sets what `mark`, a line of `[x, y]`, draws across the plot: the records of the field `drawing`
/// names there, where each of its points has the timestamp of the trace's, or the trace's own where
/// a side draws the coordinate. Elsewhere the line draws no point, as it pairs no values.
fn across(mark: &mut wgsl::Mark, shown: &Shown, drawing: &crate::scene::mark::Drawing) {
    if drawing.trace_x == wgsl::NONE {
        return;
    }
    match shown.tables.aligned_ring(shown.offsets.columns, drawing.trace, drawing.trace_x) {
        Some([records, head]) => (mark.trace_x, mark.trace_x_head) = (records, head),
        None => mark.trace_points = 0,
    }
}

/// Sets how `mark`, a line on a plot, colors each sample, where `drawing` maps a sampled field's
/// values through a colormap and the field's records are laid out as its trace's, or maps the
/// samples' coordinates: those records, the colormap's layer, and its domain's ends and curve.
/// Otherwise each row takes its own color.
fn sampled(mark: &mut wgsl::Mark, shown: &Shown, drawing: &crate::scene::mark::Drawing) {
    let Some(sampled) = &drawing.sampled else { return };
    let Some([records, head]) = shown.tables.aligned_ring(shown.offsets.columns, drawing.trace, sampled.column) else {
        return;
    };
    (mark.color, mark.color_head) = (records, head);
    if sampled.coordinates {
        mark.flags |= wgsl::COLOR_COORDINATES;
    }
    mark.colormap = shown.code[sampled.op as usize][1];
    let at = sampled.domain as usize;
    [mark.color_low, mark.color_high] = [shown.constants[at + 1], shown.constants[at + 2]].map(f32::from_bits);
    mark.color_center = sampled.curve.center.unwrap_or(0.0) as f32;
    mark.color_exponent = sampled.curve.exponent as f32;
}

/// The uniform of mark `index`, with its label slots from `labels`, its easing progress from
/// `clock`, and its lengths in CSS pixels at `projected`'s zoom.
pub(crate) fn mark(
    index: usize,
    shown: &Shown,
    labels: &super::labels::Labels,
    clock: &super::clock::Clock,
    scene: &Scene,
    projected: &Projected,
) -> wgsl::Mark {
    let mut mark: wgsl::Mark = bytemuck::Zeroable::zeroed();
    mark.index = index as u32;
    mark.kind = shown.kind().code();
    look(&mut mark, shown.mark.theme_or(&scene.theme), scene, projected);
    mark.rows = shown.rows;
    mark.flow_step = shown.flow_step;
    mark.flow_time = shown.flow_time as f32;
    mark.exits = shown.exits;
    mark.held = shown.held();
    mark.row_runs = shown.offsets.runs;
    mark.drawn = shown.drawn_rows.at.map_or(wgsl::NONE, |[start, _]| start);
    mark.reveal = shown.reveal;
    mark.state = shown.offsets.table(Kept::State);
    mark.stride = shown.stride();
    mark.extras = shown.extras();
    ease(&mut mark, shown, clock);
    mark.focus = shown.offsets.table(Kept::Focus);
    mark.domains = shown.domains;
    mark.columns = shown.offsets.columns;
    mark.ranges = shown.offsets.ranges;
    mark.code = shown.offsets.code;
    mark.constants = shown.offsets.constants;
    mark.ends = shown.offsets.ends;
    [mark.from_state, mark.from_stride] = shown.end_layout(0);
    [mark.to_state, mark.to_stride] = shown.end_layout(1);
    mark.palette = shown.offsets.palette;
    mark.mask = shown.pending.dirty;
    mark.remap = shown.freeze.remap;
    mark.focused = shown.lit.at;
    mark.pieces = shown.lit.pieces;
    (mark.trace, mark.trace_x) = (wgsl::NONE, wgsl::NONE);
    (mark.fill, mark.fill_value) = (wgsl::NONE, f32::NAN);
    mark.color = wgsl::NONE;
    mark.per_row = 1;
    mark.list = shown.segments.list.map_or(wgsl::NONE, |list| list.header);
    mark.height_order = shown.height_order.list.map_or(wgsl::NONE, |list| list.header);
    mark.geometry = wgsl::NONE;
    mark.frozen_geometry = wgsl::NONE;
    mark.lane = wgsl::NONE;
    mark.label = wgsl::NONE;
    mark.number = wgsl::NONE;
    mark.values[0][wgsl::VALUE_SIZE_RANGE as usize] = crate::Size::range([0.0, f32::INFINITY]);
    if let Some(slots) = labels.slots(index) {
        mark.runs = slots.runs;
        mark.label_metadata = slots.metadata;
        mark.label_positions = slots.positions;
    }
    if let Some(compiled) = &shown.compiled {
        let program = &compiled.program;
        let drawing = &compiled.drawing;
        mark.primitive = shown.kind().primitive().code();
        mark.channels = program.channels.len() as u32;
        mark.reductions = program.domains.len() as u32;
        mark.units = program.units;
        mark.flags = drawing.flags;
        if let Some(glow) = shown.mark.active_glow() {
            mark.glow_radius = glow.radius;
            mark.glow_color = glow.color.map_or(0, Color::packed);
        }
        // The trace is the column the compile chose, or none while a field it reads has no frame.
        if let Some(layout) = shown.tables.trace_layout(shown.offsets.columns, drawing.trace) {
            [mark.trace, mark.trace_points, mark.trace_rows, mark.trace_capacity, mark.trace_head] = layout;
        }
        across(&mut mark, shown, drawing);
        fill(&mut mark, shown, drawing);
        sampled(&mut mark, shown, drawing);
        mark.markers = described(&drawing.stroke_markers);
        drawing.values.write(&mut mark);
        drawn_as(&mut mark, &drawing.markers, scene, projected);
        mark.geometry = drawing.geometry;
        mark.lane = drawing.lane;
        if shown.transition.is_some() {
            mark.frozen_geometry = shown.tables.frozen().unwrap_or(wgsl::NONE);
        }
        if let Some(labeling) = &drawing.label {
            mark.label = labeling.extra;
            mark.label_size = px(labeling.size, scene, projected);
            [mark.label_right, mark.label_down] = labeling.offset.map(|length| px(length, scene, projected));
            mark.number = labeling.number.as_ref().map_or(wgsl::NONE, |(number, _)| *number);
        }
        if shown.kind() == MarkKind::Lines {
            mark.per_row = shown.segments_per_row();
        }
        if shown.segments.list.is_some() {
            mark.per_row = wgsl::NONE;
        }
        if shown.geodesic {
            mark.flags |= wgsl::GEODESIC;
        }
        if shown.along_units {
            mark.flags |= wgsl::ALONG_UNITS;
        }
    }
    mark
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_stays_even_and_dense_and_no_step_pops_in_at_any_zoom() {
        // A plane's default finest step and two others, and the earth's default, one of its own
        // steps, one between them, and one past its coarsest.
        let grids =
            [(10.0, false), (0.25, false), (3.0, false), (0.01, true), (5.625, true), (0.3, true), (100.0, true)];
        for (finest, earth) in grids {
            let on = if earth { "the earth" } else { "a plane" };
            let mut last: Option<(f64, f64, f64)> = None;
            // Zoom in, from lines at least 10⁴ position units apart to 10⁻⁴.
            for i in 0..=8000 {
                let least = 10_f64.powf(4.0 - f64::from(i) / 1000.0);
                let (fine, coarse, fade) = grid_steps(least, finest, earth);
                let whole = (coarse / fine).round();
                assert!(
                    whole >= 1.0 && (coarse / fine - whole).abs() < 1e-9 * whole,
                    "on {on} from {finest}, lines {coarse} apart are not some of those {fine} apart",
                );
                // Between the finest step and the coarsest, lines are at most twice as far apart
                // as they need to be.
                if least >= finest && (!earth || least <= 90.0) {
                    assert!(fine / least <= 2.0 + 1e-9, "on {on} from {finest}, lines {fine} apart for {least}");
                }
                if let Some((was, _, faded)) = last
                    && was != fine
                {
                    assert!((coarse / was - 1.0).abs() < 1e-9, "on {on} from {finest}, {was} gave way to {coarse}");
                    assert!(faded > 0.99, "on {on} from {finest}, {was} became the coarser at {faded}");
                    assert!(fade < 0.01, "on {on} from {finest}, {fine} popped in at {fade}");
                }
                last = Some((fine, coarse, fade));
            }
        }
    }
}
