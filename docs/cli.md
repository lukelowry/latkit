# Render from the command line

From the repository root, render the [Hawaiʻi one-line](examples/hawaii.md) from its checked-in scene and drawing data.

```sh
cargo install latkit-cli
latkit validate npm/lab/src/gallery/hawaii/scene.json -d npm/lab/src/gallery/hawaii/data.json
latkit render npm/lab/src/gallery/hawaii/scene.json -d npm/lab/src/gallery/hawaii/data.json --camera npm/lab/src/gallery/hawaii/camera.json --size 3804x1842 --scale 2 -o hawaii.png
```

## Render a recording

The [WECC240 example](examples/wecc.md) puts a map and two traces in one frame. With Python 3.10+ and the CLI installed, render a still at 1.12 s. The case and recording are included.

```sh
python crates/latkit-cli/examples/wecc240-fault/render.py --preview --at 1.12 --output target/wecc
```

On Windows, render the first two seconds of playback at 60 fps. The script writes `target/wecc/animation.mp4`. Omit `--limit 120` for the full recording.

```sh
python crates/latkit-cli/examples/wecc240-fault/render.py --limit 120 --output target/wecc
```

Run the script with `--prepare-only` to inspect its scenes, frame file and CLI command. The [CLI reference](reference/cli.md) lists individual flags.

## Frames

`--frames` reads JSON Lines. Without `--span`, line `n` sets output frame `n` at `n / fps`
seconds, starting at zero. With [`--span`](#spans), each line must specify `at`.

```json
{
  "at": 1.3,
  "patch": {
    "grid": [
      {
        "append": {
          "at": 1.3,
          "table": "Bus",
          "fields": {
            "df": { "file": "df.f32", "dtype": "f32le", "offset": 280000, "count": 70000 }
          }
        }
      },
      { "forget": { "before": 1.3 } }
    ]
  },
  "fly": { "center": [-90, 35], "zoom": 4, "pitch": 40, "bearing": 0 }
}
```

| Key      | Changes                                                                        |
| -------- | ------------------------------------------------------------------------------ |
| `at`     | the axis coordinate every view shows                                           |
| `patch`  | patches by dataset name, applied in order, in latkit's JSON                    |
| `camera` | where views look, set at once; `fly` eases there over twice the scene's `ease` |
| `fit`    | what views frame                                                               |
| `insets` | CSS pixels each view keeps clear                                               |
| `orbit`  | degrees per second a map or plane turns                                        |

`camera`, `fly`, and `fit` accept a shared value or one per view. Use `null` to leave a view
unchanged. A camera or flight cancels a pending fit. Set `"ease": 0` for exact frame changes.

## Spans

`--span FROM,TO` plays an axis interval at `--rate` units per second (default 1). A video or image
sequence without `--frames` plays the datasets' span.

List `at` values in nondecreasing order. The CLI reads the frame descriptions to plan camera
flights, then loads referenced data a few frames ahead. Each change applies when playback reaches
its coordinate. The camera flies between consecutive `camera` settings.

```text
{"at": 0.6, "camera": {"center": [-92, 36.5], "zoom": 5.09, "pitch": 48, "bearing": -10}}
{"at": 1, "patch": {"grid": [{"set": {"table": "Branch", "ids": ["b1"], "fields": {"open": [true]}}}]}}
{"at": 10, "camera": {"center": [-92, 36.5], "zoom": 5.09, "pitch": 48, "bearing": 20}}
```

## Outputs

| Output                   | Writes                                              |
| ------------------------ | --------------------------------------------------- |
| `.png`, `.jpg`, `.webp`  | one picture; JPEG at `--quality`                    |
| `frame-%04d.png`         | one image per frame                                 |
| `.rgba`, `--format rgba` | straight-alpha RGBA, frames back to back            |
| `.y4m`                   | YUV4MPEG2, 4:2:0 BT.709, for any encoder            |
| `.mp4`                   | H.264 in fragmented MP4 from the platform's encoder |

Stills wait for motion to settle. Set `--elapsed` to choose the time for animated effects.
`--deadline` limits each picture or video frame to 30 seconds by default.

MP4 uses Windows Media Foundation. On other systems, pipe Y4M to an encoder. Both formats
round width down to a multiple of four and height down to an even number. MP4 extends the
previous sample when nothing changes. Other formats repeat the frame. Files are replaced only
after a successful write.

## Diagnostics

Exit codes are 0 for success, 1 for failure, and 2 for a usage error. Errors print as
`latkit: SOURCE: message`, where `SOURCE` is the input file at fault. For invalid input, the
message starts with the path to the invalid part, such as `frames[3].patch.grid[0].Bus.x`. When an
output cannot be written, the message names it. `--diagnostics json` writes one JSON object per
line to stderr, `{ type, detail }`. The `type` is `progress` after each frame, `stats` when done,
`rows` after a query, with the `rows` it wrote and the `total` that passed its filter, or `error`
with its `code`, `message`, `path`, and `source`. An error also has its `reason`, the message
without the path, and its `steps`, the path as a list such as `["frames", 3, "patch"]`. A usage
error is an `error` too, with code `invalid` and the argument at fault as its path, such as
`--size`.

An option that would change nothing is a usage error: `--quality` without a JPEG output,
`--bitrate` without an MP4 output, and `--rate` without a span.
