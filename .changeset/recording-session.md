---
'latkit': minor
---

Rust decides what a live recording's writer stores and publishes. `TileWriter` behaves as before.

- Added: `RecordingSession`, a recording beside the `live.json` its store holds. `run(command, input)` answers the files to put, the documents to publish, then the next `live.json`, in that order. `RecordingCommand::Adopt` tells it the store holds that index.
- Added: `LiveIndex`, `LiveCheckpoint`, `LiveCoverage`, and `LiveField`, the contents of `live.json`, and `LiveTaker`, what one listener takes of a batch.
- Changed: `Recording::open` and `RecordingHead::open` take the dataset's bytes, a `LiveIndex`, and an optional `LiveCheckpoint`.
- Changed: `RecordingHead::checkpoint(data)` returns a `LiveCheckpoint`. It replaces `frontier()`.
- Changed: `RecordingHead::fields()` returns the fields as `LiveField`s. It replaces `fields_json()`.
- Removed: `RecordingHead::ends_json`.
