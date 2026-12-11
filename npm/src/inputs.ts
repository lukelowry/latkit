/** The types latkit reads, written by `node npm/build.mjs schema` from `npm/schema.json`. Do not edit. */

import type { TableInput } from './data.js';
import type { Fields, RowIds } from './patch.js';
import type { Color, ExprInput } from './scene.js';

/** What an input does. See `controls.gestures`. */
export type Action =
  | /** Moves the camera with the pointer. */ 'pan'
  | /**
     * Turns a map or plane about the point pressed, and tilts it. Where the camera cannot turn, on a
     * plot, it pans instead.
     */ 'turn'
  | /**
     * Tilts a map or plane about the point pressed, keeping its bearing. Where the camera cannot turn,
     * it pans instead.
     */ 'tilt'
  | /** Zooms about the pointer. */ 'zoom'
  | /** Selects the rows inside the box dragged, whatever lies under the press. */ 'box'
  | /** Zooms to frame the box dragged, whatever lies under the press. */ 'zoomBox'
  | /**
     * Draws a connection from the vertex pressed, or drags an edge's end off its vertex, reported as a
     * `'connect'` event. Once any input connects, a drag from an edge's end connects whatever its
     * input. Elsewhere it pans.
     */ 'connect'
  | /** Nothing. */ 'none';

/** Defaults for areas. */
export interface AreaTheme {
  /** The area color. */
  color?: Color;
}

/**
 * Rows drawn as the areas of a polygon field: parcels, states, lakes, the land and water of a map.
 * The view triangulates each row's polygons once, in the background when they are large. On the
 * earth, areas follow the globe's curve and stay unbroken across the antimeridian. To outline
 * areas, add a `Lines` mark of the same table. It draws their rings.
 */
export interface Areas extends MarkOptions {
  /** A scene-local table name or an external `[dataset, table]` pair. */
  areas: string | TableInput;
  /**
   * The polygon field each row fills. It holds one polygon's rings or several polygons. Defaults to
   * the field named `geometry`.
   */
  geometry?: string | null;
  /**
   * How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
   * the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
   * `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
   * others are selected.
   */
  theme?: Theme | null;
}

/** Which vertex rows `view.arrange` lays out. */
export type Arrange =
  /** The rows without a position. */ 'unplaced' | /** Every row, positions given or not. */ 'all';

/** A plot axis. */
export interface Axis {
  /** The axis title. */
  label?: string | null;
  /** Whether grid lines cross the plot at the ticks. Defaults to `true`. */
  grid?: boolean;
  /** Whether the axis is hidden. Defaults to `false`. */
  hidden?: boolean;
  /**
   * Tick positions, each a value or `[value, label]`. A tick without a label shows its value. When
   * unset, ticks fall at round values.
   */
  ticks?: Tick[] | null;
  /** How tick values are formatted. Defaults to `auto`. */
  format?: Format;
  /**
   * Decimal places of fixed values, or of the significand in scientific and engineering formats. At
   * most 15. When unset, as many as the tick step needs.
   */
  precision?: number | null;
  /** Text written after the last tick's value, such as `" s"` or `"%"`, so the axis needs no title. */
  unit?: string | null;
  /**
   * The least range a fit shows on the axis, centered on what it fits, so a steady signal draws flat
   * instead of filling the plot with its noise: `0.1` shows a steady `1.0` as `0.95` to `1.05`. When
   * unset, a fit shows what it fits.
   */
  minSpan?: number | null;
}

/** An image of RGBA texels: straight alpha, sRGB, rows top to bottom. */
export interface Bitmap {
  /** Width and height in texels. */
  size: [number, number];
  /** `size[0] * size[1] * 4` bytes. */
  rgba: number[];
}

/**
 * How much memory latkit keeps for a `Gpu`'s views: on the GPU for the data they draw, and beside
 * it for the tiles they fetched. Each option left out takes its default.
 */
export interface Budget {
  /**
   * GPU memory in bytes for the data all views of the `Gpu` draw: its pages and each view's per-row
   * state. A table too large for a view's share draws as a paged table, with only the pages the
   * camera needs, so it always fits. Pages no view draws stay cached in the rest of the budget, and
   * the least recently drawn are evicted first. Frames a dataset forgot are freed instead, so a
   * recording that forgets its oldest frames keeps only what it holds. Defaults to half the device's
   * addressable word-texture capacity, at most 1 GiB. The page pool grows as data needs it and never
   * shrinks, so set the budget before drawing data. A device without the memory to grow the pool
   * further uses no more than it gave, and so does the device views move to after it.
   */
  bytes?: number;
  /**
   * The most bytes uploaded per frame. Larger data streams in over several frames. Defaults to 32
   * MiB.
   */
  uploadPerFrame?: number;
  /**
   * Memory in bytes for the tiles fetched from every `Tiles` source the views draw, and the rows
   * decoded from them. Tiles a view draws always stay. Past this, the tiles no view draws are
   * dropped, least recently drawn first, and fetched again if drawn again. Defaults to 256 MiB.
   */
  tiles?: number;
  /**
   * The most trace segments a frame draws on plots. A plot draws only the columns that changed, so
   * this bounds the frames that draw every column again: after a zoom, a new value range, a resize,
   * or a restyle. Past it, a plot shows the traces it has, stretched to the new range, and draws the
   * newest columns first over the next frames. A frame drawn for a picture or a video always draws
   * them whole. Defaults to 250,000.
   */
  drawPerFrame?: number;
}

/**
 * An operation, written as an object with one key: the operation's name, holding its arguments.
 * For example `{ "add": ["$a", 1] }`. The second argument of `is` and `contains` is plain text,
 * not a field or a color.
 */
export type CallNode =
  | {
      /** The value negated. */
      neg: [ExprInput];
    }
  | {
      /** 1 where the value is at most 0.5, else 0. */
      not: [ExprInput];
    }
  | {
      /** The absolute value. */
      abs: [ExprInput];
    }
  | {
      /** The square root. Negative values give a missing value. */
      sqrt: [ExprInput];
    }
  | {
      /** The sine of the value, an angle in radians. */
      sin: [ExprInput];
    }
  | {
      /** The cosine of the value, an angle in radians. */
      cos: [ExprInput];
    }
  | {
      /** The largest whole number at most the value. */
      floor: [ExprInput];
    }
  | {
      /** The natural logarithm. Values at most 0 give a missing value. */
      ln: [ExprInput];
    }
  | {
      /** e raised to the value. */
      exp: [ExprInput];
    }
  | {
      /** The sum of the two values. */
      add: [ExprInput, ExprInput];
    }
  | {
      /** The first value minus the second. */
      sub: [ExprInput, ExprInput];
    }
  | {
      /** The product of the two values. */
      mul: [ExprInput, ExprInput];
    }
  | {
      /** The first value divided by the second. Dividing by 0 gives a missing value. */
      div: [ExprInput, ExprInput];
    }
  | {
      /**
       * The remainder of the first value divided by the second, with the sign of the second: -1 and 3
       * give 2.
       */
      rem: [ExprInput, ExprInput];
    }
  | {
      /** The color with RGB multiplied by the factor, clamped to 0..1, preserving alpha. */
      brightness: [ExprInput, ExprInput];
    }
  | {
      /** The first value raised to the power of the second. */
      pow: [ExprInput, ExprInput];
    }
  | {
      /** The smaller of the two values. */
      min: [ExprInput, ExprInput];
    }
  | {
      /** The larger of the two values. */
      max: [ExprInput, ExprInput];
    }
  | {
      /** 1 where the first value is less than the second, else 0. */
      lt: [ExprInput, ExprInput];
    }
  | {
      /** 1 where the first value is at most the second, else 0. */
      le: [ExprInput, ExprInput];
    }
  | {
      /** 1 where the first value is greater than the second, else 0. */
      gt: [ExprInput, ExprInput];
    }
  | {
      /** 1 where the first value is at least the second, else 0. */
      ge: [ExprInput, ExprInput];
    }
  | {
      /** 1 where the two values are equal, else 0. Colors compare too. */
      eq: [ExprInput, ExprInput];
    }
  | {
      /** 1 where the two values differ, else 0. Colors compare too. */
      ne: [ExprInput, ExprInput];
    }
  | {
      /** 1 where both values are above 0.5, else 0. */
      and: [ExprInput, ExprInput];
    }
  | {
      /** 1 where either value is above 0.5, else 0. */
      or: [ExprInput, ExprInput];
    }
  | {
      /** The first value, or the second where the first is missing. */
      fallback: [ExprInput, ExprInput];
    }
  | {
      /** Whether a text field equals the plain text exactly. */
      is: [field: ExprInput, text: string];
    }
  | {
      /**
       * Whether a text field contains the plain text, ignoring case. In a mark, the field must belong to
       * the mark's own table.
       */
      contains: [field: ExprInput, text: string];
    };

