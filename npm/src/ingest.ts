/** Stateful recording sessions share a bounded set of jobs workers. Each worker executes one
 * command at a time; separate sessions keep independent heads and recovery checkpoints. */
import { thrown } from './internal.js';
import { JobWorker, localJobs, WORKERS } from './jobs.js';
import { recordingRuntime } from './load.js';
import type { LiveTaker, RecordingCommand } from './recording.js';
import { failed, type Answer, type Command, type Create } from './recording-session.js';

/** A pinned archive disappeared with its worker; any immutable files already written can be reused. */
export class LostArchive extends Error {}

export interface Endpoint {
  readonly lost: boolean;
  /** Runs `command` with `input` beside it, which the answer gives back. */
  run(command: Command, input?: Uint8Array): Promise<Answer>;
  close(): void;
}

function refused(answer: Answer): Answer {
  const error = (answer as { error?: unknown } | undefined)?.error;
  if (error !== undefined) {
    const { code, message } = failed(error);
    throw code === 'invalid'
      ? thrown({ code, steps: ['recording'], reason: message })
      : thrown({ code: code === 'limit' ? code : 'io', message });
  }
  if (
    !answer ||
    typeof answer !== 'object' ||
    typeof answer.reply !== 'object' ||
    ![answer.packets, answer.files, answer.publish].every(Array.isArray)
  )
    throw thrown({ code: 'io', message: 'invalid recording worker answer' });
  return answer;
}

/** An older or broken worker must never acknowledge coverage for files it didn't supply. */
function checkedGroup(answer: Answer, needsFiles: boolean) {
  const next = answer.reply.nextBytes;
  if (
    (next === undefined ? needsFiles : !Number.isSafeInteger(next) || next < 0) ||
    (needsFiles && !answer.files.length)
  )
    throw thrown({ code: 'io', message: 'invalid archive group from recording worker' });
}

/** A FIFO for transient bytes held across asynchronous work. An indivisible allocation
 * larger than the allowance runs alone. */
class ByteWindow {
  #available: number;
  #waiting = new Set<{ bytes: number; admit(): void }>();
  constructor(readonly capacity: number) {
    this.#available = capacity;
  }

  #admit() {
    for (const turn of this.#waiting) {
      if (turn.bytes > this.#available) break;
      this.#waiting.delete(turn);
      this.#available -= turn.bytes;
      turn.admit();
    }
  }

  async run<T>(bytes: number, signal: AbortSignal, work: () => Promise<T>): Promise<T> {
    signal.throwIfAborted();
    const charge = Math.min(bytes, this.capacity);
    if (!this.#waiting.size && charge <= this.#available) {
      // Immediate callers can take their owned copy synchronously.
      this.#available -= charge;
    } else {
      await new Promise<void>((resolve, reject) => {
        const turn = {
          bytes: charge,
          admit() {
            signal.removeEventListener('abort', cancel);
            resolve();
          },
        };
        const cancel = () => {
          this.#waiting.delete(turn);
          reject(signal.reason as Error);
          this.#admit();
        };
        signal.addEventListener('abort', cancel, { once: true });
        this.#waiting.add(turn);
      });
    }
    try {
      signal.throwIfAborted();
      return await work();
    } finally {
      this.#available += charge;
      this.#admit();
    }
  }
}

// Slow stores and append/recovery commands never wait on the same capacity.
export const archiveWrites = new ByteWindow(8 * 1024 * 1024);
export const stagedInputs = new ByteWindow(16 * 1024 * 1024);
const journalCapacity = 32 * 1024 * 1024;
let journalBytes = 0;
const journals = new Set<Ingest>();
let rotating = false;

const pool = new Set<Slot>();
let sessionId = 0;
class Slot extends JobWorker<Answer> {
  users = 0;
  #queue: Promise<unknown> = Promise.resolve();
  constructor(worker: () => Worker, module: () => Promise<WebAssembly.Module>) {
    super(worker, module, () => pool.delete(this));
  }
  command(session: number, command: Command, input?: Uint8Array) {
    const run = this.#queue.then(async () => {
      const answer = await this.request(
        { session, command, input },
        input ? [input.buffer as ArrayBuffer] : [],
      );
      if (input && !(answer?.input instanceof Uint8Array))
        throw thrown({ code: 'io', message: 'recording worker did not return the input' });
      return refused(answer);
    });
    this.#queue = run.catch(() => {});
    return run;
  }
}

