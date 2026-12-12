import type { Scene, Camera, Fit, Data } from 'latkit';
export interface Picture {
  scene: Scene;
  camera?: Camera;
  fit?: Fit;
  sources?: Data[];
}
