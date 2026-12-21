/** The types latkit writes, written by `node npm/build.mjs schema` from `npm/schema.json`. Do not edit. */

import type { Camera, Id, Row, Rows } from './inputs.js';
import type { Patch } from './patch.js';

/**
 * A summary of a dataset: its tables with their rows and fields, the axis sampled fields are
 * recorded over, and the part of the axis they cover.
 */
export interface Description {
  /** The dataset's name. */
  name: string;
  /** The axis name and unit, if set. */
  axis: [string, string] | null;
  /** The first and last axis coordinates held by any sampled field, or `null` if no field holds any. */
  span: [number, number] | null;
  /** Its tables, sorted by name. */
  tables: TableDescription[];
}

/** The input device. */
export type Device =
  | /** A mouse or a trackpad. */ 'mouse'
  | /** A pen. */ 'pen'
  | /** A finger. Picks find rows up to 8 CSS pixels farther away. */ 'touch'
  | /** The keyboard. */ 'keyboard';

/** A vertex a connection ends at. */
export interface End {
  /** The vertex. */
  row: Row;
}

/** A failure as JSON, in the same form as the npm package's `LatkitError`. */
export interface Failure {
  /** The kind of failure. See `LatkitError.code`. */
  code: 'invalid' | 'unsupported' | 'limit' | 'io' | 'device-lost' | 'cancelled' | 'timeout';
  /** A description of what failed, starting with the path of an invalid input. */
  message: string;
  /** Why it failed, without the path or the kind of failure: what to show beside the input at `path`. */
  reason: string;
  /** For `invalid` failures, the path of the invalid input, such as `marks[2].color`. */
  path?: string;
  /**
   * For `invalid` failures, the path as its steps, each a name or an index into a list, such as
   * `["marks", 2, "color"]`.
   */
  steps?: (string | number)[];
}

/** A summary of one field: its kind, plus its target table or axis span where those apply. */
export interface FieldDescription {
  /** The field's name. */
  name: string;
  /** The kind of values it holds. */
  kind: Kind;
  /** For a reference, the target table. */
  to?: string;
  /** For a sampled field, the first and last axis coordinates it holds. */
  span?: [number, number];
}

/** A row under a point, as the frame drew it. */
export interface Hit {
  /** The row. */
  row: Row;
  /** The name of the mark that drew it, if the mark has one. It tells apart two marks of one table. */
  mark?: string;
  /**
   * The row's point nearest the probe, in CSS pixels from the top left: a vertex's middle, or the
   * nearest point of a stroke or triangle.
   */
  point: [number, number];
  /** That point in the space's coordinates: x, y, and elevation. */
  position: [number, number, number];
  /** CSS pixels from the probe to the row. */
  distance: number;
  /** The sample hit, if the hit is on a line tracing a sampled field. */
  sample?: Sample;
}

/** The kind of values a field holds. */
export type Kind =
  | /** Numbers. */ 'number'
  | /** Booleans. */ 'bool'
  | /** Texts. */ 'text'
  | /** `[x, y]` points. */ 'point'
  | /** Paths of points. */ 'path'
  | /** Parts: the rings of a polygon, or the paths of a multi-path. */ 'parts'
  | /** Polygons of rings. */ 'polygons'
  | /** Rows of another table, by id. */ 'reference'
  | /** Numbers sampled over the dataset's axis. */ 'sampled';

/** A summary of one layer of a vector tile source. */
export interface LayerDescription {
  /** The layer's name, which names its table. */
  name: string;
  /** What the source says the layer holds, if anything. */
  description?: string;
  /** The lowest and highest zoom whose tiles have the layer, when the source states them. */
  zooms?: [number, number];
  /** The properties of its features, each a field of its table, sorted by name. */
  fields: FieldDescription[];
}

/** Modifier keys held during an input. */
export interface Modifiers {
  /** Shift. */
  shift: boolean;
  /** Control. */
  control: boolean;
  /** Alt or Option. */
  alt: boolean;
  /** Meta: Command or Windows. */
  meta: boolean;
}

/** The phase of a `Drag`. */
export type Phase =
  | /** The pointer moved far enough to drag. */ 'start'
  | /** The pointer moved. */ 'move'
  | /** The pointer was released. */ 'end'
  | /**
     * The drag was cancelled: the platform took the pointer, or the view lost focus. Its `position`
     * and `patch` put the row back where the drag started.
     */ 'cancel';

/**
 * Where a hit lies on a line tracing a sampled field: the frames it stands for, and the axis
 * coordinate and values the line draws at the hit itself.
 */
export interface Sample {
  /**
   * The frame hit, numbered from the first ever recorded, or the first of the frames hit where the
   * line draws a bucket of them. JSON uses a decimal string above 2^53 - 1.
   */
  frame: Id;
  /**
   * How many frames the hit stands for: 1 on a frame. On more, `value` is the least or the greatest
   * among them. JSON uses a decimal string above 2^53 - 1.
   */
  frames: Id;
  /**
   * The axis coordinate at the hit, between those of the samples on either side. Where a line of
   * `[x, y]` crosses itself, each branch gives its own.
   */
  at: number;
  /** The value the line draws up the plot at the hit, at the trace's scale. */
  value: number;
  /**
   * For a line of `[x, y]`, the value it draws across the plot at the hit. Every hit on such a line
   * has it.
   */
  across?: number;
}

