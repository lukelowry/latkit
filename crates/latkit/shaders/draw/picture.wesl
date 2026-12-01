// A picture: a plot mark's rows as its own passes drew them, which frames show in place of drawing
// the rows (see `view/picture.rs`). The texture is a ring of pixel columns along the plot's axis: a
// column stays where it was drawn while the plot's range slides past it, and the frame reads each
// pixel's column where the ring keeps it. A picture drawn at another range or scale shows stretched
// until its columns are drawn again.

import package::lib::words::fullscreen;
import package::lib::bind::mark;

@group(2) @binding(17) var picture: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return fullscreen(i);
}

// The picture's pixel at column `c.x`, counted from the ring's base, and row `c.y`: clear outside
// the columns `held` it holds, and above or below it.
fn pixel(c: vec2i, held: vec2f) -> vec4f {
    let size = vec2i(textureDimensions(picture));
    let inside = (f32(c.x) >= held.x) & (f32(c.x) < held.y) & (c.y >= 0) & (c.y < size.y);
    let at = vec2i(((c.x % size.x) + size.x) % size.x, clamp(c.y, 0, size.y - 1));
    return select(vec4f(0.0), textureLoad(picture, at, 0), inside);
}

// The copy of the mark's uniform this draw binds places the picture in its first two marker words:
// the scale and offset that take a target pixel to a picture column and row, then the columns held,
// the picture's opacity, and whether target pixels and picture pixels coincide. Its pixels are the
// frame's own color, so nothing converts.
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
