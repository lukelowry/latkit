import { Data, type Scene } from 'latkit';
import dataUrl from './hawaii/data.json?url';
import scene from './hawaii/scene.json?raw';
import type { Picture } from './picture.ts';
export default async function hawaii(): Promise<Picture> {
  return { scene: JSON.parse(scene) as Scene, sources: [await Data.read(dataUrl)] };
}
