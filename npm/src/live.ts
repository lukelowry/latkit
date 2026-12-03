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
  heard,
  thrown,
  waited,
  wasm,
  type ByteSource,
  type Wait,
} from './internal.js';
import { archiveWrites, stagedInputs, Ingest, LostArchive } from './ingest.js';
import type { Batch, Release, FileBytes } from './recording-session.js';
import { load } from './load.js';
import { frameBytes, type Patch } from './patch.js';

/** Where a reader is in a recording's feed. */
export interface LiveCursor {
  /** The recording's name. Its rows and fields never change. */
  readonly recording: string;
  /** The last batch taken, 0 before the first. A feed resumes with the batch after it. */
  readonly seq: bigint;
}

/** One batch of a recording's feed: appends of every row of its fields. */
export interface LiveFrames extends LiveCursor {
  /** Says the update is a batch. */
  readonly kind: 'frames';
  /** Prepared entries for all sampled levels in this batch. */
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
   * Per field, in the writer's order, the end of the entries archived at each level from 0. Level
   * 0 counts frames, and level `k` buckets of `8^k` frames.
   */
  archived: readonly (readonly bigint[])[];
  /** Set once the recording ended, and the archive holds all of it. */
  final?: true;
}

/** What a recording's feed delivers. */
export type LiveUpdate = LiveFrames | LivePublished;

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
export type LiveTilesOptions = TilesOptions & Wait & LiveSelection;

/** The recorded fields a live feed delivers, identified by table and field name. Omit for every field. */
export interface LiveSelection {
  /** Subscribe the writer and open the reader with the same fields. To change them, open the new
   * selection at a checkpoint and replay from its cursor. Static columns remain available. */
  fields?: TileWriterOptions['fields'];
}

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
   * waits for the archive. It stays the recording's, resumed or not. Defaults to 256 MiB.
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

/** Resolve names once. File ordinals remain stable when fields have independent frame counts. */
function selection(available: TileWriterOptions['fields'], requested: LiveSelection['fields']) {
  if (requested === undefined) return undefined;
  const tables = new Map<string, Map<string, number>>();
  for (const [i, [table, field]] of available.entries()) {
    let columns = tables.get(table);
    if (!columns) {
      columns = new Map();
      tables.set(table, columns);
    }
    columns.set(field, i);
  }
  const ids = requested.map(([table, field]) => tables.get(table)?.get(field) ?? -1);
  ids.sort((a, b) => a - b);
  if (!ids.length || ids[0]! < 0 || ids.some((id, i) => i > 0 && id === ids[i - 1]))
    throw invalid('select one or more distinct declared recording fields');
  return ids.length === available.length ? undefined : Uint32Array.from(ids);
}

/** Copy complete producer-prepared sections for each subscriber, before any listener can transfer its buffer. */
function deliveries(
  bytes: Uint8Array,
  filters: readonly (Uint32Array | undefined)[],
  width: number,
) {
  if (filters.length === 1 && (!filters[0] || filters[0].length === width)) return [bytes];
  const sections = new Map<number, Uint8Array>();
  if (filters.some((ids) => ids && ids.length < width)) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (let at = 12; at < bytes.length;) {
      const id = view.getUint32(at, true);
      const next = at + 12 + Number(view.getBigUint64(at + 4, true));
      if (next > bytes.length) throw invalid('incomplete prepared field');
      sections.set(id, bytes.subarray(at, next));
      at = next;
    }
  }
  let original = true;
  return filters.map((ids) => {
    if (!ids || ids.length === width) {
      if (!original) return bytes.slice();
      original = false;
      return bytes;
    }
    const parts = Array.from(ids, (id) => sections.get(id)!);
    const out = new Uint8Array(parts.reduce((n, part) => n + part.length, 12));
    out.set(bytes.subarray(0, 12));
    let offset = 12;
    for (const part of parts) {
      out.set(part, offset);
      offset += part.length;
    }
    return out;
  });
}

