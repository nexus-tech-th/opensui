import type { KeyboardEvent as ReactKeyboardEvent } from 'react';

/**
 * Shared roving-tab keyboard movement for horizontal strips. Vertical arrows may be opted into
 * for strips that already supported them; Home and End always move to the edges.
 */
export function handleHorizontalTabKeys<K extends string>(
  event: ReactKeyboardEvent<HTMLElement>,
  keys: readonly K[],
  current: K,
  select: (next: K) => void,
  options: { vertical?: boolean } = {},
): boolean {
  const forward = event.key === 'ArrowRight' || (options.vertical && event.key === 'ArrowDown');
  const backward = event.key === 'ArrowLeft' || (options.vertical && event.key === 'ArrowUp');
  if (!forward && !backward && event.key !== 'Home' && event.key !== 'End') return false;
  if (keys.length === 0) return false;
  event.preventDefault();
  const currentIndex = Math.max(0, keys.indexOf(current));
  const nextIndex = event.key === 'Home'
    ? 0
    : event.key === 'End'
      ? keys.length - 1
      : (currentIndex + (forward ? 1 : -1) + keys.length) % keys.length;
  select(keys[nextIndex]);
  return true;
}
