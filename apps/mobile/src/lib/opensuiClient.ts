import * as SecureStore from 'expo-secure-store';
import type {
  AgentStatus,
  AttentionItem,
  AttentionKind,
  ChatMessage,
  DropletVisual,
  InteractionMode,
  MessageMode,
  MobileAgent,
  MobileThread,
  PrReviewGuide,
} from '../types';

export const DAEMON_TOKEN_KEY = 'opensui_daemon_token';
export const DAEMON_URL_KEY = 'opensui_daemon_url';
export const REQUEST_TIMEOUT_MS = 8000;

const SECURE_STORE_OPTIONS: SecureStore.SecureStoreOptions = {
  keychainAccessible: SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY,
};

export interface DaemonHealthResult {
  ok: boolean;
  version?: string;
  error?: string;
}

export interface ParsedPairingPayload {
  daemonUrl: string;
  token: string;
  sasCode?: string;
}

export type ParseResult<T> = { ok: true; value: T } | { ok: false; error: string };

export class DaemonClientError extends Error {
  readonly status?: number;

  constructor(message: string, status?: number) {
    super(message);
    this.name = 'DaemonClientError';
    this.status = status;
  }
}

function redactToken(text: string, token?: string): string {
  let sanitized = text.replace(/Bearer\s+[A-Za-z0-9._~+/=-]+/gi, 'Bearer [REDACTED]');
  if (token && token.length >= 6) {
    sanitized = sanitized.split(token).join('[REDACTED]');
  }
  return sanitized;
}

export function normalizeDaemonUrl(raw: string): ParseResult<string> {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: 'Daemon URL is required.' };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { ok: false, error: 'Enter a valid http:// or https:// daemon URL.' };
  }

  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return { ok: false, error: 'Only http:// and https:// daemon URLs are allowed.' };
  }

  if (!parsed.hostname) {
    return { ok: false, error: 'Daemon URL must include a hostname.' };
  }

  if (parsed.username || parsed.password) {
    return { ok: false, error: 'Embedded credentials in daemon URL are not allowed.' };
  }

  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  return {
    ok: true,
    value: `${parsed.protocol}//${parsed.host}${cleanPath}`,
  };
}

export async function saveDaemonCredentials(url: string, token: string): Promise<void> {
  const normalized = normalizeDaemonUrl(url);
  if (!normalized.ok) {
    throw new DaemonClientError(normalized.error);
  }
  const trimmedToken = token.trim();
  if (!trimmedToken) {
    throw new DaemonClientError('Bearer token is required.');
  }
  await SecureStore.setItemAsync(DAEMON_URL_KEY, normalized.value, SECURE_STORE_OPTIONS);
  await SecureStore.setItemAsync(DAEMON_TOKEN_KEY, trimmedToken, SECURE_STORE_OPTIONS);
}

export async function loadDaemonCredentials(): Promise<{
  daemonUrl: string | null;
  token: string | null;
}> {
  try {
    const [daemonUrl, token] = await Promise.all([
      SecureStore.getItemAsync(DAEMON_URL_KEY, SECURE_STORE_OPTIONS),
      SecureStore.getItemAsync(DAEMON_TOKEN_KEY, SECURE_STORE_OPTIONS),
    ]);
    return { daemonUrl, token };
  } catch {
    return { daemonUrl: null, token: null };
  }
}

