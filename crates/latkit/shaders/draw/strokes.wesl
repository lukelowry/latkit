// Strokes: one instanced quad per segment of every row's path, for edges and lines alike. A quad
// covers the stroke and one pixel of antialiased edge. Where a path runs on through a segment's
// end, its quad stops a pixel past the line splitting that end with the next segment. A stroke
// with markers parts under each of them (see `lib/along.wesl`). A quad's corners read where its
// segment lies on screen from its record, which the frame wrote once. A trace's quads place their
// segment themselves (see `lib/screen.wesl`). A mark's comets draw after its rows, through the copy
// of its uniform for `DRAW_COMETS`: a quad for each of its comet slots, spanning one comet, so comets
// cost the pixels they cover and a segment off screen costs nothing (see `raster/comets.wesl`). A
// trace's comets draw a quad for each segment, spanning only the comets on it this frame. A quad no
// comet reaches draws nothing. The focus variant redraws the lit rows' segments over
// everything, comets included, with quads enlarged for their glow. The shaded variants call an
// application's `shade` for each pixel.

import package::lib::types::{
    NONE, PATH_TRACE, ALONG_UNITS, FLOW_UNITS, DRAW_OPAQUE, DRAW_COMETS, MARK_EDGES, THEME_EDGE_HALO, THEME_LINE_HALO,
    STROKE_MARKERS,
};
import package::lib::path::PATH;
import package::lib::bind::{frame, mark, eye, theme_word, comet_color};
import package::lib::along::{along, blend_on, blend_weight};
import package::lib::project::{to_clip, nearer, culled};
import package::lib::hooks::{MarkerColor, ShadeFragment};
import package::lib::marker::glow;
import package::lib::glow::{glow_strength, exterior_glow};
import package::lib::shade::shade_fragment;
import package::lib::focus::focus_of;
import package::lib::mark::{coverage, fringe, px_per_length};
import package::lib::stroke::{
    Stroke, gap, covered, stroke_paint, painted, stroke_distance, owns, comets_on, comet_on, COMET_RIM,
};
import package::lib::screen::{ScreenStroke, draw_record, read_stroke, trace_stroke, comet_slot, on_target};
import package::lib::color::{output, OPAQUE};

// A scene whose dash and flow expressions are constant zero needs no phase or comet payload.
// Changing either expression requests the corresponding specialized program.
override PAINTED: bool = true;

// Whether the theme gives the mark's strokes a halo, fixed when the pipeline is created. Only the
// pipelines of such marks hold the code, so other strokes compile and draw as if there were none.
// The lit draw paints no halo, and its programs have no such constant.
@if(!focused)
override HALO: bool = false;

// Whether the mark's strokes read places along their paths (see `lib/along.wesl`), fixed when the
// pipeline is created: they carry markers, or say where their colors change. Only the pipelines of
// such marks part a stroke under its markers and blend its two colors pixel by pixel. Others draw
// the color their corners carry.
override ALONG: bool = false;

@if(!focused && !shaded)
override GLOW: bool = false;
@if(focused || shaded)
const GLOW: bool = false;

struct Varyings {
    // The corner in clip space. In the fragment, the target pixel, which `pixel` reads. Invariant,
    // so the opaque pass and the other draws compute the same depth.
    @invariant @builtin(position) clip: vec4f,
    // Pack related values into complete varying slots; WebGL drivers may reserve a whole slot
    // even for a scalar. Both endpoints share one slot, and the stroke's and focus bits another.
    @location(0) @interpolate(flat) ends: vec4f,
    @location(1) color: vec4f,
    // Width, distance along at `a` and at `b` in CSS pixels, and flow.
    @location(2) @interpolate(flat) style: vec4f,
    // x: bit 1 dashes, bits 2 and 3 a shared end at `a` and at `b`, bit 4 comets with a rim. y: focus
    // bits for the glow. z: the held row, whose inputs a shade reads.
    @location(3) @interpolate(flat) bits: vec3u,
    // Distance along at `a` and at `b` in position units, and how far the row's comets have traveled.
    @location(4) @interpolate(flat) comet: vec3f,
    // The normals of the lines splitting the pixels at `a` and at `b` with the segments beyond (see
    // `Joints`).
    @location(5) @interpolate(flat) split: vec4f,
    // Where the stroke parts under each of its row's markers: each one's center along the segment,
    // and half its length, as fractions of the segment. A marker elsewhere parts nothing.
    @location(6) @interpolate(flat) parts: vec4f,
    @location(7) @interpolate(flat) part_halves: vec4f,
    // With `ALONG`: the segment's second color, as `color` then holds its first, and where on the
    // segment one gives way to the other (see `blend_on`).
    @location(8) @interpolate(flat) blend_to: vec4f,
    @location(9) @interpolate(flat) blend: vec2f,
}

