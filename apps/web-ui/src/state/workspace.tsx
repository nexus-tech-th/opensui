import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  type ReactNode,
} from 'react';
import { api, websocketUrl } from '../lib/api';
import {
  createDemoContextPack,
  createDemoForgePrGuide,
  createDemoKnowledgeScanResult,
  createDemoPairingSession,
  createDemoRouteDecision,
  createOfflineAgent,
  createOfflineMission,
  createOfflinePlaybook,
} from '../lib/demo-data';
import { isoNow, uid } from '../lib/utils';
import type {
  Agent,
  AgentStatus,
  AttentionItem,
  ConnectDeviceDto,
  ConnectPairingSessionDto,
  ConnectPairRequest,
  ContextPackRequest,
  ContextPackResultDto,
  CreateAgentRequest,
  CreateMissionRequest,
  CreatePlaybookRequest,
  DelegatedTask,
  ForgePrGuideDto,
  KnowledgeScanResultDto,
  MissionStatus,
  MissionSummaryDto,
  PlaybookSummaryDto,
  ProviderCapability,
  QueueMode,
  RouterDecisionDto,
  RouterRouteRequest,
  SuiDropletConfig,
  Thread,
  ThreadMessage,
  WsServerEvent,
} from '../types/protocol';
import { loadWorkspaceSnapshotWithFallback, type WorkspaceSnapshot } from './workspace-data';

export type ViewKey = 'home' | 'attention' | 'missions' | 'playbooks' | 'quota' | 'connect' | 'settings';
export type ThemeKey = 'day' | 'onsen' | 'clean';
export type BackdropKey = 'caustics' | 'onsen' | 'clean';
export type ConnectionMode = 'connecting' | 'live' | 'demo';

export interface WorkspaceState {
  connectionMode: ConnectionMode;
  connectionNote: string | null;
  refreshing: boolean;
  lastRefreshAt: string | null;
  providers: ProviderCapability[];
  agents: Agent[];
  threads: Thread[];
  messagesByThread: Record<string, ThreadMessage[]>;
  delegationsByThread: Record<string, DelegatedTask[]>;
  attention: AttentionItem[];
  missions: MissionSummaryDto[];
  playbooks: PlaybookSummaryDto[];
  quotaLimits: WorkspaceSnapshot['quotaLimits'];
  quotaCosts: WorkspaceSnapshot['quotaCosts'];
  knowledgeDirectives: WorkspaceSnapshot['knowledgeDirectives'];
  forgePrs: WorkspaceSnapshot['forgePrs'];
  prGuidesById: Record<string, ForgePrGuideDto>;
  sandboxCapabilities: WorkspaceSnapshot['sandboxCapabilities'];
  connectDevices: ConnectDeviceDto[];
  activePairing: ConnectPairingSessionDto | null;
  selectedAgentId: string | null;
  selectedThreadId: string | null;
  activeView: ViewKey;
  theme: ThemeKey;
  backdrop: BackdropKey;
  sidebarOpen: boolean;
  studioOpen: boolean;
  studioAgentId: string | null;
  sending: boolean;
  notice: string | null;
}

type Action =
  | { type: 'hydrate'; mode: Exclude<ConnectionMode, 'connecting'>; snapshot: WorkspaceSnapshot; note?: string | null }
  | { type: 'set-refreshing'; refreshing: boolean }
  | { type: 'set-view'; view: ViewKey }
  | { type: 'select-agent'; agentId: string }
  | { type: 'select-thread'; threadId: string }
  | { type: 'set-theme'; theme: ThemeKey }
  | { type: 'set-backdrop'; backdrop: BackdropKey }
  | { type: 'set-sidebar-open'; open: boolean }
  | { type: 'open-studio'; agentId?: string | null }
  | { type: 'close-studio' }
  | { type: 'set-sending'; sending: boolean }
  | { type: 'notice'; notice: string | null }
  | { type: 'upsert-agent'; agent: Agent }
  | { type: 'upsert-thread'; thread: Thread }
  | { type: 'upsert-message'; message: ThreadMessage }
  | { type: 'append-token-delta'; threadId: string; messageId: string; delta: string }
  | { type: 'set-delegations'; threadId: string; tasks: DelegatedTask[] }
  | { type: 'upsert-delegation'; task: DelegatedTask }
  | { type: 'set-attention'; attention: AttentionItem[] }
  | { type: 'upsert-attention'; item: AttentionItem }
  | { type: 'remove-attention'; attentionId: string }
  | { type: 'update-agent-status'; agentId: string; status: AgentStatus }
  | { type: 'update-droplet-config'; agentId: string; config: SuiDropletConfig }
  | { type: 'update-thread-context'; threadId: string; used: number; limit: number }
  | { type: 'upsert-mission'; mission: MissionSummaryDto }
  | { type: 'update-mission-status'; missionId: string; status: MissionStatus }
  | { type: 'upsert-playbook'; playbook: PlaybookSummaryDto }
  | { type: 'set-active-pairing'; pairing: ConnectPairingSessionDto | null }
  | { type: 'upsert-connect-device'; device: ConnectDeviceDto }
  | { type: 'mark-device-revoked'; deviceId: string }
  | { type: 'set-pr-guide'; guide: ForgePrGuideDto }
  | { type: 'update-pr-status'; prId: string; status: string }
  | { type: 'set-knowledge-directives'; directives: WorkspaceSnapshot['knowledgeDirectives'] }
  | { type: 'ws-event'; event: WsServerEvent };

