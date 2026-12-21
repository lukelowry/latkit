# Latkit Lab

Run from the repository root with Node 24 and pnpm 10.

```sh
pnpm install --frozen-lockfile
cargo xtask examples --open
```

The [lab](http://127.0.0.1:5370/) uses the local WebAssembly build. For native exports, run `cargo build --locked -p latkit-cli --profile cli` or set `LATKIT_CLI` to a matching executable before starting the server.

## Explore

- **Scenes** — Press `/` to search, `K` to play or pause, `F` to fit, `Home` to reset and `X` to export. Share settings by copying the URL.
- **Checks** — Run API assertions and check scenes for renderer errors or blank frames.
- **Benchmarks** — Start small. Keep the tab visible and use the same zoom and viewport. Use **Shots** for moving and held video.
- **CLI** — Run fixed commands against `server/fixtures`. Results stay in `node_modules/.cache/latkit-lab`.
- **API** — Search package declarations, the schema and colormaps.

Use a browser with WebGL2. MP4 requires WebCodecs. Live archives use origin-private storage. The states and OpenStreetMap layers fetch remote data.

## Develop

Add a page in `src/pages` and register it in `src/library.ts`. Start with `layout.ts`. The shell handles controls, playback and view disposal. Release page-owned data when the context signal aborts.

The [docs renderer](gallery) imports scenes from `src/gallery`. The [benchmark runner](bench) uses the same workloads as the lab in `src/bench`. Run `cargo xtask browser` for the local browser gate.

From this folder, use `pnpm dev` to reuse a WebAssembly build, `pnpm build` and `pnpm preview` to check the bundle, or `pnpm history` to regenerate the recorded day.
