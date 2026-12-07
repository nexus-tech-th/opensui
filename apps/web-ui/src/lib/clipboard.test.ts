import { describe, expect, it, vi } from 'vitest';
import { copyText } from './clipboard';

describe('copyText clipboard fallback', () => {
  it('uses the selection fallback outside the async clipboard API and restores focus', async () => {
    const button = document.createElement('input');
    button.value = 'keep focus';
    document.body.appendChild(button);
    button.focus();
    button.setSelectionRange(2, 6);
    let copied = '';
    (document as unknown as { execCommand: (command: string) => boolean }).execCommand = vi.fn(() => {
      copied = document.activeElement instanceof HTMLTextAreaElement ? document.activeElement.value : '';
      return true;
    });

    await expect(copyText('copy me on tailscale http')).resolves.toBe(true);
    expect(copied).toBe('copy me on tailscale http');
    expect(document.activeElement).toBe(button);
    expect(button.selectionStart).toBe(2);
    expect(button.selectionEnd).toBe(6);
    expect(document.querySelector('textarea')).toBeNull();
    button.remove();
  });

  it('reports failure instead of throwing when the legacy copy command is unavailable', async () => {
    (document as unknown as { execCommand: (command: string) => boolean }).execCommand = vi.fn(() => false);
    await expect(copyText('secret-free text')).resolves.toBe(false);
  });
});
