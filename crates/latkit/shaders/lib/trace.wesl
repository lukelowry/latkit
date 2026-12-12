// Visible trace points are planned once on the CPU. Each row block holds a ring of aligned records:
// coordinate high/low, absolute value address, and a word of the rows in that value's page, how
// many entries the point reads, and whether it draws their greatest. A missing address breaks the
// line. Drawing, picking, and bounds all read this same plan, and draw each value times its row's
// scale plus its offset: the mark's, or the row's own (see `VALUE_TRACE_SCALE`). The other fields
// a line reads at each point, the field it fills to, the field its color maps, and the field a line
// of `[x, y]` draws across the plot, each have a ring of records of their own, laid out alike. A
// line that colors each sample by its coordinate, or of `[x, y]` with the coordinate on a side,
// reads its trace's own records.
import package::lib::types::{
    NONE, MISSING, TRACE_ROWS, TRACE_COUNT, TRACE_MOST, TRACE_GREATEST, VALUE_TRACE_SCALE, VALUE_TRACE_OFFSET,
    VALUE_COLOR_SCALE, VALUE_COLOR_OFFSET, VALUE_TRACE_X_SCALE, VALUE_TRACE_X_OFFSET, COLORMAP_CYCLIC,
    COLOR_COORDINATES, TRACE_ACROSS_COORDINATE, TRACE_UP_COORDINATE,
};
import package::lib::bind::{program_words, mark, word};
import package::lib::words::word_quad;
import package::lib::project::plot_clip;
import package::lib::read::{page_of, missing, missing_bits};
import package::lib::state::mark_value;
import package::lib::color::colormap;

// Where a row's trace reads: where its block starts in each ring of records, its point count, its
// row within each value page, and the bits of the scale and offset it draws values at, up the plot
// and, for a line of `[x, y]`, across it.
struct TraceCursor {
    block: u32,
    points: u32,
    row: u32,
    scale: vec2u,
    scale_x: vec2u,
}

fn trace_cursor(row: u32) -> TraceCursor {
    let at = page_of(row);
    return TraceCursor(
        4u * at.x * mark.trace_capacity,
        select(0u, mark.trace_points, at.x < mark.trace_rows),
        at.y,
        vec2u(mark_value(VALUE_TRACE_SCALE, row), mark_value(VALUE_TRACE_OFFSET, row)),
        vec2u(mark_value(VALUE_TRACE_X_SCALE, row), mark_value(VALUE_TRACE_X_OFFSET, row)),
    );
}

// The record of point `point` in the ring of records at `ring` that starts at `head`.
fn ring_record(base: TraceCursor, ring: u32, head: u32, point: u32) -> vec4u {
    let slot = (head + point) & (mark.trace_capacity - 1u);
    return word_quad(program_words, ring + base.block + 4u * slot);
}

// Value bits `value` as the cursor's row draws them: times its scale plus its offset.
fn trace_drawn(base: TraceCursor, value: u32) -> u32 {
    return scaled(value, base.scale);
}

// Value bits `value` times the scale whose bits are `terms.x` plus the offset whose bits are
// `terms.y`. Missing where the value, the scale, or the offset is.
fn scaled(value: u32, terms: vec2u) -> u32 {
    let scale = bitcast<vec2f>(terms);
    let missing = missing_bits(value) | missing_bits(terms.x) | missing_bits(terms.y);
    return select(bitcast<u32>(bitcast<f32>(value) * scale.x + scale.y), MISSING, missing);
}

// Coordinate parts `at`, high and low, times the scale whose bits are `terms.x` plus the offset
// whose bits are `terms.y`, as high and low parts again. The high part takes the offset first, so
// an offset near the coordinate keeps the low part's precision. Missing where the scale or the
// offset is.
fn scaled_coordinate(at: vec2u, terms: vec2u) -> vec2u {
    let parts = bitcast<vec2f>(at) * bitcast<f32>(terms.x);
    let missing = missing_bits(terms.x) | missing_bits(terms.y);
    return select(bitcast<vec2u>(vec2f(parts.x + bitcast<f32>(terms.y), parts.y)), vec2u(MISSING, 0u), missing);
}

// The bits of coordinate parts `at` as one value.
fn joined(at: vec2u) -> u32 {
    return bitcast<u32>(bitcast<f32>(at.x) + bitcast<f32>(at.y));
}

