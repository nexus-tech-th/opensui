import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from './api';
import { API_TOKEN_KEY } from './runtime-config';

const fetchMock = vi.fn();

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
}

function calls(): Array<[string, RequestInit & { headers: Record<string, string> }]> {
  return fetchMock.mock.calls as Array<[string, RequestInit & { headers: Record<string, string> }]>;
}

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});

describe('secure cookie session and CSRF flow', () => {
  it('exchanges a pasted daemon token once, probes the cookie session, and attaches CSRF to mutations', async () => {
    fetchMock
      .mockResolvedValueOnce(jsonResponse({ session_id: 'sess_1', csrf_token: 'csrf_1', expires_at: '2099-01-01T00:00:00Z' }))
      .mockResolvedValueOnce(jsonResponse({ authenticated: true, session_id: 'sess_1', csrf_token: 'csrf_1', expires_at: '2099-01-01T00:00:00Z' }))
      .mockResolvedValueOnce(jsonResponse({ paused: true }));

    await api.createAuthSession('daemon-token-123');
    expect(calls()[0][0]).toBe('/api/auth/session');
    expect(calls()[0][1].credentials).toBe('include');
    expect(calls()[0][1].headers).toMatchObject({ authorization: 'Bearer daemon-token-123', 'x-opensui-token': 'daemon-token-123' });
    expect(calls()[1][0]).toBe('/api/auth/session');

    await api.pauseAllAgents();
    expect(calls()[2][1].headers['x-opensui-csrf']).toBe('csrf_1');
    expect(JSON.stringify(window.localStorage)).not.toContain('daemon-token-123');
    expect(JSON.stringify(window.sessionStorage)).not.toContain('daemon-token-123');
  });

  it('restores CSRF from GET /api/auth/session and scrubs legacy persisted bearer keys', async () => {
    window.localStorage.setItem(API_TOKEN_KEY, 'legacy-local-token');
    window.sessionStorage.setItem('opensui.daemon.token', 'legacy-session-token');
    fetchMock.mockResolvedValueOnce(jsonResponse({ authenticated: true, session_id: 'sess_2', csrf_token: 'csrf_2', expires_at: '2099-01-01T00:00:00Z' }));

    const status = await api.bootstrapAuthSession(true);
    expect(status.authenticated).toBe(true);
    expect(window.localStorage.getItem(API_TOKEN_KEY)).toBeNull();
    expect(window.sessionStorage.getItem('opensui.daemon.token')).toBeNull();

    fetchMock.mockResolvedValueOnce(jsonResponse({}));
    await api.probeQuotaNow();
    expect(calls()[1][1].headers['x-opensui-csrf']).toBe('csrf_2');
    expect(calls()[1][1].headers['x-idempotency-key']).toBeTruthy();
    expect(calls()[1][1].headers.authorization).toBeUndefined();
  });

  it('falls back to legacy auth status on 405 and re-probes instead of caching success forever', async () => {
    fetchMock
      .mockResolvedValueOnce(jsonResponse({ error: 'method not allowed' }, 405))
      .mockResolvedValueOnce(jsonResponse({ authenticated: true, mode: 'session', session_id: 'sess_legacy', csrf_token: 'csrf_legacy' }))
      .mockResolvedValueOnce(jsonResponse({ authenticated: true, session_id: 'sess_legacy', csrf_token: 'csrf_legacy' }));

    await expect(api.bootstrapAuthSession(true)).resolves.toMatchObject({ authenticated: true, csrf_token: 'csrf_legacy' });
    expect(calls()[0][0]).toBe('/api/auth/session');
    expect(calls()[1][0]).toBe('/api/auth/status');

    await api.bootstrapAuthSession();
    expect(calls()[2][0]).toBe('/api/auth/session');
  });

  it('logs out with CSRF and then stops sending it', async () => {
    fetchMock
      .mockResolvedValueOnce(jsonResponse({ session_id: 'sess_1', csrf_token: 'csrf_logout', expires_at: '2099-01-01T00:00:00Z' }))
      .mockResolvedValueOnce(jsonResponse({ authenticated: true, session_id: 'sess_1', csrf_token: 'csrf_logout' }))
      .mockResolvedValueOnce(jsonResponse({ logged_out: true }))
      .mockResolvedValueOnce(jsonResponse({}));
    await api.createAuthSession('token');
    await api.logoutAuthSession();
    expect(calls()[2][1].headers['x-opensui-csrf']).toBe('csrf_logout');
    await api.pauseAllAgents();
    expect(calls()[3][1].headers['x-opensui-csrf']).toBeUndefined();
  });
});

