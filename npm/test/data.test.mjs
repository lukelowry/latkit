// Tests patches written in TypeScript and read by latkit's WebAssembly. Both sides of the binary
// format must agree on every kind of value, and data must read back unchanged. Runs against the
// built package (`node npm/build.mjs compile npm`) or the installed one (LATKIT_TEST_PACKAGE).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';

const directory = process.env.LATKIT_TEST_PACKAGE ?? path.resolve(import.meta.dirname, '..');
const { load, Data, Handle, Patch, Tiles, TileWriter, reference, field } = await import(
  pathToFileURL(path.join(directory, 'dist/index.js')).href
);
// Node has no workers to start, so the jobs module, which reads GeoJSON, runs on this thread.
const [wasm, jobs] = ['latkit', 'latkit_jobs'].map(
  (name) => new WebAssembly.Module(fs.readFileSync(path.join(directory, `pkg/${name}_bg.wasm`))),
);
await load({ wasm, jobs });

/** Yields `bytes` in chunks of `size`, as a socket might deliver them. */
function* pieces(bytes, size) {
  for (let at = 0; at < bytes.length; at += size) yield bytes.subarray(at, at + size);
}

/** The ids of `table` in `data`, in row order. */
const ids = (data, table) => data.query({ of: table }).ids;

/** Resolves with the next `type` event of `writer`, or rejects after 5 seconds. */
const next = (writer, type) =>
  new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`no ${type} event`)), 5000);
    const off = writer.on(type === 'published' ? 'update' : type, (value) => {
      if (type === 'published' && value.kind !== 'published') return;
      clearTimeout(timer);
      off();
      resolve(value);
    });
  });

/** Captures one producer-emitted frame update and verifies its accepted cursor. */
async function framesFrom(writer, patch) {
  let frames;
  const off = writer.on('update', (update) => {
    if (update.kind === 'frames') frames = update;
  });
  try {
    const cursor = await writer.append(patch);
    assert.deepEqual(cursor, { recording: frames.recording, seq: frames.seq });
    return frames;
  } finally {
    off();
  }
}

test('replacing the final frame gives the same envelope before and after serialization', async (t) => {
  const data = new Data('history').replace('t', [1]);
  t.after(() => data.destroy());
  data.append('t', [0, 1, 2, 3, 4, 5, 6, 7], { x: [1, 1, 1, 1, 1, 1, 1, 9999] });
  const before = data.toBytes();
  for (const [first, time] of [
    [7, 4.5],
    [10, 6],
  ]) {
    assert.throws(() => data.frames('t', 'x', { kind: 'frames', first, at: [time], values: [1] }), {
      code: 'invalid',
    });
    assert.deepEqual(data.toBytes(), before);
  }
  data.frames('t', 'x', { kind: 'frames', first: 7, at: [7], values: [1] });
  const restored = await Data.read(data.toBytes());
  t.after(() => restored.destroy());
  const request = { table: 't', field: 'x', range: [0, 7], spans: 1 };
  assert.deepEqual([...data.envelope(request).greatest], [1]);
  assert.deepEqual(restored.envelope(request), data.envelope(request));
});

test('sparse frame retries preserve history and every level respects the same timestamps', async (t) => {
  const make = () => {
    const data = new Data('sparse').replace('t', [1]);
    t.after(() => data.destroy());
    return data;
  };
  const bucket = {
    kind: 'buckets',
    level: 1,
    first: 1,
    at: [100, 107],
    values: [0, 7],
    buckets: [{ signature: new Uint8Array(32), mixed: new BigUint64Array() }],
  };
  const raw = (first, at) => ({ kind: 'frames', first, at: [at], values: [7] });
  const tail = raw(15, 107);
  const data = make().frames('t', 'x', bucket).frames('t', 'x', tail);
  const before = data.toBytes();
  data.frames('t', 'x', tail);
  assert.deepEqual(data.toBytes(), before);
  assert.deepEqual(data.describe().span, [100, 107]);
  const copy = await Data.read(data.toBytes());
  t.after(() => copy.destroy());
  assert.deepEqual(copy.describe().span, [100, 107]);

  for (const invalid of [raw(7, 101), raw(8, 101), raw(11, 108), raw(16, 8)]) {
    assert.throws(() => data.frames('t', 'x', invalid), { code: 'invalid' });
    assert.deepEqual(data.toBytes(), before);
    const reverse = make().frames('t', 'x', invalid);
    assert.throws(() => reverse.frames('t', 'x', bucket), { code: 'invalid' });
  }
  data.frames('t', 'x', { kind: 'frames', first: 15, at: [107, 107], values: [7, 8] });
  data.append('t', [108], { x: [9] });
  assert.deepEqual(data.describe().span, [100, 108]);
});

test('a sparse write on a snapshot keeps other versions out of its gap', async (t) => {
  const times = Array.from({ length: 8 }, (_, i) => i);
  for (const appendFirst of [true, false]) {
    const data = new Data('fork').replace('t', [1]).append('t', times, { x: times });
    const base = data.snapshot();
    t.after(() => {
      base.destroy();
      data.destroy();
    });
    const append = () =>
      data.append(
        't',
        times.map((i) => i + 8),
        { x: times.map(() => 5000) },
      );
    if (appendFirst) append().restore(base);
    data.frames('t', 'x', { kind: 'frames', first: 16, at: [16], values: [16] });
    const sparse = data.snapshot();
    t.after(() => sparse.destroy());
    if (!appendFirst) {
      data.restore(base);
      append();
    }
    const copy = await Data.read(sparse.toBytes());
    t.after(() => copy.destroy());
    for (const view of [sparse, copy]) {
      assert.equal(view.get('t', 1, 'x', { at: 10 }), null);
      assert.deepEqual(
        [...view.envelope({ table: 't', field: 'x', range: [0, 16], spans: 1 }).greatest],
        [16],
      );
    }
  }
});

