/**
 * The benchmark scenarios: the sizes each is visited at, its scene and data at each size, and its
 * phases. A scenario lists its smallest and largest size, and one between only where a size draws
 * differently, so a sweep visits few pages. Each phase declares how its cost may grow with size.
 * Together the phases check that:
 *
 * - CPU time per frame stays flat as rows grow;
 * - a one-row change costs the same at any size, eased or not, in the row's own table, a table
 *   joined to it, or a table whose rows name it;
 * - a field written whole every frame costs its rows, and no more memory however long it runs;
 * - restyling uploads no data;
 * - views share pages;
 * - returning the camera to where it was packs, uploads, and evaluates nothing;
 * - appending never thins what draws;
 * - loading grows no faster than the data;
 * - a scene moving on its own, such as comets, costs the CPU the same at any size;
 * - a lost device recovers in time linear in the data.
 *
 * Every scenario starts with `init`, `data`, and `load`, and idle frames are counted after its last
 * phase. Between them, the scenarios draw every kind of mark and marker, labels, legends and a
 * title, fields joined by id and read through references, comets, elevation on a tilted globe,
 * layouts, tiles, plots, pictures, and video.
 */
import {
  Shot,
  coordinate,
  field,
  type Bitmap,
  type Budget,
  type Camera,
  type ColormapName,
  type Query,
  type Scene,
  type Space,
} from 'latkit';
import * as make from './data.ts';
import type { Cost, Stage, Write } from './stage.ts';

export interface Scenario {
  /** What the scenario stresses. */
  about: string;
  /** What a size counts, such as rows or buses. */
  unit: string;
  /** The sizes visited, smallest first: the ends, and each size between that draws differently.
   * `--quick` visits only the smallest. */
  sizes: readonly number[];
  build(size: number): Built;
  phases: readonly Phase[];
  /** How `load` may grow. Defaults to `LOAD`: linear in time and bytes, like the data. */
  load?: Order;
  /** Number of views on one GPU drawing the scene. Defaults to one. */
  views?(size: number): number;
  /** The GPU budget, for a scenario that needs its own. */
  budget?: Budget;
  /** Run in a fresh browser without a shader cache, to measure a first visit. */
  cold?: boolean;
  /** Data is fetched as the camera needs it, so uploads vary with the frame a fetch arrives in. */
  fetches?: boolean;
  /** The scene moves on its own, as comets do, so its views draw every frame. */
  moving?: boolean;
}

export interface Built {
  scene: Scene;
  /** A writer per dataset, with arrays made beforehand so `data` times latkit alone. */
  data: Record<string, Write>;
  /** Vector tile URL templates by dataset name, served by the bench server. */
  tiles?: Record<string, string>;
  /** The starting camera. The view fits everything if it is not set. */
  camera?: Camera;
}

/**
 * How a phase's cost may grow with size: 0 means not at all, 1 means no faster than linearly.
 * `time` is a steady phase's CPU time per frame, or a once phase's milliseconds. `gpu` is a steady
 * phase's GPU time per frame, and defaults to 1, since a frame draws what is in view. `bytes` limits
 * the bytes uploaded, and for `load` also the bytes resident and the WebAssembly memory unless
 * `resident` is set. A measure left out is checked only against the baselines.
 */
export interface Order {
  time?: 0 | 1;
  gpu?: 0 | 1;
  bytes?: 0 | 1;
  resident?: 0 | 1;
}

export interface Phase {
  name: string;
  order: Order;
  run(stage: Stage): Promise<Cost>;
}

export const LOAD: Order = { time: 1, bytes: 1 };
/** The sizes at which a table of rows draws differently: in one page of rows, in many pages drawn
 * whole, and too large to draw at once, so drawn in the pages in view. A write costs one page in
 * the second, and packs pages in the third. */
export const REGIMES = [1e3, 1e5, 1e6];
/** Frames a steady phase acts in: enough past its warm-up for a stable median, and no more. */
export const FRAMES = 40;
export const HISTORY = 1024;
type MapCamera = Extract<Camera, { center: unknown }>;
type PlotCamera = Extract<Camera, { x: unknown }>;

// Scenes.