export async function clearDaemonCredentials(): Promise<void> {
  await Promise.allSettled([
    SecureStore.deleteItemAsync(DAEMON_URL_KEY, SECURE_STORE_OPTIONS),
    SecureStore.deleteItemAsync(DAEMON_TOKEN_KEY, SECURE_STORE_OPTIONS),
  ]);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function readString(obj: Record<string, unknown>, key: string, fallback = ''): string {
  const value = obj[key];
  return typeof value === 'string' ? value : fallback;
}

function readOptionalString(obj: Record<string, unknown>, key: string): string | undefined {
  const value = obj[key];
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function readNumber(obj: Record<string, unknown>, key: string, fallback = 0): number {
  const value = obj[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function readBoolean(obj: Record<string, unknown>, key: string, fallback = false): boolean {
  const value = obj[key];
  return typeof value === 'boolean' ? value : fallback;
}

function readStringArray(obj: Record<string, unknown>, key: string): string[] {
  const value = obj[key];
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === 'string');
}

function extractArray(payload: unknown, keys: string[]): unknown[] {
  if (Array.isArray(payload)) return payload;
  if (isRecord(payload)) {
    for (const key of keys) {
      const candidate = payload[key];
      if (Array.isArray(candidate)) return candidate;
    }
  }
  return [];
}

function coerceAgentStatus(value: unknown): AgentStatus {
  switch (value) {
    case 'IDLE':
    case 'THINKING':
    case 'CODING':
    case 'VERIFYING':
    case 'WAITING_FOR_CHILDREN':
    case 'NEEDS_REVIEW':
    case 'PAUSED':
    case 'ERROR':
      return value;
    default:
      return 'IDLE';
  }
}

function coerceAttentionKind(value: unknown): AttentionKind {
  switch (value) {
    case 'DIFF_APPROVAL':
    case 'COMMAND_APPROVAL':
    case 'PR_REVIEW':
    case 'DEVICE_PAIRING':
    case 'SECRET_REQUIRED':
    case 'QUESTION':
      return value;
    default:
      return 'QUESTION';
  }
}

function coerceInteractionMode(value: unknown): InteractionMode {
  return value === 'plan' ? 'plan' : 'default';
}

function coerceDroplet(value: unknown): DropletVisual {
  if (isRecord(value)) {
    const materialRaw = value.material;
    const material: DropletVisual['material'] =
      materialRaw === 'jelly_slime' ||
      materialRaw === 'plush_felt' ||
      materialRaw === 'cyber_mercury'
        ? materialRaw
        : 'aqua_glass';
    const accessoryRaw = value.accessory;
    const accessory: DropletVisual['accessory'] =
      accessoryRaw === 'glasses' || accessoryRaw === 'headphones' || accessoryRaw === 'leaf'
        ? accessoryRaw
        : 'none';
    return {
      primaryColor: readString(value, 'primaryColor', '#38BDF8'),
      coreColor: readString(value, 'coreColor', '#BAE6FD'),
      material,
      accessory,
    };
  }
  return {
    primaryColor: '#38BDF8',
    coreColor: '#BAE6FD',
    material: 'aqua_glass',
    accessory: 'none',
  };
}

function coercePrGuide(value: unknown): PrReviewGuide | undefined {
  if (!isRecord(value)) return undefined;
  const riskRaw = value.riskLevel;
  const riskLevel: PrReviewGuide['riskLevel'] =
    riskRaw === 'medium' || riskRaw === 'high' ? riskRaw : 'low';
  return {
    id: readString(value, 'id', `pr-${readNumber(value, 'prNumber', 0)}`),
    prNumber: readNumber(value, 'prNumber', 0),
    repo: readString(value, 'repo', 'unknown/repo'),
    title: readString(value, 'title', 'Pull Request Review'),
    summary: readString(value, 'summary', ''),
    additions: readNumber(value, 'additions', 0),
    deletions: readNumber(value, 'deletions', 0),
    filesChanged: readNumber(value, 'filesChanged', 0),
    verifiedBy: readString(value, 'verifiedBy', 'OpenSUI Control Plane'),
    riskLevel,
    expectedHeadSha: readString(value, 'expectedHeadSha', ''),
    checklist: readStringArray(value, 'checklist'),
    unifiedDiff: readString(value, 'unifiedDiff', ''),
  };
}

function mapAgent(raw: unknown, index: number): MobileAgent | null {
  if (!isRecord(raw)) return null;
  const id = readString(raw, 'id', `agent-${index}`);
  return {
    id,
    name: readString(raw, 'name', 'Agent'),
    roleTitle: readString(raw, 'roleTitle', readString(raw, 'role', 'Autonomous Agent')),
    provider: readString(raw, 'provider', 'OpenSUI'),
    primaryModel: readString(raw, 'primaryModel', readString(raw, 'model', 'default')),
    status: coerceAgentStatus(raw.status),
    pinned: readBoolean(raw, 'pinned', false),
    folder: readString(raw, 'folder', 'Active'),
    droplet: coerceDroplet(raw.droplet),
    unreadCount: readNumber(raw, 'unreadCount', 0),
    lastActivityLabel: readString(raw, 'lastActivityLabel', 'now'),
    lastMessagePreview: readString(raw, 'lastMessagePreview', 'Connected to daemon.'),
  };
}

function mapThread(raw: unknown, index: number): MobileThread | null {
  if (!isRecord(raw)) return null;
  return {
    id: readString(raw, 'id', `thread-${index}`),
    agentId: readString(raw, 'agentId', ''),
    title: readString(raw, 'title', 'Main Thread'),
    isMain: readBoolean(raw, 'isMain', index === 0),
    repoPath: readString(raw, 'repoPath', ''),
    worktreeBranch: readString(raw, 'worktreeBranch', 'main'),
    gitHeadSha: readString(raw, 'gitHeadSha', ''),
    contextPercent: readNumber(raw, 'contextPercent', 0),
    interactionMode: coerceInteractionMode(raw.interactionMode),
    sandboxTierLabel: readString(raw, 'sandboxTierLabel', 'Tier 2 · Worktree'),
    unifiedDiff: readOptionalString(raw, 'unifiedDiff'),
    touchedFiles: readStringArray(raw, 'touchedFiles'),
  };
}

function mapMessage(raw: unknown, threadId: string, index: number): ChatMessage | null {
  if (!isRecord(raw)) return null;
  const senderRaw = raw.sender;
  const sender: ChatMessage['sender'] =
    senderRaw === 'user' || senderRaw === 'system' ? senderRaw : 'agent';
  return {
    id: readString(raw, 'id', `msg-${threadId}-${index}`),
    threadId: readString(raw, 'threadId', threadId),
    sender,
    senderName: readString(raw, 'senderName', sender === 'user' ? 'You' : sender === 'system' ? 'System' : 'Agent'),
    accentColor: readOptionalString(raw, 'accentColor'),
    createdAtLabel: readString(raw, 'createdAtLabel', 'now'),
    content: readString(raw, 'content', ''),
    toolSummary: readOptionalString(raw, 'toolSummary'),
    prGuide: coercePrGuide(raw.prGuide),
  };
}

function mapAttentionItem(raw: unknown, index: number): AttentionItem | null {
  if (!isRecord(raw)) return null;
  const resolutionRaw = raw.resolution;
  const resolution: AttentionItem['resolution'] =
    resolutionRaw === 'approved' || resolutionRaw === 'rejected' || resolutionRaw === 'submitted'
      ? resolutionRaw
      : undefined;
  return {
    id: readString(raw, 'id', `attn-${index}`),
    kind: coerceAttentionKind(raw.kind),
    agentId: readString(raw, 'agentId', ''),
    agentName: readString(raw, 'agentName', 'Agent'),
    threadId: readOptionalString(raw, 'threadId'),
    title: readString(raw, 'title', 'Needs Attention'),
    summary: readString(raw, 'summary', ''),
    createdAtLabel: readString(raw, 'createdAtLabel', 'now'),
    resolved: readBoolean(raw, 'resolved', false),
    resolution,
    commandPreview: readOptionalString(raw, 'commandPreview'),
    sasCode: readOptionalString(raw, 'sasCode'),
    prGuide: coercePrGuide(raw.prGuide),
  };
}

interface FetchRequestOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
  body?: unknown;
  token: string;
  timeoutMs?: number;
}

async function fetchJson(url: string, options: FetchRequestOptions): Promise<unknown> {
  const controller = new AbortController();
  const timeoutId = setTimeout(
    () => controller.abort(),
    options.timeoutMs ?? REQUEST_TIMEOUT_MS,
  );

  const headers: Record<string, string> = {
    Accept: 'application/json',
  };
  if (options.token.trim().length > 0) {
    headers.Authorization = `Bearer ${options.token.trim()}`;
  }
  if (options.body !== undefined) {
    headers['Content-Type'] = 'application/json';
  }

  try {
    const response = await fetch(url, {
      method: options.method ?? 'GET',
      headers,
      body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
      signal: controller.signal,
    });

    if (!response.ok) {
      let detail = `HTTP ${response.status}`;
      try {
        const text = await response.text();
        if (text.trim().length > 0 && text.length < 240) {
          detail = `HTTP ${response.status}: ${redactToken(text.trim(), options.token)}`;
        }
      } catch {
        // Keep status-only message
      }
      throw new DaemonClientError(detail, response.status);
    }

    const contentType = response.headers.get('content-type') ?? '';
    if (response.status === 204 || !contentType.includes('json')) {
      return null;
    }

    return (await response.json()) as unknown;
  } catch (err) {
    if (err instanceof DaemonClientError) {
      throw err;
    }
    if (err instanceof Error && err.name === 'AbortError') {
      throw new DaemonClientError('Daemon request timed out after 8 seconds.');
    }
    const rawMessage = err instanceof Error ? err.message : 'Daemon is unreachable.';
    throw new DaemonClientError(redactToken(rawMessage, options.token));
  } finally {
    clearTimeout(timeoutId);
  }
}

export async function checkDaemonHealth(
  daemonUrl: string,
  token: string,
): Promise<DaemonHealthResult> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) {
    return { ok: false, error: normalized.error };
  }

  const endpoints = ['/health/ready', '/health'];
  let lastError = 'Daemon is unreachable.';

  for (const path of endpoints) {
    try {
      const payload = await fetchJson(`${normalized.value}${path}`, { token });
      const version = isRecord(payload) ? readOptionalString(payload, 'version') : undefined;
      return { ok: true, version };
    } catch (err) {
      lastError = err instanceof Error ? redactToken(err.message, token) : lastError;
      if (err instanceof DaemonClientError && (err.status === 401 || err.status === 403)) {
        return { ok: false, error: 'Daemon rejected the bearer token (401/403).' };
      }
      // Otherwise fall through to /health
    }
  }

  return { ok: false, error: lastError };
}

