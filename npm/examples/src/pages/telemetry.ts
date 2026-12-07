/**
 * Telemetry: the ways a plot monitors signals, from six to ten thousand. Each monitor shows one
 * way its window follows the data, or one way the data arrives:
 *
 * - Sliding window: the last 20 seconds, as frames arrive 50 a second and the oldest are forgotten.
 * - Growing span: everything kept since the start, so the same width holds ever more frames.
 * - Sweep: fixed limits. The traces draw in from the left, up to the playhead, then the plot turns
 *   to the next page.
 * - Bursts: half a second of frames at a time, which the playhead plays at an even pace.
 * - Mixed rates: half the signals at 50 Hz, the rest at 5 Hz and 1 Hz, holding their last values.
 * - Setpoints and gaps: each signal steps to a target and follows it, and drops out now and then.
 * - Scrub a recording: a playhead loops over half a minute, and every view shows its moment.
 * - Recorded day: a day fetched span by span as time tiles, at the detail the plot needs.
 *
 * No monitor moves its plot: each plot's camera says how its range follows the timeline's
 * playhead, which plays along the end of the data at the pace the data arrives.
 *
 * A map of the areas shares its selection and hover with the plot: each signal references its area,
 * so an area lights its signals' traces, and a trace its area. Every 20 seconds one area dips and
 * recovers.
 */
import {
  Data,
  Patch,
  Playhead,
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
import { random } from '../random.js';

const AREAS = ['North', 'South', 'East', 'West', 'Coast', 'Valley'];
const BY_AREA: CustomColormap = {
  kind: 'categorical',
  colors: ['#4e79a7', '#f28e2b', '#e15759', '#76b7b2', '#59a14f', '#edc948'],
  categories: AREAS,
};
/** Samples per second, seconds shown, and seconds between automatic dips. */
const RATE = 50;
const WINDOW = 20;
const EVERY = 20;
/** The most values a monitor keeps, which bounds the seconds a growing span holds. */
const KEPT = 24e6;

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
      'Scrub a recording': 'scrub',
      'Recorded day': 'day',
    },
    { key: 'm', reopens: true },
  ),
  count: choice(
    'Signals',
    { '6': 6, '60': 60, '500': 500, '2,000': 2000, '10,000': 10_000 },
    { value: 2000, reopens: true },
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
      : field('value').colormap('coolwarm').domain(0.94, 1.04),
  legend: chosen.color === 'area' ? 'Area' : { title: 'Voltage', unit: ' pu' },
  ...more,
});

/**
 * The page's dataset, with its signals and their areas, a plot of the marks `marks` gives for
 * the signals' table, and a map of the areas beside it. The two share their selection and hover.
 */
async function views(
  c: Open,
  marks: (table: Table, chosen: Chosen, areas: Table) => Marks,
  camera: Camera,
  table?: Table,
) {
  const s = signals(c.settings.count);
  const live = new Data('live')
    .axis('time', 's')
    // The areas, in a column beside the plot.
    .set('Area', {
      name: AREAS,
      area: AREAS.map((_, i) => i),
      x: AREAS.map(() => 0),
      y: AREAS.map((_, i) => -i),
    })
    .set('Signal', { name: s.name, area: s.area, zone: reference('Area', s.area) });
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
      marks: marks(table ?? live.table('Signal'), chosen, live.table('Area')),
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
          vertices: live.table('Area'),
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
  // The views share their selection and hover. Setting one emits no event, so this never loops.
  for (const [from, to] of [
    [plot, map],
    [map, plot],
  ] as const) {
    from.on('selection', ({ rows }) => (to.selection = rows));
    from.on('hovered', ({ hit }) => (to.hovered = hit?.row ?? null));
  }
  return { s, live, plot, map };
}

