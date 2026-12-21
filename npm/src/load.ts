/** Loading latkit's WebAssembly. */

import init, * as bindings from '../pkg/latkit.js';
import { encoder } from './encoder.js';
import { asset, loaded, sharedLoad, stop, thrown, waited, type Wait } from './internal.js';
import { compiled, jobs, WORKERS } from './jobs.js';

interface Configured {
  wasm?: string | WebAssembly.Module;
  jobs?: string | WebAssembly.Module;
  worker?: string | (() => Worker);
}

let configured: Configured | undefined;
let loading: Promise<void> | undefined;
let rendererInstantiated = false;
/** The context a rendering load made, until the first device takes its canvas. */
let made: WebGL2RenderingContext | undefined;

/** The jobs assets shared by writers and views, also usable before the renderer is loaded. */
let runtime: ReturnType<typeof jobsRuntime> | undefined;
function jobsRuntime(options: Configured) {
  const module = compiled(
    options.jobs ?? new URL('../pkg/latkit_jobs_bg.wasm', import.meta.url).href,
  );
  const worker = sharedLoad(() => prepareWorker(options.worker));
  /** The workers that run views' jobs. */
  const pool = sharedLoad(async () => jobs(module, await worker()));
  const ready = sharedLoad(async () => {
    await Promise.all([module(), worker()]);
  });
  return { module, worker, pool, ready };
}

/** @internal The jobs runtime, initialized independently of the renderer. */
export function recordingRuntime() {
  configured ??= {};
  return (runtime ??= jobsRuntime(configured));
}

/**
 * Loads the rendering bindings once per page. While the WebAssembly loads, it makes the WebGL2
 * context of the first GPU, which opens sooner for it. Concurrent calls share the load. Later calls can omit options or repeat the original values.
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
    /** Set to false to load only the jobs module for recording from a serialized base. It makes
     * no WebGL2 context. A later call with rendering enabled can supply the renderer's
     * WebAssembly asset. */
    rendering?: boolean;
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
     * The URL of this version's standalone `latkit/worker` asset, which runs the jobs module, or
     * a function that creates a worker running it. A browser starts workers only from the page's
     * origin, so the page fetches a worker on another origin, such as a CDN or a webview's
     * resources, and starts it from a blob. Defaults to the bundled worker.
     */
    worker?: string | URL | (() => Worker);
    /**
     * Set to start the workers that run views' jobs now, so a view made soon after finds them
     * running. Defaults to starting each worker when a job first needs one. The call does not wait
     * for them. Workers stop 30 seconds after their last job, and each call with this set starts
     * the stopped ones again.
     */
    workers?: boolean;
  } & Wait = {},
): Promise<void> {
  // Store a URL as text, so the caller cannot change the configuration while it loads.
  const text = <T>(value: T | URL) => (value instanceof URL ? value.href : value);
  const asked: Configured = {
    wasm: text(options.wasm),
    jobs: text(options.jobs),
    worker: text(options.worker),
  };
  const differs = (Object.keys(asked) as (keyof Configured)[]).some((key) => {
    const fixed = !!loading || (key === 'wasm' ? rendererInstantiated : !!runtime);
    return (
      asked[key] !== undefined &&
      (fixed || configured?.[key] !== undefined) &&
      asked[key] !== configured?.[key]
    );
  });
  if (differs)
    return Promise.reject(
      thrown({ code: 'io', message: 'latkit is already loading or loaded with other options' }),
    );
  const next = {
    wasm: asked.wasm ?? configured?.wasm,
    jobs: asked.jobs ?? configured?.jobs,
    worker: asked.worker ?? configured?.worker,
  };
  if (typeof next.wasm === 'string') {
    const set = typeof Worker === 'function' ? (['jobs', 'worker'] as const) : (['jobs'] as const);
    const missing = set.find((asset) => next[asset] === undefined);
    if (missing)
      return Promise.reject(
        thrown({
          code: 'invalid',
          steps: [missing],
          reason: `load() was given the URL of wasm, so it takes ${missing} from the same version too`,
        }),
      );
  }
  configured = next;
  // A worker that cannot start fails the load, or the job that needs it.
  if (options.workers)
    recordingRuntime()
      .pool()
      .then(
        (pool) => pool.start(WORKERS),
        () => {},
      );
  if (options.rendering === false) return within(recordingRuntime().ready(), options);
  if (loading) return within(loading, options);
  loading = initialize(configured).catch((cause: unknown) => {
    if (!rendererInstantiated)
      configured = runtime ? { jobs: configured?.jobs, worker: configured?.worker } : undefined;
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
 * Instantiates the bindings, installs the jobs and the video encoder where
 * the browser has one. The jobs module loads when there is a first job, and its workers start
 * then unless the page started them ahead. A worker on another origin is fetched meanwhile.
 */
async function initialize(options: Configured) {
  const instantiated = init(
    options.wasm === undefined ? undefined : { module_or_path: options.wasm },
  );
  // The WebAssembly streams and compiles off this thread, so the context is made meanwhile.
  made ??= context();
  await instantiated;
  // wasm-bindgen keeps this instance even if the subsequent worker download fails.
  rendererInstantiated = true;
  bindings.onStop(stop);
  const { run } = await recordingRuntime().pool();
  bindings.setJobs(run, WORKERS);
  if (typeof VideoEncoder === 'function') bindings.setEncoder(encoder);
  loaded(bindings);
}

/**
 * A WebGL2 context for the first device, where an `OffscreenCanvas` makes one. Its options are
 * those the device checks: `OPTIONS` in `crates/latkit/src/gpu/browser.rs`, which says why.
 */
function context(): WebGL2RenderingContext | undefined {
  try {
    const context = new OffscreenCanvas(1, 1).getContext('webgl2', {
      alpha: false,
      antialias: false,
      depth: false,
      stencil: false,
      preserveDrawingBuffer: true,
      powerPreference: 'high-performance',
    });
    return context ?? undefined;
  } catch {
    return undefined;
  }
}

/**
 * @internal The canvas of the context a rendering load made, for the first device, which takes
 * it. None once taken, where the browser made none, or when the context was lost meanwhile.
 */
export function surface(): OffscreenCanvas | undefined {
  const context = made;
  made = undefined;
  return context && !context.isContextLost() ? (context.canvas as OffscreenCanvas) : undefined;
}

/**
 * Prepares a factory for the configured worker. A browser starts workers only from the
 * page's origin, so the page fetches a bundle on another origin and starts it from a blob. If that
 * fetch fails, preparation rejects with an `io` error and a later call can retry.
 */
async function prepareWorker(source: Configured['worker']): Promise<(() => Worker) | undefined> {
  if (typeof source === 'function') return source;
  if (typeof Worker !== 'function') return undefined;
  const url = source ?? new URL('./worker.js', import.meta.url).href;
  try {
    const page = globalThis.location;
    const scriptURL = new URL(url, page?.href);
    if (!page || scriptURL.origin === page.origin) return () => new Worker(scriptURL);
    const response = await asset(scriptURL.href);
    const script = URL.createObjectURL(
      new Blob([await response.arrayBuffer()], { type: 'text/javascript' }),
    );
    return () => new Worker(script);
  } catch (cause) {
    throw thrown({
      code: 'io',
      message: `could not load latkit's worker from ${url}`,
      cause,
    });
  }
}
