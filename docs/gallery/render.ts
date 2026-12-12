/**
 * Draws the documentation's gallery with latkit. Each piece's default export builds its datasets
 * with `Data` and returns its picture, or a promise of it: a scene and how to look at it. The
 * `latkit` CLI draws each piece to `docs/images/NAME.png` from the datasets the scene uses. The
 * pictures are not edited afterwards.
 *
 *   cargo build --locked -p latkit-cli --profile cli
 *   cargo xtask wasm                  # builds the `latkit` package the pieces import
 *   node docs/gallery/render.ts [name...]
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Dataset, Table, load, type Source } from 'latkit';
import { SIZE } from '../../npm/lab/src/gallery/look.ts';
import type { Picture } from '../../npm/lab/src/gallery/picture.ts';
import opening from './opening.ts';
import threeBus from '../../npm/lab/src/gallery/three-bus.ts';
import voltageDip from './voltage-dip.ts';
import stepResponse from '../../npm/lab/src/gallery/step-response.ts';
import grid from './grid.ts';
import texas from './texas.ts';
import frequency from './frequency.ts';
import globe from './globe.ts';
import helios from '../../npm/lab/src/gallery/helios.ts';
import torus from '../../npm/lab/src/gallery/torus.ts';
import terrain from '../../npm/lab/src/gallery/terrain.ts';
import clifford from '../../npm/lab/src/gallery/clifford.ts';
import seeds from '../../npm/lab/src/gallery/seeds.ts';
import currents from '../../npm/lab/src/gallery/currents.ts';
import tides from '../../npm/lab/src/gallery/tides.ts';

const pieces: Record<string, () => Picture | Promise<Picture>> = {
  opening,
  'three-bus': threeBus,
  'voltage-dip': voltageDip,
  'step-response': stepResponse,
  grid,
  texas,
  frequency,
  globe,
  helios,
  torus,
  terrain,
  clifford,
  seeds,
  currents,
  tides,
};

/** Pixels per CSS pixel. */
const SCALE = 2;

const root = fileURLToPath(new URL('../..', import.meta.url));
const work = path.join(root, 'target/gallery');
const cli = process.env.LATKIT_CLI ?? path.join(root, 'target/cli/latkit');
const fonts = ['Inter-Regular.ttf', 'Inter-SemiBold.ttf'].map((f) =>
  path.join(root, 'docs/_static/fonts', f),
);

async function render(name: string): Promise<void> {
  const picture = await pieces[name]!();
  const file = (suffix: string) => path.join(work, `${name}.${suffix}`);
  // The datasets the scene's tables belong to, collected the way a view collects them.
  const datasets = new Set<Source>();
  const scene = JSON.stringify(
    picture.scene,
    function (this: Record<string, unknown>, key, value: unknown) {
      const held = this[key];
      if (held instanceof Table) datasets.add(held.source);
      return value;
    },
  );
  fs.writeFileSync(file('scene.json'), scene);
  const data = [...datasets].flatMap((dataset, i) => {
    if (!(dataset instanceof Dataset)) throw new Error(`${name}: the CLI draws no tiles`);
    fs.writeFileSync(file(`${i}.latk`), dataset.toBytes());
    dataset.destroy();
    return ['--data', file(`${i}.latk`)];
  });
  const output = path.join(root, 'docs/images', `${name}.png`);
  const args = [
    'render',
    file('scene.json'),
    ...data,
    '--output',
    output,
    '--size',
    (picture.size ?? SIZE).join('x'),
    '--scale',
    String(SCALE),
    ...fonts.flatMap((f) => ['--font', f]),
  ];
  if (picture.camera) {
    fs.writeFileSync(file('camera.json'), JSON.stringify(picture.camera));
    args.push('--camera', file('camera.json'));
  }
  if (picture.fit) args.push('--fit', JSON.stringify(picture.fit));
  if (picture.elapsed !== undefined) args.push('--elapsed', String(picture.elapsed));
  if (picture.at !== undefined) args.push('--at', String(picture.at));
  execFileSync(cli, args, { stdio: 'inherit', timeout: 180_000 });
  console.log(`${path.relative(root, output)}  ${(fs.statSync(output).size / 1024).toFixed(0)} KB`);
}

const only = process.argv.slice(2);
const names = Object.keys(pieces);
const unknown = only.filter((name) => !names.includes(name));
if (unknown.length)
  throw new Error(`no piece ${unknown.join(', ')}; there are ${names.join(', ')}`);
await load({
  wasm: new WebAssembly.Module(fs.readFileSync(new URL(import.meta.resolve('latkit/wasm')))),
});
fs.mkdirSync(work, { recursive: true });
for (const name of only.length ? only : names) await render(name);