/** Dataset `d`'s points, colored by `v` through `colormap`, labeled by `label` when given. */
const dots = (space: Space, colormap: ColormapName = 'viridis', label?: string): Scene => ({
  space,
  ease: 0,
  marks: [
    {
      vertices: ['d', 'Point'],
      position: ['$x', '$y'],
      color: field('v').colormap(colormap).domain(0, 1),
      ...(label ? { label: field(label) } : {}),
    },
  ],
});

/** Dataset `g`'s buses, colored by load, and the lines between them. */
const grid = (space: Space): Scene => ({
  space,
  ease: 0,
  marks: [
    { edges: ['g', 'Line'], ends: ['from', 'to'], width: 0.6 },
    {
      vertices: ['g', 'Bus'],
      position: ['$lon', '$lat'],
      color: field('load').colormap('viridis').domain(0, 1),
    },
  ],
});

/** Dataset `g`'s lines, colored by the load of the bus each starts at, and its buses. */
const referenced: Scene = {
  space: 'plane',
  ease: 0,
  marks: [
    {
      edges: ['g', 'Line'],
      ends: ['from', 'to'],
      width: 0.6,
      color: field('load').of('from').colormap('viridis').domain(0, 1),
    },
    {
      vertices: ['g', 'Bus'],
      position: ['$lon', '$lat'],
      color: field('load').colormap('viridis').domain(0, 1),
    },
  ],
};

const plot: Scene = {
  space: 'plot',
  ease: 0,
  marks: [{ lines: ['t', 'Signal'], trace: 'v' }],
};

/** Dataset `t`'s signals as lines of `[re, im]`, each colored from its earliest sample to its
 * latest. */
const phasor: Scene = {
  space: 'plot',
  ease: 0,
  marks: [{ lines: ['t', 'Signal'], trace: ['re', 'im'], color: coordinate().colormap('viridis') }],
};

/** Dataset `d`'s nodes, which have no position, laid out in ranks along their links. */
const laidOut: Scene = {
  space: 'plane',
  ease: 0,
  layout: { layered: { direction: 'right' } },
  marks: [
    { edges: ['d', 'Link'], ends: ['from', 'to'] },
    { vertices: ['d', 'Node'], label: { text: '$name' } },
  ],
};

/** Dataset `g`'s buses raised by load on a globe, over the lines between them. */
const raised: Scene = {
  space: { earth: { projection: 'globe' } },
  ease: 0,
  marks: [
    { edges: ['g', 'Line'], ends: ['from', 'to'], width: 0.6 },
    {
      vertices: ['g', 'Bus'],
      position: ['$lon', '$lat'],
      elevation: field('load').mul(4),
      color: field('load').colormap('viridis').domain(0, 1),
    },
  ],
};

/** Comets flowing along dataset `g`'s lines, at each line's `speed`. */
const flowing: Scene = {
  space: 'plane',
  ease: 0,
  marks: [
    { edges: ['g', 'Line'], ends: ['from', 'to'], width: 1.5, flow: field('speed') },
    { vertices: ['g', 'Bus'], position: ['$lon', '$lat'], radius: 2 },
  ],
};

/** Dataset `g`'s lines, each with a marker at its end, and its buses. */
const marked: Scene = {
  space: 'plane',
  ease: 0,
  marks: [
    { edges: ['g', 'Line'], ends: ['from', 'to'], width: 1.5, markers: ['rectangle'] },
    { vertices: ['g', 'Bus'], position: ['$lon', '$lat'], radius: 2 },
  ],
};

/** Two 2×2 icons: a red one and a blue one. */
const ICONS: Bitmap[] = [
  { size: [2, 2], rgba: Array.from({ length: 4 }, () => [220, 60, 60, 255]).flat() },
  { size: [2, 2], rgba: Array.from({ length: 4 }, () => [60, 90, 220, 255]).flat() },
];