/** Counters describing a view's frames. */
export interface Stats {
  /** Frames rendered. */
  frames: number;
  /** Rows of every mark's table. */
  rows: number;
  /**
   * Rows the marks draw: every row of a fully drawn table, and the rows in the tiles in view of a
   * paged table.
   */
  drawn: number;
  /** Draw calls the last frame recorded, label draws included. */
  draws: number;
  /**
   * Instances the last frame's draws drew: points, segments, triangles, and glyphs. An upper bound
   * for segments, which the GPU may cull.
   */
  instances: number;
  /** Fetched tiles the view draws, across all tile sources. */
  tiles: number;
  /** Tiles being fetched or decoded, across all tile sources. */
  tilesLoading: number;
  /** Milliseconds the last frame took to record on the CPU. */
  cpuMs: number;
  /**
   * Milliseconds the GPU works on each frame, without the time it waits between the frame's
   * commands: the median of recently measured frames. 0 if the device cannot measure GPU time.
   */
  gpuMs: number;
}

/** A summary of one table: its row count and its fields, sorted by name. */
export interface TableDescription {
  /** The table's name. */
  name: string;
  /** The number of rows. */
  rows: number;
  /** Its fields, sorted by name. */
  fields: FieldDescription[];
}

/** What a tile source holds, as its index says. See [`tiles.describe`]. */
export interface TilesDescription {
  /**
   * The credit the source asks to be shown with its tiles, as the source writes it, which may be
   * HTML. `null` when it asks for none.
   */
  attribution: string | null;
  /** The lowest and highest zoom the source has tiles for. `null` for time tiles. */
  zooms: [number, number] | null;
  /** The area its tiles cover: west, south, east, and north, in degrees. `null` for time tiles. */
  bounds: [number, number, number, number] | null;
  /**
   * The layers a vector source lists, each a table that marks can draw. Empty when it lists none, as
   * a URL template and time tiles do.
   */
  layers: LayerDescription[];
}

/**
 * Where the user acted, with which modifier keys and device. For keyboard input, the point is
 * where the row the keys point at lies, or else the view's middle.
 */
export interface Trigger {
  /** CSS pixels from the top left. */
  point: [number, number];
  /** The modifier keys held. */
  modifiers: Modifiers;
  /** The device used. */
  device: Device;
}

/**
 * A value read from a dataset: a number (`null` when not finite), boolean, or text; a geometry as
 * nested `[x, y]` points; a reference as the id of the row it names.
 */
export type Value = number | boolean | string | null | [number, number] | unknown[][];

