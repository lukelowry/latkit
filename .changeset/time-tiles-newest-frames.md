---
'latkit': patch
---

A plot of time tiles draws a history's last frames, and draws again only what a span changes.

- Fixed: the frames past the last whole bucket of a history's coarsest level draw once their spans arrive. They could stay blank.
- Changed: time tiles draw again only the columns a span reaches as it arrives or leaves.
