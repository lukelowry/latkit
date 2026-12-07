/** The recording commands executed identically in a jobs worker or on the calling thread. */
import { Ingest, type Spans } from '../pkg/latkit_jobs.js';

export type FileBytes = [string, Uint8Array];
export type Open = { kind: 'open'; base: Uint8Array; metadata: string };
export type Batch = {
  kind: 'append';
  seq: bigint;
  bytes: Uint8Array;
  /** Whether to answer with the batch as readers install it. */
  frames: boolean;
  /** The fields the answer carries, by file in ascending order. Every field without them. */
  fields?: Uint32Array;
  /** The fields whose heads the answer carries, by file in ascending order. */
  heads?: Uint32Array;
};
export type Release = { kind: 'release'; seq: bigint; ends: string; final: boolean };

export type Command =
  | Open
  | Batch
  | Release
  | { kind: 'capture' | 'endArchive' | 'close' }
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
  /** The recording's fields in file order, as JSON, after an append some joined with. */
  fields?: string;
  /** Space needed by the first span of the following group; zero at the end. */
  nextBytes?: number;
  ready?: boolean;
  error?: string;
}

const none = new Uint32Array();

export class RecordingSession {
  #head?: Ingest;
  #archive?: Spans;
  /** How many fields had joined the recording by the last answer. */
  #fields = 0;

  run(command: Command): Answer {
    if (command.kind === 'open') {
      this.close();
      this.#head = new Ingest(command.base, command.metadata);
      this.#fields = this.#head.count();
      return { name: this.#head.name() };
    }
    const head = this.#head;
    if (!head) throw Error('recording session is closed');
    switch (command.kind) {
      case 'append': {
        const bytes = head.append(
          command.seq,
          command.bytes,
          command.frames,
          command.fields,
          command.heads ?? none,
        );
        const fields = head.count();
        const joined = fields !== this.#fields;
        this.#fields = fields;
        return { bytes, ready: head.ready(), fields: joined ? head.fields() : undefined };
      }
      case 'release':
        head.publish(command.seq, command.ends, command.final);
        return {};
      case 'capture':
        return { bytes: head.checkpoint(), metadata: head.frontier() };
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
