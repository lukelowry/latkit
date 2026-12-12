import { machine } from './machine.ts';
import { Gpu } from 'latkit';
// Read the heap of the same instance the installed package uses.
import bindings from 'latkit-bindings';
import { scenarios } from './scenarios.ts';
import { Stage, type Cost } from './stage.ts';
export interface Run {
  scenario: string;
  size: number;
  /** The adapter and browser. Times compare only on the same machine. */
  machine: string;
  /** Every phase in order: `init`, `data`, `load`, then the scenario's. */
  phases: Record<string, Cost>;
  /** Frames drawn in the idle frames stepped after everything settled. Views that sleep draw
   * none. */
  idle: number;
  /** The data budget, in bytes. */
  budget: number;
  /** Errors the views reported. */
  errors: string[];
}

/** The GPU budget unless a scenario sets one. It is fixed, not the device's default, so the work
 * counted is the same on every device. */
const BUDGET = { bytes: 256 * 2 ** 20, uploadPerFrame: 32 * 2 ** 20 };

async function run(name: string, size: number): Promise<Run> {
  const scenario = scenarios[name];
  if (!scenario) throw new Error(`no scenario ${name}`);

  const begun = performance.now();
  const gpu = await Gpu.create({ budget: scenario.budget ?? BUDGET });
  const ms = performance.now() - begun;
  const built = scenario.build(size);
  // latkit has loaded its WebAssembly, so this returns that instance rather than making another.
  const memory = (await bindings()).memory;
  const heap = () => memory.buffer.byteLength;
  const stage = new Stage(gpu, await canvases(scenario.views?.(size) ?? 1), size, {
    moving: scenario.moving,
    heap,
  });
  const none = { frames: 0, cpu: 0, cpu95: 0, gpu: 0, resident: 0, heap: heap(), steady: false };
  // Each phase announces its start, so a page that stops responding shows where it stopped.
  const named = <T>(phase: string, run: () => Promise<T>) => {
    return run().catch((error: unknown) => {
      throw new Error(`${phase}: ${error instanceof Error ? error.message : String(error)}`);
    });
  };
  const phases: Record<string, Cost> = {
    init: { ...none, ms, work: gpu.work },
    data: await named('data', () => stage.ingest(built.data)),
    load: await named('load', () => stage.load(built.scene, built.tiles, built.camera)),
  };
  for (const phase of scenario.phases)
    phases[phase.name] = await named(phase.name, () => phase.run(stage));
  const idle = await named('idle', () => stage.idle());
  return {
    scenario: name,
    size,
    machine: machine(),
    phases,
    idle,
    budget: gpu.budget.bytes,
    errors: stage.errors,
  };
}

/** Adds `n` canvases filling the page in a grid, and waits a frame so they are laid out before any
 * view draws. */
async function canvases(n: number): Promise<HTMLCanvasElement[]> {
  const main = document.querySelector('main')!;
  main.style.gridTemplateColumns = `repeat(${Math.ceil(Math.sqrt(n))}, minmax(0, 1fr))`;
  const made = Array.from({ length: n }, () => main.appendChild(document.createElement('canvas')));
  await new Promise((resolve) => requestAnimationFrame(resolve));
  return made;
}

declare global {
  interface Window {
    runBenchmark?: typeof run;
  }
}
window.runBenchmark = run;
