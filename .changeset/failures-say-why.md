---
'latkit': minor
---

A failure says where and why on every surface, and input that used to stop the page fails instead.

- Added: `LatkitError.reason` and `LatkitError.steps`: why it failed, and its path as steps, such as `['marks', 2, 'color']`. A thrown error, a view's `failures`, and the command line's JSON diagnostics carry both. A name with a dot or of digits stays one step. Rust: `Error::reason`, and `Path` and `Step` serialize.
- Added: `load()` takes a `signal`, which bounds how long that call waits.
- Added: `Gpu.shared()`: the GPU views draw with unless given another, requested once however many ask.
- Changed: every `invalid` error has a `path` and `steps`, with no steps and the path `input` for the input whole, and its message is the path, then the reason.
- Changed: a job that fails says why. GeoJSON that cannot be read rejects with the `invalid` error and path Rust reports. A vector tile that is not one reports an `invalid` error at `z/x/y`, once, and draws nothing.
- Changed: jobs loaded from another version of the package fail with an `unsupported` error that names both versions. They returned nothing, and nothing drew.
- Changed: an invalid scene throws with the path its failures have, `marks[2].color`, where it had `scene.marks[2].color`. A view's regions that do not fit report `region`, where they said `layout`.
- Changed: a signal that has aborted rejects a call whether or not what it waits for is ready. `load()` and `Gpu.shared()` resolved once latkit was loaded.
- Changed: `Data.read` reads its source while latkit loads.
- Changed: `Shot.of(view)` without a `scale` draws at the canvas's pixels per CSS pixel. It drew at 1. Pass `scale: 1` for a picture of the CSS size.
- Changed: with `--diagnostics json`, the command line reports a usage error as an `error` line like any other failure, `invalid` at its flag or at the argument it lacks, and still exits with 2. `query` reports `{ "type": "rows", "detail": { rows, total } }`.
- Changed: `--quality` without a JPEG output and `--bitrate` without an MP4 output are usage errors, in `render` and in a `validate` that names its format. They were ignored.
- Fixed: a mark whose options keep more values for each row than a row holds fails at the mark. It stopped latkit.
- Fixed: a WebGL2 context lost before the browser's event no longer stops latkit. The loss is reported as the loss, and the views move to a new device.
- Fixed: coordinates that are not degrees, as when a file in metres is drawn on the earth, are drawn as given. On the globe they ran a line out of memory and held a worker on an area, and far enough out a label never ended.
- Fixed: a fetch whose server is silent for 30 seconds, before its answer or within the body, fails and is tried again. It held one of a tile source's eight fetches for good. The jobs module and a worker on another origin load under the same limit.
- Fixed: a server that ignores byte ranges is read only as far as the range asked for, and only the range is kept. Past 64 MiB it fails with an `io` error. The file was read whole for every tile.
- Fixed: the frame in which a table first draws in pages no longer compiles a pipeline on the spot, which held that frame back. The pass compiles behind the first frame's pipelines.
- Rust: `Job::run` returns a `Result`. A host that runs jobs elsewhere returns `Job::answer`'s bytes and resolves the job with `Job::answered`. `ImageFormat::JPEG_QUALITY` is the quality every surface writes unless told another.
