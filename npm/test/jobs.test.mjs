import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { Worker as NodeWorker } from 'node:worker_threads';

const directory = process.env.LATKIT_TEST_PACKAGE ?? path.resolve(import.meta.dirname, '..');
const { compiled, jobs } = await import(pathToFileURL(path.join(directory, 'dist/jobs.js')).href);

const module = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
/** The jobs module, as the page loads it. */
const loaded = () => Promise.resolve(module);
/** Resolves once pending promises have settled. */
const settled = () => new Promise((resolve) => setImmediate(resolve));

test(
  'one recording worker recovers accepted batches, retries storage pressure and feeds independent readers',
  { timeout: 20_000 },
  async (t) => {
    const { load, Data, Patch, Tiles, TileWriter } = await import(
      pathToFileURL(path.join(directory, 'dist/index.js')).href
    );
    // Run the shipped browser worker on a real thread with the browser's two message methods.
    const entry = new URL(
      'data:text/javascript,' +
        encodeURIComponent(`
    import { parentPort, workerData } from 'node:worker_threads';
    globalThis.postMessage = (value, transfer) => parentPort.postMessage(value, transfer);
    await import(workerData);
    parentPort.on('message', data => globalThis.onmessage({ data }));
  `),
    );
    const workers = new Set();
    let refused = 0;
    let starts = 0;
    let failNext = false;
    let encoded = 0;
    let release;
    const slow = new Promise((resolve) => {
      release = resolve;
    });
    const worker = () => {
      starts++;
      const thread = new NodeWorker(entry, {
        workerData: pathToFileURL(path.join(directory, 'dist/worker.js')).href,
      });
      const handle = {
        postMessage(value, transfer) {
          if (value.command?.kind === 'append') {
            assert.deepEqual(
              transfer,
              [value.command.bytes.buffer],
              'the worker takes ownership of the batch',
            );
            if (value.command.frames) encoded++;
          }
          if (failNext && value.command?.kind === 'append') {
            failNext = false;
            queueMicrotask(() => handle.onerror({ message: 'injected worker loss' }));
          } else thread.postMessage(value, transfer);
        },
        terminate() {
          workers.delete(handle);
          void thread.terminate();
        },
      };
      thread.on('message', (data) => {
        if (data.error?.startsWith('limit|')) {
          refused++;
          release();
        }
        handle.onmessage?.({ data });
      });
      thread.on('error', (error) => handle.onerror?.(error));
      workers.add(handle);
      return handle;
    };
    t.after(() => {
      release();
      for (const w of workers) w.terminate();
    });
    const [wasm, jobs] = ['latkit', 'latkit_jobs'].map(
      (name) =>
        new WebAssembly.Module(fs.readFileSync(path.join(directory, `pkg/${name}_bg.wasm`))),
    );
    await load({ wasm, jobs, worker });
    const files = new Map();
    const store = {
      async read(p) {
        return files.get(p);
      },
      async put(p, b) {
        if (p.includes('/0/')) await slow;
        files.set(p, b);
      },
      async publish(p, b) {
        files.set(p, b);
      },
    };
    const base = new Data('grid').axis('time', 's').replace('Bus', { count: 100 });
    const writer = await TileWriter.create(base, {
      store,
      fields: [['Bus', 'v']],
      chunk: 8,
      maxPendingBytes: 42_432,
    });
    const reader = await Tiles.live('grid', 'live.json', { fetch: store.read });
    const batch = (first) =>
      new Patch('grid')
        .append(
          'Bus',
          Array.from({ length: 70 }, (_, i) => first + i),
          { v: new Float32Array(7000) },
        )
        .toBytes();
    const expected = batch(0);
    const buffer = Buffer.allocUnsafeSlow(expected.length + 9).subarray(9);
    buffer.set(expected);
    const updates = [];
    writer.on('update', (value) => {
      if (value.kind === 'frames') updates.push(value);
    });
    const one = await writer.append(buffer);
    assert.equal(buffer.byteLength, expected.length);
    buffer.fill(0);
    assert.equal(one.seq, 1n);
    failNext = true;
    await assert.rejects(writer.append(batch(70)), { code: 'io' });
    assert.equal(writer.cursor.seq, 1n);
    const two = await writer.append(batch(70));
    assert.equal(two.seq, 2n);
    assert.equal(starts, 2, 'only the failed producer worker was replaced');
    assert.ok(refused >= 1, 'the slow store applies backpressure');
    assert.equal(updates.length, 2);
    const before = encoded;
    await reader.apply(updates[0]);
    const final = await writer.finish();
    assert.equal(workers.size, 0);
    await reader.apply(final);
    await reader.apply(updates[1]);
    assert.equal(encoded, before, 'readers install the producer frames');
    assert.equal(reader.cursor.seq, 2n);
    await writer.checkpoint();
    assert.equal(workers.size, 0);
    reader.destroy();
    writer.destroy();
    // Several independent archive-only writers share a bounded pool. The default
    // chunk is computed from the serialized base without attaching a rendering source.
    const beforeHeadless = encoded;
    const stores = Array.from({ length: 7 }, () => {
      const files = new Map();
      const put = async (path, bytes) => {
        files.set(path, bytes);
      };
      return { put, publish: put, read: async (path) => files.get(path) };
    });
    const writers = await Promise.all(
      stores.map((store) => TileWriter.create(base.toBytes(), { store, fields: [['Bus', 'v']] })),
    );
    t.after(() => {
      for (const writer of writers) writer.destroy();
    });
    assert.ok(workers.size >= 1 && workers.size <= 4);
    await Promise.all(writers.map((writer) => writer.append(batch(0))));
    assert.equal(encoded, beforeHeadless, 'an archive-only writer omits live encoding');
    const local = await writers[0].source();
    assert.equal(local, await writers[0].source(), 'views share one late-attached source');
    assert.equal(local.apply, undefined, 'the attached source is read-only');
    let following;
    writers[0].on('update', (update) => {
      if (update.kind === 'frames')
        structuredClone(update.bytes, { transfer: [update.bytes.buffer] });
    });
    writers[0].on('update', (update) => {
      if (update.kind === 'frames') following = update;
    });
    await writers[0].append(batch(70));
    assert.equal(new TextDecoder().decode(following.bytes.subarray(0, 4)), 'LR02');
    await Promise.all(writers.map((writer) => writer.finish()));
    assert.equal(workers.size, 0);
    assert.equal((await writers[1].source()).name, 'grid');
    base.destroy();
  },
);

