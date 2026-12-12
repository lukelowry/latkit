/**
 * Telemetry: the ways a plot monitors signals, from six to ten thousand. Each monitor shows one
 * way its window follows the data, or one way the data arrives:
 *
 * - Sliding window: the last 20 seconds, as frames arrive 50 a second and the oldest are forgotten.
 * - Growing span: every frame since the start, archived as it records, so the same width holds ever
 *   more frames.
 * - Sweep: fixed limits. The traces draw in from the left, up to the playhead, then the plot turns
 *   to the next page.
 * - Bursts: half a second of frames at a time, which the playhead moves to as each arrives.
 * - Mixed rates: half the signals at 50 Hz, the rest at 5 Hz and 1 Hz, holding their last values.
 * - Setpoints and gaps: each signal steps to a target and follows it, and drops out now and then.
 * - Bands by area: every signal folded into its area's least, greatest, and mean.
 * - Replay a recording: half a minute recorded at once, played in a loop at any speed.
 * - Recorded day: a day fetched span by span as time tiles, at the detail the plot needs.
 *
 * No monitor moves its plot: each plot's camera says how its range follows the timeline's
 * playhead, which sits on the newest sample, moved there as each batch lands. Colored by voltage,
 * the traces share one scale over every value recorded, centered on 1 pu.
 *
 * A map of the areas shares its selection and hover with the plot: each signal references its area,
 * so an area lights its signals' traces, and a trace its area. Every 20 seconds one area dips and
 * recovers.
 */
import {
  Data,
  Patch,
  TileStore,
  TileWriter,
  Tiles,
  field,
  reference,
  related,
  selected,
  when,
  type Camera,
  type CustomColormap,
  type Scene,
  type Table,
  type View,
} from 'latkit';
import { choice, page, toggle, type Context, type Values } from '../shell/page.js';
import { AREAS, AREA_TABLE } from '../areas.js';
import { random } from '../random.js';

const BY_AREA: CustomColormap = {
  kind: 'categorical',
  colors: ['#4e79a7', '#f28e2b', '#e15759', '#76b7b2', '#59a14f', '#edc948'],
  categories: AREAS,
};
/** Samples per second, seconds shown, and seconds between automatic dips. */
const RATE = 50;
const WINDOW = 20;
const EVERY = 20;

const settings = {
  monitor: choice(
    'Monitor',
    {
      'Sliding window': 'slide',
      'Growing span': 'grow',
      Sweep: 'sweep',
      Bursts: 'bursts',
      'Mixed rates': 'rates',
      'Setpoints and gaps': 'steps',
      'Bands by area': 'bands',
      'Replay a recording': 'replay',
      'Recorded day': 'day',
    },
    { key: 'm', reopens: true },
  ),
  count: choice(
    'Signals',
    { '6': 6, '60': 60, '500': 500, '2,000': 2000, '10,000': 10_000 },
    // The recorded day holds its own 64 signals.
    { value: 2000, reopens: true, applies: (s) => s.monitor !== 'day' },
  ),
  color: choice('Color', { Area: 'area', Voltage: 'value' }, { key: 'c' }),
  past: toggle('Draw only up to the playhead', { key: 'p' }),
};
type Chosen = Values<typeof settings>;
type Open = Context<Chosen>;
type Marks = NonNullable<Scene['marks']>;

/** How far a dip has pulled voltages down, `since` seconds after it struck. 0 after six seconds. */
const dip = (since: number) =>
  since < 0 || since > 6
    ? 0
    : 0.06 * Math.exp(-since * 1.4) * Math.sin(Math.min(since, 0.5) * Math.PI);

