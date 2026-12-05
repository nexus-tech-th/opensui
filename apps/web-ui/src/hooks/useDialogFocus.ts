import { useEffect, useRef, type RefObject } from 'react';
import { dropletBarrierFor, registerOccluder } from '../components/sui-droplet-3d/viewRegistry';
import { pushLayer } from './layerStack';

const FOCUSABLE =
  'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * Modal dialog keyboard behaviour: moves focus in, keeps Tab inside, closes on Escape, and gives
 * focus back to whatever opened the dialog.
 */
export function useDialogFocus(
  open: boolean,
  onClose: () => void,
  dialog: RefObject<HTMLElement | null>,
  initialFocus?: RefObject<HTMLElement | null>,
): void {
  const close = useRef(onClose);
  close.current = onClose;

  useEffect(() => {
    if (!open) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const layer = pushLayer();
    const releaseDropletBarrier = dialog.current ? registerOccluder(dropletBarrierFor(dialog.current)) : undefined;
    // Hidden controls (a `md:hidden` close button, a collapsed section) must not anchor the Tab loop.
    const focusables = () =>
      Array.from(dialog.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? []).filter(
        (element) => !element.closest('[hidden], [inert]') && (element.checkVisibility?.({ visibilityProperty: true }) ?? true),
      );
    (initialFocus?.current ?? focusables()[0] ?? dialog.current)?.focus();

    const onKeyDown = (event: KeyboardEvent) => {
      if (!layer.isTop()) return;
      if (event.key === 'Escape') {
        // Another layer's listener sits on this same node, so stop it too.
        event.stopImmediatePropagation();
        event.stopPropagation();
        close.current();
        return;
      }
      if (event.key !== 'Tab') return;
      const items = focusables();
      if (items.length === 0) return;
      const first = items[0];
      const last = items[items.length - 1];
      const inside = dialog.current?.contains(document.activeElement) ?? false;
      if (event.shiftKey && (!inside || document.activeElement === first)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (!inside || document.activeElement === last)) {
        event.preventDefault();
        first.focus();
      }
    };

    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      releaseDropletBarrier?.();
      layer.release();
      if (opener?.isConnected) opener.focus();
    };
  }, [open, dialog, initialFocus]);
}
