/** The synthetic producer runs outside the measured reader or writer, as a network feed would. */
import { Patch } from 'latkit';
import { readFile } from './opfs.ts';

export interface EncodedBatch {
  patch: Uint8Array;
  encodeMs: number;
}

let at: Float64Array | undefined;
let values: Float32Array | undefined;
let replay: FileSystemDirectoryHandle | undefined;
globalThis.onmessage = async ({
  data,
}: MessageEvent<[number, number, number] | FileSystemDirectoryHandle>) => {
  if (!Array.isArray(data)) {
    replay = data;
    return;
  }
  const [rows, batch, frames] = data;
  if (replay) {
    try {
      const patch = await readFile(replay, 'feed/' + batch);
      globalThis.postMessage({ patch, encodeMs: 0 } satisfies EncodedBatch, {
        transfer: [patch.buffer],
      });
    } catch (error) {
      globalThis.postMessage({ error: String(error) });
    }
    return;
  }
  values ??= Float32Array.from({ length: frames * rows }, (_, i) => Math.sin(i / rows + (i % 100)));
  at ??= new Float64Array(frames);
  for (let j = 0; j < frames; j++) at[j] = (frames * batch + j) / 100;
  const start = performance.now();
  const patch = new Patch('stream').append('Signal', at, { v: values }).toBytes();
  const result: EncodedBatch = { patch, encodeMs: performance.now() - start };
  globalThis.postMessage(result, { transfer: [patch.buffer] });
};
