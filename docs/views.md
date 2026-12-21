# Views and interaction

`View.create(canvas, scene)` draws a scene on a `<canvas>` and fits everything in view once it
draws. Several views can share a canvas. Each takes a region, `[x, y, width, height]` in fractions
of the canvas, and pointer, wheel, and key input goes to the view under the pointer:

```ts
const map = await View.create(canvas, mapScene, { region: [0, 0, 1, 0.7] });
const plot = await View.create(canvas, plotScene, { region: [0, 0.7, 1, 0.3] });
```

A view with a `null` canvas draws only into [pictures](pictures-and-video.md). Views draw with the
first `Gpu` created, and `View.create` creates one if there is none. Create a `Gpu` first to set its
[budget](#memory), or create another for views that should not share its memory, and pass it as
`gpu`.

A view follows changes to each `Data`. Assign more datasets to `view.sources`, or replace a
source with another of the same name. Use a `Snapshot` to show a fixed version, and
[`Tiles`](reference/api.md#tiles) for [time](time-series.md#fetch-long-histories-in-spans) or
vector tiles.

`tiles.describe()` returns the attribution and layer descriptions. Pass `{ fetch }` to read tiles
from a custom server, and call `refresh()` to fetch the index again when the files change: an index
that changed starts over. Views that share a `Tiles` object reuse its cached tiles.

After device loss, latkit requests a new GPU when the page returns to the foreground. Views keep
their state, listeners, and pending captures.

The [WECC240 recording](examples/wecc.md) uses one time coordinate for a map and two plots.

## Camera

```ts
view.fit(); // everything drawn, as a new view does
view.fit({ rows: [{ data: 'grid', table: 'Bus', ids: [101, 102] }] });
const framed = await view.fit({ tables: [grid.table('Bus')] }); // the camera, or null if replaced
view.camera = { pitch: 45 }; // a partial camera keeps the rest
view.fly({ center: [-97.7, 30.3], zoom: 8, pitch: 40, bearing: 0 }); // ease there
view.camera = { x: [0, 60], y: null }; // a plot's camera: the axis range, values fitted
view.insets = [48, 0, 0, 320]; // CSS pixels kept clear: top, right, bottom, left
view.orbit = 6; // degrees a second
view.on('area', ([x, y, width, height]) => place(timeline, x, width)); // where marks draw
```

A camera's center is a point on the ground. Gestures move the camera about the ground under
the pointer: a drag takes it along, and a turn or a zoom leaves it where it is.

On a flat map, gestures pan until the world's edge reaches the middle of the view. On the earth
they zoom out until the world, or the globe, spans a third of the view. After a fit, they zoom out
three more levels and pan one fitted width or height. A gesture slows into these limits, while
`view.camera` and `view.fly` go where they are told. `controls.reach` changes the limits:
`{ reach: { zoomIn: 8 } }` allows eight levels of zooming in, and `{ reach: 'space' }` keeps only
the limits of the space.

A fit waits for row positions and excludes vector tiles. Tile requests start once the camera
is set. A tile-only view uses the default camera. Use `await view.framed()` to wait for the
first fit. Earth views fit at most to street scale.

On a time plot, drag the playhead line or click the plot to set `at`. Drag elsewhere to pan
by default. Parametric plots have no playhead line.

## Events

Intent events (`click`, `open`, `menu`, `drag`, `connect`, `delete`) fire once per action, in the
order the user acted. Change events (`hovered`, `selection`, `camera`, `at`, `waiting`,
`failures`) carry the latest state, which the property of the same name also holds. Setting a
property fires no event. An `error` event means the view can't draw. A `menu` event lists the
rows under the pointer. From the menu key or Shift+F10 it lists the row the keys point at, or no
row: offer the actions for `view.selection` then.

```ts
view.on('click', ({ hit }) => console.log(hit.row, hit.point));
view.on('drag', ({ patch }) => patch && grid.apply(patch)); // the dragged row's new place
view.on('selection', ({ rows }) => inspect(rows));
view.on('failures', (failures) => show(failures.map((f) => `${f.path}: ${f.message}`)));
view.on('error', (error) => console.error(error.code, error.message));
```

The backdrop, guides, and marks appear as their pipelines become ready. `view.waiting` lists
pending work, including data, tiles, and drawing. `view.complete` is true when that list is
empty. Use `await view.done()` to wait for a complete frame.

Views share their selection and hover through these events, and their time through one
[playhead](time-series.md). In every view, the rows one reference from a selected or hovered row,
such as the machines of a selected bus, draw on top. A selection keeps them bright while the rest
dim, and `related()` styles them:

```ts
for (const [from, to] of [
  [map, monitor],
  [monitor, map],
]) {
  from.on('selection', ({ rows }) => (to.selection = rows));
  from.on('hovered', ({ hit }) => (to.hovered = hit?.row ?? null));
}
map.playhead = monitor.playhead = playhead;
```

## Rows

A row is `{ data, table, id }`, and a set of rows in one table `{ data, table, ids }`:

```ts
view.selection = [{ data: 'grid', table: 'Bus', ids: [101, 102] }];
const joined = view.neighbors({ data: 'grid', table: 'Bus', id: 101 }); // across edges and nets
const hits = await view.pick([x, y], { radius: 8 }); // rows within 8 CSS pixels, nearest first
const at = await view.screenOf({ data: 'grid', table: 'Bus', id: 101 }); // [x, y] on screen, or null
```

If no mark accepts picks, `pick()` returns an empty list. `screenOf()` returns `null` for an undrawn row.

## Layouts into data

`view.arrange()` repositions vertices that have no position. Pass `'all'` to reposition
every vertex. Apply the returned patches to save the new positions in each dataset:

```ts
for (const patch of await view.arrange()) if (patch.data === grid.name) grid.apply(patch);
```

## Memory

`gpu.budget = { bytes, uploadPerFrame, drawPerFrame, tiles }` caps the GPU memory that data uses,
the bytes uploaded per frame, the [trace segments](time-series.md#what-a-plot-draws-each-frame) a
plot draws per frame, and the memory for fetched tiles. [Budget](reference/types.md#budget) gives
each default. Set it before data draws, with `Gpu.shared({ budget })` or `Gpu.create({ budget })`
before any view. Reading `gpu.budget` gives every option as the GPU uses it.

All views of one GPU share the budget: a view that needs less than an even split gets all it needs,
and the others divide the rest. A table too large for its view's share is split into pages, and the
view draws only the pages on screen. A patch re-evaluates only the pages it wrote. GPU memory that
latkit replaces, or that a closed view or a finished picture leaves behind, is freed by the next
frame.

`view.stats`, `gpu.work`, `gpu.resident`, and `gpu.uploading` report what the views draw and what
work the GPU did. To drive frames yourself in a test or benchmark, call `gpu.step(now)` and wait on
`gpu.landed()` between frames.
