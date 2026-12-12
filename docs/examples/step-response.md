# Setpoint and response

```{image} ../images/step-response.png
:alt: The dashed command steps from 40 to 80 MW and then down to 55 MW. The solid output approaches each new value gradually.
:class: picture
```

The command changes at 3 s and 14 s. The output follows with a two-second time constant. Both traces use the same time axis. Step interpolation holds the command between changes.

[Start the lab](index.md#try-the-browser-examples) and [open the scene](http://127.0.0.1:5370/#scenes/steps). To reproduce the image, run

```sh
node docs/gallery/render.ts step-response
```

```{literalinclude} ../../npm/lab/src/gallery/step-response.ts
:language: typescript
```
