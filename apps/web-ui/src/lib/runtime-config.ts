/**
 * Where is the daemon, and how do we authenticate to it?
 *
 * Resolution order:
 *   1. Tauri IPC `get_daemon_connection` (bundled desktop app)
 *   2. `window.__OPENSUI_CONFIG__`
 *   3. `localStorage` for the non-secret daemon base URL only
 *   4. Same-origin relative URLs — `opensui serve` sets an HttpOnly session cookie, and the Vite
 *      dev server proxies `/api` and `/ws`.
 *
 * Daemon bearer tokens are bootstrap credentials only. They live in memory (Tauri IPC, host-injected
 * config, or the unlock form) and are exchanged for an HttpOnly cookie session. They are never
 * logged, rendered, persisted in browser storage, or sent over cleartext to a non-loopback host.
 */
import { invokeTauri, isTauriRuntime } from './tauri';
import { readPref, removePref } from './prefs';

export const DEFAULT_LOOPBACK_DAEMON = 'http://127.0.0.1:4310';
export const API_BASE_URL_KEY = 'opensui.apiBaseUrl';
/** Legacy key retained only so startup can scrub tokens written by older builds. */
export const API_TOKEN_KEY = 'opensui.apiToken';
const LEGACY_TOKEN_KEYS = [API_TOKEN_KEY, 'opensui.daemonToken', 'opensui.daemon.token', 'opensui.bearerToken', 'daemon.token'];

/** Remove bearer material written by older OpenSUI builds or accidental host integrations. */
export function scrubPersistedDaemonTokens(): void {
  if (typeof window === 'undefined') return;
  const storages: Storage[] = [];
  try { storages.push(window.localStorage); } catch { /* blocked storage cannot retain anything readable here */ }
  try { storages.push(window.sessionStorage); } catch { /* blocked storage cannot retain anything readable here */ }
  for (const storage of storages) {
    try {
      const keys: string[] = [];
      for (let index = 0; index < storage.length; index += 1) {
        const key = storage.key(index);
        if (!key) continue;
        const lower = key.toLowerCase();
        if (LEGACY_TOKEN_KEYS.includes(key) || (lower.includes('opensui') && lower.includes('token'))) keys.push(key);
      }
      keys.forEach((key) => storage.removeItem(key));
    } catch {
      // Blocked storage is already unable to retain the legacy token.
    }
  }
  removePref(API_TOKEN_KEY);
}

export type ApiConfigSource = 'same-origin' | 'tauri' | 'window-config' | 'local-storage';

export interface ApiRuntimeConfig {
  /** Empty string means "same origin". */
  baseUrl: string;
  /** Explicit WebSocket endpoint, when the host provides one. */
  wsUrl: string | null;
  token: string | null;
  source: ApiConfigSource;
  /** A token was configured but the target is not safe to send it to. */
  tokenWithheld: boolean;
}

export interface HostProvidedConfig {
  apiBaseUrl?: string;
  baseUrl?: string;
  base_url?: string;
  wsUrl?: string;
  ws_url?: string;
  token?: string | null;
}

declare global {
  interface Window {
    __OPENSUI_CONFIG__?: HostProvidedConfig;
  }
}

interface ConnectionCandidate {
  baseUrl: string;
  wsUrl: string | null;
  token: string | null;
  source: ApiConfigSource;
}

let tauriConnection: ConnectionCandidate | null | undefined;
let tauriPending: Promise<ConnectionCandidate | null> | null = null;
let sessionToken: string | null = null;
let explicitlyLocked = false;

function clean(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value.trim() : null;
}

function parseUrl(value: string, protocols: string[]): URL | null {
  try {
    const url = new URL(value);
    return protocols.includes(url.protocol) && !url.username && !url.password ? url : null;
  } catch {
    return null;
  }
}

export function sanitizeBaseUrl(value: unknown): string | null {
  const raw = clean(value);
  if (!raw) return null;
  const url = parseUrl(raw, ['http:', 'https:']);
  if (!url) return null;
  return `${url.origin}${url.pathname.replace(/\/+$/, '')}`;
}

function sanitizeWsUrl(value: unknown): string | null {
  const raw = clean(value);
  if (!raw) return null;
  return parseUrl(raw, ['ws:', 'wss:'])?.toString() ?? null;
}

