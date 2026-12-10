import { start } from './shell/shell.js';
import './shell/style.css';

start([
  { id: 'grids', title: 'Power grids', load: () => import('./pages/grids/index.js') },
  { id: 'oneline', title: 'One-line', load: () => import('./pages/oneline/index.js') },
  { id: 'editor', title: 'One-line editor', load: () => import('./pages/oneline/editor.js') },
  { id: 'bunny', title: 'Soft body', load: () => import('./pages/bunny/index.js') },
  { id: 'orbits', title: 'Orbits', load: () => import('./pages/orbits.js') },
  { id: 'telemetry', title: 'Telemetry', load: () => import('./pages/telemetry.js') },
  { id: 'chaos', title: 'Chaos', load: () => import('./pages/chaos.js') },
  { id: 'gallery', title: 'Gallery', load: () => import('./pages/gallery.js') },
]);
