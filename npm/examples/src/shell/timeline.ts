/**
 * A page's timeline: the recorded span of a dataset with an axis, played live, paused, or
 * replayed, with playback controls under the canvas. It moves a playhead that every view of the
 * page follows. Live, the playhead sits on the newest sample, moved there as each batch lands, and
 * the timeline forgets frames older than the span it keeps.
 */
import { Playhead } from 'latkit';
import { h } from './dom.js';
import type { Timeline as Shown, TimelineOptions } from './page.js';

export class Timeline implements Shown {
  mode: 'live' | 'playing' | 'paused' = 'live';
  /** The playhead the page's views follow. */
  readonly playhead = new Playhead({ span: [0, 0], atEnd: 'wait' });
  #span: readonly [number, number] = [0, 0];
  readonly #toggle = h('button', { type: 'button', class: 'primary' });
  readonly #slider = h('input', {
    type: 'range',
    step: 'any',
    min: 0,
    max: 1,
    'aria-label': 'Time',
  });
  readonly #time = h('output', {}, '0.00 s');

  constructor(
    private readonly options: TimelineOptions,
    footer: HTMLElement,
    key: (key: string, run: () => void) => void,
    signal: AbortSignal,
  ) {
    const transport = h('div', { class: 'transport' }, this.#toggle);
    const flip = () => (this.mode === 'paused' ? this.play() : this.#pause());
    this.#toggle.addEventListener('click', flip, { signal });
    key('k', flip);
    this.#slider.addEventListener('input', () => this.#seek(this.#slider.valueAsNumber), {
      signal,
    });
    if (options.replay) {
      const replay = h('button', { type: 'button' }, 'Replay', h('kbd', {}, 'R'));
      replay.addEventListener('click', () => this.replay(), { signal });
      key('r', () => this.replay());
      transport.append(replay);
    }
    transport.append(this.#time);
    footer.append(transport, this.#slider);
    document.addEventListener('visibilitychange', () => document.hidden && this.#pause(), {
      signal,
    });
    this.playhead.on('at', (at) => {
      this.#show(at);
      const end = at >= this.#span[1];
      // Dragging the playhead or clicking a view moves it off the end, which leaves live, and a
      // replay that reaches the end waits there, live.
      if (this.mode === 'live' && !end) this.#pause();
      else if (this.mode === 'playing' && end) this.#set('live');
    });
    this.playhead.play();
    signal.addEventListener('abort', () => this.playhead.destroy());
    this.#label();
  }

  get at(): number {
    return this.playhead.at;
  }

  /** Goes live: shows the end of the data as it records. */
  play(): void {
    this.#set('live');
    this.playhead.at = this.#span[1];
    this.playhead.play();
  }

  /** Plays the last `replay.seconds` at `replay.rate`, then goes live. */
  replay(): void {
    const { replay } = this.options;
    if (!replay) return;
    this.#set('playing');
    this.playhead.at = Math.max(this.#span[0], this.#span[1] - replay.seconds);
    this.playhead.play(replay.rate);
  }

  /**
   * Runs every animation frame: gives the playhead the data's newest span, forgetting what a live
   * recording no longer keeps.
   */
  tick(): void {
    const span = this.options.data.describe().span;
    if (span && span[1] !== this.#span[1]) {
      const { keep } = this.options;
      if (keep !== undefined && span[1] - span[0] > keep) this.options.data.forget(span[1] - keep);
      this.#span = [Math.max(span[0], span[1] - (keep ?? Infinity)), span[1]];
      this.#slider.min = String(this.#span[0]);
      this.#slider.max = String(Math.max(this.#span[1], this.#span[0] + 1e-3));
      this.playhead.span = this.#span;
    }
  }

  #pause(): void {
    this.#set('paused');
    this.playhead.pause();
  }

  #seek(at: number): void {
    this.#set('paused');
    this.playhead.at = at;
  }

  #set(mode: Timeline['mode']): void {
    const was = this.mode === 'live';
    this.mode = mode;
    this.#label();
    if (was !== (mode === 'live')) this.options.change?.(mode === 'live');
  }

  #label(): void {
    this.#toggle.textContent = this.mode === 'paused' ? 'Live' : 'Pause';
    this.#toggle.append(h('kbd', {}, 'K'));
  }

  /** Shows where the playhead is, whenever it moves. */
  #show(at: number): void {
    this.#slider.value = String(at);
    this.#time.value = `${at.toFixed(2)} s`;
    this.options.show?.(at);
  }
}
