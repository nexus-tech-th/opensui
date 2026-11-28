import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from './api';

const fetchMock = vi.fn();

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});

describe('Wave 2 API wire contract', () => {
  const createMissionBody = { title: 'Parity mission', mode: 'CUSTOM', repo_path: '/repo', goal: 'ship safely' };
  const createPlaybookBody = { slug: 'safe-pr-review', title: 'Safe PR Review', markdown: '# Safe PR Review' };
  const cases: Array<{ name: string; invoke: () => Promise<unknown>; path: string; method: string; body?: unknown }> = [
    { name: 'lists missions', invoke: () => api.listMissions(), path: '/api/missions', method: 'GET' },
    { name: 'creates a mission', invoke: () => api.createMission(createMissionBody), path: '/api/missions', method: 'POST', body: createMissionBody },
    { name: 'pauses a mission', invoke: () => api.pauseMission('mission 1'), path: '/api/missions/mission%201/pause', method: 'POST', body: {} },
    { name: 'resumes a mission', invoke: () => api.resumeMission('mission 1'), path: '/api/missions/mission%201/resume', method: 'POST', body: {} },
    { name: 'lists playbooks', invoke: () => api.listPlaybooks(), path: '/api/playbooks', method: 'GET' },
    { name: 'creates a playbook', invoke: () => api.createPlaybook(createPlaybookBody), path: '/api/playbooks', method: 'POST', body: createPlaybookBody },
    { name: 'loads quota limits', invoke: () => api.getQuotaLimits(), path: '/api/quota/limits', method: 'GET' },
    { name: 'loads quota costs', invoke: () => api.getQuotaCosts(), path: '/api/quota/costs', method: 'GET' },
    { name: 'routes a task', invoke: () => api.routeTask({ task_kind: 'review', prompt_tokens: 1200, require_reasoning: true }), path: '/api/router/route', method: 'POST', body: { task_kind: 'review', prompt_tokens: 1200, require_reasoning: true } },
    { name: 'lists knowledge directives', invoke: () => api.listKnowledgeDirectives(), path: '/api/knowledge/directives', method: 'GET' },
    { name: 'scans knowledge', invoke: () => api.scanKnowledge({ repo_path: '/repo' }), path: '/api/knowledge/scan', method: 'POST', body: { repo_path: '/repo' } },
    { name: 'builds a context pack', invoke: () => api.createContextPack({ repo_path: '/repo', query: 'auth', token_budget: 4000 }), path: '/api/index/context-pack', method: 'POST', body: { repo_path: '/repo', query: 'auth', token_budget: 4000 } },
    { name: 'lists forge pull requests', invoke: () => api.listForgePrs(), path: '/api/forge/prs', method: 'GET' },
    { name: 'loads a forge pull request guide', invoke: () => api.getForgePrGuide('pr/42'), path: '/api/forge/prs/pr%2F42/guide', method: 'GET' },
    { name: 'loads sandbox capabilities', invoke: () => api.getSandboxCapabilities(), path: '/api/sandbox/capabilities', method: 'GET' },
    { name: 'creates a connect pairing session', invoke: () => api.pairConnectDevice({ device_name: 'iPhone', relay_url: 'wss://relay' }), path: '/api/connect/pair', method: 'POST', body: { device_name: 'iPhone', relay_url: 'wss://relay' } },
    { name: 'lists connect devices', invoke: () => api.listConnectDevices(), path: '/api/connect/devices', method: 'GET' },
    { name: 'revokes a connect device', invoke: () => api.revokeConnectDevice('device 9'), path: '/api/connect/devices/device%209/revoke', method: 'POST', body: {} },
  ];

  it.each(cases)('$name with the exact path, method, and JSON body', async ({ invoke, path, method, body }) => {
    fetchMock.mockResolvedValue(jsonResponse({}));
    await invoke();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [calledPath, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(calledPath).toBe(path);
    expect(init.method ?? 'GET').toBe(method);
    expect(init.headers).toMatchObject({ 'content-type': 'application/json' });
    if (method === 'POST') expect(init.body).toBe(JSON.stringify(body ?? {}));
    else expect(init.body).toBeUndefined();
  });

  it('throws ApiError with status and server message for non-OK responses', async () => {
    fetchMock.mockResolvedValue(new Response('database is grumpy', { status: 503 }));
    const failure = await api.listMissions().catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(ApiError);
    expect((failure as ApiError).status).toBe(503);
    expect((failure as ApiError).message).toBe('database is grumpy');
  });
});
