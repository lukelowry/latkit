import { library } from '../library.ts';
import { checks } from './assertions.ts';
import { button, el, select, message, group, fmt, json } from '../ui.ts';
import { title, table, newFrame, waitFor, record } from './report.ts';

const variants = [
  ['harmonics', 'Time on X', 'axes=ty&by=time&trail=true&map=viridis'],
  ['harmonics', 'Time on Y', 'axes=xt&by=amp&wave=3'],
  ['harmonics', 'Shared amplitude', 'by=all&wave=5&grid=false&points=false'],
  ['harmonics', 'Dense channels', 'count=128&samples=301&wave=7&map=balance'],
  ['chaos', 'Pendulum', 'system=pendulum&color=speed&past=false'],
  ['chaos', 'Halvorsen', 'system=halvorsen&color=start'],
  ...['grow', 'sweep', 'bursts', 'rates', 'steps', 'bands', 'replay', 'day'].map((m) => [
    'telemetry',
    m,
    'monitor=' + m + '&color=value&count=6',
  ]),
  ['layout', 'Stress with markers', 'layout=stress&markers=true&dash=true&flow=false'],
  ['grids', 'Mercator and elevation', 'globe=false&map=borders&height=kv&color=load&comets=true'],
  ['grids', 'Topology', 'grid=wecc240&layout=topology&color=generation'],
  ['grids', 'Even light', 'map=none&light=even'],
  ['oneline', 'Large diagram', 'buses=120&breakers=false&flows=false'],
  ['editor', 'Connections', 'tool=connect'],
  ['orbits', 'Distance color', 'color=r&lens=false&twinkle=false'],
  ['bunny', 'Stress', 'paint=stress'],
  ...[
    'ellipse',
    'rectangle',
    'rounded',
    'diamond',
    'block',
    'gauge',
    'pie',
    'symbol',
    'icon',
    'none',
  ].map((m) => [
    'glyphs',
    m,
    'style=' +
      m +
      (m === 'ellipse' ? '&halo=true&units=true' : m === 'diamond' ? '&spin=true' : ''),
  ]),
].map(([id, label, query]) => ({
  title: library.find((s) => s.id === id)!.title + ' / ' + label,
  id: id + '?' + query,
  group: query!.replaceAll('&', ' / '),
}));
async function renderScene(parent: HTMLElement, id: string, signal: AbortSignal) {
  const [scene, query] = id.split('?');
  const view = newFrame(parent, '/#scenes/' + id);
  parent.scrollIntoView({ block: 'nearest' });
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(60000)]);
  try {
    await waitFor(() => {
      const win = view.contentWindow;
      if (!win) throw Error('Closed');
      const error = win.document.querySelector('#failure:not([hidden]) span')?.textContent;
      if (error) throw Error(error);
      const session = win.lab?.current;
      return session?.id === scene && !!session?.firstCompleteMs;
    }, deadline);
    const lab = view.contentWindow!.lab!;
    const c = lab.current!;
    for (const [key, value] of new URLSearchParams(query))
      if (String(c.settings[key]) !== value) throw Error('Setting did not apply: ' + key);
    const shot = new lab.shot([640, 360], { capture: 'now', views: c.views });
    const image = await shot.image({ signal: deadline });
    try {
      for (const v of c.views) if (v.failures.length) throw v.failures[0]!;
      const pixels = image.rgba;
      const colors = new Set<number>();
      for (let i = 0; i < pixels.length; i += 16)
        colors.add(pixels[i]! * 65536 + pixels[i + 1]! * 256 + pixels[i + 2]!);
      if (colors.size < 2) throw Error('Blank image');
      return { colors: colors.size, ...structuredClone(c.metrics()) };
    } finally {
      image.destroy();
    }
  } finally {
    view.contentWindow?.lab?.close();
    view.remove();
  }
}
interface Check {
  name: string;
  about: string;
  id?: string;
  run: () => Promise<unknown>;
}

export default function showChecks(room: HTMLElement, signal: AbortSignal) {
  title(room, 'Checks', 'Check the API or render each scene and flag blank images.');
  const scope = select(
    'Check suite',
    [
      ['API assertions', 'api'],
      ['Scene sweep', 'scenes'],
      ['Scene variants', 'variants'],
    ],
    'api',
    render,
  );
  const info = el('span', 'note'),
    preview = el('div'),
    detail = el('div'),
    list = el('div');
  const run = button('Run all', () => start(rows), 'primary');
  let stopped = false;
  const cancel = button('Stop after current', () => {
    stopped = true;
    cancel.disabled = true;
  });
  cancel.disabled = true;
  room.append(el('div', 'row', scope, run, cancel, info), preview, detail, list);
  function makeRow(test: Check) {
    let result: unknown;
    const state = el('span', 'note', 'Ready'),
      time = el('span', '', '—');
    const label = el('div', '', test.name);
    if (test.id) {
      const link = el('a', '', test.name);
      link.href = '#scenes/' + test.id;
      label.replaceChildren(link);
    }
    label.append(el('small', '', test.about));
    const read = button('Result', () => {
      detail.replaceChildren(
        group(
          test.name,
          el('pre', '', json(result)),
          button('Close', () => detail.replaceChildren()),
        ),
      );
      detail.scrollIntoView({ block: 'nearest' });
    });
    read.disabled = true;
    const go = button('Run', () => start([row]));
    const row = {
      go,
      cells: [label, state, time, el('div', 'row', go, read)],
      async execute(single: boolean) {
        info.textContent = test.name;
        state.className = 'pending';
        state.textContent = 'Running';
        time.textContent = '—';
        read.disabled = true;
        const start = performance.now();
        let value: unknown, error: string | undefined;
        try {
          value = await test.run();
        } catch (e) {
          error = message(e);
        }
        if (signal.aborted) return false;
        const ms = performance.now() - start;
        result = record({
          type: scope.value,
          name: test.name,
          id: test.id,
          ms,
          ok: !error,
          error,
          value,
        });
        time.textContent = fmt(ms) + ' ms';
        state.className = error ? 'err' : 'ok';
        state.textContent = error ? 'Failed' : 'Passed';
        read.disabled = false;
        if (error || single) read.click();
        return !error;
      },
    };
    return row;
  }
  let rows: ReturnType<typeof makeRow>[] = [];
  async function start(selected: typeof rows) {
    stopped = false;
    run.disabled = scope.disabled = true;
    cancel.disabled = false;
    detail.replaceChildren();
    rows.forEach((r) => (r.go.disabled = true));
    let passed = 0,
      failed = 0;
    try {
      for (const row of selected) {
        if (signal.aborted || stopped) break;
        if (await row.execute(selected.length === 1)) passed++;
        else failed++;
      }
      info.textContent = passed + ' passed / ' + failed + ' failed' + (stopped ? ' / Stopped' : '');
    } finally {
      run.disabled = scope.disabled = false;
      cancel.disabled = true;
      rows.forEach((r) => (r.go.disabled = false));
    }
  }
  function render() {
    detail.replaceChildren();
    const suite: Check[] =
      scope.value === 'api'
        ? checks
        : (scope.value === 'variants' ? variants : library).map(({ id, title, group }) => ({
            id,
            name: title,
            about: group,
            run: () => renderScene(preview, id, signal),
          }));
    rows = suite.map(makeRow);
    list.replaceChildren(
      table(
        ['Check', 'Status', 'Elapsed', 'Actions'],
        rows.map((r) => r.cells),
      ),
    );
    info.textContent = rows.length + ' checks';
  }
  render();
}
