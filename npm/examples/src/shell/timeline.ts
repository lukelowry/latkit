/**
 * A page's timeline: playback under the canvas for a playhead every view of the page follows. A
 * live timeline sits on the newest sample, moved there as the page extends it, and spans the last
 * `keep` seconds. A recorded timeline plays its span in a loop.
 */
import { Playhead } from 'latkit';
import { h } from './dom.js';
import type { Timeline as Shown, TimelineOptions } from './page.js';

export class Timeline implements Shown {
  mode: 'live' | 'playing' | 'paused';
  /** The playhead the page's views follow. */
  readonly playhead: Playhead;
  #span: readonly [number, number];
  /** The first coordinate a live timeline was extended to, where its span starts. */
  #first?: number;
  readonly #rates: readonly number[];
  #rate = 0;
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
    const { span, replay } = options;
    this.#span = span ?? [0, 0];
    this.#rates = options.rates ?? [1];
    this.mode = span ? 'playing' : 'live';
    this.playhead = new Playhead({ span: this.#span, atEnd: span ? 'loop' : 'wait' });
    const transport = h('div', { class: 'transport' }, this.#toggle);
    const flip = () => (this.mode === 'paused' ? this.play() : this.#pause());
    this.#toggle.addEventListener('click', flip, { signal });
    key('k', flip);
    this.#slider.addEventListener('input', () => this.#seek(this.#slider.valueAsNumber), {
      signal,
    });
    // R replays the last seconds of a live timeline, or plays a recorded one at its next rate.
    const again = replay ? () => this.replay() : this.#rates.length > 1 && (() => this.#speed());
    if (again) {
      const button = h(
        'button',
        { type: 'button' },
        replay ? 'Replay' : 'Speed',
        h('kbd', {}, 'R'),
      );
      button.addEventListener('click', again, { signal });
      key('r', again);
      transport.append(button);
    }
    transport.append(this.#time);
    footer.append(transport, this.#slider);
    this.#range();
    document.addEventListener('visibilitychange', () => document.hidden && this.#pause(), {
      signal,
    });
    this.playhead.on('at', (at) => {
      this.#show(at);
      if (span) return;
      const end = at >= this.#span[1];
      // Dragging the playhead or clicking a view moves it off the end, which leaves live, and a
      // replay that reaches the end waits there, live.
      if (this.mode === 'live' && !end) this.#pause();
      else if (this.mode === 'playing' && end) this.#set('live');
    });
    this.playhead.play(this.#rates[0]);
    signal.addEventListener('abort', () => this.playhead.destroy());
    this.#label();
  }

  get at(): number {
    return this.playhead.at;
  }

  /** Goes live at the end of the recording, or plays a recorded span on. */
  play(): void {
    if (this.options.span) this.#set('playing');
    else {
      this.#set('live');
      this.playhead.at = this.#span[1];
    }
    this.playhead.play(this.#rates[this.#rate]);
  }

  /** Plays the last `replay.seconds` at `replay.rate`, then goes live. */
  replay(): void {
    const { replay } = this.options;
    if (!replay) return;
    this.#set('playing');
    this.playhead.at = Math.max(this.#span[0], this.#span[1] - replay.seconds);
    this.playhead.play(replay.rate);
  }

  extend(end: number): void {
    this.#first ??= end;
    this.#span = [Math.max(this.#first, end - (this.options.keep ?? Infinity)), end];
    this.playhead.span = this.#span;
    this.#range();
  }

  /** Plays at the next of the rates. */
  #speed(): void {
    this.#rate = (this.#rate + 1) % this.#rates.length;
    this.#set('playing');
    this.playhead.play(this.#rates[this.#rate]);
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
    this.#toggle.textContent =
      this.mode !== 'paused' ? 'Pause' : this.options.span ? 'Play' : 'Live';
    this.#toggle.append(h('kbd', {}, 'K'));
  }

  /** Sets the slider's ends to the span. */
  #range(): void {
    this.#slider.min = String(this.#span[0]);
    this.#slider.max = String(Math.max(this.#span[1], this.#span[0] + 1e-3));
  }

  /** Shows where the playhead is, whenever it moves. */
  #show(at: number): void {
    this.#slider.value = String(at);
    this.#time.value = `${at.toFixed(2)} s`;
    this.options.show?.(at);
  }
}
