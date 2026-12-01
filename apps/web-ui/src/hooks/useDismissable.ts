import { useEffect, useRef, type RefObject } from 'react';
import { pushLayer } from './layerStack';

/** Escape and outside-pointer dismissal for popovers. Escape returns focus to the trigger. */
export function useDismissable(
  open: boolean,
  onDismiss: () => void,
  container: RefObject<HTMLElement | null>,
  trigger?: RefObject<HTMLElement | null>,
): void {
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;

  useEffect(() => {
    if (!open) return;
    const layer = pushLayer();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !layer.isTop()) return;
      event.stopImmediatePropagation();
      dismiss.current();
      trigger?.current?.focus();
    };
    const onPointerDown = (event: PointerEvent) => {
      // Only the top layer dismisses on outside presses: a click inside a dialog opened above this
      // popover (Droplet Studio over the teammate drawer) is not "outside" in any useful sense.
      if (!layer.isTop()) return;
      const target = event.target as Node;
      if (container.current?.contains(target) || trigger?.current?.contains(target)) return;
      dismiss.current();
    };
    document.addEventListener('keydown', onKeyDown);
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => {
      layer.release();
      document.removeEventListener('keydown', onKeyDown);
      document.removeEventListener('pointerdown', onPointerDown, true);
    };
  }, [open, container, trigger]);
}
