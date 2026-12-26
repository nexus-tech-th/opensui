import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { api, ApiError, isOfflineQueueReceipt, isUnauthorizedError, websocketUrl, WorldMismatchError } from '../lib/api';
import { ensureRuntimeConfig, setExplicitlyLocked, setSessionToken } from '../lib/runtime-config';
import { clearPendingSignInCode } from '../lib/sign-in-link';
import { flushOfflineOutbox } from '../lib/offline-outbox';
import { isTauriRuntime, TAURI_EVENT_AGENTS_PAUSED, TAURI_EVENT_OPEN_NEEDS_YOU, TAURI_EVENT_OPEN_ROUTE, useTauriEvent } from '../lib/tauri';
import { isInternalHashRoute } from '../lib/router';
import { shouldReplaceCachedGuide, verifiableHeadsMatch } from '../lib/pr-guide-head';
import { takeSignInLinkRedeemed } from '../lib/sign-in-link';
import {
  createDemoContextPack,
  createDemoForgePrGuide,
  createDemoKnowledgeScanResult,
  createDemoEnrolledConnectDevice,
  createDemoPairingAttention,
  createDemoPairingSession,
  createDemoRouteDecision,
  createOfflineAgent,
  createOfflineProject,
  createOfflineMission,
  createOfflinePlaybook,
  demoPinnedAgentIds,
} from '../lib/demo-data';
import { writePref } from '../lib/prefs';
import { isoNow, slugify, uid } from '../lib/utils';
import {
  isPairingApprovalItem,
  PAIRING_APPROVE_CHOICE,
  parsePairingApprovalSummary,
  pairingContext,
  pairingDeviceId,
} from '../lib/pairing';
import {
  clampMaxChildSummaryChars,
  firstAvailableProvider,
  isAbsoluteWorkspacePath,
  isQueuedReply,
  isThreadMessage,
  normalizeConnectDevice,
  normalizeMissionSummary,
} from '../lib/wire';
import type {
  AccessPolicy,
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  ConnectPairingOutcomeDto,
  ConnectPairingSessionDto,
  ConnectPairRequest,
  ContextPackRequest,
  ContextPackResultDto,
  CreateAgentRequest,
  CreateIcsTokenRequest,
  CreateMissionRequest,
  CreateNotificationWebhookRequest,
  CreatePlaybookRequest,
  CreateProjectRequest,
  DelegatedTask,
  DelegateTaskRequest,
  ExecutionRole,
  ForgePrGuideDto,
  ForgeReviewDecision,
  KnowledgeScanResultDto,
  MessageMode,
  MissionDagDto,
  MissionStatus,
  MissionSummaryDto,
  ModelTarget,
  PlaybookRunResponseDto,
  PlaybookSummaryDto,
  ProjectSummary,
  RouterDecisionDto,
  RouterRouteRequest,
  RunPlaybookRequest,
  SuiDropletConfig,
  Thread,
  ThreadMessage,
  UpdateAgentRequest,
  WsServerEvent,
} from '../types/protocol';
import {
  createLockedHydrationResult,
  describeError,
  isDaemonHealthy,
  loadThreadData,
  loadWorkspaceSnapshotWithFallback,
  PANEL_LOADERS,
  type PanelKey,
  type PanelMutationEpochs,
} from './workspace-data';
import {
  BACKDROP_PREF_KEY,
  createInitialWorkspaceState,
  PINNED_PREF_KEY,
  snapshotFromState,
  THEME_PREF_KEY,
  normalizePairingPostCommitStage,
  workspaceReducer,
  type BackdropKey,
  type NoticeTone,
  type PendingSend,
  type ThemeKey,
  type ViewKey,
  type StudioPrefill,
  type WorkspaceState,
} from './workspace-reducer';

export { createInitialWorkspaceState, workspaceReducer } from './workspace-reducer';
export type {
  BackdropKey,
  ConnectionMode,
  Notice,
  NoticeTone,
  PendingSend,
  ThemeKey,
  ViewKey,
  WorkspaceState,
} from './workspace-reducer';
export type { PanelKey } from './workspace-data';

export interface SummonInput {
  name: string;
  roleTitle: string;
  prompt: string;
  config: SuiDropletConfig;
  provider: string;
  model: string;
  executionRole: ExecutionRole;
  workspacePath: string;
  projectId?: string | null;
  accessPolicy: AccessPolicy;
  delegationStrategy?: Agent['delegation_policy']['strategy'];
  maxChildSummaryChars?: number;
  reasoningEffort?: string;
  backupModels?: ModelTarget[];
  primaryProviderInstanceId?: string | null;
  targetEnvironmentId?: string | null;
}

export interface CreateSideThreadOptions {
  projectId?: string | null;
  repoPath?: string | null;
  /** Internal override used after the caller has just selected a droplet in the same user gesture. */
  agentId?: string | null;
}

interface PrGuideLoadTrailing {
  refreshPr: boolean;
  resolve: (guide: ForgePrGuideDto | null) => void;
  promise: Promise<ForgePrGuideDto | null>;
}

/** Serialization state for one PR's evidence loads: at most one run in flight, one trailing queued. */
interface PrGuideLoadEntry {
  running: boolean;
  trailing: { refreshPr: boolean; resolve: (guide: ForgePrGuideDto | null) => void; promise: Promise<ForgePrGuideDto | null> } | null;
  // The world epoch of the chain's latest run. A chain rooted in a dead world never gates
  // new-world work: enqueueing after a transition abandons it and starts an independent chain.
  epoch?: number;
}

interface WorkspaceContextValue {
  state: WorkspaceState;
  setActiveView: (view: ViewKey) => void;
  selectAgent: (agentId: string) => void;
  selectThread: (threadId: string) => void;
  openThread: (thread: Thread) => void;
  selectMission: (missionId: string | null) => void;
  setTheme: (theme: ThemeKey) => void;
  setBackdrop: (backdrop: BackdropKey) => void;
  setSidebarOpen: (open: boolean) => void;
  /** `null` summons a new droplet; an id edits that droplet. */
  openStudio: (agentId: string | null, prefill?: StudioPrefill) => void;
  closeStudio: () => void;
  requestCloseStudio: (hash?: string | null) => void;
  cancelStudioCloseGuard: () => void;
  clearPendingStudioClose: () => void;
  setStudioDirty: (dirty: boolean) => void;
  togglePin: (agentId: string) => void;
  seedComposer: (text: string) => void;
  notify: (message: string, tone?: NoticeTone) => void;
  dismissNotice: (id: number) => void;
  refreshWorkspace: () => Promise<void>;
  openAddProject: () => void;
  closeAddProject: () => void;
  openProjectDetail: (projectId: string) => void;
  clearProjectDetailRequest: (nonce: number) => void;
  /** Creates a project and puts it in the shared workspace list. Errors are left to the caller. */
  createProject: (input: CreateProjectRequest) => Promise<ProjectSummary>;
  upsertProject: (project: ProjectSummary) => void;
  removeProject: (projectId: string) => void;
  unlockDaemon: (token: string, remember: boolean) => Promise<boolean>;
  signOut: () => Promise<boolean>;
  /** Revokes every browser session. A confirmed server revocation locks this browser unconditionally. */
  signOutEverywhere: () => Promise<boolean>;
  probeQuotaNow: () => Promise<boolean>;
  syncAcpRegistry: () => Promise<boolean>;
  regenerateWiki: () => Promise<boolean>;
  retryPanel: (panel: PanelKey) => Promise<boolean>;
  retryThread: (threadId: string) => Promise<void>;
  sendMessage: (content: string, mode: MessageMode) => Promise<boolean>;
  setThreadDraft: (threadId: string, draft: string) => void;
  retryPendingSend: (id: string) => Promise<boolean>;
  dismissPendingSend: (id: string) => void;
  createSideThread: (title?: string, options?: CreateSideThreadOptions) => Promise<Thread | null>;
  compactThread: () => Promise<boolean>;
  summonDroplet: (input: SummonInput) => Promise<boolean>;
  updateAgent: (agentId: string, patch: UpdateAgentRequest) => Promise<boolean>;
  pauseAllAgents: () => Promise<boolean>;
  resolveAttention: (item: AttentionItem, choice: string) => Promise<boolean>;
  /** Sends a raw secret to the vault. The value is never put in state, storage, or messages. */
  provideSecret: (item: AttentionItem, value: string) => Promise<boolean>;
  /** Finishes resolving a request whose secret is already stored. */
  retrySecretResolve: (item: AttentionItem) => Promise<boolean>;
  cancelDelegation: (task: DelegatedTask, reason?: string) => Promise<boolean>;
  steerDelegation: (task: DelegatedTask, note: string) => Promise<boolean>;
  delegateReviewer: () => Promise<boolean>;
  createMission: (input: CreateMissionRequest) => Promise<MissionSummaryDto | null>;
  pauseMission: (missionId: string) => Promise<boolean>;
  resumeMission: (missionId: string) => Promise<boolean>;
  createPlaybook: (input: CreatePlaybookRequest) => Promise<PlaybookSummaryDto | null>;
  loadMissionDag: (missionId: string) => Promise<MissionDagDto | null>;
  tickMission: (missionId: string) => Promise<boolean>;
  runPlaybook: (playbookId: string, payload?: RunPlaybookRequest) => Promise<PlaybookRunResponseDto | null>;
  createTakeover: (threadId: string, reason?: string) => Promise<boolean>;
  releaseTakeover: (takeoverId: string, note?: string) => Promise<boolean>;
  loadWikiPages: () => Promise<boolean>;
  loadAcpRegistry: () => Promise<boolean>;
  loadTakeovers: (threadId?: string) => Promise<boolean>;
  loadNotificationWebhooks: () => Promise<boolean>;
  createNotificationWebhook: (input: CreateNotificationWebhookRequest) => Promise<boolean>;
  deleteNotificationWebhook: (webhookId: string) => Promise<boolean>;
  loadIcsTokens: () => Promise<boolean>;
  createIcsToken: (input: CreateIcsTokenRequest) => Promise<boolean>;
  revokeIcsToken: (token: string) => Promise<boolean>;
  pairDevice: (input?: ConnectPairRequest) => Promise<ConnectPairingSessionDto | null>;
  /** Direct small devices read used by pairing polling; it never hydrates unrelated panels. */
  refreshConnectDevices: (options?: { background?: boolean }) => Promise<ConnectDeviceDto[]>;
  retryPairingPolling: () => void;
  /** Returns true when the QR/polling were ended locally or cancelled durably. */
  stopPairing: () => Promise<boolean>;
  revokeDevice: (deviceId: string) => Promise<boolean>;
  loadPrGuide: (prId: string, force?: boolean) => Promise<ForgePrGuideDto | null>;
  /** Announces a stale-evidence episode once across every surface; the episode key is cleared centrally when the underlying guide or PR head moves on. */
  announceStaleGuideEpisode: (episodeKey: string) => void;
  /** Number of live per-PR evidence load chain entries; exposed so tests can prove entries are cleaned up. */
  countPrGuideLoadEntries: () => number;
  refreshPrAndGuide: (prId: string) => Promise<ForgePrGuideDto | null>;
  setPrGuide: (guide: ForgePrGuideDto, startedEpoch?: number) => void;
  worldEpoch: () => number;
  reviewPullRequest: (prId: string, decision: ForgeReviewDecision, comment?: string, evidence?: { headSha: string | null; generationSeq?: number | null; guideId?: string | null }, postToForge?: boolean) => Promise<boolean>;
  postPullRequestReview: (prId: string, generation: number) => Promise<boolean>;
  previewRoute: (input: RouterRouteRequest) => Promise<RouterDecisionDto | null>;
  scanKnowledge: (repoPath: string) => Promise<KnowledgeScanResultDto | null>;
  createContextPack: (input: ContextPackRequest) => Promise<ContextPackResultDto | null>;
}

export const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

