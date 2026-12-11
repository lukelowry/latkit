---
'latkit': minor
---

Vector tiles already drawn stay drawn.

- Changed: switching an earth view between `mercator` and `globe` compiles, decodes, and fades nothing. Earth pipelines read the projection each frame, and every area and path on the earth, from a dataset or a tile, is shaped once for both: points added every 2° of longitude and latitude, and areas cut along that grid. A flat map draws long segments slightly curved, and large areas there take more memory: 30,000 polygons of 33 points take 44 MB on the GPU, where they took 24 MB.
- Changed: a tile is decoded once for every table the views draw from it. A mark of another table of tiles already drawn decodes the tile again only for that table, and the rows drawn keep their order and do not fade in again.
- Changed: a view without a camera fetches no tiles before its first fit, and tiles count toward no fit. A view of tiles alone draws at its default camera.
