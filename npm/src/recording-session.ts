/** A recording's session, run identically in a jobs worker or on the calling thread. */
import { Session } from '../pkg/latkit_jobs.js';
import type { RecordingCommand, RecordingReply } from './recording.js';

export type FileBytes = [string, Uint8Array];
/** Opens the session from the dataset in `base`: the index's checkpoint, or the head `at` describes. */
export type Open = { kind: 'open'; base: Uint8Array; index: string; at?: string };
/** Answers the `live.json` of a new recording. */
export type Create = { kind: 'create'; recording: string; chunk?: number; maxPendingBytes: number };
export type Command = Open | Create | { kind: 'close' } | RecordingCommand;

/** What a command answers (see `RecordingAnswer` in the Rust library). */
export interface Answer {
  /** The input transferred back to its owner for recovery or a retry. */
  input?: Uint8Array;
  /** What the page reads. An opened session answers its dataset's name. */
  reply: RecordingReply & { name?: string };
  /** Each taker's packet of an appended batch. */
  packets: Uint8Array[];
  /** Files to put in the store, in any order. */
  files: FileBytes[];
  /** Documents to publish once the files are stored, in order. */
  publish: FileBytes[];
  /** The next `live.json`, to publish last and then adopt. */
  index?: Uint8Array;
  /** A captured head's dataset. */
  bytes?: Uint8Array;
  error?: { code: string; message: string };
}

const empty = (): Answer => ({ reply: {}, packets: [], files: [], publish: [] });

/** `error` as a worker posts it. */
export function failed(error: unknown): { code: string; message: string } {
  const { code, message } = (error ?? {}) as { code?: unknown; message?: unknown };
  return typeof code === 'string' && typeof message === 'string'
    ? { code, message }
    : { code: 'io', message: String(error) };
}

export class RecordingSession {
  #session?: Session;

  run(command: Command, input?: Uint8Array): Answer {
    if (command.kind === 'create')
      return {
        ...empty(),
        index: Session.index(command.recording, command.chunk, command.maxPendingBytes),
      };
    if (command.kind === 'open') {
      this.close();
      this.#session = new Session(command.base, command.index, command.at);
      return { ...empty(), reply: { name: this.#session.name() } };
    }
    if (command.kind === 'close') {
      this.close();
      return empty();
    }
    if (!this.#session) throw Error('recording session is closed');
    return this.#session.run(command, input) as Answer;
  }

  close() {
    this.#session?.free();
    this.#session = undefined;
  }
}
