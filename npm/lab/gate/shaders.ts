import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';

/** The reference GLSL emitted alongside a build requested by the local browser gate. */
export interface Stage {
  entry: string;
  stage: 'Vertex' | 'Fragment';
  code: string;
}

interface ShaderGate {
  dimensions: [number, number];
  modules: { name: string; stages: Stage[] }[];
}

export function readShaders(directory: string): ShaderGate {
  const packed = readFileSync(join(directory, 'shader-gate.json.gz'));
  return JSON.parse(gunzipSync(packed).toString('utf8')) as ShaderGate;
}
