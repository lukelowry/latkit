# Latkit Lab

Interactive examples, checks and benchmarks for the local Latkit package.

## Run

Use Node 24 and pnpm 10. Build Latkit once with `cargo xtask wasm` from the repository root. Then run these commands in `npm/lab`.

```sh
pnpm install --frozen-lockfile
pnpm dev
```

Open [127.0.0.1:5370](http://127.0.0.1:5370/). The lab has its own lockfile and links to Latkit in the parent directory.

For native renders, set `LATKIT_CLI` to a matching executable before starting the server. By default it runs `latkit` from PATH. In PowerShell, use `$env:LATKIT_CLI = (Resolve-Path ../../target/cli/latkit.exe).Path` for a local CLI build. Inputs live in `server/fixtures/`. Generated files stay in `node_modules/.cache/latkit-lab/`.

## Explore

- **Scenes** — Press `/` to search, `K` to play or pause, `F` to fit, `Home` to reset and `X` to export. Copy the URL to share settings.
- **Checks** — Run API assertions or check scene readiness, renderer errors and blank captures. Check visual details and gestures manually.
- **Benchmarks** — Start small. Keep the tab visible and compare at the same viewport and zoom. Shots measures moving and held video. Shader and encoder caches affect repeat runs.
- **API** — Search the linked package’s declarations, schema and colormaps.

Use a browser with WebGL2. MP4 needs WebCodecs and live archives need origin-private storage. The states and OpenStreetMap layers fetch remote data. All preset checks use local fixtures.

## Extend

Add a page in `src/pages` and register it in `src/library.ts`. Start with `layout.ts`. The shell handles controls, playback and view disposal. Release page-owned data when the context signal aborts.

Run `pnpm check` for types or `pnpm build` followed by `pnpm preview` for the production bundle. The local server supplies vector tiles and CLI commands.