test('fields join a recording as they are appended, and a listener that adds one takes its head', async (t) => {
  const files = new Map();
  const write = async (path, bytes) => {
    files.set(path, bytes);
  };
  const store = { put: write, publish: write, read: async (path) => files.get(path) };
  const base = new Patch('grid').axis('time', 's').replace('Bus', { count: 2 }).toBytes();
  const writer = await TileWriter.create(base, { store, recording: 'joined', chunk: 8 });
  t.after(() => writer.destroy());
  async function open() {
    const reader = await Tiles.live('grid', 'live.json', { fetch: store.read });
    t.after(() => reader.destroy());
    return reader;
  }
  // One feed of every field, and one of the fields its listener names.
  const [every, named] = [await open(), await open()];
  const received = [[], []];
  const listeners = received.map((frames) => (event) => {
    if (event.kind === 'frames')
      frames.push(structuredClone(event, { transfer: [event.bytes.buffer] }));
  });
  writer.on('update', listeners[0]);
  writer.on('update', listeners[1], { fields: [['Bus', 'v']] });
  const append = (field, start, count) =>
    writer.append(
      new Patch().append(
        'Bus',
        Float64Array.from({ length: count }, (_, i) => start + i),
        { [field]: new Float32Array(count * 2).fill(start + 1) },
      ),
    );
  assert.deepEqual(writer.fields, []);
  await append('v', 0, 16);
  await append('p', 0, 9);
  assert.deepEqual(writer.fields, [
    ['Bus', 'v'],
    ['Bus', 'p'],
  ]);
  assert.ok(received[0][1].bytes.length > received[1][1].bytes.length, 'p goes to one feed');
  for (const [i, reader] of [every, named].entries())
    for (const event of received[i]) await reader.apply(event);
  // A reader that opens a checkpoint holds every field, and keeps those its feed carries.
  await writer.checkpoint();
  const late = await open();
  assert.deepEqual(late.cursor, named.cursor);
  writer.on('update', listeners[1], {
    fields: [
      ['Bus', 'v'],
      ['Bus', 'p'],
    ],
  });
  await append('v', 16, 3);
  await assert.rejects(
    named.apply(received[0][2]),
    { code: 'invalid' },
    'entries of a field the reader does not hold',
  );
  // Frames end a field's history: `q` joins with its two frames, and more move it on.
  const ending = (first, at, values) =>
    new Patch().frames('Bus', 'q', { kind: 'frames', first, at, values });
  await writer.append(ending(0, [0, 1], [1, 2, 3, 4]));
  await writer.append(ending(1, [1, 2], [3, 4, 5, 6]));
  await assert.rejects(
    writer.append(ending(3, [3], [7, 8]).append('Bus', [4], { q: [9, 9] })),
    { code: 'invalid' },
    'appends or frames',
  );
  const final = await writer.finish();
  await late.apply(final);
  for (const [reader, i] of [
    [every, 0],
    [named, 1],
    [late, 1],
  ]) {
    for (const event of received[i].slice(2)) await reader.apply(event);
    await reader.apply(final);
    assert.deepEqual(reader.cursor, writer.cursor);
  }
  const text = (path) => JSON.parse(new TextDecoder().decode(files.get(path)));
  assert.deepEqual(
    text('frames.json').frames.map((field) => [field.field, field.chunk, field.index.domain]),
    [
      ['v', 8, [1, 17]],
      ['p', 8, [1, 1]],
      ['q', 8, [1, 6]],
    ],
  );
  assert.deepEqual(text('live.json').fields, [
    { table: 'Bus', field: 'v', chunk: 8 },
    { table: 'Bus', field: 'p', chunk: 8 },
    { table: 'Bus', field: 'q', chunk: 8 },
  ]);
  assert.deepEqual((await open()).cursor, writer.cursor);
});

test(
  'concurrent writers bound archive output, cancel queued work and retry a failed store',
  { timeout: 10_000 },
  async (t) => {
    // The first raw span alone exceeds the shared 8 MiB allowance, including its header.
    const rows = [262_144, 1, 1, 1];
    const axis = Float64Array.from({ length: 8 }, (_, i) => i);
    const entered = [];
    const holds = new Map();
    let blocking = true;
    const writers = await Promise.all(
      rows.map(async (count, id) => {
        const put = async (path) => {
          if (!blocking || !path.includes('/0/0/')) return;
          entered.push(id);
          const gate = Promise.withResolvers();
          holds.set(id, gate);
          await gate.promise;
        };
        const base = new Patch('grid').axis('time', 's').replace('Bus', { count }).toBytes();
        return TileWriter.create(base, {
          store: {
            read: async () => {
              throw Error('unexpected read');
            },
            put,
            publish: async () => {},
          },
          chunk: 8,
        });
      }),
    );
    t.after(() => {
      blocking = false;
      for (const gate of holds.values()) gate.resolve();
      for (const writer of writers) writer.destroy();
    });
    // In the local jobs runtime, every queued command gets a turn before setImmediate.
    for (const [id, writer] of writers.entries())
      await writer.append(
        new Patch('grid').append('Bus', axis, { v: new Float32Array(rows[id] * axis.length) }),
      );
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(entered, [0], 'an oversized span runs alone');
    const cancelled = writers.at(-1).finish();
    writers.at(-1).destroy();
    await assert.rejects(cancelled, { code: 'destroyed' });
    const failed = new Promise((resolve) => writers[0].on('error', resolve));
    holds.get(0).reject(Error('storage interrupted'));
    assert.match((await failed).message, /storage interrupted/);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(
      entered,
      [0, 1, 2],
      'small writes share the released capacity in arrival order',
    );
    let closed = false;
    const closing = writers[1].destroy().then(() => (closed = true));
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(closed, false, 'an active store write still owns its files');
    blocking = false;
    for (const gate of holds.values()) gate.resolve();
    await closing;
    const finished = await Promise.all([writers[0], writers[2]].map((writer) => writer.finish()));
    assert.ok(finished.every((event) => event.final && event.seq === 1n));
  },
);