/** Where a view looks. */
export type Camera =
  /**
   * A camera over the earth or a plane: the point on the ground it looks at and turns about, its
   * zoom, its tilt, and its rotation.
   */ | {
      /**
       * The point on the ground in the middle of the view: longitude and latitude in degrees on the
       * earth, x and y on a plane.
       */
      center: [number, number];
      /**
       * How large the ground at the center draws: the web mercator zoom level on the earth, and
       * elsewhere log₂ of CSS pixels per unit.
       */
      zoom: number;
      /**
       * Tilt in degrees from looking straight down, up to 75. Looking straight down, elevation only
       * decides which rows show on top, and each row draws over its ground position. Rows rise into view
       * over the first 10° of tilt.
       */
      pitch: number;
      /** Degrees clockwise from north, or from up on a plane. */
      bearing: number;
    }
  | /**
     * A plot camera: the x range shown, the value range, or `null` to fit the values in view, and how
     * the x range follows the view's axis coordinate.
     */ {
      /** The x-axis range shown. */
      x: [number, number];
      /** The value range shown, or `null` to fit the values in view. */
      y?: [number, number] | null;
      /**
       * How the x range follows the view's axis coordinate, as a playhead moves it. `null` leaves the
       * range where it is. Zooming keeps following, at the new width. Panning along x stops it. A plot
       * whose lines trace `[x, y]` shows a field across it, so its range stays where it is.
       */
      follow?: Follow | null;
    };

/** Colors for a range of values: a catalog name, or your own colors. */
export type Colormap = ColormapName | CustomColormap;

/**
 * How a colormap maps values: `sequential` and `diverging` maps clamp, `cyclic` maps wrap, and
 * `categorical` maps give each integer its own color.
 */
export type ColormapKind =
  | /** Low to high. */ 'sequential'
  | /** Below and above a midpoint. */ 'diverging'
  | /** Around a circle: values wrap. */ 'cyclic'
  | /** Distinct colors for distinct integers. */ 'categorical';

/** A colormap from the catalog. */
export type ColormapName =
  | 'amber'
  | 'amp'
  | 'batlow'
  | 'cividis'
  | 'crest'
  | 'deep'
  | 'devon'
  | 'flare'
  | 'grays'
  | 'haline'
  | 'inferno'
  | 'lajolla'
  | 'magma'
  | 'mako'
  | 'oslo'
  | 'plasma'
  | 'rocket'
  | 'thermal'
  | 'turku'
  | 'viridis'
  | 'balance'
  | 'berlin'
  | 'brbg'
  | 'broc'
  | 'coolwarm'
  | 'cork'
  | 'icefire'
  | 'managua'
  | 'piyg'
  | 'puor'
  | 'rdbu'
  | 'spectral'
  | 'vanimo'
  | 'vik'
  | 'vlag'
  | 'phase'
  | 'romao'
  | 'twilight'
  | 'dark2'
  | 'okabeito'
  | 'paired'
  | 'set2'
  | 'tab10'
  | 'tab20'
  | 'tableau10'
  | 'turbo';

/** A value mapped through a colormap. */
export interface ColormapNode {
  /** The colormap. */
  colormap: Colormap;
  /**
   * The value mapped. A categorical map takes each value's integer part as its category, or with
   * `values`, the place among them of the one it equals.
   */
  value: ExprInput;
  /**
   * The values mapped to the colormap's ends, or `all` for every value the input takes, in every
   * frame of a sampled field, across every mark of the view that maps the same input through the
   * same colormap: the input is then a field of the row, or joined to it, times a value plus a
   * value. Defaults to the extent of the values shown. A categorical map ignores it.
   */
  domain?: [low: number, high: number] | 'all';
  /**
   * The value mapped to the middle of the colormap, as a scale's `center` is: 0 keeps zero in the
   * middle of a diverging map. A categorical map ignores it.
   */
  center?: number | null;
  /**
   * The power each value's distance from `center` is raised to, as a scale's `exponent` is. Defaults
   * to 1. A categorical map ignores it.
   */
  exponent?: number | null;
}

/**
 * How a view responds to the pointer and keyboard, and how much it animates on its own: a preset
 * (`"none"` or `"inspect"`), or options that change the defaults. Each mark sets whether its own
 * rows pick, select, and drag. These options control the view itself.
 */
export type Controls =
  | 'none'
  | 'inspect'
  | {
      /**
       * What each input does, as in `{ "shift+primary": "box", "wheel": "pan" }`. Each key names an
       * input after any modifier keys held with it (`shift+`, `control+`, `alt+`, `meta+`), and each
       * value is the `Action` it takes. Each key given replaces its default, and `none` turns the input
       * off. An input held with modifier keys no key names takes the action of the input alone.
       *
       * The inputs are a drag with the `primary`, `secondary`, or `middle` button (a finger drags as
       * `primary`), the `wheel`, and two fingers that `pinch` (spread or close), `twist` (turn about
       * each other), or `slide` (move together). A drag can `pan`, `turn`, `tilt`, `box`, `zoomBox`, or
       * `connect`. The wheel can `zoom`, `pan`, `turn`, or `tilt`. A pinch can `zoom`, a twist can
       * `turn`, and a slide can `pan` or `tilt`.
       *
       * Defaults: `primary` and `middle` pan, `shift+primary` and `secondary` turn, `wheel` and `pinch`
       * zoom, and `slide` pans. Whatever the input, a drag that starts on a row of a draggable mark
       * drags the row, unless the input turns, tilts, or draws a box.
       *
       * On a plot that shows an axis coordinate, a `primary` drag that starts on its playhead line moves
       * the line, and a click elsewhere moves it there, each reported as a `'at'` event.
       *
       * Every camera move is about the ground under the pointer, or between two fingers: a pan takes it
       * along, and a turn, a tilt, and a zoom leave it where it is. A released drag or pinch coasts, and
       * a finger left down after a pinch pans on. A browser sends a trackpad pinch as the wheel with
       * Control held, which then zooms as far as the fingers spread.
       */
      gestures?: Gestures;
      /**
       * Whether the keyboard controls the view. Defaults to `true`. Tab steps to the row nearest the
       * view's center, and the next Tab or Shift+Tab leaves the view, so it is one stop in the page's
       * tab order. Arrow keys step to the nearest row in their direction. Enter opens the row stepped
       * to, Space selects it, and Escape stops stepping. With no row stepped to, arrow keys pan
       * (Shift+arrows turn), `+` and `-` zoom, Home fits everything, and Escape clears the selection.
       * The keys pan, turn, and zoom only if some input in `gestures` does.
       */
      keyboard?: boolean;
      /**
       * Whether the hovered row glows and a hovered vertex sized in CSS pixels grows. Defaults to
       * `true`. Hover is tracked either way: a `'hovered'` event still fires and `hovered` still returns
       * the row.
       */
      hover?: boolean;
      /**
       * How far a row can be from the pointer and still be picked, in CSS pixels. Touch adds 8. Defaults
       * to 6.
       */
      pickRadius?: number;
      /** Whether Delete and Backspace report the selection as a `'delete'` event. Defaults to `false`. */
      delete?: boolean;
      /**
       * Whether clicking again at the same point, with the camera unmoved, selects the next row under
       * the pointer, nearest first. This lets overlapping rows each be selected. Defaults to `false`.
       */
      cycle?: boolean;
      /**
       * How many seconds a touch or pen must hold still to request a menu (a `'menu'` event), like the
       * secondary button. 0 turns this off. Defaults to 0.5.
       */
      press?: number;
      /**
       * How much the view animates on its own: eases, camera flights, coasting, orbits, comets, and
       * options that read `elapsed`. `full` animates everything, `system` follows the user's
       * reduced-motion setting, and `reduced` animates only motion the user drives. Defaults to `full`.
       */
      motion?: Motion;
      /**
       * The most frames a second a view in a canvas draws while the only thing moving is the shown
       * coordinate, as a playhead plays, or motion that never settles: comets, an orbit, and options
       * that read `elapsed`. Any other change draws on the next display frame, and that motion with it.
       * Lower it to spend less GPU time and send fewer frames to a remote screen. Defaults to 60.
       */
      fps?: number;
      /** How far gestures take the camera from what fits have framed. Defaults to `fit`. */
      reach?: Reach;
    };

