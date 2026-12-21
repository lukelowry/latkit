# Time series and streaming

## Record over time

Start with the [three-bus dataset](data.md#write-a-dataset). Each frame gives three bus voltage magnitudes in per unit, in bus row order. `view.at` selects the time in seconds.

```ts
grid.axis('time', 's');
grid.append('Bus', [0, 1], { voltage: [1.02, 1.0, 0.98, 1.01, 0.99, 0.96] });
view.at = 0.5;
```

For batches, pass timestamps and frame-major values as `Float64Array` buffers. You can reuse both
buffers after `append` returns. Call `grid.forget(t)` to discard samples before `t`.

Marks interpolate by default. Use `field('voltage').step()` to hold each value until the next sample.

Share a `Playhead` to synchronize views. Drag the playhead line or click a time plot to move it.

```ts
import { Playhead } from 'latkit';

const playhead = new Playhead({ span: [0, 1] });
map.playhead = monitor.playhead = playhead;
playhead.on('at', (at) => (slider.value = String(at)));
playhead.on('playing', (playing) => (button.textContent = playing ? 'Pause' : 'Play'));
playhead.play(); // one axis unit per second
```

A plot with more samples than pixels shows the minimum and maximum of each pixel column. The
recording stores these extrema in buckets of `8^k` frames at level `k`.

A trace that may hold fewer samples than its window shows spends them where rows move. A still
stretch draws as wide buckets. The bucket with the widest spread draws as the eight below it,
down to samples, until the budget is spent. A bucket wider than a pixel column draws as its range,
from its first sample's time to its last, so a change never draws before the bucket that holds it.

## Follow the data in a plot

Set `follow` on the plot camera to track the playhead. To follow a live feed, start playback at
the end of the span with `atEnd: 'wait'`. Extend the span after each append.

```ts
const playhead = new Playhead({ at: t0, span: [t0, t0], atEnd: 'wait' });
playhead.play();
monitor.playhead = playhead;
monitor.camera = { x: [-20, 0], follow: 'trail' }; // the last 20 seconds

grid.append('Bus', t, { voltage }); // as each batch arrives
playhead.span = [t0, t];
```

`trail` ends a fixed-width window at the playhead. `grow` keeps the start fixed. `page` advances
by a full window. `center` keeps the playhead in the middle. Zooming preserves follow mode.
Panning along x stops it.

Set `space: { plot: { ahead: false } }` to hide samples after the current coordinate.

## Trace a change or another unit

Scale or offset a sampled field with a number or a field from the same row.

```ts
marks: [
  { lines: buses, trace: field('voltage').mul(100) }, // per unit as percent
  { lines: buses, trace: field('voltage').sub(field('nominal')) }, // each row's change from its nominal
];
```

Changing `nominal` updates the trace and its fitted range without appending a sample.
Drawing, picking, and fitting use the transformed values and skip missing samples.

## Fill to a field or a value

Use `fill` to shade the area between a trace and another field or a constant. The fill uses
the row color and the theme's `line.fill` opacity.

```ts
marks: [
  { lines: areas, trace: 'greatest', fill: 'least' }, // the band between two fields
  { lines: areas, trace: 'mean' },
  { lines: feeders, trace: 'load', fill: 0 }, // the area down to zero
];
```

The fill follows the trace's scale and offset and contributes to the fitted range.
For large groups of signals, append just the minimum, maximum, and mean for each group.

## Color each sample

Map a sampled field or `coordinate()` through a continuous colormap to blend colors between samples.

```ts
marks: [
  { lines: buses, trace: 'voltage', color: field('voltage').colormap('viridis') },
  { lines: buses, trace: 'voltage', color: field('loading').colormap('magma').domain('all') },
  { lines: buses, trace: 'voltage', color: coordinate().colormap('cividis') }, // earliest to latest
];
```

By default the domain fits the visible values. Use `.domain(low, high)` for fixed limits or
`.domain('all')` for the full history. In one view, marks with the same input and colormap share
that full range across tables.

A separate color field must match the trace's timestamps. Otherwise the line uses the theme's
`missing` color. At lower detail, each bucket spans the trace's minimum and maximum and uses
the corresponding range of the color field.

For per-row scaling such as `field('v').mul(field('base'))`, use a fixed domain or `'all'` to
color each sample. A fitted domain colors the row at the playhead. Categorical maps also color
whole rows.

Read `view.domains` in mark order, or listen for changes to update a colorbar.

```ts
view.on('domains', ([buses]) => (colorbar.domain = buses));
```

## Trace one field against another

`trace: [x, y]` connects each row's samples in recording order. For a phasor, plot the real and
imaginary components and color the path by time.

```ts
marks: [
  { lines: buses, trace: ['vr', 'vi'], color: coordinate().colormap('cividis') },
  { vertices: buses, position: [field('vr'), field('vi')] }, // where each row is at the coordinate shown
];
```

The two fields need matching timestamps. Either axis can use the sample coordinate, and both
axes accept a scale and offset. For example, plot voltage horizontally and time in milliseconds
vertically with the following mark.

```ts
marks: [{ lines: buses, trace: ['voltage', coordinate().mul(1000)] }];
```

`[coordinate(), 'voltage']` is equivalent to `'voltage'`. Both use a time plot with a playhead.
For any other pair, all lines in the plot must use pairs. They connect samples with straight
segments, without fill, a playhead line, or camera following. `ahead: false` still limits the
path to the current coordinate.

On a line, `hit.sample` includes the frame hit, the coordinate at the hit, and the plotted
`value`. Where the line draws a bucket, `frame` is the bucket's first frame, `frames` counts the
frames it holds, and `value` is their minimum or maximum. A parametric line adds the value
`across`. At a crossing, the result identifies the branch hit.

When every row in a bucket fits within one pixel on both axes, the plot draws one diagonal
per row from the two minima to the two maxima. A tight draw budget can also group wider buckets.

## What a plot draws each frame

Time plots cache traces at the view's resolution. Scrolling or appending redraws only changed
columns. Resizing, rescaling, and changing a row's width, dash, or visibility redraw all columns.

`gpu.budget.drawPerFrame` defaults to 250,000 segments. Over budget, a plot stretches the
previous image and redraws the newest columns first, over at most 32 frames. The view is
[complete](views.md#events) once every column is ready. Images and videos draw all columns
before capture.

Most traces keep the previous image while a replacement scene or source loads. Traces whose
colors depend on the playhead, clock, or selection can cache row IDs instead. These traces
recolor without redrawing the lines, but disappear while replacement data loads. At overlaps,
rows below the top one share the second row's color. Glow, halo, fill, and per-sample colors
require cached colors.

Trace width is limited to 64 CSS pixels.

## Fetch long histories in spans

Write a history too large to load at once as time tiles. A view then fetches only what it draws:

```sh
latkit tile history.latk -o history/
```

```ts
view.sources = [new Tiles('grid', 'history/frames.json')]; // in place of the dataset named grid
```

A time plot fetches tiles for its visible interval and resolution. A trace of `[x, y]` starts with
coarse tiles of both fields and requests finer buckets where the line needs them. Each bucket
records the order of its timestamps and which rows have gaps. Other marks fetch the frames around
`view.at`. While a tile loads, the view draws the range of the coarser tile that covers it. In Rust,
`Snapshot::to_tiles` writes a dataset as time tiles. [Views](views.md) covers a custom `fetch` and
`refresh()`.

## Record a live feed

Create a `TileWriter` from a dataset with rows and an axis. Each field joins on its first append.
Views can draw a batch as soon as `append` resolves, while the writer archives completed spans.

```ts
const writer = await TileWriter.create(grid, { store });
view.sources = [await writer.source()];
for await (const patch of results) await writer.append(patch);
await writer.finish();
await writer.destroy();
```

Append all rows of each named field at nondecreasing coordinates. Await each call. If pending
entries would exceed `maxPendingBytes`, the writer waits for the archive. `finish()` writes the
remaining spans and a `frames.json` for `Tiles`. The [store](reference/api.md#tilestore) must
accept repeated writes of identical bytes to the same path.

By default, a span holds 8 to 256 entries, targeting 1 MiB per field. Set `chunk` to use the
same size for all fields. Each field reserves one span per level, about 13 MiB for tables of
1,000 rows or more. If a new field fails with `limit`, increase `maxPendingBytes` or reduce
`chunk`.

A producer that only archives passes serialized base bytes to `create` and never calls `source()`
([loading without rendering](deploying.md#assets-and-workers)). Rendering bindings load only when a
source is attached, and live frames are encoded only when a view or an `update` listener needs
them. Views on one page share one source.

Writers on one JavaScript thread share 8 MiB for encoded archive spans, reserved in arrival order
and held until their store writes settle. A larger span, a checkpoint, or a final base snapshot
runs alone. They also share 16 MiB for staging input and 32 MiB of accepted batches kept for worker
recovery: keep a patch or typed array unchanged until its append settles. An oversized batch stages
alone. When a recovery journal fills, its writer checkpoints its accepted head and continues from
there. Each recording keeps its own `maxPendingBytes` for entries awaiting publication, and its
base or latest recovery checkpoint and latest durable frontier.

`TileStore.opfs(path)` opens a directory of the browser's origin private file system (OPFS) as a
store:

```ts
const store = await TileStore.opfs('runs/42');
const writer = await TileWriter.create(grid, { store });
```

A worker writes its files, so the page needs no writable streams. Safari before 26 has none, and
rewrites an index in place there.

If archiving fails, the writer emits `error` and retries on the next append. A recording has fixed
rows. Use a new recording name to change them.

## Join a field whose history is elsewhere

When a field's history lives elsewhere, such as on a results server, set a `chunk` and append the
end of that history as `frames`: for each level with entries, its last span, whole or partly full.
Views fetch the earlier spans from the store, also for timestamps before the field's first seek
anchor. If the handoff leaves out part of the history, the manifest leaves the field's value domain
unknown.

```ts
const chunk = 64;
const writer = await TileWriter.create(grid, { store, chunk });
// `angle` has 30,000 frames on the server. Level k holds one entry per 8^k frames.
const end = new Patch();
for (let level = 0; level <= 6; level++) {
  const entries = Math.floor(30_000 / 8 ** level);
  const first = Math.floor((entries - 1) / chunk) * chunk;
  if (entries) end.frames('Bus', 'angle', await entriesOf('angle', level, first, entries));
}
await writer.append(end);
```

`entriesOf` is the app's own read, returning a [`Run`](reference/api.md#run) for `Patch.frames()`.
The store answers `read` for each earlier span at `{recording}/{field}/{level}/{index}.latk`, where
`{field}` is the field's place in `writer.fields` and span `index` holds entries `index * chunk` up
to `(index + 1) * chunk`, as the bytes of `new Patch().frames(table, field, run)`. It may read them
from the server when a view asks.

From there the field takes appends like any other. Frames given again move it on: a field left for
a while skips the frames between, which the store answers too. A batch gives a field appends or
frames, not both.

## Follow a recording elsewhere

`append` resolves with the accepted cursor. Subscribe to `update` before the first batch to receive
prepared frames and durable publications, and send both through your transport. A reader opens the
recording's `live.json`, then applies the feed's updates after its cursor, in order:

```ts
writer.on('update', (update) => announce(update));
for await (const patch of results) await writer.append(patch);

const live = await Tiles.live('grid', '/runs/42/live.json');
view.sources = [live];
for await (const update of subscribe(live.cursor)) await live.apply(update);
```

Readers ignore duplicate updates. After a gap, replay from `live.cursor`. A publication may
precede its batches or cover only part of one. Retain updates after the cursor saved by
`writer.checkpoint()` for new readers. After the final publication, views can use the archive.

Above `maxPendingBytes`, a reader evicts the oldest archived entries that no view uses. Visible
entries stay in memory even above the limit. Seeking back fetches only the evicted spans.

For a network that only needs bus voltage, name the fields its feed carries:

```ts
writer.on('update', announce, { fields: [['Bus', 'voltage']] });
const network = await Tiles.live('grid', '/runs/42/live.json');
for await (const update of subscribe(network.cursor)) await network.apply(update);
```

Every batch advances the cursor, even when it changes only other fields. To change the filter,
call `on` again with the same listener. The next batch includes all unarchived entries for newly
added fields.

After a restart, call `TileWriter.resume('grid', store)` and replay the original patches after
the checkpoint cursor in order. If `finish()` had started, replay through the original end and
call `finish()` again. See the [index format](formats.md#live-recording-index).

## Stream

`patch.toBytes()` encodes a patch as one frame. Frames written back to back form a stream, which a
server in any language can write ([format](formats.md#bytes)). `Patch.stream` yields each patch as
soon as its last byte arrives:

```ts
for await (const patch of Patch.stream((await fetch('/feed')).body!)) grid.apply(patch);
```

`new Patch('grid')` names its dataset, and applying it to another dataset fails.
