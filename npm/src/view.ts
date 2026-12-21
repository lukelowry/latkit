/**
 * Views: a scene drawn from its datasets on a canvas. A view's state is a set of properties.
 * Setting one emits no event. When the user changes one, the view emits an event named after the
 * property. Queries are methods, answered by the frames that draw the view.
 */

import type * as bindings from '../pkg/latkit.js';
import type { Canvas, Rect } from './canvas.js';
import { columns, Snapshot, sourceOf, Table, type Source } from './data.js';
import { device, Gpu } from './gpu.js';
import type { Arrange, Camera, Fit, Row, Rows, Scene } from './inputs.js';
import {
  due,
  emit,
  Handle,
  inner,
  onStop,
  thrown,
  waited,
  wasm,
  type LatkitError,
  type Wait,
} from './internal.js';
import type { Failure, Hit, Stats, ViewEvent, Waiting } from './outputs.js';
import { owned, Patch, rows, type RowIds } from './patch.js';
import { playhead as bound, type Playhead } from './playhead.js';

/** The region covering a whole canvas or picture. */
const WHOLE: Rect = [0, 0, 1, 1];

/** @internal Returns the canvas showing `view`, if any. */
export let canvasOf: (view: View) => Canvas | undefined;

/**
 * The events a view emits, mapping each type to its detail. Intents (`click`, `open`, `menu`,
 * `drag`, `connect`, `delete`) are emitted once each, in the order the user acted. Changes
 * (`hovered`, `selection`, `camera`, `at`, `area`, `waiting`, `failures`) are named after the
 * property that changed and carry only its latest value. An `error` event says the view can't draw, and its
 * detail is a {@link LatkitError}. Setters emit nothing, so events report only what the application
 * did not do itself. Views share their selection and hover through these events, and their time
 * through one {@link Playhead}:
 *
 * ```ts
 * for (const [from, to] of [[map, monitor], [monitor, map]]) {
 *   from.on('selection', ({ rows }) => (to.selection = rows));
 *   from.on('hovered', ({ hit }) => (to.hovered = hit?.row ?? null));
 * }
 * map.playhead = monitor.playhead = playhead;
 * ```
 */
export type ViewEvents = {
  [E in ViewEvent as E['type']]: E extends { type: 'error' }
    ? LatkitError
    : E extends { type: 'failures' }
      ? readonly LatkitError[]
      : E['detail'];
};

/** CSS pixels kept clear at the top, right, bottom, and left. */
export type Insets = [top: number, right: number, bottom: number, left: number];

/** A box in CSS pixels from the view's top left corner. */
export type Area = [x: number, y: number, width: number, height: number];

/** A point on screen, in CSS pixels from the view's top left corner. */
export type Point = [x: number, y: number];

/**
 * A position in the space's coordinates: x, y, and elevation. On the earth, x and y are longitude
 * and latitude; on a plot, the axis coordinate and the value.
 */
export type Position = [x: number, y: number, elevation: number];

/**
 * A scene drawn from its datasets on a canvas and into pictures. Create one with
 * {@link View.create}. The canvas passes it pointer, wheel, and key input, and a `Shot` draws it
 * into pictures. Destroying a view rejects its unanswered queries, and its canvas keeps the last
 * frame.
 *
 * ```ts
 * const grid = new Data('grid').set('Bus', [1, 2], { x: [0, 30], y: [0, 20], kv: [230, 115] });
 * const view = await View.create(canvas, {
 *   space: 'plane',
 *   marks: [{ vertices: grid.table('Bus'), position: ['$x', '$y'], color: field('kv').colormap('viridis') }],
 * });
 * ```
 */
export class View extends Handle {
  static {
    canvasOf = (view) => view.#canvas;
  }