test('a recording archives behind its appends, retries what failed, and resumes from its checkpoint', async () => {
  const files = new Map();
  const writes = [];
  // Publishing the path it accepts fails once.
  let fail = () => false;
  let held;
  const store = {
    async read(path) {
      assert(files.has(path), path);
      return files.get(path);
    },
    async put(path, bytes) {
      await held;
      if (files.has(path)) assert.deepEqual(files.get(path), bytes);
      files.set(path, bytes);
      writes.push(path);
    },
    async publish(path, bytes) {
      if (fail(path)) {
        fail = () => false;
        throw new Error('interrupted');
      }
      files.set(path, bytes);
      writes.push(path);
    },
  };
  const base = new Data('grid').axis('time', 's').replace('Bus', { count: 2 });
  let writer = await TileWriter.create(base, {
    recording: 'run',
    chunk: 8,
    store,
  });
  const reader = await Tiles.live('alias', 'live.json', { fetch: store.read });
  const frames = (start, n) =>
    new Patch('grid').append(
      'Bus',
      Float64Array.from({ length: n }, (_, i) => (start + i) / 240),
      { v: new Float32Array(n * 2).fill(start) },
    );
  writes.length = 0;
  const first = await framesFrom(writer, frames(0, 7));
  assert.deepEqual([first.recording, first.seq], ['run', 1n]);
  await reader.apply(first);
  assert.deepEqual(writes, [], 'no span is complete');
  // The batch that completes a span returns before the span is written, and archiving that
  // fails is reported, then tried again with the next batch.
  let release;
  held = new Promise((resolve) => (release = resolve));
  fail = () => true;
  const failed = next(writer, 'error');
  const second = await framesFrom(writer, frames(7, 3));
  assert.deepEqual(writes, [], 'the append did not wait for the store');
  release();
  held = undefined;
  assert.match((await failed).message, /interrupted/);
  const published = next(writer, 'published');
  // The batch it resolves with keeps its bytes, however the page reuses its own.
  const original = frames(10, 2).toBytes();
  const reused = Buffer.allocUnsafeSlow(original.length + 7).subarray(7);
  reused.set(original);
  const third = await framesFrom(writer, reused);
  reused.fill(0);
  assert.equal(new TextDecoder().decode(third.bytes.subarray(0, 4)), 'LR05');
  const ack = await published;
  assert.deepEqual([ack.seq, ack.archived[0][0]], [3n, 8n]);
  await reader.apply(ack);
  for (const update of [second, third, first]) await reader.apply(update);
  assert.deepEqual(reader.cursor, { recording: 'run', seq: 3n });
  writer.destroy();
  writer = await TileWriter.resume('grid', store);
  assert.equal(writer.cursor.seq, 0n);
  await assert.rejects(writer.finish(), { code: 'invalid' }, 'the batches are replayed first');
  const before = writes.length;
  const again = next(writer, 'published');
  for (const patch of [frames(0, 7), frames(7, 3), original]) await writer.append(patch);
  assert.deepEqual(await again, ack, 'the last publication is announced again');
  assert.equal(writes.length, before, 'replaying reuses the archive');
  fail = (path) => path === 'live.json';
  await assert.rejects(writer.checkpoint(), /interrupted/);
  const retryPath = writes.at(-1);
  await writer.checkpoint();
  assert.equal(writes.at(-2), retryPath, 'retry writes the same immutable checkpoint');
  const checkpointed = writes.length;
  await writer.checkpoint();
  assert.equal(writes.length, checkpointed, 'a checkpoint of nothing new writes nothing');
  const indexUrl = '/runs/42/live.json?token=a/b#cursor/c';
  const reads = [];
  const late = await Tiles.live('grid', indexUrl, {
    fetch(path) {
      reads.push(path);
      return store.read(path === indexUrl ? 'live.json' : path.slice('/runs/42/'.length));
    },
  });
  assert.equal(reads[0], indexUrl);
  assert.match(reads[1], /^\/runs\/42\/run\/checkpoints\/3-8\.latk$/, 'a name of its own');
  assert.deepEqual(late.cursor, reader.cursor);
  const batch = (seq) => ({ ...third, seq });
  await assert.rejects(late.apply(batch(5n)), { code: 'invalid' }, 'a gap');
  // A finish cut short after its last spans are written ends the recording there, resumed or not,
  // so no span is written again with other bytes.
  fail = (path) => path === 'frames.json';
  await assert.rejects(writer.finish(), /interrupted/);
  writer.destroy();
  const ending = await Tiles.live('grid', 'live.json', { fetch: store.read });
  await assert.rejects(
    ending.apply(batch(4n)),
    { code: 'invalid' },
    'a reader honors the recorded finish intent',
  );
  ending.destroy();
  writer = await TileWriter.resume('grid', store);
  await assert.rejects(writer.append(frames(12, 1)), { code: 'invalid' }, 'past its end');
  const final = await writer.finish();
  assert.equal(final.final, true);
  await assert.rejects(writer.append(frames(12, 1)), { code: 'invalid' }, 'finished');
  const done = writes.length;
  await writer.checkpoint();
  assert.equal(writes.length, done, 'the final archive already has its checkpoint');
  await late.apply(final);
  await assert.rejects(late.apply(batch(4n)), { code: 'invalid' });
  const archive = JSON.parse(new TextDecoder().decode(files.get('frames.json')));
  assert.deepEqual(archive.frames[0].frames, [0, 12]);
  assert.equal(archive.frames[0].index.last, 11 / 240);
  assert.deepEqual(await reader.describe(), {
    attribution: null,
    zooms: null,
    bounds: null,
    layers: [],
  });
  const recovered = await TileWriter.resume('grid', store);
  assert.deepEqual(recovered.cursor, reader.cursor);
  assert.deepEqual(await recovered.finish(), final);
  recovered.destroy();
  recovered.destroy();
  await assert.rejects(recovered.append(frames(12, 1)), { code: 'destroyed' });
  writer.destroy();
  late.destroy();
  reader.destroy();
  base.destroy();
});

test('destroying a writer rejects a source opening its finished checkpoint', async (t) => {
  const files = new Map();
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const write = async (path, bytes) => files.set(path, bytes);
  const base = new Patch('grid').axis('time', 's').replace('Bus', { count: 1 }).toBytes();
  const writer = await TileWriter.create(base, {
    recording: 'run',
    store: {
      put: write,
      publish: write,
      async read(path) {
        assert.equal(path, 'run/final.latk');
        entered.resolve();
        await release.promise;
        return files.get(path);
      },
    },
  });
  t.after(() => {
    release.resolve();
    writer.destroy();
  });
  await writer.append(new Patch().append('Bus', [0], { v: [1] }));
  await writer.finish();
  const opening = writer.source();
  await entered.promise;
  const queued = writer.source();
  writer.destroy();
  await Promise.all(
    [opening, queued].map((source) => assert.rejects(source, { code: 'destroyed' })),
  );
  release.resolve();
  await assert.rejects(writer.source(), { code: 'destroyed' });
});

