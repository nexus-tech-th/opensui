/** Offline read cache + mutation outbox. Secret-shaped values are redacted before persistence. */
import { useCallback, useEffect, useState } from 'react';

export const OFFLINE_DB_NAME = 'opensui-offline-v1';
const OUTBOX_STORE = 'outbox';
const SNAPSHOT_STORE = 'snapshots';
const OUTBOX_EVENT = 'opensui:offline-outbox-changed';

export interface OfflineAction {
  idempotencyKey: string;
  method: 'POST' | 'PUT' | 'PATCH' | 'DELETE';
  path: string;
  body?: unknown;
  createdAt: string;
  sequence?: number;
}

export interface OfflineActionInput {
  method: OfflineAction['method'];
  path: string;
  body?: unknown;
  /** Supplying a stable key makes a user tap and its automatic retry exactly the same mutation. */
  idempotencyKey?: string;
}

export interface OfflineFlushFailure {
  action: OfflineAction;
  status: number;
  message: string;
}

export interface OfflineFlushResult {
  succeeded: number;
  failed: OfflineFlushFailure[];
  remaining: number;
}

export type OfflineExecutor = (action: OfflineAction) => Promise<unknown>;

interface SnapshotRow {
  key: string;
  value: unknown;
  createdAt: string;
}

const memory = {
  forced: false,
  snapshots: new Map<string, SnapshotRow>(),
  outbox: new Map<string, OfflineAction>(),
};
let dbPromise: Promise<IDBDatabase | null> | null = null;
let configuredExecutor: OfflineExecutor | null = null;
let flushing: Promise<OfflineFlushResult> | null = null;
let syncing = false;
let onlineListenerInstalled = false;

function emitChanged(): void {
  if (typeof window !== 'undefined') window.dispatchEvent(new Event(OUTBOX_EVENT));
}

function hasIndexedDb(): boolean {
  return !memory.forced && typeof indexedDB !== 'undefined';
}

function openDatabase(): Promise<IDBDatabase | null> {
  if (!hasIndexedDb()) return Promise.resolve(null);
  dbPromise ??= new Promise((resolve) => {
    try {
      const request = indexedDB.open(OFFLINE_DB_NAME, 1);
      request.onupgradeneeded = () => {
        const db = request.result;
        if (!db.objectStoreNames.contains(SNAPSHOT_STORE)) db.createObjectStore(SNAPSHOT_STORE, { keyPath: 'key' });
        if (!db.objectStoreNames.contains(OUTBOX_STORE)) db.createObjectStore(OUTBOX_STORE, { keyPath: 'idempotencyKey' });
      };
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => {
        memory.forced = true;
        resolve(null);
      };
      request.onblocked = () => {
        memory.forced = true;
        resolve(null);
      };
    } catch {
      memory.forced = true;
      resolve(null);
    }
  });
  return dbPromise;
}

function requestPromise<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error('IndexedDB request failed'));
  });
}

async function idbPut(storeName: string, value: SnapshotRow | OfflineAction): Promise<boolean> {
  const db = await openDatabase();
  if (!db) return false;
  const tx = db.transaction(storeName, 'readwrite');
  tx.objectStore(storeName).put(value);
  await new Promise<void>((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error('IndexedDB write failed'));
    tx.onabort = () => reject(tx.error ?? new Error('IndexedDB write aborted'));
  }).catch(() => {
    memory.forced = true;
  });
  return !memory.forced;
}

async function idbGet<T>(storeName: string, key: string): Promise<T | undefined> {
  const db = await openDatabase();
  if (!db) return undefined;
  try {
    return await requestPromise<T | undefined>(db.transaction(storeName, 'readonly').objectStore(storeName).get(key) as IDBRequest<T | undefined>);
  } catch {
    memory.forced = true;
    return undefined;
  }
}

async function idbDelete(storeName: string, key: string): Promise<void> {
  const db = await openDatabase();
  if (!db) return;
  try {
    await requestPromise(db.transaction(storeName, 'readwrite').objectStore(storeName).delete(key));
  } catch {
    memory.forced = true;
  }
}

async function idbAll<T>(storeName: string): Promise<T[]> {
  const db = await openDatabase();
  if (!db) return [];
  try {
    return await requestPromise<T[]>(db.transaction(storeName, 'readonly').objectStore(storeName).getAll() as IDBRequest<T[]>);
  } catch {
    memory.forced = true;
    return [];
  }
}

const SENSITIVE_KEY = /(?:^|[_.-])(token|secret|password|passwd|authorization|api[-_]?key|apikey|csrf|credential|private[-_]?key|privatekey|value)(?:$|[_.-])/i;
/** Explicit replay-safe routes and their complete allowed shallow body keys. Everything else is refused. */
const REPLAY_POLICIES: Array<[RegExp, string[]]> = [
  [/^\/api\/quota\/probe$/, []],
  [/^\/api\/acp\/registry\/(?:sync|auto-update)$/, []],
  [/^\/api\/missions\/[^/]+\/(?:tick|pause|resume)$/, []],
  [/^\/api\/index\/(?:scan|wiki\/regenerate)$/, ['repo_path']],
];

