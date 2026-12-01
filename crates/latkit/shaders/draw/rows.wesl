// A picture of rows: a plot mark's picture that keeps, for each pixel, which rows cover it, so the
// frame colors them from what they hold now (see `view/picture.rs`). A row that changes color, or
// that a selection dims, then draws no segment again. A pixel keeps its top row and that row's
// coverage, the next row beneath, and how much every row covers it together: what lies beneath
// the top row shows in the next row's color. Like `draw/picture.wesl`, the copy of the mark's
// uniform this draw binds places the picture in its first two marker words.

import package::lib::words::fullscreen;
import package::lib::bind::mark;
import package::lib::types::VISIBLE;
import package::lib::state::{row_at, line_at};
import package::lib::focus::faded;
import package::lib::stroke::painted;
import package::lib::color::output;

// Each pixel's top row, with every row's coverage together, and the row beneath the top one, with
// the top one's coverage.
@group(2) @binding(17) var picture: texture_2d<f32>;
@group(2) @binding(18) var below: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return fullscreen(i);
}

// The row a texel names, plus one: 0 where it names none.
fn named(texel: vec4f) -> u32 {
    let c = vec3u(texel.rgb * 255.0 + 0.5);
    return c.x | (c.y << 8u) | (c.z << 16u);
}

// The color row `name - 1` paints now, premultiplied, as its strokes' draw would write it: clear
// for no row, and for one that no longer shows.
fn paint(name: u32) -> vec4f {
    if name == 0u {
        return vec4f(0.0);
    }
    let row = name - 1u;
    let l = line_at(row_at(row));
    let color = unpack4x8unorm(l.color);
    let alpha = select(0.0, color.a * faded(row, l.flags), (l.flags & VISIBLE) != 0u);
    return output(painted(vec4f(color.rgb * alpha, alpha)));
}

// The picture's pixel at column `c.x`, counted from the ring's base, and row `c.y`, in the colors
// its rows paint now: clear outside the columns `held`, and above or below the picture.
fn pixel(c: vec2i, held: vec2f) -> vec4f {
    let size = vec2i(textureDimensions(picture));
    if (f32(c.x) < held.x) | (f32(c.x) >= held.y) | (c.y < 0) | (c.y >= size.y) {
        return vec4f(0.0);
    }
    let at = vec2i(((c.x % size.x) + size.x) % size.x, c.y);
    let top = textureLoad(picture, at, 0);
    let beneath_top = textureLoad(below, at, 0);
    let top_cover = beneath_top.a;
    let first = paint(named(top)) * top_cover;
    // How much the rows beneath the top one cover the pixel.
    let beneath = clamp(1.0 - (1.0 - top.a) / max(1.0 - top_cover, 1e-4), 0.0, 1.0);
    let under = named(beneath_top);
    let second = paint(select(under, named(top), under == 0u)) * select(beneath, 0.0, top_cover >= 1.0);
    return first + second * (1.0 - first.a);
}

@fragment
fn fragment(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let place = bitcast<vec4f>(mark.markers[0]);
    let shown = bitcast<vec4f>(mark.markers[1]);
    let p = at.xy * place.xz + place.yw;
    if shown.w != 0.0 {
        return pixel(vec2i(floor(p)), shown.xy) * shown.z;
    }
    let q = p - 0.5;
    let i = vec2i(floor(q));
    let f = q - floor(q);
    let top = mix(pixel(i, shown.xy), pixel(i + vec2i(1, 0), shown.xy), f.x);
    let bottom = mix(pixel(i + vec2i(0, 1), shown.xy), pixel(i + vec2i(1, 1), shown.xy), f.x);
    return mix(top, bottom, f.y) * shown.z;
}