// Focused geometry stays specialized so normal draws do not pay for its extra list traversal.
@if(focused)
const LIT_DRAW: bool = true;
@if(!focused)
const LIT_DRAW: bool = false;

// The width of the halo beside the mark's strokes (`HALO`), in CSS pixels: the theme's for edges,
// or for lines. The rows' draws paint it. The comets draw and the lit draw paint none.
@if(!focused)
fn stroke_halo() -> f32 {
    return bitcast<f32>(theme_word(select(THEME_LINE_HALO, THEME_EDGE_HALO, mark.kind == MARK_EDGES)));
}

// `color` (premultiplied) over stroke `s`'s halo at the pixel at `d`: the background's color in a
// band beside the line, dashes or not, which covers whatever drew before it.
@if(!focused)
fn haloed(color: vec4f, d: vec3f, s: Stroke) -> vec4f {
    let halo = stroke_halo();
    let band = coverage(d.x - halo) * s.color.a * frame.background.a;
    return color + vec4f(frame.background.rgb, 1.0) * (band * (1.0 - color.a));
}

// Where segment `instance` lies on screen: from its record, or for a trace, placed here.
fn stroke_at(instance: u32) -> ScreenStroke {
    if PATH == PATH_TRACE {
        return trace_stroke(instance, LIT_DRAW);
    }
    return read_stroke(draw_record(instance, LIT_DRAW));
}

