import type {
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  ConnectPairCompleteRequest,
  ConnectPairCompleteResponse,
  ConnectPairingSessionDto,
  ConnectPairRequest,
  ConnectRevokeDeviceResponse,
  ContextPackRequest,
  ContextPackResultDto,
  CreateAgentRequest,
  CreateMissionRequest,
  CreatePlaybookRequest,
  CreateSecretRequest,
  CreateSecretResponse,
  DelegateTaskRequest,
  DelegatedTask,
  ForgePrGuideDto,
  ForgePrSummaryDto,
  ForgeReviewRequest,
  ForgeReviewResponse,
  KnowledgeDirectiveDto,
  KnowledgeScanRequest,
  KnowledgeScanResultDto,
  MessageMode,
  MissionSummaryDto,
  PauseAllAgentsResponse,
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
  UpdateAgentRequest,
} from '../types/protocol';
import { apiUrl, ensureRuntimeConfig, type ApiRuntimeConfig } from './runtime-config';
import { isTauriRuntime } from './tauri';

export { websocketUrl } from './runtime-config';

export class ApiError extends Error {
  constructor(
    message: string,
    /** HTTP status, or `0` when the daemon could not be reached at all. */
    public readonly status: number,
  ) {
    super(message);
    this.name = 'ApiError';
  }

  get unauthorized(): boolean {
    return this.status === 401 || this.status === 403;
  }
}

export function isUnauthorizedError(error: unknown): boolean {
  return error instanceof ApiError && error.unauthorized;
}

const MAX_ERROR_LENGTH = 400;

function readErrorMessage(body: string, status: number, statusText: string): string {
  let message = body;
  try {
    const parsed = JSON.parse(body) as { message?: unknown; error?: unknown };
    const candidate = typeof parsed.message === 'string' ? parsed.message : parsed.error;
    if (typeof candidate === 'string') message = candidate === 'not_found' ? 'Not found on this daemon' : candidate;
  } catch {
    // Plain-text error bodies are used as they are.
  }
  if (/^\s*<(!doctype|html)/i.test(message)) message = `The daemon returned an HTML error page (HTTP ${status})`;
  return (message.trim() || statusText || `Request failed (HTTP ${status})`).slice(0, MAX_ERROR_LENGTH);
}

