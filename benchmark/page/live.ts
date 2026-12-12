import {
  Data,
  Gpu,
  Playhead,
  Tiles,
  TileStore,
  TileWriter,
  View,
  type LivePublished,
  type LiveTiles,
} from 'latkit';
import bindings from 'latkit-bindings';
import { quantile } from '../../npm/examples/gate/quantile.ts';
import { machine } from './machine.ts';
import type { Captured, EncodedBatch } from './live-feed.ts';

/**
 * The publications a reader's feed delivers, by the batch each follows: one when a batch completes
 * a span, then the final one. A feed gives the same schedule every run, whenever the writer's own
 * publications landed. Measurement starts after finish, so every file a publication names is
 * already written.
 */
function readerPublications(final: LivePublished, chunk: number, framesPerBatch: number) {
  const publications = new Map<number, LivePublished>();
  const batches = Number(final.seq);
  let spans = 0;
  for (let seq = 1; seq < batches; seq++) {
    const frames = seq * framesPerBatch;
    const complete = Math.floor(frames / chunk);
    if (complete === spans) continue;
    spans = complete;
    const archived = final.archived.map((levels) =>
      levels.map((_, level) => BigInt(Math.floor(frames / (chunk * 8 ** level)) * chunk)),
    );
    publications.set(seq - 1, {
      kind: 'published',
      recording: final.recording,
      seq: BigInt(seq),
      archived,
    });
  }
  publications.set(batches - 1, final);
  return publications;
}

function controlBytes(publication: LivePublished) {
  return new TextEncoder().encode(
    JSON.stringify(publication, (_, v: unknown) => (typeof v === 'bigint' ? String(v) : v)),
  );
}

/** Reads a file of a store in the origin private file system, which gives it as a `File`. */
async function fileOf(store: TileStore, path: string): Promise<Blob> {
  const file = await store.read(path);
  if (!(file instanceof Blob)) throw new Error(`the store did not read ${path} as a file`);
  return file;
}

