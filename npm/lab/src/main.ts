import { Shot, load } from 'latkit';
import { library } from './library.ts';
import { $, $$, el, icon, fail } from './ui.ts';
import { Session } from './shell/session.ts';
import { camera, controls, sceneURL, settingsFor } from './shell/controls.ts';
import { inspect, edit } from './shell/inspector.ts';
import { exportsFor } from './shell/export.ts';
import { openTool } from './tools/index.ts';

for (const item of $$('[data-icon]')) item.prepend(icon(item.dataset.icon!));
const tools = $('#tools'),
  scenes = $<HTMLAnchorElement>('nav a');
let current: Session | undefined;
let route = new AbortController();
let last = 'harmonics';
const work = $('#work'),
  narrow = matchMedia('(max-width:740px)'),
  compact = matchMedia('(max-width:940px)');
$('#failure button').onclick = () => ($('#failure').hidden = true);
function menu() {
  const q = $<HTMLInputElement>('#search').value.trim().toLowerCase(),
    list = $('#list');
  list.replaceChildren();
  let group = '';
  for (const p of library) {
    if (![p.title, p.group, p.tags, p.id].join(' ').toLowerCase().includes(q)) continue;
    if (group !== p.group) {
      group = p.group;
      list.append(el('h3', 'side-label', group));
    }
    const a = el('a', 'link', icon(p.icon), p.title);
    a.href = '#scenes/' + p.id;
    a.dataset.id = p.id;
    a.classList.toggle('active', p.id === last);
    a.onclick = () => work.classList.remove('open');
    list.append(a);
  }
  if (!list.children.length) list.append(el('p', 'group note', 'No matching scenes'));
}
$('#search').oninput = menu;
$('#sidebar').onclick = () => {
  work.classList.remove('focus');
  work.classList.toggle(compact.matches ? 'open' : 'hide-left');
};
$('#panel').onclick = () => {
  work.classList.remove('focus');
  work.classList.toggle('hide-right');
  if (narrow.matches && !work.classList.contains('hide-right')) $('#inspector').scrollIntoView();
};
$('#wide').onclick = () => {
  work.classList.remove('open');
  work.classList.toggle('focus');
};
function reset() {
  start('#scenes/' + last);
}
$('#reset').onclick = reset;
$('#fit').onclick = () => current?.fit().catch(fail);
$('#export').onclick = () => {
  if (current) exportsFor(current);
};
for (const b of $$('[data-tab]')) b.onclick = () => showTab(b.dataset.tab!);
function showTab(tab: string) {
  for (const b of $$('[data-tab]')) b.classList.toggle('active', b.dataset.tab === tab);
  for (const e of $$('.pane')) e.hidden = tab !== e.id;
  if (current && tab === 'scene') edit(current);
  if (current && tab === 'inspect') inspect(current);
}
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') work.classList.remove('open', 'focus');
  if (
    !current ||
    e.ctrlKey ||
    e.metaKey ||
    e.altKey ||
    document.querySelector('dialog[open]') ||
    (e.target instanceof HTMLElement && e.target.matches('input,textarea,select'))
  )
    return;
  const session = current;
  const keys: Record<string, () => unknown> = {
    home: reset,
    f: session.fit,
    x: () => exportsFor(session),
    '/': () => {
      work.classList.remove('hide-left', 'focus');
      if (compact.matches) work.classList.add('open');
      $('#search').focus();
    },
  };
  const key = e.key.toLowerCase(),
    action = session.keys.get(key) ?? keys[key];
  if (action && !e.repeat) {
    e.preventDefault();
    Promise.resolve().then(action).catch(fail);
  }
});

function clear() {
  route.abort();
  route = new AbortController();
  current?.close();
  current = undefined;
  $<HTMLButtonElement>('#export').disabled = true;
  for (const node of $$(
    '#settings,#actions,#series,#camera,#numbers,#transport,#inspect,#scene,#caption,#detail,#tools,#drawing',
  ))
    node.replaceChildren();
  $('#hover').hidden = true;
  $('#failure').hidden = true;
}

async function render(hash: string, signal: AbortSignal) {
  const [path = '', query = ''] = hash.slice(1).split('?');
  const [section, id] = path.split('/');
  const scene = !section || section === 'scenes';
  work.hidden = !scene;
  tools.hidden = scene;
  for (const link of $$<HTMLAnchorElement>('nav a'))
    link.classList.toggle('active', scene ? link === scenes : link.hash === '#' + section);
  if (!scene) {
    tools.scrollTop = 0;
    return openTool(section, signal);
  }
  const example = library.find((x) => x.id === id) ?? library[0]!;
  last = example.id;
  work.classList.remove('open');
  for (const item of $$('.link')) item.classList.toggle('active', item.dataset.id === last);
  $('#name').textContent = example.title;
  $('#load').hidden = false;
  $('#load').textContent = 'Loading…';
  showTab('control');
  const [page] = await Promise.all([example.load(), load({ signal })]);
  if (signal.aborted) return;
  const def = page.settings ?? {};
  const session = (current = new Session(last, settingsFor(def, query), example.title));
  const save = () => {
    const url = sceneURL(session.id, def, session.settings);
    history.replaceState(null, '', url);
    scenes.href = url;
  };
  save();
  const opened = await page.open(session);
  if (signal.aborted) return;
  session.onPick = () => {
    if (!$('#inspect').hidden) inspect(session);
  };
  controls(session, def, opened, save, () => start(location.hash));
  const count = session.views.length;
  if (!$('#detail').textContent) session.detail(count + ' view' + (count === 1 ? '' : 's'));
  $('#control').scrollTop = 0;
  await session.start();
  if (!signal.aborted && !session.error) camera(session);
}
function start(hash: string) {
  clear();
  const { signal } = route;
  render(hash, signal).catch((error) => {
    if (!signal.aborted) {
      $('#load').hidden = true;
      fail(error);
      current?.close();
    }
  });
}

// The checks runner owns a same-origin iframe per scene.
declare global {
  interface Window {
    lab?: { shot: typeof Shot; readonly current?: Session; close: () => void };
  }
}
if (window !== window.parent)
  window.lab = {
    shot: Shot,
    get current() {
      return current;
    },
    close: clear,
  };
window.addEventListener('hashchange', () => start(location.hash));
window.addEventListener('unhandledrejection', (event) => fail(event.reason));
menu();
start(location.hash);
