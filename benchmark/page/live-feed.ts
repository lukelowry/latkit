/** The synthetic producer runs outside the measured reader or writer, as a network feed would. */
import { Patch } from 'latkit';

export interface EncodedBatch {
  patch: Uint8Array;
  encodeMs: number;
}

let at: Float64Array | undefined;
let values: Float32Array | undefined;
globalThis.onmessage = ({
  data: [rows, batch, frames],
}: MessageEvent<[number, number, number]>) => {
  values ??= Float32Array.from({ length: frames * rows }, (_, i) => Math.sin(i / rows + (i % 100)));
  at ??= new Float64Array(frames);
  for (let j = 0; j < frames; j++) at[j] = (frames * batch + j) / 100;
  const start = performance.now();
  const patch = new Patch('stream').append('Signal', at, { v: values }).toBytes();
  const result: EncodedBatch = { patch, encodeMs: performance.now() - start };
  globalThis.postMessage(result, { transfer: [patch.buffer] });
};
