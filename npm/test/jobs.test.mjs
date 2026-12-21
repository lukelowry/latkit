import assert from 'node:assert/strict';
import { resolveObjectURL } from 'node:buffer';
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
    await import('data:text/javascript,' + encodeURIComponent(await workerData.text()));
    parentPort.on('message', data => globalThis.onmessage({ data }));
  `),
    );
    const workers = new Set();
    let refused = 0;
    let starts = 0;
    let failNext = false;
    let encoded = 0;
    let captures = 0;
    let pauseNext;
    let appends = 0;
    let release;
    const slow = new Promise((resolve) => {
      release = resolve;
    });
    globalThis.location = new URL('https://app.example/');
    globalThis.Worker = function (url) {
      starts++;
      const thread = new NodeWorker(entry, { workerData: resolveObjectURL(url) });
      const handle = {
        postMessage(value, transfer) {
          if (value.command?.kind === 'capture') captures++;
          if (value.command?.kind === 'append') {
            appends++;
            if (pauseNext) {
              const pause = pauseNext;
              pauseNext = undefined;
              pause.started.resolve();
              void pause.continue.promise.then(() => thread.postMessage(value, transfer));
              return;
            }
            assert.deepEqual(
              transfer,
              [value.input.buffer],
              'the worker takes ownership of the batch',
            );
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
        if (data.error?.code === 'limit') {
          refused++;
          release();
        }
        // A batch encoded for the writer's source or its listeners.
        if (data.packets?.length) encoded++;
        handle.onmessage?.({ data });
      });
      thread.on('error', (error) => handle.onerror?.(error));
      workers.add(handle);
      return handle;
    };
    t.after(() => {
      release();
      for (const w of workers) w.terminate();
      delete globalThis.Worker;
      delete globalThis.location;
    });
    const wasm = new WebAssembly.Module(
      fs.readFileSync(path.join(directory, 'pkg/latkit_bg.wasm')),
    );
    const jobs = 'https://cdn.example/latkit/jobs.wasm';
    const worker = 'https://cdn.example/latkit/worker.js';
    let modules = 0;
    let downloads = 0;
    t.mock.method(globalThis, 'fetch', async (url) => {
      if (url === jobs) {
        modules++;
        return new Response(fs.readFileSync(path.join(directory, 'pkg/latkit_jobs_bg.wasm')));
      }
      assert.equal(url, worker);
      if (++downloads === 1) return new Response(null, { status: 503 });
      return new Response(fs.readFileSync(path.join(directory, 'dist/worker.js')));
    });
    const options = { rendering: false, jobs, worker };
    const first = load(options);
    assert.equal(first, load({ rendering: false }));
    await assert.rejects(first, { code: 'io', message: /worker/ });
    const retry = load(options);
    assert.equal(retry, load(options));
    await retry;
    assert.equal(downloads, 2);
    assert.equal(modules, 1, 'retrying the worker shares the original jobs compilation');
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
    const base = new Patch('grid').axis('time', 's').replace('Bus', { count: 100 });
    const writer = await TileWriter.create(base.toBytes(), {
      store,
      chunk: 8,
      maxPendingBytes: 46_000,
    });
    assert.equal(downloads, 2, 'opening a writer reuses the successfully downloaded worker');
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
    assert.throws(() => new Data('early'), { code: 'unloaded' });
    await load({ wasm });
    const reader = await Tiles.live('grid', 'live.json', { fetch: store.read });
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
    // Several independent archive-only writers share a bounded pool. Each sizes the spans of a
    // field that joins without attaching a rendering source.
    const beforeHeadless = encoded;
    const stores = Array.from({ length: 7 }, () => {
      const files = new Map();
      const put = async (path, bytes) => {
        files.set(path, bytes);
      };
      return { put, publish: put, read: async (path) => files.get(path) };
    });
    const writers = await Promise.all(
      stores.map((store) => TileWriter.create(base.toBytes(), { store })),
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
    assert.equal(following.seq, writers[0].cursor.seq);
    assert.ok(following.bytes.byteLength > 0);
    await Promise.all(writers.map((writer) => writer.finish()));
    assert.equal(workers.size, 0);
    assert.equal((await writers[1].source()).name, 'grid');
    await t.test(
      'staged inputs wait for capacity and accepted journals rotate across writers',
      async (t) => {
        const rows = 16_384;
        const recording = async () => {
          const bytes = new Patch('grid')
            .axis('time', 's')
            .replace('Bus', { count: rows })
            .toBytes();
          const w = await TileWriter.create(bytes, {
            chunk: 512,
            maxPendingBytes: 1024 * 1024 * 1024,
            store: {
              read: async () => {
                throw Error('unexpected read');
              },
              put: async () => {},
              publish: async () => {},
            },
          });
          t.after(() => w.destroy());
          return w;
        };
        const input = (frames, from = 0) =>
          new Patch('grid')
            .append(
              'Bus',
              Float64Array.from({ length: frames }, (_, i) => from + i),
              { v: new Float32Array(rows * frames) },
            )
            .toBytes();
        // A single batch over the transient allowance may run alone. Destroying a writer waiting
        // behind it must release that waiter before the blocked worker ever replies.
        const wide = await recording();
        const queued = await recording();
        const pause = { started: Promise.withResolvers(), continue: Promise.withResolvers() };
        t.after(() => pause.continue.resolve());
        pauseNext = pause;
        const inFlight = wide.append(input(256));
        await pause.started.promise;
        const before = appends;
        const waiting = queued.append(input(1));
        queued.destroy();
        await assert.rejects(waiting, { code: 'destroyed' });
        assert.equal(appends, before);
        pause.continue.resolve();
        await inFlight;
        wide.destroy();

        // The same 8 MiB input fits each writer's own journal. The fourth accepted copy cannot
        // fit their aggregate window, and must be captured before append resolves.
        const shared = input(128);
        const sessions = [];
        const firstCapture = captures;
        for (let i = 0; i < 4; i++) {
          const w = await recording();
          sessions.push(w);
          await w.append(shared);
        }
        // The victim's next command follows its queued rotation, including on a single-core host.
        await sessions[0].append(input(1, 128));
        assert.equal(
          captures - firstCapture,
          2,
          'the accepted writer and one idle journal were checkpointed',
        );
        const afterPressure = captures;
        await sessions.at(-1).append(input(128, 128));
        assert.equal(
          captures,
          afterPressure,
          'the active writer can use the space reclaimed from an idle journal',
        );
        for (const w of sessions) w.destroy();
        const reuse = await recording();
        await reuse.append(shared);
        assert.equal(captures, afterPressure, 'destroyed writers returned their journal allowance');
      },
    );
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

test('workers start on demand or ahead, handshake, retire when idle, and restart', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const workers = [];
  const { run, start } = jobs(loaded, () => {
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
  // Started ahead, workers wait for jobs, and the one already running counts.
  start(3);
  assert.equal(workers.length, 4);
  const ahead = [run(new Uint8Array([5])), run(new Uint8Array([6])), run(new Uint8Array([7]))];
  assert.equal(workers.length, 4, 'the jobs take the workers started for them');
  await settled();
  for (const worker of workers.slice(1)) {
    if (worker.sent.length === 1) worker.answer({ ready: true });
    worker.answer({ bytes: new Uint8Array([8]) });
  }
  await Promise.all(ahead);
  t.mock.timers.tick(30_000);
  assert(workers.every((worker) => worker.terminated));
});

test('failed startup, malformed messages, and timeouts reject instead of hanging', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const workers = [];
  const { run } = jobs(loaded, () => {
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
  await assert.rejects(unloaded.run(new Uint8Array()), /no module/);
  assert(workers.every((worker) => worker.terminated));
});

test('worker construction failure rejects, and later calls can recover', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const worker = new Worker();
  let failed = false;
  const { run } = jobs(loaded, () => {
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
  const { run } = jobs(loaded, () => {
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
