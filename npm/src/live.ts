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
import {
  bytesOf,
  due,
  emit,
  thrown,
  waited,
  wasm,
  type ByteSource,
  type Wait,
} from './internal.js';
import { Ingest, type Command, type FileBytes } from './ingest.js';
import { load, recordingWorker } from './load.js';
import { frameBytes, type Patch } from './patch.js';

/** Where a reader is in a recording's feed. */
export interface LiveCursor {
  /** The recording's name. Its rows and fields never change. */
  recording: string;
  /** The last batch taken, 0 before the first. A feed resumes with the batch after it. */
  seq: bigint;
}

/** One batch of a recording's feed: appends of every row of its fields. */
export interface LiveAppend extends LiveCursor {
  /** Says the update is a batch. */
  kind: 'append';
  /** The appends, as a patch or its bytes. */
  patch: Patch | Uint8Array;
}

/** Spans of a recording that its writer archived, readable from the recording's directory. */
export interface LivePublished {
  /** Says the update is a publication. */
  kind: 'published';
  /** The recording's name. */
  recording: string;
  /**
   * The last batch taken when these spans were written. They hold only its whole spans, so the
   * entries after them stay in memory: a feed keeps the batches after a checkpoint's cursor, not
   * this, for the readers that open the recording (see {@link TileWriter.checkpoint}).
   */
  seq: bigint;
  /**
   * Per field, in the writer's order, the end of the entries archived at each level from 0. Level
   * 0 counts frames, and level `k` buckets of `8^k` frames.
   */
  archived: readonly (readonly bigint[])[];
  /** Set once the recording ended, and the archive holds all of it. */
  final?: true;
}

/** What a recording's feed delivers. */
export type LiveUpdate = LiveAppend | LivePublished;

/** A recording's directory, which one writer owns. Paths are relative to it. */
export interface TileStore {
  /** Reads a file. */
  read(path: string): Promise<ByteSource>;
  /** Writes a file that never changes. Writing the same bytes again must succeed. */
  put(path: string, bytes: Uint8Array): Promise<void>;
  /** Replaces an index at once, after every file it names is readable. */
  publish(path: string, bytes: Uint8Array): Promise<void>;
}

/**
 * Options for opening a recording with {@link Tiles.live}. A reader holds the entries not yet
 * archived as its writer does, within the recording's `maxPendingBytes`.
 */
export type LiveTilesOptions = TilesOptions & Wait;

/** Options for {@link TileWriter.create}. */
export interface TileWriterOptions {
  /** The sampled fields recorded, as table and field pairs. A field's place names its files. */
  fields: readonly (readonly [string, string])[];
  /** The recording's directory. */
  store: TileStore;
  /**
   * The recording's name, which its files sit under: 1 to 128 ASCII letters, digits, underscores,
   * or hyphens. Defaults to a random one.
   */
  recording?: string;
  /**
   * Entries per span, a multiple of 8 up to 2^20. Defaults to the most, up to 256, that a span of
   * every level fits `maxPendingBytes`.
   */
  chunk?: number;
  /**
   * The most bytes of entries not yet archived, for the writer and every reader. An append past it
   * waits for the archive. Encoded batches use the LATK frame limit of 256 MiB. The entry budget
   * stays the recording's, resumed or not. Defaults to 256 MiB.
   */
  maxPendingBytes?: number;
}

type Ends = string[][];
interface Frontier {
  seq: string;
  archived: Ends;
  last: (number | null)[];
  final: boolean;
}
interface Checkpoint extends Frontier {
  data: string;
}
interface Coverage {
  seq: string;
  archived: Ends;
  final: boolean;
}
/** `live.json`: see `docs/formats.md`. */
interface Index {
  version: 1;
  recording: string;
  fields: readonly (readonly [string, string])[];
  chunk: number;
  maxPendingBytes: number;
  url: string;
  checkpoint: Checkpoint;
  published: Coverage;
  /** The last batch of a recording whose finish began, which takes none after it. */
  ending: string | null;
}
const encoder = new TextEncoder();
const invalid = (reason: string) => thrown({ code: 'invalid', steps: ['recording'], reason });
const limit = (message: string) => thrown({ code: 'limit', message });
const format = (value: unknown) => encoder.encode(JSON.stringify(value));
const maxCounter = (1n << 64n) - 1n;
const summaryLevels = 6;
const count = (n: unknown): bigint => {
  if (typeof n !== 'bigint' || n < 0n || n > maxCounter)
    throw invalid('expected an unsigned 64-bit counter');
  return n;
};
const coded = (cause: unknown, code: string) =>
  typeof cause === 'object' && cause !== null && (cause as { code?: unknown }).code === code;
