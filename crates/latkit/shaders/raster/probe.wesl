import package::lib::types::{WordStep, NONE, MISSING, STROKES, PATH_TRACE};
import package::lib::bind::{frame, mark};
import package::lib::probe::{Reach, seen, reach, shown, allowed, instances, boxed, distance_words};
import package::lib::mark::PRIMITIVE;
import package::lib::path::PATH;
import package::lib::read::missing_bits;
import package::lib::trace::{trace_cursor, trace_entry, joined};
import package::lib::words::{word_quad, word_read, word_index, fullscreen};
@group(2) @binding(18) var source: texture_2d_array<u32>;
@group(2) @binding(20) var details: texture_2d_array<u32>;
@group(2) @binding(19) var<uniform> params: WordStep;
@vertex
fn vertex(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f { return fullscreen(v); }

// The instances the step covers: every one, or for a hover over a trace, the segments of each row
// within its reach.
fn reached() -> u32 {
    if params.reach.y == 0u { return instances(); }
    return mark.rows * params.reach.y;
}

// The instance the step's `i`th record covers.
fn reached_instance(i: u32) -> u32 {
    let span = params.reach.y;
    if span == 0u { return i; }
    return (i / span) * mark.per_row + params.reach.x + i % span;
}

// What hit `r` on a trace reads, as bits: the value drawn up the plot at the hit, which entry of
// the segment's nearer end gave its value, the value drawn across the plot there for a line of
// `[x, y]`, its high and low parts joined, and how far along the segment the hit lies.
fn trace_hit(r: Reach) -> vec4u {
    let base = trace_cursor(r.row);
    let past = r.t > 0.5;
    let a = trace_entry(base, r.segment - u32(past));
    let b = trace_entry(base, r.segment + u32(!past));
    let near = select(a, b, past);
    var across = MISSING;
    if mark.trace_x != NONE { across = between(joined(a.xy), joined(b.xy), r.t, joined(near.xy)); }
    return vec4u(between(a.z, b.z, r.t, near.z), near.w, across, bitcast<u32>(r.t));
}

// The value `t` of the way from value bits `a` to `b`, or where either is missing, `near`.
fn between(a: u32, b: u32, t: f32, near: u32) -> u32 {
    if missing_bits(a) || missing_bits(b) { return near; }
    return bitcast<u32>(mix(bitcast<f32>(a), bitcast<f32>(b), t));
}

@fragment
fn probe(@builtin(position) p: vec4f) -> @location(0) vec4u {
    // One geometry program serves hover, hits, row locations, and box selection.
    // Hits retain only occupancy until the scan selects the results that fit in the answer.
    let describe = params.other == 1u;
    let hits = params.other >= 2u;
    let gather = params.other == 3u;
    let locating = params.other == 4u;
    let boxing = params.other == 5u;
    var best = vec4u(0u);
    let record = word_index(p, params.layer) / 4u;
    var i = record;
    if locating {
        i = bitcast<u32>(frame.query.x);
        if i >= mark.rows { return vec4u(0u); }
    } else if describe {
        best = word_quad(source, params.source);
        if best.z == 0u { return vec4u(0u); }
        i = best.z - 1u;
    } else if gather {
        let count = word_read(source, params.count);
        if record == 0u { return vec4u(count, params.value, 0u, 0u); }
        let rank = (record - 1u) / 3u;
        if rank >= min(count, params.value) { return vec4u(0u); }
        var lo = 0u;
        var hi = params.count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2u;
            if word_read(source, mid + 1u) <= rank { lo = mid + 1u; } else { hi = mid; }
        }
        i = lo;
    } else if i >= reached() { return vec4u(0u); }
    // Every step uses exactly the same geometry and reach computation.
    let s = seen(select(reached_instance(i), i, locating), locating, params);
    if locating {
        var at = s.a.xy;
        if PRIMITIVE == STROKES { at = select(0.5 * (s.a.xy + s.b.xy), s.b.xy, PATH == PATH_TRACE); }
        return vec4u(bitcast<vec2u>(at), u32(s.shown), 0u);
    }
    if boxing { return vec4u(u32(boxed(s)), s.row, 0u, 0u); }
    let r = reach(s, select(frame.probe, frame.query.xy, hits));
    if gather || describe {
        // Which of the hit's three quads the record holds.
        let quad = select(record, (record - 1u) % 3u, gather);
        if quad == 0u {
            let distance = select(~best.x, distance_words(r), gather);
            return vec4u(r.row, distance, r.segment, bitcast<u32>(r.point.x));
        }
        var sample = vec4u(MISSING, 0u, MISSING, 0u);
        if PATH == PATH_TRACE { sample = trace_hit(r); }
        if quad == 1u { return vec4u(bitcast<u32>(r.point.y), bitcast<u32>(r.depth), sample.xy); }
        return vec4u(sample.wz, 0u, 0u);
    }
    if hits { return vec4u(u32(r.distance <= frame.query.z && shown(r)), 0u, 0u, 0u); }
    if !(r.distance <= frame.probe_radius) || !shown(r) || !allowed(r) { return vec4u(0u); }
    return vec4u(~distance_words(r), mark.index + 1u, i + 1u, params.value);
}

@fragment
fn finish(@builtin(position) p: vec4f) -> @location(0) vec4u {
    let best = word_quad(source, 0u);
    let at = word_index(p, params.layer);
    if at < 12u { return word_quad(details, best.w * 12u + at); }
    return vec4u(0u, 0u, 0u, select(NONE, best.y - 1u, best.z != 0u));
}
