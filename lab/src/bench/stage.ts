/**
 * The stage a run happens on, and the single way anything in a run is measured.
 *
 * The stage steps every frame itself, 1/60 s apart on its own clock. Each frame waits for the GPU
 * to finish it and its readbacks, never for time. A view waiting for a pipeline sleeps until it
 * lands. So a run draws the same frames however fast the device is, and its work counts repeat.
 *
 * A phase is an action, timed from its start until everything settles: no view wants a frame,
 * every view is complete, and no tile is loading. That is what a viewer waits for. A scene that
 * moves on its own, such as comets, always wants a frame, so it settles once a frame after the
 * action is complete. Work in progress that wakes no frame is awaited until it finishes. Compiles
 * nothing waits for, such as the pipelines that answer picks, finish after the time stops, so the
 * next phase starts with none. A steady phase acts before each of a set number of frames, so each
 * action shows in its own frame, and its CPU and GPU times are per frame. A lost device fails the
 * phase at once, unless the phase loses it on purpose, and every wait has a deadline that cancels
 * the work it waits on.
 */
import {
  Data,
  Gpu,
  Patch,
  Tiles,
  View,
  type Camera,
  type LatkitError,
  type Scene,
  type Work,
} from 'latkit';
import { quantile } from './quantile.ts';

/** Writes a dataset's rows into a patch, from arrays made beforehand. */
export type Write = (patch: Patch) => Patch;

/** The cost of a phase. */
export interface Cost {
  /** Milliseconds from the action until everything settled. */
  ms: number;
  /** Frames drawn in that time. */
  frames: number;
  /** CPU milliseconds all views together took to record a frame: the median here, and the 95th
   * percentile in `cpu95`. */
  cpu: number;
  cpu95: number;
  /** CPU milliseconds of the slowest frame measured: the one a viewer feels. A percentile of a few
   * dozen frames leaves it out. */
  worst: number;
  /** Median milliseconds a steady phase's action took before each frame, such as a write to the
   * data. A frame's CPU time does not count it. 0 for a phase that acts once. */
  act: number;
  /** Median GPU milliseconds per frame, or 0 where the device cannot measure it. */
  gpu: number;
  /** The GPU work done until everything settled. */
  work: Work;
  /** Bytes resident on the GPU afterwards: the pages and per-row state the views draw from. */
  resident: number;
  /** Bytes latkit holds on the GPU afterwards: everything it made and has not destroyed. When a
   * texture grows depends on the frames drawn, so it is reported and not judged. */
  held: number;
  /** Bytes of WebAssembly memory afterwards. It only grows, so it is the most the run needed. */
  heap: number;
  /** Whether the phase acted every frame. If so, `cpu` is its time; otherwise `ms` is. */
  steady: boolean;
}

/** Milliseconds between stepped frames: 1/60 s, as on a 60 Hz display. */
const FRAME = 1000 / 60;
/** Maximum frames a phase may take to settle: 10 s at 60 frames a second. */
const MOST = 600;
/** Frames stepped after everything settled, in which nothing should draw. */
const IDLE = 10;
/** Maximum milliseconds a frame, or a wait for work to finish, may take. Longer means a hang. */
const DEADLINE = 30_000;
/** Milliseconds a phase should take at most. A scenario with a phase over it at one size is not
 * visited at a larger one. */
export const LIMIT = 10_000;
/** Frames a steady phase runs before it starts measuring. */
export const WARM = 10;

/** The frames a phase drew, and the CPU and GPU times of those measured, with the time each
 * measured action took. */
interface Drawn {
  frames: number;
  cpu: number[];
  gpu: number[];
  act: number[];
}

const drawing = (): Drawn => ({ frames: 0, cpu: [], gpu: [], act: [] });

export class Stage {
  readonly gpu: Gpu;
  readonly canvases: readonly HTMLCanvasElement[];
  /** The scenario's size. */
  readonly size: number;
  /** Whether the scene moves on its own, so its views always want a frame. */
  readonly moving: boolean;
  readonly views: View[] = [];
  /** Errors the views reported. Any error, such as a mark that does not fit its data, fails the
   * run. */
  readonly errors: string[] = [];
  readonly #data = new Map<string, Data>();
  /** Bytes of WebAssembly memory now. */
  readonly #heap: () => number;
  /** The clock of the stepped frames, in milliseconds. */
  #now = performance.now();

