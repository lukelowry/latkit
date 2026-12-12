import { Data, field, when, selected, related, reference } from 'latkit';
import { choice, toggle, page } from '../shell/page.ts';
import { choiceMap, palette } from './palette.ts';
export default page({
  settings: {
    layout: choice('Layout', { Layered: 'layered', Stress: 'stress' }),
    flow: toggle('Flow', { value: true }),
    labels: toggle('Labels', { value: true }),
    markers: toggle('Midpoint markers'),
    dash: toggle('Dashed paths'),
    color: choiceMap(),
  },
  async open(c) {
    const n = 31,
      ids = Array.from({ length: n }, (_, i) => i + 1);
    const d = new Data('tree')
      .replace('Node', ids, { name: ids.map((i) => 'N' + i), value: ids.map((i) => i / n) })
      .replace('Link', ids.slice(1), {
        from: reference(
          'Node',
          ids.slice(1).map((i) => i >> 1),
        ),
        to: reference('Node', ids.slice(1)),
      });
    c.signal.addEventListener('abort', () => d.destroy());
    const v = await c.view((s) => ({
      space: 'plane',
      layout: s.layout,
      theme: { base: 'dark', background: '#0c1219', padding: 38 },
      marks: [
        {
          edges: d.table('Link'),
          ends: ['from', 'to'],
          color: when(related()).then('#ffffff').otherwise('#6692ac'),
          width: 1.6,
          dash: s.dash,
          flow: s.flow ? 35 : 0,
          markers: s.markers ? [{ marker: 'diamond', at: 0.5, size: 6 }] : [],
        },
        {
          vertices: d.table('Node'),
          radius: when(selected()).then(14).otherwise(8),
          color: field('value').colormap(palette(s.color)),
          ...(s.labels ? { label: { text: '$name' } } : {}),
        },
      ],
    }));
    const snap = d.snapshot();
    c.signal.addEventListener('abort', () => snap.destroy());
    c.actions('Graph', [
      {
        label: 'Shuffle values',
        run: () => d.set('Node', ids, { value: ids.map(() => Math.random()) }),
      },
      { label: 'Restore', run: () => d.restore(snap) },
      {
        label: 'Arrange all',
        run: async () => {
          const p = await v.arrange('all');
          for (const patch of p) d.apply(patch);
          await v.fit();
        },
      },
    ]);
    c.detail('31 nodes / 30 directed links');
    return {
      change(_, key) {
        if (key === 'layout')
          return () => {
            void v.fit().catch(c.fail);
          };
      },
    };
  },
});
