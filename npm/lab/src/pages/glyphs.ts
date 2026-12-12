import { Data, field, icon, symbol, units, elapsed, type Marker } from 'latkit';
import { choice, toggle, range, page } from '../shell/page.ts';
import { choiceMap, palette } from './palette.ts';
export default page({
  settings: {
    style: choice(
      'Marker',
      {
        Ellipse: 'ellipse',
        Rectangle: 'rectangle',
        Rounded: 'rounded',
        Diamond: 'diamond',
        Block: 'block',
        Gauge: 'gauge',
        Pie: 'pie',
        'SVG symbol': 'symbol',
        'Bitmap icon': 'icon',
        None: 'none',
      },
      { value: 'gauge' },
    ),
    scale: range('Radius', { min: 4, max: 32, step: 1, value: 16, format: (x) => x + ' px' }),
    map: choiceMap(),
    label: toggle('Value labels', { value: true }),
    halo: toggle('Glow'),
    spin: toggle('Animate bearing'),
    units: toggle('Use position units'),
  },
  async open(c) {
    const data = new Data('glyphs').set('Site', {
      x: Array.from({ length: 60 }, (_, i) => i % 10),
      y: Array.from({ length: 60 }, (_, i) => 5 - ((i / 10) | 0)),
      v: Array.from({ length: 60 }, (_, i) => (1 + i) / 61),
    });
    c.signal.addEventListener('abort', () => data.destroy());
    const path = 'M 0 -1 L 0.25 -0.25 L 1 0 L 0.25 0.25 L 0 1 L -0.25 0.25 L -1 0 L -0.25 -0.25 Z';
    const rgba = new Uint8ClampedArray(16 * 16 * 4);
    for (let i = 0; i < 256; i++)
      rgba.set(
        [
          60,
          170 + (i % 16) * 4,
          207,
          Math.abs((i % 16) - 7.5) + Math.abs((i >> 4) - 7.5) < 8 ? 255 : 0,
        ],
        i * 4,
      );
    const kinds: Record<typeof c.settings.style, Marker> = {
      ellipse: 'ellipse',
      rectangle: 'rectangle',
      rounded: 'rounded',
      diamond: 'diamond',
      block: 'block',
      none: 'none',
      gauge: { gauge: { fill: '$v', shape: 'rounded' } },
      pie: {
        pie: {
          slices: ['$v', field('v').neg().add(1)],
          colors: ['#83e3c5', '#57628d'],
          hole: 0.46,
        },
      },
      symbol: symbol(path),
      icon: icon([{ width: 16, height: 16, data: rgba }], 0),
    };
    await c.view((s) => ({
      space: 'plane',
      theme: { base: 'dark', background: '#0c1219', padding: 50 },
      marks: [
        {
          vertices: data.table('Site'),
          position: ['$x', '$y'],
          marker: kinds[s.style],
          color: field('v').colormap(palette(s.map)).domain(0, 1),
          radius: s.units ? units(s.scale / 55) : s.scale,
          bearing: s.spin ? elapsed().mul(30) : 0,
          ...(s.label ? { label: { text: '$v', precision: 2 } } : {}),
          ...(s.halo ? { glow: { radius: 9, opacity: 0.6 } } : {}),
        },
      ],
    }));
    c.caption('Zoom to compare screen and position units.');
  },
});