/** Something that happened in a view, as `view.on` reports it. */
export type ViewEvent =
  | /** A row was clicked. */ {
      type: 'click';
      detail: {
        /** The row. */
        hit: Hit;
        /** How the user clicked it. */
        trigger: Trigger;
      };
    }
  | /** A row was double-clicked, or Enter was pressed on the row the keyboard points at. */ {
      type: 'open';
      detail: {
        /** The row. */
        hit: Hit;
        /** How the user opened it. */
        trigger: Trigger;
      };
    }
  | /**
     * A context menu was requested: by a secondary click (or a Control-click on Apple platforms), the
     * menu key or Shift+F10, or a touch or pen held still. Lists the rows under the pointer, for a
     * menu of actions on them. The keys list the row they point at, or no row, when the menu is for
     * the selection or the view.
     */ {
      type: 'menu';
      detail: {
        /** The rows under the pointer, nearest first, or the row the keys point at. */
        hits: Hit[];
        /** How the user asked. */
        trigger: Trigger;
      };
    }
  | /**
     * A row of a draggable mark is dragged. The drag starts once the pointer moves more than 4 CSS
     * pixels from where it pressed the row.
     */ {
      type: 'drag';
      detail: {
        /** Whether the drag starts, moves, or ends. */
        phase: Phase;
        /** The row dragged, as it was hit. */
        hit: Hit;
        /**
         * The row's new position in the space's coordinates. It is the hit point moved with the pointer
         * since the press, at the depth where the drag started, so a vertex keeps its offset from the
         * pointer.
         */
        position: [number, number, number];
        /**
         * The patch that moves the row there, by writing its mark's position fields or point geometry.
         * `null` when its position is not a pair of fields.
         */
        patch: Patch | null;
        /** The pointer. */
        trigger: Trigger;
      };
    }
  | /**
     * A connection was drawn where an input in `controls.gestures` connects: from a vertex with that
     * input, or by dragging an edge's end off it.
     */ {
      type: 'connect';
      detail: {
        /** The end it was drawn from. For a dragged edge end, the edge's other end. */
        from: End;
        /** The vertex it was released over, if any. */
        to: End | null;
        /** The edge whose end was dragged off. `to` replaces that end. */
        edge: Row | null;
        /** Where it was released. */
        trigger: Trigger;
      };
    }
  | /** Delete or Backspace was pressed with rows selected and `controls.delete` on. */ {
      type: 'delete';
      detail: {
        /** The rows selected. */
        rows: Rows[];
        /** The key. */
        trigger: Trigger;
      };
    }
  | /**
     * The hovered row changed, or the sample hovered on a line tracing a sampled field:
     * `view.hovered`.
     */ {
      type: 'hovered';
      detail: {
        /** The row now hovered, or `null` if no row is. */
        hit: Hit | null;
        /** The pointer, or the keys. */
        trigger: Trigger;
      };
    }
  | /** The selection changed: `view.selection`. */ {
      type: 'selection';
      detail: {
        /** The rows selected now. */
        rows: Rows[];
        /** How the user changed it, or `null` when the data dropped rows from it. */
        trigger: Trigger | null;
      };
    }
  | /**
     * The camera moved: `view.camera`. A gesture, fit, flight, coast, or orbit moved it, or it moved
     * back within its zoom and pan limits after the view's size, insets, or space changed.
     */ { type: 'camera'; detail: Camera }
  | /**
     * The axis coordinate shown changed: `view.at`. A drag of a plot's playhead line, or a click
     * elsewhere on the plot, moved it (see `controls.gestures`).
     */ { type: 'at'; detail: number }
  | /**
     * Where marks draw changed: `view.area`, `[x, y, width, height]` in CSS pixels. The view's size,
     * its insets, or its guides changed it.
     */ { type: 'area'; detail: [number, number, number, number] }
  | /** The domain a mark's color maps through changed: `view.domains`, one per mark. */ {
      type: 'domains';
      detail: ([number, number] | null)[];
    }
  | /** The work the last frame waited on changed: `view.waiting`. Empty once frames are complete. */ {
      type: 'waiting';
      detail: Waiting;
    }
  | /**
     * The failures changed: `view.failures`. Each option that draws as if unset, each mark that draws
     * nothing, and each tile source that could not be fetched, with why. Empty once everything draws.
     */ { type: 'failures'; detail: Failure[] }
  | /**
     * The view can't draw: the device was lost, a limit was reached, latkit stopped, a fetch or text
     * failed. Reported once. Shots and videos fail with it.
     */ { type: 'error'; detail: Failure };

/**
 * What a frame still waits on: pipelines the scene draws with, which compile before the view draws
 * anything new (`compiling`); pages uploading, or tables not yet built from them (`data`);
 * layouts, lanes, shapes, tiles, or pyramids (`derived`); label texts being read back, or not yet
 * set (`labels`); a fit due or being measured (`fit`); segment counts, or a transition starting
 * (`marks`). Empty once the frame is complete.
 */
export type Waiting = ('compiling' | 'data' | 'derived' | 'labels' | 'fit' | 'marks')[];

/**
 * Counts of the work a `Gpu` has done since it was created. Subtract two snapshots to get the work
 * between them.
 */
export interface Work {
  /** Bytes of data pages uploaded. */
  uploaded: number;
  /**
   * Data pages, or pieces of pages, uploaded. A change's uploads count pages here and bytes in
   * `uploaded`.
   */
  uploads: number;
  /** Bytes written other than pages: uniforms, programs, label runs, the selection, and textures. */
  written: number;
  /** Rows whose channels the GPU evaluated. */
  evaluated: number;
  /**
   * Edge rows whose endpoints the GPU resolved to resident vertex rows. These are rows that changed,
   * plus every row of a page that references a vertex now resident elsewhere.
   */
  resolved: number;
  /** Bytes of per-row word pages the GPU cleared before reading their initial state. */
  cleared: number;
  /**
   * Rows packed into pages of a paged table's draw order. Each page is packed once, the first time a
   * view draws it, and again only when a write changes its rows.
   */
  packed: number;
  /**
   * Readbacks from the GPU: probes, queries, fits, label texts, segment counts, and pictures. Frame
   * timer readbacks, which only some devices support, are not counted.
   */
  readbacks: number;
  /**
   * Jobs started: layouts, routes, lanes, triangulations, pyramids, and tiles. They run on the
   * host's workers, or immediately without a host.
   */
  jobs: number;
  /** Label texts the host was asked to rasterize. */
  texts: number;
  /**
   * Pipelines compiled. In a browser, a view or shot queues each ahead of use; driver compilation
   * can still block the browser thread. Natively, each compiles when first created.
   */
  pipelines: number;
  /**
   * Pipelines not requested ahead of use, compiled when first used and delaying that frame. Zero
   * unless a scene uses a pipeline it did not request.
   */
  late: number;
  /**
   * Bytes of GPU memory freed: buffers and textures replaced, or no longer used, once the GPU is
   * done with them. In a browser they are freed then, not when JavaScript collects them.
   */
  destroyed: number;
}
