---
'latkit': minor
---

A trace draws each row at its own scale and offset, a field joins a recording with the end of its history, and a plot never shows less while it changes.

Added

- `trace` takes a field times a value plus a value, where each value is a number or an expression that does not read the field. `trace: field('vm').sub(field('nominal'))` draws each row's change from its own reference. A write to `nominal` moves the traces at once, and no frames.
- A batch of a recording may give a field `frames`: the end of its history, as each level's entries from a span boundary to its last. The store holds the spans before them, and views fetch those as they fetch any archived span. A field joins that way without appending its history, and frames given to a recorded field move it past the frames between.

Changed

- A plot shows the traces it had until those replacing them draw whole: across a new scene, a new source, a dataset on its way, and time tiles still loading. `view.complete` and `view.done()` cover each of these waits.
- A plot shows the value range it had until its traces are measured again, after a fit and after a camera that gives up its value range. A fit that found the camera already in place left the range at 0 to 1.
- A recording parses the coordinates in its indexes to the values written, so a reader takes every head a writer sends.
- A publication that names fewer archived entries than a field holds leaves the field as it is.