  constructor(
    gpu: Gpu,
    canvases: readonly HTMLCanvasElement[],
    size: number,
    { moving = false, heap }: { moving?: boolean; heap: () => number },
  ) {
    [this.gpu, this.canvases, this.size, this.moving, this.#heap] = [
      gpu,
      canvases,
      size,
      moving,
      heap,
    ];
    // Step from the start, so no animation frame draws while the views load either.
    void gpu.step(this.#now);
  }

  get view(): View {
    return this.views[0]!;
  }

  /** The middle of the first view, in its CSS pixels. */
  get middle(): [number, number] {
    const canvas = this.canvases[0]!;
    return [canvas.clientWidth / 2, canvas.clientHeight / 2];
  }

  /** Units across `px` CSS pixels at the middle of the first view. */
  across(px: number): number {
    const [x, y] = this.middle;
    const [a, b] = [this.view.position([x, y]), this.view.position([x + px, y])];
    return a && b ? Math.hypot(b[0] - a[0], b[1] - a[1]) : 1;
  }

  /** Rows of `table` in dataset `name`. */
  count(name: string, table: string): number {
    return this.#data
      .get(name)!
      .describe()
      .tables.find((t) => t.name === table)!.rows;
  }

  /** The range of axis coordinates dataset `name` recorded, or [0, 1] if none. */
  span(name: string): [number, number] {
    return this.#data.get(name)!.describe().span ?? [0, 1];
  }

  /** Dataset `name`. */
  data(name: string): Data {
    return this.#data.get(name)!;
  }

  /** Loses the device, as a browser does when its GPU resets, and measures until the views moved
   * to a new one and drew everything again. */
  recover(): Promise<Cost> {
    return this.#phase(false, async (drawn) => {
      this.gpu.lose();
      // The stage draws with the page's GPU, which resolves once it moved.
      await Gpu.shared({ signal: AbortSignal.timeout(DEADLINE) });
      await this.#settle(drawn, true, true);
    });
  }

  /** Applies each dataset to a new `Data`. The arrays are made beforehand, so this times latkit
   * alone. */
  ingest(data: Record<string, Write>): Promise<Cost> {
    return this.once(() => {
      for (const [name, write] of Object.entries(data))
        this.#data.set(name, new Data(name).apply(write(new Patch())));
    });
  }

  /** Opens a view on each canvas and draws `scene`, measuring from nothing until everything is
   * drawn. */
  load(scene: Scene, tiles: Record<string, string> = {}, camera?: Camera): Promise<Cost> {
    const sources = [
      ...this.#data.values(),
      ...Object.entries(tiles).map(([name, url]) => new Tiles(name, url)),
    ];
    return this.once(async () => {
      for (const canvas of this.canvases) {
        const view = await View.create(canvas, scene, { gpu: this.gpu, sources, camera });
        // Each `failures` event lists them all again, so each is recorded once.
        const told = (error: LatkitError) => {
          const text = `${error.path ?? ''} ${error.message}`.trim();
          if (!this.errors.includes(text)) this.errors.push(text);
        };
        view.on('error', told);
        view.on('failures', (failures) => failures.forEach(told));
        this.views.push(view);
      }
    });
  }

  /** Draws `scene` in every view. */
  set scene(scene: Scene) {
    for (const view of this.views) view.scene = scene;
  }

  /** Applies a patch to dataset `name`. Every view draws the change from the next frame. */
  apply(name: string, write: Write): void {
    this.#data.get(name)!.apply(write(new Patch()));
  }

  /** Writes `fields` for every row of `table` in dataset `name`, as typed arrays, the way an
   * application feeds a field each frame. */
  set(name: string, table: string, fields: Record<string, Float32Array>): void {
    this.#data.get(name)!.set(table, fields);
  }

  /** Dispatches a pointer event at `[x, y]`, in CSS pixels in the first view, as a real pointer
   * would. */
  pointer(type: string, [x, y]: [number, number], buttons = 0): void {
    const canvas = this.canvases[0]!;
    const box = canvas.getBoundingClientRect();
    canvas.dispatchEvent(
      new PointerEvent(type, {
        clientX: box.left + x,
        clientY: box.top + y,
        buttons,
        pointerId: 1,
        pointerType: 'mouse',
        isPrimary: true,
        bubbles: true,
      }),
    );
  }

  /** Performs `act` once and measures until everything settles. */
  once(act: () => unknown): Promise<Cost> {
    return this.#phase(false, async (drawn) => {
      await this.until(Promise.resolve().then(act), drawn, true);
      await this.#settle(drawn, true, true);
    });
  }

  /** Steps frames until `answer` settles, then returns it. A frame is stepped whenever a view wants
   * one, as a pending pick or hover event does. Otherwise it waits for work to finish. Throws if
   * the device is lost, or after `MOST` frames or `DEADLINE` ms. */
  async until<T>(answer: Promise<T>, drawn: Drawn = drawing(), measuring = false): Promise<T> {
    let came = false;
    const coming = answer.then(
      () => (came = true),
      () => (came = true),
    );
    const late = performance.now() + DEADLINE;
    for (let frames = 0; !came;) {
      if (this.gpu.lost) throw new Error('the GPU device was lost');
      if (frames > MOST || performance.now() > late)
        throw new Error(
          `no answer after ${frames} frames: waiting on ${this.#waiting() || 'nothing'}`,
        );
      if (this.views.some((v) => v.wantsFrame)) {
        await this.#frame(drawn, measuring);
        frames++;
      } else {
        // Waits for the answer or for work to land, then stops waiting for work, so no wait is left
        // pending.
        const answered = new AbortController();
        const timeout = AbortSignal.timeout(Math.max(0, late - performance.now()));
        const landed = this.gpu.landed({ signal: AbortSignal.any([answered.signal, timeout]) });
        await Promise.race([coming, landed.catch(() => {})]);
        answered.abort();
      }
    }
    return answer;
  }

  /** Calls `act(i)` before each of `count` frames, and measures until everything settles. Frames
   * after the first `WARM` are measured. */
  steady(count: number, act: (i: number) => void): Promise<Cost> {
    return this.#phase(true, async (drawn) => {
      for (let i = 0; i < count; i++) {
        const begun = performance.now();
        act(i);
        if (i >= WARM) drawn.act.push(performance.now() - begun);
        await this.#frame(drawn, i >= WARM);
      }
      await this.#settle(drawn, false, false);
    });
  }

  /** Counts the frames drawn in `IDLE` frames stepped after everything settles. Views that sleep
   * draw none. A scene that moves on its own draws every frame, so it counts none. */
  async idle(): Promise<number> {
    const drawn = drawing();
    await this.#settle(drawn, false, false);
    if (this.moving) return 0;
    const before = drawn.frames;
    for (let i = 0; i < IDLE; i++) await this.#frame(drawn, false);
    return drawn.frames - before;
  }

  async #phase(steady: boolean, drive: (drawn: Drawn) => Promise<void>): Promise<Cost> {
    const before = this.gpu.work;
    const drawn = drawing();
    const begun = performance.now();
    await drive(drawn);
    const ms = performance.now() - begun;
    await this.gpu.done({ signal: AbortSignal.timeout(DEADLINE) });
    const after = this.gpu.work;
    const work = Object.fromEntries(
      Object.entries(after).map(([k, v]) => [k, v - before[k as keyof Work]]),
    ) as unknown as Work;
    return {
      ms,
      frames: drawn.frames,
      cpu: quantile(drawn.cpu, 0.5),
      cpu95: quantile(drawn.cpu, 0.95),
      worst: Math.max(0, ...drawn.cpu),
      act: quantile(drawn.act, 0.5),
      gpu: quantile(drawn.gpu, 0.5),
      work,
      resident: this.gpu.resident,
      held: this.gpu.held,
      heap: this.#heap(),
      steady,
    };
  }

  /** Steps one frame and waits for the GPU to finish it. Counts the frame if any view drew, and
   * when `measuring` records the views' summed CPU and GPU times. */
  async #frame(drawn: Drawn, measuring: boolean): Promise<void> {
    if (this.gpu.lost) throw new Error('the GPU device was lost');
    const before = this.views.map((v) => v.stats.frames);
    await this.gpu.step((this.#now += FRAME), { signal: AbortSignal.timeout(DEADLINE) });
    let [drew, cpu, gpu] = [false, 0, 0];
    this.views.forEach((view, i) => {
      const stats = view.stats;
      if (stats.frames === before[i]) return;
      [drew, cpu, gpu] = [true, cpu + stats.cpuMs, gpu + stats.gpuMs];
    });
    if (!drew) return;
    drawn.frames++;
    if (measuring) {
      drawn.cpu.push(cpu);
      if (gpu) drawn.gpu.push(gpu);
    }
  }

  /** Steps frames until everything settles: no view wants a frame, every view is complete, and no
   * tile is loading. A scene that moves on its own always wants a frame, so it settles once a frame
   * drawn after the action is complete: `acted` says there was one. Work in progress that wakes no
   * frame, such as a layout or a fetch, is awaited until it finishes. `measuring` is true for a
   * once phase, whose every frame is measured. */
  async #settle(drawn: Drawn, measuring: boolean, acted: boolean): Promise<void> {
    const done = () => this.views.every((v) => v.complete && !v.stats.tilesLoading);
    for (let frames = 0; frames < MOST;) {
      if (this.gpu.lost) throw new Error('the GPU device was lost');
      if (this.moving && (frames > 0 || !acted) && done()) return;
      if (this.views.some((v) => v.wantsFrame)) {
        await this.#frame(drawn, measuring);
        frames++;
        continue;
      }
      if (done()) return;
      await this.gpu.landed({ signal: AbortSignal.timeout(DEADLINE) }).catch((error: unknown) => {
        const message = error instanceof Error ? error.message : String(error);
        throw new Error(`waiting on ${this.#waiting() || 'nothing'}: ${message}`);
      });
    }
    throw new Error(
      `still drawing after ${MOST} frames: waiting on ${this.#waiting() || 'nothing'}`,
    );
  }

  /** Lists what the views are waiting on, including tiles, and the errors they reported: a view
   * that can't draw its scene waits for good. */
  #waiting(): string {
    const tiles = this.views.some((v) => v.stats.tilesLoading) ? ['tiles'] : [];
    const waiting = [...new Set(this.views.flatMap((v) => v.waiting)), ...tiles].join(', ');
    return this.errors.length ? `${waiting} (after ${this.errors.join('; ')})` : waiting;
  }
}
