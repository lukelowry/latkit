---
'latkit': minor
---

Marks read more per row, and a view that seeks keeps drawing while frames load.

Added

- `units(size, { atLeast, atMost })` takes an expression for each limit, so each row stops at its own pixels.
- `flow` takes `{ speed, width, length }` (`Flow` in Rust) to give each row's comets their own head width and tail length. They default to the theme's `flow.width` and `flow.length`.
- `Expr.lag(by)` reads a sampled field that far behind the view's `at`. A rate is `field('w').sub(field('w').lag(0.5)).div(0.5)`.
- `field(name).from(table).of(reference)` reads a recorded field of the row a reference names, so an edge reads a recording of its buses.
- A scale and a colormap take `center` and `exponent`. `center(0)` keeps zero in the middle of a fitted domain, and `exponent(0.5)` spreads small values apart.
- `Playhead.atEnd` is `'stop'`, `'loop'`, or `'wait'`. With `'wait'`, a playhead at a rate rests at a growing end and plays on as it grows.

Changed

- A view whose `at` moves to frames its tiles have yet to fetch draws the frames it showed until they land. Every field then changes in one frame, and `fallback` draws only where nothing is recorded. `View.waiting` reports the wait.
- A view that plays through time tiles fetches the next span ahead, and a seek in a long recording asks for the span its index places it in with the first request.
- A fetch for a span the view moved on from gives its place to one the view wants now.
- A live recording's reader keeps the entries a publication archives while they fit within `maxPendingBytes`, and releases the earliest first. A view that seeks back, was hidden, or opens later reads them without fetching.
- A comet covers its stroke out to half a pixel past its edge, and its tail keeps the head's width and fades. A comet in the ground's color cuts its stroke cleanly.

Removed

- `Playhead.loop`. Use `atEnd: 'loop'`.
- The rim of the ground's color ahead of a comet that contrasts little with its stroke.
