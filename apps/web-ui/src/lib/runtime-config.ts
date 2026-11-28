/**
 * Where is the daemon, and how do we authenticate to it?
 *
 * Resolution order:
 *   1. Tauri IPC `get_daemon_connection` (bundled desktop app)
 *   2. `window.__OPENSUI_CONFIG__`
 *   3. `localStorage`
 *   4. Same-origin relative URLs — `opensui serve` sets an HttpOnly session cookie, and the Vite
 *      dev server proxies `/api` and `/ws`.
 *
 * A token pasted into the unlock card overrides whichever token those sources produced.
 * The token is never logged, rendered, or sent over cleartext to a non-loopback host.
 */
import { invokeTauri, isTauriRuntime } from './tauri';
import { readPref, removePref, writePref } from './prefs';

export const DEFAULT_LOOPBACK_DAEMON = 'http://127.0.0.1:4310';
export const API_BASE_URL_KEY = 'opensui.apiBaseUrl';
export const API_TOKEN_KEY = 'opensui.apiToken';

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

/** TLS, loopback, or the page's own origin. Anything else would leak the token on the wire. */
export function isTokenSafeTarget(target: string): boolean {
  if (target === '') return true;
  try {
    const url = new URL(target);
    if (url.protocol === 'https:' || url.protocol === 'wss:') return true;
    if (isLoopbackHost(url.hostname)) return true;
    return typeof window !== 'undefined' && url.host === window.location.host;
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
  const baseUrl = sanitizeBaseUrl(readPref(API_BASE_URL_KEY));
  const token = clean(readPref(API_TOKEN_KEY));
  if (!baseUrl && !token) return null;
  return { baseUrl: baseUrl ?? '', wsUrl: null, token, source: 'local-storage' };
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
  const configured = sessionToken ?? selected.token ?? host?.token ?? stored?.token ?? null;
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
  }
  return currentRuntimeConfig();
}

export function setSessionToken(token: string | null, remember = false): void {
  sessionToken = clean(token);
  if (sessionToken && remember) writePref(API_TOKEN_KEY, sessionToken);
  if (!sessionToken) removePref(API_TOKEN_KEY);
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
  // Browsers cannot set headers on a WebSocket handshake, so the daemon accepts `?token=`.
  if (config.token && isTokenSafeTarget(url.toString())) url.searchParams.set('token', config.token);
  return url.toString();
}

export function resetRuntimeConfigForTests(): void {
  tauriConnection = undefined;
  tauriPending = null;
  sessionToken = null;
}