  #listeners = new Map<keyof ViewEvents, Set<(event: never) => void>>();
  /** Stops listening for latkit stopping. */
  #unstop: () => void;
  #gpu: Gpu;
  #canvas: Canvas | undefined;
  #region: Rect;
  #scene: Scene;
  /** The datasets of the tables the scene names. */
  #tables: readonly Source[];
  /** The scene last given to the bindings, as they took it, unless it holds tables of its own. */
  #sent: string | undefined;
  #sources: readonly Source[] = [];
  #playhead: Playhead | null = null;

  private constructor(gpu: Gpu, scene: Scene, region: Rect) {
    // The view sends events once it exists, so the callback finds it through `told`.
    const told: { view?: View } = {};
    const tell = (json: string) => {
      if (told.view) told.view.#tell(json);
    };
    const { json, tables } = encoded(scene);
    super(device(gpu).view(json, tell, localTables(scene)), 'View');
    told.view = this;
    this.#unstop = onStop((error) => this.#emit('error', error));
    this.#gpu = gpu;
    this.#region = region;
    this.#scene = scene;
    this.#tables = tables;
    this.#sent = scene.tables === undefined ? json : undefined;
  }

  /**
   * Creates a view that draws `scene` on `canvas`, in `options.region`, over any views already
   * there. The view loads every dataset its scene uses. Unless given a camera, it frames everything
   * when it first draws. Creating the default GPU waits within `options`.
   *
   * With a `null` canvas, the view draws only when a `Shot` or `Video` draws it. Its fit applies,
   * and its queries answer, in that picture, so take the picture without awaiting them first.
   */
  static async create(
    canvas: HTMLCanvasElement | OffscreenCanvas | null,
    scene: Scene,
    options: {
      /** The part of the canvas, and of pictures, that the view draws in. Defaults to all of it. */
      region?: Rect;
      /**
       * Where the view looks first. Without a center and zoom (or a plot's `x`), it frames
       * everything drawn once its marks are ready, at the camera's pitch and bearing, and fetches
       * no tiles before. Tiles count toward no fit.
       */
      camera?: Partial<Camera>;
      /** Datasets to draw besides those the scene uses. See {@link View.sources}. */
      sources?: readonly Source[];
      /** The playhead the view follows. See {@link View.playhead}. */
      playhead?: Playhead;
      /**
       * The GPU that draws the view. Defaults to the first `Gpu` created, creating one if needed.
       */
      gpu?: Gpu;
      /**
       * Pixels per CSS pixel of an `OffscreenCanvas`. Defaults to 1. The first view on the canvas
       * sets it.
       */
      pixelRatio?: number;
      /** Maximum pixels per CSS pixel during camera movement on an HTML canvas.
       * The first view sets it. Still frames and exports keep full resolution. */
      interactivePixelRatio?: number;
    } & Wait = {},
  ): Promise<View> {
    const gpu = options.gpu ?? (await Gpu.shared(options));
    const view = new View(gpu, scene, options.region ?? WHOLE);
    try {
      view.sources = options.sources ?? [];
      if (options.playhead) view.playhead = options.playhead;
      const { camera } = options;
      if (!camera || !('center' in camera || 'zoom' in camera || 'x' in camera)) void view.fit();
      if (camera) view.camera = camera;
      view.#canvas = gpu.adopt(view, canvas, options.pixelRatio, options.interactivePixelRatio);
    } catch (error) {
      view.destroy();
      throw error;
    }
    return view;
  }

  /** The GPU that draws the view. */
  get gpu(): Gpu {
    return this.#gpu;
  }

  /**
   * The part of its canvas, and of pictures, that the view draws in: `[x, y, width, height]` in
   * fractions, from the top left. Views on one canvas draw in the order they were created.
   */
  get region(): Rect {
    return this.#region;
  }

  set region(region: Rect) {
    this.#region = region;
    this.#canvas?.relayout();
  }

