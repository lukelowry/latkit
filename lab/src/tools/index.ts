import { load } from 'latkit';
import { $, el } from '../ui.ts';

const tools = {
  checks: () => import('./checks.ts'),
  bench: () => import('./benchmarks.ts'),
  native: () => import('./native.ts'),
  api: () => import('./reference.ts'),
};
export async function openTool(name: string, signal: AbortSignal) {
  if (!Object.hasOwn(tools, name)) {
    location.hash = 'scenes';
    return;
  }
  const room = el('section', 'room');
  $('#tools').replaceChildren(room);
  const [module] = await Promise.all([
    tools[name as keyof typeof tools](),
    name === 'api' ? load({ signal }) : undefined,
  ]);
  if (!signal.aborted) return module.default(room, signal);
}