function sensitiveKey(key: string): boolean {
  const normalized = key.replace(/([a-z0-9])([A-Z])/g, '$1_$2').toLowerCase();
  return SENSITIVE_KEY.test(normalized);
}

/** Deeply redact secret-shaped fields while preserving useful mutation payloads. */
export function redactOfflineValue(value: unknown, key = '', depth = 0): unknown {
  if (sensitiveKey(key)) return '[redacted]';
  if (depth > 8) return '[truncated]';
  if (Array.isArray(value)) return value.map((item) => redactOfflineValue(item, '', depth + 1));
  if (typeof value === 'object' && value !== null) {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>).map(([childKey, child]) => [childKey, redactOfflineValue(child, childKey, depth + 1)]),
    );
  }
  return value;
}

/** Read-only projections may be cached; raw tokens/secrets and chat transcripts may not. */
export async function cacheSnapshot(key: string, data: unknown): Promise<void> {
  if (/secret|token|message|transcript/i.test(key)) throw new Error('This snapshot key is not safe to cache offline');
  const row: SnapshotRow = { key, value: redactOfflineValue(data), createdAt: new Date().toISOString() };
  if (!(await idbPut(SNAPSHOT_STORE, row))) memory.snapshots.set(key, row);
}

export async function readCachedSnapshot<T>(key: string): Promise<T | null> {
  const row = memory.snapshots.get(key) ?? (await idbGet<SnapshotRow>(SNAPSHOT_STORE, key));
  return row ? (row.value as T) : null;
}

function uuid(): string {
  if (globalThis.crypto?.randomUUID) return globalThis.crypto.randomUUID();
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (char) => {
    const value = Math.floor(Math.random() * 16);
    return (char === 'x' ? value : (value & 0x3) | 0x8).toString(16);
  });
}

export function isOfflineNetworkError(error: unknown): boolean {
  return error instanceof TypeError || (typeof error === 'object' && error !== null && (error as { status?: unknown }).status === 0);
}

/** Queue a mutation exactly once under its idempotency key. Auth and raw-secret routes are never queued. */
export async function enqueueOfflineAction(input: OfflineActionInput): Promise<OfflineAction> {
  const method = input.method.toUpperCase() as OfflineAction['method'];
  if (!['POST', 'PUT', 'PATCH', 'DELETE'].includes(method)) throw new Error(`Unsupported offline method ${input.method}`);
  if (!input.path.startsWith('/api/') || input.path.includes('?') || input.path.includes('#')) throw new Error('Only exact daemon API mutation paths can be queued offline');
  if (input.path.split('/').some((segment) => segment === '.' || segment === '..')) throw new Error('Dot segments cannot be queued offline');
  if (/%2e/i.test(input.path)) throw new Error('Encoded dot segments cannot be queued offline');
  let path: string;
  try {
    path = new URL(input.path, 'http://opensui.local').pathname;
  } catch {
    throw new Error('Offline mutation path is malformed');
  }
  if (path.split('/').includes('..')) throw new Error('Dot segments cannot be queued offline');
  const policy = REPLAY_POLICIES.find(([pattern]) => pattern.test(path));
  if (!policy) throw new Error('This mutation is not approved for durable offline replay');
  const redactedBody = redactOfflineValue(input.body);
  if (JSON.stringify(redactedBody) !== JSON.stringify(input.body)) throw new Error('Secret-shaped fields cannot be queued offline');
  const bodyKeys = typeof input.body === 'object' && input.body !== null && !Array.isArray(input.body) ? Object.keys(input.body) : [];
  if (bodyKeys.some((key) => !policy[1].includes(key))) throw new Error('This mutation payload is not approved for durable offline replay');
  const rows = await listOfflineActions();
  const sequence = rows.reduce((max, row) => Math.max(max, row.sequence ?? 0), 0) + 1;
  const action: OfflineAction = {
    idempotencyKey: input.idempotencyKey ?? uuid(),
    method,
    path,
    body: redactedBody,
    createdAt: new Date().toISOString(),
    sequence,
  };
  // Mirror successful writes too: memory is the fast in-session ordering cache, while IndexedDB is
  // the durable copy. Mirroring avoids mixed-source ordering if a later write falls back.
  memory.outbox.set(action.idempotencyKey, action);
  await idbPut(OUTBOX_STORE, action);
  emitChanged();
  return action;
}

export async function listOfflineActions(): Promise<OfflineAction[]> {
  // IndexedDB is the shared durable source of truth whenever it is usable. Memory is strictly a
  // degraded-environment fallback; mirroring it ahead of IndexedDB would make tabs lose actions.
  if (hasIndexedDb() && !memory.forced) {
    const rows = await idbAll<OfflineAction>(OUTBOX_STORE);
    if (!memory.forced) return rows.sort((a, b) => a.createdAt.localeCompare(b.createdAt) || (a.sequence ?? 0) - (b.sequence ?? 0) || a.idempotencyKey.localeCompare(b.idempotencyKey));
  }
  return Array.from(memory.outbox.values()).sort((a, b) => a.createdAt.localeCompare(b.createdAt) || (a.sequence ?? 0) - (b.sequence ?? 0) || a.idempotencyKey.localeCompare(b.idempotencyKey));
}

