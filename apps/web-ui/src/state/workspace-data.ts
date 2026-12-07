import { api, ApiError, isUnauthorizedError } from '../lib/api';
import { createDemoProjects, createDemoWorkspace } from '../lib/demo-data';
import { normalizeConnectDevice, normalizeMissionSummary, normalizeProviders } from '../lib/wire';
import type {
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  DelegatedTask,
  ForgePrSummaryDto,
  KnowledgeDirectiveDto,
  MissionSummaryDto,
  PlaybookSummaryDto,
  ProjectSummary,
  ProviderCapability,
  QuotaCostsResponse,
  QuotaLimitsResponse,
  SandboxCapabilitiesDto,
  Thread,
  ThreadMessage,
} from '../types/protocol';

export interface WorkspaceSnapshot {
  providers: ProviderCapability[];
  agents: Agent[];
  threads: Thread[];
  messagesByThread: Record<string, ThreadMessage[]>;
  delegationsByThread: Record<string, DelegatedTask[]>;
  attention: AttentionItem[];
  missions: MissionSummaryDto[];
  playbooks: PlaybookSummaryDto[];
  projects: ProjectSummary[];
  projectsUnsupported: boolean;
  quotaLimits: QuotaLimitsResponse | null;
  quotaCosts: QuotaCostsResponse | null;
  knowledgeDirectives: KnowledgeDirectiveDto[];
  forgePrs: ForgePrSummaryDto[];
  sandboxCapabilities: SandboxCapabilitiesDto | null;
  connectDevices: ConnectDeviceDto[];
}

export type WorkspaceApiClient = typeof api;

export type PanelKey =
  | 'agents'
  | 'threads'
  | 'attention'
  | 'providers'
  | 'missions'
  | 'playbooks'
  | 'projects'
  | 'quotaLimits'
  | 'quotaCosts'
  | 'knowledge'
  | 'forge'
  | 'sandbox'
  | 'devices';

export type PanelErrors = Partial<Record<PanelKey, string>>;
export type PanelMutationEpochs = Partial<Record<PanelKey, number>>;

export const PANEL_LABELS: Record<PanelKey, string> = {
  agents: 'your droplets',
  threads: 'chat threads',
  attention: 'the Needs You inbox',
  providers: 'provider status',
  missions: 'missions',
  playbooks: 'playbooks',
  projects: 'team projects',
  quotaLimits: 'quota limits',
  quotaCosts: 'cost totals',
  knowledge: 'knowledge directives',
  forge: 'pull requests',
  sandbox: 'sandbox capabilities',
  devices: 'paired devices',
};

function list<T>(value: unknown, what: string): T[] {
  if (!Array.isArray(value)) throw new Error(`The daemon returned an unexpected shape for ${what}`);
  return value as T[];
}

function record<T extends object>(value: unknown, what: string): T {
  if (typeof value !== 'object' || value === null) throw new Error(`The daemon returned an unexpected shape for ${what}`);
  return value as T;
}

export const PANEL_LOADERS: Record<PanelKey, (client: WorkspaceApiClient) => Promise<Partial<WorkspaceSnapshot>>> = {
  agents: async (client) => ({ agents: list<Agent>(await client.listAgents(), 'agents') }),
  threads: async (client) => ({ threads: list<Thread>(await client.listThreads(), 'threads') }),
  attention: async (client) => ({ attention: list<AttentionItem>(await client.listAttention(), 'attention') }),
  providers: async (client) => ({
    providers: normalizeProviders(list<unknown>(await client.listProviders(), 'providers')),
  }),
  missions: async (client) => ({
    missions: list<unknown>(await client.listMissions(), 'missions').map((mission) => normalizeMissionSummary(mission)),
  }),
  playbooks: async (client) => ({ playbooks: list<PlaybookSummaryDto>(await client.listPlaybooks(), 'playbooks') }),
  projects: async (client) => {
    try {
      const reply = await client.listProjects();
      return { projects: list<ProjectSummary>(reply.projects ?? [], 'team projects'), projectsUnsupported: false };
    } catch (error) {
      if (error instanceof ApiError && (error.status === 404 || error.status === 405)) {
        return { projects: [], projectsUnsupported: true };
      }
      throw error;
    }
  },
  quotaLimits: async (client) => {
    const reply = record<QuotaLimitsResponse>(await client.getQuotaLimits(), 'quota limits');
    return { quotaLimits: { ...reply, providers: list(reply.providers, 'quota limits') } };
  },
  quotaCosts: async (client) => {
    const reply = record<QuotaCostsResponse>(await client.getQuotaCosts(), 'quota costs');
    return { quotaCosts: { ...reply, by_provider: list(reply.by_provider, 'quota costs') } };
  },
  knowledge: async (client) => ({
    knowledgeDirectives: list<KnowledgeDirectiveDto>(await client.listKnowledgeDirectives(), 'knowledge directives'),
  }),
  forge: async (client) => ({ forgePrs: list<ForgePrSummaryDto>(await client.listForgePrs(), 'pull requests') }),
  sandbox: async (client) => {
    const reply = record<SandboxCapabilitiesDto>(await client.getSandboxCapabilities(), 'sandbox capabilities');
    return { sandboxCapabilities: { ...reply, tiers: list(reply.tiers, 'sandbox capabilities') } };
  },
  devices: async (client) => ({
    connectDevices: list<unknown>(await client.listConnectDevices(), 'devices')
      .map(normalizeConnectDevice)
      .filter((device): device is ConnectDeviceDto => device !== null),
  }),
};