/** `n` signals' areas, names, offsets, and noise levels, and the dip a page strikes itself. */
function signals(n: number) {
  const next = random(11);
  const area = Float64Array.from({ length: n }, (_, i) => i % AREAS.length);
  const name = Array.from(
    { length: n },
    (_, i) => `${AREAS[i % AREAS.length]} ${Math.floor(i / AREAS.length) + 1}`,
  );
  const offset = Float32Array.from({ length: n }, () => next() - 0.5);
  const noise = Float32Array.from({ length: n }, () => 0.3 + next());
  return { n, area, name, offset, noise, next, struck: { area: 0, at: -Infinity } };
}
type Signals = ReturnType<typeof signals>;

/** A dataset of `s`'s signals and their areas, each signal referencing its area. Freed on close. */
function dataset(c: Open, s: Signals): Data {
  const live = new Data('live')
    .axis('time', 's')
    .set('Area', AREA_TABLE)
    .set('Signal', { name: s.name, area: s.area, zone: reference('Area', s.area) });
  c.signal.addEventListener('abort', () => live.destroy());
  return live;
}

/** Signal `i`'s voltage at `t`: its area's swing, its own noise, and its area's dips. */
function voltage(s: Signals, i: number, t: number): number {
  const a = s.area[i]!;
  const automatic = Math.floor(t / EVERY) % AREAS.length;
  const dips =
    (a === automatic ? dip(t % EVERY) : 0) + (a === s.struck.area ? dip(t - s.struck.at) : 0);
  const swing = Math.sin(t * (0.6 + a * 0.13) + a);
  return 1 + 0.03 * s.offset[i]! + 0.012 * swing + 0.003 * (s.next() - 0.5) * s.noise[i]! - dips;
}

/** Writes every signal's voltage at `t` into `out`, from `at` on, and returns `out`. */
function voltages(s: Signals, t: number, out: Float32Array, at = 0): Float32Array {
  for (let i = 0; i < s.n; i++) out[at + i] = voltage(s, i, t);
  return out;
}

/** A trace of `value` for each signal. Selected traces, and those of a lit area, stand out. */
const traces = (table: Table, chosen: Chosen, more: object = {}): Marks[number] => ({
  lines: table,
  trace: 'value',
  width: when(selected().or(related()))
    .then(2.5)
    .otherwise(chosen.count > 2000 ? 0.6 : chosen.count > 60 ? 1 : 1.6),
  color:
    chosen.color === 'area'
      ? field('area').colormap(BY_AREA)
      : field('value').colormap('coolwarm').domain('all').center(1),
  legend: chosen.color === 'area' ? 'Area' : { title: 'Voltage', unit: ' pu' },
  ...more,
});

/** A plot's marks for a table of signals and a table of their areas. */
type Plotted = (signals: Table, chosen: Chosen, areas: Table) => Marks;

/**
 * A plot of the marks `marks` gives for `source`'s signals, and a map of its areas beside it. The
 * two share their selection and hover, and a button selects the signals lowest at the playhead.
 */
async function views(c: Open, marks: Plotted, camera: Camera, source: Data | Tiles) {
  const [signals, areas] = [source.table('Signal'), source.table('Area')];
  const plot = await c.view(
    (chosen) => ({
      space: {
        plot: {
          x: { unit: ' s' },
          y: { unit: ' pu' },
          // A sweep draws its traces in from the left, as any monitor does when asked.
          ahead: !(chosen.past || chosen.monitor === 'sweep'),
        },
      },
      theme: { base: 'dark', background: '#101214', focus: { dim: 0.15 } },
      ease: 0,
      marks: marks(signals, chosen, areas),
    }),
    { region: [0, 0, 0.78, 1], camera },
  );
  const map = await c.view(
    () => ({
      space: { plane: { grid: 'off' } },
      theme: { base: 'dark', background: '#14171b' },
      controls: 'inspect',
      title: { text: 'Areas', place: 'top' },
      marks: [
        {
          vertices: areas,
          position: ['$x', '$y'],
          radius: 14,
          color: field('area').colormap(BY_AREA),
          // An area rings while one of its signals is selected or hovered in the plot.
          ring: when(related()).then('#ffffff').otherwise(null),
          label: '$name',
        },
      ],
    }),
    { region: [0.78, 0, 0.22, 1], label: 'The areas: hover or click one to light its signals' },
  );
  c.link(plot, map);
  c.actions('Actions', [
    {
      label: 'Select the lowest',
      key: 'q',
      // A query reads the frame at the playhead and returns the twelve lowest voltages, which the
      // views then highlight.
      run: () => select(source.name, [plot, map]),
    },
  ]);
}

