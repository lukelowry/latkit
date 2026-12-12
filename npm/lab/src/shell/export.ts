import {
  Shot,
  Video,
  Tiles,
  type Data,
  type Snapshot,
  type ImageFormat,
  type ShotOptions,
} from 'latkit';
import { Session, sources } from './session.ts';
import { record } from '../tools/report.ts';
import { $, $$, download, frame, json, fmt, mb, message } from '../ui.ts';

type FilePicker = (options: { suggestedName: string }) => Promise<FileSystemFileHandle>;
const pickFile = (window as Window & { showSaveFilePicker?: FilePicker }).showSaveFilePicker;
if (pickFile) $<HTMLInputElement>('[name=seconds]').removeAttribute('max');

const dialog = $<HTMLDialogElement>('#exporter');
const form = $<HTMLFormElement>('#exportForm');
const submit = $<HTMLButtonElement>('[type=submit]', form);
const cancel = $<HTMLButtonElement>('#cancel');
const status = $('#exportNote');
const fields = $$<HTMLSelectElement | HTMLInputElement>('select,input', form);
const format = $<HTMLSelectElement>('[name=format]', form);
const motion = $<HTMLSelectElement>('[name=motion]', form);
const options = () =>
  Object.fromEntries(fields.map((x) => [x.name, x.value])) as Record<string, string>;
type Options = ReturnType<typeof options>;
let running: AbortController | undefined;
cancel.onclick = () => running?.abort();
dialog.oncancel = (e) => {
  if (running) e.preventDefault();
};
$('#hideExport').onclick = () => {
  if (!running) dialog.close();
};

function configure() {
  const kind = format.value,
    video = kind === 'MP4';
  const visible = new Set(['format']);
  if (!['LATK', 'JSON'].includes(kind)) {
    visible.add('size');
    visible.add('scale');
    for (const key of video
      ? ['motion', 'bitrate', 'seconds', 'fps']
      : ['capture', 'transparent', 'elapsed'])
      visible.add(key);
    if (kind === 'JPEG') visible.add('quality');
  }
  for (const field of fields) {
    field.disabled = !visible.has(field.name);
    field.parentElement!.hidden = field.disabled;
  }
  const missing = video && typeof VideoEncoder === 'undefined';
  const hints: Record<string, string> = {
    MP4: 'Use real time for live simulations.',
    LATK: 'First dataset in the selected view.',
    JSON: 'Selected view only.',
  };
  status.textContent = missing ? 'MP4 requires WebCodecs.' : (hints[kind] ?? 'Includes all views.');
  submit.disabled = missing;
}
format.onchange = configure;

