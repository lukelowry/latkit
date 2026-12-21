import { type Opened, type Settings, type Setting } from './page.ts';
import type { Session, State } from './session.ts';
import { $, button, el, fieldRow, group, download, json, select, fail } from '../ui.ts';
import { edit } from './inspector.ts';

function parse(setting: Setting<unknown>, value: string | null) {
  if (value === null) return setting.value;
  if (setting.kind === 'choice')
    return setting.options.find(([, x]) => String(x) === value)?.[1] ?? setting.value;
  if (setting.kind === 'toggle') return value === 'true';
  return Number.isFinite(+value)
    ? Math.min(setting.max, Math.max(setting.min, +value))
    : setting.value;
}
export function settingsFor(def: Settings, query: string) {
  const params = new URLSearchParams(query);
  return Object.fromEntries(
    Object.entries(def).map(([key, s]) => [key, parse(s, params.get(key))]),
  );
}
export function sceneURL(id: string, def: Settings, values: State) {
  const params = new URLSearchParams();
  for (const [key, s] of Object.entries(def))
    if (s.value !== values[key]) params.set(key, String(values[key]));
  return '#scenes/' + id + (params.size ? '?' + params.toString() : '');
}

export function controls(
  c: Session,
  def: Settings,
  opened: Opened<State> | void,
  save: () => void,
  reopen: () => void,
) {
  const groups = new Map<string, HTMLElement>();
  const refresh: (() => void)[] = [];
  const { settings, signal } = c;
  async function change(key: string, value: unknown) {
    if (signal.aborted) return;
    settings[key] = value;
    save();
    if (def[key]?.reopens) return reopen();
    refresh.forEach((sync) => sync());
    const after = await opened?.change?.(settings, key);
    if (signal.aborted) return;
    c.redraw();
    after?.();
    if (!signal.aborted && !$('#scene').hidden) edit(c);
  }
  for (const [key, s] of Object.entries(def)) {
    const section = s.section ?? 'Parameters';
    if (!groups.has(section)) {
      const node = group(section);
      groups.set(section, node);
      $('#settings').append(node);
    }
    const update = (value: unknown) => change(key, value).catch(fail);
    const input =
      s.kind === 'choice' ? select(s.label, s.options, settings[key], update) : el('input');
    let field: HTMLElement = input;
    if (input instanceof HTMLInputElement) {
      input.setAttribute('aria-label', s.label);
      if (s.kind === 'range') {
        Object.assign(input, { type: 'range', min: s.min, max: s.max, step: s.step });
        const out = el('output');
        field = el('span', 'row', input, out);
        refresh.push(() => (out.textContent = s.format(Number(settings[key]))));
        input.oninput = () => update(input.valueAsNumber);
      } else {
        input.type = 'checkbox';
        input.oninput = () => update(input.checked);
      }
    }
    refresh.push(() => {
      input.disabled = s.applies ? !s.applies(settings) : false;
      if (input instanceof HTMLInputElement && s.kind === 'toggle') input.checked = !!settings[key];
      else input.value = String(settings[key]);
    });
    if (s.key)
      c.keys.set(s.key.toLowerCase(), () => {
        if (input.disabled) return;
        if (s.kind === 'toggle') return update(!settings[key]);
        if (s.kind === 'choice' && input instanceof HTMLSelectElement)
          return update(s.options[(input.selectedIndex + 1) % s.options.length]![1]);
      });
    groups.get(section)!.append(fieldRow(s.label, field));
  }
  refresh.forEach((sync) => sync());
}

export function camera(c: Session) {
  const { views, signal, gpu } = c;
  const slider = el('input');
  slider.setAttribute('aria-label', 'Orbit speed');
  slider.type = 'range';
  slider.min = '-45';
  slider.max = '45';
  slider.value = '0';
  const rate = el('span', '', '0°/s');
  slider.oninput = () => {
    views.forEach((v) => (v.orbit = +slider.value));
    rate.textContent = slider.value + '°/s';
  };
  const cams = el('div', 'row');
  const initial = views.map((v) => v.camera);
  cams.append(button('Restore camera', () => views.forEach((v, i) => v.fly(initial[i]!, 0.8))));
  const groupEl = group('Camera', cams);
  if (!('x' in views[0]!.camera)) groupEl.append(fieldRow('Orbit', el('div', 'row', slider, rate)));
  const budget = gpu.budget;
  const budgetPick = select(
    'Memory budget',
    [
      ['Device default', 0],
      ['64 MiB', 64],
      ['128 MiB', 128],
      ['256 MiB', 256],
      ['512 MiB', 512],
    ],
    0,
    (b) => {
      gpu.budget = +b ? { ...budget, bytes: +b * 1048576 } : budget;
    },
  );
  signal.addEventListener('abort', () => {
    if (+budgetPick.value && !gpu.lost) gpu.budget = budget;
  });

  $('#camera').append(
    groupEl,
    group(
      'Resources',
      fieldRow('Budget', budgetPick),
      button('Save statistics', () => download(c.id + '-stats.json', json(c.metrics()))),
    ),
  );
}
