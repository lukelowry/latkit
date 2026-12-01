---
'latkit': minor
---

A line on a plot fills to another sampled field or a value, so a group of signals draws as one band.

- Added: `fill` on lines, on a plot: a sampled field's name, or a value. The area between the trace and it takes the row's color at the theme's `line.fill` opacity, and draws under the mark's lines. `{ lines: areas, trace: 'greatest', fill: 'least' }` draws the band between two fields, and `fill: 0` the area down to zero. A plot without a value range fits the field or the value too. Rust: `Lines::fill`, `Fill`.
- Added: `fill` on a theme's `line`: the opacity of the area a line fills. Defaults to 0.25.
- Examples: Telemetry gained "Bands by area", which folds every signal into its area's least, greatest, and mean each frame. With 10,000 signals a frame draws a few hundred instances.
- Rust: `LineTheme` gained `fill`.
