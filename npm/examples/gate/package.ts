/** Exercises the installed release tarball, never the workspace-linked npm package. */
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { deadline, errorsOf, launch, STEP, type Chrome } from './browser.ts';

const root = path.resolve(import.meta.dirname, '../../..');
const reportPath = path.join(root, 'target/npm/package.json');
const report = JSON.parse(fs.readFileSync(reportPath, 'utf8')) as {
  consumer: string;
};
const consumer = report.consumer;
const dist = path.join(consumer, 'dist');
assert(
  fs.existsSync(path.join(dist, 'index.html')),
  'run cargo xtask package-test to bundle the consumer',
);
const server = http.createServer((request, response) => {
  const url = new URL(request.url ?? '/', 'http://localhost');
  // Chrome asks every site for an icon. The consumer has none, and a 404 would log a console error.
  if (url.pathname === '/favicon.ico') {
    response.writeHead(204).end();
    return;
  }
  const relative = decodeURIComponent(url.pathname).replace(/^\/nested\/app\//, '');
  const file = path.resolve(dist, relative || 'index.html');
  if (
    !file.startsWith(`${dist}${path.sep}`) ||
    !fs.existsSync(file) ||
    !fs.statSync(file).isFile()
  ) {
    response.writeHead(404).end();
    return;
  }
  const mime: Record<string, string> = {
    '.js': 'text/javascript',
    '.wasm': 'application/wasm',
    '.html': 'text/html',
  };
  response.setHeader('Content-Type', mime[path.extname(file)] ?? 'application/octet-stream');
  fs.createReadStream(file).pipe(response);
});
await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
const address = server.address();
assert(address && typeof address !== 'string');
let chrome: Chrome | undefined;
const timings: unknown[] = [];
try {
  for (const mode of ['default', 'custom', 'compiled']) {
    chrome = await launch(['--disable-gpu-shader-disk-cache']);
    const page = await deadline(chrome.browser.newPage(), STEP, 'open a page');
    const errors = errorsOf(page);
    const requests: string[] = [];
    page.on('request', (request) => requests.push(request.url()));
    await page.addInitScript(() => {
      const original = window.requestAnimationFrame.bind(window);
      const cancel = window.cancelAnimationFrame.bind(window);
      const pending = new Set<number>();
      window.requestAnimationFrame = (callback) => {
        const id = original((now) => {
          pending.delete(id);
          callback(now);
        });
        pending.add(id);
        return id;
      };
      window.cancelAnimationFrame = (id) => {
        pending.delete(id);
        cancel(id);
      };
      Object.assign(window, { pendingFrames: () => pending.size });
    });
    await page.goto(`http://127.0.0.1:${address.port}/nested/app/`);
    await page.waitForFunction(() => 'packageConsumer' in window);
    assert(
      !requests.some((url) => /\.wasm(?:\?|$)|worker[^/]*\.js/.test(url)),
      'import must not request WASM or workers',
    );
    const result = await deadline(
      page.evaluate(async (mode) => {
        const state = window as unknown as {
          packageConsumer: { run(custom: boolean, compiled: boolean): Promise<unknown> };
          pendingFrames(): number;
        };
        const timing = await state.packageConsumer.run(mode === 'custom', mode === 'compiled');
        if (state.pendingFrames() !== 0)
          throw new Error('GPU cleanup left animation frames scheduled');
        return timing;
      }, mode),
      STEP,
      'packaged rendering and cleanup',
    );
    assert.deepEqual(errors, []);
    timings.push({ mode, ...(result as object) });
    await deadline(page.close(), 5_000, 'close the page');
    await chrome.close();
  }
  const measurement = {
    platform: process.platform,
    arch: process.arch,
    cpu: os.cpus()[0]?.model,
    browser: chrome?.browser.version(),
    origin: 'localhost',
    freshBrowserPerCase: true,
    shaderDiskCache: false,
    softwareGpu: process.platform === 'linux',
    timings,
  };
  fs.writeFileSync(
    path.join(root, 'target/npm/browser.json'),
    `${JSON.stringify(measurement, null, 2)}\n`,
  );
  console.log(JSON.stringify(measurement, null, 2));
} finally {
  await chrome?.close();
  server.closeAllConnections();
  server.close();
}