function makeDemoThread(agent: Agent, title: string, parentThreadId: string | null): Thread {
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
    worktree_branch: parentThreadId ? `side/${slugify(title, 'thread')}` : null,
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

function isThread(value: unknown): value is Thread {
  const thread = value as Partial<Thread> | null;
  return Boolean(thread && typeof thread.id === 'string' && typeof thread.agent_id === 'string');
}

function isAgent(value: unknown): value is Agent {
  const agent = value as Partial<Agent> | null;
  return Boolean(agent && typeof agent.id === 'string' && typeof agent.name === 'string' && agent.droplet_config);
}

function reconnectDelayMs(attempt: number): number {
  return Math.min(15_000, 1_000 * 2 ** Math.max(0, attempt - 1));
}

export function effectivePinnedIds(state: Pick<WorkspaceState, 'pinnedAgentIds' | 'connectionMode'>): string[] {
  return state.pinnedAgentIds ?? (state.connectionMode === 'demo' ? demoPinnedAgentIds : []);
}

async function readPairingRecovery(sessionId: string): Promise<{ devices: ConnectDeviceDto[]; outcome: ConnectPairingOutcomeDto }> {
  // Read the outcome first and devices second: enrollment commits both atomically, so this order
  // cannot observe the terminal outcome before the device row it was committed with.
  const outcome = await api.getConnectPairingOutcome(sessionId);
  const rawDevices = await api.listConnectDevices({ background: true });
  if (!Array.isArray(rawDevices)) throw new Error('The daemon returned an unexpected shape for devices');
  return {
    devices: rawDevices.map(normalizeConnectDevice).filter((device): device is ConnectDeviceDto => device !== null),
    outcome,
  };
}

function isTerminalPairingOutcome(outcome: { status: string; resolved_at?: string | null }): boolean {
  return Boolean(outcome.resolved_at) && outcome.status !== 'pending' && outcome.status !== 'approved';
}

export function WorkspaceProvider({ children }: { children: ReactNode }) {
  const [state, dispatch] = useReducer(workspaceReducer, undefined, createInitialWorkspaceState);
  // Incremented when an auth transition fails but the workspace remains live. The websocket
  // effect depends on it, forcing a fresh connection whose captured epoch matches the still-
  // current auth world instead of leaving the old socket permanently deaf.
  const [authSocketResetNonce, setAuthSocketResetNonce] = useState(0);
  const authSocketResetSeenRef = useRef(authSocketResetNonce);
  const socketMissedEventsRef = useRef(false);
  const stateRef = useRef(state);
  const mountedRef = useRef(true);
  const hydrateRunRef = useRef(0);
  const authEpochRef = useRef(0);
  // Order list starts and accepted events on the same clock, even in one React batch.
  // A previous world's late completion cannot close the current world's read window.
  const agentReadsRef = useRef({ epoch: 0, active: 0, revision: 0 });
  const beginAgentRead = useCallback(() => {
    if (agentReadsRef.current.epoch !== authEpochRef.current) {
      agentReadsRef.current = { epoch: authEpochRef.current, active: 0, revision: 0 };
    }
    const reads = agentReadsRef.current;
    reads.active += 1;
    return {
      revision: ++reads.revision,
      finish() {
        reads.active -= 1;
        if (!reads.active && reads.epoch === authEpochRef.current) dispatch({ type: 'agent-reads-settled' });
      },
    };
  }, []);
  const authTransitionQueueRef = useRef<Promise<void>>(Promise.resolve());
  const authTransitionEntriesRef = useRef(new Set<{ abandon: (error: Error) => void }>());
  const noticeIdRef = useRef(0);
  const busyRef = useRef(new Set<string>());
  /** Opaque vault references awaiting a successful resolve. Deliberately outside React state. */
  const vaultRefsRef = useRef(new Map<string, unknown>());
  const demoTimersRef = useRef(new Set<number>());
  const seenPairingApprovalsRef = useRef<Set<string> | null>(null);
  const announcedPairingExpiryRef = useRef<string | null>(null);
  const announcedPairedDeviceRef = useRef<string | null>(null);
  const panelMutationEpochsRef = useRef<PanelMutationEpochs>({});
    // Per-PR invalidation attempt state: which advertised generation is being chased, how many
  // attempts have failed, and when the next retry may fire. Cleared on success, on world/cache
  // resets, and for PRs no longer listed — never a permanent suppression.
  const invalidatedGuideSeqRef = useRef(new Map<string, { advertisedSeq: number; failures: number; retryTimer: ReturnType<typeof setTimeout> | null }>());
  // Synchronous mirror of the reducer-accepted cached guide per PR. Updated in the same
  // synchronous block that dispatches every cache write, using the same pure acceptance rule
  // the reducer applies — so acceptance decisions in the load chain never depend on React
  // render timing. Cleared wherever the cache itself resets.
  const prGuideAcceptedRef = useRef(new Map<string, { head_sha?: string | null; generation_seq?: number | null }>());
  const prGuideLoadEntriesRef = useRef(new Map<string, PrGuideLoadEntry>());
  const announcedStaleGuideEpisodesRef = useRef(new Set<string>());
  stateRef.current = state;

  useEffect(() => {
    mountedRef.current = true;
    const demoTimers = demoTimersRef.current;
    return () => {
      mountedRef.current = false;
      demoTimers.forEach((timer) => window.clearTimeout(timer));
      demoTimers.clear();
    };
  }, []);

  const notify = useCallback((message: string, tone: NoticeTone = 'info') => {
    noticeIdRef.current += 1;
    dispatch({ type: 'push-notice', notice: { id: noticeIdRef.current, tone, message } });
  }, []);


  const reconcilePairingOutcome = useCallback(async (sessionId: string): Promise<boolean> => {
    const { devices, outcome } = await readPairingRecovery(sessionId);
    if (!mountedRef.current) return false;
    dispatch({ type: 'set-connect-devices', devices });
    if (outcome.resolved_at) {
      dispatch({ type: 'pairing-outcome', outcome });
    }
    const enrolledDeviceVisible = outcome.status !== 'enrolled'
      || devices.some((device) => device.device_id === outcome.device_id && device.trust_state === 'trusted' && !device.revoked);
    const awaitingAck = outcome.status === 'enrolled' && outcome.post_commit_stage === 'enrollment_committed';
    return isTerminalPairingOutcome(outcome) && enrolledDeviceVisible && !awaitingAck;
  }, []);

  // Pairing approval arrival is a security-relevant event, not card chrome. Announce it once here;
  // the persistent approval cards themselves remain ordinary content.
  useEffect(() => {
    const openPairingApprovals = state.attention.filter((item) => !item.resolved_at && isPairingApprovalItem(item));
    if (!seenPairingApprovalsRef.current) {
      seenPairingApprovalsRef.current = new Set(openPairingApprovals.map((item) => item.id));
      return;
    }
    for (const item of openPairingApprovals) {
      if (seenPairingApprovalsRef.current.has(item.id)) continue;
      seenPairingApprovalsRef.current.add(item.id);
      const parsed = parsePairingApprovalSummary(item.summary);
      const subject = parsed ? ` for “${parsed.label}” (${parsed.deviceId})` : ` “${item.title}” (${item.id})`;
      notify(`Device pairing approval waiting${subject}. Compare the safety code before approving.`, 'info');
    }
  }, [state.attention, notify]);

  // Expiry belongs to the workspace, not the Connect route: the one-time QR/PSK material leaves
  // memory on time even when the viewer is looking at another page.
  useEffect(() => {
    const active = state.activePairing;
    if (!active) return;
    const sessionId = active.offer.session_id;
    const expiresAtMs = Date.parse(active.offer.expires_at);
    const expire = () => {
      const current = stateRef.current.activePairing;
      if (!current || current.offer.session_id !== sessionId) return;
      if (current.postCommitStage === 'enrollment_committed') {
        dispatch({
          type: 'end-pairing',
          reason: 'paired',
          deviceId: current.approvedDeviceId,
          postCommitStage: 'enrollment_committed',
        });
      } else {
        dispatch({ type: 'end-pairing', reason: 'expired' });
      }
      // A commit can win just before local expiry while its broadcast is lost. Do one final
      // outcome+device read immediately; the bounded recovery effect below covers late visibility.
      void reconcilePairingOutcome(sessionId).catch(() => undefined);
      if (announcedPairingExpiryRef.current !== sessionId) {
        announcedPairingExpiryRef.current = sessionId;
        notify('Pairing session expired. The QR and pairing material were discarded; start a new session to try again.', 'info');
      }
    };
    if (!Number.isFinite(expiresAtMs) || expiresAtMs <= Date.now()) {
      expire();
      return;
    }
    const timer = window.setTimeout(expire, expiresAtMs - Date.now());
    return () => window.clearTimeout(timer);
  }, [state.activePairing?.offer.session_id, state.activePairing?.offer.expires_at, notify, reconcilePairingOutcome]);

  // Expiry is when a narrowly committed enrollment is most likely to lose its broadcast. Keep a
  // short bounded recovery poll for locally expired sessions; terminal outcomes stop it.
  useEffect(() => {
    const end = state.pairingEnd;
    if (!end || state.connectionMode !== 'live' || end.reason !== 'expired') return;
    const endedAt = Date.parse(end.endedAt);
    if (!Number.isFinite(endedAt)) return;
    const deadline = endedAt + 30_000;
    if (Date.now() >= deadline) return;
    let stopped = false;
    let timer: number | undefined;
    const poll = async () => {
      if (stopped || Date.now() >= deadline) return;
      try {
        const terminal = await reconcilePairingOutcome(end.sessionId);
        if (terminal) return;
      } catch {
        // The ordinary live reconnect/hydration path retries recovery after transient outages.
      }
      if (!stopped && Date.now() < deadline) {
        timer = window.setTimeout(() => void poll(), 1_000);
      }
    };
    void poll();
    return () => {
      stopped = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [state.pairingEnd?.sessionId, state.pairingEnd?.reason, state.pairingEnd?.endedAt, state.connectionMode, reconcilePairingOutcome]);

  // Only the approved device id can settle the session. When the daemon reports explicit
  // post-commit progression (`enrollment_committed`), wait for cryptographic
  // `device_acknowledged` or `ready` before declaring the pairing ceremony complete.
  useEffect(() => {
    const active = state.activePairing;
    const approvedDeviceId = active?.approvedDeviceId;
    if (!active || !approvedDeviceId || active.baselineDeviceIds.includes(approvedDeviceId)) return;
    const device = state.connectDevices.find((candidate) => candidate.device_id === approvedDeviceId && candidate.trust_state === 'trusted' && !candidate.revoked);
    if (!device) return;
    const deviceStage = normalizePairingPostCommitStage(device.pairing_stage);
    const effectiveStage = deviceStage === 'ready'
      ? 'ready'
      : deviceStage === 'device_acknowledged' || active.postCommitStage === 'device_acknowledged'
        ? (active.postCommitStage === 'ready' ? 'ready' : 'device_acknowledged')
        : (deviceStage ?? active.postCommitStage);
    if (effectiveStage === 'enrollment_committed') return;
    dispatch({
      type: 'end-pairing',
      reason: 'paired',
      deviceId: approvedDeviceId,
      postCommitStage: effectiveStage,
    });
    const announcementKey = `${active.offer.session_id}:${approvedDeviceId}`;
    if (announcedPairedDeviceRef.current !== announcementKey) {
      announcedPairedDeviceRef.current = announcementKey;
      notify(`Device paired: ${device.name} now appears in Paired devices. Its fingerprint is shown for audit.`, 'success');
    }
  }, [state.activePairing, state.connectDevices, notify]);

  const fail = useCallback(
    (what: string, error: unknown) => {
      const hint = isUnauthorizedError(error) ? ' — the daemon token may have changed. Refresh to unlock.' : '';
      notify(`${what}: ${describeError(error)}${hint}`, 'error');
    },
    [notify],
  );

  /** One in-flight run per key, so double taps cannot submit a mutation twice. */
  const runExclusive = useCallback(async (key: string, task: () => Promise<boolean>): Promise<boolean> => {
    if (busyRef.current.has(key)) return false;
    busyRef.current.add(key);
    dispatch({ type: 'set-busy', key, busy: true });
    try {
      return await task();
    } finally {
      busyRef.current.delete(key);
      dispatch({ type: 'set-busy', key, busy: false });
    }
  }, []);

  const isLive = () => stateRef.current.connectionMode === 'live';

  const hydrationActiveRef = useRef(0);
  const activeHydrationEpochRef = useRef<number | null>(null);
  const boundaryHydrationQueuedRef = useRef(false);
  const signOutRecoveryRef = useRef<Promise<boolean> | null>(null);
  const hydrateWorkspace = useCallback(async () => {
    hydrateRunRef.current += 1;
    const run = hydrateRunRef.current;
    hydrationActiveRef.current += 1;
    const authEpoch = authEpochRef.current;
    activeHydrationEpochRef.current = authEpoch;
    const current = () => mountedRef.current && run === hydrateRunRef.current && authEpoch === authEpochRef.current;
    dispatch({ type: 'set-refreshing', refreshing: true });
    let agentRead: ReturnType<typeof beginAgentRead> | undefined;
    try {
    await ensureRuntimeConfig(true);
    // Cookie sessions survive reloads without persisting the bearer token. A Tauri/bootstrap token,
    // when present in memory, is exchanged before the control-plane snapshot is requested.
    await api.bootstrapAuthSession().catch(() => undefined);
    if (!current()) return;
    const before = stateRef.current;
    agentRead = beginAgentRead();
    const result = await loadWorkspaceSnapshotWithFallback(api, {
      previous: before.connectionMode === 'live' ? snapshotFromState(before) : undefined,
      mutationEpochs: before.panelMutationEpochs,
      focusAgentId: before.selectedAgentId,
      focusThreadId: before.selectedThreadId,
    });
    if (!current()) return;
    if (result.mode === 'demo' && stateRef.current.everLive) {
      dispatch({ type: 'daemon-unreachable' });
      return;
    }
    if (result.mode === 'demo' && stateRef.current.connectionMode === 'demo') {
      // Still offline: keep whatever the viewer has been playing with.
      dispatch({ type: 'set-refreshing', refreshing: false });
      return;
    }
    // A hydration that changes the world mode is a world boundary: every in-flight load epoch
    // captured before it is dead. Same-mode refreshes are the same world — restarted/replaced
    // daemons are instead caught the moment any response or websocket hello carries a different
    // server boot id, long before and independently of any snapshot completing.
    if (result.mode !== before.connectionMode) {
      authEpochRef.current += 1;
      const attempts = invalidatedGuideSeqRef.current;
      for (const entry of attempts.values()) {
        if (entry.retryTimer) clearTimeout(entry.retryTimer);
      }
      attempts.clear();
      prGuideAcceptedRef.current.clear();
    }
    const signInLinkRedeemed = result.mode === 'live' && takeSignInLinkRedeemed();
    if (signInLinkRedeemed) setExplicitlyLocked(false);
    dispatch({ type: 'hydrate', result, agentStatusRevision: agentRead.revision, resetGuides: result.mode !== before.connectionMode });
    if (signInLinkRedeemed) notify("You're signed in.", 'success');
    const endedPairing = before.pairingEnd;
    if (result.mode === 'live' && endedPairing && endedPairing.reason !== 'paired') {
      void reconcilePairingOutcome(endedPairing.sessionId).catch(() => undefined);
    }
    if (result.mode === 'live') void flushOfflineOutbox().catch(() => undefined);
    } finally {
      agentRead?.finish();
      hydrationActiveRef.current -= 1;
      // At most one trailing boundary hydration: alternating-world evidence coalesces here
      // instead of stacking unboundedly, and each rerun re-reads the live state of the world.
      if (hydrationActiveRef.current === 0 && boundaryHydrationQueuedRef.current && mountedRef.current) {
        boundaryHydrationQueuedRef.current = false;
        void hydrateWorkspace();
      }
    }
  }, [beginAgentRead, reconcilePairingOutcome]);

  useEffect(() => {
    void hydrateWorkspace();
  }, [hydrateWorkspace]);

  // A 401/403 anywhere (expired cookie, rotated bearer, missing CSRF after an older daemon's
  // refresh) is authentication truth, not a panel-local rendering error. Rehydrate through the
  // central loader, but coalesce concurrent failures: a locked daemon rejects every panel request,
  // and naive recursion would otherwise turn one lockout into an unbounded hydrate storm.
  const authRefreshInFlightRef = useRef(false);
  useEffect(() => api.subscribeAuthFailure(() => {
    if (authRefreshInFlightRef.current) return;
    authRefreshInFlightRef.current = true;
    void hydrateWorkspace().finally(() => {
      authRefreshInFlightRef.current = false;
    });
  }), [hydrateWorkspace]);

  const loadThread = useCallback(async (threadId: string) => {
    const authEpoch = authEpochRef.current;
    dispatch({ type: 'thread-loading', threadId });
    try {
      const data = await loadThreadData(api, threadId);
      if (mountedRef.current && authEpoch === authEpochRef.current) dispatch({ type: 'thread-loaded', threadId, ...data });
    } catch (error) {
      if (mountedRef.current && authEpoch === authEpochRef.current) dispatch({ type: 'thread-failed', threadId, error: describeError(error) });
    }
  }, []);

  const selectedThreadStatus = state.selectedThreadId ? state.threadStatus[state.selectedThreadId] : undefined;
  useEffect(() => {
    if (state.connectionMode !== 'live' || !state.selectedThreadId || selectedThreadStatus) return;
    void loadThread(state.selectedThreadId);
  }, [state.connectionMode, state.selectedThreadId, selectedThreadStatus, loadThread]);

  useEffect(() => {
    if (state.connectionMode !== 'live') {
      dispatch({ type: 'live-socket', status: 'off' });
      return;
    }
    let closed = false;
    let retry: number | undefined;
    let attempt = 0;
    // Reinstalling this effect for an auth reset itself creates a close/open gap, so the first
    // replacement `open` owes the same catch-up hydration as a network reconnect. The duty is
    // held in a ref because teardown would otherwise discard an already-pending reconnect duty.
    if (authSocketResetSeenRef.current !== authSocketResetNonce) {
      authSocketResetSeenRef.current = authSocketResetNonce;
      socketMissedEventsRef.current = true;
    }
    // Each connection is its own object: its generation, its own hello boot id, and its own
    // lifecycle never mix across sockets. `activeConn` is the single connecting-or-live
    // connection — connect() is single-flight, so there is never more than one.
    type Conn = {
      socket: WebSocket;
      generation: number;
      helloBootId: string | null;
      epoch: number;
      deliberateClose: boolean;
    };
    let activeConn: Conn | null = null;

    const closeForeign = (conn: Conn, reconnectImmediately: boolean) => {
      // A deliberate close is not a connection failure: no backoff applies, and the onclose
      // path must not schedule a retry on top of the intentional fresh connection.
      conn.deliberateClose = true;
      conn.socket.onclose = null;
      conn.socket.close();
      if (activeConn === conn) activeConn = null;
      if (retry !== undefined) {
        window.clearTimeout(retry);
        retry = undefined;
      }
      socketMissedEventsRef.current = true;
      if (reconnectImmediately && !closed) void connect();
    };

    const connect = async () => {
      if (closed || activeConn) return; // single-flight: at most one connecting-or-live socket
      const config = await ensureRuntimeConfig(attempt > 0);
      if (closed || activeConn) return;
      dispatch({ type: 'live-socket', status: attempt > 0 ? 'reconnecting' : 'connecting' });
      const socket = new WebSocket(websocketUrl(config));
      // Captured per CONNECTION, not per effect install: a reconnect after any world transition
      // is a fresh connection into the current world. The hello may move the epoch forward —
      // the connection whose hello establishes the accepted world adopts that world.
      const conn: Conn = {
        socket,
        // The handshake's world generation is bound now: a hello completing after HTTP already
        // proved a newer world is straggler evidence from a connection rooted in the dead world,
        // never fresh proof that the dead world became current again.
        generation: api.getWorldGeneration(),
        helloBootId: null,
        epoch: authEpochRef.current,
        deliberateClose: false,
      };
      activeConn = conn;
      socket.onopen = () => {
        attempt = 0;
        dispatch({ type: 'live-socket', status: 'open' });
        if (socketMissedEventsRef.current) {
          // Anything broadcast while we were away is gone, so reload the durable state.
          socketMissedEventsRef.current = false;
          void hydrateWorkspace();
        }
      };
      socket.onmessage = (message) => {
        let event: WsServerEvent;
        try {
          event = JSON.parse(message.data as string) as WsServerEvent;
        } catch {
          return;
        }
        // The hello is world identity, not an ordering fact: report it even when this
        // connection's own epoch is stale — a hot daemon replacement is precisely that
        // situation.
        if (event.type === 'server_hello') {
          // Record this connection's hello BEFORE any boundary or rebind logic can run:
          // reportDaemonBootId may synchronously fire the rebind listener, and the listener
          // must already see this hello — it is the proof of the accepted world, never a
          // foreign socket to close.
          conn.helloBootId = event.boot_id;
          if (conn.generation !== api.getWorldGeneration()) {
            // The world already moved while this handshake was in flight. Whatever this hello
            // carries is straggler evidence: it is never evaluated, never adopted, and the
            // connection itself is closed as a straggler — the close path reconnects into the
            // currently accepted world.
            conn.helloBootId = null;
            closeForeign(conn, true);
            return;
          }
          api.reportDaemonBootId(event.boot_id);
          // A connection whose hello matches the accepted world belongs to that world — even
          // when this very hello caused the boundary that advanced the epoch. Its events must
          // never be made stale by the world change it itself proved.
          if (api.getAcceptedBootId() === event.boot_id) conn.epoch = authEpochRef.current;
          return;
        }
        if (conn.epoch !== authEpochRef.current) return;
        // Once a hello established this connection's world, later drift (a boot boundary proven
        // over HTTP, for instance) means these events belong to a foreign world: drop them.
        if (conn.helloBootId !== null && conn.helloBootId !== api.getAcceptedBootId()) return;
        const reads = agentReadsRef.current;
        const agentStatusRevision = event.type === 'agent_status_changed' && reads.active && reads.epoch === conn.epoch
          ? ++reads.revision : undefined;
        dispatch({ type: 'ws-event', event, agentStatusRevision });
      };
      socket.onclose = () => {
        if (closed || conn.deliberateClose || activeConn !== conn) return;
        activeConn = null;
        socketMissedEventsRef.current = true;
        attempt += 1;
        dispatch({ type: 'live-socket', status: 'reconnecting' });
        retry = window.setTimeout(() => {
          retry = undefined;
          void connect();
        }, reconnectDelayMs(attempt));
      };
    };

    void connect();
    // A boundary proven over HTTP makes every socket whose hello world is not the accepted
    // world foreign: dropping its events is necessary but not sufficient — a still-open
    // old-world socket (a draining process keeps it alive) must be actively closed so the
    // reconnect path opens a fresh connection into the accepted world. A connection whose
    // hello IS the accepted world — including the very connection whose hello first proved
    // it — is never closed here.
    const unsubscribeRebind = api.subscribeBootIdChange(() => {
      const conn = activeConn;
      if (conn && conn.helloBootId !== null && conn.helloBootId !== api.getAcceptedBootId()) {
        closeForeign(conn, true);
      }
    });
    return () => {
      closed = true;
      unsubscribeRebind();
      if (retry !== undefined) window.clearTimeout(retry);
      if (activeConn) {
        activeConn.deliberateClose = true;
        activeConn.socket.onclose = null;
        activeConn.socket.close();
        activeConn = null;
      }
    };
  }, [state.connectionMode, hydrateWorkspace, authSocketResetNonce]);

  // The desktop app may still be starting its daemon, so keep looking for it from demo mode.
  useEffect(() => {
    if (state.connectionMode !== 'demo' || !isTauriRuntime()) return;
    const timer = window.setInterval(() => {
      void ensureRuntimeConfig(true)
        .then(() => isDaemonHealthy(api))
        .then((healthy) => {
          if (healthy && mountedRef.current) void hydrateWorkspace();
        });
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [state.connectionMode, hydrateWorkspace]);

  const setActiveView = useCallback((view: ViewKey) => dispatch({ type: 'set-view', view }), []);
  const selectAgent = useCallback((agentId: string) => dispatch({ type: 'select-agent', agentId }), []);
  const selectThread = useCallback((threadId: string) => dispatch({ type: 'select-thread', threadId }), []);
  const openThread = useCallback((thread: Thread) => {
    dispatch({ type: 'upsert-thread', thread });
    dispatch({ type: 'select-thread', threadId: thread.id });
  }, []);
  const selectMission = useCallback((missionId: string | null) => dispatch({ type: 'select-mission', missionId }), []);
  const setTheme = useCallback((theme: ThemeKey) => {
    writePref(THEME_PREF_KEY, theme);
    dispatch({ type: 'set-theme', theme });
  }, []);
  const setBackdrop = useCallback((backdrop: BackdropKey) => {
    writePref(BACKDROP_PREF_KEY, backdrop);
    dispatch({ type: 'set-backdrop', backdrop });
  }, []);
  const setSidebarOpen = useCallback((open: boolean) => dispatch({ type: 'set-sidebar-open', open }), []);
  const openStudio = useCallback((agentId: string | null, prefill?: StudioPrefill) => dispatch({ type: 'open-studio', agentId, prefill }), []);
  const closeStudio = useCallback(() => dispatch({ type: 'close-studio' }), []);
  const requestCloseStudio = useCallback((hash: string | null = null) => dispatch({ type: 'request-close-studio', hash }), []);
  const cancelStudioCloseGuard = useCallback(() => dispatch({ type: 'cancel-close-studio' }), []);
  const clearPendingStudioClose = useCallback(() => dispatch({ type: 'clear-pending-studio-close' }), []);
  const setStudioDirty = useCallback((dirty: boolean) => dispatch({ type: 'set-studio-dirty', dirty }), []);
  const dismissNotice = useCallback((id: number) => dispatch({ type: 'dismiss-notice', id }), []);
  const seedComposer = useCallback((text: string) => dispatch({ type: 'seed-composer', text, nonce: Date.now() }), []);
  const openAddProject = useCallback(() => dispatch({ type: 'open-add-project' }), []);
  const closeAddProject = useCallback(() => dispatch({ type: 'close-add-project' }), []);
  const openProjectDetail = useCallback((projectId: string) => dispatch({ type: 'open-project-detail', projectId }), []);
  const clearProjectDetailRequest = useCallback((nonce: number) => dispatch({ type: 'clear-project-detail-request', nonce }), []);
  const createProject = useCallback(async (input: CreateProjectRequest): Promise<ProjectSummary> => {
    const project = stateRef.current.connectionMode === 'live'
      ? (await api.createProject(input)).project
      : createOfflineProject(input);
    dispatch({ type: 'upsert-project', project });
    return project;
  }, []);
  const upsertProject = useCallback((project: ProjectSummary) => dispatch({ type: 'upsert-project', project }), []);
  const removeProject = useCallback((projectId: string) => dispatch({ type: 'remove-project', projectId }), []);

  const togglePin = useCallback((agentId: string) => {
    const current = effectivePinnedIds(stateRef.current);
    const next = current.includes(agentId) ? current.filter((id) => id !== agentId) : [...current, agentId];
    writePref(PINNED_PREF_KEY, JSON.stringify(next));
    dispatch({ type: 'set-pinned', agentIds: next });
  }, []);

  const authTransitionsInFlightRef = useRef(0);

  // The cancellation half of every guide-world boundary: dead chains are dropped with their
  // trailing waiters RESOLVED (never left pending behind a hung dead-world request), retry
  // attempts/timers and the accepted mirror clear, and the reducer resets both the cache and
  // the in-flight markers. Shared by boot-id boundaries and explicit auth transitions.
  const cancelGuideWorldWork = useCallback(() => {
    for (const entry of prGuideLoadEntriesRef.current.values()) {
      if (entry.trailing) {
        entry.trailing.resolve(null);
        entry.trailing = null;
      }
    }
    prGuideLoadEntriesRef.current.clear();
    const attempts = invalidatedGuideSeqRef.current;
    for (const entry of attempts.values()) {
      if (entry.retryTimer) clearTimeout(entry.retryTimer);
    }
    attempts.clear();
    prGuideAcceptedRef.current.clear();
    dispatch({ type: 'guide-world-reset' });
  }, []);

  const serializeAuthTransition = useCallback(<T,>(operation: (cancelled: { readonly cancelled: boolean }) => Promise<T>): Promise<T> => {
    authEpochRef.current += 1;
    // Every serialized auth transition — sign-out, lock, unlock attempt — abandons the chains
    // of the world it leaves behind, exactly like a boot-id boundary. The cancellation is safe
    // even when an unlock attempt fails: the world stays locked, nothing is visible, and the
    // next successful entry revalidates with one bounded refetch.
    cancelGuideWorldWork();
    authTransitionsInFlightRef.current += 1;
    // Cancellable, exactly like the api-level auth queue it wraps: the chain advances when this
    // entry settles for ANY reason — completion, failure, or abandonment at an accepted boot
    // boundary — so a transition whose inner work hung on the dead world can never jam the
    // queue, and no waiter is ever left pending.
    let abandonFn: (error: Error) => void = () => undefined;
    const entry = { abandon: (error: Error) => abandonFn(error) };
    const run = new Promise<T>((resolve, reject) => {
      let settled = false;
      let releaseChain!: () => void;
      // Cooperative cancellation: abandonment marks the token BEFORE rejecting, and the
      // operation body checks it after every await and before every mutation — an abandoned
      // transition mutates nothing and emits nothing, however late its awaits complete.
      const token = { cancelled: false };
      const chainReleaser = new Promise<void>((release) => { releaseChain = release; });
      const settle = (complete: () => void) => {
        if (settled) return;
        settled = true;
        authTransitionEntriesRef.current.delete(entry);
        authTransitionsInFlightRef.current -= 1;
        releaseChain();
        complete();
      };
      abandonFn = (error) => {
        token.cancelled = true;
        settle(() => reject(error));
      };
      authTransitionEntriesRef.current.add(entry);
      const start = async () => {
        if (settled) return; // abandoned while still queued: never starts
        try {
          const value = await operation(token);
          settle(() => resolve(value));
        } catch (error) {
          settle(() => reject(error instanceof Error ? error : new Error(String(error))));
        }
      };
      const turn = authTransitionQueueRef.current.then(start, start);
      authTransitionQueueRef.current = chainReleaser;
      void turn;
    });
    return run;
  }, [cancelGuideWorldWork]);

  // The world epoch advances on EVERY auth/world transition: at the start of every serialized
  // auth transition (sign-out, lock, unlock) and whenever a hydration result — live or locked —
  // is about to be published. Any guide load or regeneration completion carrying an older epoch
  // belongs to a dead world and is discarded without writes or accounting.

  const unlockDaemon = useCallback(
    async (token: string, _remember: boolean) => {
      try {
        return await serializeAuthTransition(async (cancelled) => {
      // `_remember` is retained for the existing UI contract but deliberately ignored: durable
      // authentication is the daemon-owned HttpOnly cookie, never browser key/value storage.
      // A failed attempt must not re-enable ambient host/Tauri bootstrap credentials.
      const dead = () => cancelled.cancelled;
      try {
        await api.createAuthSession(token);
      } catch (error) {
        if (dead()) throw error;
        api.clearAuthSession();
        notify(
          error instanceof WorldMismatchError
            ? 'The daemon changed while unlocking. Try again.'
            : isUnauthorizedError(error) ? 'The daemon rejected that token.' : describeError(error),
          'error',
        );
        return false;
      }
      if (dead()) throw new WorldMismatchError();
      const result = await loadWorkspaceSnapshotWithFallback(api);
      if (dead() || !mountedRef.current) return false;
      if (result.mode !== 'live') {
        api.clearAuthSession();
        notify(result.mode === 'locked' ? 'The daemon rejected that token.' : 'The daemon is not reachable right now.', 'error');
        return false;
      }
      // Cancellation is cooperative: the lock flag, the dispatch, and the notice all belong to
      // the world this transition started in — an abandoned transition emits nothing.
      if (dead()) throw new WorldMismatchError();
      setExplicitlyLocked(false);
      if (dead()) throw new WorldMismatchError();
      authEpochRef.current += 1;
      dispatch({ type: 'hydrate', result });
      void flushOfflineOutbox().catch(() => undefined);
      notify('Signed in.', 'success');
      return true;
        });
      } catch (error) {
        // The workspace-level boundary abandonment rejects the outer transition before the
        // operation's own catch can run, so the honest copy must be guaranteed here.
        if (error instanceof WorldMismatchError) {
          notify('The daemon changed while unlocking. Try again.', 'error');
          return false;
        }
        throw error;
      }
    },
    [notify, serializeAuthTransition],
  );

  const resyncLiveSocketAfterFailedTransition = useCallback(() => {
    if (stateRef.current.connectionMode === 'live') setAuthSocketResetNonce((value) => value + 1);
  }, []);

  const signOut = useCallback(async () => {
    // The teardown generation advances synchronously with the user's choice, before this
    // transition can queue behind an in-flight redemption. A retryable pre-sign-out redemption
    // therefore cannot resurrect its one-time code after the logout request completes.
    clearPendingSignInCode();
    // Whether the in-transition revocation completed before any boundary: a success revokes,
    // and a 401 means the server already considers the credential invalid — either way no retry
    // is owed in the next world.
    let firstRevocationConfirmed = false;
    try {
      return await serializeAuthTransition(async (cancelled) => {
        // Suppress new ambient bootstrap exchanges before revocation starts; serialized auth operations
        // then let any already-running exchange finish so logout can revoke the session it minted.
        // Invalidating hydration is equally important: pre-revocation panel responses must not be
        // allowed to dispatch a stale live snapshot after the user has signed out.
        const dead = () => cancelled.cancelled;
        hydrateRunRef.current += 1;
        authEpochRef.current += 1;
        setExplicitlyLocked(true);
        try {
          await api.logoutAuthSession();
          firstRevocationConfirmed = true;
        } catch (error) {
          // A world mismatch or abort is owned by the outer boundary handler: it emits the one
          // honest notice. A 401 means the server already considers the cookie/session invalid.
          // Other failures are uncertain: the HttpOnly cookie may still be valid, so claiming
          // sign-out would be false.
          if (dead() || error instanceof WorldMismatchError) throw error;
          if (!(error instanceof ApiError) || error.status !== 401) {
            fail('Server-side sign-out could not be confirmed. This browser may still have workspace access', error);
            resyncLiveSocketAfterFailedTransition();
            return false;
          }
          firstRevocationConfirmed = true;
        }
        if (dead()) throw new WorldMismatchError();
        setSessionToken(null);
        api.clearAuthSession();
        // Revocation is the auth epoch boundary. Any hydration started while logout was pending may
        // still be using pre-revocation bootstrap/snapshot responses, so invalidate it once more
        // before loading the post-sign-out truth.
        hydrateRunRef.current += 1;
        authEpochRef.current += 1;
        const result = await loadWorkspaceSnapshotWithFallback(api).catch(() => null);
        if (dead()) throw new WorldMismatchError();
        if (result) {
          authEpochRef.current += 1;
          dispatch({ type: 'hydrate', result });
        }
        notify('Signed out. This browser no longer has workspace access.', 'success');
        return true;
      });
    } catch (error) {
      if (!(error instanceof WorldMismatchError)) throw error;
      // The world changed mid-sign-out. The user's intent is unambiguous and survives the
      // boundary: (a) the explicit local lock stays on, (b) every in-memory credential is
      // cleared, and (c) one fresh revocation runs in the ACCEPTED world — a restart that
      // reuses the same database keeps the old session cookie valid, so this revocation
      // matters. Exactly one honest notice, depending on whether it was confirmed.
      // The revocation credentials are captured BEFORE anything is cleared: the server rejects
      // a cookie-authenticated logout without matching CSRF, and the retry must never depend on
      // a concurrent rehydration repopulating auth memory.
      const revocationCredentials = api.captureRevocationCredentials();
      setExplicitlyLocked(true);
      hydrateRunRef.current += 1;
      authEpochRef.current += 1;
      setSessionToken(null);
      api.clearAuthSession();
      // The recovery is its own serialized auth transition in the accepted world: a later
      // unlock queues behind it (never overwritten by its snapshot), a further boundary cancels
      // it cooperatively, and it is counted as in-flight auth work.
      const existingRecovery = signOutRecoveryRef.current;
      if (existingRecovery) return existingRecovery;
      const recoveryPromise = (async () => {
      let revoked = firstRevocationConfirmed;
      let recoveryRevokedBy401 = false;
      let recoveryNotified = false;
      const noticeFor = (confirmed: boolean): [string, 'success' | 'error'] => confirmed
        ? ['The daemon changed while signing out. You are signed out of the current daemon.', 'success']
        : ['The daemon changed while signing out. Server-side revocation could not be confirmed; this browser may still have workspace access.', 'error'];
      try {
        return await serializeAuthTransition(async (cancelled) => {
          const dead = () => cancelled.cancelled;
          if (!revoked) {
            try {
              await api.logoutAuthSession(revocationCredentials);
              revoked = true;
            } catch (retryError) {
              if (dead() || retryError instanceof WorldMismatchError) throw retryError;
              // A 401 proves no valid credential remains in this world: the browser would have
              // attached any still-valid cookie automatically — honestly signed out. A 403
              // csrf_required means the server never processed it: not confirmed.
              recoveryRevokedBy401 = retryError instanceof ApiError && retryError.status === 401;
              revoked = recoveryRevokedBy401;
            }
          }
          if (dead()) throw new WorldMismatchError();
          const result = await loadWorkspaceSnapshotWithFallback(api).catch(() => null);
          if (dead()) throw new WorldMismatchError();
          if (result && mountedRef.current) {
            authEpochRef.current += 1;
            dispatch({ type: 'hydrate', result });
          }
          if (dead()) throw new WorldMismatchError();
          const [copy, tone] = noticeFor(revoked);
          recoveryNotified = true;
          notify(copy, tone);
          return revoked;
        });
      } catch (recoveryError) {
        if (!(recoveryError instanceof WorldMismatchError)) throw recoveryError;
        // A further boundary cancelled the recovery itself. A 401 observed in the older
        // world is not proof about this newest world, so downgrade that one proof class to
        // the honest unconfirmed copy; a successful revocation remains confirmed. Either way
        // this recovery emits exactly one notice.
        const confirmed = recoveryRevokedBy401 ? false : revoked;
        if (!recoveryNotified) {
          const [copy, tone] = noticeFor(confirmed);
          notify(copy, tone);
        }
        return confirmed;
      }
      })();
      signOutRecoveryRef.current = recoveryPromise;
      const clearRecovery = () => {
        if (signOutRecoveryRef.current === recoveryPromise) signOutRecoveryRef.current = null;
      };
      void recoveryPromise.then(clearRecovery, clearRecovery);
      return recoveryPromise;
    }
  }, [fail, notify, resyncLiveSocketAfterFailedTransition, serializeAuthTransition]);

  const signOutEverywhere = useCallback(async () => {
    // Invalidate pre-revoke redemptions before the request enters the serialized auth queue.
    clearPendingSignInCode();
    try {
      return await serializeAuthTransition(async (cancelled) => {
        const dead = () => cancelled.cancelled;
        try {
          await api.revokeAllSessions();
        } catch (error) {
          // Until revoke-all returns 200 the server operation is unconfirmed. Network failures,
          // 5xx responses, and even unexpected 4xx responses leave this browser exactly as it was;
          // the panel owns the visible retry error.
          if (dead() || error instanceof WorldMismatchError) throw error;
          resyncLiveSocketAfterFailedTransition();
          return false;
        }

        // The server confirmed revocation of every browser session. There is no second logout
        // dependency and no network probe in the teardown path: local auth truth, hydration
        // epochs, and the live connection mode all end here, so the websocket effect closes the
        // established socket instead of leaving it authenticated.
        // Do not gate any part of local teardown on the transition still being current. Once
        // the 200 arrived, revocation is a fact; even if a boot boundary abandoned this waiter
        // while the response was in flight, leaving `live` behind would keep the websocket up.
        setExplicitlyLocked(true);
        setSessionToken(null);
        api.clearAuthSession();
        clearPendingSignInCode();
        hydrateRunRef.current += 1;
        authEpochRef.current += 1;
        authEpochRef.current += 1;
        dispatch({
          type: 'hydrate',
          result: createLockedHydrationResult('Signed out of all browsers'),
          resetGuides: true,
        });
        if (!dead()) notify('Signed out of all browsers. This browser no longer has workspace access.', 'success');
        return true;
      });
    } catch (error) {
      if (!(error instanceof WorldMismatchError)) throw error;
      return false;
    }
  }, [notify, resyncLiveSocketAfterFailedTransition, serializeAuthTransition]);

  const probeQuotaNow = useCallback(async () => {
    if (!isLive()) return false;
    try {
      const result = await api.probeQuotaNow();
      if (isOfflineQueueReceipt(result)) notify('Offline — quota probe will replay after reconnect.', 'success');
      else {
        notify('Quota probe requested.', 'success');
        void hydrateWorkspace();
      }
      return true;
    } catch (error) {
      fail('Unable to probe quota', error);
      return false;
    }
  }, [fail, hydrateWorkspace, notify]);

  const syncAcpRegistry = useCallback(async () => {
    if (!isLive()) return false;
    try {
      const result = await api.syncAcpRegistry();
      if (isOfflineQueueReceipt(result)) {
        notify('Offline — ACP registry sync will replay after reconnect.', 'success');
        return true;
      }
      if (result.document && Array.isArray(result.document.agents)) {
        dispatch({
          type: 'set-acp-registry',
          registry: {
            ...result.document,
            source: result.source,
            etag: result.etag ?? null,
            used_cache_fallback: result.used_cache_fallback,
            overridden_agents: result.overridden_agents,
          },
        });
      } else {
        const refreshed = await api.listAcpRegistry();
        dispatch({
          type: 'set-acp-registry',
          registry: {
            ...refreshed,
            source: result.source ?? refreshed.source,
            used_cache_fallback: result.used_cache_fallback ?? refreshed.used_cache_fallback,
          },
        });
      }
      const count = typeof result.agent_count === 'number'
        ? result.agent_count
        : result.document?.agents?.length ?? stateRef.current.acpRegistry?.agents.length ?? 0;
      notify(`ACP registry synced (${count} agents).`, 'success');
      return true;
    } catch (error) {
      fail('Unable to sync the ACP registry', error);
      return false;
    }
  }, [fail, notify]);

  const regenerateWiki = useCallback(async () => {
    if (!isLive()) return false;
    try {
      const current = stateRef.current;
      const repoPath = current.agents.find((agent) => agent.id === current.selectedAgentId)?.workspace_path
        ?? current.agents[0]?.workspace_path;
      if (!repoPath) {
        notify('Choose a droplet workspace before regenerating the wiki.', 'error');
        return false;
      }
      const result = await api.regenerateWiki(repoPath);
      if (isOfflineQueueReceipt(result)) {
        notify('Offline — living wiki regeneration will replay after reconnect.', 'success');
        return true;
      }
      dispatch({ type: 'set-wiki-pages', pages: result.pages });
      notify(`Living wiki regenerated (${result.page_count} pages).`, 'success');
      return true;
    } catch (error) {
      fail('Unable to regenerate the living wiki', error);
      return false;
    }
  }, [fail, notify]);

  const setThreadDraft = useCallback((threadId: string, draft: string) => {
    dispatch({ type: 'set-thread-draft', threadId, draft });
  }, []);

  const allocatePanelMutationEpoch = useCallback((panel: PanelKey): number => {
    const current = Math.max(
      panelMutationEpochsRef.current[panel] ?? 0,
      stateRef.current.panelMutationEpochs[panel] ?? 0,
    );
    const next = current + 1;
    panelMutationEpochsRef.current = { ...panelMutationEpochsRef.current, [panel]: next };
    return next;
  }, []);

  const retryPanel = useCallback(
    async (panel: PanelKey, expectedMutationEpoch?: number) => {
      const authEpoch = authEpochRef.current;
      const agentRead = panel === 'agents' ? beginAgentRead() : undefined;
      const mutationEpoch = expectedMutationEpoch ?? stateRef.current.panelMutationEpochs[panel] ?? 0;
      const current = () => authEpoch === authEpochRef.current;
      dispatch({ type: 'panel-retrying', panel, retrying: true });
      try {
        const data = await PANEL_LOADERS[panel](api);
        if (current()) dispatch({ type: 'panel-loaded', panel, data, mutationEpoch, agentStatusRevision: agentRead?.revision });
        return current();
      } catch (error) {
        if (current()) dispatch({ type: 'panel-failed', panel, error: describeError(error) });
        if (isUnauthorizedError(error)) void hydrateWorkspace();
        return false;
      } finally {
        agentRead?.finish();
        if (current()) dispatch({ type: 'panel-retrying', panel, retrying: false });
      }
    },
    [beginAgentRead, hydrateWorkspace],
  );

  /** Quiet refresh after a mutation. The mutation already succeeded, so failures only mark the panel. */
  const refreshThreadMessages = useCallback(async (threadId: string): Promise<ThreadMessage[] | null> => {
    try {
      const data = await loadThreadData(api, threadId);
      dispatch({ type: 'thread-loaded', threadId, ...data });
      return data.messages;
    } catch {
      return null;
    }
  }, []);

  const deliverLive = useCallback(
    async (send: PendingSend): Promise<boolean> => {
      const before = new Set((stateRef.current.messagesByThread[send.threadId] ?? []).map((message) => message.id));
      try {
        const reply: unknown = await api.sendMessage(send.threadId, send.content, send.mode);
        if (isQueuedReply(reply)) {
          // Not in the history yet: the bubble stays until the message appears there.
          dispatch({ type: 'pending-send-queued', id: send.id });
        } else {
          if (isThreadMessage(reply)) dispatch({ type: 'upsert-message', message: reply });
          dispatch({ type: 'pending-send-removed', id: send.id });
        }
        await refreshThreadMessages(send.threadId);
        return true;
      } catch (error) {
        // The daemon may have saved the message before the agent turn failed. Retrying would duplicate it.
        const history = await refreshThreadMessages(send.threadId);
        const saved = history?.some(
          (message) => message.role === 'user' && message.content === send.content && !before.has(message.id),
        );
        if (saved) {
          dispatch({ type: 'pending-send-removed', id: send.id });
          fail('Your message was saved, but the agent turn failed', error);
          return false;
        }
        const uncertain = history === null || (error instanceof ApiError && error.status === 0);
        dispatch({
          type: 'pending-send-failed',
          id: send.id,
          error: uncertain
            ? 'Lost contact with the daemon, so delivery is unconfirmed. Check the thread before retrying.'
            : describeError(error),
        });
        fail('Message not delivered', error);
        return false;
      }
    },
    [fail, refreshThreadMessages],
  );

  const sendDemo = useCallback((thread: Thread, content: string, mode: MessageMode) => {
    const existing = stateRef.current.messagesByThread[thread.id] ?? [];
    dispatch({
      type: 'upsert-message',
      message: demoMessage(thread.id, existing.length + 1, 'user', content, { queue_mode: mode }),
    });
    dispatch({ type: 'update-agent-status', agentId: thread.agent_id, status: 'CODING' });
    const timer = window.setTimeout(() => {
      demoTimersRef.current.delete(timer);
      const latest = stateRef.current.messagesByThread[thread.id] ?? [];
      const opening =
        mode === 'steer'
          ? 'Demo reply: I would steer the active turn now.'
          : mode === 'restart'
            ? 'Demo reply: I would restart this turn with a fresh context.'
            : 'Demo reply: I would queue this behind the current turn.';
      dispatch({
        type: 'upsert-message',
        message: demoMessage(thread.id, latest.length + 1, 'assistant', `${opening} Nothing ran — this is the offline demo. 💧`, {
          queue_mode: mode,
          demo: true,
        }),
      });
      dispatch({ type: 'update-agent-status', agentId: thread.agent_id, status: 'WAITING_FOR_CHILDREN' });
    }, 650);
    demoTimersRef.current.add(timer);
  }, []);

  const sendMessage = useCallback(
    async (content: string, mode: MessageMode) => {
      const trimmed = content.trim();
      if (!trimmed) return false;
      const current = stateRef.current;
      const thread = current.threads.find((item) => item.id === current.selectedThreadId);
      if (!thread) {
        notify('Open a chat thread first.', 'error');
        return false;
      }
      dispatch({ type: 'viewer-sent' });
      if (current.connectionMode !== 'live') {
        sendDemo(thread, trimmed, mode);
        return true;
      }
      // No global "sending" lock: queueing or steering during a running turn is the whole point.
      const send: PendingSend = { id: uid('send'), threadId: thread.id, content: trimmed, mode, status: 'sending' };
      dispatch({ type: 'pending-send', send });
      return deliverLive(send);
    },
    [deliverLive, notify, sendDemo],
  );

  const retryPendingSend = useCallback(
    async (id: string) => {
      const send = stateRef.current.pendingSends.find((item) => item.id === id);
      if (!send || send.status !== 'failed') return false;
      const retry: PendingSend = { ...send, status: 'sending', error: undefined };
      dispatch({ type: 'pending-send', send: retry });
      return deliverLive(retry);
    },
    [deliverLive],
  );

  const dismissPendingSend = useCallback((id: string) => dispatch({ type: 'pending-send-removed', id }), []);

  const createSideThread = useCallback(
    async (title?: string, options?: CreateSideThreadOptions): Promise<Thread | null> => {
      const current = stateRef.current;
      const agent = current.agents.find((item) => item.id === (options?.agentId ?? current.selectedAgentId));
      if (!agent) return null;
      const base = current.threads.find((item) => item.id === current.selectedThreadId && item.agent_id === agent.id);
      const projectId = options?.projectId ?? null;
      const projectRepoPath = options?.repoPath?.trim() || null;
      const count = current.threads.filter((thread) => thread.agent_id === agent.id && thread.parent_thread_id).length + 1;
      const threadTitle = title ?? (projectId ? `📁 ${agent.name} project thread` : `🧵 Side thread #${count}`);
      let created: Thread | null = null;
      await runExclusive('fork', async () => {
        try {
          if (current.connectionMode !== 'live') {
            created = makeDemoThread(agent, threadTitle, projectId ? null : base?.id ?? null);
            if (projectId) created = { ...created, project_id: projectId, repo_path: projectRepoPath ?? created.repo_path, worktree_path: projectRepoPath ?? created.worktree_path };
          } else if (projectId) {
            created = await api.createThread({
              agent_id: agent.id,
              title: threadTitle,
              repo_path: projectRepoPath ?? agent.workspace_path,
              project_id: projectId,
              provider: agent.primary_provider,
              provider_instance_id: agent.primary_provider_instance_id ?? null,
              model: agent.primary_model,
              reasoning_effort: agent.reasoning_effort,
            });
          } else if (base) {
            const reply: unknown = await api.forkThread(base.id, { title: threadTitle });
            if (!isThread(reply)) throw new Error('The daemon did not return the forked thread');
            created = reply;
          } else {
            created = await api.createThread({ agent_id: agent.id, title: 'Main Chat', repo_path: agent.workspace_path });
          }
          if (projectId && created.project_id !== projectId) {
            notify('The daemon created the thread but did not preserve its project linkage. Upgrade the daemon for project-aware threads.', 'error');
          }
          dispatch({ type: 'upsert-thread', thread: created });
          dispatch({ type: 'select-thread', threadId: created.id });
          return true;
        } catch (error) {
          fail(projectId ? 'Could not create the project thread' : 'Could not branch a side thread', error);
          return false;
        }
      });
      return created;
    },
    [fail, runExclusive],
  );

  const compactThread = useCallback(async () => {
    const current = stateRef.current;
    const thread = current.threads.find((item) => item.id === current.selectedThreadId);
    if (!thread) return false;
    return runExclusive('compact', async () => {
      if (current.connectionMode !== 'live') {
        dispatch({
          type: 'update-thread-context',
          threadId: thread.id,
          used: Math.max(1_000, Math.floor(thread.context_tokens_used * 0.28)),
          limit: thread.context_tokens_limit,
        });
        notify('Demo compaction complete — the original chat stays visible.', 'success');
        return true;
      }
      try {
        await api.compactThread(thread.id);
      } catch (error) {
        fail('Compaction failed', error);
        return false;
      }
      notify('Compacted the provider handoff. Your visible history is unchanged.', 'success');
      await retryPanel('threads');
      return true;
    });
  }, [fail, notify, retryPanel, runExclusive]);

  const summonDroplet = useCallback(
    async (input: SummonInput) => {
      const current = stateRef.current;
      const workspacePath = input.workspacePath.trim();
      if (!isAbsoluteWorkspacePath(workspacePath)) {
        notify('Enter the absolute path of a real workspace folder on the daemon host.', 'error');
        return false;
      }
      const available = current.providers.filter((provider) => provider.binary_available).map((provider) => provider.provider_id);
      const request: CreateAgentRequest = {
        name: input.name,
        role_title: input.roleTitle,
        execution_role: input.executionRole,
        workspace_path: workspacePath,
        standing_instructions: input.prompt,
        droplet_config: input.config,
        primary_provider: input.provider,
        primary_model: input.model,
        reasoning_effort: input.reasoningEffort ?? 'high',
        backup_models: input.backupModels ?? [],
        primary_provider_instance_id: input.primaryProviderInstanceId ?? null,
        target_environment_id: input.targetEnvironmentId ?? null,
        delegation_policy: {
          max_concurrent_children: 4,
          allowed_providers: Array.from(new Set([input.provider, ...available])),
          // Children can never exceed their parent, so the ceiling starts at the parent's own policy.
          permission_ceiling: input.accessPolicy,
          enforce_cross_provider_review: true,
          strategy: input.delegationStrategy ?? 'DELEGATE_FIRST',
          max_child_summary_chars: clampMaxChildSummaryChars(input.maxChildSummaryChars),
        },
        access_policy: input.accessPolicy,
        busy_message_mode: 'QUEUE',
        handoff_token_cap: 16_000,
        auto_compact_threshold_pct: 75,
      };
      return runExclusive('summon', async () => {
        let agent: Agent;
        try {
          agent = current.connectionMode === 'live' ? await api.createAgent(request) : createOfflineAgent(request);
        } catch (error) {
          fail('Unable to summon droplet', error);
          return false;
        }
        dispatch({ type: 'upsert-agent', agent });
        try {
          const thread =
            current.connectionMode === 'live'
              ? await api.createThread({
                  agent_id: agent.id,
                  title: 'Main Chat',
                  repo_path: agent.workspace_path,
                  project_id: input.projectId ?? null,
                  provider: agent.primary_provider,
                  provider_instance_id: agent.primary_provider_instance_id ?? null,
                  model: agent.primary_model,
                  reasoning_effort: agent.reasoning_effort,
                })
              : (() => {
                  const demoThread = makeDemoThread(agent, 'Main Chat', null);
                  return input.projectId ? { ...demoThread, project_id: input.projectId } : demoThread;
                })();
          dispatch({ type: 'upsert-thread', thread });
          dispatch({ type: 'select-agent', agentId: agent.id });
          let teamJoinFailed = false;
          if (input.projectId) {
            if (current.connectionMode === 'live') {
              try {
                await api.upsertProjectAgent(input.projectId, agent.id, {
                  role_in_project: input.roleTitle.trim() || 'Droplet',
                  make_primary_if_none: true,
                });
              } catch (error) {
                teamJoinFailed = true;
                notify(`${agent.name} is here, but joining the project team failed: ${describeError(error)}`, 'error');
              }
            } else {
              const project = stateRef.current.projects.find((item) => item.id === input.projectId);
              if (project) {
                dispatch({
                  type: 'upsert-project',
                  project: { ...project, agent_count: (project.agent_count ?? 0) + 1, updated_at: isoNow() },
                });
              }
            }
          }
          if (!teamJoinFailed) notify(`${agent.name} splashed into the workspace!`, 'success');
        } catch (error) {
          dispatch({ type: 'select-agent', agentId: agent.id });
          fail(`${agent.name} was summoned, but its Main Chat could not be created`, error);
        }
        dispatch({ type: 'close-studio' });
        return true;
      });
    },
    [fail, notify, runExclusive],
  );

  const updateAgent = useCallback(
    async (agentId: string, patch: UpdateAgentRequest) => {
      const agent = stateRef.current.agents.find((item) => item.id === agentId);
      if (!agent) return false;
      return runExclusive(`agent:${agentId}`, async () => {
        if (!isLive()) {
          dispatch({ type: 'upsert-agent', agent: { ...agent, ...patch, updated_at: isoNow() } });
          notify(`Demo: updated ${patch.name ?? agent.name} locally.`, 'success');
          return true;
        }
        try {
          const reply: unknown = await api.updateAgent(agentId, patch);
          if (isAgent(reply)) {
            const unsupported: string[] = [];
            if (patch.workspace_path !== undefined && reply.workspace_path !== patch.workspace_path) unsupported.push('workspace path');
            if (patch.standing_instructions !== undefined && reply.standing_instructions !== patch.standing_instructions) unsupported.push('standing instructions');
            if (patch.backup_models !== undefined && JSON.stringify(reply.backup_models ?? []) !== JSON.stringify(patch.backup_models)) unsupported.push('backup failover models');
            if (patch.primary_provider_instance_id !== undefined && (reply.primary_provider_instance_id ?? null) !== patch.primary_provider_instance_id) unsupported.push('primary provider instance');
            if (patch.delegation_policy?.strategy !== undefined && reply.delegation_policy?.strategy !== patch.delegation_policy.strategy) unsupported.push('delegation strategy');
            if (patch.delegation_policy?.max_child_summary_chars !== undefined && reply.delegation_policy?.max_child_summary_chars !== patch.delegation_policy.max_child_summary_chars) unsupported.push('child summary limit');
            if (unsupported.length > 0) {
              notify(`The daemon ignored ${unsupported.join(', ')}. Upgrade the daemon before relying on those edits.`, 'error');
              return false;
            }
            dispatch({ type: 'upsert-agent', agent: reply });
          } else await retryPanel('agents');
          notify(`Saved ${patch.name ?? agent.name} to the daemon.`, 'success');
          return true;
        } catch (error) {
          fail(`Could not save ${agent.name}`, error);
          return false;
        }
      });
    },
    [fail, notify, retryPanel, runExclusive],
  );

  const pauseAllAgents = useCallback(
    async () =>
      runExclusive('pause-all', async () => {
        if (!isLive()) {
          stateRef.current.agents.forEach((agent) =>
            dispatch({ type: 'update-agent-status', agentId: agent.id, status: 'PAUSED' }),
          );
          notify('Demo: every droplet is napping.', 'success');
          return true;
        }
        let count: number | undefined;
        try {
          count = (await api.pauseAllAgents())?.paused_count;
        } catch (error) {
          fail('Could not pause the agents', error);
          return false;
        }
        notify(
          typeof count === 'number' ? `Paused ${count} droplet${count === 1 ? '' : 's'}.` : 'Pause request accepted.',
          'success',
        );
        await retryPanel('agents');
        return true;
      }),
    [fail, notify, retryPanel, runExclusive],
  );

  /** Sends the decision; the card only leaves once the daemon confirms. */
  const submitResolution = useCallback(
    async (item: AttentionItem, payload: Record<string, unknown>, successMessage: string): Promise<boolean> => {
      if (!isLive()) {
        dispatch({ type: 'remove-attention', attentionId: item.id });
        if (isPairingApprovalItem(item) && payload.choice === PAIRING_APPROVE_CHOICE) {
          const deviceId = pairingDeviceId(item);
          const structured = pairingContext(item);
          const contextLabel = structured?.device_label;
          const active = stateRef.current.activePairing;
          const sessionMatches = !structured || (active !== null && structured.pairing_session_id === active.offer.session_id);
          if (deviceId && active && sessionMatches) {
            // Offline demo-only preview state for the honest enrollment failure path. Live mode
            // always derives this outcome from the daemon's resolved attention item instead.
            if (new URLSearchParams(window.location.search).get('demo_pairing_outcome') === 'disconnected') {
              dispatch({ type: 'end-pairing', reason: 'disconnected', deviceId });
              notify('Approved, but the phone disconnected before pairing finished. Start a new pairing session.', 'error');
              return true;
            }
            dispatch({ type: 'upsert-connect-device', device: createDemoEnrolledConnectDevice(deviceId, contextLabel ?? 'Demo companion') });
            dispatch({ type: 'pairing-device-approved', deviceId });
          }
        }
        notify(successMessage, 'success');
        return true;
      }
      try {
        const reply = await api.resolveAttention(item.id, payload);
        if (reply?.resolved === false) throw new Error('The daemon did not mark this request resolved');
      } catch (error) {
        if (error instanceof ApiError && (error.status === 404 || error.status === 409)) {
          notify(isPairingApprovalItem(item) ? 'Too late: OpenSUI already stopped waiting for this pairing' : `“${item.title}” was already resolved or no longer exists. Reloading the inbox.`, 'error');
          await retryPanel('attention');
        } else {
          fail(`Could not resolve “${item.title}” — the card is still open`, error);
        }
        return false;
      }
      vaultRefsRef.current.delete(item.id);
      dispatch({ type: 'remove-attention', attentionId: item.id });
      notify(successMessage, 'success');
      return true;
    },
    [fail, notify, retryPanel],
  );

  const resolveAttention = useCallback(
    async (item: AttentionItem, choice: string) =>
      runExclusive(`attention:${item.id}`, () => submitResolution(item, { choice }, `Resolved: ${choice}`)),
    [runExclusive, submitResolution],
  );

  const resolveWithVaultRef = useCallback(
    (item: AttentionItem, name: string) =>
      submitResolution(
        item,
        { choice: 'Provide once', secret_ref: vaultRefsRef.current.get(item.id) },
        `Stored in the daemon vault as “${name}”. Only its reference was sent back to the agent.`,
      ),
    [submitResolution],
  );

  const provideSecret = useCallback(
    async (item: AttentionItem, value: string) => {
      if (!value) return false;
      return runExclusive(`attention:${item.id}`, async () => {
        if (!isLive()) {
          dispatch({ type: 'remove-attention', attentionId: item.id });
          notify('Demo only — nothing was stored or sent anywhere.', 'info');
          return true;
        }
        const name = `${slugify(item.title, 'secret').slice(0, 40)}-${slugify(item.id).slice(-8)}`;
        let storedName: string;
        try {
          const reply = await api.createSecret({ name, value, scope_thread_id: item.thread_id ?? undefined });
          vaultRefsRef.current.set(item.id, reply.secret_ref);
          storedName = reply.name || name;
        } catch (error) {
          // `api.createSecret` has already scrubbed the value out of the message.
          fail('The secret was not stored. Paste it again to retry', error);
          return false;
        }
        dispatch({ type: 'vault-receipt', attentionId: item.id, name: storedName });
        return resolveWithVaultRef(item, storedName);
      });
    },
    [fail, notify, resolveWithVaultRef, runExclusive],
  );

  const retrySecretResolve = useCallback(
    async (item: AttentionItem) => {
      const name = stateRef.current.vaultReceipts[item.id];
      if (!name || !vaultRefsRef.current.has(item.id)) return false;
      return runExclusive(`attention:${item.id}`, () => resolveWithVaultRef(item, name));
    },
    [resolveWithVaultRef, runExclusive],
  );

  const cancelDelegation = useCallback(
    async (task: DelegatedTask, reason?: string) =>
      runExclusive(`delegation:${task.id}`, async () => {
        if (isLive()) {
          try {
            await api.cancelDelegation(task.id, reason?.trim() || undefined);
          } catch (error) {
            fail(`Could not cancel “${task.title}” — it may still be running`, error);
            return false;
          }
        }
        dispatch({
          type: 'upsert-delegation',
          task: { ...task, work_state: 'cancelled', updated_at: isoNow() },
        });
        notify(isLive() ? `Cancelled “${task.title}”.` : 'Demo subagent cancelled.', 'success');
        if (isLive()) await refreshThreadMessages(task.parent_thread_id);
        return true;
      }),
    [fail, notify, refreshThreadMessages, runExclusive],
  );

  const steerDelegation = useCallback(
    async (task: DelegatedTask, note: string) => {
      const trimmed = note.trim();
      if (!trimmed) return false;
      return runExclusive(`delegation:${task.id}`, async () => {
        if (!isLive()) {
          notify('Demo: steer note noted. Nothing is actually running.', 'success');
          return true;
        }
        try {
          // A subagent is a thread, so steering it is a steer-mode message to that thread.
          await api.sendMessage(task.child_thread_id, trimmed, 'steer');
        } catch (error) {
          fail(`Could not steer “${task.title}”`, error);
          return false;
        }
        notify(`Steer note delivered to “${task.title}”.`, 'success');
        return true;
      });
    },
    [fail, notify, runExclusive],
  );

  const delegateReviewer = useCallback(async () => {
    const current = stateRef.current;
    const thread = current.threads.find((item) => item.id === current.selectedThreadId);
    if (!thread) return false;
    // Prefer a different installed provider so the review is genuinely independent.
    const reviewer = current.providers.find(
      (provider) => provider.binary_available && provider.provider_id !== thread.provider && provider.models.length > 0,
    );
    const target: ModelTarget | null = reviewer
      ? { provider: reviewer.provider_id, model: reviewer.models[0], reasoning_effort: 'high' }
      : null;
    const request: DelegateTaskRequest = {
      client_request_id: uid('review_req'),
      title: 'Fresh cross-provider review',
      task: 'Review the current diff adversarially. Report findings by severity, verification gaps, and exact file references.',
      role: 'review',
      target,
      isolation: 'worktree',
      base_ref: null,
      target_paths: [],
      verify_command: null,
      max_retries: 2,
      requested_access_policy: null,
      output_schema: null,
      mode: 'async',
    };
    return runExclusive('delegate', async () => {
      if (current.connectionMode === 'live') {
        try {
          const task = await api.delegateTask(thread.id, request);
          dispatch({ type: 'upsert-delegation', task });
          notify('Review delegated.', 'success');
          return true;
        } catch (error) {
          fail('Delegation failed', error);
          return false;
        }
      }
      dispatch({
        type: 'upsert-delegation',
        task: {
          id: uid('task'),
          client_request_id: request.client_request_id,
          parent_thread_id: thread.id,
          child_thread_id: uid('thr_child'),
          role: request.role,
          title: request.title,
          task_prompt: request.task,
          isolation: request.isolation,
          target_paths: [],
          verify_command: null,
          max_retries: request.max_retries,
          retry_count: 0,
          output_schema: null,
          provider: target?.provider ?? firstAvailableProvider(current.providers)?.provider_id ?? 'codex',
          model: target?.model ?? null,
          work_state: 'working',
          summary: null,
          output_json: null,
          delivered_at: null,
          created_at: isoNow(),
          updated_at: isoNow(),
        },
      });
      dispatch({ type: 'update-agent-status', agentId: thread.agent_id, status: 'WAITING_FOR_CHILDREN' });
      return true;
    });
  }, [fail, notify, runExclusive]);

  const createMission = useCallback(
    async (input: CreateMissionRequest): Promise<MissionSummaryDto | null> => {
      try {
        const mission = isLive()
          ? normalizeMissionSummary(await api.createMission(input))
          : createOfflineMission(input);
        if (mission.id) dispatch({ type: 'upsert-mission', mission });
        else await retryPanel('missions');
        notify(`Mission “${mission.title}” created.`, 'success');
        return mission;
      } catch (error) {
        fail('Unable to create mission', error);
        return null;
      }
    },
    [fail, notify, retryPanel],
  );

  const setMissionPaused = useCallback(
    async (missionId: string, paused: boolean) => {
      const previous = stateRef.current.missions.find((mission) => mission.id === missionId);
      if (!previous) return false;
      return runExclusive(`mission:${missionId}`, async () => {
        const demoStatus: MissionStatus = paused ? 'PAUSED' : 'ACTIVE';
        let mission: MissionSummaryDto;
        try {
          if (isLive()) {
            const reply = paused ? await api.pauseMission(missionId) : await api.resumeMission(missionId);
            // Merged over the card we already have, so a partial reply can never blank it.
            mission = normalizeMissionSummary(reply, previous);
          } else {
            mission = { ...previous, status: demoStatus, updated_at: isoNow() };
          }
        } catch (error) {
          fail(`Unable to ${paused ? 'pause' : 'resume'} “${previous.title}”`, error);
          return false;
        }
        dispatch({ type: 'upsert-mission', mission: { ...mission, id: missionId } });
        notify(paused ? `Paused “${mission.title}”.` : `Resumed “${mission.title}”.`, 'success');
        return true;
      });
    },
    [fail, notify, runExclusive],
  );
  const pauseMission = useCallback((missionId: string) => setMissionPaused(missionId, true), [setMissionPaused]);
  const resumeMission = useCallback((missionId: string) => setMissionPaused(missionId, false), [setMissionPaused]);

  const createPlaybook = useCallback(
    async (input: CreatePlaybookRequest): Promise<PlaybookSummaryDto | null> => {
      try {
        const playbook = isLive() ? await api.createPlaybook(input) : createOfflinePlaybook(input);
        dispatch({ type: 'upsert-playbook', playbook });
        if (playbook.is_valid) notify(`Playbook “${playbook.title}” saved and valid.`, 'success');
        else {
          const detail = playbook.validation_error?.includes('verification not configured')
            ? 'Add at least one verification command.'
            : playbook.validation_error ?? 'No valid PIR block was found.';
          notify(`Saved “${playbook.title}”, but it needs repair: ${detail}`, 'error');
        }
        return playbook;
      } catch (error) {
        fail('Unable to create playbook', error);
        return null;
      }
    },
    [fail, notify],
  );

  const loadMissionDag = useCallback(
    async (missionId: string): Promise<MissionDagDto | null> => {
      if (!isLive()) return null;
      try {
        const dag = await api.getMissionDag(missionId);
        dispatch({ type: 'set-mission-dag', missionId, dag });
        return dag;
      } catch (error) {
        fail('Unable to load the mission DAG', error);
        return null;
      }
    },
    [fail],
  );

  const tickMission = useCallback(
    async (missionId: string) => {
      if (!isLive()) return false;
      try {
        const result = await api.tickMission(missionId);
        if (isOfflineQueueReceipt(result)) notify('Offline — mission tick will replay after reconnect.', 'success');
        else {
          notify('Mission watcher tick complete.', 'success');
          void loadMissionDag(missionId);
        }
        return true;
      } catch (error) {
        fail('Unable to tick the mission', error);
        return false;
      }
    },
    [fail, loadMissionDag, notify],
  );

  const runPlaybook = useCallback(
    async (playbookId: string, payload: RunPlaybookRequest = {}): Promise<PlaybookRunResponseDto | null> => {
      if (!isLive()) return null;
      try {
        const result = await api.runPlaybook(playbookId, payload);
        notify(`Playbook run ${result.status}.`, 'success');
        return result;
      } catch (error) {
        fail('Unable to run the playbook', error);
        return null;
      }
    },
    [fail, notify],
  );

  const createTakeover = useCallback(
    async (threadId: string, reason?: string) => {
      if (!isLive()) return false;
      try {
        const result = await api.createTakeover(threadId, reason);
        dispatch({ type: 'upsert-takeover', takeover: result.takeover });
        notify('You have control of the thread.', 'success');
        return true;
      } catch (error) {
        fail('Unable to start a human takeover', error);
        return false;
      }
    },
    [fail, notify],
  );

  const releaseTakeover = useCallback(
    async (takeoverId: string, note?: string) => {
      if (!isLive()) return false;
      try {
        const result = await api.releaseTakeover(takeoverId, note);
        dispatch({ type: 'upsert-takeover', takeover: result.takeover });
        notify('Takeover released for agent reconciliation.', 'success');
        return true;
      } catch (error) {
        fail('Unable to release the takeover', error);
        return false;
      }
    },
    [fail, notify],
  );

  const loadWikiPages = useCallback(async () => {
    if (!isLive()) return false;
    try {
      const current = stateRef.current;
      const repoPath = current.agents.find((agent) => agent.id === current.selectedAgentId)?.workspace_path
        ?? current.agents[0]?.workspace_path;
      if (!repoPath) return false;
      const result = await api.getWikiPages(repoPath);
      dispatch({ type: 'set-wiki-pages', pages: result.pages });
      return true;
    } catch (error) {
      fail('Unable to load the living wiki', error);
      return false;
    }
  }, [fail]);

  const loadAcpRegistry = useCallback(async () => {
    if (!isLive()) return false;
    try {
      dispatch({ type: 'set-acp-registry', registry: await api.listAcpRegistry() });
      return true;
    } catch (error) {
      fail('Unable to load the ACP registry', error);
      return false;
    }
  }, [fail]);

  const loadTakeovers = useCallback(async (threadId?: string) => {
    if (!isLive()) return false;
    try {
      dispatch({ type: 'set-takeovers', takeovers: await api.listTakeovers(threadId) });
      return true;
    } catch (error) {
      fail('Unable to load human takeovers', error);
      return false;
    }
  }, [fail]);

  const loadNotificationWebhooks = useCallback(async () => {
    if (!isLive()) return false;
    try {
      dispatch({ type: 'set-notification-webhooks', webhooks: await api.listNotificationWebhooks() });
      return true;
    } catch (error) {
      fail('Unable to load notification webhooks', error);
      return false;
    }
  }, [fail]);

  const createNotificationWebhook = useCallback(
    async (input: CreateNotificationWebhookRequest) => {
      if (!isLive()) return false;
      try {
        await api.createNotificationWebhook(input);
        notify(`Notification webhook “${input.label}” saved.`, 'success');
        return await loadNotificationWebhooks();
      } catch (error) {
        fail('Unable to save the notification webhook', error);
        return false;
      }
    },
    [fail, loadNotificationWebhooks, notify],
  );

  const deleteNotificationWebhook = useCallback(
    async (webhookId: string) => {
      if (!isLive()) return false;
      try {
        await api.deleteNotificationWebhook(webhookId);
        dispatch({ type: 'set-notification-webhooks', webhooks: stateRef.current.notificationWebhooks.filter((hook) => hook.id !== webhookId) });
        notify('Notification webhook removed.', 'success');
        return true;
      } catch (error) {
        fail('Unable to remove the notification webhook', error);
        return false;
      }
    },
    [fail, notify],
  );

  const loadIcsTokens = useCallback(async () => {
    if (!isLive()) return false;
    try {
      dispatch({ type: 'set-ics-tokens', tokens: await api.listIcsTokens() });
      return true;
    } catch (error) {
      fail('Unable to load private calendar feed tokens', error);
      return false;
    }
  }, [fail]);

  const createIcsToken = useCallback(
    async (input: CreateIcsTokenRequest) => {
      if (!isLive()) return false;
      try {
        await api.createIcsToken(input);
        notify('Private calendar feed token created.', 'success');
        return await loadIcsTokens();
      } catch (error) {
        fail('Unable to create the calendar feed token', error);
        return false;
      }
    },
    [fail, loadIcsTokens, notify],
  );

  const revokeIcsToken = useCallback(
    async (tokenOrId: string) => {
      if (!isLive()) return false;
      try {
        await api.revokeIcsToken(tokenOrId);
        dispatch({
          type: 'set-ics-tokens',
          tokens: stateRef.current.icsTokens.filter((item) => item.id !== tokenOrId && item.token !== tokenOrId),
        });
        notify('Calendar feed token revoked.', 'success');
        return true;
      } catch (error) {
        fail('Unable to revoke the calendar feed token', error);
        return false;
      }
    },
    [fail, notify],
  );

  const refreshConnectDevices = useCallback(
    async (options: { background?: boolean } = {}): Promise<ConnectDeviceDto[]> => {
      if (stateRef.current.connectionMode !== 'live') return stateRef.current.connectDevices;
      const raw = await api.listConnectDevices({ background: options.background === true });
      if (!Array.isArray(raw)) throw new Error('The daemon returned an unexpected shape for devices');
      const devices = raw
        .map(normalizeConnectDevice)
        .filter((device): device is ConnectDeviceDto => device !== null);
      dispatch({ type: 'set-connect-devices', devices });
      return devices;
    },
    [],
  );

  // One workspace-owned pairing poller. Connect may unmount after an inbox approval, but settling
  // the active session is application state rather than view state, so this owner stays mounted.
  useEffect(() => {
    const active = state.activePairing;
    if (!active || state.connectionMode !== 'live') return;
    const expiresAt = Date.parse(active.offer.expires_at);
    if (!Number.isFinite(expiresAt)) return;
    let stopped = false;
    let inFlight = false;
    let failures = 0;
    let timer: number | undefined;
    const delays = [3_000, 6_000, 12_000, 30_000];

    const schedule = (delay: number) => {
      timer = window.setTimeout(() => void poll(), delay);
    };
    const poll = async () => {
      if (stopped || inFlight || Date.now() >= expiresAt) return;
      inFlight = true;
      try {
        await reconcilePairingOutcome(active.offer.session_id);
        if (stopped) return;
        failures = 0;
        if (stateRef.current.pairingPollError) dispatch({ type: 'set-pairing-poll-error', error: null });
        if (Date.now() < expiresAt) schedule(1500);
      } catch (error) {
        if (stopped) return;
        if (error instanceof ApiError && (error.status === 401 || error.status === 403)) {
          dispatch({ type: 'set-pairing-poll-error', error: 'auth' });
          return;
        }
        failures += 1;
        if (failures >= 5) {
          dispatch({ type: 'set-pairing-poll-error', error: 'failed' });
          return;
        }
        if (Date.now() < expiresAt) schedule(delays[failures - 1] ?? 30_000);
      } finally {
        inFlight = false;
      }
    };

    void poll();
    return () => {
      stopped = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [state.activePairing?.offer.session_id, state.activePairing?.offer.expires_at, state.connectionMode, state.pairingPollRetryNonce, reconcilePairingOutcome]);

  const retryPairingPolling = useCallback(() => {
    dispatch({ type: 'retry-pairing-poll' });
  }, []);

  const pairDevice = useCallback(
    async (input: ConnectPairRequest = {}): Promise<ConnectPairingSessionDto | null> => {
      const demo = stateRef.current.connectionMode === 'demo';
      let baselineDeviceIds: string[];
      if (demo) {
        baselineDeviceIds = stateRef.current.connectDevices.map((device) => device.device_id);
      } else {
        try {
          // Binding is impossible without knowing exactly which devices predated this offer.
          baselineDeviceIds = (await refreshConnectDevices()).map((device) => device.device_id);
        } catch (error) {
          fail('Paired devices could not be read before pairing — the session was not created', error);
          return null;
        }
      }

      try {
        const requestedDeviceName = input.device_name?.trim() || null;
        const pairing = demo
          ? createDemoPairingSession(requestedDeviceName ?? 'Companion device')
          : await api.pairConnectDevice(input);
        dispatch({ type: 'start-pairing', pairing, baselineDeviceIds });
        if (demo) {
          // The offline demo cannot scan or run Noise. It therefore shows the same approval shape
          // immediately and enrols its sample device only after the viewer approves it.
          dispatch({ type: 'upsert-attention', item: createDemoPairingAttention(pairing.session_id, requestedDeviceName ?? 'My Companion Phone') });
        }
        return pairing;
      } catch (error) {
        fail('Unable to create a pairing session', error);
        return null;
      }
    },
    [fail, refreshConnectDevices],
  );

  const stopPairing = useCallback(async (): Promise<boolean> => {
    const active = stateRef.current.activePairing;
    if (!active) return false;
    const sessionId = active.offer.session_id;
    return runExclusive(`pairing:${sessionId}:stop`, async () => {
      if (!isLive()) {
        dispatch({ type: 'end-pairing', reason: 'stopped' });
        notify('Offline demo pairing stopped locally. No daemon session or real key material exists.', 'info');
        return true;
      }
      try {
        const result = await api.cancelConnectPairing(sessionId, active.sessionGeneration);
        if (result.enrollment_committed === true || result.status === 'enrolled') {
          notify(result.message ?? 'Device enrollment already committed; revoke the device instead.', 'error');
          await refreshConnectDevices({ background: true }).catch(() => stateRef.current.connectDevices);
          return false;
        }
        if (result.status === 'expired') {
          dispatch({ type: 'end-pairing', reason: 'expired' });
          notify(result.message ?? 'That pairing session already expired.', 'info');
          return true;
        }
        if (result.status === 'rejected' || result.status === 'failed' || result.status === 'disconnected') {
          dispatch({ type: 'end-pairing', reason: result.status });
          notify(result.message ?? `That pairing session already ended as ${result.status}.`, 'info');
          return true;
        }
        if (
          result.status === 'stale_generation'
          || result.stale_generation === true
          || result.cancelled === false
        ) {
          notify(
            result.message ?? 'A newer pairing retry superseded that attempt; refreshing pairing status.',
            'info',
          );
          await reconcilePairingOutcome(sessionId).catch(() =>
            refreshConnectDevices({ background: true }).catch(() => stateRef.current.connectDevices),
          );
          return false;
        }
        dispatch({ type: 'end-pairing', reason: 'cancelled' });
        notify('Pairing cancelled. That QR and short code can no longer be used.', 'success');
        return true;
      } catch (error) {
        fail('Unable to cancel pairing — the QR is still active', error);
        return false;
      }
    });
  }, [fail, notify, reconcilePairingOutcome, refreshConnectDevices, runExclusive]);

  const revokeDevice = useCallback(
    async (deviceId: string) =>
      runExclusive(`device:${deviceId}`, async () => {
        try {
          if (isLive()) await api.revokeConnectDevice(deviceId);
        } catch (error) {
          fail('Unable to revoke the device — it is still paired', error);
          return false;
        }
        dispatch({ type: 'mark-device-revoked', deviceId });
        notify('Device revoked.', 'success');
        return true;
      }),
    [fail, notify, runExclusive],
  );

  // Every evidence load for a PR — panel open, manual refresh, automatic reconciliation, or 409
  // recovery — runs through one serialized per-PR chain purely for request deduplication: at most
  // one load in flight, joiners coalescing into a single trailing run. Evidence ordering is the
  // reducer's monotonic generated_at acceptance rule, so client timing can never regress the cache.
  // Acceptance is decided synchronously at dispatch time with the same pure rule the reducer
  // applies, against the mirror of the last accepted write — never against render-published
  // state. The mirror therefore always agrees with the reducer's decision.
  // The single centralized world boundary for guide evidence. Every trigger — a changed server
  // boot id observed on any response or websocket hello, or an explicit auth transition — runs
  // exactly this: the epoch advances (killing in-flight chains and direct writes), dead chains
  // are cancelled including their trailing waiters, attempt state/timers/mirror clear, and the
  // reducer drops both the cache and the in-flight markers immediately rather than at the next
  // hydration.
  // Replacement hydrations are single-flight with at most one trailing: if any hydration is
  // already running, the boundary requests coalesce into exactly one rerun when it settles.
  const requestBoundaryHydration = useCallback(() => {
    if (hydrationActiveRef.current > 0) {
      // Only SAME-WORLD hydrations coalesce into the single trailing slot. A hydration started
      // before the boundary is dead-world work — possibly hung on a blackholed connection with
      // no fetch timeout — and must never postpone the replacement snapshot: the new hydration
      // starts immediately and the run counter makes the old one's publication impossible.
      if (activeHydrationEpochRef.current === authEpochRef.current) {
        boundaryHydrationQueuedRef.current = true;
        return;
      }
    }
    void hydrateWorkspace();
  }, [hydrateWorkspace]);

  const guideWorldBoundary = useCallback((reason: string) => {
    void reason;
    authEpochRef.current += 1;
    cancelGuideWorldWork();
    // Every queued and in-flight auth transition belongs to the dead world: reject them all
    // synchronously so nothing hangs — the UnlockCard leaves "Unlocking…" with honest copy —
    // and a post-boundary sign-out can never overtake a still-unsettled pre-boundary mutation.
    for (const entry of [...authTransitionEntriesRef.current]) entry.abandon(new WorldMismatchError());
    // The discovery invalidates whatever snapshot was in flight — its data may be torn across
    // the two worlds — but the new world must still be published without waiting for the owner
    // or a socket event. Boot evidence is generation-bound (only a request that started in the
    // accepted world can prove the next boundary) and flap-damped in the api layer, so this can
    // never loop unboundedly even when worlds genuinely alternate.
    requestBoundaryHydration();
  }, [cancelGuideWorldWork, requestBoundaryHydration]);

  // A changed boot id on ANY channel is the server's own proof that the world changed:
  // the boundary runs synchronously, before the carrying response reaches its caller.
  useEffect(() => api.subscribeBootIdChange((bootId) => guideWorldBoundary(`boot-id:${bootId}`)), [guideWorldBoundary]);

  // Genuinely alternating worlds are a visibly degraded state, not a hydration storm: the api
  // layer stops accepting boundary evidence, and the viewer is told why updates pause.
  useEffect(() => api.subscribeBootWorldDegraded((degraded) => {
    if (degraded) {
      notify('The daemon connection is unstable — its identity keeps changing. Updates are paused until it stabilizes.', 'error');
    } else {
      notify('The daemon connection has stabilized — updates are resumed.', 'success');
      // The world that survived the flap may have advanced while paused: revalidate now.
      void hydrateWorkspace();
    }
  }), [notify, hydrateWorkspace]);

  const acceptGuideWrite = useCallback((guide: ForgePrGuideDto): boolean => {
    const canonicalHead = stateRef.current.forgePrs.find((pr) => pr.id === guide.pr_id)?.head_sha;
    const mirror = prGuideAcceptedRef.current;
    const accepted = shouldReplaceCachedGuide(mirror.get(guide.pr_id), guide, canonicalHead);
    if (accepted) mirror.set(guide.pr_id, { head_sha: guide.head_sha, generation_seq: guide.generation_seq });
    return accepted;
  }, []);

  const executeGuideLoad = useCallback(
    async (prId: string, refreshPr: boolean, epoch: number): Promise<ForgePrGuideDto | null> => {
      // The epoch is captured when the run STARTS (trailing runs re-stamp). A response or
      // failure that lands after any world boundary — sign-out, lock, unlock, auth expiry,
      // reconnect, a silently replaced session, or a hydration world change — belongs to a
      // dead world: never written into the reset cache, never accounted, never surfaced.
      const staleWorld = () => authEpochRef.current !== epoch;
      try {
        // The transition-start contract: a run refuses to start while the world is locked OR
        // while a serialized auth transition (sign-out, lock, unlock attempt) is still in
        // flight — the world it would read is about to die. The contract deliberately does NOT
        // refuse during auth-failure rehydration: that hydration is not a transition of its own
        // (if it publishes a world change, the publication itself bumps the epoch and discards
        // in-flight work), and a slow or hung rehydration must never strand guide recovery —
        // epoch binding alone makes such runs safe. Refused runs need no explicit retry: every
        // serialized transition ends by publishing state, so the render-driven invalidation
        // effect re-runs and chases whatever never converged.
        if (stateRef.current.connectionMode === 'locked') return null;
        if (authTransitionsInFlightRef.current > 0) return null;
        if (refreshPr && isLive()) await retryPanel('forge');
        const guide = isLive() ? await api.getForgePrGuide(prId) : createDemoForgePrGuide(prId);
        if (staleWorld()) return null;
        acceptGuideWrite(guide);
        dispatch({ type: 'set-pr-guide', guide });
        accountGuideLoadOutcome(prId);
        return guide;
      } catch (error) {
        if (staleWorld()) return null;
        fail('Unable to load the review guide', error);
        accountGuideLoadOutcome(prId);
        return null;
      }
    },
    [fail, retryPanel, acceptGuideWrite],
  );

  const startGuideLoadRun = useCallback(
    (prId: string, entry: PrGuideLoadEntry, refreshPr: boolean): Promise<ForgePrGuideDto | null> => {
      const epoch = authEpochRef.current;
      entry.epoch = epoch;
      dispatch({ type: 'pr-guide-load-started', prId, epoch });
      return executeGuideLoad(prId, refreshPr, epoch).then((result) => {
        const trailing = entry.trailing;
        if (!trailing) {
          entry.running = false;
          dispatch({ type: 'pr-guide-load-finished', prId, epoch });
          // No older writer remains once the chain has fully drained, so the entry (and its
          // generation counter) can be dropped instead of accumulating per PR.
          if (prGuideLoadEntriesRef.current.get(prId) === entry) prGuideLoadEntriesRef.current.delete(prId);
          return result;
        }
        // A joiner queued a trailing run because this one may already be stale for them. Exactly
        // one trailing run is ever queued; further joiners coalesce into the next one. The
        // continuation only ever starts while this chain is still the live one in its captured
        // world: an abandoned dead-world entry drains instead of resurrecting a trailing run
        // outside the single-flight chain.
        entry.trailing = null;
        if (prGuideLoadEntriesRef.current.get(prId) !== entry || authEpochRef.current !== epoch) {
          trailing.resolve(null);
          entry.running = false;
          dispatch({ type: 'pr-guide-load-finished', prId, epoch });
          if (prGuideLoadEntriesRef.current.get(prId) === entry) prGuideLoadEntriesRef.current.delete(prId);
          return result;
        }
        const trailingPromise = startGuideLoadRun(prId, entry, trailing.refreshPr);
        trailingPromise.then(trailing.resolve, () => trailing.resolve(null));
        return result;
      });
    },
    [executeGuideLoad],
  );

  const enqueueGuideLoad = useCallback(
    (prId: string, refreshPr: boolean): Promise<ForgePrGuideDto | null> => {
      let entry = prGuideLoadEntriesRef.current.get(prId);
      if (entry && entry.epoch !== undefined && entry.epoch !== authEpochRef.current) {
        // This chain is rooted in a dead world. Its runs can never write or account anything,
        // and a never-settling old-world request must not strand post-transition recovery
        // behind itself: abandon the entry (the orphaned fetch is discarded by its own epoch
        // check whenever it settles) and let the new world start an independent chain now.
        // Trailing waiters are cancelled here — never resurrected when the orphan settles.
        if (entry.trailing) {
          entry.trailing.resolve(null);
          entry.trailing = null;
        }
        prGuideLoadEntriesRef.current.delete(prId);
        entry = undefined;
      }
      if (!entry) {
        entry = { running: false, trailing: null };
        prGuideLoadEntriesRef.current.set(prId, entry);
      }
      if (entry.running) {
        if (!entry.trailing) {
          let resolveTrailing: (guide: ForgePrGuideDto | null) => void = () => undefined;
          const promise = new Promise<ForgePrGuideDto | null>((resolve) => {
            resolveTrailing = resolve;
          });
          entry.trailing = { refreshPr, resolve: resolveTrailing, promise };
        } else if (refreshPr) {
          entry.trailing.refreshPr = true;
        }
        return entry.trailing.promise;
      }
      entry.running = true;
      return startGuideLoadRun(prId, entry, refreshPr);
    },
    [startGuideLoadRun],
  );

  const countPrGuideLoadEntries = useCallback(() => prGuideLoadEntriesRef.current.size, []);

  // Retry timers never outlive the provider itself.
  useEffect(() => {
    const attempts = invalidatedGuideSeqRef.current;
    return () => {
      for (const entry of attempts.values()) {
        if (entry.retryTimer) clearTimeout(entry.retryTimer);
      }
      attempts.clear();
    };
  }, []);

  // The retry machine has exactly one owner: the per-PR single-flight load chain. Every
  // serialized run — invalidation chase, manual refresh, panel open, 409 recovery — accounts
  // its outcome exactly once inside the chain completion, no matter how many callers coalesced
  // onto it. Outcomes are classified by acceptance, never the raw response: convergence means
  // the accepted mirror holds canonical-head evidence at or past the advertised generation,
  // and anything else — network failure, lagging read, reducer-rejected wrong-head evidence —
  // counts as one failure and climbs the bounded backoff ladder 2 s / 10 s / 60 s, then stops
  // until a newer advertised generation or a manual refresh (an explicit epoch that resets the
  // failure count). Exactly one retry timer exists per PR: every scheduling step clears the
  // previous one first, and convergence, world resets, zero-advertisement transitions, pruning,
  // and unmount all clear it. Every run captures the world epoch at the moment the run starts;
  // a completion whose epoch no longer matches — sign-out, lock, unlock, auth expiry, or a
  // hydration world change having landed in between — is discarded without cache writes,
  // accounting, or caller-visible errors, and a locked world never starts new runs.
  const BACKOFF_MS = [2000, 10000, 60000];

  function convergedMirrorSeq(prId: string, advertisedSeq: number): boolean {
    const mirror = prGuideAcceptedRef.current.get(prId);
    if (!mirror) return false;
    const canonicalHead = stateRef.current.forgePrs.find((pr) => pr.id === prId)?.head_sha;
    const seq = typeof mirror.generation_seq === 'number' ? mirror.generation_seq : 0;
    return verifiableHeadsMatch(mirror.head_sha, canonicalHead) && seq >= advertisedSeq;
  }

  function scheduleGuideRetry(prId: string, advertisedSeq: number, failures: number) {
    const attempts = invalidatedGuideSeqRef.current;
    const prior = attempts.get(prId);
    if (prior?.retryTimer) clearTimeout(prior.retryTimer);
    const retryTimer = setTimeout(() => {
      const live = stateRef.current;
      const entry = attempts.get(prId);
      if (!entry || entry.advertisedSeq !== advertisedSeq) return;
      if (live.connectionMode !== 'live') return;
      const pr = live.forgePrs.find((item) => item.id === prId);
      const latest = typeof pr?.latest_guide_seq === 'number' ? pr.latest_guide_seq : 0;
      if (!pr || latest !== advertisedSeq) {
        // The advertisement moved on (or to zero) while the timer was pending: this entry is
        // dead — delete it so a returning advertisement starts fresh rather than being blocked.
        if (entry.retryTimer) clearTimeout(entry.retryTimer);
        attempts.delete(prId);
        return;
      }
      if (convergedMirrorSeq(prId, advertisedSeq)) {
        attempts.delete(prId);
        return;
      }
      // An in-flight load is itself an attempt: its completion will account the outcome, so
      // the timer simply does not fire a duplicate fetch. Only a marker from the CURRENT world
      // epoch counts — a dead world's orphaned marker never gates recovery.
      if (live.prGuideLoadsInFlightById[prId] === authEpochRef.current) return;
      void enqueueGuideLoad(prId, false);
    }, BACKOFF_MS[failures - 1]);
    attempts.set(prId, { advertisedSeq, failures, retryTimer });
  }

  // Runs exactly once per serialized load run, inside the chain — never in caller promises.
  function accountGuideLoadOutcome(prId: string) {
    const attempts = invalidatedGuideSeqRef.current;
    const entry = attempts.get(prId);
    if (!entry) return;
    if (convergedMirrorSeq(prId, entry.advertisedSeq)) {
      if (entry.retryTimer) clearTimeout(entry.retryTimer);
      attempts.delete(prId);
      return;
    }
    const failures = entry.failures + 1;
    if (failures > BACKOFF_MS.length) {
      if (entry.retryTimer) clearTimeout(entry.retryTimer);
      attempts.set(prId, { advertisedSeq: entry.advertisedSeq, failures, retryTimer: null });
      return;
    }
    scheduleGuideRetry(prId, entry.advertisedSeq, failures);
  }

  // A manual refresh is an explicit attempt epoch: it resets the failure count and the retry
  // timer once per click, so a failure afterwards resumes the normal 2 s / 10 s / 60 s backoff
  // rather than being a one-shot bypass of the cap. The load's outcome is accounted once by
  // the chain, shared by every coalesced caller.
  const refreshPrAndGuide = useCallback(
    (prId: string): Promise<ForgePrGuideDto | null> => {
      const live = stateRef.current;
      const pr = live.forgePrs.find((item) => item.id === prId);
      const latest = typeof pr?.latest_guide_seq === 'number' ? pr.latest_guide_seq : 0;
      if (live.connectionMode === 'live' && pr && latest > 0) {
        const attempts = invalidatedGuideSeqRef.current;
        const prior = attempts.get(prId);
        if (prior?.retryTimer) clearTimeout(prior.retryTimer);
        attempts.set(prId, { advertisedSeq: latest, failures: 0, retryTimer: null });
      }
      return enqueueGuideLoad(prId, true);
    },
    [enqueueGuideLoad],
  );

  // Evidence invalidation is driven by the server's own ordering signal: the PR summary's
  // latest_guide_seq is the newest generation stored for the PR's current head. The effect
  // only decides WHEN to chase; all outcome accounting lives in the chain. Attempt state is
  // cleared whenever convergence is observed, for PRs no longer listed, and whenever the
  // world resets (lock, sign-out, hydration) — no transient failure or stale key can strand
  // already-advertised evidence, and single-flight serialized attempts cannot loop.
  useEffect(() => {
    const attempts = invalidatedGuideSeqRef.current;
    if (state.connectionMode !== 'live') {
      for (const entry of attempts.values()) {
        if (entry.retryTimer) clearTimeout(entry.retryTimer);
      }
      attempts.clear();
      prGuideAcceptedRef.current.clear();
      return;
    }
    for (const pr of state.forgePrs) {
      const latest = typeof pr.latest_guide_seq === 'number' ? pr.latest_guide_seq : 0;
      const entry = attempts.get(pr.id);
      if (latest === 0) {
        // Zero is an explicit transition — no generation is advertised for this head — not a
        // skipped iteration: the timer and the attempt entry never survive it, so the same
        // advertisement returning later starts fresh instead of meeting a dead entry.
        if (entry) {
          if (entry.retryTimer) clearTimeout(entry.retryTimer);
          attempts.delete(pr.id);
        }
        continue;
      }
      const cached = state.prGuidesById[pr.id];
      const cachedSeq = cached?.generation_seq ?? 0;
      const inFlight = state.prGuideLoadsInFlightById[pr.id] !== undefined && state.prGuideLoadsInFlightById[pr.id] === authEpochRef.current;
      // One canonical-aware convergence predicate everywhere: the cached evidence must be for
      // the canonical PR head AND at-or-past the advertised generation. Sequence alone is not
      // convergence — wrong-head high-sequence evidence never satisfies it.
      const converged = Boolean(cached) && verifiableHeadsMatch(cached?.head_sha, pr.head_sha) && cachedSeq >= latest;
      if (converged) {
        if (entry) {
          if (entry.retryTimer) clearTimeout(entry.retryTimer);
          attempts.delete(pr.id);
        }
        continue;
      }
      if (inFlight) continue;
      if (entry && entry.advertisedSeq >= latest) {
        // The same advertisement is backing off, in flight, or capped; a newer advertisement
        // always interrupts the old accounting and is chased immediately.
        if (entry.advertisedSeq === latest) continue;
      }
      if (entry?.retryTimer) clearTimeout(entry.retryTimer);
      attempts.set(pr.id, { advertisedSeq: latest, failures: 0, retryTimer: null });
      void enqueueGuideLoad(pr.id, false);
    }
    // Attempt state and mirrors never outlive the PR they belong to.
    for (const key of [...attempts.keys()]) {
      if (!state.forgePrs.some((pr) => pr.id === key)) {
        const entry = attempts.get(key);
        if (entry?.retryTimer) clearTimeout(entry.retryTimer);
        attempts.delete(key);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.connectionMode, state.forgePrs, state.prGuidesById, state.prGuideLoadsInFlightById, enqueueGuideLoad]);

  const announceStaleGuideEpisode = useCallback((episodeKey: string) => {
    if (announcedStaleGuideEpisodesRef.current.has(episodeKey)) return;
    announcedStaleGuideEpisodesRef.current.add(episodeKey);
    notify("This guide doesn't match the PR head OpenSUI last loaded.", 'info');
  }, [notify]);

  // An announced episode ends when the cached guide or the canonical PR head moves on, so a
  // genuinely new recurrence of the same mismatch is announced again.
  useEffect(() => {
    const announced = announcedStaleGuideEpisodesRef.current;
    if (announced.size === 0) return;
    for (const key of [...announced]) {
      const [prId, guideHead, prHead] = key.split('\u0000');
      const guide = state.prGuidesById[prId];
      const pr = state.forgePrs.find((item) => item.id === prId);
      const stillLive = Boolean(
        guide
        && String(guide.head_sha ?? '') === guideHead
        && String(pr?.head_sha ?? '') === prHead
        && !verifiableHeadsMatch(guide.head_sha, pr?.head_sha),
      );
      if (!stillLive) announced.delete(key);
    }
  }, [state.prGuidesById, state.forgePrs]);

  // Every direct cache write is bound to the world epoch it was started in: a completion
  // from before any auth/world transition (sign-out, lock, unlock, hydration world change)
  // is discarded exactly like a stale chain-load completion. Callers that begin asynchronous
  // work producing a guide — regeneration above all — capture the epoch at start and pass it
  // through; writes without an epoch are synchronous seeds in the current world.
  const setPrGuide = useCallback((guide: ForgePrGuideDto, startedEpoch?: number) => {
    if (startedEpoch !== undefined && startedEpoch !== authEpochRef.current) return;
    acceptGuideWrite(guide);
    dispatch({ type: 'set-pr-guide', guide });
  }, [acceptGuideWrite]);

  const worldEpoch = useCallback(() => authEpochRef.current, []);

  const loadPrGuide = useCallback(
    async (prId: string, force = false): Promise<ForgePrGuideDto | null> => {
      const cached = stateRef.current.prGuidesById[prId];
      const currentHead = stateRef.current.forgePrs.find((pr) => pr.id === prId)?.head_sha;
      if (cached && !force && verifiableHeadsMatch(cached.head_sha, currentHead)) return cached;
      return enqueueGuideLoad(prId, false);
    },
    [enqueueGuideLoad],
  );

  const reviewPullRequest = useCallback(
    async (prId: string, decision: ForgeReviewDecision, comment?: string, evidence?: { headSha: string | null; generationSeq?: number | null; guideId?: string | null }, postToForge = true) => {
      const pr = stateRef.current.forgePrs.find((item) => item.id === prId);
      if (!pr) {
        notify('That pull request is no longer tracked.', 'error');
        return false;
      }
      return runExclusive(`pr:${prId}`, async () => {
        let reviewDecision = decision === 'approve' ? 'approved' : 'changes_requested';
        let ownerReviewedHeadSha: string | null | undefined;
        let ownerReviewedAt: string | null | undefined;
        let ownerReviewPosting: import('../types/protocol').OwnerReviewPostingDto | null | undefined;
        const live = isLive();
        if (live) {
          try {
            // The evidence pair is immutable: it was captured from the exact guide render the
            // owner acted on. The cache is never reread here — a newer generation landing
            // before re-render must not silently rebind the decision.
            const observedHeadSha = evidence === undefined ? pr.head_sha ?? null : evidence.headSha;
            const reply = await api.reviewForgePr(prId, {
              decision,
              comment: comment?.trim() || undefined,
              ...(postToForge ? {} : { post_to_forge: false }),
              expected_head_sha: observedHeadSha,
              guide_generation_seq: evidence?.generationSeq ?? undefined,
              guide_id: evidence?.guideId ?? undefined,
            });
            if (reply?.status === 'approved' || reply?.status === 'changes_requested') reviewDecision = reply.status;
            ownerReviewedHeadSha = reply?.owner_reviewed_head_sha;
            ownerReviewedAt = reply?.owner_reviewed_at;
            ownerReviewPosting = reply?.posting ?? null;
          } catch (error) {
            if (error instanceof ApiError && error.status === 409) {
              const hadCachedGuide = Boolean(stateRef.current.prGuidesById[prId]);
              void (async () => {
                if (hadCachedGuide) await refreshPrAndGuide(prId);
                else await retryPanel('forge');
              })();
              if (error.code === 'forge_pr_review_evidence_conflict') {
                // Evidence conflicts are not head movement: the guide row is missing,
                // foreign, or superseded. Say so honestly instead of blaming the head.
                notify("This review's evidence changed or came from a different daemon. Refresh the PR and guide, then decide again.", 'error');
                return false;
              }
            }
            fail(`Review of #${pr.number} was not recorded`, error);
            return false;
          }
        }
        const mutationEpoch = allocatePanelMutationEpoch('forge');
        dispatch({
          type: 'update-pr-review-decision',
          prId,
          reviewDecision,
          ownerReviewedHeadSha,
          ownerReviewedAt,
          ownerReviewPosting,
          mutationEpoch,
        });
        // Reconcile with the exact epoch committed by that dispatch; React has not necessarily
        // published the reducer state to stateRef yet.
        if (live) void retryPanel('forge', mutationEpoch);
        const verb = decision === 'approve' ? 'Approved' : 'Requested changes on';
        notify(`${live ? '' : 'Demo: '}${verb} #${pr.number} · ${pr.title}`, 'success');
        return true;
      });
    },
    [allocatePanelMutationEpoch, fail, notify, refreshPrAndGuide, retryPanel, runExclusive],
  );

  const postPullRequestReview = useCallback(
    async (prId: string, generation: number): Promise<boolean> => {
      const pr = stateRef.current.forgePrs.find((item) => item.id === prId);
      if (!pr) {
        notify('That pull request is no longer tracked.', 'error');
        return false;
      }
      if (!isLive()) {
        notify('Demo mode does not contact GitHub.', 'info');
        return false;
      }
      return runExclusive(`pr:${prId}`, async () => {
        try {
          const reply = await api.postForgePrReview(prId, { expected_generation: generation });
          const mutationEpoch = allocatePanelMutationEpoch('forge');
          dispatch({
            type: 'update-pr-review-posting',
            prId,
            posting: reply.posting,
            mutationEpoch,
          });
          void retryPanel('forge', mutationEpoch);
          notify(`GitHub posting queued for #${pr.number}`, 'success');
          return true;
        } catch (error) {
          if (error instanceof ApiError && error.status === 409) {
            notify(error.message || 'This review is not currently ready to post. Refresh the pull request.', 'error');
            void refreshPrAndGuide(prId);
            return false;
          }
          fail(`GitHub posting for #${pr.number} was not queued`, error);
          return false;
        }
      });
    },
    [allocatePanelMutationEpoch, fail, notify, refreshPrAndGuide, retryPanel, runExclusive],
  );

  const previewRoute = useCallback(
    async (input: RouterRouteRequest): Promise<RouterDecisionDto | null> => {
      try {
        return isLive() ? await api.routeTask(input) : createDemoRouteDecision(input);
      } catch (error) {
        fail('Unable to preview the route', error);
        return null;
      }
    },
    [fail],
  );

  const scanKnowledge = useCallback(
    async (repoPath: string): Promise<KnowledgeScanResultDto | null> => {
      try {
        const result = isLive() ? await api.scanKnowledge({ repo_path: repoPath }) : createDemoKnowledgeScanResult(repoPath);
        notify(`Knowledge scan complete: ${result.directives} directives, ${result.conflicts} conflicts.`, 'success');
        return result;
      } catch (error) {
        fail('Unable to scan knowledge directives', error);
        return null;
      }
    },
    [fail, notify],
  );

  const createContextPack = useCallback(
    async (input: ContextPackRequest): Promise<ContextPackResultDto | null> => {
      try {
        return isLive() ? await api.createContextPack(input) : createDemoContextPack(input);
      } catch (error) {
        fail('Unable to build the context pack', error);
        return null;
      }
    },
    [fail],
  );

  useTauriEvent(TAURI_EVENT_OPEN_NEEDS_YOU, () => setActiveView('attention'));
  useTauriEvent(TAURI_EVENT_OPEN_ROUTE, (payload) => {
    if (isInternalHashRoute(payload)) window.location.hash = payload;
  });
  useTauriEvent(TAURI_EVENT_AGENTS_PAUSED, () => {
    // The tray already called the daemon; we only trust what the daemon now reports.
    if (!isLive()) return;
    notify('The tray asked to pause all agents. Showing the statuses the daemon reports.', 'info');
    void retryPanel('agents');
  });

  const actions = useMemo(
    () => ({
      setActiveView,
      selectAgent,
      selectThread,
      openThread,
      selectMission,
      setTheme,
      setBackdrop,
      setSidebarOpen,
      openStudio,
      closeStudio,
      requestCloseStudio,
      cancelStudioCloseGuard,
      clearPendingStudioClose,
      setStudioDirty,
      togglePin,
      seedComposer,
      notify,
      dismissNotice,
      refreshWorkspace: hydrateWorkspace,
      openAddProject,
      closeAddProject,
      openProjectDetail,
      clearProjectDetailRequest,
      createProject,
      upsertProject,
      removeProject,
      unlockDaemon,
      signOut,
      signOutEverywhere,
      probeQuotaNow,
      syncAcpRegistry,
      regenerateWiki,
      retryPanel,
      retryThread: loadThread,
      sendMessage,
      setThreadDraft,
      retryPendingSend,
      dismissPendingSend,
      createSideThread,
      compactThread,
      summonDroplet,
      updateAgent,
      pauseAllAgents,
      resolveAttention,
      provideSecret,
      retrySecretResolve,
      cancelDelegation,
      steerDelegation,
      delegateReviewer,
      createMission,
      pauseMission,
      resumeMission,
      createPlaybook,
      loadMissionDag,
      tickMission,
      runPlaybook,
      createTakeover,
      releaseTakeover,
      loadWikiPages,
      loadAcpRegistry,
      loadTakeovers,
      loadNotificationWebhooks,
      createNotificationWebhook,
      deleteNotificationWebhook,
      loadIcsTokens,
      createIcsToken,
      revokeIcsToken,
      pairDevice,
      refreshConnectDevices,
      retryPairingPolling,
      stopPairing,
      revokeDevice,
      loadPrGuide,
      refreshPrAndGuide,
      announceStaleGuideEpisode,
      countPrGuideLoadEntries,
      setPrGuide,
      worldEpoch,
      reviewPullRequest,
      postPullRequestReview,
      previewRoute,
      scanKnowledge,
      createContextPack,
    }),
    [
      setActiveView,
      selectAgent,
      selectThread,
      openThread,
      selectMission,
      setTheme,
      setBackdrop,
      setSidebarOpen,
      openStudio,
      closeStudio,
      requestCloseStudio,
      cancelStudioCloseGuard,
      clearPendingStudioClose,
      setStudioDirty,
      togglePin,
      seedComposer,
      notify,
      dismissNotice,
      hydrateWorkspace,
      openAddProject,
      closeAddProject,
      openProjectDetail,
      clearProjectDetailRequest,
      createProject,
      upsertProject,
      removeProject,
      unlockDaemon,
      signOut,
      signOutEverywhere,
      probeQuotaNow,
      syncAcpRegistry,
      regenerateWiki,
      retryPanel,
      loadThread,
      sendMessage,
      setThreadDraft,
      retryPendingSend,
      dismissPendingSend,
      createSideThread,
      compactThread,
      summonDroplet,
      updateAgent,
      pauseAllAgents,
      resolveAttention,
      provideSecret,
      retrySecretResolve,
      cancelDelegation,
      steerDelegation,
      delegateReviewer,
      createMission,
      pauseMission,
      resumeMission,
      createPlaybook,
      loadMissionDag,
      tickMission,
      runPlaybook,
      createTakeover,
      releaseTakeover,
      loadWikiPages,
      loadAcpRegistry,
      loadTakeovers,
      loadNotificationWebhooks,
      createNotificationWebhook,
      deleteNotificationWebhook,
      loadIcsTokens,
      createIcsToken,
      revokeIcsToken,
      pairDevice,
      refreshConnectDevices,
      retryPairingPolling,
      stopPairing,
      revokeDevice,
      loadPrGuide,
      refreshPrAndGuide,
      announceStaleGuideEpisode,
      countPrGuideLoadEntries,
      setPrGuide,
      reviewPullRequest,
      postPullRequestReview,
      previewRoute,
      scanKnowledge,
      createContextPack,
    ],
  );

  const value = useMemo<WorkspaceContextValue>(() => ({ state, ...actions }), [state, actions]);

  return <WorkspaceContext.Provider value={value}>{children}</WorkspaceContext.Provider>;
}

export function useWorkspace(): WorkspaceContextValue {
  const value = useContext(WorkspaceContext);
  if (!value) throw new Error('useWorkspace must be used inside WorkspaceProvider');
  return value;
}
