/**
 * What an example page declares: its settings, which the shell shows as controls, and an `open`
 * function that builds its data and views. Each view's scene is a function of the settings. The
 * shell redraws it whenever a setting changes, so a page has no code that restyles its views.
 */
import type { Camera, Rect, Scene, Source, View } from 'latkit';

/** One value of a page's settings and the control that sets it. */
export type Setting<T> = {
  readonly label: string;
  readonly value: T;
  /** The side panel section it shows in. Defaults to `Settings`. */
  readonly section?: string;
  /** A key that changes it: a toggle flips, and a choice steps to its next option. */
  readonly key?: string;
  /** Whether a change opens the page again, for a setting that decides what the page builds. */
  readonly reopens?: boolean;
  /** Whether it applies, given the page's settings. Its control is disabled while it does not. */
  readonly applies?: (settings: Readonly<Record<string, unknown>>) => boolean;
} & (
  | { readonly kind: 'choice'; readonly options: readonly (readonly [string, T])[] }
  | { readonly kind: 'toggle' }
  | {
      readonly kind: 'range';
      readonly min: number;
      readonly max: number;
      readonly step: number;
      readonly format: (value: number) => string;
    }
);

type Where = Pick<Setting<unknown>, 'section' | 'key' | 'reopens' | 'applies'>;

/** A dropdown of `options`, keyed by their labels. Defaults to the first option. */
export function choice<const T>(
  label: string,
  options: Readonly<Record<string, T>>,
  where: Where & { value?: T } = {},
): Setting<T> {
  const entries = Object.entries(options);
  return {
    kind: 'choice',
    label,
    options: entries,
    value: where.value ?? entries[0]![1],
    ...where,
  };
}

/** A toggle button. Defaults to off. */
export function toggle(label: string, where: Where & { value?: boolean } = {}): Setting<boolean> {
  return { kind: 'toggle', label, ...where, value: where.value ?? false };
}

/** A slider. */
export function range(
  label: string,
  o: { min: number; max: number; step: number; value: number; format: (value: number) => string },
  where: Where = {},
): Setting<number> {
  return { kind: 'range', label, ...o, ...where };
}

export type Settings = Readonly<Record<string, Setting<unknown>>>;
/** The current values of `S`. */
export type Values<S extends Settings> = { -readonly [K in keyof S]: S[K]['value'] };

/** A button, also run by its key. */
export interface Action {
  readonly label: string;
  readonly key?: string;
  readonly run: () => void;
  /** Runs `run` on press and `release` on release, for an action held down. */
  readonly release?: () => void;
}

/** A page's playback: a recording growing live, which it can pause or replay, or a recorded span. */
export interface Timeline {
  readonly mode: 'live' | 'playing' | 'paused';
  /** The axis coordinate every view of the page shows. */
  readonly at: number;
  /** Goes live, at the end of the recording, or plays a recorded span. */
  play(): void;
  /** Extends a live timeline to `end`, the newest coordinate the page recorded. */
  extend(end: number): void;
}

export interface TimelineOptions {
  /** A recorded span, played in a loop. Without one, the timeline is live: the page extends it. */
  span?: readonly [number, number];
  /** The seconds a live timeline spans, back from its end. Defaults to all of it. */
  keep?: number;
  /** The rates R steps through, the first played. Defaults to `[1]`. */
  rates?: readonly number[];
  /** Plays back the last `seconds` of a live timeline at `rate`, by R. */
  replay?: { seconds: number; rate: number };
  /** Called when the playhead moves to coordinate `at`. */
  show?(at: number): void;
  /** Called when the timeline goes live or stops being live. */
  change?(live: boolean): void;
}

export interface ViewOptions {
  region?: Rect;
  camera?: Camera;
  label?: string;
  /** Datasets to draw besides those the scene names. */
  sources?: readonly Source[];
}

/** What a page can do while it is open. Everything made through it closes with the page. */
export interface Context<V> {
  /** The canvas shared by this page's views. */
  readonly canvas: HTMLCanvasElement;
  /** The current settings. */
  readonly settings: Readonly<V>;
  /** Aborted when the page closes. */
  readonly signal: AbortSignal;
  /**
   * Creates a view on the page's canvas, in `region`, that draws `scene` for the current settings
   * and redraws it after each change. Without a camera, it frames everything drawn.
   */
  view(scene: (settings: V) => Scene, options?: ViewOptions): Promise<View>;
  /** Adds buttons to the side panel, in section `title`. */
  actions(title: string, actions: readonly Action[]): void;
  /**
   * Shows playback under the canvas, for a playhead every view of the page follows. Live, it sits
   * on the newest sample the page records. Paused or replaying, it shows earlier frames.
   */
  timeline(options?: TimelineOptions): Timeline;
  /** Shares the selection and hover of `views`, as each changes. */
  link(...views: readonly View[]): void;
  /** Calls `step` every animation frame while the page is live, with the seconds since the last. */
  frame(step: (dt: number) => void): void;
  /** Lists the colors of a view's series in the side panel. */
  series(title: string, items: readonly { label: string; color: string }[]): void;
  /** Shows short text in the header, such as the page's counts or what is loading. */
  detail(text: string): void;
  /** Shows a short instruction or data credit under the canvas. */
  caption(text: string): void;
  /** Shows the page as failed with `error`, such as from work it finishes after opening. */
  fail(error: unknown): void;
}

/** Nothing, or a function to run once the views draw the new settings. */
export type Changed = void | (() => void);

/** What a page returns from `open`. */
export interface Opened<V> {
  /**
   * Called when setting `key` changes, before the views draw the new settings. It may return a
   * function to run once they do, such as one that frames what they now draw.
   */
  change?(settings: V, key: keyof V): Changed | Promise<Changed>;
}

export interface Page<S extends Settings = Settings> {
  readonly settings?: S;
  /** Whether hovering or clicking a row shows its fields in the side panel. Defaults to true. */
  readonly inspect?: boolean;
  open(context: Context<Values<S>>): Promise<Opened<Values<S>> | void>;
}

/** Declares a page, typing its settings' values. */
export function page<S extends Settings>(page: Page<S>): Page<S> {
  return page;
}
