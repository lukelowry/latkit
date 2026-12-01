---
'latkit': minor
---

A plot follows the coordinate it shows: its range trails, grows, pages, or centers on the playhead, and its marks can stop there.

- Added: `follow` on a plot camera, `'trail'`, `'grow'`, `'page'`, or `'center'`: how the x range follows the view's axis coordinate as a playhead moves it. A page sets no camera per frame, and a range that follows a live playhead moves at an even pace however the data arrives. Zooming keeps following at the new width, panning along x stops it, and following emits no `camera` event. Rust: `Follow`, `Camera::following`.
- Added: `ahead` on a plot. With `false`, marks draw only up to the view's axis coordinate, so a playhead that crosses the plot draws them in from the left, and rows past it cannot be hovered or picked.
- Rust: `Camera::Plot` and `Plot` gained a field, so build a `Plot` from its default.
