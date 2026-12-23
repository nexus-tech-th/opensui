import { readChoice, readStringList } from '../lib/prefs';
import { shouldReplaceCachedGuide } from '../lib/pr-guide-head';
import { isoNow } from '../lib/utils';
import { normalizeMissionSummary } from '../lib/wire';
import { parseDevicePairingContext } from '../lib/pairing';
import { AGENT_STATUSES } from '../types/protocol';
import type {
  AcpRegistryCatalogDto,
  Agent,
  AgentStatus,
  AttentionItem,
  ConnectDeviceDto,
  ConnectPairingOutcomeDto,
  PairingPostCommitStage,
  ConnectPairingSessionDto,
  DelegatedTask,
  ForgePrGuideDto,
  OwnerReviewPostingDto,
  HumanTakeoverDto,
  IcsFeedTokenDto,
  MessageMode,
  MissionDagDto,
  MissionSummaryDto,
  NotificationWebhookDto,
  PlaybookSummaryDto,
  ProjectSummary,
  Thread,
  ThreadMessage,
  WikiPageSummaryDto,
  WsServerEvent,
} from '../types/protocol';
import {
  pickRootThread,
  pickSelection,
  type PanelErrors,
  type PanelKey,
  type PanelMutationEpochs,
  type WorkspaceHydrationResult,
  type WorkspaceSnapshot,
} from './workspace-data';

export type ViewKey = 'home' | 'attention' | 'projects' | 'missions' | 'playbooks' | 'rsi' | 'apps' | 'quota' | 'connect' | 'settings';
export const THEMES = ['day', 'onsen', 'clean'] as const;
export type ThemeKey = (typeof THEMES)[number];
export const BACKDROPS = ['caustics', 'onsen', 'clean'] as const;
export type BackdropKey = (typeof BACKDROPS)[number];
export type ConnectionMode = 'connecting' | 'live' | 'demo' | 'locked';
export type LiveSocketState = 'off' | 'connecting' | 'open' | 'reconnecting';
export type ThreadLoadState = 'loading' | 'loaded' | 'error';
export type NoticeTone = 'success' | 'info' | 'error';

export const THEME_PREF_KEY = 'opensui.theme';
export const BACKDROP_PREF_KEY = 'opensui.backdrop';
export const PINNED_PREF_KEY = 'opensui.pinnedAgents';
const MAX_NOTICES = 4;
// Only unlisted IDs need a buffer. Bound both the entry count and key size even
// if a list request hangs while the socket keeps sending arbitrary IDs.
const MAX_PENDING_AGENT_STATUSES = 256;
const MAX_PENDING_AGENT_ID_LENGTH = 256;

interface AgentStatusChange {
  revision: number;
  status: AgentStatus;
}

function emptyAgentReads(lastAgentReadRevision = 0) {
  return {
    lastAgentReadRevision,
    agentStatusRevisions: new Map<string, number>(),
    pendingAgentStatuses: new Map<string, AgentStatusChange>(),
  };
}

function canBufferAgentId(id: string) {
  return typeof id === 'string' && id.length > 0 && id.length <= MAX_PENDING_AGENT_ID_LENGTH;
}

export interface Notice {
  id: number;
  tone: NoticeTone;
  message: string;
}

/** A message that has left the composer but is not yet confirmed by the daemon. */
export interface PendingSend {
  id: string;
  threadId: string;
  content: string;
  mode: MessageMode;
  /** `queued`: the daemon holds it in the mailbox until the agent is free. */
  status: 'sending' | 'queued' | 'failed';
  error?: string;
}

export interface ActivePairingSession {
  offer: ConnectPairingSessionDto;
  /** Device ids from the successful devices read taken immediately before the offer was created. */
  baselineDeviceIds: string[];
  /** Filled only after the exact daemon approval summary is approved and parses successfully. */
  approvedDeviceId: string | null;
  /** Exact attention item whose terminal enrolled outcome approved polling, when known. */
  approvedAttentionId: string | null;
  sessionGeneration: number | null;
  /** Explicit daemon post-commit stage when reported (`enrollment_committed` -> `device_acknowledged` -> `ready`). */
  postCommitStage: PairingPostCommitStage | null;
}

export type PairingEndReason = 'expired' | 'stopped' | 'cancelled' | 'paired' | 'disconnected' | 'failed' | 'rejected';

export interface PairingSessionEnd {
  reason: PairingEndReason;
  endedAt: string;
  expiresAt: string;
  deviceId: string | null;
  sessionId: string;
  /** Terminal enrolled device recovered before its trusted row appeared. */
  enrolledDeviceId: string | null;
  approvedAttentionId: string | null;
  sessionGeneration: number | null;
  postCommitStage: PairingPostCommitStage | null;
}

export function normalizePairingPostCommitStage(value: unknown): PairingPostCommitStage | null {
  if (value === 'enrollment_committed' || value === 'device_acknowledged' || value === 'ready') {
    return value;
  }
  return null;
}

function pairingStageRank(stage: PairingPostCommitStage | null | undefined): number {
  if (stage === 'enrollment_committed') return 1;
  if (stage === 'device_acknowledged') return 2;
  if (stage === 'ready') return 3;
  return 0;
}

function maxPairingStage(
  a: PairingPostCommitStage | null | undefined,
  b: PairingPostCommitStage | null | undefined,
): PairingPostCommitStage | null {
  const normA = normalizePairingPostCommitStage(a);
  const normB = normalizePairingPostCommitStage(b);
  return pairingStageRank(normA) >= pairingStageRank(normB) ? normA : normB;
}

export interface StudioPrefill {
  workspacePath?: string | null;
  projectId?: string | null;
}

