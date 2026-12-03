import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { test } from 'node:test';
import { build } from 'esbuild';

test('installed package imports without WASM, retries failures, and shares initialization', async (t) => {
  const directory = process.env.LATKIT_TEST_PACKAGE;
  assert(directory, 'run through cargo xtask package-test');
  const wasm = 'https://example.invalid/latkit.wasm';
  const jobs = 'https://example.invalid/latkit_jobs.wasm';
  const worker = 'https://example.invalid/worker.js';
  let requests = 0;
  let workers = 0;
  t.mock.method(globalThis, 'fetch', async (url) => {
    if (url === worker)
      return ++workers === 1 ? new Response(null, { status: 503 }) : new Response('');
    assert.equal(url, wasm);
    requests++;
    if (requests === 1) return new Response('retry', { status: 503 });
    return new Response(fs.readFileSync(path.join(directory, 'pkg/latkit_bg.wasm')), {
      headers: { 'Content-Type': 'application/wasm' },
    });
  });
  const { load, field, Data, Patch } = await import(
    pathToFileURL(path.join(directory, 'dist/index.js')).href
  );
  assert.equal(requests, 0);
  assert.equal(field('x').toJSON(), '$x');
  // Writing a patch and reading its bytes need no WASM. Creating a dataset and reading a patch's
  // JSON throw until WASM is loaded.
  const patch = new Patch().replace('Node', { count: 1 }, { x: [42] });
  assert.equal((await Patch.read(patch.toBytes())).byteLength, patch.byteLength);
  assert.throws(() => new Data('early'), { code: 'unloaded' });
  await assert.rejects(Patch.read([{ set: { table: 'Node', ids: [0], fields: { x: [1] } } }]), {
    code: 'unloaded',
  });
  assert.equal(requests, 0);
  // A page that says where the WebAssembly is says where the jobs module is too.
  await assert.rejects(load({ wasm }), { code: 'invalid', path: 'jobs' });
  assert.equal(requests, 0);
  globalThis.location = new URL('https://app.example/');
  globalThis.Worker = class {};
  t.after(() => {
    delete globalThis.Worker;
    delete globalThis.location;
  });
  const first = load({ wasm, jobs, worker });
  assert.equal(first, load());
  await assert.rejects(first, { code: 'io' });
  const prepared = load({ wasm, jobs, worker });
  await assert.rejects(prepared, { code: 'io' });
  assert.equal(workers, 1);
  await assert.rejects(load({ wasm: 'https://example.invalid/other.wasm' }), {
    code: 'io',
    message: /other options/,
  });
  const retry = load({ wasm: new URL(wasm), jobs, worker });
  assert.equal(retry, load({ wasm, jobs }));
  await retry;
  assert.equal(load(), retry, 'loaded once');
  assert.equal(requests, 2, 'the jobs module waits for a first job');
  assert.equal(workers, 2, 'the renderer retries the worker download');
  await assert.rejects(load({ wasm: 'https://example.invalid/other.wasm', jobs }), { code: 'io' });
  await assert.rejects(
    load({
      worker: () => {
        throw new Error('unused');
      },
    }),
    { code: 'io' },
  );
  const data = new Data('test').apply(patch);
  const kept = data.snapshot();
  data.apply(new Patch().set('Node', [0], { x: [7] }));
  assert.equal(data.get('Node', 0, 'x'), 7);
  data.destroy();
  data.destroy();
  assert.throws(() => data.name, { code: 'destroyed' });
  assert.equal(kept.get('Node', 0, 'x'), 42, 'a snapshot outlives its source');
  kept.destroy();
  kept.destroy();
});

test('a bundle that only writes patches leaves the WebAssembly bindings out', async () => {
  const directory = process.env.LATKIT_TEST_PACKAGE;
  assert(directory, 'run through cargo xtask package-test');
  // Bundled into one file, as a worker often is, so nothing hides in a chunk loaded later.
  const bundled = async (name) => {
    const { outputFiles } = await build({
      stdin: {
        contents: `export { ${name} } from 'latkit';`,
        resolveDir: path.resolve(directory, '../..'),
      },
      bundle: true,
      format: 'esm',
      write: false,
      logLevel: 'error',
    });
    return outputFiles[0].text;
  };
  assert.match(await bundled('load'), /__wbg_/, 'the bindings name their imports __wbg_');
  assert.doesNotMatch(await bundled('Patch'), /__wbg_/);
});