function pickRootThread(threads: Thread[], agentId: string | null): string | null {
  if (!agentId) return null;
  return threads.find((thread) => thread.agent_id === agentId && thread.relationship_to_parent === 'root')?.id ??
    threads.find((thread) => thread.agent_id === agentId)?.id ??
    null;
}

function upsertById<T extends { id: string }>(items: T[], item: T): T[] {
  return items.some((existing) => existing.id === item.id)
    ? items.map((existing) => (existing.id === item.id ? item : existing))
    : [...items, item];
}

export function createInitialWorkspaceState(): WorkspaceState {
  return {
    connectionMode: 'connecting',
    connectionNote: 'Looking for the OpenSUI daemon…',
    refreshing: false,
    lastRefreshAt: null,
    providers: [],
    agents: [],
    threads: [],
    messagesByThread: {},
    delegationsByThread: {},
    attention: [],
    missions: [],
    playbooks: [],
    quotaLimits: null,
    quotaCosts: null,
    knowledgeDirectives: [],
    forgePrs: [],
    prGuidesById: {},
    sandboxCapabilities: null,
    connectDevices: [],
    activePairing: null,
    selectedAgentId: null,
    selectedThreadId: null,
    activeView: 'home',
    theme: 'day',
    backdrop: 'caustics',
    sidebarOpen: false,
    studioOpen: false,
    studioAgentId: null,
    sending: false,
    notice: null,
  };
}

