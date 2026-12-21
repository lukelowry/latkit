import { threeBusGrid, voltageDiagram } from './network.ts';
import type { Picture } from './picture.ts';

export default function (): Picture {
  const grid = threeBusGrid();
  return {
    sources: [grid],
    size: [1000, 410],
    scene: voltageDiagram(grid),
    fit: { bounds: { min: [-130, -17, 0], max: [130, 48, 0] } },
  };
}
