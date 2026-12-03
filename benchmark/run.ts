/**
 * The benchmark runner. It visits each scenario at each of its sizes, each visit in a fresh page,
 * then judges and reports the results.
 *
 *   cargo xtask bench [--quick] [--only a,b] [--repeats n] [--update] [--software]
 *                     [--firefox | --webkit]
 *
 * A scenario lists few sizes, and each is visited once. Work counts repeat exactly, so one visit
 * judges them. Times do not: a machine stall slows one visit, while a regression slows every one.
 * So a size whose times read slower than this GPU's baseline or its order allows is visited again,
 * up to `--repeats` visits (3 by default), and its fastest visit counts. A machine can stay slow
 * for seconds, so those visits come after the rest of the sweep, not at once.
 *
 * `--quick` visits each scenario once at its smallest size. It checks every phase and the work
 * baseline in half a minute on a GPU. Growth and times are judged only in a sweep. `--update`
 * merges this run's results into the committed baselines. It keeps the scenarios it did not run,
 * drops the sizes no longer visited, and visits every size `--repeats` times, to record the
 * fastest. Only a sweep on the GPU writes times, into the baseline of that GPU,
 * `baselines/<renderer>.json`. A sweep on a GPU without one fails until `--update` records it.
 * `--software` draws with SwiftShader on the CPU, as Linux always does. Work counts the same there,
 * times are only reported, and no shader can hang the GPU. `--firefox` and `--webkit` run in that
 * browser instead of Chrome, with the same work baseline and a times baseline of their own.
 * `LATKIT_ANGLE` picks the backend Chrome draws with.
 *
 * A scenario with a phase that took more than `LIMIT` at one size is not visited at a larger one.
 * A failure ends its scenario. A lost device or a page that stops responding ends the sweep, since
 * the next scenario would meet a resetting driver, and repeated resets are what wedge a driver.
 * Every wait races a deadline.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import type { Page } from 'playwright-core';
import {
  STEP,
  deadline,
  engineOf,
  errorsOf,
  launch,
  serve,
  type Chrome,
} from '../npm/examples/gate/browser.ts';
import { judge, times, work, type TimeBaseline, type WorkBaseline } from './judge.ts';
import { report } from './report.ts';
import type { Listed, Run } from './page/main.ts';
import { LIMIT } from './page/stage.ts';

/** Navigation can finish while the scenario entry module is still importing its dependencies. */
async function openBench(page: Page, url: string) {
  await deadline(page.goto(url), STEP, 'open the bench page');
  await page.waitForFunction(() => !!window.bench, undefined, { timeout: STEP });
}

const { values: flags } = parseArgs({
  options: {
    quick: { type: 'boolean' },
    only: { type: 'string' },
    repeats: { type: 'string' },
    update: { type: 'boolean' },
    software: { type: 'boolean' },
    firefox: { type: 'boolean' },
    webkit: { type: 'boolean' },
  },
});
const engine = engineOf(process.argv);
const repeats = flags.quick ? 1 : Number(flags.repeats ?? 3);
if (!Number.isInteger(repeats) || repeats < 1)
  throw new Error(`--repeats takes a count, not ${flags.repeats}`);
const only = flags.only?.split(',');
// Only Chrome draws on SwiftShader.
const software = engine === 'chromium' && (flags.software || process.platform === 'linux');
const here = path.dirname(fileURLToPath(import.meta.url));
const baselines = path.join(here, 'baselines');
const results = path.resolve(here, '../target/bench');
/** latkit draws with WebGL2, so WebGPU is off. A preserved package (`LATKIT_PACKAGE`) from before
 * WebGL2 draws with WebGPU instead, whose timestamps have full precision only with developer
 * features. The page steps each frame as soon as the GPU finishes the last, so the display's frame
 * rate never affects a run. */
const FLAGS = process.env.LATKIT_PACKAGE
  ? ['--enable-webgpu-developer-features']
  : ['--disable-webgpu'];
/** The page size. It is the same on every machine so work counts compare, and small enough that
 * SwiftShader draws a frame quickly. */
const PAGE = { viewport: { width: 800, height: 500 }, deviceScaleFactor: 2 };
/** Maximum milliseconds between a page's phase announcements. Each phase announces its start, then
 * acts and settles within its own limits. */
const QUIET = 2 * LIMIT + 20_000;

const read = <T>(file: string): T | undefined =>
  fs.existsSync(file) ? (JSON.parse(fs.readFileSync(file, 'utf8')) as T) : undefined;