  /**
   * The scene drawn. A mark that matches one in the previous scene by kind, dataset, table, and
   * name keeps its state and eases to its new options. An option that can't be read, that the scene
   * can't use, or that doesn't fit the data draws as if unset, and a mark that doesn't fit draws
   * nothing. Each is listed in `failures`. Assigning a scene throws if a local table is invalid
   * or its space, marks, or a mark's table can't be read. The previous scene stays in place.
   *
   * A new scene draws once the pipelines its frames draw with have compiled. Until then the view
   * goes on drawing, and answering for, the scene before, and fits wait for the new one. On a
   * plot, a trace that replaces another shows the traces before it until its own draw whole.
   *
   * Assigning the scene the view already has changes nothing and costs one comparison of its
   * text, so a scene built again from the same options can be assigned as often as it is built.
   */
  get scene(): Scene {
    return this.#scene;
  }

  set scene(scene: Scene) {
    const { json, tables } = encoded(scene);
    const changed =
      tables.length !== this.#tables.length || tables.some((t, i) => t !== this.#tables[i]);
    // The scene the view has: there is nothing for the bindings to read, check, or compare.
    if (!changed && json === this.#sent) {
      this.#scene = scene;
      return;
    }
    const drawn = changed ? this.#drawn(tables, this.#sources) : undefined;
    view(this).setScene(json, localTables(scene));
    this.#scene = scene;
    this.#tables = tables;
    this.#sent = scene.tables === undefined ? json : undefined;
    if (drawn) view(this).setSources(drawn);
  }

  /**
   * Datasets the view draws besides those its scene uses. A source replaces a scene dataset with
   * the same name. A mark whose table is written `[data, table]` draws the source named `data`. The
   * view draws a `Data` at its latest version from the frame after each change, a `Snapshot` as it
   * is, and `Tiles` as the pieces it needs. `Tiles` the view does not draw yet load while it goes
   * on drawing the sources before, which all swap on one frame once each new `Tiles` can draw, as
   * a scene waits for its shaders. A plot's traces then show what they did until the new source's
   * draw whole. A mark whose dataset no longer fits it draws nothing. It is listed in `failures`,
   * and the next frame emits an `error` event.
   */
  get sources(): readonly Source[] {
    return this.#sources;
  }

  set sources(sources: readonly Source[]) {
    view(this).setSources(this.#drawn(this.#tables, sources));
    this.#sources = [...sources];
  }

  /**
   * The datasets drawn, as the bindings take them: `sources`, then those of the scene's `tables`
   * that no source replaces by name. Throws an `invalid` error when two datasets share a name.
   */
  #drawn(tables: readonly Source[], sources: readonly Source[]): bindings.Source[] {
    const external = new Set(sources.map((source) => source.name));
    const drawn = [...sources, ...tables.filter((table) => !external.has(table.name))];
    const names = new Set<string>();
    for (const source of drawn) {
      const name = source.name;
      if (names.has(name))
        throw thrown({
          code: 'invalid',
          steps: ['sources'],
          reason: `two datasets are named '${name}'`,
        });
      names.add(name);
    }
    return drawn.map(sourceOf);
  }

  /**
   * The current axis coordinate. Marks interpolate between samples by default. Use `step()` to
   * hold the previous sample. Setting `at` also moves the view's playhead, if it has one.
   */
  get at(): number {
    return view(this).at;
  }