/** How parallel edges come together at the vertices they join. */
export type Converge =
  /**
   * They draw closer together where needed, so the family fits within the smaller of its two
   * vertices, and each edge stays one straight line.
   */ | 'squeeze'
  | /** They keep their spacing and angle in to each vertex's center near their ends. */ 'fan'
  | /**
     * They keep their spacing and run straight to each vertex, stopping at its outline, or beside it
     * where they pass it.
     */ 'straight';

/**
 * A custom colormap: its kind, its colors, and for a categorical map, its categories' values and
 * names.
 */
export interface CustomColormap {
  /** How the colors map values. */
  kind: ColormapKind;
  /**
   * The colors, blended in OKLab. Each is a color, spaced evenly between its neighbors like a CSS
   * gradient, or a `[place, color]` pair with a place from 0 to 1. Places must ascend. A categorical
   * map takes one color per category, without places, at most 256.
   */
  colors: (
    /**
     * A CSS color, such as `#ffb000`, `rebeccapurple`, or `oklch(70% 0.15 60)`: hex, a named color,
     * `transparent`, or `rgb`, `hsl`, `hwb`, `lab`, `lch`, `oklab`, or `oklch`.
     */ Color | [number, Color]
  )[];
  /**
   * Each category's value in category order, a number or a text. A row whose value equals
   * `values[i]` takes color `i`, and a row whose value is none of them takes the theme's `missing`
   * color. Without it, a value's integer part is its category. Categorical maps only.
   */
  values?: (number | string)[];
  /**
   * The category names in category order, shown in legends. Defaults to the values as written.
   * Categorical maps only.
   */
  categories?: string[];
}

/** A direction on screen. */
export type Direction =
  | /** Toward the right. */ 'right'
  | /** Toward the left. */ 'left'
  | /** Toward the bottom. */ 'down'
  | /** Toward the top. */ 'up';

/**
 * The earth: positions are longitude and latitude in degrees. The ground uses the theme's `earth`
 * colors.
 *
 * A flat map shows the world once. Its ground ends at the antimeridian and at Web Mercator's
 * latitude limit, and the background shows past it. The camera's center stays on the world, so the
 * world's edge can come as far as the middle of the view. On a globe, longitude wraps. Gestures
 * zoom out until the world, or the globe, spans a third of the view's shorter side.
 */
export interface Earth {
  /**
   * A flat web mercator map (`mercator`) or a globe (`globe`). Defaults to `mercator`. Switching it
   * compiles, decodes, and fades nothing.
   */
  projection?: Projection;
  /** The grid of longitude and latitude on the ground. Defaults to lines. */
  grid?: Grid;
  /**
   * Lights the earth by the sun's position this many seconds after the Unix epoch, plus the view's
   * axis coordinate when it has one. The night side darkens the ground and everything on it, down to
   * the theme's `earth.night` brightness. The sun moves in steps of 4 seconds, too small to see.
   * When unset, the earth is lit evenly.
   */
  daylight?: number | null;
  /**
   * Whether air glows around the globe, in the theme's `earth.atmosphere` color, brighter on the day
   * side. Defaults to `false`.
   */
  atmosphere?: boolean;
}

/** How the earth looks. */
export interface EarthTheme {
  /** The ground color. */
  ground?: Color;
  /** The color of the air glowing around the globe, when the earth's `atmosphere` is on. */
  atmosphere?: Color;
  /** The brightness of the night side when the earth has `daylight`, from 0 to 1. */
  night?: number;
}

/** Defaults for edges, and how parallel edges look. */
export interface EdgeTheme {
  /**
   * The edge color. `null` blends the colors of each edge's two vertices, also for rows whose own
   * color is missing. With `null`, edges without `ends` (nets and poles) use the text color.
   */
  color?: Color | null;
  /** The edge width, in CSS pixels. */
  width?: number;
  /**
   * The width of a band of the background's color beside each edge: a number in CSS pixels, or
   * `{ units }` in position units. It covers the strokes drawn under it, so an edge that crosses
   * another parts it, as one that ends on it does. Where depth decides what covers what (a tilted
   * view, the globe, or raised rows), it covers only what lies farther. Defaults to 0, which draws
   * none.
   */
  halo?: Length;
  /** How edges joining the same two vertices run side by side. `null` draws them over one another. */
  parallel?: Parallel | null;
}

/**
 * Rows drawn as strokes between two vertices named by reference fields: branches, links, wires. A
 * row can instead stand as a pole on its own vertex, or join many vertices as a net.
 */
export interface Edges extends MarkOptions, StrokeOptions {
  /** A scene-local table name or an external `[dataset, table]` pair. */
  edges: string | TableInput;
  /** Soft light outside the row's outline. */
  glow?: Glow | null;
  /** The reference fields naming each row's two vertices. */
  ends?: [from: string, to: string] | null;
  /** A path field whose points each row passes through between its ends. */
  bends?: string | null;
  /** How each row runs between its ends. Defaults to geodesic on the earth and straight elsewhere. */
  route?: Route | null;
  /** Where each row's ends lie on their vertices. Defaults to `center`. */
  meet?: Meet;
  /**
   * Draws each row as a pole from its own vertex down to the ground, on a plane or the earth. Poles
   * take no `ends`, `bends`, or `joins`. Defaults to `false`.
   */
  poles?: boolean;
  /**
   * Draws each row as a net on a plane or the earth. The net joins the vertex rows of `table` whose
   * `reference` field names it, as a star from their center to each member.
   */
  joins?: [table: string, reference: string] | null;
  /**
   * Markers along each row's path, such as a breaker's square or a transformer's symbol: at most
   * four. A shape's name alone, as `"rectangle"`, sits at the path's end.
   */
  markers?: StrokeMarker[];
  /**
   * Where along each row's path its color goes from its first to its second: a fraction, from 0 at
   * the path's start to 1 at its end, for a sharp change there, or `[from, to]` to blend between two
   * places. A row with no color of its own takes the colors of its two ends. Defaults to `[0, 1]`,
   * which blends from end to end.
   */
  blend?: ExprInput | [from: ExprInput, to: ExprInput];
  /**
   * How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
   * the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
   * `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
   * others are selected.
   */
  theme?: Theme | null;
}

/**
 * A request for each row's least and greatest value of a sampled field over equal spans of the
 * axis. It reads field `field` of table `table` over `spans` equal spans from `range[0]` to
 * `range[1]`, for every row or for the rows in `ids`, in that order. Like a query, it is plain
 * data that deserializes from JSON.
 */
export interface EnvelopeRequest {
  /** The table to read. */
  table: string;
  /** The sampled field to read. */
  field: string;
  /** The axis range the spans cover, `[first, last]`. Both are finite, with `first <= last`. */
  range: [number, number];
  /** The number of equal spans to divide the range into. At least 1. */
  spans: number;
  /** The rows to read, in this order. Defaults to every row. */
  ids?: Ids | null;
}

/**
 * A value for each row. A number or boolean is a constant and `null` is missing. A string starting
 * with `$` reads that field, and any other string is a CSS color. An object computes a value.
 */
export type ExprNode =
  | number
  | boolean
  | /** A missing value. An option that is missing uses the theme's value. */ null
  | /**
     * A field or a color. `"$kv"` reads field `kv`. Any other string is a CSS color, such as `#ffb000`
     * or `rebeccapurple`. Write a field named `$x` as `{ "field": "$x" }`.
     */ string
  | FieldNode
  | StateNode
  | WhenNode
  | MatchNode
  | ScaleNode
  | ColormapNode
  | CallNode;

