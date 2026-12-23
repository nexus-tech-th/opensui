import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  isCapacitorRuntime,
  isExternalUrlSafe,
  isNativeMobileShell,
  mobilePlatform,
  openExternalUrl,
  readSafeAreaMode,
  triggerHaptic,
  type CapacitorRuntime,
} from './mobile';

type MutableGlobal = typeof globalThis & { Capacitor?: unknown };

function setCapacitor(value: CapacitorRuntime | Record<string, unknown> | undefined) {
  const g = globalThis as MutableGlobal;
  if (value === undefined) {
    delete g.Capacitor;
  } else {
    g.Capacitor = value;
  }
}

function setViewportMeta(content: string | null) {
  const existing = document.querySelector('meta[name="viewport"]');
  if (existing) existing.remove();
  if (content !== null) {
    const meta = document.createElement('meta');
    meta.setAttribute('name', 'viewport');
    meta.setAttribute('content', content);
    document.head.appendChild(meta);
  }
}

afterEach(() => {
  setCapacitor(undefined);
  setViewportMeta(null);
  vi.restoreAllMocks();
});

describe('mobile runtime detection', () => {
  it('falls back cleanly to web when Capacitor is absent', () => {
    expect(isCapacitorRuntime()).toBe(false);
    expect(mobilePlatform()).toBe('web');
    expect(isNativeMobileShell()).toBe(false);
    expect(readSafeAreaMode()).toBe('standard');
  });

  it('ignores non-bridge Capacitor values', () => {
    setCapacitor({});
    expect(isCapacitorRuntime()).toBe(false);
    expect(mobilePlatform()).toBe('web');
    expect(isNativeMobileShell()).toBe(false);
  });

  it('detects mocked Capacitor iOS native shell', () => {
    setCapacitor({
      getPlatform: () => 'ios',
      isNativePlatform: () => true,
    });
    expect(isCapacitorRuntime()).toBe(true);
    expect(mobilePlatform()).toBe('ios');
    expect(isNativeMobileShell()).toBe(true);
    expect(readSafeAreaMode()).toBe('native-edge-to-edge');
  });

  it('detects mocked Capacitor Android native shell via legacy isNative flag', () => {
    setCapacitor({
      getPlatform: () => 'Android',
      isNative: true,
    });
    expect(isCapacitorRuntime()).toBe(true);
    expect(mobilePlatform()).toBe('android');
    expect(isNativeMobileShell()).toBe(true);
    expect(readSafeAreaMode()).toBe('native-edge-to-edge');
  });

  it('distinguishes Capacitor web platform from native mobile shells', () => {
    setCapacitor({
      getPlatform: () => 'web',
      isNativePlatform: () => false,
    });
    expect(isCapacitorRuntime()).toBe(true);
    expect(mobilePlatform()).toBe('web');
    expect(isNativeMobileShell()).toBe(false);
    setViewportMeta('width=device-width, initial-scale=1, viewport-fit=cover');
    expect(readSafeAreaMode()).toBe('web-viewport-fit');
  });
});

describe('triggerHaptic', () => {
  it('invokes Capacitor Haptics.impact with mapped style when available', async () => {
    const impact = vi.fn().mockResolvedValue(undefined);
    setCapacitor({
      getPlatform: () => 'ios',
      isNativePlatform: () => true,
      Plugins: { Haptics: { impact } },
    });

    await expect(triggerHaptic('heavy')).resolves.toBe(true);
    expect(impact).toHaveBeenCalledWith({ style: 'HEAVY' });

    await expect(triggerHaptic()).resolves.toBe(true);
    expect(impact).toHaveBeenLastCalledWith({ style: 'LIGHT' });
  });

  it('returns false without throwing when Capacitor Haptics rejects', async () => {
    setCapacitor({
      getPlatform: () => 'android',
      isNativePlatform: () => true,
      Plugins: {
        Haptics: {
          impact: vi.fn().mockRejectedValue(new Error('not implemented')),
        },
      },
    });

    await expect(triggerHaptic('medium')).resolves.toBe(false);
  });

  it('falls back to navigator.vibrate on web and handles missing API', async () => {
    const vibrate = vi.fn(() => true);
    const originalDescriptor = Object.getOwnPropertyDescriptor(navigator, 'vibrate');
    Object.defineProperty(navigator, 'vibrate', { configurable: true, value: vibrate });
    try {
      await expect(triggerHaptic('medium')).resolves.toBe(true);
      expect(vibrate).toHaveBeenCalledWith(20);
    } finally {
      if (originalDescriptor) {
        Object.defineProperty(navigator, 'vibrate', originalDescriptor);
      } else {
        Reflect.deleteProperty(navigator, 'vibrate');
      }
    }

    await expect(triggerHaptic('light')).resolves.toBe(false);
  });
});

