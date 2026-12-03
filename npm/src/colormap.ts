/** The colormap catalog, and colormaps as CSS gradients for legends drawn in HTML. */

import { CATALOG } from './catalog.js';
import type { Colormap } from './inputs.js';
import type { Color } from './scene.js';
import { wasm } from './internal.js';

/** Options for {@link colormapCss}. */
export interface ColormapCssOptions {
  /** The CSS gradient direction. Defaults to `'to right'`. */
  direction?: string;
  /** The background the colors keep their contrast with. Defaults to the dark theme's. */
  background?: Color;
  /**
   * The least contrast ratio with `background` the colors keep, as a theme's `contrast` sets it.
   * Defaults to 1, which changes no color.
   */
  contrast?: number;
}

/**
 * Returns a CSS `linear-gradient(...)` with the colors a view draws for `map`, a catalog name or a
 * custom colormap. Give the view's `background` and the `contrast` of the mark's theme, and the
 * gradient shows the colors the mark draws. A categorical map gives one solid band per category.
 */
export function colormapCss(
  map: Colormap,
  { direction = 'to right', background = '#0f141a', contrast = 1 }: ColormapCssOptions = {},
): string {
  return wasm().colormapCss(JSON.stringify(map), direction, JSON.stringify(background), contrast);
}

/**
 * Returns the catalog's colormaps in order, each with its name, its label such as `'Red / Blue'`,
 * its kind, and its colors as a custom colormap takes them. Needs no WebAssembly.
 */
export function colormaps(): typeof CATALOG {
  return CATALOG;
}
