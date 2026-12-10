---
'latkit': patch
---

Networks of ten million vertices load and draw.

- Changed: `Data.apply` and `Patch::from_bytes` read a frame of any length, into at most eight times its length of storage. Frames past 256 MiB used to fail as over the limit. `Patch::stream` still reads within `DecodeLimits`.
- Changed: the jobs worker is built for speed, so paged tables of a million rows and more land about a third sooner. It downloads as 298 KB with brotli.
- Changed: paged tables arrive from the worker ranked, and the view reads them in one copy, with no work per row. Building them takes less time and memory.
- Changed: each frame writes only the bytes of the marks' uniforms that changed, about a seventh of what a pan wrote.