class Worker {
  onmessage = null;
  onerror = null;
  onmessageerror = null;
  sent = [];
  terminated = false;
  postMessage(message) {
    this.sent.push(message);
  }
  terminate() {
    this.terminated = true;
  }
  answer(data) {
    this.onmessage?.({ data });
  }
}

test('workers start on demand, handshake, retire when idle, and restart', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const workers = [];
  const run = jobs(loaded, () => {
    const worker = new Worker();
    workers.push(worker);
    return worker;
  });
  assert.equal(workers.length, 0);
  const result = run(new Uint8Array([1]));
  const worker = workers[0];
  await settled();
  assert.deepEqual(worker.sent, [module], 'a worker gets the module once it has loaded');
  worker.answer({ ready: true });
  assert.deepEqual(worker.sent[1], new Uint8Array([1]));
  worker.answer({ bytes: new Uint8Array([2]) });
  assert.deepEqual(await result, new Uint8Array([2]));
  t.mock.timers.tick(30_000);
  assert(worker.terminated);
  const next = run(new Uint8Array([3]));
  assert.equal(workers.length, 2);
  workers[1].answer({ ready: true });
  workers[1].answer({ bytes: new Uint8Array([4]) });
  await next;
  t.mock.timers.tick(30_000);
});

test('failed startup, malformed messages, and timeouts reject instead of hanging', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const workers = [];
  const run = jobs(loaded, () => {
    const worker = new Worker();
    workers.push(worker);
    return worker;
  });
  const startup = assert.rejects(run(new Uint8Array()), /bad module/);
  workers[0].answer({ error: 'bad module' });
  await startup;
  assert(workers[0].terminated);
  const message = assert.rejects(run(new Uint8Array()), /read worker/);
  workers[1].onmessageerror();
  await message;
  const timeout = assert.rejects(run(new Uint8Array()), { code: 'timeout' });
  t.mock.timers.tick(60_000);
  await timeout;
  const unloaded = jobs(
    () => Promise.reject(new Error('no module')),
    () => workers[workers.push(new Worker()) - 1],
  );
  await assert.rejects(unloaded(new Uint8Array()), /no module/);
  assert(workers.every((worker) => worker.terminated));
});

test('worker construction failure rejects, and later calls can recover', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const worker = new Worker();
  let failed = false;
  const run = jobs(loaded, () => {
    if (!failed) {
      failed = true;
      throw new Error('blocked by CSP');
    }
    return worker;
  });
  await assert.rejects(run(new Uint8Array()), { code: 'io', message: /CSP/ });
  const next = run(new Uint8Array());
  worker.answer({ ready: true });
  worker.answer({ bytes: new Uint8Array() });
  await next;
  t.mock.timers.tick(30_000);
});

test('concurrent jobs run on separate workers, fail alone, and reuse idle ones', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const workers = [];
  const run = jobs(loaded, () => {
    const worker = new Worker();
    workers.push(worker);
    return worker;
  });
  const lost = assert.rejects(run(new Uint8Array([0])), /lost worker/);
  const kept = run(new Uint8Array([1]));
  assert.equal(workers.length, 2, 'latkit hands over only jobs that can run, so none queue here');
  workers[0].onerror({ preventDefault() {}, message: 'lost worker' });
  await lost;
  workers[1].answer({ ready: true });
  workers[1].answer({ bytes: new Uint8Array([1]) });
  assert.deepEqual(await kept, new Uint8Array([1]));
  const again = run(new Uint8Array([2]));
  assert.equal(workers.length, 2, 'the idle worker takes the next job');
  assert.deepEqual(workers[1].sent.at(-1), new Uint8Array([2]));
  workers[1].answer({ bytes: new Uint8Array([3]) });
  assert.deepEqual(await again, new Uint8Array([3]));
  t.mock.timers.tick(30_000);
  assert(workers.every((worker) => worker.terminated));
});

test('a jobs module loads however slowly it arrives, fails once its server is silent, and loads again', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
  let body;
  t.mock.method(globalThis, 'fetch', async (_, { signal }) => {
    const stream = new ReadableStream({ start: (controller) => void (body = controller) });
    signal.addEventListener('abort', () => body.error(signal.reason));
    return new Response(stream);
  });
  const module = compiled('https://example.invalid/jobs.wasm');
  let failed = false;
  const loading = module();
  loading.catch(() => (failed = true));
  await settled();
  // Half the module arrives after 29 seconds, so 29 seconds later its server was heard from.
  t.mock.timers.tick(29_000);
  body.enqueue(bytes.subarray(0, 4));
  await settled();
  t.mock.timers.tick(29_000);
  await settled();
  assert.equal(failed, false, 'a module that keeps arriving is waited for');
  t.mock.timers.tick(2_000);
  await assert.rejects(loading, { code: 'io' }, 'silent for 30 seconds');
  const again = module();
  await settled();
  body.enqueue(bytes);
  body.close();
  assert((await again) instanceof WebAssembly.Module, 'a later call loads it again');
});