describe('external URL safety and opening', () => {
  it('allows only https:// and http:// schemes and rejects dangerous schemes', () => {
    expect(isExternalUrlSafe('https://opensui.dev/docs')).toBe(true);
    expect(isExternalUrlSafe('http://localhost:4310')).toBe(true);
    expect(isExternalUrlSafe('  https://example.com/pr/42  ')).toBe(true);

    for (const unsafe of [
      '',
      '   ',
      'javascript:alert(1)',
      'JAVASCRIPT:alert(document.cookie)',
      'data:text/html,<script>alert(1)</script>',
      'file:///etc/passwd',
      'ftp://example.com/file',
      'blob:https://example.com/id',
      'not a url',
    ]) {
      expect(isExternalUrlSafe(unsafe)).toBe(false);
    }
  });

  it('rejects unsafe URLs before calling native Browser plugin or window.open', async () => {
    const browserOpen = vi.fn().mockResolvedValue(undefined);
    const windowOpen = vi.spyOn(window, 'open').mockImplementation(() => null);
    setCapacitor({
      getPlatform: () => 'ios',
      isNativePlatform: () => true,
      Plugins: { Browser: { open: browserOpen } },
    });

    await expect(openExternalUrl('javascript:alert(1)')).rejects.toThrow('Only http:// and https:// URLs');
    await expect(openExternalUrl('data:text/html,hi')).rejects.toThrow('Only http:// and https:// URLs');
    await expect(openExternalUrl('file:///etc/hosts')).rejects.toThrow('Only http:// and https:// URLs');
    expect(browserOpen).not.toHaveBeenCalled();
    expect(windowOpen).not.toHaveBeenCalled();
  });

  it('opens safe URLs through Capacitor Browser plugin inside native shells', async () => {
    const browserOpen = vi.fn().mockResolvedValue(undefined);
    const windowOpen = vi.spyOn(window, 'open').mockImplementation(() => null);
    setCapacitor({
      getPlatform: () => 'android',
      isNativePlatform: () => true,
      Plugins: { Browser: { open: browserOpen } },
    });

    await openExternalUrl('https://github.com/opensui/opensui');
    expect(browserOpen).toHaveBeenCalledWith({ url: 'https://github.com/opensui/opensui' });
    expect(windowOpen).not.toHaveBeenCalled();
  });

  it('falls back to hardened window.open on web or when Browser plugin fails', async () => {
    const windowOpen = vi.spyOn(window, 'open').mockImplementation(() => null);
    await openExternalUrl('http://127.0.0.1:4310/callback');
    expect(windowOpen).toHaveBeenCalledWith('http://127.0.0.1:4310/callback', '_blank', 'noopener,noreferrer');

    const browserOpen = vi.fn().mockRejectedValue(new Error('plugin missing'));
    setCapacitor({
      getPlatform: () => 'ios',
      isNativePlatform: () => true,
      Plugins: { Browser: { open: browserOpen } },
    });
    await openExternalUrl('https://opensui.dev');
    expect(browserOpen).toHaveBeenCalledWith({ url: 'https://opensui.dev' });
    expect(windowOpen).toHaveBeenLastCalledWith('https://opensui.dev', '_blank', 'noopener,noreferrer');
  });
});
