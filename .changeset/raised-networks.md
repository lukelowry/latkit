---
'latkit': minor
---

Maps keep their polygon fills visible as tiles change. When areas come first, the renderer antialiases them separately so the network draws at one sample per pixel. Changing tiles or growing comet lists leaves the network's segment lists and height orders in place.

Thin strokes and solid markers now use their depth at crossings for the center of a partially covered pixel. Their outer edges still blend. WebGL waits for the GPU to catch up before reading allocation errors and reuses small upload buffers after submission.

Removed the `poles` option on edges and Rust's `Edges::poles()`. Remove pole marks from scenes. Vertex elevation and edges between elevated vertices still work.
