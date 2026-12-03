/** Loading latkit's WebAssembly. */

import init, * as bindings from '../pkg/latkit.js';
import { encoder } from './encoder.js';
import { asset, loaded, stop, thrown, waited, type Wait } from './internal.js';
import { compiled, jobs } from './jobs.js';
import { translator } from './wgsl.js';

interface Configured {
  wasm?: string | WebAssembly.Module;
  jobs?: string | WebAssembly.Module;
  wgsl?: string | WebAssembly.Module;
  worker?: string | (() => Worker);
}

let configured: Configured | undefined;
let loading: Promise<void> | undefined;

/** @internal Starts a worker, as view jobs do, with the jobs module to give it. */
export let recordingWorker:
  (() => Promise<{ worker: Worker; module: WebAssembly.Module }>) | undefined;

/** The GPU device requested while loading, kept until the first `Gpu.create()` takes it. */
let first: Promise<bindings.Gpu> | undefined;

/**
 * Loads WebAssembly once per page and requests a WebGL2 device if a browser canvas is available.
 * Concurrent calls share the load. Later calls can omit options or repeat the original values.
 * Conflicting options and failed loads reject with an `io` error. Failed loads can be retried.
 *
 * Assets default to the bundled files. When passing a `wasm` URL, also supply `jobs` from the
 * same package version and, if workers are available, `worker`. Missing assets reject with an
 * `invalid` error.
 *
 * A call waits as long as the assets take, or until `options.signal` aborts, when it rejects with
 * a `timeout` or `cancelled` error as other waits do. The load itself goes on, shared with every
 * other call, so a later call finds it done.
 *
 * ```ts
 * await load({ signal: AbortSignal.timeout(10_000) });
 * ```
 */
export function load(
  options: {
    /**
     * The URL of this version's `latkit/wasm` asset, or that asset compiled. It carries the
     * shaders, translated for WebGL2 when the package was built. Defaults to the bundled asset.
     */
    wasm?: string | URL | WebAssembly.Module;
    /**
     * The URL of this version's `latkit/jobs` asset, the WebAssembly that does the work views and
     * datasets hand to workers, or that asset compiled. A page loads it the first time it has
     * such work. Defaults to the bundled asset.
     */
    jobs?: string | URL | WebAssembly.Module;
    /**
     * The URL of this version's `latkit/wgsl` asset, the WebAssembly that translates custom
     * markers' WGSL, or that asset compiled. A page loads it the first time it draws a custom
     * marker. Defaults to the bundled asset.
     */
    wgsl?: string | URL | WebAssembly.Module;
    /**
     * The URL of this version's standalone `latkit/worker` asset, which runs the jobs module, or
     * a function that creates a worker running it. A browser starts workers only from the page's
     * origin, so the page fetches a worker on another origin, such as a CDN or a webview's
     * resources, and starts it from a blob. Defaults to the bundled worker.
     */
    worker?: string | URL | (() => Worker);
  } & Wait = {},
): Promise<void> {
  // Store a URL as text, so the caller cannot change the configuration while it loads.
  const text = <T>(value: T | URL) => (value instanceof URL ? value.href : value);
  const asked: Configured = {
    wasm: text(options.wasm),
    jobs: text(options.jobs),
    wgsl: text(options.wgsl),
    worker: text(options.worker),
  };
  if (typeof asked.wasm === 'string') {
    // Where no worker can start, jobs run on this thread and need only their module.
    const set = typeof Worker === 'function' ? (['jobs', 'worker'] as const) : (['jobs'] as const);
    const missing = set.find((asset) => asked[asset] === undefined);
    if (missing)
      return Promise.reject(
        thrown({
          code: 'invalid',
          steps: [missing],
          reason: `load() was given the URL of wasm, so it takes ${missing} from the same version too`,
        }),
      );
  }
  if (loading) {
    const differs = (Object.keys(asked) as (keyof Configured)[]).some(
      (key) => asked[key] !== undefined && asked[key] !== configured?.[key],
    );
    if (differs)
      return Promise.reject(
        thrown({ code: 'io', message: 'latkit is already loading or loaded with other options' }),
      );
    return within(loading, options);
  }
  configured = asked;
  loading = initialize(configured).catch((cause: unknown) => {
    configured = undefined;
    loading = undefined;
    throw thrown({ code: 'io', message: 'could not load latkit', cause });
  });
  return within(loading, options);
}

/** The shared load, for one caller: as it is, or bounded by the caller's signal. */
function within(shared: Promise<void>, { signal }: Wait): Promise<void> {
  return signal ? waited(shared, { signal }, 'loading latkit') : shared;
}

/**
 * Instantiates the bindings, installs the jobs, the WGSL translator, and the video encoder where
 * the browser has one. The jobs module and its workers load when there is a first job. A worker
 * on another origin is fetched meanwhile. Where a browser canvas is available, including workers,
 * the first GPU device is then requested.
 */
async function initialize(options: Configured) {
  const instantiated = init(
    options.wasm === undefined ? undefined : { module_or_path: options.wasm },
  );
  const worker =
    typeof options.worker === 'function'
      ? Promise.resolve(options.worker)
      : typeof Worker === 'function'
        ? workerAt(options.worker ?? new URL('./worker.js', import.meta.url).href)
        : undefined;
  await instantiated;
  bindings.onStop(stop);
  bindings.setTranslator(translator(options.wgsl));
  const module = compiled(
    options.jobs ?? new URL('../pkg/latkit_jobs_bg.wasm', import.meta.url).href,
  );
  const create = await worker;
  bindings.setJobs(jobs(module, create));
  recordingWorker = create && (async () => ({ module: await module(), worker: create() }));
  if (typeof VideoEncoder === 'function') bindings.setEncoder(encoder);
  loaded(bindings);
  if (typeof OffscreenCanvas === 'function' || typeof document !== 'undefined') {
    const device = bindings.Gpu.create();
    device.catch(() => {});
    first = device;
  }
}

/**
 * Creates workers running the worker bundle at `url`. A browser starts workers only from the
 * page's origin, so the page fetches a bundle on another origin and starts it from a blob. If that
 * fetch fails, or its server goes silent, each job fails with an `io` error.
 */
async function workerAt(url: string): Promise<() => Worker> {
  const page = globalThis.location?.href;
  const href = new URL(url, page).href;
  if (page === undefined || new URL(href).origin === new URL(page).origin)
    return () => new Worker(href);
  try {
    const response = await asset(href);
    const script = URL.createObjectURL(
      new Blob([await response.arrayBuffer()], { type: 'text/javascript' }),
    );
    return () => new Worker(script);
  } catch (cause) {
    const error = thrown({
      code: 'io',
      message: `could not load latkit's worker from ${href}`,
      cause,
    });
    return () => {
      throw error;
    };
  }
}

/**
 * @internal Returns the device requested while loading, once. Later calls return `undefined`, and
 * `Gpu.create()` requests a new device.
 */
export function firstDevice(): Promise<bindings.Gpu> | undefined {
  const device = first;
  first = undefined;
  return device;
}
