import { useEffect, useRef, type RefObject } from 'react';
import { prefersReducedMotion } from './useReducedMotion';

const SELECTED = '[aria-selected="true"], [aria-current="page"], [aria-pressed="true"], [aria-checked="true"]';

/** Clears the 32px edge fade that `.tab-bar`, `.segmented`, `.tab-strip` and tablists draw. */
const EDGE = 32;

/**
 * Keeps the selected tab or segment visible inside its horizontally scrolling row, on first paint,
 * when the selection changes and when the row is resized. It only ever scrolls that row, never the
 * page. Attach `container` to the element that scrolls.
 *
 *   const tabs = useRef<HTMLDivElement>(null);
 *   useSelectedInView(tabs, activeKey);
 *   return <div ref={tabs} className="tab-bar" role="tablist">…</div>;
 */
export function useSelectedInView(container: RefObject<HTMLElement | null>, selectedKey: unknown, selector: string = SELECTED): void {
  const settled = useRef(false);

  useEffect(() => {
    const row = container.current;
    if (!row) return;

    const reveal = (smooth: boolean) => {
      const item = row.querySelector<HTMLElement>(selector);
      if (!item) return;
      const view = row.getBoundingClientRect();
      const box = item.getBoundingClientRect();
      let delta = 0;
      // Left wins when the item is wider than the row, so its label starts where reading starts.
      if (box.left < view.left + EDGE || box.width > view.width - EDGE * 2) delta = box.left - view.left - EDGE;
      else if (box.right > view.right - EDGE) delta = box.right - view.right + EDGE;
      const limit = Math.max(0, row.scrollWidth - row.clientWidth);
      const left = Math.min(limit, Math.max(0, row.scrollLeft + delta));
      if (Math.abs(left - row.scrollLeft) < 1) return;
      if (typeof row.scrollTo === 'function') row.scrollTo({ left, behavior: smooth && !prefersReducedMotion() ? 'smooth' : 'auto' });
      else row.scrollLeft = left;
    };

    reveal(settled.current);
    settled.current = true;

    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => reveal(false));
    observer.observe(row);
    return () => observer.disconnect();
  }, [container, selectedKey, selector]);
}
