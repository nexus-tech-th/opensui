import type {
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  ConnectPairingSessionDto,
  ConnectPairRequest,
  ConnectRevokeDeviceResponse,
  ContextPackRequest,
  ContextPackResultDto,
  CreateAgentRequest,
  CreateMissionRequest,
  CreatePlaybookRequest,
  DelegateTaskRequest,
  DelegatedTask,
  ForgePrGuideDto,
  ForgePrSummaryDto,
  KnowledgeDirectiveDto,
  KnowledgeScanRequest,
  KnowledgeScanResultDto,
  MissionSummaryDto,
  PlaybookSummaryDto,
  ProviderCapability,
  QuotaCostsResponse,
  QuotaLimitsResponse,
  RouterDecisionDto,
  RouterRouteRequest,
  SandboxCapabilitiesDto,
  Thread,
  ThreadMessage,
  TurnCheckpoint,
} from '../types/protocol';

export class ApiError extends Error {
  constructor(
    message: string,
    public readonly status: number,
  ) {
    super(message);
    this.name = 'ApiError';
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(path, {
    ...init,
    headers: {
      'content-type': 'application/json',
      ...(init?.headers ?? {}),
    },
  });
  if (!response.ok) {
    const text = await response.text().catch(() => response.statusText);
    throw new ApiError(text || response.statusText, response.status);
  }
  return (await response.json()) as T;
}

function post<T>(path: string, body?: unknown): Promise<T> {
  return request<T>(path, { method: 'POST', body: JSON.stringify(body ?? {}) });
}

function encodeId(id: string): string {
  return encodeURIComponent(id);
}

export const api = {
  health: () => request<{ status: string; service: string; version: string }>('/health'),
  listProviders: () => request<ProviderCapability[]>('/api/providers'),
  listAgents: () => request<Agent[]>('/api/agents'),
  createAgent: (body: CreateAgentRequest) => post<Agent>('/api/agents', body),
  listThreads: () => request<Thread[]>('/api/threads'),
  createThread: (body: { agent_id: string; title: string; repo_path: string | null }) => post<Thread>('/api/threads', body),
  listMessages: (threadId: string) => request<ThreadMessage[]>(`/api/threads/${encodeId(threadId)}/messages`),
  sendMessage: (threadId: string, content: string, freshContext = false) =>
    post<ThreadMessage>(`/api/threads/${encodeId(threadId)}/messages`, { content, fresh_context: freshContext }),
  compactThread: (threadId: string) =>
    request<{ estimated_tokens: number; included_messages: number; omitted_messages: number }>(
      `/api/threads/${encodeId(threadId)}/compact`,
      { method: 'POST', body: '{}' },
    ),
  delegateTask: (threadId: string, body: DelegateTaskRequest) =>
    post<DelegatedTask>(`/api/threads/${encodeId(threadId)}/delegate`, body),
  listDelegations: (threadId: string) => request<DelegatedTask[]>(`/api/threads/${encodeId(threadId)}/delegations`),
  listCheckpoints: (threadId: string) => request<TurnCheckpoint[]>(`/api/threads/${encodeId(threadId)}/checkpoints`),
  listAttention: () => request<AttentionItem[]>('/api/attention'),
  resolveAttention: (attentionId: string, payload: unknown) =>
    post<{ resolved: boolean; attention_id: string }>(`/api/attention/${encodeId(attentionId)}/resolve`, payload),

  listMissions: () => request<MissionSummaryDto[]>('/api/missions'),
  createMission: (body: CreateMissionRequest) => post<MissionSummaryDto>('/api/missions', body),
  pauseMission: (missionId: string) => post<MissionSummaryDto>(`/api/missions/${encodeId(missionId)}/pause`),
  resumeMission: (missionId: string) => post<MissionSummaryDto>(`/api/missions/${encodeId(missionId)}/resume`),

  listPlaybooks: () => request<PlaybookSummaryDto[]>('/api/playbooks'),
  createPlaybook: (body: CreatePlaybookRequest) => post<PlaybookSummaryDto>('/api/playbooks', body),

  getQuotaLimits: () => request<QuotaLimitsResponse>('/api/quota/limits'),
  getQuotaCosts: () => request<QuotaCostsResponse>('/api/quota/costs'),
  routeTask: (body: RouterRouteRequest) => post<RouterDecisionDto>('/api/router/route', body),

  listKnowledgeDirectives: () => request<KnowledgeDirectiveDto[]>('/api/knowledge/directives'),
  scanKnowledge: (body: KnowledgeScanRequest) => post<KnowledgeScanResultDto>('/api/knowledge/scan', body),
  createContextPack: (body: ContextPackRequest) => post<ContextPackResultDto>('/api/index/context-pack', body),

  listForgePrs: () => request<ForgePrSummaryDto[]>('/api/forge/prs'),
  getForgePrGuide: (prId: string) => request<ForgePrGuideDto>(`/api/forge/prs/${encodeId(prId)}/guide`),

  getSandboxCapabilities: () => request<SandboxCapabilitiesDto>('/api/sandbox/capabilities'),

  pairConnectDevice: (body: ConnectPairRequest) => post<ConnectPairingSessionDto>('/api/connect/pair', body),
  listConnectDevices: () => request<ConnectDeviceDto[]>('/api/connect/devices'),
  revokeConnectDevice: (deviceId: string) =>
    post<ConnectRevokeDeviceResponse>(`/api/connect/devices/${encodeId(deviceId)}/revoke`),
};

export function websocketUrl(): string {
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${protocol}//${window.location.host}/ws`;
}