test('live readers recover at a bad publication', async () => {
  const files = new Map();
  const store = {
    async read(path) {
      return files.get(path);
    },
    async put(path, bytes) {
      files.set(path, bytes);
    },
    async publish(path, bytes) {
      files.set(path, bytes);
    },
  };
  const base = new Data('grid').axis('time', 's').replace('Bus', { count: 100 });
  const writer = await TileWriter.create(base, {
    store,
    recording: 'run',
    chunk: 8,
    maxPendingBytes: 46_000,
  });
  // The index as created: readers below open before any publication the writer makes.
  const created = files.get('live.json');
  const at = Array.from({ length: 70 }, (_, i) => i);
  const patch = new Patch('grid').append('Bus', at, { v: new Float64Array(7000) });
  assert(patch.byteLength > 46_000);
  const tooLong = Uint8Array.from([0x4c, 0x54, 0x50, 0x31, 0, 0, 0, 0, 0, 0, 0, 0]);
  new DataView(tooLong.buffer).setBigUint64(4, 1n << 29n, true);
  await assert.rejects(
    writer.append(tooLong),
    { code: 'limit' },
    'an oversized LTP1 frame fails from the header',
  );
  const batch = await framesFrom(writer, patch);
  const zero = [0n, 0n, 0n, 0n, 0n, 0n, 0n];
  const control = (seq, row) => ({
    kind: 'published',
    recording: 'run',
    seq,
    archived: [row],
    final: true,
  });
  const fetch = async (p) => (p === 'live.json' ? created : store.read(p));
  const reader = await Tiles.live('grid', 'live.json', { fetch });
  // The last coordinate in the head of the field that joined.
  const corrupted = batch.bytes.slice();
  new DataView(corrupted.buffer).setFloat64(40, NaN, true);
  await assert.rejects(reader.apply({ ...batch, bytes: corrupted }), { code: 'invalid' });
  await assert.rejects(reader.apply({ ...batch, bytes: batch.bytes.subarray(1) }), {
    code: 'invalid',
  });
  assert.equal(reader.cursor.seq, 0n);
  await reader.apply(control(1n, zero));
  await assert.rejects(
    reader.apply(control(2n, zero)),
    { code: 'invalid' },
    'a conflicting final cannot extend the fence',
  );
  await assert.rejects(
    reader.apply(batch),
    { code: 'invalid' },
    'an ahead final disagreed with this batch',
  );
  assert.equal(reader.cursor.seq, 0n);
  await reader.apply(batch);
  await assert.rejects(
    reader.apply(control(1n, zero)),
    { code: 'invalid' },
    'invalid final at the head',
  );
  const another = await framesFrom(
    writer,
    new Patch().append('Bus', 70, { v: new Float32Array(100) }),
  );
  await reader.apply(another);
  const final = await writer.finish();
  await reader.apply(final);
  const reopened = await Tiles.live('grid', 'live.json', { fetch: store.read });
  assert.deepEqual(reopened.cursor, reader.cursor);
  await assert.rejects(reopened.apply({ ...another, seq: 3n }), { code: 'invalid' });
  reopened.destroy();
  reader.destroy();
  writer.destroy();
  base.destroy();
});

test('patches carry every kind of value through the bytes', async () => {
  const grid = new Data('grid').apply(
    new Patch('grid')
      .axis('time', 's')
      .replace('Bus', [101, 102, 103], {
        kv: Float64Array.of(230, 115, 69),
        vm: [1.01, null, 0.99],
        load: Float32Array.of(1.5, 2.5, 3.5),
        rank: Int32Array.of(-1, 0, 1),
        zone: Uint32Array.of(7, 8, 9),
        flag: Uint8Array.of(1, 0, 2),
        open: [true, null, false],
        name: ['North', null, 'Sü∂'],
        point: [[0, 1], null, [4, 5]],
        path: [
          [
            [0, 0],
            [1, 1],
          ],
          [],
          [
            [2, 2],
            [3, 3],
            [4, 4],
          ],
        ],
        area: [
          [
            [
              [
                [0, 0],
                [1, 0],
                [1, 1],
              ],
            ],
          ],
          null,
          [
            [
              [
                [5, 5],
                [6, 5],
                [6, 6],
              ],
            ],
            [
              [
                [7, 7],
                [8, 7],
                [8, 8],
              ],
            ],
          ],
        ],
      })
      .replace(
        'Branch',
        { count: 2 },
        {
          from: reference('Bus', [101, 102]),
          to: reference('Bus', Float64Array.of(102, NaN)),
        },
      )
      .replace('Named', ['a', 'b'], { x: [1, 2] }),
  );
  const get = (id, name) => grid.get('Bus', id, name);
  assert.equal(get(101, 'kv'), 230);
  assert.equal(get(102, 'vm'), null, 'null is missing');
  assert.equal(get(103, 'load'), 3.5);
  assert.equal(get(101, 'rank'), -1);
  assert.equal(get(102, 'zone'), 8);
  assert.deepEqual(
    [get(101, 'flag'), get(102, 'flag'), get(103, 'flag')],
    [true, false, true],
    'a Uint8Array holds booleans',
  );
  assert.deepEqual([get(101, 'open'), get(102, 'open'), get(103, 'open')], [true, null, false]);
  assert.deepEqual([get(101, 'name'), get(102, 'name'), get(103, 'name')], ['North', null, 'Sü∂']);
  assert.deepEqual(get(103, 'point'), [4, 5]);
  assert.equal(get(102, 'point'), null);
  assert.deepEqual(get(103, 'path'), [
    [2, 2],
    [3, 3],
    [4, 4],
  ]);
  assert.equal(get(102, 'path'), null, 'an empty geometry is missing');
  assert.equal(get(103, 'area').length, 2, 'two polygons');
  assert.equal(grid.get('Branch', 0, 'from'), 101, 'a reference reads as the referenced id');
  assert.equal(grid.get('Branch', 1, 'to'), null, 'a NaN id is a missing reference');
  assert.equal(grid.get('Named', 'b', 'x'), 2);
  const kinds = Object.fromEntries(
    grid
      .describe()
      .tables.find((t) => t.name === 'Bus')
      .fields.map((f) => [f.name, f.kind]),
  );
  assert.deepEqual(
    [kinds.kv, kinds.open, kinds.name, kinds.point, kinds.path, kinds.area],
    ['number', 'bool', 'text', 'point', 'path', 'polygons'],
  );
  // A dataset's bytes are the patch that builds it, so reading them back gives an equal dataset.
  const patch = await Patch.read(grid.toBytes());
  assert.equal(patch.byteLength, patch.toBytes().length);
  const again = new Data('grid').apply(patch);
  assert.deepEqual(again.describe(), grid.describe());
  assert.deepEqual(again.get('Bus', 103, 'area'), get(103, 'area'));
  grid.destroy();
  again.destroy();
});