/**
 * A field's value in each row, from the mark's own table. With `from`, it reads another dataset's
 * table, joined by row id. With `of`, it reads the row a reference field names. With both, it
 * reads the row of `from`'s table that has the id the reference names. `"$name"` is the short form
 * of `{ "field": "name" }`.
 */
export interface FieldNode {
  /** The field's name. */
  field: string;
  /** The dataset and table the field is read from, joined by row id. */
  from?: TableInput | null;
  /**
   * The reference field of the mark's table whose row the field is read from. Many rows can name one
   * row. A row whose reference names no row reads a missing value.
   */
  of?: string | null;
  /**
   * For a sampled field, reads the last frame at or before the shown coordinate instead of
   * interpolating. Defaults to `false`.
   */
  step?: boolean;
  /**
   * For a sampled field, how far behind the shown coordinate it is read, in axis units. A row reads
   * a missing value before the field's first frame. Defaults to 0.
   */
  lag?: number;
}

/** What a line on a plot fills to, from its trace: another sampled field of its table, or a value. */
export type Fill =
  /** A value, in the trace's field's units. */ number | /** A sampled field's name. */ string;

/** The target of a view's fit. */
export type Fit =
  | /** Everything drawn. */ 'all'
  | {
      /** These rows. */
      rows: Rows[];
    }
  | {
      /** Every row of these tables, each `[data, table]`. */
      tables: TableInput[];
    }
  | {
      /**
       * Brings this row into view, keeping the zoom. Asked for while another fit is due, it follows that
       * fit.
       */
      reveal: Row;
    }
  | {
      /** The box from `min` to `max`: x, y, and elevation. */
      bounds: {
        /** The minimum corner. */
        min: [number, number, number];
        /** The maximum corner. */
        max: [number, number, number];
      };
    };

/**
 * Comets along each row: their speed, or `{ speed, width, length }` to give each row's comets
 * their own size.
 */
export type Flow = ExprInput | FlowOptions;

/** A flow that gives each row's comets their own size. */
export interface FlowOptions {
  /**
   * The speed of comets along each row, per second, in the unit of the theme's `flow` lengths.
   * Negative speeds flow backward. 0 draws no comets.
   */
  speed: ExprInput;
  /**
   * The width of each row's comet heads: CSS pixels, or `{ units }`. A head is never narrower than
   * its stroke. Defaults to the theme's `flow.width`.
   */
  width?: Size | null;
  /**
   * The length of each row's comet tails, in the unit of the theme's `flow` lengths. Defaults to the
   * theme's `flow.length`.
   */
  length?: ExprInput | null;
}

/**
 * How comets along edges and lines look. A comet has a round head and a tail of the same width
 * that fades. Its edge lies half a pixel outside its stroke's, so it shows on a stroke of its own
 * color. A mark's `Flow` gives each row's comets their own width and length. Comets pass under a
 * stroke's markers. While the camera moves, comets fade out and hold still, and they come back
 * once it rests.
 *
 * `spacing` and `length` must use the same unit, and each row's `flow` speed is in that unit too.
 * In position units (degrees on the earth), comets scale with the zoom and stay in place along
 * their lines. In CSS pixels, they keep their size and speed on screen.
 */
export interface FlowTheme {
  /**
   * The comet color. Its alpha sets how strongly a comet covers its stroke. A fully transparent
   * color turns comets off.
   */
  color?: Color;
  /** The distance between consecutive comets. */
  spacing?: Length;
  /** The length of a comet's tail behind its head. */
  length?: Length;
  /**
   * The width of a comet: a number in CSS pixels, or `{ units }` in position units. A comet is never
   * narrower than its stroke.
   */
  width?: Length;
}

/** How hovered and selected rows glow, and how rows outside a selection dim. */
export interface FocusTheme {
  /** The glow color around hovered rows. */
  hover?: Color;
  /** The glow color around selected rows. `null` uses each row's own color. */
  selected?: Color | null;
  /** How far the hover and selection glows reach, in CSS pixels. */
  glow?: number;
  /**
   * The opacity of rows outside the selection while any row is selected, from 0 to 1. A mark's theme
   * with 1 keeps the mark, such as a map's land, at full opacity.
   */
  dim?: number;
  /** The scale factor for a hovered vertex sized in CSS pixels. Vertices sized in units only glow. */
  grow?: number;
}

/** How a plot's x range follows the view's axis coordinate. */
export type Follow =
  | /** The range keeps its width and ends at the coordinate: the last of a recording, as it grows. */ 'trail'
  | /** The range keeps its start and ends at the coordinate, so it holds ever more. */ 'grow'
  | /**
     * The range keeps its width and moves a whole width at a time, to the page that holds the
     * coordinate.
     */ 'page'
  | /** The range keeps its width, centered on the coordinate. */ 'center';

/** How an axis writes its tick values, or a label its number. */
export type Format =
  | /** Fixed decimals, scientific past a million or below a ten-thousandth. */ 'auto'
  | /** Fixed decimals: `1500.0`. */ 'fixed'
  | /** A significand and a power of ten: `1.5e3`. */ 'scientific'
  | /** A significand and a power of ten that is a multiple of three: `1.5e3`, `150e-6`. */ 'engineering';

/**
 * A point `[x, y]` (a third coordinate is ignored), or a list of geometries one level down: a path
 * is a list of points, parts a list of paths, and polygons a list of parts.
 */
export type Geometry = [number, number, number?] | Geometry[];

/** What each input does, by the input and the modifier keys held with it. See `controls.gestures`. */
export type Gestures = {
  /**
   * The action of the input the key names, after any modifier keys held with it, as in
   * `shift+primary`.
   */
  [name: string]: Action;
};

/**
 * Soft light outside a geometric marker or stroke: a circle, a rectangle, a rounded rectangle, a
 * block, or the stroke of an edge or line. The radius is in CSS pixels. A glow its mark cannot
 * draw is left out, and listed in the scene's failures: one with a radius out of range, or on a
 * mark with an unsupported marker.
 */
export interface Glow {
  /** Extent beyond the outline in CSS pixels, from 0 to 64. */
  radius: number;
  /**
   * Each row's opacity, from 0 to 1. Values outside are clamped, and a missing value gives 0.
   * Defaults to 0.25.
   */
  opacity?: ExprInput;
  /** Tint. When omitted, inherits the row's rendered color. */
  color?: Color | null;
}

/**
 * The grid on the ground of a plane or the earth, under the marks: `"off"`, `"lines"`, `"dots"`,
 * or `{ lines | dots: { step } }`. It draws in the theme's `grid` look.
 *
 * Lines lie at multiples of a step, in position units (degrees of longitude and latitude on the
 * earth). The camera's zoom alone picks the step: the finest that keeps lines the theme's
 * `grid.spacing` apart on screen, of `step` doubled, or on the earth of 90° halved, none finer
 * than `step`. Each step is twice the one before, so a finer step fades in between the lines of
 * the coarser. Turning or tilting the view moves no line, and lines run on to the horizon.
 */
export type Grid =
  | 'off'
  | 'lines'
  | 'dots'
  | {
      /** Lines along both axes. */
      lines: {
        /** No step between lines is finer. Defaults to 10 on a plane and to 0.01° on the earth. */
        step?: number | null;
      };
    }
  | {
      /** Dots where lines would cross. */
      dots: {
        /** No step between dots is finer. Defaults to 10 on a plane and to 0.01° on the earth. */
        step?: number | null;
      };
    };

/** How a plane's grid, the earth's grid, and a plot's grid lines look. */
export interface GridTheme {
  /** The color of lines and dots. */
  color?: Color;
  /** The width of a line, in CSS pixels. A dot is twice as wide. */
  width?: number;
  /**
   * The least distance between the lines (or dots) of a plane's or the earth's grid, in CSS pixels.
   * A finer step fades in as zooming in spreads its lines from this distance to twice it.
   */
  spacing?: number;
}

/**
 * A row's id: a whole number from 0, or a text. A number above 2^53 - 1 is written as its decimal
 * text, which names the same row.
 */
export type Id = number | string;

/**
 * Row ids: a list of numbers or texts, or `{count}` for rows 0 to count - 1. In a reference, null
 * names no row.
 */
