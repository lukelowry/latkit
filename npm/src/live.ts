/**
 * Live recordings: a feed of numbered batches of appends, drawn as it grows and archived as time
 * tiles, in spans that never change once written.
 */
import type * as bindings from '../pkg/latkit.js';
import {
  attachLive,
  detachLive,
  bytesFrom,
  Data,
  Snapshot,
  Tiles,
  type TilesOptions,
} from './data.js';
import { bytesOf, due, emit, heard, thrown, waited, wasm, type Wait } from './internal.js';
import {
  archiveWrites,
  created,
  stagedInputs,
  Ingest,
  LostArchive,
  type Endpoint,
} from './ingest.js';
import type { LiveCheckpoint, LiveCoverage, LiveField, LiveIndex, LiveTaker } from './recording.js';
import type { Answer, FileBytes } from './recording-session.js';
import { load } from './load.js';
import { frameBytes, type Patch } from './patch.js';
import type { TileStore } from './store.js';

/** Where a reader is in a recording's feed. */
export interface LiveCursor {
  /** The recording's name. Its rows never change. */
  readonly recording: string;
  /** The last batch taken, 0 before the first. A feed resumes with the batch after it. */
  readonly seq: bigint;
}

/** One batch of a recording's feed: appends of every row of its fields. */
export interface LiveFrames extends LiveCursor {
  /** Says the update is a batch. */
  readonly kind: 'frames';
  /**
   * Prepared entries for all sampled levels in this batch, for the fields its listener takes. A
   * reader holds the fields its last batch carried.
   */
  readonly bytes: Uint8Array;
}

/** Spans of a recording that its writer archived, readable from the recording's directory. */
export interface LivePublished {
  /** Says the update is a publication. */
  readonly kind: 'published';
  /** The recording's name. */
  recording: string;
  /**
   * The last batch taken when these spans were written. They hold only its whole spans, so the
   * entries after them stay in memory: a feed keeps the batches after a checkpoint's cursor, not
   * this, for the readers that open the recording (see {@link TileWriter.checkpoint}).
   */
  readonly seq: bigint;
  /**
   * Per field, in the order the fields joined the recording ({@link TileWriter.fields}), the end
   * of the entries archived at each level from 0. Level 0 counts frames, and level `k` buckets of
   * `8^k` frames.
   */
  archived: readonly (readonly bigint[])[];
  /** Set once the recording ended, and the archive holds all of it. */
  final?: true;
}

/** What a recording's feed delivers. */
export type LiveUpdate = LiveFrames | LivePublished;

/**
 * Options for {@link Tiles.live}. Above `maxPendingBytes`, readers evict the oldest archived
 * entries that no view uses. Visible entries stay in memory even above the limit.
 */
export type LiveTilesOptions = TilesOptions & Wait;

/** The recorded fields an update listener takes (see {@link TileWriter.on}). */
export interface LiveSelection {
  /**
   * The fields, as table and field pairs. Omit for every field. A field may be named before it
   * joins the recording.
   */
  fields?: readonly (readonly [string, string])[];
}

/** Options for {@link TileWriter.create}. */
export interface TileWriterOptions {
  /** The recording's directory. */
  store: TileStore;
  /**
   * The recording's name, which its files sit under: 1 to 128 ASCII letters, digits, underscores,
   * or hyphens. Defaults to a random one.
   */
  recording?: string;
  /**
   * Entries per span of every field, a multiple of 8 up to 2^20. Defaults, for each field, to the
   * most from 8 to 256 that keep one span of its frames under 1 MiB.
   */
  chunk?: number;
  /**
   * Budget for unarchived entries, in bytes. Defaults to 256 MiB and persists across restarts.
   * Appends wait for archiving when needed. A new field reserves one span per level and fails
   * with `limit` if it cannot fit. Readers also cache archived entries within this budget and
   * keep visible entries even above it.
   */
  maxPendingBytes?: number;
}

const invalid = (reason: string) => thrown({ code: 'invalid', steps: ['recording'], reason });

