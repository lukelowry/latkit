import { Tiles, type Scene, type Query, type Hit, type View } from 'latkit';
import { Session, sources } from './session.ts';
import { $, select, button, el, group, json, fmt, download, message } from '../ui.ts';

function selector(session: Session, render: () => void) {
  return select(
    'Active view',
    session.labels.map((label, i) => [label, i]),
    session.active,
    (i) => {
      session.active = i;
      session.hit = undefined;
      render();
    },
  );
}
function facts(fields: Record<string, unknown>) {
  const dl = el('dl');
  for (const [key, value] of Object.entries(fields))
    dl.append(
      el('dt', '', key),
      el('dd', '', typeof value === 'string' ? value : json(value ?? '—')),
    );
  return dl;
}
function info(view: View, hit: Hit) {
  const data = view.snapshot(hit.row.data);
  try {
    if (!data) return {};
    const cols = data.describe().tables.find((t) => t.name === hit.row.table)?.fields ?? [];
    return Object.fromEntries(
      cols.slice(0, 24).map((f) => {
        const x = data.get(hit.row.table, hit.row.id, f.name, {
          at: hit.sample?.at ?? view.at,
        });
        return [f.name, typeof x === 'number' ? fmt(x) : Array.isArray(x) ? 'Geometry' : String(x)];
      }),
    );
  } finally {
    data?.destroy();
  }
}
export function inspect(session: Session) {
  const { views, canvas, signal, events, hit: saved } = session;
  const render = () => inspect(session);
  const v = session.selected,
    pane = $('#inspect');
  const head = selector(session, render),
    infoBox = el('div'),
    detail = el('pre'),
    logbox = el('pre');
  function update() {
    if (pane.hidden || !detail.isConnected) return;
    detail.textContent = json({
      stats: v.stats,
      waiting: v.waiting,
      domains: v.domains,
      selection: v.selection,
      camera: v.camera,
      area: v.area,
      work: v.gpu.work,
      budget: v.gpu.budget,
    });
    logbox.textContent = events
      .slice(0, 8)
      .map((x) => x.ms + ' ms  ' + x.type + '\n' + json(x.value)?.slice(0, 320))
      .join('\n');
  }
  const probe = button('Pick center', async () => {
    const pt: [number, number] = [
      (v.region[2] * canvas.clientWidth) / 2,
      (v.region[3] * canvas.clientHeight) / 2,
    ];
    const hits = await v.pick(pt, { radius: 32, signal });
    session.hit = hits[0];
    session.log('pick', hits);
    if (!signal.aborted) render();
  });
  const controls = el(
    'div',
    'row',
    probe,
    button('Clear', () => {
      session.hit = undefined;
      views.forEach((w) => (w.selection = []));
      render();
    }),
  );
  if (saved) {
    let rowInfo;
    try {
      rowInfo = info(v, saved);
    } catch {
      rowInfo = {};
    }
    infoBox.append(facts({ ...saved.row, ...rowInfo }), el('pre', '', json(saved)));
    const row = saved.row;
    controls.append(
      button('Locate', async () => {
        const point = await v.screenOf(row, { signal });
        session.log('screenOf', point);
        if (point) session.log('position', v.position(point));
        update();
      }),
      button('Neighbors', () => {
        v.selection = v.neighbors(row);
        update();
      }),
      button('Reveal', () => v.fit({ reveal: row })),
    );
  } else infoBox.append(el('p', 'note', 'Click a mark to see its fields.'));
  const source = el('div'),
    output = el('div');
  for (const d of sources(v)) {
    const inspectData = button(
      d.name + ' / ' + (d instanceof Tiles ? 'Tiles' : 'Data'),
      async () => {
        const desc = await d.describe();
        const out = el('pre', '', json(desc));
        output.replaceChildren(out);
        if (d instanceof Tiles) {
          output.prepend(button('Refresh', () => d.refresh()));
          return;
        }
        const q = el('textarea');
        q.setAttribute('aria-label', 'Data query');
        q.value = json({ of: d.describe().tables[0]?.name, limit: 5 });
        output.prepend(
          q,
          button('Run query', () => {
            out.textContent = json(d.query(JSON.parse(q.value) as Query)).slice(0, 12000);
          }),
        );
      },
    );
    source.append(inspectData);
  }
  pane.replaceChildren(
    group('Selection', head, infoBox, controls),
    group('Sources', source, output),
    group('Renderer', detail),
    group(
      'Events',
      button('Save event log', () => download('events.json', json(events))),
      logbox,
    ),
  );
  session.refresh = update;
  update();
}

export function edit(session: Session) {
  const { signal, active, selected: v } = session;
  const reload = () => edit(session);
  const pane = $('#scene'),
    area = el('textarea');
  area.spellcheck = false;
  area.setAttribute('aria-label', 'Scene JSON');
  area.value = json(v.scene);
  const result = el('p', 'note', 'Reset discards edits.');
  const update = async () => {
    const next = JSON.parse(area.value) as Scene,
      prev = v.scene,
      prior = v.sources;
    const ds = sources(v);
    try {
      v.sources = ds;
      v.scene = next;
      await v.done({ signal: AbortSignal.any([signal, AbortSignal.timeout(12000)]) });
      if (v.failures.length) throw v.failures[0]!;
      result.textContent = 'Applied to view ' + (active + 1);
    } catch (e) {
      if (!signal.aborted) {
        v.scene = prev;
        v.sources = prior;
        result.textContent = message(e);
      }
      throw e;
    }
  };
  pane.replaceChildren(
    group(
      'Scene JSON',
      selector(session, reload),
      area,
      el(
        'div',
        'row',
        button('Apply', update, 'primary'),
        button('Reload', reload),
        button('Save JSON', () => download(session.id + '.json', area.value)),
      ),
      result,
    ),
  );
}
