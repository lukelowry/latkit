import { Data } from 'latkit';
import type { Picture } from './picture.ts';

export default async function draw(): Promise<Picture> {
  return voltageDip(await Data.read(new URL('./john-day.latk', import.meta.url).href));
}

// WECC 240, bus 4005. Both samples at each fault boundary are retained.
export function voltageDip(grid: Data): Picture {
  return {
    sources: [grid],
    size: [1200, 720],
    camera: { x: [0.8, 1.6], y: [0.9, 1.1] },
    scene: {
      space: {
        plot: {
          x: {
            label: 'Time (s)',
            ticks: [0.8, [1, '1.00 (fault)'], [1.15, '1.15 (clear)'], 1.4, 1.6],
          },
          y: { label: 'Voltage (p.u.)', ticks: [0.9, 0.95, 1, 1.05, 1.1], precision: 2 },
        },
      },
      title: { text: 'John Day', subtitle: 'Bus 4005 (WECC240)' },
      theme: {
        background: '#101923',
        text: { color: '#e2eaf1', size: 13, halo: 0 },
        grid: { color: '#334454' },
        plot: { playhead: '#00000000' },
      },
      marks: [{ lines: grid.table('Bus'), trace: 'vm', width: 2.5, color: '#6edac9' }],
    },
  };
}