async function endpoint(): Promise<Endpoint> {
  const runtime = recordingRuntime();
  const create = await runtime.worker();
  if (!create) {
    const [, { RecordingSession }] = await Promise.all([
      localJobs(runtime.module),
      import('./recording-session.js'),
    ]);
    const session = new RecordingSession();
    return {
      lost: false,
      run: (command, input) =>
        Promise.resolve().then(() => {
          try {
            return refused({ ...session.run(command, input), input });
          } catch (error) {
            return refused({ error: failed(error) } as Answer);
          }
        }),
      close: () => session.close(),
    };
  }
  let slot = Array.from(pool).sort((a, b) => a.users - b.users)[0];
  if (!slot || (slot.users > 0 && pool.size < WORKERS)) {
    slot = new Slot(create, runtime.module);
    pool.add(slot);
  }
  const owner = slot,
    session = ++sessionId;
  owner.users++;
  return {
    get lost() {
      return owner.lost;
    },
    run: (command, input) => owner.command(session, command, input),
    close() {
      if (--owner.users === 0) owner.close();
      else if (!owner.lost) void owner.command(session, { kind: 'close' }).catch(() => {});
    },
  };
}

/** The `live.json` of a new recording, and the host that answered it, for the recording's
 * `Ingest` to open its session on. */
export async function created(command: Create): Promise<{ index: Uint8Array; host: Endpoint }> {
  const host = await endpoint();
  try {
    const answer = await host.run(command);
    if (!(answer.index instanceof Uint8Array))
      throw thrown({ code: 'io', message: 'invalid recording worker answer' });
    return { index: answer.index, host };
  } catch (error) {
    host.close();
    throw error;
  }
}

/** What opens a session again: a dataset, and the checkpoint of a head captured in memory. */
export interface Anchor {
  base: Uint8Array;
  at?: string;
}

/** Commands are serialized by the writer. The journal holds the batches accepted since its anchor.
 * Rotating it captures the accepted head before a later command can mutate it. A session opened
 * again takes the store's `live.json` as the writer has it, and with it the last publication. */
export class Ingest {
  #closed = false;
  #endpoint?: Endpoint;
  #archive?: Endpoint;
  /** The session that answered an index the store may not hold yet. */
  #offered?: Endpoint;
  /** The session that has the takers. */
  #told?: Endpoint;
  #takers: readonly LiveTaker[] = [];
  #name?: string;
  #log: { seq: string; bytes: Uint8Array }[] = [];
  #size = 0;
  #anchor: Anchor;
  constructor(
    base: Uint8Array,
    private readonly index: () => string,
    readonly budget: number,
    private readonly serialize: (work: () => Promise<void>) => Promise<void>,
    /** A host already taken for this recording, which its first session opens on. */
    private spare?: Endpoint,
  ) {
    this.#anchor = { base };
  }

  /** Who takes the batches. The session learns of them with the next append. */
  set takers(takers: readonly LiveTaker[]) {
    this.#takers = takers;
    this.#told = undefined;
  }

