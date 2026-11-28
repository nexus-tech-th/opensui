import { createContext, useContext } from 'react';

/** A frozen moment that reads well: eyes open, accessories in place, particles spread out. */
export const STILL_TIME = 0.62;

export const DropletMotionContext = createContext({ reduced: false, detail: 'lite' as 'lite' | 'full' });

export function useDropletMotion() {
  return useContext(DropletMotionContext);
}

/** Animation clock that stands still when the viewer prefers reduced motion. */
export function useMotionClock(): (elapsed: number) => number {
  const { reduced } = useDropletMotion();
  return (elapsed) => (reduced ? STILL_TIME : elapsed);
}