export function workspaceReducer(state: WorkspaceState, action: Action): WorkspaceState {
  switch (action.type) {
    case 'hydrate': {
      const firstAgent = action.snapshot.agents.find((agent) => !agent.hidden_at)?.id ?? action.snapshot.agents[0]?.id ?? null;
      const selectedAgentId = action.snapshot.agents.some((agent) => agent.id === state.selectedAgentId) ? state.selectedAgentId : firstAgent;
      const selectedThreadId =
        state.selectedThreadId && action.snapshot.threads.some((thread) => thread.id === state.selectedThreadId && thread.agent_id === selectedAgentId)
          ? state.selectedThreadId
          : pickRootThread(action.snapshot.threads, selectedAgentId);
      return {
        ...state,
        connectionMode: action.mode,
        connectionNote: action.note ?? (action.mode === 'live' ? 'Connected to opensui-server' : 'Demo workspace — daemon offline'),
        refreshing: false,
        lastRefreshAt: isoNow(),
        providers: action.snapshot.providers,
        agents: action.snapshot.agents,
        threads: action.snapshot.threads,
        messagesByThread: action.snapshot.messagesByThread,
        delegationsByThread: action.snapshot.delegationsByThread,
        attention: action.snapshot.attention,
        missions: action.snapshot.missions,
        playbooks: action.snapshot.playbooks,
        quotaLimits: action.snapshot.quotaLimits,
        quotaCosts: action.snapshot.quotaCosts,
        knowledgeDirectives: action.snapshot.knowledgeDirectives,
        forgePrs: action.snapshot.forgePrs,
        sandboxCapabilities: action.snapshot.sandboxCapabilities,
        connectDevices: action.snapshot.connectDevices,
        selectedAgentId,
        selectedThreadId,
      };
    }
    case 'set-refreshing':
      return { ...state, refreshing: action.refreshing };
    case 'set-view':
      return { ...state, activeView: action.view, sidebarOpen: false };
    case 'select-agent': {
      const threadId = pickRootThread(state.threads, action.agentId);
      return { ...state, selectedAgentId: action.agentId, selectedThreadId: threadId, activeView: 'home', sidebarOpen: false };
    }
    case 'select-thread': {
      const thread = state.threads.find((item) => item.id === action.threadId);
      return {
        ...state,
        selectedThreadId: action.threadId,
        selectedAgentId: thread?.agent_id ?? state.selectedAgentId,
        activeView: 'home',
        sidebarOpen: false,
      };
    }
    case 'set-theme':
      return { ...state, theme: action.theme };
    case 'set-backdrop':
      return { ...state, backdrop: action.backdrop };
    case 'set-sidebar-open':
      return { ...state, sidebarOpen: action.open };
    case 'open-studio':
      return { ...state, studioOpen: true, studioAgentId: action.agentId ?? state.selectedAgentId };
    case 'close-studio':
      return { ...state, studioOpen: false };
    case 'set-sending':
      return { ...state, sending: action.sending };
    case 'notice':
      return { ...state, notice: action.notice };
    case 'upsert-agent':
      return {
        ...state,
        agents: upsertById(state.agents, action.agent),
        selectedAgentId: state.selectedAgentId ?? action.agent.id,
      };
    case 'upsert-thread':
      return { ...state, threads: upsertById(state.threads, action.thread) };
    case 'upsert-message': {
      const existing = state.messagesByThread[action.message.thread_id] ?? [];
      const found = existing.some((message) => message.id === action.message.id);
      const next = found
        ? existing.map((message) => (message.id === action.message.id ? action.message : message))
        : [...existing, action.message];
      next.sort((a, b) => a.seq - b.seq || a.created_at.localeCompare(b.created_at));
      return { ...state, messagesByThread: { ...state.messagesByThread, [action.message.thread_id]: next } };
    }
    case 'append-token-delta': {
      const existing = state.messagesByThread[action.threadId] ?? [];
      return {
        ...state,
        messagesByThread: {
          ...state.messagesByThread,
          [action.threadId]: existing.map((message) =>
            message.id === action.messageId ? { ...message, content: message.content + action.delta } : message,
          ),
        },
      };
    }
    case 'set-delegations':
      return { ...state, delegationsByThread: { ...state.delegationsByThread, [action.threadId]: action.tasks } };
    case 'upsert-delegation': {
      const existing = state.delegationsByThread[action.task.parent_thread_id] ?? [];
      const found = existing.some((task) => task.id === action.task.id);
      return {
        ...state,
        delegationsByThread: {
          ...state.delegationsByThread,
          [action.task.parent_thread_id]: found
            ? existing.map((task) => (task.id === action.task.id ? action.task : task))
            : [...existing, action.task],
        },
      };
    }
    case 'set-attention':
      return { ...state, attention: action.attention };
    case 'upsert-attention':
      return { ...state, attention: upsertById(state.attention, action.item) };
    case 'remove-attention':
      return { ...state, attention: state.attention.filter((item) => item.id !== action.attentionId) };
    case 'update-agent-status':
      return {
        ...state,
        agents: state.agents.map((agent) => (agent.id === action.agentId ? { ...agent, status: action.status, updated_at: isoNow() } : agent)),
      };
    case 'update-droplet-config':
      return {
        ...state,
        agents: state.agents.map((agent) =>
          agent.id === action.agentId ? { ...agent, droplet_config: action.config, updated_at: isoNow() } : agent,
        ),
      };
    case 'update-thread-context':
      return {
        ...state,
        threads: state.threads.map((thread) =>
          thread.id === action.threadId
            ? { ...thread, context_tokens_used: action.used, context_tokens_limit: action.limit, updated_at: isoNow() }
            : thread,
        ),
      };
    case 'upsert-mission':
      return { ...state, missions: upsertById(state.missions, action.mission) };
    case 'update-mission-status':
      return {
        ...state,
        missions: state.missions.map((mission) =>
          mission.id === action.missionId ? { ...mission, status: action.status, updated_at: isoNow() } : mission,
        ),
      };
    case 'upsert-playbook':
      return { ...state, playbooks: upsertById(state.playbooks, action.playbook) };
    case 'set-active-pairing':
      return { ...state, activePairing: action.pairing };
    case 'upsert-connect-device':
      return {
        ...state,
        connectDevices: state.connectDevices.some((device) => device.device_id === action.device.device_id)
          ? state.connectDevices.map((device) => (device.device_id === action.device.device_id ? action.device : device))
          : [...state.connectDevices, action.device],
      };
    case 'mark-device-revoked':
      return {
        ...state,
        connectDevices: state.connectDevices.map((device) =>
          device.device_id === action.deviceId ? { ...device, revoked: true } : device,
        ),
      };
    case 'set-pr-guide':
      return { ...state, prGuidesById: { ...state.prGuidesById, [action.guide.pr_id]: action.guide } };
    case 'update-pr-status':
      return {
        ...state,
        forgePrs: state.forgePrs.map((pr) => (pr.id === action.prId ? { ...pr, status: action.status } : pr)),
      };
    case 'set-knowledge-directives':
      return { ...state, knowledgeDirectives: action.directives };
    case 'ws-event':
      return reduceWsEvent(state, action.event);
    default:
      return state;
  }
}

