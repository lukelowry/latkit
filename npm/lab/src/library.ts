import { Data, Patch, Tiles } from 'latkit';
import { choice, page, type Page } from './shell/page.ts';
import type { Picture } from './gallery/picture.ts';
import { scenarios, type Scenario } from './bench/scenarios.ts';

export interface Example {
  id: string;
  title: string;
  group: string;
  icon: string;
  tags?: string;
  load: () => Promise<Page>;
}

function scene(
  group: string,
  icon: string,
  id: string,
  title: string,
  source: () => Promise<{ default: Page }>,
  tags = '',
): Example {
  return { group, icon, id, title, tags, load: async () => (await source()).default };
}

type Draw = () => Picture | Promise<Picture>;
function picture(
  id: string,
  title: string,
  source: () => Promise<{ default: Draw }>,
  group = 'Gallery',
  icon = 'picture',
): Example {
  return scene(group, icon, id, title, async () => {
    const { default: draw } = await source();
    return {
      default: page({
        async open({ view, signal }) {
          const { scene, camera, fit, sources = [] } = await draw();
          const release = () => sources.forEach((d) => d.destroy());
          if (signal.aborted) return release();
          signal.addEventListener('abort', release, { once: true });
          const v = await view(() => scene, { camera, sources });
          if (!camera && fit) await v.fit(fit, { signal });
        },
      }),
    };
  });
}

function workload(s: Scenario) {
  const sizes = Object.fromEntries(s.sizes.map((n) => [n.toLocaleString() + ' ' + s.unit, n]));
  return page({
    settings: { size: choice('Workload', sizes, { reopens: true }) },
    async open(c) {
      const { data, tiles, scene, camera } = s.build(c.settings.size);
      const datasets = Object.entries(data).map(([name, write]) =>
        new Data(name).apply(write(new Patch())),
      );
      c.signal.addEventListener('abort', () => datasets.forEach((d) => d.destroy()));
      const sources = [
        ...datasets,
        ...Object.entries(tiles ?? {}).map(([name, url]) => new Tiles(name, url)),
      ];
      await c.view(() => scene, { sources, camera });
      c.detail(c.settings.size.toLocaleString() + ' ' + s.unit);
      c.caption(s.about + '.');
      const span = datasets[0]?.describe().span;
      if (span) c.timeline({ span });
    },
  });
}
const workloads = {
  points: 'Points',
  grid: 'Grid',
  labels: 'Labels',
  raised: 'Elevation',
  markers: 'Markers',
  comets: 'Comets',
  joins: 'Joins',
  references: 'References',
  along: 'Stroke markers',
  lanes: 'Parallel lanes',
  areas: 'Areas',
  tiles: 'Vector tiles',
  traces: 'Traces',
  phasors: 'Phasors',
  history: 'History',
  transition: 'Transition',
  budget: 'GPU budget',
};
export const library: Example[] = [
  scene(
    'Signals',
    'wave',
    'harmonics',
    'Harmonic field',
    () => import('./pages/harmonics.ts'),
    'paired traces coordinate time samples domains playhead',
  ),
  scene(
    'Signals',
    'chaos',
    'chaos',
    'Phase space',
    () => import('./pages/chaos.ts'),
    'lorenz pendulum attractor',
  ),
  scene(
    'Signals',
    'signal',
    'telemetry',
    'Live telemetry',
    () => import('./pages/telemetry.ts'),
    'stream archive OPFS tiles sweep replay',
  ),
  picture('voltage', 'Voltage dip', () => import('./gallery/voltage.ts'), 'Signals', 'pulse'),
  picture('steps', 'Step response', () => import('./gallery/step-response.ts'), 'Signals', 'step'),
  scene(
    'Networks',
    'tree',
    'layout',
    'Graph layout',
    () => import('./pages/layout.ts'),
    'layered stress arrange',
  ),
  scene(
    'Networks',
    'globe',
    'grids',
    'Power grids',
    () => import('./pages/grids/index.ts'),
    'earth globe map tiles mercator',
  ),
  scene('Networks', 'circuit', 'oneline', 'One-line', () => import('./pages/oneline/index.ts')),
  scene(
    'Networks',
    'edit',
    'editor',
    'Network editor',
    () => import('./pages/oneline/editor.ts'),
    'connect drag undo',
  ),
  scene(
    'Drawing',
    'markers',
    'glyphs',
    'Marker lab',
    () => import('./pages/glyphs.ts'),
    'icons symbols gauges pie',
  ),
  scene('Drawing', 'orbit', 'orbits', 'Orbits', () => import('./pages/orbits.ts')),
  scene('Drawing', 'mesh', 'bunny', 'Soft body', () => import('./pages/bunny/index.ts'), 'bunny'),
  picture('hawaii', 'Hawaiʻi one-line', () => import('./gallery/hawaii.ts')),
  picture('three-bus', 'Three buses', () => import('./gallery/three-bus.ts')),
  picture('helios', 'Concentric grid', () => import('./gallery/helios.ts')),
  picture('torus', 'Torus knot', () => import('./gallery/torus.ts')),
  picture('terrain', 'Terrain mesh', () => import('./gallery/terrain.ts')),
  picture('clifford', 'Clifford attractor', () => import('./gallery/clifford.ts')),
  picture('seeds', 'Point spiral', () => import('./gallery/seeds.ts')),
  picture('currents', 'Streamlines', () => import('./gallery/currents.ts')),
  picture('tides', 'Nested contours', () => import('./gallery/tides.ts')),
  ...Object.entries(workloads).map(([name, title]) =>
    scene(
      'Workloads',
      'layers',
      'load-' + name,
      title,
      () => Promise.resolve({ default: workload(scenarios[name]!) }),
      scenarios[name]!.about,
    ),
  ),
];
