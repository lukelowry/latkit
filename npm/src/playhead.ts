/** Playheads, which move the axis coordinate that the views following them show. */

import type * as bindings from '../pkg/latkit.js';
import { emit, Handle, inner, wasm } from './internal.js';

/**
 * Synchronizes the axis coordinate across views. Playback, dragging the playhead line, and
 * clicking a time plot update all attached views in the same frame.
 *
 * ```ts
 * const playhead = new Playhead({ span: [0, duration] });
 * monitor.playhead = map.playhead = playhead;
 * playhead.on('at', (at) => (slider.value = String(at)));
 * playhead.play(); // one axis unit per second
 * ```
 */
export class Playhead extends Handle {
  #listeners = new Map<PlayheadEvent, Set<(value: never) => void>>();
  #bound = new Map<PlayheadEvent, bindings.Listener>();

  /** Creates a paused playhead. The default playback rate is one axis unit per second. */
  constructor(
    options: {
      /** The axis coordinate it starts at. Defaults to 0. */
      at?: number;
      /** The coordinates it stays between. Defaults to none. */
      span?: readonly [number, number] | null;
      /** What it does at the end of its span. Defaults to `stop`. */
      atEnd?: AtEnd;
    } = {},
  ) {
    super(new (wasm().Playhead)(options.at ?? 0), 'Playhead');
    if (options.span) this.span = options.span;
    if (options.atEnd) this.atEnd = options.atEnd;
  }

  /**
   * Current axis coordinate. Setting it moves every attached view.
   */
  get at(): number {
    return playhead(this).at;
  }

  set at(at: number) {
    playhead(this).seek(at);
  }

  /** Playback rate in axis units per second, backward when negative. */
  get rate(): number {
    return playhead(this).rate;
  }

  /**
   * True during playback, including while waiting for a longer span with `atEnd: 'wait'`.
   */
  get playing(): boolean {
    return playhead(this).playing;
  }

  /**
   * Plays at `rate` axis units per second. Negative rates play backward. Zero or a nonfinite rate
   * pauses playback. Each frame advances by at most 250 ms of playback time.
   */
  play(rate = 1): void {
    playhead(this).play(rate);
  }

  /** Stops it where it is. */
  pause(): void {
    playhead(this).pause();
  }

  /** The coordinates it stays between, lowest first, or `null` to move anywhere. */
  get span(): readonly [number, number] | null {
    const span = playhead(this).span;
    return span ? [span[0]!, span[1]!] : null;
  }

  set span(span: readonly [number, number] | null) {
    playhead(this).span = span ? Float64Array.from(span) : undefined;
  }

  /**
   * Behavior at the end of the span in the current playback direction.
   *
   * ```ts
   * // Catch up at 4x speed, then follow the newest sample.
   * playhead.atEnd = 'wait';
   * playhead.play(4);
   * // As each batch lands:
   * playhead.span = [0, last];
   * ```
   */
  get atEnd(): AtEnd {
    return playhead(this).atEnd as AtEnd;
  }

  set atEnd(atEnd: AtEnd) {
    playhead(this).atEnd = atEnd;
  }

  /**
   * Calls `listener` with the coordinate whenever it moves: at most once per frame while it plays,
   * and whenever it is set or dragged. Returns a function that stops it.
   */
  on(type: 'at', listener: (at: number) => void): () => void;
  /**
   * Calls `listener` when playback starts or stops. Waiting at the end keeps playback active.
   * Returns an unsubscribe function.
   */
  on(type: 'playing', listener: (playing: boolean) => void): () => void;
  on(type: PlayheadEvent, listener: (value: never) => void): () => void {
    let set = this.#listeners.get(type);
    if (!set) {
      const listeners = new Set<(value: never) => void>();
      // One bindings listener per type, held here: a page that drops the returned function keeps
      // hearing it.
      this.#bound.set(
        type,
        playhead(this).on(type, (value: never) => emit(listeners, value)),
      );
      this.#listeners.set(type, (set = listeners));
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

/**
 * Playback behavior at the end of a span.
 *
 * - `stop` pauses playback.
 * - `loop` wraps to the opposite end.
 * - `wait` follows the newest sample as the span grows. Reverse playback stops at the start.
 */
export type AtEnd = 'stop' | 'loop' | 'wait';

/** @internal Returns the bindings playhead of `owner`. */
export function playhead(owner: Playhead): bindings.Playhead {
  return inner<bindings.Playhead>(owner);
}
