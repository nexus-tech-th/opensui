import { renderHook, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { api } from './api';
import {
  cacheSnapshot,
  enqueueOfflineAction,
  flushOfflineOutbox,
  listOfflineActions,
  pendingOfflineActionCount,
  readCachedSnapshot,
  useOfflineStatus,
} from './offline-outbox';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
}

describe('offline IndexedDB cache and action outbox', () => {
  it('queues approved mutations with deterministic idempotency keys', async () => {
    const action = await enqueueOfflineAction({
      method: 'POST',
      path: '/api/missions/m1/tick',
      idempotencyKey: '11111111-1111-4111-8111-111111111111',
      body: {},
    });
    expect(action.idempotencyKey).toBe('11111111-1111-4111-8111-111111111111');
    const [stored] = await listOfflineActions();
    expect(stored.body).toEqual({});
    expect(await pendingOfflineActionCount()).toBe(1);
  });

  it('refuses to queue authentication or raw-secret routes', async () => {
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/auth/session', body: {} })).rejects.toThrow('not approved');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/secrets', body: {} })).rejects.toThrow('not approved');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/threads/t1/messages', body: { content: 'may contain a pasted secret' } }))
      .rejects.toThrow('not approved');
  });

  it('rejects traversal, fragments, queries, and camelCase secret-shaped payload keys', async () => {
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/missions/%2e%2e/tick', body: {} })).rejects.toThrow('Encoded dot');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/missions/../tick', body: {} })).rejects.toThrow('Dot segments');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe?x=1', body: {} })).rejects.toThrow('exact daemon API');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe#fragment', body: {} })).rejects.toThrow('exact daemon API');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/index/scan', body: { repo_path: '/repo', accessToken: 'x' } })).rejects.toThrow('Secret-shaped');
    await expect(enqueueOfflineAction({ method: 'POST', path: '/api/index/scan', body: { repo_path: '/repo', clientSecret: 'x' } })).rejects.toThrow('Secret-shaped');
  });

  it('caches read-only snapshots but rejects secret/transcript-shaped cache keys', async () => {
    await cacheSnapshot('agents', [{ id: 'a1', api_key: 'hidden' }]);
    await expect(readCachedSnapshot<Array<Record<string, unknown>>>('agents')).resolves.toEqual([{ id: 'a1', api_key: '[redacted]' }]);
    await expect(cacheSnapshot('thread-messages', [])).rejects.toThrow('not safe');
  });

  it('replays queued mutations sequentially with idempotency and CSRF headers', async () => {
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(jsonResponse({ session_id: 'sess', csrf_token: 'csrf_replay', expires_at: '2099-01-01T00:00:00Z' }))
      .mockResolvedValueOnce(jsonResponse({ authenticated: true, session_id: 'sess', csrf_token: 'csrf_replay' }))
      .mockImplementation(() => Promise.resolve(jsonResponse({})));
    vi.stubGlobal('fetch', fetchMock);
    await api.createAuthSession('daemon-token');
    await enqueueOfflineAction({ method: 'POST', path: '/api/missions/m1/tick', idempotencyKey: 'key-1', body: {} });
    await enqueueOfflineAction({ method: 'POST', path: '/api/missions/m1/tick', idempotencyKey: 'key-2', body: {} });

    const result = await flushOfflineOutbox();
    expect(result).toMatchObject({ succeeded: 2, failed: [], remaining: 0 });
    expect(fetchMock).toHaveBeenCalledTimes(4);
    expect(fetchMock.mock.calls[2][1].headers['x-idempotency-key']).toBe('key-1');
    expect(fetchMock.mock.calls[2][1].headers['x-opensui-csrf']).toBe('csrf_replay');
    expect(fetchMock.mock.calls[3][1].headers['x-idempotency-key']).toBe('key-2');
    expect(fetchMock.mock.calls[3][1].headers['x-opensui-csrf']).toBe('csrf_replay');
  });

  it('reports permanent 4xx failures while continuing independent queued actions', async () => {
    const fetchMock = vi.fn()
      .mockResolvedValueOnce(jsonResponse({ error: 'bad' }, 400))
      .mockResolvedValueOnce(jsonResponse({}));
    vi.stubGlobal('fetch', fetchMock);
    await enqueueOfflineAction({ method: 'POST', path: '/api/missions/m1/tick', idempotencyKey: 'bad-key', body: {} });
    await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'good-key', body: {} });
    const result = await flushOfflineOutbox();
    expect(result.succeeded).toBe(1);
    expect(result.failed).toHaveLength(1);
    expect(result.failed[0].status).toBe(400);
    expect(result.remaining).toBe(0);
  });

  it('keeps actions queued on 401/403 so re-authentication can replay them', async () => {
    const executor = vi.fn().mockRejectedValue(Object.assign(new Error('csrf expired'), { status: 403 }));
    await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'auth-key', body: {} });
    const result = await flushOfflineOutbox(executor);
    expect(result).toMatchObject({ succeeded: 0, failed: [], remaining: 1 });
    expect((await listOfflineActions()).map((action) => action.idempotencyKey)).toEqual(['auth-key']);
  });

  it('stops at transient network failures so ordering is preserved for a later reconnect', async () => {
    const executor = vi.fn().mockRejectedValueOnce(new TypeError('offline')).mockResolvedValueOnce({});
    await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'first', body: {} });
    await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'second', body: {} });
    const result = await flushOfflineOutbox(executor);
    expect(result.succeeded).toBe(0);
    expect(result.remaining).toBe(2);
    expect(executor).toHaveBeenCalledTimes(1);
  });

  it('exposes online state, pending count, syncing state, and flushNow through useOfflineStatus', async () => {
    const online = vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(false);
    await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'hook-key', body: {} });
    const hook = renderHook(() => useOfflineStatus());
    await waitFor(() => expect(hook.result.current.pendingOutboxCount).toBe(1));
    expect(hook.result.current.isOnline).toBe(false);
    expect(typeof hook.result.current.flushNow).toBe('function');
    online.mockRestore();
  });

  it('uses navigator.locks with the flush lock name when Web Locks are available', async () => {
    const descriptor = Object.getOwnPropertyDescriptor(navigator, 'locks');
    const request = vi.fn(async (_name: string, callback: () => Promise<unknown>) => callback());
    Object.defineProperty(navigator, 'locks', { configurable: true, value: { request } });
    try {
      const executor = vi.fn().mockResolvedValue({});
      await enqueueOfflineAction({ method: 'POST', path: '/api/quota/probe', idempotencyKey: 'lock-key', body: {} });
      const result = await flushOfflineOutbox(executor);
      expect(request).toHaveBeenCalledTimes(1);
      expect(request.mock.calls[0][0]).toBe('opensui-offline-outbox-flush');
      expect(result).toEqual({ succeeded: 1, failed: [], remaining: 0 });
    } finally {
      if (descriptor) Object.defineProperty(navigator, 'locks', descriptor);
      else Reflect.deleteProperty(navigator, 'locks');
    }
  });
});
