---
'latkit': minor
---

Marks glow: soft light outside a row's outline, with an opacity for each row.

- Added: `glow` on vertices, edges, and lines, `{ radius, opacity, color }`. The radius is in CSS pixels, from 0 to 64. The opacity is each row's, from 0 to 1, and defaults to 0.25. A missing value gives none. Without a `color`, the glow takes the row's. Rust: `Glow`, and `Vertices::glow`, `Edges::glow`, `Lines::glow`.
- Added: a glow follows a circle, a rectangle, a rounded rectangle, a block, or a stroke, and leaves dash gaps clear. A fit frames it with its mark, and pointer hits follow the mark alone. A glow its mark cannot draw, as on a mark with a shade or another marker, is left out and listed in the view's `failures`.
- Rust: `Vertices`, `Edges`, and `Lines` gained a field, so build them with `of` or `local`.
