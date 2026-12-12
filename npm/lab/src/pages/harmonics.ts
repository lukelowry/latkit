import {
  Data,
  field,
  coordinate,
  hovered,
  selected,
  when,
  type Theme,
  type Camera,
  type Trace,
  type Vertices,
} from 'latkit';
import { choice, toggle, range, page } from '../shell/page.ts';
import { choiceMap, palette } from './palette.ts';
const theme: Theme = {
  base: 'dark',
  background: '#0c1219',
  text: { size: 11, color: '#96aaba', halo: 0 },
  grid: { color: '#23303d' },
  plot: { playhead: '#e3f6ff' },
  focus: { dim: 0.17 },
};
export default page({
  settings: {
    wave: choice(
      'Waveform',
      { 'Figure eight': 2, Trefoil: 3, 'Five lobes': 5, 'Seven lobes': 7 },
      { reopens: true },
    ),
    count: choice(
      'Channels',
      { 8: 8, 24: 24, 48: 48, 128: 128, 512: 512 },
      { value: 48, reopens: true },
    ),
    samples: choice(
      'Samples',
      { 301: 301, '1,201': 1201, '4,801': 4801 },
      { value: 1201, reopens: true },
    ),
    width: range('Stroke', {
      min: 0.25,
      max: 4,
      step: 0.25,
      value: 1.25,
      format: (x) => x + ' px',
    }),
    map: choiceMap(),
    by: choice('Color by', {
      Channel: 'channel',
      Time: 'time',
      Amplitude: 'amp',
      'Shared range': 'all',
    }),
    axes: choice(
      'Axes',
      { 'X and Y': 'xy', 'Time on X': 'ty', 'Time on Y': 'xt' },
      { reopens: true },
    ),
    trail: toggle('Hide future samples'),
    points: toggle('Show current values', { value: true, applies: (s) => s.axes === 'xy' }),
    grid: toggle('Grid lines', { value: true }),
  },
  async open(c) {
    const { count: n, samples: k, wave, axes } = c.settings;
    const t = Float64Array.from({ length: k }, (_, i) => (12 * i) / (k - 1));
    const x = new Float32Array(n * k),
      y = new Float32Array(x.length),
      amp = new Float32Array(x.length);
    for (let i = 0; i < k; i++)
      for (let j = 0; j < n; j++) {
        const p = j / (n - 1) - 0.5,
          u = (Math.PI * 2 * i) / (k - 1),
          a = u + 0.7 * p,
          index = i * n + j;
        x[index] = 1.32 * Math.cos(a) + 0.27 * Math.cos(3 * a + 1.5 * p) + p * 0.21;
        y[index] = 0.84 * Math.sin(wave * u + p * 2.5) + 0.22 * Math.cos(3 * a - 3 * p);
        amp[index] = Math.hypot(x[index]!, y[index]!);
      }
    const d = new Data('wave').axis('time', 's').replace(
      'Channel',
      Array.from({ length: n }, (_, i) => i + 1),
      {
        name: Array.from({ length: n }, (_, i) => 'Channel ' + (i + 1)),
        index: Float64Array.from({ length: n }, (_, i) => i),
      },
    );
    d.append('Channel', t, { x, y, amp });
    c.signal.addEventListener('abort', () => d.destroy());
    const lines = d.table('Channel');
    const mark = (s: typeof c.settings, trace: Trace) => {
      const colors = palette(s.map);
      const v = s.by === 'time' ? coordinate() : s.by === 'channel' ? field('index') : field('amp');
      return {
        lines,
        trace,
        color:
          s.by === 'all'
            ? v.colormap(colors).domain('all')
            : s.by === 'channel'
              ? v.colormap(colors).domain(0, n - 1)
              : v.colormap(colors),
        width: when(selected().or(hovered())).then(3.5).otherwise(s.width),
      };
    };
    const pair: Trace =
      axes === 'xy' ? ['x', 'y'] : axes === 'ty' ? [coordinate(), 'y'] : ['x', coordinate()];
    const camera: Camera = {
      x: axes === 'ty' ? [0, 12] : [-1.94, 1.94],
      y: axes === 'xt' ? [0, 12] : [-1.24, 1.24],
    };
    const top = await c.view(
      (s) => ({
        space: {
          plot: {
            ahead: !s.trail,
            x: { grid: s.grid, unit: axes === 'ty' ? ' s' : '' },
            y: { grid: s.grid, unit: axes === 'xt' ? ' s' : '' },
          },
        },
        theme,
        ease: 0,
        marks: [
          mark(s, pair),
          ...(s.points && axes === 'xy'
            ? [
                {
                  vertices: lines,
                  position: ['$x', '$y'],
                  color: '#ecffff',
                  radius: 2,
                  ring: '#24405a',
                } satisfies Vertices,
              ]
            : []),
        ],
      }),
      { region: [0, 0, 1, 0.72], camera, label: 'Phase portrait' },
    );
    const bot = await c.view(
      (s) => ({
        space: { plot: { x: { unit: ' s', grid: s.grid }, y: { grid: s.grid }, ahead: !s.trail } },
        theme: { ...theme, background: '#101821' },
        ease: 0,
        marks: [{ ...mark(s, 'y'), width: Math.min(s.width, 1) }],
      }),
      {
        region: [0, 0.72, 1, 0.28],
        camera: { x: [0, 12], y: [-1.24, 1.24] },
        label: 'Time series',
      },
    );
    c.link(top, bot);
    c.timeline({ span: [0, 12], rates: [1, 0.25, 0.5, 2, 4, -1] });
    c.detail(n.toLocaleString() + ' channels / ' + (n * k).toLocaleString() + ' samples');
    c.caption('Hover to trace a channel. Click the lower plot to seek.');
    function legend(s: typeof c.settings) {
      const labels: [string, string, string] =
        s.by === 'channel'
          ? ['Channels', '1', String(n)]
          : s.by === 'time'
            ? ['Time', '0 s', '12 s']
            : ['Amplitude', 'Low', 'High'];
      c.scale(...labels, palette(s.map));
    }
    legend(c.settings);
    return {
      change(s, k) {
        if (k === 'by' || k === 'map') legend(s);
      },
    };
  },
});
