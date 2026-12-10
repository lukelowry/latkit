---
'latkit': minor
---

A live plot draws every batch whole, with the playhead on the newest sample.

- Changed: a plot of a live recording draws each batch whole in the frame it lands, at every level of detail and past its window, so no frame draws less than the writer holds. A view appends each batch to the spans it draws, where it planned them all again before.
- Changed: a reader past `maxPendingBytes` releases only archived entries no view draws, earliest first. The entries views draw stay, so a reader can hold more than `maxPendingBytes` by what they draw.
- Changed: a view draws its backdrop and guides once their pipelines compile, and each mark joins, whole, once its own do. Every mark waited for the slowest before.
- Changed: with `atEnd: 'wait'`, a playhead playing forward waits on the end of its span, still playing, and moves to each new end as the span grows, so it sits on the newest sample. It played on toward each new end at its rate before.
- Removed: `playhead.live` (Rust: `Playhead::set_live`). Start a playhead at the end of its span with `atEnd: 'wait'`, play it, and set `span` as each batch lands.