export interface WorkspaceState {
  connectionMode: ConnectionMode;
  connectionNote: string | null;
  /** Once live, a later outage must never swap real data for demo data. */
  everLive: boolean;
  daemonReachable: boolean;
  liveSocket: LiveSocketState;
  refreshing: boolean;
  lastRefreshAt: string | null;
  providers: WorkspaceSnapshot['providers'];
  agents: Agent[];
  /** Start of the newest successful list read in the current group of overlapping reads. */
  lastAgentReadRevision: number;
  /** Last live status event per listed agent, independent of the daemon's metadata. */
  agentStatusRevisions: ReadonlyMap<string, number>;
  pendingAgentStatuses: ReadonlyMap<string, AgentStatusChange>;
  threads: Thread[];
  messagesByThread: Record<string, ThreadMessage[]>;
  delegationsByThread: Record<string, DelegatedTask[]>;
  attention: AttentionItem[];
  missions: MissionSummaryDto[];
  missionDagsById: Record<string, MissionDagDto>;
  takeovers: HumanTakeoverDto[];
  playbooks: PlaybookSummaryDto[];
  projects: ProjectSummary[];
  projectsUnsupported: boolean;
  wikiPages: WikiPageSummaryDto[];
  acpRegistry: AcpRegistryCatalogDto | null;
  notificationWebhooks: NotificationWebhookDto[];
  icsTokens: IcsFeedTokenDto[];
  quotaLimits: WorkspaceSnapshot['quotaLimits'];
  quotaCosts: WorkspaceSnapshot['quotaCosts'];
  knowledgeDirectives: WorkspaceSnapshot['knowledgeDirectives'];
  forgePrs: WorkspaceSnapshot['forgePrs'];
  /** Local mutation generations used to keep older overlapping panel reads from winning. */
  panelMutationEpochs: PanelMutationEpochs;
  prGuidesById: Record<string, ForgePrGuideDto>;
  /** PR ids with an in-flight evidence load chain, so refresh actions can show progress instead of stacking requests. */
  prGuideLoadsInFlightById: Record<string, number>;
  sandboxCapabilities: WorkspaceSnapshot['sandboxCapabilities'];
  connectDevices: ConnectDeviceDto[];
  panelErrors: PanelErrors;
  retryingPanels: Partial<Record<PanelKey, boolean>>;
  threadStatus: Record<string, ThreadLoadState>;
  threadErrors: Record<string, string>;
  activePairing: ActivePairingSession | null;
  pairingPollError: 'auth' | 'failed' | null;
  pairingPollRetryNonce: number;
  /** The last local pairing outcome. It contains no QR URI, short code, PSK, or pre-handshake SAS. */
  pairingEnd: PairingSessionEnd | null;
  pendingSends: PendingSend[];
  /** In-flight mutation keys, used to disable controls and prevent double submits. */
  busy: Record<string, true>;
  /** Attention id → vault item name. Names only: secrets and references never enter state. */
  vaultReceipts: Record<string, string>;
  composerSeed: { text: string; nonce: number } | null;
  /** Unsent composer text, isolated by thread so drafts can never cross threads. */
  draftsByThread: Record<string, string>;
  /** Rises each time the viewer presses Send, so the chat knows to bring them to their message. */
  viewerSendCount: number;
  selectedAgentId: string | null;
  selectedThreadId: string | null;
  selectedMissionId: string | null;
  activeView: ViewKey;
  theme: ThemeKey;
  backdrop: BackdropKey;
  /** `null` means the viewer has not chosen yet. */
  pinnedAgentIds: string[] | null;
  sidebarOpen: boolean;
  studioOpen: boolean;
  /** Agent being edited, or `null` when summoning a new droplet. */
  studioAgentId: string | null;
  studioPrefill: StudioPrefill | null;
  studioDirty: boolean;
  studioCloseGuardOpen: boolean;
  pendingStudioCloseHash: string | null;
  addProjectOpen: boolean;
  projectDetailRequest: { projectId: string; nonce: number } | null;
  notices: Notice[];
}

export type Action =
  | { type: 'hydrate'; result: WorkspaceHydrationResult; resetGuides?: boolean; agentStatusRevision?: number }
  | { type: 'daemon-unreachable' }
  | { type: 'set-refreshing'; refreshing: boolean }
  | { type: 'live-socket'; status: LiveSocketState }
  | { type: 'panel-retrying'; panel: PanelKey; retrying: boolean }
  | { type: 'panel-loaded'; panel: PanelKey; data: Partial<WorkspaceSnapshot>; mutationEpoch?: number; agentStatusRevision?: number }
  | { type: 'panel-failed'; panel: PanelKey; error: string }
  | { type: 'agent-reads-settled' }
  | { type: 'thread-loading'; threadId: string }
  | { type: 'thread-loaded'; threadId: string; messages: ThreadMessage[]; delegations: DelegatedTask[] | null }
  | { type: 'thread-failed'; threadId: string; error: string }
  | { type: 'set-view'; view: ViewKey }
  | { type: 'select-agent'; agentId: string }
  | { type: 'select-thread'; threadId: string }
  | { type: 'select-mission'; missionId: string | null }
  | { type: 'set-theme'; theme: ThemeKey }
  | { type: 'set-backdrop'; backdrop: BackdropKey }
  | { type: 'set-pinned'; agentIds: string[] }
  | { type: 'set-sidebar-open'; open: boolean }
  | { type: 'open-studio'; agentId: string | null; prefill?: StudioPrefill | null }
  | { type: 'set-studio-dirty'; dirty: boolean }
  | { type: 'request-close-studio'; hash: string | null }
  | { type: 'cancel-close-studio' }
  | { type: 'clear-pending-studio-close' }
  | { type: 'close-studio' }
  | { type: 'push-notice'; notice: Notice }
  | { type: 'dismiss-notice'; id: number }
  | { type: 'set-busy'; key: string; busy: boolean }
  | { type: 'seed-composer'; text: string; nonce: number }
  | { type: 'set-thread-draft'; threadId: string; draft: string }
  | { type: 'upsert-agent'; agent: Agent }
  | { type: 'upsert-project'; project: ProjectSummary }
  | { type: 'remove-project'; projectId: string }
  | { type: 'open-add-project' }
  | { type: 'close-add-project' }
  | { type: 'open-project-detail'; projectId: string }
  | { type: 'clear-project-detail-request'; nonce: number }
  | { type: 'upsert-thread'; thread: Thread }
  | { type: 'upsert-message'; message: ThreadMessage }
  | { type: 'viewer-sent' }
  | { type: 'pending-send'; send: PendingSend }
  | { type: 'pending-send-queued'; id: string }
  | { type: 'pending-send-failed'; id: string; error: string }
  | { type: 'pending-send-removed'; id: string }
  | { type: 'upsert-delegation'; task: DelegatedTask }
  | { type: 'upsert-attention'; item: AttentionItem }
  | { type: 'remove-attention'; attentionId: string }
  | { type: 'vault-receipt'; attentionId: string; name: string }
  | { type: 'update-agent-status'; agentId: string; status: AgentStatus }
  | { type: 'update-thread-context'; threadId: string; used: number; limit: number }
  | { type: 'upsert-mission'; mission: MissionSummaryDto }
  | { type: 'set-mission-dag'; missionId: string; dag: MissionDagDto }
  | { type: 'set-takeovers'; takeovers: HumanTakeoverDto[] }
  | { type: 'upsert-takeover'; takeover: HumanTakeoverDto }
  | { type: 'upsert-playbook'; playbook: PlaybookSummaryDto }
  | { type: 'set-wiki-pages'; pages: WikiPageSummaryDto[] }
  | { type: 'set-acp-registry'; registry: AcpRegistryCatalogDto | null }
  | { type: 'set-notification-webhooks'; webhooks: NotificationWebhookDto[] }
  | { type: 'set-ics-tokens'; tokens: IcsFeedTokenDto[] }
  | { type: 'start-pairing'; pairing: ConnectPairingSessionDto; baselineDeviceIds: string[] }
  | {
      type: 'pairing-device-approved';
      deviceId: string;
      attentionId?: string;
      sessionGeneration?: number | null;
      postCommitStage?: PairingPostCommitStage | null;
    }
  | { type: 'end-pairing'; reason: PairingEndReason; deviceId?: string | null; postCommitStage?: PairingPostCommitStage | null }
  | { type: 'set-pairing-poll-error'; error: 'auth' | 'failed' | null }
  | { type: 'retry-pairing-poll' }
  | { type: 'set-connect-devices'; devices: ConnectDeviceDto[] }
  | { type: 'upsert-connect-device'; device: ConnectDeviceDto }
  | { type: 'mark-device-revoked'; deviceId: string }
    | { type: 'set-pr-guide'; guide: ForgePrGuideDto }
  | { type: 'guide-world-reset' }
  | { type: 'pr-guide-load-started'; prId: string; epoch: number }
  | { type: 'pr-guide-load-finished'; prId: string; epoch: number }
  | { type: 'update-pr-review-decision'; prId: string; reviewDecision: string; ownerReviewedHeadSha?: string | null; ownerReviewedAt?: string | null; ownerReviewPosting?: OwnerReviewPostingDto | null; mutationEpoch?: number }
  | { type: 'update-pr-review-posting'; prId: string; posting: OwnerReviewPostingDto; mutationEpoch?: number }
  | { type: 'ws-event'; event: WsServerEvent; agentStatusRevision?: number }
  | { type: 'pairing-outcome'; outcome: ConnectPairingOutcomeDto };

