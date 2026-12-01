// Mark glow on ordinary rows. Resolve opacity per vertex, before expanding its footprint.
import package::lib::types::{GLOW_OPACITY_ROW, GLOW_TINT};
import package::lib::bind::mark;
import package::lib::state::uniform_or_row_word;
import package::lib::read::missing_bits;
import package::lib::marker::glow_falloff;
import package::lib::mark::coverage;

// Row `row`'s glow opacity, from 0 to 1: the mark's, or the row's own. A missing value gives none.
fn glow_strength(row: u32) -> f32 {
    let bits = uniform_or_row_word(mark.glow_opacity, row, (mark.flags & GLOW_OPACITY_ROW) != 0u);
    return select(saturate(bitcast<f32>(bits)), 0.0, missing_bits(bits));
}

// Paint behind whatever covers the pixel: the outline's own coverage, so a translucent core
// keeps its alpha and shows no light through it, and a casing's. An opaque core's alpha is its
// coverage, so the two are one share of the pixel, taken once: taking both would halve the light
// again along the outline, and leave a dark seam under a tint brighter than the core.
fn exterior_glow(base: vec4f, d: f32, row_color: vec4f, strength: f32) -> vec4f {
    let tint = select(vec4f(row_color.rgb, 1.0), unpack4x8unorm(mark.glow_color), (mark.flags & GLOW_TINT) != 0u);
    let a = strength * row_color.a * tint.a * glow_falloff(d, mark.glow_radius);
    return base + vec4f(tint.rgb, 1.0) * (a * (1.0 - max(coverage(d), base.a)));
}
