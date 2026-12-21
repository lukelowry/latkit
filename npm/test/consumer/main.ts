import {
  load,
  field,
  Data,
  Gpu,
  Patch,
  Playhead,
  Shot,
  TileWriter,
  Tiles,
  View,
  type Camera,
  type Sample,
  type Scene,
} from 'latkit';
import { quickstart } from './quickstart';
import wasmUrl from 'latkit/wasm?url';
import jobsUrl from 'latkit/jobs?url';
import workerUrl from 'latkit/worker?url';

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function destroyed(action: () => unknown): void {
  try {
    action();
  } catch (error) {
    check(
      error instanceof Error && 'code' in error && error.code === 'destroyed',
      `unexpected error from a destroyed handle: ${String(error)}`,
    );
    return;
  }
  throw new Error('a destroyed handle remained usable');
}

async function until(condition: () => boolean): Promise<void> {
  const end = performance.now() + 30_000;
  while (!condition()) {
    check(performance.now() < end, 'rendering did not settle');
    await new Promise<void>((resolve) => setTimeout(resolve, 10));
  }
}

// The scene names its dataset, so each view draws the `grid` in its own sources.
const scene: Scene = {
  space: { plane: { grid: 'off' } },
  theme: 'dark',
  ease: 0,
  marks: [
    {
      vertices: ['grid', 'Bus'],
      position: ['$x', '$y'],
      radius: field('radius'),
      color: '#ff0000',
    },
  ],
};

/**
 * A recording drawn as it is written: a monitor of 2,000 rows whose playhead waits on the newest
 * sample, and a line of `[x, y]` whose x lands a batch after its y.
 */
async function recorded(gpu: Gpu): Promise<void> {
  const files = new Map<string, Uint8Array>();
  const save = (path: string, bytes: Uint8Array) => {
    files.set(path, bytes);
    return Promise.resolve();
  };
  const rows = 2000;
  const writer = await TileWriter.create(
    new Patch('live')
      .axis('time', 's')
      .replace('Bus', { count: rows })
      .replace('Phasor', { count: 1 })
      .toBytes(),
    {
      recording: 'live',
      store: {
        put: save,
        publish: save,
        read: (path) => Promise.resolve(files.get(path) ?? new Response(null, { status: 404 })),
      },
    },
  );
  const source = await writer.source();
  const hidden = { hidden: true, grid: false };
  const shown = async (marks: Scene['marks'], camera: Camera) => {
    const canvas = document.createElement('canvas');
    canvas.style.width = canvas.style.height = '128px';
    document.body.append(canvas);
    const space = { plot: { x: hidden, y: hidden } };
    const view = await View.create(
      canvas,
      { space, ease: 0, marks },
      { gpu, sources: [source], camera },
    );
    view.on('error', (error) => {
      throw error;
    });
    return { view, canvas };
  };
  const monitor = await shown([{ lines: ['live', 'Bus'], trace: 'v' }], {
    x: [-0.4, 0],
    y: [-1, 1],
    follow: 'trail',
  });
  const phasor = await shown([{ lines: ['live', 'Phasor'], trace: ['x', 'y'], width: 4 }], {
    x: [-1, 1],
    y: [-1, 1],
  });
  const playhead = new Playhead({ span: [0, 0], atEnd: 'wait' });
  playhead.play();
  monitor.view.playhead = playhead;

  // Batches 80 ms apart. Past the first, which compiles, each draws whole as it lands.
  const frames = 16;
  for (let batch = 0; batch < 8; batch++) {
    const t = Float64Array.from({ length: frames }, (_, i) => (batch * frames + i + 1) * 0.005);
    const v = Float32Array.from({ length: frames * rows }, (_, k) =>
      Math.sin(t[(k / rows) | 0]! * 9),
    );
    await writer.append(new Patch().append('Bus', t, { v }));
    const end = t[frames - 1]!;
    playhead.span = [0, end];
    check(playhead.at === end, 'a waiting playhead moves to the newest sample');
    const drawn = monitor.view.stats.frames;
    await until(() => monitor.view.at === end && monitor.view.complete);
    const late = monitor.view.stats.frames - drawn;
    check(batch === 0 || late <= 2, `a batch drew whole ${late} frames after it landed`);
  }
  // Clearing a waiting playhead's span wakes its attached view.
  const end = playhead.at;
  playhead.span = null;
  await until(() => playhead.at > end);
  playhead.span = [0, end];
  // One that waited on the end stops there once it no longer waits.
  playhead.atEnd = 'stop';
  await until(() => !playhead.playing);

  // Across the phasor's plot at half its height: its y lands first, then its x.
  const at = Float64Array.from({ length: frames }, (_, i) => i);
  const x = Float32Array.from(at, (i) => -0.8 + (1.6 * i) / (frames - 1));
  await writer.append(new Patch().append('Phasor', at, { y: new Float32Array(frames).fill(0.5) }));
  const before = await Shot.of(phasor.view).image();
  const pixels = new Uint32Array(before.rgba.buffer);
  check(
    pixels.every((pixel) => pixel === pixels[0]),
    'a line of [x, y] draws nothing before its x lands',
  );
  before.destroy();
  await writer.append(new Patch().append('Phasor', at, { x }));
  await phasor.view.done();
  const [left, top, width, height] = phasor.view.area;
  const point: [number, number] = [left + width * 0.65, top + height * 0.25];
  const picked = (await phasor.view.pick(point, { radius: 4 }))[0]?.sample;
  const hovered = new Promise<Sample | undefined>((resolve) =>
    phasor.view.on('hovered', ({ hit }) => resolve(hit?.sample)),
  );
  const box = phasor.canvas.getBoundingClientRect();
  phasor.canvas.dispatchEvent(
    new PointerEvent('pointermove', {
      clientX: box.left + point[0],
      clientY: box.top + point[1],
      pointerId: 1,
      pointerType: 'mouse',
      bubbles: true,
    }),
  );
  for (const [how, sample] of [
    ['pick', picked],
    ['hover', await hovered],
  ] as const) {
    check(
      sample?.across !== undefined && Math.abs(sample.across - 0.3) < 0.05,
      `a ${how} on a line of [x, y] gives the x drawn there: ${JSON.stringify(sample)}`,
    );
  }
  for (const { view, canvas } of [monitor, phasor]) {
    view.destroy();
    canvas.remove();
  }
  playhead.destroy();
  await writer.destroy();
}