const write = (file: string, value: unknown) =>
  fs.writeFileSync(file, `${JSON.stringify(value, null, 1)}\n`);
const workFile = path.join(baselines, 'work.json');
/** The times baseline of `machine`. Times belong to the GPU and the browser, so the file is named
 * by the renderer, and the browser unless Chrome. A browser update keeps it, and the judge notes
 * the change. */
const timesFile = (machine: string) =>
  path.join(
    baselines,
    `${machine
      .replace(/ - Chrome \S+$/, '')
      .replace(/ - (\w+) \S+$/, ' $1')
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-|-$/g, '')}.json`,
  );
// Times are held to a baseline, and written to one, only by a sweep on the GPU. A quick run makes
// one visit per scenario without a warm-up, and SwiftShader's times measure the CPU.
const timed = !flags.quick && !software;
const workBase = read<WorkBaseline>(workFile);
/** The baselines a run on `machine` is held to. */
const base = (machine: string) => ({
  work: workBase,
  times: timed ? read<TimeBaseline>(timesFile(machine)) : undefined,
  timed,
  updating: !!flags.update,
});

/** A failed run. A `fatal` failure stops the sweep. */
class Failure extends Error {
  readonly fatal: boolean;
  constructor(message: string, fatal: boolean) {
    super(message);
    this.fatal = fatal;
  }
}

/** Resolves with `work`, or rejects once more than `QUIET` ms have passed since `heard()`, the time
 * the page last announced a phase. */
function watched<T>(work: Promise<T>, heard: () => number, what: string): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  const silent = new Promise<never>((_, reject) => {
    timer = setInterval(() => {
      if (performance.now() - heard() > QUIET)
        reject(new Error(`${what} reported no phase for ${QUIET} ms`));
    }, 1_000);
  });
  return Promise.race([work, silent]).finally(() => clearInterval(timer));
}

const { url, close } = await serve(here, 5230, 'the bench');
const runs: Run[] = [];
const failures: string[] = [];
const notes: string[] = [];
let list: Listed[] = [];

/** Runs `scenario` once at `size` in a fresh page of `warm`. A cold scenario runs in a fresh Chrome
 * without a shader cache instead. */
async function measure(warm: Chrome, scenario: Listed, size: number): Promise<Run> {
  if (!scenario.cold) return visit(warm, scenario, size);
  const cold = await launch([...FLAGS, '--disable-gpu-shader-disk-cache'], software, engine);
  try {
    return await visit(cold, scenario, size);
  } finally {
    await cold.close();
  }
}

/** Runs once in a fresh page of `chrome`. A failure is fatal if the device was lost, or if the page
 * cannot report whether it was. */
async function visit(chrome: Chrome, scenario: Listed, size: number): Promise<Run> {
  const page = await deadline(chrome.browser.newPage(PAGE), STEP, 'open a page');
  const errors = errorsOf(page);
  let [phase, heard] = ['opening', performance.now()];
  page.on('console', (m) => {
    if (m.type() === 'debug' && m.text().startsWith('phase '))
      [phase, heard] = [m.text().slice(6), performance.now()];
  });
  try {
    await openBench(page, url);
    const run = await watched(
      page.evaluate(([name, n]) => window.bench.run(name, n), [scenario.name, size] as const),
      () => heard,
      `${scenario.name} at ${size}`,
    );
    run.errors.push(...errors);
    return run;
  } catch (error) {
    const lost = await deadline(
      page.evaluate(() => window.bench.lost()),
      5_000,
      'check whether the device was lost',
    ).catch(() => true);
    throw new Failure(
      `${scenario.name} at ${size}, ${phase}: ${String(error).split('\n')[0]}`,
      lost,
    );
  } finally {
    await deadline(page.close(), 5_000, 'close the page').catch(() => {});
  }
}

/** Visits `scenario` at each of `sizes`, and returns those it reached. With `first`, an unmeasured
 * visit comes before them: it fills the shader cache, so the measured ones load warm. Only cold
 * scenarios (`start`) load cold. */