@vertex
fn vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) instance: u32) -> Varyings {
    var out: Varyings;
    // The comets draw paints only comets, and the lit draw paints them with its rows. Rows paint none.
    // Where a mark's segments have records and it has comet slots, which its comets draw's `list`
    // names, that draw draws one comet an instance: its slot's, on the segment whose record the slot
    // names. Otherwise it draws a segment's comets an instance.
    let comets_draw = !GLOW & !LIT_DRAW & (mark.draw == DRAW_COMETS);
    let slotted = comets_draw & (PATH != PATH_TRACE) & (mark.list != NONE);
    var slot = vec2u(instance, 0u);
    if slotted {
        slot = comet_slot(instance);
        if slot.x == NONE {
            out.clip = culled();
            return out;
        }
    }
    let s = stroke_at(slot.x);
    let flows = PAINTED & (s.flow != 0.0) & (comet_color().a > 0.0);
    if !s.shown | (comets_draw & !flows) {
        out.clip = culled();
        return out;
    }
    let width = s.width;
    let comets = select(0.0, 0.5 * max(mark.flow_width, width) + COMET_RIM, flows & (LIT_DRAW | comets_draw));
    // How far the stroke, its comets, and any glow reach from its middle.
    var across = select(max(0.5 * width, comets), comets, comets_draw) + select(0.0, mark.focus_glow, LIT_DRAW) + fringe();
    @if(!focused) {
        if HALO {
            across += select(stroke_halo(), 0.0, comets_draw);
        }
    }
    let reach = across;
    let dir = normalize(s.b - s.a + vec2f(1e-6, 0.0));
    let normal = vec2f(-dir.y, dir.x);
    let pixels = length(s.b - s.a);
    // Comets in position units place themselves by `along`, and everything else by `phase`, in CSS
    // pixels: where the mark measures in units, `phase` converts `along` at the camera's center. A
    // trace measures along x on screen.
    let units = (mark.flags & ALONG_UNITS) != 0u;
    let comet_units = mark.flow_unit == FLOW_UNITS;
    var phase = select(s.along, s.along * px_per_length(), units);
    if PATH == PATH_TRACE {
        phase = select(vec2f(0.0), mark.phase + vec2f(s.a.x, s.a.x + pixels), PAINTED & (s.dash | (s.flow != 0.0)));
    }
    // Comets move on from where their row's travel was last written, at its flow.
    let travel = select(0.0, s.travel + s.flow * frame.flow_time, PAINTED);
    // Where the segment shares its end with the next, its quad stops a pixel past the split line
    // there. The comets draw's quad spans only the comets on the segment, as fractions of it: it
    // reaches past an end as the rows' does only where a comet does.
    let shares = select(s.shares, s.shares_comets, comets_draw);
    let past = vec2f(reach, select(reach, across * s.turn.y + fringe(), shares.y));
    var span = vec2f(0.0, 1.0);
    if comets_draw {
        let c = select(phase, s.along, comet_units);
        let px = select(1.0, pixels / max(abs(c.y - c.x), 1e-12), comet_units);
        var on_it = comets_on(c, px, travel, s.flow, comets + fringe());
        if slotted {
            on_it = comet_on(c, px, travel, s.flow, comets + fringe(), on_target(s.a, s.b), slot.y);
        }
        if on_it.z == 0.0 {
            out.clip = culled();
            return out;
        }
        span = on_it.xy;
    }
    var t = f32(corner & 1u);
    var side = f32(corner >> 1u) * 2.0 - 1.0;
    var outer_reach = reach;
    if GLOW {
        let strength = glow_strength(s.row);
        out.bits.y = bitcast<u32>(strength);
        if strength * max(s.color_a.a, s.color_b.a) > 0.0 {
            outer_reach = max(reach, 0.5 * width + fringe() + mark.glow_radius);
        }
        // Four pairs across: outer cap, original start, original end, outer cap.
        t = f32(corner >= 4u);
        side = f32(corner & 1u) * 2.0 - 1.0;
    }
    let start = s.a - dir * past.x;
    let end_a = select(mix(s.a, s.b, span.x), start, span.x <= 0.0);
    let end_b = select(mix(s.a, s.b, span.y), s.b + dir * past.y, span.y >= 1.0);
    var line = mix(end_a, end_b, t);
    if GLOW {
        if corner < 2u { line -= dir * (outer_reach - reach); }
        if corner >= 6u {
            let beyond = select(outer_reach, min(outer_reach, outer_reach * s.turn.y + fringe()), shares.y);
            line += dir * max(0.0, beyond - past.y);
        }
    }
    // A rows quad's corner takes the depth at its end. A comets quad's takes the depth the rows'
    // quad has where it lies, so comets meet their own line's depth, and stands a hair in front of
    // it against rounding. Corners' w is relative to `a`'s.
    let u = dot(line - start, dir) / max(pixels + past.x + past.y, 1e-6);
    let rows_w = select(1.0, s.w, t > 0.5);
    let comets_w = mix(1.0, s.w, u);
    let comets_z = min(mix(s.depth.x, s.depth.y, u) * comets_w * 1.0005, comets_w);
    let rows_at = vec4f(0.0, 0.0, select(s.depth.x, s.depth.y, t > 0.5) * rows_w, rows_w);
    let at = select(rows_at, vec4f(0.0, 0.0, comets_z, comets_w), comets_draw);
    out.clip = nearer(to_clip(line + normal * side * outer_reach, at));
    out.ends = vec4f(s.a, s.b);
    // This corner's color: its end's, or for a comets quad, between them where its corner lies.
    out.color = mix(s.color_a, s.color_b, mix(span.x, span.y, t));
    if ALONG {
        out.color = s.color_a;
        out.blend_to = s.color_b;
        out.blend = blend_on(s);
    }
    out.style = vec4f(width, phase, select(0.0, s.flow, PAINTED));
    out.comet = vec3f(s.along, travel);
    out.split = s.split;
    let rim = flows & s.rim;
    out.bits.x = (u32(s.dash) << 1u) | (u32(shares.x) << 2u) | (u32(shares.y) << 3u) | (u32(rim) << 4u);
    out.parts = vec4f(-1.0);
    out.part_halves = vec4f(0.0);
    if ALONG {
        // Each marker on this segment, less half a pixel at each side, which the stroke tucks under
        // the marker's edge so that no seam shows between them.
        var parts = array<vec2f, 4>(vec2f(-1.0, 0.0), vec2f(-1.0, 0.0), vec2f(-1.0, 0.0), vec2f(-1.0, 0.0));
        for (var k = 0u; k < STROKE_MARKERS; k++) {
            let on = along(k, s);
            if on.shown {
                parts[k] = vec2f(on.at, on.half - 0.5 / max(pixels, 1e-6));
            }
        }
        out.parts = vec4f(parts[0].x, parts[1].x, parts[2].x, parts[3].x);
        out.part_halves = vec4f(parts[0].y, parts[1].y, parts[2].y, parts[3].y);
    }
    if LIT_DRAW { out.bits.y = focus_of(s.row); }
    out.bits.z = s.row;
    return out;
}

