---
'latkit': minor
---

A `TileWriter` records a live feed: its views draw each batch as it arrives, and each span the batches complete is archived in the background, which frees its memory.

- Added: `TileWriter.create(base, { fields, store })`. `append(patch)` resolves once views can draw the batch, with its accepted cursor. It waits for the archive only past `maxPendingBytes`. `on('update')` delivers prepared frames and durable publications, and `on('error')` archiving that failed, which the next append tries again. `checkpoint()` writes a checkpoint new readers open, and `finish()` writes the `frames.json` of the whole recording.
- Added: `TileWriter.resume(name, store)` opens a recording again from its last checkpoint, with the `maxPendingBytes` it was created with. A recording whose `finish()` began ends where it began.
- Added: `Tiles.live(name, url)` opens a recording's `live.json` elsewhere, and its `apply(update)` takes the feed's batches and publications.
- Added: `writer.on('update', listener, { fields })` and `Tiles.live(name, url, { fields })` share a field selection. Prepared frame packets carry archive field IDs. Producers and readers of a live feed must upgrade together.
- Changed: indexed time tiles store bounded timestamp directories and whole-field color ranges. A point read through `.from()` fetches the raw tiles around its cursor and skips unused indexed fields.
- Added: archive-only producers can initialize a custom jobs module with `load({ rendering: false, jobs })`.
- Added: `await writer.source()` attaches a shared live source. An archive-only writer can open a serialized base and load only jobs Wasm. Rust writers return an append receipt for native page sharing or feed encoding.
- Changed: `tiles.refresh()` on time tiles starts over when the index changed, and otherwise fetches again only the files that failed. An archive that grows as it is recorded is read with `Tiles.live`: refreshing a `frames.json` that grew fetches every span again.
- Removed: `new TileWriter(base)`, its `apply` and `flush`, and in Rust `TileWriter`. Record with `TileWriter.create`, or write a whole dataset with `Snapshot::to_tiles` or `latkit tile`.