async function sweep(
  warm: Chrome,
  scenario: Listed,
  sizes: readonly number[],
  first: boolean,
): Promise<number[]> {
  if (first && !scenario.cold && !flags.quick) await measure(warm, scenario, sizes[0]!);
  const reached: number[] = [];
  for (const size of sizes) {
    const run = await measure(warm, scenario, size);
    console.log(
      `  ${scenario.name} at ${size}: loaded in ${run.phases.load?.ms.toFixed(0)} ms` +
        (first ? '' : ', again') +
        (run.errors.length ? `, ${run.errors.length} errors` : ''),
    );
    runs.push(run);
    reached.push(size);
    const long = Object.entries(run.phases).find(([, cost]) => cost.ms > LIMIT);
    if (long && size !== sizes.at(-1)) {
      const [phase, cost] = long;
      notes.push(`${scenario.name} stops at ${size}: its ${phase} took ${cost.ms.toFixed(0)} ms`);
      break;
    }
  }
  return reached;
}

const warm = await launch(FLAGS, software, engine);
try {
  const page = await deadline(warm.browser.newPage(PAGE), STEP, 'open a page');
  await openBench(page, url);
  // A wedged driver hangs when a device is made, so the sweep starts only after one is made.
  await deadline(
    page.evaluate(() => window.bench.ready()),
    15_000,
    'create a GPU device (a hung driver blocks here; reset it before benchmarking)',
  );
  list = await deadline(
    page.evaluate(() => window.bench.list()),
    STEP,
    'list the scenarios',
  );
  await deadline(page.close(), 5_000, 'close the page').catch(() => {});
  const unknown = only?.filter((name) => !list.some((s) => s.name === name)) ?? [];
  if (unknown.length)
    throw new Error(
      `no scenario ${unknown.join(', ')}; there are ${list.map((s) => s.name).join(', ')}`,
    );
  /** The sizes still to visit, by scenario: all of them, then those whose times read slow. */
  let due = list
    .filter((s) => !only || only.includes(s.name))
    .map((s): [Listed, readonly number[]] => [s, flags.quick ? s.sizes.slice(0, 1) : s.sizes]);
  sweeps: for (let made = 0; made < repeats && due.length; made++) {
    const reached: [Listed, number[]][] = [];
    for (const [scenario, sizes] of due) {
      try {
        reached.push([scenario, await sweep(warm, scenario, sizes, made === 0)]);
      } catch (error) {
        // A failure ends its scenario.
        const failure = error instanceof Failure ? error : new Failure(String(error), true);
        failures.push(failure.message.slice(0, 400));
        console.log(`  ${failure.message.slice(0, 300)}`);
        if (failure.fatal) {
          failures.push(
            'the GPU device was lost or the page stopped responding, so the sweep stopped. Reset the driver before running again',
          );
          break sweeps;
        }
      }
    }
    // A run that records baselines makes every visit. Any other visits again only what read slow.
    const slow = flags.update || !runs.length ? [] : judge(runs, list, base(runs[0]!.machine)).slow;
    const again = (scenario: Listed, size: number) =>
      flags.update || slow.some(([name, n]) => name === scenario.name && n === size);
    due = reached
      .map(([scenario, sizes]): [Listed, readonly number[]] => [
        scenario,
        sizes.filter((size) => again(scenario, size)),
      ])
      .filter(([, sizes]) => sizes.length);
  }
} finally {
  await warm.close();
  await close();
}

const machines = [...new Set(runs.map((r) => r.machine))];
if (machines.length > 1)
  failures.push(
    `runs used different GPUs, so their times are not comparable: ${machines.join('; ')}`,
  );
if (!runs.length) failures.push('nothing ran');
const machine = machines[0] ?? 'unknown';
const held = base(machine);
if (timed && runs.length && !held.times && !flags.update)
  failures.push(
    `no times baseline for ${machine} (${path.relative(process.cwd(), timesFile(machine))}): record one with a sweep and --update`,
  );
const verdict = judge(runs, list, held);
console.log(`\n${machine}`);
console.log(report(list, verdict));
if (runs.length) {
  fs.mkdirSync(results, { recursive: true });
  write(path.join(results, `${Date.now()}.json`), { machine, runs });
}
// Baselines are written only when every run completed without errors. --update accepts whatever
// they measured, slower or faster.
if (flags.update) {
  if (failures.length || runs.some((r) => r.errors.length)) {
    failures.push('baselines not written: a run failed or reported errors');
  } else {
    fs.mkdirSync(baselines, { recursive: true });
    write(workFile, work(verdict, list, held.work));
    if (timed) write(timesFile(machine), times(verdict, machine, list, held.times));
  }
}
console.log('');
for (const note of [...notes, ...verdict.notes]) console.log(`note ${note}`);
const failed = [...failures, ...verdict.failures];
for (const failure of failed) console.error(`FAIL ${failure}`);
process.exit(failed.length ? 1 : 0);
