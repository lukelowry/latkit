import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';

const directory = process.env.LATKIT_TEST_PACKAGE ?? path.resolve(import.meta.dirname, '..');
const { compiled, jobs } = await import(pathToFileURL(path.join(directory, 'dist/jobs.js')).href);

const module = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
/** The jobs module, as the page loads it. */
const loaded = () => Promise.resolve(module);
/** Resolves once pending promises have settled. */
const settled = () => new Promise((resolve) => setImmediate(resolve));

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
  await assert.rejects(run(new Uint8Array()), /CSP/);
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