export type Ids =
  | (Id | null)[]
  | {
      /** The number of rows, whose ids are 0 to count - 1. */
      count: number;
    };

/** How a line runs between its samples. */
export type Interpolation =
  | /** Straight from each sample to the next. */ 'linear'
  | /**
     * Each value holds from the previous sample up to its own, so the line steps at the previous
     * sample.
     */ 'stepBefore'
  | /** Each value holds until the next sample, where the line steps. */ 'stepAfter';

/**
 * Text for each row, placed beside, inside, or along the row's shape and moving with it: a text
 * field, a number, or options. A label shows when its row is visible. A block, or a marker with a
 * width and height, holds its label inside where the text fits, and otherwise the label shows
 * beside it, on the right unless `place` names another side. Text inside a shape or block keeps a
 * 4.5:1 contrast with the row's color, lighter or darker as it needs, and its halo is that color.
 *
 * Labels never overlap. Where they would, the row drawn on top keeps its label (so `priority`
 * decides), and a dense view labels as many rows as fit. A label inside a marker takes the
 * marker's room, so where such markers overlap, only the top one's label shows. No label shows
 * under a title or legend in a corner. A row whose text is missing or empty has no label, so a
 * `when` that returns the field or missing labels only some rows.
 */
export type Label =
  | ExprInput
  | {
      /**
       * The text field to show, a number to write, or a `when` that returns either or missing. A row
       * whose text is missing or empty has no label. The GPU writes a number each frame, so it can
       * follow a sampled field.
       */
      text: ExprInput;
      /**
       * Font size: a number in CSS pixels, or `{ units }` in position units, so the text grows with the
       * drawing as the view zooms in. Defaults to the theme's `text.size`.
       */
      size?: Length | null;
      /**
       * The side or corner of its row the text sits outside of, or a text field that names one for each
       * row, as `"$side"`. A side centers the text on it, and a corner sets the text diagonally out from
       * it. A row whose field names no place takes the default: inside a marker that holds it, else
       * right of a marker, and on the middle of a stroke or area.
       */
      place?: Place | `$${string}` | null;
      /**
       * How far each row's text moves from its place on screen, right then down: each a value in CSS
       * pixels, or `{ units }` in position units. Defaults to none.
       */
      offset?: [Size, Size] | null;
      /**
       * Each row's text color. Defaults to the theme's text color. Inside a shape or block, it keeps a
       * 4.5:1 contrast with the row's color.
       */
      color?: ExprInput | null;
      /** The width at which lines wrap, in the unit of `size`. */
      maxWidth?: number | null;
      /** The CSS font family list for the text. Defaults to the theme's `text.font`. */
      font?: string | null;
      /** How a number is written, as an axis writes its ticks. Defaults to `auto`. */
      format?: Format;
      /**
       * Decimal places of a number, or of the significand in scientific and engineering formats. At most
       * 7. Defaults to at most 2, without trailing zeros.
       */
      precision?: number | null;
      /** Text written after a number, such as `" kV"` or `"%"`. */
      unit?: string | null;
    };

/** Layered drawing: vertices in ranks, with edges pointing along `direction`. */
export interface Layered {
  /** The direction edges point. Defaults to `right`. */
  direction?: Direction;
  /** Distance between vertices within a rank, in position units. Defaults to 30. */
  gap?: number;
  /** Distance between ranks, in position units. Defaults to 80. */
  rankGap?: number;
}

/**
 * How the view places vertex rows that have no position: a name, or
 * `{ stress | layered: options }`. On a plane or the earth it places points among the rows they
 * link to, by edges or nets. Gaps are in position units: plane units, or degrees on the earth.
 *
 * A placed row keeps its place. Rows added later are placed around the others, and `view.arrange`
 * lays out every row again.
 */
export type Layout =
  | 'none'
  | 'stress'
  | 'layered'
  | {
      /** Drawn distances follow graph distances. */
      stress: Stress;
    }
  | {
      /** Ranks along a direction, for processes and hierarchies. */
      layered: Layered;
    };

/**
 * A legend of a mark's colors: its title, or options with a title, a unit, and a place. It shows a
 * ticked bar of the colormap across its domain, a cell for each category, or a swatch beside each
 * name in the colormap's `categories`. The mark's `color` must map through a colormap. A bar spans
 * a fixed domain, every value with `'all'`, or the values the view fits, where they read only the
 * mark's data and not the clock, camera, pointer, or selection. In a conditional, `otherwise` is
 * searched before the cases.
 *
 * On the left or right, a bar stands upright beside the marks. Elsewhere it lies flat.
 */
export type Legend =
  | string
  | {
      /** The title over the legend. */
      title?: string | null;
      /** Text written after the last tick's value of a bar, such as `" pu"` or `"%"`. */
      unit?: string | null;
      /** Where the legend sits. Defaults to `right` on a plot and `bottom-right` elsewhere. */
      place?: Place | null;
    };

/**
 * A length: a number in CSS pixels, or `{ units }` in position units (degrees on the earth), which
 * grow as the view zooms in.
 */
export type Length =
  | number
  | {
      /** Position units (degrees on the earth), which grow as the view zooms in. */
      units: number;
    };

/** Defaults for lines. */
export interface LineTheme {
  /** The line color. */
  color?: Color;
  /** The line width, in CSS pixels. */
  width?: number;
  /**
   * The width of a band of the background's color beside each line, as an edge's `halo`. Defaults to
   * 0, which draws none.
   */
  halo?: Length;
  /**
   * The opacity of the area a line on a plot fills (see `lines.fill`), of its row's color. Defaults
   * to 0.25.
   */
  fill?: number;
}

/**
 * Rows drawn as lines along a path field (roads, rivers, borders) or a polygon field's rings (area
 * outlines). On a plot, each row traces a sampled field's history across the data's axis, like a
 * monitor, or one sampled field against another. On the earth, paths follow the globe's curve and
 * stay unbroken across the antimeridian.
 */
export interface Lines extends MarkOptions, StrokeOptions {
  /** A scene-local table name or an external `[dataset, table]` pair. */
  lines: string | TableInput;
  /** Soft light outside the row's outline. */
  glow?: Glow | null;
  /**
   * The path or polygon field each row runs along. Defaults to the field named `geometry`. Not
   * allowed on a plot.
   */
  geometry?: string | null;
  /**
   * What each row traces up the plot, across the data's axis: a sampled field's name, with or
   * without `$`, or an expression that multiplies the field by a value and adds one, such as
   * `{ "mul": ["$vm", 100] }`, or `{ "sub": ["$vm", "$nominal"] }` for each row's change from a
   * number it holds. `[x, y]` draws two sides against each other, one across the plot and one up it,
   * through each row's samples in the order they were recorded. A side is such a field, or
   * `{ "state": "coordinate" }` times a value plus a value, so time can run up the plot. An `x` of
   * exactly the coordinate traces `y` across it. Fields on both sides need frames at matching
   * timestamps. Required on a plot, and allowed only there. A field with no frames yet draws nothing
   * until its first frame arrives. A continuous colormap can color each sample. A separate color
   * field needs frames at matching timestamps, and the line takes the theme's missing color where
   * they differ. Where a pixel column draws buckets of frames, the line runs from each bucket's
   * least value to its greatest, colored from its color's least to its greatest. A fitted domain
   * with a per-row gain or offset colors each row at the playhead.
   */
  trace?: string | ExprInput | [string | ExprInput, string | ExprInput];
  /** How each row runs between its samples on a plot. Defaults to `linear`. */
  interpolation?: Interpolation;
  /**
   * What each row fills to on a plot, from its trace: another sampled field's name, or a value. The
   * area between takes the row's color at the theme's `line.fill` opacity, and draws under the
   * mark's lines. A field draws at the trace's scale and offset, as a value does. Allowed only on a
   * plot.
   */
  fill?: string | number;
  /**
   * Markers along each row's path, such as a breaker's square or a transformer's symbol: at most
   * four. A shape's name alone, as `"rectangle"`, sits at the path's end.
   */
  markers?: StrokeMarker[];
  /**
   * Where along each row's path its color goes from its first to its second: a fraction, from 0 at
   * the path's start to 1 at its end, for a sharp change there, or `[from, to]` to blend between two
   * places. A row with no color of its own takes the colors of its two ends. Defaults to `[0, 1]`,
   * which blends from end to end.
   */
  blend?: ExprInput | [from: ExprInput, to: ExprInput];
  /**
   * How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
   * the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
   * `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
   * others are selected.
   */
  theme?: Theme | null;
}

