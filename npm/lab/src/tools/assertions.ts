import {
  Data,
  type QueryResult,
  type LiveUpdate,
  type Snapshot,
  Patch,
  reference,
  field,
  when,
  coordinate,
  selected,
  hovered,
  zoom,
  pointer,
  elapsed,
  related,
  meters,
  units,
  icon,
  symbol,
  colormaps,
  colormapCss,
  Playhead,
  Shot,
  Gpu,
  View,
  Tiles,
  TileStore,
  TileWriter,
  load,
} from 'latkit';
import { json } from '../ui.ts';
function assert(ok: unknown, message: string): asserts ok {
  if (!ok) throw Error(message);
}
function numberAt(q: QueryResult, key: string, i: number) {
  const column = q.fields[key];
  assert(column && !('ids' in column), 'Missing column ' + key);
  const n = column[i];
  assert(typeof n === 'number', 'Expected numeric ' + key);
  return n;
}
type Resource = { destroy(): void | Promise<void> };
type Own = <T extends Resource>(resource: T) => T;
function entry(name: string, about: string, fn: (use: Own) => object | Promise<object>) {
  return {
    name,
    about,
    run: async () => {
      await load();
      const owned: Resource[] = [];
      const use: Own = (x) => {
        owned.push(x);
        return x;
      };
      try {
        return JSON.parse(json(await fn(use))) as unknown;
      } finally {
        for (const x of owned.reverse()) await x.destroy();
      }
    },
  };
}
export const checks = [
  entry(
    'Typed data & references',
    'Binary round trip, references and sorted queries.',
    async (use) => {
      const d = use(
        new Data('lab')
          .replace('Bus', [10, 20, 30], {
            name: ['West', 'East', 'Hill'],
            v: new Float64Array([0.8, 1, 1.2]),
            ok: [true, true, false],
          })
          .set('Link', [1, 2], {
            from: reference('Bus', [10, 20]),
            to: reference('Bus', [20, 30]),
          }),
      );
      const clone = use(await Data.read(d.toBytes()));
      const q = clone.query({
        of: 'Bus',
        filter: field('v').gt(0.9),
        sort: [[field('v'), 'descending']],
        limit: 1,
        select: { pct: field('v').mul(100) },
      });
      assert(
        q.total === 2 && q.ids[0] === 30 && Math.abs(numberAt(q, 'pct', 0) - 120) < 0.01,
        'Unexpected filter, sorting or expression value',
      );
      const from = clone.query({ of: 'Link' }).fields.from;
      assert(from && 'ids' in from && from.ids[1] === 20, 'Reference lost');
      return { bytes: d.toBytes().length, description: clone.describe(), query: q };
    },
  ),
  entry('Patch stream', 'Chunk boundaries, removals and snapshot restore.', async (use) => {
    const d = use(new Data('lab')),
      a = new Patch('lab').replace('Item', [1, 2], { n: [7, 9] }),
      b = new Patch('lab')
        .set('Item', [2], { n: [42] })
        .extend(new Patch('lab').remove('Item', [1]));
    const first = await Patch.read(a.toBytes());
    assert(first.byteLength === a.toBytes().byteLength, 'Unexpected patch length');
    const bytes = new Uint8Array([...a.toBytes(), ...b.toBytes()]);
    const chunks = new ReadableStream<Uint8Array>({
      start(controller) {
        for (let i = 0; i < bytes.length; i += 9) controller.enqueue(bytes.slice(i, i + 9));
        controller.close();
      },
    });
    let snap: Snapshot | undefined,
      n = 0;
    for await (const p of Patch.stream(chunks)) {
      d.apply(p);
      if (!n++) snap = use(d.snapshot());
    }
    assert(
      n === 2 && d.get('Item', 2, 'n') === 42 && d.query({ of: 'Item' }).total === 1,
      'Changes did not apply',
    );
    assert(snap, 'Missing snapshot');
    d.restore(snap);
    assert(d.get('Item', 2, 'n') === 9, 'Snapshot changed');
    d.remove('Item', [2]);
    assert(d.describe().tables[0]?.rows === 1, 'Remove failed');
    return { patches: n, bytes: bytes.length, restored: snap.query({ of: 'Item' }) };
  }),
  entry('Expression engine', 'Arithmetic, logic, text and missing values.', (use) => {
    const d = use(
      new Data('lab').set('Item', [1, 2], {
        x: [2, 4],
        name: ['Alpha', 'Beta'],
        optional: [null, 7],
      }),
    );
    const x = field('x'),
      n = field('name');
    const select = {
      math: x.add(2).mul(4).sub(2).div(2).rem(5),
      power: x.pow(2).sqrt(),
      unary: x.neg().abs().ln().exp().floor(),
      bounded: x.min(4).max(2).clamp(2, 3),
      trig: x.sin().pow(2).add(x.cos().pow(2)),
      logic: x.ge(2).and(x.lt(5)).and(x.ne(0)).or(x.le(0)).not(),
      text: n.is('Alpha').or(n.contains('eta')),
      match: n.match([['Alpha', 20]], 3),
      fallback: field('optional').fallback(8),
      condition: when(x.eq(2)).then(4).when(x.gt(3)).then(7).otherwise(0),
    };
    const q = d.query({ of: 'Item', select });
    assert(
      numberAt(q, 'math', 0) === 2 &&
        numberAt(q, 'power', 1) === 4 &&
        numberAt(q, 'condition', 1) === 7 &&
        numberAt(q, 'fallback', 0) === 8 &&
        Math.abs(numberAt(q, 'trig', 1) - 1) < 0.001,
      'Expression output mismatch',
    );
    return {
      values: q.fields,
      sceneInputs: [
        coordinate(),
        related(),
        pointer(),
        selected(),
        hovered(),
        zoom(),
        elapsed(),
        x.of('parent'),
        x.from(d.table('Item')),
        x.scale(0, 1),
        x.brightness(1.1),
        units(3),
        meters(5),
      ],
    };
  }),
  entry('Samples & envelopes', 'Interpolation, step, lag, extrema and retention.', (use) => {
    const d = use(new Data('lab').axis('time', 's').set('Sensor', [1], { name: ['A'] }));
    d.append('Sensor', [0, 1, 2], { v: [3, 9, 5] });
    d.frames('Sensor', 'v', { kind: 'frames', first: 3, at: [3], values: [11] });
    const q = d.query({
      of: 'Sensor',
      at: 1.5,
      select: { linear: field('v'), step: field('v').step(), lag: field('v').lag(0.5) },
    });
    const env = d.envelope({ table: 'Sensor', field: 'v', range: [0, 3], spans: 1 });
    assert(
      numberAt(q, 'linear', 0) === 7 &&
        numberAt(q, 'step', 0) === 9 &&
        env.least[0] === 3 &&
        env.greatest[0] === 11,
      'Unexpected sample or extrema',
    );
    d.forget(1);
    return { values: q.fields, env, retained: d.describe().span };
  }),
  entry('Live archive', 'OPFS, live updates, checkpoints and resume.', async (use) => {
    const folder = 'lab-' + crypto.randomUUID(),
      root = await navigator.storage.getDirectory();
    const base = use(new Data('lab').axis('time', 's').set('Sensor', [1], { name: ['Probe'] }));
    let writer, reader;
    try {
      const store = await TileStore.opfs(folder);
      writer = await TileWriter.create(base, { store, chunk: 8 });
      reader = await Tiles.live('lab', 'live.json', { fetch: (path) => store.read(path) });
      const updates: LiveUpdate[] = [];
      writer.on('update', (u) => updates.push(u));
      await writer.append(new Patch('lab').append('Sensor', [0, 1, 2], { v: [8, 9, 10] }));
      await writer.checkpoint();
      for (const event of updates) await reader.apply(event);
      assert(reader.cursor.seq === writer.cursor.seq, 'Live cursors differ');
      const cursor = reader.cursor;
      reader.destroy();
      reader = null;
      await writer.destroy();
      writer = await TileWriter.resume('lab', store);
      assert(writer.cursor.seq === cursor.seq, 'Checkpoint changed on resume');
      await writer.append(new Patch('lab').append('Sensor', 3, { v: [12] }));
      const fields = writer.fields,
        final = await writer.finish();
      assert(final.final && final.seq === 2n, 'Publication did not finalize');
      return { updates: updates.map((x) => x.kind), cursor, fields, final };
    } finally {
      reader?.destroy();
      await writer?.destroy();
      await root.removeEntry(folder, { recursive: true }).catch(() => {});
    }
  }),
  entry('Time tiles', 'One day of history via a custom fetch hook.', async (use) => {
    let fetched = 0;
    const t = new Tiles('scada', location.origin + '/history/frames.json', {
      fetch: async (url, range) => {
        const res = await fetch(url, {
          headers: range ? { Range: 'bytes=' + range[0] + '-' + (range[1] - 1) } : {},
        });
        if (!res.ok) throw Error('HTTP ' + res.status);
        fetched++;
        return new Uint8Array(await res.arrayBuffer());
      },
    });
    const description = await t.describe();
    t.refresh();
    const v = use(
      await View.create(
        null,
        { space: 'plot', marks: [{ lines: t.table('Signal'), trace: 'value' }] },
        { camera: { x: [0, 86400] } },
      ),
    );
    const im = use(
      await new Shot([480, 240], { views: [v] }).image({ signal: AbortSignal.timeout(30000) }),
    );
    assert(fetched > 1 && !v.failures.length, 'No history fetched or scene rejected');
    return { fetched, description, width: im.width };
  }),
  entry('Colormaps & symbols', 'Catalog gradients, SVG paths and bitmap icons.', () => {
    const all = colormaps();
    const gradients = all.map((m) => colormapCss(m.name));
    assert(
      gradients.length > 0 && gradients.every((g) => g.includes('gradient')),
      'Missing CSS colormap',
    );
    return {
      count: all.length,
      sample: gradients[0],
      mapped: field('x').colormap('viridis').domain('all').center(1).exponent(2),
      symbol: symbol('M0 0L1 0L1 1Z'),
      icon: icon([{ width: 1, height: 1, data: new Uint8ClampedArray([0, 120, 255, 255]) }], 0),
    };
  }),
  entry(
    'Playback & synchronization',
    'Shared playhead, reverse, loop and live updates.',
    async (use) => {
      const h = use(new Playhead({ span: [0, 1], at: 0.5, atEnd: 'loop' }));
      h.play(-1);
      assert(h.rate === -1 && h.playing, 'Reverse playback did not start');
      h.pause();
      h.atEnd = 'stop';
      h.at = 1;
      h.atEnd = 'wait';
      h.play();
      h.span = [0, 2];
      const d = use(
        new Data('lab')
          .axis('time', 's')
          .replace('S', [1], { q: [1] })
          .append('S', [0, 1, 2], { v: [0, 1, 0] }),
      );
      const scene = { space: 'plot' as const, marks: [{ lines: d.table('S'), trace: 'v' }] };
      const a = use(await View.create(null, scene, { playhead: h })),
        b = use(await View.create(null, scene, { playhead: h }));
      assert(h.at === 2 && a.at === 2 && b.at === 2, 'Live end did not advance');
      h.pause();
      h.at = 0.5;
      assert(Number(a.at) === 0.5 && Number(b.at) === 0.5, 'Linked views did not seek together');
      return { span: h.span, at: a.at, mode: h.atEnd };
    },
  ),
  entry(
    'Screen space & picking',
    'Projection, selection, neighbors and empty hits.',
    async (use) => {
      const d = use(
        new Data('lab')
          .replace('Node', [1, 2], { x: [0, 40], y: [0, 40] })
          .set('Line', [1], { from: reference('Node', [1]), to: reference('Node', [2]) }),
      );
      const row = { data: 'lab', table: 'Node', id: 1 };
      const cv = elCanvas();
      try {
        const v = use(
          await View.create(cv, {
            space: 'plane',
            ease: 0,
            marks: [
              { edges: d.table('Line'), ends: ['from', 'to'] },
              { vertices: d.table('Node'), position: ['$x', '$y'], radius: 10 },
            ],
          }),
        );
        const initial = await v.framed({ signal: AbortSignal.timeout(12000) });
        v.insets = [4, 8, 12, 16];
        assert(v.insets.join() === '4,8,12,16', 'View insets changed');
        await v.fit({ tables: [d.table('Node')] });
        await v.done({ signal: AbortSignal.timeout(12000) });
        const point = await v.screenOf(row),
          screen = v.screen([0, 0, 0]);
        assert(point && screen, 'Row missing from screen');
        const hits = await v.pick(point),
          neighbors = v.neighbors(row),
          empty = await v.pick([-100, -100]);
        assert(
          hits.some((x) => x.row.id === 1) && empty.length === 0,
          'Pick returned unexpected rows',
        );
        v.selection = [{ data: 'lab', table: 'Node', ids: [1] }];
        v.hovered = row;
        const inverse = v.position(screen);
        assert(
          inverse && Math.hypot(inverse[0], inverse[1]) < 0.01 && neighbors.length,
          'Projection or neighbors differ',
        );
        return {
          initial,
          area: v.area,
          point,
          inverse,
          hits,
          neighbors,
          empty,
          selection: v.selection,
        };
      } finally {
        cv.remove();
      }
    },
  ),
  entry('Raster export', 'Alpha, pixel count and PNG, JPEG and WebP signatures.', async (use) => {
    const v = use(
      await View.create(null, {
        space: 'plane',
        tables: { Site: { fields: { x: [0, 1, 2], y: [1, 0, 1] } } },
        marks: [{ vertices: 'Site', position: ['$x', '$y'], radius: 8, color: '#ff9970' }],
      }),
    );
    const image = use(
      await new Shot([320, 192], { views: [v], transparent: true }).image({
        signal: AbortSignal.timeout(20000),
      }),
    );
    const size = image.rgba.length;
    assert(
      size === 320 * 192 * 4 && image.rgba.some((n, i) => i % 4 === 3 && n > 0),
      'Invalid image pixels',
    );
    const lengths: Record<string, number> = {};
    for (const [key, code] of [
      ['png', 137],
      ['jpeg', 255],
      ['webp', 82],
    ] as const) {
      const bytes = await image.encode(key);
      assert(bytes[0] === code, 'Invalid ' + key + ' signature');
      lengths[key] = bytes.length;
    }
    return { size, lengths };
  }),
  entry(
    'Video, held frames & cancellation',
    'Decode MP4 and compare moving and held frames.',
    async (use) => {
      if (!window.VideoEncoder) throw Error('WebCodecs is unavailable in this browser.');
      const d = use(new Data('lab').set('Point', [1, 2], { x: [0, 10], y: [0, 10] }));
      const v = use(
        await View.create(
          null,
          {
            space: 'plane',
            ease: 0,
            marks: [{ vertices: d.table('Point'), position: ['$x', '$y'], radius: 15 }],
          },
          { camera: { center: [13, 5], zoom: 3, pitch: 0, bearing: 0 } },
        ),
      );
      const shot = new Shot([640, 360], { views: [v] }),
        chunks: Uint8Array<ArrayBuffer>[] = [],
        out = new WritableStream<Uint8Array>({
          write: (b) => {
            chunks.push(b.slice());
          },
        });
      const preview = await shot.image();
      preview.destroy();
      const before = v.gpu.work.readbacks,
        video = shot.video({ fps: 30, output: out, signal: AbortSignal.timeout(20000) });
      try {
        for (let n = 0; n < 30; n++) {
          if (n < 20) d.set('Point', [2], { x: [10 + n] });
          await video.frame();
        }
        await video.finish();
      } catch (e) {
        await video.abort();
        throw e;
      }
      const bytes = await new Blob(chunks).arrayBuffer(),
        buf = new Uint8Array(bytes),
        view = new DataView(bytes),
        boxes = [];
      for (let i = 0; i < buf.length;) {
        const size = view.getUint32(i);
        assert(size > 7 && i + size <= buf.length, 'Invalid MP4 box');
        boxes.push(String.fromCharCode(...buf.slice(i + 4, i + 8)));
        i += size;
      }
      assert(
        !out.locked && video.frames === 30 && boxes.includes('moof') && boxes.includes('mdat'),
        'Invalid stream',
      );
      const cancelled = new WritableStream<Uint8Array>();
      await shot.video({ fps: 30, output: cancelled }).abort();
      assert(!cancelled.locked, 'Abort kept the output locked');
      const reads = v.gpu.work.readbacks - before;
      assert(reads === 0, 'WebCodecs readbacks: ' + reads);
      return {
        decoded: await decodeVideo(buf),
        bytes: buf.length,
        frames: video.frames,
        time: video.time,
        boxes,
        readbacks: reads,
      };
    },
  ),
  entry('Device & memory budget', 'GPU allocation, stepping and cancellation.', async (use) => {
    const shared = await Gpu.shared();
    assert(shared === (await Gpu.shared()), 'Shared device changed');
    const gpu = use(await Gpu.create({ budget: { bytes: 128 * 1048576 } }));
    gpu.budget = { ...gpu.budget, uploadPerFrame: 4 * 1048576 };
    await gpu.step(performance.now());
    await gpu.done();
    const abort = new AbortController(),
      landed = gpu.landed({ signal: abort.signal });
    abort.abort();
    await landed.catch((e: unknown) => {
      if (!(e instanceof Error)) throw Error(String(e));
      if (e.name !== 'AbortError' && (!('code' in e) || e.code !== 'cancelled')) throw e;
    });
    assert(!gpu.lost && gpu.budget.bytes === 128 * 1048576, 'Device budget differs');
    return { budget: gpu.budget, resident: gpu.resident, uploading: gpu.uploading, work: gpu.work };
  }),
];
async function decodeVideo(bytes: Uint8Array<ArrayBuffer>) {
  const url = URL.createObjectURL(new Blob([bytes], { type: 'video/mp4' }));
  const player = document.createElement('video'),
    cv = document.createElement('canvas');
  const ctx = cv.getContext('2d', { willReadFrequently: true })!;
  const until = (name: 'loadedmetadata' | 'seeked') =>
    new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => finish(Error('Video decoder timed out')), 12000);
      const finish = (error?: Error) => {
        clearTimeout(timer);
        player.onerror = player[`on${name}` as const] = null;
        if (error) reject(error);
        else resolve();
      };
      player.onerror = () => finish(Error(player.error?.message || 'MP4 decoding failed'));
      player[`on${name}` as const] = () => finish();
    });
  try {
    const loaded = until('loadedmetadata');
    player.src = url;
    await loaded;
    const { videoWidth: width, videoHeight: height, duration } = player;
    assert(
      width === 640 && height === 360 && Math.abs(duration - 1) < 0.04,
      'Wrong output size or duration',
    );
    cv.width = width;
    cv.height = height;
    const pixels = async (time: number) => {
      const seek = until('seeked');
      player.currentTime = time;
      await seek;
      ctx.drawImage(player, 0, 0);
      return ctx.getImageData(0, 0, width, height).data;
    };
    const diff = (a: Uint8ClampedArray, b: Uint8ClampedArray) => {
      let n = 0;
      for (let i = 0; i < a.length; i += 4)
        if (
          Math.abs(a[i]! - b[i]!) +
            Math.abs(a[i + 1]! - b[i + 1]!) +
            Math.abs(a[i + 2]! - b[i + 2]!) >
          60
        )
          n++;
      return n;
    };
    const first = await pixels(0.01),
      last = await pixels(0.75),
      held = await pixels(0.95);
    const motion = diff(first, last),
      drift = diff(last, held);
    assert(
      motion > 50 && drift < motion / 5,
      'Unexpected moving or held frame pixels (' + motion + ' / ' + drift + ')',
    );
    return { width, height, duration, changedPixels: motion, heldDifference: drift };
  } finally {
    player.removeAttribute('src');
    player.load();
    URL.revokeObjectURL(url);
  }
}
function elCanvas() {
  const cv = document.createElement('canvas');
  cv.style.cssText =
    'position:fixed;width:500px;height:320px;top:0;left:-520px;pointer-events:none';
  document.body.append(cv);
  return cv;
}