export async function pendingOfflineActionCount(): Promise<number> {
  return (await listOfflineActions()).length;
}

export function configureOfflineExecutor(executor: OfflineExecutor): void {
  configuredExecutor = executor;
}

function errorStatus(error: unknown): number {
  return typeof error === 'object' && error !== null && typeof (error as { status?: unknown }).status === 'number'
    ? ((error as { status: number }).status)
    : 0;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message.slice(0, 240) : 'Offline replay failed';
}

/** Serialize replay across tabs when Web Locks exist; single-tab/test environments use the direct path. */
async function withFlushLock<T>(callback: () => Promise<T>): Promise<Awaited<T>> {
  const locks = typeof navigator === 'undefined' ? undefined : navigator.locks;
  return locks?.request ? await locks.request('opensui-offline-outbox-flush', callback) : await callback();
}

/** Replay queued mutations sequentially. Transient failures stop the queue; permanent 4xx are reported. */
export async function flushOfflineOutbox(executor: OfflineExecutor | null = configuredExecutor): Promise<OfflineFlushResult> {
  if (!executor) return { succeeded: 0, failed: [], remaining: await pendingOfflineActionCount() };
  flushing ??= withFlushLock(async () => {
    syncing = true;
    emitChanged();
    const result: OfflineFlushResult = { succeeded: 0, failed: [], remaining: 0 };
    let blocked = false;
    while (!blocked) {
      const actions = await listOfflineActions();
      if (!actions.length) break;
      let progressed = false;
      for (const action of actions) {
        try {
          await executor(action);
          await idbDelete(OUTBOX_STORE, action.idempotencyKey);
          memory.outbox.delete(action.idempotencyKey);
          result.succeeded += 1;
          progressed = true;
          emitChanged();
        } catch (error) {
          const status = errorStatus(error);
          const authBlocked = status === 401 || status === 403;
          const permanent = status >= 400 && status < 500 && !authBlocked && status !== 408 && status !== 429;
          if (permanent) {
            result.failed.push({ action, status, message: errorMessage(error) });
            await idbDelete(OUTBOX_STORE, action.idempotencyKey);
            memory.outbox.delete(action.idempotencyKey);
            progressed = true;
            emitChanged();
            continue;
          }
          blocked = true;
          break;
        }
      }
      if (!progressed) break;
    }
    result.remaining = await pendingOfflineActionCount();
    syncing = false;
    emitChanged();
    return result;
  }).finally(() => {
    flushing = null;
  });
  return flushing;
}

/** Install the one window `online` listener. Returns an uninstaller for tests/embedding. */
export function installOfflineOutboxAutoFlush(executor?: OfflineExecutor): () => void {
  if (executor) configureOfflineExecutor(executor);
  if (onlineListenerInstalled || typeof window === 'undefined') return () => undefined;
  onlineListenerInstalled = true;
  const listener = () => {
    void flushOfflineOutbox().catch(() => undefined);
  };
  window.addEventListener('online', listener);
  return () => {
    window.removeEventListener('online', listener);
    onlineListenerInstalled = false;
  };
}

export interface OfflineStatus {
  isOnline: boolean;
  pendingOutboxCount: number;
  isSyncing: boolean;
  flushNow: () => Promise<OfflineFlushResult>;
}

export function useOfflineStatus(): OfflineStatus {
  const read = useCallback(() => (typeof navigator === 'undefined' ? true : navigator.onLine), []);
  const [isOnline, setIsOnline] = useState(read);
  const [pendingOutboxCount, setPendingOutboxCount] = useState(0);
  const [isSyncing, setIsSyncing] = useState(syncing);

  useEffect(() => {
    let alive = true;
    const refresh = () => {
      setIsOnline(read());
      setIsSyncing(syncing);
      void pendingOfflineActionCount().then((count) => {
        if (alive) setPendingOutboxCount(count);
      });
    };
    refresh();
    window.addEventListener('online', refresh);
    window.addEventListener('offline', refresh);
    window.addEventListener(OUTBOX_EVENT, refresh);
    return () => {
      alive = false;
      window.removeEventListener('online', refresh);
      window.removeEventListener('offline', refresh);
      window.removeEventListener(OUTBOX_EVENT, refresh);
    };
  }, [read]);

  const flushNow = useCallback(() => flushOfflineOutbox(), []);
  return { isOnline, pendingOutboxCount, isSyncing, flushNow };
}

export async function resetOfflineOutboxForTests(): Promise<void> {
  memory.snapshots.clear();
  memory.outbox.clear();
  memory.forced = false;
  const db = await openDatabase();
  if (db) {
    for (const store of [SNAPSHOT_STORE, OUTBOX_STORE]) {
      try {
        await requestPromise(db.transaction(store, 'readwrite').objectStore(store).clear());
      } catch {
        // Tests can continue on the memory fallback.
      }
    }
    db.close();
  }
  dbPromise = null;
  syncing = false;
  emitChanged();
}
