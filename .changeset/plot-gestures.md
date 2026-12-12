---
'latkit': minor
---

On time plots, drag the playhead line or click the plot to set the coordinate. Both actions emit `at`. Other drags follow the configured binding and pan by default.

Removed the `'scrub'` action and Rust's `Action::Scrub`. Delete bindings such as `{ primary: 'scrub' }`.
