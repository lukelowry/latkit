---
'latkit': patch
---

A trace colors each sample.

- Changed: a line on a plot whose color maps a sampled field of its table through a colormap colors each sample, and blends between samples as the line runs between them. It colored the whole row by the value at the coordinate shown. Without a domain, the colormap spans the values the plot draws, and a sample whose field is missing takes the theme's `missing` color.
- Added: `coordinate()`, the axis coordinate shown. In a trace's color, mapped through a colormap, it is each sample's own, so `coordinate().colormap('viridis')` colors a trace from its earliest sample to its latest.
- Another field that supplies the color needs frames at the trace's timestamps, and colors the frames each pixel column draws. Where the timestamps differ, or a column spans enough frames to draw buckets of them, the whole line takes the theme's `missing` color. A trace colored by its own field keeps its sample colors at every zoom level.
