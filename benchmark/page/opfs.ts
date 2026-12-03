import type { TileStore } from 'latkit';

export async function readFile(directory: FileSystemDirectoryHandle, path: string) {
  const handle = await directory.getFileHandle(encodeURIComponent(path));
  return new Uint8Array(await (await handle.getFile()).arrayBuffer());
}

/** Opens the benchmark's recording directory after checking main-thread binary replacement. */
export async function openStore(directory: FileSystemDirectoryHandle) {
  const file = (path: string, create = false) =>
    directory.getFileHandle(encodeURIComponent(path), { create });
  const read = (path: string) => readFile(directory, path);

  async function replace(handle: FileSystemFileHandle, bytes: Uint8Array) {
    const stream = await handle.createWritable();
    try {
      const data =
        bytes.buffer instanceof ArrayBuffer
          ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)
          : new Uint8Array(bytes);
      await stream.write(data);
      await stream.close();
    } catch (error) {
      await stream.abort().catch(() => {});
      throw error;
    }
  }

  const probe = await file('probe-' + crypto.randomUUID(), true);
  try {
    if (typeof probe.createWritable !== 'function')
      throw new DOMException(
        'Recording needs main-thread OPFS writable streams',
        'NotSupportedError',
      );
    for (const expected of [Uint8Array.of(0, 1, 2, 3).subarray(1), Uint8Array.of(4)]) {
      await replace(probe, expected);
      const actual = await read(probe.name);
      if (actual.length !== expected.length || !expected.every((v, i) => actual[i] === v))
        throw new Error('OPFS returned different bytes after closing the writable stream');
    }
  } catch (error) {
    // A failed filesystem can also reject cleanup. Report the write or read that failed.
    await directory.removeEntry(probe.name).catch(() => {});
    throw error;
  }
  await directory.removeEntry(probe.name);

  const write = async (path: string, bytes: Uint8Array) => replace(await file(path, true), bytes);
  return { read, put: write, publish: write } satisfies TileStore;
}