  async #owner() {
    if (this.#closed)
      throw thrown({ code: 'destroyed', message: 'the recording session was closed' });
    if (!this.#endpoint || this.#endpoint.lost) {
      this.reset();
      const host = this.spare ?? (await endpoint());
      this.spare = undefined;
      try {
        const opened = await host.run({ kind: 'open', ...this.#anchor, index: this.index() });
        this.#name = opened.reply.name;
        // Recovery keeps its journal intact if this replacement worker also fails during replay.
        for (const { seq, bytes } of this.#log)
          await host.run({ kind: 'append', seq }, bytes.slice());
        if (this.#closed)
          throw thrown({ code: 'destroyed', message: 'the recording session was closed' });
      } catch (error) {
        host.close();
        throw error;
      }
      this.#endpoint = host;
    }
    return this.#endpoint;
  }

  async run(command: RecordingCommand, input?: Uint8Array): Promise<Answer> {
    if (command.kind === 'next' || command.kind === 'publish' || command.kind === 'unpin') {
      const pinned = this.#archive;
      if (command.kind !== 'next') this.#archive = undefined;
      if (!pinned || pinned !== this.#endpoint || pinned.lost) {
        if (command.kind === 'unpin') return { reply: {}, packets: [], files: [], publish: [] };
        throw new LostArchive('recording worker lost its archive cursor');
      }
      try {
        const answer = await pinned.run(command);
        if (command.kind === 'next') checkedGroup(answer, true);
        if (answer.index) this.#offered = pinned;
        return answer;
      } catch (error) {
        if (!pinned.lost) throw error;
        if (command.kind === 'unpin') return { reply: {}, packets: [], files: [], publish: [] };
        throw new LostArchive('recording worker lost its archive cursor', { cause: error });
      }
    }
    const host = await this.#owner();
    const told = this.#told === host;
    let answer: Answer;
    try {
      answer = await host.run(
        command.kind === 'append' && !told ? { ...command, takers: [...this.#takers] } : command,
        input,
      );
      if (command.kind === 'archive') checkedGroup(answer, false);
    } catch (error) {
      const code = (error as { code?: string }).code;
      if (code !== 'invalid' && code !== 'limit') this.reset();
      throw error;
    }
    if (command.kind === 'append') this.#told = host;
    if (command.kind === 'archive') this.#archive = host;
    if (answer.index) this.#offered = host;
    return answer;
  }

  /** Tells the session the store holds the index it last answered. A session opened since then
   * took the index as it opened, and one lost now takes it when it opens again. */
  async adopt() {
    const host = this.#offered;
    this.#offered = undefined;
    if (!host || host !== this.#endpoint || host.lost) return;
    try {
      await host.run({ kind: 'adopt' });
    } catch (error) {
      this.reset();
      const code = (error as { code?: string }).code;
      if (code !== 'io' && code !== 'timeout') throw error;
    }
  }

  /** The name of the recording's dataset. */
  async describe() {
    await this.#owner();
    return this.#name!;
  }

  async capture(): Promise<Anchor> {
    const answer = await this.run({ kind: 'capture' });
    return { base: answer.bytes!, at: answer.reply.at };
  }
  #clearLog() {
    journalBytes -= this.#size;
    journals.delete(this);
    this.#size = 0;
    this.#log = [];
  }
  anchor(anchor: Anchor) {
    this.#anchor = anchor;
    this.#clearLog();
  }
  /** Decide immediately before committing an accepted append. If idle writers occupy the
   * whole window, compact one independently so an active writer can use a journal again. */
  requiresCheckpoint(bytes: number) {
    const cost = bytes + 48;
    if (this.#size + cost > this.budget) return true;
    if (journalBytes + cost <= journalCapacity) return false;
    const oldest = journals.values().next().value;
    if (!this.#size && oldest && !rotating) {
      rotating = true;
      void oldest
        .serialize(async () => {
          if (!oldest.#closed && oldest.#size) oldest.anchor(await oldest.capture());
        })
        .catch(() => {
          // The original journal still recovers this writer. A later attempt can compact it.
          journals.delete(oldest);
          if (oldest.#size) journals.add(oldest);
        })
        .finally(() => {
          rotating = false;
        });
    }
    return true;
  }
  accepted(seq: string, bytes: Uint8Array) {
    const cost = bytes.byteLength + 48;
    this.#log.push({ seq, bytes });
    this.#size += cost;
    journalBytes += cost;
    journals.add(this);
  }
  reset() {
    this.#endpoint?.close();
    this.#endpoint = undefined;
  }
  close() {
    this.#closed = true;
    this.spare?.close();
    this.spare = undefined;
    this.reset();
    this.#clearLog();
    this.#anchor = { base: new Uint8Array() };
  }
}
