---
'latkit': patch
---

`view.pick()` and box selection now return empty results when no mark accepts picks. `view.screenOf()` returns `null` for an undrawn row. These queries no longer stall the view.