describe('Wave 5 typed control-plane client', () => {
  const cases: Array<{ name: string; run: () => Promise<unknown>; path: string; method: string; body?: unknown }> = [
    { name: 'mission DAG', run: () => api.getMissionDag('m 1'), path: '/api/missions/m%201/dag', method: 'GET' },
    { name: 'mission tick', run: () => api.tickMission('m1'), path: '/api/missions/m1/tick', method: 'POST', body: {} },
    { name: 'run playbook', run: () => api.runPlaybook('pb 1', { inputs: { repo: 'x' } }), path: '/api/playbooks/pb%201/run', method: 'POST', body: { inputs: { repo: 'x' } } },
    { name: 'create takeover', run: () => api.createTakeover('t 1', 'inspect'), path: '/api/threads/t%201/takeovers', method: 'POST', body: { user_note: 'inspect' } },
    { name: 'release takeover', run: () => api.releaseTakeover('to 1', 'done'), path: '/api/takeovers/to%201/release', method: 'POST', body: { user_note: 'done' } },
    { name: 'list takeovers', run: () => api.listTakeovers('t1'), path: '/api/takeovers?thread_id=t1', method: 'GET' },
    { name: 'scan repo index', run: () => api.scanRepoIndex('/repo'), path: '/api/index/scan', method: 'POST', body: { repo_path: '/repo' } },
    { name: 'wiki pages', run: () => api.getWikiPages('/repo'), path: '/api/index/wiki?repo_path=%2Frepo', method: 'GET' },
    { name: 'regenerate wiki', run: () => api.regenerateWiki('/repo'), path: '/api/index/wiki/regenerate', method: 'POST', body: { repo_path: '/repo' } },
    { name: 'search wiki', run: () => api.searchWiki({ repoPath: '/repo', q: 'sqlite', category: 'concepts', limit: 10 }), path: '/api/wiki/search?repo_path=%2Frepo&q=sqlite&category=concepts&limit=10', method: 'GET' },
    { name: 'upsert wiki', run: () => api.upsertWikiPage({ repo_path: '/repo', page_key: 'note', title: 'Note', category: 'concepts', purpose: 'Purpose', body_md: 'Body' }), path: '/api/wiki/upsert', method: 'POST', body: { repo_path: '/repo', page_key: 'note', title: 'Note', category: 'concepts', purpose: 'Purpose', body_md: 'Body' } },
    { name: 'lint wiki', run: () => api.lintWiki('/repo'), path: '/api/wiki/lint', method: 'POST', body: { repo_path: '/repo' } },
    { name: 'wiki catalog', run: () => api.getWikiCatalog('/repo'), path: '/api/wiki/catalog?repo_path=%2Frepo', method: 'GET' },
    { name: 'probe quota', run: () => api.probeQuotaNow(), path: '/api/quota/probe', method: 'POST', body: {} },
    { name: 'regenerate PR guide', run: () => api.regeneratePrGuide('pr/1'), path: '/api/forge/prs/pr%2F1/guide/regenerate', method: 'POST', body: {} },
    { name: 'ACP registry', run: () => api.listAcpRegistry(), path: '/api/acp/registry', method: 'GET' },
    { name: 'ACP sync', run: () => api.syncAcpRegistry(), path: '/api/acp/registry/sync', method: 'POST', body: {} },
    { name: 'ACP install', run: () => api.installAcpAgent('claude-code', { channel: 'stable' }), path: '/api/acp/registry/claude-code/install', method: 'POST', body: { channel: 'stable' } },
    { name: 'ACP rollback', run: () => api.rollbackAcpAgent('codex'), path: '/api/acp/registry/codex/rollback', method: 'POST', body: {} },
    { name: 'ACP auto-update', run: () => api.autoUpdateAcpRegistry(), path: '/api/acp/registry/auto-update', method: 'POST', body: {} },
    { name: 'create webhook', run: () => api.createNotificationWebhook({ kind: 'slack', label: 'ops', url: 'https://hook' }), path: '/api/notifications/webhooks', method: 'POST', body: { kind: 'slack', label: 'ops', url: 'https://hook' } },
    { name: 'create ICS token', run: () => api.createIcsToken({ agent_id: 'a1', label: 'phone' }), path: '/api/routines/tokens', method: 'POST', body: { agent_id: 'a1', label: 'phone' } },
    { name: 'revoke ICS token', run: () => api.revokeIcsToken('tok 1'), path: '/api/routines/tokens/tok%201', method: 'DELETE' },
    { name: 'restore checkpoint', run: () => api.restoreCheckpoint('t1', 'cp 1'), path: '/api/threads/t1/checkpoints/cp%201/restore', method: 'POST', body: {} },
    { name: 'cleanup worktree', run: () => api.cleanupWorktree({ repo_root: '/repo', worktree_path: '/repo-wt', branch: 'wt/branch' }), path: '/api/worktrees/cleanup', method: 'POST', body: { repo_root: '/repo', worktree_path: '/repo-wt', branch: 'wt/branch' } },
  ];

  it.each(cases)('$name uses the exact live route contract', async ({ run, path, method, body }) => {
    fetchMock.mockResolvedValue(jsonResponse(method === 'GET' ? [] : {}));
    await run();
    const [calledPath, init] = calls()[0];
    expect(calledPath).toBe(path);
    expect(init.method ?? 'GET').toBe(method);
    expect(init.credentials).toBe('include');
    if (method === 'GET' || method === 'DELETE') expect(init.body).toBeUndefined();
    else expect(init.body).toBe(JSON.stringify(body ?? {}));
  });

  it('normalizes both raw and wrapped ACP registry documents', async () => {
    fetchMock.mockResolvedValueOnce(jsonResponse({ document: { version: '1', agents: [{ id: 'a' }], extensions: [] }, source: 'cache_fallback' }));
    const wrapped = await api.listAcpRegistry();
    expect(wrapped.version).toBe('1');
    expect(wrapped.agents).toHaveLength(1);
    expect(wrapped.source).toBe('cache_fallback');
  });
});
