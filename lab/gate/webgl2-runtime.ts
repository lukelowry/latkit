/** Exercises the public package on real WebGL2: unequal canvases, exact hits, exports, prompt
 * waits, loss, and a store in the origin private file system. Use `--webkit` or `--firefox` to
 * check another browser. */
import path from 'node:path';
import type { Gpu, LatkitError, View } from 'latkit';
import { deadline, engineOf, errorsOf, launch, serve, STEP } from './browser.ts';

declare global {
  interface Window {
    webglContexts: WebGL2RenderingContext[];
    verification: { gpu: Gpu; views: View[] };
  }
}

const root = path.resolve(import.meta.dirname, '..');
const server = await serve(5234, 'WebGL2 runtime verification');
const chrome = await launch(
  ['--disable-webgpu'],
  process.argv.includes('--software') || undefined,
  engineOf(process.argv),
);
try {
  const page = await chrome.browser.newPage({ viewport: { width: 900, height: 700 } });
  const errors = errorsOf(page);
  await page.route('**/__webgl2_verify', (route) =>
    route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><title>WebGL2 verification</title><body></body>',
    }),
  );
  await page.addInitScript((html) => {
    Object.defineProperty(navigator, 'gpu', { value: undefined });
    window.webglContexts = [];
    // WebKit on Windows has no OffscreenCanvas.
    const prototypes: (HTMLCanvasElement | OffscreenCanvas)[] = [HTMLCanvasElement.prototype];
    if (typeof OffscreenCanvas === 'function') prototypes.push(OffscreenCanvas.prototype);
    for (const prototype of prototypes) {
      const original = prototype.getContext;
      Object.defineProperty(prototype, 'getContext', {
        value: function (...args: unknown[]) {
          if (html && typeof OffscreenCanvas === 'function' && this instanceof OffscreenCanvas)
            return null;
          const context: unknown = Reflect.apply(original, this, args);
          if (args[0] === 'webgl2' && context)
            window.webglContexts.push(context as WebGL2RenderingContext);
          return context;
        },
      });
    }
  }, process.argv.includes('--html'));
  await page.goto(`${server.url}__webgl2_verify`);
  const module = '/@fs/' + path.resolve(root, '../npm/dist/index.js').replaceAll('\\', '/');
  const result = await deadline(
    page.evaluate(async (module) => {
      const { Gpu, Data, View, Shot } = (await import(module)) as typeof import('latkit');
      const gpu = await Gpu.create();
      const local = {
        space: 'plane',
        tables: {
          Line: {
            ids: [105, 209],
            fields: { from: { reference: 'Bus', ids: ['a', null] }, mw: [23, 0] },
          },
          Bus: {
            ids: ['a', 'b'],
            fields: { x: Float32Array.of(0, 1), y: [0, 1], name: ['A', 'B'] },
          },
        },
        marks: [{ vertices: 'Bus', position: ['$x', '$y'] }],
      } satisfies import('latkit').Scene;
      const gridCanvas = document.body.appendChild(document.createElement('canvas'));
      const gridView = await View.create(gridCanvas, local, {
        gpu,
        camera: { zoom: 0 },
      });
      await gridView.done();
      const grid = gridView.snapshot('$scene');
      if (
        !grid ||
        grid.get('Line', 105, 'from') !== 'a' ||
        grid.get('Line', 209, 'from') !== null ||
        grid.get('Bus', 'b', 'x') !== 1
      )
        throw new Error('inline tables lost a column or reference');
      grid.destroy();
      const beforeRepeat = gpu.work;
      const repeated = structuredClone(local);
      gridView.scene = repeated;
      await gridView.done();
      if (JSON.stringify(gpu.work) !== JSON.stringify(beforeRepeat))
        throw new Error('identical inline columns did GPU work');
      let rejected = false;
      try {
        gridView.scene = { ...local, tables: { Line: local.tables.Line } };
      } catch {
        rejected = true;
      }
      if (!rejected || gridView.scene !== repeated)
        throw new Error('an invalid table replaced the scene');
      const other = new Data('$scene').replace('Bus', { x: [5], y: [8] });
      gridView.scene = {
        ...local,
        marks: [...local.marks, { vertices: other.table('Bus'), position: ['$x', '$y'] }],
      };
      await gridView.done();
      const externalBus = gridView.snapshot('$scene');
      const localBus = gridView.snapshot('$scene1');
      if (externalBus?.get('Bus', 0, 'x') !== 5 || localBus?.get('Bus', 'b', 'x') !== 1)
        throw new Error('a local table shadowed an external dataset');
      externalBus.destroy();
      localBus.destroy();
      gridView.destroy();
      other.destroy();
      gridCanvas.remove();
      // Moving a path must invalidate both the paint and the centerline used for picking.
      const path = new Data('path');
      const movePath = (y: number) =>
        path.set('Line', [41], {
          geometry: [
            [
              [-40, y],
              [0, y],
              [40, y],
            ],
          ],
        });
      movePath(0);
      const pathCanvas = document.body.appendChild(document.createElement('canvas'));
      pathCanvas.style.cssText = 'width:160px;height:100px;display:block';
      const pathView = await View.create(
        pathCanvas,
        {
          space: { plane: { grid: 'off' } },
          ease: 0,
          theme: { background: '#000000' },
          marks: [{ lines: path.table('Line'), width: 6, color: '#ff0000', pick: true }],
        },
        { gpu, camera: { center: [0, 0], zoom: 0 } },
      );
      const pathRow = async () => {
        await pathView.done();
        const image = await Shot.of(pathView).image();
        try {
          const x = Math.floor(image.width / 2);
          const pixels = image.rgba;
          for (let y = 2; y < image.height - 2; y++) {
            const at = (y * image.width + x) * 4;
            if (pixels[at]! < 220 || pixels[at + 1]! > 15) continue;
            const hits = await pathView.pick([x, y], { radius: 2 });
            if (!hits.some((hit) => Number(hit.row.id) === 41))
              throw new Error('the projected line was visible but could not be picked');
            return y;
          }
          throw new Error('the projected line did not cross the center column');
        } finally {
          image.destroy();
        }
      };
      const beforeMove = await pathRow();
      movePath(18);
      if (Math.abs((await pathRow()) - beforeMove) < 8)
        throw new Error('changing geometry left the previous line on screen');
      pathView.destroy();
      path.destroy();
      pathCanvas.remove();
      const data = new Data('verify').set('Node', [11, 22], {
        x: [-36, 42],
        y: [28, -24],
        name: ['Alpha', 'Beta'],
      });
      const views: View[] = [];
      const sizes = [
        [180, 130],
        [360, 250],
        [240, 170],
      ] as const;
      const colors = ['#ff0000', '#00ff00', '#0000ff'];
      const seen: number[][] = [];
      for (let i = 0; i < sizes.length; i++) {
        const [width, height] = sizes[i]!;
        const canvas = document.body.appendChild(document.createElement('canvas'));
        canvas.style.cssText = `width:${width}px;height:${height}px;display:block`;
        const view = await View.create(
          canvas,
          {
            space: { plane: { grid: 'off' } },
            theme: { background: '#000000' },
            marks: [
              {
                vertices: data.table('Node'),
                position: ['$x', '$y'],
                radius: 8,
                color: colors[i]!,
                label: { text: '$name', color: '#ffffff' },
                pick: true,
              },
            ],
          },
          { gpu, camera: { center: [0, 0], zoom: 0 } },
        );
        views.push(view);
      }
      window.verification = { gpu, views };
      const verify = async () => {
        await Promise.all(views.map((view) => view.done()));
        for (let i = 0; i < views.length; i++) {
          const view = views[i]!;
          const point = await view.screenOf({ data: 'verify', table: 'Node', id: 11 });
          if (!point) throw new Error(`view ${i}: known row was not located`);
          const hits = await view.pick(point, { radius: 1 });
          if (!hits.some((hit) => Number(hit.row.id) === 11))
            throw new Error(`view ${i}: known row was not picked`);
          const image = await Shot.of(view).image();
          if (
            !image.rgba.some(
              (v, at, rgba) =>
                at % 4 === 0 && v > 220 && rgba[at + 1]! > 220 && rgba[at + 2]! > 220,
            )
          )
            throw new Error(`view ${i}: text has no visible glyphs`);
          const x = Math.round(point[0]),
            y = Math.round(point[1]);
          const pixel = [
            ...image.rgba.slice((y * image.width + x) * 4, (y * image.width + x) * 4 + 4),
          ];
          if (
            pixel[i]! < 250 ||
            pixel[3]! < 250 ||
            pixel.some((v, channel) => channel < 3 && channel !== i && v > 3)
          )
            throw new Error(`view ${i}: wrong exported pixel ${pixel.join(',')}`);
          image.destroy();
          const canvas = document.querySelectorAll('canvas')[i]!;
          const displayed = [...canvas.getContext('2d')!.getImageData(x, y, 1, 1).data];
          if (displayed.some((v, channel) => Math.abs(v - pixel[channel]!) > 3))
            throw new Error(
              `view ${i}: presentation ${displayed.join(',')} differs from export ${pixel.join(',')}`,
            );
          seen.push(pixel);
        }
      };
      // A wait on an idle page, with nothing drawn since the last frame, ends with the GPU's work.
      // WebKit reported a fence made after the page copied the canvas as unsignaled for about 8 s.
      await Promise.all(views.map((view) => view.done()));
      await new Promise((resolve) => setTimeout(resolve, 500));
      const idle = performance.now();
      await gpu.done();
      const waited = performance.now() - idle;
      if (waited > 500) throw new Error(`a wait for the idle GPU took ${Math.round(waited)} ms`);
      await verify();
      // Focus pages begin with the first interaction. Clearing selection and hover must
      // restore every pixel, including channels and depth shared by subsequent exports.
      const focused = views[0]!;
      const original = await Shot.of(focused).image();
      const originalPixels = original.rgba.slice();
      original.destroy();
      focused.selection = [{ data: 'verify', table: 'Node', ids: [11] }];
      await focused.done();
      const unselected = await focused.screenOf({ data: 'verify', table: 'Node', id: 22 });
      if (!unselected) throw new Error('unselected row could not be located');
      const selected = await Shot.of(focused).image();
      const dimmed =
        selected.rgba[
          (Math.round(unselected[1]) * selected.width + Math.round(unselected[0])) * 4
        ]!;
      selected.destroy();
      if (dimmed >= 200) throw new Error(`first selection did not dim the other row: ${dimmed}`);
      focused.selection = [];
      focused.hovered = { data: 'verify', table: 'Node', id: 22 };
      await focused.done();
      focused.hovered = null;
      await focused.done();
      const restored = await Shot.of(focused).image();
      if (restored.rgba.some((value, i) => value !== originalPixels[i]))
        throw new Error('clearing selection and hover did not restore the original pixels');
      restored.destroy();
      // Redraw the smallest view after the largest surface has been allocated.
      views[0]!.camera = { center: [3, 4], zoom: 0 };
      await verify();
      // Odd widths and origins exercise row pitch and destination offsets in the direct copy.
      const tiled = await new Shot([257, 131], {
        views: [
          { view: views[0]!, region: [0, 0, 1, 0.5] },
          { view: views[1]!, region: [0, 0.5, 0.5, 0.5] },
          { view: views[2]!, region: [0.5, 0.5, 0.5, 0.5] },
        ],
      }).image();
      const packed = tiled.rgba;
      const panels = [
        { origin: [0, 0], size: [257, 66] },
        { origin: [0, 66], size: [129, 65] },
        { origin: [129, 66], size: [128, 65] },
      ] as const;
      for (let i = 0; i < panels.length; i++) {
        const { origin, size } = panels[i]!;
        const panel = await new Shot(size, { views: [views[i]!] }).image();
        const bytes = panel.rgba;
        for (let y = 0; y < size[1]; y++) {
          const at = ((origin[1] + y) * tiled.width + origin[0]) * 4;
          for (let x = 0; x < size[0] * 4; x++)
            if (packed[at + x] !== bytes[y * size[0] * 4 + x])
              throw new Error(`panel ${i}: pixel bytes differ at row ${y}, byte ${x}`);
        }
        panel.destroy();
      }
      tiled.destroy();
      const contexts = window.webglContexts.length;
      const lose = window.webglContexts[0]!.getExtension('WEBGL_lose_context');
      if (!lose) throw new Error('WebGL context loss extension unavailable');
      lose.loseContext();
      const until = performance.now() + 10000;
      while ((window.webglContexts.length === contexts || gpu.lost) && performance.now() < until)
        await new Promise((resolve) => setTimeout(resolve, 10));
      if (window.webglContexts.length === contexts || gpu.lost)
        throw new Error('WebGL context did not recover automatically');
      await verify();
      const work = gpu.work;
      if (work.late) throw new Error(`${work.late} pipelines compiled at first use`);
      gpu.destroy();
      data.destroy();
      return {
        canvases: sizes.length,
        knownHits: seen.length,
        panelPixels: 257 * 131,
        pixels: seen,
        contexts: window.webglContexts.length,
        work,
      };
    }, module),
    STEP * 2,
    'WebGL2 public API, presentation, exports, and recovery',
  );
  console.log(JSON.stringify(result, null, 2));
  const worker = await deadline(
    page.evaluate(async (module) => {
      if (typeof OffscreenCanvas !== 'function') return { skipped: 'no OffscreenCanvas' };
      const url = new URL(module, location.href).href;
      const script = `
        import { Gpu, Data, View, Shot } from ${JSON.stringify(url)};
        Object.defineProperty(navigator, 'gpu', { value: undefined });
        try {
          const gpu = await Gpu.create();
          const data = new Data('worker').set('Point', [17], { x: [0], y: [0] });
          const canvas = new OffscreenCanvas(128, 96);
          const view = await View.create(canvas, {
            space: { plane: { grid: 'off' } },
            theme: { background: '#000000' },
            marks: [{ vertices: data.table('Point'), position: ['$x', '$y'], radius: 8, color: '#00ff00', pick: true }],
          }, { gpu, camera: { center: [0, 0], zoom: 0 } });
          await view.done();
          const point = await view.screenOf({ data: 'worker', table: 'Point', id: 17 });
          if (!point) throw new Error('worker could not locate the known row');
          const hits = await view.pick(point, { radius: 1 });
          if (!hits.some(hit => Number(hit.row.id) === 17)) throw new Error('worker could not pick the known row');
          const image = await Shot.of(view).image();
          const at = (Math.round(point[1]) * image.width + Math.round(point[0])) * 4;
          const pixel = [...image.rgba.slice(at, at + 4)];
          if (pixel.join(',') !== '0,255,0,255') throw new Error('wrong worker export pixel: ' + pixel);
          if (gpu.work.late) throw new Error('worker compiled a pipeline at first use');
          image.destroy();
          view.destroy();
          gpu.destroy();
          data.destroy();
          postMessage({ offscreen: true, knownHits: hits.length, pixel });
        } catch (error) { postMessage({ error: String(error) }); }
      `;
      const blob = URL.createObjectURL(new Blob([script], { type: 'text/javascript' }));
      const worker = new Worker(blob, { type: 'module' });
      try {
        return await new Promise<unknown>((resolve, reject) => {
          worker.onmessage = (event: MessageEvent<{ error?: string }>) => {
            if (event.data.error) reject(new Error(event.data.error));
            else resolve(event.data);
          };
          worker.onerror = (event) => reject(new Error(event.message));
        });
      } finally {
        worker.terminate();
        URL.revokeObjectURL(blob);
      }
    }, module),
    STEP,
    'worker-owned WebGL2 offscreen canvas',
  );
  console.log(JSON.stringify({ worker }, null, 2));
  const store = await deadline(
    page.evaluate(async (module) => {
      const { TileStore } = (await import(module)) as typeof import('latkit');
      const name = `gate-${crypto.randomUUID()}`;
      try {
        // Opening writes a file, replaces it, and reads it back through the worker.
        const store = await TileStore.opfs(name);
        // Writes asked for together reach the worker together. One path keeps its last write.
        const bytes = Uint8Array.of(1, 2, 3);
        const writes = [
          store.put('spans/0.latk', bytes),
          store.put('spans/1.latk', Uint8Array.of(4)),
          store.publish('index.json', Uint8Array.of(7, 7)),
          store.publish('index.json', Uint8Array.of(8)),
        ];
        bytes.fill(0);
        await Promise.all(writes);
        const read = async (path: string) => [
          ...new Uint8Array(await ((await store.read(path)) as Blob).arrayBuffer()),
        ];
        return { span: [...(await read('spans/0.latk')), ...(await read('index.json'))] };
      } catch (error) {
        // Playwright's WebKit refuses the file system, as a private window does.
        if ((error as LatkitError).code !== 'unsupported') throw error;
        return { skipped: 'no origin private file system' };
      } finally {
        await navigator.storage
          .getDirectory()
          .then((root) => root.removeEntry(name, { recursive: true }))
          .catch(() => {});
      }
    }, module),
    STEP,
    'a store in the origin private file system',
  );
  console.log(JSON.stringify({ store }, null, 2));
  if (store.span && store.span.join() !== '1,2,3,8')
    throw new Error(`the store read back ${store.span.join()}`);
  if (errors.length) throw new Error(errors.join('\n'));
} finally {
  await chrome.close();
  await server.close();
}
