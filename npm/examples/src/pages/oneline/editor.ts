/** Edit a small two-voltage one-line on the same paper as the Hawaiʻi drawing. */
import { Data, field, symbol, units, type Row } from 'latkit';
import { choice, page } from '../../shell/page.js';
import { BUS_WIDTH, draw, empty, freeTap, nextId, starter, type Drawing } from './draft.js';
import { DEVICES, HIGH, INK, LOW, PAPER, TRANSFORMER } from './symbols.js';

const tools = {
  Move: 'move',
  'Connect buses': 'connect',
  'Place 69 kV bus': 69,
  'Place 138 kV bus': 138,
  'Attach generator': 'Generator',
  'Attach load': 'Load',
  'Attach capacitor': 'Capacitor',
  Erase: 'erase',
} as const;
const voltage = field('kv').colormap({
  kind: 'categorical',
  values: [69, 138],
  categories: ['69 kV', '138 kV'],
  colors: [LOW, HIGH],
});

export default page({
  settings: { tool: choice('Tool', tools, { section: 'Drafting' }) },
  async open({ view, canvas, actions, caption, detail, settings, signal }) {
    const data = new Data('substation');
    signal.addEventListener('abort', () => data.destroy(), { once: true });
    let sheet = empty;
    const history: Drawing[] = [];
    function guide() {
      const tool = settings.tool;
      if (!sheet.buses.length && typeof tool !== 'number')
        caption(
          'Choose a bus voltage in the Tool menu, then tap the sheet to place the first busbar.',
        );
      else if (tool === 'move')
        caption('Drag a busbar to move it. Drag a circuit near an end to reconnect it.');
      else if (tool === 'connect')
        caption('Drag between busbars. A change in voltage inserts a transformer.');
      else if (tool === 'erase')
        caption(
          'Select a circuit or symbol to erase it. Erasing a bus also removes its connections.',
        );
      else if (typeof tool === 'number')
        caption(`Click or tap the sheet to place a ${tool} kV busbar.`);
      else caption(`Select a busbar to attach a ${tool.toLowerCase()}.`);
      canvas.style.cursor = tool === 'move' ? '' : 'crosshair';
    }
    function show(next: Drawing) {
      draw(data, sheet, next);
      if (
        sheet.buses.length !== next.buses.length ||
        sheet.circuits.length !== next.circuits.length
      )
        detail(`${next.buses.length} buses · ${next.circuits.length} circuits`);
      const wasEmpty = !sheet.buses.length;
      sheet = next;
      if (wasEmpty !== !sheet.buses.length) guide();
    }
    function remember(previous: Drawing) {
      history.push(previous);
      if (history.length > 48) history.shift();
    }
    function edit(next: Drawing) {
      const previous = sheet;
      show(next);
      remember(previous);
    }
    show(starter);
    const diagram = await view(
      ({ tool }) => ({
        space: { plane: { grid: 'off', y: 'down' } },
        ease: 0,
        theme: { ...PAPER, edge: { halo: units(1.6), parallel: null }, focus: { dim: 1, glow: 3 } },
        controls: {
          gestures: {
            primary: tool === 'connect' ? 'connect' : 'pan',
            'shift+primary': tool === 'move' ? 'connect' : 'pan',
            secondary: 'none',
          },
        },
        marks: [
          {
            edges: data.table('Circuit'),
            ends: ['from', 'to'],
            bends: 'bends',
            meet: 'nearest',
            width: units(1.65, { atLeast: 0.9 }),
            blend: '$winding',
            markers: [
              {
                marker: symbol(TRANSFORMER, { stroke: units(1.6) }),
                at: '$winding',
                size: units(25, { atLeast: 12 }),
                visible: field('winding').gt(0),
              },
            ],
            pick: true,
          },
          {
            edges: data.table('Equipment'),
            ends: ['bus', 'terminal'],
            meet: 'nearest',
            color: INK,
            width: units(1.35, { atLeast: 0.8 }),
            pick: false,
          },
          {
            vertices: data.table('Bus'),
            position: ['$x', '$y'],
            marker: 'rectangle',
            size: [units(BUS_WIDTH), units(4.6, { atLeast: 3 })],
            color: voltage,
            legend: 'Nominal voltage',
            label: {
              text: '$number',
              place: 'bottom',
              offset: [units(-6), units(3)],
              size: { units: 15 },
            },
            drag: tool === 'move',
            pick: true,
          },
          {
            vertices: data.table('Equipment'),
            position: [field('x').of('bus').add(field('tap')), field('y').of('bus').add(23)],
            marker: symbol(DEVICES, {
              index: field('kind').match(
                [
                  ['Generator', 0],
                  ['Load', 1],
                ],
                2,
              ),
              stroke: units(1.5),
            }),
            radius: units(6.5, { atLeast: 3.6 }),
            color: INK,
            pick: true,
          },
        ],
      }),
      { label: 'Editable electrical one-line diagram' },
    );

    // Record a drag as one edit, however many pointer samples it produces.
    let grabbed: Drawing | undefined;
    diagram.on('drag', ({ phase, hit, position }) => {
      if (hit.row.table !== 'Bus') return;
      if (phase === 'start') grabbed = sheet;
      if (!grabbed) return;
      if (phase === 'cancel') {
        show(grabbed);
        grabbed = undefined;
        return;
      }
      const [x, y] = position;
      const bus = sheet.buses.find((b) => b.id === hit.row.id);
      if (bus && (bus.x !== x || bus.y !== y))
        show({ ...sheet, buses: sheet.buses.map((b) => (b === bus ? { ...b, x, y } : b)) });
      if (phase === 'end') {
        if (sheet !== grabbed) remember(grabbed);
        grabbed = undefined;
      }
    });
    diagram.on('connect', ({ from, to, edge }) => {
      if (from.row.table !== 'Bus' || to?.row.table !== 'Bus') return;
      const fixed = Number(from.row.id);
      const target = Number(to.row.id);
      const old = sheet.circuits.find((c) => c.id === edge?.id);
      if (old && (old.from === fixed ? old.to : old.from) === target) return;
      const parallels = sheet.circuits.filter(
        (c) => (c.from === fixed && c.to === target) || (c.from === target && c.to === fixed),
      );
      const lane = parallels.reduce((next, c) => Math.max(next, c.lane + 8), 0);
      const tap = freeTap(sheet, target);
      if (old) {
        const changed =
          old.from === fixed
            ? { ...old, to: target, end: tap, lane }
            : { ...old, from: target, start: tap, lane };
        edit({ ...sheet, circuits: sheet.circuits.map((c) => (c === old ? changed : c)) });
      } else {
        const added = {
          id: nextId(sheet.circuits),
          from: fixed,
          to: target,
          start: freeTap(sheet, fixed),
          end: tap,
          lane,
        };
        edit({ ...sheet, circuits: [...sheet.circuits, added] });
      }
    });

    function erase({ table, id }: Row) {
      edit({
        ...sheet,
        buses: sheet.buses.filter((b) => table !== 'Bus' || b.id !== id),
        circuits: sheet.circuits.filter(
          (c) =>
            !(
              (table === 'Circuit' && c.id === id) ||
              (table === 'Bus' && (c.from === id || c.to === id))
            ),
        ),
        equipment: sheet.equipment.filter(
          (d) => !((table === 'Equipment' && d.id === id) || (table === 'Bus' && d.bus === id)),
        ),
      });
      diagram.selection = [];
    }
    diagram.on('click', ({ hit: { row } }) => {
      const tool = settings.tool;
      if (tool === 'erase') erase(row);
      if (
        row.table === 'Bus' &&
        (tool === 'Generator' || tool === 'Load' || tool === 'Capacitor')
      ) {
        const bus = Number(row.id);
        edit({
          ...sheet,
          equipment: [
            ...sheet.equipment,
            { id: nextId(sheet.equipment), bus, kind: tool, tap: freeTap(sheet, bus) },
          ],
        });
      }
    });

    // Latkit click events identify rows. An empty-sheet placement uses the view's inverse projection.
    let press: PointerEvent | undefined;
    canvas.addEventListener(
      'pointerdown',
      (e) => {
        press = e.isPrimary && e.button === 0 && typeof settings.tool === 'number' ? e : undefined;
      },
      { signal },
    );
    canvas.addEventListener(
      'pointercancel',
      () => {
        press = undefined;
      },
      { signal },
    );
    canvas.addEventListener(
      'pointerup',
      (e) => {
        const down = press;
        press = undefined;
        const kv = settings.tool;
        if (
          typeof kv !== 'number' ||
          !down ||
          e.pointerId !== down.pointerId ||
          Math.hypot(e.clientX - down.clientX, e.clientY - down.clientY) > 4
        )
          return;
        const box = canvas.getBoundingClientRect(),
          p = diagram.position([e.clientX - box.left, e.clientY - box.top]);
        if (
          p &&
          !sheet.buses.some((b) => Math.abs(b.x - p[0]) < BUS_WIDTH && Math.abs(b.y - p[1]) < 5)
        )
          edit({
            ...sheet,
            buses: [...sheet.buses, { id: nextId(sheet.buses), x: p[0], y: p[1], kv }],
          });
      },
      { signal },
    );
    actions('Drafting', [
      {
        label: 'Undo',
        key: 'z',
        run() {
          const previous = history.pop();
          if (previous) show(previous);
        },
      },
      { label: 'Fit drawing', run: () => void diagram.fit() },
      {
        label: 'New drawing',
        run() {
          if (sheet.buses.length) edit(empty);
          diagram.selection = [];
        },
      },
      {
        label: 'Reset drawing',
        run() {
          if (sheet !== starter) edit(starter);
          diagram.selection = [];
          void diagram.fit();
        },
      },
    ]);
    return { change: guide };
  },
});
