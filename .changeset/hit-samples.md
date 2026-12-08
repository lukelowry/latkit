---
'latkit': minor
---

A hit on a trace gives the coordinate and values at the hit.

- Changed: `hit.sample.at` and `hit.sample.value` are the axis coordinate and the value the line draws at the hit itself, between the samples on either side. They were those of the frame nearest it, which `sample.frame` still gives. Where a line of `[x, y]` crosses itself, each branch gives its own coordinate.
- Added: `hit.sample.across`, the value a line of `[x, y]` draws across the plot at the hit.
- Changed: where a hover or a pick lies within more than one row or segment, the one whose middle it lies nearest comes first. The row drawn last came first, and along a trace, the later segment, so a hit near a joint gave the joint's frame.
