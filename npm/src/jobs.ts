/**
 * latkit's jobs: the work that scales with the data, such as layouts, triangles, and decoding. A
 * WebAssembly module of its own does it, loaded the first time there is a job, so the module that
 * draws carries none of that code. A pool of workers runs it, started on demand. Each worker
 * receives the compiled module once and has its own WebAssembly memory.
 */

import { asset, sharedLoad, thrown, type LatkitError } from './internal.js';

/** A worker's message: that it is ready, a job's bytes, or why it failed. */
interface Answer {
  ready?: boolean;
  bytes?: Uint8Array;
  error?: string;
}

/** The error for a failed job: `cause` if it is a latkit error, else an `io` error from it. */
function failure(cause: unknown): LatkitError {
  if (cause instanceof Error && 'code' in cause) return cause as LatkitError;
  const message = cause instanceof Error ? cause.message : String(cause);
  return thrown({ code: 'io', message, cause: cause instanceof Error ? cause : undefined });
}

/**
 * Returns the jobs module compiled, from `source`: the module itself, or its URL. It is fetched
 * and compiled on the first call, and again on a call after one that failed with an `io` error, as
 * when its server answers an error or goes silent.
 */
export function compiled(source: string | WebAssembly.Module): () => Promise<WebAssembly.Module> {
  return sharedLoad(async () => {
    if (typeof source !== 'string') return source;
    try {
      const response = await asset(source);
      // A server that names another content type gets the bytes compiled once they are all here.
      const streams = response.headers.get('Content-Type')?.startsWith('application/wasm');
      return await (streams && typeof WebAssembly.compileStreaming === 'function'
        ? WebAssembly.compileStreaming(response)
        : WebAssembly.compile(await response.arrayBuffer()));
    } catch (cause) {
      throw thrown({ code: 'io', message: `could not load latkit's jobs from ${source}`, cause });
    }
  });
}

/** One jobs worker's handshake, active request and deadline. Pooling policy belongs to
 * the caller: a stateless job borrows the worker, a recording session stays on it. */
export class JobWorker<T extends { error?: unknown }> {
  lost = false;
  #ready = false;
  #timer?: ReturnType<typeof setTimeout>;
  #pending?: { send(): void; resolve(value: T): void; reject(error: Error): void };

  readonly #worker: Worker;

