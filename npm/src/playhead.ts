/** Playheads, which move the axis coordinate that the views following them show. */

import type * as bindings from '../pkg/latkit.js';
import { Handle, inner, wasm } from './internal.js';

/**
 * A playhead views follow: the axis coordinate they show, such as a time, which moves on its own
 * while it plays. Views that follow it show the same coordinate in the same frame, and the page
 * runs nothing per frame to move them. Scrubbing a view that follows it moves it, and every other
 * view that follows it.
 *
 * ```ts
 * const playhead = new Playhead({ span: [0, duration] });
 * monitor.playhead = map.playhead = playhead;
 * playhead.on('at', (at) => (scrubber.value = String(at)));
 * playhead.play(); // one axis unit per second
 * ```
 */
export class Playhead extends Handle {
  #listeners = new Map<PlayheadEvent, Set<(value: never) => void>>();
  #bound = new Map<PlayheadEvent, bindings.Listener>();

  /** A paused playhead, which plays forward at one axis unit per second once it plays. */
  constructor(
    options: {
      /** The axis coordinate it starts at. Defaults to 0. */
      at?: number;
      /** The coordinates it stays between. Defaults to none. */
      span?: readonly [number, number] | null;
      /** Whether it wraps to the other end of its span instead of stopping. Defaults to false. */
      loop?: boolean;
    } = {},
  ) {
    super(new (wasm().Playhead)(options.at ?? 0), 'Playhead');
    if (options.span) this.span = options.span;
    if (options.loop) this.loop = true;
  }

  /**
   * The axis coordinate it is at. Setting it moves every view that follows it at once, and stops a
   * live playhead.
   */
  get at(): number {
    return playhead(this).at;
  }

  set at(at: number) {
    playhead(this).seek(at);
  }

  /**
   * Axis units per second it moves while it plays, backward when negative. While live, the rate the
   * end of its span moves.
   */
  get rate(): number {
    return playhead(this).rate;
  }

  /**
   * Whether it is moving. A live playhead that reached the end of its span waits there, not
   * playing, until the span grows. `on('playing')` tells each change.
   */
  get playing(): boolean {
    return playhead(this).playing;
  }

  /**
   * Plays at `rate` axis units per second from the next frame, backward when negative. At the end of
   * its span it stops, or wraps to the other end when it loops. A frame moves it at most a quarter
   * second's worth, so a page that stalls or is hidden resumes where it was.
   */
  play(rate = 1): void {
    playhead(this).play(rate);
  }

  /** Stops it where it is, live or not. */
  pause(): void {
    playhead(this).pause();
  }

  /**
   * Whether it plays along the end of its span while the page extends the span as data arrives, as
   * a recording does. It trails the end by a little more than the time between arrivals, at the rate
   * the end moves, so data that arrives in uneven chunks plays at an even pace, and eases to a stop
   * at the end when no more arrives. Turning it on starts at the end. Seeking, playing, or pausing
   * stops it, and turning it off pauses it where it is.
   *
   * ```ts
   * playhead.live = true;
   * // As frames arrive:
   * data.append('Bus', times, { vm });
   * playhead.span = [0, times.at(-1)];
   * ```
   */
  get live(): boolean {
    return playhead(this).live;
  }

  set live(live: boolean) {
    playhead(this).live = live;
  }

  /** The coordinates it stays between, lowest first, or `null` to move anywhere. */
  get span(): readonly [number, number] | null {
    const span = playhead(this).span;
    return span ? [span[0]!, span[1]!] : null;
  }

  set span(span: readonly [number, number] | null) {
    playhead(this).span = span ? Float64Array.from(span) : undefined;
  }

  /** Whether it wraps to the other end of its span instead of stopping. */
  get loop(): boolean {
    return playhead(this).looping;
  }

  set loop(loop: boolean) {
    playhead(this).looping = loop;
  }

  /**
   * Calls `listener` with the coordinate whenever it moves: at most once per frame while it plays,
   * and whenever it is set or scrubbed. Returns a function that stops it.
   */
  on(type: 'at', listener: (at: number) => void): () => void;
  /**
   * Calls `listener` whenever it starts or stops playing, as when it reaches the end of its span or
   * a live playhead waits there for more. Returns a function that stops it.
   */
  on(type: 'playing', listener: (playing: boolean) => void): () => void;
  on(type: PlayheadEvent, listener: (value: never) => void): () => void {
    let set = this.#listeners.get(type);
    if (!set) {
      const listeners = (set = new Set());
      this.#listeners.set(type, listeners);
      // One bindings listener per type, held here: a page that drops the returned function keeps
      // hearing it.
      this.#bound.set(
        type,
        playhead(this).on(type, (value: never) => {
          for (const listener of [...listeners]) listener(value);
        }),
      );
    }
    set.add(listener);
    return () => {
      if (!set.delete(listener) || set.size || this.#listeners.get(type) !== set) return;
      this.#listeners.delete(type);
      this.#bound.get(type)?.free();
      this.#bound.delete(type);
    };
  }

  /** @internal Stops its bindings listeners before its memory is freed. */
  protected override freeing(): void {
    for (const bound of this.#bound.values()) bound.free();
    this.#bound.clear();
    this.#listeners.clear();
  }
}

type PlayheadEvent = 'at' | 'playing';

/** @internal Returns the bindings playhead of `owner`. */
export function playhead(owner: Playhead): bindings.Playhead {
  return inner<bindings.Playhead>(owner);
}
