---
'latkit': minor
---

A side of a trace of `[x, y]` can be the axis coordinate, and marks share a domain over every value.

- Added: either side of `trace: [x, y]` can be `coordinate()`, each sample's axis coordinate, times a value plus a value, so time can run up the plot.
- Changed: `domain('all')` spans every mark of the view that maps the same input through the same colormap, so marks of different tables share one domain. Each mark spanned its own rows before.
- Changed: every hit on a line of `[x, y]`, picked or hovered, has `hit.sample.across`, including one on a line whose x field lands after its y.
- Changed: while a trace waits for the first frame of its field, its color waits with it, so a color that reads the same field is no failure before that frame arrives.
- Changed: where a pixel column draws a bucket of frames, a trace colored by another field runs from the bucket's least value to its greatest, colored from its color's least to its greatest. The whole line took the theme's `missing` color before.