  constructor(
    create: () => Worker,
    module: () => Promise<WebAssembly.Module>,
    private retired: () => void,
  ) {
    try {
      this.#worker = create();
    } catch (cause) {
      throw failure(cause);
    }
    const worker = this.#worker;
    worker.onmessage = ({ data }: MessageEvent<T & { ready?: boolean }>) => {
      if (!this.#ready) {
        if (!data?.ready) return this.close(failure(data?.error ?? 'worker initialization failed'));
        this.#ready = true;
        this.#pending?.send();
      } else {
        const pending = this.#pending;
        this.#pending = undefined;
        clearTimeout(this.#timer);
        pending?.resolve(data);
      }
    };
    worker.onmessageerror = () => this.close(failure('could not read worker message'));
    worker.onerror = (e) => {
      e.preventDefault?.();
      this.close(failure(e.message || 'worker failed'));
    };
    void Promise.resolve()
      .then(module)
      .then((value) => {
        if (!this.lost && !this.#ready) worker.postMessage(value);
      })
      .catch((error: unknown) => this.close(failure(error)));
  }

  request(message: unknown, transfer: Transferable[] = []): Promise<T> {
    return new Promise((resolve, reject) => {
      if (this.lost || this.#pending) return reject(failure('worker unavailable'));
      const send = () => {
        try {
          this.#worker.postMessage(message, transfer);
        } catch (error) {
          this.close(failure(error));
        }
      };
      this.#pending = { send, resolve, reject };
      this.#timer = setTimeout(
        () => this.close(thrown({ code: 'timeout', message: 'a worker job timed out' })),
        60_000,
      );
      if (this.#ready) send();
    });
  }

  close(error = failure('worker closed')) {
    if (this.lost) return;
    this.lost = true;
    clearTimeout(this.#timer);
    this.#worker.onmessage = this.#worker.onmessageerror = this.#worker.onerror = null;
    this.#worker.terminate();
    this.#pending?.reject(error);
    this.#pending = undefined;
    this.retired();
  }
}

const local = new WeakMap<
  () => Promise<WebAssembly.Module>,
  Promise<typeof import('../pkg/latkit_jobs.js')>
>();
/** Loads the same jobs bindings once for stateless jobs and same-thread recording sessions. */
export function localJobs(module: () => Promise<WebAssembly.Module>) {
  let ready = local.get(module);
  if (!ready) {
    ready = Promise.all([import('../pkg/latkit_jobs.js'), module()])
      .then(([bindings, compiled]) => {
        bindings.initSync({ module: compiled });
        return bindings;
      })
      .catch((error: unknown) => {
        local.delete(module);
        throw failure(error);
      });
    local.set(module, ready);
  }
  return ready;
}

/**
 * How many jobs latkit runs at once, each on a worker of its own: one fewer than the number of
 * cores, from 1 to 4.
 */
export const WORKERS = Math.max(
  1,
  Math.min(4, (globalThis.navigator?.hardwareConcurrency ?? 2) - 1),
);

/** The workers that run latkit's jobs. */
export interface Jobs {
  /** Runs the job in `bytes` on a worker, and resolves with its answer's bytes. */
  run(bytes: Uint8Array): Promise<Uint8Array>;
  /** Starts workers until `count` are running, so the jobs that follow find them ready. */
  start(count: number): void;
}

/**
 * Returns the workers latkit hands its jobs to, given `module`, which resolves to the compiled
 * jobs module. Each job runs on a pooled worker that `worker` creates, one job per worker at a
 * time. latkit queues jobs itself and hands one over only when it can run, so the pool grows only
 * to the number of jobs running at once and nothing queues here. A worker starts when a job needs
 * one, or ahead of the jobs when asked to. Idle workers are terminated after 30 seconds. A job
 * times out after one minute, counting the module's load and a new worker's startup. A failure
 * rejects that job and terminates its worker. Later jobs start a new one. Without `worker`, where
 * a browser has no workers to start, each job runs on the calling thread.
 */
export function jobs(module: () => Promise<WebAssembly.Module>, worker?: () => Worker): Jobs {
  if (!worker) return { run: async (bytes) => (await localJobs(module)).job(bytes), start() {} };
  const idle = new Map<JobWorker<Answer>, ReturnType<typeof setTimeout>>();
  let busy = 0;
  const started = () => {
    const slot = new JobWorker<Answer>(worker, module, () => {
      clearTimeout(idle.get(slot));
      idle.delete(slot);
    });
    return slot;
  };
  /** Keeps `slot` for the next job. */
  const kept = (slot: JobWorker<Answer>) =>
    idle.set(
      slot,
      setTimeout(() => slot.close(), 30_000),
    );
  return {
    start(count) {
      try {
        while (idle.size + busy < count) kept(started());
      } catch {
        // A job says why workers do not start.
      }
    },
    async run(bytes) {
      let slot = idle.keys().next().value;
      if (slot) {
        clearTimeout(idle.get(slot));
        idle.delete(slot);
      } else slot = started();
      busy++;
      try {
        // A worker that is still starting takes the job once it is ready.
        const answer = await slot.request(bytes, [bytes.buffer as ArrayBuffer]);
        if (!(answer?.bytes instanceof Uint8Array))
          throw failure(answer?.error ?? 'invalid worker answer');
        kept(slot);
        return answer.bytes;
      } catch (error) {
        slot.close();
        throw failure(error);
      } finally {
        busy--;
      }
    },
  };
}
