import { Data, Gpu, Tiles, TileWriter, View, type LivePublished, type LiveTiles } from 'latkit';
import bindings from 'latkit-bindings';
import { quantile } from '../../npm/examples/gate/quantile.ts';
import { machine } from './machine.ts';
import { openStore } from './opfs.ts';
import type { EncodedBatch } from './live-feed.ts';

// Both reader protocols receive the same publication once each complete span becomes available.
// Measurement starts after finish, so every file named by this schedule is already durable.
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

// The installed 0.15 reader consumes raw patches. Only the historical benchmark uses this type.
interface RawReader {
  apply(update: {
    kind: 'append';
    recording: string;
    seq: bigint;
    patch: Uint8Array;
  }): Promise<void>;
}

/** A fixed-window recording on a real worker, backed by origin-private files. */
export async function recording(
  rows: number,
  chunk: number,
  batches: number,
  pace: number,
  task: () => Promise<number>,
  mode: 'reader' | 'writer' | 'data',
  feedFormat: 'prepared' | 'raw' = 'prepared',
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
  let publications = new Map<number, LivePublished>();
  let publicationSchedule: string | undefined;
  const framesPerBatch = 10;
  const warm = Math.floor(Math.min(10, batches / 3));
  const appended: number[] = [];
  let archivedBatches = 0;
  const archive: number[] = [];
  const errors: string[] = [];
  let control = 0;
  writer?.on('error', (e) => errors.push(e.message));
  if (feedFormat === 'prepared')
    writer?.on('update', (published) => {
      if (published.kind === 'frames') {
        if (reader) pendingFrame = published.bytes;
        return;
      }
      if (reader) return;
      if (Number(published.seq) - 1 >= warm) control += controlBytes(published).length;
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
      const bytes = feedFormat === 'raw' ? input.patch : pendingFrame;
      if (!bytes) throw new Error(`missing producer update for batch ${i + 1}`);
      await feed!.store.put('feed/' + i, bytes);
      pendingFrame = undefined;
    }
    const final = await writer.finish();
    publications = readerPublications(final, chunk, framesPerBatch);
    const encoded = [];
    for (const [batch, publication] of publications) {
      const bytes = controlBytes(publication);
      if (batch >= warm) control += bytes.length;
      encoded.push(bytes);
    }
    const checksum = await crypto.subtle.digest('SHA-256', await new Blob(encoded).arrayBuffer());
    publicationSchedule = Array.from(new Uint8Array(checksum), (v) =>
      v.toString(16).padStart(2, '0'),
    ).join('');
    // Only the reader holds the recording while it is measured.
    writer.destroy();
    producer.postMessage(feed!.directory);
  }
  fetched = 0;
  for (const level of Object.keys(fetchedByLevel)) delete fetchedByLevel[level];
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
      const seq = BigInt(i + 1);
      if (feedFormat === 'raw')
        await (reader as unknown as RawReader).apply({
          kind: 'append',
          recording: 'run',
          seq,
          patch,
        });
      else await reader.apply({ kind: 'frames', recording: 'run', seq, bytes: patch });
      const publication = publications.get(i);
      if (publication) await reader.apply(publication);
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
    publicationSchedule,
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
