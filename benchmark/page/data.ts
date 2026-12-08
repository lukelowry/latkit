/**
 * The scenarios' data, made before anything is measured. It is deterministic, so every run counts
 * the same work, and linear in size. Each function returns a `Write` that only hands latkit the
 * arrays.
 */
import { reference, type Fields, type Values } from 'latkit';
import { congruential } from '../../npm/examples/src/random.ts';
import type { Write } from './stage.ts';

/** Samples per second on the time axis. */
const RATE = 60;

/** `n` points in the unit square, each with a value, and a name when `named`. */
export function scatter(n: number, seed = 1, named = false): Write {
  const next = congruential(seed);
  const [x, y, v] = [new Float64Array(n), new Float64Array(n), new Float32Array(n)];
  for (let i = 0; i < n; i++) [x[i], y[i], v[i]] = [next(), next(), next()];
  const fields: Record<string, Values> = { x, y, v };
  if (named) fields.name = Array.from({ length: n }, (_, i) => `P${i}`);
  return (p) => p.set('Point', { count: n }, fields);
}

/** The side of the square lattice of about `n` buses. */
const sideOf = (n: number) => Math.max(2, Math.round(Math.sqrt(n)));

/** About `n` buses in a square lattice over most of the globe, each joined by a line to its
 * neighbours in the next column and the next row. It has a grid's shape at any size. With `speeds`,
 * each line has a `speed` for comets, from -1 to 1. */
export function lattice(n: number, speeds = false): Write {
  const side = sideOf(n);
  const count = side * side;
  const [lon, lat, load] = [
    new Float64Array(count),
    new Float64Array(count),
    new Float32Array(count),
  ];
  for (let i = 0; i < count; i++) {
    lon[i] = -170 + (340 * (i % side)) / (side - 1);
    lat[i] = -75 + (150 * Math.floor(i / side)) / (side - 1);
    load[i] = Math.hypot(lon[i]! / 170, lat[i]! / 75) / Math.SQRT2;
  }
  const lines = 2 * side * (side - 1);
  const [from, to] = [new Uint32Array(lines), new Uint32Array(lines)];
  let e = 0;
  for (let i = 0; i < count; i++) {
    if (i % side < side - 1) {
      from[e] = i;
      to[e++] = i + 1;
    }
    if (i + side < count) {
      from[e] = i;
      to[e++] = i + side;
    }
  }
  const fields: Fields = {
    from: reference('Bus', from),
    to: reference('Bus', to),
    ...(speeds && {
      speed: Float32Array.from({ length: lines }, (_, e) => ((e % 21) - 10) / 10),
    }),
  };
  return (p) => p.set('Bus', { count }, { lon, lat, load }).set('Line', { count: lines }, fields);
}

/** A value for each bus of `lattice(n)`, by the same row ids: its `load`, from 0 to 1, and its
 * `size`, a radius from 2 to 6 pixels. */
export function weather(n: number): Write {
  const side = sideOf(n);
  const count = side * side;
  const load = Float32Array.from({ length: count }, (_, i) => ((i * 7919) % 1000) / 1000);
  const size = Float32Array.from(load, (v) => 2 + 4 * v);
  return (p) => p.set('Bus', { count }, { load, size });
}

/** `n` points in the unit square, a fifth in each of the tables `Shape`, `Gauge`, `Pie`, `Icon`,
 * and `Symbol`, each with values `v` and `w` from 0 to 1. */
export function markers(n: number): Write {
  const tables = ['Shape', 'Gauge', 'Pie', 'Icon', 'Symbol'];
  const count = Math.max(1, Math.round(n / tables.length));
  const next = congruential(7);
  const each = tables.map((table) => {
    const [x, y, v, w] = [
      new Float64Array(count),
      new Float64Array(count),
      new Float32Array(count),
      new Float32Array(count),
    ];
    for (let i = 0; i < count; i++) [x[i], y[i], v[i], w[i]] = [next(), next(), next(), next()];
    return [table, { x, y, v, w }] as const;
  });
  return (p) => {
    for (const [table, fields] of each) p.set(table, { count }, fields);
    return p;
  };
}

/** `n` edges among 16 vertices on a ring, each joining a vertex to the next, so each pair has about
 * `n / 16` parallel edges drawn as lanes. */