/** Buttons that strike an area's signals, and select the twelve lowest at `now()`. */
function strikes(c: Open, s: Signals, live: Data, shown: View[], now: () => number): void {
  c.actions('Actions', [
    {
      label: 'Strike an area',
      key: 's',
      run: () => (s.struck = { area: (s.struck.area + 1) % AREAS.length, at: now() }),
    },
    {
      label: 'Select the lowest',
      key: 'q',
      // A query reads the frame at `now()` and returns the twelve lowest voltages, which the plot
      // then highlights.
      run: () => {
        const lowest = live.query({
          of: 'Signal',
          sort: [['$value', 'ascending']],
          limit: 12,
          at: now(),
        });
        for (const view of shown)
          view.selection = [{ data: 'live', table: 'Signal', ids: lowest.ids }];
      },
    },
  ]);
}

/**
 * Runs a live monitor: every animation frame it calls `write` for each frame that came due, with a
 * patch to append it to, and applies the patch. The timeline forgets frames older than `keep`
 * seconds, and calls `show` when its playhead moves.
 */
function feed(
  c: Open,
  { s, live, plot, map }: Awaited<ReturnType<typeof views>>,
  keep: number,
  write?: (patch: Patch, t: number, frame: number) => void,
  show?: (at: number) => void,
): void {
  let [t, frame, carry] = [0, 0, 0];
  const values = new Float32Array(s.n);
  write ??= (patch, t) => patch.append('Signal', t, { value: voltages(s, t, values) });
  c.timeline({ data: live, keep, show });
  strikes(c, s, live, [plot, map], () => t);
  c.frame((dt) => {
    carry += dt;
    // A frame's appends go in one patch, so they are one change to the dataset however many came due.
    const patch = new Patch();
    while (carry >= 1 / RATE) {
      carry -= 1 / RATE;
      t = ++frame / RATE;
      write(patch, t, frame);
    }
    if (patch.byteLength) live.apply(patch);
  });
}

/** A plot's range of the last `WINDOW` seconds, which ends at the playhead. */
const TRAILING: Camera = { x: [-WINDOW, 0], follow: 'trail' };

const describe = (c: Open, what: string) =>
  c.detail(`${c.settings.count.toLocaleString()} signals at ${RATE} Hz, ${what}`);