/** Dataset `m`'s rows as every kind of marker, one table each. */
const markers = (brightness: number): Scene => {
  const at = { position: ['$x', '$y'] as [string, string], radius: 5 };
  return {
    space: 'plane',
    ease: 0,
    marks: [
      {
        vertices: ['m', 'Shape'],
        ...at,
        marker: { shape: 'diamond' },
        color: field('v').colormap('viridis').domain(0, 1),
      },
      { vertices: ['m', 'Gauge'], ...at, marker: { gauge: { fill: '$v', shape: 'rounded' } } },
      {
        vertices: ['m', 'Pie'],
        ...at,
        marker: { pie: { slices: ['$v', '$w'], colors: ['#e15759', '#4e79a7'], hole: 0.4 } },
      },
      {
        vertices: ['m', 'Icon'],
        ...at,
        marker: { icon: { images: ICONS, index: field('v').gt(0.5) } },
      },
      {
        vertices: ['m', 'Symbol'],
        ...at,
        marker: { symbol: { paths: ['M0 -1 L1 1 L-1 1 Z'], index: 0 } },
        color: field('v').colormap('viridis').domain(0, 1).brightness(brightness),
      },
    ],
  };
};

/** Dataset `g`'s buses, colored and sized by fields of dataset `w` joined by row id, with a title
 * and a legend of the colors. */
const joined = (colormap: ColormapName): Scene => ({
  space: 'plane',
  ease: 0,
  title: { text: 'Load by bus', subtitle: 'joined from another dataset', place: 'top' },
  marks: [
    { edges: ['g', 'Line'], ends: ['from', 'to'], width: 0.5 },
    {
      vertices: ['g', 'Bus'],
      position: ['$lon', '$lat'],
      color: field('load').from(['w', 'Bus']).colormap(colormap).domain(0, 1),
      radius: field('size').from(['w', 'Bus']),
      legend: { title: 'Load', unit: ' pu', place: 'right' },
    },
  ],
});

// Phases.

/** Pans and zooms gently around the starting camera, a step each frame, looping back to the
 * start. */
const pan = (order: Order = { time: 0 }): Phase => ({
  name: 'pan',
  order,
  run: (s) => {
    const start = s.view.camera as MapCamera;
    const reach = s.across(200);
    return s.steady(FRAMES, (i) => {
      const t = (2 * Math.PI * i) / FRAMES;
      const center: [number, number] = [
        start.center[0] + reach * Math.sin(t),
        start.center[1] + 0.5 * reach * Math.sin(2 * t),
      ];
      for (const v of s.views)
        v.camera = { ...start, center, zoom: start.zoom + 0.3 * Math.sin(2 * t) };
    });
  },
});

/** Zooms two levels in and back out, which asks for the texts of labels coming into view and
 * refines tiles. */
const zoom = (): Phase => ({
  name: 'zoom',
  order: { time: 0 },
  run: (s) => {
    const start = s.view.camera as MapCamera;
    return s.steady(FRAMES, (i) => {
      for (const v of s.views)
        v.camera = { ...start, zoom: start.zoom + 2 * Math.sin((Math.PI * i) / FRAMES) };
    });
  },
});

/** Zooms two levels in, then back to the start. Only the way back is measured. It draws pages that
 * are still resident, so it packs, uploads, and evaluates nothing. */
const revisit = (): Phase => ({
  name: 'revisit',
  order: { time: 0, bytes: 0 },
  run: async (s) => {
    const start = s.view.camera as MapCamera;
    await s.once(() => {
      for (const v of s.views) v.camera = { ...start, zoom: start.zoom + 2 };
    });
    return s.once(() => {
      for (const v of s.views) v.camera = start;
    });
  },
});

/** Pans with only the mark of `scene` that draws `table`, so each marker kind's GPU time is held
 * to a baseline of its own. */
const alone = (scene: Scene, table: string): Phase => ({
  name: `pan ${table.toLowerCase()} alone`,
  order: { time: 0 },
  run: async (s) => {
    const marks = (scene.marks ?? []).filter(
      (m) => 'vertices' in m && Array.isArray(m.vertices) && m.vertices[1] === table,
    );
    await s.once(() => (s.scene = { ...scene, marks }));
    return pan().run(s);
  },
});

/** Recolors through `scene`'s colormap. The GPU evaluates again, but no data is uploaded. */
const restyle = (scene: Scene): Phase => ({
  name: 'restyle',
  order: { bytes: 0 },
  run: (s) => s.once(() => (s.scene = scene)),
});

