---
'latkit': minor
---

Live recording readers now install frames prepared by the writer. Upgrade producers and readers together when exchanging live updates.

- Use `await writer.source()` to attach a local view. An archive-only writer can start with a serialized base and load a custom jobs module with `await load({ rendering: false, jobs })`.
- `await writer.append(patch)` now returns the accepted cursor. Forward frames and durable publications from `writer.on('update', listener)`. This replaces forwarding the append result and listening for `'published'`.
- To stream selected fields, pass the same `{ fields }` to `writer.on('update', listener, options)` and `Tiles.live(name, url, options)`. Writers share memory allowances for staged input, archive writes, and recovery journals. Keep each input buffer unchanged until its append settles.
- Indexed time tiles record timestamp bounds and whole-field color ranges. Marks using `.from()` fetch the raw tiles around the cursor for the fields they read. This fixes joined colors across tile boundaries and at the last frame.
