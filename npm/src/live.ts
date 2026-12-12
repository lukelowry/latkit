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
import { archiveWrites, stagedInputs, Ingest, LostArchive } from './ingest.js';
import type { Batch, Release, FileBytes } from './recording-session.js';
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
 * Options for opening a recording with {@link Tiles.live}. A reader holds the entries of the
 * fields its feed delivers within the recording's `maxPendingBytes`: those not yet archived, and
 * archived ones while they fit, releasing first the earliest that no view draws. Views read those
 * without fetching.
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
   * The most bytes of recorded entries held. The writer holds those not yet archived, and an
   * append past it waits for the archive. A reader holds entries archived or not, and past it
   * releases archived entries no view draws, earliest first. Each field reserves one span of
   * every level of it when it joins, and the append a field finds no room with fails as `limit`.
   * It stays the recording's, resumed or not. Defaults to 256 MiB.
   */
  maxPendingBytes?: number;
}

type Ends = string[][];
/** A recorded field: its files hold spans of `chunk` entries. */
interface Listed {
  table: string;
  field: string;
  chunk: number;
}
interface Frontier {
  seq: string;
  /** The fields the rows of `archived` and `last` are for. */
  fields: Listed[];
  archived: Ends;
  last: (number | null)[];
  /** Per-field indexes produced and read by the recording module. */
  indexes: {
    domain: [number, number] | null;
    stride: number;
    anchors: [number, number][];
    last: number | null;
  }[];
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
  /** Every field that has joined, in file order: at least the checkpoint's. */
  fields: readonly Listed[];
  /** The entries per span every field takes, or 0 for each field's own. */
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

type Listener = (update: LiveUpdate) => void;
/**
 * What an update listener takes: the fields it named, or every field, and the files its last batch
 * carried, which its reader holds. Without them its reader holds every field, as one does that
 * opened a checkpoint.
 */
interface Subscription {
  names?: readonly (readonly [string, string])[];
  held?: ReadonlySet<number>;
}
/** A subscription as a batch was planned for it. */
interface Taker extends Subscription {
  listener: Listener;
  subscription: Subscription;
  /** The files it takes of the batch, in ascending order. Every field without them. */
  files?: number[];
  /** The files among them its reader does not hold, which come as heads. */
  heads: number[];
}
const fieldKey = (table: string, field: string) => table + '\0' + field;
/** Each field's file, by its table and name. */
const filesOf = (fields: readonly Listed[]) =>
  new Map(fields.map(({ table, field }, file) => [fieldKey(table, field), file]));

/** What a listener takes of a batch of the fields in `files`. */
function taken({ names, held }: Subscription, files: ReadonlyMap<string, number>) {
  if (!names && !held) return { files: undefined, heads: [] };
  const all = names
    ? [...new Set(names.flatMap(([table, field]) => files.get(fieldKey(table, field)) ?? []))]
    : [...files.values()];
  all.sort((a, b) => a - b);
  return { files: all, heads: held ? all.filter((file) => !held.has(file)) : [] };
}

/** What each listener takes of the next batch, and what a worker encodes for them all. */
function planned(
  listeners: ReadonlyMap<Listener, Subscription>,
  files: ReadonlyMap<string, number>,
) {
  const takers = Array.from(listeners, ([listener, subscription]): Taker => {
    const { names, held } = subscription;
    return { listener, subscription, names, held, ...taken(subscription, files) };
  });
  const union = (lists: number[][]) => Uint32Array.from(new Set(lists.flat())).sort();
  return {
    takers,
    /** The files whose entries the batch carries. Every field without them. */
    fields: takers.every((t) => t.files) ? union(takers.map((t) => t.files!)) : undefined,
    /** The files whose heads it carries after their entries. */
    heads: union(takers.map((t) => t.heads)),
  };
}

/**
 * Splits prepared batch `bytes` into each taker's copy, made before any listener can transfer its
 * own. A worker writes a field's entries since the batch before, and after them its head when one
 * was asked for. A field that joined in the batch has only its head. `whole` is the batch as a
 * reader that holds every field takes it.
 */
function deliveries(bytes: Uint8Array, takers: readonly Taker[]) {
  type Section = { since?: Uint8Array; head?: Uint8Array };
  const sections = new Map<number, Section>();
  let both = false;
  if (takers.some((t) => t.files)) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (let at = 12; at < bytes.length;) {
      const next =
        at + 12 <= bytes.length ? at + 12 + Number(view.getBigUint64(at + 4, true)) : NaN;
      if (!(next <= bytes.length)) throw incomplete();
      const tag = view.getUint32(at, true);
      const file = tag & 0x7fffffff;
      const section = sections.get(file) ?? {};
      section[tag >>> 31 ? 'head' : 'since'] = bytes.subarray(at, next);
      both ||= !!section.since && !!section.head;
      sections.set(file, section);
      at = next;
    }
  }
  const packet = (parts: Uint8Array[]) => {
    const out = new Uint8Array(parts.reduce((n, part) => n + part.length, 12));
    out.set(bytes.subarray(0, 12));
    let offset = 12;
    for (const part of parts) {
      out.set(part, offset);
      offset += part.length;
    }
    return out;
  };
  let plain: Uint8Array | undefined;
  const whole = () =>
    (plain ??= both ? packet(Array.from(sections.values(), (s) => s.since ?? s.head!)) : bytes);
  let original = true;
  const copies = takers.map(({ files, heads }) => {
    if (!files || (files.length === sections.size && !heads.length)) {
      // A sole listener owns the original.
      if (!original) return whole().slice();
      original = false;
      return whole();
    }
    return packet(
      files.map((file) => {
        const section = sections.get(file);
        const part = heads.includes(file) ? section?.head : (section?.since ?? section?.head);
        if (!part) throw incomplete();
        return part;
      }),
    );
  });
  return { whole, copies };
}
const incomplete = () =>
  thrown({ code: 'io', message: 'recording worker returned an incomplete batch' });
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
/** A publication's archived entry ends as JSON, counts written in decimal. */
const ends = (p: LivePublished) => JSON.stringify(p.archived.map((row) => row.map(String)));
/** Whether two lists of archived entry ends are equal, a field one leaves out having none. */
function same(a: Ends, b: Ends) {
  for (let i = 0; i < Math.max(a.length, b.length); i++)
    for (let l = 0; l <= summaryLevels; l++)
      if ((a[i]?.[l] ?? '0') !== (b[i]?.[l] ?? '0')) return false;
  return true;
}
/** Whether `n` is a span's entries: a multiple of 8 from 8 to 2^20. */
const spans = (n: unknown): n is number =>
  Number.isSafeInteger(n) &&
  (n as number) >= 8 &&
  (n as number) <= 2 ** 20 &&
  (n as number) % 8 === 0;