export function createInitialWorkspaceState(): WorkspaceState {
  return {
    connectionMode: 'connecting',
    connectionNote: 'Looking for the OpenSUI daemon…',
    everLive: false,
    daemonReachable: true,
    liveSocket: 'off',
    refreshing: false,
    lastRefreshAt: null,
    providers: [],
    agents: [],
    ...emptyAgentReads(),
    threads: [],
    messagesByThread: {},
    delegationsByThread: {},
    attention: [],
    missions: [],
    missionDagsById: {},
    takeovers: [],
    playbooks: [],
    projects: [],
    projectsUnsupported: false,
    wikiPages: [],
    acpRegistry: null,
    notificationWebhooks: [],
    icsTokens: [],
    quotaLimits: null,
    quotaCosts: null,
    knowledgeDirectives: [],
    forgePrs: [],
    panelMutationEpochs: {},
    prGuidesById: {},
    prGuideLoadsInFlightById: {},
    sandboxCapabilities: null,
    connectDevices: [],
    panelErrors: {},
    retryingPanels: {},
    threadStatus: {},
    threadErrors: {},
    activePairing: null,
    pairingPollError: null,
    pairingPollRetryNonce: 0,
    pairingEnd: null,
    pendingSends: [],
    busy: {},
    vaultReceipts: {},
    composerSeed: null,
    draftsByThread: {},
    viewerSendCount: 0,
    selectedAgentId: null,
    selectedThreadId: null,
    selectedMissionId: null,
    activeView: 'home',
    theme: readChoice(THEME_PREF_KEY, THEMES, 'day'),
    backdrop: readChoice(BACKDROP_PREF_KEY, BACKDROPS, 'caustics'),
    pinnedAgentIds: readStringList(PINNED_PREF_KEY),
    sidebarOpen: false,
    studioOpen: false,
    studioAgentId: null,
    studioPrefill: null,
    studioDirty: false,
    studioCloseGuardOpen: false,
    pendingStudioCloseHash: null,
    addProjectOpen: false,
    projectDetailRequest: null,
    notices: [],
  };
}

export function snapshotFromState(state: WorkspaceState): WorkspaceSnapshot {
  return {
    providers: state.providers,
    agents: state.agents,
    threads: state.threads,
    messagesByThread: state.messagesByThread,
    delegationsByThread: state.delegationsByThread,
    attention: state.attention,
    missions: state.missions,
    playbooks: state.playbooks,
    projects: state.projects,
    projectsUnsupported: state.projectsUnsupported,
    quotaLimits: state.quotaLimits,
    quotaCosts: state.quotaCosts,
    knowledgeDirectives: state.knowledgeDirectives,
    forgePrs: state.forgePrs,
    sandboxCapabilities: state.sandboxCapabilities,
    connectDevices: state.connectDevices,
  };
}

function upsertById<T extends { id: string }>(items: T[], item: T): T[] {
  return items.some((existing) => existing.id === item.id)
    ? items.map((existing) => (existing.id === item.id ? item : existing))
    : [...items, item];
}

function bySequence(a: ThreadMessage, b: ThreadMessage): number {
  return a.seq - b.seq || a.created_at.localeCompare(b.created_at);
}

function isStreaming(message: ThreadMessage): boolean {
  return typeof message.metadata === 'object' && message.metadata !== null && 'streaming' in message.metadata;
}

const authoredByViewer = (message: ThreadMessage) => message.role === 'user' && message.created_by === 'user';

/**
 * A message that was waiting has now appeared in history, so its placeholder bubble retires.
 * Each new history entry settles at most one placeholder, so repeated texts stay accounted for.
 */
function settleSends(pending: PendingSend[], arrived: ThreadMessage[]): PendingSend[] {
  let remaining = pending;
  for (const message of arrived) {
    if (!authoredByViewer(message)) continue;
    const match = remaining.find(
      (send) => send.status !== 'failed' && send.threadId === message.thread_id && send.content === message.content,
    );
    if (match) remaining = remaining.filter((send) => send !== match);
  }
  return remaining;
}

function unseen(existing: ThreadMessage[], incoming: ThreadMessage[]): ThreadMessage[] {
  const known = new Set(existing.map((message) => message.id));
  return incoming.filter((message) => !known.has(message.id));
}

/** The server list wins; only messages that arrived after it was produced are kept alongside. */
function mergeCanonical(existing: ThreadMessage[], canonical: ThreadMessage[]): ThreadMessage[] {
  const known = new Set(canonical.map((message) => message.id));
  const newest = canonical.reduce((max, message) => Math.max(max, message.seq), 0);
  const late = existing.filter((message) => !known.has(message.id) && message.seq > newest && !isStreaming(message));
  return [...canonical, ...late].sort(bySequence);
}

function appendTokenDelta(state: WorkspaceState, threadId: string, messageId: string, delta: string): WorkspaceState {
  const existing = state.messagesByThread[threadId] ?? [];
  const found = existing.some((message) => message.id === messageId);
  const next = found
    ? existing.map((message) => (message.id === messageId ? { ...message, content: message.content + delta } : message))
    : [
        ...existing,
        {
          id: messageId,
          thread_id: threadId,
          seq: existing.reduce((max, message) => Math.max(max, message.seq), 0) + 1,
          session_epoch: 0,
          role: 'assistant' as const,
          created_by: 'agent' as const,
          content: delta,
          metadata: { streaming: true },
          created_at: isoNow(),
        },
      ];
  return { ...state, messagesByThread: { ...state.messagesByThread, [threadId]: next } };
}

function upsertDelegation(state: WorkspaceState, task: DelegatedTask): WorkspaceState {
  return {
    ...state,
    delegationsByThread: {
      ...state.delegationsByThread,
      [task.parent_thread_id]: upsertById(state.delegationsByThread[task.parent_thread_id] ?? [], task),
    },
  };
}