test('changes apply in place, a snapshot keeps a version, and a patch names its dataset', () => {
  const data = new Data('grid').apply(new Patch().replace('Bus', [1, 2, 3], { x: [1, 2, 3] }));
  const before = data.snapshot();
  data.apply(
    new Patch()
      .set('Bus', [3, 4], { x: [30, 40] })
      .remove('Bus', [1])
      .append('Bus', [0, 1], { v: Float32Array.of(1, 2, 3, 4, 5, 6) })
      .append('Bus', 2, { v: [9] }, { ids: [4] }),
  );
  assert.deepEqual(ids(data, 'Bus'), [2, 3, 4]);
  assert.deepEqual(ids(before, 'Bus'), [1, 2, 3], 'the snapshot is unchanged');
  assert.equal(data.get('Bus', 4, 'x'), 40);
  assert.equal(data.get('Bus', 4, 'v', { at: 2 }), 9, 'the listed rows take the frame');
  assert.equal(data.get('Bus', 2, 'v', { at: 2 }), 4, 'other rows keep their last values');
  assert.deepEqual(data.describe().span, [0, 2]);
  data.apply(new Patch().forget(1));
  assert.deepEqual(data.describe().span, [1, 2]);
  assert.throws(() => data.apply(new Patch('weather')), { code: 'invalid' });
  assert.throws(() => data.apply(new Patch().set('Bus', [1], { x: ['a'] })), { code: 'invalid' });
  assert.equal(data.get('Bus', 2, 'x'), 2, 'a failed patch changes nothing');
  data.restore(before);
  assert.deepEqual(ids(data, 'Bus'), [1, 2, 3], 'restored to the snapshot');
  assert.throws(() => new Data('other').restore(before), { code: 'invalid' });
  data.destroy();
  before.destroy();
});

test('each change applies on its own, and tables write as their JSON form', () => {
  const data = new Data('grid')
    .axis('time', 's')
    .replace('Bus', [1, 2, 3], { x: [1, 2, 3] })
    .set('Bus', [4], { x: [4] })
    .remove('Bus', [1])
    .append('Bus', [0, 1], { v: Float32Array.of(1, 2, 3, 4, 5, 6) })
    .forget(1);
  assert.deepEqual(ids(data, 'Bus'), [2, 3, 4]);
  assert.deepEqual(data.describe().span, [1, 1]);
  assert.throws(() => data.set('Bus', [1], { x: ['a'] }), { code: 'invalid' });
  assert.equal(data.get('Bus', 2, 'x'), 2, 'a failed change changes nothing');
  const bus = data.table('Bus');
  assert.equal(bus.source, data);
  assert.equal(
    JSON.stringify({ vertices: bus, color: field('kv').from(data.table('Station')) }),
    '{"vertices":["grid","Bus"],"color":{"field":"kv","from":["grid","Station"]}}',
  );
  data.destroy();
});

test('typed arrays for numbered rows write what the same patch writes', () => {
  const [x, kv] = [Float32Array.of(1, 2, 3), Float64Array.of(138, 230, 500)];
  const moved = Float32Array.of(30, 40);
  const typed = new Data('grid')
    .set('Bus', { x, kv })
    .set('Bus', Uint32Array.of(2, 3), { x: moved });
  const patched = new Data('grid')
    .apply(new Patch().set('Bus', { x, kv }))
    .apply(new Patch().set('Bus', [2, 3], { x: moved }));
  assert.deepEqual(ids(typed, 'Bus'), [0, 1, 2, 3], 'an id past the last row adds a row');
  assert.equal(typed.get('Bus', 3, 'x'), 40);
  assert.equal(typed.get('Bus', 3, 'kv'), null, 'a field not written is missing in the new row');
  assert.deepEqual(typed.toBytes(), patched.toBytes());
  const fewer = Float32Array.of(7, 8);
  typed.replace('Bus', { count: 2 }, { x: fewer });
  patched.apply(new Patch().replace('Bus', { count: 2 }, { x: fewer }));
  assert.deepEqual(ids(typed, 'Bus'), [0, 1]);
  assert.deepEqual(typed.toBytes(), patched.toBytes());
  assert.throws(() => typed.set('Bus', { count: 2 }, { x: Float32Array.of(1) }), {
    code: 'invalid',
  });
  assert.equal(typed.get('Bus', 1, 'x'), 8, 'a failed write changes nothing');
  typed.destroy();
  patched.destroy();
});

test('mixed column writes agree byte for byte with patches and fail atomically', () => {
  const direct = new Data('grid');
  const framed = new Data('grid');
  const buses = {
    x: Float32Array.of(1, 2),
    y: [3, 4],
    label: ['A', 'B'],
    vm: [null, 1.01],
    online: Uint8Array.of(1, 0),
    point: [
      [1, 3],
      [2, 4],
    ],
  };
  const lines = { from: reference('Bus', ['a', null]), mw: Float64Array.of(10, -2) };
  const update = { label: ['South'], y: [12] };
  direct
    .replace('Bus', ['a', 'b'], buses)
    .replace('Line', [101, 500], lines)
    .set('Bus', ['b'], update);
  framed.apply(
    new Patch()
      .replace('Bus', ['a', 'b'], buses)
      .replace('Line', [101, 500], lines)
      .set('Bus', ['b'], update),
  );
  assert.deepEqual(direct.toBytes(), framed.toBytes());
  assert.throws(() => direct.replace('Bus', ['a', 'b'], { ...buses, x: [1] }), { code: 'invalid' });
  assert.deepEqual(direct.toBytes(), framed.toBytes());
  direct.destroy();
  framed.destroy();
});