async function run(custom: boolean, compiled: boolean) {
  let blob: string | undefined;
  let createdWorkers = 0;
  if (custom) {
    blob = URL.createObjectURL(
      new Blob([await (await fetch(workerUrl)).text()], { type: 'text/javascript' }),
    );
  }
  const worker = () => {
    createdWorkers++;
    return new Worker(blob!);
  };
  const started = performance.now();
  const source = compiled ? await WebAssembly.compileStreaming(fetch(wasmUrl)) : wasmUrl;
  const loading = load(
    custom ? { wasm: source, jobs: jobsUrl, worker } : compiled ? { wasm: source } : undefined,
  );
  check(loading === load(), 'concurrent loads must share their promise');
  await loading;
  const initialized = performance.now();
  check(load() === loading, 'later loads must reuse the first');
  let conflict = false;
  try {
    await load({ wasm: '/a-different-module.wasm' });
  } catch {
    conflict = true;
  }
  check(conflict, 'conflicting configuration must reject');
  check(createdWorkers === 0, 'loading must not create workers');

  const data = new Data('grid').apply(
    new Patch('grid').replace('Bus', { count: 1 }, { x: [0], y: [0], radius: [12] }),
  );
  const empty = new Data('grid');
  empty.destroy();
  empty.destroy();
  destroyed(() => empty.name);
  const decoded = await Data.read(data.toBytes());
  const kept = decoded.snapshot();

  const gpu = await Gpu.create();
  const secondGpu = await Gpu.create();
  const deviceReady = performance.now();
  const canvas = (id: string) => document.querySelector<HTMLCanvasElement>(`#${id}`)!;
  const sources = [decoded];
  const first = await View.create(canvas('first'), scene, { gpu, sources });
  const second = await View.create(canvas('second'), scene, { gpu, sources });
  const third = await View.create(canvas('third'), scene, { gpu: secondGpu, sources: [kept] });
  // A view on no canvas still draws in shots.
  const headless = await View.create(null, scene, { gpu, sources });
  check(first.gpu === gpu && third.gpu === secondGpu, 'views draw with the GPU they are given');
  for (const view of [first, second, third, headless]) {
    view.on('error', (error) => {
      throw error;
    });
  }
  decoded.destroy(); // the views keep their own reference to the dataset
  kept.destroy();
  await until(() =>
    [first, second, third].every((view) => view.stats.frames > 0 && view.stats.drawn === 1),
  );
  const firstFrame = performance.now();
  const picture = await new Shot([64, 64], { views: [headless] }).image();
  check(picture.width === 64 && picture.height === 64, 'a view without a canvas draws in a shot');
  const shown = Shot.of(first, { scale: 2 });
  const css = canvas('first').getBoundingClientRect();
  check(
    shown.size.join() === [css.width * 2, css.height * 2].map(Math.round).join(),
    "a view's shot is its canvas's size",
  );
  const png = await picture.encode('png');
  const jpeg = await picture.encode('jpeg', { quality: 80 });
  const webp = await picture.encode('webp');
  check(
    png[1] === 0x50 && jpeg[0] === 0xff && webp[0] === 0x52,
    'pictures write as PNG, JPEG, and WebP',
  );
  picture.destroy();
  let videoTested = false;
  if (
    typeof VideoEncoder === 'function' &&
    (
      await VideoEncoder.isConfigSupported({
        codec: 'avc1.42e01f',
        width: 64,
        height: 64,
        framerate: 30,
        bitrate: 100_000,
        avc: { format: 'annexb' },
      })
    ).supported
  ) {
    videoTested = true;
    const chunks: Uint8Array[] = [];
    const output = new WritableStream<Uint8Array>({
      write(bytes) {
        chunks.push(bytes);
      },
    });
    const video = new Shot([64, 64], { views: [headless] }).video({ fps: 30, output });
    await video.record((time) => time < 0.1);
    check(video.frames === 3 && !output.locked, 'video retains counters and releases its output');
    // The shot's red vertex must stay centered even on a much larger GPU canvas.
    const clip = document.createElement('video');
    const url = URL.createObjectURL(
      new Blob(
        chunks.map((part) => part.slice()),
        { type: 'video/mp4' },
      ),
    );
    try {
      await new Promise<void>((resolve, reject) => {
        clip.onerror = () =>
          reject(new Error(clip.error?.message ?? 'Cannot decode the exported video'));
        clip.onloadedmetadata = () => {
          clip.currentTime = 1 / 30;
        };
        clip.onseeked = () => resolve();
        clip.src = url;
      });
      check(clip.videoWidth === 64 && clip.videoHeight === 64, 'video dimensions match the shot');
      const sample = document.createElement('canvas').getContext('2d')!;
      sample.drawImage(clip, 0, 0);
      const [r, g, b] = sample.getImageData(32, 32, 1, 1).data;
      check(r! > 160 && g! < 90 && b! < 90, 'the vertex stays at the center of the video');
    } finally {
      URL.revokeObjectURL(url);
    }
    const cancelledOutput = new WritableStream<Uint8Array>();
    const cancelled = new Shot([64, 64], { views: [headless] }).video({
      fps: 30,
      output: cancelledOutput,
    });
    const pending = cancelled.frame();
    const settled = Promise.allSettled([pending]);
    await Promise.resolve();
    await cancelled.abort('consumer cancellation');
    check((await settled)[0].status === 'rejected', 'cancellation interrupts the WASM frame');
    check(!cancelledOutput.locked, 'cancelled video releases the writer');
    const restored = await new Shot([64, 64], { views: [headless] }).image();
    restored.destroy();
  }
  // A lost device moves the views to a new one as the same views. What waited on the old device is
  // answered on the new one, pictures and videos in progress follow their views, and nothing is an
  // error: the views' error listeners throw.
  const budget = gpu.budget;
  const uploaded = gpu.work.uploaded;
  const recorder = await View.create(null, scene, { gpu, sources: [data] });
  recorder.on('error', (error) => {
    throw error;
  });
  const recording = videoTested
    ? new Shot([64, 64], { views: [recorder] }).video({ fps: 30, output: new WritableStream() })
    : undefined;
  const waits = Promise.all([
    first.fit('all'),
    second.pick([128, 128], { radius: 8 }),
    new Shot([64, 64], { views: [headless] }).image(),
    recording?.record((time) => time < 0.1),
  ]);
  gpu.lose();
  const [framed, moving, moved] = await waits;
  check(!recording || recording.frames === 3, 'a video in progress follows its view too');
  recorder.destroy();
  check(framed !== null, 'a fit asked before the loss applies on the new device');
  check(
    moving.some((hit) => hit.row.table === 'Bus'),
    'a pick asked before the loss answers there',
  );
  check(moved.width === 64, 'a picture in progress follows its view to the new device');
  moved.destroy();
  check(!gpu.lost && gpu.budget.bytes === budget.bytes, 'the GPU moved, keeping its budget');
  check(
    gpu.work.uploaded > uploaded,
    'the views uploaded their data again to the new device, counted with the old',
  );
  await first.done();
  check(first.stats.drawn === 1, 'a moved view draws its row on the new device');
  headless.destroy();
  const hits = await first.pick([128, 128], { radius: 8 });
  check(
    hits.some((hit) => hit.row.table === 'Bus'),
    'GPU picking must see the rendered vertex',
  );

  let ticks = 0;
  const stop = gpu.on('frame', () => ticks++);
  await until(() => ticks > 0);
  first.destroy();
  first.destroy();
  destroyed(() => first.stats);
  check(second.stats.drawn === 1, 'destroying one view must preserve its sibling');
  const pending = Promise.allSettled([
    second.pick([128, 128], { radius: 8 }),
    second.screenOf({ data: 'grid', table: 'Bus', id: 0 }),
  ]);
  gpu.destroy();
  gpu.destroy();
  stop();
  stop();
  destroyed(() => second.stats);
  destroyed(() => gpu.budget);
  for (const answer of await pending) {
    check(answer.status === 'rejected', 'destroying the view must cancel pending queries');
    const error: unknown = answer.reason;
    check(
      error instanceof Error && 'code' in error && error.code === 'cancelled',
      'query must reject with cancellation',
    );
  }
  check(data.query({ of: 'Bus' }).ids.length === 1, 'GPU cleanup must preserve independent data');
  const stoppedTicks = ticks;
  let otherTicks = 0;
  const stopOther = secondGpu.on('frame', () => otherTicks++);
  await until(() => otherTicks >= 3);
  check(ticks === stoppedTicks, 'GPU cleanup must stop its frame listeners');
  stopOther();
  stopOther();
  check(third.stats.drawn === 1, 'other GPUs must remain usable');

  // Exercise the real worker, including its standalone Blob deployment in the custom case.
  const bytes = new TextEncoder().encode(
    JSON.stringify({
      type: 'FeatureCollection',
      features: [
        { type: 'Feature', properties: {}, geometry: { type: 'Point', coordinates: [1, 2] } },
      ],
    }),
  );
  const places = await Data.read(bytes, { name: 'places' });
  check(places.query({ of: 'points' }).ids.length === 1, 'worker must decode GeoJSON');
  if (custom) check(createdWorkers > 0, 'custom worker factory must be used');
  places.destroy();

  // Time tiles fetched through the app: the manifest, the base, and a span.
  const at = Array.from({ length: 8 }, (_, i) => i);
  const files = new Map<string, Uint8Array>();
  const save = (path: string, bytes: Uint8Array) => {
    files.set('app:history/' + path, bytes);
    return Promise.resolve();
  };
  const writer = await TileWriter.create(
    new Patch('history').axis('time', 's').replace('Signal', [1]).toBytes(),
    {
      recording: 'consumer',
      chunk: 8,
      store: {
        put: save,
        publish: save,
        read: (path) =>
          Promise.resolve(files.get('app:history/' + path) ?? new Response(null, { status: 404 })),
      },
    },
  );
  try {
    await writer.append(new Patch().append('Signal', at, { v: at.map((t) => t % 2) }));
    await writer.finish();
  } finally {
    await writer.destroy();
  }
  const asked: string[] = [];
  const history = new Tiles('history', 'app:history/frames.json', {
    fetch: (url) => {
      asked.push(url);
      return Promise.resolve(files.get(url) ?? new Response(null, { status: 404 }));
    },
  });
  const plotCanvas = document.createElement('canvas');
  plotCanvas.style.width = plotCanvas.style.height = '64px';
  document.body.append(plotCanvas);
  const plot = await View.create(
    plotCanvas,
    {
      space: { plot: {} },
      ease: 0,
      marks: [{ lines: history.table('Signal'), trace: 'v' }],
    },
    { gpu: secondGpu, sources: [history], camera: { x: [0, 7] } },
  );
  plot.on('error', (error) => {
    throw error;
  });
  await plot.done();
  check(
    asked.includes('app:history/consumer/0/0/0.latk') &&
      plot.stats.tiles > 0 &&
      plot.stats.tilesLoading === 0,
    `time tiles draw through the app's fetch: ${asked.join(', ')}`,
  );
  plot.destroy();
  plotCanvas.remove();
  // Once, in the default deployment.
  if (!custom && !compiled) await recorded(secondGpu);
  secondGpu.destroy();
  data.destroy();
  const exampleCanvas = document.createElement('canvas');
  exampleCanvas.width = exampleCanvas.height = 128;
  document.body.append(exampleCanvas);
  const example = await quickstart(exampleCanvas);
  await until(() => example.view.stats.drawn === 5);
  check(
    example.view.gpu !== gpu,
    'a view given no GPU draws with a new one once the first is gone',
  );
  example.view.gpu.destroy();
  example.grid.destroy();
  exampleCanvas.remove();
  const transient = await Gpu.create();
  await new Promise<void>((resolve) => {
    transient.on('frame', () => {
      transient.destroy();
      resolve();
    });
  });
  if (blob) URL.revokeObjectURL(blob);
  await new Promise<void>((resolve) => setTimeout(resolve, 50));
  return {
    videoTested,
    initializationMs: initialized - started,
    gpuMs: deviceReady - initialized,
    firstFrameMs: firstFrame - started,
  };
}

Object.assign(window, { packageConsumer: { run } });
