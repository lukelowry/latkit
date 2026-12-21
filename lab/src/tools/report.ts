import { button, download, el, json } from '../ui.ts';
const history: unknown[] = [];
export function record(result: Record<string, unknown>) {
  const row = { ...result, at: new Date().toISOString() };
  history.push(row);
  if (history.length > 250) history.shift();
  return row;
}
export function table(headers: string[], rows: (Node | string | number)[][]) {
  const t = el('table'),
    body = el('tbody');
  t.append(el('thead', '', el('tr', '', ...headers.map((h) => el('th', '', h)))), body);
  for (const row of rows)
    body.append(el('tr', '', ...row.map((v, i) => el('td', i ? 'num' : '', v))));
  return el('div', 'wideTable', t);
}
export function title(room: HTMLElement, name: string, note: string) {
  const save = button('Save results', () =>
    download(
      'latkit-results.json',
      json({
        browser: navigator.userAgent,
        viewport: [innerWidth, innerHeight],
        devicePixelRatio,
        history,
      }),
      'application/json',
    ),
  );
  room.append(el('div', 'row', el('h1', '', name), save), el('p', 'about', note));
}
export function newFrame(parent: HTMLElement, url: string) {
  const view = el('iframe');
  view.title = 'Isolated Latkit run';
  view.src = url;
  parent.replaceChildren(view);
  return view;
}

export async function waitFor(fn: () => boolean, signal: AbortSignal) {
  while (!fn()) {
    signal.throwIfAborted();
    await new Promise((resolve) => setTimeout(resolve, 40));
  }
}