type Listener = (update: LiveUpdate) => void;
const incomplete = () =>
  thrown({ code: 'io', message: 'recording worker returned an incomplete batch' });
const limit = (message: string) => thrown({ code: 'limit', message });
const maxCounter = (1n << 64n) - 1n;
const count = (n: unknown): bigint => {
  if (typeof n !== 'bigint' || n < 0n || n > maxCounter)
    throw invalid('expected an unsigned 64-bit counter');
  return n;
};
const coded = (cause: unknown, code: string) =>
  typeof cause === 'object' && cause !== null && (cause as { code?: unknown }).code === code;
/** A random recording name. */
function random() {
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(12));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}
function decimal(value: string): bigint {
  if (typeof value !== 'string' || !/^(0|[1-9][0-9]*)$/.test(value))
    throw invalid('expected an unsigned decimal counter');
  return count(BigInt(value));
}
function event(recording: string, c: LiveCoverage): LivePublished {
  if (typeof c.final !== 'boolean') throw invalid('expected a boolean publication flag');
  return Object.freeze({
    kind: 'published' as const,
    recording,
    seq: decimal(c.seq),
    archived: Object.freeze(c.archived.map((r) => Object.freeze(r.map(decimal)))),
    ...(c.final ? { final: true as const } : {}),
  });
}
/** A publication's archived entry ends as JSON, counts written in decimal. */
const ends = (p: LivePublished) => JSON.stringify(p.archived.map((row) => row.map(String)));

/** A retry may start only after every put in this bounded group has settled. */
async function putAll(store: TileStore, files: readonly FileBytes[]) {
  const results = await Promise.allSettled(
    files.map(async ([path, bytes]) => store.put(path, bytes)),
  );
  const failure = results.find((r) => r.status === 'rejected');
  if (failure) throw failure.reason;
}

/** Reads `live.json` as far as this module does. The recording checks the rest as it opens. */
function readIndex(bytes: Uint8Array): LiveIndex {
  try {
    const index = JSON.parse(new TextDecoder().decode(bytes)) as LiveIndex;
    if (
      typeof index.recording !== 'string' ||
      typeof index.maxPendingBytes !== 'number' ||
      typeof index.checkpoint?.data !== 'string' ||
      !Array.isArray(index.checkpoint.fields) ||
      !Array.isArray(index.checkpoint.archived) ||
      !Array.isArray(index.published?.archived)
    )
      throw invalid('expected a recording, its checkpoint and its publication');
    decimal(index.checkpoint.seq);
    event(index.recording, index.published);
    if (index.ending !== null) decimal(index.ending);
    return index;
  } catch (cause) {
    throw invalid('invalid live index: ' + String(cause));
  }
}

/**
 * A recording's tiles, opened with {@link Tiles.live}: its checkpoint, then the batches of its feed
 * after the checkpoint, given to {@link LiveTiles.apply} in order. Views share its newest frames,
 * and fetch the archived spans they need from the recording's directory.
 */
export class LiveTiles extends Tiles {
  readonly #source: bindings.Source;
  readonly #index: LiveIndex;
  #seq: bigint;
  #coverage: LiveCoverage;
  #pending?: LivePublished;
  #endsAt?: bigint;
  #closed = false;
  private constructor(
    name: string,
    url: string,
    index: LiveIndex,
    base: Uint8Array,
    options: LiveTilesOptions,
    at?: string,
  ) {
    super(name, url, options);
    // Opening checks the index, and the checkpoint against its dataset.
    this.#source = wasm().Source.live(
      name,
      url,
      base,
      JSON.stringify(index),
      at,
      options.fetch && bytesFrom(options.fetch),
    );
    this.#index = index;
    const start = at === undefined ? index.checkpoint : (JSON.parse(at) as LiveCheckpoint);
    if (index.ending !== null) this.#endsAt = BigInt(index.ending);
    this.#seq = BigInt(start.seq);
    this.#coverage = { seq: start.seq, archived: start.archived, final: start.final };
    attachLive(this, this.#source);
    try {
      this.#offer(event(index.recording, index.published));
      this.#drain();
    } catch (cause) {
      this.destroy();
      throw cause;
    }
  }

