/** A recording's store, and the one latkit keeps in the origin private file system. */
import { bytesOf, due, thrown, waited, type ByteSource, type Due, type Wait } from './internal.js';
import { JobWorker } from './jobs.js';
import { recordingRuntime } from './load.js';
import { directory, names } from './opfs.js';

/**
 * A recording's directory, which one writer owns. Paths are relative to it. Any object with these
 * three methods is a store.
 */
export abstract class TileStore {
  /** Reads a file. */
  abstract read(path: string): Promise<ByteSource>;
  /** Writes a file that never changes. Writing the same bytes again must succeed. */
  abstract put(path: string, bytes: Uint8Array): Promise<void>;
  /** Replaces an index at once, after every file it names is readable. */
  abstract publish(path: string, bytes: Uint8Array): Promise<void>;

  /**
   * Opens directory `path` of the origin private file system (OPFS) as a store, creating it if it
   * is not there. A worker writes the files, so the store also works where a page has no writable
   * streams, as in Safari before 26. There an index is rewritten in place, not replaced at once.
   * Opening writes a file, replaces it, and reads it back, to check that the browser keeps the
   * bytes it is given. Rejects with an `unsupported` error where the browser gives no file
   * system, as a private window may, or has no workers, and with an `io` error if the check fails.
   *
   * ```ts
   * const store = await TileStore.opfs('runs/42');
   * const writer = await TileWriter.create(grid, { store });
   * ```
   */
  static async opfs(path: string, wait: Wait = {}): Promise<TileStore> {
    const until = due(wait);
    const store = new Opfs(names(path));
    await waited(store.check(until), until, 'opening the store');
    return store;
  }
}

/** A directory of the origin private file system, by the names along its path. */
class Opfs extends TileStore {
  constructor(private readonly root: readonly string[]) {
    super();
  }

  async read(path: string): Promise<ByteSource> {
    const within = [...this.root, ...names(path)];
    const name = within.pop() ?? '';
    try {
      return await (await (await directory(within)).getFileHandle(name)).getFile();
    } catch (cause) {
      throw thrown({ code: 'io', message: `could not read ${path} from the store`, cause });
    }
  }

  put(path: string, bytes: Uint8Array): Promise<void> {
    return written([...this.root, path].join('/'), bytes, false);
  }

  publish(path: string, bytes: Uint8Array): Promise<void> {
    return written([...this.root, path].join('/'), bytes, true);
  }

  /** Writes a file, replaces it, and reads it back, then removes it. */
  async check(until: Due): Promise<void> {
    // A browser that has the file system may still refuse it, as Safari does in a private window.
    await Promise.resolve()
      .then(() => navigator.storage.getDirectory())
      .catch((cause: unknown) => {
        throw thrown({
          code: 'unsupported',
          message: 'this browser gives no origin private file system',
          cause,
        });
      });
    const probe = `probe-${crypto.randomUUID()}`;
    try {
      await this.put(probe, Uint8Array.of(1, 2, 3, 4));
      await this.publish(probe, Uint8Array.of(5, 6));
      const { bytes } = await bytesOf(await this.read(probe), until);
      if (bytes.length !== 2 || bytes[0] !== 5 || bytes[1] !== 6)
        throw thrown({
          code: 'io',
          message: 'the origin private file system did not keep the bytes it was given',
        });
    } finally {
      await directory(this.root)
        .then((root) => root.removeEntry(probe))
        .catch(() => {});
    }
  }
}

/** A worker's answer to a write. */
interface Written {
  written?: true;
  error?: string;
}

/** The worker that writes every store's files, started by the first write. */
let worker: JobWorker<Written> | undefined;
/** The last write asked for. Writes run one at a time, in order. */
let last: Promise<unknown> = Promise.resolve();
/** Closes the worker 30 seconds after its last write. */
let closing: ReturnType<typeof setTimeout> | undefined;

/** Writes `bytes` as the file at `path` of the origin private file system, in the worker. */
function written(path: string, bytes: Uint8Array, replace: boolean): Promise<void> {
  const run = last.then(async () => {
    clearTimeout(closing);
    const runtime = recordingRuntime();
    const create = await runtime.worker();
    if (!create)
      throw thrown({
        code: 'unsupported',
        message: 'a store in the origin private file system needs workers',
      });
    if (!worker || worker.lost) worker = new JobWorker<Written>(create, runtime.module, () => {});
    const writing = worker;
    // The worker takes a copy of exactly these bytes, since a caller may write them again.
    const copy = bytes.slice();
    try {
      const answer = await writing.request({ write: path, bytes: copy, replace }, [copy.buffer]);
      if (!answer?.written)
        throw thrown({
          code: 'io',
          message: `could not write ${path} to the store: ${answer?.error ?? 'no answer'}`,
        });
    } finally {
      closing = setTimeout(() => writing.close(), 30_000);
    }
  });
  last = run.catch(() => {});
  return run;
}
