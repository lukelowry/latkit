/**
 * Chaos: hundreds of runs of one chaotic system, each started a hair's breadth from the last. Each
 * run is a row, and a line traces two of its sampled fields against each other, `trace: [x, y]`.
 * For a while the runs move as one line. Then the system pulls them apart, until they fill its
 * attractor. Beside it, a plot traces the field across of every run over time, where the one line
 * bursts into a fan.
 *
 * A line's color maps a sampled field or the time at each of its samples, so a run shades from
 * its first moment to its last, or by how fast it moves there. Colored by where each run started,
 * neighbors share a color until chaos mixes them. The plot over time groups its frames into
 * extrema, where a color of another field has no sample to take, so it colors by start. Both plots
 * draw only up to the playhead, so the runs draw themselves in as it plays. Drag the playhead line
 * on the plot over time, or click where to go, to rewind them.
 */
import {
  Data,
  Playhead,
  coordinate,
  field,
  selected,
  when,
  type Camera,
  type Scene,
  type Table,
} from 'latkit';
import { choice, page, toggle, type Context, type Values } from '../shell/page.js';

/**
 * A system: its derivative at a state, where its runs start, how long it runs and in how many
 * frames, with steps between them, and where a state lies across and up the phase plot. The
 * attractors' runs start on them, so they trace their shape from the first frame.
 */
interface System {
  readonly size: number;
  readonly derive: (s: Float64Array, d: Float64Array) => void;
  readonly start: (fraction: number) => readonly number[];
  readonly duration: number;
  readonly frames: number;
  readonly steps: number;
  readonly shown: (s: Float64Array) => readonly [number, number];
  readonly labels: readonly [string, string];
}

const SYSTEMS: Record<string, System> = {
  lorenz: {
    size: 3,
    derive: (s, d) => {
      d[0] = 10 * (s[1]! - s[0]!);
      d[1] = s[0]! * (28 - s[2]!) - s[1]!;
      d[2] = s[0]! * s[1]! - (8 / 3) * s[2]!;
    },
    start: (f) => [13.7939 + 1e-4 * f, 12.9529, 34.9023],
    duration: 20,
    frames: 1600,
    steps: 5,
    shown: (s) => [s[0]!, s[2]!],
    labels: ['x', 'z'],
  },
  pendulum: {
    // Two arms of unit length and mass: each arm's angle from straight down, then its angular
    // velocity. The plot shows where the second arm's tip goes.
    size: 4,
    derive: (s, d) => {
      const [a, b, p, q] = [s[0]!, s[1]!, s[2]!, s[3]!];
      const g = 9.81;
      const delta = a - b;
      const under = 3 - Math.cos(2 * delta);
      d[0] = p;
      d[1] = q;
      d[2] =
        (-3 * g * Math.sin(a) -
          g * Math.sin(a - 2 * b) -
          2 * Math.sin(delta) * (q * q + p * p * Math.cos(delta))) /
        under;
      d[3] =
        (2 * Math.sin(delta) * (2 * p * p + 2 * g * Math.cos(a) + q * q * Math.cos(delta))) / under;
    },
    start: (f) => [2.1, 2.1 + 1e-4 * f, 0, 0],
    duration: 20,
    frames: 2000,
    steps: 5,
    shown: (s) => [Math.sin(s[0]!) + Math.sin(s[1]!), -Math.cos(s[0]!) - Math.cos(s[1]!)],
    labels: ['x', 'y'],
  },
  halvorsen: {
    size: 3,
    derive: (s, d) => {
      const [x, y, z, a] = [s[0]!, s[1]!, s[2]!, 1.4];
      d[0] = -a * x - 4 * y - 4 * z - y * y;
      d[1] = -a * y - 4 * z - 4 * x - z * z;
      d[2] = -a * z - 4 * x - 4 * y - x * x;
    },
    start: (f) => [-6.3103 + 1e-4 * f, 5.1399, -6.9181],
    duration: 30,
    frames: 1500,
    steps: 8,
    shown: (s) => [s[0]!, s[1]!],
    labels: ['x', 'y'],
  },
};

const settings = {
  system: choice(
    'System',
    { 'Lorenz butterfly': 'lorenz', 'Double pendulum': 'pendulum', 'Halvorsen knot': 'halvorsen' },
    { key: 's', reopens: true },
  ),
  runs: choice('Runs', { '100': 100, '300': 300, '1,000': 1000 }, { value: 300, reopens: true }),
  color: choice(
    'Color',
    { Time: 'time', Speed: 'speed', Start: 'start' },
    { key: 'c', value: 'start' },
  ),
  past: toggle('Draw only up to the playhead', { key: 'p', value: true }),
};
type Chosen = Values<typeof settings>;
type Marks = NonNullable<Scene['marks']>;

/**
 * Each color of the phase plot, with its legend: the time or speed at each sample, or where each
 * run started.
 */
const COLORS = {
  time: { color: coordinate().colormap('plasma'), legend: { title: 'Time', unit: ' s' } },
  speed: { color: field('speed').colormap('inferno'), legend: 'Speed' },
  start: { color: field('start').colormap('turbo'), legend: 'Start' },
} as const;

/**
 * Runs `system` `n` times, each from its own start, by fourth-order Runge-Kutta steps. Returns the
 * frames' times and, frame by frame, each run's place in the phase plot and how fast it moves
 * across it.
 */
