---
'latkit': minor
---

Budgets set only the options they name, legends match the colors marks draw, and pages hear when a view first frames its data and when a playhead stops.

- Changed: setting `gpu.budget` changes only the options it names. Each option left out takes its default, where before it had to name `bytes` and `uploadPerFrame`. The getter returns every option as the `Gpu` uses it, with `bytes` lowered when a device had no memory for more, and the device views move to after a loss keeps both.
- Added: `Gpu.create({ budget })` and `Gpu.shared({ budget })` set the budget before any view draws. They take `signal` as before.
- Changed: `colormapCss(map, { direction, background, contrast })` draws a colormap in the colors a view with that background and `contrast` draws it, so a legend matches the marks. `direction` moved into the options.
- Added: `view.framed()` resolves to the camera once the fit due applies, as when a view given no camera first frames its data.
- Added: `playhead.on('playing', listener)` hears a playhead start and stop, as when it reaches the end of its span. Events a listener causes, such as a seek, reach every listener after the one it hears.
- Fixed: a playhead listener keeps hearing it when the page drops the function `on` returns. It stopped once the browser collected garbage.
- Fixed: a view, playhead, or frame listener that throws leaves the listeners after it called, and its error reaches the page's error handlers. The error was lost, and the rest missed the event.
- Fixed: `Gpu.shared()` while the device is lost resolves once the GPU moved to a new device with its views. It made a second GPU, so views made meanwhile drew apart from the others.
- Added: `latkit/schema.json`, the JSON Schema of scenes and the other inputs. A scene file validates against `latkit/schema.json#/$defs/Scene`.
- Rust: `Budget` options are `Option<u64>`, `Gpu::adopt_budget` carries a budget to another `Gpu`, `Colormap::legible` is public, and `Playhead::on` hears a `PlayheadEvent`.