async function send(path: string, config: ApiRuntimeConfig, init?: RequestInit): Promise<Response> {
  const headers: Record<string, string> = {
    'content-type': 'application/json',
    ...((init?.headers as Record<string, string> | undefined) ?? {}),
  };
  if (config.token) headers.authorization = `Bearer ${config.token}`;
  try {
    return await fetch(apiUrl(path, config), { ...init, headers, credentials: 'same-origin' });
  } catch {
    throw new ApiError('Cannot reach the OpenSUI daemon', 0);
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  let config = await ensureRuntimeConfig();
  let response = await send(path, config, init);
  if (response.status === 401 && isTauriRuntime()) {
    // The desktop daemon may have written or rotated its token since we last asked.
    const refreshed = await ensureRuntimeConfig(true);
    if (refreshed.token && refreshed.token !== config.token) {
      config = refreshed;
      response = await send(path, config, init);
    }
  }
  if (!response.ok) {
    const body = await response.text().catch(() => '');
    throw new ApiError(readErrorMessage(body, response.status, response.statusText), response.status);
  }
  const body = await response.text();
  if (!body) return undefined as T;
  try {
    return JSON.parse(body) as T;
  } catch {
    throw new ApiError('The daemon replied with something that is not JSON. Is it up to date?', response.status);
  }
}

function post<T>(path: string, body?: unknown): Promise<T> {
  return request<T>(path, { method: 'POST', body: JSON.stringify(body ?? {}) });
}

function patch<T>(path: string, body: unknown): Promise<T> {
  return request<T>(path, { method: 'PATCH', body: JSON.stringify(body) });
}

function encodeId(id: string): string {
  return encodeURIComponent(id);
}

function scrubSecret(message: string, secret: string): string {
  if (!secret || !message.includes(secret)) return message;
  // Cutting a very short value out of a sentence would reveal it by the shape of the gaps.
  return secret.length < 4 ? 'The daemon rejected the secret' : message.split(secret).join('[redacted]');
}

export const api = {
  health: () => request<{ status: string; service: string; version: string; auth_required?: boolean }>('/health'),
  listProviders: () => request<ProviderCapability[]>('/api/providers'),

  listAgents: () => request<Agent[]>('/api/agents'),
  createAgent: (body: CreateAgentRequest) => post<Agent>('/api/agents', body),
  updateAgent: (agentId: string, body: UpdateAgentRequest) => patch<Agent>(`/api/agents/${encodeId(agentId)}`, body),
  pauseAllAgents: () => post<PauseAllAgentsResponse>('/api/agents/pause-all'),

  listThreads: () => request<Thread[]>('/api/threads'),
  createThread: (body: { agent_id: string; title: string; repo_path: string | null; parent_thread_id?: string }) =>
    post<Thread>('/api/threads', body),
  forkThread: (threadId: string, body: { title?: string }) => post<Thread>(`/api/threads/${encodeId(threadId)}/fork`, body),
  listMessages: (threadId: string) => request<ThreadMessage[]>(`/api/threads/${encodeId(threadId)}/messages`),
  /** Replies with the agent's message, or with a queue receipt (see `isQueuedReply`). */
  sendMessage: (threadId: string, content: string, mode: MessageMode) =>
    post<ThreadMessage | { queued: true; mailbox_id?: string }>(`/api/threads/${encodeId(threadId)}/messages`, {
      content,
      mode,
      // Older daemons ignore `mode`; this keeps "restart" meaning a clean provider context there too.
      fresh_context: mode === 'restart',
    }),
  compactThread: (threadId: string) =>
    post<{ estimated_tokens: number; included_messages: number; omitted_messages: number }>(
      `/api/threads/${encodeId(threadId)}/compact`,
    ),

  delegateTask: (threadId: string, body: DelegateTaskRequest) =>
    post<DelegatedTask>(`/api/threads/${encodeId(threadId)}/delegate`, body),
  listDelegations: (threadId: string) => request<DelegatedTask[]>(`/api/threads/${encodeId(threadId)}/delegations`),
  cancelDelegation: (taskId: string, reason?: string) =>
    post<unknown>(`/api/delegations/${encodeId(taskId)}/cancel`, reason ? { reason } : {}),
  listCheckpoints: (threadId: string) => request<TurnCheckpoint[]>(`/api/threads/${encodeId(threadId)}/checkpoints`),

  listAttention: () => request<AttentionItem[]>('/api/attention'),
  resolveAttention: (attentionId: string, payload: unknown) =>
    post<{ resolved: boolean; attention_id: string }>(`/api/attention/${encodeId(attentionId)}/resolve`, payload),

  /** Hands a raw secret to the daemon vault. Errors are scrubbed in case a server ever echoes it. */
  createSecret: async (body: CreateSecretRequest): Promise<CreateSecretResponse> => {
    let reply: CreateSecretResponse;
    try {
      reply = await post<CreateSecretResponse>('/api/secrets', body);
    } catch (error) {
      const message = error instanceof Error ? error.message : 'Secret submission failed';
      const status = error instanceof ApiError ? error.status : 0;
      throw new ApiError(scrubSecret(message, body.value), status);
    }
    if (!reply?.secret_ref) throw new ApiError('The daemon did not return a vault reference', 502);
    return reply;
  },

  /** Pause and resume reply with a full DTO; run replies through `normalizeMissionSummary`. */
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
  reviewForgePr: (prId: string, body: ForgeReviewRequest) =>
    post<ForgeReviewResponse>(`/api/forge/prs/${encodeId(prId)}/review`, body),

  getSandboxCapabilities: () => request<SandboxCapabilitiesDto>('/api/sandbox/capabilities'),

  pairConnectDevice: (body: ConnectPairRequest) => post<ConnectPairingSessionDto>('/api/connect/pair', body),
  completePairing: (body: ConnectPairCompleteRequest) =>
    post<ConnectPairCompleteResponse>('/api/connect/pair/complete', body),
  listConnectDevices: () => request<ConnectDeviceDto[]>('/api/connect/devices'),
  revokeConnectDevice: (deviceId: string) =>
    post<ConnectRevokeDeviceResponse>(`/api/connect/devices/${encodeId(deviceId)}/revoke`),
};
