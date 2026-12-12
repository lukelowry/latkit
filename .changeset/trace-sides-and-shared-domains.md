---
'latkit': minor
---

Use `coordinate()` on either side of `trace: [x, y]` to plot a sampled field against its axis coordinate. For example, `trace: ['voltage', coordinate()]` puts time on the vertical axis.

- `domain('all')` shares one range across marks in a view that use the same input and colormap, including marks from different tables.
- Parametric trace hits include `sample.across` even when x arrives after y.
- A trace and its color wait for the first sample of a shared field. At lower detail, a second field colors each bucket from its minimum to its maximum.
