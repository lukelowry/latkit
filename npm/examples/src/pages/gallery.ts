/**
 * The docs gallery's pictures, each drawn live from the scene the docs render with the CLI, so it
 * can be moved through and exported like any page.
 */
import { Data, type Scene } from 'latkit';
import type { Picture } from '../../../../docs/gallery/render.ts';
import { voltageDip, type Recording } from '../../../../docs/gallery/voltage.ts';
import { choice, page, type Values } from '../shell/page.js';
import metadataUrl from '../../../../crates/latkit-cli/examples/wecc240-fault/recording/metadata.json?url';
import voltageUrl from '../../../../crates/latkit-cli/examples/wecc240-fault/recording/voltage.f32?url';
import hawaiiData from '../../../../docs/gallery/hawaii/data.json?url';
import hawaiiScene from '../../../../docs/gallery/hawaii/scene.json?url';

const settings = {
  picture: choice(
    'Picture',
    {
      'Bus voltage during a fault': 'voltage-dip',
      'Setpoint and response': 'step-response',
      'Hawaiʻi one-line': 'hawaii',
      'Three-bus network': 'three-bus',
      'Network in rings': 'helios',
      'Torus knot': 'torus',
      'Terrain mesh': 'terrain',
      'Strange attractor': 'clifford',
      'Spiral of points': 'seeds',
      Streamlines: 'currents',
      'Nested contours': 'tides',
    },
    { key: 'p', reopens: true },
  ),
};

/** A picture, and the datasets its scene names without holding them. */
type Drawn = Picture & { readonly sources?: readonly Data[] };

/** Draws the gallery piece `module` exports. */
const piece = async (module: Promise<{ default: () => Picture | Promise<Picture> }>) =>
  (await module).default();

/** The response at `url`, or an error naming it. */
async function fetched(url: string): Promise<Response> {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`Could not load ${url} (HTTP ${response.status}).`);
  return response;
}

/** How to draw each picture. The voltage dip and the Hawaiʻi one-line read their files here. */
const DRAW: Record<Values<typeof settings>['picture'], () => Promise<Drawn>> = {
  async 'voltage-dip'() {
    const [metadata, bytes] = await Promise.all([
      fetched(metadataUrl).then((res) => res.json() as Promise<Recording>),
      fetched(voltageUrl).then((res) => res.arrayBuffer()),
    ]);
    return voltageDip(metadata, new DataView(bytes));
  },
  'step-response': () => piece(import('../../../../docs/gallery/step-response.ts')),
  async hawaii() {
    const [data, scene] = await Promise.all([
      Data.read(hawaiiData),
      fetched(hawaiiScene).then((res) => res.json() as Promise<Scene>),
    ]);
    return { scene, sources: [data] };
  },
  'three-bus': () => piece(import('../../../../docs/gallery/three-bus.ts')),
  helios: () => piece(import('../../../../docs/gallery/helios.ts')),
  torus: () => piece(import('../../../../docs/gallery/torus.ts')),
  terrain: () => piece(import('../../../../docs/gallery/terrain.ts')),
  clifford: () => piece(import('../../../../docs/gallery/clifford.ts')),
  seeds: () => piece(import('../../../../docs/gallery/seeds.ts')),
  currents: () => piece(import('../../../../docs/gallery/currents.ts')),
  tides: () => piece(import('../../../../docs/gallery/tides.ts')),
};

export default page({
  settings,
  async open({ settings, signal, view }) {
    const { scene, camera, fit, sources } = await DRAW[settings.picture]();
    // A page closed while its picture was read frees the picture's datasets now.
    const free = () => sources?.forEach((data) => data.destroy());
    if (signal.aborted) return free();
    signal.addEventListener('abort', free);
    const shown = await view(() => scene, { camera, sources });
    if (!camera && fit) void shown.fit(fit);
  },
});