/** Selects in `views` the twelve signals of dataset `name` lowest at the playhead. */
function select(name: string, views: readonly [View, ...View[]]): void {
  const [first] = views;
  const data = first.snapshot(name);
  if (!data) return;
  try {
    const { ids } = data.query({
      of: 'Signal',
      sort: [['$value', 'ascending']],
      limit: 12,
      at: first.at,
    });
    for (const view of views) view.selection = [{ data: name, table: 'Signal', ids }];
  } finally {
    data.destroy();
  }
}

/**
 * Where a live monitor records: the source its views read, and how it records a patch of frames
 * up to `end`, at once or once a promise settles.
 */
interface Recording {
  readonly source: Data | Tiles;
  record(patch: Patch, end: number): Promise<unknown> | void;
}

/** Records into `live` in memory, forgetting frames older than `keep` seconds. */
const inMemory = (live: Data, keep: number): Recording => ({
  source: live,
  record: (patch, end) => void live.apply(patch).forget(end - keep),
});

/**
 * Records `live` through a writer, which archives whole spans of frames to the browser's file
 * system. The views hold only the frames they draw, so the recording grows past what memory holds.
 * Each monitor owns a temporary directory for the lifetime of its recording.
 */
async function archived(c: Open, live: Data): Promise<Recording> {
  const directory = `telemetry-${crypto.randomUUID()}`;
  const root = await navigator.storage.getDirectory();
  const remove = () => root.removeEntry(directory, { recursive: true }).catch(() => {});
  let writer: TileWriter | undefined;
  const close = async () => {
    await writer?.destroy();
    await remove();
  };
  try {
    const store = await TileStore.opfs(directory);
    c.signal.throwIfAborted();
    const opened = await TileWriter.create(live, { store });
    writer = opened;
    const source = await opened.source();
    c.signal.throwIfAborted();
    c.signal.addEventListener('abort', () => void close(), { once: true });
    window.addEventListener(
      'pagehide',
      (event) => {
        if (!event.persisted) void remove();
      },
      { signal: c.signal },
    );
    return { source, record: (patch) => opened.append(patch) };
  } catch (cause) {
    await close();
    throw cause;
  }
}

/** A live monitor: the seconds it keeps, and how it writes each frame. */
interface Monitor {
  /** Seconds of frames kept in memory, or `Infinity` to archive them all. Defaults to 3 windows. */
  readonly keep?: number;
  /** Makes what writes frame `frame`, at `t`, into a patch. Defaults to every signal's voltage. */
  readonly frames?: (s: Signals) => (patch: Patch, t: number, frame: number) => void;
}

/**
 * Opens a live monitor of the chosen number of signals. Every animation frame it writes each frame
 * that came due into one patch, records it, and extends the timeline to its end. A button strikes
 * an area, which dips.
 */
