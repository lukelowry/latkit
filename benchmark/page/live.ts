import { Data, Gpu, Tiles, TileWriter, View, type LivePublished, type LiveTiles } from 'latkit';
import bindings from 'latkit-bindings';
import { quantile } from '../../npm/examples/gate/quantile.ts';
import { machine } from './main.ts';
import { openStore } from './opfs.ts';
import type { EncodedBatch } from './live-feed.ts';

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
  let fetched = 0;
  const fetchedByLevel: Record<string, number> = {};
  let writer: TileWriter | undefined;
  let reader: LiveTiles | undefined;
  let feed:
    | { directory: FileSystemDirectoryHandle; store: Awaited<ReturnType<typeof openStore>> }
    | undefined;
  let pendingFrame: Uint8Array | undefined;
  const encodingMs: number[] = [];
  if (mode !== 'data') {
    const root = await navigator.storage.getDirectory();
    const name = `recording-${crypto.randomUUID()}`;
    const directory = await root.getDirectoryHandle(name, { create: true });
    resources.defer(() => root.removeEntry(name, { recursive: true }));
    const store = await openStore(directory);
    feed = { directory, store };
    const read = async (path: string) => {
      const bytes = await store.read(path);
      fetched += bytes.length;
      const level = /\/(\d+)\/\d+\.latk$/.exec(path)?.[1];
      if (level) fetchedByLevel[level] = (fetchedByLevel[level] ?? 0) + bytes.length;
      return bytes;
    };
    writer = resources.use(
      await TileWriter.create(base, {
        recording: 'run',
        fields: [['Signal', 'v']],
        chunk,
        store: { ...store, read },
      }),
    );
    if (mode === 'reader')
      reader = resources.use(await Tiles.live('stream', 'live.json', { fetch: read }));
  }
  // Publications by the batch they follow: what a reader takes after that batch.
  const publications = new Map<number, LivePublished[]>();
  const framesPerBatch = 10;
  const warm = Math.floor(Math.min(10, batches / 3));
  const appended: number[] = [];
  let archivedBatches = 0;
  const archive: number[] = [];
  const errors: string[] = [];
  let control = 0;
  writer?.on('error', (e) => errors.push(e.message));
  writer?.on('update', (published) => {
    if (published.kind === 'frames') {
      if (reader) pendingFrame = published.bytes;
      return;
    }
    const batch = Number(published.seq) - 1;
    // The bytes readers take of the publications after the batches measured.
    if (batch >= warm)
      control += new TextEncoder().encode(
        JSON.stringify(published, (_, v: unknown) => (typeof v === 'bigint' ? String(v) : v)),
      ).length;
    if (mode === 'reader') {
      const saved = publications.get(batch);
      if (saved) saved.push(published);
      else publications.set(batch, [published]);
      return;
    }
    // A batch is archived once the frames archived reach its last.
    const now = performance.now();
    const end = Number(published.archived[0]![0]!) / framesPerBatch;
    while (archivedBatches + 1 <= end) {
      const at = appended[archivedBatches++];
      if (at !== undefined) archive.push(now - at);
    }
  });
  const producer = new Worker(new URL('./live-feed.ts', import.meta.url), { type: 'module' });
  resources.defer(() => producer.terminate());
  const batch = (i: number) =>
    new Promise<EncodedBatch>((resolve, reject) => {
      producer.onmessage = ({ data }: MessageEvent<EncodedBatch | { error: string }>) =>
        'error' in data ? reject(new Error(data.error)) : resolve(data);
      producer.onerror = (event) => reject(new Error(event.message));
      producer.postMessage([rows, i, framesPerBatch]);
    });
  if (reader && writer) {
    for (let i = 0; i < batches; i++) {
      const input = await batch(i);
      await writer.append(input.patch);
      encodingMs.push(input.encodeMs);
      await feed!.store.put('feed/' + i, pendingFrame!);
      pendingFrame = undefined;
    }
    await writer.finish();
    // Only the reader holds the recording while it is measured.
    writer.destroy();
    producer.postMessage(feed!.directory);
  }
  fetched = 0;
  const canvas = document.querySelector('main')!.appendChild(document.createElement('canvas'));
  resources.defer(() => canvas.remove());
  let now = performance.now();
  await gpu.step(now);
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
  const draw = async () => {
    let cpu = 0;
    const device: number[] = [];
    const until = performance.now() + 10_000;
    do {
      const frames = view.stats.frames;
      await gpu.step((now += 16.67));
      if (view.stats.frames > frames) {
        cpu += view.stats.cpuMs;
        if (view.stats.gpuMs) device.push(view.stats.gpuMs);
      }
      if (errors.length) throw new Error(errors[0]);
      if (view.complete && !view.stats.tilesLoading && !view.wantsFrame) return { cpu, device };
      await gpu.done();
      if (view.stats.tilesLoading) await new Promise((resolve) => setTimeout(resolve, 0));
    } while (performance.now() < until);
    throw new Error(`live frame did not settle: ${JSON.stringify(view.waiting)}`);
  };
  const encode: number[] = [],
    append: number[] = [],
    cpu: number[] = [],
    device: number[] = [],
    uploaded: number[] = [];
  const samples = [];
  let startedTasks = 0,
    wire = 0;
  await draw();
  for (let i = 0; i < batches; i++) {
    if (i === warm) startedTasks = await task();
    const { patch, encodeMs } = await batch(i);
    const started = performance.now(),
      prior = gpu.work.uploaded;
    if (reader) {
      await reader.apply({ kind: 'frames', recording: 'run', seq: BigInt(i + 1), bytes: patch });
      for (const ack of publications.get(i) ?? []) await reader.apply(ack);
    } else if (writer) {
      await writer.append(patch);
      if (i >= warm) appended[i] = performance.now();
    } else base.apply(patch);
    const written = performance.now() - started;
    const rendered = await draw();
    if (i >= warm) {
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
