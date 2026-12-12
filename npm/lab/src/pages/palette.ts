import { colormaps, type CustomColormap, type ColormapName } from 'latkit';
import { choice } from '../shell/page.ts';
const spectrum: CustomColormap = {
  kind: 'sequential',
  colors: ['#6cf0d3', '#52c5ff', '#8493ff', '#bd8bef', '#ffaf82'],
};
const maps = Object.fromEntries(
  colormaps()
    .filter((m) => m.kind !== 'categorical')
    .map((m) => [m.label, m.name]),
);
export const choiceMap = () =>
  choice<ColormapName | 'lab'>('Colormap', { Spectrum: 'lab', ...maps });
export const palette = (name: ColormapName | 'lab') => (name === 'lab' ? spectrum : name);
