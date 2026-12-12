import type { Shot } from 'latkit';
import type { Session } from './shell/session.ts';

declare global {
  interface Window {
    lab?: { shot: typeof Shot; readonly current?: Session; close: () => void };
  }
}
