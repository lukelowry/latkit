---
'latkit': minor
---

A plot draws only the pixel columns that changed, so a live monitor's frame costs the newest columns of each trace, not every segment.

- Changed: a plot keeps each trace mark's rows as it drew them, in a texture the size of the view. A frame draws the columns a sliding range brings into view and those where frames arrived, and shows the rest as kept. With 2,000 signals over 20 seconds, a frame draws about 36,000 segments, where it drew 2.4 million.
- Added: `drawPerFrame` on a GPU's budget, 250,000 unless set: the most trace segments a frame draws on plots. A new scale, value range, or size draws every column again, and so does a new width, dash, visibility, or color. Past the budget, the plot shows its traces stretched to the new range and draws the newest columns first over the next frames, 32 at most. `view.complete()` waits for them, and a frame drawn for a picture or a video draws them all.
- Changed: a trace whose color reads the coordinate shown, the clock, or the selection draws no segment when its color changes: the plot keeps which rows cover each pixel, and colors them as it shows them. Scrubbing 2,000 traces colored by value takes 0.06 ms of GPU time a frame, where it took 5. Where more than two such traces cover a pixel, those beneath the top one show in the color of the row just beneath it.
- Changed: while a selection lights rows, a plot's other traces dim together as one layer, where each dimmed over the others.
- Changed: a plot's range starts on a whole target pixel column, so its traces, grid, and pointer line up as it slides.
- Changed: dashes on a trace stay with its data as the range slides, where they stayed with the screen.
- Changed: a trace strokes at most 64 CSS pixels wide.
- Changed: a shade on a trace that reads where its pixel lies in the view draws again as the plot's range moves.
- Rust: `Budget` gained `draw_per_frame`.
