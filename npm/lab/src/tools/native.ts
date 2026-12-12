import { button, el, fmt, group, mb, select } from '../ui.ts';
import { record, title } from './report.ts';
const labels: Record<string, string> = {
  png: 'PNG',
  jpeg: 'JPEG',
  webp: 'WebP',
  rgba: 'Raw RGBA',
  y4m: 'Y4M',
  mp4: 'H.264 MP4',
  panels: 'Two panels',
  series: 'PNG sequence',
};

function fileLink(name: string) {
  const a = el('a', '', name);
  a.href = '/api/files/' + name;
  a.download = name.split('/').at(-1)!;
  return a;
}

export default async function native(room: HTMLElement, signal: AbortSignal) {
  title(room, 'Native CLI', 'Render a four-second, three-channel recording with the local CLI.');
  const response = await fetch('/api/list', { signal });
  if (!response.ok || !response.headers.get('content-type')?.includes('application/json'))
    throw Error('Run the lab with pnpm dev or pnpm preview to use the CLI.');
  const { commands, inputs } = (await response.json()) as {
    commands: Record<string, string>;
    inputs: string[];
  };
  const command = el('pre'),
    output = el('div'),
    status = el('p', 'note');
  const type = select(
    'Native task',
    Object.keys(commands).map((id) => [labels[id] ?? id.replace(/^./, (c) => c.toUpperCase()), id]),
    'validate',
    reset,
  );
  function reset() {
    command.textContent = commands[type.value]!;
    status.textContent = '';
    output.replaceChildren();
  }
  const go = button(
    'Run command',
    async () => {
      reset();
      go.disabled = type.disabled = true;
      status.className = 'note';
      status.textContent = 'Running…';
      try {
        const result = await fetch('/api/' + type.value, {
          method: 'POST',
          headers: { 'x-lab': 'run' },
          signal,
        });
        const {
          ms,
          bytes,
          error,
          stdout,
          stderr,
          outputs = [],
        } = (await result.json()) as {
          ms: number;
          bytes: number;
          error?: string;
          stdout: string;
          stderr: string;
          outputs?: string[];
        };
        const ok = result.ok && !error;
        record({ type: 'native', name: type.value, ok, ms, error, outputs, bytes });
        status.className = ok ? 'ok' : 'err';
        status.textContent =
          (ok ? 'Completed' : 'Failed') +
          (ms ? ' / ' + fmt(ms) + ' ms' : '') +
          (bytes ? ' / ' + mb(bytes) : '');
        output.append(el('div', 'row', ...outputs.map(fileLink)));
        const first = outputs[0];
        if (first && /\.(mp4|png|jpg|webp)$/.test(first)) {
          const media = first.endsWith('.mp4') ? el('video') : el('img');
          if (media instanceof HTMLVideoElement) media.controls = true;
          else media.alt = 'CLI render';
          media.src = '/api/files/' + first + '?t=' + Date.now();
          output.append(media);
        }
        for (const text of [error, stdout, stderr]) if (text) output.append(el('pre', '', text));
      } finally {
        go.disabled = type.disabled = false;
      }
    },
    'primary',
  );
  reset();
  room.append(
    el('div', 'row', type, go),
    group('Command', command, status),
    output,
    group('Inputs', el('div', 'row', ...inputs.map(fileLink))),
  );
}