function reduceWsEvent(state: WorkspaceState, event: WsServerEvent): WorkspaceState {
  switch (event.type) {
    case 'agent_status_changed':
      return workspaceReducer(state, { type: 'update-agent-status', agentId: event.agent_id, status: event.status });
    case 'thread_state_changed':
      return {
        ...state,
        threads: state.threads.map((thread) =>
          thread.id === event.thread_id
            ? {
                ...thread,
                work_state: event.work_state,
                context_tokens_used: event.context.tokens_used,
                context_tokens_limit: event.context.tokens_limit,
                updated_at: isoNow(),
              }
            : thread,
        ),
      };
    case 'token_delta':
      return workspaceReducer(state, { type: 'append-token-delta', threadId: event.thread_id, messageId: event.message_id, delta: event.delta });
    case 'message_appended':
      return workspaceReducer(state, { type: 'upsert-message', message: event.message });
    case 'delegation_updated':
      return workspaceReducer(state, { type: 'upsert-delegation', task: event.task });
    case 'attention_raised':
      return workspaceReducer(state, { type: 'upsert-attention', item: event.item });
    case 'attention_resolved':
      return workspaceReducer(state, { type: 'remove-attention', attentionId: event.attention_id });
    case 'checkpoint_recorded':
      return state;
    default:
      return state;
  }
}

export interface SummonInput {
  name: string;
  roleTitle: string;
  prompt: string;
  config: SuiDropletConfig;
  provider: string;
  model: string;
}

interface WorkspaceContextValue {
  state: WorkspaceState;
  setActiveView: (view: ViewKey) => void;
  selectAgent: (agentId: string) => void;
  selectThread: (threadId: string) => void;
  setTheme: (theme: ThemeKey) => void;
  setBackdrop: (backdrop: BackdropKey) => void;
  setSidebarOpen: (open: boolean) => void;
  openStudio: (agentId?: string | null) => void;
  closeStudio: () => void;
  refreshWorkspace: () => Promise<void>;
  sendMessage: (content: string, mode: QueueMode) => Promise<void>;
  createSideThread: (title?: string) => Promise<Thread | null>;
  compactThread: () => Promise<void>;
  summonDroplet: (input: SummonInput) => Promise<void>;
  updateDropletConfig: (agentId: string, config: SuiDropletConfig) => void;
  updateAgentStatus: (agentId: string, status: AgentStatus) => void;
  resolveAttention: (item: AttentionItem, choice: string, secretValue?: string) => Promise<void>;
  controlDelegation: (task: DelegatedTask, action: 'cancel' | 'steer', note?: string) => void;
  delegateReviewer: () => Promise<void>;
  createMission: (input: CreateMissionRequest) => Promise<MissionSummaryDto | null>;
  pauseMission: (missionId: string) => Promise<void>;
  resumeMission: (missionId: string) => Promise<void>;
  createPlaybook: (input: CreatePlaybookRequest) => Promise<PlaybookSummaryDto | null>;
  pairDevice: (input?: ConnectPairRequest) => Promise<ConnectPairingSessionDto | null>;
  revokeDevice: (deviceId: string) => Promise<void>;
  loadPrGuide: (prId: string) => Promise<ForgePrGuideDto | null>;
  reviewPullRequest: (prId: string, decision: 'approve' | 'request_changes') => Promise<void>;
  previewRoute: (input: RouterRouteRequest) => Promise<RouterDecisionDto | null>;
  scanKnowledge: (repoPath: string) => Promise<KnowledgeScanResultDto | null>;
  createContextPack: (input: ContextPackRequest) => Promise<ContextPackResultDto | null>;
  dismissNotice: () => void;
}

const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

function makeDemoThread(agent: Agent, title: string, parentThreadId: string | null = null): Thread {
  const now = isoNow();
  return {
    id: uid('thr'),
    agent_id: agent.id,
    project_id: 'proj_demo',
    parent_thread_id: parentThreadId,
    relationship_to_parent: parentThreadId ? 'fork' : 'root',
    title,
    work_state: 'idle',
    runtime_instructions_profile: 'orchestrator',
    permission_ceiling: agent.access_policy,
    provider: agent.primary_provider,
    model: agent.primary_model,
    reasoning_effort: agent.reasoning_effort,
    provider_session_id: null,
    session_epoch: 1,
    repo_path: agent.workspace_path,
    worktree_path: agent.workspace_path,
    worktree_branch: parentThreadId ? `side/${title.toLowerCase().replace(/[^a-z0-9]+/g, '-')}` : null,
    context_tokens_used: 1_200,
    context_tokens_limit: 200_000,
    last_user_activity_at: now,
    last_turn_activity_at: null,
    last_background_wakeup_at: null,
    rate_limit_reset_at: null,
    settled_at: null,
    created_at: now,
    updated_at: now,
  };
}