test('text offsets survive adjacent ASCII, Unicode, empty and missing bus names', () => {
  const name = [
    'Bus 12',
    'A'.repeat(32),
    'B'.repeat(33),
    'Bus Î”',
    '⚡',
    'ðŸ˜€',
    '',
    null,
    'Bus 13',
  ];
  const grid = new Data('grid').replace('Bus', { name });
  assert.deepEqual(
    name.map((_, i) => grid.get('Bus', i, 'name')),
    name,
  );
  grid.destroy();
});

test('typed coordinate subarrays encode one owned operation per append', () => {
  const at = Float64Array.of(-99, 0.25, 1.5, 99).subarray(1, 3);
  const v = Float32Array.of(-99, 10, 20, 99).subarray(1, 3);
  const patch = new Patch().append('Bus', at, { v });
  at.set([2, 3]);
  v.set([30, 40]);
  patch.append('Bus', at, { v });
  at.fill(99);
  v.fill(99);

  const expected = new Patch()
    .append('Bus', [0.25, 1.5], { v: Float32Array.of(10, 20) })
    .extend(new Patch().append('Bus', [2, 3], { v: Float32Array.of(30, 40) }));
  assert.deepEqual(patch.toBytes(), expected.toBytes());
  const data = new Data('grid').replace('Bus', [7]).apply(patch);
  for (const [t, value] of [
    [0.25, 10],
    [1.5, 20],
    [2, 30],
    [3, 40],
  ])
    assert.equal(data.get('Bus', 7, 'v', { at: t }), value);

  data.append('Bus', Float64Array.of(4), { v: [50] }, { ids: [7] });
  assert.equal(data.get('Bus', 7, 'v', { at: 4 }), 50);
  data.destroy();
});

test('an empty batch declares a sampled field before its first coordinate', () => {
  const data = new Data('grid').replace('Bus', [7]);
  data.append('Bus', new Float64Array(), { v: new Float32Array() });
  const description = data.describe();
  assert.deepEqual(description.tables[0].fields, [{ name: 'v', kind: 'sampled' }]);
  assert.equal(description.span, null);
  data.append('Bus', Float64Array.of(4), { v: [50] });
  assert.deepEqual(data.describe().span, [4, 4]);
  assert.equal(data.get('Bus', 7, 'v', { at: 4 }), 50);
  data.destroy();
});

test('appended frames retain their values', () => {
  const frame = new Float32Array(2);
  const patch = new Patch().replace('Bus', [1, 2], { x: [1, 2] });
  for (let f = 0; f < 4; f++) {
    frame.set([f, 10 * f]);
    patch.append('Bus', f, { v: frame });
  }
  const data = new Data('grid').apply(patch);
  const v = (at) => data.get('Bus', 2, 'v', { at });
  assert.deepEqual([v(0), v(1), v(2), v(3)], [0, 10, 20, 30], 'each frame copied when appended');
  const envelope = data.envelope({ table: 'Bus', field: 'v', range: [0, 4], spans: 2, ids: [2] });
  assert.deepEqual([...envelope.at], [0, 2, 4]);
  assert.deepEqual(
    [...envelope.least, ...envelope.greatest],
    [0, 20, 10, 30],
    'row 2, span by span',
  );
  assert.throws(() => data.envelope({ table: 'Nope', field: 'v', range: [0, 1], spans: 1 }), {
    code: 'invalid',
    path: 'Nope',
  });
  data.destroy();
});

test('sampled patches preserve raw frames and complete buckets across gaps', async () => {
  const data = new Data('grid').apply(new Patch().replace('Bus', [1, 2], { x: [1, 2] }));
  data.apply(
    new Patch()
      .frames('Bus', 'v', {
        kind: 'frames',
        first: 100,
        at: Float64Array.of(0, 100, 101, 999).subarray(1, 3),
        values: Float32Array.of(1, 2, 3, 4),
      })
      .frames('Bus', 'v', {
        kind: 'buckets',
        buckets: [{ signature: new Uint8Array(32), mixed: new BigUint64Array() }],
        level: 1,
        first: 0,
        at: [0, 7],
        values: [0.5, 0.25, 1.5, 1.25],
      }),
  );
  assert.deepEqual(data.describe().span, [0, 101]);
  assert.equal(data.get('Bus', 2, 'v', { at: 101 }), 4);
  assert.equal(data.get('Bus', 1, 'v', { at: 50 }), null, 'a gap has no frame');
  assert.throws(
    () => data.frames('Bus', 'v', { kind: 'frames', first: 90, at: [101], values: [1, 2] }),
    { code: 'invalid' },
  );
  const again = new Patch().frames('Bus', 'v', {
    kind: 'frames',
    first: 100,
    at: [100],
    values: [1, 2],
  });
  assert.throws(() => data.apply(again), { code: 'invalid' }, 'frames already stored');
  assert.throws(
    () =>
      new Patch().frames('Bus', 'v', {
        kind: 'buckets',
        buckets: [{ signature: new Uint8Array(32), mixed: new BigUint64Array() }],
        level: 1,
        first: 0,
        at: [0, 7, 9],
        values: [1],
      }),
    { code: 'invalid' },
  );
  const back = new Data('grid').apply(await Patch.read(data.toBytes()));
  assert.deepEqual(back.describe(), data.describe());
  assert.equal(back.get('Bus', 1, 'v', { at: 100.5 }), 1);
  data.destroy();
  back.destroy();
});