  /** @internal Opens the recording whose `live.json` is at `url`. */
  static async open(name: string, url: string, options: LiveTilesOptions = {}): Promise<LiveTiles> {
    const until = due(options);
    const read = async (path: string) =>
      (
        await bytesOf(
          options.fetch ? await waited(options.fetch(path), until, 'opening recording') : path,
          until,
        )
      ).bytes;
    const [, document] = await Promise.all([waited(load(), until, 'loading latkit'), read(url)]);
    const index = readIndex(document);
    return new LiveTiles(
      name,
      url,
      index,
      await read(wasm().Source.resolve(url, index.checkpoint.data)),
      options,
    );
  }

  /** The last batch taken. A feed resumes with the batch after it. */
  get cursor(): LiveCursor {
    return { recording: this.#index.recording, seq: this.#seq };
  }

  /**
   * Takes one update of the feed. Appends must come in order, each awaited before the next: one
   * already taken does nothing, and one past the next fails as `invalid`, to replay from
   * {@link LiveTiles.cursor}. A publication may come at any time, and one older than the last does
   * nothing. An update of another recording fails as `invalid`: open its checkpoint instead.
   */
  apply(update: LiveUpdate): Promise<void> {
    try {
      this.receive(update);
      return Promise.resolve();
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : invalid(String(error)));
    }
  }

