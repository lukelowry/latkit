/** Files of the origin private file system (OPFS), found by path. A worker writes them. */

/** The names along `path`, which `/` separates. */
export function names(path: string): string[] {
  return path.split('/').filter((name) => name !== '');
}

/** The most directories kept. A recording has one for each level of each field. */
const KEPT = 4096;
/** Directories found so far by path, the one used longest ago first. */
const found = new Map<string, Promise<FileSystemDirectoryHandle>>();

/**
 * Runs `use` with the directory at `names` from the file system's root, each made if `create` is
 * set. A store keeps many files in each of a few directories, so a directory found once is kept.
 * It is found again when `use` fails with it, as it does once the directory has been removed.
 */
export async function within<T>(
  names: readonly string[],
  create: boolean,
  use: (directory: FileSystemDirectoryHandle) => Promise<T>,
): Promise<T> {
  const key = names.join('/');
  const kept = found.get(key);
  if (kept) {
    found.delete(key);
    found.set(key, kept);
    try {
      return await use(await kept);
    } catch {
      // Found again below.
    }
  }
  const walked = (async () => {
    let directory = await navigator.storage.getDirectory();
    for (const name of names) directory = await directory.getDirectoryHandle(name, { create });
    return directory;
  })();
  found.set(key, walked);
  if (found.size > KEPT) found.delete(found.keys().next().value!);
  walked.catch(() => {
    if (found.get(key) === walked) found.delete(key);
  });
  return use(await walked);
}

/** A file open for synchronous writes. Early Safari returned promises here, so each call is awaited. */
interface SyncFile {
  write(bytes: Uint8Array, options: { at: number }): unknown;
  truncate(size: number): unknown;
  flush(): unknown;
  close(): unknown;
}

/** A file to write: its path and bytes, and whether it replaces a file that may differ. */
export type FileWrite = [path: string, bytes: Uint8Array<ArrayBuffer>, replace: boolean];

/**
 * Writes `bytes` as the file at `path`, making its directories. It runs in a worker, where every
 * browser with the file system opens a file for synchronous writes. With `replace`, a browser
 * that has writable streams replaces the file at once, when the stream closes. Otherwise the file
 * is written in place and flushed, so it is on disk before an index names it.
 */
async function write([path, bytes, replace]: FileWrite): Promise<void> {
  const parts = names(path);
  const name = parts.pop() ?? '';
  await within(parts, true, async (directory) => {
    const handle = await directory.getFileHandle(name, { create: true });
    if (replace && typeof handle.createWritable === 'function') {
      const stream = await handle.createWritable();
      try {
        await stream.write(bytes);
        await stream.close();
      } catch (error) {
        await stream.abort().catch(() => {});
        throw error;
      }
      return;
    }
    const file = await (
      handle as unknown as { createSyncAccessHandle(): Promise<SyncFile> }
    ).createSyncAccessHandle();
    try {
      await file.write(bytes, { at: 0 });
      // A file that never changes is never longer than its bytes.
      if (replace) await file.truncate(bytes.byteLength);
      await file.flush();
    } finally {
      await file.close();
    }
  });
}

/** The most files written at once. Two halve the time a file takes, and more than eight add nothing. */
const TOGETHER = 8;

/**
 * Writes each of `files`, several at once, and resolves when all have settled with why each
 * failed: an empty string for a file that was written. No two of them share a path.
 */
export async function writeAll(files: readonly FileWrite[]): Promise<string[]> {
  const failures = files.map(() => '');
  let next = 0;
  const one = async () => {
    while (next < files.length) {
      const index = next++;
      await write(files[index]!).catch((error: unknown) => {
        failures[index] = String(error) || 'failed';
      });
    }
  };
  await Promise.all(Array.from({ length: Math.min(TOGETHER, files.length) }, one));
  return failures;
}
