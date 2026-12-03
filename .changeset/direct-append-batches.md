---
'latkit': minor
---

`Patch.append` and `Data.append` accept a `Float64Array` of axis coordinates, including subarrays. Each call encodes one batch directly into the patch. Pass frames together to write one operation and reuse the input buffers as soon as the call returns. Existing recordings remain readable.
