import { readFileSync } from 'node:fs';
import { Data } from 'latkit';
import { voltageDip } from '../../npm/lab/src/gallery/voltage.ts';

interface Recording {
  times: number[];
  bus_ids: number[];
}

export default function draw() {
  const dir = new URL('../../crates/latkit-cli/examples/wecc240-fault/recording/', import.meta.url);
  const { times, bus_ids } = JSON.parse(
    readFileSync(new URL('metadata.json', dir), 'utf8'),
  ) as Recording;
  const buffer = readFileSync(new URL('voltage.f32', dir));
  const bytes = new DataView(buffer.buffer, buffer.byteOffset, buffer.byteLength);
  const bus = bus_ids.indexOf(4005);
  if (bus < 0) throw new Error('The recording contains no bus 4005.');
  const vm = times.map((_, frame) => bytes.getFloat32(4 * (frame * bus_ids.length + bus), true));
  const grid = new Data('grid').replace('Bus', { name: ['John Day'] });
  grid.axis('time', 's').append('Bus', times, { vm });
  return voltageDip(grid);
}
