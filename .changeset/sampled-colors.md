---
'latkit': patch
---

A trace colors each sample.

- Changed: a line on a plot whose color maps a sampled field of its table through a colormap colors each sample, and blends between samples as the line runs between them. It colored the whole row by the value at the coordinate shown. Without a domain, the colormap spans the values the plot draws, and a sample whose field is missing takes the theme's `missing` color.
- Added: `coordinate()`, the axis coordinate shown. In a trace's color, mapped through a colormap, it is each sample's own, so `coordinate().colormap('viridis')` colors a trace from its earliest sample to its latest.
- When another field supplies the color, the trace uses individual frames with matching timestamps. In views with unmatched frames or grouped extrema, it uses the theme's `missing` color. A trace can color its own extrema at every zoom level.
