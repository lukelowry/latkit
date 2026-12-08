---
'latkit': patch
---

A grid draws evenly at every zoom.

- Fixed: at some zooms, a plane's or the earth's grid drew lines at two steps that did not nest, such as 20 and 50, or 2° and 5°, so pairs of close lines broke its squares into uneven cells. Every step now divides the next, so every coarser line is also a finer one.
- Changed: each step of a grid is twice the one before: a plane's `step` doubled, such as 10, 20, 40, and 80, and on the earth 90° halved, such as 45°, 22.5°, and 11.25°. Lines so stay one to two `grid.spacing` apart. They were 1, 2, and 5 times a power of ten, with 30° and 90° past 10° on the earth.
- Changed: on the earth, no step is finer than the grid's `step`, which draws at the next of the earth's steps. The default 0.01° draws at about 0.011°.