async function monitor(c: Open, marks: Plotted, camera: Camera, options: Monitor = {}) {
  const { keep = 3 * WINDOW, frames = voltageFrames } = options;
  const s = signals(c.settings.count);
  const live = dataset(c, s);
  const { source, record } = keep === Infinity ? await archived(c, live) : inMemory(live, keep);
  await views(c, marks, camera, source);
  const timeline = c.timeline({ keep });
  let [t, frame, carry] = [0, 0, 0];
  const write = frames(s);
  c.actions('Actions', [
    {
      label: 'Strike an area',
      key: 's',
      run: () => (s.struck = { area: (s.struck.area + 1) % AREAS.length, at: t }),
    },
  ]);
  // The frames that come due go in one patch, one change however many there are. While a patch
  // records, the next gathers every frame due meanwhile.
  let patch = new Patch();
  let lastSample: number | undefined;
  let recording: Promise<unknown> | void;
  c.frame((dt) => {
    carry += dt;
    while (carry >= 1 / RATE) {
      carry -= 1 / RATE;
      t = ++frame / RATE;
      const before = patch.byteLength;
      write(patch, t, frame);
      if (patch.byteLength !== before) lastSample = t;
    }
    if (recording || lastSample === undefined) return;
    // The timeline moves to the frames once they are recorded, if the page is still open.
    const end = lastSample;
    lastSample = undefined;
    const extend = () => c.signal.aborted || timeline.extend(end);
    recording = record(patch, end);
    patch = new Patch();
    if (!recording) extend();
    else
      recording.then(() => {
        recording = undefined;
        extend();
      }, c.fail);
  });
}

/** Every signal's voltage, each frame. */
function voltageFrames(s: Signals) {
  const values = new Float32Array(s.n);
  return (patch: Patch, t: number) => patch.append('Signal', t, { value: voltages(s, t, values) });
}

/** A plot's range of the last `WINDOW` seconds, which ends at the playhead. */
const TRAILING: Camera = { x: [-WINDOW, 0], follow: 'trail' };
/** A trace of each signal. */
const plain: Plotted = (table, chosen) => [traces(table, chosen)];

const describe = (c: Open, what: string) =>
  c.detail(`${c.settings.count.toLocaleString()} signals at ${RATE} Hz, ${what}`);

