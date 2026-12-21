# Export images and video

A [`Shot`](reference/api.md#shot) draws one or more views into an image of the requested
size, even if the views have no canvas. Use `Shot.of(view)` to capture a canvas at its current
size and pixel ratio. Set `scale` to override the pixel ratio.

```ts
const shot = new Shot([3840, 2160], { scale: 2, views: [view] }); // 1920 by 1080 CSS pixels
const image = await shot.image(); // once the view is complete and still
const png = await image.encode('png'); // or 'jpeg' with { quality }, or 'webp'
image.destroy();
```

## Video

`shot.video({ fps, output })` streams fragmented H.264 MP4 to a `WritableStream`. The file ends
with an index of its fragments (`mfra`), which gives players the video's length and where to seek. The browser needs a WebCodecs
H.264 encoder. Use 1 to 240 fps. Width rounds down to a multiple of four
and height to an even number.

`record(step)` calls `step(time)` before each frame and finishes when it returns `false`.
Frame `n` starts at `n / fps` seconds. Unchanged frames extend the previous sample without
another draw or encode.

```ts
const file = await (await showSaveFilePicker()).createWritable();
const video = new Shot([1920, 1080], { views: [view] }).video({ fps: 60, output: file });
await video.record((time) => {
  if (time >= 10) return false;
  view.at = time;
  return true;
});
```

For manual control, await each `video.frame()` before starting the next. Await `video.finish()`
to flush the encoder and close the stream, or `video.abort()` to cancel. For native export, see
[Render a recording](cli.md#render-a-recording).