/** A fixed-window recording on a real worker, backed by origin-private files. */
export async function recording(
  rows: number,
  chunk: number,
  batches: number,
  pace: number,
  task: () => Promise<number>,
  mode: 'reader' | 'writer' | 'data',
) {
  await using resources = new AsyncDisposableStack();
  const gpu = resources.use(await Gpu.create());
  const memory = (await bindings()).memory;
  const base = resources
    .use(new Data('stream'))
    .axis('time', 's')
    .replace('Signal', { count: rows });
  const framesPerBatch = 10;
  const warm = Math.floor(Math.min(10, batches / 3));
  const producer = new Worker(new URL('./live-feed.ts', import.meta.url), { type: 'module' });
  resources.defer(() => producer.terminate());
  const batch = (i: number) =>
    new Promise<EncodedBatch>((resolve, reject) => {
      producer.onmessage = ({ data }: MessageEvent<EncodedBatch | { error: string }>) =>
        'error' in data ? reject(new Error(data.error)) : resolve(data);
      producer.onerror = (event) => reject(new Error(event.message));
      producer.postMessage([rows, i, framesPerBatch]);
    });
  let fetched = 0;
  const fetchedByLevel: Record<string, number> = {};
  let writer: TileWriter | undefined;
  let reader: LiveTiles | undefined;
  let publications = new Map<number, LivePublished>();
  const encodingMs: number[] = [];
  const appended: number[] = [];
  const archive: number[] = [];
  const errors: string[] = [];
  let control = 0;
  if (mode !== 'data') {
    const name = `recording-${crypto.randomUUID()}`;
    const store = await TileStore.opfs(name);
    resources.defer(async () =>
      (await navigator.storage.getDirectory()).removeEntry(name, { recursive: true }),
    );
    // Counts what views and readers take from the archive.
    const read = async (path: string) => {
      const file = await fileOf(store, path);
      fetched += file.size;
      const level = /\/(\d+)\/\d+\.latk$/.exec(path)?.[1];
      if (level) fetchedByLevel[level] = (fetchedByLevel[level] ?? 0) + file.size;
      return file;
    };
    writer = resources.use(
      await TileWriter.create(base, {
        recording: 'run',
        chunk,
        store: {
          read,
          put: (path, bytes) => store.put(path, bytes),
          publish: (path, bytes) => store.publish(path, bytes),
        },
      }),
    );
    writer.on('error', (e) => errors.push(e.message));
    if (mode === 'reader') {
      reader = resources.use(await Tiles.live('stream', 'live.json', { fetch: read }));
      // The writer records the whole feed first, and the store keeps each update it gave readers.
      let update: Uint8Array | undefined;
      writer.on('update', (given) => {
        if (given.kind === 'frames') update = given.bytes;
      });
      for (let i = 0; i < batches; i++) {
        const input = await batch(i);
        await writer.append(input.patch);
        encodingMs.push(input.encodeMs);
        if (!update) throw new Error(`missing producer update for batch ${i + 1}`);
        await store.put('feed/' + i, update);
        update = undefined;
      }
      publications = readerPublications(await writer.finish(), chunk, framesPerBatch);
      for (const [after, publication] of publications)
        if (after >= warm) control += controlBytes(publication).length;
      // Only the reader holds the recording while it is measured.
      await writer.destroy();
      const updates = await Promise.all(
        Array.from({ length: batches }, (_, i) => fileOf(store, 'feed/' + i)),
      );
      producer.postMessage({ updates } satisfies Captured);
    } else {
      let archived = 0;
      writer.on('update', (published) => {
        if (published.kind === 'frames') return;
        if (Number(published.seq) - 1 >= warm) control += controlBytes(published).length;
        // A batch is archived once the frames archived reach its last.
        const now = performance.now();
        const end = Number(published.archived[0]![0]!) / framesPerBatch;
        while (archived + 1 <= end) {
          const at = appended[archived++];
          if (at !== undefined) archive.push(now - at);
        }
      });
    }
  }
  fetched = 0;
  for (const level of Object.keys(fetchedByLevel)) delete fetchedByLevel[level];
  const canvas = document.querySelector('main')!.appendChild(document.createElement('canvas'));
  resources.defer(() => canvas.remove());
  let now = performance.now();
  await gpu.step(now);
  const opened = performance.now();
  const view = resources.use(
    await View.create(
      canvas,
      { space: 'plot', ease: 0, marks: [{ lines: ['stream', 'Signal'], trace: 'v' }] },
      {
        gpu,
        sources: [reader ?? (writer ? await writer.source() : base)],
        camera: { x: [0, 60], y: [-2, 2] },
      },
    ),
  );
  view.on('error', (e) => errors.push(e.message));
  view.on('failures', (all) => errors.push(...all.map((e) => e.message)));
  // A playhead that waits on the newest sample, moved there as each batch lands.
  const playhead = resources.use(new Playhead({ span: [0, 0], atEnd: 'wait' }));
  playhead.play();
  view.playhead = playhead;
  /** Draws until the view is complete, with the frames it took and their CPU and GPU times. */
  const draw = async () => {
    let cpu = 0,
      frames = 0;
    const device: number[] = [];
    const until = performance.now() + 10_000;
    do {
      const before = view.stats.frames;
      await gpu.step((now += 16.67));
      if (view.stats.frames > before) {
        frames++;
        cpu += view.stats.cpuMs;
        if (view.stats.gpuMs) device.push(view.stats.gpuMs);
      }
      if (errors.length) throw new Error(errors[0]);
      if (view.complete && !view.stats.tilesLoading && !view.wantsFrame)
        return { cpu, device, frames };
      await gpu.done();
      if (view.stats.tilesLoading) await new Promise((resolve) => setTimeout(resolve, 0));
    } while (performance.now() < until);
    throw new Error(`live frame did not settle: ${JSON.stringify(view.waiting)}`);
  };
  const encode: number[] = [],
    append: number[] = [],
    cpu: number[] = [],
    device: number[] = [],
    uploaded: number[] = [],
    drawn: number[] = [];
  const samples = [];
  let startedTasks = 0,
    wire = 0,
    behind = 0;
  await draw();
  const firstCompleteMs = performance.now() - opened;
  for (let i = 0; i < batches; i++) {
    if (i === warm) startedTasks = await task();
    const { patch, encodeMs } = await batch(i);
    const started = performance.now(),
      prior = gpu.work.uploaded;
    if (reader) {
      await reader.apply({ kind: 'frames', recording: 'run', seq: BigInt(i + 1), bytes: patch });
      const publication = publications.get(i);
      if (publication) await reader.apply(publication);
    } else if (writer) {
      await writer.append(patch);
      if (i >= warm) appended[i] = performance.now();
    } else base.apply(patch);
    const written = performance.now() - started;
    // The batch's newest sample, as the producer times them.
    const newest = (framesPerBatch * (i + 1) - 1) / 100;
    playhead.span = [0, newest];
    const rendered = await draw();
    behind = Math.max(behind, newest - view.at);
    if (i >= warm) {
      drawn.push(rendered.frames);
      wire += patch.length;
      encode.push(reader ? encodingMs[i]! : encodeMs);
      append.push(written);
      uploaded.push(gpu.work.uploaded - prior);
      cpu.push(rendered.cpu);
      device.push(...rendered.device);
    }
    if ((i + 1) % 50 === 0 || i === batches - 1)
      samples.push({ update: i + 1, heap: memory.buffer.byteLength, resident: gpu.resident });
    if (pace > 0)
      await new Promise((r) => setTimeout(r, Math.max(0, pace - performance.now() + started)));
  }
  const mainTaskMsPerUpdate = (1000 * ((await task()) - startedTasks)) / (batches - warm);
  // The last batches archive with the final spans, partly full.
  if (writer && !reader) await writer.finish();
  if (errors.length) throw new Error(errors[0]);
  const half = Math.ceil(device.length / 2);
  return {
    machine: await machine(),
    rows,
    mode,
    chunk,
    batches,
    mainTaskMsPerUpdate,
    firstCompleteMs,
    // Frames a batch takes to draw whole: 1 draws it in the frame it lands, with no holes.
    drawFrames: quantile(drawn, 0.5),
    drawFramesMax: Math.max(...drawn),
    // Axis seconds the playhead sits behind the newest sample once a batch draws.
    playheadBehind: behind,
    fetched,
    fetchedByLevel,
    patchBytes: wire / (batches - warm),
    controlBytes: control / (batches - warm),
    encodeMs: quantile(encode, 0.5),
    encodeP95: quantile(encode, 0.95),
    applyMs: quantile(append, 0.5),
    applyP95: quantile(append, 0.95),
    archiveMs: archive.length ? quantile(archive, 0.5) : null,
    renderCpuMs: quantile(cpu, 0.5),
    renderCpuP95: quantile(cpu, 0.95),
    gpuEarlyMs: half ? quantile(device.slice(0, half), 0.5) : null,
    gpuLateMs: device.length > half ? quantile(device.slice(half), 0.5) : null,
    uploadedBytes: quantile(uploaded, 0.5),
    samples,
  };
}
