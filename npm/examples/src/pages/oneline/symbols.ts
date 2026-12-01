import type { Theme } from 'latkit';

/** Drafting inks and paper shared by the Hawaii drawing and the one-line editor. */
export const LOW = '#36424d',
  HIGH = '#9b6a16',
  INK = '#22292e';
export const PAPER = {
  base: 'light',
  background: '#ffffff',
  text: { color: '#171c20', font: 'Arial, sans-serif', halo: 0 },
} satisfies Theme;

/** A generator, a load, and a capacitor, as SVG path data in a box from -1 to 1. */
export const DEVICES = [
  'M-1 0A1 1 0 1 0 1 0A1 1 0 1 0-1 0ZM-.55 0C-.4-.55-.15-.55 0 0S.4 .55 .55 0',
  'M-.7-.6H.7L0 .9Z',
  'M0-1V-.2M-.8-.2H.8M-.8 .2H.8M0 .2V1',
];
/** A transformer's two windings, one after the other along its line. */
export const TRANSFORMER =
  'M0-.9A.5 .5 0 1 0 0 .1A.5 .5 0 1 0 0-.9ZM0-.1A.5 .5 0 1 0 0 .9A.5 .5 0 1 0 0-.1Z';