  /** @internal Installs a producer's prepared frames or its durable coverage before returning. */
  receive(update: LiveUpdate) {
    if (this.#closed) throw thrown({ code: 'destroyed', message: 'recording is closed' });
    if (update.recording !== this.#index.recording)
      throw invalid('update belongs to another recording');
    if (update.kind === 'published') {
      this.#offer(update);
    } else {
      if (update.kind !== 'frames') throw invalid('unknown recording update');
      count(update.seq);
      if (update.seq <= this.#seq) return;
      const ending = this.#pending?.final ? this.#pending.seq : this.#endsAt;
      if (update.seq !== this.#seq + 1n || (ending !== undefined && update.seq > ending))
        throw invalid('expected the next batch; replay from the cursor');
      if (!(update.bytes instanceof Uint8Array)) throw invalid('expected prepared frame bytes');
      const pending = this.#pending?.seq === update.seq ? this.#pending : undefined;
      if (
        !this.#source.install(update.seq, update.bytes, pending && ends(pending), pending?.final)
      ) {
        this.#pending = undefined;
        throw invalid('publication disagrees with the batch; replay from the cursor');
      }
      this.#seq = update.seq;
    }
    this.#drain();
  }

  #offer(update: LivePublished) {
    count(update.seq);
    if (update.final !== undefined && update.final !== true)
      throw invalid('invalid final publication flag');
    if (!Array.isArray(update.archived) || update.archived.some((r) => !Array.isArray(r)))
      throw invalid('invalid publication level counts');
    for (const r of update.archived) for (const n of r) count(n);
    const prior = this.#pending ?? event(this.#index.recording, this.#coverage);
    const ending = prior.final ? prior.seq : this.#endsAt;
    if (ending !== undefined && (update.seq > ending || (update.final && update.seq !== ending)))
      throw invalid('publication disagrees with the end of the recording');
    if (update.final && (update.seq < this.#seq || update.seq < prior.seq))
      throw invalid('the recording ends before an accepted batch or publication');
    if (update.seq < prior.seq) return;
    if (prior.final && !update.final) return;
    // A field joins after the publications before it, with nothing archived.
    const fields = Math.max(update.archived.length, prior.archived.length);
    const compared = (differs: (now: bigint, before: bigint) => boolean) => {
      for (let i = 0; i < fields; i++) {
        const [now, before] = [update.archived[i] ?? [], prior.archived[i] ?? []];
        for (let l = 0; l < Math.max(now.length, before.length); l++)
          if (differs(now[l] ?? 0n, before[l] ?? 0n)) return true;
      }
      return false;
    };
    if (prior.final && update.final && compared((now, before) => now !== before))
      throw invalid('the final publication changed');
    if (compared((now, before) => now < before)) throw invalid('archived entries moved backwards');
    this.#pending = { ...update, archived: update.archived.map((r: readonly bigint[]) => [...r]) };
  }

  #drain() {
    const p = this.#pending;
    if (!p) return;
    // A publication the source refuses is dropped, so the reader goes on from its cursor.
    this.#pending = undefined;
    if (!this.#source.publish(p.seq, ends(p), !!p.final)) {
      // A reader that joined late may learn of spans archived past the batches it took. It
      // released the entries it holds of them, and is offered the publication after each batch.
      this.#pending = p;
      return;
    }
    this.#coverage = {
      seq: String(p.seq),
      archived: p.archived.map((r) => r.map(String)),
      final: !!p.final,
    };
    if (p.final) this.#endsAt = p.seq;
  }

  /** Stops accepting feed updates. Attached views keep drawing their pages. */
  destroy() {
    this.#closed = true;
    detachLive(this);
  }
  [Symbol.dispose]() {
    this.destroy();
  }

  /** @internal A recording's tiles for its writer, from the head `at` describes or its checkpoint. */
  static fromBase(
    name: string,
    index: LiveIndex,
    base: Uint8Array,
    at: string | undefined,
    options: LiveTilesOptions,
  ) {
    const reader = new LiveTiles(name, 'live.json', index, base, options, at);
    const source = new Tiles(name, reader.url);
    attachLive(source, reader.#source.copy());
    return { reader, source };
  }
}

async function readStored(store: TileStore, path: string, until = due()) {
  return (await bytesOf(await waited(store.read(path), until, 'opening recording'), until)).bytes;
}

/**
 * Records a feed of numbered batches of appends to a dataset's sampled fields. A field joins the
 * recording with its first append, or with the end of a history the store holds the rest of. Its
 * {@link TileWriter.source} draws every batch as it arrives.
 * In the background, each span of entries the batches complete is written to the store and
 * published, which frees its memory: views fetch it again when they need it. Readers elsewhere
 * follow the same feed with {@link Tiles.live}. {@link TileWriter.finish} leaves a time-tile
 * archive that {@link Tiles} read.
 *
 * ```ts
 * const writer = await TileWriter.create(grid, { store });
 * view.sources = [await writer.source()];
 * for await (const patch of results) await writer.append(patch);
 * await writer.finish();
 * await writer.destroy();
 * ```
 */
export class TileWriter {
  readonly #owner: Ingest;
  #local?: { reader: LiveTiles; source: Tiles };
  #name: string;
  #seq: bigint;
  #commands: Promise<unknown> = Promise.resolve();
  readonly #store: TileStore;
  /** `live.json` as the store holds it. */
  #index: LiveIndex;
  #last?: LivePublished;
  #appending = false;
  /** Archive work queued or under way, which runs one piece at a time in `#queue`. */
  #working = 0;
  #queue: Promise<unknown> = Promise.resolve();
  #archiving = false;
  #again = false;
  #failure?: Error;
  /** The last batch, once `finish()` began: the recording takes none after it. */
  #endsAt?: bigint;
  readonly #lifetime = new AbortController();
  #released = false;
  /** The fields that have joined, in file order. */
  #fields: readonly LiveField[];
  /** What each listener takes, and what its reader holds as the session last answered. */
  readonly #updates = new Map<Listener, LiveTaker>();
  /** Who takes the batches as the session was told, until they change: the writer's own reader,
   * which holds every field, then the listeners. */
  #taking?: { local: boolean; listeners: (readonly [Listener, LiveTaker])[] };
  readonly #errors = new Set<(error: Error) => void>();

  private constructor(
    name: string,
    store: TileStore,
    index: LiveIndex,
    base: Uint8Array,
    host?: Endpoint,
  ) {
    this.#name = name;
    this.#store = store;
    this.#index = index;
    this.#fields = index.checkpoint.fields;
    this.#seq = BigInt(index.checkpoint.seq);
    this.#owner = new Ingest(
      base,
      () => JSON.stringify(this.#index),
      Math.min(index.maxPendingBytes, 16 * 1024 * 1024),
      (work) => this.#command(work),
      host,
    );
    if (index.ending !== null) this.#endsAt = BigInt(index.ending);
  }

  /** Serializes owner commands and the accepted cursor. Storage I/O runs outside this queue. */
  #command<T>(work: () => Promise<T>): Promise<T> {
    this.#working++;
    const result = this.#commands.then(work).finally(() => {
      this.#working--;
      this.#release();
    });
    this.#commands = result.catch(() => {});
    return result;
  }

  /** Attaches one live rendering source shared by all views on this page. Destroying the writer
   * while the source is opening rejects the call with a `destroyed` error. */
  source(): Promise<Tiles> {
    const { signal } = this.#lifetime;
    const opening = this.#command(async () => {
      this.#check();
      if (this.#local) return this.#local.source;
      await load({ signal });
      const fetch = (path: string) => this.#store.read(path);
      const index = this.#index;
      let base: Uint8Array;
      let at: string | undefined;
      if (index.published.final) {
        base = await readStored(this.#store, index.checkpoint.data, {
          signal: AbortSignal.any([signal, due().signal]),
        });
      } else {
        const captured = await this.#owner.run({ kind: 'capture' });
        [base, at] = [captured.bytes!, captured.reply.at];
      }
      this.#check();
      this.#local = LiveTiles.fromBase(this.#name, index, base, at, { fetch });
      this.#taking = undefined;
      return this.#local.source;
    });
    // A queued command or active capture can outlive the caller's wait.
    return waited(opening, { signal }, 'opening recording source').finally(() => this.#check());
  }