/** One inline table. File slices belong to external datasets loaded through a host. */
export interface LocalTable {
  /** Row ids. Omit to number rows from zero. */
  ids?: RowIds | null;
  /** Columns of values or references, one entry per row. */
  fields?: Fields;
}

/**
 * One table a scene draws. The mark's kind is the key that holds its table, next to its options:
 * `{ vertices: [data, table], radius: 4 }`.
 */
export type Mark = Vertices | Edges | Lines | Areas;

/** The options every mark has. */
export interface MarkOptions {
  /**
   * Each row's color: a CSS color, a value through a colormap, or a conditional that picks between
   * colors. Defaults to the theme's color for the mark.
   */
  color?: ExprInput | null;
  /** Whether each row is drawn and can be picked. Defaults to `true`. */
  visible?: ExprInput;
  /**
   * Each row's priority. It reads only data, not view state. Higher rows draw on top, keep their
   * labels where labels overlap, and are dropped last when a large table is thinned.
   */
  priority?: ExprInput | null;
  /** Distinguishes two marks of the same table across scenes, and names the mark in hits. */
  name?: string | null;
  /**
   * Whether the pointer hovers, clicks, and picks rows. Defaults to on for vertices, edges, and plot
   * traces, and off for geometry: areas, and lines along paths such as coasts, borders, and roads.
   * Either way, the mark shows which rows are selected and hovered.
   */
  pick?: boolean | null;
  /** Whether clicking a row selects it. Defaults to `true`. */
  select?: boolean;
  /**
   * Whether pressing and moving a row drags it instead of panning the camera. Drags are reported as
   * a `'drag'` event. Defaults to `false`.
   */
  drag?: boolean;
  /** Each row's label: a text field, or label options. */
  label?: Label | null;
  /** A legend of the mark's colors: its title, or legend options. */
  legend?: Legend | null;
}

/**
 * How a vertex is drawn: a shape's name, `"block"`, `"none"`, or
 * `{ shape | block | gauge | pie | icon | symbol: options }`. Defaults to an ellipse.
 */
export type Marker =
  | 'ellipse'
  | 'rectangle'
  | 'rounded'
  | 'diamond'
  | 'block'
  | 'none'
  | {
      /** A filled shape. */
      shape: Shape;
    }
  | {
      /** A rectangle with rounded corners that holds its label inside where the text fits. */
      block: {
        /** Corner radius in CSS pixels. Defaults to the theme's `vertex.corner`. */
        corner?: number | null;
      };
    }
  | {
      /**
       * A shape's outline, filled to `fill` (0 to 1). A circle fills around its edge, and other shapes
       * fill upward.
       */
      gauge: {
        /** How full each row's gauge is, from 0 to 1. */
        fill: ExprInput;
        /** The outline's shape. Defaults to an ellipse. */
        shape?: Shape;
      };
    }
  | {
      /** A circle divided into slices sized in proportion to their values. */
      pie: {
        /** Each slice's value. */
        slices: ExprInput[];
        /** Each slice's color. */
        colors: Color[];
        /** The hole in the middle, as a fraction of the radius. Defaults to 0. */
        hole?: number;
      };
    }
  | {
      /** One of `images`, fitted to the marker's box. `index` picks the image for each row. */
      icon: {
        /** The images. */
        images: Bitmap[];
        /** Each row's image index, from 0. */
        index: ExprInput;
      };
    }
  | {
      /**
       * A drawing in SVG path data, in the row's color, fitted to the square of the marker's smaller
       * side. `index` picks each row's path. Coordinates run from -1 to 1 across that square, x right
       * and y down, as SVG has them. With `stroke` the path is stroked at that width, and without it the
       * path is filled, by the even-odd rule. Each path is set once as a distance field, so its outline
       * stays sharp as the marker grows, and glows, rings, and picks follow it.
       */
      symbol: {
        /** The paths, as SVG path data. */
        paths: string[];
        /** Each row's path index, from 0. Defaults to 0. */
        index?: ExprInput;
        /**
         * The stroke's width: a number in CSS pixels, or `{ units }` in position units. Without it, the
         * path is filled.
         */
        stroke?: Length | null;
      };
    };

/** The result of the first case a value equals, else `otherwise`. */
export interface MatchNode {
  /** The value compared. */
  match: ExprInput;
  /**
   * The cases, as `[value, result]` pairs tried in order. A value is a number, which compares as
   * `eq` does, or a text, which compares as `is` does.
   */
  cases: [value: number | string, result: ExprInput][];
  /** The value where no case holds. Defaults to a missing value. */
  otherwise?: ExprInput | null;
}

/** Where an edge's end lies on its vertex. */
export type Meet =
  | /** Aimed at the vertex's center, stopping at its marker's outline. */ 'center'
  | /**
     * At the point of the marker's outline nearest the path's next point. On a bar or a block, an end
     * lands square on the side that point lies beside, and its parallel edges land side by side. A
     * path without bends joins the nearest points of its two markers: two boxes where they face, at
     * the middle of their overlap along an axis, and a box and a round marker at the box's point
     * nearest the round one's center.
     */ 'nearest';

/** How much a view animates on its own. */
export type Motion =
  | /** Follows the system setting: reduced when the user has asked their system for less motion. */ 'system'
  | /** All motion. */ 'full'
  | /**
     * Only motion the user drives: changes apply at once, flights jump, nothing coasts or orbits, and
     * comets and options that read `elapsed` stay still.
     */ 'reduced';

/** Sort direction. Rows where the key has no value sort last in either direction. */
export type Order = /** Smallest first. */ 'ascending' | /** Largest first. */ 'descending';

/**
 * How edges joining the same two vertices run side by side: each moved sideways from the path
 * between its vertices, a step apart. A step is an edge's width plus `gap`. More than eight edges
 * pack closer, within eight steps, and where neighbors would lie less than a pixel apart, only
 * every second edge draws, or every fourth, and so on.
 */
export interface Parallel {
  /**
   * The space between neighboring edges: CSS pixels, the same at any zoom, or `{ units }` to grow
   * with the drawing. Defaults to 3 CSS pixels.
   */
  gap?: Length;
  /** How they come together at the vertices they join. Defaults to `squeeze`. */
  converge?: Converge;
}

/**
 * Where a title or legend sits, or a label beside its row. For a title or legend, a side (`top`,
 * `right`, `bottom`, or `left`) takes room from the marks, which stay clear of it, and a corner
 * sits over the marks, on a backdrop of the theme's background. Either way, the pointer reaches no
 * row under it. A title and legends in one place stack in scene order, the title first. A label
 * sits outside its row: centered on a side, or set diagonally out from a corner.
 */
export type Place =
  | /** Above the marks. */ 'top'
  | /** Right of the marks. */ 'right'
  | /** Below the marks. */ 'bottom'
  | /** Left of the marks. */ 'left'
  | /** Over the marks, at the top left. */ 'top-left'
  | /** Over the marks, at the top right. */ 'top-right'
  | /** Over the marks, at the bottom left. */ 'bottom-left'
  | /** Over the marks, at the bottom right. */ 'bottom-right';

/** A plane: positions are in plane units. */
export interface Plane {
  /** The grid on the ground under the marks. Defaults to lines. */
  grid?: Grid;
  /**
   * Which way y grows on screen with the camera's bearing at 0. Defaults to `up`. `down` suits
   * positions drafted on a screen or a page, which then need no flipping.
   */
  y?: Vertical;
}

/** A plot: x is the data's axis, y the values. */
export interface Plot {
  /** The horizontal axis. */
  x?: Axis;
  /** The vertical axis. */
  y?: Axis;
  /**
   * Whether marks draw ahead of the view's axis coordinate, to its right. Defaults to `true`. With
   * `false` they draw only up to it, so a playhead that moves across the plot draws them in from the
   * left. Lines that trace `[x, y]` draw only their samples up to it.
   */
  ahead?: boolean;
}

