import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, websocketUrl } from './api';
import { API_BASE_URL_KEY, API_TOKEN_KEY, currentRuntimeConfig, ensureRuntimeConfig, setExplicitlyLocked, setSessionToken } from './runtime-config';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const fetchMock = vi.fn();

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

function lastCall(): [string, RequestInit & { headers: Record<string, string> }] {
  return fetchMock.mock.calls[fetchMock.mock.calls.length - 1] as [string, RequestInit & { headers: Record<string, string> }];
}

beforeEach(() => {
  fetchMock.mockReset();
  invoke.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});

describe('Wave 3 API wire contract', () => {
  const createMissionBody = { title: 'Parity mission', mode: 'PARITY_SYNC' as const, repo_path: '/repo', goal: 'ship safely' };
  const createPlaybookBody = { slug: 'safe-pr-review', title: 'Safe PR Review', markdown: '# Safe PR Review' };
  const droplet = { name: 'Rin', status: 'IDLE' as const };
  const createProjectBody = {
    name: 'ERP Modernization',
    repo_path: '/workspace/erp',
    aliases: ['@erp'],
    tags: ['finance'],
    start_confirmation_mode: 'always_confirm' as const,
  };
  const projectAgentsBody = [{ agent_id: 'agent 1', role_in_project: 'Lead', is_primary: true }];
  const createLineChannelBody = {
    name: 'Ops OA',
    routing_mode: 'dedicated' as const,
    agent_id: 'agent 1',
    mention_aliases: ['@mizu'],
    owner_user_ids: ['Uowner'],
    allowed_approver_user_ids: ['Ulead'],
    allowed_group_ids: ['Cgroup'],
    approval_actor_policy: 'owner_and_allowed_only' as const,
    default_confirmation_mode: 'always_confirm' as const,
    channel_secret: 'line-channel-secret',
    channel_access_token: 'line-access-token',
  };
  const updateLineChannelBody = { name: 'Ops OA renamed', channel_secret: 'rotated-line-secret' };
  const updateGroupBody = { default_project_id: 'proj 1', multi_project: true, allowed_agent_ids: ['agent 1'], retention_days: 30 };
  const cases: Array<{ name: string; invoke: () => Promise<unknown>; path: string; method: string; body?: unknown }> = [
    { name: 'lists team projects', invoke: () => api.listProjects(), path: '/api/projects', method: 'GET' },
    { name: 'creates a team project', invoke: () => api.createProject(createProjectBody), path: '/api/projects', method: 'POST', body: createProjectBody },
    { name: 'loads project detail', invoke: () => api.getProject('proj 1'), path: '/api/projects/proj%201', method: 'GET' },
    { name: 'updates a team project', invoke: () => api.updateProject('proj 1', { start_confirmation_mode: 'auto_start' }), path: '/api/projects/proj%201', method: 'PATCH', body: { start_confirmation_mode: 'auto_start' } },
    { name: 'deletes a team project', invoke: () => api.deleteProject('proj 1'), path: '/api/projects/proj%201', method: 'DELETE', body: {} },
    { name: 'upserts one project agent atomically', invoke: () => api.upsertProjectAgent('proj 1', 'agent 1', { role_in_project: 'Lead', make_primary_if_none: true }), path: '/api/projects/proj%201/agents/agent%201', method: 'PUT', body: { role_in_project: 'Lead', make_primary_if_none: true } },
    { name: 'replaces a project roster', invoke: () => api.setProjectAgents('proj 1', projectAgentsBody), path: '/api/projects/proj%201/agents', method: 'PUT', body: { agents: projectAgentsBody } },
    { name: 'removes a project agent', invoke: () => api.removeProjectAgent('proj 1', 'agent 1'), path: '/api/projects/proj%201/agents/agent%201', method: 'DELETE', body: {} },
    { name: 'lists LINE OA channels', invoke: () => api.listLineChannels(), path: '/api/channels/line', method: 'GET' },
    { name: 'creates a LINE OA channel', invoke: () => api.createLineChannel(createLineChannelBody), path: '/api/channels/line', method: 'POST', body: createLineChannelBody },
    { name: 'updates a LINE OA channel', invoke: () => api.updateLineChannel('line 1', updateLineChannelBody), path: '/api/channels/line/line%201', method: 'PATCH', body: updateLineChannelBody },
    { name: 'deletes a LINE OA channel', invoke: () => api.deleteLineChannel('line 1'), path: '/api/channels/line/line%201', method: 'DELETE', body: {} },
    { name: 'lists external chat groups', invoke: () => api.listExternalChatGroups(), path: '/api/channels/groups', method: 'GET' },
    { name: 'updates external chat group history settings', invoke: () => api.updateExternalChatGroup('group 1', updateGroupBody), path: '/api/channels/groups/group%201', method: 'PATCH', body: updateGroupBody },
    { name: 'searches external chat group messages', invoke: () => api.listExternalChatGroupMessages('group 1', { limit: 30, q: 'checkout rollout' }), path: '/api/channels/groups/group%201/messages?limit=30&q=checkout+rollout', method: 'GET' },
    { name: 'lists pending LINE channel actions', invoke: () => api.listPendingChannelActions(), path: '/api/channels/actions/pending', method: 'GET' },
    { name: 'resolves a pending LINE channel action', invoke: () => api.resolvePendingChannelAction('action 1', { decision: 'approve', selected_project_id: 'proj 1' }), path: '/api/channels/actions/action%201/resolve', method: 'POST', body: { decision: 'approve', selected_project_id: 'proj 1' } },
    { name: 'lists missions', invoke: () => api.listMissions(), path: '/api/missions', method: 'GET' },
    { name: 'creates a mission with a canonical mode', invoke: () => api.createMission(createMissionBody), path: '/api/missions', method: 'POST', body: createMissionBody },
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
    { name: 'approves a pull request', invoke: () => api.reviewForgePr('pr/42', { decision: 'approve' }), path: '/api/forge/prs/pr%2F42/review', method: 'POST', body: { decision: 'approve' } },
    { name: 'requests changes with a comment', invoke: () => api.reviewForgePr('pr_1', { decision: 'request_changes', comment: 'add a test' }), path: '/api/forge/prs/pr_1/review', method: 'POST', body: { decision: 'request_changes', comment: 'add a test' } },
    { name: 'loads sandbox capabilities', invoke: () => api.getSandboxCapabilities(), path: '/api/sandbox/capabilities', method: 'GET' },
    { name: 'creates a connect pairing session', invoke: () => api.pairConnectDevice({ device_name: 'iPhone', relay_url: 'wss://relay' }), path: '/api/connect/pair', method: 'POST', body: { device_name: 'iPhone', relay_url: 'wss://relay' } },
    { name: 'lists connect devices', invoke: () => api.listConnectDevices(), path: '/api/connect/devices', method: 'GET' },
    { name: 'revokes a connect device', invoke: () => api.revokeConnectDevice('device 9'), path: '/api/connect/devices/device%209/revoke', method: 'POST', body: {} },
    { name: 'patches an agent', invoke: () => api.updateAgent('agent 1', droplet), path: '/api/agents/agent%201', method: 'PATCH', body: droplet },
    { name: 'pauses all agents', invoke: () => api.pauseAllAgents(), path: '/api/agents/pause-all', method: 'POST', body: {} },
    { name: 'forks a side thread', invoke: () => api.forkThread('thr 1', { title: 'Side quest' }), path: '/api/threads/thr%201/fork', method: 'POST', body: { title: 'Side quest' } },
    { name: 'cancels a delegation with a reason', invoke: () => api.cancelDelegation('task 1', 'wrong branch'), path: '/api/delegations/task%201/cancel', method: 'POST', body: { reason: 'wrong branch' } },
    { name: 'cancels a delegation without a reason', invoke: () => api.cancelDelegation('task_2'), path: '/api/delegations/task_2/cancel', method: 'POST', body: {} },
    { name: 'sends a queued message', invoke: () => api.sendMessage('t1', 'hi', 'queue'), path: '/api/threads/t1/messages', method: 'POST', body: { content: 'hi', mode: 'queue', fresh_context: false } },
    { name: 'sends a steering message', invoke: () => api.sendMessage('t1', 'hi', 'steer'), path: '/api/threads/t1/messages', method: 'POST', body: { content: 'hi', mode: 'steer', fresh_context: false } },
    { name: 'sends a restart message', invoke: () => api.sendMessage('t1', 'hi', 'restart'), path: '/api/threads/t1/messages', method: 'POST', body: { content: 'hi', mode: 'restart', fresh_context: true } },
  ];

  it.each(cases)('$name with the exact path, method, and JSON body', async ({ invoke: run, path, method, body }) => {
    fetchMock.mockResolvedValue(jsonResponse({}));
    await run();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [calledPath, init] = lastCall();
    expect(calledPath).toBe(path);
    expect(init.method ?? 'GET').toBe(method);
    expect(init.headers).toMatchObject({ 'content-type': 'application/json' });
    if (method === 'GET' || method === 'DELETE') expect(init.body).toBeUndefined();
    else expect(init.body).toBe(JSON.stringify(body ?? {}));
  });

  it('carries structured slug conflict details on ApiError', async () => {
    fetchMock.mockResolvedValue(jsonResponse({ error: 'slug_taken', message: 'Project slug “tea-shop” is already used.', slug: 'tea-shop' }, 409));
    const failure = (await api.createProject({ name: 'Tea Shop', repo_path: '/repo/tea-shop', slug: 'tea-shop' }).catch((error: unknown) => error)) as ApiError;
    expect(failure).toBeInstanceOf(ApiError);
    expect(failure.code).toBe('slug_taken');
    expect(failure.slug).toBe('tea-shop');
    expect(failure.message).toBe('Project slug “tea-shop” is already used.');
  });

  it('submits a secret to POST /api/secrets and returns only the opaque reference', async () => {
    fetchMock.mockResolvedValue(jsonResponse({ secret_ref: 'opensui-secret://sec_1', name: 'browserstack' }, 201));
    const reply = await api.createSecret({ name: 'browserstack', value: 'hunter2-raw', scope_thread_id: 't1' });
    const [path, init] = lastCall();
    expect(path).toBe('/api/secrets');
    expect(init.method).toBe('POST');
    expect(JSON.parse(init.body as string)).toEqual({ name: 'browserstack', value: 'hunter2-raw', scope_thread_id: 't1' });
    expect(reply).toEqual({ secret_ref: 'opensui-secret://sec_1', name: 'browserstack' });
    expect(JSON.stringify(reply)).not.toContain('hunter2-raw');
  });

  it('returns an opaque error without leaking raw or long echoed secrets', async () => {
    const longSecret = `-----BEGIN PRIVATE KEY-----\n${'MIIEpAIBAAKCAQEA'.repeat(60)}\n-----END PRIVATE KEY-----`;
    fetchMock.mockResolvedValue(new Response(`rejected value ${longSecret}: too short`, { status: 400 }));
    const failure = (await api.createSecret({ name: 'x', value: longSecret }).catch((error: unknown) => error)) as ApiError;
    expect(failure.status).toBe(400);
    expect(failure.message).not.toContain('BEGIN PRIVATE KEY');
    expect(failure.message).not.toContain('MIIEpAIBAAKCAQEA');
    expect(failure.message).toMatch(/rejected the secret/i);
  });

  it('suppresses LINE channel error bodies so echoed channel secrets can never leak', async () => {
    fetchMock.mockResolvedValue(new Response('LINE rejected line-channel-secret and line-access-token verbatim', { status: 400 }));
    const failure = (await api.createLineChannel(createLineChannelBody).catch((error: unknown) => error)) as ApiError;
    expect(failure.status).toBe(400);
    expect(failure.message).not.toContain('line-channel-secret');
    expect(failure.message).not.toContain('line-access-token');
    expect(failure.message).toBe('Request failed (HTTP 400)');
  });

  it('refuses a secret reply that carries no vault reference', async () => {
    fetchMock.mockResolvedValue(jsonResponse({ name: 'x' }));
    await expect(api.createSecret({ name: 'x', value: 'v' })).rejects.toThrow('vault reference');
  });

  it('throws ApiError with status and server message for non-OK responses', async () => {
    fetchMock.mockResolvedValue(new Response('database is grumpy', { status: 503 }));
    const failure = await api.listMissions().catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(ApiError);
    expect((failure as ApiError).status).toBe(503);
    expect((failure as ApiError).message).toBe('database is grumpy');
  });

  it('reads JSON error bodies and never treats an HTML 200 as success', async () => {
    fetchMock.mockResolvedValueOnce(jsonResponse({ error: 'not_found' }, 404));
    await expect(api.listMissions()).rejects.toMatchObject({ status: 404, message: 'Not found on this daemon' });
    fetchMock.mockResolvedValueOnce(new Response('<!doctype html><title>spa</title>', { status: 200 }));
    await expect(api.pauseAllAgents()).rejects.toThrow('not JSON');
  });

  it('reports an unreachable daemon as status 0', async () => {
    fetchMock.mockRejectedValue(new TypeError('connect refused'));
    await expect(api.listAgents()).rejects.toMatchObject({ status: 0 });
  });
});

