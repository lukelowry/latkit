---
'latkit': patch
---

`gpu.resident` counts only the memory that views still draw from. Memory a frame frees no longer counts until another frame begins.
