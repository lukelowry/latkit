/** Local Chrome recording benchmark: `node benchmark/live.ts rows chunk updates pace mode`. */
import { launch, serve } from '../npm/examples/gate/browser.ts';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';

const args = [10000, 8, 300, 0].map((n, i) => Number(process.argv[i + 2] ?? n));
const mode = (['reader', 'writer', 'data'] as const).find(
  (mode) => mode === (process.argv[6] ?? 'writer'),
);
if (!mode) throw new Error('expected reader, writer or data');
if (args.some((n) => !Number.isSafeInteger(n) || n < 0) || args.slice(0, 3).some((n) => n === 0))
  throw new Error('invalid benchmark size');

const root = import.meta.dirname;
const server = await serve(root, 4200, 'live recording benchmark', {
  watch: null,
  hmr: false,
  fs: { allow: [path.resolve(root, '..')] },
});
try {
  const chrome = await launch();
  try {
    const page = await chrome.browser.newPage({ viewport: { width: 1280, height: 720 } });
    page.on('crash', () => console.error('Chrome renderer crashed during the recording'));
    await page.goto(new URL('?live', server.url).href);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Performance.enable');
    await page.exposeFunction(
      'recordingTaskTime',
      async () =>
        (await cdp.send('Performance.getMetrics')).metrics.find((m) => m.name === 'TaskDuration')!
          .value,
    );
    const result = await page.evaluate(
      async ({ args: [r, c, b, p], mode }) => {
        const url = '/page/live.ts';
        const host = window as unknown as { recordingTaskTime: () => Promise<number> };
        const module = (await import(url)) as typeof import('./page/live.ts');
        return module.recording(r!, c!, b!, p!, host.recordingTaskTime, mode);
      },
      { args, mode },
    );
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
