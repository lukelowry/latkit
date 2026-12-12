import { colormaps, colormapCss } from 'latkit';
import schema from 'latkit/schema.json';
import entries from 'virtual:latkit-reference';
import { library } from '../library.ts';
import { el, json, select } from '../ui.ts';

const examples: Record<string, string> = {
  data: 'telemetry',
  live: 'telemetry?monitor=grow',
  store: 'telemetry?monitor=grow',
  patch: 'editor',
  scene: 'glyphs',
  gpu: 'load-budget',
  playhead: 'harmonics',
  canvas: 'chaos',
  view: 'grids',
  colormap: 'glyphs',
  shot: 'harmonics',
};

export default function reference(room: HTMLElement) {
  room.append(el('h1', '', 'API reference'));
  const search = el('input');
  search.type = 'search';
  search.placeholder = 'Find a type or member';
  search.setAttribute('aria-label', 'Search API');
  const section = select(
    'Reference section',
    [
      ['Browser API', 'api'],
      ['Schema', 'schema'],
      ['Colormaps', 'colors'],
    ],
    'api',
    show,
  );
  const body = el('div'),
    count = el('span', 'note');
  type Item = { name: string; source: string; example?: string; gradient?: string };
  const groups: Record<string, Item[]> = {
    api: entries.map((e) => ({ ...e, example: examples[e.module] })),
    schema: Object.entries(schema.$defs).map(([name, def]) => ({ name, source: json(def) })),
    colors: colormaps().map((m) => ({
      name: m.name,
      source: json(m),
      gradient: colormapCss(m.name),
    })),
  };
  function show() {
    const q = search.value.trim().toLowerCase();
    const results = groups[section.value]!.filter((x) =>
      (x.name + ' ' + x.source).toLowerCase().includes(q),
    ).sort((a, b) => a.name.localeCompare(b.name));
    count.textContent = results.length + ' matches';
    body.replaceChildren();
    for (const item of results) {
      const details = el('details', '', el('summary', '', item.name));
      if (item.example) {
        const example = library.find((x) => x.id === item.example!.split('?')[0])!;
        const link = el('a', '', 'Open ' + example.title);
        link.href = '#scenes/' + item.example;
        details.append(link);
      }
      if (item.gradient) {
        const ramp = el('div', 'ramp');
        ramp.style.background = item.gradient;
        details.append(ramp);
      }
      details.ontoggle = () => {
        if (details.open && !details.querySelector('pre'))
          details.append(el('pre', '', item.source));
      };
      details.open = !!q && results.length === 1;
      body.append(details);
    }
  }
  search.oninput = show;
  room.append(el('div', 'row', search, section, count), body);
  show();
}
