// Visible trace points are planned once on the CPU. Each row block holds a ring of aligned records:
// coordinate high/low, absolute value address, and a word of the rows in that value's page, how
// many entries the point reads, and whether it draws their greatest. A missing address breaks the
// line. Drawing, picking, and bounds all read this same plan, and draw each value times its row's
// scale plus its offset: the mark's, or the row's own (see `VALUE_TRACE_SCALE`).
import package::lib::types::{
    NONE, MISSING, TRACE_ROWS, TRACE_COUNT, TRACE_MOST, TRACE_GREATEST, VALUE_TRACE_SCALE, VALUE_TRACE_OFFSET,
};
import package::lib::bind::{program_words, mark, word};
import package::lib::words::word_quad;
import package::lib::project::plot_clip;
import package::lib::read::{page_of, missing_bits};
import package::lib::state::mark_value;

// Where a row's trace reads: its block's records, its point count, its row within each value
// page, and the bits of the scale and offset it draws values at.
struct TraceCursor {
    records: u32,
    points: u32,
    row: u32,
    scale: vec2u,
}

fn trace_cursor(row: u32) -> TraceCursor {
    let at = page_of(row);
    return TraceCursor(
        mark.trace + 4u * at.x * mark.trace_capacity,
        select(0u, mark.trace_points, at.x < mark.trace_rows),
        at.y,
        vec2u(mark_value(VALUE_TRACE_SCALE, row), mark_value(VALUE_TRACE_OFFSET, row)),
    );
}

// Value bits `value` as the cursor's row draws them: times its scale plus its offset. Missing
// where the value, the scale, or the offset is.
fn trace_drawn(base: TraceCursor, value: u32) -> u32 {
    let scale = bitcast<vec2f>(base.scale);
    let missing = missing_bits(value) | missing_bits(base.scale.x) | missing_bits(base.scale.y);
    return select(bitcast<u32>(bitcast<f32>(value) * scale.x + scale.y), MISSING, missing);
}

// Coordinate high/low and value bits; a missing value represents a hidden point. A point standing
// for a pixel column reads its few entries, a page row apart, and draws the least of them, or the
// greatest when its record says so. Missing entries are passed over, and a column with none is
// missing. The record and its entries are read whatever the point, and a point past the plan or
// without a value selects missing (see `lib/read.wesl`).
fn trace_read(base: TraceCursor, point: u32) -> vec3u {
    return trace_at(base, point, mark.trace_head);
}

// As `trace_read`, from a ring of records that starts at `head`: another traced field's, planned
// as the mark's trace is.
fn trace_at(base: TraceCursor, point: u32, head: u32) -> vec3u {
    return trace_entry(base, point, head).xyz;
}

// The coordinate, transformed value, and the offset of the entry that supplied it. A hit
// returns the latter two words so the reader can identify the precise frame or bucket.
fn trace_entry(base: TraceCursor, point: u32, head: u32) -> vec4u {
    let slot = (head + point) & (mark.trace_capacity - 1u);
    let cursor = word_quad(program_words, base.records + 4u * slot);
    let per = cursor.w & TRACE_ROWS;
    let count = clamp((cursor.w >> TRACE_COUNT) & 0xFFu, 1u, TRACE_MOST);
    let greatest = (cursor.w & TRACE_GREATEST) != 0u;
    var value = MISSING;
    var best = 0.0;
    var entry = 0u;
    for (var i = 0u; i < count; i++) {
        let bits = word(cursor.z + i * per + base.row);
        let v = bitcast<f32>(bits);
        let below = v < best;
        let above = v > best;
        let better = missing_bits(value) | select(below, above, greatest);
        let takes = !missing_bits(bits) & better;
        value = select(value, bits, takes);
        best = select(best, v, takes);
        entry = select(entry, i, takes);
    }
    let missing = (point >= base.points) | (cursor.z == NONE) | (base.row >= per);
    return select(vec4u(cursor.xy, trace_drawn(base, value), entry), vec4u(0u, 0u, MISSING, 0u), missing);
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
    let slot = (mark.trace_head + point) & (mark.trace_capacity - 1u);
    let record = word_quad(program_words, base.records + 4u * slot);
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
    let top = trace_read(base, select(end, end + u32(right), columns)).z;
    var low = trace_drawn(base, bitcast<u32>(mark.fill_value));
    if mark.fill != NONE {
        let other = TraceCursor(base.records - mark.trace + mark.fill, base.points, base.row, base.scale);
        low = trace_at(other, select(end, end - u32(!right), columns), mark.fill_head).z;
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
