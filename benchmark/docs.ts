/**
 * Writes the documentation's performance table, docs/_static/performance.csv, from a committed
 * times baseline. Each row is a scenario at the largest size it ran: its `load` time, the slowest
 * CPU and GPU frame times among its moving phases, and its slowest pick or hover.
 *
 *   node benchmark/docs.ts [baselines/MACHINE.json]
 *
 * Without an argument it reads the last machine baseline in sorted file name order.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { TimeBaseline } from './judge.ts';
import { scenarios } from '../npm/lab/src/bench/scenarios.ts';

/** One size's phases of a scenario, each with its times. */
type Phases = TimeBaseline['times'][string][number];

const here = path.dirname(fileURLToPath(import.meta.url));
const baselines = path.join(here, 'baselines');
const file =
  process.argv[2] ??
  path.join(
    baselines,
    fs
      .readdirSync(baselines)
      .filter((f) => f.endsWith('.json') && f !== 'work.json')
      .sort()
      .at(-1)!,
  );
const baseline = JSON.parse(fs.readFileSync(file, 'utf8')) as TimeBaseline;

/** Phases that act every frame while the view moves or plays. */
const MOVING = ['pan', 'zoom', 'move', 'scrub', 'narrow', 'stream', 'still', 'sweep'];
/** Phases that answer the pointer. */
const PICKING = ['pick', 'hover'];

const ms = (v: number) => (v >= 100 ? Math.round(v).toLocaleString('en-US') : v.toFixed(1));
const most = (phases: Phases, names: string[], of: (m: Phases[string]) => number) => {
  const found = names.filter((n) => phases[n]).map((n) => of(phases[n]!));
  return found.length ? ms(Math.max(...found)) : '';
};
const quote = (cell: string) => (/[",]/.test(cell) ? `"${cell.replaceAll('"', '""')}"` : cell);

const rows = [['Scenario', 'Largest', 'Open (ms)', 'Frame (ms)', 'GPU (ms)', 'Pick (ms)']];
const actions = [
  'first pick',
  'query',
  'query ids',
  'recover',
  'image',
  'png',
  'first video',
  'video',
  'held',
];
const operations = [['Scenario', 'Operation', 'Time (ms)']];
// In the scenarios' order, whatever order the baseline recorded them in.
for (const [name, scenario] of Object.entries(scenarios)) {
  const sizes = baseline.times[name];
  if (!sizes) continue;
  const largest = Object.keys(sizes)
    .map(Number)
    .sort((a, b) => a - b)
    .at(-1)!;
  const phases = sizes[largest]!;
  for (const action of actions) {
    const phase = phases[action];
    if (phase) operations.push([name, action, ms(phase.time)]);
  }
  rows.push([
    scenario.about[0]!.toUpperCase() + scenario.about.slice(1),
    `${largest.toLocaleString('en-US')} ${scenario.unit}`,
    phases.load ? ms(phases.load.time) : '',
    most(phases, MOVING, (m) => m.time),
    most(phases, MOVING, (m) => m.gpu),
    most(phases, PICKING, (m) => m.time),
  ]);
}
function write(name: string, table: string[][]) {
  const out = path.join(here, '../docs/_static', name);
  fs.writeFileSync(out, table.map((r) => r.map(quote).join(',')).join('\n') + '\n');
  return out;
}
const out = write('performance.csv', rows);
write('operations.csv', operations);
console.log(
  `${path.relative(process.cwd(), out)}: ${rows.length - 1} scenarios on ${baseline.machine}`,
);
