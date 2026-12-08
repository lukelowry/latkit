// The area a line on a plot fills (see `Lines::fill`): between each segment of its trace and the
// same segment of another sampled field, or a value, in the row's color at the theme's fill
// opacity, or where the trace colors each sample, in its samples' colors blended across the
// segment. One instanced quad a segment of the trace's plan, whose corners read both fields at the
// segment's points. Where the plan draws each pixel column's least and greatest values, the area
// runs from the least the other field holds there to the greatest the trace holds. It draws into
// the mark's slate, under its lines (see `view/slate.rs`), one sample a pixel, so its upper and
// lower edges fade over a pixel.

import package::lib::types::{NONE, THEME_LINE_FILL, VISIBLE};
import package::lib::bind::{mark, eye, theme_word};
import package::lib::trace::{trace_cursor, trace_fill, trace_greatest, trace_entry, segment_values, sample_color, projected_sample};
import package::lib::read::missing_bits;
import package::lib::drawn::drawn_row;
import package::lib::state::{row_at, line_at};
import package::lib::focus::faded;
import package::lib::project::{to_screen, to_clip, culled};
import package::lib::stroke::painted;
import package::lib::color::output;

struct Varyings {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
    // Target pixels from the area's upper edge, and from its lower one.
    @location(1) within: vec2f,
    @location(2) @interpolate(flat) values: vec2f,
    @location(3) fraction: f32,
}

// Where a point at coordinate `at` (high and low parts) and value bits `value` lies on screen, in
// CSS pixels.
fn placed(at: vec2u, value: u32) -> vec2f {
    let clip = bitcast<vec2f>(projected_sample(vec3u(at, value)).xy);
    return to_screen(vec4f(clip, eye.clip_from_world[3].zw));
}

@vertex
fn vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) instance: u32) -> Varyings {
    var out: Varyings;
    out.clip = culled();
    let drawn = drawn_row(instance / mark.per_row);
    let k = instance % mark.per_row;
    let l = line_at(row_at(drawn.row));
    if (l.flags & VISIBLE) == 0u {
        return out;
    }
    let base = trace_cursor(drawn.row);
    let right = corner >= 2u;
    let sample = trace_fill(base, k, right);
    if missing_bits(sample.z) {
        return out;
    }
    let a = placed(sample.xy, sample.z);
    let b = placed(sample.xy, sample.w);
    // Each edge reaches half a target pixel past its line, and fades across it.
    let half = 0.5 / eye.pixel_ratio;
    let span = abs(b.y - a.y);
    let down = select(-1.0, 1.0, b.y >= a.y);
    let upper = (corner & 1u) == 0u;
    let y = select(b.y + down * half, a.y - down * half, upper);
    out.within = select(vec2f(span + half, -half), vec2f(-half, span + half), upper) * eye.pixel_ratio;
    out.clip = to_clip(vec2f(a.x, y), vec4f(0.0, 0.0, eye.clip_from_world[3].zw));
    var color = unpack4x8unorm(l.color);
    if mark.color != NONE {
        // Grouped columns draw the fill between consecutive upper extrema.
        let next = k + 1u + u32(trace_greatest(base, k));
        let entries = vec2u(trace_entry(base, k).w, trace_entry(base, next).w);
        out.values = segment_values(base, drawn.row, vec2u(k, next), entries);
        out.fraction = f32(right);
        color = vec4f(1.0);
    }
    let opacity = bitcast<f32>(theme_word(THEME_LINE_FILL));
    out.color = vec4f(color.rgb, color.a * faded(drawn.row, l.flags) * drawn.presence * opacity);
    return out;
}

@fragment
fn fragment(v: Varyings) -> @location(0) vec4f {
    let cover = clamp(v.within.x + 0.5, 0.0, 1.0) * clamp(v.within.y + 0.5, 0.0, 1.0);
    var color = v.color;
    if mark.color != NONE {
        color *= sample_color(v.values, v.fraction);
    }
    let alpha = color.a * cover;
    return output(painted(vec4f(color.rgb * alpha, alpha)));
}
