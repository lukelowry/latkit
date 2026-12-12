# Draw nested contours

```{image} ../images/tides.png
:alt: One hundred and ten closed contours swelling outward, from deep blue at the center to warm sand at the rim
:class: picture
```

Each closed contour has a different color. The ripples shift phase from one contour to the next.

```sh
node docs/gallery/render.ts tides
```

```{literalinclude} ../../npm/lab/src/gallery/tides.ts
:language: typescript
```
