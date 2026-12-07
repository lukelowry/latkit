// The area a line on a plot fills (see `Lines::fill`): between each segment of its trace and the
// same segment of another sampled field, or a value, in the row's color at the theme's fill
// opacity. One instanced quad a segment of the trace's plan, whose corners read both fields at the
// segment's points. Where the plan draws each pixel column's least and greatest values, the area
// runs from the least the other field holds there to the greatest the trace holds. It draws into
// the mark's slate, under its lines (see `view/slate.rs`), one sample a pixel, so its upper and
// lower edges fade over a pixel.

import package::lib::types::{NONE, TRACE_GREATEST, THEME_LINE_FILL, VISIBLE};
import package::lib::bind::{mark, eye, theme_word, program_words};
import package::lib::words::word_quad;
import package::lib::trace::{TraceCursor, trace_cursor, trace_read, trace_at, trace_drawn, projected_sample};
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
}

// Whether point `point` of the plan draws the greatest of its entries: the second of a pixel
// column's two points.
fn greatest(base: TraceCursor, point: u32) -> bool {
    let slot = (mark.trace_head + point) & (mark.trace_capacity - 1u);
    return (word_quad(program_words, base.records + 4u * slot).w & TRACE_GREATEST) != 0u;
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
    // From a pixel column's greatest point, the segment runs on to the next column's least. Its
    // own segment, from its least to its greatest, has no width.
    let columns = greatest(base, k);
    if !columns & greatest(base, k + 1u) {
        return out;
    }
    let right = corner >= 2u;
    let end = k + u32(right);
    // The points whose values bound the area at this end: the trace's greatest and the other
    // field's least, where the plan holds both.
    let place = trace_read(base, end);
    let top = trace_read(base, select(end, end + u32(right), columns));
    var low = trace_drawn(base, bitcast<u32>(mark.fill_value));
    if mark.fill != NONE {
        let other = TraceCursor(base.records - mark.trace + mark.fill, base.points, base.row, base.scale);
        low = trace_at(other, select(end, end - u32(!right), columns), mark.fill_head).z;
    }
    if missing_bits(place.z) | missing_bits(top.z) | missing_bits(low) {
        return out;
    }
    let a = placed(place.xy, top.z);
    let b = placed(place.xy, low);
    // Each edge reaches half a target pixel past its line, and fades across it.
    let half = 0.5 / eye.pixel_ratio;
    let span = abs(b.y - a.y);
    let down = select(-1.0, 1.0, b.y >= a.y);
    let upper = (corner & 1u) == 0u;
    let y = select(b.y + down * half, a.y - down * half, upper);
    out.within = select(vec2f(span + half, -half), vec2f(-half, span + half), upper) * eye.pixel_ratio;
    out.clip = to_clip(vec2f(a.x, y), vec4f(0.0, 0.0, eye.clip_from_world[3].zw));
    let color = unpack4x8unorm(l.color);
    let opacity = bitcast<f32>(theme_word(THEME_LINE_FILL));
    out.color = vec4f(color.rgb, color.a * faded(drawn.row, l.flags) * drawn.presence * opacity);
    return out;
}

@fragment
fn fragment(v: Varyings) -> @location(0) vec4f {
    let cover = clamp(v.within.x + 0.5, 0.0, 1.0) * clamp(v.within.y + 0.5, 0.0, 1.0);
    let alpha = v.color.a * cover;
    return output(painted(vec4f(v.color.rgb * alpha, alpha)));
}
