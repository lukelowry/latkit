---
'latkit': minor
---

A mark takes a `theme`: the scene's, with options changed for that mark alone.

- Added: `theme` on every mark. In JSON its options change the scene's theme, or the base theme they name. It takes the groups marks read: `vertex`, `edge`, `line`, `area`, `text`, `focus`, `flow`, `dash`, `missing`, and `contrast`. `{ areas: 'land', theme: { focus: { dim: 1 } } }` keeps a map's land at full opacity while rows elsewhere are selected. A group that applies to the whole view (`background`, `grid`, `padding`, `earth`, or `plot`) on a mark is left out and listed in the view's `failures`. A theme a mark can't read leaves it the scene's, as a scene's leaves the default.
- Changed: focus glows and dimming, comets, parallel edges, dashes, and label halos follow each mark's theme, where the scene's theme set them for every mark.
- Rust: `Vertices::theme`, `Edges::theme`, `Lines::theme`, and `Areas::theme` take a whole `Theme`.