export async function fetchAgents(daemonUrl: string, token: string): Promise<MobileAgent[]> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) throw new DaemonClientError(normalized.error);
  const payload = await fetchJson(`${normalized.value}/api/agents`, { token });
  return extractArray(payload, ['agents', 'items', 'data'])
    .map((item, idx) => mapAgent(item, idx))
    .filter((item): item is MobileAgent => item !== null);
}

export async function fetchThreads(daemonUrl: string, token: string): Promise<MobileThread[]> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) throw new DaemonClientError(normalized.error);
  const payload = await fetchJson(`${normalized.value}/api/threads`, { token });
  return extractArray(payload, ['threads', 'items', 'data'])
    .map((item, idx) => mapThread(item, idx))
    .filter((item): item is MobileThread => item !== null);
}

export async function fetchThreadMessages(
  daemonUrl: string,
  token: string,
  threadId: string,
): Promise<ChatMessage[]> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) throw new DaemonClientError(normalized.error);
  const encodedId = encodeURIComponent(threadId);
  const payload = await fetchJson(`${normalized.value}/api/threads/${encodedId}/messages`, {
    token,
  });
  return extractArray(payload, ['messages', 'items', 'data'])
    .map((item, idx) => mapMessage(item, threadId, idx))
    .filter((item): item is ChatMessage => item !== null);
}

