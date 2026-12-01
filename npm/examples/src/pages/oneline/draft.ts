/** The editable drawing. Coordinates, bus taps, and routing clearances are in paper units. */
import { Data, Patch, reference, type Fields } from 'latkit';

interface Bus {
  id: number;
  x: number;
  y: number;
  kv: 69 | 138;
}
interface Circuit {
  id: number;
  from: number;
  to: number;
  start: number;
  end: number;
  lane: number;
}
type Device = 'Generator' | 'Load' | 'Capacitor';
interface Equipment {
  id: number;
  bus: number;
  kind: Device;
  tap: number;
}
export interface Drawing {
  buses: Bus[];
  circuits: Circuit[];
  equipment: Equipment[];
}

export const BUS_WIDTH = 116;
const bus = (id: number, x: number, y: number, kv: Bus['kv'] = 69): Bus => ({ id, x, y, kv });
const circuit = (
  id: number,
  from: number,
  to: number,
  start: number,
  end: number,
  lane = 0,
): Circuit => ({ id, from, to, start, end, lane });
const device = (id: number, bus: number, kind: Device, tap: number): Equipment => ({
  id,
  bus,
  kind,
  tap,
});

export const starter: Drawing = {
  buses: [
    bus(1, 0, 0, 138),
    bus(5, 200, 0, 138),
    bus(9, 405, -34, 138),
    bus(2, 0, 128),
    bus(6, 190, 152),
    bus(10, 405, 96),
    bus(7, 330, 244),
    bus(8, 93, 264),
  ],
  circuits: [
    circuit(1, 1, 5, 32, -30, 9),
    circuit(2, 1, 5, 42, -40),
    circuit(3, 5, 9, 38, -40),
    circuit(4, 1, 2, -46, -46),
    circuit(5, 1, 2, -30, -30),
    circuit(6, 5, 6, -24, -14),
    circuit(7, 9, 10, -38, -38),
    circuit(8, 2, 6, 42, -38),
    circuit(9, 6, 7, 42, -42),
    circuit(10, 10, 7, 10, 40),
    circuit(11, 2, 8, -44, -28),
    circuit(12, 8, 7, 38, -28),
  ],
  equipment: [
    device(1, 1, 'Generator', 18),
    device(2, 1, 'Generator', 36),
    device(3, 5, 'Generator', 22),
    device(4, 2, 'Load', 25),
    device(5, 6, 'Load', 20),
    device(6, 10, 'Load', 32),
    device(7, 7, 'Capacitor', 20),
    device(8, 8, 'Load', 18),
    device(9, 8, 'Generator', 42),
  ],
};
export const empty: Drawing = { buses: [], circuits: [], equipment: [] };

export function nextId(rows: { id: number }[]): number {
  return rows.reduce((max, row) => Math.max(max, row.id), 0) + 1;
}

/** New taps use an unoccupied part of the bar. Parallel circuits also get separate routing lanes. */
export function freeTap(drawing: Drawing, bus: number): number {
  const used = drawing.equipment.filter((d) => d.bus === bus).map((d) => d.tap);
  for (const c of drawing.circuits) {
    if (c.from === bus) used.push(c.start);
    if (c.to === bus) used.push(c.end);
  }
  const gaps = [-BUS_WIDTH / 2, ...used.sort((a, b) => a - b), BUS_WIDTH / 2];
  let widest = 1;
  for (let i = 2; i < gaps.length; i++)
    if (gaps[i]! - gaps[i - 1]! > gaps[widest]! - gaps[widest - 1]!) widest = i;
  return (gaps[widest]! + gaps[widest - 1]!) / 2;
}

/** Bend square to both busbars. Place a transformer on the longer vertical leg, clear of the elbow. */
function route(c: Circuit, a: Bus, b: Bus): Fields {
  const x1 = a.x + c.start;
  const x2 = b.x + c.end;
  const vertical = x1 === x2 && a.y !== b.y;
  // One tap point keeps a vertical branch on its own port without a zero-length segment.
  const track = vertical
    ? a.y + (b.y - a.y) / 4
    : Math.abs(a.y - b.y) < 55
      ? Math.min(a.y, b.y) - 34 - c.lane
      : (a.y + b.y) / 2 + c.lane;
  const bends = vertical
    ? [[x1, track]]
    : [
        [x1, track],
        [x2, track],
      ];
  // Latkit measures a bent edge from bus center to bus center. The visible legs stop
  // at the taps. Convert the chosen point on a leg to that authored distance.
  const first = Math.hypot(c.start, a.y - track);
  const last = Math.hypot(c.end, b.y - track);
  const length = first + Math.abs(x1 - x2) + last;
  const onLast = vertical ? 1 / 3 : 0.5;
  const at =
    !vertical && Math.abs(a.y - track) > Math.abs(b.y - track)
      ? first / (2 * length)
      : 1 - ((1 - onLast) * last) / length;
  return {
    bends: [bends],
    winding: [a.kv === b.kv ? 0 : at],
  };
}

/** Write one atomic patch. Dragging a bus only writes its position and the routes that end on it.
 * Equipment positions are expressions of the bus reference and follow on the GPU. */
export function draw(data: Data, before: Drawing, after: Drawing): void {
  const patch = new Patch();
  const moved = new Set<number>();
  function sync<T extends { id: number }>(
    table: string,
    old: T[],
    rows: T[],
    fields: (row: T, previous?: T) => Fields,
    dirty: (r: T) => boolean = () => false,
  ) {
    const previous = new Map(old.map((r) => [r.id, r]));
    for (const row of rows) {
      const prior = previous.get(row.id);
      if (prior !== row || dirty(row)) patch.set(table, [row.id], fields(row, prior));
      previous.delete(row.id);
    }
    if (previous.size) patch.remove(table, [...previous.keys()]);
  }
  if (after.buses !== before.buses)
    sync('Bus', before.buses, after.buses, (bus, prior) => {
      moved.add(bus.id);
      return {
        x: [bus.x],
        y: [bus.y],
        ...(prior?.kv === bus.kv ? {} : { number: [bus.id], kv: [bus.kv] }),
      };
    });
  if (after.circuits !== before.circuits || moved.size) {
    const buses = new Map(after.buses.map((bus) => [bus.id, bus]));
    sync(
      'Circuit',
      before.circuits,
      after.circuits,
      (c, prior) => ({
        ...route(c, buses.get(c.from)!, buses.get(c.to)!),
        ...(prior?.from === c.from ? {} : { from: reference('Bus', [c.from]) }),
        ...(prior?.to === c.to ? {} : { to: reference('Bus', [c.to]) }),
      }),
      (c) => moved.has(c.from) || moved.has(c.to),
    );
  }
  if (after.equipment !== before.equipment)
    sync('Equipment', before.equipment, after.equipment, (d) => ({
      bus: reference('Bus', [d.bus]),
      terminal: reference('Equipment', [d.id]),
      kind: [d.kind],
      tap: [d.tap],
    }));
  data.apply(patch);
}