// The fragment's position in CSS pixels, in the same screen space as `a` and `b`. It comes from the
// fragment's own position, never an interpolated value. Interpolation skews across a quad whose
// ends lie at very different depths, and a renderer that clips the quad at the screen's edge (as
// lavapipe does) shifts it.
fn pixel(v: Varyings) -> vec2f {
    return v.clip.xy / eye.pixel_ratio;
}

fn segment_of(v: Varyings) -> Stroke {
    let shares = vec2<bool>((v.bits.x & 4u) != 0u, (v.bits.x & 8u) != 0u);
    if !PAINTED {
        return Stroke(v.ends.xy, v.ends.zw, vec2f(0.0), vec2f(0.0), v.style.x, v.color, 0.0, 0.0, false, v.split, shares, false);
    }
    let dash = (v.bits.x & 2u) != 0u;
    let rim = (v.bits.x & 16u) != 0u;
    return Stroke(v.ends.xy, v.ends.zw, v.style.yz, v.comet.xy, v.style.x, v.color, v.style.w, v.comet.z, dash, v.split, shares, rim);
}

// Where depth varies, a mark draws twice with this one program: first the pixels an opaque row's
// line covers fully, outside dash gaps, keeping their depth, through the copy of its uniform for
// `DRAW_OPAQUE`, then every pixel. Antialiased edges, lines too thin to cover a pixel, and
// translucent rows (dimmed by a selection, fading, or of a translucent color) draw in the second
// pass, over the opaque pixels. Comets draw after the rows, through the copy for `DRAW_COMETS`: on
// their own lines' depth, and wherever nothing nearer was drawn. The lit draw paints rows and
// comets at once.
fn fragment_color(v: Varyings, opaque: bool) -> vec4f {
    var s = segment_of(v);
    let p = pixel(v);
    // Past a shared end, the segment beyond draws the line (see `owns`).
    if !owns(p, s) {
        discard;
    }
    if ALONG {
        // The stroke, its comets, and its glow give way to each marker on the segment, and its
        // first color gives way to its second where its row says.
        let ab = s.b - s.a;
        let t = clamp(dot(p - s.a, ab) / max(dot(ab, ab), 1e-12), 0.0, 1.0);
        if any(abs(vec4f(t) - v.parts) <= v.part_halves) {
            discard;
        }
        s.color = mix(v.color, v.blend_to, blend_weight(v.blend, t));
    }
    // The opaque test, color, and focus glow all use this same distance. Evaluating it once
    // avoids repeating the segment projection for each covered pixel.
    let d = stroke_distance(p, s);
    let comets = !GLOW & !LIT_DRAW & (mark.draw == DRAW_COMETS);
    let color = stroke_paint(d, s, !comets, LIT_DRAW | comets);
    if comets & (color.a <= 0.0) {
        discard;
    }
    @if(!shaded) {
        if LIT_DRAW {
            let straight = vec4f(color.rgb / max(color.a, 1e-6), color.a);
            return output(glow(MarkerColor(straight, d.x), v.bits.y));
        }
        if opaque & ((s.color.a < OPAQUE) | (covered(d, s) < 1.0)) {
            discard;
        }
        var base = color;
        @if(!focused) {
            if HALO { base = select(haloed(color, d, s), color, comets); }
        }
        if GLOW && !gap(d, s) {
            base = exterior_glow(base, d.x, s.color, bitcast<f32>(v.bits.y));
        }
        return output(painted(base));
    }
    @if(shaded) {
        // The shade sees the painted color, straight, and may change its alpha, which the opaque
        // test then reads.
        let straight = shade(stroke_fragment(vec4f(color.rgb / max(color.a, 1e-6), color.a), v, s));
        if LIT_DRAW {
            return output(glow(MarkerColor(straight, d.x), v.bits.y));
        }
        if opaque & (straight.a < OPAQUE) {
            discard;
        }
        let shaded = vec4f(straight.rgb * straight.a, straight.a);
        @if(!focused) {
            if HALO {
                return output(painted(select(haloed(shaded, d, s), shaded, comets)));
            }
        }
        return output(painted(shaded));
    }
}

