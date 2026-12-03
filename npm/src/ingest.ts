/** Stateful recording sessions share a bounded set of jobs workers. Each worker executes one
 * command at a time; separate sessions keep independent heads and recovery checkpoints. */
import { thrown } from './internal.js';
import { JobWorker, localJobs } from './jobs.js';
import { recordingRuntime } from './load.js';
import type { Answer, Batch, Command, Open, Release } from './recording-session.js';

/** A pinned archive disappeared with its worker; any immutable files already written can be reused. */
export class LostArchive extends Error {}

interface Endpoint {
  readonly lost: boolean;
  run(command: Command): Promise<Answer>;
  close(): void;
}

function refused(answer: Answer): Answer {
  if (
    !answer ||
    typeof answer !== 'object' ||
    (answer.error !== undefined && typeof answer.error !== 'string')
  )
    throw thrown({ code: 'io', message: 'invalid recording worker answer' });
  if (answer.error === undefined) return answer;
  const at = answer.error.indexOf('|');
  const reason = at < 0 ? answer.error : answer.error.slice(at + 1);
  const code = answer.error.slice(0, at);
  throw code === 'invalid'
    ? thrown({ code, steps: ['recording'], reason })
    : thrown({ code: code === 'limit' ? code : 'io', message: reason });
}

/** An older or broken worker must never acknowledge coverage for files it didn't supply. */
function checkedGroup(answer: Answer, needsFiles: boolean) {
  if (
    !Number.isSafeInteger(answer.nextBytes) ||
    answer.nextBytes! < 0 ||
    (needsFiles && !answer.files?.length)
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
  command(session: number, command: Command) {
    const run = this.#queue.then(async () => {
      const transfer = command.kind === 'append' ? [command.bytes.buffer as ArrayBuffer] : [];
      const answer = await this.request({ session, command }, transfer);
      if (command.kind === 'append') {
        if (!(answer?.input instanceof Uint8Array))
          throw thrown({ code: 'io', message: 'recording worker did not return the input' });
        command.bytes = answer.input;
      }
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
      run: (command) =>
        Promise.resolve().then(() => {
          try {
            return session.run(command);
          } catch (error) {
            return refused({ error: String(error) });
          }
        }),
      close: () => session.close(),
    };
  }
  const cap = Math.max(1, Math.min(4, globalThis.navigator?.hardwareConcurrency ?? 2));
  let slot = Array.from(pool).sort((a, b) => a.users - b.users)[0];
  if (!slot || (slot.users > 0 && pool.size < cap)) {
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
    run: (command) => owner.command(session, command),
    close() {
      if (--owner.users === 0) owner.close();
      else if (!owner.lost) void owner.command(session, { kind: 'close' }).catch(() => {});
    },
  };
}

/** Commands are serialized by the writer. The journal holds only accepted input and durable
 * releases. Rotating it captures the accepted head before a later command can mutate it. */
export class Ingest {
  #closed = false;
  #endpoint?: Endpoint;
  #archive?: Endpoint;
  #description?: Answer;
  #log: (Batch | Release)[] = [];
  // A release already committed in the store must survive loss of the worker. Between
  // appends only the latest is needed. It joins the journal if another raw batch follows.
  #release?: Release;
  #size = 0;
  #open: Open;
  constructor(
    base: Uint8Array,
    metadata: string,
    readonly budget: number,
    private readonly serialize: (work: () => Promise<void>) => Promise<void>,
  ) {
    this.#open = { kind: 'open', base, metadata };
  }

  async #owner() {
    if (this.#closed)
      throw thrown({ code: 'destroyed', message: 'the recording session was closed' });
    if (!this.#endpoint || this.#endpoint.lost) {
      this.reset();
      const host = await endpoint();
      try {
        this.#description = await host.run(this.#open);
        const metadata = JSON.parse(this.#open.metadata) as { chunk: number };
        if (metadata.chunk === 0)
          this.#open.metadata = JSON.stringify({ ...metadata, chunk: this.#description.chunk });
        // Recovery keeps its journal intact if this replacement worker also fails during replay.
        for (const command of this.#log)
          await host.run(
            command.kind === 'append' ? { ...command, bytes: command.bytes.slice() } : command,
          );
        if (this.#release) await host.run(this.#release);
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

  async run(command: Exclude<Command, Open>): Promise<Answer> {
    if (command.kind === 'next' || command.kind === 'finalIndex' || command.kind === 'endArchive') {
      const pinned = this.#archive;
      if (command.kind === 'endArchive') this.#archive = undefined;
      if (!pinned || pinned !== this.#endpoint || pinned.lost) {
        if (command.kind === 'endArchive') return {};
        throw new LostArchive('recording worker lost its archive cursor');
      }
      try {
        const answer = await pinned.run(command);
        if (command.kind === 'next') checkedGroup(answer, true);
        return answer;
      } catch (error) {
        if (!pinned.lost) throw error;
        if (command.kind === 'endArchive') return {};
        throw new LostArchive('recording worker lost its archive cursor', { cause: error });
      }
    }
    const host = await this.#owner();
    let answer: Answer;
    try {
      answer = await host.run(command);
      if (command.kind === 'archive') checkedGroup(answer, false);
    } catch (error) {
      const code = (error as { code?: string }).code;
      if (code !== 'invalid' && code !== 'limit') this.reset();
      throw error;
    }
    if (command.kind === 'archive') this.#archive = host;
    return answer;
  }

  async describe() {
    await this.#owner();
    return this.#description!;
  }

  async capture(): Promise<Open> {
    const answer = await this.run({ kind: 'capture' });
    return {
      kind: 'open',
      base: answer.bytes!,
      metadata: JSON.stringify({
        ...JSON.parse(this.#open.metadata),
        ...JSON.parse(answer.metadata!),
      }),
    };
  }
  #clearLog() {
    journalBytes -= this.#size;
    journals.delete(this);
    this.#size = 0;
    this.#log = [];
    this.#release = undefined;
  }
  anchor(open: Open) {
    this.#open = open;
    this.#clearLog();
  }
  #cost(bytes: number) {
    return bytes + 48 + (this.#release ? this.#release.ends.length * 2 + 48 : 0);
  }
  /** Decide immediately before committing an accepted append. If idle writers occupy the
   * whole window, compact one independently so an active writer can use a journal again. */
  requiresCheckpoint(bytes: number) {
    const cost = this.#cost(bytes);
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
  accepted(command: Batch | Release) {
    if (command.kind === 'release') {
      this.#release = command;
      return;
    }
    const cost = this.#cost(command.bytes.byteLength);
    if (this.#release) this.#log.push(this.#release);
    this.#release = undefined;
    this.#log.push({ kind: 'append', seq: command.seq, bytes: command.bytes, frames: false });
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
    this.reset();
    this.#clearLog();
    this.#open.base = new Uint8Array();
  }
}
