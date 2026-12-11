# Scene and result types

Scene options, expressions, and the values latkit returns. The npm types use the same schema.

## Scenes

A scene: its space, how it responds to input, and how it is laid out.

(scene)=

### `Scene`

{.signature}
`interface Scene`

A space and its marks, in drawing order. A scene also sets layout, style, and input controls.

JSON uses camelCase field names. A mark draws a local table such as `{"vertices": "Bus"}` or a
table in a named dataset, such as `{"vertices": ["grid", "Bus"]}`. A view ignores invalid
options and lists them in `failures`.

{#scene-space .member}
**`space`**`:` [`Space`](#space) [¶](#scene-space){.headerlink}
: The coordinate space for mark positions.

{#scene-tables .member}
**`tables`**`?: { [name: string]:` [`LocalTable`](#localtable) `}` [¶](#scene-tables){.headerlink}
: Static tables owned by this scene. A mark draws one by its bare table name.

  {#scene-tables-name-string .member}
  **`[name: string]`**`:` [`LocalTable`](#localtable) [¶](#scene-tables-name-string){.headerlink}
  : The rows and fields of this table.

{#scene-marks .member}
**`marks`**`?:` [`Mark`](#mark)`[]` [¶](#scene-marks){.headerlink}
: Marks in drawing order, from back to front.

{#scene-layout .member}
**`layout`**`?:` [`Layout`](#layout) [¶](#scene-layout){.headerlink}
: Layout for vertices without positions on a plane or the earth. Defaults to `none`.

{#scene-theme .member}
**`theme`**`?:` [`Theme`](#theme) [¶](#scene-theme){.headerlink}
: Default colors and sizes, and the look of text, focus, and each space. Defaults to `dark`. A
  mark's own `theme` changes it for that mark.

{#scene-controls .member}
**`controls`**`?:` [`Controls`](#controls) [¶](#scene-controls){.headerlink}
: How the view responds to the pointer and keyboard.

{#scene-ease .member}
**`ease`**`?: number` [¶](#scene-ease){.headerlink}
: Animation duration in seconds for scene and data changes. Defaults to 0.3. Use 0 to disable.

{#scene-title .member}
**`title`**`?:` [`Title`](#title) `| null` [¶](#scene-title){.headerlink}
: Title text or title options.

(localtable)=

### `LocalTable`

{.signature}
`interface LocalTable`

One inline table. File slices belong to external datasets loaded through a host.

{#localtable-ids .member}
**`ids`**`?:` [`RowIds`](#rowids) `| null` [¶](#localtable-ids){.headerlink}
: Row ids. Omit to number rows from zero.

{#localtable-fields .member}
**`fields`**`?:` [`Fields`](#fields) [¶](#localtable-fields){.headerlink}
: Columns of values or references, one entry per row.

(title)=

### `Title`

{.signature}
`type Title = string | { … }`

A scene's title: its text, or options with its text, a subtitle, and a place.

{#title-text .member}
**`text`**`: string` [¶](#title-text){.headerlink}
: The title, in the theme's text color and font, 1.75 times its size.

{#title-subtitle .member}
**`subtitle`**`?: string | null` [¶](#title-subtitle){.headerlink}
: A line under the title, fainter and 1.1 times the theme's text size.

{#title-place .member}
**`place`**`?:` [`Place`](#place) `| null` [¶](#title-place){.headerlink}
: Where the title sits. Defaults to `top` on a plot and `top-left` elsewhere.

(place)=

### `Place`

{.signature}
`type Place = 'top' | 'right' | 'bottom' | 'left' | 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right'`

Where a title or legend sits, or a label beside its row. For a title or legend, a side (`top`,
`right`, `bottom`, or `left`) takes room from the marks, which stay clear of it, and a corner
sits over the marks, on a backdrop of the theme's background. Either way, the pointer reaches no
row under it. A title and legends in one place stack in scene order, the title first. A label
sits outside its row: centered on a side, or set diagonally out from a corner.

{#place-top .member}
**`'top'`** [¶](#place-top){.headerlink}
: Above the marks.

{#place-right .member}
**`'right'`** [¶](#place-right){.headerlink}
: Right of the marks.

{#place-bottom .member}
**`'bottom'`** [¶](#place-bottom){.headerlink}
: Below the marks.

{#place-left .member}
**`'left'`** [¶](#place-left){.headerlink}
: Left of the marks.

{#place-top-left .member}
**`'top-left'`** [¶](#place-top-left){.headerlink}
: Over the marks, at the top left.

{#place-top-right .member}
**`'top-right'`** [¶](#place-top-right){.headerlink}
: Over the marks, at the top right.

{#place-bottom-left .member}
**`'bottom-left'`** [¶](#place-bottom-left){.headerlink}
: Over the marks, at the bottom left.

{#place-bottom-right .member}
**`'bottom-right'`** [¶](#place-bottom-right){.headerlink}
: Over the marks, at the bottom right.

(space)=

### `Space`

{.signature}
`type Space = 'plane' | 'earth' | 'plot' | { earth:` [`Earth`](#earth) `} | { plane:` [`Plane`](#plane) `} | { plot:` [`Plot`](#plot) `}`

The coordinate space of a scene's positions: a name, or `{ plane | earth | plot: options }`.

{#space-earth .member}
`{` **`earth`**`:` [`Earth`](#earth) `}` [¶](#space-earth){.headerlink}
: Longitude and latitude in degrees, on a flat map or a globe.

{#space-plane .member}
`{` **`plane`**`:` [`Plane`](#plane) `}` [¶](#space-plane){.headerlink}
: Plane units, with elevation. The camera can turn and tilt.

{#space-plot .member}
`{` **`plot`**`:` [`Plot`](#plot) `}` [¶](#space-plot){.headerlink}
: The data's axis horizontally and values vertically.

(plane)=

### `Plane`

{.signature}
`interface Plane`

A plane: positions are in plane units.

{#plane-grid .member}
**`grid`**`?:` [`Grid`](#grid) [¶](#plane-grid){.headerlink}
: The grid on the ground under the marks. Defaults to lines.

{#plane-y .member}
**`y`**`?:` [`Vertical`](#vertical) [¶](#plane-y){.headerlink}
: Which way y grows on screen with the camera's bearing at 0. Defaults to `up`. `down` suits
  positions drafted on a screen or a page, which then need no flipping.

(vertical)=

### `Vertical`

{.signature}
`type Vertical = 'up' | 'down'`

Which way a plane's y grows on screen.

{#vertical-up .member}
**`'up'`** [¶](#vertical-up){.headerlink}
: Toward the top, as on a graph.

{#vertical-down .member}
**`'down'`** [¶](#vertical-down){.headerlink}
: Toward the bottom, as on a screen or a page.

(earth)=

### `Earth`

{.signature}
`interface Earth`

The earth: positions are longitude and latitude in degrees. The ground uses the theme's `earth`
colors.

A flat map shows the world once. Its ground ends at the antimeridian and at Web Mercator's
latitude limit, and the background shows past it. The camera's center stays on the world, so the
world's edge can come as far as the middle of the view. On a globe, longitude wraps. Gestures
zoom out until the world, or the globe, spans a third of the view's shorter side.

{#earth-projection .member}
**`projection`**`?:` [`Projection`](#projection) [¶](#earth-projection){.headerlink}
: A flat web mercator map (`mercator`) or a globe (`globe`). Defaults to `mercator`. Switching it
  compiles, decodes, and fades nothing.

{#earth-grid .member}
**`grid`**`?:` [`Grid`](#grid) [¶](#earth-grid){.headerlink}
: The grid of longitude and latitude on the ground. Defaults to lines.

{#earth-daylight .member}
**`daylight`**`?: number | null` [¶](#earth-daylight){.headerlink}
: Lights the earth by the sun's position this many seconds after the Unix epoch, plus the view's
  axis coordinate when it has one. The night side darkens the ground and everything on it, down to
  the theme's `earth.night` brightness. The sun moves in steps of 4 seconds, too small to see.
  When unset, the earth is lit evenly.

{#earth-atmosphere .member}
**`atmosphere`**`?: boolean` [¶](#earth-atmosphere){.headerlink}
: Whether air glows around the globe, in the theme's `earth.atmosphere` color, brighter on the day
  side. Defaults to `false`.

(projection)=

### `Projection`

{.signature}
`type Projection = 'mercator' | 'globe'`

How the earth is projected.

{#projection-mercator .member}
**`'mercator'`** [¶](#projection-mercator){.headerlink}
: Web mercator.

{#projection-globe .member}
**`'globe'`** [¶](#projection-globe){.headerlink}
: A sphere.

(plot)=

### `Plot`

{.signature}
`interface Plot`

A plot: x is the data's axis, y the values.

{#plot-x .member}
**`x`**`?:` [`Axis`](#axis) [¶](#plot-x){.headerlink}
: The horizontal axis.

{#plot-y .member}
**`y`**`?:` [`Axis`](#axis) [¶](#plot-y){.headerlink}
: The vertical axis.

{#plot-ahead .member}
**`ahead`**`?: boolean` [¶](#plot-ahead){.headerlink}
: Whether marks draw ahead of the view's axis coordinate, to its right. Defaults to `true`. With
  `false` they draw only up to it, so a playhead that moves across the plot draws them in from the
  left. Lines that trace `[x, y]` draw only their samples up to it.

(axis)=

### `Axis`

{.signature}
`interface Axis`

A plot axis.

{#axis-label .member}
**`label`**`?: string | null` [¶](#axis-label){.headerlink}
: The axis title.

{#axis-grid .member}
**`grid`**`?: boolean` [¶](#axis-grid){.headerlink}
: Whether grid lines cross the plot at the ticks. Defaults to `true`.

{#axis-hidden .member}
**`hidden`**`?: boolean` [¶](#axis-hidden){.headerlink}
: Whether the axis is hidden. Defaults to `false`.

{#axis-ticks .member}
**`ticks`**`?:` [`Tick`](#tick)`[] | null` [¶](#axis-ticks){.headerlink}
: Tick positions, each a value or `[value, label]`. A tick without a label shows its value. When
  unset, ticks fall at round values.

{#axis-format .member}
**`format`**`?:` [`Format`](#format) [¶](#axis-format){.headerlink}
: How tick values are formatted. Defaults to `auto`.

{#axis-precision .member}
**`precision`**`?: number | null` [¶](#axis-precision){.headerlink}
: Decimal places of fixed values, or of the significand in scientific and engineering formats. At
  most 15. When unset, as many as the tick step needs.

{#axis-unit .member}
**`unit`**`?: string | null` [¶](#axis-unit){.headerlink}
: Text written after the last tick's value, such as `" s"` or `"%"`, so the axis needs no title.

{#axis-minspan .member}
**`minSpan`**`?: number | null` [¶](#axis-minspan){.headerlink}
: The least range a fit shows on the axis, centered on what it fits, so a steady signal draws flat
  instead of filling the plot with its noise: `0.1` shows a steady `1.0` as `0.95` to `1.05`. When
  unset, a fit shows what it fits.

(tick)=

### `Tick`

{.signature}
`type Tick = number | [number, string | null]`

A tick in JSON: a value, or `[value, label]`.

(format)=

### `Format`

{.signature}
`type Format = 'auto' | 'fixed' | 'scientific' | 'engineering'`

How an axis writes its tick values, or a label its number.

{#format-auto .member}
**`'auto'`** [¶](#format-auto){.headerlink}
: Fixed decimals, scientific past a million or below a ten-thousandth.

{#format-fixed .member}
**`'fixed'`** [¶](#format-fixed){.headerlink}
: Fixed decimals: `1500.0`.

{#format-scientific .member}
**`'scientific'`** [¶](#format-scientific){.headerlink}
: A significand and a power of ten: `1.5e3`.

{#format-engineering .member}
**`'engineering'`** [¶](#format-engineering){.headerlink}
: A significand and a power of ten that is a multiple of three: `1.5e3`, `150e-6`.

(grid)=

### `Grid`

{.signature}
`type Grid = 'off' | 'lines' | 'dots' | { lines: { … } } | { dots: { … } }`

The grid on the ground of a plane or the earth, under the marks: `"off"`, `"lines"`, `"dots"`,
or `{ lines | dots: { step } }`. It draws in the theme's `grid` look.

Lines lie at multiples of a step, in position units (degrees of longitude and latitude on the
earth). The camera's zoom alone picks the step: the finest that keeps lines the theme's
`grid.spacing` apart on screen, of `step` doubled, or on the earth of 90° halved, none finer
than `step`. Each step is twice the one before, so a finer step fades in between the lines of
the coarser. Turning or tilting the view moves no line, and lines run on to the horizon.

{#grid-lines .member}
`{` **`lines`**`: { step?: number | null } }` [¶](#grid-lines){.headerlink}
: Lines along both axes.

  {#grid-lines-step .member}
  **`step`**`?: number | null` [¶](#grid-lines-step){.headerlink}
  : No step between lines is finer. Defaults to 10 on a plane and to 0.01° on the earth.

{#grid-dots .member}
`{` **`dots`**`: { step?: number | null } }` [¶](#grid-dots){.headerlink}
: Dots where lines would cross.

  {#grid-dots-step .member}
  **`step`**`?: number | null` [¶](#grid-dots-step){.headerlink}
  : No step between dots is finer. Defaults to 10 on a plane and to 0.01° on the earth.

(controls)=

### `Controls`

{.signature}
`type Controls = 'none' | 'inspect' | { … }`

How a view responds to the pointer and keyboard, and how much it animates on its own: a preset
(`"none"` or `"inspect"`), or options that change the defaults. Each mark sets whether its own
rows pick, select, and drag. These options control the view itself.

{#controls-gestures .member}
**`gestures`**`?:` [`Gestures`](#gestures) [¶](#controls-gestures){.headerlink}
: What each input does, as in `{ "shift+primary": "box", "wheel": "pan" }`. Each key names an
  input after any modifier keys held with it (`shift+`, `control+`, `alt+`, `meta+`), and each
  value is the [`Action`](#action) it takes. Each key given replaces its default, and `none` turns the input
  off. An input held with modifier keys no key names takes the action of the input alone.

  The inputs are a drag with the `primary`, `secondary`, or `middle` button (a finger drags as
  `primary`), the `wheel`, and two fingers that `pinch` (spread or close), `twist` (turn about
  each other), or `slide` (move together). A drag can `pan`, `turn`, `tilt`, `box`, `zoomBox`, or
  `connect`. The wheel can `zoom`, `pan`, `turn`, or `tilt`. A pinch can `zoom`, a twist can
  `turn`, and a slide can `pan` or `tilt`.

  Defaults: `primary` and `middle` pan, `shift+primary` and `secondary` turn, `wheel` and `pinch`
  zoom, and `slide` pans. Whatever the input, a drag that starts on a row of a draggable mark
  drags the row, unless the input turns, tilts, or draws a box.

  On a plot that shows an axis coordinate, a `primary` drag that starts on its playhead line moves
  the line, and a click elsewhere moves it there, each reported as a `'at'` event.

  Every camera move is about the ground under the pointer, or between two fingers: a pan takes it
  along, and a turn, a tilt, and a zoom leave it where it is. A released drag or pinch coasts, and
  a finger left down after a pinch pans on. A browser sends a trackpad pinch as the wheel with
  Control held, which then zooms as far as the fingers spread.

{#controls-keyboard .member}
**`keyboard`**`?: boolean` [¶](#controls-keyboard){.headerlink}
: Whether the keyboard controls the view. Defaults to `true`. Tab steps to the row nearest the
  view's center, and the next Tab or Shift+Tab leaves the view, so it is one stop in the page's
  tab order. Arrow keys step to the nearest row in their direction. Enter opens the row stepped
  to, Space selects it, and Escape stops stepping. With no row stepped to, arrow keys pan
  (Shift+arrows turn), `+` and `-` zoom, Home fits everything, and Escape clears the selection.
  The keys pan, turn, and zoom only if some input in `gestures` does.

{#controls-hover .member}
**`hover`**`?: boolean` [¶](#controls-hover){.headerlink}
: Whether the hovered row glows and a hovered vertex sized in CSS pixels grows. Defaults to
  `true`. Hover is tracked either way: a `'hovered'` event still fires and `hovered` still returns
  the row.

{#controls-pickradius .member}
**`pickRadius`**`?: number` [¶](#controls-pickradius){.headerlink}
: How far a row can be from the pointer and still be picked, in CSS pixels. Touch adds 8. Defaults
  to 6.

{#controls-delete .member}
**`delete`**`?: boolean` [¶](#controls-delete){.headerlink}
: Whether Delete and Backspace report the selection as a `'delete'` event. Defaults to `false`.

{#controls-cycle .member}
**`cycle`**`?: boolean` [¶](#controls-cycle){.headerlink}
: Whether clicking again at the same point, with the camera unmoved, selects the next row under
  the pointer, nearest first. This lets overlapping rows each be selected. Defaults to `false`.

{#controls-press .member}
**`press`**`?: number` [¶](#controls-press){.headerlink}
: How many seconds a touch or pen must hold still to request a menu (a `'menu'` event), like the
  secondary button. 0 turns this off. Defaults to 0.5.

{#controls-motion .member}
**`motion`**`?:` [`Motion`](#motion) [¶](#controls-motion){.headerlink}
: How much the view animates on its own: eases, camera flights, coasting, orbits, comets, and
  options that read `elapsed`. `full` animates everything, `system` follows the user's
  reduced-motion setting, and `reduced` animates only motion the user drives. Defaults to `full`.

{#controls-fps .member}
**`fps`**`?: number` [¶](#controls-fps){.headerlink}
: The most frames a second a view in a canvas draws while the only thing moving is the shown
  coordinate, as a playhead plays, or motion that never settles: comets, an orbit, and options
  that read `elapsed`. Any other change draws on the next display frame, and that motion with it.
  Lower it to spend less GPU time and send fewer frames to a remote screen. Defaults to 60.

{#controls-reach .member}
**`reach`**`?:` [`Reach`](#reach) [¶](#controls-reach){.headerlink}
: How far gestures take the camera from what fits have framed. Defaults to `fit`.

(gestures)=

### `Gestures`

{.signature}
`type Gestures = { [name: string]:` [`Action`](#action) `}`

What each input does, by the input and the modifier keys held with it. See [`controls.gestures`](#controls-gestures).

(action)=

### `Action`

{.signature}
`type Action = 'pan' | 'turn' | 'tilt' | 'zoom' | 'box' | 'zoomBox' | 'connect' | 'none'`

What an input does. See [`controls.gestures`](#controls-gestures).

{#action-pan .member}
**`'pan'`** [¶](#action-pan){.headerlink}
: Moves the camera with the pointer.

{#action-turn .member}
**`'turn'`** [¶](#action-turn){.headerlink}
: Turns a map or plane about the point pressed, and tilts it. Where the camera cannot turn, on a
  plot, it pans instead.

{#action-tilt .member}
**`'tilt'`** [¶](#action-tilt){.headerlink}
: Tilts a map or plane about the point pressed, keeping its bearing. Where the camera cannot turn,
  it pans instead.

{#action-zoom .member}
**`'zoom'`** [¶](#action-zoom){.headerlink}
: Zooms about the pointer.

{#action-box .member}
**`'box'`** [¶](#action-box){.headerlink}
: Selects the rows inside the box dragged, whatever lies under the press.

{#action-zoombox .member}
**`'zoomBox'`** [¶](#action-zoombox){.headerlink}
: Zooms to frame the box dragged, whatever lies under the press.

{#action-connect .member}
**`'connect'`** [¶](#action-connect){.headerlink}
: Draws a connection from the vertex pressed, or drags an edge's end off its vertex, reported as a
  `'connect'` event. Once any input connects, a drag from an edge's end connects whatever its
  input. Elsewhere it pans.

{#action-none .member}
**`'none'`** [¶](#action-none){.headerlink}
: Nothing.

(motion)=

### `Motion`

{.signature}
`type Motion = 'system' | 'full' | 'reduced'`

How much a view animates on its own.

{#motion-system .member}
**`'system'`** [¶](#motion-system){.headerlink}
: Follows the system setting: reduced when the user has asked their system for less motion.

{#motion-full .member}
**`'full'`** [¶](#motion-full){.headerlink}
: All motion.

{#motion-reduced .member}
**`'reduced'`** [¶](#motion-reduced){.headerlink}
: Only motion the user drives: changes apply at once, flights jump, nothing coasts or orbits, and
  comets and options that read `elapsed` stay still.

(reach)=

### `Reach`

{.signature}
`type Reach = 'fit' | 'space' | { … }`

How far gestures take a map camera from the box fits have framed: a preset (`"fit"` or
`"space"`), or options that change `fit`. `fit` keeps the camera near that box, and `space` sets
no limit of its own. The space's limits always hold, as [`Earth`](#earth) describes, and a zoom never
passes level 24.

A gesture slows into a limit and never passes it. The limits bind only gestures: a camera that
is set, flown, or fitted goes where it is told, and a gesture then only brings it back.

The box is what the last fit to everything framed, grown by any rows fitted since.

{#reach-zoomout .member}
**`zoomOut`**`?: number | null` [¶](#reach-zoomout){.headerlink}
: How many zoom levels the camera may zoom out past the widest fit. `null` sets no limit. Defaults
  to 3.

{#reach-zoomin .member}
**`zoomIn`**`?: number | null` [¶](#reach-zoomin){.headerlink}
: How many zoom levels the camera may zoom in past the closest fit. `null` sets no limit. Defaults
  to `null`: how far in a view needs to go depends on how close its rows lie, not on how far they
  spread.

{#reach-pan .member}
**`pan`**`?: number | null` [¶](#reach-pan){.headerlink}
: How far the center may stray from the box, in sizes of the box, or of half the view at the
  widest fit's zoom when the box is smaller. `null` sets no limit. Defaults to 1.

(layout)=

### `Layout`

{.signature}
`type Layout = 'none' | 'stress' | 'layered' | { stress:` [`Stress`](#stress) `} | { layered:` [`Layered`](#layered) `}`

How the view places vertex rows that have no position: a name, or
`{ stress | layered: options }`. On a plane or the earth it places points among the rows they
link to, by edges or nets. Gaps are in position units: plane units, or degrees on the earth.

A placed row keeps its place. Rows added later are placed around the others, and [`view.arrange`](#view-arrange)
lays out every row again.

{#layout-stress .member}
`{` **`stress`**`:` [`Stress`](#stress) `}` [¶](#layout-stress){.headerlink}
: Drawn distances follow graph distances.

{#layout-layered .member}
`{` **`layered`**`:` [`Layered`](#layered) `}` [¶](#layout-layered){.headerlink}
: Ranks along a direction, for processes and hierarchies.

(layered)=

### `Layered`

{.signature}
`interface Layered`

Layered drawing: vertices in ranks, with edges pointing along `direction`.

{#layered-direction .member}
**`direction`**`?:` [`Direction`](#direction) [¶](#layered-direction){.headerlink}
: The direction edges point. Defaults to `right`.

{#layered-gap .member}
**`gap`**`?: number` [¶](#layered-gap){.headerlink}
: Distance between vertices within a rank, in position units. Defaults to 30.

{#layered-rankgap .member}
**`rankGap`**`?: number` [¶](#layered-rankgap){.headerlink}
: Distance between ranks, in position units. Defaults to 80.

(stress)=

### `Stress`

{.signature}
`interface Stress`

Stress majorization: vertices move until drawn distances match graph distances. Then overlapping
boxes separate, keeping a quarter of `gap` between them.

{#stress-gap .member}
**`gap`**`?: number` [¶](#stress-gap){.headerlink}
: Distance between the centers of linked vertices, in position units. Defaults to 40.

(direction)=

### `Direction`

{.signature}
`type Direction = 'right' | 'left' | 'down' | 'up'`

A direction on screen.

{#direction-right .member}
**`'right'`** [¶](#direction-right){.headerlink}
: Toward the right.

{#direction-left .member}
**`'left'`** [¶](#direction-left){.headerlink}
: Toward the left.

{#direction-down .member}
**`'down'`** [¶](#direction-down){.headerlink}
: Toward the bottom.

{#direction-up .member}
**`'up'`** [¶](#direction-up){.headerlink}
: Toward the top.

(order)=

### `Order`

{.signature}
`type Order = 'ascending' | 'descending'`

Sort direction. Rows where the key has no value sort last in either direction.

{#order-ascending .member}
**`'ascending'`** [¶](#order-ascending){.headerlink}
: Smallest first.

{#order-descending .member}
**`'descending'`** [¶](#order-descending){.headerlink}
: Largest first.

(budget)=

### `Budget`

{.signature}
`interface Budget`

How much memory latkit keeps for a [`Gpu`](#gpu)'s views: on the GPU for the data they draw, and beside
it for the tiles they fetched. Each option left out takes its default.

{#budget-bytes .member}
**`bytes`**`?: number` [¶](#budget-bytes){.headerlink}
: GPU memory in bytes for the data all views of the [`Gpu`](#gpu) draw: its pages and each view's per-row
  state. A table too large for a view's share draws as a paged table, with only the pages the
  camera needs, so it always fits. Pages no view draws stay cached in the rest of the budget, and
  the least recently drawn are evicted first. Frames a dataset forgot are freed instead, so a
  recording that forgets its oldest frames keeps only what it holds. Defaults to half the device's
  addressable word-texture capacity, at most 1 GiB. The page pool grows as data needs it and never
  shrinks, so set the budget before drawing data. A device without the memory to grow the pool
  further uses no more than it gave, and so does the device views move to after it.

{#budget-uploadperframe .member}
**`uploadPerFrame`**`?: number` [¶](#budget-uploadperframe){.headerlink}
: The most bytes uploaded per frame. Larger data streams in over several frames. Defaults to 32
  MiB.

{#budget-tiles .member}
**`tiles`**`?: number` [¶](#budget-tiles){.headerlink}
: Memory in bytes for the tiles fetched from every [`Tiles`](#tiles) source the views draw, and the rows
  decoded from them. Tiles a view draws always stay. Past this, the tiles no view draws are
  dropped, least recently drawn first, and fetched again if drawn again. Defaults to 256 MiB.

{#budget-drawperframe .member}
**`drawPerFrame`**`?: number` [¶](#budget-drawperframe){.headerlink}
: The most trace segments a frame draws on plots. A plot draws only the columns that changed, so
  this bounds the frames that draw every column again: after a zoom, a new value range, a resize,
  or a restyle. Past it, a plot shows the traces it has, stretched to the new range, and draws the
  newest columns first over the next frames. A frame drawn for a picture or a video always draws
  them whole. Defaults to 250,000.

## Themes

How a scene looks: a group of options for each kind of thing it draws, and the lengths those options take.

(theme)=

### `Theme`

{.signature}
`type Theme = 'dark' | 'light' | { … }`

Default colors and sizes for marks, and the look of text, focus, comets, and each space, grouped
by subject: a base theme's name (`"dark"` or `"light"`), or options that change a base. `base`
names the base and defaults to `dark`. Each option replaces only the base value it sets. A
mark's own `theme` changes the scene's for that mark, except for what applies to the whole view:
`background`, `grid`, `padding`, `earth`, and `plot`.

Lengths are in CSS pixels, except comet lengths given in position units.

{#theme-background .member}
**`background`**`?:` [`Color`](#color) [¶](#theme-background){.headerlink}
: The background color.

{#theme-grid .member}
**`grid`**`?:` [`GridTheme`](#gridtheme) [¶](#theme-grid){.headerlink}
: How a plane's grid, the earth's grid, and a plot's grid lines look.

{#theme-missing .member}
**`missing`**`?:` [`Color`](#color) [¶](#theme-missing){.headerlink}
: The color a colormap gives a missing value, such as a row with no value in the field.

{#theme-contrast .member}
**`contrast`**`?: number` [¶](#theme-contrast){.headerlink}
: The least contrast ratio with the background, as WCAG measures it, that colormap colors keep. A
  color with less is made lighter or darker, keeping its hue. Defaults to 1, which changes no
  color. 3 is WCAG's minimum for graphics.

{#theme-dash .member}
**`dash`**`?:` [`Length`](#length) [¶](#theme-dash){.headerlink}
: The dash period, one dash and one gap of equal length: a number in CSS pixels, or `{ units }` in
  position units.

{#theme-padding .member}
**`padding`**`?: number | null` [¶](#theme-padding){.headerlink}
: The space between the view's edge, inside its insets, and the guides beside it: titles, legends,
  and a plot's axes. Defaults to 1.5 times the text size.

{#theme-text .member}
**`text`**`?:` [`TextTheme`](#texttheme) [¶](#theme-text){.headerlink}
: How labels, axis ticks, and titles look.

{#theme-vertex .member}
**`vertex`**`?:` [`VertexTheme`](#vertextheme) [¶](#theme-vertex){.headerlink}
: Defaults for vertices.

{#theme-edge .member}
**`edge`**`?:` [`EdgeTheme`](#edgetheme) [¶](#theme-edge){.headerlink}
: Defaults for edges, and how parallel edges look.

{#theme-line .member}
**`line`**`?:` [`LineTheme`](#linetheme) [¶](#theme-line){.headerlink}
: Defaults for lines.

{#theme-area .member}
**`area`**`?:` [`AreaTheme`](#areatheme) [¶](#theme-area){.headerlink}
: Defaults for areas.

{#theme-focus .member}
**`focus`**`?:` [`FocusTheme`](#focustheme) [¶](#theme-focus){.headerlink}
: How hovered and selected rows glow, and how rows outside a selection dim.

{#theme-flow .member}
**`flow`**`?:` [`FlowTheme`](#flowtheme) [¶](#theme-flow){.headerlink}
: How comets flowing along edges and lines look.

{#theme-earth .member}
**`earth`**`?:` [`EarthTheme`](#earththeme) [¶](#theme-earth){.headerlink}
: How the earth looks.

{#theme-plot .member}
**`plot`**`?:` [`PlotTheme`](#plottheme) [¶](#theme-plot){.headerlink}
: How a plot looks.

{#theme-base .member}
**`base`**`?: 'dark' | 'light'` [¶](#theme-base){.headerlink}
: The theme these options change. Defaults to `dark`.

(gridtheme)=

### `GridTheme`

{.signature}
`interface GridTheme`

How a plane's grid, the earth's grid, and a plot's grid lines look.

{#gridtheme-color .member}
**`color`**`?:` [`Color`](#color) [¶](#gridtheme-color){.headerlink}
: The color of lines and dots.

{#gridtheme-width .member}
**`width`**`?: number` [¶](#gridtheme-width){.headerlink}
: The width of a line, in CSS pixels. A dot is twice as wide.

{#gridtheme-spacing .member}
**`spacing`**`?: number` [¶](#gridtheme-spacing){.headerlink}
: The least distance between the lines (or dots) of a plane's or the earth's grid, in CSS pixels.
  A finer step fades in as zooming in spreads its lines from this distance to twice it.

(texttheme)=

### `TextTheme`

{.signature}
`interface TextTheme`

How labels, axis ticks, and titles look.

{#texttheme-color .member}
**`color`**`?:` [`Color`](#color) [¶](#texttheme-color){.headerlink}
: The text color.

{#texttheme-font .member}
**`font`**`?: string` [¶](#texttheme-font){.headerlink}
: The CSS font family list.

{#texttheme-size .member}
**`size`**`?: number` [¶](#texttheme-size){.headerlink}
: The font size, in CSS pixels.

{#texttheme-halo .member}
**`halo`**`?:` [`Length`](#length) [¶](#texttheme-halo){.headerlink}
: The width of the halo of the background's color around label text: a number in CSS pixels, or
  `{ units }` in position units.

(vertextheme)=

### `VertexTheme`

{.signature}
`interface VertexTheme`

Defaults for vertices.

{#vertextheme-color .member}
**`color`**`?:` [`Color`](#color) [¶](#vertextheme-color){.headerlink}
: The vertex color.

{#vertextheme-radius .member}
**`radius`**`?: number` [¶](#vertextheme-radius){.headerlink}
: The vertex radius, in CSS pixels.

{#vertextheme-corner .member}
**`corner`**`?:` [`Length`](#length) [¶](#vertextheme-corner){.headerlink}
: The corner radius of block markers: a number in CSS pixels, or `{ units }` in position units. A
  block marker can set its own.

(edgetheme)=

### `EdgeTheme`

{.signature}
`interface EdgeTheme`

Defaults for edges, and how parallel edges look.

{#edgetheme-color .member}
**`color`**`?:` [`Color`](#color) `| null` [¶](#edgetheme-color){.headerlink}
: The edge color. `null` blends the colors of each edge's two vertices, also for rows whose own
  color is missing. With `null`, edges without `ends` (nets and poles) use the text color.

{#edgetheme-width .member}
**`width`**`?: number` [¶](#edgetheme-width){.headerlink}
: The edge width, in CSS pixels.

{#edgetheme-halo .member}
**`halo`**`?:` [`Length`](#length) [¶](#edgetheme-halo){.headerlink}
: The width of a band of the background's color beside each edge: a number in CSS pixels, or
  `{ units }` in position units. It covers the strokes drawn under it, so an edge that crosses
  another parts it, as one that ends on it does. Where depth decides what covers what (a tilted
  view, the globe, or raised rows), it covers only what lies farther. Defaults to 0, which draws
  none.

{#edgetheme-parallel .member}
**`parallel`**`?:` [`Parallel`](#parallel) `| null` [¶](#edgetheme-parallel){.headerlink}
: How edges joining the same two vertices run side by side. `null` draws them over one another.

(parallel)=

### `Parallel`

{.signature}
`interface Parallel`

How edges joining the same two vertices run side by side: each moved sideways from the path
between its vertices, a step apart. A step is an edge's width plus `gap`. More than eight edges
pack closer, within eight steps, and where neighbors would lie less than a pixel apart, only
every second edge draws, or every fourth, and so on.

{#parallel-gap .member}
**`gap`**`?:` [`Length`](#length) [¶](#parallel-gap){.headerlink}
: The space between neighboring edges: CSS pixels, the same at any zoom, or `{ units }` to grow
  with the drawing. Defaults to 3 CSS pixels.

{#parallel-converge .member}
**`converge`**`?:` [`Converge`](#converge) [¶](#parallel-converge){.headerlink}
: How they come together at the vertices they join. Defaults to `squeeze`.

(converge)=

### `Converge`

{.signature}
`type Converge = 'squeeze' | 'fan' | 'straight'`

How parallel edges come together at the vertices they join.

{#converge-squeeze .member}
**`'squeeze'`** [¶](#converge-squeeze){.headerlink}
: They draw closer together where needed, so the family fits within the smaller of its two
  vertices, and each edge stays one straight line.

{#converge-fan .member}
**`'fan'`** [¶](#converge-fan){.headerlink}
: They keep their spacing and angle in to each vertex's center near their ends.

{#converge-straight .member}
**`'straight'`** [¶](#converge-straight){.headerlink}
: They keep their spacing and run straight to each vertex, stopping at its outline, or beside it
  where they pass it.

(linetheme)=

### `LineTheme`

{.signature}
`interface LineTheme`

Defaults for lines.

{#linetheme-color .member}
**`color`**`?:` [`Color`](#color) [¶](#linetheme-color){.headerlink}
: The line color.

{#linetheme-width .member}
**`width`**`?: number` [¶](#linetheme-width){.headerlink}
: The line width, in CSS pixels.

{#linetheme-halo .member}
**`halo`**`?:` [`Length`](#length) [¶](#linetheme-halo){.headerlink}
: The width of a band of the background's color beside each line, as an edge's `halo`. Defaults to
  0, which draws none.

{#linetheme-fill .member}
**`fill`**`?: number` [¶](#linetheme-fill){.headerlink}
: The opacity of the area a line on a plot fills (see [`lines.fill`](#lines-fill)), of its row's color. Defaults
  to 0.25.

(areatheme)=

### `AreaTheme`

{.signature}
`interface AreaTheme`

Defaults for areas.

{#areatheme-color .member}
**`color`**`?:` [`Color`](#color) [¶](#areatheme-color){.headerlink}
: The area color.

(flowtheme)=

### `FlowTheme`

{.signature}
`interface FlowTheme`

How comets along edges and lines look. A comet has a round head and a tail of the same width
that fades. Its edge lies half a pixel outside its stroke's, so it shows on a stroke of its own
color. A mark's [`Flow`](#flow) gives each row's comets their own width and length. Comets pass under a
stroke's markers. While the camera moves, comets fade out and hold still, and they come back
once it rests.

`spacing` and `length` must use the same unit, and each row's `flow` speed is in that unit too.
In position units (degrees on the earth), comets scale with the zoom and stay in place along
their lines. In CSS pixels, they keep their size and speed on screen.

{#flowtheme-color .member}
**`color`**`?:` [`Color`](#color) [¶](#flowtheme-color){.headerlink}
: The comet color. Its alpha sets how strongly a comet covers its stroke. A fully transparent
  color turns comets off.

{#flowtheme-spacing .member}
**`spacing`**`?:` [`Length`](#length) [¶](#flowtheme-spacing){.headerlink}
: The distance between consecutive comets.

{#flowtheme-length .member}
**`length`**`?:` [`Length`](#length) [¶](#flowtheme-length){.headerlink}
: The length of a comet's tail behind its head.

{#flowtheme-width .member}
**`width`**`?:` [`Length`](#length) [¶](#flowtheme-width){.headerlink}
: The width of a comet: a number in CSS pixels, or `{ units }` in position units. A comet is never
  narrower than its stroke.

(focustheme)=

### `FocusTheme`

{.signature}
`interface FocusTheme`

How hovered and selected rows glow, and how rows outside a selection dim.

{#focustheme-hover .member}
**`hover`**`?:` [`Color`](#color) [¶](#focustheme-hover){.headerlink}
: The glow color around hovered rows.

{#focustheme-selected .member}
**`selected`**`?:` [`Color`](#color) `| null` [¶](#focustheme-selected){.headerlink}
: The glow color around selected rows. `null` uses each row's own color.

{#focustheme-glow .member}
**`glow`**`?: number` [¶](#focustheme-glow){.headerlink}
: How far the hover and selection glows reach, in CSS pixels.

{#focustheme-dim .member}
**`dim`**`?: number` [¶](#focustheme-dim){.headerlink}
: The opacity of rows outside the selection while any row is selected, from 0 to 1. A mark's theme
  with 1 keeps the mark, such as a map's land, at full opacity.

{#focustheme-grow .member}
**`grow`**`?: number` [¶](#focustheme-grow){.headerlink}
: The scale factor for a hovered vertex sized in CSS pixels. Vertices sized in units only glow.

(earththeme)=

### `EarthTheme`

{.signature}
`interface EarthTheme`

How the earth looks.

{#earththeme-ground .member}
**`ground`**`?:` [`Color`](#color) [¶](#earththeme-ground){.headerlink}
: The ground color.

{#earththeme-atmosphere .member}
**`atmosphere`**`?:` [`Color`](#color) [¶](#earththeme-atmosphere){.headerlink}
: The color of the air glowing around the globe, when the earth's `atmosphere` is on.

{#earththeme-night .member}
**`night`**`?: number` [¶](#earththeme-night){.headerlink}
: The brightness of the night side when the earth has `daylight`, from 0 to 1.

(plottheme)=

### `PlotTheme`

{.signature}
`interface PlotTheme`

How a plot looks.

{#plottheme-playhead .member}
**`playhead`**`?:` [`Color`](#color) [¶](#plottheme-playhead){.headerlink}
: The color of the line at the view's current axis coordinate.

(length)=

### `Length`

{.signature}
`type Length = number | { units: number }`

A length: a number in CSS pixels, or `{ units }` in position units (degrees on the earth), which
grow as the view zooms in.

{#length-units .member}
`{` **`units`**`: number }` [¶](#length-units){.headerlink}
: Position units (degrees on the earth), which grow as the view zooms in.

## Marks

The marks that draw a scene's tables.

(mark)=

### `Mark`

{.signature}
`type Mark =` [`Vertices`](#vertices) `|` [`Edges`](#edges) `|` [`Lines`](#lines) `|` [`Areas`](#areas)

One table a scene draws. The mark's kind is the key that holds its table, next to its options:
`{ vertices: [data, table], radius: 4 }`.

(markoptions)=

### `MarkOptions`

{.signature}
`interface MarkOptions`

The options every mark has.

{#markoptions-color .member}
**`color`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#markoptions-color){.headerlink}
: Each row's color: a CSS color, a value through a colormap, or a conditional that picks between
  colors. Defaults to the theme's color for the mark.

{#markoptions-visible .member}
**`visible`**`?:` [`ExprInput`](#exprinput) [¶](#markoptions-visible){.headerlink}
: Whether each row is drawn and can be picked. Defaults to `true`.

{#markoptions-priority .member}
**`priority`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#markoptions-priority){.headerlink}
: Each row's priority. It reads only data, not view state. Higher rows draw on top, keep their
  labels where labels overlap, and are dropped last when a large table is thinned.

{#markoptions-name .member}
**`name`**`?: string | null` [¶](#markoptions-name){.headerlink}
: Distinguishes two marks of the same table across scenes, and names the mark in hits.

{#markoptions-pick .member}
**`pick`**`?: boolean | null` [¶](#markoptions-pick){.headerlink}
: Whether the pointer hovers, clicks, and picks rows. Defaults to on for vertices, edges, and plot
  traces, and off for geometry: areas, and lines along paths such as coasts, borders, and roads.
  Either way, the mark shows which rows are selected and hovered.

{#markoptions-select .member}
**`select`**`?: boolean` [¶](#markoptions-select){.headerlink}
: Whether clicking a row selects it. Defaults to `true`.

{#markoptions-drag .member}
**`drag`**`?: boolean` [¶](#markoptions-drag){.headerlink}
: Whether pressing and moving a row drags it instead of panning the camera. Drags are reported as
  a `'drag'` event. Defaults to `false`.

{#markoptions-label .member}
**`label`**`?:` [`Label`](#label) `| null` [¶](#markoptions-label){.headerlink}
: Each row's label: a text field, or label options.

{#markoptions-legend .member}
**`legend`**`?:` [`Legend`](#legend) `| null` [¶](#markoptions-legend){.headerlink}
: A legend of the mark's colors: its title, or legend options.

(strokeoptions)=

### `StrokeOptions`

{.signature}
`interface StrokeOptions`

The options of marks drawn as strokes: edges and lines.

{#strokeoptions-width .member}
**`width`**`?:` [`Size`](#size) `| null` [¶](#strokeoptions-width){.headerlink}
: Each row's width in CSS pixels, unless given in `units`. Defaults to the theme's width.

{#strokeoptions-dash .member}
**`dash`**`?:` [`ExprInput`](#exprinput) [¶](#strokeoptions-dash){.headerlink}
: Whether each row is dashed, using the theme's `dash` period. Defaults to `false`.

{#strokeoptions-flow .member}
**`flow`**`?:` [`Flow`](#flow) [¶](#strokeoptions-flow){.headerlink}
: Comets along each row: their speed per second, in the unit of the theme's `flow` lengths, or
  `{ speed, width, length }` to give each row's comets their own size. Negative speeds flow
  backward. 0 draws no comets. Defaults to 0. When the speed changes, comets continue from where
  they are.

(strokemarker)=

### `StrokeMarker`

{.signature}
`type StrokeMarker = 'ellipse' | 'rectangle' | 'rounded' | 'diamond' | { … }`

A marker on a stroke: at a place along each row's path, turned so that its up is the way the
path runs there. It lies wholly on the path, so at the start its near edge sits on the start,
and at the end its far edge on the end. The stroke stops at its box and goes on after it, as it
stops at the markers of its end vertices. A shape's name alone sits at the path's end. A stroke
takes at most four, each a shape, an icon, or a symbol.

{#strokemarker-marker .member}
**`marker`**`:` [`Marker`](#marker) [¶](#strokemarker-marker){.headerlink}
: How it is drawn: a shape, an icon, or a symbol.

{#strokemarker-at .member}
**`at`**`?:` [`ExprInput`](#exprinput) [¶](#strokemarker-at){.headerlink}
: How far along each row's path it sits, from 0 at the path's start to 1 at its end. On a path of
  one segment that is a fraction of the stroke as drawn, and on a longer one, of the path between
  its first and last points. At 0 it sits where the stroke leaves its first vertex's marker, and
  at 1 where it reaches its last's. Defaults to 1.

{#strokemarker-offset .member}
**`offset`**`?:` [`Size`](#size) [¶](#strokemarker-offset){.headerlink}
: How far each row's moves along the path from there, toward the path's end: a value in CSS
  pixels, or `{ units }` in position units. Defaults to 0.

{#strokemarker-size .member}
**`size`**`?:` [`Size`](#size) `| null` [¶](#strokemarker-size){.headerlink}
: Its width and height in CSS pixels, unless given in `units`. Defaults to twice the theme's
  `vertex.radius`, the size of a vertex's marker.

{#strokemarker-color .member}
**`color`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#strokemarker-color){.headerlink}
: Each row's color. Without one, it takes the stroke's color pixel by pixel along the path, so
  where the stroke changes color, the change runs through it.

{#strokemarker-visible .member}
**`visible`**`?:` [`ExprInput`](#exprinput) [¶](#strokemarker-visible){.headerlink}
: Which rows show it. Defaults to all.

(flow)=

### `Flow`

{.signature}
`type Flow =` [`ExprInput`](#exprinput) `|` [`FlowOptions`](#flowoptions)

Comets along each row: their speed, or `{ speed, width, length }` to give each row's comets
their own size.

(flowoptions)=

### `FlowOptions`

{.signature}
`interface FlowOptions`

A flow that gives each row's comets their own size.

{#flowoptions-speed .member}
**`speed`**`:` [`ExprInput`](#exprinput) [¶](#flowoptions-speed){.headerlink}
: The speed of comets along each row, per second, in the unit of the theme's `flow` lengths.
  Negative speeds flow backward. 0 draws no comets.

{#flowoptions-width .member}
**`width`**`?:` [`Size`](#size) `| null` [¶](#flowoptions-width){.headerlink}
: The width of each row's comet heads: CSS pixels, or `{ units }`. A head is never narrower than
  its stroke. Defaults to the theme's `flow.width`.

{#flowoptions-length .member}
**`length`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#flowoptions-length){.headerlink}
: The length of each row's comet tails, in the unit of the theme's `flow` lengths. Defaults to the
  theme's `flow.length`.

(vertices)=

### `Vertices`

{.signature}
`interface Vertices extends` [`MarkOptions`](#markoptions)

Rows drawn as markers: points of a map, nodes of a graph.

{#vertices-vertices .member}
**`vertices`**`: string |` [`TableInput`](#tableinput) [¶](#vertices-vertices){.headerlink}
: A scene-local table name or an external `[dataset, table]` pair.

{#vertices-glow .member}
**`glow`**`?:` [`Glow`](#glow) `| null` [¶](#vertices-glow){.headerlink}
: Soft light outside the row's outline.

{#vertices-position .member}
**`position`**`?: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] | null` [¶](#vertices-position){.headerlink}
: Each row's x and y. Rows without a position are placed by the point field `geometry` names. The
  scene's layout places rows that have neither.

{#vertices-geometry .member}
**`geometry`**`?: string | null` [¶](#vertices-geometry){.headerlink}
: The point field that places rows when `position` is not set. Defaults to the field named
  `geometry`.

{#vertices-elevation .member}
**`elevation`**`?:` [`ExprInput`](#exprinput) [¶](#vertices-elevation){.headerlink}
: Height above the ground. On the earth, in degrees of arc like every length there (one is about
  111 km). Defaults to 0.

{#vertices-radius .member}
**`radius`**`?:` [`Size`](#size) `| null` [¶](#vertices-radius){.headerlink}
: Each row's radius in CSS pixels, unless given in `units`. Defaults to the theme's
  `vertex.radius`.

{#vertices-size .member}
**`size`**`?: [`[`Size`](#size)`,` [`Size`](#size)`] | null` [¶](#vertices-size){.headerlink}
: Each row's width and height, for markers that are not round. In CSS pixels, unless given in
  `units`.

{#vertices-marker .member}
**`marker`**`?:` [`Marker`](#marker) [¶](#vertices-marker){.headerlink}
: How each row is drawn. Defaults to an ellipse.

{#vertices-bearing .member}
**`bearing`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#vertices-bearing){.headerlink}
: Each row's turn about its position, in degrees clockwise from up. Up is the ground's, as for the
  camera's `bearing`: north on the earth, and the marker turns with the view. The pointer, labels,
  and the edges that end on a row still follow its marker's box as it stands unturned. Defaults to
  none.

{#vertices-ring .member}
**`ring`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#vertices-ring){.headerlink}
: A ring around each row's marker in this color. A missing or transparent color draws no ring.

{#vertices-theme .member}
**`theme`**`?:` [`Theme`](#theme) `| null` [¶](#vertices-theme){.headerlink}
: How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
  the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
  `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
  others are selected.

(edges)=

### `Edges`

{.signature}
`interface Edges extends` [`MarkOptions`](#markoptions)`,` [`StrokeOptions`](#strokeoptions)

Rows drawn as strokes between two vertices named by reference fields: branches, links, wires. A
row can instead stand as a pole on its own vertex, or join many vertices as a net.

{#edges-edges .member}
**`edges`**`: string |` [`TableInput`](#tableinput) [¶](#edges-edges){.headerlink}
: A scene-local table name or an external `[dataset, table]` pair.

{#edges-glow .member}
**`glow`**`?:` [`Glow`](#glow) `| null` [¶](#edges-glow){.headerlink}
: Soft light outside the row's outline.

{#edges-ends .member}
**`ends`**`?: [from: string, to: string] | null` [¶](#edges-ends){.headerlink}
: The reference fields naming each row's two vertices.

{#edges-bends .member}
**`bends`**`?: string | null` [¶](#edges-bends){.headerlink}
: A path field whose points each row passes through between its ends.

{#edges-route .member}
**`route`**`?:` [`Route`](#route) `| null` [¶](#edges-route){.headerlink}
: How each row runs between its ends. Defaults to geodesic on the earth and straight elsewhere.

{#edges-meet .member}
**`meet`**`?:` [`Meet`](#meet) [¶](#edges-meet){.headerlink}
: Where each row's ends lie on their vertices. Defaults to `center`.

{#edges-poles .member}
**`poles`**`?: boolean` [¶](#edges-poles){.headerlink}
: Draws each row as a pole from its own vertex down to the ground, on a plane or the earth. Poles
  take no `ends`, `bends`, or `joins`. Defaults to `false`.

{#edges-joins .member}
**`joins`**`?: [table: string, reference: string] | null` [¶](#edges-joins){.headerlink}
: Draws each row as a net on a plane or the earth. The net joins the vertex rows of `table` whose
  `reference` field names it, as a star from their center to each member.

{#edges-markers .member}
**`markers`**`?:` [`StrokeMarker`](#strokemarker)`[]` [¶](#edges-markers){.headerlink}
: Markers along each row's path, such as a breaker's square or a transformer's symbol: at most
  four. A shape's name alone, as `"rectangle"`, sits at the path's end.

{#edges-blend .member}
**`blend`**`?:` [`ExprInput`](#exprinput) `| [from:` [`ExprInput`](#exprinput)`, to:` [`ExprInput`](#exprinput)`]` [¶](#edges-blend){.headerlink}
: Where along each row's path its color goes from its first to its second: a fraction, from 0 at
  the path's start to 1 at its end, for a sharp change there, or `[from, to]` to blend between two
  places. A row with no color of its own takes the colors of its two ends. Defaults to `[0, 1]`,
  which blends from end to end.

{#edges-theme .member}
**`theme`**`?:` [`Theme`](#theme) `| null` [¶](#edges-theme){.headerlink}
: How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
  the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
  `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
  others are selected.

(meet)=

### `Meet`

{.signature}
`type Meet = 'center' | 'nearest'`

Where an edge's end lies on its vertex.

{#meet-center .member}
**`'center'`** [¶](#meet-center){.headerlink}
: Aimed at the vertex's center, stopping at its marker's outline.

{#meet-nearest .member}
**`'nearest'`** [¶](#meet-nearest){.headerlink}
: At the point of the marker's outline nearest the path's next point. On a bar or a block, an end
  lands square on the side that point lies beside, and its parallel edges land side by side. A
  path without bends joins the nearest points of its two markers: two boxes where they face, at
  the middle of their overlap along an axis, and a box and a round marker at the box's point
  nearest the round one's center.

(lines)=

### `Lines`

{.signature}
`interface Lines extends` [`MarkOptions`](#markoptions)`,` [`StrokeOptions`](#strokeoptions)

Rows drawn as lines along a path field (roads, rivers, borders) or a polygon field's rings (area
outlines). On a plot, each row traces a sampled field's history across the data's axis, like a
monitor, or one sampled field against another. On the earth, paths follow the globe's curve and
stay unbroken across the antimeridian.

{#lines-lines .member}
**`lines`**`: string |` [`TableInput`](#tableinput) [¶](#lines-lines){.headerlink}
: A scene-local table name or an external `[dataset, table]` pair.

{#lines-glow .member}
**`glow`**`?:` [`Glow`](#glow) `| null` [¶](#lines-glow){.headerlink}
: Soft light outside the row's outline.

{#lines-geometry .member}
**`geometry`**`?: string | null` [¶](#lines-geometry){.headerlink}
: The path or polygon field each row runs along. Defaults to the field named `geometry`. Not
  allowed on a plot.

{#lines-trace .member}
**`trace`**`?: string |` [`ExprInput`](#exprinput) `| [string |` [`ExprInput`](#exprinput)`, string |` [`ExprInput`](#exprinput)`]` [¶](#lines-trace){.headerlink}
: What each row traces up the plot, across the data's axis: a sampled field's name, with or
  without `$`, or an expression that multiplies the field by a value and adds one, such as
  `{ "mul": ["$vm", 100] }`, or `{ "sub": ["$vm", "$nominal"] }` for each row's change from a
  number it holds. `[x, y]` draws two sides against each other, one across the plot and one up it,
  through each row's samples in the order they were recorded. A side is such a field, or
  `{ "state": "coordinate" }` times a value plus a value, so time can run up the plot. An `x` of
  exactly the coordinate traces `y` across it. Fields on both sides need frames at matching
  timestamps. Required on a plot, and allowed only there. A field with no frames yet draws nothing
  until its first frame arrives. A continuous colormap can color each sample. A separate color
  field needs frames at matching timestamps, and the line takes the theme's missing color where
  they differ. Where a pixel column draws buckets of frames, the line runs from each bucket's
  least value to its greatest, colored from its color's least to its greatest. A fitted domain
  with a per-row gain or offset colors each row at the playhead.

{#lines-interpolation .member}
**`interpolation`**`?:` [`Interpolation`](#interpolation) [¶](#lines-interpolation){.headerlink}
: How each row runs between its samples on a plot. Defaults to `linear`.

{#lines-fill .member}
**`fill`**`?: string | number` [¶](#lines-fill){.headerlink}
: What each row fills to on a plot, from its trace: another sampled field's name, or a value. The
  area between takes the row's color at the theme's `line.fill` opacity, and draws under the
  mark's lines. A field draws at the trace's scale and offset, as a value does. Allowed only on a
  plot.

{#lines-markers .member}
**`markers`**`?:` [`StrokeMarker`](#strokemarker)`[]` [¶](#lines-markers){.headerlink}
: Markers along each row's path, such as a breaker's square or a transformer's symbol: at most
  four. A shape's name alone, as `"rectangle"`, sits at the path's end.

{#lines-blend .member}
**`blend`**`?:` [`ExprInput`](#exprinput) `| [from:` [`ExprInput`](#exprinput)`, to:` [`ExprInput`](#exprinput)`]` [¶](#lines-blend){.headerlink}
: Where along each row's path its color goes from its first to its second: a fraction, from 0 at
  the path's start to 1 at its end, for a sharp change there, or `[from, to]` to blend between two
  places. A row with no color of its own takes the colors of its two ends. Defaults to `[0, 1]`,
  which blends from end to end.

{#lines-theme .member}
**`theme`**`?:` [`Theme`](#theme) `| null` [¶](#lines-theme){.headerlink}
: How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
  the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
  `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
  others are selected.

(trace)=

### `Trace`

{.signature}
`type Trace = string |` [`ExprInput`](#exprinput) `| [string |` [`ExprInput`](#exprinput)`, string |` [`ExprInput`](#exprinput)`]`

A sampled field's name, with or without `$`, or an expression that multiplies the field by a
value and adds one, drawn up the plot across the axis coordinate. A value is a number or any
expression that does not read the field. `[x, y]` draws two sides against each other, one across
the plot and one up it. A side is such a field or `{ "state": "coordinate" }`, the sample's axis
coordinate, times a value plus a value, so time can run up the plot. An `x` of exactly the
coordinate traces `y` across it.

(fill)=

### `Fill`

{.signature}
`type Fill = number | string`

What a line on a plot fills to, from its trace: another sampled field of its table, or a value.

(areas)=

### `Areas`

{.signature}
`interface Areas extends` [`MarkOptions`](#markoptions)

Rows drawn as the areas of a polygon field: parcels, states, lakes, the land and water of a map.
The view triangulates each row's polygons once, in the background when they are large. On the
earth, areas follow the globe's curve and stay unbroken across the antimeridian. To outline
areas, add a [`Lines`](#lines) mark of the same table. It draws their rings.

{#areas-areas .member}
**`areas`**`: string |` [`TableInput`](#tableinput) [¶](#areas-areas){.headerlink}
: A scene-local table name or an external `[dataset, table]` pair.

{#areas-geometry .member}
**`geometry`**`?: string | null` [¶](#areas-geometry){.headerlink}
: The polygon field each row fills. It holds one polygon's rings or several polygons. Defaults to
  the field named `geometry`.

{#areas-theme .member}
**`theme`**`?:` [`Theme`](#theme) `| null` [¶](#areas-theme){.headerlink}
: How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
  the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
  `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
  others are selected.

(marker)=

### `Marker`

{.signature}
`type Marker = 'ellipse' | 'rectangle' | 'rounded' | 'diamond' | 'block' | 'none' | { shape:` [`Shape`](#shape) `} | { block: { … } } | { gauge: { … } } | { pie: { … } } | { icon: { … } } | { symbol: { … } }`

How a vertex is drawn: a shape's name, `"block"`, `"none"`, or
`{ shape | block | gauge | pie | icon | symbol: options }`. Defaults to an ellipse.

{#marker-shape .member}
`{` **`shape`**`:` [`Shape`](#shape) `}` [¶](#marker-shape){.headerlink}
: A filled shape.

{#marker-block .member}
`{` **`block`**`: { corner?: number | null } }` [¶](#marker-block){.headerlink}
: A rectangle with rounded corners that holds its label inside where the text fits.

  {#marker-block-corner .member}
  **`corner`**`?: number | null` [¶](#marker-block-corner){.headerlink}
  : Corner radius in CSS pixels. Defaults to the theme's `vertex.corner`.

{#marker-gauge .member}
`{` **`gauge`**`: { fill:` [`ExprInput`](#exprinput)`; shape?:` [`Shape`](#shape) `} }` [¶](#marker-gauge){.headerlink}
: A shape's outline, filled to `fill` (0 to 1). A circle fills around its edge, and other shapes
  fill upward.

  {#marker-gauge-fill .member}
  **`fill`**`:` [`ExprInput`](#exprinput) [¶](#marker-gauge-fill){.headerlink}
  : How full each row's gauge is, from 0 to 1.

  {#marker-gauge-shape .member}
  **`shape`**`?:` [`Shape`](#shape) [¶](#marker-gauge-shape){.headerlink}
  : The outline's shape. Defaults to an ellipse.

{#marker-pie .member}
`{` **`pie`**`: { slices:` [`ExprInput`](#exprinput)`[]; colors:` [`Color`](#color)`[]; hole?: number } }` [¶](#marker-pie){.headerlink}
: A circle divided into slices sized in proportion to their values.

  {#marker-pie-slices .member}
  **`slices`**`:` [`ExprInput`](#exprinput)`[]` [¶](#marker-pie-slices){.headerlink}
  : Each slice's value.

  {#marker-pie-colors .member}
  **`colors`**`:` [`Color`](#color)`[]` [¶](#marker-pie-colors){.headerlink}
  : Each slice's color.

  {#marker-pie-hole .member}
  **`hole`**`?: number` [¶](#marker-pie-hole){.headerlink}
  : The hole in the middle, as a fraction of the radius. Defaults to 0.

{#marker-icon .member}
`{` **`icon`**`: { images:` [`Bitmap`](#bitmap)`[]; index:` [`ExprInput`](#exprinput) `} }` [¶](#marker-icon){.headerlink}
: One of `images`, fitted to the marker's box. `index` picks the image for each row.

  {#marker-icon-images .member}
  **`images`**`:` [`Bitmap`](#bitmap)`[]` [¶](#marker-icon-images){.headerlink}
  : The images.

  {#marker-icon-index .member}
  **`index`**`:` [`ExprInput`](#exprinput) [¶](#marker-icon-index){.headerlink}
  : Each row's image index, from 0.

{#marker-symbol .member}
`{` **`symbol`**`: { paths: string[]; index?:` [`ExprInput`](#exprinput)`; stroke?:` [`Length`](#length) `| null } }` [¶](#marker-symbol){.headerlink}
: A drawing in SVG path data, in the row's color, fitted to the square of the marker's smaller
  side. `index` picks each row's path. Coordinates run from -1 to 1 across that square, x right
  and y down, as SVG has them. With `stroke` the path is stroked at that width, and without it the
  path is filled, by the even-odd rule. Each path is set once as a distance field, so its outline
  stays sharp as the marker grows, and glows, rings, and picks follow it.

  {#marker-symbol-paths .member}
  **`paths`**`: string[]` [¶](#marker-symbol-paths){.headerlink}
  : The paths, as SVG path data.

  {#marker-symbol-index .member}
  **`index`**`?:` [`ExprInput`](#exprinput) [¶](#marker-symbol-index){.headerlink}
  : Each row's path index, from 0. Defaults to 0.

  {#marker-symbol-stroke .member}
  **`stroke`**`?:` [`Length`](#length) `| null` [¶](#marker-symbol-stroke){.headerlink}
  : The stroke's width: a number in CSS pixels, or `{ units }` in position units. Without it, the
    path is filled.

(shape)=

### `Shape`

{.signature}
`type Shape = 'ellipse' | 'rectangle' | 'rounded' | 'diamond'`

A marker's outline.

{#shape-ellipse .member}
**`'ellipse'`** [¶](#shape-ellipse){.headerlink}
: An ellipse: a circle when its width and height are equal.

{#shape-rectangle .member}
**`'rectangle'`** [¶](#shape-rectangle){.headerlink}
: A rectangle.

{#shape-rounded .member}
**`'rounded'`** [¶](#shape-rounded){.headerlink}
: A rectangle with rounded corners.

{#shape-diamond .member}
**`'diamond'`** [¶](#shape-diamond){.headerlink}
: A diamond.

(glow)=

### `Glow`

{.signature}
`interface Glow`

Soft light outside a geometric marker or stroke: a circle, a rectangle, a rounded rectangle, a
block, or the stroke of an edge or line. The radius is in CSS pixels. A glow its mark cannot
draw is left out, and listed in the scene's failures: one with a radius out of range, or on a
mark with an unsupported marker.

{#glow-radius .member}
**`radius`**`: number` [¶](#glow-radius){.headerlink}
: Extent beyond the outline in CSS pixels, from 0 to 64.

{#glow-opacity .member}
**`opacity`**`?:` [`ExprInput`](#exprinput) [¶](#glow-opacity){.headerlink}
: Each row's opacity, from 0 to 1. Values outside are clamped, and a missing value gives 0.
  Defaults to 0.25.

{#glow-color .member}
**`color`**`?:` [`Color`](#color) `| null` [¶](#glow-color){.headerlink}
: Tint. When omitted, inherits the row's rendered color.

(bitmap)=

### `Bitmap`

{.signature}
`interface Bitmap`

An image of RGBA texels: straight alpha, sRGB, rows top to bottom.

{#bitmap-size .member}
**`size`**`: [number, number]` [¶](#bitmap-size){.headerlink}
: Width and height in texels.

{#bitmap-rgba .member}
**`rgba`**`: number[]` [¶](#bitmap-rgba){.headerlink}
: `size[0] * size[1] * 4` bytes.

(route)=

### `Route`

{.signature}
`type Route = 'straight' | 'geodesic'`

How an edge runs between its ends.

{#route-straight .member}
**`'straight'`** [¶](#route-straight){.headerlink}
: A straight line on screen.

{#route-geodesic .member}
**`'geodesic'`** [¶](#route-geodesic){.headerlink}
: Along the great circle, on the earth.

(interpolation)=

### `Interpolation`

{.signature}
`type Interpolation = 'linear' | 'stepBefore' | 'stepAfter'`

How a line runs between its samples.

{#interpolation-linear .member}
**`'linear'`** [¶](#interpolation-linear){.headerlink}
: Straight from each sample to the next.

{#interpolation-stepbefore .member}
**`'stepBefore'`** [¶](#interpolation-stepbefore){.headerlink}
: Each value holds from the previous sample up to its own, so the line steps at the previous
  sample.

{#interpolation-stepafter .member}
**`'stepAfter'`** [¶](#interpolation-stepafter){.headerlink}
: Each value holds until the next sample, where the line steps.

(label)=

### `Label`

{.signature}
`type Label =` [`ExprInput`](#exprinput) `| { … }`

Text for each row, placed beside, inside, or along the row's shape and moving with it: a text
field, a number, or options. A label shows when its row is visible. A block, or a marker with a
width and height, holds its label inside where the text fits, and otherwise the label shows
beside it, on the right unless `place` names another side. Text inside a shape or block keeps a
4.5:1 contrast with the row's color, lighter or darker as it needs, and its halo is that color.

Labels never overlap. Where they would, the row drawn on top keeps its label (so `priority`
decides), and a dense view labels as many rows as fit. A label inside a marker takes the
marker's room, so where such markers overlap, only the top one's label shows. No label shows
under a title or legend in a corner. A row whose text is missing or empty has no label, so a
`when` that returns the field or missing labels only some rows.

{#label-text .member}
**`text`**`:` [`ExprInput`](#exprinput) [¶](#label-text){.headerlink}
: The text field to show, a number to write, or a `when` that returns either or missing. A row
  whose text is missing or empty has no label. The GPU writes a number each frame, so it can
  follow a sampled field.

{#label-size .member}
**`size`**`?:` [`Length`](#length) `| null` [¶](#label-size){.headerlink}
: Font size: a number in CSS pixels, or `{ units }` in position units, so the text grows with the
  drawing as the view zooms in. Defaults to the theme's `text.size`.

{#label-place .member}
**`place`**`?:` [`Place`](#place) ``| `$${string}` | null`` [¶](#label-place){.headerlink}
: The side or corner of its row the text sits outside of, or a text field that names one for each
  row, as `"$side"`. A side centers the text on it, and a corner sets the text diagonally out from
  it. A row whose field names no place takes the default: inside a marker that holds it, else
  right of a marker, and on the middle of a stroke or area.

{#label-offset .member}
**`offset`**`?: [`[`Size`](#size)`,` [`Size`](#size)`] | null` [¶](#label-offset){.headerlink}
: How far each row's text moves from its place on screen, right then down: each a value in CSS
  pixels, or `{ units }` in position units. Defaults to none.

{#label-color .member}
**`color`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#label-color){.headerlink}
: Each row's text color. Defaults to the theme's text color. Inside a shape or block, it keeps a
  4.5:1 contrast with the row's color.

{#label-maxwidth .member}
**`maxWidth`**`?: number | null` [¶](#label-maxwidth){.headerlink}
: The width at which lines wrap, in the unit of `size`.

{#label-font .member}
**`font`**`?: string | null` [¶](#label-font){.headerlink}
: The CSS font family list for the text. Defaults to the theme's `text.font`.

{#label-format .member}
**`format`**`?:` [`Format`](#format) [¶](#label-format){.headerlink}
: How a number is written, as an axis writes its ticks. Defaults to `auto`.

{#label-precision .member}
**`precision`**`?: number | null` [¶](#label-precision){.headerlink}
: Decimal places of a number, or of the significand in scientific and engineering formats. At most
  7. Defaults to at most 2, without trailing zeros.

{#label-unit .member}
**`unit`**`?: string | null` [¶](#label-unit){.headerlink}
: Text written after a number, such as `" kV"` or `"%"`.

(legend)=

### `Legend`

{.signature}
`type Legend = string | { … }`

A legend of a mark's colors: its title, or options with a title, a unit, and a place. It shows a
ticked bar of the colormap across its domain, a cell for each category, or a swatch beside each
name in the colormap's `categories`. The mark's `color` must map through a colormap. A bar spans
a fixed domain, every value with `'all'`, or the values the view fits, where they read only the
mark's data and not the clock, camera, pointer, or selection. In a conditional, `otherwise` is
searched before the cases.

On the left or right, a bar stands upright beside the marks. Elsewhere it lies flat.

{#legend-title .member}
**`title`**`?: string | null` [¶](#legend-title){.headerlink}
: The title over the legend.

{#legend-unit .member}
**`unit`**`?: string | null` [¶](#legend-unit){.headerlink}
: Text written after the last tick's value of a bar, such as `" pu"` or `"%"`.

{#legend-place .member}
**`place`**`?:` [`Place`](#place) `| null` [¶](#legend-place){.headerlink}
: Where the legend sits. Defaults to `right` on a plot and `bottom-right` elsewhere.

(size)=

### `Size`

{.signature}
`type Size =` [`ExprInput`](#exprinput) `|` [`Units`](#units)

A size: a value in CSS pixels, or `{ units }` in position units (degrees on the earth), which
grow as the view zooms in.

(units)=

### `Units`

{.signature}
`interface Units`

A size in position units (degrees on the earth). It scales with the zoom. `atLeast` and `atMost`
bound it in CSS pixels.

{#units-units .member}
**`units`**`:` [`ExprInput`](#exprinput) [¶](#units-units){.headerlink}
: The size, in position units.

{#units-atleast .member}
**`atLeast`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#units-atleast){.headerlink}
: The minimum on-screen size in CSS pixels, however far the view zooms out: a number, or each
  row's own. A row with no value has no minimum.

{#units-atmost .member}
**`atMost`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#units-atmost){.headerlink}
: The maximum on-screen size in CSS pixels, however far the view zooms in: a number, or each row's
  own. A row with no value has no maximum.

## Expressions

Expressions as JSON: a number, a boolean, `null`, a field as `"$name"`, a CSS color, or one of these nodes.

(exprnode)=

### `ExprNode`

{.signature}
`type ExprNode = number | boolean | null | string |` [`FieldNode`](#fieldnode) `|` [`StateNode`](#statenode) `|` [`WhenNode`](#whennode) `|` [`MatchNode`](#matchnode) `|` [`ScaleNode`](#scalenode) `|` [`ColormapNode`](#colormapnode) `|` [`CallNode`](#callnode)

A value for each row. A number or boolean is a constant and `null` is missing. A string starting
with `$` reads that field, and any other string is a CSS color. An object computes a value.

{#exprnode-null .member}
**`null`** [¶](#exprnode-null){.headerlink}
: A missing value. An option that is missing uses the theme's value.

(fieldnode)=

### `FieldNode`

{.signature}
`interface FieldNode`

A field's value in each row, from the mark's own table. With `from`, it reads another dataset's
table, joined by row id. With `of`, it reads the row a reference field names. With both, it
reads the row of `from`'s table that has the id the reference names. `"$name"` is the short form
of `{ "field": "name" }`.

{#fieldnode-field .member}
**`field`**`: string` [¶](#fieldnode-field){.headerlink}
: The field's name.

{#fieldnode-from .member}
**`from`**`?:` [`TableInput`](#tableinput) `| null` [¶](#fieldnode-from){.headerlink}
: The dataset and table the field is read from, joined by row id.

{#fieldnode-of .member}
**`of`**`?: string | null` [¶](#fieldnode-of){.headerlink}
: The reference field of the mark's table whose row the field is read from. Many rows can name one
  row. A row whose reference names no row reads a missing value.

{#fieldnode-step .member}
**`step`**`?: boolean` [¶](#fieldnode-step){.headerlink}
: For a sampled field, reads the last frame at or before the shown coordinate instead of
  interpolating. Defaults to `false`.

{#fieldnode-lag .member}
**`lag`**`?: number` [¶](#fieldnode-lag){.headerlink}
: For a sampled field, how far behind the shown coordinate it is read, in axis units. A row reads
  a missing value before the field's first frame. Defaults to 0.

(statenode)=

### `StateNode`

{.signature}
`interface StateNode`

View state of each row, such as whether it is selected.

{#statenode-state .member}
**`state`**`:` [`State`](#state) [¶](#statenode-state){.headerlink}
: The state read.

(callnode)=

### `CallNode`

{.signature}
`type CallNode = { neg: [`[`ExprInput`](#exprinput)`] } | { not: [`[`ExprInput`](#exprinput)`] } | { abs: [`[`ExprInput`](#exprinput)`] } | { sqrt: [`[`ExprInput`](#exprinput)`] } | { sin: [`[`ExprInput`](#exprinput)`] } | { cos: [`[`ExprInput`](#exprinput)`] } | { floor: [`[`ExprInput`](#exprinput)`] } | { ln: [`[`ExprInput`](#exprinput)`] } | { exp: [`[`ExprInput`](#exprinput)`] } | { add: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { sub: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { mul: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { div: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { rem: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { brightness: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { pow: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { min: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { max: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { lt: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { le: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { gt: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { ge: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { eq: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { ne: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { and: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { or: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { fallback: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] } | { is: [field:` [`ExprInput`](#exprinput)`, text: string] } | { contains: [field:` [`ExprInput`](#exprinput)`, text: string] }`

An operation, written as an object with one key: the operation's name, holding its arguments.
For example `{ "add": ["$a", 1] }`. The second argument of `is` and `contains` is plain text,
not a field or a color.

{#callnode-neg .member}
`{` **`neg`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-neg){.headerlink}
: The value negated.

{#callnode-not .member}
`{` **`not`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-not){.headerlink}
: 1 where the value is at most 0.5, else 0.

{#callnode-abs .member}
`{` **`abs`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-abs){.headerlink}
: The absolute value.

{#callnode-sqrt .member}
`{` **`sqrt`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-sqrt){.headerlink}
: The square root. Negative values give a missing value.

{#callnode-sin .member}
`{` **`sin`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-sin){.headerlink}
: The sine of the value, an angle in radians.

{#callnode-cos .member}
`{` **`cos`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-cos){.headerlink}
: The cosine of the value, an angle in radians.

{#callnode-floor .member}
`{` **`floor`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-floor){.headerlink}
: The largest whole number at most the value.

{#callnode-ln .member}
`{` **`ln`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-ln){.headerlink}
: The natural logarithm. Values at most 0 give a missing value.

{#callnode-exp .member}
`{` **`exp`**`: [`[`ExprInput`](#exprinput)`] }` [¶](#callnode-exp){.headerlink}
: e raised to the value.

{#callnode-add .member}
`{` **`add`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-add){.headerlink}
: The sum of the two values.

{#callnode-sub .member}
`{` **`sub`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-sub){.headerlink}
: The first value minus the second.

{#callnode-mul .member}
`{` **`mul`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-mul){.headerlink}
: The product of the two values.

{#callnode-div .member}
`{` **`div`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-div){.headerlink}
: The first value divided by the second. Dividing by 0 gives a missing value.

{#callnode-rem .member}
`{` **`rem`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-rem){.headerlink}
: The remainder of the first value divided by the second, with the sign of the second: -1 and 3
  give 2.

{#callnode-brightness .member}
`{` **`brightness`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-brightness){.headerlink}
: The color with RGB multiplied by the factor, clamped to 0..1, preserving alpha.

{#callnode-pow .member}
`{` **`pow`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-pow){.headerlink}
: The first value raised to the power of the second.

{#callnode-min .member}
`{` **`min`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-min){.headerlink}
: The smaller of the two values.

{#callnode-max .member}
`{` **`max`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-max){.headerlink}
: The larger of the two values.

{#callnode-lt .member}
`{` **`lt`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-lt){.headerlink}
: 1 where the first value is less than the second, else 0.

{#callnode-le .member}
`{` **`le`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-le){.headerlink}
: 1 where the first value is at most the second, else 0.

{#callnode-gt .member}
`{` **`gt`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-gt){.headerlink}
: 1 where the first value is greater than the second, else 0.

{#callnode-ge .member}
`{` **`ge`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-ge){.headerlink}
: 1 where the first value is at least the second, else 0.

{#callnode-eq .member}
`{` **`eq`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-eq){.headerlink}
: 1 where the two values are equal, else 0. Colors compare too.

{#callnode-ne .member}
`{` **`ne`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-ne){.headerlink}
: 1 where the two values differ, else 0. Colors compare too.

{#callnode-and .member}
`{` **`and`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-and){.headerlink}
: 1 where both values are above 0.5, else 0.

{#callnode-or .member}
`{` **`or`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-or){.headerlink}
: 1 where either value is above 0.5, else 0.

{#callnode-fallback .member}
`{` **`fallback`**`: [`[`ExprInput`](#exprinput)`,` [`ExprInput`](#exprinput)`] }` [¶](#callnode-fallback){.headerlink}
: The first value, or the second where the first is missing.

{#callnode-is .member}
`{` **`is`**`: [field:` [`ExprInput`](#exprinput)`, text: string] }` [¶](#callnode-is){.headerlink}
: Whether a text field equals the plain text exactly.

{#callnode-contains .member}
`{` **`contains`**`: [field:` [`ExprInput`](#exprinput)`, text: string] }` [¶](#callnode-contains){.headerlink}
: Whether a text field contains the plain text, ignoring case. In a mark, the field must belong to
  the mark's own table.

(whennode)=

### `WhenNode`

{.signature}
`interface WhenNode`

The value of the first case whose condition holds, else `otherwise`.

{#whennode-when .member}
**`when`**`: [condition:` [`ExprInput`](#exprinput)`, value:` [`ExprInput`](#exprinput)`][]` [¶](#whennode-when){.headerlink}
: The cases, as `[condition, value]` pairs tried in order.

{#whennode-otherwise .member}
**`otherwise`**`:` [`ExprInput`](#exprinput) [¶](#whennode-otherwise){.headerlink}
: The value where no condition holds.

(matchnode)=

### `MatchNode`

{.signature}
`interface MatchNode`

The result of the first case a value equals, else `otherwise`.

{#matchnode-match .member}
**`match`**`:` [`ExprInput`](#exprinput) [¶](#matchnode-match){.headerlink}
: The value compared.

{#matchnode-cases .member}
**`cases`**`: [value: number | string, result:` [`ExprInput`](#exprinput)`][]` [¶](#matchnode-cases){.headerlink}
: The cases, as `[value, result]` pairs tried in order. A value is a number, which compares as
  `eq` does, or a text, which compares as `is` does.

{#matchnode-otherwise .member}
**`otherwise`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#matchnode-otherwise){.headerlink}
: The value where no case holds. Defaults to a missing value.

(scalenode)=

### `ScaleNode`

{.signature}
`interface ScaleNode`

A value mapped onto a range, clamped to the range.

{#scalenode-scale .member}
**`scale`**`: [low: number, high: number]` [¶](#scalenode-scale){.headerlink}
: The range.

{#scalenode-value .member}
**`value`**`:` [`ExprInput`](#exprinput) [¶](#scalenode-value){.headerlink}
: The value mapped.

{#scalenode-domain .member}
**`domain`**`?: [low: number, high: number] | 'all'` [¶](#scalenode-domain){.headerlink}
: The values mapped to the range's ends, or `all` for every value the input takes, in every frame
  of a sampled field, across every mark of the view that maps the same input: the input is then a
  field of the row, or joined to it, times a value plus a value. Defaults to the extent of the
  values shown.

{#scalenode-center .member}
**`center`**`?: number | null` [¶](#scalenode-center){.headerlink}
: The value mapped to the middle of the range. A domain that fits the values shown, or `all` of
  them, then reaches as far below it as above it, and `exponent` measures from it. A domain given
  as two values stays as given.

{#scalenode-exponent .member}
**`exponent`**`?: number | null` [¶](#scalenode-exponent){.headerlink}
: Maps each value by its distance from `center`, or from 0 without one, raised to this power with
  its sign kept. The domain's ends map the same way. Defaults to 1, a linear mapping.

(colormapnode)=

### `ColormapNode`

{.signature}
`interface ColormapNode`

A value mapped through a colormap.

{#colormapnode-colormap .member}
**`colormap`**`:` [`Colormap`](#colormap) [¶](#colormapnode-colormap){.headerlink}
: The colormap.

{#colormapnode-value .member}
**`value`**`:` [`ExprInput`](#exprinput) [¶](#colormapnode-value){.headerlink}
: The value mapped. A categorical map takes each value's integer part as its category, or with
  `values`, the place among them of the one it equals.

{#colormapnode-domain .member}
**`domain`**`?: [low: number, high: number] | 'all'` [¶](#colormapnode-domain){.headerlink}
: The values mapped to the colormap's ends, or `all` for every value the input takes, in every
  frame of a sampled field, across every mark of the view that maps the same input through the
  same colormap: the input is then a field of the row, or joined to it, times a value plus a
  value. Defaults to the extent of the values shown. A categorical map ignores it.

{#colormapnode-center .member}
**`center`**`?: number | null` [¶](#colormapnode-center){.headerlink}
: The value mapped to the middle of the colormap, as a scale's `center` is: 0 keeps zero in the
  middle of a diverging map. A categorical map ignores it.

{#colormapnode-exponent .member}
**`exponent`**`?: number | null` [¶](#colormapnode-exponent){.headerlink}
: The power each value's distance from `center` is raised to, as a scale's `exponent` is. Defaults
  to 1. A categorical map ignores it.

(state)=

### `State`

{.signature}
`type State = 'selected' | 'hovered' | 'related' | 'pointer' | 'elapsed' | 'zoom' | 'coordinate'`

View state of each row: `selected`, `hovered`, `related` (one reference from a selected or
hovered row), `pointer` (CSS pixels from a vertex to the pointer), `elapsed` (seconds since the
view was created), `zoom` (the camera's zoom), or `coordinate` (the axis coordinate shown, or
each sample's).

(colormap)=

### `Colormap`

{.signature}
`type Colormap =` [`ColormapName`](#colormapname) `|` [`CustomColormap`](#customcolormap)

Colors for a range of values: a catalog name, or your own colors.

(colormapname)=

### `ColormapName`

{.signature}
`type ColormapName = 'amber' | 'amp' | 'batlow' | 'cividis' | 'crest' | 'deep' | 'devon' | 'flare' | 'grays' | 'haline' | 'inferno' | 'lajolla' | 'magma' | 'mako' | 'oslo' | 'plasma' | 'rocket' | 'thermal' | 'turku' | 'viridis' | 'balance' | 'berlin' | 'brbg' | 'broc' | 'coolwarm' | 'cork' | 'icefire' | 'managua' | 'piyg' | 'puor' | 'rdbu' | 'spectral' | 'vanimo' | 'vik' | 'vlag' | 'phase' | 'romao' | 'twilight' | 'dark2' | 'okabeito' | 'paired' | 'set2' | 'tab10' | 'tab20' | 'tableau10' | 'turbo'`

A colormap from the catalog.

(colormapkind)=

### `ColormapKind`

{.signature}
`type ColormapKind = 'sequential' | 'diverging' | 'cyclic' | 'categorical'`

How a colormap maps values: `sequential` and `diverging` maps clamp, `cyclic` maps wrap, and
`categorical` maps give each integer its own color.

{#colormapkind-sequential .member}
**`'sequential'`** [¶](#colormapkind-sequential){.headerlink}
: Low to high.

{#colormapkind-diverging .member}
**`'diverging'`** [¶](#colormapkind-diverging){.headerlink}
: Below and above a midpoint.

{#colormapkind-cyclic .member}
**`'cyclic'`** [¶](#colormapkind-cyclic){.headerlink}
: Around a circle: values wrap.

{#colormapkind-categorical .member}
**`'categorical'`** [¶](#colormapkind-categorical){.headerlink}
: Distinct colors for distinct integers.

(customcolormap)=

### `CustomColormap`

{.signature}
`interface CustomColormap`

A custom colormap: its kind, its colors, and for a categorical map, its categories' values and
names.

{#customcolormap-kind .member}
**`kind`**`:` [`ColormapKind`](#colormapkind) [¶](#customcolormap-kind){.headerlink}
: How the colors map values.

{#customcolormap-colors .member}
**`colors`**`: (`[`Color`](#color) `| [number,` [`Color`](#color)`])[]` [¶](#customcolormap-colors){.headerlink}
: The colors, blended in OKLab. Each is a color, spaced evenly between its neighbors like a CSS
  gradient, or a `[place, color]` pair with a place from 0 to 1. Places must ascend. A categorical
  map takes one color per category, without places, at most 256.

{#customcolormap-values .member}
**`values`**`?: (number | string)[]` [¶](#customcolormap-values){.headerlink}
: Each category's value in category order, a number or a text. A row whose value equals
  `values[i]` takes color `i`, and a row whose value is none of them takes the theme's `missing`
  color. Without it, a value's integer part is its category. Categorical maps only.

{#customcolormap-categories .member}
**`categories`**`?: string[]` [¶](#customcolormap-categories){.headerlink}
: The category names in category order, shown in legends. Defaults to the values as written.
  Categorical maps only.

## Rows, cameras, and queries

Identifying rows, framing them, and querying them.

(id)=

### `Id`

{.signature}
`type Id = number | string`

A row's id: a whole number from 0, or a text. A number above 2^53 - 1 is written as its decimal
text, which names the same row.

(ids)=

### `Ids`

{.signature}
`type Ids = (`[`Id`](#id) `| null)[] | { count: number }`

Row ids: a list of numbers or texts, or `{count}` for rows 0 to count - 1. In a reference, null
names no row.

{#ids-count .member}
`{` **`count`**`: number }` [¶](#ids-count){.headerlink}
: The number of rows, whose ids are 0 to count - 1.

(row)=

### `Row`

{.signature}
`interface Row`

One row, identified by dataset name, table name, and id. It stays valid across any change that
keeps those names and the id.

{#row-data .member}
**`data`**`: string` [¶](#row-data){.headerlink}
: The dataset's name.

{#row-table .member}
**`table`**`: string` [¶](#row-table){.headerlink}
: The table's name.

{#row-id .member}
**`id`**`:` [`Id`](#id) [¶](#row-id){.headerlink}
: The row's id in the table.

(rows)=

### `Rows`

{.signature}
`interface Rows`

Rows of one table in a dataset, by id. Views use it for selections, fits, and the rows events
report.

{#rows-data .member}
**`data`**`: string` [¶](#rows-data){.headerlink}
: The dataset's name.

{#rows-table .member}
**`table`**`: string` [¶](#rows-table){.headerlink}
: The table's name.

{#rows-ids .member}
**`ids`**`:` [`Id`](#id)`[]` [¶](#rows-ids){.headerlink}
: The rows' ids in the table.

(camera)=

### `Camera`

{.signature}
`type Camera = { … } | { … }`

Where a view looks.

A camera over the earth or a plane: the point on the ground it looks at and turns about, its
zoom, its tilt, and its rotation.

{#camera-center .member}
**`center`**`: [number, number]` [¶](#camera-center){.headerlink}
: The point on the ground in the middle of the view: longitude and latitude in degrees on the
  earth, x and y on a plane.

{#camera-zoom .member}
**`zoom`**`: number` [¶](#camera-zoom){.headerlink}
: How large the ground at the center draws: the web mercator zoom level on the earth, and
  elsewhere log₂ of CSS pixels per unit.

{#camera-pitch .member}
**`pitch`**`: number` [¶](#camera-pitch){.headerlink}
: Tilt in degrees from looking straight down, up to 75. Looking straight down, elevation only
  decides which rows show on top, and each row draws over its ground position. Rows rise into view
  over the first 10° of tilt.

{#camera-bearing .member}
**`bearing`**`: number` [¶](#camera-bearing){.headerlink}
: Degrees clockwise from north, or from up on a plane.

A plot camera: the x range shown, the value range, or `null` to fit the values in view, and how
the x range follows the view's axis coordinate.

{#camera-x .member}
**`x`**`: [number, number]` [¶](#camera-x){.headerlink}
: The x-axis range shown.

{#camera-y .member}
**`y`**`?: [number, number] | null` [¶](#camera-y){.headerlink}
: The value range shown, or `null` to fit the values in view.

{#camera-follow .member}
**`follow`**`?:` [`Follow`](#follow) `| null` [¶](#camera-follow){.headerlink}
: How the x range follows the view's axis coordinate, as a playhead moves it. `null` leaves the
  range where it is. Zooming keeps following, at the new width. Panning along x stops it. A plot
  whose lines trace `[x, y]` shows a field across it, so its range stays where it is.

(follow)=

### `Follow`

{.signature}
`type Follow = 'trail' | 'grow' | 'page' | 'center'`

How a plot's x range follows the view's axis coordinate.

{#follow-trail .member}
**`'trail'`** [¶](#follow-trail){.headerlink}
: The range keeps its width and ends at the coordinate: the last of a recording, as it grows.

{#follow-grow .member}
**`'grow'`** [¶](#follow-grow){.headerlink}
: The range keeps its start and ends at the coordinate, so it holds ever more.

{#follow-page .member}
**`'page'`** [¶](#follow-page){.headerlink}
: The range keeps its width and moves a whole width at a time, to the page that holds the
  coordinate.

{#follow-center .member}
**`'center'`** [¶](#follow-center){.headerlink}
: The range keeps its width, centered on the coordinate.

(fit)=

### `Fit`

{.signature}
`type Fit = 'all' | { rows:` [`Rows`](#rows)`[] } | { tables:` [`TableInput`](#tableinput)`[] } | { reveal:` [`Row`](#row) `} | { bounds: { … } }`

The target of a view's fit.

{#fit-all .member}
**`'all'`** [¶](#fit-all){.headerlink}
: Everything drawn.

{#fit-rows .member}
`{` **`rows`**`:` [`Rows`](#rows)`[] }` [¶](#fit-rows){.headerlink}
: These rows.

{#fit-tables .member}
`{` **`tables`**`:` [`TableInput`](#tableinput)`[] }` [¶](#fit-tables){.headerlink}
: Every row of these tables, each `[data, table]`.

{#fit-reveal .member}
`{` **`reveal`**`:` [`Row`](#row) `}` [¶](#fit-reveal){.headerlink}
: Brings this row into view, keeping the zoom. Asked for while another fit is due, it follows that
  fit.

{#fit-bounds .member}
`{` **`bounds`**`: { min: [number, number, number]; max: [number, number, number] } }` [¶](#fit-bounds){.headerlink}
: The box from `min` to `max`: x, y, and elevation.

  {#fit-bounds-min .member}
  **`min`**`: [number, number, number]` [¶](#fit-bounds-min){.headerlink}
  : The minimum corner.

  {#fit-bounds-max .member}
  **`max`**`: [number, number, number]` [¶](#fit-bounds-max){.headerlink}
  : The maximum corner.

(arrange)=

### `Arrange`

{.signature}
`type Arrange = 'unplaced' | 'all'`

Which vertex rows [`view.arrange`](#view-arrange) lays out.

{#arrange-unplaced .member}
**`'unplaced'`** [¶](#arrange-unplaced){.headerlink}
: The rows without a position.

{#arrange-all .member}
**`'all'`** [¶](#arrange-all){.headerlink}
: Every row, positions given or not.

(query)=

### `Query`

{.signature}
`interface Query`

The rows of a table to read back, run through the expressions marks draw with.

{#query-of .member}
**`of`**`: string` [¶](#query-of){.headerlink}
: The table to read.

{#query-ids .member}
**`ids`**`?:` [`Ids`](#ids) `| null` [¶](#query-ids){.headerlink}
: The rows to read, in this order unless sorted. Defaults to every row. Ids that name no row are
  skipped.

{#query-filter .member}
**`filter`**`?:` [`ExprInput`](#exprinput) `| null` [¶](#query-filter){.headerlink}
: Keeps only the rows for which this is true.

{#query-sort .member}
**`sort`**`?: [`[`ExprInput`](#exprinput)`,` [`Order`](#order)`][]` [¶](#query-sort){.headerlink}
: Keys to sort by. Each key breaks ties left by the keys before it. Rows where a key has no value
  sort last, and rows equal on every key keep their order.

{#query-offset .member}
**`offset`**`?: number` [¶](#query-offset){.headerlink}
: How many of the kept rows to skip.

{#query-limit .member}
**`limit`**`?: number | null` [¶](#query-limit){.headerlink}
: The most rows to return. When sorting with a limit, the first `offset + limit` rows are selected
  in linear time and only those are sorted.

{#query-select .member}
**`select`**`?: { [name: string]:` [`ExprInput`](#exprinput) `} | null` [¶](#query-select){.headerlink}
: Fields to return, by output name. A plain field returns that field as stored, and any other
  expression returns numbers. Defaults to every field. An empty object returns the ids alone.

{#query-at .member}
**`at`**`?: number | null` [¶](#query-at){.headerlink}
: The axis coordinate at which sampled fields are read. Defaults to their last frame.

(enveloperequest)=

### `EnvelopeRequest`

{.signature}
`interface EnvelopeRequest`

A request for each row's least and greatest value of a sampled field over equal spans of the
axis. It reads field `field` of table `table` over `spans` equal spans from `range[0]` to
`range[1]`, for every row or for the rows in `ids`, in that order. Like a query, it is plain
data that deserializes from JSON.

{#enveloperequest-table .member}
**`table`**`: string` [¶](#enveloperequest-table){.headerlink}
: The table to read.

{#enveloperequest-field .member}
**`field`**`: string` [¶](#enveloperequest-field){.headerlink}
: The sampled field to read.

{#enveloperequest-range .member}
**`range`**`: [number, number]` [¶](#enveloperequest-range){.headerlink}
: The axis range the spans cover, `[first, last]`. Both are finite, with `first <= last`.

{#enveloperequest-spans .member}
**`spans`**`: number` [¶](#enveloperequest-spans){.headerlink}
: The number of equal spans to divide the range into. At least 1.

{#enveloperequest-ids .member}
**`ids`**`?:` [`Ids`](#ids) `| null` [¶](#enveloperequest-ids){.headerlink}
: The rows to read, in this order. Defaults to every row.

## Results

View events and hits, dataset descriptions and values, and frame statistics.

(viewevent)=

### `ViewEvent`

{.signature}
`type ViewEvent = { type: 'click'; detail: { … } } | { type: 'open'; detail: { … } } | { type: 'menu'; detail: { … } } | { type: 'drag'; detail: { … } } | { type: 'connect'; detail: { … } } | { type: 'delete'; detail: { … } } | { type: 'hovered'; detail: { … } } | { type: 'selection'; detail: { … } } | { type: 'camera'; detail:` [`Camera`](#camera) `} | { type: 'at'; detail: number } | { type: 'area'; detail: [number, number, number, number] } | { type: 'domains'; detail: ([number, number] | null)[] } | { type: 'waiting'; detail:` [`Waiting`](#waiting) `} | { type: 'failures'; detail:` [`Failure`](#failure)`[] } | { type: 'error'; detail:` [`Failure`](#failure) `}`

Something that happened in a view, as [`view.on`](#view-on) reports it.

{#viewevent-click .member}
**`'click'`** [¶](#viewevent-click){.headerlink}
: A row was clicked.

  {#viewevent-click-hit .member}
  **`hit`**`:` [`Hit`](#hit) [¶](#viewevent-click-hit){.headerlink}
  : The row.

  {#viewevent-click-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-click-trigger){.headerlink}
  : How the user clicked it.

{#viewevent-open .member}
**`'open'`** [¶](#viewevent-open){.headerlink}
: A row was double-clicked, or Enter was pressed on the row the keyboard points at.

  {#viewevent-open-hit .member}
  **`hit`**`:` [`Hit`](#hit) [¶](#viewevent-open-hit){.headerlink}
  : The row.

  {#viewevent-open-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-open-trigger){.headerlink}
  : How the user opened it.

{#viewevent-menu .member}
**`'menu'`** [¶](#viewevent-menu){.headerlink}
: A context menu was requested: by a secondary click (or a Control-click on Apple platforms), the
  menu key or Shift+F10, or a touch or pen held still. Lists the rows under the trigger's point,
  for a menu of actions on them.

  {#viewevent-menu-hits .member}
  **`hits`**`:` [`Hit`](#hit)`[]` [¶](#viewevent-menu-hits){.headerlink}
  : The rows under the point, nearest first.

  {#viewevent-menu-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-menu-trigger){.headerlink}
  : How the user asked.

{#viewevent-drag .member}
**`'drag'`** [¶](#viewevent-drag){.headerlink}
: A row of a draggable mark is dragged. The drag starts once the pointer moves more than 4 CSS
  pixels from where it pressed the row.

  {#viewevent-drag-phase .member}
  **`phase`**`:` [`Phase`](#phase) [¶](#viewevent-drag-phase){.headerlink}
  : Whether the drag starts, moves, or ends.

  {#viewevent-drag-hit .member}
  **`hit`**`:` [`Hit`](#hit) [¶](#viewevent-drag-hit){.headerlink}
  : The row dragged, as it was hit.

  {#viewevent-drag-position .member}
  **`position`**`: [number, number, number]` [¶](#viewevent-drag-position){.headerlink}
  : The row's new position in the space's coordinates. It is the hit point moved with the pointer
    since the press, at the depth where the drag started, so a vertex keeps its offset from the
    pointer.

  {#viewevent-drag-patch .member}
  **`patch`**`:` [`Patch`](#patch) `| null` [¶](#viewevent-drag-patch){.headerlink}
  : The patch that moves the row there, by writing its mark's position fields or point geometry.
    `null` when its position is not a pair of fields.

  {#viewevent-drag-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-drag-trigger){.headerlink}
  : The pointer.

{#viewevent-connect .member}
**`'connect'`** [¶](#viewevent-connect){.headerlink}
: A connection was drawn where an input in [`controls.gestures`](#controls-gestures) connects: from a vertex with that
  input, or by dragging an edge's end off it.

  {#viewevent-connect-from .member}
  **`from`**`:` [`End`](#end) [¶](#viewevent-connect-from){.headerlink}
  : The end it was drawn from. For a dragged edge end, the edge's other end.

  {#viewevent-connect-to .member}
  **`to`**`:` [`End`](#end) `| null` [¶](#viewevent-connect-to){.headerlink}
  : The vertex it was released over, if any.

  {#viewevent-connect-edge .member}
  **`edge`**`:` [`Row`](#row) `| null` [¶](#viewevent-connect-edge){.headerlink}
  : The edge whose end was dragged off. `to` replaces that end.

  {#viewevent-connect-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-connect-trigger){.headerlink}
  : Where it was released.

{#viewevent-delete .member}
**`'delete'`** [¶](#viewevent-delete){.headerlink}
: Delete or Backspace was pressed with rows selected and [`controls.delete`](#controls-delete) on.

  {#viewevent-delete-rows .member}
  **`rows`**`:` [`Rows`](#rows)`[]` [¶](#viewevent-delete-rows){.headerlink}
  : The rows selected.

  {#viewevent-delete-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-delete-trigger){.headerlink}
  : The key.

{#viewevent-hovered .member}
**`'hovered'`** [¶](#viewevent-hovered){.headerlink}
: The hovered row changed, or the sample hovered on a line tracing a sampled field:
  [`view.hovered`](#view-hovered).

  {#viewevent-hovered-hit .member}
  **`hit`**`:` [`Hit`](#hit) `| null` [¶](#viewevent-hovered-hit){.headerlink}
  : The row now hovered, or `null` if no row is.

  {#viewevent-hovered-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) [¶](#viewevent-hovered-trigger){.headerlink}
  : The pointer, or the keys.

{#viewevent-selection .member}
**`'selection'`** [¶](#viewevent-selection){.headerlink}
: The selection changed: [`view.selection`](#view-selection).

  {#viewevent-selection-rows .member}
  **`rows`**`:` [`Rows`](#rows)`[]` [¶](#viewevent-selection-rows){.headerlink}
  : The rows selected now.

  {#viewevent-selection-trigger .member}
  **`trigger`**`:` [`Trigger`](#trigger) `| null` [¶](#viewevent-selection-trigger){.headerlink}
  : How the user changed it, or `null` when the data dropped rows from it.

{#viewevent-camera .member}
**`'camera'`**`:` [`Camera`](#camera) [¶](#viewevent-camera){.headerlink}
: The camera moved: [`view.camera`](#view-camera). A gesture, fit, flight, coast, or orbit moved it, or it moved
  back within its zoom and pan limits after the view's size, insets, or space changed.

{#viewevent-at .member}
**`'at'`**`: number` [¶](#viewevent-at){.headerlink}
: The axis coordinate shown changed: [`view.at`](#view-at). A drag of a plot's playhead line, or a click
  elsewhere on the plot, moved it (see [`controls.gestures`](#controls-gestures)).

{#viewevent-area .member}
**`'area'`**`: [number, number, number, number]` [¶](#viewevent-area){.headerlink}
: Where marks draw changed: [`view.area`](#view-area), `[x, y, width, height]` in CSS pixels. The view's size,
  its insets, or its guides changed it.

{#viewevent-domains .member}
**`'domains'`**`: ([number, number] | null)[]` [¶](#viewevent-domains){.headerlink}
: The domain a mark's color maps through changed: [`view.domains`](#view-domains), one per mark.

{#viewevent-waiting .member}
**`'waiting'`**`:` [`Waiting`](#waiting) [¶](#viewevent-waiting){.headerlink}
: The work the last frame waited on changed: [`view.waiting`](#view-waiting). Empty once frames are complete.

{#viewevent-failures .member}
**`'failures'`**`:` [`Failure`](#failure)`[]` [¶](#viewevent-failures){.headerlink}
: The failures changed: [`view.failures`](#view-failures). Each option that draws as if unset, each mark that draws
  nothing, and each tile source that could not be fetched, with why. Empty once everything draws.

{#viewevent-error .member}
**`'error'`**`:` [`Failure`](#failure) [¶](#viewevent-error){.headerlink}
: The view can't draw: the device was lost, a limit was reached, latkit stopped, a fetch or text
  failed. Reported once. Shots and videos fail with it.

(hit)=

### `Hit`

{.signature}
`interface Hit`

A row under a point, as the frame drew it.

{#hit-row .member}
**`row`**`:` [`Row`](#row) [¶](#hit-row){.headerlink}
: The row.

{#hit-mark .member}
**`mark`**`?: string` [¶](#hit-mark){.headerlink}
: The name of the mark that drew it, if the mark has one. It tells apart two marks of one table.

{#hit-point .member}
**`point`**`: [number, number]` [¶](#hit-point){.headerlink}
: The row's point nearest the probe, in CSS pixels from the top left: a vertex's middle, or the
  nearest point of a stroke or triangle.

{#hit-position .member}
**`position`**`: [number, number, number]` [¶](#hit-position){.headerlink}
: That point in the space's coordinates: x, y, and elevation.

{#hit-distance .member}
**`distance`**`: number` [¶](#hit-distance){.headerlink}
: CSS pixels from the probe to the row.

{#hit-sample .member}
**`sample`**`?:` [`Sample`](#sample) [¶](#hit-sample){.headerlink}
: The sample hit, if the hit is on a line tracing a sampled field.

(end)=

### `End`

{.signature}
`interface End`

A vertex a connection ends at.

{#end-row .member}
**`row`**`:` [`Row`](#row) [¶](#end-row){.headerlink}
: The vertex.

(failure)=

### `Failure`

{.signature}
`interface Failure`

A failure as JSON, in the same form as the npm package's [`LatkitError`](#latkiterror).

{#failure-code .member}
**`code`**`: 'invalid' | 'unsupported' | 'limit' | 'io' | 'device-lost' | 'cancelled' | 'timeout'` [¶](#failure-code){.headerlink}
: The kind of failure. See [`LatkitError.code`](#latkiterror-code).

{#failure-message .member}
**`message`**`: string` [¶](#failure-message){.headerlink}
: A description of what failed, starting with the path of an invalid input.

{#failure-reason .member}
**`reason`**`: string` [¶](#failure-reason){.headerlink}
: Why it failed, without the path or the kind of failure: what to show beside the input at `path`.

{#failure-path .member}
**`path`**`?: string` [¶](#failure-path){.headerlink}
: For `invalid` failures, the path of the invalid input, such as `marks[2].color`.

{#failure-steps .member}
**`steps`**`?: (string | number)[]` [¶](#failure-steps){.headerlink}
: For `invalid` failures, the path as its steps, each a name or an index into a list, such as
  `["marks", 2, "color"]`.

(phase)=

### `Phase`

{.signature}
`type Phase = 'start' | 'move' | 'end' | 'cancel'`

The phase of a `Drag`.

{#phase-start .member}
**`'start'`** [¶](#phase-start){.headerlink}
: The pointer moved far enough to drag.

{#phase-move .member}
**`'move'`** [¶](#phase-move){.headerlink}
: The pointer moved.

{#phase-end .member}
**`'end'`** [¶](#phase-end){.headerlink}
: The pointer was released.

{#phase-cancel .member}
**`'cancel'`** [¶](#phase-cancel){.headerlink}
: The drag was cancelled: the platform took the pointer, or the view lost focus. Its `position`
  and `patch` put the row back where the drag started.

(trigger)=

### `Trigger`

{.signature}
`interface Trigger`

Where the user acted, with which modifier keys and device. For keyboard input, the point is the
row the keys point at, or else the pointer, or else the view's middle.

{#trigger-point .member}
**`point`**`: [number, number]` [¶](#trigger-point){.headerlink}
: CSS pixels from the top left.

{#trigger-modifiers .member}
**`modifiers`**`:` [`Modifiers`](#modifiers) [¶](#trigger-modifiers){.headerlink}
: The modifier keys held.

{#trigger-device .member}
**`device`**`:` [`Device`](#device) [¶](#trigger-device){.headerlink}
: The device used.

(device)=

### `Device`

{.signature}
`type Device = 'mouse' | 'pen' | 'touch' | 'keyboard'`

The input device.

{#device-mouse .member}
**`'mouse'`** [¶](#device-mouse){.headerlink}
: A mouse or a trackpad.

{#device-pen .member}
**`'pen'`** [¶](#device-pen){.headerlink}
: A pen.

{#device-touch .member}
**`'touch'`** [¶](#device-touch){.headerlink}
: A finger. Picks find rows up to 8 CSS pixels farther away.

{#device-keyboard .member}
**`'keyboard'`** [¶](#device-keyboard){.headerlink}
: The keyboard.

(modifiers)=

### `Modifiers`

{.signature}
`interface Modifiers`

Modifier keys held during an input.

{#modifiers-shift .member}
**`shift`**`: boolean` [¶](#modifiers-shift){.headerlink}
: Shift.

{#modifiers-control .member}
**`control`**`: boolean` [¶](#modifiers-control){.headerlink}
: Control.

{#modifiers-alt .member}
**`alt`**`: boolean` [¶](#modifiers-alt){.headerlink}
: Alt or Option.

{#modifiers-meta .member}
**`meta`**`: boolean` [¶](#modifiers-meta){.headerlink}
: Meta: Command or Windows.

(description)=

### `Description`

{.signature}
`interface Description`

A summary of a dataset: its tables with their rows and fields, the axis sampled fields are
recorded over, and the part of the axis they cover.

{#description-name .member}
**`name`**`: string` [¶](#description-name){.headerlink}
: The dataset's name.

{#description-axis .member}
**`axis`**`: [string, string] | null` [¶](#description-axis){.headerlink}
: The axis name and unit, if set.

{#description-span .member}
**`span`**`: [number, number] | null` [¶](#description-span){.headerlink}
: The first and last axis coordinates held by any sampled field, or `null` if no field holds any.

{#description-tables .member}
**`tables`**`:` [`TableDescription`](#tabledescription)`[]` [¶](#description-tables){.headerlink}
: Its tables, sorted by name.

(tabledescription)=

### `TableDescription`

{.signature}
`interface TableDescription`

A summary of one table: its row count and its fields, sorted by name.

{#tabledescription-name .member}
**`name`**`: string` [¶](#tabledescription-name){.headerlink}
: The table's name.

{#tabledescription-rows .member}
**`rows`**`: number` [¶](#tabledescription-rows){.headerlink}
: The number of rows.

{#tabledescription-fields .member}
**`fields`**`:` [`FieldDescription`](#fielddescription)`[]` [¶](#tabledescription-fields){.headerlink}
: Its fields, sorted by name.

(fielddescription)=

### `FieldDescription`

{.signature}
`interface FieldDescription`

A summary of one field: its kind, plus its target table or axis span where those apply.

{#fielddescription-name .member}
**`name`**`: string` [¶](#fielddescription-name){.headerlink}
: The field's name.

{#fielddescription-kind .member}
**`kind`**`:` [`Kind`](#kind) [¶](#fielddescription-kind){.headerlink}
: The kind of values it holds.

{#fielddescription-to .member}
**`to`**`?: string` [¶](#fielddescription-to){.headerlink}
: For a reference, the target table.

{#fielddescription-span .member}
**`span`**`?: [number, number]` [¶](#fielddescription-span){.headerlink}
: For a sampled field, the first and last axis coordinates it holds.

(tilesdescription)=

### `TilesDescription`

{.signature}
`interface TilesDescription`

What a tile source holds, as its index says. See [`tiles.describe`].

{#tilesdescription-attribution .member}
**`attribution`**`: string | null` [¶](#tilesdescription-attribution){.headerlink}
: The credit the source asks to be shown with its tiles, as the source writes it, which may be
  HTML. `null` when it asks for none.

{#tilesdescription-zooms .member}
**`zooms`**`: [number, number] | null` [¶](#tilesdescription-zooms){.headerlink}
: The lowest and highest zoom the source has tiles for. `null` for time tiles.

{#tilesdescription-bounds .member}
**`bounds`**`: [number, number, number, number] | null` [¶](#tilesdescription-bounds){.headerlink}
: The area its tiles cover: west, south, east, and north, in degrees. `null` for time tiles.

{#tilesdescription-layers .member}
**`layers`**`:` [`LayerDescription`](#layerdescription)`[]` [¶](#tilesdescription-layers){.headerlink}
: The layers a vector source lists, each a table that marks can draw. Empty when it lists none, as
  a URL template and time tiles do.

(layerdescription)=

### `LayerDescription`

{.signature}
`interface LayerDescription`

A summary of one layer of a vector tile source.

{#layerdescription-name .member}
**`name`**`: string` [¶](#layerdescription-name){.headerlink}
: The layer's name, which names its table.

{#layerdescription-description .member}
**`description`**`?: string` [¶](#layerdescription-description){.headerlink}
: What the source says the layer holds, if anything.

{#layerdescription-zooms .member}
**`zooms`**`?: [number, number]` [¶](#layerdescription-zooms){.headerlink}
: The lowest and highest zoom whose tiles have the layer, when the source states them.

{#layerdescription-fields .member}
**`fields`**`:` [`FieldDescription`](#fielddescription)`[]` [¶](#layerdescription-fields){.headerlink}
: The properties of its features, each a field of its table, sorted by name.

(kind)=

### `Kind`

{.signature}
`type Kind = 'number' | 'bool' | 'text' | 'point' | 'path' | 'parts' | 'polygons' | 'reference' | 'sampled'`

The kind of values a field holds.

{#kind-number .member}
**`'number'`** [¶](#kind-number){.headerlink}
: Numbers.

{#kind-bool .member}
**`'bool'`** [¶](#kind-bool){.headerlink}
: Booleans.

{#kind-text .member}
**`'text'`** [¶](#kind-text){.headerlink}
: Texts.

{#kind-point .member}
**`'point'`** [¶](#kind-point){.headerlink}
: `[x, y]` points.

{#kind-path .member}
**`'path'`** [¶](#kind-path){.headerlink}
: Paths of points.

{#kind-parts .member}
**`'parts'`** [¶](#kind-parts){.headerlink}
: Parts: the rings of a polygon, or the paths of a multi-path.

{#kind-polygons .member}
**`'polygons'`** [¶](#kind-polygons){.headerlink}
: Polygons of rings.

{#kind-reference .member}
**`'reference'`** [¶](#kind-reference){.headerlink}
: Rows of another table, by id.

{#kind-sampled .member}
**`'sampled'`** [¶](#kind-sampled){.headerlink}
: Numbers sampled over the dataset's axis.

(value)=

### `Value`

{.signature}
`type Value = number | boolean | string | null | [number, number] | unknown[][]`

A value read from a dataset: a number (`null` when not finite), boolean, or text; a geometry as
nested `[x, y]` points; a reference as the id of the row it names.

(sample)=

### `Sample`

{.signature}
`interface Sample`

Where a hit lies on a line tracing a sampled field: the frame nearest it, and the axis
coordinate and values the line draws at the hit itself.

{#sample-frame .member}
**`frame`**`:` [`Id`](#id) [¶](#sample-frame){.headerlink}
: The frame nearest the hit, numbered from the first ever recorded, or where the line draws
  buckets of frames, the middle one of the nearest. JSON uses a decimal string above 2^53 - 1.

{#sample-at .member}
**`at`**`: number` [¶](#sample-at){.headerlink}
: The axis coordinate at the hit, between those of the samples on either side. Where a line of
  `[x, y]` crosses itself, each branch gives its own.

{#sample-value .member}
**`value`**`: number` [¶](#sample-value){.headerlink}
: The value the line draws up the plot at the hit, at the trace's scale.

{#sample-across .member}
**`across`**`?: number` [¶](#sample-across){.headerlink}
: For a line of `[x, y]`, the value it draws across the plot at the hit. Every hit on such a line
  has it.

(stats)=

### `Stats`

{.signature}
`interface Stats`

Counters describing a view's frames.

{#stats-frames .member}
**`frames`**`: number` [¶](#stats-frames){.headerlink}
: Frames rendered.

{#stats-rows .member}
**`rows`**`: number` [¶](#stats-rows){.headerlink}
: Rows of every mark's table.

{#stats-drawn .member}
**`drawn`**`: number` [¶](#stats-drawn){.headerlink}
: Rows the marks draw: every row of a fully drawn table, and the rows in the tiles in view of a
  paged table.

{#stats-draws .member}
**`draws`**`: number` [¶](#stats-draws){.headerlink}
: Draw calls the last frame recorded, label draws included.

{#stats-instances .member}
**`instances`**`: number` [¶](#stats-instances){.headerlink}
: Instances the last frame's draws drew: points, segments, triangles, and glyphs. An upper bound
  for segments, which the GPU may cull.

{#stats-tiles .member}
**`tiles`**`: number` [¶](#stats-tiles){.headerlink}
: Fetched tiles the view draws, across all tile sources.

{#stats-tilesloading .member}
**`tilesLoading`**`: number` [¶](#stats-tilesloading){.headerlink}
: Tiles being fetched or decoded, across all tile sources.

{#stats-cpums .member}
**`cpuMs`**`: number` [¶](#stats-cpums){.headerlink}
: Milliseconds the last frame took to record on the CPU.

{#stats-gpums .member}
**`gpuMs`**`: number` [¶](#stats-gpums){.headerlink}
: Milliseconds the GPU works on each frame, without the time it waits between the frame's
  commands: the median of recently measured frames. 0 if the device cannot measure GPU time.

(waiting)=

### `Waiting`

{.signature}
`type Waiting = ('compiling' | 'data' | 'derived' | 'labels' | 'fit' | 'marks')[]`

What a frame still waits on: pipelines the scene draws with, which compile before the view draws
anything new (`compiling`); pages uploading, or tables not yet built from them (`data`);
layouts, lanes, shapes, tiles, or pyramids (`derived`); label texts being read back, or not yet
set (`labels`); a fit due or being measured (`fit`); segment counts, or a transition starting
(`marks`). Empty once the frame is complete.

(work)=

### `Work`

{.signature}
`interface Work`

Counts of the work a [`Gpu`](#gpu) has done since it was created. Subtract two snapshots to get the work
between them.

{#work-uploaded .member}
**`uploaded`**`: number` [¶](#work-uploaded){.headerlink}
: Bytes of data pages uploaded.

{#work-uploads .member}
**`uploads`**`: number` [¶](#work-uploads){.headerlink}
: Data pages, or pieces of pages, uploaded. A change's uploads count pages here and bytes in
  `uploaded`.

{#work-written .member}
**`written`**`: number` [¶](#work-written){.headerlink}
: Bytes written other than pages: uniforms, programs, label runs, the selection, and textures.

{#work-evaluated .member}
**`evaluated`**`: number` [¶](#work-evaluated){.headerlink}
: Rows whose channels the GPU evaluated.

{#work-resolved .member}
**`resolved`**`: number` [¶](#work-resolved){.headerlink}
: Edge rows whose endpoints the GPU resolved to resident vertex rows. These are rows that changed,
  plus every row of a page that references a vertex now resident elsewhere.

{#work-cleared .member}
**`cleared`**`: number` [¶](#work-cleared){.headerlink}
: Bytes of per-row word pages the GPU cleared before reading their initial state.

{#work-packed .member}
**`packed`**`: number` [¶](#work-packed){.headerlink}
: Rows packed into pages of a paged table's draw order. Each page is packed once, the first time a
  view draws it, and again only when a write changes its rows.

{#work-readbacks .member}
**`readbacks`**`: number` [¶](#work-readbacks){.headerlink}
: Readbacks from the GPU: probes, queries, fits, label texts, segment counts, and pictures. Frame
  timer readbacks, which only some devices support, are not counted.

{#work-jobs .member}
**`jobs`**`: number` [¶](#work-jobs){.headerlink}
: Jobs started: layouts, routes, lanes, triangulations, pyramids, and tiles. They run on the
  host's workers, or immediately without a host.

{#work-texts .member}
**`texts`**`: number` [¶](#work-texts){.headerlink}
: Label texts the host was asked to rasterize.

{#work-pipelines .member}
**`pipelines`**`: number` [¶](#work-pipelines){.headerlink}
: Pipelines compiled. In a browser, a view or shot queues each ahead of use; driver compilation
  can still block the browser thread. Natively, each compiles when first created.

{#work-late .member}
**`late`**`: number` [¶](#work-late){.headerlink}
: Pipelines not requested ahead of use, compiled when first used and delaying that frame. Zero
  unless a scene uses a pipeline it did not request.

{#work-destroyed .member}
**`destroyed`**`: number` [¶](#work-destroyed){.headerlink}
: Bytes of GPU memory freed: buffers and textures replaced, or no longer used, once the GPU is
  done with them. In a browser they are freed then, not when JavaScript collects them.