function named(recording: string) {
  if (typeof recording !== 'string' || !/^[a-zA-Z0-9_-]{1,128}$/.test(recording))
    throw invalid('a recording name is 1 to 128 ASCII letters, digits, underscores, or hyphens');
  return recording;
}
/** A random recording name. */
function random() {
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(12));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}
function budget(n = 256 * 1024 * 1024) {
  if (!Number.isSafeInteger(n) || n <= 0)
    throw invalid('maxPendingBytes must be a positive safe integer');
  return n;
}
function decimal(value: string): bigint {
  if (typeof value !== 'string' || !/^(0|[1-9][0-9]*)$/.test(value))
    throw invalid('expected an unsigned decimal counter');
  return count(BigInt(value));
}
function event(recording: string, c: Coverage): LivePublished {
  if (typeof c.final !== 'boolean') throw invalid('expected a boolean publication flag');
  return {
    kind: 'published',
    recording,
    seq: decimal(c.seq),
    archived: c.archived.map((r) => r.map(decimal)),
    ...(c.final ? { final: true as const } : {}),
  };
}
/** Whether two lists of archived entry ends are equal. */
const same = (a: Ends, b: Ends) => JSON.stringify(a) === JSON.stringify(b);

/** Files a writer puts at once. More only queue in the store, behind a slow one. */
const PUTS = 8;

/**
 * Puts each of `files` under `prefix`, {@link PUTS} at a time. After a put fails, it starts no more,
 * and fails as that put did once every put under way settled, so an archive that tries again never
 * writes a file while it is still being written.
 */
async function putAll(store: TileStore, prefix: string, files: readonly FileBytes[]) {
  let next = 0;
  let failure: { cause: unknown } | undefined;
  const put = async () => {
    while (!failure && next < files.length) {
      const [path, bytes] = files[next++]!;
      try {
        await store.put(prefix + path, bytes);
      } catch (cause) {
        failure ??= { cause };
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(PUTS, files.length) }, put));
  if (failure) throw failure.cause;
}

