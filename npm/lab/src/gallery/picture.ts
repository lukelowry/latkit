import type { Scene, Camera, Fit, Data } from 'latkit';
export interface Picture {
  scene: Scene;
  camera?: Camera;
  fit?: Fit;
  sources?: Data[];
  /** Frame and output size for a still render. */
  elapsed?: number;
  at?: number;
  size?: readonly [number, number];
}
