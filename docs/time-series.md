# Time series and streaming

## Record over time

Start with the [three-bus dataset](data.md#write-a-dataset). Each frame gives three bus voltage magnitudes in per unit, in bus row order. `view.at` selects the time in seconds.

```ts
grid.axis('time', 's');
grid.append('Bus', [0, 1], { voltage: [1.02, 1.0, 0.98, 1.01, 0.99, 0.96] });
view.at = 0.5;
```

Pass a batch of timestamps as a `Float64Array` and its frame-major values in the same append.
Each call writes one operation. You can refill both buffers as soon as the call returns.

Use the sampled field `voltage` for the bus color or a plot trace. Marks interpolate between samples. Use `field('voltage').step()` to hold each value until the next sample. Use `grid.forget(t)` to discard older history as a stream grows.

To play the axis, give views a `Playhead`. Views that follow one show the same coordinate in the
same frame, and dragging the playhead line of any of them moves it:

```ts
import { Playhead } from 'latkit';

const playhead = new Playhead({ span: [0, 1] });
map.playhead = monitor.playhead = playhead;
playhead.on('at', (at) => (scrubber.value = String(at)));
playhead.on('playing', (playing) => (button.textContent = playing ? 'Pause' : 'Play'));
playhead.play(); // one axis unit per second
```

When a plot has more samples than pixels, each pixel column shows the minimum and maximum
for its interval. The recording stores these extrema in buckets of `8^k` frames at level `k`.

## Follow the data in a plot

A plot's camera says how its x range follows the coordinate the view shows, so a page moves
nothing per frame. A playhead that waits on the end of its span sits on the newest sample as
the span grows:

```ts
const playhead = new Playhead({ at: t0, span: [t0, t0], atEnd: 'wait' });
playhead.play();
monitor.playhead = playhead;
monitor.camera = { x: [-20, 0], follow: 'trail' }; // the last 20 seconds

grid.append('Bus', t, { voltage }); // as each batch arrives
playhead.span = [t0, t];
```

`trail` keeps the range's width and ends it at the coordinate. `grow` keeps its start, `page`
moves it a whole width at a time, and `center` centers it on the coordinate. Zooming keeps
following. Panning along x stops it.

A plot draws its traces whole, on both sides of the coordinate. With
`space: { plot: { ahead: false } }` it draws them only up to the coordinate, so a playhead that
crosses the plot draws them in from the left.

## Trace a change or another unit

A trace draws its field times a value plus a value. A number changes the unit, and a field of
the table gives each row its own:

```ts
marks: [
  { lines: buses, trace: field('voltage').mul(100) }, // per unit as percent
  { lines: buses, trace: field('voltage').sub(field('nominal')) }, // each row's change from its nominal
];
```

Writing another `nominal` moves the traces at once, with no new frame, and a plot without a
value range fits them again. The line, its hits, and the plot's fit all use the value drawn. A row
draws nothing where its value is missing.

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

## Color each sample

A color that maps a sampled field of the table, or `coordinate()`, through a colormap colors a
trace at each sample, and blends between samples as the line runs between them:

```ts
marks: [
  { lines: buses, trace: 'voltage', color: field('voltage').colormap('viridis') },
  { lines: buses, trace: 'voltage', color: field('loading').colormap('magma').domain('all') },
  { lines: buses, trace: 'voltage', color: coordinate().colormap('cividis') }, // earliest to latest
];
```

Elsewhere, `coordinate()` is the coordinate shown. Without a domain, the colormap spans the values
or coordinates the plot draws. A missing color sample takes the theme's `missing` color. A
different field that supplies the color needs frames at the trace's timestamps, and colors the
frames each pixel column draws. Where the timestamps differ, or a column spans enough frames to
draw buckets of them, the whole line takes the theme's `missing` color. A trace colored by its own
field keeps its sample colors at every detail level.

A fixed domain, or `'all'`, supports a different gain or offset for each row, read from fields
without frames, of the row or joined to it: `field('v').mul(field('base'))` with `'all'` spans every
row's values at its own base. With an automatically fitted domain, such an expression colors each row at the playhead.
Categorical maps also color whole rows.

`view.domains` holds the ends each mark's colormap spans, and the `domains` event reports each
change, so a page can label a colorbar of its own, or give another view the same domain:

```ts
view.on('domains', ([buses]) => (colorbar.domain = buses));
```

## Trace one field against another

`trace: [x, y]` draws one sampled field across the plot and another up it, through each row's
samples in the order they were recorded. A phasor's real and imaginary parts, from the earliest
sample to the latest:

```ts
marks: [
  { lines: buses, trace: ['vr', 'vi'], color: coordinate().colormap('cividis') },
  { vertices: buses, position: [field('vr'), field('vi')] }, // where each row is at the coordinate shown
];
```

Each side is a field times a value plus a value, and both need frames at matching timestamps, or
the line draws nothing. The x range shows values, so the plot has no playhead, follows no
coordinate, and every drag pans it. The line draws every sample, or with `ahead: false` those
up to the coordinate shown, and a fit frames the values it draws. Every line of such a plot traces
`[x, y]`, runs straight between samples, and fills nothing. It draws from its samples each frame,
rather than keeping what it drew as the next section describes. A hit on the line carries its
`sample`: the frame nearest it, and the coordinate and both values drawn at the hit, so where the
line crosses itself, each branch gives its own.

A bucket of frames that lie within a pixel each way, in every row, draws as one segment: the
diagonal of the box they lie in, from both fields' least to their greatest. A line that rests or
creeps costs a few segments, not one a frame. Past its budget, the line draws buckets that way
whatever they span. A color draws across each bucket from its least to its greatest too.

## What a plot draws each frame

A plot keeps each trace mark's rows as it drew them, in a texture the size of the view, and draws
only the pixel columns that changed: those a sliding range brings into view, and those where new
frames arrived. A frame of a live monitor costs the newest few columns of every row, however long
the range is.

A new scale, value range, or size draws every column again, and so does a change to a row's
width, dash, or visibility. Up to `gpu.budget.drawPerFrame` segments, 250,000 unless set, that
happens within the frame. Past it, the plot shows the traces it has, stretched to the new range,
and draws the newest columns first over the next frames, 32 at most. `view.done()` resolves
once every column is drawn, and a frame drawn for a picture or a video always draws them all.
Raise the budget on a fast GPU to redraw at once, and lower it where frames run long.

A plot never shows less than it did while it has more to draw. A trace that replaces another, in
a new scene or from a new source, shows the traces before it until its own draw whole, and so
does one whose data is on its way: a dataset a source has yet to deliver, or time tiles still
loading.

One signal says when a view shows all it was asked to. `view.complete` is true, and
`view.done()` resolves, once nothing in `view.waiting` is left, whatever the view waited on: a
new scene, a source's data, tiles, a recording's spans, or its own drawing. An app that holds
something back until the view catches up, such as a playhead, waits on that and not on its own
appends or fetches.

A new color draws every column again too, unless the mark's color reads what moves on its own:
a sampled field at the coordinate shown, the clock, or the selection. Such a mark keeps which
rows cover each pixel in place of their colors, and colors them as it shows them, so moving the playhead across a
plot colored by the value shown costs a screen of pixels. Where more than two of its traces cover
one pixel, those beneath the top one show in the color of the row just beneath it. A mark with a
glow, a halo, or a fill, or one that colors each sample, keeps its colors. A mark that keeps rows
colors them from what its rows hold, so it shows nothing while a trace replaces it or its data is
on its way.

A trace strokes at most 64 CSS pixels wide.

## Fetch long histories in spans

Write a history too large to load at once as time tiles. A view then fetches only what it draws:

```sh
latkit tile history.latk -o history/
```

```ts
view.sources = [new Tiles('grid', 'history/frames.json')]; // in place of the dataset named grid
```

A time plot fetches tiles for its visible interval and resolution. A trace of `[x, y]` starts with coarse tiles from both fields and requests finer buckets where the line needs them. Each bucket records the order of its timestamps and which rows contain gaps. Other marks fetch the frames
around `view.at`. While a tile loads, the view draws the coarser tile that covers it.

In Rust, `Snapshot::to_tiles` writes a dataset as time tiles. Supply `{ fetch }` to the `Tiles`
constructor to read tiles from a custom server. `tiles.refresh()` fetches the index again: one
that changed starts over.

## Record a live feed

A `TileWriter` records batches of appends. Its views draw each batch as it arrives. In the
background, each span the batches complete is archived to a store, which frees its memory, and
views fetch it again when they need it. Start from a dataset with the rows and the axis. A sampled
field joins the recording with its first append:

```ts
const writer = await TileWriter.create(grid, { store });
view.sources = [await writer.source()];
for await (const patch of results) await writer.append(patch);
await writer.finish();
writer.destroy();
```

Each batch appends every row of the fields it names, at coordinates that do not decrease. Await
each append before the next: it resolves once views can draw the batch, and waits for the archive
only when the entries not yet archived would pass `maxPendingBytes`. `finish()` archives the rest
and writes a `frames.json` that `Tiles` read. The [store](reference/api.md#tilestore) writes files
under the recording's directory, each path once with the same bytes, and must accept the same
bytes written twice.

A field's spans hold the most entries, from 8 to 256, that keep one span of its frames under
1 MiB. `chunk` sets one size for every field. When a field joins, it reserves one span of every
level within `maxPendingBytes`, about 13 MiB for a table of a thousand rows or more. An append of
a field that finds no room fails as `limit`: to record more fields, raise `maxPendingBytes` or
lower `chunk`.

An archive-only producer can pass a serialized base dataset to `create` and omit `source()`.
Rendering bindings load when a source is attached. The producer encodes live frames only when
a view or an update subscriber needs them. Multiple views on a page share the same source.

Writers on one JavaScript thread share an 8 MiB allowance for encoded archive span groups.
They reserve capacity in arrival order and hold it until their store writes settle. A single
larger span runs alone. Checkpoints and final base snapshots also run alone because their
encoded size depends on the static dataset. Each recording keeps its own `maxPendingBytes`
allowance for sampled entries awaiting publication.

Writers also share 16 MiB for staging input and 32 MiB for accepted batches kept for worker
recovery. Keep a patch or typed array unchanged until its append settles. An oversized batch
can stage alone. When a recovery journal fills, its writer captures its accepted head and
continues from that checkpoint. Each active recording also retains its own base or latest
recovery checkpoint, unpublished entries and latest durable frontier.

`TileStore.opfs(path)` opens a directory of the browser's origin private file system (OPFS) as a
store:

```ts
const store = await TileStore.opfs('runs/42');
const writer = await TileWriter.create(grid, { store });
```

A worker writes its files, so it needs no writable streams on the page. Safari before 26 has
none, and rewrites an index in place there.

Archiving that fails emits `error`, and the next append archives again. A new recording takes a
new name: the rows of one never change.

## Join a field whose history is elsewhere

A field need not be recorded from its first frame. When its history lives elsewhere, such as on a
results server, set a `chunk` and append the end of that history as `frames`: for each level
that has entries, its last span, whole or partly full. A view fetches the spans before those from
the store, including when a timestamp falls before the first seek anchor supplied by the field.
If the handoff omits part of the history, the manifest leaves the whole-field value domain unknown.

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

`entriesOf` is the app's own read. It returns a [`Run`](reference/api.md#run) for `Patch.frames()`.
The store answers `read` for each span before those, at
`{recording}/{field}/{level}/{index}.latk`: `{field}` is the field's place in `writer.fields`,
and span `index` holds entries `index * chunk` up to `(index + 1) * chunk`, as the bytes of
`new Patch().frames(table, field, run)`. It may read them from the server when a view asks.

From there the field takes appends like any other. Frames given again move it on: a field left
for a while skips the frames between, which the store answers too. A batch gives a field appends
or frames, not both.

## Follow a recording elsewhere

`append` resolves with the accepted cursor. Subscribe to `update` before producing the first
batch to receive prepared frames and durable publications. Send both through your transport. A reader opens the recording's `live.json`, then
takes the feed's updates after its cursor, in order:

```ts
writer.on('update', (update) => announce(update));
for await (const patch of results) await writer.append(patch);

const live = await Tiles.live('grid', '/runs/42/live.json');
view.sources = [live];
for await (const update of subscribe(live.cursor)) await live.apply(update);
```

An update a reader already took does nothing. After a gap, replay from its cursor. A
publication may arrive before the batches it covers. A reader installs the prepared frames directly. Its views can draw the archive after the final publication. New readers open
the checkpoint written by `writer.checkpoint()`, so the feed may forget the batches before it.
A publication can cover only part of its batch, so keep replaying from the checkpoint's cursor.

A reader keeps the entries a publication archives while they fit within `maxPendingBytes`, and
releases the earliest first. A view that seeks back, was hidden, or opens later reads those from
memory. It fetches only the spans the reader released.

For a network that only needs bus voltage, name the fields its feed carries:

```ts
writer.on('update', announce, { fields: [['Bus', 'voltage']] });
const network = await Tiles.live('grid', '/runs/42/live.json');
for await (const update of subscribe(network.cursor)) await network.apply(update);
```

Each feed advances the recording's global cursor even when a batch changes other fields. A reader
opens a checkpoint, which holds every field, and keeps the fields its feed carries. To change a
feed's fields, call `on` again with the same listener. Its next batch carries all that is not yet
archived of each field added, so its readers go on from their cursors.

After a restart, `TileWriter.resume('grid', store)` opens the last checkpoint. Replay the original producer patches
after its cursor, in order, then go on. A recording whose `finish()` began takes the
batches up to its end again, then only `finish()`. See the
[index format](formats.md#live-recording-index).

## Stream

`patch.toBytes()` encodes a patch as one frame. Frames written back to back form a stream, which a
server in any language can write ([format](formats.md#bytes)). `Patch.stream` yields each patch as soon as
its last byte arrives:

```ts
for await (const patch of Patch.stream((await fetch('/feed')).body!)) grid.apply(patch);
```

`new Patch('grid')` names its dataset, and applying it to another dataset fails.