function decodeIndex(bytes: Uint8Array): Index {
  try {
    const i = JSON.parse(new TextDecoder().decode(bytes)) as Index;
    if (
      i.version !== 1 ||
      !i.checkpoint ||
      !i.published ||
      !Array.isArray(i.fields) ||
      typeof i.checkpoint.data !== 'string' ||
      typeof i.url !== 'string' ||
      !['{field}', '{level}', '{index}'].every((k) => i.url.includes(k))
    )
      throw invalid('invalid live index');
    named(i.recording);
    // Early version-1 indexes omitted the byte limit and finish intent.
    i.maxPendingBytes = budget(i.maxPendingBytes);
    const checkpoint = decimal(i.checkpoint.seq);
    const published = decimal(i.published.seq);
    if (i.ending === undefined) i.ending = i.published.final ? i.published.seq : null;
    if (i.ending !== null) {
      const ending = decimal(i.ending);
      if (ending < checkpoint || ending < published || (i.published.final && ending !== published))
        throw invalid('invalid end of recording');
    } else if (i.published.final) throw invalid('final publication has no end');
    return i;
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
  readonly #index: Index;
  readonly #ingest = new Ingest();
  #seq: bigint;
  #coverage: Coverage;
  #pending?: LivePublished;
  #endsAt?: bigint;
  #busy = false;
  #closed = false;
  /** A publication the ingest worker has not taken yet. */
  #workerPublication?: Coverage;

  private constructor(
    name: string,
    url: string,
    index: Index,
    base: Uint8Array,
    options: LiveTilesOptions,
  ) {
    super(name, url, options);
    this.#index = index;
    if (index.ending !== null) this.#endsAt = BigInt(index.ending);
    this.#seq = BigInt(index.checkpoint.seq);
    this.#coverage = {
      seq: index.checkpoint.seq,
      archived: index.checkpoint.archived,
      final: index.checkpoint.final,
    };
    this.#source = wasm().Source.live(
      name,
      url,
      index.url,
      base,
      this.#metadata(index.checkpoint),
      options.fetch && bytesFrom(options.fetch),
    );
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
    return (await LiveTiles.restore(name, url, options)).live;
  }

  /** @internal Opens the recording whose `live.json` is at `url`, and returns it with the index. */
  static async restore(name: string, url: string, options: LiveTilesOptions) {
    const until = due(options);
    const read = async (path: string) =>
      (
        await bytesOf(
          options.fetch ? await waited(options.fetch(path), until, 'opening recording') : path,
          until,
        )
      ).bytes;
    const [, document] = await Promise.all([waited(load(), until, 'loading latkit'), read(url)]);
    const index = decodeIndex(document);
    const live = new LiveTiles(
      name,
      url,
      index,
      await read(wasm().Source.resolve(url, index.checkpoint.data)),
      options,
    );
    return { live, index };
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
    return this.#apply(update);
  }

  /** @internal Transfers the writer's private batch to ingest and gets it back for its feed. */
  take(update: LiveAppend): Promise<void> {
    return this.#apply(update, (bytes) => {
      update.patch = bytes;
    });
  }

  async #apply(update: LiveUpdate, returned?: (patch: Uint8Array) => void): Promise<void> {
    if (this.#closed) throw thrown({ code: 'destroyed', message: 'recording is closed' });
    if (update.recording !== this.#index.recording)
      throw invalid('an update of another recording; open its checkpoint');
    if (update.kind === 'published') {
      this.#offer(update);
      if (!this.#busy) this.#drain();
      return;
    }
    if (update.kind !== 'append') throw invalid('unknown recording update');
    count(update.seq);
    if (update.seq <= this.#seq) return;
    if (this.#busy) throw limit('await the pending recording append');
    const ending = this.#pending?.final ? this.#pending.seq : this.#endsAt;
    if ((ending !== undefined && update.seq > ending) || update.seq !== this.#seq + 1n)
      throw invalid('expected the next batch; replay from the cursor');
    const bytes = frameBytes(update.patch);
    this.#busy = true;
    try {
      if (recordingWorker) {
        const answer = await this.#request(
          {
            kind: 'append',
            seq: update.seq,
            patch: returned ? bytes : new Uint8Array(bytes),
            returnPatch: !!returned,
          },
          returned,
        );
        if (this.#closed) throw thrown({ code: 'destroyed', message: 'recording is closed' });
        try {
          if (!answer.bytes) throw invalid('worker returned no sample pages');
          this.#takeBatch(update.seq, answer.bytes, true);
        } catch (cause) {
          // The worker advanced but the main recording did not. Recreate it at the last accepted batch.
          this.#ingest.close();
          throw cause;
        }
      } else {
        this.#takeBatch(update.seq, bytes, false);
      }
      this.#seq = update.seq;
    } finally {
      this.#busy = false;
      if (!this.#closed) this.#drain();
    }
  }

  #takeBatch(seq: bigint, bytes: Uint8Array, prepared: boolean) {
    const pending = this.#pending?.seq === seq ? this.#pending : undefined;
    const ends = pending && JSON.stringify(pending.archived.map((row) => row.map(String)));
    const accepted = prepared
      ? this.#source.install(bytes, ends, pending?.final)
      : this.#source.append(seq, bytes, ends, pending?.final);
    if (!accepted) {
      this.#pending = undefined;
      throw invalid('publication disagrees with the batch; replay from the cursor');
    }
  }

  #offer(update: LivePublished) {
    count(update.seq);
    if (update.final !== undefined && update.final !== true)
      throw invalid('invalid final publication flag');
    if (
      !Array.isArray(update.archived) ||
      update.archived.length !== this.#index.fields.length ||
      update.archived.some((r) => !Array.isArray(r) || r.length !== summaryLevels + 1)
    )
      throw invalid('invalid publication field or level counts');
    for (const r of update.archived) for (const n of r) count(n);
    if (
      !update.final &&
      update.archived.some((r: readonly bigint[]) =>
        r.some((n) => n % BigInt(this.#index.chunk) !== 0n),
      )
    )
      throw invalid('a publication before the last ends at span boundaries');
    const prior = this.#pending ?? event(this.#index.recording, this.#coverage);
    const ending = prior.final ? prior.seq : this.#endsAt;
    if (ending !== undefined && (update.seq > ending || (update.final && update.seq !== ending)))
      throw invalid('publication disagrees with the end of the recording');
    if (update.final && (update.seq < this.#seq + (this.#busy ? 1n : 0n) || update.seq < prior.seq))
      throw invalid('the recording ends before an accepted batch or publication');
    if (update.seq < prior.seq) return;
    if (prior.final && !update.final) return;
    if (
      prior.final &&
      update.final &&
      update.archived.some((r: readonly bigint[], i) =>
        r.some((n, l) => n !== prior.archived[i]![l]),
      )
    )
      throw invalid('the final publication changed');
    if (
      update.archived.some((row: readonly bigint[], i) =>
        row.some((v, l) => v < prior.archived[i]![l]!),
      )
    )
      throw invalid('archived entries moved backwards');
    this.#pending = { ...update, archived: update.archived.map((r: readonly bigint[]) => [...r]) };
  }

  #drain() {
    const p = this.#pending;
    if (!p) return;
    // A reader that joined late may learn of spans archived past the batches it took. It releases
    // the entries it holds of them as it takes the batches, however tight its byte limit.
    const ahead = p.seq > this.#seq;
    const possible = ahead ? this.#progress(false).archived : undefined;
    const archived = p.archived.map((r, i) =>
      r.map((n, l) => (possible && n > BigInt(possible[i]![l]!) ? possible[i]![l]! : String(n))),
    );
    if (!ahead) this.#pending = undefined;
    const final = !ahead && !!p.final;
    const seq = ahead ? this.#seq : p.seq;
    if (final === this.#coverage.final && same(archived, this.#coverage.archived)) {
      this.#coverage.seq = String(seq);
      return;
    }
    this.#source.publish(seq, JSON.stringify(archived), final);
    this.#coverage = { seq: String(seq), archived, final };
    if (final) {
      this.#endsAt = seq;
      this.#workerPublication = undefined;
      this.#ingest.dispose();
    } else this.#workerPublication = this.#coverage;
  }

  /** Sends `command` to the ingest worker, with the publication it has not taken yet. */
  #request(command: Exclude<Command, { kind: 'open' }>, returned?: (patch: Uint8Array) => void) {
    return this.#ingest.request(
      () => {
        const c = this.#workerPublication;
        this.#workerPublication = undefined;
        const published = c && {
          seq: BigInt(c.seq),
          ends: JSON.stringify(c.archived),
          final: c.final,
        };
        return { ...command, published };
      },
      () => this.#openWorker(),
      returned,
    );
  }
  #metadata(frontier: Frontier) {
    return JSON.stringify({
      ...frontier,
      fields: this.#index.fields,
      chunk: this.#index.chunk,
      maxPendingBytes: this.#index.maxPendingBytes,
    });
  }
  #progress(final: boolean): { archived: Ends; last: (number | null)[] } {
    return JSON.parse(this.#source.progress(final)) as {
      archived: Ends;
      last: (number | null)[];
    };
  }
  #frontier(): Frontier {
    return {
      seq: String(this.#seq),
      archived: this.#coverage.archived,
      last: this.#progress(false).last,
      final: this.#coverage.final,
    };
  }
  #openWorker(): Extract<Command, { kind: 'open' }> {
    return {
      kind: 'open',
      metadata: this.#metadata(this.#frontier()),
      base: this.#source.checkpoint(false),
    };
  }

  /** Stops taking updates and releases the ingest worker. Views keep drawing what they have. */
  destroy() {
    this.#closed = true;
    this.#ingest.dispose();
    detachLive(this);
  }
  [Symbol.dispose]() {
    this.destroy();
  }

  /** @internal Lets `tiles` draw this recording, with a copy of its bindings source. */
  attach(tiles: Tiles) {
    attachLive(tiles, this.#source.copy());
  }

  /** @internal A new recording's tiles, for its writer. */
  static fromBase(name: string, index: Index, base: Uint8Array, options: LiveTilesOptions) {
    return new LiveTiles(name, 'live.json', index, base, options);
  }
  /**
   * @internal The spans complete since the last publication, and what they bring it to: the
   * batches taken when they were written, which the worker that wrote them had taken too, since it
   * answers in turn after each batch before.
   */
  async archive(final: boolean): Promise<{ coverage: Coverage; files: FileBytes[] }> {
    let files: FileBytes[] = [];
    let archived = this.#progress(final).archived;
    if (final || !same(archived, this.#coverage.archived)) {
      if (recordingWorker) {
        const answer = await this.#request({ kind: 'spans', final });
        if (!answer.files) throw invalid('worker returned no archive response');
        files = answer.files;
        archived = this.#progress(final).archived;
      } else
        this.#source.spans(final, (path: string, bytes: Uint8Array) => files.push([path, bytes]));
    }
    return { coverage: { seq: String(this.#seq), archived, final }, files };
  }
  /** @internal A checkpoint to resume from, or with `base`, the base of the final archive. */
  capture(base: boolean) {
    return { frontier: this.#frontier(), bytes: this.#source.checkpoint(base) };
  }
  /** @internal A checkpoint only when the recording or its durable coverage changed. */
  checkpointAfter(last: Checkpoint) {
    if (String(this.#seq) === last.seq && same(this.#coverage.archived, last.archived)) return;
    return this.capture(false);
  }
  /** @internal The final archive's `frames.json`. */
  manifest(base: string) {
    return encoder.encode(this.#source.manifest(base, this.#index.url));
  }
}

/**
 * Records a feed of numbered batches of appends to a dataset's sampled fields. Its
 * {@link TileWriter.source} draws every batch as it arrives. In the background, each span of
 * `chunk` entries the batches complete is written to the store and published, which frees its
 * memory: views fetch it again when they need it. Readers elsewhere follow the same feed with
 * {@link Tiles.live}. {@link TileWriter.finish} leaves a time-tile archive that {@link Tiles} read.
 *
 * ```ts
 * const writer = await TileWriter.create(grid, { fields: [['Bus', 'vm']], store });
 * view.sources = [writer.source];
 * for await (const patch of results) await writer.append(patch);
 * await writer.finish();
 * writer.destroy();
 * ```
 */
export class TileWriter {
  /** The recording's tiles, for views on this page. */
  readonly source: Tiles;
  readonly #live: LiveTiles;
  readonly #store: TileStore;
  #index: Index;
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
  #closed = false;
  #released = false;
  readonly #published = new Set<(published: LivePublished) => void>();
  readonly #errors = new Set<(error: Error) => void>();

  private constructor(source: LiveTiles, store: TileStore, index: Index) {
    this.#live = source;
    this.source = new Tiles(source.name, source.url);
    source.attach(this.source);
    this.#store = store;
    this.#index = index;
  }

  /**
   * Starts recording `fields` of the tables of `base`, which holds at least the axis and the
   * tables' rows, and publishes the recording's `live.json` to the store.
   */
  static async create(base: Data | Snapshot, options: TileWriterOptions): Promise<TileWriter> {
    await load();
    const recording = named(options.recording ?? random());
    const fields = options.fields.map(([t, f]) => [t, f] as const);
    const archived = fields.map(() => Array<string>(summaryLevels + 1).fill('0'));
    const checkpoint = {
      seq: '0',
      data: recording + '/base.latk',
      last: fields.map(() => null),
      archived,
      final: false,
    };
    const maxPendingBytes = budget(options.maxPendingBytes);
    const rows = new Map(base.describe().tables.map((t) => [t.name, t.rows]));
    // Each summary entry holds a least and a greatest value.
    const bytesPerEntry =
      (1 + 2 * summaryLevels) * fields.reduce((sum, [t]) => sum + 8 + 4 * (rows.get(t) ?? 0), 0);
    const chunk =
      options.chunk ??
      Math.max(8, Math.min(256, 8 * Math.floor(maxPendingBytes / (8 * bytesPerEntry))));
    const index: Index = {
      version: 1,
      recording,
      fields,
      chunk,
      maxPendingBytes,
      url: recording + '/{field}/{level}/{index}.latk',
      checkpoint,
      published: { seq: '0', archived, final: false },
      ending: null,
    };
    const bytes = base.toBytes();
    const source = LiveTiles.fromBase(base.name, index, bytes, {
      fetch: (path) => options.store.read(path),
    });
    const writer = new TileWriter(source, options.store, index);
    try {
      await options.store.put(checkpoint.data, bytes);
      await options.store.publish('live.json', format(index));
    } catch (cause) {
      writer.destroy();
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
    const { live, index } = await LiveTiles.restore(name, 'live.json', {
      ...wait,
      fetch: (path) => store.read(path),
    });
    const writer = new TileWriter(live, store, index);
    writer.#last = event(index.recording, index.published);
    if (index.ending !== null) writer.#endsAt = BigInt(index.ending);
    return writer;
  }

  /** The last batch appended. */
  get cursor(): LiveCursor {
    return this.#live.cursor;
  }

  /**
   * Appends the next batch: appends of every row of the recorded fields, at coordinates that do
   * not decrease. Await each before the next. Resolves once the writer's views can draw it, with
   * the numbered batch to give readers elsewhere, which holds its own copy of the batch, so the
   * page may reuse `patch`. Waits for the archive only when the entries not yet archived would
   * pass `maxPendingBytes`, and then fails as the archive failed.
   */
  async append(patch: Patch | Uint8Array): Promise<LiveAppend> {
    this.#check();
    if (this.#appending) throw limit('await the pending append');
    const seq = this.cursor.seq + 1n;
    if (this.#endsAt !== undefined && seq > this.#endsAt)
      throw invalid('the recording was finished');
    const update: LiveAppend = {
      kind: 'append',
      recording: this.#index.recording,
      seq,
      patch: new Uint8Array(frameBytes(patch)),
    };
    this.#appending = true;
    try {
      try {
        await this.#live.take(update);
      } catch (cause) {
        // Batches replayed through the last publication are archived already: archiving again
        // would publish less than it.
        if (!coded(cause, 'limit') || update.seq <= BigInt(this.#index.published.seq)) throw cause;
        await this.#archived();
        await this.#live.take(update);
      }
    } finally {
      this.#appending = false;
      this.#release();
    }
    const published = BigInt(this.#index.published.seq);
    if (update.seq > published) this.#archive();
    else if (update.seq === published && this.#last) emit(this.#published, this.#last);
    return update;
  }

  /**
   * Calls `listener` with each publication, once its spans are readable: give it to the readers
   * elsewhere. Returns a function that removes the listener.
   */
  on(type: 'published', listener: (published: LivePublished) => void): () => void;
  /**
   * Calls `listener` when archiving fails. The next append archives again, as do
   * {@link TileWriter.checkpoint} and {@link TileWriter.finish}, which fail as it fails. Returns a
   * function that removes the listener.
   */
  on(type: 'error', listener: (error: Error) => void): () => void;
  on(
    type: 'published' | 'error',
    listener: ((published: LivePublished) => void) & ((error: Error) => void),
  ): () => void {
    const listeners = type === 'published' ? this.#published : this.#errors;
    listeners.add(listener);
    return () => listeners.delete(listener);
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
      const last = this.#index.checkpoint;
      if (this.#index.published.final) return this.cursor;
      const snapshot = this.#live.checkpointAfter(last);
      if (!snapshot) return this.cursor;
      const { frontier, bytes } = snapshot;
      // Each durable end only grows: their sum changes whenever coverage changes at this batch.
      const entries = frontier.archived.reduce(
        (total, row) => row.reduce((n, end) => n + BigInt(end), total),
        0n,
      );
      const path = `${this.#index.recording}/checkpoints/${frontier.seq}-${entries}.latk`;
      await this.#store.put(path, bytes);
      await this.#reindex({ checkpoint: { ...frontier, data: path } });
      return { recording: this.#index.recording, seq: BigInt(frontier.seq) };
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
    const ending = String(this.#endsAt);
    return this.#serial(async () => {
      this.#check();
      if (this.#last?.final) return this.#last;
      if (this.#index.ending !== ending) await this.#reindex({ ending });
      const published = (await this.#publish(true))!;
      emit(this.#published, published);
      return published;
    });
  }

  /** Stops recording, once archiving under way ends, and releases both sources. */
  destroy() {
    this.#closed = true;
    this.#release();
  }
  [Symbol.dispose]() {
    this.destroy();
  }

  #check() {
    if (this.#closed)
      throw thrown({ code: 'destroyed', message: 'this recording has been destroyed' });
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
    if (this.#closed || this.#index.published.final) return;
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
          if (published) emit(this.#published, published);
        } while (this.#again && !this.#closed);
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
    const { coverage, files } = await this.#live.archive(final);
    if (!final && !files.length) return undefined;
    const recording = this.#index.recording;
    await putAll(this.#store, `${recording}/`, files);
    let checkpoint = this.#index.checkpoint;
    if (final) {
      const base = `${recording}/final.latk`;
      const { frontier, bytes } = this.#live.capture(true);
      await this.#store.put(base, bytes);
      await this.#store.publish('frames.json', this.#live.manifest(base));
      checkpoint = { ...frontier, archived: coverage.archived, final: true, data: base };
    }
    await this.#reindex({ published: coverage, checkpoint });
    const publication = event(recording, coverage);
    await this.#live.apply(publication);
    this.#last = publication;
    return publication;
  }

  /** Publishes `live.json` with `change`, and keeps it as the writer's index. */
  async #reindex(change: Partial<Index>) {
    const index = { ...this.#index, ...change };
    await this.#store.publish('live.json', format(index));
    this.#index = index;
  }

  /** Releases both sources once destroyed and idle. */
  #release() {
    if (!this.#closed || this.#released || this.#appending || this.#working > 0) return;
    this.#released = true;
    this.#live.destroy();
    detachLive(this.source);
  }
}
