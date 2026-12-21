# JavaScript API

For scene options and return types, see [Scene and result types](types.md).

- Call [`load()`](#load) before working with datasets, views, images, [`colormapCss()`](#colormapcss), or [`Patch.read()`](#patch-read) on JSON.
  [`View.create()`](#view-create), [`Gpu.create()`](#gpu-create), and [`Data.read()`](#data-read) load WebAssembly for you. Scene,
  expression, and patch builders work without it.
- A [`LatkitError`](#latkiterror) has a code. For invalid input, its path identifies the problem,
  for example `marks[2].color`.
- Operations that accept [`Wait`](#wait) time out after 30 seconds by default. Supply an abort signal
  to control the deadline.
- Release a [`Handle`](#handle) with `destroy()` or a `using` block.

## Loading, errors, and lifetimes

(load)=

### `load()`

{.signature}
`function load(options?: { rendering?: boolean; wasm?: string | URL | WebAssembly.Module; jobs?: string | URL | WebAssembly.Module; worker?: string | URL | (() => Worker); workers?: boolean } &` [`Wait`](#wait)`): Promise<void>`

Loads the rendering bindings once per page. While the WebAssembly loads, it makes the WebGL2
context of the first GPU, which opens sooner for it. Concurrent calls share the load. Later calls can omit options or repeat the original values.
Conflicting options and failed loads reject with an `io` error. Failed loads can be retried.

Assets default to the bundled files. When passing a `wasm` URL, also supply `jobs` from the
same package version and, if workers are available, `worker`. Missing assets reject with an
`invalid` error.

A call waits as long as the assets take, or until `options.signal` aborts, when it rejects with
a `timeout` or `cancelled` error as other waits do. The load itself goes on, shared with every
other call, so a later call finds it done.

```ts
await load({ signal: AbortSignal.timeout(10_000) });
```

{#load-rendering .member}
**`rendering`**`?: boolean` [¶](#load-rendering){.headerlink}
: Set to false to load only the jobs module for recording from a serialized base. It makes
  no WebGL2 context. A later call with rendering enabled can supply the renderer's
  WebAssembly asset.

{#load-wasm .member}
**`wasm`**`?: string | URL | WebAssembly.Module` [¶](#load-wasm){.headerlink}
: The URL of this version's `latkit/wasm` asset, or that asset compiled. It carries the
  shaders, translated for WebGL2 when the package was built. Defaults to the bundled asset.

{#load-jobs .member}
**`jobs`**`?: string | URL | WebAssembly.Module` [¶](#load-jobs){.headerlink}
: The URL of this version's `latkit/jobs` asset, the WebAssembly that does the work views and
  datasets hand to workers, or that asset compiled. A page loads it the first time it has
  such work. Defaults to the bundled asset.

{#load-worker .member}
**`worker`**`?: string | URL | (() => Worker)` [¶](#load-worker){.headerlink}
: The URL of this version's standalone `latkit/worker` asset, which runs the jobs module, or
  a function that creates a worker running it. A browser starts workers only from the page's
  origin, so the page fetches a worker on another origin, such as a CDN or a webview's
  resources, and starts it from a blob. Defaults to the bundled worker.

{#load-workers .member}
**`workers`**`?: boolean` [¶](#load-workers){.headerlink}
: Set to start the workers that run views' jobs now, so a view made soon after finds them
  running. Defaults to starting each worker when a job first needs one. The call does not wait
  for them. Workers stop 30 seconds after their last job, and each call with this set starts
  the stopped ones again.

(handle)=

### `Handle`

{.signature}
`abstract class Handle`

An object that holds WebAssembly memory (and GPU memory, for a [`Gpu`](#gpu)) until it is destroyed.
`destroy()` frees it, as does the end of a `using` block. After that, its other methods throw a
`destroyed` error.

```{rubric} Methods
```

{#handle-destroy .member}
**`destroy`**`(): void` [¶](#handle-destroy){.headerlink}
: Frees the object's memory. Calling it again does nothing. Once latkit has stopped, it only
  drops the object, since its memory can't be used again.

(bytesource)=

### `ByteSource`

{.signature}
`type ByteSource = Uint8Array | ArrayBuffer | Blob | Response |` [`ReadableBytes`](#readablebytes) `| AsyncIterable<Uint8Array> | string`

Bytes to read: an array or buffer, a `Blob`, a `Response`, a byte stream, or a URL string to
fetch. Reading is bounded by the call's [`Wait`](#wait). It fails with an `io` error when a fetch
fails or returns an error status, or when the bytes can't be read.

(latkiterror)=

### `LatkitError`

{.signature}
`interface LatkitError extends Error`

The error latkit throws: an `Error` with a `code` that names the kind of failure.

{#latkiterror-code .member}
**`code`**`:` [`Failure`](#failure)`['code'] | 'unloaded' | 'destroyed' | 'stopped'` [¶](#latkiterror-code){.headerlink}
: The kind of failure:

  - `invalid`: the input is malformed or does not fit. `path` says where.
  - `unsupported`: the browser or device cannot do what was asked.
  - `limit`: a budget or device limit would be exceeded.
  - `io`: reading or writing external bytes failed, such as loading latkit or fetching a file.
  - `device-lost`: the GPU device was lost, and latkit could not get a new one.
  - `cancelled`: the wait's signal aborted, or the work was cancelled.
  - `timeout`: the wait's signal timed out.
  - `unloaded`: the call needs WebAssembly, and [`load()`](#load) has not finished.
  - `destroyed`: the object was destroyed and can't be used.
  - `stopped`: latkit hit an internal error and stopped. Every view reports it once, every
    [`Gpu`](#gpu) is lost, every pending wait rejects with it, and every later call throws it. Reload
    the page to start over.

{#latkiterror-path .member}
**`path`**`?: string` [¶](#latkiterror-path){.headerlink}
: On `invalid` errors, the invalid part of the input, such as `marks[2].color`.

{#latkiterror-steps .member}
**`steps`**`?: readonly (string | number)[]` [¶](#latkiterror-steps){.headerlink}
: On `invalid` errors with a `path`, the path as its steps, each a name or an index into a list,
  such as `['marks', 2, 'color']`: the mark and the option at fault, without parsing the path.

{#latkiterror-reason .member}
**`reason`**`: string` [¶](#latkiterror-reason){.headerlink}
: Why it failed, without the path or the kind of failure that `message` starts with: what to show
  beside the input at `path`.

(readablebytes)=

### `ReadableBytes`

{.signature}
`interface ReadableBytes`

A byte stream: anything shaped like a browser or Node.js `ReadableStream` of `Uint8Array`.

{#readablebytes-getreader .member}
**`getReader`**`(): { read(): Promise<{ done: boolean; value?: Uint8Array }>; cancel(reason?: unknown): Promise<void>; releaseLock(): void }` [¶](#readablebytes-getreader){.headerlink}
: Returns a reader of the stream's chunks. latkit reads it to the end or cancels it.

(wait)=

### `Wait`

{.signature}
`interface Wait`

Options that bound how long a promise waits.

{#wait-signal .member}
**`signal`**`?: AbortSignal` [¶](#wait-signal){.headerlink}
: Aborts the wait. A timeout rejects with a `timeout` error. Any other abort rejects with a
  `cancelled` error, with the abort reason as its `cause`. Either way, latkit cancels the call's
  pending work where it can. Without a signal, the call times out after 30 seconds, counting
  every step it takes.

## Data and patches

(livetiles)=

### `LiveTiles`

{.signature}
`class LiveTiles extends` [`Tiles`](#tiles)

A recording's tiles, opened with [`Tiles.live()`](#tiles-live): its checkpoint, then the batches of its feed
after the checkpoint, given to [`LiveTiles.apply()`](#livetiles-apply) in order. Views share its newest frames,
and fetch the archived spans they need from the recording's directory.

```{rubric} Properties
```

{#livetiles-cursor .member}
`readonly` **`cursor`**`:` [`LiveCursor`](#livecursor) [¶](#livetiles-cursor){.headerlink}
: The last batch taken. A feed resumes with the batch after it.

```{rubric} Methods
```

{#livetiles-apply .member}
**`apply`**`(update:` [`LiveUpdate`](#liveupdate)`): Promise<void>` [¶](#livetiles-apply){.headerlink}
: Takes one update of the feed. Appends must come in order, each awaited before the next: one
  already taken does nothing, and one past the next fails as `invalid`, to replay from
  [`LiveTiles.cursor`](#livetiles-cursor). A publication may come at any time, and one older than the last does
  nothing. An update of another recording fails as `invalid`: open its checkpoint instead.

{#livetiles-destroy .member}
**`destroy`**`(): void` [¶](#livetiles-destroy){.headerlink}
: Stops accepting feed updates. Attached views keep drawing their pages.

(tilewriter)=

### `TileWriter`

{.signature}
`class TileWriter`

Records a feed of numbered batches of appends to a dataset's sampled fields. A field joins the
recording with its first append, or with the end of a history the store holds the rest of. Its
[`TileWriter.source()`](#tilewriter-source) draws every batch as it arrives.
In the background, each span of entries the batches complete is written to the store and
published, which frees its memory: views fetch it again when they need it. Readers elsewhere
follow the same feed with [`Tiles.live()`](#tiles-live). [`TileWriter.finish()`](#tilewriter-finish) leaves a time-tile
archive that [`Tiles`](#tiles) read.

```ts
const writer = await TileWriter.create(grid, { store });
view.sources = [await writer.source()];
for await (const patch of results) await writer.append(patch);
await writer.finish();
await writer.destroy();
```

```{rubric} Properties
```

{#tilewriter-cursor .member}
`readonly` **`cursor`**`:` [`LiveCursor`](#livecursor) [¶](#tilewriter-cursor){.headerlink}
: The last batch appended.

{#tilewriter-fields .member}
`readonly` **`fields`**`: readonly (readonly [string, string])[]` [¶](#tilewriter-fields){.headerlink}
: The fields recorded so far, as table and field pairs in the order they joined. A publication
  lists its archived entries in this order.

```{rubric} Methods
```

{#tilewriter-source .member}
**`source`**`(): Promise<`[`Tiles`](#tiles)`>` [¶](#tilewriter-source){.headerlink}
: Attaches one live rendering source shared by all views on this page. Destroying the writer
  while the source is opening rejects the call with a `destroyed` error.

{#tilewriter-create .member}
`static` **`create`**`(base:` [`Data`](#data) `|` [`Snapshot`](#snapshot) `| Uint8Array, options:` [`TileWriterOptions`](#tilewriteroptions)`): Promise<TileWriter>` [¶](#tilewriter-create){.headerlink}
: Starts a recording of the tables of `base`, which holds at least the axis and the tables'
  rows, and publishes the recording's `live.json` to the store. A sampled field joins the
  recording with its first append.

{#tilewriter-resume .member}
`static` **`resume`**`(name: string, store:` [`TileStore`](#tilestore)`, wait?:` [`Wait`](#wait)`): Promise<TileWriter>` [¶](#tilewriter-resume){.headerlink}
: Opens the recording in `store` again, as dataset `name`, from its last checkpoint, with the
  options it was created with. Append the batches after [`TileWriter.cursor`](#tilewriter-cursor) again, in
  order, before anything else. A recording whose finish began takes the batches up to where it
  ended, then only [`TileWriter.finish()`](#tilewriter-finish).

{#tilewriter-append .member}
**`append`**`(patch:` [`Patch`](#patch) `| Uint8Array): Promise<`[`LiveCursor`](#livecursor)`>` [¶](#tilewriter-append){.headerlink}
: Appends the next batch: appends of every row of sampled fields, at coordinates that do not
  decrease. A field joins the recording with its first append. A batch may instead give a
  field [`Patch.frames()`](#patch-frames), recorded or not: the end of its history, as each level's entries
  from a span boundary to its last. The store must hold the spans before them. Await each
  batch before the next.
  Resolves once the writer's views can draw it, with the accepted cursor. Keep the input
  unchanged until this call settles: writers share an allowance for copying batches into
  workers. Waits for the archive when the entries not yet archived would pass
  `maxPendingBytes`, and then fails as the archive failed.

{#tilewriter-on .member}
**`on`**`(type: 'update', listener: (update:` [`LiveUpdate`](#liveupdate)`) => void, options?:` [`LiveSelection`](#liveselection)`): () => void` [¶](#tilewriter-on){.headerlink}
: Reports each batch as readers take it, and each publication. Each listener owns its frame
  buffer. With `fields`, a listener's batches carry only those fields, from the next append: a
  reader follows them from a checkpoint of the batches before. Call it again with the same
  listener to change its fields. The next batch then carries all that is not yet archived of each
  field added, so its readers go on without opening the recording again.

{.member}
**`on`**`(type: 'error', listener: (error: Error) => void): () => void`
: Reports a storage failure. Later appends, checkpoints and finish retry it.

{#tilewriter-checkpoint .member}
**`checkpoint`**`(): Promise<`[`LiveCursor`](#livecursor)`>` [¶](#tilewriter-checkpoint){.headerlink}
: Archives what is complete, then writes a checkpoint and points `live.json` to it. Readers that
  open the recording start there, and so does [`TileWriter.resume()`](#tilewriter-resume), so a feed may forget
  the batches before the cursor it resolves with. A checkpoint of the batches and archive of the
  last one writes nothing.

{#tilewriter-finish .member}
**`finish`**`(): Promise<`[`LivePublished`](#livepublished)`>` [¶](#tilewriter-finish){.headerlink}
: Ends the recording at the last batch appended: archives every entry, the last spans partly
  full, and writes the archive's `frames.json`. Resolves with the final publication. Calling it
  again resolves with it again. `live.json` says where the recording ends before the partial
  spans are written, so a writer that resumes after a finish that failed ends there too.

{#tilewriter-destroy .member}
**`destroy`**`(): Promise<void>` [¶](#tilewriter-destroy){.headerlink}
: Stops recording and cancels queued work. Await it before removing the recording's files so
  active archive writes have settled.
  Await [`TileWriter.finish()`](#tilewriter-finish) first to leave a finalized archive.

(liveframes)=

### `LiveFrames`

{.signature}
`interface LiveFrames extends` [`LiveCursor`](#livecursor)

One batch of a recording's feed: appends of every row of its fields.

{#liveframes-kind .member}
`readonly` **`kind`**`: 'frames'` [¶](#liveframes-kind){.headerlink}
: Says the update is a batch.

{#liveframes-bytes .member}
`readonly` **`bytes`**`: Uint8Array` [¶](#liveframes-bytes){.headerlink}
: Prepared entries for all sampled levels in this batch, for the fields its listener takes. A
  reader holds the fields its last batch carried.

(livecursor)=

### `LiveCursor`

{.signature}
`interface LiveCursor`

Where a reader is in a recording's feed.

{#livecursor-recording .member}
`readonly` **`recording`**`: string` [¶](#livecursor-recording){.headerlink}
: The recording's name. Its rows never change.

{#livecursor-seq .member}
`readonly` **`seq`**`: bigint` [¶](#livecursor-seq){.headerlink}
: The last batch taken, 0 before the first. A feed resumes with the batch after it.

(livepublished)=

### `LivePublished`

{.signature}
`interface LivePublished`

Spans of a recording that its writer archived, readable from the recording's directory.

{#livepublished-kind .member}
`readonly` **`kind`**`: 'published'` [¶](#livepublished-kind){.headerlink}
: Says the update is a publication.

{#livepublished-recording .member}
**`recording`**`: string` [¶](#livepublished-recording){.headerlink}
: The recording's name.

{#livepublished-seq .member}
`readonly` **`seq`**`: bigint` [¶](#livepublished-seq){.headerlink}
: The last batch taken when these spans were written. They hold only its whole spans, so the
  entries after them stay in memory: a feed keeps the batches after a checkpoint's cursor, not
  this, for the readers that open the recording (see [`TileWriter.checkpoint()`](#tilewriter-checkpoint)).

{#livepublished-archived .member}
**`archived`**`: readonly (readonly bigint[])[]` [¶](#livepublished-archived){.headerlink}
: Per field, in the order the fields joined the recording ([`TileWriter.fields`](#tilewriter-fields)), the end
  of the entries archived at each level from 0. Level 0 counts frames, and level `k` buckets of
  `8^k` frames.

{#livepublished-final .member}
**`final`**`?: true` [¶](#livepublished-final){.headerlink}
: Set once the recording ended, and the archive holds all of it.

(liveselection)=

### `LiveSelection`

{.signature}
`interface LiveSelection`

The recorded fields an update listener takes (see [`TileWriter.on()`](#tilewriter-on)).

{#liveselection-fields .member}
**`fields`**`?: readonly (readonly [string, string])[]` [¶](#liveselection-fields){.headerlink}
: The fields, as table and field pairs. Omit for every field. A field may be named before it
  joins the recording.

(livetilesoptions)=

### `LiveTilesOptions`

{.signature}
`type LiveTilesOptions =` [`TilesOptions`](#tilesoptions) `&` [`Wait`](#wait)

Options for [`Tiles.live()`](#tiles-live). Above `maxPendingBytes`, readers evict the oldest archived
entries that no view uses. Visible entries stay in memory even above the limit.

(liveupdate)=

### `LiveUpdate`

{.signature}
`type LiveUpdate =` [`LiveFrames`](#liveframes) `|` [`LivePublished`](#livepublished)

What a recording's feed delivers.

(tilewriteroptions)=

### `TileWriterOptions`

{.signature}
`interface TileWriterOptions`

Options for [`TileWriter.create()`](#tilewriter-create).

{#tilewriteroptions-store .member}
**`store`**`:` [`TileStore`](#tilestore) [¶](#tilewriteroptions-store){.headerlink}
: The recording's directory.

{#tilewriteroptions-recording .member}
**`recording`**`?: string` [¶](#tilewriteroptions-recording){.headerlink}
: The recording's name, which its files sit under: 1 to 128 ASCII letters, digits, underscores,
  or hyphens. Defaults to a random one.

{#tilewriteroptions-chunk .member}
**`chunk`**`?: number` [¶](#tilewriteroptions-chunk){.headerlink}
: Entries per span of every field, a multiple of 8 up to 2^20. Defaults, for each field, to the
  most from 8 to 256 that keep one span of its frames under 1 MiB.

{#tilewriteroptions-maxpendingbytes .member}
**`maxPendingBytes`**`?: number` [¶](#tilewriteroptions-maxpendingbytes){.headerlink}
: Budget for unarchived entries, in bytes. Defaults to 256 MiB and persists across restarts.
  Appends wait for archiving when needed. A new field reserves one span per level and fails
  with `limit` if it cannot fit. Readers also cache archived entries within this budget and
  keep visible entries even above it.

(tilestore)=

### `TileStore`

{.signature}
`abstract class TileStore`

A recording's directory, which one writer owns. Paths are relative to it. Any object with these
three methods is a store.

```{rubric} Methods
```

{#tilestore-read .member}
`abstract` **`read`**`(path: string): Promise<`[`ByteSource`](#bytesource)`>` [¶](#tilestore-read){.headerlink}
: Reads a file.

{#tilestore-put .member}
`abstract` **`put`**`(path: string, bytes: Uint8Array): Promise<void>` [¶](#tilestore-put){.headerlink}
: Writes a file that never changes. Writing the same bytes again must succeed.

{#tilestore-publish .member}
`abstract` **`publish`**`(path: string, bytes: Uint8Array): Promise<void>` [¶](#tilestore-publish){.headerlink}
: Replaces an index at once, after every file it names is readable.

{#tilestore-opfs .member}
`static` **`opfs`**`(path: string, wait?:` [`Wait`](#wait)`): Promise<TileStore>` [¶](#tilestore-opfs){.headerlink}
: Opens directory `path` of the origin private file system (OPFS) as a store, creating it if it
  is not there. A worker writes the files, so the store also works where a page has no writable
  streams, as in Safari before 26. There an index is rewritten in place, not replaced at once.
  Opening writes a file, replaces it, and reads it back, to check that the browser keeps the
  bytes it is given. Rejects with an `unsupported` error where the browser gives no file
  system, as a private window may, or has no workers, and with an `io` error if the check fails.

  ```ts
  const store = await TileStore.opfs('runs/42');
  const writer = await TileWriter.create(grid, { store });
  ```

(data)=

### `Data`

{.signature}
`class Data extends` [`Dataset`](#dataset)

A mutable dataset. Views show changes on the next frame. Write individual edits with methods
such as `set`, or batch them with `apply`. Views and snapshots remain usable after `destroy()`.

```ts
const grid = new Data('grid').set('Bus', [1, 2], { kv: [230, 115] });
grid.set('Bus', [2], { kv: [69] }); // drawn the next frame
```

```{rubric} Constructor
```

{#data-new .member}
**`new Data`**`(name: string)` [¶](#data-new){.headerlink}
: Creates an empty dataset named `name`.

```{rubric} Methods
```

{#data-read .member}
`static` **`read`**`(source:` [`ByteSource`](#bytesource) `| object, options?: { name?: string; base?: string } &` [`Wait`](#wait)`): Promise<Data>` [¶](#data-read){.headerlink}
: Reads a dataset from `source`. Its first bytes decide the format:

  - latkit's bytes, as `toBytes()` writes them.
  - GeoJSON, plain or gzip-compressed, read in a worker. Points, line strings, and polygons
    become rows of tables `points`, `lines`, and `polygons`, with the geometry in field
    `geometry` and each property as a field.
  - A dataset document, `{"name": ..., "patch": [...]}`. Its patch is read like
    [`Patch.read()`](#patch-read).

  {#data-read-name .member}
  **`name`**`?: string` [¶](#data-read-name){.headerlink}
  : The dataset's name, overriding the name in its bytes or document. Required for GeoJSON.

  {#data-read-base .member}
  **`base`**`?: string` [¶](#data-read-base){.headerlink}
  : The URL that a document's file slices are relative to. Defaults to the document's URL.

{#data-apply .member}
**`apply`**`(patch:` [`Patch`](#patch) `| Uint8Array): this` [¶](#data-apply){.headerlink}
: Applies the patch and returns this dataset. If any change is invalid, the dataset keeps its
  previous version. The error path identifies the change, for example `patch[1].Bus.kv`.

{#data-axis .member}
**`axis`**`(name: string, unit: string): this` [¶](#data-axis){.headerlink}
: Applies [`Patch.axis()`](#patch-axis): names the axis that sampled fields are recorded over.

{#data-replace .member}
**`replace`**`(table: string, fields:` [`Fields`](#fields)`): this` [¶](#data-replace){.headerlink}
: Applies [`Patch.replace()`](#patch-replace): replaces table `table` with `fields` for rows `ids` (or `0` to
  `n - 1`).

{.member}
**`replace`**`(table: string, ids:` [`RowIds`](#rowids)`, fields?:` [`Fields`](#fields)`): this`
: Applies [`Patch.replace()`](#patch-replace): replaces table `table` with `fields` for rows `ids` (or `0` to
  `n - 1`).

{#data-set .member}
**`set`**`(table: string, fields:` [`Fields`](#fields)`): this` [¶](#data-set){.headerlink}
: Applies [`Patch.set()`](#patch-set): writes `fields` for rows `ids` (or `0` to `n - 1`) of `table`,
  adding new rows. For a numeric field updated every frame, pass a typed array.

{.member}
**`set`**`(table: string, ids:` [`RowIds`](#rowids)`, fields?:` [`Fields`](#fields)`): this`
: Applies [`Patch.set()`](#patch-set): writes `fields` for rows `ids` (or `0` to `n - 1`) of `table`,
  adding new rows. For a numeric field updated every frame, pass a typed array.

{#data-remove .member}
**`remove`**`(table: string, ids:` [`RowIds`](#rowids)`): this` [¶](#data-remove){.headerlink}
: Applies [`Patch.remove()`](#patch-remove): removes the rows of `table` with `ids`.

{#data-append .member}
**`append`**`(table: string, at: number | Float64Array | readonly number[], fields: Readonly<Record<string,` [`Values`](#values)`>>, options?: { ids?:` [`RowIds`](#rowids) `}): this` [¶](#data-append){.headerlink}
: Applies [`Patch.append()`](#patch-append): records frames of `table` at the axis coordinates `at`.

  {#data-append-ids .member}
  **`ids`**`?:` [`RowIds`](#rowids) [¶](#data-append-ids){.headerlink}
  : The rows the frames cover. Defaults to every row. Other rows keep their last values.

{#data-forget .member}
**`forget`**`(before: number): this` [¶](#data-forget){.headerlink}
: Applies [`Patch.forget()`](#patch-forget): drops every sampled field's frames before `before`.

{#data-frames .member}
**`frames`**`(table: string, field: string, run:` [`Run`](#run)`): this` [¶](#data-frames){.headerlink}
: Applies [`Patch.frames()`](#patch-frames): stores a run of a sampled field's entries, as in a time tile.

{#data-snapshot .member}
**`snapshot`**`():` [`Snapshot`](#snapshot) [¶](#data-snapshot){.headerlink}
: Returns an immutable [`Snapshot`](#snapshot) in O(1). Unchanged pages are shared across versions.

{#data-restore .member}
**`restore`**`(snapshot:` [`Snapshot`](#snapshot)`): this` [¶](#data-restore){.headerlink}
: Restores this dataset to a previous snapshot.

(dataset)=

### `Dataset`

{.signature}
`abstract class Dataset extends` [`Handle`](#handle)

Named tables of columns. A [`Data`](#data) reads its current version and a [`Snapshot`](#snapshot) reads
the version it holds, through the same methods.

```{rubric} Properties
```

{#dataset-name .member}
`readonly` **`name`**`: string` [¶](#dataset-name){.headerlink}
: The dataset's name: the `data` in its tables' JSON form `[data, table]`.

```{rubric} Methods
```

{#dataset-table .member}
**`table`**`(name: string):` [`Table`](#table) [¶](#dataset-table){.headerlink}
: Returns table `name`, for a mark to draw or a field to read.

{#dataset-describe .member}
**`describe`**`():` [`Description`](#description) [¶](#dataset-describe){.headerlink}
: Describes the tables and row counts, each field and its kind, and the axis and its span.

{#dataset-get .member}
**`get`**`(table: string, id:` [`Id`](#id)`, field: string, options?: { at?: number }):` [`Value`](#value) [¶](#dataset-get){.headerlink}
: Reads `field` of row `id` in `table`. A sampled field gives its last frame at or before
  `options.at`, or its last frame without `at`. A reference gives the referenced row's id.
  Returns `null` when the table, row, field, or value is missing.

  {#dataset-get-at .member}
  **`at`**`?: number` [¶](#dataset-get-at){.headerlink}
  : The axis coordinate to read a sampled field at.

{#dataset-query .member}
**`query`**`(query:` [`Query`](#query)`):` [`QueryResult`](#queryresult) [¶](#dataset-query){.headerlink}
: Reads a table's rows, filtered, sorted, and paged with the same expressions marks use. Sampled
  fields are read at [`query.at`](#query-at).

{#dataset-envelope .member}
**`envelope`**`(request:` [`EnvelopeRequest`](#enveloperequest)`):` [`Envelope`](#envelope) [¶](#dataset-envelope){.headerlink}
: Returns the minimum and maximum of a sampled field over equal spans of an axis range, for every
  row or for the rows in `request.ids`. Each span reads the coarsest stored levels of detail that
  fit inside it, so it costs a few reads however many frames it covers. Throws a `limit` error
  when rows times spans exceeds 2^26.

{#dataset-tobytes .member}
**`toBytes`**`(): Uint8Array` [¶](#dataset-tobytes){.headerlink}
: Returns the dataset as latkit's bytes: a patch that builds it from an empty dataset.

(snapshot)=

### `Snapshot`

{.signature}
`class Snapshot extends` [`Dataset`](#dataset)

One immutable version of a dataset, taken in O(1) by [`Data.snapshot()`](#data-snapshot). A view given a
snapshot draws that version, and keeps drawing it after the snapshot is destroyed.

(table)=

### `Table`

{.signature}
`class Table`

A table in a dataset, such as `grid.table('Bus')`. Use it in a mark or a cross-table
expression. It serializes as `[data, table]`.

```{rubric} Constructor
```

{#table-new .member}
**`new Table`**`(source:` [`Source`](#source)`, name: string)` [¶](#table-new){.headerlink}
: The table `name` in `source`.

```{rubric} Properties
```

{#table-source .member}
`readonly` **`source`**`:` [`Source`](#source) [¶](#table-source){.headerlink}
: The dataset the table belongs to.

{#table-name .member}
`readonly` **`name`**`: string` [¶](#table-name){.headerlink}
: The table's name.

```{rubric} Methods
```

{#table-tojson .member}
**`toJSON`**`(): [data: string, table: string]` [¶](#table-tojson){.headerlink}
: Returns the JSON form, `[data, table]`. `JSON.stringify` calls it.

(tiles)=

### `Tiles`

{.signature}
`class Tiles`

A dataset fetched in pieces as views need them. Each view fetches the pieces its camera and plot
window need, and views on one GPU share them. The first bytes at `url` decide the kind:

- Time tiles: a `frames.json` manifest written by `latkit tile`. A line that traces a sampled
  field fetches the detail its plot window shows. Other marks fetch the frames around the view's
  `at`, and show the frames they showed until those arrive. While a span loads, the coarser
  span that contains it shows. The manifest is
  `{ schema: "latkit.frames.1", data, url, frames: [{ table, field, chunk, levels, frames: [first, end], index }] }`. `levels[k]` lists the occupied half-open entry ranges at that level. `data` is the
  dataset without the listed fields' entries: at least the axis and the tables' rows, such as
  `new Patch().axis('time', 's').replace('Bus', ids)`. Each span at `url` holds up to `chunk` entries of one level in the binary field-span format. `url` names `{level}`
  and `{index}`, and `{field}`, the field's index in `frames`, when several fields are listed. A
  span holds every row of its table, so choose `chunk` to keep a span near 1 MiB, and give a plot
  of a few rows of a large table its own manifest of those rows. [`Tiles.live()`](#tiles-live) draws a
  recording as a [`TileWriter`](#tilewriter) writes it.
- Vector tiles: a PMTiles archive, a TileJSON document, or a `{z}/{x}/{y}` URL template. Each
  layer becomes a table of the features its marks draw: polygons for areas, lines for lines,
  points for vertices. A table named `layer:polygons`, `layer:lines`, or `layer:points` holds
  that kind regardless of the marks. Each tile that arrives appends its rows to the view's
  dataset. Rows of tiles no longer drawn are kept until they outnumber the rows drawn.

A GPU keeps what it fetched and decoded while the `Tiles` object lives, so a view that stops
drawing the tiles and starts again fetches nothing twice. Every `Tiles` on a GPU shares its
[`budget.tiles`](#budget-tiles) bytes. Past them, the pieces no view draws are dropped, least recently drawn
first. A file that fails to fetch draws nothing and is fetched again on its own: a second later,
then twice as long after each further failure, at most a minute. Each view drawing the tiles
lists the failure in its `failures` until the file arrives, so a `failures` event tells both
when it fails and when it recovers.

```{rubric} Constructor
```

{#tiles-new .member}
**`new Tiles`**`(name: string, url: string, { fetch }?:` [`TilesOptions`](#tilesoptions)`)` [¶](#tiles-new){.headerlink}
: Tiles at `url`, drawn as the dataset named `name`.

```{rubric} Properties
```

{#tiles-name .member}
`readonly` **`name`**`: string` [¶](#tiles-name){.headerlink}
: The name of the dataset the tiles are drawn as.

{#tiles-url .member}
`readonly` **`url`**`: string` [¶](#tiles-url){.headerlink}
: The tiles' URL.

```{rubric} Methods
```

{#tiles-live .member}
`static` **`live`**`(name: string, url: string, options?:` [`LiveTilesOptions`](#livetilesoptions)`): Promise<`[`LiveTiles`](#livetiles)`>` [¶](#tiles-live){.headerlink}
: Opens the recording whose `live.json` is at `url`, written by a [`TileWriter`](#tilewriter), drawn as
  the dataset named `name`. Give the batches of its feed after [`LiveTiles.cursor`](#livetiles-cursor) to
  [`LiveTiles.apply()`](#livetiles-apply), in order.

{#tiles-table .member}
**`table`**`(name: string):` [`Table`](#table) [¶](#tiles-table){.headerlink}
: Returns table `name`, such as a vector tile layer, for a mark to draw.

{#tiles-refresh .member}
**`refresh`**`(): void` [¶](#tiles-refresh){.headerlink}
: Fetches the index again, and every file that failed, without waiting for its retry. An index
  that changed starts over, and views draw what they drew until it can draw. Vector tiles always
  start over. A refresh during the index fetch fetches it once more after it lands. A recording
  opened with [`Tiles.live()`](#tiles-live) fetches again only the archived spans that failed: its new
  frames arrive by its feed.

{#tiles-describe .member}
**`describe`**`(wait?:` [`Wait`](#wait)`): Promise<`[`TilesDescription`](#tilesdescription)`>` [¶](#tiles-describe){.headerlink}
: Resolves to what the source holds, read from its index: the credit it asks to be shown, the
  zooms and area it covers, and its layers with their fields. A PMTiles archive and a TileJSON
  document say these. A URL template says only the default zooms, and time tiles say none.
  Rejects when the index can't be fetched or read.

  ```ts
  const { attribution, layers } = await tiles.describe();
  ```

(envelope)=

### `Envelope`

{.signature}
`interface Envelope`

The minimum and maximum of a sampled field for each row, over equal spans of the axis.

{#envelope-at .member}
**`at`**`: Float64Array` [¶](#envelope-at){.headerlink}
: The span boundaries on the axis: one more than the number of spans.

{#envelope-least .member}
**`least`**`: Float32Array` [¶](#envelope-least){.headerlink}
: Each row's minimum in each span, `spans` values per row, row after row. NaN for no value.

{#envelope-greatest .member}
**`greatest`**`: Float32Array` [¶](#envelope-greatest){.headerlink}
: Each row's maximum in each span, laid out like `least`.

(queryresult)=

### `QueryResult`

{.signature}
`interface QueryResult`

The rows a query returns, as columns in the forms a patch takes.

{#queryresult-table .member}
**`table`**`: string` [¶](#queryresult-table){.headerlink}
: The table read.

{#queryresult-ids .member}
**`ids`**`:` [`Id`](#id)`[]` [¶](#queryresult-ids){.headerlink}
: The ids of the rows returned, in order.

{#queryresult-fields .member}
**`fields`**`: Record<string, Float64Array |` [`Value`](#value)`[] | { reference: string; ids: (`[`Id`](#id) `| null)[] }>` [¶](#queryresult-fields){.headerlink}
: Each selected field's column, keyed by output name. Numbers come as a `Float64Array` with NaN
  for missing values. Other values come as an array with `null` for missing ones. A reference
  comes as the referenced table and, for each row, the id of the row it references.

{#queryresult-total .member}
**`total`**`: number` [¶](#queryresult-total){.headerlink}
: The number of rows that matched, before `offset` and `limit`.

(source)=

### `Source`

{.signature}
`type Source =` [`Data`](#data) `|` [`Snapshot`](#snapshot) `|` [`Tiles`](#tiles)

A dataset a view draws: the one a [`Table`](#table) belongs to, or one of the view's `sources`.

(tableinput)=

### `TableInput`

{.signature}
`type TableInput =` [`Table`](#table) `| readonly [data: string, table: string]`

A table for a mark to draw or a field to read: a [`Table`](#table), or its JSON form `[data, table]`,
where `data` names a dataset in the view's `sources`.

(tilesoptions)=

### `TilesOptions`

{.signature}
`interface TilesOptions`

How [`Tiles`](#tiles) fetch their files.

{#tilesoptions-fetch .member}
**`fetch`**`?: (url: string, range?: [start: number, end: number]) => Promise<`[`ByteSource`](#bytesource)`>` [¶](#tilesoptions-fetch){.headerlink}
: Fetches a file in place of the browser, such as with credentials or from the app's own store:
  the index at `url`, the pieces at URLs resolved against it, and bytes `[start, end)` of an
  archive. A 404 or 204 `Response` is a missing piece. A rejection with an `AbortError`, as from
  an aborted `fetch`, is no failure: the file is fetched again when next needed. latkit calls it
  after the frame that needs the file, so it may change views and datasets. Tiles at one URL with
  different `fetch` functions share nothing.

(patch)=

### `Patch`

{.signature}
`class Patch`

A list of changes to a dataset. [`Data.apply`](#data-apply) applies them in order, all or none. The patch is
written as latkit's bytes as it is built, without WebAssembly. Each method adds a change and
returns the patch.

```ts
const patch = new Patch('grid')
  .replace('Bus', [101, 102], { x: Float64Array.of(0, 10), name: ['North', 'South'] })
  .append('Bus', 0.5, { vm: Float32Array.of(1.01, 0.99) });
```

```{rubric} Constructor
```

{#patch-new .member}
**`new Patch`**`(data?: string)` [¶](#patch-new){.headerlink}
: Creates an empty patch for the dataset named `data`, or for any dataset when omitted.

```{rubric} Properties
```

{#patch-data .member}
`readonly` **`data`**`: string | undefined` [¶](#patch-data){.headerlink}
: The name of the dataset this patch is for, if any. [`Data.apply`](#data-apply) rejects it for a dataset with
  another name.

{#patch-bytelength .member}
`readonly` **`byteLength`**`: number` [¶](#patch-bytelength){.headerlink}
: The length of `toBytes()` in bytes, without copying them.

```{rubric} Methods
```

{#patch-read .member}
`static` **`read`**`(source:` [`ByteSource`](#bytesource) `| object, options?: { base?: string; limit?: number } &` [`Wait`](#wait)`): Promise<Patch>` [¶](#patch-read){.headerlink}
: Reads a patch from `source`: latkit's bytes (one frame, as `toBytes()` writes it), or JSON that
  any language can write without latkit. The JSON is a list of changes. Each change is keyed by
  its method name and holds the method's parameters by name, such as
  `{"set": {"table": "Bus", "ids": [1], "fields": {"kv": [345]}}}`. A field may be a slice of a
  binary file, `{file, dtype, offset, count}`, which is fetched right away. Bytes are read
  without WebAssembly. JSON needs it, so call `await load()` first, or this rejects with an
  `unloaded` error.

  {#patch-read-base .member}
  **`base`**`?: string` [¶](#patch-read-base){.headerlink}
  : The URL that the JSON's file slices are relative to. Defaults to the JSON's URL.

  {#patch-read-limit .member}
  **`limit`**`?: number` [¶](#patch-read-limit){.headerlink}
  : The longest frame in bytes. Defaults to 256 MiB. A longer frame fails with a `limit` error.

{#patch-stream .member}
`static` **`stream`**`(stream:` [`ReadableBytes`](#readablebytes) `| AsyncIterable<Uint8Array>, options?: { limit?: number }): AsyncGenerator<Patch>` [¶](#patch-stream){.headerlink}
: Yields each patch in `stream` as soon as its last byte arrives. The stream carries frames back
  to back, such as a response body, a file, or a socket's messages. At most one frame is
  buffered, besides the current chunk and any patches the caller keeps. Breaking out of the loop
  cancels the stream. Throws an `invalid` error if the stream ends inside a frame.

  ```ts
  for await (const patch of Patch.stream((await fetch('/feed')).body!)) data.apply(patch);
  ```

  {#patch-stream-limit .member}
  **`limit`**`?: number` [¶](#patch-stream-limit){.headerlink}
  : The longest frame in bytes, at least 12. Defaults to 256 MiB. Each frame states its length
    up front, so a longer frame fails with a `limit` error before its body is allocated.

{#patch-axis .member}
**`axis`**`(name: string, unit: string): this` [¶](#patch-axis){.headerlink}
: Sets the name and unit of the axis that sampled fields are recorded over, such as
  `axis('time', 's')`.

{#patch-replace .member}
**`replace`**`(table: string, fields:` [`Fields`](#fields)`): this` [¶](#patch-replace){.headerlink}
: Replaces table `table` with rows `ids` and `fields`, adding the table if it does not exist.
  Without ids, the rows are `0` to `n - 1`, where `n` is the length of each field's values.

{.member}
**`replace`**`(table: string, ids:` [`RowIds`](#rowids)`, fields?:` [`Fields`](#fields)`): this`
: Replaces table `table` with rows `ids` and `fields`, adding the table if it does not exist.
  Without ids, the rows are `0` to `n - 1`, where `n` is the length of each field's values.

{#patch-set .member}
**`set`**`(table: string, fields:` [`Fields`](#fields)`): this` [¶](#patch-set){.headerlink}
: Writes `fields` for rows `ids` of `table`. Rows with existing ids change, new ids add rows, and
  omitted fields keep their values. Adds the table if it does not exist. Without ids, the rows
  are `0` to `n - 1`, where `n` is the length of each field's values.

{.member}
**`set`**`(table: string, ids:` [`RowIds`](#rowids)`, fields?:` [`Fields`](#fields)`): this`
: Writes `fields` for rows `ids` of `table`. Rows with existing ids change, new ids add rows, and
  omitted fields keep their values. Adds the table if it does not exist. Without ids, the rows
  are `0` to `n - 1`, where `n` is the length of each field's values.

{#patch-remove .member}
**`remove`**`(table: string, ids:` [`RowIds`](#rowids)`): this` [¶](#patch-remove){.headerlink}
: Removes the rows of `table` with `ids`.

{#patch-append .member}
**`append`**`(table: string, at: number | Float64Array | readonly number[], fields: Readonly<Record<string,` [`Values`](#values)`>>, options?: { ids?:` [`RowIds`](#rowids) `}): this` [¶](#patch-append){.headerlink}
: Records a frame of `table` at each axis coordinate in `at`. Each field gives one value per row
  for each frame, frame by frame. A field becomes a sampled field at its first append, even of no
  frames, which declares it so views can read it before its frames arrive. Pass a batch of
  coordinates together to encode it in one operation. The input buffers can be reused as soon
  as this method returns.

  {#patch-append-ids .member}
  **`ids`**`?:` [`RowIds`](#rowids) [¶](#patch-append-ids){.headerlink}
  : The rows the frames cover. Defaults to every row. Other rows keep their last values.

{#patch-forget .member}
**`forget`**`(before: number): this` [¶](#patch-forget){.headerlink}
: Drops every sampled field's frames before axis coordinate `before`.

{#patch-frames .member}
**`frames`**`(table: string, field: string, run:` [`Run`](#run)`): this` [¶](#patch-frames){.headerlink}
: Stores a run of entries of sampled field `field` in `table`, at one level of detail. At level 0 each entry is a frame. At level `k` each
  entry is a bucket of `8^k` frames. A run that covers a level's last entry replaces the entries
  it covers, such as the last bucket while it fills. Entries past the field's last frame extend it.

{#patch-extend .member}
**`extend`**`(next: Patch): this` [¶](#patch-extend){.headerlink}
: Appends `next`'s changes to this patch, which keeps its own dataset name.

{#patch-tobytes .member}
**`toBytes`**`(): Uint8Array` [¶](#patch-tobytes){.headerlink}
: Returns a copy of the patch as latkit's bytes: one frame, naming the dataset if it has one.

(reference-function)=

### `reference()`

{.signature}
`function reference(table: string, ids:` [`RowIds`](#rowids)`):` [`Reference`](#reference)

Builds a [`Reference`](#reference) field: for each row, the id of the row it references in `table`.

(fields)=

### `Fields`

{.signature}
`type Fields = Readonly<Record<string,` [`Values`](#values) `|` [`Reference`](#reference)`>>`

A table's fields by name: values, or a [`Reference`](#reference).

(geometry)=

### `Geometry`

{.signature}
`type Geometry = readonly number[] | readonly Geometry[]`

A point `[x, y]`, or a nested list of points: a path (a list of points), parts (a list of paths,
such as a polygon's rings), or polygons (a list of parts).

(reference)=

### `Reference`

{.signature}
`interface Reference`

A reference field: for each row, a row of another table.

{#reference-reference .member}
**`reference`**`: string` [¶](#reference-reference){.headerlink}
: The table referenced.

{#reference-ids .member}
**`ids`**`:` [`RowIds`](#rowids) [¶](#reference-ids){.headerlink}
: For each row, the id of the row it references, or `null` or NaN to reference none.

(rowids)=

### `RowIds`

{.signature}
`type RowIds =` [`Ids`](#ids) `| readonly (`[`Id`](#id) `| null)[] | Uint32Array | Float64Array`

Row ids: a list of numbers or strings, `{ count }` for ids `0` to `count - 1`, or a `Uint32Array`
or `Float64Array` of numbers. In a reference, `null` or NaN names no row.

(run)=

### `Run`

{.signature}
`type Run = { first: number; at: Float64Array | readonly number[]; values: Float32Array | readonly number[] } & ({ kind: 'frames' } | { kind: 'buckets'; level: number; buckets: readonly { signature: Uint8Array; mixed: BigUint64Array }[] })`

A run for [`Patch.frames()`](#patch-frames). `first` is its absolute entry index. Frames carry one timestamp
and one value per row. Buckets carry first and last times, then all per-row minima followed by
all maxima. Each bucket has a 32-byte time signature and a bitmap of interrupted rows, with
trailing zero words omitted. NaN represents a missing value.

(values)=

### `Values`

{.signature}
`type Values = Float64Array | Float32Array | Int32Array | Uint32Array | Uint8Array | readonly (number | null)[] | readonly (boolean | null)[] | readonly (string | null)[] | readonly (`[`Geometry`](#geometry) `| null)[]`

One field's values, one per row, with `null` for a missing value. Numbers come as a typed array
or an array. A `Uint8Array` holds booleans, where nonzero is true. Booleans, strings, and
geometries also come as arrays. Values are copied when passed, so the arrays can be reused right
away.

## Expressions

(colormapcss)=

### `colormapCss()`

{.signature}
`function colormapCss(map:` [`Colormap`](#colormap)`, { direction, background, contrast }?:` [`ColormapCssOptions`](#colormapcssoptions)`): string`

Returns a CSS `linear-gradient(...)` with the colors a view draws for `map`, a catalog name or a
custom colormap. Give the view's `background` and the `contrast` of the mark's theme, and the
gradient shows the colors the mark draws. A categorical map gives one solid band per category.

(colormaps)=

### `colormaps()`

{.signature}
`function colormaps(): typeof CATALOG`

Returns the catalog's colormaps in order, each with its name, its label such as `'Red / Blue'`,
its kind, and its colors as a custom colormap takes them. Needs no WebAssembly.

(colormapcssoptions)=

### `ColormapCssOptions`

{.signature}
`interface ColormapCssOptions`

Options for [`colormapCss()`](#colormapcss).

{#colormapcssoptions-direction .member}
**`direction`**`?: string` [¶](#colormapcssoptions-direction){.headerlink}
: The CSS gradient direction. Defaults to `'to right'`.

{#colormapcssoptions-background .member}
**`background`**`?:` [`Color`](#color) [¶](#colormapcssoptions-background){.headerlink}
: The background the colors keep their contrast with. Defaults to the dark theme's.

{#colormapcssoptions-contrast .member}
**`contrast`**`?: number` [¶](#colormapcssoptions-contrast){.headerlink}
: The least contrast ratio with `background` the colors keep, as a theme's `contrast` sets it.
  Defaults to 1, which changes no color.

(units-function)=

### `units()`

{.signature}
`function units(size: number): { units: number }`

{.signature}
`function units(size:` [`ExprInput`](#exprinput)`, limits?: Omit<`[`Units`](#units)`, 'units'>):` [`Units`](#units)

A size in position units (degrees on the earth) in any space, so it scales as the view zooms.
`limits` bound its size on screen in CSS pixels: `units('$r', { atLeast: 2 })` grows with the
map and never shrinks below 2 pixels. A limit is a number, or each row's own:
`units('$r', { atMost: '$px' })` stops each row growing at its own pixels. A marker keeps its
proportions, and the limits apply to its larger side. Given only a number, the result also works
as a theme length.

(meters)=

### `meters()`

{.signature}
`function meters(length:` [`ExprInput`](#exprinput)`):` [`Expr`](#expr)

A length given in meters, in degrees of arc: the earth's unit for positions, elevations, and
sizes in `units`. A degree is 111,194.93 meters on a sphere of the earth's mean radius.

(when-function)=

### `when()`

{.signature}
`function when(condition:` [`ExprInput`](#exprinput)`):` [`When`](#when)

Starts a conditional. `when(c).then(a).when(d).then(b).otherwise(e)` takes the value of the first
case whose condition holds, else `e`. The values may be numbers, colors, or a text field and
`null`, whichever the option takes.

(symbol)=

### `symbol()`

{.signature}
`function symbol(paths: string | readonly string[], options?: { index?:` [`ExprInput`](#exprinput)`; stroke?: number | { units: number } }):` [`Marker`](#marker)

A symbol marker: each row shows `paths[index]`, SVG path data drawn in the row's color. A path's
coordinates run from -1 to 1 across the square of the marker's smaller side, x right and y down.

{#symbol-index .member}
**`index`**`?:` [`ExprInput`](#exprinput) [¶](#symbol-index){.headerlink}
: Each row's path index, from 0. Defaults to 0.

{#symbol-stroke .member}
**`stroke`**`?: number | { units: number }` [¶](#symbol-stroke){.headerlink}
: The width the path is stroked at, in CSS pixels or `units(n)`. Without it, the path is filled.

(icon)=

### `icon()`

{.signature}
`function icon(images: readonly` [`RgbaImage`](#rgbaimage)`[], index:` [`ExprInput`](#exprinput)`):` [`Marker`](#marker)

An icon marker: each row shows `images[index]`, fitted in the marker's box, with `index` counting
from 0. The pixels are copied into the marker.

(color)=

### `Color`

{.signature}
`type Color = string`

A CSS color, such as `'#ffb000'` or `'rebeccapurple'`. In an expression, a string that does not
start with `$` is a color.

(exprinput)=

### `ExprInput`

{.signature}
`type ExprInput =` [`Expr`](#expr) `|` [`ExprNode`](#exprnode)

An option's value: an [`Expr`](#expr) or its JSON form. In JSON, `null` is a missing value, a string
starting with `$` reads a field (`'$kv'` reads field `kv`), and any other string is a CSS color.
Color options take a value that computes a color.

(expr)=

### `Expr`

{.signature}
`class Expr`

A value for every row of a mark: a constant, a color, a field, view state, or arithmetic on them.
Color options take one that computes a color: a CSS color, a value mapped through a colormap, or
a conditional that chooses between colors.

```{rubric} Constructor
```

{#expr-new .member}
**`new Expr`**`(node:` [`ExprNode`](#exprnode)`)` [¶](#expr-new){.headerlink}
: Wraps an expression's JSON form. The builders cover common cases.

```{rubric} Properties
```

{#expr-node .member}
`readonly` **`node`**`:` [`ExprNode`](#exprnode) [¶](#expr-node){.headerlink}
: The expression's JSON form.

```{rubric} Methods
```

{#expr-tojson .member}
**`toJSON`**`():` [`ExprNode`](#exprnode) [¶](#expr-tojson){.headerlink}
: Returns the JSON form. `JSON.stringify` calls it.

{#expr-from .member}
**`from`**`(table:` [`TableInput`](#tableinput)`): Expr` [¶](#expr-from){.headerlink}
: Reads this expression's fields from `table`, such as `weather.table('Station')`, joined by row
  id. The view also loads that table's dataset. With [`Expr.of()`](#expr-of), each row reads the row of
  `table` that has the id its reference names, so an edge reads a recording of its buses as
  `field('va').from(run.table('Bus')).of('from')`.

{#expr-of .member}
**`of`**`(reference: string): Expr` [¶](#expr-of){.headerlink}
: Reads this expression's fields from the row that reference field `reference` of the mark's table
  names, such as `field('kv').of('from')` for an edge's first bus. Writing that row's fields
  changes every row that names it. A row whose reference names no row reads missing values.

  A table too large to draw at once is paged by its rows' own position fields. A position that
  adds a field read through a reference moves its rows without paging the table again.

{#expr-step .member}
**`step`**`(): Expr` [¶](#expr-step){.headerlink}
: Reads this expression's sampled fields at the last frame at or before the view's `at`, without
  interpolating toward the next frame.

{#expr-lag .member}
**`lag`**`(by: number): Expr` [¶](#expr-lag){.headerlink}
: Reads this expression's sampled fields `by` axis units behind the view's `at`, interpolated as
  they are there, and missing before a field's first frame. Lags add. A rate over half a second
  is `field('w').sub(field('w').lag(0.5)).div(0.5)`.

{#expr-add .member}
**`add`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-add){.headerlink}
: The sum of this value and `other`.

{#expr-sub .member}
**`sub`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-sub){.headerlink}
: This value minus `other`.

{#expr-mul .member}
**`mul`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-mul){.headerlink}
: The product of this value and `other`.

{#expr-div .member}
**`div`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-div){.headerlink}
: This value divided by `other`. Dividing by 0 gives a missing value.

{#expr-rem .member}
**`rem`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-rem){.headerlink}
: The remainder of this value divided by `other`, with the sign of `other`: `-1 rem 3` is 2.

{#expr-pow .member}
**`pow`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-pow){.headerlink}
: This value raised to the power `other`.

{#expr-brightness .member}
**`brightness`**`(factor:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-brightness){.headerlink}
: Multiplies this color's sRGB channels by the factor, clamping them and preserving alpha.

{#expr-min .member}
**`min`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-min){.headerlink}
: The smaller of this value and `other`.

{#expr-max .member}
**`max`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-max){.headerlink}
: The larger of this value and `other`.

{#expr-clamp .member}
**`clamp`**`(low:` [`ExprInput`](#exprinput)`, high:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-clamp){.headerlink}
: This value limited to the range from `low` to `high`.

{#expr-lt .member}
**`lt`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-lt){.headerlink}
: 1 where this value is less than `other`, else 0.

{#expr-le .member}
**`le`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-le){.headerlink}
: 1 where this value is at most `other`, else 0.

{#expr-gt .member}
**`gt`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-gt){.headerlink}
: 1 where this value is greater than `other`, else 0.

{#expr-ge .member}
**`ge`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-ge){.headerlink}
: 1 where this value is at least `other`, else 0.

{#expr-eq .member}
**`eq`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-eq){.headerlink}
: 1 where this value equals `other`, else 0. Colors compare too.

{#expr-ne .member}
**`ne`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-ne){.headerlink}
: 1 where this value differs from `other`, else 0. Colors compare too.

{#expr-and .member}
**`and`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-and){.headerlink}
: 1 where this value and `other` are both above 0.5, else 0.

{#expr-or .member}
**`or`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-or){.headerlink}
: 1 where this value or `other` is above 0.5, else 0.

{#expr-fallback .member}
**`fallback`**`(other:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-fallback){.headerlink}
: This value, or `other` where this value is missing. Numbers and colors both work.

{#expr-not .member}
**`not`**`(): Expr` [¶](#expr-not){.headerlink}
: 1 where this value is at most 0.5, else 0.

{#expr-neg .member}
**`neg`**`(): Expr` [¶](#expr-neg){.headerlink}
: The value negated.

{#expr-abs .member}
**`abs`**`(): Expr` [¶](#expr-abs){.headerlink}
: The absolute value.

{#expr-sqrt .member}
**`sqrt`**`(): Expr` [¶](#expr-sqrt){.headerlink}
: The square root. Negative values give a missing value.

{#expr-sin .member}
**`sin`**`(): Expr` [¶](#expr-sin){.headerlink}
: The sine of the value, an angle in radians.

{#expr-cos .member}
**`cos`**`(): Expr` [¶](#expr-cos){.headerlink}
: The cosine of the value, an angle in radians.

{#expr-floor .member}
**`floor`**`(): Expr` [¶](#expr-floor){.headerlink}
: The largest whole number at most the value.

{#expr-ln .member}
**`ln`**`(): Expr` [¶](#expr-ln){.headerlink}
: The natural logarithm. Values at most 0 give a missing value.

{#expr-exp .member}
**`exp`**`(): Expr` [¶](#expr-exp){.headerlink}
: e raised to the value.

{#expr-is .member}
**`is`**`(text: string): Expr` [¶](#expr-is){.headerlink}
: Whether a text field equals `text`, plain text read as neither a field nor a color.

{#expr-match .member}
**`match`**`(cases: readonly (readonly [value: number | string, result:` [`ExprInput`](#exprinput)`])[], otherwise?:` [`ExprInput`](#exprinput)`): Expr` [¶](#expr-match){.headerlink}
: The result of the first case this value equals, else `otherwise`, which defaults to a missing
  value: `field('kv').match([[69, 1.9], [138, 2.6]])`. A number compares as `eq` does, and a text
  as `is` does.

{#expr-contains .member}
**`contains`**`(text: string): Expr` [¶](#expr-contains){.headerlink}
: Whether a text field contains `text` (plain text), ignoring case. In a mark, the field must be
  in the mark's own table.

{#expr-colormap .member}
**`colormap`**`(map:` [`Colormap`](#colormap)`):` [`Mapped`](#mapped) [¶](#expr-colormap){.headerlink}
: Maps the value to a color through `map`, a catalog name or custom colors. The domain fits the
  values shown unless set with [`Mapped.domain()`](#mapped-domain).

{#expr-scale .member}
**`scale`**`(low: number, high: number):` [`Mapped`](#mapped) [¶](#expr-scale){.headerlink}
: Maps the value onto `[low, high]`, clamped. The domain fits the values shown unless set with
  [`Mapped.domain()`](#mapped-domain). The mapping is linear unless given a [`Mapped.exponent()`](#mapped-exponent).

(mapped)=

### `Mapped`

{.signature}
`class Mapped extends` [`Expr`](#expr)

A value mapped through a colormap or onto a range. Its input domain and its curve can be set.

```{rubric} Methods
```

{#mapped-domain .member}
**`domain`**`(low: number, high: number): Mapped` [¶](#mapped-domain){.headerlink}
: Sets fixed limits or uses `'all'` for the full range across rows and samples. The default
  fits the values shown. Marks in the same view share an `'all'` domain when they map the
  same input through the same colormap, or onto numeric ranges.

  The input can scale or offset a field with numbers or unsampled fields, including joins.
  For example, `field('v').mul(field('base'))` scales each row by its own base.

{.member}
**`domain`**`(all: 'all'): Mapped`
: Sets fixed limits or uses `'all'` for the full range across rows and samples. The default
  fits the values shown. Marks in the same view share an `'all'` domain when they map the
  same input through the same colormap, or onto numeric ranges.

  The input can scale or offset a field with numbers or unsampled fields, including joins.
  For example, `field('v').mul(field('base'))` scales each row by its own base.

{#mapped-center .member}
**`center`**`(center: number): Mapped` [¶](#mapped-center){.headerlink}
: Sets the value that maps to the middle. A domain that fits the values shown, or `'all'` of
  them, then reaches as far below the center as above it: `center(0)` keeps zero in the middle of
  a diverging colormap, whatever the values. An [`Mapped.exponent()`](#mapped-exponent) measures from the center.
  A domain given as two values stays as given.

{#mapped-exponent .member}
**`exponent`**`(exponent: number): Mapped` [¶](#mapped-exponent){.headerlink}
: Maps each value by its distance from the center, or from zero without one, raised to
  `exponent` with its sign kept. The domain's ends map the same way. `0.5` spreads small values
  apart as a square root does. It must be above 0. Defaults to 1, a linear mapping.

(field)=

### `field()`

{.signature}
`function field(name: string):` [`Expr`](#expr)

Reads field `name` of each row. In JSON it is `'$name'`, or the `{ field }` form after `from()`,
`of()`, `step()`, or `lag()`.

(selected)=

### `selected()`

{.signature}
`function selected():` [`Expr`](#expr)

Whether the row is selected.

(hovered)=

### `hovered()`

{.signature}
`function hovered():` [`Expr`](#expr)

Whether the row is hovered: under the pointer, stepped to by the keyboard, or set by [`view.hovered`](#view-hovered).

(related)=

### `related()`

{.signature}
`function related():` [`Expr`](#expr)

Whether the row is one reference from a selected or hovered row: a row it references, or one
that references it, such as a branch of a selected bus. The selected row may be one a linked view
shares.

(pointer)=

### `pointer()`

{.signature}
`function pointer():` [`Expr`](#expr)

CSS pixels from a vertex to the pointer. Vertex marks only, and not in a vertex's position.

(elapsed)=

### `elapsed()`

{.signature}
`function elapsed():` [`Expr`](#expr)

Seconds since the view was created. A mark that reads it redraws every frame.

(zoom)=

### `zoom()`

{.signature}
`function zoom():` [`Expr`](#expr)

The camera's zoom: the web mercator level on the earth, log₂ CSS pixels per unit elsewhere.

(coordinate)=

### `coordinate()`

{.signature}
`function coordinate():` [`Expr`](#expr)

The current axis coordinate. In a trace pair or a trace's continuous colormap, this reads
each sample's coordinate. Use `trace: ['voltage', coordinate()]` to put time on the y axis.

(rgbaimage)=

### `RgbaImage`

{.signature}
`interface RgbaImage`

RGBA pixels with straight alpha, rows top to bottom. A browser `ImageData` has this shape.

{#rgbaimage-width .member}
**`width`**`: number` [¶](#rgbaimage-width){.headerlink}
: The width in pixels.

{#rgbaimage-height .member}
**`height`**`: number` [¶](#rgbaimage-height){.headerlink}
: The height in pixels.

{#rgbaimage-data .member}
**`data`**`: Uint8ClampedArray` [¶](#rgbaimage-data){.headerlink}
: 4 bytes per pixel, red, green, blue, and alpha, row after row.

(when)=

### `When`

{.signature}
`class When`

A conditional's first condition. `then` gives its value.

```{rubric} Methods
```

{#when-then .member}
**`then`**`(value:` [`ExprInput`](#exprinput)`):` [`Then`](#then) [¶](#when-then){.headerlink}
: Sets the value where the condition holds.

(then)=

### `Then`

{.signature}
`class Then`

A conditional's cases so far. Add a case with `when`, or finish with `otherwise`.

```{rubric} Methods
```

{#then-when .member}
**`when`**`(condition:` [`ExprInput`](#exprinput)`):` [`Next`](#next) [¶](#then-when){.headerlink}
: Adds a case, tried when no earlier condition holds.

{#then-otherwise .member}
**`otherwise`**`(value:` [`ExprInput`](#exprinput)`):` [`Expr`](#expr) [¶](#then-otherwise){.headerlink}
: Sets the value where no condition holds, and returns the finished conditional.

(next)=

### `Next`

{.signature}
`class Next`

A conditional's next condition. `then` gives its value.

```{rubric} Methods
```

{#next-then .member}
**`then`**`(value:` [`ExprInput`](#exprinput)`):` [`Then`](#then) [¶](#next-then){.headerlink}
: Sets the value where this condition holds.

## Views

(gpu)=

### `Gpu`

{.signature}
`class Gpu extends` [`Handle`](#handle)

A WebGL2 device that views draw with. Views on one `Gpu` share its memory and draw together in
each animation frame, so linked views always show the same moment. Views use the first `Gpu`
created unless given another, and [`View.create`](#view-create) creates one if none exists. When the device is
lost, latkit requests a new one once the page is in the foreground, and moves the views, their
canvases, and the frame listeners to it. The views stay the same views: what they were asked,
their listeners, and pictures and videos drawing them carry over. Destroying a `Gpu` destroys
its views and frame listeners. Other GPUs and datasets stay usable.

```{rubric} Properties
```

{#gpu-lost .member}
`readonly` **`lost`**`: boolean` [¶](#gpu-lost){.headerlink}
: Whether the device is lost. latkit then requests a new one, so this is true only until it
  arrives, or when there is none. Also true once an internal error stopped latkit. latkit also
  gives up a device that has no memory to grow its data, and the new one gets the budget lowered
  to what the old one gave.

{#gpu-budget .member}
**`budget`**`: Required<`[`Budget`](#budget)`>` [¶](#gpu-budget){.headerlink}
: How much memory this GPU's views use, every option set: the budget set, each option it left out
  at its default, and its bytes within what the device binds, lowered to what a device gave if it
  had no memory for more. Set
  it to ask for another: each option left out takes its default. A device views move to after
  this one is lost takes the same. See [`Budget`](#budget).

{#gpu-work .member}
`readonly` **`work`**`:` [`Work`](#work) [¶](#gpu-work){.headerlink}
: Exact counts of the work this GPU has done since it was created, on every device it moved to.
  See [`Work`](#work). The same budget, device limits, and frames give the same counts, so tests and
  benchmarks can assert them.

{#gpu-resident .member}
`readonly` **`resident`**`: number` [¶](#gpu-resident){.headerlink}
: Bytes of GPU memory the views draw from: data pages and each view's per-row data.

{#gpu-held .member}
`readonly` **`held`**`: number` [¶](#gpu-held){.headerlink}
: Bytes latkit holds on the GPU: every buffer and texture it made and has not destroyed. That
  is the page pool at the size it grew to, each view's tables and render targets, screen
  records, scratch, and the text atlas. Scratch and screen records that frames stop using are
  freed after about 120 frames, so it falls as well as rises. [`Gpu.resident`](#gpu-resident) is the part
  of the pool in use.

{#gpu-uploading .member}
`readonly` **`uploading`**`: number` [¶](#gpu-uploading){.headerlink}
: Bytes waiting to upload to the GPU, across all its views.

```{rubric} Methods
```

{#gpu-create .member}
`static` **`create`**`(options?:` [`GpuOptions`](#gpuoptions)`): Promise<Gpu>` [¶](#gpu-create){.headerlink}
: Requests a WebGL2 device, with `budget` set before any view draws. Create another for views
  that should not share memory with the rest. Loading and the request wait within `signal`.
  Rejects with an `unsupported` error when the browser has no WebGL2 device.

{#gpu-shared .member}
`static` **`shared`**`(options?:` [`GpuOptions`](#gpuoptions)`): Promise<Gpu>` [¶](#gpu-shared){.headerlink}
: Resolves to the GPU that views draw with unless given another, requesting it if there is none.
  One whose device was lost resolves once it moved to a new device with its views, as they move
  on their own. Concurrent calls share one request, and an app that asks here for the
  GPU its views use needs no copy of its own to keep. Given a `budget`, sets it: ask with it
  before any view draws, since the memory for data never shrinks. Waits within `signal`, and
  rejects as [`Gpu.create()`](#gpu-create) does.

  ```ts
  const gpu = await Gpu.shared();
  gpu.on('frame', (now) => tick(now));
  ```

{#gpu-on .member}
**`on`**`(type: 'frame', listener: (now: number) => void): () => void` [¶](#gpu-on){.headerlink}
: Calls `listener` every animation frame with the frame's timestamp in milliseconds. It runs
  before the views draw, so its changes show in that frame. While any listener is registered, a
  frame runs on every animation frame. Returns a function that removes the listener.

{#gpu-lose .member}
**`lose`**`(): void` [¶](#gpu-lose){.headerlink}
: Loses the device, as a GPU reset does, so a test can check what follows: `lost` turns true,
  and latkit moves the views to a new device.

{#gpu-step .member}
**`step`**`(now: number, wait?:` [`Wait`](#wait)`): Promise<void>` [¶](#gpu-step){.headerlink}
: Draws one frame now, at `now` milliseconds on the `requestAnimationFrame` clock. It runs the
  frame listeners, then draws every canvas that needs a frame. Resolves once the GPU has finished
  the frame and its readbacks have arrived. Pipelines may still compile: a view waiting for one
  wakes when it lands. After the first call the GPU stops requesting animation frames, so a test
  or benchmark that steps every frame draws the same frames on any device.

{#gpu-done .member}
**`done`**`(wait?:` [`Wait`](#wait)`): Promise<void>` [¶](#gpu-done){.headerlink}
: Resolves once the GPU has finished the work submitted before the call, with the readbacks it
  copies, and every pipeline a view or shot requested has compiled. A frame stepped after that
  uses all of them.

{#gpu-landed .member}
**`landed`**`(wait?:` [`Wait`](#wait)`): Promise<void>` [¶](#gpu-landed){.headerlink}
: Resolves when work a view waits on arrives after this call (a readback, a pipeline compile, a
  job, a label text, or a fetch), or when a view requests a frame. A harness that steps frames
  awaits it to know when to step again.

(gpuoptions)=

### `GpuOptions`

{.signature}
`interface GpuOptions extends` [`Wait`](#wait)

Options for [`Gpu.create()`](#gpu-create) and [`Gpu.shared()`](#gpu-shared).

{#gpuoptions-budget .member}
**`budget`**`?:` [`Budget`](#budget) [¶](#gpuoptions-budget){.headerlink}
: The budget the GPU's views use, set before any of them draws. See [`Gpu.budget`](#gpu-budget).

(playhead)=

### `Playhead`

{.signature}
`class Playhead extends` [`Handle`](#handle)

Synchronizes the axis coordinate across views. Playback, dragging the playhead line, and
clicking a time plot update all attached views in the same frame.

```ts
const playhead = new Playhead({ span: [0, duration] });
monitor.playhead = map.playhead = playhead;
playhead.on('at', (at) => (slider.value = String(at)));
playhead.play(); // one axis unit per second
```

```{rubric} Constructor
```

{#playhead-new .member}
**`new Playhead`**`(options?: { at?: number; span?: readonly [number, number] | null; atEnd?:` [`AtEnd`](#atend) `})` [¶](#playhead-new){.headerlink}
: Creates a paused playhead. The default playback rate is one axis unit per second.

  {#playhead-new-at .member}
  **`at`**`?: number` [¶](#playhead-new-at){.headerlink}
  : The axis coordinate it starts at. Defaults to 0.

  {#playhead-new-span .member}
  **`span`**`?: readonly [number, number] | null` [¶](#playhead-new-span){.headerlink}
  : The coordinates it stays between. Defaults to none.

  {#playhead-new-atend .member}
  **`atEnd`**`?:` [`AtEnd`](#atend) [¶](#playhead-new-atend){.headerlink}
  : What it does at the end of its span. Defaults to `stop`.

```{rubric} Properties
```

{#playhead-at .member}
**`at`**`: number` [¶](#playhead-at){.headerlink}
: Current axis coordinate. Setting it moves every attached view.

{#playhead-rate .member}
`readonly` **`rate`**`: number` [¶](#playhead-rate){.headerlink}
: Playback rate in axis units per second, backward when negative.

{#playhead-playing .member}
`readonly` **`playing`**`: boolean` [¶](#playhead-playing){.headerlink}
: True during playback, including while waiting for a longer span with `atEnd: 'wait'`.

{#playhead-span .member}
**`span`**`: readonly [number, number] | null` [¶](#playhead-span){.headerlink}
: The coordinates it stays between, lowest first, or `null` to move anywhere.

{#playhead-atend .member}
**`atEnd`**`:` [`AtEnd`](#atend) [¶](#playhead-atend){.headerlink}
: Behavior at the end of the span in the current playback direction.

  ```ts
  // Catch up at 4x speed, then follow the newest sample.
  playhead.atEnd = 'wait';
  playhead.play(4);
  // As each batch lands:
  playhead.span = [0, last];
  ```

```{rubric} Methods
```

{#playhead-play .member}
**`play`**`(rate?: number): void` [¶](#playhead-play){.headerlink}
: Plays at `rate` axis units per second. Negative rates play backward. Zero or a nonfinite rate
  pauses playback. Each frame advances by at most 250 ms of playback time.

{#playhead-pause .member}
**`pause`**`(): void` [¶](#playhead-pause){.headerlink}
: Stops it where it is.

{#playhead-on .member}
**`on`**`(type: 'at', listener: (at: number) => void): () => void` [¶](#playhead-on){.headerlink}
: Calls `listener` with the coordinate whenever it moves: at most once per frame while it plays,
  and whenever it is set or dragged. Returns a function that stops it.

{.member}
**`on`**`(type: 'playing', listener: (playing: boolean) => void): () => void`
: Calls `listener` when playback starts or stops. Waiting at the end keeps playback active.
  Returns an unsubscribe function.

(atend)=

### `AtEnd`

{.signature}
`type AtEnd = 'stop' | 'loop' | 'wait'`

Playback behavior at the end of a span.

- `stop` pauses playback.
- `loop` wraps to the opposite end.
- `wait` follows the newest sample as the span grows. Reverse playback stops at the start.

(view)=

### `View`

{.signature}
`class View extends` [`Handle`](#handle)

A scene drawn from its datasets on a canvas and into pictures. Create one with
[`View.create()`](#view-create). The canvas passes it pointer, wheel, and key input, and a `Shot` draws it
into pictures. Destroying a view rejects its unanswered queries, and its canvas keeps the last
frame.

```ts
const grid = new Data('grid').set('Bus', [1, 2], { x: [0, 30], y: [0, 20], kv: [230, 115] });
const view = await View.create(canvas, {
  space: 'plane',
  marks: [{ vertices: grid.table('Bus'), position: ['$x', '$y'], color: field('kv').colormap('viridis') }],
});
```

```{rubric} Properties
```

{#view-gpu .member}
`readonly` **`gpu`**`:` [`Gpu`](#gpu) [¶](#view-gpu){.headerlink}
: The GPU that draws the view.

{#view-region .member}
**`region`**`:` [`Rect`](#rect) [¶](#view-region){.headerlink}
: The part of its canvas, and of pictures, that the view draws in: `[x, y, width, height]` in
  fractions, from the top left. Views on one canvas draw in the order they were created.

{#view-scene .member}
**`scene`**`:` [`Scene`](#scene) [¶](#view-scene){.headerlink}
: The scene drawn. A mark that matches one in the previous scene by kind, dataset, table, and
  name keeps its state and eases to its new options. An option that can't be read, that the scene
  can't use, or that doesn't fit the data draws as if unset, and a mark that doesn't fit draws
  nothing. Each is listed in `failures`. Assigning a scene throws if a local table is invalid
  or its space, marks, or a mark's table can't be read. The previous scene stays in place.

  A new scene draws once the pipelines its frames draw with have compiled. Until then the view
  goes on drawing, and answering for, the scene before, and fits wait for the new one. On a
  plot, a trace that replaces another shows the traces before it until its own draw whole.

  Assigning the scene the view already has changes nothing and costs one comparison of its
  text, so a scene built again from the same options can be assigned as often as it is built.

{#view-sources .member}
**`sources`**`: readonly` [`Source`](#source)`[]` [¶](#view-sources){.headerlink}
: Datasets the view draws besides those its scene uses. A source replaces a scene dataset with
  the same name. A mark whose table is written `[data, table]` draws the source named `data`. The
  view draws a [`Data`](#data) at its latest version from the frame after each change, a [`Snapshot`](#snapshot) as it
  is, and [`Tiles`](#tiles) as the pieces it needs. `Tiles` the view does not draw yet load while it goes
  on drawing the sources before, which all swap on one frame once each new `Tiles` can draw, as
  a scene waits for its shaders. A plot's traces then show what they did until the new source's
  draw whole. A mark whose dataset no longer fits it draws nothing. It is listed in `failures`,
  and the next frame emits an `error` event.

{#view-at .member}
**`at`**`: number` [¶](#view-at){.headerlink}
: The current axis coordinate. Marks interpolate between samples by default. Use `step()` to
  hold the previous sample. Setting `at` also moves the view's playhead, if it has one.

{#view-playhead .member}
**`playhead`**`:` [`Playhead`](#playhead) `| null` [¶](#view-playhead){.headerlink}
: The playhead the view follows, or `null`. The view shows the playhead's coordinate as its `at`
  from the frame it moves in, and dragging its playhead line moves the playhead.

{#view-camera .member}
**`camera`**`:` [`Camera`](#camera) [¶](#view-camera){.headerlink}
: Where the view looks. Setting it moves the camera at once, replacing a flight or a fit not yet
  applied. Fields left out keep their values, and setting only pitch and bearing keeps that fit,
  which then frames at them. Use [`View.fly()`](#view-fly) to ease. A camera of the wrong kind for the
  space, such as a plot camera on a map, is ignored.

  The camera goes where it is set. Its zoom and pan limits bind only gestures, which slow into
  them. On the earth, the space sets the limits inside the insets, as [`Earth`](#earth) describes. A fit
  narrows them as far as the scene's [`controls.reach`](#controls-reach) says: unless it says otherwise, to 3 zoom
  levels out from the box the fit framed, with the center near that box.

{#view-insets .member}
**`insets`**`:` [`Insets`](#insets) [¶](#view-insets){.headerlink}
: CSS pixels kept clear at the top, right, bottom, and left, such as where page panels cover the
  view. The camera centers and fits within the rest.

{#view-area .member}
`readonly` **`area`**`:` [`Area`](#area) [¶](#view-area){.headerlink}
: Where marks draw: inside the insets and the room that titles, legends, and a plot's axes take.
  Line up what the page shows over the data with it, such as a timeline under a plot. An `area`
  event reports each change. All zero until the view first draws.

{#view-domains .member}
`readonly` **`domains`**`: ([least: number, greatest: number] | null)[]` [¶](#view-domains){.headerlink}
: Color domains in mark order. Each entry is a fixed range, `[0, categories]`, the range of
  a plotted trace, or the full range for `'all'`. Marks with the same input and colormap share
  the full range across tables in this view. An entry is `null` for a mark without a colormap
  or a range fitted on the GPU. The `domains` event reports changes.

  ```ts
  view.on('domains', ([buses]) => (colorbar.domain = buses));
  ```

{#view-orbit .member}
**`orbit`**`: number` [¶](#view-orbit){.headerlink}
: Degrees per second the camera turns about its center on a map or plane. 0 stops it.

{#view-selection .member}
**`selection`**`: readonly` [`Rows`](#rows)`[]` [¶](#view-selection){.headerlink}
: The selected rows, one set per table. Setting it selects exactly those rows. A row stays
  selected while the data holds it, whether or not a mark here draws it, so views can share a
  selection. Selected rows glow, and rows one reference from them stay bright while the rest dim.

{#view-hovered .member}
**`hovered`**`:` [`Row`](#row) `| null` [¶](#view-hovered){.headerlink}
: The hovered row: the row under the pointer, the row keyboard navigation moved to, or the row
  set here, or `null`. A set row stays until what the pointer or keyboard hovers changes, and need
  not be one a mark here draws. Rows one reference from it draw on top, and [`related()`](#related) reads them,
  so views can share a hover. The `hovered` event tells where the pointer hit the row.

{#view-waiting .member}
`readonly` **`waiting`**`:` [`Waiting`](#waiting) [¶](#view-waiting){.headerlink}
: The kinds of pending work that kept the last frame from being complete. Empty when it was
  complete. See [`Waiting`](#waiting).

{#view-complete .member}
`readonly` **`complete`**`: boolean` [¶](#view-complete){.headerlink}
: Whether the last frame was complete, with nothing in `waiting`. False until the first frame.
  Shots wait for this.

{#view-failures .member}
`readonly` **`failures`**`: readonly` [`LatkitError`](#latkiterror)`[]` [¶](#view-failures){.headerlink}
: An error for each option that draws as if unset, and each mark that draws nothing: the scene's
  JSON can't be read there, the scene can't use it, or the data doesn't fit it, such as a missing
  field or table. Each error's `path` names the option, such as `marks[2].color`. Then an error
  for each [`Tiles`](#tiles) source drawn that could not be fetched, or whose piece the view wants
  could not be, until the fetch succeeds. The `failures` event reports changes, and a picture of
  the view draws the same.

{#view-stats .member}
`readonly` **`stats`**`:` [`Stats`](#stats) [¶](#view-stats){.headerlink}
: Counts and timings of the view's frames; see [`Stats`](#stats).

{#view-wantsframe .member}
`readonly` **`wantsFrame`**`: boolean` [¶](#view-wantsframe){.headerlink}
: Whether the view needs a frame, because it changed or work it was waiting on arrived.

```{rubric} Methods
```

{#view-create .member}
`static` **`create`**`(canvas: HTMLCanvasElement | OffscreenCanvas | null, scene:` [`Scene`](#scene)`, options?: { region?:` [`Rect`](#rect)`; camera?: Partial<`[`Camera`](#camera)`>; sources?: readonly` [`Source`](#source)`[]; playhead?:` [`Playhead`](#playhead)`; gpu?:` [`Gpu`](#gpu)`; pixelRatio?: number; interactivePixelRatio?: number } &` [`Wait`](#wait)`): Promise<View>` [¶](#view-create){.headerlink}
: Creates a view that draws `scene` on `canvas`, in `options.region`, over any views already
  there. The view loads every dataset its scene uses. Unless given a camera, it frames everything
  when it first draws. Creating the default GPU waits within `options`.

  With a `null` canvas, the view draws only when a [`Shot`](#shot) or [`Video`](#video) draws it. Its fit applies,
  and its queries answer, in that picture, so take the picture without awaiting them first.

  {#view-create-region .member}
  **`region`**`?:` [`Rect`](#rect) [¶](#view-create-region){.headerlink}
  : The part of the canvas, and of pictures, that the view draws in. Defaults to all of it.

  {#view-create-camera .member}
  **`camera`**`?: Partial<`[`Camera`](#camera)`>` [¶](#view-create-camera){.headerlink}
  : Where the view looks first. Without a center and zoom (or a plot's `x`), it frames
    everything drawn once its marks are ready, at the camera's pitch and bearing, and fetches
    no tiles before. Tiles count toward no fit.

  {#view-create-sources .member}
  **`sources`**`?: readonly` [`Source`](#source)`[]` [¶](#view-create-sources){.headerlink}
  : Datasets to draw besides those the scene uses. See [`View.sources`](#view-sources).

  {#view-create-playhead .member}
  **`playhead`**`?:` [`Playhead`](#playhead) [¶](#view-create-playhead){.headerlink}
  : The playhead the view follows. See [`View.playhead`](#view-playhead).

  {#view-create-gpu .member}
  **`gpu`**`?:` [`Gpu`](#gpu) [¶](#view-create-gpu){.headerlink}
  : The GPU that draws the view. Defaults to the first [`Gpu`](#gpu) created, creating one if needed.

  {#view-create-pixelratio .member}
  **`pixelRatio`**`?: number` [¶](#view-create-pixelratio){.headerlink}
  : Pixels per CSS pixel of an `OffscreenCanvas`. Defaults to 1. The first view on the canvas
    sets it.

  {#view-create-interactivepixelratio .member}
  **`interactivePixelRatio`**`?: number` [¶](#view-create-interactivepixelratio){.headerlink}
  : Maximum pixels per CSS pixel during camera movement on an HTML canvas.
    The first view sets it. Still frames and exports keep full resolution.

{#view-done .member}
**`done`**`(wait?:` [`Wait`](#wait)`): Promise<void>` [¶](#view-done){.headerlink}
: Resolves once a frame draws the view complete, at once if the last frame did. Rejects with an
  `unsupported` error if the browser can't build a pipeline the view needs.

{#view-fit .member}
**`fit`**`(fit?:` [`Fit`](#fit)`, wait?:` [`Wait`](#wait)`): Promise<`[`Camera`](#camera) `| null>` [¶](#view-fit){.headerlink}
: Frames what `fit` names, keeping pitch and bearing, and replaces any fit not yet applied. A
  reveal asked for while another fit is due follows that fit instead. Defaults to every row. It
  applies once the rows have their places (their data streamed, any layout placed them, and they
  eased there), a frame or two later when the GPU must measure the extent. With nothing drawn to
  frame, it frames the rows that arrive later. Marks of tiles, which draw where the camera looks,
  frame nothing. Until a view's first fit applies, it shows only its background and fetches no
  tiles. A fit frames the earth at most at zoom 16, which is also where it frames a
  single point. Resolves to the camera it framed, or to
  `null` when a camera move or another fit replaces it.

{#view-framed .member}
**`framed`**`(wait?:` [`Wait`](#wait)`): Promise<`[`Camera`](#camera) `| null>` [¶](#view-framed){.headerlink}
: Resolves once the fit due applies, to the camera it framed: a view given no camera fits once
  on its own, and shows only its background until then. Resolves to `null` when no fit is due,
  or a camera move or another fit replaces it.

{#view-fly .member}
**`fly`**`(camera: Partial<`[`Camera`](#camera)`>, seconds?: number): void` [¶](#view-fly){.headerlink}
: Eases the camera to `camera` over `seconds`, or over twice the scene's ease time without it,
  replacing a fit not yet applied. Fields left out keep their values. When motion is reduced, it
  moves at once. Like [`View.camera`](#view-camera), it goes where it is told. A camera of the wrong kind
  for the space is ignored.

{#view-screen .member}
**`screen`**`(position:` [`Position`](#position)`):` [`Point`](#point) `| null` [¶](#view-screen){.headerlink}
: Projects `position` to a point on screen with the current camera, for anchoring HTML overlays.
  Returns `null` when the position is behind the camera.

{#view-position .member}
**`position`**`(point:` [`Point`](#point)`):` [`Position`](#position) `| null` [¶](#view-position){.headerlink}
: Returns the position on the ground under screen point `point`: at elevation 0 on a plane, on
  the map or globe on the earth, and the values there on a plot. Returns `null` where the point
  looks past the ground.

{#view-screenof .member}
**`screenOf`**`(row:` [`Row`](#row)`, options?:` [`Wait`](#wait)`): Promise<`[`Point`](#point) `| null>` [¶](#view-screenof){.headerlink}
: Resolves to where `row` is on screen once a frame draws the view, or to `null` when no mark
  draws it in view.

{#view-pick .member}
**`pick`**`(point:` [`Point`](#point)`, options?: { radius?: number } &` [`Wait`](#wait)`): Promise<`[`Hit`](#hit)`[]>` [¶](#view-pick){.headerlink}
: Resolves, once a frame draws the view, to every row of a pickable mark near `point`, nearest
  first. None under a title, a legend, or a plot's axes, which clip or cover the marks.

  {#view-pick-radius .member}
  **`radius`**`?: number` [¶](#view-pick-radius){.headerlink}
  : How near, in CSS pixels. Defaults to 0.

{#view-neighbors .member}
**`neighbors`**`(row:` [`Row`](#row)`):` [`Rows`](#rows)`[]` [¶](#view-neighbors){.headerlink}
: Returns the rows connected to `row`, one set per table: a vertex's neighbors across edges and
  nets, or the vertices of an edge or net. The cost is proportional to the row's degree.

{#view-arrange .member}
**`arrange`**`(rows?:` [`Arrange`](#arrange)`, wait?:` [`Wait`](#wait)`): Promise<`[`Patch`](#patch)`[]>` [¶](#view-arrange){.headerlink}
: Lays out again the vertex rows that `rows` names, those without a position or all of them, and
  resolves to one patch per dataset. Each patch writes each row's place into its mark's position
  fields, so applying it makes the places part of the data. Marks that don't read their position
  from fields are left out.

  ```ts
  for (const patch of await view.arrange('all')) if (patch.data === grid.name) grid.apply(patch);
  ```

{#view-snapshot .member}
**`snapshot`**`(name: string):` [`Snapshot`](#snapshot) `| undefined` [¶](#view-snapshot){.headerlink}
: Returns the version of dataset `name` that the view draws, or `undefined` if it draws no
  dataset by that name. That is the latest version of a [`Data`](#data) the view has taken, the snapshot
  it was given, or the pieces of [`Tiles`](#tiles) fetched for its camera.

{#view-on .member}
**`on`**`<T extends keyof` [`ViewEvents`](#viewevents)`>(type: T, listener: (event:` [`ViewEvents`](#viewevents)`[T]) => void): () => void` [¶](#view-on){.headerlink}
: Calls `listener` with each event of `type` emitted while it is registered. Returns a function
  that removes it. Past events are not replayed. Read the current state from the property that a
  change event is named after.

(area)=

### `Area`

{.signature}
`type Area = [x: number, y: number, width: number, height: number]`

A box in CSS pixels from the view's top left corner.

(insets)=

### `Insets`

{.signature}
`type Insets = [top: number, right: number, bottom: number, left: number]`

CSS pixels kept clear at the top, right, bottom, and left.

(point)=

### `Point`

{.signature}
`type Point = [x: number, y: number]`

A point on screen, in CSS pixels from the view's top left corner.

(position)=

### `Position`

{.signature}
`type Position = [x: number, y: number, elevation: number]`

A position in the space's coordinates: x, y, and elevation. On the earth, x and y are longitude
and latitude; on a plot, the axis coordinate and the value.

(viewevents)=

### `ViewEvents`

{.signature}
`type ViewEvents = { [E in` [`ViewEvent`](#viewevent) `as E['type']]: E extends { type: 'error' } ?` [`LatkitError`](#latkiterror) `: E extends { type: 'failures' } ? readonly` [`LatkitError`](#latkiterror)`[] : E['detail'] }`

The events a view emits, mapping each type to its detail. Intents (`click`, `open`, `menu`,
`drag`, `connect`, `delete`) are emitted once each, in the order the user acted. Changes
(`hovered`, `selection`, `camera`, `at`, `area`, `waiting`, `failures`) are named after the
property that changed and carry only its latest value. An `error` event says the view can't draw, and its
detail is a [`LatkitError`](#latkiterror). Setters emit nothing, so events report only what the application
did not do itself. Views share their selection and hover through these events, and their time
through one [`Playhead`](#playhead):

```ts
for (const [from, to] of [[map, monitor], [monitor, map]]) {
  from.on('selection', ({ rows }) => (to.selection = rows));
  from.on('hovered', ({ hit }) => (to.hovered = hit?.row ?? null));
}
map.playhead = monitor.playhead = playhead;
```

(placed)=

### `Placed`

{.signature}
`type Placed =` [`View`](#view) `| { view:` [`View`](#view)`; region:` [`Rect`](#rect) `}`

A view drawn into a picture, in its own region or in `region`.

{#placed-view .member}
`readonly` **`view`**`:` [`View`](#view) [¶](#placed-view){.headerlink}
: The view drawn.

{#placed-region .member}
`readonly` **`region`**`:` [`Rect`](#rect) [¶](#placed-region){.headerlink}
: Where it draws in the picture, overriding its own region.

(rect)=

### `Rect`

{.signature}
`type Rect = readonly [x: number, y: number, width: number, height: number]`

A region `[x, y, width, height]` in fractions of a canvas or picture, from its top left.

## Pictures and video

(image)=

### `Image`

{.signature}
`class Image extends` [`Handle`](#handle)

A picture's RGBA pixels, with straight alpha, rows top to bottom.

```{rubric} Properties
```

{#image-width .member}
`readonly` **`width`**`: number` [¶](#image-width){.headerlink}
: Width in pixels.

{#image-height .member}
`readonly` **`height`**`: number` [¶](#image-height){.headerlink}
: Height in pixels.

{#image-rgba .member}
`readonly` **`rgba`**`: Uint8Array` [¶](#image-rgba){.headerlink}
: A copy of the pixels: 4 bytes per pixel, `width * height * 4` bytes in all.

```{rubric} Methods
```

{#image-encode .member}
**`encode`**`(format:` [`ImageFormat`](#imageformat)`, options?: { quality?: number } &` [`Wait`](#wait)`): Promise<Uint8Array>` [¶](#image-encode){.headerlink}
: Encodes the image as a file. PNG is lossless with alpha. JPEG drops alpha: pixels that are not
  opaque blend over black. WebP is lossless with alpha and smaller than PNG. The browser's own
  encoder writes JPEG, and PNG of an opaque image. A worker writes the rest.

  {#image-encode-quality .member}
  **`quality`**`?: number` [¶](#image-encode-quality){.headerlink}
  : JPEG quality, from 1 (smallest) to 100 (sharpest). Defaults to 90.

(shot)=

### `Shot`

{.signature}
`class Shot`

A picture of views, `size` pixels in all, with each view drawn in its region. While a shot draws
a view, the view's canvas keeps its last frame. An image draws each view's data as it was when
the picture began. `Shot.of(view)` makes a shot of what a view's canvas shows.

```ts
const png = await (await Shot.of(view, { scale: 2 }).image()).encode('png');
```

```{rubric} Constructor
```

{#shot-new .member}
**`new Shot`**`(size: readonly [number, number], options?:` [`ShotOptions`](#shotoptions) `& { views?: readonly` [`Placed`](#placed)`[] })` [¶](#shot-new){.headerlink}
: Creates a shot of `size`, `[width, height]` in pixels.

  {#shot-new-views .member}
  **`views`**`?: readonly` [`Placed`](#placed)`[]` [¶](#shot-new-views){.headerlink}
  : The views drawn, later views over earlier ones. Each draws in its own region, or in
    `region` when given as `{ view, region }`.

```{rubric} Properties
```

{#shot-size .member}
`readonly` **`size`**`: readonly [number, number]` [¶](#shot-size){.headerlink}
: The picture's size, `[width, height]` in pixels.

{#shot-options .member}
`readonly` **`options`**`:` [`ShotOptions`](#shotoptions) `& { views?: readonly` [`Placed`](#placed)`[] }` [¶](#shot-options){.headerlink}
: How the picture is taken, and in `views`, the views drawn into it.

```{rubric} Methods
```

{#shot-of .member}
`static` **`of`**`(view:` [`View`](#view)`, options?:` [`ShotOptions`](#shotoptions)`): Shot` [¶](#shot-of){.headerlink}
: Returns a shot of exactly what the canvas showing `view` shows: its views in their regions, at
  the canvas's CSS size times `options.scale` in pixels. Without a scale it is the canvas's own,
  so the picture is as sharp as the screen: twice the CSS size on a display of two pixels per
  CSS pixel. Throws an `invalid` error for a view on no canvas. Give such a shot a size with the
  constructor.

{#shot-image .member}
**`image`**`(wait?:` [`Wait`](#wait)`): Promise<`[`Image`](#image)`>` [¶](#shot-image){.headerlink}
: Draws the picture once every view is complete, as `capture` says, and resolves to the
  [`Image`](#image). Each view draws as it does on screen, its `failures` included. Rejects with the
  first `error` a view reports while drawing.

{#shot-video .member}
**`video`**`(options: { fps: number; output: WritableStream<Uint8Array>; bitrate?: number } &` [`Wait`](#wait)`):` [`Video`](#video) [¶](#shot-video){.headerlink}
: Starts a video of this shot: H.264 in MP4, written to `options.output` as frames are drawn. The
  width is rounded down to a multiple of 4 and the height to an even number, as the encoder
  requires. Canvases showing the views keep their last frame until the video finishes or aborts.
  Aborting `options.signal` aborts the video and its output. Frames have no other time limit.

  {#shot-video-fps .member}
  **`fps`**`: number` [¶](#shot-video-fps){.headerlink}
  : Frames per second.

  {#shot-video-output .member}
  **`output`**`: WritableStream<Uint8Array>` [¶](#shot-video-output){.headerlink}
  : Where the file's bytes go, locked until the video finishes or aborts.

  {#shot-video-bitrate .member}
  **`bitrate`**`?: number` [¶](#shot-video-bitrate){.headerlink}
  : Bits per second. Defaults to about 0.15 bits per pixel per frame.

(video)=

### `Video`

{.signature}
`class Video`

A video being drawn, encoded, and written. Create one with [`Shot.video()`](#shot-video). Draw frames with
[`Video.frame()`](#video-frame) followed by [`Video.finish()`](#video-finish), or use [`Video.record()`](#video-record) to do both.

```{rubric} Properties
```

{#video-time .member}
`readonly` **`time`**`: number` [¶](#video-time){.headerlink}
: The time in seconds at which the next frame shows. Still readable after the video ends.

{#video-frames .member}
`readonly` **`frames`**`: number` [¶](#video-frames){.headerlink}
: Frames recorded so far, including frames repeated because nothing moved. Still readable after
  the video ends.

```{rubric} Methods
```

{#video-prepare .member}
`static` **`prepare`**`(): Promise<void>` [¶](#video-prepare){.headerlink}
: Starts browser codec initialization while the user configures an export.
  Optional. Each recording checks its own size, frame rate and bitrate.

{#video-frame .member}
**`frame`**`(): Promise<void>` [¶](#video-frame){.headerlink}
: Draws the next frame once its views are complete, then writes its bytes, waiting on the
  output's backpressure. Calls must not overlap. A call made before the previous one resolves,
  or after `finish()`, rejects with an `invalid` error. A call after `abort()` rejects with a
  `cancelled` error. A failure aborts the video.

{#video-record .member}
**`record`**`(step: (time: number) => boolean | Promise<boolean>, onProgress?: (progress: { frames: number; time: number }) => void): Promise<void>` [¶](#video-record){.headerlink}
: Records frames until `step(time)` returns false, then finishes the video. `step` gets the next
  frame's time in seconds and can change the views before that frame is drawn. `onProgress` is
  called after each frame. An error from `step`, drawing, the output, or `onProgress` aborts the
  video and is rethrown.

{#video-finish .member}
**`finish`**`(): Promise<void>` [¶](#video-finish){.headerlink}
: Waits for the frame in progress, encodes the remaining frames, writes the end of the file, and
  closes and unlocks the output. Later calls return the same promise. Rejects with a `cancelled`
  error if the video was aborted.

{#video-abort .member}
**`abort`**`(reason?: unknown): Promise<void>` [¶](#video-abort){.headerlink}
: Cancels drawing and encoding, aborts the output with `reason`, and unlocks it once pending
  writes settle. Later calls return the same promise. After `finish()` completes, it does
  nothing.

(imageformat)=

### `ImageFormat`

{.signature}
`type ImageFormat = 'png' | 'jpeg' | 'webp'`

An image file format for [`Image.encode()`](#image-encode).

(shotoptions)=

### `ShotOptions`

{.signature}
`interface ShotOptions`

Options for a [`Shot`](#shot).

{#shotoptions-scale .member}
**`scale`**`?: number` [¶](#shotoptions-scale){.headerlink}
: Pixels per CSS pixel. Defaults to 1. Views lay out at `size / scale` CSS pixels, so 2 draws the
  same layout twice as sharp.

{#shotoptions-transparent .member}
**`transparent`**`?: boolean` [¶](#shotoptions-transparent){.headerlink}
: Leaves the background transparent where the theme's background color would be.

{#shotoptions-capture .member}
**`capture`**`?: 'still' | 'now'` [¶](#shotoptions-capture){.headerlink}
: When the picture is taken. `'still'`, the default, waits until every view is complete and
  still: transitions, camera flights, and tile fades run until they finish. `'now'` waits only
  until every view is complete, and freezes anything moving where it is.

{#shotoptions-elapsed .member}
**`elapsed`**`?: number` [¶](#shotoptions-elapsed){.headerlink}
: The time in seconds that [`elapsed()`](#elapsed) expressions and flowing comets show in a still picture.
  Defaults to the view's clock.
