---
'latkit': minor
---

Switching between `mercator` and `globe` reuses geometry, shaders, and visible tiles. Both projections subdivide lines and areas on a 2° grid. Long segments may curve slightly on flat maps, and large areas use more GPU memory.

Views decode each requested table once per tile. Adding another table preserves the order and opacity of existing rows. Tile requests start after the initial fit. Tiles do not affect the fit, and tile-only views use the default camera.
