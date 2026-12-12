# Contributing

## Repository

| Part                              | What it is                                                         |
| --------------------------------- | ------------------------------------------------------------------ |
| [`latkit`](crates/latkit)         | The Rust library: data, expressions, scenes, views, and video      |
| [`latkit-js`](crates/latkit-js)   | The WebAssembly bindings the npm package wraps                     |
| [npm `latkit`](npm)               | The library in the browser, with types for every scene             |
| [`latkit-cli`](crates/latkit-cli) | Pictures and video of scenes, from JSON or binary data             |
| [Latkit Lab](npm/lab)             | Interactive scenes, checks, benchmarks and the local browser gate  |
| [Benchmark](benchmark)            | Every scenario at a few sizes, checked against committed baselines |
| [Docs](docs)                      | The site on [Read the Docs](https://latkit.readthedocs.io)         |
| [Gallery](docs/gallery)           | The documentation's pictures, each drawn by latkit                 |
| [`xtask`](xtask)                  | Repository tasks, run as `cargo xtask <task>`                      |

The `@latkit/*` TypeScript packages, a lighter alternative without WebAssembly, are maintained on
the [`npm/js`](https://github.com/lukelowry/latkit/tree/npm/js) branch.

## Develop

You need Rust (pinned in `rust-toolchain.toml`), Node.js 24, pnpm 10.30, and uv for the docs.

```sh
pnpm install
cargo xtask examples --open   # the lab at http://127.0.0.1:5370
cargo xtask check             # format, lint, tests and the local browser gate
cargo xtask bench --quick     # every benchmark scenario once, at its smallest size
```

The core crate has two public integration test targets. Add adapter-free scene, schema and
validation cases to `crates/latkit/tests/contracts`. Add drawing and interaction cases to
`crates/latkit/tests/renderer`, using its shared `common` module. A call to `step`, `frame`, or `settle` returns the GPU target.
Call `.pixels()` when an assertion inspects the rendered image. Each test target can run on its own.

```sh
cargo test -p latkit --test contracts
cargo test -p latkit --test renderer -- --test-threads=1
```

The workspace tests run serially with a graphics adapter. `cargo xtask check` runs them once.
The native CLI job tests the host, contracts, and CLI commands that run without an adapter. On Windows,
the software H.264 encoder is required. Run the optional hardware encoder test on a machine
with that encoder using `cargo test -p latkit --features native --lib the_hardware_encoder -- --ignored`.

## Documentation

The site builds with Python from checked-in files. Regenerate the reference after editing API comments or schemas.

```sh
uv run --project docs --group docs sphinx-build -W -b html docs target/docs   # the site
LATKIT_BLESS=1 cargo test -p latkit-cli --bin latkit cli_reference_matches_help    # docs/reference/cli.json
LATKIT_BLESS=1 cargo test --workspace --test contracts schema::  # schema, colormaps, and themes
node npm/build.mjs schema                             # regenerate the npm types
node npm/build.mjs compile npm                        # rebuild declarations, page modules, and worker
node npm/docs.mjs                                    # regenerate the three reference pages
cargo build --locked -p latkit-cli --profile cli
node docs/gallery/render.ts [name...]                # the pictures, drawn by the latkit CLI
node benchmark/docs.ts                               # the performance table, from a baseline
```

Edit JavaScript API comments in `npm/src`, scene and result descriptions in Rust, and CLI help
in `crates/latkit-cli/src/args.rs`. The reference generator reads public package exports and
groups them by module. The schema types have their own topic order.

Drawing the pictures also needs the npm package, built with `cargo xtask wasm`.

## Browser performance checks

The local gate compiles each pipeline in Chrome with an 800 ms limit. It launches a fresh browser
per scene with the shader cache disabled. A blank page measures the display rate before navigation.
Each scene has 1,000 ms from navigation to its first frame, including visible traces for the two
monitors. A slow start or consecutive missed frames gets one cold retry.

The gate also checks input and PNG downloads. Console errors, first-use pipeline compilation and
missing downloads fail immediately. SwiftShader checks compilation and monitor rendering without
GPU timing limits.

latkit requests pipelines before drawing and polls
[`KHR_parallel_shader_compile`](https://registry.khronos.org/webgl/extensions/KHR_parallel_shader_compile/)
where available. Without the extension, checking link status can block. Built-in shaders are
translated to GLSL by the Wasm build. Local `cargo xtask browser` and `cargo xtask check` also
generate `shader-gate.json.gz` with complete reference programs for the browser checks. Native builds
emit the WGSL declarations their pipelines use.
See the [benchmark notes](benchmark/README.md) for workloads and thresholds.

[Releasing](RELEASING.md) covers versions and publishing.
