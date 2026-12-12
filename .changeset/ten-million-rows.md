---
'latkit': patch
---

Large networks load with less CPU work and fewer copies.

- `Data.apply` and `Patch::from_bytes` accept frames larger than 256 MiB. Decoding a complete frame allows up to eight times its byte length. `Patch::stream` still uses `DecodeLimits`.
- The jobs worker ranks paged tables before transfer. Views load the result in one copy.
- Each frame uploads only the uniform bytes that changed.
