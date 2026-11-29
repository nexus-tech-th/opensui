/**
 * An in-memory stand-in for `opensui serve` that follows the Wave 3 wire contract, records every
 * request, and lets a test fail or replace any single route.
 */
import { render, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { expect, vi } from 'vitest';
import { defaultDroplet } from '../lib/demo-data';
import { useWorkspace, WorkspaceProvider, type ConnectionMode } from '../state/workspace';
import type {
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  DelegatedTask,
  ForgePrSummaryDto,
  MissionSummaryDto,
  ProviderCapability,
  Thread,
  ThreadMessage,
} from '../types/protocol';

const NOW = '2026-11-28T10:00:00.000Z';

export function agent(overrides: Partial<Agent> = {}): Agent {
  return {
    id: 'live_agent',
    name: 'Rin',
    role_title: 'Backend Lead',
    execution_role: 'ORCHESTRATOR',
    workspace_path: '/home/dev/code/service-api',
    standing_instructions: 'Verify before asking.',
    status: 'IDLE',
    droplet_config: defaultDroplet,
    primary_provider: 'claude-code',
    primary_model: 'claude-opus-5-5',
    reasoning_effort: 'high',
    backup_models: [],
    delegation_policy: {
      max_concurrent_children: 4,
      allowed_providers: ['claude-code'],
      permission_ceiling: 'ASK_FIRST',
      enforce_cross_provider_review: true,
    },
    access_policy: 'ASK_FIRST',
    busy_message_mode: 'QUEUE',
    handoff_token_cap: 16_000,
    auto_compact_threshold_pct: 75,
    hidden_at: null,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

export function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    id: 'live_thread',
    agent_id: 'live_agent',
    project_id: null,
    parent_thread_id: null,
    relationship_to_parent: 'root',
    title: 'Main Chat',
    work_state: 'idle',
    runtime_instructions_profile: 'orchestrator',
    permission_ceiling: 'ASK_FIRST',
    provider: 'claude-code',
    model: 'claude-opus-5-5',
    reasoning_effort: 'high',
    provider_session_id: null,
    session_epoch: 1,
    repo_path: '/home/dev/code/service-api',
    worktree_path: null,
    worktree_branch: null,
    context_tokens_used: 1_000,
    context_tokens_limit: 200_000,
    last_user_activity_at: null,
    last_turn_activity_at: null,
    last_background_wakeup_at: null,
    rate_limit_reset_at: null,
    settled_at: null,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

export function message(overrides: Partial<ThreadMessage> = {}): ThreadMessage {
  return {
    id: 'live_msg',
    thread_id: 'live_thread',
    seq: 1,
    session_epoch: 1,
    role: 'assistant',
    created_by: 'agent',
    content: 'Hello from the daemon.',
    metadata: {},
    created_at: NOW,
    ...overrides,
  };
}

export function attention(overrides: Partial<AttentionItem> = {}): AttentionItem {
  return {
    id: 'att_live_diff',
    agent_id: 'live_agent',
    thread_id: 'live_thread',
    delegated_task_id: null,
    kind: 'DIFF_APPROVAL',
    title: 'Approve the retry middleware diff?',
    summary: 'Two files changed.',
    options: ['Approve', 'Request Changes'],
    resolved_at: null,
    resolution_payload: null,
    created_at: NOW,
    ...overrides,
  };
}

export function pullRequest(overrides: Partial<ForgePrSummaryDto> = {}): ForgePrSummaryDto {
  return {
    id: 'pr_live_7',
    number: 7,
    repo: 'dev/service-api',
    title: 'Harden retry middleware',
    branch: 'feat/retry',
    status: 'open',
    checks_state: 'passing',
    risk_level: 'high',
    estimated_review_seconds: 50,
    url: null,
    ...overrides,
  };
}

export function mission(overrides: Partial<MissionSummaryDto> = {}): MissionSummaryDto {
  return {
    id: 'mis_live',
    title: 'Keep platforms in step',
    mode: 'PARITY_SYNC',
    status: 'ACTIVE',
    progress_pct: 40,
    active_items: 3,
    completed_items: 2,
    blocked_items: 0,
    updated_at: NOW,
    ...overrides,
  };
}

export function provider(overrides: Partial<ProviderCapability> = {}): ProviderCapability {
  return {
    provider_id: 'claude-code',
    display_name: 'Claude Code',
    binary_available: true,
    models: ['claude-opus-5-5', 'claude-sonnet-5-5'],
    supports_mcp: true,
    supports_resume: true,
    ...overrides,
  };
}

export interface RecordedCall {
  method: string;
  /** Path plus query, without any origin. */
  path: string;
  url: string;
  body: unknown;
  rawBody: string;
  headers: Record<string, string>;
}

type Handler = (call: RecordedCall) => Response | Promise<Response>;

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
}

export function text(body: string, status: number): Response {
  return new Response(body, { status });
}

export function createFakeDaemon() {
  const data = {
    providers: [
      provider({ provider_id: 'codex', display_name: 'Codex', binary_available: false, models: ['gpt-5-codex'] }),
      provider({ provider_id: 'gemini', display_name: 'Gemini CLI', models: ['gemini-2.5-pro'] }),
      provider(),
      provider({ provider_id: 'mock', display_name: 'Demo Droplet', models: ['Demo Droplet'] }),
    ] as ProviderCapability[],
    agents: [agent()],
    threads: [thread()],
    messages: { live_thread: [message()] } as Record<string, ThreadMessage[]>,
    delegations: {} as Record<string, DelegatedTask[]>,
    attention: [attention()],
    missions: [mission()],
    forgePrs: [pullRequest()],
    devices: [] as ConnectDeviceDto[],
  };
  const calls: RecordedCall[] = [];
  const overrides = new Map<string, Handler>();
  let offline = false;
  let sessionActive = false;

  const builtIn = (call: RecordedCall): Response => {
    const path = call.path.split('?')[0];
    const key = `${call.method} ${path}`;
    const threadRoute = /^\/api\/threads\/([^/]+)\/(messages|delegations)$/.exec(path);
    if (call.method === 'GET' && threadRoute) {
      const [, id, kind] = threadRoute;
      return json(kind === 'messages' ? data.messages[id] ?? [] : data.delegations[id] ?? []);
    }
    switch (key) {
      case 'GET /health':
        return json({ status: 'ok', service: 'opensui-server', version: '0.1.0', auth_required: true });
      case 'POST /api/auth/session': {
        const token = call.headers.authorization?.replace(/^Bearer\s+/i, '') || call.headers['x-opensui-token'];
        if (!token) return json({ error: 'unauthorized' }, 401);
        sessionActive = true;
        return json({ session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' });
      }
      case 'GET /api/auth/session':
      case 'GET /api/auth/status':
        return json(sessionActive
          ? { authenticated: true, mode: 'session', session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' }
          : { authenticated: false, mode: 'none' });
      case 'POST /api/auth/logout':
        sessionActive = false;
        return json({ logged_out: true });
      case 'GET /api/providers':
        return json(data.providers);
      case 'GET /api/agents':
        return json(data.agents);
      case 'GET /api/threads':
        return json(data.threads);
      case 'GET /api/attention':
        return json(data.attention);
      case 'GET /api/missions':
        return json(data.missions);
      case 'GET /api/playbooks':
        return json([]);
      case 'GET /api/quota/limits':
        return json({ providers: [], global_human_reserve_pct: 20 });
      case 'GET /api/quota/costs':
        return json({ total_usd_today: 0, total_usd_month: 0, by_provider: [] });
      case 'POST /api/quota/probe':
        return json({ probed_at: NOW, accounts: [], account_count: 0, ok_count: 0 });
      case 'GET /api/acp/registry':
        return json({
          version: '1',
          last_synced_at: NOW,
          auto_update_enabled: true,
          auto_update_mode: 'enabled',
          agents: [
            {
              id: 'claude-code',
              provider_id: 'acp:claude-code',
              name: 'Claude Code',
              version: '1.0.0',
              description: 'Anthropic Claude Code ACP adapter',
              icon: null,
              distribution_kind: 'binary',
              installed: true,
              installed_version: '1.0.0',
              previous_version: '0.9.8',
              checksum_verified: true,
              update_available: false,
              disabled: false,
              pinned_version: null,
            },
            {
              id: 'codex',
              provider_id: 'acp:codex',
              name: 'Codex CLI',
              version: '1.0.0',
              description: 'OpenAI Codex ACP adapter',
              icon: null,
              distribution_kind: 'npx',
              installed: false,
              installed_version: null,
              previous_version: null,
              checksum_verified: false,
              update_available: false,
              disabled: false,
              pinned_version: null,
            },
          ],
        });
      case 'POST /api/acp/registry/sync':
        return json({
          synced: true,
          not_modified: false,
          agent_count: 2,
          updated_at: NOW,
          source: 'network',
          used_cache_fallback: false,
        });
      case 'POST /api/acp/registry/auto-update':
        return json({
          checked: 2,
          updated: 1,
          skipped: 1,
          failed: 0,
          mode: 'auto',
          total_catalog_agents: 2,
          updated_agents: ['claude-code'],
          skipped_agents: ['codex'],
          failed_agents: [],
        });
      case 'POST /api/index/wiki/regenerate':
        return json({ repo_index_id: 'idx_fake', page_count: 0, pages: [] });
      case 'GET /api/knowledge/directives':
        return json([]);
      case 'GET /api/forge/prs':
        return json(data.forgePrs);
      case 'GET /api/sandbox/capabilities':
        return json({
          active_tier: 'tier1',
          bwrap_available: true,
          tiers: [
            { tier: 'tier0', available: true, label: 'Tier 0 · trusted local process' },
            { tier: 'tier1', available: true, label: 'Tier 1 · Linux bubblewrap OS sandbox' },
            { tier: 'tier2', available: false, label: 'Tier 2 · rootless container' },
          ],
        });
      case 'GET /api/connect/devices':
        return json(data.devices);
      default:
        return json({ error: 'not_found' }, 404);
    }
  };

  const fetch = vi.fn(async (input: string, init: RequestInit = {}) => {
    const url = String(input);
    const parsed = new URL(url, 'http://daemon.test');
    const rawBody = typeof init.body === 'string' ? init.body : '';
    const call: RecordedCall = {
      method: init.method ?? 'GET',
      path: `${parsed.pathname}${parsed.search}`,
      url,
      body: rawBody ? JSON.parse(rawBody) : undefined,
      rawBody,
      headers: (init.headers ?? {}) as Record<string, string>,
    };
    calls.push(call);
    if (offline) throw new TypeError('fetch failed');
    const override = overrides.get(`${call.method} ${parsed.pathname}`);
    return override ? override(call) : builtIn(call);
  });

  return {
    data,
    calls,
    fetch,
    on(key: string, handler: Handler) {
      overrides.set(key, handler);
    },
    restore(key: string) {
      overrides.delete(key);
    },
    setOffline(value: boolean) {
      offline = value;
    },
    callsTo(method: string, path: string) {
      return calls.filter((call) => call.method === method && call.path.split('?')[0] === path);
    },
  };
}

export type FakeDaemon = ReturnType<typeof createFakeDaemon>;

export class FakeSocket {
  static instances: FakeSocket[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  closed = false;

  constructor(readonly url: string) {
    FakeSocket.instances.push(this);
  }

  static latest(): FakeSocket {
    return FakeSocket.instances[FakeSocket.instances.length - 1];
  }

  open() {
    this.onopen?.();
  }

  emit(event: unknown) {
    this.onmessage?.({ data: JSON.stringify(event) });
  }

  drop() {
    this.onclose?.();
  }

  close() {
    this.closed = true;
  }
}

export function installFakeDaemon(): FakeDaemon {
  FakeSocket.instances = [];
  const daemon = createFakeDaemon();
  vi.stubGlobal('fetch', daemon.fetch);
  vi.stubGlobal('WebSocket', FakeSocket);
  return daemon;
}

export type WorkspaceValue = ReturnType<typeof useWorkspace>;

export function renderWithWorkspace(ui?: ReactNode) {
  let current: WorkspaceValue | null = null;
  function Probe() {
    current = useWorkspace();
    return null;
  }
  const view = render(
    <WorkspaceProvider>
      <Probe />
      {ui}
    </WorkspaceProvider>,
  );
  const value = (): WorkspaceValue => {
    if (!current) throw new Error('workspace probe not mounted');
    return current;
  };
  return {
    view,
    value,
    async ready(mode: ConnectionMode = 'live') {
      await waitFor(() => expect(value().state.connectionMode).toBe(mode));
    },
  };
}
