import { Data, Gpu, Tiles, TileWriter, View, type LivePublished } from 'latkit';
import bindings from 'latkit-bindings';
import { quantile } from '../../npm/examples/gate/quantile.ts';
import { machine } from './main.ts';

/** A fixed-window recording on a real worker, backed by origin-private files. */
export async function recording(
  rows: number,
  chunk: number,
  batches: number,
  pace: number,
  task: () => Promise<number>,
  mode: 'reader' | 'writer' | 'data',
) {
  const gpu = await Gpu.create();
  const memory = (await bindings()).memory;
  const base = new Data('stream').axis('time', 's').replace('Signal', { count: rows });
  const root = await navigator.storage.getDirectory();
  const directory = await root.getDirectoryHandle('recording', { create: true });
  const file = (path: string, create = false) =>
    directory.getFileHandle(encodeURIComponent(path), { create });
  let fetched = 0;
  const fetchedByLevel: Record<string, number> = {};
  const read = async (path: string) => {
    const bytes = new Uint8Array(await (await (await file(path)).getFile()).arrayBuffer());
    fetched += bytes.length;
    const level = /\/(\d+)\/\d+\.latk$/.exec(path)?.[1];
    if (level) fetchedByLevel[level] = (fetchedByLevel[level] ?? 0) + bytes.length;
    return bytes;
  };
  const write = async (path: string, bytes: Uint8Array) => {
    const stream = await (await file(path, true)).createWritable();
    await stream.write(bytes as Uint8Array<ArrayBuffer>);
    await stream.close();
  };
  const writer =
    mode === 'data'
      ? undefined
      : await TileWriter.create(base, {
          recording: 'run',
          fields: [['Signal', 'v']],
          chunk,
          store: {
            put: write,
            publish: write,
            read,
          },
        });
  const reader =
    mode === 'reader' ? await Tiles.live('stream', 'live.json', { fetch: read }) : undefined;
  // Publications by the batch they follow: what a reader takes after that batch.
  const publications = new Map<number, LivePublished>();
  const landed: LivePublished[] = [];
  // When each measured batch was appended, and how long its spans took to publish after.
  const appended = new Map<bigint, number>();
  const archive: number[] = [];
  writer?.on('published', (published) => {
    landed.push(published);
    publications.set(Number(published.seq) - 1, published);
    const at = appended.get(published.seq);
    if (at !== undefined) archive.push(performance.now() - at);
  });
  const producer = new Worker(new URL('./live-feed.ts', import.meta.url), { type: 'module' });
  const batch = (i: number) =>
    new Promise<Uint8Array>((resolve, reject) => {
      producer.onmessage = ({ data }: MessageEvent<Uint8Array>) => resolve(data);
      producer.onerror = (event) => reject(new Error(event.message));
      producer.postMessage([rows, i]);
    });
  if (reader && writer) {
    for (let i = 0; i < batches; i++) await writer.append(await batch(i));
    await writer.checkpoint();
    writer.destroy();
  }
  fetched = 0;
  const canvas = document.querySelector('main')!.appendChild(document.createElement('canvas'));
  let now = performance.now();
  await gpu.step(now);
  const view = await View.create(
    canvas,
    { space: 'plot', ease: 0, marks: [{ lines: ['stream', 'Signal'], trace: 'v' }] },
    { gpu, sources: [reader ?? writer?.source ?? base], camera: { x: [0, 60], y: [-2, 2] } },
  );
  const errors: string[] = [];
  view.on('error', (e) => errors.push(e.message));
  view.on('failures', (all) => errors.push(...all.map((e) => e.message)));
  const draw = async () => {
    let cpu = 0;
    const device: number[] = [];
    for (let i = 0; i < 120; i++) {
      const frames = view.stats.frames;
      await gpu.step((now += 16.67));
      if (view.stats.frames > frames) {
        cpu += view.stats.cpuMs;
        if (view.stats.gpuMs) device.push(view.stats.gpuMs);
      }
      if (errors.length) throw new Error(errors[0]);
      if (view.complete && !view.stats.tilesLoading && !view.wantsFrame) return { cpu, device };
      await gpu.done();
    }
    throw new Error('live frame did not settle');
  };
  const append: number[] = [],
    cpu: number[] = [],
    device: number[] = [],
    uploaded: number[] = [];
  const samples = [];
  const warm = Math.floor(Math.min(10, batches / 3));
  let startedTasks = 0,
    wire = 0,
    control = 0;
  try {
    await draw();
    for (let i = 0; i < batches; i++) {
      if (i === warm) startedTasks = await task();
      const patch = await batch(i);
      const started = performance.now(),
        prior = gpu.work.uploaded;
      if (reader) {
        await reader.apply({ kind: 'append', recording: 'run', seq: BigInt(i + 1), patch });
        const ack = publications.get(i);
        if (ack) {
          landed.push(ack);
          await reader.apply(ack);
        }
      } else if (writer) {
        await writer.append(patch);
        if (i >= warm) appended.set(BigInt(i + 1), performance.now());
      } else base.apply(patch);
      const written = performance.now() - started;
      const rendered = await draw();
      if (i >= warm) {
        wire += patch.length;
        for (const ack of landed)
          control += new TextEncoder().encode(
            JSON.stringify(ack, (_, v: unknown) => (typeof v === 'bigint' ? String(v) : v)),
          ).length;
        append.push(written);
        uploaded.push(gpu.work.uploaded - prior);
        cpu.push(rendered.cpu);
        device.push(...rendered.device);
      }
      // Publications that land while the next batch waits count toward it.
      landed.length = 0;
      if ((i + 1) % 50 === 0 || i === batches - 1)
        samples.push({ update: i + 1, heap: memory.buffer.byteLength, resident: gpu.resident });
      if (pace > 0)
        await new Promise((r) => setTimeout(r, Math.max(0, pace - performance.now() + started)));
    }
    const mainTaskMsPerUpdate = (1000 * ((await task()) - startedTasks)) / (batches - warm);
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
  } finally {
    // Archiving the last batches may still be writing files: let it end before they go.
    await writer?.checkpoint().catch(() => undefined);
    producer.terminate();
    view.destroy();
    reader?.destroy();
    writer?.destroy();
    base.destroy();
    gpu.destroy();
    await root.removeEntry('recording', { recursive: true });
  }
}