export async function fetchAttention(daemonUrl: string, token: string): Promise<AttentionItem[]> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) throw new DaemonClientError(normalized.error);
  const payload = await fetchJson(`${normalized.value}/api/attention`, { token });
  return extractArray(payload, ['attention', 'items', 'data'])
    .map((item, idx) => mapAttentionItem(item, idx))
    .filter((item): item is AttentionItem => item !== null);
}

export async function postThreadMessage(
  daemonUrl: string,
  token: string,
  threadId: string,
  content: string,
  mode: MessageMode,
): Promise<ChatMessage | null> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) throw new DaemonClientError(normalized.error);
  const encodedId = encodeURIComponent(threadId);
  const payload = await fetchJson(`${normalized.value}/api/threads/${encodedId}/messages`, {
    method: 'POST',
    token,
    body: { content, mode },
  });
  return mapMessage(payload, threadId, 0);
}

export async function postResolveAttention(
  daemonUrl: string,
  token: string,
  id: string,
  decision: 'approved' | 'rejected',
  secretValue?: string,
): Promise<void> {
  const normalized = normalizeDaemonUrl(daemonUrl);
  if (!normalized.ok) throw new DaemonClientError(normalized.error);
  const encodedId = encodeURIComponent(id);
  const body: { decision: 'approved' | 'rejected'; secretValue?: string } = { decision };
  if (secretValue !== undefined && secretValue.length > 0) {
    body.secretValue = secretValue;
  }
  await fetchJson(`${normalized.value}/api/attention/${encodedId}/resolve`, {
    method: 'POST',
    token,
    body,
  });
}

