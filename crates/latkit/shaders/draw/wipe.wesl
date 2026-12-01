// Clears the pixels it covers: a picture's columns, before its rows draw into them again (see
// `view/picture.rs`). Its pipeline blends nothing, so the clear color replaces what was there.

import package::lib::words::fullscreen;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return fullscreen(i);
}

@fragment
fn fragment() -> @location(0) vec4f {
    return vec4f(0.0);
}
