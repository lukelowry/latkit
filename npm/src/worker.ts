/**
 * The worker that runs views' jobs. The page's first message is the compiled jobs module, which
 * the worker instantiates and acknowledges with `{ ready: true }`. Each later message is a job's
 * bytes, answered with `{ bytes }` holding the result. Failures post `{ error }`.
 */

import { initSync, job, Ingest } from '../pkg/latkit_jobs.js';
import type { Command, FileBytes } from './ingest.js';

const scope = globalThis as unknown as {
  onmessage: ((event: MessageEvent<WebAssembly.Module | Uint8Array | Command>) => void) | null;
  postMessage(message: unknown, transfer?: Transferable[]): void;
};

let ready = false;
let recording: Ingest | undefined;
scope.onmessage = ({ data }) => {
  const patch =
    'kind' in data && data.kind === 'append' && data.returnPatch ? data.patch : undefined;
  try {
    if (data instanceof WebAssembly.Module) {
      initSync({ module: data });
      ready = true;
      scope.postMessage({ ready: true });
    } else if (data instanceof Uint8Array) {
      if (!ready) throw new Error('worker has not received its WASM module');
      const bytes = job(data);
      scope.postMessage({ bytes }, [bytes.buffer]);
    } else if (data.kind === 'open') {
      recording?.free();
      recording = new Ingest(data.base, data.metadata);
      scope.postMessage({ ready: true });
    } else if (!recording) {
      throw new Error('recording worker has no checkpoint');
    } else {
      const p = data.published;
      if (p) recording.publish(p.seq, p.ends, p.final);
      if (data.kind === 'append') {
        const bytes = recording.append(data.seq, data.patch);
        if (patch) scope.postMessage({ bytes, patch }, [bytes.buffer, patch.buffer as ArrayBuffer]);
        else scope.postMessage({ bytes }, [bytes.buffer]);
        return;
      }
      const files: FileBytes[] = [];
      recording.spans(data.final, (path: string, bytes: Uint8Array) => files.push([path, bytes]));
      scope.postMessage(
        { files },
        files.map(([, bytes]) => bytes.buffer as ArrayBuffer),
      );
    }
  } catch (error) {
    if (patch) scope.postMessage({ error: String(error), patch }, [patch.buffer as ArrayBuffer]);
    else scope.postMessage({ error: String(error) });
  }
};
