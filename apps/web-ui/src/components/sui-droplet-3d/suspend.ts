import { createContext } from 'react';

/** `true` while a modal is open: every droplet behind it stops drawing. */
export const DropletSuspendContext = createContext(false);