describe('Projects and LINE OA canonical wire DTOs', () => {
  const canonicalAction = {
    id: 'action_1',
    platform: 'line',
    channel_id: 'line_1',
    group_id: 'group_1',
    external_chat_id: 'Cgroup',
    agent_id: 'agent_1',
    requester_external_id: 'Urequester',
    kind: 'pick_project',
    task_prompt: '@mizu investigate checkout rollout',
    candidate_project_ids: ['proj_ops', 'proj_parity'],
    selected_project_id: null,
    attention_item_id: 'att_line_1',
    quote_token: 'quote_1',
    status: 'PENDING',
    resolved_by: null,
    expires_at: '2026-11-29T10:00:00.000Z',
    created_at: '2026-11-28T10:00:00.000Z',
    resolved_at: null,
  };
  const canonicalChannel = {
    id: 'line_1',
    name: 'Ops OA',
    routing_mode: 'group_hub',
    agent_id: null,
    bot_user_id: 'Ubot',
    bot_display_name: 'OpenSUI Hub',
    mention_aliases: ['@mizu'],
    owner_user_ids: ['Uowner'],
    allowed_approver_user_ids: ['Ulead'],
    allowed_group_ids: [],
    approval_actor_policy: 'owner_and_allowed_only',
    default_confirmation_mode: 'always_confirm',
    enabled: true,
    has_channel_secret: true,
    has_access_token: true,
    created_at: '2026-11-28T10:00:00.000Z',
    updated_at: '2026-11-28T10:00:00.000Z',
  };
  const canonicalGroup = {
    id: 'group_1',
    platform: 'line',
    external_group_id: 'Cgroup',
    chat_type: 'group',
    title: 'Ops Group',
    default_project_id: 'proj_ops',
    multi_project: true,
    retention_days: 30,
    allowed_agent_ids: ['agent_1'],
    message_count: 12,
    last_message_at: '2026-11-28T10:00:00.000Z',
    created_at: '2026-11-28T09:00:00.000Z',
    updated_at: '2026-11-28T10:00:00.000Z',
  };
  const canonicalMessage = {
    id: 'message_1',
    group_id: 'group_1',
    external_message_id: 'evt_1',
    sender_external_id: 'Urequester',
    sender_display_name: 'Owner',
    sender_agent_id: null,
    message_type: 'text',
    content_text: '@mizu investigate checkout rollout',
    quoted_message_id: null,
    quote_token: 'quote_1',
    mentions: ['Ubot'],
    created_at: '2026-11-28T10:00:00.000Z',
  };

  it('unwraps canonical envelopes without renaming Rust DTO fields', async () => {
    fetchMock.mockResolvedValueOnce(jsonResponse({ actions: [canonicalAction] }));
    const actions = await api.listPendingChannelActions();
    expect(actions.actions).toEqual([canonicalAction]);

    fetchMock.mockResolvedValueOnce(jsonResponse({ channels: [canonicalChannel] }));
    const channels = await api.listLineChannels();
    expect(channels.channels).toEqual([canonicalChannel]);
    expect(channels.channels[0].has_access_token).toBe(true);
    expect(channels.channels[0]).not.toHaveProperty('has_channel_access_token');

    fetchMock.mockResolvedValueOnce(jsonResponse({ groups: [canonicalGroup] }));
    const groups = await api.listExternalChatGroups();
    expect(groups.groups).toEqual([canonicalGroup]);

    fetchMock.mockResolvedValueOnce(jsonResponse({ messages: [canonicalMessage] }));
    const messages = await api.listExternalChatGroupMessages('group_1');
    expect(messages.messages).toEqual([canonicalMessage]);
  });

  it('resolves canonical actions and keeps the nullable thread_id contract', async () => {
    const approved = { ...canonicalAction, status: 'APPROVED', selected_project_id: 'proj_ops', resolved_by: 'web_ui', resolved_at: '2026-11-28T10:01:00.000Z' };
    fetchMock.mockResolvedValueOnce(jsonResponse({ action: approved, thread_id: null }));
    const reply = await api.resolvePendingChannelAction('action_1', { decision: 'approve', selected_project_id: 'proj_ops' });
    expect(reply.action).toEqual(approved);
    expect(reply.thread_id).toBeNull();
    expect(JSON.parse(lastCall()[1].body as string)).toEqual({ decision: 'approve', selected_project_id: 'proj_ops' });
  });

  it('defensively unwraps bare object detail and mutation responses during rollout', async () => {
    const bareProject = {
      id: 'proj_ops', slug: 'ops', name: 'Ops', description: 'Operations', repo_path: '/repo/ops', default_branch: 'main',
      aliases: ['@ops'], tags: ['line'], start_confirmation_mode: 'always_confirm', created_at: '2026-11-28T09:00:00.000Z', updated_at: '2026-11-28T10:00:00.000Z',
      agents: [{ project_id: 'proj_ops', agent_id: 'agent_1', role_in_project: 'Lead', is_primary: true, created_at: '2026-11-28T09:00:00.000Z' }],
    };

    fetchMock.mockResolvedValueOnce(jsonResponse(bareProject));
    const detail = await api.getProject('proj_ops');
    expect(detail.project).toMatchObject({ id: 'proj_ops', name: 'Ops' });
    expect(detail.agents).toHaveLength(1);

    fetchMock.mockResolvedValueOnce(jsonResponse(bareProject));
    const updatedProject = await api.updateProject('proj_ops', { name: 'Ops' });
    expect(updatedProject.project).toMatchObject({ id: 'proj_ops', name: 'Ops' });

    fetchMock.mockResolvedValueOnce(jsonResponse(canonicalChannel));
    const updatedChannel = await api.updateLineChannel('line_1', { name: 'Ops OA' });
    expect(updatedChannel.channel).toEqual(canonicalChannel);

    fetchMock.mockResolvedValueOnce(jsonResponse(canonicalGroup));
    const updatedGroup = await api.updateExternalChatGroup('group_1', {});
    expect(updatedGroup.group).toEqual(canonicalGroup);

    fetchMock.mockResolvedValueOnce(jsonResponse(canonicalAction));
    const resolved = await api.resolvePendingChannelAction('action_1', { decision: 'reject' });
    expect(resolved.action).toEqual(canonicalAction);
    expect(resolved.thread_id).toBeUndefined();
  });

  it('defensively unwraps bare rollout payloads and defaults missing group access/message counts', async () => {
    fetchMock.mockResolvedValueOnce(jsonResponse([{ ...canonicalChannel, has_access_token: undefined, has_channel_access_token: true }]));
    const channels = await api.listLineChannels();
    expect(channels.channels[0].has_access_token).toBe(true);

    fetchMock.mockResolvedValueOnce(jsonResponse([{ ...canonicalGroup, allowed_agent_ids: undefined, message_count: undefined }]));
    const groups = await api.listExternalChatGroups();
    expect(groups.groups[0].allowed_agent_ids).toEqual([]);
    expect(groups.groups[0].message_count).toBe(0);

    fetchMock.mockResolvedValueOnce(jsonResponse([{
      project: {
        id: 'proj_ops', slug: 'ops', name: 'Ops', description: 'Operations', repo_path: '/repo/ops', default_branch: 'main',
        aliases: ['@ops'], tags: ['line'], start_confirmation_mode: 'always_confirm', created_at: '2026-11-28T09:00:00.000Z', updated_at: '2026-11-28T10:00:00.000Z',
      },
      agents: [{ project_id: 'proj_ops', agent_id: 'agent_1', role_in_project: 'Lead', is_primary: true, created_at: '2026-11-28T09:00:00.000Z' }],
      thread_count: 2,
      external_group_count: 1,
    }]));
    const projects = await api.listProjects();
    expect(projects.projects[0]).toMatchObject({ id: 'proj_ops', name: 'Ops', agent_count: 1, active_thread_count: 2, bound_group_count: 1 });
  });
});

