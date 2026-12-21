import {
  View,
  Table,
  colormapCss,
  type Colormap,
  type Rect,
  type Scene,
  type Hit,
  type Source,
} from 'latkit';
import type { Action, Context, Settings, ViewOptions, TimelineOptions, Values } from './page.ts';
import { Timeline } from './timeline.ts';
import { $, button, el, fail, fmt, group, frame, message, mb } from '../ui.ts';

export type State = Values<Settings>;
const narrow = matchMedia('(max-width:740px)');
function place(r: Rect): Rect {
  return narrow.matches && r[2] < 1 && r[3] === 1 ? [r[1], r[0], r[3], r[2]] : r;
}

// Scene tables can supply sources directly, without a separate View.sources entry.
export function sources(view: View) {
  const found = new Map<string, Source>(view.sources.map((d) => [d.name, d]));
  const seen = new WeakSet<object>();
  function walk(x: unknown) {
    if (!x || typeof x !== 'object' || seen.has(x) || ArrayBuffer.isView(x)) return;
    seen.add(x);
    if (x instanceof Table) {
      found.set(x.source.name, x.source);
      return;
    }
    Object.values(x).forEach(walk);
  }
  walk(view.scene.marks);
  return [...found.values()];
}

type LogEntry = { type: string; ms: number; value: unknown };
export class Session implements Context<State> {
  readonly canvas = el('canvas');
  readonly #controller = new AbortController();
  readonly signal = this.#controller.signal;
  readonly keys = new Map<string, () => unknown>();
  readonly views: View[] = [];
  readonly labels: string[] = [];
  readonly events: LogEntry[] = [];
  readonly #redraw: (() => void)[] = [];
  readonly #steps: ((seconds: number) => void)[] = [];
  readonly #start = performance.now();
  clock?: Timeline;
  frozen = false;
  firstCompleteMs = 0;
  fps = 0;
  active = 0;
  hit?: Hit;
  error?: string;
  onPick = () => {};
  refresh = () => {};

  readonly id: string;
  readonly settings: State;

  constructor(id: string, settings: State, title: string) {
    this.id = id;
    this.settings = settings;
    this.canvas.tabIndex = 0;
    this.canvas.setAttribute('aria-label', title);
    $('#drawing').replaceChildren(this.canvas);
  }
  get selected() {
    return this.views[this.active]!;
  }
  get gpu() {
    return this.views[0]!.gpu;
  }