function simulate(system: System, n: number) {
  const { size, derive, frames, steps } = system;
  const h = system.duration / frames / steps;
  const state = new Float64Array(n * size);
  for (let i = 0; i < n; i++) state.set(system.start(n > 1 ? i / (n - 1) : 0), i * size);
  const scratch = () => new Float64Array(size);
  const [s, k1, k2, k3, k4, tmp] = [
    scratch(),
    scratch(),
    scratch(),
    scratch(),
    scratch(),
    scratch(),
  ];
  const step = () => {
    derive(s, k1);
    for (let j = 0; j < size; j++) tmp[j] = s[j]! + (h / 2) * k1[j]!;
    derive(tmp, k2);
    for (let j = 0; j < size; j++) tmp[j] = s[j]! + (h / 2) * k2[j]!;
    derive(tmp, k3);
    for (let j = 0; j < size; j++) tmp[j] = s[j]! + h * k3[j]!;
    derive(tmp, k4);
    for (let j = 0; j < size; j++)
      s[j] = s[j]! + (h / 6) * (k1[j]! + 2 * k2[j]! + 2 * k3[j]! + k4[j]!);
  };
  const times = Float64Array.from({ length: frames }, (_, f) => (f * system.duration) / frames);
  const out = {
    x: new Float32Array(frames * n),
    y: new Float32Array(frames * n),
    speed: new Float32Array(frames * n),
  };
  for (let i = 0; i < n; i++) {
    s.set(state.subarray(i * size, (i + 1) * size));
    for (let f = 0; f < frames; f++) {
      if (f > 0) for (let k = 0; k < steps; k++) step();
      const [x, y] = system.shown(s);
      const at = f * n + i;
      out.x[at] = x;
      out.y[at] = y;
      if (f > 0) {
        const before = at - n;
        const moved = Math.hypot(x - out.x[before]!, y - out.y[before]!);
        out.speed[at] = moved / (h * steps);
        if (f === 1) out.speed[before] = out.speed[at]!;
      }
    }
  }
  return { times, ...out };
}

/** The least and greatest of `values`, padded by a twentieth of their span on each side. */
function padded(values: Float32Array): [number, number] {
  let [lo, hi] = [Infinity, -Infinity];
  for (const v of values) {
    lo = Math.min(lo, v);
    hi = Math.max(hi, v);
  }
  const pad = (hi - lo) / 20;
  return [lo - pad, hi + pad];
}

/** A line of each run, wider while selected. */
const runs = (table: Table, chosen: Chosen, trace: string | [string, string]): Marks[number] => ({
  lines: table,
  trace,
  width: when(selected())
    .then(3)
    .otherwise(chosen.runs > 300 ? 0.8 : chosen.runs > 100 ? 1.1 : 1.4),
});

const theme = { base: 'dark', background: '#07080b', focus: { dim: 0.12 } } as const;

async function open(c: Context<Chosen>) {
  const system = SYSTEMS[c.settings.system]!;
  const n = c.settings.runs;
  const made = simulate(system, n);
  const data = new Data('chaos').axis('time', 's').set('Run', {
    name: Array.from({ length: n }, (_, i) => `Run ${i + 1}`),
    start: Float64Array.from({ length: n }, (_, i) => i),
  });
  data.append('Run', made.times, { x: made.x, y: made.y, speed: made.speed });
  const table = data.table('Run');
  const [across, up] = system.labels;
  const phase = await c.view(
    (chosen) => ({
      space: {
        plot: { x: { label: across }, y: { label: up }, ahead: !chosen.past },
      },
      theme,
      ease: 0,
      marks: [{ ...runs(table, chosen, ['x', 'y']), ...COLORS[chosen.color] }],
    }),
    {
      region: [0, 0, 0.62, 1],
      camera: { x: padded(made.x), y: padded(made.y) },
      label: `Every run, ${up} against ${across}`,
    },
  );
  const span: Camera = { x: [0, system.duration] };
  const time = await c.view(
    (chosen) => ({
      space: { plot: { x: { unit: ' s' }, y: { label: across }, ahead: !chosen.past } },
      theme,
      ease: 0,
      marks: [{ ...runs(table, chosen, 'x'), color: COLORS.start.color }],
    }),
    { region: [0.62, 0, 0.38, 1], camera: span, label: 'Every run over time' },
  );
  // The plots share their selection and hover.
  for (const [from, to] of [
    [phase, time],
    [time, phase],
  ] as const) {
    from.on('selection', ({ rows }) => (to.selection = rows));
    from.on('hovered', ({ hit }) => (to.hovered = hit?.row ?? null));
  }
  // The playhead plays the whole run in twenty seconds, and loops.
  const playhead = new Playhead({ span: [0, system.duration], atEnd: 'loop' });
  c.signal.addEventListener('abort', () => playhead.destroy());
  phase.playhead = time.playhead = playhead;
  const rates = [1, 2, 0.25].map((r) => (r * system.duration) / 20);
  let rate = 0;
  playhead.play(rates[rate]);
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
    { label: 'Restart', key: '0', run: () => ((playhead.at = 0), playhead.play(rates[rate])) },
  ]);
  c.detail(
    `${n.toLocaleString()} runs of ${system.frames.toLocaleString()} frames, started 1e-4 apart`,
  );
}

export default page({ settings, open });
