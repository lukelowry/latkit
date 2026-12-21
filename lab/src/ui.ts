export function $<T extends HTMLElement = HTMLElement>(
  selector: string,
  root: ParentNode = document,
): T {
  const node = root.querySelector<T>(selector);
  if (!node) throw Error('Missing element ' + selector);
  return node;
}
export function $$<T extends HTMLElement = HTMLElement>(
  selector: string,
  root: ParentNode = document,
) {
  return Array.from(root.querySelectorAll<T>(selector));
}
const paths: Record<string, string> = {
  layers: 'M2 7l10-5 10 5-10 5z M2 12l10 5 10-5M2 17l10 5 10-5',
  check: 'M5 3h14v18H5z M8 12l3 3 5-6',
  gauge: 'M3 18a10 10 0 1 1 18 0H3z M12 15l5-7',
  terminal: 'M3 4h18v16H3z M6 9l3 3-3 3m6 0h5',
  book: 'M12 6Q6 3 2 5v14q5-2 10 0 5-2 10 0V5q-5-2-10 1v13',
  export: 'M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5',
  search: 'M16 10a6 6 0 1 1-12 0 6 6 0 1 1 12 0m-2 5 6 6',
  reset: 'M4 4v6h6M4 10a8 8 0 1 1 1 7',
  expand: 'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6',
  fit: 'M12 2v5m0 10v5M2 12h5m10 0h5M19 12a7 7 0 1 1-14 0 7 7 0 1 1 14 0',
  side: 'M3 4h18v16H3zM9 4v16',
  sideR: 'M3 4h18v16H3zM15 4v16',
  close: 'M5 5l14 14M19 5 5 19',
  wave: 'M2 12Q4 2 7 12t5 0 5 0 5 0M2 12Q5 23 9 12t7 0 6 0',
  chaos: 'M12 12C-1-5-1 30 12 12S25 29 12 12Z',
  signal: 'M3 13h4m0-5v9m5-14v18m5-15v12m4-8v5',
  pulse: 'M2 12h5l3-9 4 18 3-9h5',
  step: 'M2 17h6V6h8v7h6',
  tree: 'M9 2h6v5H9zM3 16h6v5H3zm12 0h6v5h-6zM12 7v5m-6 4v-4h12v4',
  globe: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M3 12h18M12 3q-9 9 0 18 9-9 0-18',
  circuit: 'M3 5h18M12 5v4m0 6v4M3 19h18M9 9h6v6H9z',
  edit: 'M3 21l5-1L21 7l-4-4L4 16zM14 6l4 4',
  markers: 'M3 4h7v7H3zM17 3l4 4-4 4-4-4zM10 17a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0M14 20l3-6 4 6z',
  orbit: 'M19 5C2-6-4 22 6 20S28 3 19 5C8 7 12 19 17 13',
  mesh: 'M3 8l9-5 9 5v9l-9 5-9-5zM3 8l9 6 9-6m-9 6v8',
  picture: 'M3 4h18v16H3zM3 16l6-6 4 5 3-3 5 5',
};
export function icon(name: string) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg'),
    path = document.createElementNS(ns, 'path');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  path.setAttribute('d', paths[name] ?? '');
  svg.append(path);
  return svg;
}
type Child = Node | string | number | null | undefined;
export function el<T extends keyof HTMLElementTagNameMap>(tag: T, cls = '', ...children: Child[]) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  for (const item of children)
    if (item != null) node.append(item instanceof Node ? item : String(item));
  return node;
}
export function button(label: string, action: () => unknown, cls = '') {
  const b = el('button', cls, label);
  b.type = 'button';
  b.onclick = () => {
    void Promise.resolve().then(action).catch(fail);
  };
  return b;
}
export function select<T>(
  label: string,
  items: readonly (readonly [string, T])[],
  value: T,
  onChange: (v: T) => unknown,
) {
  const node = el('select');
  node.setAttribute('aria-label', label);
  for (const [text, key] of items) node.add(new Option(text, String(key)));
  node.value = String(value);
  node.onchange = () => {
    const item = items[node.selectedIndex];
    if (item)
      void Promise.resolve()
        .then(() => onChange(item[1]))
        .catch(fail);
  };
  return node;
}
export const message = (e: unknown) => (e instanceof Error ? e.message : String(e));
export function fail(e: unknown) {
  if (e instanceof Error && e.name === 'AbortError') return;
  $('#failure').hidden = false;
  $('#failure span').textContent = message(e);
  console.error(e);
}
export function download(
  name: string,
  data: BlobPart | Uint8Array,
  type = 'application/octet-stream',
) {
  const link = el('a');
  const bytes = data instanceof Uint8Array ? data.slice() : data;
  link.download = name;
  link.href = URL.createObjectURL(bytes instanceof Blob ? bytes : new Blob([bytes], { type }));
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 30000);
}
export const json = (value: unknown) =>
  JSON.stringify(
    value,
    (_, v: unknown) =>
      typeof v === 'bigint'
        ? v.toString()
        : ArrayBuffer.isView(v) && !(v instanceof DataView)
          ? Array.from(v as Uint8Array)
          : v,
    2,
  );
const numbers = new Intl.NumberFormat('en-US', { maximumFractionDigits: 2 });
export const fmt = (n: number) => numbers.format(n);
export const mb = (bytes: number) =>
  bytes < 1024
    ? fmt(bytes) + ' B'
    : bytes < 1048576
      ? fmt(bytes / 1024) + ' KiB'
      : fmt(bytes / 1048576) + ' MiB';
export const group = (label: string, ...items: Child[]) =>
  el('section', 'group', el('h3', '', label), ...items);
export const fieldRow = (label: string, control: Node) => el('label', 'setting', label, control);
export const frame = () => new Promise<number>((resolve) => requestAnimationFrame(resolve));
