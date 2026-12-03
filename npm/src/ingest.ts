/** Messages for a recording on a dedicated jobs worker. */
import { thrown } from './internal.js';
import { recordingWorker } from './load.js';

export type FileBytes = [path: string, bytes: Uint8Array];
type Publication = { seq: bigint; ends: string; final: boolean };
export type Command =
  | { kind: 'open'; base: Uint8Array; metadata: string }
  | { kind: 'append'; seq: bigint; patch: Uint8Array; published?: Publication }
  | { kind: 'spans'; final: boolean; published?: Publication };

type Answer = { ready?: boolean; bytes?: Uint8Array; files?: FileBytes[]; error?: string };

/**
 * A recording's worker. Requests run one at a time, in the order made. A worker that fails, times
 * out, or answers with an error other than `invalid` or `limit` is closed, and the next request
 * opens another from the recording's checkpoint. An idle worker closes after 30 seconds, releasing
 * its memory.
 */
export class Ingest {
  #worker?: Worker;
  #generation = 0;
  #idle?: ReturnType<typeof setTimeout>;
  #cancel?: () => void;
  #queue: Promise<unknown> = Promise.resolve();
  #disposed = false;

  /** Closes the worker. The next request opens another. */
  close() {
    this.#generation++;
    clearTimeout(this.#idle);
    this.#worker?.terminate();
    this.#worker = undefined;
    this.#cancel?.();
  }

  /** Closes the worker for good: requests made later fail as `destroyed`. */
  dispose() {
    this.#disposed = true;
    this.close();
  }

  /**
   * Sends the command `command` returns once the requests before it are answered. Opens the
   * worker first if needed, from the command `checkpoint` returns. A command the worker refuses
   * rejects as it said, and leaves the worker open when refused as `invalid` or `limit`.
   */
  request(
    command: () => Exclude<Command, { kind: 'open' }>,
    checkpoint: () => Extract<Command, { kind: 'open' }>,
  ): Promise<Answer> {
    const run = this.#queue.then(() => this.#run(command, checkpoint));
    this.#queue = run.catch(() => undefined);
    return run;
  }

  async #run(
    command: () => Exclude<Command, { kind: 'open' }>,
    checkpoint: () => Extract<Command, { kind: 'open' }>,
  ): Promise<Answer> {
    if (this.#disposed) throw thrown({ code: 'destroyed', message: 'recording worker closed' });
    clearTimeout(this.#idle);
    let answer: Answer;
    try {
      if (!this.#worker) {
        const generation = this.#generation;
        const { worker, module } = await recordingWorker!();
        if (generation !== this.#generation) {
          worker.terminate();
          throw thrown({ code: 'cancelled', message: 'recording worker closed' });
        }
        this.#worker = worker;
        refused(await this.#send(worker, module));
        const open = checkpoint();
        refused(await this.#send(worker, open, [open.base.buffer as ArrayBuffer]));
      }
      const sent = command();
      const transfer = sent.kind === 'append' ? [sent.patch.buffer as ArrayBuffer] : [];
      answer = await this.#send(this.#worker, sent, transfer);
    } catch (cause) {
      this.close();
      throw cause;
    }
    try {
      refused(answer);
    } catch (cause) {
      // A command it couldn't take leaves it as it was. Any other failure may have broken it.
      const code = (cause as { code?: unknown }).code;
      if (code !== 'invalid' && code !== 'limit') this.close();
      else this.#idle = setTimeout(() => this.close(), 30_000);
      throw cause;
    }
    this.#idle = setTimeout(() => this.close(), 30_000);
    return answer;
  }

  /** Posts `message`, and resolves with the worker's answer, or rejects when the worker fails. */
  #send(
    worker: Worker,
    message: Command | WebAssembly.Module,
    transfer: Transferable[] = [],
  ): Promise<Answer> {
    return new Promise((resolve, reject) => {
      const done = () => {
        clearTimeout(timer);
        this.#cancel = undefined;
        worker.onmessage = null;
        worker.onerror = null;
        worker.onmessageerror = null;
      };
      const fail = (cause: unknown) => {
        done();
        reject(cause instanceof Error ? cause : new Error(String(cause)));
      };
      const timer = setTimeout(
        () => fail(thrown({ code: 'timeout', message: 'recording worker timed out' })),
        60_000,
      );
      this.#cancel = () => fail(thrown({ code: 'cancelled', message: 'recording worker closed' }));
      worker.onerror = (e) => fail(thrown({ code: 'io', message: e.message }));
      worker.onmessageerror = () =>
        fail(thrown({ code: 'io', message: 'invalid recording worker response' }));
      worker.onmessage = ({ data }: MessageEvent<Answer>) => {
        done();
        resolve(data);
      };
      try {
        worker.postMessage(message, transfer);
      } catch (cause) {
        fail(cause);
      }
    });
  }
}

/** `answer`, or the error the worker answered with: `code|reason`. */
function refused(answer: Answer): Answer {
  if (answer.error === undefined) return answer;
  const at = answer.error.indexOf('|');
  const code = answer.error.slice(0, at);
  const reason = at < 0 ? answer.error : answer.error.slice(at + 1);
  throw code === 'invalid'
    ? thrown({ code, steps: ['patch'], reason })
    : thrown({ code: code === 'limit' ? 'limit' : 'io', message: reason });
}