/** How a plot looks. */
export interface PlotTheme {
  /** The color of the line at the view's current axis coordinate. */
  playhead?: Color;
}

/** How the earth is projected. */
export type Projection = /** Web mercator. */ 'mercator' | /** A sphere. */ 'globe';

/** The rows of a table to read back, run through the expressions marks draw with. */
export interface Query {
  /** The table to read. */
  of: string;
  /**
   * The rows to read, in this order unless sorted. Defaults to every row. Ids that name no row are
   * skipped.
   */
  ids?: Ids | null;
  /** Keeps only the rows for which this is true. */
  filter?: ExprInput | null;
  /**
   * Keys to sort by. Each key breaks ties left by the keys before it. Rows where a key has no value
   * sort last, and rows equal on every key keep their order.
   */
  sort?: [ExprInput, Order][];
  /** How many of the kept rows to skip. */
  offset?: number;
  /**
   * The most rows to return. When sorting with a limit, the first `offset + limit` rows are selected
   * in linear time and only those are sorted.
   */
  limit?: number | null;
  /**
   * Fields to return, by output name. A plain field returns that field as stored, and any other
   * expression returns numbers. Defaults to every field. An empty object returns the ids alone.
   */
  select?: { [name: string]: ExprInput } | null;
  /** The axis coordinate at which sampled fields are read. Defaults to their last frame. */
  at?: number | null;
}

/**
 * How far gestures take a map camera from the box fits have framed: a preset (`"fit"` or
 * `"space"`), or options that change `fit`. `fit` keeps the camera near that box, and `space` sets
 * no limit of its own. The space's limits always hold, as `Earth` describes, and a zoom never
 * passes level 24.
 *
 * A gesture slows into a limit and never passes it. The limits bind only gestures: a camera that
 * is set, flown, or fitted goes where it is told, and a gesture then only brings it back.
 *
 * The box is what the last fit to everything framed, grown by any rows fitted since.
 */
export type Reach =
  | 'fit'
  | 'space'
  | {
      /**
       * How many zoom levels the camera may zoom out past the widest fit. `null` sets no limit. Defaults
       * to 3.
       */
      zoomOut?: number | null;
      /**
       * How many zoom levels the camera may zoom in past the closest fit. `null` sets no limit. Defaults
       * to `null`: how far in a view needs to go depends on how close its rows lie, not on how far they
       * spread.
       */
      zoomIn?: number | null;
      /**
       * How far the center may stray from the box, in sizes of the box, or of half the view at the
       * widest fit's zoom when the box is smaller. `null` sets no limit. Defaults to 1.
       */
      pan?: number | null;
    };

/** How an edge runs between its ends. */
export type Route =
  | /** A straight line on screen. */ 'straight'
  | /** Along the great circle, on the earth. */ 'geodesic';

/**
 * One row, identified by dataset name, table name, and id. It stays valid across any change that
 * keeps those names and the id.
 */
export interface Row {
  /** The dataset's name. */
  data: string;
  /** The table's name. */
  table: string;
  /** The row's id in the table. */
  id: Id;
}

/**
 * Rows of one table in a dataset, by id. Views use it for selections, fits, and the rows events
 * report.
 */
export interface Rows {
  /** The dataset's name. */
  data: string;
  /** The table's name. */
  table: string;
  /** The rows' ids in the table. */
  ids: Id[];
}

/** A value mapped onto a range, clamped to the range. */
export interface ScaleNode {
  /** The range. */
  scale: [low: number, high: number];
  /** The value mapped. */
  value: ExprInput;
  /**
   * The values mapped to the range's ends, or `all` for every value the input takes, in every frame
   * of a sampled field, across every mark of the view that maps the same input: the input is then a
   * field of the row, or joined to it, times a value plus a value. Defaults to the extent of the
   * values shown.
   */
  domain?: [low: number, high: number] | 'all';
  /**
   * The value mapped to the middle of the range. A domain that fits the values shown, or `all` of
   * them, then reaches as far below it as above it, and `exponent` measures from it. A domain given
   * as two values stays as given.
   */
  center?: number | null;
  /**
   * Maps each value by its distance from `center`, or from 0 without one, raised to this power with
   * its sign kept. The domain's ends map the same way. Defaults to 1, a linear mapping.
   */
  exponent?: number | null;
}

/**
 * A space and its marks, in drawing order. A scene also sets layout, style, and input controls.
 *
 * JSON uses camelCase field names. A mark draws a local table such as `{"vertices": "Bus"}` or a
 * table in a named dataset, such as `{"vertices": ["grid", "Bus"]}`. A view ignores invalid
 * options and lists them in `failures`.
 */
export interface Scene {
  /** The coordinate space for mark positions. */
  space: Space;
  /** Static tables owned by this scene. A mark draws one by its bare table name. */
  tables?: {
    /** The rows and fields of this table. */
    [name: string]: LocalTable;
  };
  /** Marks in drawing order, from back to front. */
  marks?: Mark[];
  /** Layout for vertices without positions on a plane or the earth. Defaults to `none`. */
  layout?: Layout;
  /**
   * Default colors and sizes, and the look of text, focus, and each space. Defaults to `dark`. A
   * mark's own `theme` changes it for that mark.
   */
  theme?: Theme;
  /** How the view responds to the pointer and keyboard. */
  controls?: Controls;
  /** Animation duration in seconds for scene and data changes. Defaults to 0.3. Use 0 to disable. */
  ease?: number;
  /** Title text or title options. */
  title?: Title | null;
}

/** A marker's outline. */
export type Shape =
  | /** An ellipse: a circle when its width and height are equal. */ 'ellipse'
  | /** A rectangle. */ 'rectangle'
  | /** A rectangle with rounded corners. */ 'rounded'
  | /** A diamond. */ 'diamond';

/**
 * A size: a value in CSS pixels, or `{ units }` in position units (degrees on the earth), which
 * grow as the view zooms in.
 */
export type Size = ExprInput | Units;

/** The coordinate space of a scene's positions: a name, or `{ plane | earth | plot: options }`. */
export type Space =
  | 'plane'
  | 'earth'
  | 'plot'
  | {
      /** Longitude and latitude in degrees, on a flat map or a globe. */
      earth: Earth;
    }
  | {
      /** Plane units, with elevation. The camera can turn and tilt. */
      plane: Plane;
    }
  | {
      /** The data's axis horizontally and values vertically. */
      plot: Plot;
    };

/**
 * View state of each row: `selected`, `hovered`, `related` (one reference from a selected or
 * hovered row), `pointer` (CSS pixels from a vertex to the pointer), `elapsed` (seconds since the
 * view was created), `zoom` (the camera's zoom), or `coordinate` (the axis coordinate shown, or
 * each sample's).
 */
export type State =
  'selected' | 'hovered' | 'related' | 'pointer' | 'elapsed' | 'zoom' | 'coordinate';

/** View state of each row, such as whether it is selected. */
export interface StateNode {
  /** The state read. */
  state: State;
}

/**
 * Stress majorization: vertices move until drawn distances match graph distances. Then overlapping
 * boxes separate, keeping a quarter of `gap` between them.
 */
export interface Stress {
  /** Distance between the centers of linked vertices, in position units. Defaults to 40. */
  gap?: number;
}

/**
 * A marker on a stroke: at a place along each row's path, turned so that its up is the way the
 * path runs there. It lies wholly on the path, so at the start its near edge sits on the start,
 * and at the end its far edge on the end. The stroke stops at its box and goes on after it, as it
 * stops at the markers of its end vertices. A shape's name alone sits at the path's end. A stroke
 * takes at most four, each a shape, an icon, or a symbol.
 */
