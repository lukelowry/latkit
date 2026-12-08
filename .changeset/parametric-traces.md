---
'latkit': minor
---

A line traces one field against another.

- Added: `trace: [x, y]` draws one sampled field across a plot and another up it, through each row's samples in the order they were recorded, such as a phasor's real and imaginary parts. Both fields need frames at matching timestamps. Each side is a field times a value plus a value, as a trace's is.
- Such a plot has no playhead and follows no coordinate, and a `scrub` input pans it. Its lines draw every sample, or with `ahead: false` those up to the coordinate shown, and a fit frames the values they draw. Every line of the plot traces `[x, y]`, runs straight between samples, and fills nothing.
- A bucket of frames that lie within a pixel each way, in every row, draws as one segment from both fields' least to their greatest, so a line that rests or creeps costs a few segments, not one a frame. Past its budget, such a line draws buckets that way whatever they span, and a color draws across each from its least to its greatest.
- Breaking: patches, time tiles, and live recordings use new binary formats. Regenerate stored data with this release. Coarse XY tiles carry the timestamp and row continuity information required to draw them independently.