  /**
   * Starts a recording of the tables of `base`, which holds at least the axis and the tables'
   * rows, and publishes the recording's `live.json` to the store. A sampled field joins the
   * recording with its first append.
   */
  static async create(
    base: Data | Snapshot | Uint8Array,
    options: TileWriterOptions,
  ): Promise<TileWriter> {
    const bytes = base instanceof Uint8Array ? new Uint8Array(base) : base.toBytes();
    const { index: document, host } = await created({
      kind: 'create',
      recording: options.recording ?? random(),
      chunk: options.chunk,
      maxPendingBytes: options.maxPendingBytes ?? 256 * 1024 * 1024,
    });
    let index: LiveIndex;
    let writer: TileWriter;
    try {
      index = readIndex(document);
      writer = new TileWriter('', options.store, index, bytes, host);
    } catch (cause) {
      host.close();
      throw cause;
    }
    try {
      writer.#name = await writer.#owner.describe();
      await options.store.put(index.checkpoint.data, bytes);
      await options.store.publish('live.json', document);
    } catch (cause) {
      await writer.destroy();
      throw cause;
    }
    return writer;
  }

  /**
   * Opens the recording in `store` again, as dataset `name`, from its last checkpoint, with the
   * options it was created with. Append the batches after {@link TileWriter.cursor} again, in
   * order, before anything else. A recording whose finish began takes the batches up to where it
   * ended, then only {@link TileWriter.finish}.
   */
  static async resume(name: string, store: TileStore, wait: Wait = {}): Promise<TileWriter> {
    const until = due(wait);
    const index = readIndex(await readStored(store, 'live.json', until));
    const base = await readStored(store, index.checkpoint.data, until);
    const writer = new TileWriter(name, store, index, base);
    try {
      // The session takes what the recording published as it opens, and with each batch after.
      await waited(writer.#owner.describe(), until, 'opening recording');
      if (index.published.final) writer.#owner.close();
      writer.#last = event(index.recording, index.published);
    } catch (error) {
      await writer.destroy();
      throw error;
    }
    return writer;
  }

  /** The last batch appended. */
  get cursor(): LiveCursor {
    return { recording: this.#index.recording, seq: this.#seq };
  }

  /**
   * The fields recorded so far, as table and field pairs in the order they joined. A publication
   * lists its archived entries in this order.
   */
  get fields(): readonly (readonly [string, string])[] {
    return this.#fields.map(({ table, field }) => [table, field] as const);
  }

  /**
   * Appends the next batch: appends of every row of sampled fields, at coordinates that do not
   * decrease. A field joins the recording with its first append. A batch may instead give a
   * field {@link Patch.frames}, recorded or not: the end of its history, as each level's entries
   * from a span boundary to its last. The store must hold the spans before them. Await each
   * batch before the next.
   * Resolves once the writer's views can draw it, with the accepted cursor. Keep the input
   * unchanged until this call settles: writers share an allowance for copying batches into
   * workers. Waits for the archive when the entries not yet archived would pass
   * `maxPendingBytes`, and then fails as the archive failed.
   */
  async append(patch: Patch | Uint8Array): Promise<LiveCursor> {
    this.#check();
    if (this.#appending) throw limit('await the pending append');
    const seq = this.#seq + 1n;
    if (this.#endsAt !== undefined && seq > this.#endsAt)
      throw invalid('the recording was finished');
    const input = frameBytes(patch);
    const recording = this.#index.recording;
    const take = () =>
      stagedInputs.run(input.byteLength, this.#lifetime.signal, () => {
        const bytes = new Uint8Array(input);
        return this.#command(async () => {
          const taking = (this.#taking ??= this.#takers());
          const first = Number(taking.local);
          const answer = await this.#owner.run({ kind: 'append', seq: String(seq) }, bytes);
          const { reply, packets } = answer;
          // A worker took the batch and gave it back.
          const kept = answer.input ?? bytes;
          let anchor;
          try {
            if (
              typeof reply.ready !== 'boolean' ||
              packets.length !== first + taking.listeners.length ||
              !packets.every((packet) => packet instanceof Uint8Array) ||
              // Fields joined with this batch, which carries the head of each.
              (reply.fields !== undefined && reply.fields.length <= this.#fields.length)
            )
              throw incomplete();
            this.#check();
            if (this.#owner.requiresCheckpoint(kept.byteLength))
              anchor = await this.#owner.capture();
            if (taking.local)
              this.#local?.reader.receive({ recording, seq, kind: 'frames', bytes: packets[0]! });
          } catch (error) {
            this.#owner.reset();
            throw error;
          }
          if (anchor) this.#owner.anchor(anchor);
          else this.#owner.accepted(String(seq), kept);
          this.#seq = seq;
          if (reply.fields) this.#fields = reply.fields;
          // Each listener may transfer its buffer.
          for (const [i, [listener, taker]] of taking.listeners.entries()) {
            // Its readers now hold the fields its packet carried.
            const told = reply.takers?.[first + i];
            if (told) taker.held = told.held ?? undefined;
            if (this.#updates.get(listener) !== taker) continue;
            heard(listener, { recording, seq, kind: 'frames', bytes: packets[first + i]! });
          }
          return reply;
        });
      });
    this.#appending = true;
    try {
      let result;
      try {
        result = await take();
      } catch (error) {
        if (!coded(error, 'limit') || seq <= BigInt(this.#index.published.seq)) throw error;
        await this.#archived();
        result = await take();
      }
      if (seq > BigInt(this.#index.published.seq) && (result.ready || this.#failure))
        this.#archive();
      else if (seq === BigInt(this.#index.published.seq) && this.#last)
        emit(this.#updates, this.#last);
      return this.cursor;
    } finally {
      this.#appending = false;
      this.#release();
    }
  }

  /**
   * Reports each batch as readers take it, and each publication. Each listener owns its frame
   * buffer. With `fields`, a listener's batches carry only those fields, from the next append: a
   * reader follows them from a checkpoint of the batches before. Call it again with the same
   * listener to change its fields. The next batch then carries all that is not yet archived of each
   * field added, so its readers go on without opening the recording again.
   */
  on(type: 'update', listener: (update: LiveUpdate) => void, options?: LiveSelection): () => void;
  /** Reports a storage failure. Later appends, checkpoints and finish retry it. */
  on(type: 'error', listener: (error: Error) => void): () => void;
  on(
    type: 'update' | 'error',
    listener: ((update: LiveUpdate) => void) & ((error: Error) => void),
    options: LiveSelection = {},
  ): () => void {
    if (type === 'update') {
      const names = options.fields?.map(([table, field]): [string, string] => [table, field]);
      const taker = this.#updates.get(listener);
      if (taker) taker.names = names;
      else this.#updates.set(listener, { names });
      this.#taking = undefined;
      return () => {
        this.#updates.delete(listener);
        this.#taking = undefined;
      };
    }
    this.#errors.add(listener);
    return () => this.#errors.delete(listener);
  }

  /** Tells the session who takes the batches from the next one on. */
  #takers() {
    const listeners = [...this.#updates];
    this.#owner.takers = [...(this.#local ? [{}] : []), ...listeners.map(([, taker]) => taker)];
    return { local: !!this.#local, listeners };
  }

  /**
   * Archives what is complete, then writes a checkpoint and points `live.json` to it. Readers that
   * open the recording start there, and so does {@link TileWriter.resume}, so a feed may forget
   * the batches before the cursor it resolves with. A checkpoint of the batches and archive of the
   * last one writes nothing.
   */
  async checkpoint(): Promise<LiveCursor> {
    this.#ready();
    if (this.#index.published.final) return this.cursor;
    await this.#archived();
    return this.#serial(async () => {
      // Destroyed while the archive ran, the sources may be released.
      this.#check();
      const { checkpoint, published } = this.#index;
      if (published.final) return this.cursor;
      // The usual checkpoint of nothing new, which need not wait for the archive's writes.
      if (
        checkpoint.seq === String(this.#seq) &&
        JSON.stringify(checkpoint.archived) === JSON.stringify(published.archived)
      )
        return this.cursor;
      return archiveWrites.run(Infinity, this.#lifetime.signal, async () => {
        const answer = await this.#command(() => this.#owner.run({ kind: 'checkpoint' }));
        await this.#stored(answer);
        return { recording: this.#index.recording, seq: BigInt(this.#index.checkpoint.seq) };
      });
    });
  }

  /**
   * Ends the recording at the last batch appended: archives every entry, the last spans partly
   * full, and writes the archive's `frames.json`. Resolves with the final publication. Calling it
   * again resolves with it again. `live.json` says where the recording ends before the partial
   * spans are written, so a writer that resumes after a finish that failed ends there too.
   */
  async finish(): Promise<LivePublished> {
    this.#ready();
    this.#endsAt ??= this.cursor.seq;
    if (this.cursor.seq !== this.#endsAt)
      throw invalid('append the batches through the end of the recording again first');
    return this.#serial(async () => {
      this.#check();
      if (this.#last?.final) return this.#last;
      await this.#stored(await this.#command(() => this.#owner.run({ kind: 'end' })));
      const published = (await this.#publish(true))!;
      emit(this.#updates, published);
      return published;
    });
  }

  /** Stops recording and cancels queued work. Await it before removing the recording's files so
   * active archive writes have settled.
   * Await {@link TileWriter.finish} first to leave a finalized archive. */
  async destroy(): Promise<void> {
    this.#lifetime.abort(
      thrown({ code: 'destroyed', message: 'this recording has been destroyed' }),
    );
    this.#release();
    await this.#queue;
  }
  [Symbol.dispose]() {
    void this.destroy();
  }

  #check() {
    this.#lifetime.signal.throwIfAborted();
  }

  /** Checks that the writer may change its archive: no append under way, every batch replayed. */
  #ready() {
    this.#check();
    if (this.#appending) throw limit('await the pending append');
    if (this.cursor.seq < BigInt(this.#index.published.seq))
      throw invalid('append the batches through the last publication again first');
  }

  /** Runs `work` after the archive work before it. */
  #serial<T>(work: () => Promise<T>): Promise<T> {
    this.#working++;
    const run = this.#queue.then(work, work).finally(() => {
      this.#working--;
      this.#release();
    });
    this.#queue = run.catch(() => undefined);
    return run;
  }

  /** Archives what the batches completed, in the background, and again while batches complete more. */
  #archive() {
    if (this.#lifetime.signal.aborted || this.#index.published.final) return;
    if (this.#archiving) {
      this.#again = true;
      return;
    }
    this.#archiving = true;
    void this.#serial(async () => {
      try {
        if (this.#index.published.final) return;
        do {
          this.#again = false;
          const published = await this.#publish(false);
          if (published) emit(this.#updates, published);
        } while (this.#again && !this.#lifetime.signal.aborted);
        this.#failure = undefined;
      } catch (cause) {
        this.#failure = cause instanceof Error ? cause : new Error(String(cause));
        emit(this.#errors, this.#failure);
      } finally {
        this.#archiving = false;
      }
    });
  }

  /** Archives what is complete, and fails as that fails. */
  async #archived() {
    this.#archive();
    await this.#queue;
    if (this.#failure) throw this.#failure;
  }

  /** Writes the spans complete since the last publication, or with `final` every span, and publishes them. */
  async #publish(final: boolean): Promise<LivePublished | undefined> {
    try {
      return await this.#writeArchive(final);
    } catch (error) {
      if (!(error instanceof LostArchive)) throw error;
      return this.#writeArchive(final);
    }
  }

  async #writeArchive(final: boolean): Promise<LivePublished | undefined> {
    const first = await this.#command(() => this.#owner.run({ kind: 'archive', final }));
    let nextBytes = first.reply.nextBytes;
    // Nothing is complete since the last publication.
    if (nextBytes === undefined) return undefined;
    try {
      // `live.json` lists a field before its first span is written.
      await this.#stored(first);
      while (nextBytes > 0) {
        const bytes = Math.max(1024 * 1024, nextBytes);
        nextBytes = await archiveWrites.run(bytes, this.#lifetime.signal, async () => {
          const group = await this.#command(() => this.#owner.run({ kind: 'next', bytes }));
          await putAll(this.#store, group.files);
          return group.reply.nextBytes!;
        });
      }
      let publication: LivePublished | undefined;
      const publish = async () => {
        const answer = await this.#command(() => this.#owner.run({ kind: 'publish' }));
        if (!answer.index) throw incomplete();
        await this.#stored(answer, (index) => {
          publication = event(index.recording, index.published);
          this.#local?.reader.receive(publication);
        });
      };
      // A final archive holds the recording's last checkpoint whole while it is stored.
      if (final) await archiveWrites.run(Infinity, this.#lifetime.signal, publish);
      else await publish();
      this.#last = publication;
      return publication;
    } finally {
      if (final && this.#last?.final) this.#owner.close();
      else await this.#command(() => this.#owner.run({ kind: 'unpin' }));
    }
  }

  /**
   * Does what an answer asks of the store, in its order: puts its files, publishes its documents,
   * then publishes `live.json` and tells the session the store holds it. `adopted` runs with the
   * new index between the batches before and after.
   */
  async #stored(answer: Answer, adopted?: (index: LiveIndex) => void) {
    await putAll(this.#store, answer.files);
    for (const [path, bytes] of answer.publish) await this.#store.publish(path, bytes);
    if (!answer.index) return;
    const index = readIndex(answer.index);
    await this.#store.publish('live.json', answer.index);
    // The store committed it: a session opened from here on takes it whole.
    this.#index = index;
    await this.#command(async () => {
      await this.#owner.adopt();
      adopted?.(index);
    });
  }

  /** Releases both sources once destroyed and idle. */
  #release() {
    if (!this.#lifetime.signal.aborted || this.#released || this.#appending || this.#working > 0)
      return;
    this.#released = true;
    if (this.#local) {
      this.#local.reader.destroy();
      detachLive(this.#local.source);
    }
    this.#owner.close();
  }
}