export type StrokeMarker =
  | 'ellipse'
  | 'rectangle'
  | 'rounded'
  | 'diamond'
  | {
      /** How it is drawn: a shape, an icon, or a symbol. */
      marker: Marker;
      /**
       * How far along each row's path it sits, from 0 at the path's start to 1 at its end. On a path of
       * one segment that is a fraction of the stroke as drawn, and on a longer one, of the path between
       * its first and last points. At 0 it sits where the stroke leaves its first vertex's marker, and
       * at 1 where it reaches its last's. Defaults to 1.
       */
      at?: ExprInput;
      /**
       * How far each row's moves along the path from there, toward the path's end: a value in CSS
       * pixels, or `{ units }` in position units. Defaults to 0.
       */
      offset?: Size;
      /**
       * Its width and height in CSS pixels, unless given in `units`. Defaults to twice the theme's
       * `vertex.radius`, the size of a vertex's marker.
       */
      size?: Size | null;
      /**
       * Each row's color. Without one, it takes the stroke's color pixel by pixel along the path, so
       * where the stroke changes color, the change runs through it.
       */
      color?: ExprInput | null;
      /** Which rows show it. Defaults to all. */
      visible?: ExprInput;
    };

/** The options of marks drawn as strokes: edges and lines. */
export interface StrokeOptions {
  /** Each row's width in CSS pixels, unless given in `units`. Defaults to the theme's width. */
  width?: Size | null;
  /** Whether each row is dashed, using the theme's `dash` period. Defaults to `false`. */
  dash?: ExprInput;
  /**
   * Comets along each row: their speed per second, in the unit of the theme's `flow` lengths, or
   * `{ speed, width, length }` to give each row's comets their own size. Negative speeds flow
   * backward. 0 draws no comets. Defaults to 0. When the speed changes, comets continue from where
   * they are.
   */
  flow?: Flow;
}

/** How labels, axis ticks, and titles look. */
export interface TextTheme {
  /** The text color. */
  color?: Color;
  /** The CSS font family list. */
  font?: string;
  /** The font size, in CSS pixels. */
  size?: number;
  /**
   * The width of the halo of the background's color around label text: a number in CSS pixels, or
   * `{ units }` in position units.
   */
  halo?: Length;
}

/**
 * Default colors and sizes for marks, and the look of text, focus, comets, and each space, grouped
 * by subject: a base theme's name (`"dark"` or `"light"`), or options that change a base. `base`
 * names the base and defaults to `dark`. Each option replaces only the base value it sets. A
 * mark's own `theme` changes the scene's for that mark, except for what applies to the whole view:
 * `background`, `grid`, `padding`, `earth`, and `plot`.
 *
 * Lengths are in CSS pixels, except comet lengths given in position units.
 */
export type Theme =
  | 'dark'
  | 'light'
  | {
      /** The background color. */
      background?: Color;
      /** How a plane's grid, the earth's grid, and a plot's grid lines look. */
      grid?: GridTheme;
      /** The color a colormap gives a missing value, such as a row with no value in the field. */
      missing?: Color;
      /**
       * The least contrast ratio with the background, as WCAG measures it, that colormap colors keep. A
       * color with less is made lighter or darker, keeping its hue. Defaults to 1, which changes no
       * color. 3 is WCAG's minimum for graphics.
       */
      contrast?: number;
      /**
       * The dash period, one dash and one gap of equal length: a number in CSS pixels, or `{ units }` in
       * position units.
       */
      dash?: Length;
      /**
       * The space between the view's edge, inside its insets, and the guides beside it: titles, legends,
       * and a plot's axes. Defaults to 1.5 times the text size.
       */
      padding?: number | null;
      /** How labels, axis ticks, and titles look. */
      text?: TextTheme;
      /** Defaults for vertices. */
      vertex?: VertexTheme;
      /** Defaults for edges, and how parallel edges look. */
      edge?: EdgeTheme;
      /** Defaults for lines. */
      line?: LineTheme;
      /** Defaults for areas. */
      area?: AreaTheme;
      /** How hovered and selected rows glow, and how rows outside a selection dim. */
      focus?: FocusTheme;
      /** How comets flowing along edges and lines look. */
      flow?: FlowTheme;
      /** How the earth looks. */
      earth?: EarthTheme;
      /** How a plot looks. */
      plot?: PlotTheme;
      /** The theme these options change. Defaults to `dark`. */
      base?: 'dark' | 'light';
    };

/** A tick in JSON: a value, or `[value, label]`. */
export type Tick = number | [number, string | null];

/** A scene's title: its text, or options with its text, a subtitle, and a place. */
export type Title =
  | string
  | {
      /** The title, in the theme's text color and font, 1.75 times its size. */
      text: string;
      /** A line under the title, fainter and 1.1 times the theme's text size. */
      subtitle?: string | null;
      /** Where the title sits. Defaults to `top` on a plot and `top-left` elsewhere. */
      place?: Place | null;
    };

/**
 * A sampled field's name, with or without `$`, or an expression that multiplies the field by a
 * value and adds one, drawn up the plot across the axis coordinate. A value is a number or any
 * expression that does not read the field. `[x, y]` draws two sides against each other, one across
 * the plot and one up it. A side is such a field or `{ "state": "coordinate" }`, the sample's axis
 * coordinate, times a value plus a value, so time can run up the plot. An `x` of exactly the
 * coordinate traces `y` across it.
 */
export type Trace = string | ExprInput | [string | ExprInput, string | ExprInput];

/**
 * A size in position units (degrees on the earth). It scales with the zoom. `atLeast` and `atMost`
 * bound it in CSS pixels.
 */
export interface Units {
  /** The size, in position units. */
  units: ExprInput;
  /**
   * The minimum on-screen size in CSS pixels, however far the view zooms out: a number, or each
   * row's own. A row with no value has no minimum.
   */
  atLeast?: ExprInput | null;
  /**
   * The maximum on-screen size in CSS pixels, however far the view zooms in: a number, or each row's
   * own. A row with no value has no maximum.
   */
  atMost?: ExprInput | null;
}

/** Defaults for vertices. */
export interface VertexTheme {
  /** The vertex color. */
  color?: Color;
  /** The vertex radius, in CSS pixels. */
  radius?: number;
  /**
   * The corner radius of block markers: a number in CSS pixels, or `{ units }` in position units. A
   * block marker can set its own.
   */
  corner?: Length;
}

/** Which way a plane's y grows on screen. */
export type Vertical =
  | /** Toward the top, as on a graph. */ 'up'
  | /** Toward the bottom, as on a screen or a page. */ 'down';

/** Rows drawn as markers: points of a map, nodes of a graph. */
export interface Vertices extends MarkOptions {
  /** A scene-local table name or an external `[dataset, table]` pair. */
  vertices: string | TableInput;
  /** Soft light outside the row's outline. */
  glow?: Glow | null;
  /**
   * Each row's x and y. Rows without a position are placed by the point field `geometry` names. The
   * scene's layout places rows that have neither.
   */
  position?: [ExprInput, ExprInput] | null;
  /**
   * The point field that places rows when `position` is not set. Defaults to the field named
   * `geometry`.
   */
  geometry?: string | null;
  /**
   * Height above the ground. On the earth, in degrees of arc like every length there (one is about
   * 111 km). Defaults to 0.
   */
  elevation?: ExprInput;
  /**
   * Each row's radius in CSS pixels, unless given in `units`. Defaults to the theme's
   * `vertex.radius`.
   */
  radius?: Size | null;
  /**
   * Each row's width and height, for markers that are not round. In CSS pixels, unless given in
   * `units`.
   */
  size?: [Size, Size] | null;
  /** How each row is drawn. Defaults to an ellipse. */
  marker?: Marker;
  /**
   * Each row's turn about its position, in degrees clockwise from up. Up is the ground's, as for the
   * camera's `bearing`: north on the earth, and the marker turns with the view. The pointer, labels,
   * and the edges that end on a row still follow its marker's box as it stands unturned. Defaults to
   * none.
   */
  bearing?: ExprInput | null;
  /** A ring around each row's marker in this color. A missing or transparent color draws no ring. */
  ring?: ExprInput | null;
  /**
   * How the mark looks: the scene's theme with these options changed, for this mark alone. It takes
   * the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`,
   * `missing`, and `contrast`. `{ focus: { dim: 1 } }` keeps the mark at full opacity while rows of
   * others are selected.
   */
  theme?: Theme | null;
}

/** The value of the first case whose condition holds, else `otherwise`. */
export interface WhenNode {
  /** The cases, as `[condition, value]` pairs tried in order. */
  when: [condition: ExprInput, value: ExprInput][];
  /** The value where no condition holds. */
  otherwise: ExprInput;
}
