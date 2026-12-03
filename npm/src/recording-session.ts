/** The recording commands executed identically in a jobs worker or on the calling thread. */
import { Ingest, type Spans } from '../pkg/latkit_jobs.js';

export type FileBytes = [string, Uint8Array];
export type Open = { kind: 'open'; base: Uint8Array; metadata: string };
export type Batch = {
  kind: 'append';
  seq: bigint;
  bytes: Uint8Array;
  frames: boolean | Uint32Array;
};
export type Release = { kind: 'release'; seq: bigint; ends: string; final: boolean };

export type Command =
  | Open
  | Batch
  | Release
  | { kind: 'capture' | 'possible' | 'endArchive' | 'close' }
  | { kind: 'next'; bytes: number }
  | { kind: 'archive'; final: boolean }
  | { kind: 'finalIndex'; path: string; template: string };

export interface Answer {
  /** The input transferred back to its owner for recovery or a retry. */
  input?: Uint8Array;
  bytes?: Uint8Array;
  files?: FileBytes[];
  metadata?: string;
  frontier?: string;
  name?: string;
  chunk?: number;
  /** Space needed by the first span of the following group; zero at the end. */
  nextBytes?: number;
  ready?: boolean;
  error?: string;
}

const allFields = new Uint32Array();

export class RecordingSession {
  #head?: Ingest;
  #archive?: Spans;

  run(command: Command): Answer {
    if (command.kind === 'open') {
      this.close();
      this.#head = new Ingest(command.base, command.metadata);
      return { name: this.#head.name(), chunk: this.#head.chunk() };
    }
    const head = this.#head;
    if (!head) throw Error('recording session is closed');
    switch (command.kind) {
      case 'append':
        return {
          bytes: head.append(
            command.seq,
            command.bytes,
            command.frames === true ? allFields : command.frames || undefined,
          ),
          ready: head.ready(),
        };
      case 'release':
        head.publish(command.seq, command.ends, command.final);
        return {};
      case 'capture':
        return { bytes: head.checkpoint(), metadata: head.frontier() };
      case 'possible':
        return { metadata: head.publishable() };
      case 'archive':
        this.#archive?.free();
        this.#archive = head.archive(command.final);
        return {
          metadata: this.#archive.coverage(command.final),
          nextBytes: this.#archive.nextBytes(),
        };
      case 'next':
        return this.#next(command.bytes);
      case 'finalIndex':
        if (!this.#archive) throw Error('archive cursor was lost');
        return {
          bytes: this.#archive.base(),
          metadata: this.#archive.manifest(command.path, command.template),
          frontier: this.#archive.frontier(),
        };
      case 'endArchive':
        this.#archive?.free();
        this.#archive = undefined;
        return {};
      case 'close':
        this.close();
        return {};
    }
  }

  #next(limit: number) {
    if (!this.#archive) throw Error('archive cursor was lost');
    const files: FileBytes[] = [];
    let size = 0;
    const add = (path: string, bytes: Uint8Array) => {
      files.push([path, bytes]);
      size += bytes.length;
    };
    let nextBytes = this.#archive.nextBytes();
    while (nextBytes && nextBytes <= limit - size && files.length < 8) {
      this.#archive.next(add);
      nextBytes = this.#archive.nextBytes();
    }
    if (!files.length || size > limit) throw Error('invalid archive group reservation');
    return { files, nextBytes };
  }

  close() {
    this.#archive?.free();
    this.#head?.free();
    this.#archive = undefined;
    this.#head = undefined;
  }
}