/** Changes one row's value every frame, to measure what one row costs at any size. */
const one = (data: string, table: string, name: string): Phase => ({
  name: 'one row',
  order: { time: 0, bytes: 0 },
  run: (s) =>
    s.steady(FRAMES, (i) => s.apply(data, (p) => p.set(table, [i], { [name]: [(i % 10) / 10] }))),
});

/** Appends a row to `table` every frame, like a feed of new rows. Fails if any view draws fewer
 * rows than at the start. */
const append = (
  data: string,
  table: string,
  row: (i: number) => Record<string, number[]>,
): Phase => ({
  name: 'append',
  order: { time: 0 },
  run: async (s) => {
    const n = s.count(data, table);
    const drawn = () => s.views.map((v) => v.stats.drawn);
    const start = drawn();
    let thinned = '';
    const cost = await s.steady(FRAMES, (i) => {
      const now = drawn();
      if (!thinned && now.some((d, v) => d < start[v]!))
        thinned = `${now.join(', ')} drawn, ${start.join(', ')} before`;
      s.apply(data, (p) => p.set(table, [n + i], row(i)));
    });
    if (thinned) throw new Error(`appending reduced the rows drawn: ${thinned}`);
    return cost;
  },
});

/** Changes every row's value at once. */
const every = (data: string, table: string, name: string): Phase => ({
  name: 'every row',
  order: { time: 1, bytes: 1 },
  run: (s) => {
    const n = s.count(data, table);
    const values = Float32Array.from({ length: n }, (_, i) => (i % 7) / 7);
    return s.once(() => s.apply(data, (p) => p.set(table, { count: n }, { [name]: values })));
  },
});

/** Writes every row's value each frame as a typed array, the way an application feeds a field. The
 * GPU keeps the pages it holds, so the bytes resident stay what they were. */
const feed = (data: string, table: string, name: string): Phase => ({
  name: 'feed',
  order: { time: 1, bytes: 1 },
  run: (s) => {
    const n = s.count(data, table);
    // Two columns that differ in every row, so every frame writes every row.
    const columns = [0, 1].map((k) =>
      Float32Array.from({ length: n }, (_, i) => ((i + k) % 7) / 7),
    );
    return s.steady(FRAMES, (i) => s.set(data, table, { [name]: columns[i % 2]! }));
  },
});

/** Picks what lies under the middle, as a click does, and measures how long the answer takes. The
 * first pick in a page creates the query's pipelines, and later picks reuse them. */
const pick = (): Phase[] => [
  {
    name: 'first pick',
    order: { time: 0, bytes: 0 },
    run: (s) => s.once(() => s.view.pick(s.middle, { radius: 6 })),
  },
  {
    name: 'pick',
    order: { time: 0, bytes: 0 },
    run: (s) => s.once(() => s.view.pick(s.middle, { radius: 6 })),
  },
];

/** Moves the pointer onto a row near the middle and waits for the view's `hovered` event to report
 * it. */
const hover = (): Phase => ({
  name: 'hover',
  order: { time: 0, bytes: 0 },
  run: async (s) => {
    const [hit] = await s.until(
      s.view.pick(s.middle, { radius: 40, signal: AbortSignal.timeout(10_000) }),
    );
    if (!hit) {
      const seen = { middle: s.middle, camera: s.view.camera, stats: s.view.stats };
      throw new Error(`nothing near the middle to hover: ${JSON.stringify(seen)}`);
    }
    const told: unknown[] = [];
    try {
      return await s.once(
        () =>
          new Promise<void>((resolve) => {
            const stop = s.view.on('hovered', ({ hit: h }) => {
              told.push(h?.row ?? null);
              if (!h) return;
              stop();
              resolve();
            });
            s.pointer('pointermove', hit.point);
          }),
      );
    } catch (error) {
      const seen = {
        at: hit.point,
        hit: hit.row,
        told,
        camera: s.view.camera,
        stats: s.view.stats,
      };
      throw new Error(`${String(error)}; ${JSON.stringify(seen)}`, { cause: error });
    }
  },
});

