---
'latkit': minor
---

Live plots draw complete batches as they arrive. Each view extends its existing spans and draws each mark as soon as its pipelines are ready.

- Readers keep archived entries in use by a view, even above `maxPendingBytes`. They evict the oldest unused entries first.
- A forward playhead with `atEnd: 'wait'` follows the newest sample once it reaches the end of its span.
- Removed `playhead.live` and Rust's `Playhead::set_live`. Start at the end of the span, set `atEnd: 'wait'`, call `play()`, and update `span` after each batch.
