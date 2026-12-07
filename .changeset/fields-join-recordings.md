---
'latkit': minor
---

A field joins a live recording with its first append, and each field has its own span size.

Added

- `TileWriter.fields` lists the fields recorded so far, in the order a publication lists them.
- `writer.on('update', listener, { fields })` called again with the same listener changes its fields. The next batch carries all that is not yet archived of each field added, so readers of the feed go on from their cursors.

Changed

- A recording takes any sampled field of its tables. In Rust, `Recording::new(base, chunk, limit)` takes no field list, and `chunk` is an `Option`.
- In Rust, `RecordingHead::publish` and `Tiles::publish` list archived ends by field file and return whether the publication was taken whole. One of a batch yet to be installed returns false: offer it again after each batch.
- `chunk` defaults, for each field, to the most entries from 8 to 256 that keep one span of its frames under 1 MiB. A field reserves one span of every level within `maxPendingBytes` when it joins, and the append of a field that finds no room fails as `limit`.
- A live reader holds the fields its feed's batches carry. Prepared batches start with `LR04`, and a field comes with its name and every entry not yet archived in the batch it joins with.
- `frames.json` gives `chunk` for each listed field, and `live.json` lists each field with its `chunk`. To keep time tiles written before this release, move the manifest's `chunk` into each entry of `frames`. Recordings still being written do not open: start them again.

Removed

- `TileWriterOptions.fields`. Append the fields to record.
- The `fields` option of `Tiles.live`. A reader takes the fields its updates carry.
- In Rust, `RecordingHead::selected` and `Tiles::publishable`.