test('a failed change leaves the patch unchanged', () => {
  const patch = new Patch().set('Bus', [1], { x: [1] });
  const bytes = patch.toBytes();
  assert.throws(() => patch.set('Bus', [2], { x: [1, 'two'] }), { code: 'invalid', path: 'Bus.x' });
  // An error says where as a path and as its steps, and why without either. A name with a dot, or
  // of digits, stays one step, whether the package or the bindings threw.
  const named = { code: 'invalid', path: 'power.grid.01', steps: ['power.grid', '01'] };
  assert.throws(() => new Patch().set('power.grid', [1], { '01': [1, 'two'] }), named);
  assert.throws(
    () =>
      new Data('grid').apply(
        new Patch().set('power.grid', [1], { '01': [1] }).set('power.grid', [1], { '01': ['a'] }),
      ),
    (error) => {
      assert.equal(error.code, 'invalid');
      assert.equal(error.message, `${error.path}: ${error.reason}`);
      assert.deepEqual(error.steps.slice(-2), named.steps);
      assert(error.path.endsWith(named.path) && !error.reason.startsWith(error.path));
      return true;
    },
  );
  assert.throws(() => patch.remove('Bus', [1.5]), { code: 'invalid' });
  assert.deepEqual(patch.toBytes(), bytes);
  const extended = new Patch().set('Bus', [2], { x: [2] }).extend(patch);
  const data = new Data('grid').apply(extended);
  assert.deepEqual(ids(data, 'Bus'), [2, 1]);
  data.destroy();
});

test('patches stream back to back, split anywhere, and reject oversized frames', async () => {
  const sent = [
    new Patch('grid').replace('Bus', [7, 8, 9], { x: [1, 2, 3] }),
    new Patch().set('Bus', [7], { x: [10] }),
    new Patch().remove('Bus', [8]),
  ];
  const stream = new Uint8Array(sent.flatMap((p) => [...p.toBytes()]));
  for (const size of [1, 3, 64, stream.length]) {
    const data = new Data('grid');
    const read = [];
    for await (const patch of Patch.stream(pieces(stream, size))) {
      read.push(patch.data);
      data.apply(patch);
    }
    assert.deepEqual(read, ['grid', undefined, undefined]);
    assert.deepEqual(ids(data, 'Bus'), [7, 9]);
    assert.equal(data.get('Bus', 7, 'x'), 10);
    data.destroy();
  }
  const long = new Patch('grid').replace('Bus', [1], { name: ['x'.repeat(100)] }).toBytes();
  const read = (stream, options) => Array.fromAsync(Patch.stream(stream, options));
  await assert.rejects(read(pieces(long, 16), { limit: 64 }), { code: 'limit' });
  await assert.rejects(read(pieces(long, 16), { limit: 4 }), { code: 'invalid', path: 'limit' });
  await assert.rejects(read(pieces(long.subarray(0, 40), 16)), /ended inside a patch/);
  const json = new TextEncoder().encode('{"not": "latkit"}');
  await assert.rejects(read([json]), { code: 'invalid' });
});

test('failed fetches are io errors, and aborting one rejects as cancelled', async (t) => {
  const missing = new Response('gone', { status: 404 });
  await assert.rejects(Patch.read(missing), { code: 'io' });
  await assert.rejects(Data.read(new Response('gone', { status: 404 })), { code: 'io' });
  t.mock.method(globalThis, 'fetch', async (url, { signal }) => {
    signal?.throwIfAborted();
    throw new TypeError(`${url}: no network`);
  });
  await assert.rejects(Patch.read('https://example.invalid/p.latk'), { code: 'io' });
  await assert.rejects(Data.read('https://example.invalid/d.latk'), { code: 'io' });
  // Like a real fetch, this one rejects with the abort's reason before latkit hears of the abort.
  globalThis.fetch.mock.mockImplementation(
    (url, { signal }) =>
      new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason))),
  );
  const controller = new AbortController();
  const reading = Patch.read('https://example.invalid/p.latk', { signal: controller.signal });
  controller.abort();
  await assert.rejects(reading, { code: 'cancelled' });
});

test('blobs and streams read within their signal, fail as io, and cancel when stopped', async () => {
  const bytes = new Patch().axis('t', 's').toBytes();
  const length = async (source) => (await Patch.read(source)).toBytes().length;
  assert.equal(await length(new Blob([bytes])), bytes.length);
  assert.equal(
    await length(
      (async function* () {
        yield bytes;
      })(),
    ),
    bytes.length,
  );
  const stopped = AbortSignal.abort('stop');
  await assert.rejects(Patch.read(new Blob([bytes]), { signal: stopped }), { code: 'cancelled' });
  const failing = () =>
    new ReadableStream({
      pull() {
        throw new Error('the socket closed');
      },
    });
  const closed = (error) => error.code === 'io' && error.cause.message === 'the socket closed';
  await assert.rejects(Patch.read(failing()), closed);
  await assert.rejects(async () => {
    for await (const patch of Patch.stream(failing())) void patch;
  }, closed);
  const cancelled = [];
  const stalled = () =>
    new ReadableStream({ pull: () => new Promise(() => {}), cancel: (why) => cancelled.push(why) });
  const controller = new AbortController();
  const reading = Patch.read(stalled(), { signal: controller.signal });
  controller.abort('stop');
  await assert.rejects(reading, { code: 'cancelled', cause: 'stop' });
  await assert.rejects(Data.read(stalled(), { signal: stopped }), { code: 'cancelled' });
  assert.deepEqual(cancelled, ['stop', 'stop'], 'a stream stopped mid-read or before is cancelled');
});

test('a call given no signal times out once, and cancels the read it gave up on', async (t) => {
  // The default deadline, shortened so the test is quick.
  const timeout = AbortSignal.timeout.bind(AbortSignal);
  t.mock.method(AbortSignal, 'timeout', () => timeout(20));
  const cancelled = [];
  const stalled = new ReadableStream({
    pull: () => new Promise(() => {}),
    cancel: (why) => cancelled.push(why?.name),
  });
  await assert.rejects(Data.read(stalled), { code: 'timeout' });
  await new Promise((settled) => setTimeout(settled, 0));
  assert.deepEqual(cancelled, ['TimeoutError'], 'the stalled read is cancelled');
  assert.equal(stalled.locked, false, 'and its lock released');
});

