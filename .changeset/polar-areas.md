---
'latkit': patch
---

Areas that reach a pole fill where they lie.

- Changed: a ring closed along a pole, as Natural Earth closes Antarctica from 180 to -180, keeps its longitudes. On a flat map it used to draw as a band past the map's right edge.
- Changed: a ring that circles a pole with no points on it is closed along that pole, and fills its cap. It used to fill nothing.