// The value point `point` of `row`'s trace colors by, where the line colors each sample (see
// `mark.color`): the entry of the point's own that gave the trace its value (`entry`, see
// `trace_entry`), read from the field the color maps, or with `COLOR_COORDINATES` the point's
// coordinate, times the row's scale plus its offset. Missing where that field holds none there.
fn trace_color(base: TraceCursor, row: u32, point: u32, entry: u32) -> u32 {
    let record = ring_record(base, mark.color, mark.color_head, point);
    let per = record.w & TRACE_ROWS;
    let terms = vec2u(mark_value(VALUE_COLOR_SCALE, row), mark_value(VALUE_COLOR_OFFSET, row));
    var value: u32;
    if (mark.flags & COLOR_COORDINATES) != 0u {
        value = joined(scaled_coordinate(record.xy, terms));
    } else {
        let count = clamp((record.w >> TRACE_COUNT) & 0xFFu, 1u, TRACE_MOST);
        value = scaled(word(record.z + min(entry, count - 1u) * per + base.row), terms);
    }
    let gone = (point >= base.points) | (record.z == NONE) | (base.row >= per);
    return select(value, MISSING, gone);
}

// Color inputs for a complete segment, including the winning entry of each extrema point.
fn segment_values(base: TraceCursor, row: u32, points: vec2u, entries: vec2u) -> vec2f {
    return bitcast<vec2f>(vec2u(
        trace_color(base, row, points.x, entries.x),
        trace_color(base, row, points.y, entries.y),
    ));
}

// The color a line that colors each sample takes `t` of the way along a segment whose ends' values
// are `values` (see `trace_color`): their value there through the mark's colormap, on its curve.
// A cyclic colormap's values run the shorter way around from one end's to the other's. Where an
// end's value is missing, the nearer end's value holds, and where both are, the theme's missing
// color.
fn sample_color(values: vec2f, t: f32) -> vec4f {
    let kind = mark.colormap >> 16u;
    let width = mark.color_high - mark.color_low;
    let around = (kind == COLORMAP_CYCLIC) & (width != 0.0);
    let b = values.y - select(0.0, width * round((values.y - values.x) / width), around);
    let either = missing(values.x) | missing(values.y);
    let x = select(mix(values.x, b, t), select(values.x, values.y, t >= 0.5), either);
    let centered = x - mark.color_center;
    let curved = select(sign(centered) * pow(abs(centered), mark.color_exponent), centered, mark.color_exponent == 1.0);
    let color = colormap(mark.colormap & 0xFFFFu, kind, select(curved, x, missing(x)), vec2f(mark.color_low, mark.color_high));
    return unpack4x8unorm(color);
}

// Where point `point` of the row's trace draws, as `trace_entry` gives it, without the entry.
fn trace_read(base: TraceCursor, point: u32) -> vec3u {
    return trace_entry(base, point).xyz;
}

// Where point `point` of the row's trace draws: its coordinate's high and low parts, and the bits
// of its value drawn, missing for a hidden point, then which of its entries gave the value. A line
// of `[x, y]` draws at what it draws across the plot instead of the coordinate: the value its field
// across the plot holds there, as a high part with no low part, or the coordinate at that side's
// scale. Its trace's own field then draws on the other side, and where the coordinate is drawn up
// the plot, it is the value. It hides the point where a field holds none. A hit returns the last
// two words so the reader can identify the precise frame or bucket.
fn trace_entry(base: TraceCursor, point: u32) -> vec4u {
    let y = ring_entry(base, mark.trace, mark.trace_head, point);
    var at = y.xy;
    var value = trace_drawn(base, y.z);
    if (mark.flags & TRACE_UP_COORDINATE) != 0u {
        let x = scaled(y.z, base.scale_x);
        at = vec2u(x, 0u);
        value = select(joined(scaled_coordinate(y.xy, base.scale)), MISSING, missing_bits(x));
    } else if (mark.flags & TRACE_ACROSS_COORDINATE) != 0u {
        at = scaled_coordinate(y.xy, base.scale_x);
        value = select(value, MISSING, missing_bits(at.x));
    } else if mark.trace_x != NONE {
        // A paired trace plans one entry per point, even at the corners of a bucket.
        // The aligned x record already addresses that entry.
        let record = ring_record(base, mark.trace_x, mark.trace_x_head, point);
        let x = scaled(word(record.z + base.row), base.scale_x);
        let gone = (record.z == NONE) | (base.row >= (record.w & TRACE_ROWS)) | missing_bits(x);
        at = vec2u(x, 0u);
        value = select(value, MISSING, gone);
    }
    return vec4u(at, value, y.w);
}

