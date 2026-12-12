# Build a terrain mesh

```{image} ../images/terrain.png
:alt: Ridged mountains of 112,000 lit triangles, from deep teal valleys to pale summits, seen from above at an angle
:class: picture
```

A wire mesh connects the mountain grid. Each edge blends the colors of its endpoints.

```sh
node docs/gallery/render.ts terrain
```

```{literalinclude} ../../npm/lab/src/gallery/terrain.ts
:language: typescript
```
