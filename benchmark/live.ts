/** Local Chrome recording benchmark. Arguments: rows, chunk, updates, pacing ms, reader/writer/data. */
import { launch, serve } from '../npm/examples/gate/browser.ts';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';

const args = [10000, 8, 300, 0].map((n, i) => Number(process.argv[i + 2] ?? n));
const mode = process.argv[6] ?? 'writer';
if (mode !== 'reader' && mode !== 'writer' && mode !== 'data')
  throw new Error('expected reader, writer or data');
if (args.some((n) => !Number.isSafeInteger(n) || n < 0) || args.slice(0, 3).some((n) => n === 0))
  throw new Error('invalid benchmark size');
const server = await serve(import.meta.dirname, 4200, 'live recording benchmark', {
  watch: null,
  hmr: false,
});
try {
  const chrome = await launch();
  try {
    const page = await chrome.browser.newPage({ viewport: { width: 1280, height: 720 } });
    page.on('crash', () => console.error('Chrome renderer crashed during the recording'));
    await page.goto(server.url);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send('Performance.enable');
    const task = async () =>
      (await cdp.send('Performance.getMetrics')).metrics.find((m) => m.name === 'TaskDuration')!
        .value;
    await page.exposeFunction('recordingTaskTime', task);
    const result = await page.evaluate(
      async ({ args: [r, c, b, p], mode }) => {
        const url = '/page/live.ts';
        const host = window as unknown as { recordingTaskTime: () => Promise<number> };
        const module = (await import(url)) as typeof import('./page/live.ts');
        return module.recording(r!, c!, b!, p!, host.recordingTaskTime, mode);
      },
      { args, mode: mode as 'writer' | 'reader' | 'data' },
    );
    const json = JSON.stringify(result, null, 2);
    const directory = path.resolve(import.meta.dirname, '../target/bench');
    await mkdir(directory, { recursive: true });
    await writeFile(path.join(directory, `live-${args.join('-')}-${mode}.json`), json + '\n');
    console.log(json);
  } finally {
    await chrome.close();
  }
} finally {
  await server.close();
}