/** Each monitor, by the value of the `monitor` setting. */
const monitors: Record<Chosen['monitor'], (c: Open) => Promise<void>> = {
  async slide(c) {
    await monitor(c, plain, TRAILING);
    describe(c, `the last ${WINDOW} s shown, ${3 * WINDOW} s kept`);
  },

  async grow(c) {
    // The range grows from the start, and a writer archives every frame, so none are forgotten.
    await monitor(c, plain, { x: [0, 1], follow: 'grow' }, { keep: Infinity });
    describe(c, 'every frame since the start, archived as it records');
  },

  async sweep(c) {
    // The limits stay put while the playhead draws the traces across, then move on a whole page.
    await monitor(c, plain, { x: [0, WINDOW], follow: 'page' }, { keep: 2 * WINDOW });
    describe(c, `drawn across fixed limits ${WINDOW} s apart`);
  },

  async bands(c) {
    // Each frame folds every signal into its area's least, greatest, and mean, so the plot draws
    // a band and a line for each area however many signals there are.
    const color = field('area').colormap(BY_AREA);
    const bands: Plotted = (_, __, areas) => [
      { lines: areas, trace: 'greatest', fill: 'least', width: 0.75, color },
      { lines: areas, trace: 'mean', width: 1.8, color, legend: 'Area' },
    ];
    await monitor(c, bands, TRAILING, {
      frames(s) {
        const values = new Float32Array(s.n);
        const fold = () => AREAS.map(() => 0);
        return (patch, t) => {
          voltages(s, t, values);
          const [least, greatest, sum, count] = [
            fold().fill(Infinity),
            fold().fill(-Infinity),
            fold(),
            fold(),
          ];
          for (let i = 0; i < s.n; i++) {
            const [a, v] = [s.area[i]!, values[i]!];
            least[a] = Math.min(least[a]!, v);
            greatest[a] = Math.max(greatest[a]!, v);
            sum[a]! += v;
            count[a]! += 1;
          }
          patch.append('Area', t, {
            least,
            greatest,
            mean: sum.map((total, a) => total / Math.max(count[a]!, 1)),
          });
        };
      },
    });
    describe(c, `folded into a band and a mean for each of ${AREAS.length} areas`);
  },

  async bursts(c) {
    // Half a second of frames arrives at once. The timeline's playhead moves to the newest of them,
    // so the plot steps half a second at a time.
    const batch = RATE / 2;
    await monitor(c, plain, TRAILING, {
      frames(s) {
        const [times, values] = [new Float64Array(batch), new Float32Array(batch * s.n)];
        return (patch, t, frame) => {
          const k = (frame - 1) % batch;
          times[k] = t;
          voltages(s, t, values, k * s.n);
          if (k === batch - 1) patch.append('Signal', times, { value: values });
        };
      },
    });
    describe(c, `arriving ${batch} frames at a time`);
  },

  async rates(c) {
    // Of every four signals, two report every frame, one every tenth, and one every fiftieth. A
    // signal a frame leaves out keeps its last value.
    await monitor(c, plain, TRAILING, {
      frames(s) {
        const groups = [1, 10, 50].map((every, g) => {
          const all = Uint32Array.from({ length: s.n }, (_, i) => i);
          const ids = all.filter((i) => Math.max(0, (i % 4) - 1) === g);
          return { every, ids, values: new Float32Array(ids.length) };
        });
        return (patch, t, frame) => {
          for (const { every, ids, values } of groups) {
            if (frame % every || !ids.length) continue;
            ids.forEach((id, k) => (values[k] = voltage(s, id, t)));
            patch.append('Signal', t, { value: values }, { ids });
          }
        };
      },
    });
    describe(c, `half of them, the rest at ${RATE / 10} Hz and ${RATE / 50} Hz`);
  },

  async steps(c) {
    // A dashed line steps to each signal's target, and a solid one follows it.
    const steps: Plotted = (table, chosen) => [
      traces(table, chosen, {
        trace: 'target',
        interpolation: 'stepAfter',
        dash: true,
        width: 1,
        legend: undefined,
      }),
      traces(table, chosen),
    ];
    await monitor(c, steps, TRAILING, {
      frames(s) {
        const [target, value] = [new Float32Array(s.n), new Float32Array(s.n).fill(1)];
        return (patch, t, frame) => {
          for (let i = 0; i < s.n; i++) {
            // Each signal takes a new target every few seconds, and reports nothing for a second
            // now and then, which leaves a gap in its trace.
            const period = 4 + (i % 5);
            const level = Math.floor(t / period + s.offset[i]!) * 7919 + i;
            target[i] = 0.97 + 0.01 * (((level % 7) + 7) % 7);
            const last = Number.isNaN(value[i]!) ? target[i]! : value[i]!;
            const lost = (frame + i * 37) % (RATE * 9) < RATE && i % 3 === 0;
            value[i] = lost ? NaN : last + (target[i]! - last) * 0.06;
          }
          patch.append('Signal', t, { target, value });
        };
      },
    });
    describe(c, 'each following a target that steps');
  },

  async replay(c) {
    const span = 30;
    const s = signals(c.settings.count);
    const live = dataset(c, s);
    // The recording is written once, a second of frames to a patch.
    const [times, values] = [new Float64Array(RATE), new Float32Array(RATE * s.n)];
    for (let second = 0; second < span; second++) {
      for (let k = 0; k < RATE; k++) {
        times[k] = second + (k + 1) / RATE;
        voltages(s, times[k]!, values, k * s.n);
      }
      live.append('Signal', times, { value: values });
    }
    await views(c, plain, { x: [0, span] }, live);
    c.timeline({ span: [0, span], rates: [1, 4, 16, -4] });
    describe(c, `${span} s recorded, played in a loop`);
  },

  async day(c) {
    await views(c, plain, { x: [0, 86_400] }, new Tiles('scada', 'history/frames.json'));
    c.timeline({ span: [0, 86_400], rates: [600, 3600, 60] });
    c.detail('64 signals every 15 s for a day, fetched as time tiles');
  },
};

export default page({
  settings,
  open: (c) => monitors[c.settings.monitor](c),
});