export function isLoopbackHost(hostname: string): boolean {
  return hostname === '127.0.0.1' || hostname === 'localhost' || hostname === '[::1]' || hostname === '::1';
}

function unbracketHostname(hostname: string): string {
  return hostname.startsWith('[') && hostname.endsWith(']') ? hostname.slice(1, -1) : hostname;
}

function isTailscaleIpv4(hostname: string): boolean {
  const parts = hostname.split('.');
  if (parts.length !== 4) return false;
  const octets = parts.map((part) => {
    if (!/^\d{1,3}$/.test(part)) return -1;
    const value = Number(part);
    return value >= 0 && value <= 255 ? value : -1;
  });
  return octets.every((octet) => octet >= 0) && octets[0] === 100 && octets[1] >= 64 && octets[1] <= 127;
}

function parseIpv6Groups(hostname: string): number[] | null {
  const value = unbracketHostname(hostname).toLowerCase();
  if (!value.includes(':') || value.includes('%')) return null;
  const doubleColon = value.split('::');
  if (doubleColon.length > 2) return null;
  const parseSide = (side: string): number[] | null => {
    if (!side) return [];
    const groups = side.split(':').map((part) => {
      if (!/^[0-9a-f]{1,4}$/.test(part)) return -1;
      return Number.parseInt(part, 16);
    });
    return groups.some((group) => group < 0) ? null : groups;
  };
  const left = parseSide(doubleColon[0] ?? '');
  const right = doubleColon.length === 2 ? parseSide(doubleColon[1] ?? '') : [];
  if (!left || !right) return null;
  if (doubleColon.length === 1) return left.length === 8 ? left : null;
  const missing = 8 - left.length - right.length;
  if (missing < 1) return null;
  return [...left, ...Array<number>(missing).fill(0), ...right];
}

function isTailscaleIpv6(hostname: string): boolean {
  const groups = parseIpv6Groups(hostname);
  return Boolean(groups && groups[0] === 0xfd7a && groups[1] === 0x115c && groups[2] === 0xa1e0);
}

/** Tailscale's CGNAT IPv4 range, its tailnet IPv6 prefix, or MagicDNS under `.ts.net`. */
export function isTailscaleHost(hostname: string): boolean {
  const normalized = hostname.toLowerCase().replace(/\.$/, '');
  return isTailscaleIpv4(normalized) || isTailscaleIpv6(normalized) || normalized.endsWith('.ts.net');
}

/** TLS, loopback, or the WireGuard-encrypted tailnet. Anything else would leak the bootstrap token on the wire. */
export function isTokenSafeTarget(target: string): boolean {
  if (target === '') {
    if (typeof window === 'undefined') return true;
    return window.location.protocol === 'https:' || isLoopbackHost(window.location.hostname) || isTailscaleHost(window.location.hostname);
  }
  try {
    const url = new URL(target);
    if (url.protocol === 'https:' || url.protocol === 'wss:') return true;
    return isLoopbackHost(url.hostname) || isTailscaleHost(url.hostname);
  } catch {
    return false;
  }
}

function fromHostConfig(): ConnectionCandidate | null {
  const config = typeof window !== 'undefined' ? window.__OPENSUI_CONFIG__ : undefined;
  if (!config) return null;
  const baseUrl = sanitizeBaseUrl(config.apiBaseUrl ?? config.baseUrl ?? config.base_url);
  const wsUrl = sanitizeWsUrl(config.wsUrl ?? config.ws_url);
  const token = clean(config.token);
  if (!baseUrl && !wsUrl && !token) return null;
  return { baseUrl: baseUrl ?? '', wsUrl, token, source: 'window-config' };
}

function fromStorage(): ConnectionCandidate | null {
  scrubPersistedDaemonTokens();
  const baseUrl = sanitizeBaseUrl(readPref(API_BASE_URL_KEY));
  if (!baseUrl) return null;
  return { baseUrl, wsUrl: null, token: null, source: 'local-storage' };
}

/** In a bundled build the page origin is Tauri's own, so relative URLs can never reach the daemon. */
function isBundledTauriOrigin(): boolean {
  return window.location.protocol === 'tauri:' || window.location.hostname === 'tauri.localhost';
}