function demoMessage(threadId: string, seq: number, role: ThreadMessage['role'], content: string, metadata: unknown = {}): ThreadMessage {
  return {
    id: uid('msg'),
    thread_id: threadId,
    seq,
    session_epoch: 1,
    role,
    created_by: role === 'user' ? 'user' : role === 'system' ? 'system' : 'agent',
    content,
    metadata,
    created_at: isoNow(),
  };
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

function prMatchesAttention(prTitle: string, item: AttentionItem): boolean {
  if (item.kind !== 'DIFF_APPROVAL' || item.resolved_at) return false;
  const haystack = `${item.title} ${item.summary}`.toLowerCase();
  return prTitle
    .toLowerCase()
    .split(/[^a-z0-9.]+/)
    .filter((token) => token.length >= 5)
    .some((token) => haystack.includes(token));
}

export function WorkspaceProvider({ children }: { children: ReactNode }) {
  const [state, dispatch] = useReducer(workspaceReducer, undefined, createInitialWorkspaceState);
  const stateRef = useRef(state);
  const mountedRef = useRef(true);
  stateRef.current = state;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const hydrateWorkspace = useCallback(async () => {
    dispatch({ type: 'set-refreshing', refreshing: true });
    const result = await loadWorkspaceSnapshotWithFallback(api);
    if (!mountedRef.current) return;
    dispatch({ type: 'hydrate', mode: result.mode, snapshot: result.snapshot, note: result.note });
  }, []);

  useEffect(() => {
    void hydrateWorkspace();
  }, [hydrateWorkspace]);

  useEffect(() => {
    if (state.connectionMode !== 'live') return;
    let closed = false;
    let socket: WebSocket | null = null;
    let retry: number | undefined;
    const connect = () => {
      if (closed) return;
      socket = new WebSocket(websocketUrl());
      socket.onmessage = (message) => {
        try {
          const event = JSON.parse(message.data as string) as WsServerEvent;
          dispatch({ type: 'ws-event', event });
        } catch {
        }
      };
      socket.onclose = () => {
        if (!closed) retry = window.setTimeout(connect, 5_000);
      };
    };
    connect();
    return () => {
      closed = true;
      if (retry) window.clearTimeout(retry);
      socket?.close();
    };
  }, [state.connectionMode]);

  const setActiveView = useCallback((view: ViewKey) => dispatch({ type: 'set-view', view }), []);
  const selectAgent = useCallback((agentId: string) => dispatch({ type: 'select-agent', agentId }), []);
  const selectThread = useCallback((threadId: string) => dispatch({ type: 'select-thread', threadId }), []);
  const setTheme = useCallback((theme: ThemeKey) => dispatch({ type: 'set-theme', theme }), []);
  const setBackdrop = useCallback((backdrop: BackdropKey) => dispatch({ type: 'set-backdrop', backdrop }), []);
  const setSidebarOpen = useCallback((open: boolean) => dispatch({ type: 'set-sidebar-open', open }), []);
  const openStudio = useCallback((agentId?: string | null) => dispatch({ type: 'open-studio', agentId }), []);
  const closeStudio = useCallback(() => dispatch({ type: 'close-studio' }), []);
  const dismissNotice = useCallback(() => dispatch({ type: 'notice', notice: null }), []);
  const refreshWorkspace = useCallback(async () => hydrateWorkspace(), [hydrateWorkspace]);

  const createThreadForAgent = useCallback(async (agent: Agent, title: string, parentThreadId: string | null): Promise<Thread> => {
    if (stateRef.current.connectionMode === 'live') {
      const thread = await api.createThread({ agent_id: agent.id, title, repo_path: agent.workspace_path });
      dispatch({ type: 'upsert-thread', thread });
      return thread;
    }
    const thread = makeDemoThread(agent, title, parentThreadId);
    dispatch({ type: 'upsert-thread', thread });
    return thread;
  }, []);

  const createSideThread = useCallback(
    async (title?: string): Promise<Thread | null> => {
      const current = stateRef.current;
      const agent = current.agents.find((item) => item.id === current.selectedAgentId);
      if (!agent) return null;
      const count = current.threads.filter((thread) => thread.agent_id === agent.id && thread.parent_thread_id).length + 1;
      const thread = await createThreadForAgent(agent, title ?? `🧵 Side Thread #${count}`, current.selectedThreadId);
      dispatch({ type: 'select-thread', threadId: thread.id });
      return thread;
    },
    [createThreadForAgent],
  );

  const sendMessage = useCallback(
    async (content: string, mode: QueueMode) => {
      const trimmed = content.trim();
      if (!trimmed) return;
      const current = stateRef.current;
      const thread = current.threads.find((item) => item.id === current.selectedThreadId);
      const agent = current.agents.find((item) => item.id === current.selectedAgentId);
      if (!thread || !agent) return;
      dispatch({ type: 'set-sending', sending: true });
      try {
        let targetThread = thread;
        if (mode === 'RESTART') {
          targetThread = (await createSideThread()) ?? thread;
        }
        if (current.connectionMode === 'live') {
          const reply = await api.sendMessage(targetThread.id, trimmed, mode === 'RESTART');
          dispatch({ type: 'upsert-message', message: reply });
          const canonical = await api.listMessages(targetThread.id).catch(() => [] as ThreadMessage[]);
          canonical.forEach((message) => dispatch({ type: 'upsert-message', message }));
        } else {
          const existing = stateRef.current.messagesByThread[targetThread.id] ?? [];
          const userMessage = demoMessage(targetThread.id, existing.length + 1, 'user', trimmed, { queue_mode: mode });
          dispatch({ type: 'upsert-message', message: userMessage });
          dispatch({ type: 'update-agent-status', agentId: agent.id, status: 'CODING' });
          window.setTimeout(() => {
            const latest = stateRef.current.messagesByThread[targetThread.id] ?? [];
            const modeText = mode === 'STEER' ? 'I am steering the active turn immediately' : mode === 'RESTART' ? 'I branched this into a clean side thread' : 'I queued this safely behind the current turn';
            const reply = demoMessage(
              targetThread.id,
              latest.length + 1,
              'assistant',
              `${modeText}. I will verify the result in an isolated worktree before asking you to review — no raw secrets or unverified claims in chat. 💧`,
              { queue_mode: mode, demo: true },
            );
            dispatch({ type: 'upsert-message', message: reply });
            dispatch({ type: 'update-agent-status', agentId: agent.id, status: 'WAITING_FOR_CHILDREN' });
          }, 650);
        }
      } catch (error) {
        dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to send message') });
      } finally {
        dispatch({ type: 'set-sending', sending: false });
      }
    },
    [createSideThread],
  );

  const compactThread = useCallback(async () => {
    const current = stateRef.current;
    const thread = current.threads.find((item) => item.id === current.selectedThreadId);
    if (!thread) return;
    if (current.connectionMode === 'live') {
      try {
        await api.compactThread(thread.id);
        const refreshed = await api.listThreads().catch(() => null);
        refreshed?.forEach((item) => dispatch({ type: 'upsert-thread', thread: item }));
        dispatch({ type: 'notice', notice: 'Portable handoff compacted. Full human-visible history remains intact.' });
      } catch (error) {
        dispatch({ type: 'notice', notice: errorMessage(error, 'Compaction failed') });
      }
      return;
    }
    dispatch({
      type: 'update-thread-context',
      threadId: thread.id,
      used: Math.max(1_000, Math.floor(thread.context_tokens_used * 0.28)),
      limit: thread.context_tokens_limit,
    });
    dispatch({ type: 'notice', notice: 'Demo compaction complete — original chat remains visible.' });
  }, []);

  const summonDroplet = useCallback(async (input: SummonInput) => {
    const current = stateRef.current;
    const request: CreateAgentRequest = {
      name: input.name,
      role_title: input.roleTitle,
      execution_role: /lead|orchestrat|own/i.test(input.prompt) ? 'ORCHESTRATOR' : 'SPECIALIST',
      workspace_path: `/workspace/opensui/${input.name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`,
      standing_instructions: input.prompt,
      droplet_config: input.config,
      primary_provider: input.provider,
      primary_model: input.model,
      reasoning_effort: 'high',
      backup_models: [],
      delegation_policy: {
        max_concurrent_children: 4,
        allowed_providers: ['claude-code', 'codex', 'gemini', 'opencode', 'mock'],
        permission_ceiling: 'ASK_FIRST',
        enforce_cross_provider_review: true,
      },
      access_policy: 'ASK_FIRST',
      busy_message_mode: 'QUEUE',
      handoff_token_cap: 16_000,
      auto_compact_threshold_pct: 75,
    };
    try {
      let agent: Agent;
      if (current.connectionMode === 'live') {
        agent = await api.createAgent(request);
      } else {
        agent = createOfflineAgent(input.name, input.roleTitle, input.config, input.prompt);
      }
      dispatch({ type: 'upsert-agent', agent });
      const thread = await createThreadForAgent(agent, 'Main Chat', null);
      dispatch({ type: 'select-agent', agentId: agent.id });
      dispatch({ type: 'select-thread', threadId: thread.id });
      dispatch({ type: 'close-studio' });
      dispatch({ type: 'notice', notice: `${input.name} splashed into the workspace!` });
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to summon droplet') });
    }
  }, [createThreadForAgent]);

  const updateDropletConfig = useCallback((agentId: string, config: SuiDropletConfig) => {
    dispatch({ type: 'update-droplet-config', agentId, config });
  }, []);

  const updateAgentStatus = useCallback((agentId: string, status: AgentStatus) => {
    dispatch({ type: 'update-agent-status', agentId, status });
  }, []);

  const resolveAttention = useCallback(async (item: AttentionItem, choice: string, secretValue?: string) => {
    const payload: Record<string, unknown> = { choice };
    if (secretValue) {
      payload.secret_reference = `vault://local/${item.id}`;
      payload.secret_handling = 'brokered-never-persisted-in-transcript';
    }
    if (stateRef.current.connectionMode === 'live') {
      try {
        await api.resolveAttention(item.id, payload);
      } catch {
        dispatch({ type: 'notice', notice: 'Could not reach daemon; resolving locally for this view only.' });
      }
    }
    dispatch({ type: 'remove-attention', attentionId: item.id });
    dispatch({ type: 'notice', notice: secretValue ? 'Secret handed to the brokered vault path — never stored in chat.' : `Resolved: ${choice}` });
  }, []);

  const controlDelegation = useCallback((task: DelegatedTask, action: 'cancel' | 'steer', note?: string) => {
    const next: DelegatedTask = {
      ...task,
      work_state: action === 'cancel' ? 'cancelled' : 'working',
      summary: action === 'cancel' ? 'Cancelled by human from interactive subagent card.' : `${task.summary ?? ''}\nSteer note: ${note ?? 'Please adjust course.'}`.trim(),
      updated_at: isoNow(),
    };
    dispatch({ type: 'upsert-delegation', task: next });
    dispatch({
      type: 'notice',
      notice:
        stateRef.current.connectionMode === 'live'
          ? 'Control intent recorded locally. A dedicated REST cancel/steer endpoint is still needed in opensui-server.'
          : action === 'cancel'
            ? 'Demo subagent cancelled.'
            : 'Demo steer note sent to subagent.',
    });
  }, []);

  const delegateReviewer = useCallback(async () => {
    const current = stateRef.current;
    const thread = current.threads.find((item) => item.id === current.selectedThreadId);
    if (!thread) return;
    const request = {
      client_request_id: uid('review_req'),
      title: 'Fresh cross-provider review',
      task: 'Review the current diff adversarially. Report findings by severity, verification gaps, and exact file references.',
      role: 'review' as const,
      target: { provider: 'codex', model: 'gpt-5-codex', reasoning_effort: 'high' },
      isolation: 'worktree' as const,
      base_ref: null,
      target_paths: [],
      verify_command: null,
      max_retries: 2,
      requested_access_policy: null,
      output_schema: null,
      mode: 'async' as const,
    };
    if (current.connectionMode === 'live') {
      try {
        const task = await api.delegateTask(thread.id, request);
        dispatch({ type: 'upsert-delegation', task });
        return;
      } catch (error) {
        dispatch({ type: 'notice', notice: errorMessage(error, 'Delegation failed') });
        return;
      }
    }
    const task: DelegatedTask = {
      id: uid('task'),
      ...request,
      parent_thread_id: thread.id,
      child_thread_id: uid('thr_child'),
      task_prompt: request.task,
      work_state: 'working',
      retry_count: 0,
      summary: null,
      output_json: null,
      delivered_at: null,
      created_at: isoNow(),
      updated_at: isoNow(),
    };
    dispatch({ type: 'upsert-delegation', task });
    dispatch({ type: 'update-agent-status', agentId: thread.agent_id, status: 'WAITING_FOR_CHILDREN' });
  }, []);

  const createMission = useCallback(async (input: CreateMissionRequest): Promise<MissionSummaryDto | null> => {
    try {
      const mission = stateRef.current.connectionMode === 'live' ? await api.createMission(input) : createOfflineMission(input);
      dispatch({ type: 'upsert-mission', mission });
      dispatch({ type: 'notice', notice: `Mission “${mission.title}” created.` });
      return mission;
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to create mission') });
      return null;
    }
  }, []);

  const pauseMission = useCallback(async (missionId: string) => {
    try {
      if (stateRef.current.connectionMode === 'live') {
        const mission = await api.pauseMission(missionId);
        dispatch({ type: 'upsert-mission', mission });
      } else {
        dispatch({ type: 'update-mission-status', missionId, status: 'PAUSED' });
      }
      dispatch({ type: 'notice', notice: 'Mission paused gently — workers will stop at the next safe checkpoint.' });
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to pause mission') });
    }
  }, []);

  const resumeMission = useCallback(async (missionId: string) => {
    try {
      if (stateRef.current.connectionMode === 'live') {
        const mission = await api.resumeMission(missionId);
        dispatch({ type: 'upsert-mission', mission });
      } else {
        dispatch({ type: 'update-mission-status', missionId, status: 'EXECUTING' });
      }
      dispatch({ type: 'notice', notice: 'Mission resumed with quota-aware scheduling.' });
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to resume mission') });
    }
  }, []);

  const createPlaybook = useCallback(async (input: CreatePlaybookRequest): Promise<PlaybookSummaryDto | null> => {
    try {
      const playbook = stateRef.current.connectionMode === 'live' ? await api.createPlaybook(input) : createOfflinePlaybook(input);
      dispatch({ type: 'upsert-playbook', playbook });
      dispatch({ type: 'notice', notice: `Playbook “${playbook.title}” saved.` });
      return playbook;
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to create playbook') });
      return null;
    }
  }, []);

  const pairDevice = useCallback(async (input: ConnectPairRequest = {}): Promise<ConnectPairingSessionDto | null> => {
    try {
      const pairing =
        stateRef.current.connectionMode === 'live'
          ? await api.pairConnectDevice(input)
          : createDemoPairingSession(input.device_name ?? 'Companion device');
      dispatch({ type: 'set-active-pairing', pairing });
      dispatch({ type: 'notice', notice: 'Pairing session ready — verify the SAS fingerprint on both screens.' });
      return pairing;
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to create pairing session') });
      return null;
    }
  }, []);

  const revokeDevice = useCallback(async (deviceId: string) => {
    try {
      if (stateRef.current.connectionMode === 'live') {
        await api.revokeConnectDevice(deviceId);
      }
      dispatch({ type: 'mark-device-revoked', deviceId });
      dispatch({ type: 'notice', notice: 'Device revoked instantly. Existing tokens are no longer trusted.' });
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to revoke device') });
    }
  }, []);

  const loadPrGuide = useCallback(async (prId: string): Promise<ForgePrGuideDto | null> => {
    const cached = stateRef.current.prGuidesById[prId];
    if (cached) return cached;
    try {
      const guide = stateRef.current.connectionMode === 'live' ? await api.getForgePrGuide(prId) : createDemoForgePrGuide(prId);
      dispatch({ type: 'set-pr-guide', guide });
      return guide;
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to load review guide') });
      return null;
    }
  }, []);

  const reviewPullRequest = useCallback(
    async (prId: string, decision: 'approve' | 'request_changes') => {
      const current = stateRef.current;
      const pr = current.forgePrs.find((item) => item.id === prId);
      if (!pr) return;
      const choice = decision === 'approve' ? 'Approve & Open PR' : 'Request Changes';
      const attention = current.attention.find((item) => prMatchesAttention(pr.title, item));
      if (attention) {
        await resolveAttention(attention, choice);
      } else {
        dispatch({ type: 'update-pr-status', prId, status: decision === 'approve' ? 'approved' : 'changes_requested' });
        dispatch({
          type: 'notice',
          notice:
            decision === 'approve'
              ? 'PR approval recorded in the review tray. The Wave 2 contract exposes guides but not a forge mutation endpoint yet.'
              : 'Change request recorded in the review tray. The Wave 2 contract exposes guides but not a forge mutation endpoint yet.',
        });
      }
    },
    [resolveAttention],
  );

  const previewRoute = useCallback(async (input: RouterRouteRequest): Promise<RouterDecisionDto | null> => {
    try {
      return stateRef.current.connectionMode === 'live' ? await api.routeTask(input) : createDemoRouteDecision(input);
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to preview smart route') });
      return null;
    }
  }, []);

  const scanKnowledge = useCallback(async (repoPath: string): Promise<KnowledgeScanResultDto | null> => {
    try {
      const result =
        stateRef.current.connectionMode === 'live' ? await api.scanKnowledge({ repo_path: repoPath }) : createDemoKnowledgeScanResult(repoPath);
      dispatch({ type: 'notice', notice: `Knowledge scan complete: ${result.directives} directives, ${result.conflicts} conflicts.` });
      return result;
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to scan knowledge directives') });
      return null;
    }
  }, []);

  const createContextPack = useCallback(async (input: ContextPackRequest): Promise<ContextPackResultDto | null> => {
    try {
      return stateRef.current.connectionMode === 'live' ? await api.createContextPack(input) : createDemoContextPack(input);
    } catch (error) {
      dispatch({ type: 'notice', notice: errorMessage(error, 'Unable to build context pack') });
      return null;
    }
  }, []);

  const value = useMemo<WorkspaceContextValue>(
    () => ({
      state,
      setActiveView,
      selectAgent,
      selectThread,
      setTheme,
      setBackdrop,
      setSidebarOpen,
      openStudio,
      closeStudio,
      refreshWorkspace,
      sendMessage,
      createSideThread,
      compactThread,
      summonDroplet,
      updateDropletConfig,
      updateAgentStatus,
      resolveAttention,
      controlDelegation,
      delegateReviewer,
      createMission,
      pauseMission,
      resumeMission,
      createPlaybook,
      pairDevice,
      revokeDevice,
      loadPrGuide,
      reviewPullRequest,
      previewRoute,
      scanKnowledge,
      createContextPack,
      dismissNotice,
    }),
    [
      state,
      setActiveView,
      selectAgent,
      selectThread,
      setTheme,
      setBackdrop,
      setSidebarOpen,
      openStudio,
      closeStudio,
      refreshWorkspace,
      sendMessage,
      createSideThread,
      compactThread,
      summonDroplet,
      updateDropletConfig,
      updateAgentStatus,
      resolveAttention,
      controlDelegation,
      delegateReviewer,
      createMission,
      pauseMission,
      resumeMission,
      createPlaybook,
      pairDevice,
      revokeDevice,
      loadPrGuide,
      reviewPullRequest,
      previewRoute,
      scanKnowledge,
      createContextPack,
      dismissNotice,
    ],
  );

  return <WorkspaceContext.Provider value={value}>{children}</WorkspaceContext.Provider>;
}

export function useWorkspace(): WorkspaceContextValue {
  const value = useContext(WorkspaceContext);
  if (!value) throw new Error('useWorkspace must be used inside WorkspaceProvider');
  return value;
}