// The pixel of segment `s` that `v` draws, colored `color` (straight), as the mark's shade sees it:
// along the segment from its start, and across from its middle.
@if(shaded)
fn stroke_fragment(color: vec4f, v: Varyings, s: Stroke) -> ShadeFragment {
    let dir = normalize(s.b - s.a + vec2f(1e-6, 0.0));
    let q = pixel(v) - s.a;
    // A slate's page lies `mark.shift` target pixels from where the view shows it.
    let at = v.clip.xy + vec2f(mark.shift, 0.0);
    return shade_fragment(color, at, vec2f(dot(q, dir), dot(q, vec2f(-dir.y, dir.x))), v.bits.z);
}

@if(!top && !cover && !second)
@fragment
fn fragment(v: Varyings) -> @location(0) vec4f {
    return fragment_color(v, !GLOW & !LIT_DRAW & (mark.draw == DRAW_OPAQUE));
}

// The `top`, `cover`, and `second` variants draw a slate of rows (see `draw/rows.wesl`): which
// rows cover each pixel, and how much, in place of their colors. `top` writes each pixel's row, so
// the last to draw stays, with its coverage, which blends over what the rows before it left. In
// a second texture, `cover` writes the coverage of the row `top` left, of which the most stays, and
// `second` writes every other row that covers enough of the pixel to stand for what lies beneath.

// How much of its pixel the stroke covers, with its dashes.
@if(top || cover || second)
fn row_cover(v: Varyings) -> f32 {
    let s = segment_of(v);
    let p = pixel(v);
    if !owns(p, s) {
        discard;
    }
    let part = covered(stroke_distance(p, s), s);
    if part <= 0.0 {
        discard;
    }
    return part;
}

// Row `row` as a color that names it: the row plus one, a byte a channel, so no row is clear.
@if(top || cover || second)
fn row_name(row: u32) -> vec3f {
    let name = row + 1u;
    return vec3f(vec3u(name, name >> 8u, name >> 16u) & vec3u(255u)) / 255.0;
}

@if(top)
@fragment
fn fragment(v: Varyings) -> @location(0) vec4f {
    return vec4f(row_name(v.bits.z), row_cover(v));
}

// What `top` drew.
@if(cover || second)
@group(2) @binding(17) var slate: texture_2d<f32>;

// Whether `top` left this fragment's row at its pixel.
@if(cover || second)
fn on_top(v: Varyings) -> bool {
    let top = textureLoad(slate, vec2i(v.clip.xy), 0).rgb;
    return all(abs(top - row_name(v.bits.z)) < vec3f(0.5 / 255.0));
}

@if(cover)
@fragment
fn fragment(v: Varyings) -> @location(0) vec4f {
    let part = row_cover(v);
    if !on_top(v) {
        discard;
    }
    return vec4f(0.0, 0.0, 0.0, part);
}

// A row covering less than this much of a pixel does not stand for what lies beneath its top row.
@if(second)
const STANDS: f32 = 0.25;

@if(second)
@fragment
fn fragment(v: Varyings) -> @location(0) vec4f {
    let part = row_cover(v);
    if on_top(v) || part < STANDS {
        discard;
    }
    return vec4f(row_name(v.bits.z), 0.0);
}