type Listener = (update: LiveUpdate) => void;
function subscriptions(listeners: ReadonlyMap<Listener, Uint32Array | undefined>) {
  const entries = [...listeners];
  const filters = entries.map(([, fields]) => fields);
  const fields =
    filters.length && filters.every((ids) => ids !== undefined)
      ? Uint32Array.from(new Set(filters.flatMap((ids) => Array.from(ids!)))).sort()
      : undefined;
  return { entries, filters, fields };
}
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
  return Object.freeze({
    kind: 'published' as const,
    recording,
    seq: decimal(c.seq),
    archived: Object.freeze(c.archived.map((r) => Object.freeze(r.map(decimal)))),
    ...(c.final ? { final: true as const } : {}),
  });
}
/** Whether two lists of archived entry ends are equal. */
const same = (a: Ends, b: Ends) => JSON.stringify(a) === JSON.stringify(b);

/** A retry may start only after every put in this bounded group has settled. */
async function putAll(store: TileStore, prefix: string, files: readonly FileBytes[]) {
  const results = await Promise.allSettled(
    files.map(async ([path, bytes]) => store.put(prefix + path, bytes)),
  );
  const failure = results.find((r) => r.status === 'rejected');
  if (failure) throw failure.reason;
}

function decodeIndex(bytes: Uint8Array): Index {
  try {
    const i = JSON.parse(new TextDecoder().decode(bytes)) as Index;
    if (
      !i.checkpoint ||
      !i.published ||
      !Array.isArray(i.fields) ||
      !Number.isSafeInteger(i.chunk) ||
      i.chunk < 8 ||
      i.chunk > 2 ** 20 ||
      i.chunk % 8 !== 0 ||
      typeof i.maxPendingBytes !== 'number' ||
      typeof i.checkpoint.data !== 'string' ||
      typeof i.url !== 'string' ||
      !['{field}', '{level}', '{index}'].every((k) => i.url.includes(k))
    )
      throw invalid('invalid live index');
    named(i.recording);
    budget(i.maxPendingBytes);
    const checkpoint = decimal(i.checkpoint.seq);
    const published = decimal(i.published.seq);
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
  readonly #fields?: Uint32Array;
  readonly #source: bindings.Source;
  readonly #index: Index;
  #seq: bigint;
  #coverage: Coverage;
  #pending?: LivePublished;
  #endsAt?: bigint;
  #closed = false;
  private constructor(
    name: string,
    url: string,
    index: Index,
    base: Uint8Array,
    options: LiveTilesOptions,
  ) {
    super(name, url, options);
    this.#index = index;
    this.#fields = selection(index.fields, options.fields);
    if (index.ending !== null) this.#endsAt = BigInt(index.ending);
    this.#seq = BigInt(index.checkpoint.seq);
    this.#coverage = {
      seq: index.checkpoint.seq,
      archived: this.#fields
        ? Array.from(this.#fields, (i) => index.checkpoint.archived[i]!)
        : index.checkpoint.archived,
      final: index.checkpoint.final,
    };
    this.#source = wasm().Source.live(
      name,
      url,
      index.url,
      base,
      metadata(index, index.checkpoint),
      options.fetch && bytesFrom(options.fetch),
      this.#fields,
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
      const ends = pending && JSON.stringify(pending.archived.map((row) => row.map(String)));
      if (!this.#source.install(update.seq, update.bytes, ends, pending?.final)) {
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
    if (
      !Array.isArray(update.archived) ||
      update.archived.length !== this.#index.fields.length ||
      update.archived.some((r) => !Array.isArray(r) || r.length !== summaryLevels + 1)
    )
      throw invalid('invalid publication field or level counts');
    for (const r of update.archived) for (const n of r) count(n);
    if (this.#fields)
      update = { ...update, archived: Array.from(this.#fields, (i) => update.archived[i]!) };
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
    if (update.final && (update.seq < this.#seq || update.seq < prior.seq))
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
    const possible = ahead ? (JSON.parse(this.#source.publishable()) as Ends) : undefined;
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
    if (final) this.#endsAt = seq;
  }

  /** Stops accepting feed updates. Attached views keep drawing their pages. */
  destroy() {
    this.#closed = true;
    detachLive(this);
  }
  [Symbol.dispose]() {
    this.destroy();
  }

  /** @internal A new recording's tiles, for its writer. */
  static fromBase(name: string, index: Index, base: Uint8Array, options: LiveTilesOptions) {
    const reader = new LiveTiles(name, 'live.json', index, base, options);
    const source = new Tiles(name, reader.url);
    attachLive(source, reader.#source.copy());
    return { reader, source };
  }
}

async function readStored(store: TileStore, path: string, until = due()) {
  return (await bytesOf(await waited(store.read(path), until, 'opening recording'), until)).bytes;
}

function metadata(index: Index, frontier: Frontier) {
  return JSON.stringify({
    ...frontier,
    fields: index.fields,
    chunk: index.chunk,
    maxPendingBytes: index.maxPendingBytes,
  });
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
 * view.sources = [await writer.source()];
 * for await (const patch of results) await writer.append(patch);
 * await writer.finish();
 * writer.destroy();
 * ```
 */
export class TileWriter {
  readonly #owner: Ingest;
  #local?: { reader: LiveTiles; source: Tiles };
  #name: string;
  #seq: bigint;
  #commands: Promise<unknown> = Promise.resolve();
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
  readonly #lifetime = new AbortController();
  #released = false;
  readonly #updates = new Map<Listener, Uint32Array | undefined>();
  #subscriptions?: ReturnType<typeof subscriptions>;
  readonly #errors = new Set<(error: Error) => void>();

  private constructor(name: string, store: TileStore, index: Index, base: Uint8Array) {
    this.#name = name;
    this.#store = store;
    this.#index = index;
    this.#seq = BigInt(index.checkpoint.seq);
    this.#owner = new Ingest(
      base,
      metadata(index, index.checkpoint),
      Math.min(index.maxPendingBytes, 16 * 1024 * 1024),
      (work) => this.#command(work),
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
      const snapshot = index.published.final
        ? {
            metadata: JSON.stringify(index.checkpoint),
            bytes: await readStored(this.#store, index.checkpoint.data, {
              signal: AbortSignal.any([signal, due().signal]),
            }),
          }
        : await this.#owner.run({ kind: 'capture' });
      this.#check();
      const checkpoint = { ...index.checkpoint, ...(JSON.parse(snapshot.metadata!) as Frontier) };
      this.#local = LiveTiles.fromBase(this.#name, { ...index, checkpoint }, snapshot.bytes!, {
        fetch,
      });
      return this.#local.source;
    });
    // A queued command or active capture can outlive the caller's wait.
    return waited(opening, { signal }, 'opening recording source').finally(() => this.#check());
  }

  /**
   * Starts recording `fields` of the tables of `base`, which holds at least the axis and the
   * tables' rows, and publishes the recording's `live.json` to the store.
   */
  static async create(
    base: Data | Snapshot | Uint8Array,
    options: TileWriterOptions,
  ): Promise<TileWriter> {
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
    if (
      options.chunk !== undefined &&
      (!Number.isSafeInteger(options.chunk) ||
        options.chunk < 8 ||
        options.chunk > 2 ** 20 ||
        options.chunk % 8 !== 0)
    )
      throw invalid('chunk must be a multiple of eight between 8 and 2^20');
    const chunk = options.chunk ?? 0;
    const index: Index = {
      recording,
      fields,
      chunk,
      maxPendingBytes,
      url: recording + '/{field}/{level}/{index}.latk',
      checkpoint,
      published: { seq: '0', archived, final: false },
      ending: null,
    };
    const bytes = base instanceof Uint8Array ? new Uint8Array(base) : base.toBytes();
    const writer = new TileWriter('', options.store, index, bytes);
    try {
      const opened = await writer.#owner.describe();
      writer.#name = opened.name!;
      index.chunk = opened.chunk!;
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
    const until = due(wait);
    const index = decodeIndex(await readStored(store, 'live.json', until));
    const base = await readStored(store, index.checkpoint.data, until);
    const writer = new TileWriter(name, store, index, base);
    try {
      await waited(writer.#owner.describe(), until, 'opening recording');
      if (!index.published.final) {
        const release = await writer.#replayed(writer.#seq);
        if (release) {
          await writer.#owner.run(release);
          writer.#owner.accepted(release);
        }
      }
      if (index.published.final) writer.#owner.close();
      writer.#last = event(index.recording, index.published);
    } catch (error) {
      writer.destroy();
      throw error;
    }
    return writer;
  }

  /** The last batch appended. */
  get cursor(): LiveCursor {
    return { recording: this.#index.recording, seq: this.#seq };
  }

  /**
   * Appends the next batch: appends of every row of the recorded fields, at coordinates that do
   * not decrease. Await each before the next. Resolves once the writer's views can draw it, with
   * the accepted cursor. Keep the input unchanged until this call settles: writers share an
   * allowance for copying batches into workers. Waits for the archive when the entries not yet archived would
   * pass `maxPendingBytes`, and then fails as the archive failed.
   */
  async append(patch: Patch | Uint8Array): Promise<LiveCursor> {
    this.#check();
    if (this.#appending) throw limit('await the pending append');
    const seq = this.#seq + 1n;
    if (this.#endsAt !== undefined && seq > this.#endsAt)
      throw invalid('the recording was finished');
    const input = frameBytes(patch);
    const take = () =>
      stagedInputs.run(input.byteLength, this.#lifetime.signal, () => {
        const command: Batch = { kind: 'append', seq, bytes: new Uint8Array(input), frames: false };
        return this.#command(async () => {
          const { entries, filters, fields } = (this.#subscriptions ??= subscriptions(
            this.#updates,
          ));
          command.frames = this.#local ? true : (fields ?? filters.length > 0);
          const answer = await this.#owner.run(command);
          const update: LiveFrames | undefined = command.frames
            ? { recording: this.#index.recording, seq, kind: 'frames', bytes: answer.bytes! }
            : undefined;
          let released: Release | undefined;
          let payloads: Uint8Array[] | undefined;
          let anchor;
          try {
            if (
              typeof answer.ready !== 'boolean' ||
              (command.frames && !(answer.bytes instanceof Uint8Array))
            )
              throw thrown({
                code: 'io',
                message: 'recording worker returned an incomplete batch',
              });
            this.#check();
            released = await this.#replayed(seq);
            if (released) await this.#owner.run(released);
            if (this.#owner.requiresCheckpoint(command.bytes.byteLength))
              anchor = await this.#owner.capture();
            if (update) {
              if (entries.length)
                payloads = deliveries(
                  update.bytes,
                  filters,
                  typeof command.frames === 'boolean'
                    ? this.#index.fields.length
                    : command.frames.length,
                );
              this.#local?.reader.receive(update);
            }
          } catch (error) {
            this.#owner.reset();
            throw error;
          }
          if (anchor) this.#owner.anchor(anchor);
          else {
            this.#owner.accepted(command);
            if (released) this.#owner.accepted(released);
          }
          this.#seq = seq;
          if (update && payloads) {
            // Each subscriber may transfer its buffer. A sole subscriber owns the original.
            for (const [i, [listener, filter]] of entries.entries()) {
              if (this.#updates.has(listener) && this.#updates.get(listener) === filter)
                heard(listener, { ...update, bytes: payloads[i]! });
            }
          }
          return answer;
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

  /** Announces prepared frames and durable publications. Each listener owns its frame buffer. */
  on(type: 'update', listener: (update: LiveUpdate) => void, options?: LiveSelection): () => void;
  /** Reports a storage failure. Later appends, checkpoints and finish retry it. */
  on(type: 'error', listener: (error: Error) => void): () => void;
  on(
    type: 'update' | 'error',
    listener: ((update: LiveUpdate) => void) & ((error: Error) => void),
    options: LiveSelection = {},
  ): () => void {
    if (type === 'update') {
      this.#updates.set(listener, selection(this.#index.fields, options.fields));
      this.#subscriptions = undefined;
      return () => {
        this.#updates.delete(listener);
        this.#subscriptions = undefined;
      };
    }
    this.#errors.add(listener);
    return () => this.#errors.delete(listener);
  }

  /** A resumed writer releases previously published spans as input is replayed. */
  async #replayed(seq: bigint): Promise<Release | undefined> {
    const coverage = this.#index.published;
    const published = BigInt(coverage.seq);
    if (seq > published) return;
    let archived = coverage.archived;
    if (seq < published) {
      const possible = JSON.parse((await this.#owner.run({ kind: 'possible' })).metadata!) as Ends;
      archived = possible.map((row, i) =>
        row.map((n, l) => (BigInt(n) < BigInt(archived[i]![l]!) ? n : archived[i]![l]!)),
      );
    }
    return {
      kind: 'release',
      seq,
      ends: JSON.stringify(archived),
      final: seq === published && coverage.final,
    };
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
      if (last.seq === String(this.#seq) && same(last.archived, this.#index.published.archived))
        return this.cursor;
      return archiveWrites.run(Infinity, this.#lifetime.signal, async () => {
        const captured = await this.#command(() => this.#owner.run({ kind: 'capture' }));
        const bytes = captured.bytes!;
        const frontier = JSON.parse(captured.metadata!) as Frontier;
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
      emit(this.#updates, published);
      return published;
    });
  }

  /** Stops recording, cancels queued work, and releases resources after active writes settle.
   * Await {@link TileWriter.finish} first to leave a finalized archive. */
  destroy() {
    this.#lifetime.abort(
      thrown({ code: 'destroyed', message: 'this recording has been destroyed' }),
    );
    this.#release();
  }
  [Symbol.dispose]() {
    this.destroy();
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
    const recording = this.#index.recording;
    const { coverage, first } = await this.#command(async () => {
      const first = await this.#owner.run({ kind: 'archive', final });
      const coverage = {
        seq: String(this.#seq),
        archived: JSON.parse(first.metadata!) as Ends,
        final,
      };
      return { coverage, first };
    });
    try {
      if (!final && same(coverage.archived, this.#index.published.archived)) return undefined;
      let nextBytes = first.nextBytes!;
      while (nextBytes > 0) {
        const bytes = Math.max(1024 * 1024, nextBytes);
        nextBytes = await archiveWrites.run(bytes, this.#lifetime.signal, async () => {
          const group = await this.#command(() => this.#owner.run({ kind: 'next', bytes }));
          await putAll(this.#store, recording + '/', group.files!);
          return group.nextBytes!;
        });
      }
      let checkpoint = this.#index.checkpoint;
      if (final) {
        checkpoint = await archiveWrites.run(Infinity, this.#lifetime.signal, async () => {
          const path = recording + '/final.latk';
          const result = await this.#command(() =>
            this.#owner.run({ kind: 'finalIndex', path, template: this.#index.url }),
          );
          await this.#store.put(path, result.bytes!);
          await this.#store.publish('frames.json', encoder.encode(result.metadata!));
          return { ...(JSON.parse(result.frontier!) as Frontier), ...coverage, data: path };
        });
      }
      await this.#reindex({ published: coverage, checkpoint });
      const publication = event(recording, coverage);
      await this.#command(async () => {
        const release: Release = {
          kind: 'release',
          seq: publication.seq,
          ends: JSON.stringify(coverage.archived),
          final,
        };
        // The index already committed this release. Recovery must replay it even if the worker dies now.
        try {
          await this.#owner.run(release);
        } catch (error) {
          this.#owner.reset();
          if (!coded(error, 'io') && !coded(error, 'timeout')) throw error;
        }
        this.#owner.accepted(release);
        this.#local?.reader.receive(publication);
      });
      this.#last = publication;
      return publication;
    } finally {
      if (final && this.#last?.final) this.#owner.close();
      else await this.#command(() => this.#owner.run({ kind: 'endArchive' }));
    }
  }

  /** Publishes `live.json` with `change`, and keeps it as the writer's index. */
  async #reindex(change: Partial<Index>) {
    const index = { ...this.#index, ...change };
    await this.#store.publish('live.json', format(index));
    this.#index = index;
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
