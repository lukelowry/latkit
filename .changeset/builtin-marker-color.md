---
'latkit': minor
---

Removed the custom WGSL marker and shade APIs and the `latkit/wgsl` asset. Use built-in markers or an RGBA icon for a custom image. Color expressions now accept `brightness(factor)` in Rust and JavaScript to scale sRGB channels while preserving alpha.
