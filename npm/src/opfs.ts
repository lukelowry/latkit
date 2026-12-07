/** Files of the origin private file system (OPFS), found by path. A worker writes them. */

/** The names along `path`, which `/` separates. */
export function names(path: string): string[] {
  return path.split('/').filter((name) => name !== '');
}

/** The directory at `names` from the file system's root, each made if `create` is set. */
export async function directory(
  names: readonly string[],
  create = false,
): Promise<FileSystemDirectoryHandle> {
  let found = await navigator.storage.getDirectory();
  for (const name of names) found = await found.getDirectoryHandle(name, { create });
  return found;
}

/** A file open for synchronous writes. Early Safari returned promises here, so each call is awaited. */
interface SyncFile {
  write(bytes: Uint8Array, options: { at: number }): unknown;
  truncate(size: number): unknown;
  flush(): unknown;
  close(): unknown;
}

/**
 * Writes `bytes` as the file at `path`, making its directories. It runs in a worker, where every
 * browser with the file system opens a file for synchronous writes. With `replace`, a browser
 * that has writable streams replaces the file at once, when the stream closes. Otherwise the file
 * is written in place.
 */
export async function write(
  path: string,
  bytes: Uint8Array<ArrayBuffer>,
  replace: boolean,
): Promise<void> {
  const within = names(path);
  const name = within.pop() ?? '';
  const handle = await (await directory(within, true)).getFileHandle(name, { create: true });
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
    await file.truncate(bytes.byteLength);
    await file.flush();
  } finally {
    await file.close();
  }
}