describe('daemon connection and bearer auth', () => {
  it('defaults to same-origin relative URLs with cookie credentials and no auth header', async () => {
    fetchMock.mockResolvedValue(jsonResponse([]));
    await api.listAgents();
    const [path, init] = lastCall();
    expect(path).toBe('/api/agents');
    expect(init.credentials).toBe('include');
    expect(init.headers.authorization).toBeUndefined();
    const socket = new URL(websocketUrl());
    expect(socket.pathname).toBe('/ws');
    expect(socket.host).toBe(window.location.host);
    expect(socket.searchParams.has('token')).toBe(false);
  });

  it('uses window.__OPENSUI_CONFIG__ for the memory-only bearer header, but not a browser WebSocket token', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310/', token: 'cfg-token' };
    fetchMock.mockResolvedValue(jsonResponse([]));
    await api.listAgents();
    const [url, init] = lastCall();
    expect(url).toBe('http://127.0.0.1:4310/api/agents');
    expect(init.headers.authorization).toBe('Bearer cfg-token');
    expect(websocketUrl()).toBe('ws://127.0.0.1:4310/ws');
  });

  it('strips credentials from a configured WebSocket URL in browser mode', () => {
    window.__OPENSUI_CONFIG__ = {
      wsUrl: 'ws://127.0.0.1:4310/ws?token=embedded&accessToken=also&TOKEN=upper&jwt=j&apikey=k1&api-key=k2&password=p&secret=s&client_secret=cs&keep=1',
      token: 'cfg-token',
    };
    expect(websocketUrl()).toBe('ws://127.0.0.1:4310/ws?keep=1');
  });

  it('clears the memory-only bearer token after an ordinary 401', async () => {
    setSessionToken('stale-memory-token');
    fetchMock.mockResolvedValueOnce(new Response('unauthorized', { status: 401 })).mockResolvedValueOnce(jsonResponse([]));
    await expect(api.listAgents()).rejects.toMatchObject({ status: 401 });
    expect(currentRuntimeConfig().token).toBeNull();
    await api.listAgents();
    expect(lastCall()[1].headers.authorization).toBeUndefined();
  });

  it('uses a saved daemon address, scrubs legacy tokens, and keeps pasted tokens memory-only', async () => {
    window.localStorage.setItem(API_BASE_URL_KEY, 'https://daemon.example.test');
    window.localStorage.setItem(API_TOKEN_KEY, 'stored-token');
    expect(currentRuntimeConfig()).toMatchObject({ source: 'local-storage', token: null });
    expect(window.localStorage.getItem(API_TOKEN_KEY)).toBeNull();
    setSessionToken('pasted-token');
    fetchMock.mockResolvedValue(jsonResponse([]));
    await api.listAgents();
    expect(lastCall()[1].headers.authorization).toBe('Bearer pasted-token');
    expect(websocketUrl()).toBe('wss://daemon.example.test/ws');
  });

  it('explicit lock suppresses ambient host tokens but not a newly validated memory fallback', () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'ambient-token' };
    setSessionToken('explicit-memory-token');
    setExplicitlyLocked(true);
    expect(currentRuntimeConfig().token).toBe('explicit-memory-token');
    expect(currentRuntimeConfig().token).not.toBe('ambient-token');
  });

  it('never sends the token over cleartext to a non-loopback host', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://192.168.1.20:4310', token: 'do-not-leak' };
    fetchMock.mockResolvedValue(jsonResponse([]));
    await api.listAgents();
    expect(lastCall()[1].headers.authorization).toBeUndefined();
    expect(websocketUrl()).not.toContain('do-not-leak');
    expect(currentRuntimeConfig().tokenWithheld).toBe(true);
  });

  it('ignores base URLs with an unsafe protocol or embedded credentials', () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'javascript:alert(1)' };
    expect(currentRuntimeConfig().baseUrl).toBe('');
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://user:pw@127.0.0.1:4310' };
    expect(currentRuntimeConfig().baseUrl).toBe('');
  });

  describe('inside the Tauri desktop shell', () => {
    beforeEach(() => {
      (window as unknown as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__ = {};
      return () => {
        delete (window as unknown as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__;
      };
    });

    it('resolves the daemon through get_daemon_connection', async () => {
      invoke.mockResolvedValue({ base_url: 'http://127.0.0.1:4310', ws_url: 'ws://127.0.0.1:4310/ws', token: 'ipc-token' });
      fetchMock.mockResolvedValue(jsonResponse([]));
      await api.listAgents();
      expect(invoke).toHaveBeenCalledWith('get_daemon_connection', undefined);
      expect(lastCall()[0]).toBe('http://127.0.0.1:4310/api/agents');
      expect(lastCall()[1].headers.authorization).toBe('Bearer ipc-token');
      expect(websocketUrl(await ensureRuntimeConfig())).toBe('ws://127.0.0.1:4310/ws?token=ipc-token');
    });

    it('asks again after a 401, because the daemon may have just written its token', async () => {
      invoke
        .mockResolvedValueOnce({ base_url: 'http://127.0.0.1:4310', ws_url: null, token: null })
        .mockResolvedValue({ base_url: 'http://127.0.0.1:4310', ws_url: null, token: 'fresh-token' });
      fetchMock.mockResolvedValueOnce(new Response('unauthorized', { status: 401 })).mockResolvedValueOnce(jsonResponse([]));
      await expect(api.listAgents()).resolves.toEqual([]);
      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect(lastCall()[1].headers.authorization).toBe('Bearer fresh-token');
    });

    it('drops a stale memory token on 401 so a rotated Tauri daemon token takes effect', async () => {
      setSessionToken('stale-memory-token');
      invoke
        .mockResolvedValueOnce({ base_url: 'http://127.0.0.1:4310', ws_url: null, token: 'stale-memory-token' })
        .mockResolvedValue({ base_url: 'http://127.0.0.1:4310', ws_url: null, token: 'rotated-tauri-token' });
      fetchMock.mockResolvedValueOnce(new Response('unauthorized', { status: 401 })).mockResolvedValueOnce(jsonResponse([]));
      await expect(api.listAgents()).resolves.toEqual([]);
      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect(lastCall()[1].headers.authorization).toBe('Bearer rotated-tauri-token');
    });
  });
describe('provider accounts, execution, archive, and filesystem API contract', () => {
  beforeEach(() => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://daemon.test' };
    fetchMock.mockImplementation(() => Promise.resolve(jsonResponse({})));
  });

  it('uses the exact locked provider instance and thread execution routes', async () => {
    const createBody = { provider_id: 'claude-code', display_name: 'Claude', auth_method: 'api_key' as const, api_key: 'sk-secret' };
    const updateBody = { display_name: 'Claude Work', api_key: 'sk-rotated' };
    const executionBody = { provider: 'claude-code', provider_instance_id: 'pi 1', model: 'claude-opus-5-5', reasoning_effort: 'xhigh', reset_session: true };
    const threadBody = { agent_id: 'agent 1', title: 'Project thread', repo_path: '/repo', project_id: 'proj 1', provider: 'claude-code', provider_instance_id: 'pi 1', model: 'claude-opus-5-5', reasoning_effort: 'high' };
    const cases: Array<{ invoke: () => Promise<unknown>; method: string; path: string; body?: unknown }> = [
      { invoke: () => api.listProviderInstances(), method: 'GET', path: '/api/provider-instances' },
      { invoke: () => api.createProviderInstance(createBody), method: 'POST', path: '/api/provider-instances', body: createBody },
      { invoke: () => api.updateProviderInstance('pi 1', updateBody), method: 'PATCH', path: '/api/provider-instances/pi%201', body: updateBody },
      { invoke: () => api.deleteProviderInstance('pi 1'), method: 'DELETE', path: '/api/provider-instances/pi%201' },
      { invoke: () => api.probeProviderInstance('pi 1'), method: 'POST', path: '/api/provider-instances/pi%201/probe', body: {} },
      { invoke: () => api.startProviderLogin('pi 1'), method: 'POST', path: '/api/provider-instances/pi%201/login/start', body: {} },
      { invoke: () => api.pollProviderLogin('pi 1', 'session 1'), method: 'GET', path: '/api/provider-instances/pi%201/login/session%201' },
      { invoke: () => api.submitProviderLogin('pi 1', 'session 1', { callback_url: 'https://127.0.0.1/cb?code=secret' }), method: 'POST', path: '/api/provider-instances/pi%201/login/session%201/submit', body: { callback_url: 'https://127.0.0.1/cb?code=secret' } },
      { invoke: () => api.logoutProviderInstance('pi 1'), method: 'POST', path: '/api/provider-instances/pi%201/logout', body: {} },
      { invoke: () => api.validateDir('/repo'), method: 'POST', path: '/api/fs/validate-dir', body: { path: '/repo' } },
      { invoke: () => api.createThread(threadBody), method: 'POST', path: '/api/threads', body: threadBody },
      { invoke: () => api.updateThreadExecution('thr 1', executionBody), method: 'PATCH', path: '/api/threads/thr%201/execution', body: executionBody },
      { invoke: () => api.listAgents(true), method: 'GET', path: '/api/agents?include_archived=true' },
      { invoke: () => api.archiveAgent('agent 1', true), method: 'DELETE', path: '/api/agents/agent%201?force=true' },
      { invoke: () => api.restoreAgent('agent 1'), method: 'POST', path: '/api/agents/agent%201/restore', body: {} },
      { invoke: () => api.uninstallAcpAgent('claude code'), method: 'POST', path: '/api/acp/registry/claude%20code/uninstall', body: {} },
      { invoke: () => api.updateAcpAgentConfig('claude code', { disabled: true }), method: 'PATCH', path: '/api/acp/registry/claude%20code/config', body: { disabled: true } },
    ];
    for (const item of cases) {
      fetchMock.mockClear();
      await item.invoke();
      const [url, init] = lastCall();
      expect(url).toBe(`http://daemon.test${item.path}`);
      expect(init.method ?? 'GET').toBe(item.method);
      if (item.body !== undefined) expect(JSON.parse(String(init.body))).toEqual(item.body);
    }
  });

  it('suppresses provider secret error bodies instead of echoing keys or callback proof', async () => {
    fetchMock.mockResolvedValue(new Response('server echoed sk-rotated and https://127.0.0.1/cb?code=secret', { status: 400 }));
    await expect(api.updateProviderInstance('pi', { api_key: 'sk-rotated' })).rejects.toMatchObject({ message: 'Request failed (HTTP 400)' });
    fetchMock.mockResolvedValue(new Response('server echoed https://127.0.0.1/cb?code=secret', { status: 400 }));
    await expect(api.submitProviderLogin('pi', 'session', { callback_url: 'https://127.0.0.1/cb?code=secret' })).rejects.toMatchObject({ message: 'Request failed (HTTP 400)' });
  });
});


});

