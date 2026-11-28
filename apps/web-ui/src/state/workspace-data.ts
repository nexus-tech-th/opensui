import { api } from '../lib/api';
import { createDemoWorkspace } from '../lib/demo-data';
import type {
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  DelegatedTask,
  ForgePrSummaryDto,
  KnowledgeDirectiveDto,
  MissionSummaryDto,
  PlaybookSummaryDto,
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
  quotaLimits: QuotaLimitsResponse | null;
  quotaCosts: QuotaCostsResponse | null;
  knowledgeDirectives: KnowledgeDirectiveDto[];
  forgePrs: ForgePrSummaryDto[];
  sandboxCapabilities: SandboxCapabilitiesDto | null;
  connectDevices: ConnectDeviceDto[];
}

export type WorkspaceApiClient = typeof api;

async function orDefault<T>(promise: Promise<T>, fallback: T): Promise<T> {
  try {
    return await promise;
  } catch {
    return fallback;
  }
}

export async function fetchLiveWorkspaceSnapshot(client: WorkspaceApiClient = api): Promise<WorkspaceSnapshot> {
  const [agents, threads, attention, providers] = await Promise.all([
    client.listAgents(),
    client.listThreads(),
    client.listAttention(),
    orDefault(client.listProviders(), [] as ProviderCapability[]),
  ]);

  const messagePairs = await Promise.all(
    threads.map(async (thread) => [thread.id, await orDefault(client.listMessages(thread.id), [] as ThreadMessage[])] as const),
  );
  const delegationPairs = await Promise.all(
    threads.map(async (thread) => [thread.id, await orDefault(client.listDelegations(thread.id), [] as DelegatedTask[])] as const),
  );

  const [
    missions,
    playbooks,
    quotaLimits,
    quotaCosts,
    knowledgeDirectives,
    forgePrs,
    sandboxCapabilities,
    connectDevices,
  ] = await Promise.all([
    orDefault(client.listMissions(), [] as MissionSummaryDto[]),
    orDefault(client.listPlaybooks(), [] as PlaybookSummaryDto[]),
    orDefault<QuotaLimitsResponse | null>(client.getQuotaLimits(), null),
    orDefault<QuotaCostsResponse | null>(client.getQuotaCosts(), null),
    orDefault(client.listKnowledgeDirectives(), [] as KnowledgeDirectiveDto[]),
    orDefault(client.listForgePrs(), [] as ForgePrSummaryDto[]),
    orDefault<SandboxCapabilitiesDto | null>(client.getSandboxCapabilities(), null),
    orDefault(client.listConnectDevices(), [] as ConnectDeviceDto[]),
  ]);

  return {
    providers,
    agents,
    threads,
    messagesByThread: Object.fromEntries(messagePairs),
    delegationsByThread: Object.fromEntries(delegationPairs),
    attention,
    missions,
    playbooks,
    quotaLimits,
    quotaCosts,
    knowledgeDirectives,
    forgePrs,
    sandboxCapabilities,
    connectDevices,
  };
}

export function createDemoWorkspaceSnapshot(): WorkspaceSnapshot {
  return createDemoWorkspace();
}

export interface WorkspaceHydrationResult {
  mode: 'live' | 'demo';
  snapshot: WorkspaceSnapshot;
  note: string;
}

export async function loadWorkspaceSnapshotWithFallback(client: WorkspaceApiClient = api): Promise<WorkspaceHydrationResult> {
  try {
    return {
      mode: 'live',
      snapshot: await fetchLiveWorkspaceSnapshot(client),
      note: 'Connected to opensui-server',
    };
  } catch {
    return {
      mode: 'demo',
      snapshot: createDemoWorkspaceSnapshot(),
      note: 'Daemon offline — interactive demo workspace seeded locally',
    };
  }
}