const listed = (fields: unknown): fields is Listed[] =>
  Array.isArray(fields) &&
  fields.every(
    (f: Partial<Listed> | null) =>
      typeof f?.table === 'string' && typeof f.field === 'string' && spans(f.chunk),
  );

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
      !listed(i.fields) ||
      !listed(i.checkpoint.fields) ||
      !(i.chunk === 0 || spans(i.chunk)) ||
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
      metadata(index, index.checkpoint),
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
    if (
      !Array.isArray(update.archived) ||
      update.archived.some((r) => !Array.isArray(r) || r.length !== summaryLevels + 1)
    )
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
      for (let i = 0; i < fields; i++)
        for (let l = 0; l <= summaryLevels; l++)
          if (differs(update.archived[i]?.[l] ?? 0n, prior.archived[i]?.[l] ?? 0n)) return true;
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

/** What opens a recording's copy at `frontier` (see `Recording::open`). */
function metadata(index: Index, frontier: Frontier) {
  return JSON.stringify({
    ...frontier,
    chunk: index.chunk,
    maxPendingBytes: index.maxPendingBytes,
  });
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
  /** The fields that have joined, in file order. `live.json` lists them once it is `#index.fields`. */
  #fields: readonly Listed[];
  #files: ReadonlyMap<string, number>;
  readonly #updates = new Map<Listener, Subscription>();
  /** What the next batch carries for the listeners, until they, their readers, or the fields change. */
  #plan?: ReturnType<typeof planned>;
  readonly #errors = new Set<(error: Error) => void>();

  private constructor(name: string, store: TileStore, index: Index, base: Uint8Array) {
    this.#name = name;
    this.#store = store;
    this.#index = index;
    this.#fields = index.checkpoint.fields;
    this.#files = filesOf(this.#fields);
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
   * Starts a recording of the tables of `base`, which holds at least the axis and the tables'
   * rows, and publishes the recording's `live.json` to the store. A sampled field joins the
   * recording with its first append.
   */
  static async create(
    base: Data | Snapshot | Uint8Array,
    options: TileWriterOptions,
  ): Promise<TileWriter> {
    const recording = named(options.recording ?? random());
    const fields: Listed[] = [];
    const checkpoint: Checkpoint = {
      seq: '0',
      data: recording + '/base.latk',
      fields,
      last: [],
      indexes: [],
      archived: [],
      final: false,
    };
    const maxPendingBytes = budget(options.maxPendingBytes);
    if (options.chunk !== undefined && !spans(options.chunk))
      throw invalid('chunk must be a multiple of eight between 8 and 2^20');
    const index: Index = {
      recording,
      fields,
      chunk: options.chunk ?? 0,
      maxPendingBytes,
      url: recording + '/{field}/{level}/{index}.latk',
      checkpoint,
      published: { seq: '0', archived: [], final: false },
      ending: null,
    };
    const bytes = base instanceof Uint8Array ? new Uint8Array(base) : base.toBytes();
    const writer = new TileWriter('', options.store, index, bytes);
    try {
      const opened = await writer.#owner.describe();
      writer.#name = opened.name!;
      await options.store.put(checkpoint.data, bytes);
      await options.store.publish('live.json', format(index));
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
    const index = decodeIndex(await readStored(store, 'live.json', until));
    const base = await readStored(store, index.checkpoint.data, until);
    const writer = new TileWriter(name, store, index, base);
    try {
      await waited(writer.#owner.describe(), until, 'opening recording');
      if (!index.published.final) {
        const release = writer.#replayed(writer.#seq);
        if (release) {
          await writer.#owner.run(release);
          writer.#owner.accepted(release);
        }
      }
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
    const take = () =>
      stagedInputs.run(input.byteLength, this.#lifetime.signal, () => {
        const command: Batch = { kind: 'append', seq, bytes: new Uint8Array(input), frames: false };
        return this.#command(async () => {
          const plan = (this.#plan ??= planned(this.#updates, this.#files));
          command.frames = !!this.#local || plan.takers.length > 0;
          // The writer's own reader holds every field.
          command.fields = this.#local ? undefined : plan.fields;
          command.heads = plan.heads;
          const answer = await this.#owner.run(command);
          const update: LiveFrames | undefined = command.frames
            ? { recording: this.#index.recording, seq, kind: 'frames', bytes: answer.bytes! }
            : undefined;
          let released: Release | undefined;
          let payloads: Uint8Array[] | undefined;
          let anchor;
          let fields = this.#fields;
          let { takers } = plan;
          try {
            if (
              typeof answer.ready !== 'boolean' ||
              (command.frames && !(answer.bytes instanceof Uint8Array))
            )
              throw incomplete();
            if (answer.fields !== undefined) {
              // Fields joined with this batch, which carries the head of each.
              const joined: unknown = JSON.parse(answer.fields);
              if (!listed(joined) || joined.length <= fields.length) throw incomplete();
              fields = joined;
              const files = filesOf(fields);
              takers = takers.map((taker) => ({ ...taker, ...taken(taker, files) }));
            }
            this.#check();
            released = this.#replayed(seq);
            if (released) await this.#owner.run(released);
            if (this.#owner.requiresCheckpoint(command.bytes.byteLength))
              anchor = await this.#owner.capture();
            if (update) {
              const split = deliveries(update.bytes, takers);
              payloads = split.copies;
              this.#local?.reader.receive({ ...update, bytes: split.whole() });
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
          if (fields !== this.#fields) {
            this.#fields = fields;
            this.#files = filesOf(fields);
            this.#plan = undefined;
          }
          if (update && payloads) {
            // Each listener may transfer its buffer.
            for (const [
              i,
              { listener, subscription, names, held, files, heads },
            ] of takers.entries()) {
              if (this.#updates.get(listener) !== subscription) continue;
              if (files && (!names || !held || heads.length || files.length !== held.size)) {
                // Its readers now hold these fields, or with no names, every field.
                subscription.held = names && new Set(files);
                this.#plan = undefined;
              }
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
      const names = options.fields?.map(([table, field]) => [table, field] as const);
      const subscription = this.#updates.get(listener);
      if (subscription) subscription.names = names;
      else this.#updates.set(listener, { names });
      this.#plan = undefined;
      return () => {
        this.#updates.delete(listener);
        this.#plan = undefined;
      };
    }
    this.#errors.add(listener);
    return () => this.#errors.delete(listener);
  }

  /**
   * The release a resumed writer takes with batch `seq` of those its recording published. Its
   * worker releases the whole spans it holds of them, and after the last, all of them.
   */
  #replayed(seq: bigint): Release | undefined {
    const coverage = this.#index.published;
    const published = BigInt(coverage.seq);
    if (seq > published) return;
    return {
      kind: 'release',
      seq: published,
      ends: JSON.stringify(coverage.archived),
      final: coverage.final,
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
      // `live.json` lists a field before its first span is written.
      if (this.#index.fields !== this.#fields) await this.#reindex({});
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

  /** Publishes `live.json` with `change` and the fields so far, and keeps it as the writer's index. */
  async #reindex(change: Partial<Index>) {
    const index = { ...this.#index, ...change, fields: this.#fields };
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
