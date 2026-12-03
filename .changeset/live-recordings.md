---
'latkit': minor
---

A `TileWriter` records a live feed: its views draw each batch as it arrives, and each span the batches complete is archived in the background, which frees its memory.

- Added: `TileWriter.create(base, { fields, store })`. `append(patch)` resolves once views can draw the batch, with the numbered batch for readers elsewhere. It waits for the archive only past `maxPendingBytes`. `on('published')` announces archived spans, and `on('error')` archiving that failed, which the next append tries again. `checkpoint()` writes a checkpoint new readers open, and `finish()` writes the `frames.json` of the whole recording.
- Added: `TileWriter.resume(name, store)` opens a recording again from its last checkpoint, with the `maxPendingBytes` it was created with. A recording whose `finish()` began ends where it began.
- Added: `Tiles.live(name, url)` opens a recording's `live.json` elsewhere, and its `apply(update)` takes the feed's batches and publications.
- Added: in Rust, `Recording`, and `Tiles::live`.
- Changed: `tiles.refresh()` on time tiles starts over when the index changed, and otherwise fetches again only the files that failed. An archive that grows as it is recorded is read with `Tiles.live`: refreshing a `frames.json` that grew fetches every span again.
- Removed: `new TileWriter(base)`, its `apply` and `flush`, and in Rust `TileWriter`. Record with `TileWriter.create`, or write a whole dataset with `Snapshot::to_tiles` or `latkit tile`.
