---
'latkit': minor
---

latkit keeps a recording's store in the origin private file system, and the first view opens sooner.

Added

- `TileStore.opfs(path)` opens a directory of the origin private file system as a store. A worker writes its files, so it also works in Safari before 26, where a page has no writable streams.
- In Rust, `Gpu::from_canvas(canvas)` creates the device of a canvas, with the WebGL2 context the canvas has.

Changed

- `load()` makes the first GPU's WebGL2 context while the WebAssembly loads. `load({ rendering: false })` makes none.
- `TileStore` is a class. Any object with `read`, `put`, and `publish` is still a store.
- A query reads sampled fields as a view draws them, in selections, filters, and sort keys alike: between frames, held with `step()`, and behind `at` with `lag(by)`. Without `at`, a lag counts from each field's own last frame.
- A legend fits the column its mapping reads when joined columns share a name.
- A live playhead stops at a growing end wherever the axis starts.
- A decode for a span no view needs gives its place to one a view needs now.