  fail = (reason: unknown) => {
    if (this.signal.aborted) return;
    this.error = message(reason);
    $('#load').hidden = true;
    fail(reason);
  };
  detail = (value: string) => {
    if (!this.signal.aborted) $('#detail').textContent = value;
  };
  caption = (value: string) => {
    if (!this.signal.aborted) $('#caption').textContent = value;
  };
  view = async (
    draw: (s: State) => Scene,
    { region = [0, 0, 1, 1], label, ...options }: ViewOptions = {},
  ) => {
    const { signal, canvas, settings } = this;
    signal.throwIfAborted();
    const view = await View.create(canvas, draw(settings), {
      interactivePixelRatio: 1.5,
      ...options,
      region: place(region),
      signal,
    });
    if (signal.aborted) {
      view.destroy();
      signal.throwIfAborted();
    }
    this.views.push(view);
    this.labels.push(label ?? 'View ' + this.views.length);
    this.#redraw.push(() => {
      view.scene = draw(settings);
    });
    if (this.clock) view.playhead = this.clock.playhead;
    narrow.addEventListener(
      'change',
      () => {
        view.region = place(region);
      },
      { signal },
    );
    view.on('error', this.fail);
    view.on('failures', (errors) => {
      if (errors.length) this.fail(errors[0]);
    });
    for (const type of ['selection', 'open', 'menu', 'drag', 'connect', 'delete'] as const)
      view.on(type, (e) => this.log(type, e));
    for (const type of ['domains', 'waiting', 'camera', 'area', 'at'] as const)
      view.on(type, (e) => {
        if (!$('#inspect').hidden) this.log(type, e);
      });
    for (const type of ['click', 'hovered'] as const)
      view.on(type, (e) => {
        const tip = $('#hover'),
          hit = e.hit;
        if (!hit) {
          tip.hidden = true;
          return;
        }
        if (type === 'click') {
          this.active = this.views.indexOf(view);
          this.hit = hit;
          this.onPick();
        }
        this.log(type, e);
        const { row, sample } = hit;
        tip.textContent =
          row.table +
          ' ' +
          row.id +
          (sample
            ? '\n' +
              fmt(sample.at) +
              ' s   ' +
              fmt(sample.value) +
              (sample.across == null ? '' : '\nx  ' + fmt(sample.across))
            : '');
        tip.hidden = false;
        const [x, y] = e.trigger.point;
        tip.style.left =
          Math.max(
            0,
            Math.min(
              canvas.clientWidth - tip.offsetWidth - 5,
              x + view.region[0] * canvas.clientWidth + 16,
            ),
          ) + 'px';
        tip.style.top =
          Math.max(
            3,
            Math.min(
              canvas.clientHeight - tip.offsetHeight - 5,
              y + view.region[1] * canvas.clientHeight + 15,
            ),
          ) + 'px';
      });
    return view;
  };
  redraw() {
    for (const update of this.#redraw) update();
  }
  log(type: string, value: unknown) {
    const ms = Math.round(performance.now() - this.#start);
    if (this.events[0]?.type === type && ms - this.events[0].ms < 150) this.events.shift();
    this.events.unshift({ type, ms, value });
    if (this.events.length > 40) this.events.pop();
  }
  link = (...views: View[]) => {
    for (const a of views)
      for (const b of views)
        if (a !== b) {
          a.on('hovered', (e) => (b.hovered = e.hit?.row ?? null));
          a.on('selection', (e) => (b.selection = e.rows));
        }
  };
  timeline = (options: TimelineOptions = {}) => {
    this.signal.throwIfAborted();
    this.clock = new Timeline(
      options,
      $('#transport'),
      (k, fn) => this.keys.set(k, fn),
      this.signal,
    );
    for (const view of this.views) view.playhead = this.clock.playhead;
    return this.clock;
  };
  frame = (step: (dt: number) => void) => this.#steps.push(step);
  fit = () => Promise.all(this.views.map((v) => v.fit(undefined, { signal: this.signal })));
  actions = (title: string, actions: readonly Action[]) => {
    if (this.signal.aborted) return;
    const row = el('div', 'row');
    for (const { label, run, key, release } of actions) {
      const b = button(label, release ? () => {} : run);
      if (key) {
        this.keys.set(key.toLowerCase(), run);
        b.title = key.toUpperCase();
        if (release)
          document.addEventListener(
            'keyup',
            (e) => {
              if (e.key.toLowerCase() === key.toLowerCase()) release();
            },
            { signal: this.signal },
          );
      }
      if (release) {
        b.onpointerdown = run;
        b.onblur = release;
        b.onkeydown = (e) => {
          if (!e.repeat && ['Enter', ' '].includes(e.key)) run();
        };
        b.onkeyup = (e) => {
          if (['Enter', ' '].includes(e.key)) release();
        };
        for (const type of ['pointerup', 'pointerleave', 'pointercancel'])
          b.addEventListener(type, release);
      }
      row.append(b);
    }
    $('#actions').append(group(title, row));
  };
  series = (title: string, items: readonly { label: string; color: string }[]) => {
    if (this.signal.aborted) return;
    const row = el('div', 'row keys');
    for (const { label, color } of items) {
      const swatch = el('i');
      swatch.style.background = color;
      row.append(el('span', 'key', swatch, label));
    }
    $('#series').append(group(title, row));
  };
  scale = (title: string, low: string, high: string, map: Colormap) => {
    if (this.signal.aborted) return;
    const ramp = el('span');
    ramp.style.background = colormapCss(map);
    ramp.style.flex = '1';
    ramp.style.height = '6px';
    $('#series').replaceChildren(group(title, el('div', 'key', low, ramp, high)));
  };
  metrics() {
    return {
      scene: this.id,
      settings: { ...this.settings },
      firstCompleteMs: this.firstCompleteMs,
      fps: this.fps,
      measuredAt: new Date().toISOString(),
      views: this.views.map((v) => ({ stats: v.stats, waiting: v.waiting, domains: v.domains })),
      gpu: this.gpu.work,
      resident: this.gpu.resident,
      budget: this.gpu.budget,
    };
  }
  async start() {
    const { views, signal } = this;
    if (!views.length) throw Error('No views');
    if (this.#steps.length) {
      let last: number | undefined;
      const off = this.gpu.on('frame', (now) => {
        const dt = last === undefined ? 0 : Math.min(0.1, (now - last) / 1000);
        last = now;
        if (this.frozen || (this.clock && this.clock.mode !== 'live')) return;
        try {
          for (const step of this.#steps) step(dt);
        } catch (e) {
          this.fail(e);
        }
      });
      signal.addEventListener('abort', off, { once: true });
    }
    const cells = ['FPS', 'CPU', 'GPU', 'VRAM', 'Draw calls', 'Readbacks'].map((name) => {
      const value = el('b', '', '—');
      $('#numbers').append(el('div', '', name, value));
      return value;
    });
    let last = this.#start,
      prior = 0;
    const sample = () => {
      const now = performance.now(),
        stats = views.map((v) => v.stats);
      const sum = (k: 'cpuMs' | 'gpuMs' | 'draws') => stats.reduce((n, s) => n + s[k], 0);
      const count = Math.max(...stats.map((s) => s.frames));
      this.fps = Math.round(((count - prior) * 1000) / Math.max(1, now - last));
      last = now;
      prior = count;
      const values = [
        this.fps || 'Idle',
        fmt(sum('cpuMs')) + ' ms',
        sum('gpuMs') ? fmt(sum('gpuMs')) + ' ms' : '—',
        mb(this.gpu.resident),
        fmt(sum('draws')),
        fmt(this.gpu.work.readbacks),
      ];
      cells.forEach((cell, i) => (cell.textContent = String(values[i])));
      if (!this.firstCompleteMs)
        $('#load').textContent = views.flatMap((v) => v.waiting).join(' / ') || 'Loading…';
      this.refresh();
    };
    const timer = window.setInterval(sample, 500);
    signal.addEventListener('abort', () => clearInterval(timer), { once: true });
    while (!signal.aborted && !this.error && !views.every((v) => v.complete)) await frame();
    if (signal.aborted || this.error) return;
    this.firstCompleteMs = performance.now() - this.#start;
    $('#load').hidden = true;
    $<HTMLButtonElement>('#export').disabled = false;
    sample();
  }
  close() {
    if (this.signal.aborted) return;
    for (const v of this.views) v.destroy();
    this.#controller.abort();
    this.canvas.remove();
  }
}