  set at(at: number) {
    if (this.#playhead) this.#playhead.at = at;
    else view(this).at = at;
  }

  /**
   * The playhead the view follows, or `null`. The view shows the playhead's coordinate as its `at`
   * from the frame it moves in, and dragging its playhead line moves the playhead.
   */
  get playhead(): Playhead | null {
    return this.#playhead;
  }

  set playhead(playhead: Playhead | null) {
    if (playhead) view(this).follow(bound(playhead));
    else view(this).unfollow();
    this.#playhead = playhead;
  }

  /**
   * Where the view looks. Setting it moves the camera at once, replacing a flight or a fit not yet
   * applied. Fields left out keep their values, and setting only pitch and bearing keeps that fit,
   * which then frames at them. Use {@link View.fly} to ease. A camera of the wrong kind for the
   * space, such as a plot camera on a map, is ignored.
   *
   * The camera goes where it is set. Its zoom and pan limits bind only gestures, which slow into
   * them. On the earth, the space sets the limits inside the insets, as `Earth` describes. A fit
   * narrows them as far as the scene's `controls.reach` says: unless it says otherwise, to 3 zoom
   * levels out from the box the fit framed, with the center near that box.
   */
  get camera(): Camera {
    return JSON.parse(view(this).camera) as Camera;
  }

  set camera(camera: Partial<Camera>) {
    view(this).setCamera(JSON.stringify(camera));
  }

  /**
   * CSS pixels kept clear at the top, right, bottom, and left, such as where page panels cover the
   * view. The camera centers and fits within the rest.
   */
  get insets(): Insets {
    const [top, right, bottom, left] = view(this).insets;
    return [top!, right!, bottom!, left!];
  }

  set insets(insets: Insets) {
    view(this).insets = Float32Array.from(insets);
  }

  /**
   * Where marks draw: inside the insets and the room that titles, legends, and a plot's axes take.
   * Line up what the page shows over the data with it, such as a timeline under a plot. An `area`
   * event reports each change. All zero until the view first draws.
   */
  get area(): Area {
    const [x, y, width, height] = view(this).area;
    return [x!, y!, width!, height!];
  }

  /**
   * Color domains in mark order. Each entry is a fixed range, `[0, categories]`, the range of
   * a plotted trace, or the full range for `'all'`. Marks with the same input and colormap share
   * the full range across tables in this view. An entry is `null` for a mark without a colormap
   * or a range fitted on the GPU. The `domains` event reports changes.
   *
   * ```ts
   * view.on('domains', ([buses]) => (colorbar.domain = buses));
   * ```
   */
  get domains(): ([least: number, greatest: number] | null)[] {
    return JSON.parse(view(this).domains) as ([number, number] | null)[];
  }

  /**
   * Degrees per second the camera turns about its center on a map or plane. 0 stops it.
   */
  get orbit(): number {
    return view(this).orbit;
  }

  set orbit(degreesPerSecond: number) {
    view(this).orbit = degreesPerSecond;
  }

  /**
   * The selected rows, one set per table. Setting it selects exactly those rows. A row stays
   * selected while the data holds it, whether or not a mark here draws it, so views can share a
   * selection. Selected rows glow, and rows one reference from them stay bright while the rest dim.
   */
  get selection(): readonly Rows[] {
    return JSON.parse(view(this).selection) as Rows[];
  }

  set selection(rows: readonly Rows[]) {
    view(this).setSelection(JSON.stringify(rows));
  }

  /**
   * The hovered row: the row under the pointer, the row keyboard navigation moved to, or the row
   * set here, or `null`. A set row stays until what the pointer or keyboard hovers changes, and need
   * not be one a mark here draws. Rows one reference from it draw on top, and `related()` reads them,
   * so views can share a hover. The `hovered` event tells where the pointer hit the row.
   */
  get hovered(): Row | null {
    return JSON.parse(view(this).hovered) as Row | null;
  }

  set hovered(row: Row | null) {
    view(this).setHovered(JSON.stringify(row));
  }

  /**
   * The kinds of pending work that kept the last frame from being complete. Empty when it was
   * complete. See {@link Waiting}.
   */
  get waiting(): Waiting {
    return JSON.parse(view(this).waiting) as Waiting;
  }

  /**
   * Whether the last frame was complete, with nothing in `waiting`. False until the first frame.
   * Shots wait for this.
   */
  get complete(): boolean {
    return view(this).complete;
  }

  /**
   * Resolves once a frame draws the view complete, at once if the last frame did. Rejects with an
   * `unsupported` error if the browser can't build a pipeline the view needs.
   */
  async done(wait: Wait = {}): Promise<void> {
    await waited<void>(view(this).done(), due(wait), 'drawing');
  }

  /**
   * An error for each option that draws as if unset, and each mark that draws nothing: the scene's
   * JSON can't be read there, the scene can't use it, or the data doesn't fit it, such as a missing
   * field or table. Each error's `path` names the option, such as `marks[2].color`. Then an error
   * for each `Tiles` source drawn that could not be fetched, or whose piece the view wants
   * could not be, until the fetch succeeds. The `failures` event reports changes, and a picture of
   * the view draws the same.
   */
  get failures(): readonly LatkitError[] {
    return (JSON.parse(view(this).failures) as Failure[]).map(thrown);
  }

  /** Counts and timings of the view's frames; see {@link Stats}. */
  get stats(): Stats {
    return JSON.parse(view(this).stats) as Stats;
  }

  /** Whether the view needs a frame, because it changed or work it was waiting on arrived. */
  get wantsFrame(): boolean {
    return view(this).wantsFrame;
  }

  /**
   * Frames what `fit` names, keeping pitch and bearing, and replaces any fit not yet applied. A
   * reveal asked for while another fit is due follows that fit instead. Defaults to every row. It
   * applies once the rows have their places (their data streamed, any layout placed them, and they
   * eased there), a frame or two later when the GPU must measure the extent. With nothing drawn to
   * frame, it frames the rows that arrive later. Marks of tiles, which draw where the camera looks,
   * frame nothing. Until a view's first fit applies, it shows only its background and fetches no
   * tiles. A fit frames the earth at most at zoom 16, which is also where it frames a
   * single point. Resolves to the camera it framed, or to
   * `null` when a camera move or another fit replaces it.
   */
  fit(fit: Fit = 'all', wait: Wait = {}): Promise<Camera | null> {
    const framed = waited<string>(view(this).fit(JSON.stringify(fit)), due(wait), 'fitting');
    const camera = framed.then((json) => JSON.parse(json) as Camera | null);
    // Most callers don't wait for a fit, so a timeout rejects only for those who do.
    camera.catch(() => {});
    return camera;
  }

  /**
   * Resolves once the fit due applies, to the camera it framed: a view given no camera fits once
   * on its own, and shows only its background until then. Resolves to `null` when no fit is due,
   * or a camera move or another fit replaces it.
   */
  framed(wait: Wait = {}): Promise<Camera | null> {
    const framed = waited<string>(view(this).framed(), due(wait), 'fitting');
    return framed.then((json) => JSON.parse(json) as Camera | null);
  }

  /**
   * Eases the camera to `camera` over `seconds`, or over twice the scene's ease time without it,
   * replacing a fit not yet applied. Fields left out keep their values. When motion is reduced, it
   * moves at once. Like {@link View.camera}, it goes where it is told. A camera of the wrong kind
   * for the space is ignored.
   */
  fly(camera: Partial<Camera>, seconds?: number): void {
    view(this).fly(JSON.stringify(camera), seconds);
  }

  /**
   * Projects `position` to a point on screen with the current camera, for anchoring HTML overlays.
   * Returns `null` when the position is behind the camera.
   */
  screen(position: Position): Point | null {
    const point = view(this).screen(Float64Array.from(position));
    return point ? [point[0]!, point[1]!] : null;
  }

  /**
   * Returns the position on the ground under screen point `point`: at elevation 0 on a plane, on
   * the map or globe on the earth, and the values there on a plot. Returns `null` where the point
   * looks past the ground.
   */
  position(point: Point): Position | null {
    const position = view(this).position(Float32Array.from(point));
    return position ? [position[0]!, position[1]!, position[2]!] : null;
  }

  /**
   * Resolves to where `row` is on screen once a frame draws the view, or to `null` when no mark
   * draws it in view.
   */
  screenOf(row: Row, options: Wait = {}): Promise<Point | null> {
    const located = view(this).screenOf(JSON.stringify(row));
    return waited<Point | null>(located, due(options), 'locating a row');
  }

  /**
   * Resolves, once a frame draws the view, to every row of a pickable mark near `point`, nearest
   * first. None under a title, a legend, or a plot's axes, which clip or cover the marks.
   */
  async pick(
    point: Point,
    options: {
      /** How near, in CSS pixels. Defaults to 0. */
      radius?: number;
    } & Wait = {},
  ): Promise<Hit[]> {
    const hits = view(this).pick(Float32Array.from(point), options.radius ?? 0);
    return JSON.parse(await waited<string>(hits, due(options), 'picking')) as Hit[];
  }

  /**
   * Returns the rows connected to `row`, one set per table: a vertex's neighbors across edges and
   * nets, or the vertices of an edge or net. The cost is proportional to the row's degree.
   */
  neighbors(row: Row): Rows[] {
    return JSON.parse(view(this).neighbors(JSON.stringify(row))) as Rows[];
  }

  /**
   * Lays out again the vertex rows that `rows` names, those without a position or all of them, and
   * resolves to one patch per dataset. Each patch writes each row's place into its mark's position
   * fields, so applying it makes the places part of the data. Marks that don't read their position
   * from fields are left out.
   *
   * ```ts
   * for (const patch of await view.arrange('all')) if (patch.data === grid.name) grid.apply(patch);
   * ```
   */
  async arrange(rows: Arrange = 'unplaced', wait: Wait = {}): Promise<Patch[]> {
    const frames = await waited<Uint8Array[]>(
      view(this).arrange(JSON.stringify(rows)),
      due(wait),
      'arranging',
    );
    return Promise.all(frames.map((frame) => Patch.read(frame)));
  }

  /**
   * Returns the version of dataset `name` that the view draws, or `undefined` if it draws no
   * dataset by that name. That is the latest version of a `Data` the view has taken, the snapshot
   * it was given, or the pieces of `Tiles` fetched for its camera.
   */
  snapshot(name: string): Snapshot | undefined {
    const snapshot = view(this).snapshot(name);
    return snapshot ? Snapshot.made(snapshot) : undefined;
  }

  /**
   * Calls `listener` with each event of `type` emitted while it is registered. Returns a function
   * that removes it. Past events are not replayed. Read the current state from the property that a
   * change event is named after.
   */
  on<T extends keyof ViewEvents>(type: T, listener: (event: ViewEvents[T]) => void): () => void {
    let set = this.#listeners.get(type);
    if (!set) this.#listeners.set(type, (set = new Set()));
    set.add(listener);
    return () => set.delete(listener);
  }

  /** Dispatches a JSON batch of the view's events to the listeners of each event's type. */
  #tell(json: string): void {
    for (const told of JSON.parse(json) as ViewEvent[]) {
      // A lost device is replaced. Only a failed replacement is an error.
      if (told.type === 'error' && told.detail.code === 'device-lost') {
        this.#gpu.recover().catch(() => this.#emit('error', detail(told)));
      } else if (this.#listeners.get(told.type)?.size) this.#emit(told.type, detail(told));
    }
  }

  /**
   * @internal Moves the view to `device` once its GPU's device is lost. It stays the same view:
   * its promises, listeners, and any picture or video drawing it carry over.
   */
  moved(device: bindings.Gpu): void {
    view(this).moveTo(device);
  }

  /** Calls the listeners of `type` with `event`. */
  #emit(type: keyof ViewEvents, event: unknown): void {
    const listeners = this.#listeners.get(type) as Set<(event: unknown) => void> | undefined;
    if (listeners) emit(listeners, event);
  }

