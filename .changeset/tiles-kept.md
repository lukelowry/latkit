---
'latkit': minor
---

Vector tiles already drawn stay drawn.

- Changed: switching an earth view between `mercator` and `globe` compiles, decodes, and fades nothing. Earth pipelines read the projection each frame, and a tile is shaped once for both: its points added along 2° of longitude and latitude, so a flat map draws long segments slightly curved.
- Changed: a tile is decoded once for every table the views draw from it. A mark of another table of tiles already drawn decodes the tile again only for that table, and the rows drawn keep their order and do not fade in again.
- Changed: a view without a camera fetches no tiles before its first fit, and tiles count toward no fit. A view of tiles alone draws at its default camera.