function removeAttention(state: WorkspaceState, attentionId: string): WorkspaceState {
  const { [attentionId]: _gone, ...vaultReceipts } = state.vaultReceipts;
  return { ...state, vaultReceipts, attention: state.attention.filter((item) => item.id !== attentionId) };
}

function mergeAgentRead(state: WorkspaceState, incoming: Agent[], revisionAtStart?: number) {
  if (revisionAtStart === undefined) return { agents: incoming, ...emptyAgentReads() };
  // A later successful read also establishes absence. An older response must
  // never bring back deleted rows, obsolete metadata or an earlier selection.
  if (revisionAtStart < state.lastAgentReadRevision) return { agents: state.agents };
  const next = emptyAgentReads(revisionAtStart);
  if (!state.agentStatusRevisions.size && !state.pendingAgentStatuses.size) return { agents: incoming, ...next };

  const changes = new Map(state.pendingAgentStatuses);
  for (const { id, status } of state.agents) {
    const revision = state.agentStatusRevisions.get(id);
    if (revision !== undefined) changes.set(id, { revision, status });
  }
  const agents = incoming.map((agent) => {
    const change = changes.get(agent.id);
    if (!change || change.revision <= revisionAtStart) return agent;
    changes.delete(agent.id);
    next.agentStatusRevisions.set(agent.id, change.revision);
    return { ...agent, status: change.status };
  });
  // Only the response supplies rows. An older list can omit an ID that another
  // overlapping read will supply, even if we have already seen its metadata.
  next.pendingAgentStatuses = new Map([...changes]
    .filter(([id, change]) => change.revision > revisionAtStart && canBufferAgentId(id))
    .sort(([, a], [, b]) => a.revision - b.revision)
    .slice(-MAX_PENDING_AGENT_STATUSES));
  return { agents, ...next };
}

function hydrate(state: WorkspaceState, action: Extract<Action, { type: 'hydrate' }>): WorkspaceState {
  const { result, resetGuides, agentStatusRevision } = action;
  const { snapshot: fetchedSnapshot, mode } = result;
  const sameWorld = state.connectionMode === mode;
  const sameLiveWorld = sameWorld && mode === 'live' && !resetGuides && agentStatusRevision !== undefined;
  // A failed agents endpoint contributes a fallback captured at read start,
  // which cannot supersede intervening live events or a successful retry.
  const agentRead = sameLiveWorld && result.panelErrors.agents !== undefined
    ? { agents: state.agents }
    : mergeAgentRead(state, fetchedSnapshot.agents, sameLiveWorld ? agentStatusRevision : undefined);
  const snapshot = { ...fetchedSnapshot, ...agentRead };
  const canReconcileMutations = sameWorld || state.connectionMode === 'connecting';
  if (
    canReconcileMutations
    && (state.panelMutationEpochs.forge ?? 0) !== (result.mutationEpochs.forge ?? 0)
  ) {
    // This read began before a successful local review mutation. Keep the newer local
    // decision instead of letting the overlapping pre-mutation response restore it.
    snapshot.forgePrs = state.forgePrs;
  }
  const selection = pickSelection(snapshot, state.selectedAgentId, state.selectedThreadId);
  const threadStatus: Record<string, ThreadLoadState> = {};
  const messagesByThread = { ...snapshot.messagesByThread };
  let pendingSends = sameWorld ? state.pendingSends : [];
  for (const id of result.loadedThreadIds) {
    threadStatus[id] = 'loaded';
    if (!sameWorld) continue;
    const existing = state.messagesByThread[id] ?? [];
    // Keep anything the socket delivered while this reload was in flight.
    messagesByThread[id] = mergeCanonical(existing, messagesByThread[id] ?? []);
    pendingSends = settleSends(pendingSends, unseen(existing, messagesByThread[id]));
  }
  for (const id of Object.keys(result.threadErrors)) threadStatus[id] = 'error';
  const studioOpen = state.studioOpen && (sameWorld || state.connectionMode === 'connecting');
  const samePairingWorld = sameWorld || (state.connectionMode === 'live' && mode === 'locked');
  return {
    ...state,
    ...snapshot,
    messagesByThread,
    // Demo artefacts must not survive a switch to the live daemon, and vice versa. A
    // reconnect or silently replaced auth session is equally a guide-cache boundary even
    // though the mode never changed: the evidence and its in-flight markers both reset.
    prGuidesById: sameWorld && !resetGuides ? state.prGuidesById : {},
    prGuideLoadsInFlightById: sameWorld && !resetGuides ? state.prGuideLoadsInFlightById : {},
    activePairing: samePairingWorld ? state.activePairing : null,
    pairingPollError: samePairingWorld ? state.pairingPollError : null,
    pairingPollRetryNonce: samePairingWorld ? state.pairingPollRetryNonce : 0,
    pairingEnd: samePairingWorld ? state.pairingEnd : null,
    pendingSends,
    vaultReceipts: sameWorld ? state.vaultReceipts : {},
    connectionMode: mode,
    connectionNote: result.note,
    everLive: state.everLive || mode === 'live',
    daemonReachable: true,
    refreshing: false,
    lastRefreshAt: isoNow(),
    panelErrors: result.panelErrors,
    retryingPanels: {},
    threadStatus,
    threadErrors: result.threadErrors,
    selectedAgentId: selection.agentId,
    selectedThreadId: selection.threadId,
    studioOpen,
    studioDirty: studioOpen ? state.studioDirty : false,
    studioCloseGuardOpen: studioOpen ? state.studioCloseGuardOpen : false,
    pendingStudioCloseHash: studioOpen ? state.pendingStudioCloseHash : null,
    panelMutationEpochs: sameWorld ? state.panelMutationEpochs : {},
  };
}

function upgradeEndedPairingIfTrusted(state: WorkspaceState, devices: ConnectDeviceDto[]): WorkspaceState {
  const end = state.pairingEnd;
  if (!end) return state;
  const targetId = end.enrolledDeviceId ?? end.deviceId;
  if (!targetId) return state;
  const trustedDevice = devices.find((device) => device.device_id === targetId && device.trust_state === 'trusted' && !device.revoked);
  if (!trustedDevice) return state;
  const deviceStage = normalizePairingPostCommitStage(trustedDevice.pairing_stage);
  const nextStage = maxPairingStage(end.postCommitStage, deviceStage);
  if (end.reason === 'paired' && nextStage === end.postCommitStage && end.deviceId === targetId) {
    return state;
  }
  if (!end.enrolledDeviceId && end.reason !== 'paired') return state;
  return {
    ...state,
    pairingEnd: {
      ...end,
      reason: 'paired',
      deviceId: targetId,
      postCommitStage: nextStage,
    },
  };
}