const PANEL_KEYS = Object.keys(PANEL_LOADERS) as PanelKey[];
const CORE_PANELS: PanelKey[] = ['agents', 'threads', 'attention'];

export function createEmptySnapshot(): WorkspaceSnapshot {
  return {
    providers: [],
    agents: [],
    threads: [],
    messagesByThread: {},
    delegationsByThread: {},
    attention: [],
    missions: [],
    playbooks: [],
    projects: [],
    projectsUnsupported: false,
    quotaLimits: null,
    quotaCosts: null,
    knowledgeDirectives: [],
    forgePrs: [],
    sandboxCapabilities: null,
    connectDevices: [],
  };
}

export function pickRootThread(threads: Thread[], agentId: string | null): string | null {
  if (!agentId) return null;
  const mine = threads
    .filter((thread) => thread.agent_id === agentId)
    .sort((a, b) => a.created_at.localeCompare(b.created_at));
  return (mine.find((thread) => thread.relationship_to_parent === 'root') ?? mine[0])?.id ?? null;
}

export function pickSelection(
  snapshot: Pick<WorkspaceSnapshot, 'agents' | 'threads'>,
  agentId: string | null | undefined,
  threadId: string | null | undefined,
): { agentId: string | null; threadId: string | null } {
  const fallback = snapshot.agents.find((agent) => !agent.hidden_at)?.id ?? snapshot.agents[0]?.id ?? null;
  const selectedAgent = snapshot.agents.some((agent) => agent.id === agentId) ? (agentId as string) : fallback;
  const keepThread = snapshot.threads.some((thread) => thread.id === threadId && thread.agent_id === selectedAgent);
  return { agentId: selectedAgent, threadId: keepThread ? (threadId as string) : pickRootThread(snapshot.threads, selectedAgent) };
}

export function describeError(error: unknown, fallback = 'Request failed'): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

export interface ThreadData {
  messages: ThreadMessage[];
  delegations: DelegatedTask[] | null;
}

/** Messages are required; a failed delegation list leaves the previous cards in place. */
export async function loadThreadData(client: WorkspaceApiClient, threadId: string): Promise<ThreadData> {
  const [messages, delegations] = await Promise.allSettled([
    client.listMessages(threadId),
    client.listDelegations(threadId),
  ]);
  if (messages.status === 'rejected') throw messages.reason;
  return {
    messages: list<ThreadMessage>(messages.value, 'messages'),
    delegations:
      delegations.status === 'fulfilled' && Array.isArray(delegations.value) ? delegations.value : null,
  };
}

export class DaemonOfflineError extends Error {
  constructor() {
    super('The OpenSUI daemon is not reachable');
    this.name = 'DaemonOfflineError';
  }
}

export async function isDaemonHealthy(client: WorkspaceApiClient): Promise<boolean> {
  try {
    const health = await client.health();
    return typeof health?.status === 'string';
  } catch {
    return false;
  }
}

export interface LoadOptions {
  /** Last known live data. A panel that fails to reload keeps showing it. */
  previous?: WorkspaceSnapshot;
  /** Mutation generations captured when this load started, used to reject stale panel data. */
  mutationEpochs?: PanelMutationEpochs;
  focusAgentId?: string | null;
  focusThreadId?: string | null;
}