/** Selects 100 rows, which glow while the rest dim. A paged table keeps the selected rows drawn. */
const select = (data: string, table: string): Phase => ({
  name: 'select',
  order: { time: 0 },
  run: (s) =>
    s.once(
      () => (s.view.selection = [{ data, table, ids: Array.from({ length: 100 }, (_, id) => id) }]),
    ),
});

/** Moves every row to a new position at once, easing, and measures CPU time per frame while they
 * move. */
const move = (): Phase => ({
  name: 'move',
  order: { time: 0, bytes: 1 },
  run: (s) => {
    const next = make.scatter(s.size, 2);
    return s.steady(FRAMES, (i) => i === 0 && s.apply('d', next));
  },
});

/** Appends a sample to every trace each frame, like a live feed, and forgets samples older than
 * `HISTORY` frames. */
const stream = (): Phase => ({
  name: 'stream',
  order: { time: 1, bytes: 1 },
  run: (s) => {
    const feed = make.feed(s.size, HISTORY, FRAMES, HISTORY);
    return s.steady(FRAMES, (i) => s.apply('t', feed[i]!));
  },
});

/** Moves the views' `at` coordinate across the recorded span, which moves the playhead and the
 * colors read at it. */
const scrub = (): Phase => ({
  name: 'scrub',
  order: { time: 0, bytes: 0 },
  run: (s) => {
    const [a, b] = s.span('t');
    return s.steady(FRAMES, (i) => {
      for (const v of s.views) v.at = a + ((b - a) * i) / FRAMES;
    });
  },
});

/** Narrows the visible window from the whole span to its last tenth. Each trace switches to finer
 * levels of detail, uploading each level as it first draws. */
const narrow = (order: Order = { time: 0, bytes: 0 }): Phase => ({
  name: 'narrow',
  order,
  run: (s) => {
    const [a, b] = s.span('t');
    return s.steady(FRAMES, (i) => {
      for (const v of s.views) v.camera = { x: [a + ((b - a) * 0.9 * i) / FRAMES, b], y: null };
    });
  },
});

/** Pans a plot a tenth of its width back and forth, a step each frame, which draws every segment in
 * view again. */
const sweep = (): Phase => ({
  name: 'sweep',
  order: { time: 0 },
  run: (s) => {
    const { x, y } = s.view.camera as PlotCamera;
    const reach = (x[1] - x[0]) / 10;
    return s.steady(FRAMES, (i) => {
      const d = reach * Math.sin((2 * Math.PI * i) / FRAMES);
      for (const v of s.views) v.camera = { x: [x[0] + d, x[1] + d], y };
    });
  },
});

/** Renames a node every frame, to measure an edit at any size. */
const edit = (): Phase => ({
  name: 'edit',
  order: { time: 0, bytes: 0 },
  run: (s) =>
    s.steady(FRAMES, (i) =>
      s.apply('d', (p) => p.set('Node', [1 + (i % 63)], { name: [`Renamed node ${i}`] })),
    ),
});

/** Lays every node out again. */
const arrange = (): Phase => ({
  name: 'arrange',
  order: { time: 1 },
  run: (s) => s.once(() => s.view.arrange()),
});

/** Draws frames with nothing changed, as a scene that moves on its own does. The GPU moves
 * everything, so a frame's CPU time stays flat. */
const still = (): Phase => ({
  name: 'still',
  order: { time: 0, bytes: 0 },
  run: (s) => s.steady(FRAMES, () => {}),
});

/** Queries dataset `data`'s rows, as an application's table or search does. It reads on the CPU,
 * and draws nothing. */
const query = (data: string, request: Query): Phase => ({
  name: 'query',
  order: { time: 1, bytes: 0 },
  run: (s) => s.once(() => s.data(data).query(request)),
});

/** Loses the device and measures until the views draw everything on a new one. */
const recover = (): Phase => ({
  name: 'recover',
  order: { time: 1, bytes: 1 },
  run: (s) => s.recover(),
});

/** A shot of every view side by side, at 16:9, with about the scenario's size in pixels. */
function shot(s: Stage) {
  const width = Math.round(Math.sqrt((s.size * 16) / 9) / 4) * 4;
  const height = Math.round((width * 9) / 16 / 2) * 2;
  const n = s.views.length;
  const views = s.views.map((view, i) => ({ view, region: [i / n, 0, 1 / n, 1] as const }));
  return new Shot([width, height], { views });
}

