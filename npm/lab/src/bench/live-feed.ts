/** The synthetic producer runs outside the measured reader or writer, as a network feed would. */
import { Patch } from 'latkit';

export interface EncodedBatch {
  patch: Uint8Array;
  encodeMs: number;
}

/** The updates a writer gave its readers, one file per batch, for the producer to deliver again. */
export interface Captured {
  updates: Blob[];
}

let at: Float64Array | undefined;
let values: Float32Array | undefined;
let captured: Blob[] | undefined;
globalThis.onmessage = async ({ data }: MessageEvent<[number, number, number] | Captured>) => {
  if (!Array.isArray(data)) {
    captured = data.updates;
    return;
  }
  const [rows, batch, frames] = data;
  if (captured) {
    try {
      const patch = new Uint8Array(await captured[batch]!.arrayBuffer());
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
