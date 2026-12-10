---
'latkit': minor
---

A plot's playhead line drags, and a click moves it.

- Changed: on a plot that shows an axis coordinate, a `primary` drag that starts on the playhead line moves the line, and a click elsewhere moves it there, each reported as an `'at'` event. Any other drag takes its input's action, so a plot pans by default.
- Removed: the `'scrub'` gesture action (Rust: `Action::Scrub`). Delete bindings such as `{ primary: 'scrub' }`.