const image = (): Phase => ({
  name: 'image',
  order: { time: 1 },
  run: (s) => s.once(() => shot(s).image()),
});

const png = (): Phase => ({
  name: 'png',
  order: { time: 1 },
  run: async (s) => {
    const picture = await shot(s).image({ signal: AbortSignal.timeout(60_000) });
    return s.once(() => picture.encode('png'));
  },
});

/** Records 30 frames of video while the camera turns. Unless `moving`, the camera holds still, so
 * frames after the first need no new drawing. */
const video = (moving: boolean): Phase => ({
  name: moving ? 'video' : 'held',
  order: moving ? { time: 1 } : {},
  run: async (s) => {
    const start = s.view.camera as MapCamera;
    const cost = await s.once(async () => {
      const video = shot(s).video({ fps: 30, output: new WritableStream<Uint8Array>() });
      for (let i = 0; i < 30; i++) {
        if (moving)
          for (const v of s.views) v.camera = { ...start, bearing: start.bearing + 2 * i };
        await video.frame();
      }
      await video.finish();
    });
    if (cost.work.readbacks) throw new Error('WebCodecs video must stay on the GPU canvas');
    return cost;
  },
});

// Scenarios.

export const scenarios: Record<string, Scenario> = {
  start: {
    about: 'a first visit: latkit, the GPU, and pipelines made without a shader cache',
    unit: 'rows',
    sizes: [1e4],
    cold: true,
    build: (n) => ({ scene: dots('plane'), data: { d: make.scatter(n) } }),
    phases: [],
  },
  'start globe': {
    about: 'a first visit to a grid on the globe: lines, buses, and the globe compiled cold',
    unit: 'buses',
    sizes: [1e4],
    cold: true,
    build: (n) => ({
      scene: grid({ earth: { projection: 'globe' } }),
      data: { g: make.lattice(n) },
    }),
    phases: [],
  },
  'start labels': {
    about: 'a first visit to labeled points: the text pipelines compiled cold',
    unit: 'rows',
    sizes: [1e4],
    cold: true,
    build: (n) => ({
      scene: dots('plane', 'viridis', 'name'),
      data: { d: make.scatter(n, 1, true) },
    }),
    phases: [],
  },
  'start markers': {
    about: 'a first visit to every kind of marker: all built-in pipelines compiled cold',
    unit: 'rows',
    sizes: [1e4],
    cold: true,
    build: (n) => ({ scene: markers(0.6), data: { m: make.markers(n) } }),
    phases: [],
  },
  points: {
    about: 'vertices on a plane, colored through a colormap',
    unit: 'rows',
    sizes: REGIMES,
    build: (n) => ({ scene: dots('plane'), data: { d: make.scatter(n) } }),
    phases: [
      pan(),
      zoom(),
      revisit(),
      restyle(dots('plane', 'magma')),
      one('d', 'Point', 'v'),
      every('d', 'Point', 'v'),
      feed('d', 'Point', 'v'),
      ...pick(),
      hover(),
      select('d', 'Point'),
      query('d', {
        of: 'Point',
        filter: field('v').gt(0.9),
        sort: [[field('v'), 'descending']],
        limit: 100,
      }),
      append('d', 'Point', (i) => ({
        x: [((i * 37) % 100) / 100],
        y: [((i * 53) % 100) / 100],
        v: [0.5],
      })),
    ],
  },
  grid: {
    about: 'a lattice grid on the globe: buses, and the geodesic lines between them',
    unit: 'buses',
    sizes: REGIMES,
    build: (n) => ({
      scene: grid({ earth: { projection: 'globe' } }),
      data: { g: make.lattice(n) },
    }),
    phases: [
      pan(),
      zoom(),
      revisit(),
      one('g', 'Bus', 'load'),
      ...pick(),
      hover(),
      append('g', 'Bus', (i) => ({
        lon: [-170 + (340 * ((i * 37) % 100)) / 100],
        lat: [-60 + (120 * ((i * 53) % 100)) / 100],
        load: [0.5],
      })),
    ],
  },
  labels: {
    about: 'every vertex labeled: the texts in view found, set, and drawn',
    unit: 'rows',
    // From 10,000 rows on, more labels show than a frame sets texts for, so a frame's CPU time
    // stays at the text budget however many rows are labeled.
    sizes: [1e4, 1e6],
    build: (n) => ({
      scene: dots('plane', 'viridis', 'name'),
      data: { d: make.scatter(n, 1, true) },
    }),
    phases: [pan(), zoom()],
  },
  raised: {
    about: 'buses raised by load on a tilted globe: heights sorted on the GPU, depth tested',
    unit: 'buses',
    sizes: REGIMES,
    build: (n) => ({
      scene: raised,
      data: { g: make.lattice(n) },
      camera: { center: [0, 20], zoom: 2, pitch: 50, bearing: 0 },
    }),
    // A changed height sorts every raised row again on the GPU.
    phases: [pan(), one('g', 'Bus', 'load'), every('g', 'Bus', 'load'), ...pick()],
  },
  markers: {
    about: 'shapes, gauges, pies, icons, and a vector symbol, a fifth of the rows each',
    unit: 'rows',
    sizes: REGIMES,
    build: (n) => ({ scene: markers(0.6), data: { m: make.markers(n) } }),
    phases: [
      pan(),
      one('m', 'Symbol', 'v'),
      // Changing the symbol brightness updates a constant in its color expression.
      restyle(markers(0.3)),
      ...pick(),
      ...['Shape', 'Gauge', 'Pie', 'Icon', 'Symbol'].map((table) => alone(markers(0.3), table)),
    ],
  },
  comets: {
    about: 'comets flowing along every line of a grid, moved by the GPU each frame',
    unit: 'buses',
    sizes: REGIMES,
    moving: true,
    build: (n) => ({ scene: flowing, data: { g: make.lattice(n, true) } }),
    phases: [still(), pan(), one('g', 'Line', 'speed'), ...pick()],
  },
  joins: {
    about:
      'buses colored and sized by fields joined from another dataset, under a title and legend',
    unit: 'buses',
    sizes: REGIMES,
    build: (n) => ({
      scene: joined('viridis'),
      data: { g: make.lattice(n), w: make.weather(n) },
    }),
    phases: [
      pan(),
      one('w', 'Bus', 'load'),
      every('w', 'Bus', 'load'),
      feed('w', 'Bus', 'load'),
      // The legend's bar redraws in the new colormap.
      restyle(joined('magma')),
    ],
  },
  references: {
    about: 'lines colored by a field of the bus each starts at, read through its reference',
    unit: 'buses',
    sizes: REGIMES,
    build: (n) => ({ scene: referenced, data: { g: make.lattice(n) } }),
    // A bus written changes the lines that name it.
    phases: [pan(), one('g', 'Bus', 'load'), feed('g', 'Bus', 'load')],
  },
  along: {
    about: 'a lattice grid on a plane whose lines each carry a marker along them',
    unit: 'buses',
    sizes: REGIMES,
    build: (n) => ({ scene: marked, data: { g: make.lattice(n) } }),
    phases: [pan(), zoom(), ...pick()],
  },
  lanes: {
    about: 'edges by the thousand between the same sixteen pairs of vertices',
    unit: 'edges',
    sizes: [1e2, 1e5],
    build: (n) => ({
      scene: {
        space: 'plane',
        ease: 0,
        marks: [
          { edges: ['d', 'Link'], ends: ['from', 'to'] },
          { vertices: ['d', 'Point'], position: ['$x', '$y'] },
        ],
      },
      data: { d: make.lanes(n) },
    }),
    phases: [pan(), ...pick()],
  },
  areas: {
    about: 'polygons of 33 points on the mercator map, triangulated in jobs',
    unit: 'polygons',
    sizes: [1e2, 3e4],
    build: (n) => ({
      scene: {
        space: 'earth',
        ease: 0,
        marks: [
          {
            areas: ['m', 'Region'],
            geometry: 'rings',
            color: field('v').colormap('viridis').domain(0, 1),
          },
        ],
      },
      data: { m: make.polygons(n) },
    }),
    phases: [pan(), zoom(), one('m', 'Region', 'v'), ...pick()],
  },
  tiles: {
    about: 'vector tiles fetched from a local server as the camera needs them',
    unit: 'squares a tile',
    sizes: [16, 4096],
    fetches: true,
    build: (n) => ({
      scene: {
        space: 'earth',
        ease: 0,
        marks: [{ areas: ['t', 'cells'], color: '#4a7fb5' }],
      },
      data: {},
      tiles: { t: `${location.origin}/tiles/${n}/{z}/{x}/{y}.mvt` },
      camera: { center: [0, 20], zoom: 3, pitch: 0, bearing: 0 },
    }),
    phases: [pan(), zoom()],
  },
  layout: {
    about: 'nodes without positions in trees of 64 on a plane, laid out in ranks in a job',
    unit: 'nodes',
    sizes: [1e2, 1e4],
    build: (n) => ({ scene: laidOut, data: { d: make.trees(n) } }),
    phases: [pan(), edit(), arrange()],
  },
  traces: {
    about: 'a plot of traces 1,024 frames long, fed a frame every animation frame',
    unit: 'traces',
    sizes: [10, 1e4],
    build: (n) => ({ scene: plot, data: { t: make.traces(n, HISTORY) } }),
    // Narrowing uploads each trace's finer level, so its bytes grow with the traces.
    phases: [stream(), scrub(), narrow({ time: 0, bytes: 1 }), hover()],
  },
  phasors: {
    about: 'lines of [x, y] 4,000 frames long, each sample colored by its coordinate',
    unit: 'lines',
    sizes: [10, 1e3],
    build: (n) => ({ scene: phasor, data: { t: make.phasors(n, 4000) } }),
    phases: [sweep()],
  },
  history: {
    about: 'one trace with a long history: levels of detail',
    unit: 'frames',
    sizes: [1e3, 1e6],
    build: (n) => ({ scene: plot, data: { t: make.traces(1, n) } }),
    phases: [scrub(), narrow()],
  },
  transition: {
    about: 'every row moving to a new place at once, then one row a frame, easing over a second',
    unit: 'rows',
    sizes: REGIMES,
    build: (n) => ({ scene: { ...dots('plane'), ease: 1 }, data: { d: make.scatter(n) } }),
    // A row written eases alone: only its page of rows freezes, evaluates, and eases.
    phases: [move(), one('d', 'Point', 'v')],
  },
  views: {
    about: 'views of one GPU drawing one dataset: pages shared, not copied',
    unit: 'views',
    sizes: [1, 8],
    views: (n) => n,
    // A budget large enough that the views' shares of it fit the per-row data of eight views.
    // Each view keeps its own per-row data, so resident bytes grow with the views. The pages are
    // shared, so uploads do not.
    budget: { bytes: 1024 * 2 ** 20, uploadPerFrame: 32 * 2 ** 20 },
    load: { time: 1, bytes: 0, resident: 1 },
    build: () => ({ scene: grid('plane'), data: { g: make.lattice(1e5) } }),
    phases: [pan({ time: 1, bytes: 0 })],
  },
  budget: {
    about: 'a 16 MiB budget: paged tables fit, and nothing fails',
    unit: 'buses',
    sizes: [1e5, 2e6],
    budget: { bytes: 16 * 2 ** 20, uploadPerFrame: 4 * 2 ** 20 },
    load: { time: 1 },
    build: (n) => ({ scene: grid('plane'), data: { g: make.lattice(n) } }),
    phases: [pan(), zoom()],
  },
  shots: {
    about: 'pictures and video of two views of a 100,000-bus grid',
    unit: 'pixels',
    sizes: [960 * 540, 3840 * 2160],
    views: () => 2,
    build: () => ({ scene: grid('plane'), data: { g: make.lattice(1e5) } }),
    phases: [image(), png(), video(true), video(false)],
  },
  // Last, since a device that fails to come back stops the sweep.
  recovery: {
    about: 'a lost device: the views move to a new one and draw everything again',
    unit: 'buses',
    sizes: REGIMES,
    build: (n) => ({ scene: grid('plane'), data: { g: make.lattice(n) } }),
    phases: [recover()],
  },
};