// Point `point` of the ring of records at `ring` that starts at `head`: its coordinate's high and
// low parts, the bits of the value it reads as its field holds it, and which of its entries gave
// the value. A point standing for a pixel column reads its few entries, a page row apart, and
// takes the least of them, or the greatest when its record says so. Missing entries are passed
// over, and a column with none is missing. The record and its entries are read whatever the point,
// and a point past the plan or without a value selects missing (see `lib/read.wesl`).
fn ring_entry(base: TraceCursor, ring: u32, head: u32, point: u32) -> vec4u {
    let cursor = ring_record(base, ring, head, point);
    let per = cursor.w & TRACE_ROWS;
    let count = clamp((cursor.w >> TRACE_COUNT) & 0xFFu, 1u, TRACE_MOST);
    let greatest = (cursor.w & TRACE_GREATEST) != 0u;
    // Only a pixel column can have more than one entry.
    var value = word(cursor.z + base.row);
    var entry = 0u;
    for (var i = 1u; i < count; i++) {
        let bits = word(cursor.z + i * per + base.row);
        let v = bitcast<f32>(bits);
        let best = bitcast<f32>(value);
        let better = missing_bits(value) | select((v < best), (v > best), greatest);
        let takes = !missing_bits(bits) & better;
        value = select(value, bits, takes);
        entry = select(entry, i, takes);
    }
    let missing = (point >= base.points) | (cursor.z == NONE) | (base.row >= per);
    return select(vec4u(cursor.xy, value, entry), vec4u(0u, 0u, MISSING, 0u), missing);
}

fn trace_sample(row: u32, point: u32) -> vec3u {
    return trace_read(trace_cursor(row), point);
}

// Adjacent segment endpoints share the descriptor and header lookup.
fn trace_pair(row: u32, point: u32) -> array<vec3u, 2> {
    let base = trace_cursor(row);
    return array<vec3u, 2>(trace_read(base, point), trace_read(base, point + 1u));
}

// A column's second point selects its greatest value. A missing cursor breaks the line.
fn trace_greatest(base: TraceCursor, point: u32) -> bool {
    let record = ring_record(base, mark.trace, mark.trace_head, point);
    return point < base.points && record.z != NONE && (record.w & TRACE_GREATEST) != 0u;
}

// The coordinate, top and bottom of a fill vertex, shared by drawing and bounds. From a
// column's greatest point a segment reaches the following column's least. The vertical
// segment within one column has no area.
fn trace_fill(base: TraceCursor, k: u32, right: bool) -> vec4u {
    let columns = trace_greatest(base, k);
    if !columns && trace_greatest(base, k + 1u) {
        return vec4u(0u, 0u, MISSING, MISSING);
    }
    let end = k + u32(right);
    let place = trace_read(base, end);
    var top = place.z;
    if columns && right { top = trace_read(base, end + 1u).z; }
    var low = trace_drawn(base, bitcast<u32>(mark.fill_value));
    if mark.fill != NONE {
        low = trace_drawn(base, ring_entry(base, mark.fill, mark.fill_head, select(end, end - u32(!right), columns)).z);
    }
    if missing_bits(place.z) | missing_bits(top) | missing_bits(low) {
        return vec4u(0u, 0u, MISSING, MISSING);
    }
    return vec4u(place.xy, top, low);
}

// A visible sample in clip XY and source XY. Keeping the high and low coordinate
// parts through projection preserves sub-pixel timing at large plot origins.
fn projected_sample(sample: vec3u) -> vec4u {
    let hi = bitcast<vec2f>(sample.xz);
    let lo = vec2f(bitcast<f32>(sample.y), 0.0);
    let clip = plot_clip(hi, lo);
    return vec4u(bitcast<vec2u>(clip.xy), bitcast<u32>(hi.x + lo.x), sample.z);
}