function tryDecodeSigninValue(rawValue: string): {
  token?: string;
  url?: string;
  sasCode?: string;
} {
  const decoded = decodeURIComponent(rawValue).trim();
  if (!decoded) return {};

  if (decoded.startsWith('{') && decoded.endsWith('}')) {
    try {
      const parsed: unknown = JSON.parse(decoded);
      if (isRecord(parsed)) {
        return {
          token: readOptionalString(parsed, 'token') ?? readOptionalString(parsed, 'bearer'),
          url:
            readOptionalString(parsed, 'url') ??
            readOptionalString(parsed, 'daemonUrl') ??
            readOptionalString(parsed, 'server'),
          sasCode: readOptionalString(parsed, 'sas') ?? readOptionalString(parsed, 'sasCode'),
        };
      }
    } catch {
      // Fall through to plain token / query-string parsing
    }
  }

  if (decoded.includes('=')) {
    const params = new URLSearchParams(decoded);
    const token = params.get('token') ?? params.get('bearer') ?? undefined;
    const url = params.get('url') ?? params.get('daemonUrl') ?? params.get('server') ?? undefined;
    const sasCode = params.get('sas') ?? params.get('sasCode') ?? undefined;
    if (token || url) {
      return { token, url, sasCode };
    }
  }

  return { token: decoded };
}

export function parsePairingPayload(rawPayload: string): ParseResult<ParsedPairingPayload> {
  const trimmed = rawPayload.trim();
  if (!trimmed) {
    return { ok: false, error: 'Pairing QR payload is empty.' };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return {
      ok: false,
      error: 'Expected opensui://pair?... or an http(s)://...#signin=... link.',
    };
  }

  if (parsed.protocol === 'opensui:') {
    if (parsed.hostname !== 'pair' && parsed.pathname !== '//pair' && parsed.pathname !== '/pair') {
      return { ok: false, error: 'Unsupported opensui:// link. Expected opensui://pair.' };
    }
    const rawUrl =
      parsed.searchParams.get('url') ??
      parsed.searchParams.get('daemonUrl') ??
      parsed.searchParams.get('server') ??
      parsed.searchParams.get('endpoint') ??
      '';
    const token =
      parsed.searchParams.get('token') ??
      parsed.searchParams.get('bearer') ??
      parsed.searchParams.get('code') ??
      '';
    const sasCode =
      parsed.searchParams.get('sas') ?? parsed.searchParams.get('sasCode') ?? undefined;

    const normalizedUrl = normalizeDaemonUrl(rawUrl);
    if (!normalizedUrl.ok) {
      return { ok: false, error: normalizedUrl.error };
    }
    if (!token.trim()) {
      return { ok: false, error: 'Pairing QR code is missing a bearer token.' };
    }
    return {
      ok: true,
      value: { daemonUrl: normalizedUrl.value, token: token.trim(), sasCode },
    };
  }

  if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
    const hashRaw = parsed.hash.startsWith('#') ? parsed.hash.slice(1) : parsed.hash;
    const hashParams = new URLSearchParams(hashRaw);
    const signinRaw = hashParams.get('signin');

    let candidateUrl = `${parsed.protocol}//${parsed.host}${parsed.pathname.replace(/\/+$/, '')}`;
    let token = hashParams.get('token') ?? parsed.searchParams.get('token') ?? '';
    let sasCode = hashParams.get('sas') ?? parsed.searchParams.get('sas') ?? undefined;

    if (signinRaw !== null) {
      const decoded = tryDecodeSigninValue(signinRaw);
      if (decoded.url) candidateUrl = decoded.url;
      if (decoded.token) token = decoded.token;
      if (decoded.sasCode) sasCode = decoded.sasCode;
    }

    const normalizedUrl = normalizeDaemonUrl(candidateUrl);
    if (!normalizedUrl.ok) {
      return { ok: false, error: normalizedUrl.error };
    }
    if (!token.trim()) {
      return { ok: false, error: 'Pairing URL is missing #signin token.' };
    }
    return {
      ok: true,
      value: { daemonUrl: normalizedUrl.value, token: token.trim(), sasCode },
    };
  }

  return {
    ok: false,
    error: 'Unsupported QR link scheme. Use opensui://pair or http(s)://.',
  };
}