describe('applications API wire contract and secret suppression', () => {
  it('uses the exact application collection, mutation, probe, and tool-call routes', async () => {
    const createBody = {
      slug: 'brave-search',
      name: 'Brave Search',
      transport: 'stdio' as const,
      command: 'npx',
      args: ['-y', '@brave/brave-search-mcp-server'],
      credentials: { BRAVE_API_KEY: 'brave-secret' },
      agent_access_mode: 'selected_agents' as const,
      allowed_agent_ids: ['agent 1'],
    };
    const updateBody = { base_revision: '2026-01-30T12:00:00Z', enabled: false, credentials: { BRAVE_API_KEY: 'rotated-brave-secret' } };
    const callBody = { tool_name: 'brave_search', arguments: { query: 'mcp auth' } };
    const cases: Array<{ invoke: () => Promise<unknown>; method: string; path: string; body?: unknown }> = [
      { invoke: () => api.listApplications(), method: 'GET', path: '/api/applications' },
      { invoke: () => api.createApplication(createBody), method: 'POST', path: '/api/applications', body: createBody },
      { invoke: () => api.updateApplication('app 1', updateBody), method: 'PATCH', path: '/api/applications/app%201', body: updateBody },
      { invoke: () => api.deleteApplication('app 1'), method: 'DELETE', path: '/api/applications/app%201' },
      { invoke: () => api.probeApplication('app 1'), method: 'POST', path: '/api/applications/app%201/probe', body: {} },
      { invoke: () => api.callApplicationTool('app 1', callBody), method: 'POST', path: '/api/applications/app%201/call', body: callBody },
    ];
    for (const item of cases) {
      fetchMock.mockClear();
      fetchMock.mockResolvedValue(jsonResponse({}));
      await item.invoke();
      const [path, init] = lastCall();
      expect(path).toBe(item.path);
      expect(init.method ?? 'GET').toBe(item.method);
      if (item.body === undefined) expect(init.body).toBeUndefined();
      else expect(JSON.parse(String(init.body))).toEqual(item.body);
    }
  });

  it('sends write-only credential values while suppressing echoed error bodies for create and update', async () => {
    fetchMock.mockResolvedValue(new Response('daemon echoed brave-create-secret verbatim', { status: 400 }));
    await expect(api.createApplication({
      name: 'Search', transport: 'stdio', command: 'npx', credentials: { BRAVE_API_KEY: 'brave-create-secret' },
    })).rejects.toMatchObject({ status: 400, message: 'Request failed (HTTP 400)' });
    expect(JSON.parse(String(lastCall()[1].body)).credentials).toEqual({ BRAVE_API_KEY: 'brave-create-secret' });

    fetchMock.mockResolvedValue(new Response('daemon echoed brave-update-secret verbatim', { status: 400 }));
    await expect(api.updateApplication('app_1', { base_revision: '2026-01-30T12:00:00Z', credentials: { BRAVE_API_KEY: 'brave-update-secret' } }))
      .rejects.toMatchObject({ status: 400, message: 'Request failed (HTTP 400)' });
    expect(JSON.parse(String(lastCall()[1].body)).credentials).toEqual({ BRAVE_API_KEY: 'brave-update-secret' });
  });
});
