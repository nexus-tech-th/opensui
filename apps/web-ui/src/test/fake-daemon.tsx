/**
 * An in-memory stand-in for `opensui serve` that follows the Wave 3 wire contract, records every
 * request, and lets a test fail or replace any single route.
 */
import { applicationNetworkAfterPatch, applicationWiringChanged, nextDemoApplicationRevision } from '../lib/wire';
import { resetBootIdTracking } from '../lib/api';
import { hasPendingSignInCode } from '../lib/sign-in-link';
import { render, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { expect, vi } from 'vitest';
import { demoApplicationHeaderPrefixes, createDemoApplicationCatalog, createDemoApplicationTools, createDemoApplications, defaultDroplet } from '../lib/demo-data';
import { useWorkspace, WorkspaceProvider, type ConnectionMode } from '../state/workspace';
import type {
  Agent,
  ApplicationCatalogEntry,
  BrowseDirRequest,
  BrowseDirResponse,
  DirEntryInfo,
  DiscoverProjectsResponse,
  MakeDirRequest,
  ApplicationToolGrantSnapshot,
  AttentionItem,
  CreateApplicationRequest,
  InstalledApplication,
  UpdateApplicationRequest,
  ConnectDeviceDto,
  DelegatedTask,
  ExternalChatGroupRecord,
  ExternalChatMessageRecord,
  ForgePrSummaryDto,
  LineChannelRecord,
  MissionSummaryDto,
  PendingChannelActionRecord,
  ProjectAgentAssignment,
  ProjectSummary,
  ProviderCapability,
  ProviderCatalogEntry,
  ProviderInstance,
  RemoteAccessStatus,
  Thread,
  ThreadMessage,
  TurnCheckpoint,
} from '../types/protocol';

const NOW = '2026-11-28T10:00:00.000Z';
export const FAKE_SIGN_IN_CODE = 'fake_signin_code_0123456789';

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
      strategy: 'DELEGATE_FIRST',
      max_child_summary_chars: 1_200,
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
    provider: 'github',
    host: 'github.com',
    title: 'Harden retry middleware',
    branch: 'feat/retry',
    status: 'open',
    head_sha: 'head-live-7',
    review_decision: null,
    owner_review_decision: null,
    owner_reviewed_head_sha: null,
    owner_reviewed_at: null,
    latest_guide_seq: 0,
    checks_state: 'passing',
    risk_level: 'high',
    estimated_review_seconds: 50,
    url: null,
    owner_review_posting: null,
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

export function providerCatalogEntry(overrides: Partial<ProviderCatalogEntry> = {}): ProviderCatalogEntry {
  return {
    provider_id: 'claude-code',
    display_name: 'Claude Code',
    description: 'Anthropic Claude Code CLI',
    category: 'builtin_cli',
    supported_auth_methods: ['cli_hosted', 'oauth_browser', 'api_key'],
    default_auth_method: 'cli_hosted',
    api_key_env_var: 'ANTHROPIC_API_KEY',
    supports_base_url: false,
    default_base_url: null,
    models: ['claude-opus-5-5', 'claude-sonnet-5-5'],
    binary_available: true,
    supports_resume: true,
    supports_mcp: true,
    ...overrides,
  };
}

export function providerInstance(overrides: Partial<ProviderInstance> = {}): ProviderInstance {
  return {
    id: 'pi_claude',
    provider_id: 'claude-code',
    display_name: 'Claude Code',
    auth_method: 'cli_hosted',
    auth_state: 'signed_out',
    account_label: null,
    base_url: null,
    default_model: 'claude-opus-5-5',
    default_reasoning_effort: 'high',
    enabled: true,
    is_default: true,
    has_api_key: false,
    api_key_env_var: 'ANTHROPIC_API_KEY',
    last_checked_at: null,
    last_error: null,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

export function checkpoint(overrides: Partial<TurnCheckpoint> = {}): TurnCheckpoint {
  return {
    id: 'chk_live',
    thread_id: 'live_thread',
    turn_seq: 3,
    git_checkpoint_ref: 'refs/opensui/checkpoints/chk_live',
    base_sha: 'abc1234567890',
    tree_sha: 'def1234567890',
    changed_files: ['src/index.ts'],
    diff_stat: { additions: 3, deletions: 1 },
    unified_diff: null,
    verify_passed: true,
    created_at: NOW,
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
  bodyParseError: boolean;
  headers: Record<string, string>;
}

type Handler = (call: RecordedCall) => Response | Promise<Response>;

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
}

export function text(body: string, status: number): Response {
  return new Response(body, { status });
}

/** Same gate as the daemon: review posting targets only GitHub pull requests on github.com. */
function isGithubDotComPostingTarget(pr: Pick<ForgePrSummaryDto, 'provider' | 'host'>): boolean {
  return pr.provider?.toLowerCase() === 'github' && pr.host?.toLowerCase() === 'github.com';
}

function fsEntry(name: string, path: string, options: Partial<Omit<DirEntryInfo, 'name' | 'path'>> = {}): DirEntryInfo {
  return {
    name,
    path,
    is_git_repo: options.is_git_repo ?? false,
    git_branch: options.git_branch ?? null,
    is_symlink: options.is_symlink ?? false,
    hidden: options.hidden ?? name.startsWith('.'),
  };
}

interface FakeFsDirectory {
  entries: DirEntryInfo[];
  gitBranch?: string | null;
  permissionDenied?: boolean;
}

function seedFakeFilesystem(): Record<string, FakeFsDirectory> {
  const home = '/home/demo';
  return {
    '/': { entries: [fsEntry('home', '/home'), fsEntry('workspace', '/workspace'), fsEntry('repo', '/repo')] },
    '/home': { entries: [fsEntry('demo', home)] },
    [home]: {
      entries: [
        fsEntry('projects', `${home}/projects`),
        fsEntry('Documents', `${home}/Documents`),
        fsEntry('Downloads', `${home}/Downloads`),
        fsEntry('.config', `${home}/.config`),
      ],
    },
    [`${home}/Documents`]: { entries: [], permissionDenied: true },
    [`${home}/Downloads`]: { entries: [] },
    [`${home}/.config`]: { entries: [] },
    [`${home}/projects`]: {
      entries: [
        fsEntry('tea-shop', `${home}/projects/tea-shop`, { is_git_repo: true, git_branch: 'main' }),
        fsEntry('open-cafe', `${home}/projects/open-cafe`, { is_git_repo: true, git_branch: 'develop' }),
        fsEntry('plain-notes', `${home}/projects/plain-notes`),
        fsEntry('.hidden-lab', `${home}/projects/.hidden-lab`, { is_git_repo: true, git_branch: 'experiment' }),
      ],
    },
    [`${home}/projects/tea-shop`]: { gitBranch: 'main', entries: [fsEntry('web', `${home}/projects/tea-shop/web`), fsEntry('server', `${home}/projects/tea-shop/server`)] },
    [`${home}/projects/tea-shop/web`]: { entries: [] },
    [`${home}/projects/tea-shop/server`]: { entries: [] },
    [`${home}/projects/open-cafe`]: { gitBranch: 'develop', entries: [fsEntry('app', `${home}/projects/open-cafe/app`)] },
    [`${home}/projects/open-cafe/app`]: { entries: [] },
    [`${home}/projects/plain-notes`]: { entries: [] },
    [`${home}/projects/.hidden-lab`]: { gitBranch: 'experiment', entries: [] },
    '/workspace': {
      entries: [
        fsEntry('opensui-mobile', '/workspace/opensui-mobile', { is_git_repo: true, git_branch: 'main' }),
        fsEntry('opensui-ops', '/workspace/opensui-ops', { is_git_repo: true, git_branch: 'main' }),
        fsEntry('erp-modernization', '/workspace/erp-modernization'),
      ],
    },
    '/workspace/opensui-mobile': { gitBranch: 'main', entries: [fsEntry('app', '/workspace/opensui-mobile/app')] },
    '/workspace/opensui-mobile/app': { entries: [] },
    '/workspace/opensui-ops': { gitBranch: 'main', entries: [] },
    '/workspace/erp-modernization': { entries: [] },
    '/repo': { entries: [fsEntry('service-api', '/repo/service-api', { is_git_repo: true, git_branch: 'main' })] },
    '/repo/service-api': { gitBranch: 'main', entries: [] },
    '/home/dev/code/service-api': { gitBranch: 'main', entries: [] },
  };
}

function normalizeFsPath(input: string | null | undefined, home = '/home/demo'): string {
  const trimmed = (input ?? '').trim();
  if (trimmed.includes('\0')) throw Object.assign(new Error('That path is not valid.'), { fsStatus: 400, fsCode: 'invalid_path' });
  let value = trimmed || home;
  if (value === '~') value = home;
  else if (value.startsWith('~/')) value = `${home}/${value.slice(2)}`;
  else if (value.startsWith('~')) throw Object.assign(new Error('OpenSUI can only browse your own home folder.'), { fsStatus: 400, fsCode: 'invalid_path' });
  if (!value.startsWith('/')) throw Object.assign(new Error('Use an absolute path, or start with ~ for your home folder.'), { fsStatus: 400, fsCode: 'invalid_path' });
  const parts: string[] = [];
  for (const part of value.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') parts.pop();
    else parts.push(part);
  }
  return `/${parts.join('/')}`;
}

function fsError(error: unknown): { status: number; code: string; message: string } {
  const candidate = error as { fsStatus?: number; fsCode?: string; message?: string };
  return {
    status: candidate.fsStatus ?? 500,
    code: candidate.fsCode ?? 'fs_error',
    message: candidate.message ?? 'Folder browsing failed.',
  };
}

function fsErrorBody(error: unknown): Response {
  const detail = fsError(error);
  return json({ error: detail.code, message: detail.message }, detail.status);
}

export function createFakeDaemon() {
  const data = {
    providerInstances: [providerInstance()],
    applications: createDemoApplications(),
    applicationCatalog: createDemoApplicationCatalog(),
    applicationToolGrants: {} as Record<string, string[]>,
    applicationCreateRequests: {} as Record<string, string>,
    providerCatalog: [providerCatalogEntry(), providerCatalogEntry({ provider_id: 'ollama', display_name: 'Local / Ollama', category: 'local_endpoint', supported_auth_methods: ['local_endpoint', 'api_key'], default_auth_method: 'local_endpoint', supports_base_url: true, default_base_url: 'http://127.0.0.1:11434/v1', models: ['llama3.1'], binary_available: false, api_key_env_var: null })],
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
    projects: [] as ProjectSummary[],
    fsDirs: seedFakeFilesystem(),
    fsLinks: {} as Record<string, string>,
    checkpoints: { live_thread: [checkpoint()] } as Record<string, TurnCheckpoint[]>,
    projectAgents: {} as Record<string, ProjectAgentAssignment[]>,
    lineChannels: [] as LineChannelRecord[],
    externalGroups: [] as ExternalChatGroupRecord[],
    externalMessages: {} as Record<string, ExternalChatMessageRecord[]>,
    pendingChannelActions: [] as PendingChannelActionRecord[],
    remoteAccess: {
      local_url: 'http://127.0.0.1:4310',
      tailscale: { state: 'ready', url: 'http://100.80.42.103:4310', ipv4: '100.80.42.103', ipv6: null, dns_name: 'workstation.tailf7d9a2.ts.net', detail: null },
    } as RemoteAccessStatus,
  };
  const calls: RecordedCall[] = [];
  let nextApplicationId = data.applications.length + 1;
  const overrides = new Map<string, Handler>();
  let stampResponseWorld = false;
  let offline = false;
  let sessionActive = false;
  let olderDaemon = false;
  let mintCounter = 0;
  const activeSignInCodes = new Set<string>([FAKE_SIGN_IN_CODE]);
  const cancelledPairingSessions = new Set<string>();
  // The fake daemon is one process world per installation. Tests that model a restart,
  // restore, or replacement rotate the id explicitly; everything the daemon answers —
  // HTTP responses and websocket hellos — is stamped with the current one.
  let bootId = 'boot-test-default';

  const credentialIn = (call: RecordedCall): boolean => Boolean(
    call.headers.authorization?.replace(/^Bearer\s+/i, '').trim()
    || call.headers['x-opensui-token'],
  );
  const authenticated = (call: RecordedCall): boolean => sessionActive || credentialIn(call);
  const publicRoute = (method: string, path: string): boolean => (
    (method === 'GET' && (path === '/health' || path === '/api/auth/status'))
    || (method === 'POST' && (path === '/api/auth/sign-in' || path === '/api/auth/adoption-proof'))
  );
  const easyAccessBootMismatch = (call: RecordedCall): Response | null => {
    const expectedBootId = call.headers['x-opensui-expected-boot-id'];
    return expectedBootId && expectedBootId !== bootId
      ? json({ error: 'auth_world_mismatch', message: 'The daemon restarted while the sign-in link was being used.' }, 409)
      : null;
  };

  const fsHome = '/home/demo';
  const fsDisplayPath = (path: string) => path === fsHome ? '~' : path.startsWith(`${fsHome}/`) ? `~/${path.slice(fsHome.length + 1)}` : path;
  const fsParent = (path: string) => {
    if (path === '/') return null;
    const index = path.lastIndexOf('/');
    return index <= 0 ? '/' : path.slice(0, index);
  };
  const resolveFsSymlinks = (input: string | null | undefined): string => {
    const resolve = (raw: string | null | undefined, seen: Set<string>): string => {
      const normalized = normalizeFsPath(raw, fsHome);
      const parts = normalized.split('/').filter(Boolean);
      let resolved = '';
      for (const part of parts) {
        const candidate = `${resolved}/${part}`;
        const target = data.fsLinks[candidate];
        if (!target) {
          resolved = candidate;
          continue;
        }
        if (seen.has(candidate)) throw Object.assign(new Error('That symbolic link loops.'), { fsStatus: 400, fsCode: 'invalid_path' });
        resolved = resolve(target, new Set([...seen, candidate]));
      }
      return resolved || '/';
    };
    return resolve(input, new Set());
  };
  const canonicalFsPath = (value: string): string => resolveFsSymlinks(value).replace(/[\\/]+$/, '') || '/';
  const browseFs = (body: BrowseDirRequest): BrowseDirResponse => {
    const path = resolveFsSymlinks(body.path);
    const directory = data.fsDirs[path];
    if (!directory) throw Object.assign(new Error("That folder doesn't exist on this computer."), { fsStatus: 404, fsCode: 'folder_not_found' });
    if (directory.permissionDenied) throw Object.assign(new Error("OpenSUI can't open that folder (permission denied)."), { fsStatus: 403, fsCode: 'permission_denied' });
    const entries = [...directory.entries]
      .filter((item) => body.show_hidden || !item.hidden)
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }));
    return {
      path,
      display_path: fsDisplayPath(path),
      parent: fsParent(path),
      home: fsHome,
      roots: ['/'],
      host_label: 'fake-daemon',
      is_git_repo: Object.prototype.hasOwnProperty.call(directory, 'gitBranch'),
      git_branch: directory.gitBranch ?? null,
      entries: entries.slice(0, 2_000),
      truncated: entries.length > 2_000,
    };
  };
  const discoverFsProjects = (): DiscoverProjectsResponse => {
    const existing = new Map(data.projects.filter((project) => !project.archived_at && project.repo_path.trim()).map((project) => [canonicalFsPath(project.repo_path), project.id]));
    const activity: Record<string, string | null> = {
      '/workspace/opensui-mobile': '2026-11-26T10:00:00.000Z',
      '/workspace/opensui-ops': '2026-11-23T10:00:00.000Z',
      '/home/demo/projects/tea-shop': '2026-11-28T09:00:00.000Z',
      '/home/demo/projects/open-cafe': '2026-11-19T10:00:00.000Z',
    };
    const candidates = Object.entries(data.fsDirs)
      .filter(([path, directory]) => Object.prototype.hasOwnProperty.call(directory, 'gitBranch') && !(path.split('/').filter(Boolean).pop() ?? '').startsWith('.'))
      .map(([path, directory]) => ({
        name: path.split('/').filter(Boolean).pop() ?? path,
        path,
        display_path: fsDisplayPath(path),
        git_branch: directory.gitBranch ?? null,
        last_activity_at: activity[path] ?? null,
        existing_project_id: existing.get(canonicalFsPath(path)) ?? null,
      }))
      .sort((a, b) => (b.last_activity_at ?? '').localeCompare(a.last_activity_at ?? '') || a.name.localeCompare(b.name));
    return { host_label: 'fake-daemon', roots_scanned: ['~', '/workspace'], candidates, truncated: false };
  };
  const makeFsDirectory = (body: MakeDirRequest): { path: string } => {
    const parent = resolveFsSymlinks(body.parent);
    const directory = data.fsDirs[parent];
    if (!directory) throw Object.assign(new Error("That folder doesn't exist on this computer."), { fsStatus: 404, fsCode: 'folder_not_found' });
    if (directory.permissionDenied) throw Object.assign(new Error("OpenSUI can't open that folder (permission denied)."), { fsStatus: 403, fsCode: 'permission_denied' });
    if (parent === '/') throw Object.assign(new Error("OpenSUI can't create project folders at the filesystem root here."), { fsStatus: 400, fsCode: 'protected_path' });
    const name = body.name.trim().replace(/\s+/g, ' ');
    if (!name || name === '.' || name === '..' || /[\/\0]/.test(name)) throw Object.assign(new Error('Use a simple folder name without slashes.'), { fsStatus: 400, fsCode: 'invalid_name' });
    const path = `${parent === '/' ? '' : parent}/${name}`;
    if (data.fsDirs[path] || directory.entries.some((item) => item.name.toLowerCase() === name.toLowerCase())) {
      throw Object.assign(new Error('A folder with that name already exists.'), { fsStatus: 409, fsCode: 'already_exists' });
    }
    directory.entries.push(fsEntry(name, path));
    data.fsDirs[path] = { entries: [] };
    return { path };
  };
  const validateProjectRepoPath = (value: unknown, currentProjectId?: string): string | Response => {
    if (value === undefined) return undefined as unknown as string;
    const raw = String(value ?? '').trim();
    if (!raw) return raw;
    let canonical: string;
    try {
      canonical = canonicalFsPath(raw);
    } catch (error) {
      const detail = fsError(error);
      return json({ error: detail.code, message: detail.message }, 400);
    }
    if (canonical === '/' || canonical === '/home/demo/.opensui' || canonical.startsWith('/home/demo/.opensui/')) {
      return json({ error: 'protected_path', message: "OpenSUI's own data folder can't be a project." }, 400);
    }
    if (!data.fsDirs[canonical]) return json({ error: 'folder_not_found', message: "That folder doesn't exist on this computer." }, 400);
    const taken = data.projects.find((project) => project.id !== currentProjectId && !project.archived_at && project.repo_path.trim() && canonicalFsPath(project.repo_path) === canonical);
    if (taken) return json({ error: 'project_path_taken', message: `Project “${taken.name}” already uses this folder.`, project_id: taken.id }, 409);
    return canonical;
  };

  const builtIn = (call: RecordedCall): Response => {
    const path = call.path.split('?')[0];
    const key = `${call.method} ${path}`;
    const threadRoute = /^\/api\/threads\/([^/]+)\/(messages|delegations)$/.exec(path);
    if (call.method === 'GET' && threadRoute) {
      const [, id, kind] = threadRoute;
      return json(kind === 'messages' ? data.messages[id] ?? [] : data.delegations[id] ?? []);
    }
    const now = () => new Date().toISOString();
    const slugify = (value: string) => value.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'project';
    const slugTakenResponse = (slug: string, currentProjectId?: string): Response | null => {
      const taken = data.projects.find((project) => project.id !== currentProjectId && project.slug === slug);
      return taken ? json({ error: 'slug_taken', message: `Project slug “${slug}” is already used.`, slug }, 409) : null;
    };
    const projectAgentsRoute = /^\/api\/projects\/([^/]+)\/agents(?:\/([^/]+))?$/.exec(path);
    if (projectAgentsRoute) {
      const [, projectId, agentId] = projectAgentsRoute;
      if (call.method === 'PUT' && agentId) {
        const body = (call.body ?? {}) as { role_in_project?: string; is_primary?: boolean; make_primary_if_none?: boolean };
        const stamp = now();
        const roster = [...(data.projectAgents[projectId] ?? [])];
        const index = roster.findIndex((assignment) => assignment.agent_id === agentId);
        const existing = index >= 0 ? roster[index] : null;
        const assignment: ProjectAgentAssignment = existing
          ? { ...existing, role_in_project: body.role_in_project ?? existing.role_in_project, updated_at: stamp }
          : {
              project_id: projectId,
              agent_id: agentId,
              role_in_project: body.role_in_project ?? 'member',
              is_primary: false,
              created_at: stamp,
              updated_at: stamp,
            };
        if (typeof body.is_primary === 'boolean') assignment.is_primary = body.is_primary;
        if (assignment.is_primary) {
          for (const item of roster) {
            if (item.agent_id !== agentId) item.is_primary = false;
          }
        }
        if (index >= 0) roster[index] = assignment;
        else roster.push(assignment);
        if (body.make_primary_if_none && !roster.some((item) => item.is_primary)) assignment.is_primary = true;
        data.projectAgents[projectId] = roster;
        return json({ agents: roster });
      }
      if (call.method === 'PUT') {
        const body = (call.body ?? {}) as { agents?: Array<{ agent_id: string; role_in_project: string; is_primary: boolean }> };
        const stamp = now();
        data.projectAgents[projectId] = (body.agents ?? []).map((input) => ({
          project_id: projectId,
          agent_id: input.agent_id,
          role_in_project: input.role_in_project,
          is_primary: input.is_primary,
          created_at: stamp,
          updated_at: stamp,
        }));
        return json({ agents: data.projectAgents[projectId] });
      }
      if (call.method === 'DELETE' && agentId) {
        data.projectAgents[projectId] = (data.projectAgents[projectId] ?? []).filter((assignment) => assignment.agent_id !== agentId);
        return json({ removed: true });
      }
    }
    const projectRoute = /^\/api\/projects\/([^/]+)$/.exec(path);
    if (projectRoute) {
      const [, projectId] = projectRoute;
      const project = data.projects.find((item) => item.id === projectId);
      if (!project) return json({ error: 'not_found' }, 404);
      if (call.method === 'GET') {
        return json({
          project,
          agents: data.projectAgents[projectId] ?? [],
          bound_groups: data.externalGroups.filter((group) => group.default_project_id === projectId),
          threads: data.threads.filter((item) => item.project_id === projectId),
        });
      }
      if (call.method === 'PATCH') {
        const patchBody = { ...(call.body ?? {}) } as Record<string, unknown>;
        if (typeof patchBody.slug === 'string') {
          const slugTaken = slugTakenResponse(patchBody.slug, projectId);
          if (slugTaken) return slugTaken;
        }
        if (Object.prototype.hasOwnProperty.call(patchBody, 'repo_path')) {
          const validRepoPath = validateProjectRepoPath(patchBody.repo_path, projectId);
          if (validRepoPath instanceof Response) return validRepoPath;
          patchBody.repo_path = validRepoPath;
        }
        Object.assign(project, patchBody, { id: project.id, updated_at: now() });
        return json({ project });
      }
      if (call.method === 'DELETE') {
        data.projects = data.projects.filter((item) => item.id !== projectId);
        delete data.projectAgents[projectId];
        return json({ deleted: true });
      }
    }
    if (path === '/api/projects') {
      if (call.method === 'GET') return json({ projects: data.projects });
      if (call.method === 'POST') {
        const body = (call.body ?? {}) as Partial<ProjectSummary> & { name: string; repo_path: string };
        const validRepoPath = validateProjectRepoPath(body.repo_path);
        if (validRepoPath instanceof Response) return validRepoPath;
        const requestedSlug = body.slug || slugify(body.name);
        const slugTaken = slugTakenResponse(requestedSlug);
        if (slugTaken) return slugTaken;
        const stamp = now();
        const project: ProjectSummary = {
          id: `proj_${data.projects.length + 1}`,
          name: body.name,
          slug: requestedSlug,
          description: body.description ?? null,
          repo_path: validRepoPath,
          default_branch: body.default_branch || 'main',
          aliases: body.aliases ?? [],
          tags: body.tags ?? [],
          start_confirmation_mode: body.start_confirmation_mode ?? 'always_confirm',
          agent_count: 0,
          bound_group_count: 0,
          active_thread_count: 0,
          created_at: stamp,
          updated_at: stamp,
          archived_at: null,
        };
        data.projects.push(project);
        return json({ project }, 201);
      }
    }
    const lineChannelRoute = /^\/api\/channels\/line\/([^/]+)$/.exec(path);
    if (lineChannelRoute) {
      const [, channelId] = lineChannelRoute;
      const channel = data.lineChannels.find((item) => item.id === channelId);
      if (!channel) return json({ error: 'not_found' }, 404);
      if (call.method === 'PATCH') {
        const body = { ...(call.body ?? {}) } as Record<string, unknown>;
        channel.has_channel_secret = channel.has_channel_secret || Boolean(body.channel_secret);
        channel.has_access_token = channel.has_access_token || Boolean(body.channel_access_token);
        delete body.channel_secret;
        delete body.channel_access_token;
        Object.assign(channel, body, { id: channel.id, updated_at: now() });
        return json({ channel });
      }
      if (call.method === 'DELETE') {
        data.lineChannels = data.lineChannels.filter((item) => item.id !== channelId);
        return json({ deleted: true });
      }
    }
    if (path === '/api/channels/line') {
      if (call.method === 'GET') return json({ channels: data.lineChannels });
      if (call.method === 'POST') {
        const body = { ...(call.body ?? {}) } as Record<string, unknown>;
        const stamp = now();
        const id = `line_chan_${data.lineChannels.length + 1}`;
        const channel: LineChannelRecord = {
          id,
          name: String(body.name ?? ''),
          routing_mode: (body.routing_mode as LineChannelRecord['routing_mode']) ?? 'dedicated',
          agent_id: (body.agent_id as string | null | undefined) ?? null,
          bot_user_id: (body.bot_user_id as string | null | undefined) ?? null,
          bot_display_name: (body.bot_display_name as string | null | undefined) ?? null,
          mention_aliases: (body.mention_aliases as string[] | undefined) ?? [],
          owner_user_ids: (body.owner_user_ids as string[] | undefined) ?? [],
          allowed_approver_user_ids: (body.allowed_approver_user_ids as string[] | undefined) ?? [],
          allowed_group_ids: (body.allowed_group_ids as string[] | undefined) ?? [],
          approval_actor_policy: (body.approval_actor_policy as LineChannelRecord['approval_actor_policy']) ?? 'owner_and_allowed_only',
          default_confirmation_mode: (body.default_confirmation_mode as LineChannelRecord['default_confirmation_mode']) ?? 'always_confirm',
          has_channel_secret: Boolean(body.channel_secret),
          has_access_token: Boolean(body.channel_access_token),
          enabled: true,
          webhook_path: `/webhooks/line/${id}`,
          created_at: stamp,
          updated_at: stamp,
        };
        data.lineChannels.push(channel);
        return json({ channel }, 201);
      }
    }
    const groupMessagesRoute = /^\/api\/channels\/groups\/([^/]+)\/messages$/.exec(path);
    if (call.method === 'GET' && groupMessagesRoute) {
      const [, groupId] = groupMessagesRoute;
      const query = new URL(call.path, 'http://daemon.test').searchParams;
      const q = (query.get('q') ?? '').trim().toLowerCase();
      const limit = Number.parseInt(query.get('limit') ?? '30', 10) || 30;
      const messages = (data.externalMessages[groupId] ?? [])
        .filter((item) => !q || `${item.sender_display_name ?? ''} ${item.content_text}`.toLowerCase().includes(q))
        .slice(0, limit);
      return json({ messages });
    }
    const groupRoute = /^\/api\/channels\/groups\/([^/]+)$/.exec(path);
    if (groupRoute) {
      const [, groupId] = groupRoute;
      const group = data.externalGroups.find((item) => item.id === groupId);
      if (!group) return json({ error: 'not_found' }, 404);
      if (call.method === 'PATCH') {
        Object.assign(group, call.body ?? {}, { id: group.id, updated_at: now() });
        return json({ group });
      }
    }
    if (path === '/api/channels/groups' && call.method === 'GET') return json({ groups: data.externalGroups });
    if (path === '/api/channels/actions/pending' && call.method === 'GET') {
      return json({ actions: data.pendingChannelActions.filter((action) => action.status.toUpperCase() === 'PENDING') });
    }
    const actionResolveRoute = /^\/api\/channels\/actions\/([^/]+)\/resolve$/.exec(path);
    if (call.method === 'POST' && actionResolveRoute) {
      const [, actionId] = actionResolveRoute;
      const action = data.pendingChannelActions.find((item) => item.id === actionId);
      if (!action) return json({ error: 'not_found' }, 404);
      const body = (call.body ?? {}) as { decision?: 'approve' | 'reject'; selected_project_id?: string; project_id?: string };
      action.status = body.decision === 'approve' ? 'APPROVED' : 'REJECTED';
      action.resolved_at = now();
      action.resolved_by = 'web_ui_owner';
      const selectedProjectId = body.selected_project_id ?? body.project_id;
      if (selectedProjectId) action.selected_project_id = selectedProjectId;
      return json({ action, ...(body.decision === 'approve' ? { thread_id: `thread_${actionId}` } : {}) });
    }
    if (path === '/api/applications') {
      if (call.method === 'GET') return json({ applications: data.applications, catalog: data.applicationCatalog });
      if (call.method === 'POST') {
        const body = (call.body ?? {}) as CreateApplicationRequest;
        const clientRequestId = typeof body.client_request_id === 'string' && body.client_request_id ? body.client_request_id : null;
        if (clientRequestId) {
          const existingId = data.applicationCreateRequests[clientRequestId];
          const existing = existingId ? data.applications.find((item) => item.id === existingId) : undefined;
          if (existing) return json({ application: existing });
          if (existingId) return json({ error: 'installation_removed' }, 409);
        }
        const entry = data.applicationCatalog.find((item) => item.slug === body.slug);
        const credentials = body.credentials ?? {};
        const credentialKeys = entry?.credential_fields.map((field) => field.key) ?? [...new Set([...Object.keys(body.header_prefixes ?? {}), ...Object.keys(credentials)])];
        const hasCredentials = Object.values(credentials).some(Boolean);
        const authKind = body.auth_kind ?? entry?.auth_kind ?? 'none';
        const stamp = now();
        const application: InstalledApplication = {
          id: `app_${nextApplicationId++}`,
          slug: body.slug ?? null,
          name: body.name || entry?.name || 'Custom app',
          tagline: body.tagline ?? entry?.tagline ?? 'Custom MCP application',
          category: body.category ?? entry?.category ?? 'Custom',
          transport: body.transport,
          allow_stdio_network: body.allow_stdio_network ?? false,
          url: body.url ?? entry?.default_url ?? null,
          command: body.command ?? entry?.default_command ?? null,
          args: body.args ?? entry?.default_args ?? [],
          auth_kind: authKind,
          credential_keys: credentialKeys,
          header_prefixes: body.header_prefixes ?? demoApplicationHeaderPrefixes(entry?.credential_fields ?? []),
          has_credentials: hasCredentials,
          enabled: body.enabled !== false,
          status: body.enabled === false ? 'disabled' : (authKind === 'api_key' || authKind === 'oauth_link') && !hasCredentials ? 'needs_credentials' : 'not_tested',
          agent_access_mode: body.agent_access_mode ?? 'all_agents',
          allowed_agent_ids: body.allowed_agent_ids ?? [],
          discovered_tools: [],
          last_probed_at: null,
          last_error: null,
          created_at: stamp,
          updated_at: stamp,
        };
        data.applications.push(application);
        if (clientRequestId) data.applicationCreateRequests[clientRequestId] = application.id;
        return json({ application }, 201);
      }
    }
    const applicationRoute = /^\/api\/applications\/([^/]+)(?:\/(probe|call|agent-tools))?$/.exec(path);
    if (applicationRoute) {
      const [, encodedApplicationId, action] = applicationRoute;
      const applicationId = decodeURIComponent(encodedApplicationId);
      const application = data.applications.find((item) => item.id === applicationId);
      if (!application) return json({ error: 'not_found' }, 404);
      if (!action && call.method === 'GET') return json({ application });
      if (action === 'agent-tools') {
        if (call.method === 'GET') {
          return json({ tools: [...new Set(data.applicationToolGrants[applicationId] ?? [])].sort() });
        }
        if (call.method === 'PUT') {
          const body = (call.body ?? {}) as { tools?: unknown; if_current?: ApplicationToolGrantSnapshot };
          if (!Array.isArray(body.tools) || body.tools.some((tool) => typeof tool !== 'string' || !tool)) {
            return json({ error: 'tools_must_be_exact_names' }, 400);
          }
          if (body.if_current) {
            const granted = [...(data.applicationToolGrants[applicationId] ?? [])].sort();
            if (body.if_current.application_revision !== application.updated_at
              || JSON.stringify([...body.if_current.tools].sort()) !== JSON.stringify(granted)) {
              return json({ error: 'tool_permissions_changed' }, 409);
            }
          }
          const tools = [...new Set(body.tools as string[])].sort();
          if (tools.some((name) => !application.discovered_tools.some((tool) => tool.name === name))) {
            return json({ error: 'tools_not_in_current_discovery' }, 400);
          }
          data.applicationToolGrants[applicationId] = tools;
          return json({ tools });
        }
      }
      if (!action && call.method === 'PATCH') {
        const body = (call.body ?? {}) as UpdateApplicationRequest;
        if (!body.base_revision) return json({ error: 'revision_required' }, 428);
        if (body.base_revision !== application.updated_at) return json({ error: 'application_changed' }, 409);
        const credentials = body.credentials ?? {};
        const rotated = Object.values(credentials).some((value) => Boolean(value));
        if (body.clear_credentials && rotated) return json({ error: 'clear_and_replace_credentials' }, 400);
        const wiringChanged = applicationWiringChanged(application, body);
        const resetTools = wiringChanged || rotated || body.clear_credentials;
        application.has_credentials = !body.clear_credentials && (rotated || (!wiringChanged && application.has_credentials));
        const credentialKeys = [...new Set([
          ...application.credential_keys,
          ...Object.keys(credentials),
          ...Object.keys(body.header_prefixes ?? {}),
        ])];
        const scalarPatch = { ...body } as Record<string, unknown>;
        delete scalarPatch.credentials;
        delete scalarPatch.clear_credentials;
        delete scalarPatch.base_revision;
        Object.assign(application, scalarPatch, {
          allow_stdio_network: applicationNetworkAfterPatch(application, body),
          id: application.id,
          credential_keys: credentialKeys,
          has_credentials: application.has_credentials,
          updated_at: nextDemoApplicationRevision(application.updated_at),
        });
        if (resetTools) {
          application.discovered_tools = [];
          application.last_probed_at = null;
          application.last_error = null;
          delete data.applicationToolGrants[applicationId];
        }
        if (!application.enabled) application.status = 'disabled';
        else if ((application.auth_kind === 'api_key' || application.auth_kind === 'oauth_link') && !application.has_credentials) application.status = 'needs_credentials';
        else if (resetTools) application.status = 'not_tested';
        else if (application.last_error) application.status = 'error';
        else if (application.status === 'disabled' || application.status === 'needs_credentials') application.status = application.last_probed_at || application.discovered_tools.length ? 'connected' : 'not_tested';
        return json({ application });
      }
      if (!action && call.method === 'DELETE') {
        data.applications = data.applications.filter((item) => item.id !== applicationId);
        delete data.applicationToolGrants[applicationId];
        return json({ deleted: true, application_id: applicationId });
      }
      if (action === 'probe' && call.method === 'POST') {
        if (!application.enabled) return json({ error: 'application_disabled' }, 409);
        if ((application.auth_kind === 'api_key' || application.auth_kind === 'oauth_link') && !application.has_credentials) return json({ error: 'credentials_required' }, 409);
        const tools = createDemoApplicationTools(application);
        Object.assign(application, { discovered_tools: tools, status: 'connected', last_probed_at: now(), last_error: null, updated_at: nextDemoApplicationRevision(application.updated_at) });
        return json({ application, tools, summary: `${application.name} connected — ${tools.length} tools discovered.` });
      }
      if (action === 'call' && call.method === 'POST') {
        const body = (call.body ?? {}) as { tool_name?: string; arguments?: unknown };
        const tool = application.discovered_tools.find((item) => item.name === body.tool_name);
        if (!tool) return json({ error: 'tool_not_found' }, 404);
        return json({ tool_name: tool.name, result: { ok: true, echoed_arguments: body.arguments ?? {} }, is_error: false });
      }
    }
    const agentRoute = /^\/api\/agents\/([^/]+)(?:\/(restore))?$/.exec(path);
    if (agentRoute) {
      const [, agentId, action] = agentRoute;
      const target = data.agents.find((item) => item.id === agentId);
      if (!target) return json({ error: 'not_found' }, 404);
      if (!action && call.method === 'PATCH') {
        Object.assign(target, call.body ?? {}, { id: target.id, updated_at: now() });
        return json(target);
      }
      if (!action && call.method === 'DELETE') {
        target.hidden_at = now();
        return json({ archived: true, agent: target });
      }
      if (action === 'restore' && call.method === 'POST') {
        target.hidden_at = null;
        target.updated_at = now();
        return json(target);
      }
    }
    if (path === '/api/agents' && call.method === 'POST') {
      const body = (call.body ?? {}) as Partial<Agent> & { name: string };
      const created = agent({ ...body, id: `agent_${data.agents.length + 1}`, created_at: now(), updated_at: now() } as Partial<Agent>);
      data.agents.push(created);
      return json(created, 201);
    }
    if (path === '/api/threads' && call.method === 'POST') {
      const body = (call.body ?? {}) as Partial<Thread> & { agent_id: string; title: string; repo_path: string | null };
      const created = thread({
        id: `thread_${data.threads.length + 1}`,
        agent_id: body.agent_id,
        title: body.title,
        project_id: body.project_id ?? null,
        repo_path: body.repo_path,
        worktree_path: body.repo_path,
        provider: body.provider ?? 'claude-code',
        provider_instance_id: body.provider_instance_id ?? null,
        model: body.model ?? 'claude-opus-5-5',
        reasoning_effort: body.reasoning_effort ?? 'high',
      });
      data.threads.push(created);
      data.messages[created.id] = [];
      return json(created, 201);
    }

    const providerInstanceRoute = /^\/api\/provider-instances\/([^/]+)(?:\/(probe|logout|login\/start|login\/([^/]+)(?:\/submit)?))?$/.exec(path);
    if (providerInstanceRoute) {
      const [, instanceId, action, sessionId] = providerInstanceRoute;
      const instance = data.providerInstances.find((item) => item.id === instanceId);
      if (!instance) return json({ error: 'not_found' }, 404);
      if (!action && call.method === 'PATCH') {
        const body = { ...(call.body ?? {}) } as Record<string, unknown>;
        const hasKey = typeof body.api_key === 'string' && body.api_key.length > 0;
        delete body.api_key;
        Object.assign(instance, body, { id: instance.id, has_api_key: instance.has_api_key || hasKey, auth_method: hasKey ? 'api_key' : instance.auth_method, auth_state: hasKey ? 'signed_in' : instance.auth_state, updated_at: now() });
        return json({ instance });
      }
      if (!action && call.method === 'DELETE') {
        data.providerInstances = data.providerInstances.filter((item) => item.id !== instanceId);
        return json({ deleted: true, instance_id: instanceId });
      }
      if (action === 'probe' && call.method === 'POST') {
        instance.last_checked_at = now();
        return json({ instance, discovered_models: ['claude-opus-5-5', 'claude-sonnet-5-5'], binary_available: true, summary: `${instance.display_name} is ready.` });
      }
      if (action === 'logout' && call.method === 'POST') {
        Object.assign(instance, { auth_state: 'signed_out', account_label: null, has_api_key: false, updated_at: now() });
        return json({ instance });
      }
      if (action === 'login/start' && call.method === 'POST') {
        return json({
          session: {
            session_id: 'login_live',
            instance_id: instance.id,
            provider_id: instance.provider_id,
            method: 'device_code',
            status: 'awaiting_user',
            authorization_url: 'https://provider.example/login',
            device_code: 'ABCD-EFGH',
            callback_port: null,
            oauth_tunnel_session_id: null,
            instructions: 'Open the link and enter the device code.',
            output_tail: [],
            account_label: null,
            expires_at: '2099-01-01T00:00:00.000Z',
            error: null,
          },
        });
      }
      if (sessionId) {
        const submit = action.endsWith('/submit');
        const body = (call.body ?? {}) as { callback_url?: string; code?: string; cancel?: boolean };
        const cancelled = submit && body.cancel === true;
        const completed = submit && Boolean(body.callback_url || body.code);
        if (completed) Object.assign(instance, { auth_state: 'signed_in', account_label: 'owner@example.com', updated_at: now() });
        if (cancelled) Object.assign(instance, { auth_state: 'signed_out', updated_at: now() });
        return json({
          session: {
            session_id: sessionId,
            instance_id: instance.id,
            provider_id: instance.provider_id,
            method: 'device_code',
            status: cancelled ? 'cancelled' : completed ? 'completed' : 'awaiting_user',
            authorization_url: 'https://provider.example/login',
            device_code: 'ABCD-EFGH',
            callback_port: null,
            oauth_tunnel_session_id: null,
            instructions: 'Open the link and enter the device code.',
            output_tail: [],
            account_label: completed ? 'owner@example.com' : null,
            expires_at: '2099-01-01T00:00:00.000Z',
            error: null,
          },
          instance,
        });
      }
    }
    if (path === '/api/provider-instances') {
      if (call.method === 'GET') return json({ instances: data.providerInstances, catalog: data.providerCatalog });
      if (call.method === 'POST') {
        const body = { ...(call.body ?? {}) } as Record<string, unknown>;
        const instance = providerInstance({
          id: `pi_${data.providerInstances.length + 1}`,
          provider_id: String(body.provider_id ?? 'custom'),
          display_name: String(body.display_name ?? body.provider_id ?? 'Provider'),
          auth_method: (body.auth_method as ProviderInstance['auth_method']) ?? 'api_key',
          base_url: (body.base_url as string | null | undefined) ?? null,
          default_model: (body.default_model as string | null | undefined) ?? null,
          default_reasoning_effort: (body.default_reasoning_effort as string | null | undefined) ?? null,
          enabled: body.enabled !== false,
          is_default: body.is_default === true,
          has_api_key: typeof body.api_key === 'string' && body.api_key.length > 0,
          auth_state: typeof body.api_key === 'string' && body.api_key.length > 0 ? 'signed_in' : 'signed_out',
        });
        data.providerInstances.push(instance);
        return json({ instance }, 201);
      }
    }
    const acpMutationRoute = /^\/api\/acp\/registry\/([^/]+)\/(uninstall|config)$/.exec(path);
    if (acpMutationRoute) {
      const [, agentId, action] = acpMutationRoute;
      if (action === 'uninstall' && call.method === 'POST') return json({ uninstalled: true, agent_id: agentId, catalog: { version: '1', agents: [] } });
      if (action === 'config' && call.method === 'PATCH') return json({ agent_id: agentId, override: call.body ?? {}, catalog: { version: '1', agents: [] } });
    }
    const threadExecutionRoute = /^\/api\/threads\/([^/]+)\/execution$/.exec(path);
    if (threadExecutionRoute && call.method === 'PATCH') {
      const target = data.threads.find((item) => item.id === threadExecutionRoute[1]);
      if (!target) return json({ error: 'not_found' }, 404);
      const body = (call.body ?? {}) as Record<string, unknown>;
      Object.assign(target, {
        provider: body.provider ?? target.provider,
        provider_instance_id: Object.prototype.hasOwnProperty.call(body, 'provider_instance_id') ? body.provider_instance_id : target.provider_instance_id,
        model: body.model ?? target.model,
        reasoning_effort: body.reasoning_effort ?? target.reasoning_effort,
        provider_session_id: body.reset_session ? null : target.provider_session_id,
        session_epoch: body.reset_session ? target.session_epoch + 1 : target.session_epoch,
        updated_at: now(),
      });
      return json(target);
    }
    const checkpointRoute = /^\/api\/threads\/([^/]+)\/checkpoints(?:\/([^/]+)\/restore)?$/.exec(path);
    if (checkpointRoute) {
      const [, threadId, checkpointId] = checkpointRoute;
      if (!checkpointId && call.method === 'GET') return json(data.checkpoints[threadId] ?? []);
      if (checkpointId && call.method === 'POST') {
        return json({ restored: true, checkpoint_id: checkpointId, restored_ref: `refs/opensui/checkpoints/${checkpointId}`, safety_checkpoint_ref: 'refs/opensui/checkpoints/pre-restore' });
      }
    }
    if (path === '/api/threads/search' && call.method === 'GET') {
      const q = (new URL(call.path, 'http://daemon.test').searchParams.get('q') ?? '').toLowerCase();
      return json({ results: data.threads.filter((item) => item.title.toLowerCase().includes(q)).map((item) => ({ thread: item, snippet: `Snippet for ${item.title}`, matched_in: 'title' })) });
    }
    const attentionResolveRoute = /^\/api\/attention\/([^/]+)\/resolve$/.exec(path);
    if (attentionResolveRoute && call.method === 'POST') {
      const item = data.attention.find((candidate) => candidate.id === decodeURIComponent(attentionResolveRoute[1]));
      if (!item) return json({ error: 'not_found' }, 404);
      const pairingContext = typeof item.context === 'object' && item.context !== null ? item.context as Record<string, unknown> : null;
      const expiresAt = typeof pairingContext?.expires_at === 'string' ? Date.parse(pairingContext.expires_at) : Number.NaN;
      if (!item.resolved_at && pairingContext?.type === 'device_pairing' && Number.isFinite(expiresAt) && Date.now() > expiresAt) {
        item.resolved_at = now();
        item.resolution_payload = { expired: true, approved: false };
      }
      if (item.resolved_at) return json({ error: 'already resolved' }, 409);
      item.resolved_at = now();
      item.resolution_payload = call.body ?? {};
      return json({ resolved: true, attention_id: item.id });
    }

    const pairingCancelRoute = /^\/api\/connect\/pairing\/([^/]+)\/cancel$/.exec(path);
    if (pairingCancelRoute && call.method === 'POST') {
      const sessionId = decodeURIComponent(pairingCancelRoute[1]);
      const body = typeof call.body === 'object' && call.body !== null ? call.body as Record<string, unknown> : null;
      const sessionGeneration = typeof body?.session_generation === 'number' ? body.session_generation : 1;
      const already = cancelledPairingSessions.has(sessionId);
      cancelledPairingSessions.add(sessionId);
      return json({
        session_id: sessionId,
        session_generation: sessionGeneration,
        stale_generation: false,
        cancelled: true,
        already_cancelled: already,
        status: 'cancelled',
        enrollment_committed: false,
        device_id: null,
        cancelled_at: now(),
        resolved_attention_ids: [],
        message: already ? 'pairing session was already cancelled' : 'pairing session cancelled',
      });
    }

    const pairingOutcomeRoute = /^\/api\/connect\/pairing\/([^/]+)\/outcome$/.exec(path);
    if (pairingOutcomeRoute && call.method === 'GET') {
      const sessionId = decodeURIComponent(pairingOutcomeRoute[1]);
      if (cancelledPairingSessions.has(sessionId)) {
        return json({
          session_id: sessionId,
          status: 'cancelled',
          reason: 'pairing cancelled by owner',
          cause: 'cancelled',
          sibling: false,
          device_id: null,
          attention_id: null,
          created_at: null,
          resolved_at: now(),
          expires_at: null,
        });
      }
      const rows = data.attention.filter((item) => item.kind === 'DEVICE_PAIRING' && item.resolved_at && (item.context as Record<string, unknown> | null)?.pairing_session_id === sessionId);
      const item = rows.find((candidate) => (candidate.resolution_payload as Record<string, unknown> | null)?.enrolled !== undefined)
        ?? rows.find((candidate) => (candidate.resolution_payload as Record<string, unknown> | null)?.sibling !== true)
        ?? rows[0]
        ?? null;
      const payload = item?.resolution_payload as Record<string, unknown> | null;
      const state = !item ? 'pending'
        : payload?.enrolled === true ? 'enrolled'
          : payload?.enrolled === false ? (payload?.reason === 'the phone disconnected before pairing finished' || payload?.cause === 'disconnected' ? 'disconnected' : 'failed')
            : payload?.choice === 'Reject pairing' ? 'rejected'
              : payload?.expired === true ? 'expired'
                : payload?.choice === 'Approve pairing' ? 'approved' : 'failed';
      const context = item?.context as Record<string, unknown> | null | undefined;
      const postCommitStage = typeof payload?.post_commit_stage === 'string' ? payload.post_commit_stage : null;
      return json({
        session_id: sessionId,
        status: state,
        reason: payload?.reason ?? null,
        cause: payload?.cause ?? null,
        sibling: payload?.sibling === true,
        device_id: context?.device_id ?? null,
        attention_id: item?.id ?? null,
        created_at: item?.created_at ?? null,
        resolved_at: item?.resolved_at ?? null,
        expires_at: context?.expires_at ?? null,
        ...(typeof payload?.session_generation === 'number' ? { session_generation: payload.session_generation } : {}),
        ...(postCommitStage ? { post_commit_stage: postCommitStage } : {}),
        ...(typeof payload?.enrolled === 'boolean' ? { enrollment_committed: payload.enrolled } : {}),
        ...(typeof payload?.device_acknowledged === 'boolean' ? { device_acknowledged: payload.device_acknowledged } : {}),
        ...(typeof payload?.ready === 'boolean' ? { ready: payload.ready } : {}),
      });
    }

    const forgeReviewPostRoute = /^\/api\/forge\/prs\/([^/]+)\/review\/post$/.exec(path);
    if (forgeReviewPostRoute && call.method === 'POST') {
      const prId = decodeURIComponent(forgeReviewPostRoute[1]);
      const pr = data.forgePrs.find((item) => item.id === prId);
      if (!pr) return json({ error: 'not_found' }, 404);
      const posting = pr.owner_review_posting;
      if (!posting) {
        return json({ error: 'forge_pr_review_post_conflict', reason: 'no_review_decision', generation: null, posting_status: null, posting_reason: null, message: 'No owner review decision is available to post.' }, 409);
      }
      const body = (call.body ?? {}) as { expected_generation?: number };
      const expected = body.expected_generation;
      if (typeof expected !== 'number' || !Number.isInteger(expected)) {
        return json('expected_generation must be the current posting generation integer', 400);
      }
      if (expected !== posting.generation) {
        return json({ error: 'forge_pr_review_post_conflict', reason: 'stale_generation', generation: posting.generation, posting_status: posting.status, posting_reason: posting.reason, message: 'This review changed after the page was loaded. Refresh the pull request before posting again.' }, 409);
      }
      // Mirror the daemon's gate: only failed/local-only decisions with a reviewed head on a
      // github.com pull request can be queued again.
      const forgeSupported = isGithubDotComPostingTarget(pr);
      const headMissing = !posting.reviewed_head_sha;
      if ((posting.status !== 'failed' && posting.status !== 'local_only') || headMissing || !forgeSupported) {
        const postingReason = !forgeSupported ? 'unsupported_forge' : headMissing ? 'no_reviewed_head' : posting.reason;
        return json({ error: 'forge_pr_review_post_conflict', reason: 'not_postable', generation: posting.generation, posting_status: posting.status, posting_reason: postingReason, message: 'This review is not currently in a state that can be posted to GitHub.' }, 409);
      }
      const stamp = now();
      pr.owner_review_posting = {
        ...posting,
        status: 'pending',
        reason: null,
        error_detail: null,
        github_review_id: null,
        github_review_html_url: null,
        posted_event: null,
        attempt_count: 0,
        first_attempted_at: null,
        last_attempted_at: null,
        posted_at: null,
        updated_at: stamp,
      };
      return json({ pr_id: pr.id, posting: pr.owner_review_posting });
    }

    const forgeReviewRoute = /^\/api\/forge\/prs\/([^/]+)\/review$/.exec(path);
    if (forgeReviewRoute && call.method === 'POST') {
      const prId = decodeURIComponent(forgeReviewRoute[1]);
      const pr = data.forgePrs.find((item) => item.id === prId);
      if (!pr) return json({ error: 'not_found' }, 404);
      const body = (call.body ?? {}) as { decision?: string; post_to_forge?: unknown };
      const decision = body.decision === 'request_changes' ? 'request_changes' : 'approve';
      if (body.post_to_forge !== undefined && typeof body.post_to_forge !== 'boolean') {
        return json('post_to_forge must be a boolean when present', 400);
      }
      const postToForge = body.post_to_forge !== false;
      const stamp = now();
      const reviewState = decision === 'approve' ? 'approved' : 'changes_requested';
      pr.owner_review_decision = reviewState;
      pr.owner_reviewed_head_sha = pr.head_sha;
      pr.owner_reviewed_at = stamp;
      const previous = pr.owner_review_posting;
      const generation = (previous?.generation ?? 0) + 1;
      const forgeSupported = isGithubDotComPostingTarget(pr);
      const status = !postToForge
        ? 'local_only'
        : !forgeSupported
          ? 'not_posted'
          : pr.owner_reviewed_head_sha
            ? 'pending'
            : 'not_posted';
      const reason = status === 'not_posted'
        ? (!forgeSupported ? 'unsupported_forge' : 'no_reviewed_head')
        : null;
      pr.owner_review_posting = {
        generation,
        decision,
        reviewed_head_sha: pr.owner_reviewed_head_sha,
        status,
        reason,
        github_review_id: null,
        github_review_html_url: null,
        posted_event: null,
        attempt_count: 0,
        error_detail: null,
        first_attempted_at: null,
        last_attempted_at: null,
        posted_at: null,
        created_at: previous?.created_at ?? stamp,
        updated_at: stamp,
      };
      return json({
        pr_id: pr.id,
        decision,
        status: reviewState,
        owner_review_decision: reviewState,
        owner_reviewed_head_sha: pr.owner_reviewed_head_sha,
        owner_reviewed_at: stamp,
        post_to_forge: postToForge,
        posting: pr.owner_review_posting,
      });
    }

    if (olderDaemon && [
      'POST /api/auth/sign-in',
      'POST /api/auth/sign-in-links',
      'GET /api/remote-access',
      'POST /api/auth/sessions/revoke-all',
    ].includes(key)) return json({ error: 'not_found', message: 'This daemon does not implement easy access yet.' }, 404);

    if (['POST /api/auth/sign-in', 'POST /api/auth/sign-in-links', 'GET /api/remote-access', 'POST /api/auth/sessions/revoke-all'].includes(key)) {
      const mismatch = easyAccessBootMismatch(call);
      if (mismatch) return mismatch;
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
        if (!sessionActive) return json({ error: 'unauthorized', message: 'Sign in required.' }, 401);
        return json({ authenticated: true, mode: 'session', session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' });
      case 'GET /api/auth/status':
        return json(sessionActive
          ? { authenticated: true, mode: 'session', session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' }
          : { authenticated: false, mode: 'none' });
      case 'POST /api/auth/logout':
        sessionActive = false;
        return json({ logged_out: true });
      case 'POST /api/auth/sign-in': {
        const body = typeof call.body === 'object' && call.body !== null && !Array.isArray(call.body) ? call.body as { code?: unknown } : null;
        if (call.bodyParseError || !body || typeof body.code !== 'string') {
          return json({ error: 'invalid_request', message: 'Body must be a JSON object with a string code.' }, 400);
        }
        const code = body.code;
        if (!activeSignInCodes.has(code)) return json({ error: 'sign_in_link_invalid', message: 'This sign-in link has expired or was already used. Run `opensui link` on the computer running OpenSUI to get a new one.' }, 401);
        activeSignInCodes.delete(code);
        sessionActive = true;
        return json({ session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' });
      }
      case 'POST /api/auth/sign-in-links': {
        mintCounter += 1;
        const tailscaleCode = `tq${mintCounter}Zx7Qv2Lp9Rw4Ty8Km6Bn3H`;
        const localCode = `lq${mintCounter}Ue8Sa5Rc1Wb9Gd4Xh6Jk2`;
        activeSignInCodes.add(tailscaleCode);
        activeSignInCodes.add(localCode);
        const expiresAt = new Date(Date.now() + 900_000).toISOString();
        const tailscaleUrl = data.remoteAccess.tailscale.state === 'ready' ? data.remoteAccess.tailscale.url : null;
        return json({
          expires_at: expiresAt,
          ttl_seconds: 900,
          links: [
            ...(tailscaleUrl ? [{ kind: 'tailscale', url: `${tailscaleUrl}/#signin=${tailscaleCode}` }] : []),
            { kind: 'local', url: `${data.remoteAccess.local_url}/#signin=${localCode}` },
          ],
          remote_access: data.remoteAccess,
        });
      }
      case 'GET /api/remote-access':
        return json(data.remoteAccess);
      case 'POST /api/auth/sessions/revoke-all': {
        const revoked = sessionActive ? 1 : 0;
        sessionActive = false;
        return json({ revoked });
      }
      case 'GET /api/providers':
        return json(data.providers);
      case 'GET /api/agents':
        return json(data.agents);
      case 'POST /api/fs/browse':
        try {
          return json(browseFs((call.body ?? {}) as BrowseDirRequest));
        } catch (error) {
          return fsErrorBody(error);
        }
      case 'POST /api/fs/discover-projects':
        return json(discoverFsProjects());
      case 'POST /api/fs/mkdir':
        try {
          return json(makeFsDirectory((call.body ?? {}) as MakeDirRequest), 201);
        } catch (error) {
          return fsErrorBody(error);
        }
      case 'POST /api/fs/validate-dir': {
        const requested = String((call.body as { path?: string } | undefined)?.path ?? '');
        let exists = false;
        let canonical: string | null = null;
        try {
          canonical = resolveFsSymlinks(requested);
          exists = Boolean(data.fsDirs[canonical]);
        } catch {
          exists = false;
        }
        const git = canonical ? data.fsDirs[canonical] : undefined;
        return json({
          valid: requested.startsWith('/') && exists,
          exists,
          is_dir: exists,
          is_git_repo: Boolean(git && Object.prototype.hasOwnProperty.call(git, 'gitBranch')),
          canonical_path: canonical,
          git_branch: git?.gitBranch ?? null,
          message: requested.startsWith('/') ? (exists ? 'Directory is ready.' : "That folder doesn't exist on this computer.") : 'Use an absolute path.',
        });
      }
      case 'POST /api/index/scan':
        return json({ repo_index_id: 'idx_fake', file_count: 12, symbol_count: 34, edge_count: 8, chunk_count: 20, recipe_count: 2, cache_hit: false });
      case 'POST /api/forge/prs': {
        const body = (call.body ?? {}) as { repo: string; number: number; url?: string };
        const pr = pullRequest({ id: `pr_${body.number}`, repo: body.repo, number: body.number, title: `Tracked PR ${body.number}`, url: body.url ?? null });
        data.forgePrs.push(pr);
        return json(pr, 201);
      }
      case 'GET /api/threads':
        return json(data.threads);
      case 'GET /api/attention':
        return json(data.attention);
      case 'GET /api/attention/unified':
        return json({ local: data.attention, remote: [], warnings: [] });
      case 'GET /api/environments/self':
        return json({
          environment_id: 'env-local-demo',
          host_label: 'test-host',
          os: 'linux',
          arch: 'x86_64',
          version: '0.3.0',
          sandbox_tier: 'tier1',
          ready_provider_count: 1,
          provider_ids: ['claude-code'],
          signing_public_key: 'sigpub',
          noise_public_key: 'noisepub',
          key_fingerprint: 'env:demo',
        });
      case 'GET /api/environments':
        return json([]);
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
    let parsedBody: unknown;
    let bodyParseError = false;
    if (rawBody) {
      try {
        parsedBody = JSON.parse(rawBody);
      } catch {
        bodyParseError = true;
      }
    }
    const call: RecordedCall = {
      method: init.method ?? 'GET',
      path: `${parsed.pathname}${parsed.search}`,
      url,
      body: parsedBody,
      rawBody,
      bodyParseError,
      headers: (init.headers ?? {}) as Record<string, string>,
    };
    // Honour AbortSignal exactly like a real fetch: an already-aborted request is never even
    // dispatched — nothing is recorded and the route handler is never invoked.
    if (init.signal?.aborted) throw new DOMException('The operation was aborted.', 'AbortError');
    calls.push(call);
    if (offline) throw new TypeError('fetch failed');
    // The response carries the boot id of the world that RECEIVED the request — captured at
    // request start, exactly like bytes generated by the real process: a deferred world-A
    // response keeps world A's stamp even when it resolves after a replacement took over.
    const requestBootIdAtStart = bootId;
    const override = overrides.get(`${call.method} ${parsed.pathname}`);
    // A cancelled request rejects immediately, even when the handler's own promise is hung forever.
    // Model the real server at dispatch level: a cookie-authenticated logout — no bearer
    // header — without the matching CSRF token is rejected before any handler runs, so no
    // override can accidentally model a bare revocation succeeding.
    const isLogout = call.method === 'POST' && parsed.pathname === '/api/auth/logout';
    // Real routing resolves authentication before the built-in protected handler, while the
    // small public surface remains reachable for health and credential bootstrapping. Explicit
    // route overrides are test-controlled models of nonstandard daemon behavior (including
    // hanging or partially broken old daemons) and therefore own their own auth semantics; the
    // default implementation can never accidentally serve protected data unauthenticated.
    // A browser cookie is represented by the daemon-wide sessionActive flag; bearer credentials
    // remain valid on their own, as they are in the real daemon.
    const routeIsPublic = publicRoute(call.method, parsed.pathname);
    const unauthenticated = !override && !routeIsPublic && !authenticated(call);
    // Model the real server's CSRF rule for every built-in mutating route authenticated by the
    // browser's cookie session: when no bearer credential (`authorization` or `x-opensui-token`,
    // the same test as `credentialIn`) is presented, the mutation needs the matching session
    // CSRF token. Public bootstrap routes are exempt; bearer calls are unchanged. Explicit
    // overrides stay test-controlled endpoint models (several component tests render without a
    // bootstrapped session), but successful session revocation below is still enforced.
    const mutating = ['POST', 'PUT', 'PATCH', 'DELETE'].includes(call.method);
    const cookieCsrfDenied = !override
      && !routeIsPublic
      && mutating
      && sessionActive
      && !credentialIn(call)
      && call.headers['x-opensui-csrf'] !== 'fake_csrf';
    // A logout or revoke-all that completes successfully revokes at dispatch level — overrides
    // included — so a custom handler cannot accidentally model revocation not happening; a hung
    // or rejected revocation revokes nothing, exactly like the real server.
    const isRevokeAll = call.method === 'POST' && parsed.pathname === '/api/auth/sessions/revoke-all';
    // The real daemon clears unused sign-in codes before its database UPDATE, so any revoke-all
    // the middleware accepts has killed them, even when the revocation itself then fails.
    if (isRevokeAll && !olderDaemon && !unauthenticated && !cookieCsrfDenied) activeSignInCodes.clear();
    const work = unauthenticated
      ? Promise.resolve(json({ error: 'unauthorized', message: 'Sign in required.' }, 401))
      : cookieCsrfDenied
      ? Promise.resolve(json({ error: 'csrf_required' }, 403))
      : Promise.resolve(override ? override(call) : builtIn(call)).then((response) => {
          if (isLogout && response.status < 300) sessionActive = false;
          if (isRevokeAll && response.status < 300) {
            // Like the real daemon, revoke-all also invalidates every unused sign-in link.
            sessionActive = false;
            activeSignInCodes.clear();
          }
          if (call.method === 'POST' && parsed.pathname === '/api/auth/session' && response.status < 300) sessionActive = true;
          return response;
        });
    const response = await new Promise<Response>((resolve, reject) => {
      const signal = init.signal;
      if (signal?.aborted) {
        reject(new DOMException('The operation was aborted.', 'AbortError'));
        return;
      }
      const onAbort = () => reject(new DOMException('The operation was aborted.', 'AbortError'));
      signal?.addEventListener('abort', onAbort, { once: true });
      work.then(
        (value) => { signal?.removeEventListener('abort', onAbort); resolve(value); },
        (error) => { signal?.removeEventListener('abort', onAbort); reject(error); },
      );
    });
    const requestBootId = stampResponseWorld ? bootId : requestBootIdAtStart;
    try {
      response.headers.set('x-opensui-boot-id', requestBootId);
    } catch {
      return new Response(response.body, { status: response.status, headers: { 'x-opensui-boot-id': requestBootId } });
    }
    return response;
  });

  return {
    data,
    calls,
    fetch,
    builtIn,
    on(key: string, handler: Handler) {
      overrides.set(key, handler);
    },
    restore(key: string) {
      overrides.delete(key);
    },
    get bootId() {
      return bootId;
    },
    rotateBootId(next?: string) {
      bootId = next ?? `boot-test-rotated-${Math.random().toString(36).slice(2, 10)}`;
    },
    // Default off: responses carry the world that RECEIVED the request. When on — modelling a
    // connection established only after the replacement took over — the stamp is read when the
    // response is GENERATED, so a hung pre-boundary request resolves with the new world's id.
    setStampResponseWorld(value: boolean) {
      stampResponseWorld = value;
    },
    setOffline(value: boolean) {
      offline = value;
    },
    useOlderDaemon(value = true) {
      olderDaemon = value;
    },
    establishSession() {
      sessionActive = true;
    },
    endSession() {
      sessionActive = false;
    },
    callsTo(method: string, path: string) {
      return calls.filter((call) => call.method === method && call.path.split('?')[0] === path);
    },
  };
}

export type FakeDaemon = ReturnType<typeof createFakeDaemon>;

export class FakeSocket {
  static instances: FakeSocket[] = [];
  // Linked by installFakeDaemon: the hello every opened socket first emits carries the
  // daemon's CURRENT boot id, exactly like the real server's first frame.
  static bootIdForHello: (() => string) | null = null;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  closed = false;
  dropped = false;

  constructor(readonly url: string) {
    FakeSocket.instances.push(this);
  }

  static latest(): FakeSocket {
    return FakeSocket.instances[FakeSocket.instances.length - 1];
  }

  open() {
    this.onopen?.();
    if (FakeSocket.bootIdForHello) this.emit({ type: 'server_hello', boot_id: FakeSocket.bootIdForHello() });
  }

  emit(event: unknown) {
    // A closed socket is dead: like a real WebSocket, nothing it emits afterwards can be
    // delivered, so tests can no longer treat a closed socket as live.
    if (this.closed || this.dropped) return;
    this.onmessage?.({ data: JSON.stringify(event) });
  }

  drop() {
    // A server-side drop kills the socket exactly like a client close: nothing it emits
    // afterwards can be delivered.
    this.dropped = true;
    this.onclose?.();
  }

  close() {
    this.closed = true;
  }
}

let installedFakeDaemon: FakeDaemon | null = null;

export function installFakeDaemon(): FakeDaemon {
  FakeSocket.instances = [];
  const daemon = createFakeDaemon();
  installedFakeDaemon = daemon;
  FakeSocket.bootIdForHello = () => daemon.bootId;
  resetBootIdTracking();
  vi.stubGlobal('fetch', daemon.fetch);
  vi.stubGlobal('WebSocket', FakeSocket);
  return daemon;
}

export type WorkspaceValue = ReturnType<typeof useWorkspace>;

export function renderWithWorkspace(ui?: ReactNode) {
  // Most workspace tests model a browser that already has the daemon-owned cookie. Establish
  // that session state directly — without an ambient bootstrap token, whose presence would
  // incorrectly exercise silent re-authentication — unless the test supplied its own host
  // config or deliberately captured a public sign-in link first.
  if (!window.__OPENSUI_CONFIG__ && !hasPendingSignInCode()) installedFakeDaemon?.establishSession();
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