async function encodeVideo(
  c: Session,
  shot: Shot,
  o: Options,
  signal: AbortSignal,
  handle?: FileSystemFileHandle,
) {
  const fps = Number(o.fps),
    frames = Math.ceil(Number(o.seconds) * fps);
  const chunks: Blob[] = [];
  const output = handle
    ? await handle.createWritable()
    : new WritableStream<Uint8Array<ArrayBuffer>>({
        write(chunk) {
          chunks.push(new Blob([chunk]));
        },
      });
  const head = c.clock?.playhead,
    live = c.clock?.mode === 'live';
  const paused = o.motion !== 'realtime';
  const at = head?.at,
    rate = head?.rate,
    playing = head?.playing;
  if (paused) {
    c.frozen = true;
    head?.pause();
  }
  try {
    const video = shot.video({ fps, output, bitrate: Number(o.bitrate) * 1e6, signal });
    const start = performance.now();
    await video.record(
      async (time) => {
        if (video.frames >= frames) return false;
        if (o.motion === 'seek' && head?.span) {
          const [a, b] = head.span;
          head.at = a + ((b - a) * video.frames) / Math.max(1, frames - 1);
        }
        if (!paused)
          while (performance.now() - start < time * 1000) {
            signal.throwIfAborted();
            await frame();
          }
        return true;
      },
      (progress) => (status.textContent = 'Frame ' + progress.frames + ' / ' + frames),
    );
    return {
      file: handle ? await handle.getFile() : new Blob(chunks, { type: 'video/mp4' }),
      frames,
    };
  } catch (error) {
    // Construction can fail before Video takes ownership of the stream.
    if (!output.locked) await output.abort(error).catch(() => {});
    throw error;
  } finally {
    c.frozen = false;
    if (paused && head && !c.signal.aborted) {
      head.at = at!;
      if (live) c.clock!.play();
      else if (playing) head.play(rate);
    }
  }
}
async function encodeImage(shot: Shot, o: Options, signal: AbortSignal) {
  const image = await shot.image({ signal });
  try {
    const kind = o.format!.toLowerCase();
    const bytes =
      kind === 'rgba'
        ? image.rgba
        : await image.encode(kind as ImageFormat, { quality: Number(o.quality), signal });
    return {
      file: new Blob([bytes.slice()], {
        type: kind === 'rgba' ? 'application/octet-stream' : 'image/' + kind,
      }),
      frames: 1,
    };
  } finally {
    image.destroy();
  }
}
async function save(c: Session, o: Options, signal: AbortSignal) {
  const kind = o.format!,
    filename = c.id + '.' + kind.toLowerCase();
  if (kind === 'JSON') {
    download(filename, json(c.selected.scene), 'application/json');
    return 'Scene saved.';
  }
  if (kind === 'LATK') {
    const data = sources(c.selected).find(
      (source): source is Data | Snapshot => !(source instanceof Tiles),
    );
    if (!data) throw Error('No in-memory dataset.');
    const bytes = data.toBytes();
    download(filename, bytes);
    return mb(bytes.length) + ' saved.';
  }
  const video = kind === 'MP4';
  // Stream long or large recordings to the selected file, with backpressure.
  const seconds = Number(o.seconds);
  const direct = video && (seconds > 30 || (seconds * Number(o.bitrate) * 1e6) / 8 > 32 * 2 ** 20);
  const handle =
    direct && pickFile ? await pickFile.call(window, { suggestedName: filename }) : undefined;
  signal.throwIfAborted();
  const start = performance.now(),
    before = c.gpu.work.readbacks;
  const settings: ShotOptions = {
    scale: Number(o.scale),
    transparent: !video && $<HTMLInputElement>('[name=transparent]', form).checked,
    capture: !video && o.capture === 'still' ? 'still' : 'now',
    elapsed: !video && o.elapsed ? Number(o.elapsed) : undefined,
  };
  const [width, height] = o.size!.split('x').map(Number);
  const shot =
    o.size === 'auto'
      ? Shot.of(c.views[0]!, settings)
      : new Shot([width!, height!], { ...settings, views: c.views });
  const { file, frames } = video
    ? await encodeVideo(c, shot, o, signal, handle)
    : await encodeImage(shot, o, signal);
  signal.throwIfAborted();
  const ms = performance.now() - start,
    readbacks = c.gpu.work.readbacks - before,
    fps = (frames * 1000) / ms;
  record({
    type: 'export',
    name: c.id,
    settings: { ...c.settings },
    format: kind,
    dimensions: shot.size,
    options: { ...o, ...settings },
    ms,
    frames,
    fps,
    bytes: file.size,
    readbacks,
    ok: true,
  });
  if (!handle) download(filename, file);
  return [
    mb(file.size),
    fmt(ms) + ' ms',
    ...(video ? [fmt(fps) + ' fps'] : []),
    readbacks + ' readbacks',
  ].join(' / ');
}
export function exportsFor(c: Session) {
  if (!c.firstCompleteMs || dialog.open) return;
  void Video.prepare();
  $<HTMLOptionElement>('[value=seek]', motion).disabled = !c.clock;
  motion.value = c.clock ? 'seek' : 'realtime';
  configure();
  dialog.showModal();
  const close = () => dialog.close();
  c.signal.addEventListener('abort', close, { once: true });
  dialog.onclose = () => {
    c.signal.removeEventListener('abort', close);
    form.onsubmit = null;
  };
  form.onsubmit = async (e) => {
    e.preventDefault();
    if (running) return;
    const config = options();
    running = new AbortController();
    const signal = AbortSignal.any([running.signal, c.signal]);
    for (const field of fields) field.disabled = true;
    cancel.disabled = false;
    submit.disabled = true;
    status.textContent = 'Exporting…';
    try {
      status.textContent = await save(c, config, signal);
    } catch (err) {
      if (signal.aborted || (err instanceof DOMException && err.name === 'AbortError')) {
        status.textContent = 'Cancelled.';
        return;
      }
      record({ type: 'export', name: c.id, format: config.format, ok: false, error: message(err) });
      status.textContent = message(err);
    } finally {
      running = undefined;
      cancel.disabled = true;
      submit.disabled = false;
      for (const field of fields) field.disabled = field.parentElement!.hidden;
    }
  };
}