async function loadTauriConnection(): Promise<ConnectionCandidate | null> {
  try {
    const reply = await invokeTauri<{ base_url?: string; ws_url?: string; token?: string | null }>('get_daemon_connection');
    const baseUrl = sanitizeBaseUrl(reply?.base_url);
    if (!baseUrl) throw new Error('desktop shell returned no daemon base URL');
    return { baseUrl, wsUrl: sanitizeWsUrl(reply.ws_url), token: clean(reply.token), source: 'tauri' };
  } catch (error) {
    console.warn('OpenSUI desktop connection bridge unavailable', error instanceof Error ? error.message : 'unknown error');
    return isBundledTauriOrigin() ? { baseUrl: DEFAULT_LOOPBACK_DAEMON, wsUrl: null, token: null, source: 'tauri' } : null;
  }
}

export function currentRuntimeConfig(): ApiRuntimeConfig {
  const host = fromHostConfig();
  const stored = fromStorage();
  const selected: ConnectionCandidate = tauriConnection ??
    host ??
    stored ?? { baseUrl: '', wsUrl: null, token: null, source: 'same-origin' };
  const configured = sessionToken ?? (explicitlyLocked ? null : selected.token ?? host?.token ?? stored?.token ?? null);
  const safe = isTokenSafeTarget(selected.baseUrl) && (!selected.wsUrl || isTokenSafeTarget(selected.wsUrl));
  return {
    baseUrl: selected.baseUrl,
    wsUrl: selected.wsUrl,
    token: safe ? configured : null,
    source: selected.source,
    tokenWithheld: Boolean(configured) && !safe,
  };
}

/** Pass `refresh` to ask the desktop shell again (the token file may have appeared or rotated). */
export async function ensureRuntimeConfig(refresh = false): Promise<ApiRuntimeConfig> {
  if (isTauriRuntime() && (refresh || tauriConnection === undefined)) {
    tauriPending ??= loadTauriConnection().finally(() => {
      tauriPending = null;
    });
    tauriConnection = await tauriPending;
    if (refresh && !explicitlyLocked && tauriConnection?.token) {
      // Drop any older memory bearer fallback so a freshly rotated Tauri token takes effect.
      sessionToken = null;
    }
  }
  return currentRuntimeConfig();
}

export function setExplicitlyLocked(locked: boolean): void {
  explicitlyLocked = locked;
}

export function isExplicitlyLocked(): boolean {
  return explicitlyLocked;
}

export function currentSessionToken(): string | null {
  return sessionToken;
}

export function setSessionToken(token: string | null, _remember = false): void {
  // Memory-only by design. `_remember` remains for source compatibility with older callers and
  // deliberately does nothing; browser cookie sessions are the durable authentication mechanism.
  scrubPersistedDaemonTokens();
  sessionToken = clean(token);
}

export function apiUrl(path: string, config: ApiRuntimeConfig): string {
  return config.baseUrl ? `${config.baseUrl}${path}` : path;
}

export function websocketUrl(config: ApiRuntimeConfig = currentRuntimeConfig()): string {
  let url: URL;
  if (config.wsUrl) {
    url = new URL(config.wsUrl);
  } else if (config.baseUrl) {
    url = new URL(`${config.baseUrl}/ws`);
    url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  } else {
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    url = new URL(`${protocol}//${window.location.host}/ws`);
  }
  // Browser mode uses the HttpOnly session cookie on the `/ws` handshake. Strip every
  // credential-shaped query parameter before connecting. The token query fallback is only
  // for the cross-origin Tauri WebView bridge, where SameSite cookies may not be attachable;
  // it is memory-only and never browser-storage-derived.
  const sensitiveWsParam = /(?:token|auth|key|secret|pass(?:word|wd)?|pwd|session|jwt|cookie|cred|bearer|sig)/i;
  for (const key of Array.from(url.searchParams.keys())) {
    if (sensitiveWsParam.test(key)) url.searchParams.delete(key);
  }
  if (config.token && isTauriRuntime() && isTokenSafeTarget(url.toString())) url.searchParams.set('token', config.token);
  return url.toString();
}

export function resetRuntimeConfigForTests(): void {
  tauriConnection = undefined;
  tauriPending = null;
  sessionToken = null;
  explicitlyLocked = false;
}