export function workspaceReducer(state: WorkspaceState, action: Action): WorkspaceState {
  switch (action.type) {
    case 'hydrate':
      return hydrate(state, action);
    case 'daemon-unreachable':
      return {
        ...state,
        daemonReachable: false,
        refreshing: false,
        connectionNote: 'Daemon unreachable — showing the last data it sent',
      };
    case 'set-refreshing':
      return { ...state, refreshing: action.refreshing };
    case 'live-socket':
      return state.liveSocket === action.status ? state : { ...state, liveSocket: action.status };
    case 'panel-retrying':
      return { ...state, retryingPanels: { ...state.retryingPanels, [action.panel]: action.retrying } };
    case 'agent-reads-settled':
      return { ...state, ...emptyAgentReads() };
    case 'panel-loaded': {
      if (state.connectionMode === 'locked') return state;
      if (
        action.mutationEpoch !== undefined
        && action.mutationEpoch !== (state.panelMutationEpochs[action.panel] ?? 0)
      ) return state;
      const { [action.panel]: _cleared, ...panelErrors } = state.panelErrors;
      const next = {
        ...state,
        ...action.data,
        ...(action.panel === 'agents' && action.data.agents
          ? mergeAgentRead(state, action.data.agents, action.agentStatusRevision)
          : {}),
        panelErrors,
      };
      if (action.panel !== 'agents' && action.panel !== 'threads') return next;
      const selection = pickSelection(next, next.selectedAgentId, next.selectedThreadId);
      return { ...next, selectedAgentId: selection.agentId, selectedThreadId: selection.threadId };
    }
    case 'panel-failed':
      return { ...state, panelErrors: { ...state.panelErrors, [action.panel]: action.error } };
    case 'thread-loading':
      return { ...state, threadStatus: { ...state.threadStatus, [action.threadId]: 'loading' } };
    case 'thread-loaded': {
      if (state.connectionMode === 'locked') return state;
      const existing = state.messagesByThread[action.threadId] ?? [];
      const messages = mergeCanonical(existing, action.messages);
      const { [action.threadId]: _cleared, ...threadErrors } = state.threadErrors;
      // Only waiting messages settle here; one still in flight is settled by its own reply.
      const waiting = state.pendingSends.filter((send) => send.status === 'queued');
      const stillWaiting = settleSends(waiting, unseen(existing, messages));
      return {
        ...state,
        pendingSends: state.pendingSends.filter((send) => send.status !== 'queued' || stillWaiting.includes(send)),
        threadErrors,
        threadStatus: { ...state.threadStatus, [action.threadId]: 'loaded' },
        messagesByThread: { ...state.messagesByThread, [action.threadId]: messages },
        delegationsByThread: action.delegations
          ? { ...state.delegationsByThread, [action.threadId]: action.delegations }
          : state.delegationsByThread,
      };
    }
    case 'thread-failed':
      return {
        ...state,
        threadStatus: { ...state.threadStatus, [action.threadId]: 'error' },
        threadErrors: { ...state.threadErrors, [action.threadId]: action.error },
      };
    case 'set-view':
      return { ...state, activeView: action.view, sidebarOpen: false };
    case 'select-agent':
      return {
        ...state,
        selectedAgentId: action.agentId,
        selectedThreadId: pickRootThread(state.threads, action.agentId),
        activeView: 'home',
        sidebarOpen: false,
      };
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
    case 'select-mission':
      if (action.missionId === null) return { ...state, selectedMissionId: null };
      return state.missions.some((mission) => mission.id === action.missionId)
        ? { ...state, selectedMissionId: action.missionId, activeView: 'missions' }
        : state;
    case 'set-theme':
      return { ...state, theme: action.theme };
    case 'set-backdrop':
      return { ...state, backdrop: action.backdrop };
    case 'set-pinned':
      return { ...state, pinnedAgentIds: action.agentIds };
    case 'set-sidebar-open':
      return { ...state, sidebarOpen: action.open };
    case 'open-studio':
      return {
        ...state,
        studioOpen: true,
        studioAgentId: action.agentId,
        studioPrefill: action.agentId === null ? action.prefill ?? null : null,
        studioDirty: false,
        studioCloseGuardOpen: false,
        pendingStudioCloseHash: null,
        sidebarOpen: false,
      };
    case 'set-studio-dirty':
      return state.studioDirty === action.dirty ? state : { ...state, studioDirty: action.dirty };
    case 'request-close-studio':
      if (!state.studioOpen) return state;
      if (state.studioDirty) {
        return {
          ...state,
          studioCloseGuardOpen: true,
          pendingStudioCloseHash: action.hash ?? state.pendingStudioCloseHash,
        };
      }
      return { ...state, studioOpen: false, studioCloseGuardOpen: false, studioDirty: false, studioPrefill: null };
    case 'cancel-close-studio':
      return { ...state, studioCloseGuardOpen: false, pendingStudioCloseHash: null };
    case 'clear-pending-studio-close':
      return state.pendingStudioCloseHash === null ? state : { ...state, pendingStudioCloseHash: null };
    case 'close-studio':
      return { ...state, studioOpen: false, studioDirty: false, studioCloseGuardOpen: false, studioPrefill: null };
    case 'push-notice': {
      const others = state.notices.filter(
        (notice) => notice.message !== action.notice.message || notice.tone !== action.notice.tone,
      );
      const notices = [...others, action.notice];
      while (notices.length > MAX_NOTICES) {
        // Drop the oldest non-error first so a failure is never pushed out by a success.
        const index = notices.findIndex((notice) => notice.tone !== 'error');
        notices.splice(index >= 0 && index < notices.length - 1 ? index : 0, 1);
      }
      return { ...state, notices };
    }
    case 'dismiss-notice':
      return { ...state, notices: state.notices.filter((notice) => notice.id !== action.id) };
    case 'set-busy': {
      if (action.busy) return { ...state, busy: { ...state.busy, [action.key]: true } };
      const { [action.key]: _done, ...busy } = state.busy;
      return { ...state, busy };
    }
    case 'seed-composer':
      return { ...state, composerSeed: { text: action.text, nonce: action.nonce } };
    case 'set-thread-draft': {
      const draftsByThread = { ...state.draftsByThread };
      if (action.draft) draftsByThread[action.threadId] = action.draft;
      else delete draftsByThread[action.threadId];
      return { ...state, draftsByThread };
    }
    case 'upsert-agent':
      return {
        ...state,
        agents: upsertById(state.agents, action.agent),
        selectedAgentId: state.selectedAgentId ?? action.agent.id,
      };
    case 'upsert-project':
      return { ...state, projects: upsertById(state.projects, action.project), projectsUnsupported: false };
    case 'remove-project':
      return { ...state, projects: state.projects.filter((project) => project.id !== action.projectId) };
    case 'open-add-project':
      return { ...state, addProjectOpen: true, sidebarOpen: false };
    case 'close-add-project':
      return { ...state, addProjectOpen: false };
    case 'open-project-detail':
      return {
        ...state,
        activeView: 'projects',
        sidebarOpen: false,
        projectDetailRequest: { projectId: action.projectId, nonce: Date.now() },
      };
    case 'clear-project-detail-request':
      return state.projectDetailRequest?.nonce === action.nonce ? { ...state, projectDetailRequest: null } : state;
    case 'upsert-thread':
      return { ...state, threads: upsertById(state.threads, action.thread) };
    case 'upsert-message': {
      const { message } = action;
      const existing = state.messagesByThread[message.thread_id] ?? [];
      const next = upsertById(existing, message).slice().sort(bySequence);
      return {
        ...state,
        pendingSends: settleSends(state.pendingSends, unseen(existing, [message])),
        messagesByThread: { ...state.messagesByThread, [message.thread_id]: next },
      };
    }
    case 'viewer-sent':
      return { ...state, viewerSendCount: state.viewerSendCount + 1 };
    case 'pending-send':
      return { ...state, pendingSends: upsertById(state.pendingSends, action.send) };
    case 'pending-send-queued':
      return {
        ...state,
        pendingSends: state.pendingSends.map((send) => (send.id === action.id ? { ...send, status: 'queued' } : send)),
      };
    case 'pending-send-failed':
      return {
        ...state,
        pendingSends: state.pendingSends.map((send) =>
          send.id === action.id ? { ...send, status: 'failed', error: action.error } : send,
        ),
      };
    case 'pending-send-removed':
      return { ...state, pendingSends: state.pendingSends.filter((send) => send.id !== action.id) };
    case 'upsert-delegation':
      return upsertDelegation(state, action.task);
    case 'upsert-attention':
      return action.item.resolved_at
        ? removeAttention(state, action.item.id)
        : { ...state, attention: upsertById(state.attention, action.item) };
    case 'remove-attention':
      return removeAttention(state, action.attentionId);
    case 'vault-receipt':
      return { ...state, vaultReceipts: { ...state.vaultReceipts, [action.attentionId]: action.name } };
    case 'update-agent-status':
      return {
        ...state,
        agents: state.agents.map((agent) =>
          agent.id === action.agentId ? { ...agent, status: action.status, updated_at: isoNow() } : agent,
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
    case 'upsert-playbook':
      return { ...state, playbooks: upsertById(state.playbooks, action.playbook) };
    case 'set-mission-dag':
      return { ...state, missionDagsById: { ...state.missionDagsById, [action.missionId]: action.dag } };
    case 'set-takeovers':
      return { ...state, takeovers: action.takeovers };
    case 'upsert-takeover':
      return { ...state, takeovers: upsertById(state.takeovers, action.takeover) };
    case 'set-wiki-pages':
      return { ...state, wikiPages: action.pages };
    case 'set-acp-registry':
      return { ...state, acpRegistry: action.registry };
    case 'set-notification-webhooks':
      return { ...state, notificationWebhooks: action.webhooks };
    case 'set-ics-tokens':
      return { ...state, icsTokens: action.tokens };
    case 'start-pairing':
      return {
        ...state,
        activePairing: {
          offer: action.pairing,
          baselineDeviceIds: [...new Set(action.baselineDeviceIds)],
          approvedDeviceId: null,
          approvedAttentionId: null,
          sessionGeneration: action.pairing.session_generation ?? 1,
          postCommitStage: null,
        },
        pairingEnd: null,
        pairingPollError: null,
      };
    case 'pairing-device-approved':
      if (!state.activePairing) return state;
      return {
        ...state,
        activePairing: {
          ...state.activePairing,
          approvedDeviceId: action.deviceId,
          approvedAttentionId: action.attentionId ?? state.activePairing.approvedAttentionId,
          sessionGeneration: action.sessionGeneration ?? state.activePairing.sessionGeneration,
          postCommitStage: maxPairingStage(state.activePairing.postCommitStage, action.postCommitStage),
        },
      };
    case 'end-pairing': {
      if (!state.activePairing) return state;
      const resolvedStage = maxPairingStage(action.postCommitStage, state.activePairing.postCommitStage);
      return {
        ...state,
        activePairing: null,
        pairingEnd: {
          reason: action.reason,
          endedAt: isoNow(),
          expiresAt: state.activePairing.offer.expires_at,
          deviceId: action.deviceId ?? state.activePairing.approvedDeviceId,
          sessionId: state.activePairing.offer.session_id,
          enrolledDeviceId: action.reason === 'paired' ? (action.deviceId ?? state.activePairing.approvedDeviceId) : null,
          approvedAttentionId: state.activePairing.approvedAttentionId,
          sessionGeneration: state.activePairing.sessionGeneration,
          postCommitStage: resolvedStage,
        },
      };
    }
    case 'set-pairing-poll-error':
      return { ...state, pairingPollError: action.error };
    case 'retry-pairing-poll':
      return { ...state, pairingPollError: null, pairingPollRetryNonce: state.pairingPollRetryNonce + 1 };
    case 'set-connect-devices':
      return upgradeEndedPairingIfTrusted({ ...state, connectDevices: action.devices }, action.devices);
    case 'upsert-connect-device': {
      const devices = state.connectDevices.some((device) => device.device_id === action.device.device_id)
        ? state.connectDevices.map((device) => (device.device_id === action.device.device_id ? action.device : device))
        : [...state.connectDevices, action.device];
      return upgradeEndedPairingIfTrusted({ ...state, connectDevices: devices }, devices);
    }
    case 'mark-device-revoked':
      return {
        ...state,
        connectDevices: state.connectDevices.map((device) =>
          device.device_id === action.deviceId ? { ...device, revoked: true } : device,
        ),
      };
    case 'set-pr-guide': {
      // Evidence is ordered by the server's generated_at, never by client arrival timing, so a
      // stale in-flight read can never overwrite newer (for example regenerated) evidence.
      const canonicalHead = state.forgePrs.find((pr) => pr.id === action.guide.pr_id)?.head_sha;
      if (!shouldReplaceCachedGuide(state.prGuidesById[action.guide.pr_id], action.guide, canonicalHead)) return state;
      return { ...state, prGuidesById: { ...state.prGuidesById, [action.guide.pr_id]: action.guide } };
    }
    case 'guide-world-reset':
      // A provable world change (server boot id) or explicit auth transition: evidence and
      // in-flight markers from the dead world are void the moment the boundary is known —
      // never deferred to the next hydration.
      return { ...state, ...emptyAgentReads(), prGuidesById: {}, prGuideLoadsInFlightById: {} };
    case 'pr-guide-load-started':
      return { ...state, prGuideLoadsInFlightById: { ...state.prGuideLoadsInFlightById, [action.prId]: action.epoch } };
    case 'pr-guide-load-finished': {
      // A load that started before a world reset never clears the new world's in-flight flag.
      if (state.prGuideLoadsInFlightById[action.prId] !== action.epoch) return state;
      const rest = { ...state.prGuideLoadsInFlightById };
      delete rest[action.prId];
      return { ...state, prGuideLoadsInFlightById: rest };
    }
    case 'update-pr-review-decision': {
      const forgeEpoch = action.mutationEpoch ?? ((state.panelMutationEpochs.forge ?? 0) + 1);
      return {
        ...state,
        forgePrs: state.forgePrs.map((pr) => (pr.id === action.prId
          ? {
              ...pr,
              owner_review_decision: action.reviewDecision,
              owner_reviewed_head_sha: action.ownerReviewedHeadSha === undefined
                ? pr.head_sha ?? null
                : action.ownerReviewedHeadSha,
              owner_reviewed_at: action.ownerReviewedAt ?? null,
              owner_review_posting: action.ownerReviewPosting === undefined
                ? pr.owner_review_posting ?? null
                : action.ownerReviewPosting,
            }
          : pr)),
        panelMutationEpochs: { ...state.panelMutationEpochs, forge: forgeEpoch },
      };
    }
    case 'update-pr-review-posting': {
      const forgeEpoch = action.mutationEpoch ?? ((state.panelMutationEpochs.forge ?? 0) + 1);
      return {
        ...state,
        forgePrs: state.forgePrs.map((pr) => (pr.id === action.prId
          ? { ...pr, owner_review_posting: action.posting }
          : pr)),
        panelMutationEpochs: { ...state.panelMutationEpochs, forge: forgeEpoch },
      };
    }
    case 'pairing-outcome':
      return reduceRecoveredPairingOutcome(state, action.outcome);
    case 'ws-event':
      return reduceWsEvent(state, action.event, action.agentStatusRevision);
    default:
      return state;
  }
}

interface DevicePairingResolutionEvidence {
  attentionId: string;
  sessionId?: string;
  deviceId: string;
  payload: unknown;
}

function reduceDevicePairingResolution(state: WorkspaceState, evidence: DevicePairingResolutionEvidence): WorkspaceState {
  let next = removeAttention(state, evidence.attentionId);
  const payload = evidence.payload;
  const preliminary = payload && typeof payload === 'object' && !Array.isArray(payload) ? payload as Record<string, unknown> : {};
  const payloadStage = normalizePairingPostCommitStage(preliminary.post_commit_stage);
  const payloadGeneration = typeof preliminary.session_generation === 'number' && Number.isFinite(preliminary.session_generation)
    ? preliminary.session_generation
    : undefined;
  // Enrollment success is dominant even if a failure/sibling event already ended the QR.
  // Preserve the recovered device id and post-commit stage here; the trusted-row check upgrades
  // the end state when that row is already present, or later when the device poll observes it.
  const ended = next.pairingEnd;
  if (!next.activePairing && ended && ended.sessionId === evidence.sessionId && preliminary.enrolled === true) {
    const recovered = {
      ...next,
      pairingEnd: {
        reason: ended.reason,
        endedAt: ended.endedAt,
        expiresAt: ended.expiresAt,
        deviceId: ended.deviceId,
        sessionId: ended.sessionId,
        enrolledDeviceId: evidence.deviceId,
        approvedAttentionId: evidence.attentionId,
        sessionGeneration: payloadGeneration ?? ended.sessionGeneration,
        postCommitStage: maxPairingStage(ended.postCommitStage, payloadStage),
      },
    };
    return upgradeEndedPairingIfTrusted(recovered, recovered.connectDevices);
  }
  const active = next.activePairing;
  if (!active || evidence.sessionId !== active.offer.session_id) return next;
  if (
    payloadGeneration !== undefined
    && active.sessionGeneration !== null
    && payloadGeneration < active.sessionGeneration
  ) {
    return next;
  }
  const record = preliminary;
  const cause = typeof record.cause === 'string' ? record.cause : typeof record.reason === 'string' ? record.reason : null;
  const sibling = record.sibling === true || record.reason === 'this pairing session already ended';
  if (active.approvedAttentionId && evidence.attentionId !== active.approvedAttentionId && (sibling || record.enrolled === false)) {
    return next;
  }
  if (sibling) {
    // Sibling rows are consequences, not causes. In particular, `paired_elsewhere` means
    // enrollment is completing elsewhere: keep the existing poller running and never let
    // the sibling substitute for the causal item's terminal `enrolled: true` outcome.
    if (cause === 'paired_elsewhere') {
      return next;
    }
    if (cause === 'rejected') {
      return workspaceReducer(next, { type: 'end-pairing', reason: 'rejected', deviceId: evidence.deviceId });
    }
    if (cause === 'enrollment_failed') {
      return workspaceReducer(next, { type: 'end-pairing', reason: 'failed', deviceId: evidence.deviceId });
    }
    if (cause === 'disconnected') {
      return workspaceReducer(next, { type: 'end-pairing', reason: 'disconnected', deviceId: evidence.deviceId });
    }
    return workspaceReducer(next, { type: 'end-pairing', reason: 'expired', deviceId: evidence.deviceId });
  }
  if (record.cancelled === true || record.cause === 'cancelled') {
    return workspaceReducer(next, { type: 'end-pairing', reason: 'cancelled', deviceId: evidence.deviceId });
  }
  if (record.expired === true || cause === 'expired') {
    return workspaceReducer(next, { type: 'end-pairing', reason: 'expired', deviceId: evidence.deviceId });
  }
  if (record.enrolled === false) {
    const reason = record.reason === 'the phone disconnected before pairing finished' ? 'disconnected' : 'failed';
    return workspaceReducer(next, { type: 'end-pairing', reason, deviceId: evidence.deviceId });
  }
  // A bare approval is only a handshake decision. Polling starts after the daemon commits
  // the terminal `enrolled: true` outcome for this exact attention item.
  if (record.choice === 'Approve pairing' && record.enrolled === true) {
    return workspaceReducer(next, {
      type: 'pairing-device-approved',
      deviceId: evidence.deviceId,
      attentionId: evidence.attentionId,
      sessionGeneration: payloadGeneration,
      postCommitStage: payloadStage,
    });
  }
  if (record.choice === 'Approve pairing') return next;
  return workspaceReducer(next, { type: 'end-pairing', reason: 'rejected', deviceId: evidence.deviceId });
}

function pairingOutcomePayload(outcome: ConnectPairingOutcomeDto): Record<string, unknown> {
  const reason = typeof outcome.reason === 'string' ? outcome.reason : undefined;
  const cause = typeof outcome.cause === 'string' ? outcome.cause : undefined;
  const sibling = outcome.sibling === true ? { sibling: true } : {};
  const stageMeta = {
    ...(outcome.post_commit_stage ? { post_commit_stage: outcome.post_commit_stage } : {}),
    ...(typeof outcome.session_generation === 'number' ? { session_generation: outcome.session_generation } : {}),
    ...(typeof outcome.device_acknowledged === 'boolean' ? { device_acknowledged: outcome.device_acknowledged } : {}),
    ...(typeof outcome.ready === 'boolean' ? { ready: outcome.ready } : {}),
  };
  if (outcome.status === 'enrolled') {
    return {
      choice: 'Approve pairing',
      approved: true,
      enrolled: true,
      reason: reason ?? 'device enrollment committed',
      ...stageMeta,
      ...sibling,
    };
  }
  if (outcome.status === 'disconnected') {
    return { choice: 'Approve pairing', approved: true, enrolled: false, reason: reason ?? 'the phone disconnected before pairing finished', cause: cause ?? 'disconnected', ...sibling };
  }
  if (outcome.status === 'failed') {
    return { choice: 'Approve pairing', approved: true, enrolled: false, reason: reason ?? 'pairing could not be completed', ...(cause ? { cause } : {}), ...sibling };
  }
  if (outcome.status === 'cancelled') {
    return { approved: false, cancelled: true, reason: reason ?? 'pairing cancelled by owner', cause: cause ?? 'cancelled', ...sibling };
  }
  if (outcome.status === 'rejected') return { choice: 'Reject pairing', ...sibling };
  if (outcome.status === 'expired') return { expired: true, approved: false, ...sibling };
  if (outcome.status === 'approved') return { choice: 'Approve pairing', ...sibling };
  if (cause) return { approved: false, reason: cause, cause, sibling: true };
  return { approved: false };
}

function reduceRecoveredPairingOutcome(state: WorkspaceState, outcome: ConnectPairingOutcomeDto): WorkspaceState {
  const active = state.activePairing;
  if (
    active
    && active.offer.session_id === outcome.session_id
    && typeof active.sessionGeneration === 'number'
    && typeof outcome.session_generation === 'number'
    && outcome.session_generation < active.sessionGeneration
  ) {
    return state;
  }
  if (outcome.status === 'cancelled' && active?.offer.session_id === outcome.session_id) {
    return workspaceReducer(state, { type: 'end-pairing', reason: 'cancelled', deviceId: outcome.device_id ?? null });
  }
  if (outcome.status === 'expired' && state.activePairing?.offer.session_id === outcome.session_id) {
    if (state.activePairing.postCommitStage === 'enrollment_committed' || outcome.enrollment_committed === true) {
      return workspaceReducer(state, {
        type: 'end-pairing',
        reason: 'paired',
        deviceId: outcome.device_id ?? state.activePairing.approvedDeviceId,
        postCommitStage: normalizePairingPostCommitStage(outcome.post_commit_stage) ?? 'enrollment_committed',
      });
    }
    return workspaceReducer(state, { type: 'end-pairing', reason: 'expired', deviceId: outcome.device_id ?? null });
  }
  const outcomeStage = normalizePairingPostCommitStage(outcome.post_commit_stage);
  // Durable local-TOFU recovery has no attention row (`attention_id: null`). It is still
  // device-backed proof: once that exact trusted device is visible, settle the active QR session
  // (or hold at `enrollment_committed` until acknowledged/ready when Phase 2 stages are reported).
  if (outcome.status === 'enrolled' && !outcome.attention_id && outcome.device_id && state.activePairing?.offer.session_id === outcome.session_id) {
    const matchedDevice = state.connectDevices.find((device) => device.device_id === outcome.device_id && device.trust_state === 'trusted' && !device.revoked);
    if (matchedDevice) {
      const effectiveStage = maxPairingStage(outcomeStage, normalizePairingPostCommitStage(matchedDevice.pairing_stage));
      const approved = workspaceReducer(state, {
        type: 'pairing-device-approved',
        deviceId: outcome.device_id,
        sessionGeneration: outcome.session_generation ?? undefined,
        postCommitStage: effectiveStage,
      });
      if (effectiveStage === 'enrollment_committed') {
        return approved;
      }
      return workspaceReducer(approved, {
        type: 'end-pairing',
        reason: 'paired',
        deviceId: outcome.device_id,
        postCommitStage: effectiveStage,
      });
    }
    return state;
  }
  if (!outcome.attention_id || !outcome.device_id || outcome.status === 'pending') return state;
  return reduceDevicePairingResolution(state, {
    attentionId: outcome.attention_id,
    sessionId: outcome.session_id,
    deviceId: outcome.device_id,
    payload: pairingOutcomePayload(outcome),
  });
}

function reduceWsEvent(state: WorkspaceState, event: WsServerEvent, agentStatusRevision?: number): WorkspaceState {
  switch (event.type) {
    case 'agent_status_changed': {
      if (state.connectionMode !== 'live' || !AGENT_STATUSES.includes(event.status)) return state;
      if (!state.agents.some((agent) => agent.id === event.agent_id)) {
        const id = event.agent_id;
        if (agentStatusRevision === undefined || !canBufferAgentId(id)) return state;
        const pendingAgentStatuses = new Map(state.pendingAgentStatuses);
        // Refresh insertion order on repeat events so the least recent ID goes first.
        pendingAgentStatuses.delete(id);
        pendingAgentStatuses.set(id, { revision: agentStatusRevision, status: event.status });
        if (pendingAgentStatuses.size > MAX_PENDING_AGENT_STATUSES) {
          pendingAgentStatuses.delete(pendingAgentStatuses.keys().next().value!);
        }
        return { ...state, pendingAgentStatuses };
      }
      const next = workspaceReducer(state, { type: 'update-agent-status', agentId: event.agent_id, status: event.status });
      if (agentStatusRevision === undefined) return next;
      return { ...next, agentStatusRevisions: new Map(state.agentStatusRevisions).set(event.agent_id, agentStatusRevision) };
    }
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
      return appendTokenDelta(state, event.thread_id, event.message_id, event.delta);
    case 'message_appended':
      return workspaceReducer(state, { type: 'upsert-message', message: event.message });
    case 'delegation_updated':
      return upsertDelegation(state, event.task);
    case 'attention_raised':
      return workspaceReducer(state, { type: 'upsert-attention', item: event.item });
    case 'attention_resolved': {
      const next = removeAttention(state, event.attention_id);
      const item = event.item;
      if (!item || item.kind !== 'DEVICE_PAIRING') return next;
      const context = parseDevicePairingContext(item.context);
      if (!context) return next;
      return reduceDevicePairingResolution(state, {
        attentionId: event.attention_id,
        sessionId: context.pairing_session_id,
        deviceId: context.device_id,
        payload: item.resolution_payload,
      });
    }
    case 'mission_updated': {
      const incoming = normalizeMissionSummary(event.mission);
      if (!incoming.id) return state;
      const previous = state.missions.find((mission) => mission.id === incoming.id);
      const mission = normalizeMissionSummary(event.mission, previous);
      return {
        ...state,
        missions: state.missions.some((item) => item.id === mission.id)
          ? state.missions.map((item) => (item.id === mission.id ? mission : item))
          : [...state.missions, mission],
      };
    }
    case 'forge_pr_updated':
      return { ...state, forgePrs: upsertById(state.forgePrs, event.pr) };
    case 'quota_updated':
    case 'notification_dispatched':
      // These are intentionally lightweight signals. Panels re-read their detailed DTOs on the
      // next refresh; consuming them must never make the whole workspace reducer brittle.
      return state;
    default:
      return state;
  }
}
