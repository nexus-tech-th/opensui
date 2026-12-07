/** Clipboard copy that also works on Tailscale HTTP origins, which are not secure contexts. */
export async function copyText(text: string): Promise<boolean> {
  const secureEnough = typeof window !== 'undefined' && window.isSecureContext !== false;
  if (secureEnough && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to the selection-based path used by older and non-secure browsers.
    }
  }
  if (typeof document === 'undefined') return false;
  const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const textSelection = active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement
    ? { start: active.selectionStart, end: active.selectionEnd, direction: active.selectionDirection }
    : null;
  const selection = window.getSelection()?.rangeCount ? window.getSelection()?.getRangeAt(0).cloneRange() : null;
  const scratch = document.createElement('textarea');
  scratch.value = text;
  scratch.setAttribute('readonly', '');
  scratch.setAttribute('aria-hidden', 'true');
  scratch.tabIndex = -1;
  scratch.style.position = 'fixed';
  scratch.style.top = '0';
  scratch.style.left = '0';
  scratch.style.width = '1px';
  scratch.style.height = '1px';
  scratch.style.padding = '0';
  scratch.style.border = '0';
  scratch.style.opacity = '0';
  scratch.style.pointerEvents = 'none';
  try {
    document.body.appendChild(scratch);
    scratch.focus({ preventScroll: true });
    scratch.select();
    scratch.setSelectionRange(0, text.length);
    return document.execCommand('copy');
  } catch {
    return false;
  } finally {
    scratch.remove();
    if (active?.isConnected) active.focus({ preventScroll: true });
    if (textSelection && (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement)) {
      active.setSelectionRange(textSelection.start, textSelection.end, textSelection.direction ?? undefined);
    }
    if (selection) {
      const current = window.getSelection();
      current?.removeAllRanges();
      current?.addRange(selection);
    }
  }
}
