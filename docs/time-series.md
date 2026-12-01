# Time series and streaming

## Record over time

Start with the [three-bus dataset](data.md#write-a-dataset). Each frame gives three bus voltage magnitudes in per unit, in bus row order. `view.at` selects the time in seconds.

```ts
grid.axis('time', 's');
grid.append('Bus', [0, 1], { voltage: [1.02, 1.0, 0.98, 1.01, 0.99, 0.96] });
view.at = 0.5;
```

Use the sampled field `voltage` for the bus color or a plot trace. Marks interpolate between samples. Use `field('voltage').step()` to hold each value until the next sample. Use `grid.forget(t)` to discard older history as a stream grows.

To play the axis, give views a `Playhead`. Views that follow one show the same coordinate in the
same frame, and scrubbing any of them moves it:

```ts
import { Playhead } from 'latkit';

const playhead = new Playhead({ span: [0, 1] });
map.playhead = monitor.playhead = playhead;
playhead.play(); // one axis unit per second
```

When a plot has more samples than pixels, each pixel column shows the minimum and maximum
for its interval. The recording stores these extrema in buckets of `8^k` frames at level `k`.

## Follow the data in a plot

A plot's camera says how its x range follows the coordinate the view shows, so a page moves
nothing per frame. A live playhead plays along the end of its span at the pace data arrives:

```ts
const playhead = new Playhead();
playhead.live = true;
monitor.playhead = playhead;
monitor.camera = { x: [-20, 0], follow: 'trail' }; // the last 20 seconds

grid.append('Bus', t, { voltage }); // as each frame arrives
playhead.span = [t - 60, t];
```

`trail` keeps the range's width and ends it at the coordinate. `grow` keeps its start, `page`
moves it a whole width at a time, and `center` centers it on the coordinate. Zooming keeps
following. Panning along x stops it.

A plot draws its traces whole, on both sides of the coordinate. With
`space: { plot: { ahead: false } }` it draws them only up to the coordinate, so a playhead that
crosses the plot draws them in from the left.

## Fill to a field or a value

A line on a plot fills from its trace to another sampled field, or to a value, in its row's color
at the theme's `line.fill` opacity:

```ts
marks: [
  { lines: areas, trace: 'greatest', fill: 'least' }, // the band between two fields
  { lines: areas, trace: 'mean' },
  { lines: feeders, trace: 'load', fill: 0 }, // the area down to zero
];
```

The field draws at the trace's scale, and a plot without a value range fits it too. To show
thousands of signals as a few bands, fold each frame into its groups' least, greatest, and mean as
you append it, and trace those: a frame then costs the groups, not the signals.

## What a plot draws each frame

A plot keeps each trace mark's rows as it drew them, in a texture the size of the view, and draws
only the pixel columns that changed: those a sliding range brings into view, and those where new
frames arrived. A frame of a live monitor costs the newest few columns of every row, however long
the range is.

A new scale, value range, or size draws every column again, and so does a change to a row's
width, dash, or visibility. Up to `gpu.budget.drawPerFrame` segments, 250,000 unless set, that
happens within the frame. Past it, the plot shows the traces it has, stretched to the new range,
and draws the newest columns first over the next frames, 32 at most. `view.complete()` resolves
once every column is drawn, and a frame drawn for a picture or a video always draws them all.
Raise the budget on a fast GPU to redraw at once, and lower it where frames run long.

A new color draws every column again too, unless the mark's color reads what moves on its own:
a sampled field at the coordinate shown, the clock, or the selection. Such a mark keeps which
rows cover each pixel in place of their colors, and colors them as it shows them, so scrubbing a
plot colored by value costs a screen of pixels. Where more than two of its traces cover one
pixel, those beneath the top one show in the color of the row just beneath it. A mark with a
glow, a halo, a shade, or a fill keeps its colors. A shade that reads where its pixel lies in the
view draws again as the range moves.

A trace strokes at most 64 CSS pixels wide.

## Fetch long histories in spans

Write a history too large to load at once as time tiles. A view then fetches only what it draws:

```sh
latkit tile history.latk -o history/
```

```ts
view.sources = [new Tiles('grid', 'history/frames.json')]; // in place of the dataset named grid
```

A plot fetches tiles for its visible interval and resolution. Other marks fetch the frames
around `view.at`. While a tile loads, the view draws the coarser tile that covers it.

For live recordings, apply append patches to a `TileWriter`, call `flush()`, then call
`tiles.refresh()`. Views reload the last span at each level. Flush once after declaring the
fields if clients need the manifest before the first frame arrives. In Rust, use
`Snapshot::to_tiles` to write a complete dataset. Supply `{ fetch }` to the `Tiles`
constructor to read tiles from a custom server.

## Stream

`patch.toBytes()` encodes a patch as one frame. Frames written back to back form a stream, which a
server in any language can write ([format](formats.md#bytes)). `Patch.stream` yields each patch as soon as
its last byte arrives:

```ts
for await (const patch of Patch.stream((await fetch('/feed')).body!)) grid.apply(patch);
```

`new Patch('grid')` names its dataset, and applying it to another dataset fails.