test('an object frees its memory once, even when its own cleanup throws', () => {
  let freed = 0;
  class Thing extends Handle {
    constructor() {
      super({ free: () => freed++ }, 'thing');
    }
    freeing() {
      throw new Error('cleanup failed');
    }
  }
  const thing = new Thing();
  assert.throws(() => thing.destroy(), /cleanup failed/);
  assert.equal(freed, 1, 'freed although its cleanup failed');
  thing.destroy();
  assert.equal(freed, 1, 'and only once');
});

test('Data.read detects JSON, latkit bytes, and GeoJSON by their first bytes', async () => {
  const document = {
    name: 'grid',
    patch: [{ replace: { table: 'Bus', ids: { count: 2 }, fields: { x: [1, 2] } } }],
  };
  const loaded = await Data.read(document);
  assert.equal(loaded.get('Bus', 1, 'x'), 2);
  const text = await Data.read(new TextEncoder().encode(JSON.stringify(document)));
  assert.deepEqual(text.describe(), loaded.describe(), 'a document read from its bytes');
  const read = await Data.read(loaded.toBytes(), { name: 'renamed' });
  assert.equal(read.name, 'renamed');
  const patch = await Patch.read([{ set: { table: 'Bus', ids: [1], fields: { x: [20] } } }]);
  assert.equal(read.apply(patch).get('Bus', 1, 'x'), 20);
  const geojson = new TextEncoder().encode(
    JSON.stringify({
      type: 'FeatureCollection',
      features: [
        { type: 'Feature', properties: { n: 1 }, geometry: { type: 'Point', coordinates: [1, 2] } },
      ],
    }),
  );
  const places = await Data.read(geojson, { name: 'places' });
  assert.deepEqual(places.get('points', 0, 'geometry'), [1, 2]);
  await assert.rejects(Data.read(geojson), { code: 'invalid' }, 'GeoJSON needs a name');
  // A job reads GeoJSON, and says why it could not, as reading it without a job does.
  const broken = new TextEncoder().encode('{"type": "Feature", "geometry": 3}');
  await assert.rejects(Data.read(broken, { name: 'places' }), (error) => {
    assert.equal(error.code, 'invalid');
    assert.match(error.reason, /^not GeoJSON: /);
    return true;
  });
  // An aborted signal rejects a call whether or not what it waits for is ready, as the load is.
  const aborted = AbortSignal.abort();
  await assert.rejects(Data.read(geojson, { name: 'places', signal: aborted }), {
    code: 'cancelled',
  });
  await assert.rejects(load({ signal: aborted }), { code: 'cancelled' });
  for (const data of [loaded, text, read, places]) data.destroy();
});

test('queries filter, sort, page, and count', () => {
  const data = new Data('grid').apply(
    new Patch().replace('Branch', [7, 8, 9], {
      loading: [40, 120, 95],
      name: ['Ash', 'Birch', 'Cedar'],
    }),
  );
  const hot = data.query({
    of: 'Branch',
    filter: field('loading').gt(90),
    sort: [[field('loading'), 'descending']],
    select: { name: '$name', loading: '$loading' },
    limit: 1,
  });
  assert.deepEqual(hot.ids, [8]);
  assert.equal(hot.total, 2, 'rows matched before paging');
  assert.ok(hot.fields.loading instanceof Float64Array);
  const named = data.query({ of: 'Branch', filter: field('name').contains('ED') });
  assert.deepEqual(named.ids, [9], 'contains ignores case');
  assert.deepEqual(data.query({ of: 'Branch', ids: [9, 7] }).ids, [9, 7], 'ids keep their order');
  data.destroy();
});

test('the patch fixture and frame indexes past 2^32 agree with Rust', () => {
  const fixture = Buffer.from(
    fs
      .readFileSync(
        new URL('../../crates/latkit/tests/fixtures/patch.hex', import.meta.url),
        'utf8',
      )
      .trim(),
    'hex',
  );
  const patch = new Patch().frames('T', 'v', {
    kind: 'frames',
    first: 2 ** 32 + 3,
    at: [0, 1],
    values: [1, 2],
  });
  assert.deepEqual(Buffer.from(patch.toBytes()), fixture);
  const data = new Data('test').apply(new Patch().replace('T', { count: 1 }).extend(patch));
  data.apply(new Patch().append('T', 2, { v: [3] }));
  assert.equal(data.get('T', 0, 'v'), 3);
  assert.deepEqual(data.describe().span, [0, 2]);
  data.destroy();
  assert.throws(
    () =>
      new Patch().frames('T', 'v', {
        kind: 'frames',
        first: Number.MAX_SAFE_INTEGER,
        at: [0],
        values: [1],
      }),
    /safe/,
  );
});

test('query fields preserve arbitrary names as own properties', () => {
  const data = new Data('test').apply(
    new Patch().replace('T', [1], { ['__proto__']: [42], constructor: [7] }),
  );
  const fields = data.query({ of: 'T' }).fields;
  assert.deepEqual(Object.keys(fields), ['__proto__', 'constructor']);
  assert.equal(fields.__proto__[0], 42);
  data.destroy();
});

test('stream rejects oversized headers and cancels owned readers on early termination', async () => {
  let cancelled = 0;
  const frame = new Patch().axis('t', 's').toBytes();
  const oversized = new Uint8Array(2 << 20);
  oversized.set(frame);
  // The frame's length follows the 4-byte magic.
  new DataView(oversized.buffer).setBigUint64(4, BigInt(oversized.length), true);
  const stream = new ReadableStream({
    start(c) {
      c.enqueue(oversized);
    },
    cancel() {
      cancelled++;
    },
  });
  await assert.rejects(async () => {
    for await (const patch of Patch.stream(stream, { limit: 1024 })) void patch;
  }, /longer/);
  assert.equal(cancelled, 1);
  assert.equal(stream.locked, false);
  const many = new ReadableStream({
    start(c) {
      c.enqueue(new Uint8Array([...frame, ...frame]));
    },
    cancel() {
      cancelled++;
    },
  });
  for await (const patch of Patch.stream(many)) {
    assert.equal(patch.toBytes().length, frame.length);
    break;
  }
  assert.equal(cancelled, 2);
  assert.equal(many.locked, false);
});