export function lanes(n: number): Write {
  const k = 16;
  const x = Float64Array.from({ length: k }, (_, i) => Math.cos((2 * Math.PI * i) / k));
  const y = Float64Array.from({ length: k }, (_, i) => Math.sin((2 * Math.PI * i) / k));
  const from = Uint32Array.from({ length: n }, (_, e) => e % k);
  const to = Uint32Array.from({ length: n }, (_, e) => (e + 1) % k);
  return (p) =>
    p
      .set('Point', { count: k }, { x, y, v: new Float32Array(k) })
      .set('Link', { count: n }, { from: reference('Point', from), to: reference('Point', to) });
}

/** `n` regular polygons of `sides` sides (32 by default) in a grid over the Mercator world, each
 * with a value. */
export function polygons(n: number, sides = 32): Write {
  const across = Math.ceil(Math.sqrt(2 * n));
  const [w, h] = [340 / across, 140 / Math.ceil(n / across)];
  const r = 0.4 * Math.min(w, h);
  const rings = new Array<[number, number][][]>(n);
  const v = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    const [cx, cy] = [-170 + ((i % across) + 0.5) * w, -70 + (Math.floor(i / across) + 0.5) * h];
    const ring = Array.from({ length: sides + 1 }, (_, k): [number, number] => {
      const a = (2 * Math.PI * (k % sides)) / sides;
      return [cx + r * Math.cos(a), cy + r * Math.sin(a)];
    });
    rings[i] = [ring];
    v[i] = (i % 97) / 97;
  }
  return (p) => p.set('Region', { count: n }, { rings, v });
}

/** `n` named nodes without positions in binary trees of 64, each linked to its two children. */
export function trees(n: number): Write {
  const name = Array.from({ length: n }, (_, i) => `Node ${i}`);
  const children = Array.from({ length: n }, (_, i) => i).filter((i) => i % 64 !== 0);
  const [from, to] = [new Uint32Array(children.length), new Uint32Array(children.length)];
  children.forEach((i, e) => {
    const k = i % 64;
    from[e] = i - k + ((k - 1) >> 1);
    to[e] = i;
  });
  return (p) =>
    p
      .set('Node', { count: n }, { name })
      .set(
        'Link',
        { count: children.length },
        { from: reference('Node', from), to: reference('Node', to) },
      );
}

const wave = (r: number, f: number) => Math.sin(r * 0.37 + f * 0.05) + (r % 10) * 0.2;

/** `rows` traces of `frames` samples at `RATE` samples per second, each a different wave. */
export function traces(rows: number, frames: number): Write {
  const at = Float64Array.from({ length: frames }, (_, f) => f / RATE);
  const all = new Float32Array(rows * frames);
  for (let f = 0; f < frames; f++) for (let r = 0; r < rows; r++) all[f * rows + r] = wave(r, f);
  const k = Float32Array.from({ length: rows }, (_, r) => r);
  return (p) => {
    p.axis('time', 's').set('Signal', { count: rows }, { k });
    if (frames) p.append('Signal', at, { v: all });
    return p;
  };
}

/** `rows` phasors of `frames` samples at `RATE` samples per second, `re` and `im`, each turning at
 * its own rate as it shrinks. */
export function phasors(rows: number, frames: number): Write {
  const at = Float64Array.from({ length: frames }, (_, f) => f / RATE);
  const [re, im] = [new Float32Array(rows * frames), new Float32Array(rows * frames)];
  for (let f = 0; f < frames; f++)
    for (let r = 0; r < rows; r++) {
      const radius = 1 - (0.5 * f) / frames;
      const angle = r + f * (0.01 + r * 1e-5);
      re[f * rows + r] = radius * Math.cos(angle);
      im[f * rows + r] = radius * Math.sin(angle);
    }
  const k = Float32Array.from({ length: rows }, (_, r) => r);
  return (p) =>
    p.axis('time', 's').set('Signal', { count: rows }, { k }).append('Signal', at, { re, im });
}

/** `count` patches, each appending the next sample from frame `from` on and forgetting samples more
 * than `history` frames behind. */
export function feed(rows: number, from: number, count: number, history: number): Write[] {
  return Array.from({ length: count }, (_, i): Write => {
    const f = from + i;
    const v = Float32Array.from({ length: rows }, (_, r) => wave(r, f));
    return (p) => p.append('Signal', f / RATE, { v }).forget((f - history) / RATE);
  });
}
