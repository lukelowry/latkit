/** Local Chrome recording benchmark. Pass "paired" and a 0.15 package path for matched readers. */
import { launch, serve, type Served } from '../npm/examples/gate/browser.ts';
import { mkdir, readFile, realpath, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { Browser } from 'playwright-core';

const args = [10000, 8, 300, 0].map((n, i) => Number(process.argv[i + 2] ?? n));
const mode = process.argv[6] ?? 'writer';
if (mode !== 'reader' && mode !== 'writer' && mode !== 'data' && mode !== 'paired')
  throw new Error('expected reader, writer, data or paired');
if (args.some((n) => !Number.isSafeInteger(n) || n < 0) || args.slice(0, 3).some((n) => n === 0))
  throw new Error('invalid benchmark size');

async function trial(
  browser: Browser,
  url: string,
  mode: 'reader' | 'writer' | 'data',
  feed: 'raw' | 'prepared',
) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  try {
    page.on('crash', () => console.error('Chrome renderer crashed during the recording'));
    await page.goto(new URL('?live', url).href);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Performance.enable');
    await page.exposeFunction(
      'recordingTaskTime',
      async () =>
        (await cdp.send('Performance.getMetrics')).metrics.find((m) => m.name === 'TaskDuration')!
          .value,
    );
    return await page.evaluate(
      async ({ args: [r, c, b, p], mode, feed }) => {
        const url = '/page/live.ts';
        const host = window as unknown as { recordingTaskTime: () => Promise<number> };
        const module = (await import(url)) as typeof import('./page/live.ts');
        return module.recording(r!, c!, b!, p!, host.recordingTaskTime, mode, feed);
      },
      { args, mode, feed },
    );
  } finally {
    await page.close();
  }
}

const root = import.meta.dirname;
const candidate = await realpath(path.resolve(root, process.env.LATKIT_PACKAGE ?? '../npm'));
async function start(packageDir: string, port: number) {
  process.env.LATKIT_PACKAGE = packageDir;
  return serve(root, port, 'live recording benchmark', {
    watch: null,
    hmr: false,
    fs: { allow: [path.resolve(root, '..'), packageDir] },
  });
}

async function compare(browser: Browser, current: Served) {
  const previous = process.argv[7];
  if (!previous) throw new Error('paired needs the path to the installed 0.15 latkit package');
  const prior = await realpath(path.resolve(previous));
  const manifest = JSON.parse(await readFile(path.join(prior, 'package.json'), 'utf8')) as {
    name?: string;
    version?: string;
  };
  if (manifest.name !== 'latkit' || !/^0\.15\./.test(manifest.version ?? ''))
    throw new Error('the prior package must be latkit 0.15.x');
  const pairs = Number(process.argv[8] ?? 4);
  if (!Number.isSafeInteger(pairs) || pairs < 1) throw new Error('expected a positive pair count');
  const baseline = await start(prior, 4201);
  try {
    const runs: (Awaited<ReturnType<typeof trial>> & {
      pair: number;
      build: 'prior' | 'candidate';
    })[] = [];
    let schedule: string | undefined;
    for (let pair = 0; pair < pairs; pair++) {
      const order: ('prior' | 'candidate')[] =
        pair % 2 === 0 ? ['prior', 'candidate'] : ['candidate', 'prior'];
      for (const build of order) {
        const old = build === 'prior';
        const result = await trial(
          browser,
          old ? baseline.url : current.url,
          'reader',
          old ? 'raw' : 'prepared',
        );
        if (!result.publicationSchedule || (schedule && result.publicationSchedule !== schedule))
          throw new Error('the publications differ across reader trials');
        schedule = result.publicationSchedule;
        runs.push({ pair: pair + 1, build, ...result });
        console.error(
          `Pair ${pair + 1}/${pairs} ${build}: ${result.mainTaskMsPerUpdate.toFixed(2)} ms main-thread work/update`,
        );
      }
    }
    const median = (build: 'prior' | 'candidate') => {
      const subset = runs.filter((entry) => entry.build === build);
      const metrics = [
        'mainTaskMsPerUpdate',
        'applyMs',
        'applyP95',
        'renderCpuMs',
        'patchBytes',
        'controlBytes',
        'uploadedBytes',
        'fetched',
      ] as const;
      return Object.fromEntries(
        metrics.map((metric) => {
          const values = subset.map((entry) => entry[metric]).sort((a, b) => a - b);
          const lower = values[Math.floor((values.length - 1) / 2)]!;
          const upper = values[Math.floor(values.length / 2)]!;
          return [metric, (lower + upper) / 2];
        }),
      );
    };
    return {
      prior,
      priorVersion: manifest.version,
      candidate,
      pairs,
      publicationSchedule: schedule,
      median: { prior: median('prior'), candidate: median('candidate') },
      runs,
    };
  } finally {
    await baseline.close();
  }
}

const server = await start(candidate, 4200);
try {
  const chrome = await launch();
  try {
    const result =
      mode === 'paired'
        ? await compare(chrome.browser, server)
        : await trial(chrome.browser, server.url, mode, 'prepared');
    const json = JSON.stringify(result, null, 2);
    const directory = path.resolve(root, '../target/bench');
    await mkdir(directory, { recursive: true });
    await writeFile(path.join(directory, `live-${args.join('-')}-${mode}.json`), json + '\n');
    console.log(json);
  } finally {
    await chrome.close();
  }
} finally {
  await server.close();
}