export interface LiveSnapshotResult {
  snapshot: WorkspaceSnapshot;
  panelErrors: PanelErrors;
  loadedThreadIds: string[];
  threadErrors: Record<string, string>;
  mutationEpochs: PanelMutationEpochs;
}

/**
 * One failing endpoint only degrades its own panel. This throws for exactly two conditions that
 * affect everything: the daemon rejected our credentials, or it cannot be reached at all.
 */
export async function fetchLiveWorkspaceSnapshot(
  client: WorkspaceApiClient = api,
  options: LoadOptions = {},
): Promise<LiveSnapshotResult> {
  const results = await Promise.allSettled(PANEL_KEYS.map((key) => PANEL_LOADERS[key](client)));

  const unauthorized = results.find((result) => result.status === 'rejected' && isUnauthorizedError(result.reason));
  if (unauthorized?.status === 'rejected') throw unauthorized.reason;

  const coreFailed = CORE_PANELS.some((key) => results[PANEL_KEYS.indexOf(key)].status === 'rejected');
  if (coreFailed && !(await isDaemonHealthy(client))) throw new DaemonOfflineError();

  const snapshot: WorkspaceSnapshot = { ...(options.previous ?? createEmptySnapshot()) };
  const panelErrors: PanelErrors = {};
  results.forEach((result, index) => {
    if (result.status === 'fulfilled') Object.assign(snapshot, result.value);
    else panelErrors[PANEL_KEYS[index]] = describeError(result.reason);
  });

  const loadedThreadIds: string[] = [];
  const threadErrors: Record<string, string> = {};
  const focus = pickSelection(snapshot, options.focusAgentId, options.focusThreadId).threadId;
  if (focus) {
    try {
      const data = await loadThreadData(client, focus);
      snapshot.messagesByThread = { ...snapshot.messagesByThread, [focus]: data.messages };
      if (data.delegations) {
        snapshot.delegationsByThread = { ...snapshot.delegationsByThread, [focus]: data.delegations };
      }
      loadedThreadIds.push(focus);
    } catch (error) {
      threadErrors[focus] = describeError(error);
    }
  }

  return {
    snapshot,
    panelErrors,
    loadedThreadIds,
    threadErrors,
    mutationEpochs: options.mutationEpochs ?? {},
  };
}

export function createDemoWorkspaceSnapshot(): WorkspaceSnapshot {
  const snapshot = { ...createDemoWorkspace(), projects: createDemoProjects(), projectsUnsupported: false };
  // `?demo=empty` is the offline first-run scenario: it keeps provider/catalog fixtures useful for
  // exploring the product, but starts without teammates, threads, or projects so onboarding is real.
  const emptyFirstRun = typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('demo') === 'empty';
  if (!emptyFirstRun) return snapshot;
  return {
    ...snapshot,
    agents: [],
    threads: [],
    messagesByThread: {},
    delegationsByThread: {},
    attention: [],
    missions: [],
    playbooks: [],
    projects: [],
  };
}

export interface WorkspaceHydrationResult extends LiveSnapshotResult {
  /** `locked` = the daemon is up but rejected our credentials. Demo data is never shown for it. */
  mode: 'live' | 'demo' | 'locked';
  note: string;
}

export function createLockedHydrationResult(note = 'This browser is signed out'): WorkspaceHydrationResult {
  return {
    mode: 'locked',
    snapshot: createEmptySnapshot(),
    panelErrors: {},
    loadedThreadIds: [],
    threadErrors: {},
    mutationEpochs: {},
    note,
  };
}

export async function loadWorkspaceSnapshotWithFallback(
  client: WorkspaceApiClient = api,
  options: LoadOptions = {},
): Promise<WorkspaceHydrationResult> {
  try {
    return { mode: 'live', ...(await fetchLiveWorkspaceSnapshot(client, options)), note: 'Connected to opensui-server' };
  } catch (error) {
    if (isUnauthorizedError(error)) {
      return {
        mode: 'locked',
        snapshot: createEmptySnapshot(),
        panelErrors: {},
        loadedThreadIds: [],
        threadErrors: {},
        mutationEpochs: {},
        note: 'The daemon needs its access token',
      };
    }
    const snapshot = createDemoWorkspaceSnapshot();
    return {
      mode: 'demo',
      snapshot,
      panelErrors: {},
      loadedThreadIds: snapshot.threads.map((thread) => thread.id),
      threadErrors: {},
      mutationEpochs: {},
      note: 'Daemon offline — interactive demo workspace seeded locally',
    };
  }
}
