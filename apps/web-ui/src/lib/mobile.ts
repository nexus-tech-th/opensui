/**
 * Safe, zero-dependency bridge for Capacitor native mobile shells (iOS / Android).
 * Falls back cleanly in browsers, PWAs, and desktop Tauri shells without requiring
 * `@capacitor/*` packages in the web bundle.
 */

export type MobilePlatform = 'ios' | 'android' | 'web';
export type HapticStyle = 'light' | 'medium' | 'heavy';
export type SafeAreaMode = 'native-edge-to-edge' | 'web-viewport-fit' | 'standard';

type CapacitorImpactStyle = 'LIGHT' | 'MEDIUM' | 'HEAVY';

interface CapacitorHapticsPlugin {
  impact?: (options: { style: CapacitorImpactStyle }) => Promise<void> | void;
}

interface CapacitorBrowserPlugin {
  open?: (options: { url: string }) => Promise<void> | void;
}

interface CapacitorPlugins {
  Haptics?: CapacitorHapticsPlugin;
  Browser?: CapacitorBrowserPlugin;
}

export interface CapacitorRuntime {
  getPlatform?: () => string;
  isNativePlatform?: () => boolean;
  isNative?: boolean;
  Plugins?: CapacitorPlugins;
}

type CapacitorGlobalThis = typeof globalThis & {
  Capacitor?: CapacitorRuntime;
};

const HAPTIC_IMPACT_MAP: Record<HapticStyle, CapacitorImpactStyle> = {
  light: 'LIGHT',
  medium: 'MEDIUM',
  heavy: 'HEAVY',
};

const HAPTIC_VIBRATE_MS: Record<HapticStyle, number> = {
  light: 10,
  medium: 20,
  heavy: 32,
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function getCapacitorRuntime(): CapacitorRuntime | null {
  const candidate: unknown = (globalThis as CapacitorGlobalThis).Capacitor;
  if (!isRecord(candidate)) return null;
  const looksLikeBridge =
    typeof candidate.getPlatform === 'function'
    || typeof candidate.isNativePlatform === 'function'
    || typeof candidate.isNative === 'boolean'
    || isRecord(candidate.Plugins);
  return looksLikeBridge ? (candidate as CapacitorRuntime) : null;
}

/** True when running inside a Capacitor runtime (web-wrapped or native). */
export function isCapacitorRuntime(): boolean {
  return getCapacitorRuntime() !== null;
}

/** Active host platform normalized to `'ios' | 'android' | 'web'`. */
export function mobilePlatform(): MobilePlatform {
  const cap = getCapacitorRuntime();
  if (!cap || typeof cap.getPlatform !== 'function') return 'web';
  const raw = cap.getPlatform();
  if (typeof raw !== 'string') return 'web';
  const normalized = raw.trim().toLowerCase();
  if (normalized === 'ios') return 'ios';
  if (normalized === 'android') return 'android';
  return 'web';
}

/** True only when hosted inside a native Capacitor iOS/Android shell. */
export function isNativeMobileShell(): boolean {
  const cap = getCapacitorRuntime();
  if (!cap) return false;
  if (typeof cap.isNativePlatform === 'function') {
    return Boolean(cap.isNativePlatform());
  }
  if (typeof cap.isNative === 'boolean') {
    return cap.isNative;
  }
  return mobilePlatform() !== 'web';
}

/**
 * Validates that an external URL uses strictly `https:` or `http:`.
 * Rejects `javascript:`, `data:`, `file:`, `ftp:`, and malformed strings.
 */
export function isExternalUrlSafe(url: string): boolean {
  const trimmed = url.trim();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'https:' || parsed.protocol === 'http:';
  } catch {
    return false;
  }
}

/**
 * Triggers a gentle tactile impact on native mobile shells via Capacitor Haptics,
 * falling back to `navigator.vibrate` where available. Never throws.
 */
export async function triggerHaptic(style: HapticStyle = 'light'): Promise<boolean> {
  const cap = getCapacitorRuntime();
  const haptics = cap?.Plugins?.Haptics;
  if (haptics && typeof haptics.impact === 'function') {
    try {
      await haptics.impact({ style: HAPTIC_IMPACT_MAP[style] });
      return true;
    } catch {
      return false;
    }
  }
  if (typeof navigator !== 'undefined' && typeof navigator.vibrate === 'function') {
    try {
      return navigator.vibrate(HAPTIC_VIBRATE_MS[style]);
    } catch {
      return false;
    }
  }
  return false;
}

/**
 * Opens an external `http://` or `https://` URL using Capacitor's Browser plugin when
 * available, otherwise falling back to a hardened `_blank` tab with `noopener,noreferrer`.
 */
export async function openExternalUrl(url: string): Promise<void> {
  const target = url.trim();
  if (!isExternalUrlSafe(target)) {
    throw new Error('Only http:// and https:// URLs can be opened externally');
  }

  const cap = getCapacitorRuntime();
  const browser = cap?.Plugins?.Browser;
  if (isNativeMobileShell() && browser && typeof browser.open === 'function') {
    try {
      await browser.open({ url: target });
      return;
    } catch {
      // Fall through to window.open if the native plugin fails or is unavailable.
    }
  }

  if (typeof window !== 'undefined' && typeof window.open === 'function') {
    window.open(target, '_blank', 'noopener,noreferrer');
  }
}

/**
 * Reports how safe-area insets should be treated for the current host shell.
 */
export function readSafeAreaMode(): SafeAreaMode {
  if (isNativeMobileShell()) return 'native-edge-to-edge';
  if (typeof document !== 'undefined') {
    const viewportMeta = document.querySelector('meta[name="viewport"]');
    const content = viewportMeta?.getAttribute('content') ?? '';
    if (/\bviewport-fit\s*=\s*cover\b/i.test(content)) {
      return 'web-viewport-fit';
    }
  }
  return 'standard';
}
