import type {
  Agent,
  AttentionItem,
  CreateAgentRequest,
  DelegateTaskRequest,
  DelegatedTask,
  ProviderCapability,
  Thread,
  ThreadMessage,
  TurnCheckpoint,
} from '../types/protocol';

class ApiError extends Error {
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

export const api = {
  health: () => request<{ status: string; service: string; version: string }>('/health'),
  listProviders: () => request<ProviderCapability[]>('/api/providers'),
  listAgents: () => request<Agent[]>('/api/agents'),
  createAgent: (body: CreateAgentRequest) =>
    request<Agent>('/api/agents', { method: 'POST', body: JSON.stringify(body) }),
  listThreads: () => request<Thread[]>('/api/threads'),
  createThread: (body: { agent_id: string; title: string; repo_path: string | null }) =>
    request<Thread>('/api/threads', { method: 'POST', body: JSON.stringify(body) }),
  listMessages: (threadId: string) => request<ThreadMessage[]>(`/api/threads/${threadId}/messages`),
  sendMessage: (threadId: string, content: string, freshContext = false) =>
    request<ThreadMessage>(`/api/threads/${threadId}/messages`, {
      method: 'POST',
      body: JSON.stringify({ content, fresh_context: freshContext }),
    }),
  compactThread: (threadId: string) =>
    request<{ estimated_tokens: number; included_messages: number; omitted_messages: number }>(
      `/api/threads/${threadId}/compact`,
      { method: 'POST', body: '{}' },
    ),
  delegateTask: (threadId: string, body: DelegateTaskRequest) =>
    request<DelegatedTask>(`/api/threads/${threadId}/delegate`, { method: 'POST', body: JSON.stringify(body) }),
  listDelegations: (threadId: string) => request<DelegatedTask[]>(`/api/threads/${threadId}/delegations`),
  listCheckpoints: (threadId: string) => request<TurnCheckpoint[]>(`/api/threads/${threadId}/checkpoints`),
  listAttention: () => request<AttentionItem[]>('/api/attention'),
  resolveAttention: (attentionId: string, payload: unknown) =>
    request<{ resolved: boolean; attention_id: string }>(`/api/attention/${attentionId}/resolve`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
};

export function websocketUrl(): string {
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${protocol}//${window.location.host}/ws`;
}
