/** The synthetic producer runs outside the measured reader or writer, as a network feed would. */
import { Patch } from 'latkit';

let values: Float32Array | undefined;
globalThis.onmessage = ({
  data: [rows, batch, frames],
}: MessageEvent<[number, number, number]>) => {
  values ??= Float32Array.from({ length: frames * rows }, (_, i) => Math.sin(i / rows + (i % 100)));
  const at = Array.from({ length: frames }, (_, j) => (frames * batch + j) / 100);
  const bytes = new Patch('stream').append('Signal', at, { v: values }).toBytes();
  globalThis.postMessage(bytes, { transfer: [bytes.buffer] });
};