/** Each monitor, by the value of the `monitor` setting. */
const monitors: Record<Chosen['monitor'], (c: Open) => Promise<void>> = {
  async slide(c) {
    feed(c, await views(c, (table, chosen) => [traces(table, chosen)], TRAILING), 3 * WINDOW);
    describe(c, `the last ${WINDOW} s shown, ${3 * WINDOW} s kept`);
  },

  async grow(c) {
    const keep = Math.min(600, Math.round(KEPT / (c.settings.count * RATE)));
    // The range grows from the start. Once frames are forgotten it holds what is kept.
    const grown: Camera = { x: [0, 1], follow: 'grow' };
    const made = await views(c, (table, chosen) => [traces(table, chosen)], grown);
    let full = false;
    feed(c, made, keep, undefined, (at) => {
      if (full || at <= keep) return;
      full = true;
      made.plot.camera = { x: [at - keep, at], follow: 'trail' };
    });
    describe(c, `all of the last ${keep} s shown`);
  },

  async sweep(c) {
    // The limits stay put while the playhead draws the traces across, then move on a whole page.
    const paged: Camera = { x: [0, WINDOW], follow: 'page' };
    feed(c, await views(c, (table, chosen) => [traces(table, chosen)], paged), 2 * WINDOW);
    describe(c, `drawn across fixed limits ${WINDOW} s apart`);
  },

  async bands(c) {
    // Each frame folds every signal into its area's least, greatest, and mean, so the plot draws
    // a band and a line for each area however many signals there are.
    const color = field('area').colormap(BY_AREA);
    const made = await views(
      c,
      (_, __, areas) => [
        { lines: areas, trace: 'greatest', fill: 'least', width: 0.75, color },
        { lines: areas, trace: 'mean', width: 1.8, color, legend: 'Area' },
      ],
      TRAILING,
    );
    const { s } = made;
    const values = new Float32Array(s.n);
    const fold = () => AREAS.map(() => 0);
    feed(c, made, 3 * WINDOW, (patch, t) => {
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
    });
    describe(c, `folded into a band and a mean for each of ${AREAS.length} areas`);
  },

  async bursts(c) {
    const made = await views(c, (table, chosen) => [traces(table, chosen)], TRAILING);
    const { s } = made;
    // Half a second of frames arrives at once. The timeline's playhead trails the end of the data
    // at the pace it arrives, so the plot moves as evenly as when a frame arrives at a time.
    const batch = RATE / 2;
    const [times, values] = [new Float64Array(batch), new Float32Array(batch * s.n)];
    feed(c, made, 3 * WINDOW, (patch, t, frame) => {
      const k = (frame - 1) % batch;
      times[k] = t;
      voltages(s, t, values, k * s.n);
      if (k === batch - 1) patch.append('Signal', times, { value: values });
    });
    describe(c, `arriving ${batch} frames at a time`);
  },

  async rates(c) {
    const made = await views(c, (table, chosen) => [traces(table, chosen)], TRAILING);
    const { s } = made;
    // Of every four signals, two report every frame, one every tenth, and one every fiftieth. A
    // signal a frame leaves out keeps its last value.
    const groups = [1, 10, 50].map((every, g) => {
      const all = Uint32Array.from({ length: s.n }, (_, i) => i);
      const ids = all.filter((i) => Math.max(0, (i % 4) - 1) === g);
      return { every, ids, values: new Float32Array(ids.length) };
    });
    feed(c, made, 3 * WINDOW, (patch, t, frame) => {
      for (const { every, ids, values } of groups) {
        if (frame % every || !ids.length) continue;
        ids.forEach((id, k) => (values[k] = voltage(s, id, t)));
        patch.append('Signal', t, { value: values }, { ids });
      }
    });
    describe(c, `half of them, the rest at ${RATE / 10} Hz and ${RATE / 50} Hz`);
  },

  async steps(c) {
    // A dashed line steps to each signal's target, and a solid one follows it.
    const made = await views(
      c,
      (table, chosen) => [
        traces(table, chosen, {
          trace: 'target',
          interpolation: 'stepAfter',
          dash: true,
          width: 1,
          legend: undefined,
        }),
        traces(table, chosen),
      ],
      TRAILING,
    );
    const { s } = made;
    const [target, value] = [new Float32Array(s.n), new Float32Array(s.n).fill(1)];
    feed(c, made, 3 * WINDOW, (patch, t, frame) => {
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
    });
    describe(c, 'each following a target that steps');
  },

  async scrub(c) {
    const span = 30;
    const made = await views(c, (table, chosen) => [traces(table, chosen)], { x: [0, span] });
    const { s, live, plot, map } = made;
    // The recording is written once, a second of frames to a patch.
    const [times, values] = [new Float64Array(RATE), new Float32Array(RATE * s.n)];
    for (let second = 0; second < span; second++) {
      for (let k = 0; k < RATE; k++) {
        times[k] = second + (k + 1) / RATE;
        voltages(s, times[k]!, values, k * s.n);
      }
      live.append('Signal', times, { value: values });
    }
    const playhead = new Playhead({ span: [0, span], atEnd: 'loop' });
    c.signal.addEventListener('abort', () => playhead.destroy());
    plot.playhead = map.playhead = playhead;
    playhead.play();
    const rates = [1, 4, 16, -4];
    let rate = 0;
    c.actions('Playback', [
      {
        label: 'Play or pause',
        key: 'k',
        run: () => (playhead.playing ? playhead.pause() : playhead.play(rates[rate])),
      },
      {
        label: 'Change speed',
        key: 'r',
        run: () => playhead.play(rates[(rate = (rate + 1) % rates.length)]),
      },
    ]);
    strikes(c, s, live, [plot, map], () => playhead.at);
    describe(c, `${span} s recorded, played in a loop`);
  },

  async day(c) {
    const tiles = new Tiles('scada', 'history/frames.json');
    await views(
      c,
      (table, chosen) => [traces(table, chosen)],
      { x: [0, 86_400] },
      tiles.table('Signal'),
    );
    c.detail('64 buses every 15 s for a day, fetched as time tiles');
  },
};

export default page({
  settings,
  open: (c) => monitors[c.settings.monitor](c),
});