  /** @internal Drops the listeners, and takes the view off its canvas and its GPU. */
  protected override freeing(): void {
    this.#unstop();
    for (const listeners of this.#listeners.values()) listeners.clear();
    this.#listeners.clear();
    this.#canvas?.remove(this);
    this.#canvas = undefined;
    this.#gpu.release(this);
  }
}

function view(owner: View): bindings.View {
  return inner<bindings.View>(owner);
}

/**
 * `event`'s detail as listeners take it: an error, and each failure, as a `LatkitError`, and a
 * drag's patch as a `Patch`.
 */
function detail(event: ViewEvent): unknown {
  if (event.type === 'error') return thrown(event.detail);
  if (event.type === 'failures') return event.detail.map(thrown);
  if (event.type === 'drag' && event.detail.patch) {
    const bytes = Uint8Array.from(event.detail.patch as unknown as number[]);
    return { ...event.detail, patch: owned(bytes) };
  }
  return event.detail;
}

/** Encodes scene options and collects external datasets. Local columns cross separately. */
function encoded(scene: Scene): { json: string; tables: Source[] } {
  const tables = new Set<Source>();
  const options = scene.tables === undefined ? scene : { ...scene, tables: undefined };
  const json = JSON.stringify(
    options,
    function (this: Record<string, unknown>, key, value: unknown) {
      // `value` is what `toJSON` returned. The holder still has the table itself.
      const held = this[key];
      if (held instanceof Table) tables.add(held.source);
      return value;
    },
  );
  return { json, tables: [...tables] };
}

function record(value: unknown): boolean {
  return (
    value !== null &&
    typeof value === 'object' &&
    !Array.isArray(value) &&
    !ArrayBuffer.isView(value)
  );
}

function validIds(ids: RowIds): boolean {
  return (
    Array.isArray(ids) ||
    ids instanceof Float64Array ||
    ids instanceof Uint32Array ||
    (record(ids) &&
      'count' in ids &&
      Object.keys(ids).length === 1 &&
      Number.isInteger(ids.count) &&
      ids.count >= 0 &&
      ids.count <= 0xffffffff)
  );
}

/** Owns the pending batch until the binding consumes it or a declaration fails. */
function localTables(scene: Scene): bindings.TableBatch | undefined {
  if (scene.tables === undefined) return undefined;
  // Paths start at the scene, as those of its failures do: `tables.Bus.fields`.
  const invalid = (steps: readonly string[], reason: string) =>
    thrown({ code: 'invalid', steps, reason });
  if (!record(scene.tables)) throw invalid(['tables'], 'expected tables by name');
  const batch = new (wasm().TableBatch)();
  try {
    for (const [name, table] of Object.entries(scene.tables)) {
      const path = ['tables', name];
      if (!record(table) || Object.keys(table).some((k) => k !== 'ids' && k !== 'fields'))
        throw invalid(path, 'expected a table with ids and fields');
      if (table.fields !== undefined && !record(table.fields))
        throw invalid([...path, 'fields'], 'expected fields by name');
      if (table.ids != null && !validIds(table.ids))
        throw invalid([...path, 'ids'], 'invalid row ids');
      const fields = table.fields ?? {};
      for (const [key, field] of Object.entries(fields)) {
        if (Array.isArray(field) || ArrayBuffer.isView(field)) continue;
        if (
          !record(field) ||
          !('reference' in field) ||
          typeof field.reference !== 'string' ||
          !validIds(field.ids) ||
          Object.keys(field).some((k) => k !== 'ids' && k !== 'reference')
        )
          throw invalid([...path, 'fields', key], 'expected values or a row reference');
      }
      const [ids] = table.ids == null ? rows(fields, undefined) : [table.ids];
      batch.write(name, ...columns(name, ids, fields));
    }
    return batch;
  } catch (error) {
    batch.free();
    throw error;
  }
}

/** @internal Returns a new bindings handle to the view, for a canvas to show or a shot to draw. */
export function handleOf(owner: View): bindings.Handle {
  return view(owner).handle();
}
