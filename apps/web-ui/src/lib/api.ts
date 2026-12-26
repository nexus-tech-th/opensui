import type {
  AcpAgentInstallResponseDto,
  AcpRegistryCatalogDto,
  AcpRegistryDocumentDto,
  AcpRegistrySyncResultDto,
  AcpSyncReportDto,
  Agent,
  ApplicationAgentToolPermissions,
  ApplicationToolGrantSnapshot,
  ApplicationCatalogEntry,
  ApplicationToolSummary,
  CallApplicationToolRequest,
  CreateApplicationRequest,
  InstalledApplication,
  UpdateApplicationRequest,
  AttentionItem,
  AuthLogoutDto,
  AuthSessionDto,
  AuthSessionStatusDto,
  SignInLinksResponse,
  RemoteAccessStatus,
  RevokeAllSessionsResponse,
  ChannelSummaryDto,
  CleanupWorktreeRequest,
  ConnectDeviceDto,
  ConnectPairingOutcomeDto,
  ConnectPairingCancelDto,
  ConnectPairingSessionDto,
  ConnectPairRequest,
  ConnectRevokeDeviceResponse,
  ContextPackRequest,
  ContextPackResultDto,
  CreateAgentRequest,
  CreateChannelRequest,
  CreateIcsTokenRequest,
  CreateLineChannelRequest,
  CreateMemoryNoteRequest,
  CreateMissionRequest,
  CreateRsiGoalRequest,
  CreateNotificationWebhookRequest,
  CreatePlaybookRequest,
  CreateProjectRequest,
  CreateProviderInstanceRequest,
  CreateThreadRequest,
  CreateSecretRequest,
  CreateSecretRequestInput,
  CreateSecretResponse,
  BrowseDirRequest,
  BrowseDirResponse,
  DiscoverProjectsResponse,
  LinkedEnvironmentSummaryDto,
  LinkRemoteEnvironmentRequest,
  MakeDirRequest,
  MakeDirResponse,
  SelfEnvironmentInfoDto,
  UnifiedAttentionResponseDto,
  DelegateTaskRequest,
  DelegatedTask,
  ExternalChatGroupRecord,
  ExternalChatGroupResponse,
  ExternalChatMessageRecord,
  DeleteNotificationWebhookResponseDto,
  ForgePrGuideDto,
  ForgePrGuideRegenerateResponseDto,
  ForgePrSummaryDto,
  ForgeReviewRequest,
  ForgeReviewResponse,
  ForgeReviewPostRequest,
  ForgeReviewPostResponse,
  HumanTakeoverDto,
  IcsFeedTokenDto,
  InstallAcpAgentOptions,
  KnowledgeDirectiveDto,
  KnowledgeScanRequest,
  KnowledgeScanResultDto,
  LineChannelRecord,
  LineChannelResponse,
  ListExternalChatGroupsResponse,
  ListExternalChatMessagesResponse,
  ListLineChannelsResponse,
  ListPendingChannelActionsResponse,
  ListProjectsResponse,
  MemoryNoteDto,
  MessageMode,
  MissionDagDto,
  MissionSummaryDto,
  MissionTickResponseDto,
  NotificationWebhookDto,
  OAuthTunnelCallbackRequest,
  OAuthTunnelStartRequest,
  PatchMemoryNoteRequest,
  PendingChannelActionRecord,
  PendingChannelActionStatus,
  PauseAllAgentsResponse,
  PlaybookRunResponseDto,
  PlaybookSummaryDto,
  ProjectAgentsResponse,
  ProjectAgentAssignment,
  ProjectAgentAssignmentInput,
  ProjectAgentUpsertRequest,
  ProjectDetailResponse,
  ProjectResponse,
  ProjectSummary,
  PostChannelMessageRequest,
  ProbeProviderModelsRequest,
  ProbeProviderModelsResponse,
  ProviderAuthSessionPublic,
  ProviderCapability,
  ProviderCatalogEntry,
  ProviderInstance,
  QueuedMailboxMessageDto,
  QuotaCostsResponse,
  QuotaLimitsResponse,
  QuotaProbeResponseDto,
  QuotaSnapshotIngestRequest,
  RepoIndexScanResponseDto,
  RevokeIcsTokenResponseDto,
  RestoreCheckpointResponseDto,
  RouterDecisionDto,
  RouterRouteRequest,
  RegisterRsiCandidateRequest,
  RsiArchiveSnapshotDto,
  RsiAutopilotResponseDto,
  RsiCandidateDto,
  RsiEvaluateResponseDto,
  RsiGoalDto,
  RsiMetaUpgradeDto,
  RsiStepResponseDto,
  RunPlaybookRequest,
  ResolvePendingChannelActionRequest,
  ResolvePendingChannelActionResponse,
  SandboxCapabilitiesDto,
  SecretRequestDto,
  TakeoverResponseDto,
  TeammateMessageDto,
  Thread,
  ThreadRecord,
  ThreadForkRequest,
  ThreadMessage,
  ThreadOrganizeRequest,
  ThreadSearchHitDto,
  StartProviderLoginRequest,
  SubmitProviderLoginRequest,
  TrackForgePrRequest,
  TurnCheckpoint,
  UpdateAgentRequest,
  UpdateProviderInstanceRequest,
  UpdateThreadExecutionRequest,
  UpdateExternalChatGroupRequest,
  UpdateLineChannelRequest,
  UpdateProjectRequest,
  ValidateDirResponse,
  WikiCatalogResponseDto,
  WikiLintReportDto,
  WikiPageDetailDto,
  WikiPagesResponseDto,
  WikiRegenerateResponseDto,
  WikiSearchResponseDto,
  WikiUpsertRequestDto,
} from '../types/protocol';
import {
  apiUrl,
  ensureRuntimeConfig,
  isTokenSafeTarget,
  scrubPersistedDaemonTokens,
  isExplicitlyLocked,
  setExplicitlyLocked,
  setSessionToken,
  currentSessionToken,
  type ApiRuntimeConfig,
} from './runtime-config';
import {
  clearSignInLinkProblem,
  markSignInLinkRedeemed,
  recordSignInLinkProblem,
  restorePendingSignInCode,
  takePendingSignInCode,
} from './sign-in-link';
import { isTauriRuntime } from './tauri';
import { configureOfflineExecutor, enqueueOfflineAction, type OfflineAction } from './offline-outbox';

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

  /** The server's structured `error` code, when the body carried one. */
  public code: string | null = null;

  /** The conflicting project id carried by `project_path_taken` responses. */
  public projectId: string | null = null;

  /** The conflicting slug carried by `slug_taken` responses. */
  public slug: string | null = null;

  get unauthorized(): boolean {
    return this.status === 401 || this.status === 403;
  }
}

export function isUnauthorizedError(error: unknown): boolean {
  return error instanceof ApiError && error.unauthorized;
}

const MAX_ERROR_LENGTH = 400;
const MUTATING_METHODS = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);

function readErrorDetails(body: string, status: number, statusText: string, redactSecrets?: string[]): { message: string; code: string | null; projectId: string | null; slug: string | null } {
  let code: string | null = null;
  let projectId: string | null = null;
  let slug: string | null = null;
  let message = body;
  try {
    const parsed = JSON.parse(body) as { message?: unknown; error?: unknown; project_id?: unknown; slug?: unknown };
    const candidate = typeof parsed.message === 'string' ? parsed.message : parsed.error;
    if (typeof candidate === 'string') message = candidate === 'not_found' ? 'Not found on this daemon' : candidate;
    if (typeof parsed.error === 'string') code = parsed.error;
    if (typeof parsed.project_id === 'string') projectId = parsed.project_id;
    if (typeof parsed.slug === 'string') slug = parsed.slug;
  } catch {
    // Plain-text error bodies are used as they are.
  }
  if (/^\s*<(!doctype|html)/i.test(message)) message = `The daemon returned an HTML error page (HTTP ${status})`;
  let cleaned = message.trim() || statusText || `Request failed (HTTP ${status})`;
  if (redactSecrets) {
    for (const secret of redactSecrets) {
      cleaned = scrubSecret(cleaned, secret);
    }
  }
  return { message: cleaned.slice(0, MAX_ERROR_LENGTH), code, projectId, slug };
}

function opaqueSecretError(status: number, fallback: string): ApiError {
  if (status === 400) return new ApiError('The daemon rejected the secret (check minimum length and format).', status);
  if (status === 401 || status === 403) return new ApiError('Daemon session is locked or unauthorized. Unlock and retry.', status);
  if (status === 404) return new ApiError('This secret request no longer exists on the daemon.', status);
  if (status === 409) return new ApiError('This secret request was already fulfilled or cancelled.', status);
  if (status === 410) return new ApiError('This secret request has expired.', status);
  if (status === 413) return new ApiError('The secret exceeds the daemon maximum size limit.', status);
  if (status === 0) return new ApiError('Cannot reach the OpenSUI daemon vault.', 0);
  return new ApiError(fallback, status);
}

interface AuthSessionMemory {
  sessionId: string | null;
  csrfToken: string | null;
  expiresAt: string | null;
}

export interface AuthSessionSnapshot {
  authenticated: boolean;
  csrfReady: boolean;
  cookieUsable: boolean;
  sessionId: string | null;
  expiresAt: string | null;
}

let authMemory: AuthSessionMemory | null = null;
/** True only after the cookie has been observed on an authenticated probe. */
let preferCookieSession = false;
let authBootstrap: Promise<AuthSessionStatusDto> | null = null;
// The daemon boot id is the server's own per-process identity, stamped on every HTTP response
// and in the first websocket frame. The first id observed only initializes tracking; every later
// CHANGE is provably a different daemon world (restart, restore, or replacement at the same
// endpoint) and is reported to subscribers synchronously — before the carrying response reaches
// its caller — so stale-world completions are dead on arrival.
// World acceptance is generation-bound: every request captures the generation it started in,
// and only a response whose request started in the CURRENTLY accepted generation may prove a new
// boundary. A late old-world response (a straggler overlapping the transition) drains as dead
// instead of dragging the client backwards through alternating worlds.
let acceptedBootId: string | null = null;
let worldGeneration = 0;
// Whether this client has completed API contact with a headerless (pre-boot-id) daemon. The
// first boot id appearing after such contact is itself the first proof of a process-world
// change — treating it as benign initialization would pin pre-boot foreign evidence forever.
let contactedHeaderlessDaemon = false;
// Flap protection: genuinely alternating worlds (multi-daemon routing, restore loops) must
// degrade visibly instead of hydrating on every response.
const FLAP_WINDOW_MS = 30_000;
const FLAP_MAX_BOUNDARIES = 3;
let boundaryTimestamps: number[] = [];
// The quiet window runs from the last boundary EVIDENCE — accepted or refused — so continuous
// flapping can never rediscover acceptance every 30 seconds.
let lastBoundaryEvidenceAt = 0;
let bootWorldDegraded = false;
let degradedExitTimer: ReturnType<typeof setTimeout> | null = null;
const bootIdListeners = new Set<(bootId: string) => void>();
const flapListeners = new Set<(degraded: boolean) => void>();

function scheduleDegradedExit(): void {
  if (degradedExitTimer) clearTimeout(degradedExitTimer);
  const remaining = Math.max(FLAP_WINDOW_MS - (Date.now() - lastBoundaryEvidenceAt), 50);
  degradedExitTimer = setTimeout(() => {
    if (Date.now() - lastBoundaryEvidenceAt >= FLAP_WINDOW_MS) {
      // A full quiet interval with zero boundary evidence: the world has visibly stabilized.
      bootWorldDegraded = false;
      boundaryTimestamps = [];
      degradedExitTimer = null;
      for (const listener of [...flapListeners]) listener(false);
    } else {
      scheduleDegradedExit();
    }
  }, remaining);
}

function enterDegradedFlapState(): void {
  if (!bootWorldDegraded) {
    bootWorldDegraded = true;
    for (const listener of [...flapListeners]) listener(true);
  }
  scheduleDegradedExit();
}

/** Visible degraded state for alternating boot worlds. Entry and exit are explicit: the state
 *  clears only after a full quiet interval with no boundary evidence, with a visible recovery. */
export function isBootWorldDegraded(): boolean {
  return bootWorldDegraded;
}

export function subscribeBootWorldDegraded(listener: (degraded: boolean) => void): () => void {
  flapListeners.add(listener);
  return () => flapListeners.delete(listener);
}


export function getAcceptedBootId(): string | null {
  return acceptedBootId;
}

function tryAcceptBoundary(nextBootId: string | null): boolean {
  const now = Date.now();
  boundaryTimestamps = boundaryTimestamps.filter((t) => now - t < FLAP_WINDOW_MS);
  // Refused evidence restarts the quiet window exactly like accepted evidence.
  lastBoundaryEvidenceAt = now;
  if (bootWorldDegraded) return false;
  if (boundaryTimestamps.length >= FLAP_MAX_BOUNDARIES) {
    // Too many world transitions too fast: refuse further boundary evidence rather than
    // hydrating on every response. The last accepted world remains in force.
    enterDegradedFlapState();
    return false;
  }
  boundaryTimestamps.push(now);
  acceptedBootId = nextBootId;
  if (nextBootId === null) contactedHeaderlessDaemon = true;
  worldGeneration += 1;
  // Every in-flight auth operation belongs to the dead world. Ordering matters: abort the
  // generation's fetches first so a late response and its Set-Cookie can never be processed,
  // then reject every queued and in-flight waiter synchronously — nothing may hang — and only
  // then drop the shared bootstrap memo so the next hydration probes the NEW world's truth.
  abandonAuthOperationsAtBoundary();
  authBootstrap = null;
  for (const listener of [...bootIdListeners]) listener(nextBootId ?? 'headerless');
  return true;
}

/** Evaluate the boot evidence of one response. The hard rule: a response whose boot id
 * conflicts with the currently accepted world is NEVER delivered to a caller — unless that same
 * response is itself the accepted proof of a new world (in which case every pre-boundary caller
 * is already epoch-dead). This applies in normal and degraded modes alike, so foreign data can
 * never reach hydration, panels, guide caches, or mutations. */
function observeBootEvidence(rawBootId: string | null | undefined, requestGeneration: number): 'deliver' | 'world-mismatch' {
  const clean = typeof rawBootId === 'string' && rawBootId.trim() ? rawBootId.trim() : null;
  const initialized = acceptedBootId !== null || contactedHeaderlessDaemon;
  if (!initialized) {
    // First contact of this client: no accepted world exists yet, so nothing can conflict. A
    // headerless daemon initializes the headerless world; a boot-capable one initializes
    // tracking — there is no earlier world to protect.
    if (clean === null) contactedHeaderlessDaemon = true;
    else acceptedBootId = clean;
    return 'deliver';
  }
  const matchesAccepted = acceptedBootId !== null ? clean === acceptedBootId : clean === null;
  if (matchesAccepted) return 'deliver';
  // The response conflicts with the accepted world. It may prove a boundary only when its
  // request started in the currently accepted generation; a response to a pre-boundary request
  // is dead straggler evidence and can never move the client anywhere.
  if (requestGeneration !== worldGeneration) return 'world-mismatch';
  return tryAcceptBoundary(clean) ? 'deliver' : 'world-mismatch';
}

export function reportDaemonBootId(bootId: string | null | undefined): void {
  // Direct reports (websocket hellos) are only meaningful when fresh; callers pass the
  // connection's own generation through reportDaemonBootIdAtGeneration when binding matters.
  observeBootEvidence(bootId, worldGeneration);
}

/** Generation-bound variant for evidence whose freshness is tied to when its exchange began —
 * a websocket handshake captured at connection initiation. Stale-generation evidence is dead
 * on arrival and can never drag the client backwards. */
export function reportDaemonBootIdAtGeneration(bootId: string | null | undefined, generation: number): void {
  observeBootEvidence(bootId, generation);
}

export function getWorldGeneration(): number {
  return worldGeneration;
}

export function subscribeBootIdChange(listener: (bootId: string) => void): () => void {
  bootIdListeners.add(listener);
  return () => bootIdListeners.delete(listener);
}

// Test isolation: each installed fake daemon is a fresh process whose first contact must
// initialize tracking rather than look like a world change carried over from the last test.
export function resetBootIdTracking(): void {
  acceptedBootId = null;
  worldGeneration = 0;
  contactedHeaderlessDaemon = false;
  boundaryTimestamps = [];
  lastBoundaryEvidenceAt = 0;
  bootWorldDegraded = false;
  if (degradedExitTimer) clearTimeout(degradedExitTimer);
  degradedExitTimer = null;
}
let authOperationQueue: Promise<void> = Promise.resolve();
const unauthorizedListeners = new Set<() => void>();

type AuthQueueEntry = { abandon: (error: Error) => void };
const liveAuthEntries = new Set<AuthQueueEntry>();
const generationAuthControllers = new Map<number, AbortController>();

function authControllerForGeneration(generation: number): AbortController {
  let controller = generationAuthControllers.get(generation);
  if (!controller) {
    controller = new AbortController();
    generationAuthControllers.set(generation, controller);
  }
  return controller;
}

/** Auth operations are world-scoped and cancellable. Every operation is bound to the world
 * generation at enqueue time and carries that generation's AbortSignal into its fetches. The
 * serial chain advances when an entry SETTLES for any reason — completion, failure, or
 * abandonment at a world boundary — never when its underlying dead-world fetch happens to
 * return, so a blackholed pre-boundary operation can never jam the queue. Abandonment rejects
 * the caller immediately; if a transport cannot be aborted (a non-fetch Tauri path, say), the
 * operation's late completion is discarded by the settled guard without touching caller state,
 * and the operation bodies re-check `signal.aborted` before mutating any auth state. */
function enqueueAuthOperation<T>(operation: (signal: AbortSignal) => Promise<T>): Promise<T> {
  const generation = worldGeneration;
  const controller = authControllerForGeneration(generation);
  let abandonFn: (error: Error) => void = () => undefined;
  const entry: AuthQueueEntry = { abandon: (error) => abandonFn(error) };
  return new Promise<T>((resolve, reject) => {
    let settled = false;
    let releaseChain!: () => void;
    const chainReleaser = new Promise<void>((release) => { releaseChain = release; });
    const settle = (complete: () => void) => {
      if (settled) return;
      settled = true;
      liveAuthEntries.delete(entry);
      releaseChain();
      complete();
    };
    abandonFn = (error) => settle(() => reject(error));
    liveAuthEntries.add(entry);
    const start = async () => {
      if (settled) return; // abandoned while still queued: never starts
      try {
        const value = await operation(controller.signal);
        settle(() => resolve(value));
      } catch (error) {
        settle(() => reject(error instanceof Error ? error : new Error(String(error))));
      }
    };
    const turn = authOperationQueue.then(start, start);
    authOperationQueue = chainReleaser;
    void turn;
  });
}

/** Accepted boundary, auth teardown: (a) abort every live generation controller so in-flight
 * auth fetches are cancelled and a late response — and its Set-Cookie — can never be processed;
 * (b) reject every queued and in-flight waiter with the typed world-mismatch error, so nothing
 * hangs and every waiter settles synchronously at the boundary; (c) the bootstrap memo is
 * dropped by the caller. No queue swap is needed or permitted: the chain releases itself as
 * each entry settles. */
function abandonAuthOperationsAtBoundary() {
  for (const controller of generationAuthControllers.values()) controller.abort();
  generationAuthControllers.clear();
  for (const entry of [...liveAuthEntries]) entry.abandon(new WorldMismatchError());
}

function emitUnauthorized(): void {
  unauthorizedListeners.forEach((listener) => listener());
}

export function subscribeAuthFailure(listener: () => void): () => void {
  unauthorizedListeners.add(listener);
  return () => unauthorizedListeners.delete(listener);
}

export function getAuthSessionSnapshot(): AuthSessionSnapshot {
  return {
    authenticated: authMemory !== null || preferCookieSession,
    csrfReady: authMemory?.csrfToken != null,
    cookieUsable: preferCookieSession,
    sessionId: authMemory?.sessionId ?? null,
    expiresAt: authMemory?.expiresAt ?? null,
  };
}

function headersObject(input: HeadersInit | undefined): Record<string, string> {
  if (!input) return {};
  if (input instanceof Headers) {
    const output: Record<string, string> = {};
    input.forEach((value, key) => {
      output[key] = value;
    });
    return output;
  }
  if (Array.isArray(input)) return Object.fromEntries(input);
  return { ...input };
}

function csrfHeaderName(): 'x-opensui-csrf' {
  return 'x-opensui-csrf';
}

/** A response whose boot id conflicts with the accepted daemon world was never delivered.
 *  Foreign-world bytes must not reach hydration, panels, guide caches, or mutations — in
 *  normal operation this only races a boundary; in the degraded flap state it is the visible
 *  proof that unauthenticated-by-boot-id data is genuinely paused. */
export class WorldMismatchError extends ApiError {
  constructor() {
    super('The daemon world changed underneath this request', 490);
    this.name = 'WorldMismatchError';
  }
}

interface SendOptions {
  skipAuthorization?: boolean;
  idempotencyKey?: string;
  /** Never retain raw server error body bytes in thrown ApiError messages (used for secret delivery). */
  suppressErrorBody?: boolean;
  /** Scrub exact secrets from raw response error text before any truncation. */
  redactSecrets?: string[];
  /** Background pollers can observe auth failure without triggering a workspace-wide hydration. */
  suppressAuthFailure?: boolean;
  /** Set when a 401 belongs to a public credential attempt and is not evidence about the current session. */
  preserveAuthStateOnFailure?: boolean;
  /** World-scoped cancellation: auth operations carry their generation's abort signal. */
  signal?: AbortSignal;
  /** Optional observer for response headers on successful responses (e.g. kickoff warnings). */
  onHeaders?: (headers: Headers) => void;
}

async function send(path: string, config: ApiRuntimeConfig, init?: RequestInit, options: SendOptions = {}): Promise<Response> {
  const headers: Record<string, string> = {
    'content-type': 'application/json',
    ...headersObject(init?.headers),
  };
  const method = (init?.method ?? 'GET').toUpperCase();
  if (config.token && !options.skipAuthorization && !(preferCookieSession && authMemory?.csrfToken)) {
    headers.authorization = `Bearer ${config.token}`;
  }
  if (MUTATING_METHODS.has(method) && authMemory?.csrfToken) headers[csrfHeaderName()] = authMemory.csrfToken;
  if (options.idempotencyKey) headers['x-idempotency-key'] = options.idempotencyKey;
  try {
    // Cross-origin Tauri uses its memory-only bearer fallback and must not depend on credentialed CORS.
    // Bind this request to the world generation it starts in: only a response to a request
    // initiated in the currently accepted world may prove a boundary. Late stragglers from a
    // dead world are drained by the generation check inside observeBootEvidence. Read requests
    // retry through mismatches within a tight bound: in a flapping world every other response
    // belongs to the accepted world, so a bounded retry converges — while persistent foreign
    // routing still fails closed. Mutations never retry: whether they applied server-side is
    // unknowable, and re-execution is the worse outcome.
    const readOnly = !MUTATING_METHODS.has(method);
    const maxAttempts = readOnly ? 3 : 1;
    for (let attempt = 1; ; attempt += 1) {
      const requestGeneration = worldGeneration;
      let response: Response;
      try {
        response = await fetch(apiUrl(path, config), { ...init, headers, credentials: isTauriRuntime() ? 'omit' : 'include', signal: options.signal ?? init?.signal ?? null });
      } catch {
        if (attempt === maxAttempts) throw new ApiError('Cannot reach the OpenSUI daemon', 0);
        continue;
      }
      // Every response is world evidence, evaluated synchronously before this response's body
      // ever reaches its caller — so the boundary a changed boot id triggers makes stale-world
      // completions dead on arrival.
      const verdict = observeBootEvidence(response.headers.get('x-opensui-boot-id'), requestGeneration);
      if (verdict === 'deliver') return response;
      if (attempt === maxAttempts) throw new WorldMismatchError();
    }
  } catch (error) {
    // Typed failures — world mismatch, unreachable daemon — must survive with their identity:
    // callers and the workspace treat them very differently from each other.
    if (error instanceof ApiError) throw error;
    throw new ApiError('Cannot reach the OpenSUI daemon', 0);
  }
}

async function request<T>(path: string, init?: RequestInit, options: SendOptions = {}): Promise<T> {
  let config = await ensureRuntimeConfig();
  let response = await send(path, config, init, options);
  if (response.status === 401 && isTauriRuntime()) {
    // The desktop daemon may have written or rotated its token since we last asked.
    // Drop any stale memory bearer fallback first so a rotated Tauri connection token is visible.
    const previousToken = config.token;
    if (!isExplicitlyLocked()) setSessionToken(null);
    const refreshed = await ensureRuntimeConfig(true);
    if (refreshed.token && refreshed.token !== previousToken) {
      config = refreshed;
      response = await send(path, config, init, options);
    }
  }
  if (!response.ok) {
    const body = await response.text().catch(() => '');
    const csrfRejected = response.status === 403 && (
      body.trim() === 'csrf_required'
      || (() => {
        try {
          const parsed = JSON.parse(body) as { error?: unknown; message?: unknown };
          return parsed.error === 'csrf_required' || parsed.message === 'csrf_required';
        } catch {
          return false;
        }
      })()
    );
    // The error code belongs to THIS response alone: a suppressed body is never parsed, so no
    // stale code from an unrelated earlier request can leak into this error.
    const details = options.suppressErrorBody
      ? { message: `Request failed (HTTP ${response.status})`, code: null, projectId: null, slug: null }
      : readErrorDetails(body, response.status, response.statusText, options.redactSecrets);
    const error = new ApiError(details.message, response.status);
    error.code = details.code;
    error.projectId = details.projectId;
    error.slug = details.slug;
    if ((error.status === 401 || csrfRejected) && !options.preserveAuthStateOnFailure) {
      // A later central rehydrate must probe the daemon again rather than reusing stale auth memory
      // or a rejected memory-only bearer token. Ordinary permission/scope 403s are operation
      // failures, not evidence that the session died.
      authMemory = null;
      preferCookieSession = false;
      setSessionToken(null);
      if (!options.suppressAuthFailure) emitUnauthorized();
    }
    throw error;
  }
  options.onHeaders?.(response.headers);
  const body = await response.text();
  if (!body) return undefined as T;
  try {
    return JSON.parse(body) as T;
  } catch {
    throw new ApiError('The daemon replied with something that is not JSON. Is it up to date?', response.status);
  }
}

function post<T>(path: string, body?: unknown, options: SendOptions = {}): Promise<T> {
  return request<T>(path, { method: 'POST', body: JSON.stringify(body ?? {}) }, options);
}

function patch<T>(path: string, body: unknown, options: SendOptions = {}): Promise<T> {
  return request<T>(path, { method: 'PATCH', body: JSON.stringify(body) }, options);
}

function put<T>(path: string, body: unknown, options: SendOptions = {}): Promise<T> {
  return request<T>(path, { method: 'PUT', body: JSON.stringify(body) }, options);
}

function del<T>(path: string): Promise<T> {
  return request<T>(path, { method: 'DELETE' });
}

function encodeId(id: string): string {
  return encodeURIComponent(id);
}

function query(params: Record<string, string | null | undefined>): string {
  const search = new URLSearchParams();
  Object.entries(params).forEach(([key, value]) => {
    if (value != null && value !== '') search.set(key, value);
  });
  const text = search.toString();
  return text ? `?${text}` : '';
}

function scrubSecret(message: string, secret: string): string {
  if (!secret || !message.includes(secret)) return message;
  // Cutting a very short value out of a sentence would reveal it by the shape of the gaps.
  return secret.length < 4 ? 'The daemon rejected the secret' : message.split(secret).join('[redacted]');
}

function applicationSecretValues(body: CreateApplicationRequest | UpdateApplicationRequest): string[] {
  return Object.values(body.credentials ?? {}).filter((value): value is string => Boolean(value));
}

function unwrapArray<T>(payload: unknown, keys: string[]): T[] {
  if (Array.isArray(payload)) return payload as T[];
  if (typeof payload === 'object' && payload !== null) {
    for (const key of keys) {
      const value = (payload as Record<string, unknown>)[key];
      if (Array.isArray(value)) return value as T[];
    }
  }
  return [];
}

type UnknownRecord = Record<string, unknown>;

function asRecord(value: unknown): UnknownRecord | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value) ? value as UnknownRecord : null;
}

function unwrapNamedValue(payload: unknown, key: string): unknown {
  const record = asRecord(payload);
  return record && key in record ? record[key] : payload;
}

function arrayOf<T>(value: unknown): T[] {
  return Array.isArray(value) ? value as T[] : [];
}

function text(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback;
}

function nullableText(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

function stringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];
}

function numberValue(value: unknown, fallback = 0): number {
  const parsed = typeof value === 'number' ? value : typeof value === 'string' ? Number(value) : Number.NaN;
  return Number.isFinite(parsed) ? parsed : fallback;
}

function booleanValue(value: unknown, fallback = false): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

function firstPresent(...values: unknown[]): unknown {
  return values.find((value) => value !== undefined);
}

function confirmationMode(value: unknown): ProjectSummary['start_confirmation_mode'] {
  return value === 'confirm_when_unsure' || value === 'auto_start' ? value : 'always_confirm';
}

function normalizeProjectSummary(value: unknown): ProjectSummary {
  const wrapper = asRecord(value);
  const nested = wrapper ? asRecord(wrapper.project) : null;
  const source = nested ?? wrapper ?? {};
  const container = wrapper ?? {};
  const agentArrayCount = Array.isArray(container.agents) ? container.agents.length : undefined;
  const summary: ProjectSummary = {
    id: text(source.id),
    name: text(source.name),
    slug: text(source.slug),
    description: nullableText(source.description),
    repo_path: text(source.repo_path),
    default_branch: text(source.default_branch, 'main'),
    aliases: stringArray(source.aliases),
    tags: stringArray(source.tags),
    start_confirmation_mode: confirmationMode(source.start_confirmation_mode),
    created_at: text(source.created_at),
    updated_at: text(source.updated_at),
  };
  const agentCount = firstPresent(container.agent_count, source.agent_count, agentArrayCount);
  if (agentCount !== undefined) summary.agent_count = numberValue(agentCount);
  const boundGroupCount = firstPresent(container.bound_group_count, source.bound_group_count, container.bound_groups_count, source.bound_groups_count, container.external_group_count, source.external_group_count);
  if (boundGroupCount !== undefined) summary.bound_group_count = numberValue(boundGroupCount);
  const activeThreadCount = firstPresent(container.active_thread_count, source.active_thread_count, container.thread_count, source.thread_count);
  if (activeThreadCount !== undefined) summary.active_thread_count = numberValue(activeThreadCount);
  if (typeof source.archived_at === 'string' || source.archived_at === null) summary.archived_at = nullableText(source.archived_at);
  return summary;
}

function normalizeProjectDetail(payload: unknown): ProjectDetailResponse {
  const root = asRecord(payload);
  const projectValue = root && 'project' in root ? root.project : payload;
  const projectRecord = asRecord(projectValue);
  return {
    project: normalizeProjectSummary(projectValue),
    agents: arrayOf<ProjectAgentAssignment>(root?.agents ?? projectRecord?.agents),
    bound_groups: arrayOf<unknown>(root?.bound_groups ?? projectRecord?.bound_groups).map(normalizeExternalChatGroup),
    threads: arrayOf<ThreadRecord>(root?.threads ?? projectRecord?.threads),
  };
}

function normalizeLineChannel(value: unknown): LineChannelRecord {
  const record = asRecord(value) ?? {};
  const channel: LineChannelRecord = {
    id: text(record.id),
    name: text(record.name),
    routing_mode: record.routing_mode === 'group_hub' ? 'group_hub' : 'dedicated',
    agent_id: nullableText(record.agent_id),
    bot_user_id: nullableText(record.bot_user_id),
    bot_display_name: nullableText(record.bot_display_name),
    mention_aliases: stringArray(record.mention_aliases),
    owner_user_ids: stringArray(record.owner_user_ids),
    allowed_approver_user_ids: stringArray(record.allowed_approver_user_ids),
    allowed_group_ids: stringArray(record.allowed_group_ids),
    approval_actor_policy: record.approval_actor_policy === 'requester_or_allowed' ? 'requester_or_allowed' : 'owner_and_allowed_only',
    default_confirmation_mode: confirmationMode(record.default_confirmation_mode),
    enabled: booleanValue(record.enabled, true),
    has_channel_secret: booleanValue(firstPresent(record.has_channel_secret, record.channel_secret_stored)),
    has_access_token: booleanValue(firstPresent(record.has_access_token, record.has_channel_access_token, record.channel_access_token_stored)),
    created_at: text(record.created_at),
    updated_at: text(record.updated_at),
  };
  if (typeof record.webhook_path === 'string') channel.webhook_path = record.webhook_path;
  if (typeof record.webhook_url === 'string') channel.webhook_url = record.webhook_url;
  return channel;
}

function normalizeExternalChatGroup(value: unknown): ExternalChatGroupRecord {
  const record = asRecord(value) ?? {};
  const externalGroupId = text(record.external_group_id);
  return {
    id: text(record.id),
    platform: text(record.platform, 'line'),
    external_group_id: externalGroupId,
    chat_type: text(record.chat_type, 'group'),
    title: text(firstPresent(record.title, record.display_name)) || externalGroupId || 'LINE group',
    default_project_id: nullableText(record.default_project_id),
    multi_project: booleanValue(record.multi_project),
    retention_days: numberValue(record.retention_days),
    allowed_agent_ids: stringArray(record.allowed_agent_ids),
    message_count: numberValue(firstPresent(record.message_count, record.deduplicated_message_count, record.deduped_message_count)),
    last_message_at: nullableText(record.last_message_at),
    created_at: text(record.created_at),
    updated_at: text(record.updated_at),
  };
}

function normalizeExternalChatMessage(value: unknown): ExternalChatMessageRecord {
  const record = asRecord(value) ?? {};
  return {
    id: text(record.id),
    group_id: text(record.group_id),
    external_message_id: text(record.external_message_id),
    sender_external_id: nullableText(firstPresent(record.sender_external_id, record.sender_user_id)),
    sender_display_name: nullableText(record.sender_display_name),
    sender_agent_id: nullableText(record.sender_agent_id),
    message_type: text(record.message_type, 'text'),
    content_text: text(firstPresent(record.content_text, record.content, record.text)),
    quoted_message_id: nullableText(record.quoted_message_id),
    quote_token: nullableText(record.quote_token),
    mentions: stringArray(firstPresent(record.mentions, record.mentioned_agent_ids)),
    created_at: text(record.created_at),
  };
}

function normalizePendingChannelActionStatus(value: unknown): PendingChannelActionStatus {
  switch (text(value).toUpperCase()) {
    case 'PENDING': return 'PENDING';
    case 'APPROVED': return 'APPROVED';
    case 'REJECTED': return 'REJECTED';
    case 'CANCELLED': return 'CANCELLED';
    default: return 'EXPIRED';
  }
}

function normalizePendingChannelAction(value: unknown): PendingChannelActionRecord {
  const record = asRecord(value) ?? {};
  return {
    id: text(record.id),
    platform: text(record.platform, 'line'),
    channel_id: nullableText(record.channel_id),
    group_id: nullableText(record.group_id),
    external_chat_id: nullableText(record.external_chat_id),
    agent_id: nullableText(record.agent_id),
    requester_external_id: nullableText(firstPresent(record.requester_external_id, record.requester_user_id)),
    kind: text(record.kind, 'pick_project'),
    task_prompt: text(firstPresent(record.task_prompt, record.prompt, record.summary)),
    candidate_project_ids: stringArray(record.candidate_project_ids),
    selected_project_id: nullableText(firstPresent(record.selected_project_id, record.project_id)),
    attention_item_id: nullableText(record.attention_item_id),
    quote_token: nullableText(record.quote_token),
    status: normalizePendingChannelActionStatus(record.status),
    resolved_by: nullableText(record.resolved_by),
    expires_at: text(record.expires_at),
    created_at: text(record.created_at),
    resolved_at: nullableText(record.resolved_at),
  };
}

function normalizeResolvePendingChannelActionResponse(payload: unknown): ResolvePendingChannelActionResponse {
  const root = asRecord(payload);
  return {
    action: normalizePendingChannelAction(root && 'action' in root ? root.action : payload),
    ...(root && 'thread_id' in root ? { thread_id: nullableText(root.thread_id) } : {}),
  };
}

function applySessionDto(dto: { session_id?: string | null; csrf_token?: string | null; expires_at?: string | null }): void {
  authMemory = {
    sessionId: typeof dto.session_id === 'string' ? dto.session_id : null,
    csrfToken: typeof dto.csrf_token === 'string' ? dto.csrf_token : null,
    expiresAt: typeof dto.expires_at === 'string' ? dto.expires_at : null,
  };
}

async function readAuthSession(signal?: AbortSignal): Promise<AuthSessionStatusDto> {
  try {
    return await request<AuthSessionStatusDto>('/api/auth/session', undefined, { skipAuthorization: true, signal });
  } catch (error) {
    // Older daemons only implement `/api/auth/status`. Unknown auth endpoints are auth-gated on
    // current mainline, so unauthenticated probes can produce 401 before routing ever yields 404/405.
    if (!(error instanceof ApiError) || ![401, 403, 404, 405].includes(error.status)) throw error;
    return await request<AuthSessionStatusDto>('/api/auth/status', undefined, { skipAuthorization: true, signal });
  }
}

function throwIfAuthWorldAbandoned(signal: AbortSignal): void {
  // A transport that cannot be aborted still settles here: the late result is discarded without
  // touching auth state, exactly as if the fetch itself had been cancelled.
  if (signal.aborted) throw new WorldMismatchError();
}

function expectedBootHeaders(): Record<string, string> {
  return acceptedBootId ? { 'x-opensui-expected-boot-id': acceptedBootId } : {};
}

async function redeemSignInLinkCodeDirect(code: string, signal?: AbortSignal): Promise<AuthSessionDto> {
  const reply = await request<AuthSessionDto>(
    '/api/auth/sign-in',
    {
      method: 'POST',
      body: JSON.stringify({ code }),
      headers: expectedBootHeaders(),
    },
    // The exact code is scrubbed if a broken daemon or proxy echoes it, while the structured
    // sign_in_link_invalid code remains available so the lock screen can explain what happened.
    { skipAuthorization: true, redactSecrets: [code], suppressAuthFailure: true, preserveAuthStateOnFailure: true, signal },
  );
  if (signal) throwIfAuthWorldAbandoned(signal);
  if (
    typeof reply.session_id !== 'string'
    || typeof reply.csrf_token !== 'string'
    || typeof reply.expires_at !== 'string'
  ) {
    // A reverse proxy can return syntactically valid JSON in the wrong shape. That is exactly
    // as indeterminate as unparsable JSON: the one-time code must survive for a later retry.
    throw new ApiError('The daemon replied with something that is not JSON. Is it up to date?', 200);
  }
  applySessionDto(reply);
  return reply;
}

export function signInWithLinkCode(code: string): Promise<AuthSessionDto> {
  return enqueueAuthOperation((signal) => redeemSignInLinkCodeDirect(code, signal));
}

async function createSignInLinksDirect(signal?: AbortSignal): Promise<SignInLinksResponse> {
  const reply = await request<SignInLinksResponse>(
    '/api/auth/sign-in-links',
    { method: 'POST', body: '{}', headers: expectedBootHeaders() },
    // A failed mint must never surface server text: it could accidentally carry freshly generated
    // one-time URLs. The status is enough for the panel's older-daemon and retry copy.
    { signal, suppressErrorBody: true },
  );
  if (signal) throwIfAuthWorldAbandoned(signal);
  return reply;
}

export function createSignInLinks(): Promise<SignInLinksResponse> {
  return enqueueAuthOperation((signal) => createSignInLinksDirect(signal));
}

export function getRemoteAccess(): Promise<RemoteAccessStatus> {
  return request<RemoteAccessStatus>('/api/remote-access');
}

export function revokeAllSessions(): Promise<RevokeAllSessionsResponse> {
  return enqueueAuthOperation(async (signal) => {
    const reply = await request<RevokeAllSessionsResponse>(
      '/api/auth/sessions/revoke-all',
      { method: 'POST', body: '{}', headers: expectedBootHeaders() },
      // A failed revoke-all must not tear down or indirectly rehydrate the current session.
      // Once a 200 is known, local cleanup below is unconditional instead.
      { signal, suppressAuthFailure: true, preserveAuthStateOnFailure: true },
    );
    authMemory = null;
    preferCookieSession = false;
    authBootstrap = null;
    setSessionToken(null);
    return reply;
  });
}

/**
 * Restore the cookie-backed session after reload. No bearer token is ever written to browser
 * storage; a host-provided Tauri bootstrap token remains memory-only and is exchanged here.
 */
export async function bootstrapAuthSession(force = false): Promise<AuthSessionStatusDto> {
  if (!force && authBootstrap) return authBootstrap;
  const bootstrap = enqueueAuthOperation(async (signal) => {
    scrubPersistedDaemonTokens();

    // A fragment sign-in code is redeemed before the session probe, inside the serialized auth
    // queue. Retryable transport/world failures put it back untouched; a definitive invalid
    // answer becomes lock-screen copy only if no existing session is found below.
    const pendingCode = takePendingSignInCode();
    if (pendingCode) {
      try {
        await redeemSignInLinkCodeDirect(pendingCode.code, signal);
        throwIfAuthWorldAbandoned(signal);
        markSignInLinkRedeemed();
      } catch (error) {
        // Retryability is deliberately exhaustive: transport failure, 5xx, malformed success
        // bodies (surfaced as an ApiError with the successful HTTP status), and every 409 put
        // the only in-memory copy back. Definitive 4xx answers become lock-screen copy. Unknown
        // exceptions are conservative retries too — the code is never silently dropped.
        if (error instanceof ApiError && error.status >= 400 && error.status < 500 && error.status !== 409) {
          recordSignInLinkProblem('link_expired');
        } else {
          restorePendingSignInCode(pendingCode);
        }
        if (error instanceof WorldMismatchError || signal.aborted) throw error;
      }
    }

    let status = await readAuthSession(signal);
    throwIfAuthWorldAbandoned(signal);
    if (status.authenticated) {
      applySessionDto(status);
      throwIfAuthWorldAbandoned(signal);
      preferCookieSession = true;
      clearSignInLinkProblem();
      return status;
    }
    // A negative daemon probe is auth truth; stale CSRF material must never resurrect a session.
    authMemory = null;
    preferCookieSession = false;

    const config = await ensureRuntimeConfig();
    if (config.token && !isExplicitlyLocked()) {
      try {
        await createAuthSessionDirect(config.token, signal);
        const exchangedMemory = authMemory as AuthSessionMemory | null;
        status = {
          authenticated: true,
          mode: preferCookieSession ? 'session' : 'bearer',
          session_id: exchangedMemory?.sessionId ?? null,
          csrf_token: exchangedMemory?.csrfToken ?? null,
          expires_at: exchangedMemory?.expiresAt ?? null,
        };
        clearSignInLinkProblem();
      } catch (error) {
        if (!(error instanceof ApiError) || !error.unauthorized) throw error;
      }
    }
    return status;
  });
  // Cache only the in-flight probe. Successful sessions can expire or be revoked, so every later
  // central rehydrate must ask the daemon for fresh authentication truth.
  authBootstrap = bootstrap;
  try {
    return await bootstrap;
  } finally {
    if (authBootstrap === bootstrap) authBootstrap = null;
  }
}

function exchangePathIsSafe(baseUrl: string): boolean {
  return isTokenSafeTarget(baseUrl);
}

async function createAuthSessionDirect(token: string, signal?: AbortSignal): Promise<AuthSessionDto> {
  const cleanToken = token.trim();
  if (!cleanToken) throw new ApiError('Enter the daemon bootstrap token', 400);
  const config = await ensureRuntimeConfig();
  if (!exchangePathIsSafe(config.baseUrl)) {
    throw new ApiError('Refusing to send the daemon bootstrap token to a remote cleartext host', 400);
  }
  const mintHeaders: Record<string, string> = {
    authorization: `Bearer ${cleanToken}`,
    'x-opensui-token': cleanToken,
  };
  // Server-enforced world binding: once a world is accepted, the mint names it, and the daemon
  // compares BEFORE creating anything — a replacement answers 409 auth_world_mismatch with no
  // session row and no Set-Cookie, covering the case where the mint response itself would be
  // the first evidence of the replacement (client-side abort can never react that early).
  if (acceptedBootId) mintHeaders['x-opensui-expected-boot-id'] = acceptedBootId;
  if (signal) throwIfAuthWorldAbandoned(signal);
  const reply = await request<AuthSessionDto>(
    '/api/auth/session',
    {
      method: 'POST',
      body: '{}',
      headers: mintHeaders,
    },
    // Explicit bootstrap headers above replace, rather than duplicate, the ambient memory-only token.
    // The error body is never surfaced here: a misbehaving daemon or proxy could echo the bearer
    // token back, and the message ends up in a toast.
    { skipAuthorization: true, suppressErrorBody: true, redactSecrets: [cleanToken], signal },
  );
  if (signal) throwIfAuthWorldAbandoned(signal);
  applySessionDto(reply);

  // The cookie is invisible to JavaScript. Probe the session endpoint to learn whether the browser
  // attached it; if not (notably the cross-origin Tauri WebView), keep the bearer fallback strictly
  // in memory rather than persisting it anywhere.
  let cookieConfirmed = false;
  if (signal) throwIfAuthWorldAbandoned(signal);
  try {
    const probe = await readAuthSession(signal);
    if (signal) throwIfAuthWorldAbandoned(signal);
    if (probe.authenticated) {
      if (probe.csrf_token) applySessionDto({ ...reply, csrf_token: probe.csrf_token });
      if (signal) throwIfAuthWorldAbandoned(signal);
      preferCookieSession = true;
      cookieConfirmed = true;
    }
  } catch (error) {
    // A boundary abort or world mismatch is never transient: the operation is dead-world work
    // and every fallback mutation below would write credentials the locked world must not carry.
    if ((signal && signal.aborted) || error instanceof WorldMismatchError) throw error;
    // A transient probe failure must not discard the successful cookie login. Same-origin browsers
    // are expected to carry the cookie on later requests; Tauri can still use memory-only bearer.
    if (signal) throwIfAuthWorldAbandoned(signal);
    preferCookieSession = !isTauriRuntime();
    cookieConfirmed = preferCookieSession;
  }
  if (signal) throwIfAuthWorldAbandoned(signal);
  void cookieConfirmed;
  if (isTauriRuntime() && !preferCookieSession) {
    // Cross-origin desktop WebViews may be unable to use SameSite cookies. Retain the bootstrap
    // credential strictly in memory for the bearer fallback; browser storage remains untouched.
    setSessionToken(cleanToken);
  } else {
    setSessionToken(null);
  }
  if (signal) throwIfAuthWorldAbandoned(signal);
  return reply;
}

function createAuthSession(token: string): Promise<AuthSessionDto> {
  return enqueueAuthOperation((signal) => createAuthSessionDirect(token, signal));
}

export interface RevocationCredentials {
  csrfToken: string | null;
  bearerToken: string | null;
}

/** Capture the credentials a revocation needs BEFORE anything is cleared: the CSRF token the
 * server demands of cookie-authenticated mutations, and the memory-only bearer the Tauri
 * fallback relies on. A sign-out that outlives its own cleanup must never depend on ambient
 * auth state being repopulated. */
export function captureRevocationCredentials(): RevocationCredentials {
  const memory = authMemory as AuthSessionMemory | null;
  return {
    csrfToken: memory?.csrfToken ?? null,
    bearerToken: currentSessionToken(),
  };
}

async function logoutAuthSession(credentials?: RevocationCredentials): Promise<AuthLogoutDto> {
  return enqueueAuthOperation(async (signal) => {
    try {
      // Explicit credentials, when given, are attached directly: ambient auth memory may already
      // be cleared by the caller's own cleanup, and the server rejects a cookie-authenticated
      // logout without matching CSRF — leaving the old session alive after an explicit sign-out.
      const explicitHeaders: Record<string, string> = {};
      if (credentials?.csrfToken) explicitHeaders[csrfHeaderName()] = credentials.csrfToken;
      if (credentials?.bearerToken) explicitHeaders.authorization = `Bearer ${credentials.bearerToken}`;
      const reply = await request<AuthLogoutDto>(
        '/api/auth/logout',
        { method: 'POST', body: '{}', headers: explicitHeaders },
        { signal, skipAuthorization: Boolean(credentials?.bearerToken) },
      );
      if (signal.aborted) throw new WorldMismatchError();
      authMemory = null;
      preferCookieSession = false;
      authBootstrap = null;
      setSessionToken(null);
      return reply;
    } catch (error) {
      if ((signal.aborted) || error instanceof WorldMismatchError) throw error;
      // A 401 means the presented credential/session is already invalid. Network, 5xx, and CSRF
      // failures are uncertain: retain the memory-only fallback so a later revocation retry is
      // actually authenticated instead of failing because the client discarded its own credential.
      if (error instanceof ApiError && error.status === 401) {
        authMemory = null;
        preferCookieSession = false;
        authBootstrap = null;
        setSessionToken(null);
      }
      throw error;
    }
  });
}

function clearAuthSession(): void {
  authMemory = null;
  preferCookieSession = false;
  authBootstrap = null;
  scrubPersistedDaemonTokens();
}

export interface OfflineQueueReceipt {
  queued: true;
  offline: true;
  idempotencyKey: string;
}

export function isOfflineQueueReceipt(value: unknown): value is OfflineQueueReceipt {
  return typeof value === 'object' && value !== null && (value as { offline?: unknown }).offline === true;
}

function offlineIdempotencyKey(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `offline-${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

async function postOrQueue<T>(path: string, body: unknown = {}): Promise<T | OfflineQueueReceipt> {
  const idempotencyKey = offlineIdempotencyKey();
  try {
    return await post<T>(path, body, { idempotencyKey });
  } catch (error) {
    if (!(error instanceof ApiError) || error.status !== 0) throw error;
    const action = await enqueueOfflineAction({ method: 'POST', path, body, idempotencyKey });
    return { queued: true, offline: true, idempotencyKey: action.idempotencyKey };
  }
}

async function executeOfflineAction(action: OfflineAction): Promise<unknown> {
  return request(action.path, {
    method: action.method,
    body: action.body === undefined ? undefined : JSON.stringify(action.body),
  }, { idempotencyKey: action.idempotencyKey });
}
configureOfflineExecutor(executeOfflineAction);

export const api = {
  health: () => request<{ status: string; service: string; version: string; auth_required?: boolean }>('/health'),
  listProviders: () => request<ProviderCapability[]>('/api/providers'),
  probeProviderModels: (providerId: string, body: ProbeProviderModelsRequest = {}) =>
    post<ProbeProviderModelsResponse>(`/api/providers/${encodeId(providerId)}/probe-models`, body),

  bootstrapAuthSession,
  reportDaemonBootId,
  subscribeBootIdChange,
  getAcceptedBootId,
  getWorldGeneration,
  reportDaemonBootIdAtGeneration,
  isBootWorldDegraded,
  subscribeBootWorldDegraded,
  createAuthSession,
  signInWithLinkCode,
  createSignInLinks,
  getRemoteAccess,
  revokeAllSessions,
  getAuthSession: () => bootstrapAuthSession(true),
  readAuthSession,
  logoutAuthSession,
  captureRevocationCredentials,
  logout: logoutAuthSession,
  clearAuthSession,
  getAuthSessionSnapshot,
  subscribeAuthFailure,

  listAgents: (includeArchived = false) => request<Agent[]>(`/api/agents${includeArchived ? '?include_archived=true' : ''}`),
  createAgent: (body: CreateAgentRequest) => post<Agent>('/api/agents', body),
  updateAgent: (agentId: string, body: UpdateAgentRequest) => patch<Agent>(`/api/agents/${encodeId(agentId)}`, body),
  archiveAgent: (agentId: string, force = false) =>
    request<{ archived: boolean; agent: Agent }>(`/api/agents/${encodeId(agentId)}${force ? '?force=true' : ''}`, { method: 'DELETE' }),
  restoreAgent: (agentId: string) => post<Agent>(`/api/agents/${encodeId(agentId)}/restore`),
  pauseAllAgents: () => post<PauseAllAgentsResponse>('/api/agents/pause-all'),

  listProviderInstances: () =>
    request<{ instances: ProviderInstance[]; catalog: ProviderCatalogEntry[] }>('/api/provider-instances'),
  createProviderInstance: (body: CreateProviderInstanceRequest) =>
    post<{ instance: ProviderInstance }>('/api/provider-instances', body, {
      suppressErrorBody: true,
      redactSecrets: body.api_key ? [body.api_key] : [],
    }),
  updateProviderInstance: (id: string, body: UpdateProviderInstanceRequest) =>
    patch<{ instance: ProviderInstance }>(`/api/provider-instances/${encodeId(id)}`, body, {
      suppressErrorBody: true,
      redactSecrets: body.api_key ? [body.api_key] : [],
    }),
  deleteProviderInstance: (id: string) =>
    del<{ deleted: boolean; instance_id: string }>(`/api/provider-instances/${encodeId(id)}`),
  probeProviderInstance: (id: string) =>
    post<{ instance: ProviderInstance; discovered_models: string[]; binary_available: boolean; summary: string }>(
      `/api/provider-instances/${encodeId(id)}/probe`,
    ),
  startProviderLogin: (id: string, body: StartProviderLoginRequest = {}) =>
    post<{ session: ProviderAuthSessionPublic }>(`/api/provider-instances/${encodeId(id)}/login/start`, body),
  pollProviderLogin: (id: string, sessionId: string) =>
    request<{ session: ProviderAuthSessionPublic; instance: ProviderInstance }>(
      `/api/provider-instances/${encodeId(id)}/login/${encodeId(sessionId)}`,
    ),
  submitProviderLogin: (id: string, sessionId: string, body: SubmitProviderLoginRequest) =>
    post<{ session: ProviderAuthSessionPublic; instance: ProviderInstance }>(
      `/api/provider-instances/${encodeId(id)}/login/${encodeId(sessionId)}/submit`,
      body,
      {
        suppressErrorBody: true,
        redactSecrets: [body.callback_url, body.code].filter((value): value is string => Boolean(value)),
      },
    ),
  logoutProviderInstance: (id: string) =>
    post<{ instance: ProviderInstance }>(`/api/provider-instances/${encodeId(id)}/logout`),
  validateDir: (path: string) => post<ValidateDirResponse>('/api/fs/validate-dir', { path }),
  browseDir: (body: BrowseDirRequest = {}) => post<BrowseDirResponse>('/api/fs/browse', body),
  discoverProjects: () => post<DiscoverProjectsResponse>('/api/fs/discover-projects', {}),
  makeDirectory: (body: MakeDirRequest) => post<MakeDirResponse>('/api/fs/mkdir', body),

  listApplications: () =>
    request<{ applications: InstalledApplication[]; catalog: ApplicationCatalogEntry[] }>('/api/applications'),
  createApplication: (body: CreateApplicationRequest) =>
    post<{ application: InstalledApplication }>('/api/applications', body, {
      suppressErrorBody: true,
      redactSecrets: applicationSecretValues(body),
    }),
  updateApplication: (appId: string, body: UpdateApplicationRequest) =>
    patch<{ application: InstalledApplication }>(`/api/applications/${encodeId(appId)}`, body, {
      suppressErrorBody: true,
      redactSecrets: applicationSecretValues(body),
    }),
  deleteApplication: (appId: string) =>
    del<{ deleted: boolean; application_id: string }>(`/api/applications/${encodeId(appId)}`),
  probeApplication: (appId: string) =>
    post<{ application: InstalledApplication; tools: ApplicationToolSummary[]; summary: string }>(
      `/api/applications/${encodeId(appId)}/probe`,
    ),
  getApplicationAgentTools: (appId: string) =>
    request<ApplicationAgentToolPermissions>(`/api/applications/${encodeId(appId)}/agent-tools`),
  putApplicationAgentTools: (appId: string, tools: string[], snapshot: ApplicationToolGrantSnapshot) =>
    put<ApplicationAgentToolPermissions>(`/api/applications/${encodeId(appId)}/agent-tools`, {
      tools: [...new Set(tools)].sort(),
      if_current: snapshot,
    }),
  callApplicationTool: (appId: string, body: CallApplicationToolRequest) =>
    post<{ tool_name: string; result: unknown; is_error: boolean }>(`/api/applications/${encodeId(appId)}/call`, body),

  listThreads: () => request<Thread[]>('/api/threads'),
  createThread: (body: CreateThreadRequest) =>
    post<Thread>('/api/threads', body),
  updateThreadExecution: (threadId: string, body: UpdateThreadExecutionRequest) =>
    patch<Thread>(`/api/threads/${encodeId(threadId)}/execution`, body),
  forkThread: (threadId: string, body: ThreadForkRequest = {}) =>
    post<Thread>(`/api/threads/${encodeId(threadId)}/fork`, body),
  listMessages: (threadId: string) => request<ThreadMessage[]>(`/api/threads/${encodeId(threadId)}/messages`),
  /** Replies with the agent's message, or with a queue receipt (see `isQueuedReply`). */
  sendMessage: async (threadId: string, content: string, mode: MessageMode): Promise<ThreadMessage | { queued: true; mailbox_id?: string }> => {
    const path = `/api/threads/${encodeId(threadId)}/messages`;
    const body = {
      content,
      mode,
      // Older daemons ignore `mode`; this keeps "restart" meaning a clean provider context there too.
      fresh_context: mode === 'restart',
    };
    // Freeform chat content is deliberately not written to the durable offline outbox: users can
    // paste secrets into messages, and regex-shaped redaction cannot make transcript persistence safe.
    return post<ThreadMessage | { queued: true; mailbox_id?: string }>(path, body);
  },
  compactThread: (threadId: string) =>
    post<{ estimated_tokens: number; included_messages: number; omitted_messages: number }>(
      `/api/threads/${encodeId(threadId)}/compact`,
    ),
  restoreCheckpoint: (threadId: string, checkpointId: string) =>
    post<RestoreCheckpointResponseDto>(`/api/threads/${encodeId(threadId)}/checkpoints/${encodeId(checkpointId)}/restore`),

  delegateTask: (threadId: string, body: DelegateTaskRequest) =>
    post<DelegatedTask>(`/api/threads/${encodeId(threadId)}/delegate`, body),
  listDelegations: (threadId: string) => request<DelegatedTask[]>(`/api/threads/${encodeId(threadId)}/delegations`),
  cancelDelegation: (taskId: string, reason?: string) =>
    post<unknown>(`/api/delegations/${encodeId(taskId)}/cancel`, reason ? { reason } : {}),
  listCheckpoints: (threadId: string) => request<TurnCheckpoint[]>(`/api/threads/${encodeId(threadId)}/checkpoints`),

  listProjects: async (): Promise<ListProjectsResponse> => ({
    projects: unwrapArray<unknown>(await request<unknown>('/api/projects'), ['projects']).map(normalizeProjectSummary),
  }),
  createProject: async (body: CreateProjectRequest): Promise<ProjectResponse> => ({
    project: normalizeProjectSummary(unwrapNamedValue(await post<unknown>('/api/projects', body), 'project')),
  }),
  getProject: async (projectId: string): Promise<ProjectDetailResponse> =>
    normalizeProjectDetail(await request<unknown>(`/api/projects/${encodeId(projectId)}`)),
  updateProject: async (projectId: string, body: UpdateProjectRequest): Promise<ProjectResponse> => ({
    project: normalizeProjectSummary(unwrapNamedValue(await patch<unknown>(`/api/projects/${encodeId(projectId)}`, body), 'project')),
  }),
  deleteProject: (projectId: string) => del<{ deleted: boolean }>(`/api/projects/${encodeId(projectId)}`),
  upsertProjectAgent: async (projectId: string, agentId: string, body: ProjectAgentUpsertRequest = {}): Promise<ProjectAgentsResponse> => ({
    agents: unwrapArray<ProjectAgentAssignment>(await request<unknown>(`/api/projects/${encodeId(projectId)}/agents/${encodeId(agentId)}`, {
      method: 'PUT',
      body: JSON.stringify(body),
    }), ['agents']),
  }),
  setProjectAgents: async (projectId: string, agents: ProjectAgentAssignmentInput[]): Promise<ProjectAgentsResponse> => ({
    agents: unwrapArray<ProjectAgentAssignment>(await request<unknown>(`/api/projects/${encodeId(projectId)}/agents`, {
      method: 'PUT',
      body: JSON.stringify({ agents }),
    }), ['agents']),
  }),
  removeProjectAgent: (projectId: string, agentId: string) =>
    del<{ removed: boolean }>(`/api/projects/${encodeId(projectId)}/agents/${encodeId(agentId)}`),

  listLineChannels: async (): Promise<ListLineChannelsResponse> => ({
    channels: unwrapArray<unknown>(await request<unknown>('/api/channels/line'), ['channels']).map(normalizeLineChannel),
  }),
  createLineChannel: async (body: CreateLineChannelRequest): Promise<LineChannelResponse> => ({
    channel: normalizeLineChannel(unwrapNamedValue(await post<unknown>('/api/channels/line', body, {
      suppressErrorBody: true,
      redactSecrets: [body.channel_secret, body.channel_access_token].filter((value): value is string => Boolean(value)),
    }), 'channel')),
  }),
  updateLineChannel: async (channelId: string, body: UpdateLineChannelRequest): Promise<LineChannelResponse> => ({
    channel: normalizeLineChannel(unwrapNamedValue(await patch<unknown>(`/api/channels/line/${encodeId(channelId)}`, body, {
      suppressErrorBody: true,
      redactSecrets: [body.channel_secret, body.channel_access_token].filter((value): value is string => Boolean(value)),
    }), 'channel')),
  }),
  deleteLineChannel: (channelId: string) => del<{ deleted: boolean }>(`/api/channels/line/${encodeId(channelId)}`),
  listExternalChatGroups: async (): Promise<ListExternalChatGroupsResponse> => ({
    groups: unwrapArray<unknown>(await request<unknown>('/api/channels/groups'), ['groups']).map(normalizeExternalChatGroup),
  }),
  updateExternalChatGroup: async (groupId: string, body: UpdateExternalChatGroupRequest): Promise<ExternalChatGroupResponse> => ({
    group: normalizeExternalChatGroup(unwrapNamedValue(await patch<unknown>(`/api/channels/groups/${encodeId(groupId)}`, body), 'group')),
  }),
  listExternalChatGroupMessages: async (groupId: string, options: { limit?: number; q?: string } = {}): Promise<ListExternalChatMessagesResponse> => ({
    messages: unwrapArray<unknown>(await request<unknown>(`/api/channels/groups/${encodeId(groupId)}/messages${query({
      limit: options.limit == null ? null : String(options.limit),
      q: options.q ?? null,
    })}`), ['messages']).map(normalizeExternalChatMessage),
  }),
  listPendingChannelActions: async (): Promise<ListPendingChannelActionsResponse> => ({
    actions: unwrapArray<unknown>(await request<unknown>('/api/channels/actions/pending'), ['actions']).map(normalizePendingChannelAction),
  }),
  resolvePendingChannelAction: async (actionId: string, body: ResolvePendingChannelActionRequest): Promise<ResolvePendingChannelActionResponse> =>
    normalizeResolvePendingChannelActionResponse(await post<unknown>(`/api/channels/actions/${encodeId(actionId)}/resolve`, body)),

  listAttention: () => request<AttentionItem[]>('/api/attention'),
  resolveAttention: (attentionId: string, payload: unknown) =>
    post<{ resolved: boolean; attention_id: string }>(`/api/attention/${encodeId(attentionId)}/resolve`, payload),

  /** Hands a raw secret to the daemon vault. Errors are scrubbed in case a server ever echoes it. */
  createSecret: async (body: CreateSecretRequest): Promise<CreateSecretResponse> => {
    let reply: CreateSecretResponse;
    try {
      reply = await post<CreateSecretResponse>('/api/secrets', body, { suppressErrorBody: true });
    } catch (error) {
      const status = error instanceof ApiError ? error.status : 0;
      throw opaqueSecretError(status, 'The daemon could not store the secret in the vault.');
    }
    if (!reply?.secret_ref) throw new ApiError('The daemon did not return a vault reference', 502);
    return reply;
  },

  /** Pause and resume reply with a full DTO; run replies through `normalizeMissionSummary`. */
  listMissions: () => request<MissionSummaryDto[]>('/api/missions'),
  createMission: (body: CreateMissionRequest) => post<MissionSummaryDto>('/api/missions', body),
  pauseMission: (missionId: string) => post<MissionSummaryDto>(`/api/missions/${encodeId(missionId)}/pause`),
  resumeMission: (missionId: string) => post<MissionSummaryDto>(`/api/missions/${encodeId(missionId)}/resume`),
  getMissionDag: (missionId: string) => request<MissionDagDto>(`/api/missions/${encodeId(missionId)}/dag`),
  tickMission: (missionId: string) => postOrQueue<MissionTickResponseDto>(`/api/missions/${encodeId(missionId)}/tick`),

  listRsiGoals: () => request<RsiGoalDto[]>('/api/rsi/goals'),
  createRsiGoal: (body: CreateRsiGoalRequest) => post<RsiGoalDto>('/api/rsi/goals', body),
  createRsiGoalWithWarning: async (
    body: CreateRsiGoalRequest,
  ): Promise<{ goal: RsiGoalDto; autopilotWarning: string | null }> => {
    let autopilotWarning: string | null = null;
    const goal = await post<RsiGoalDto>('/api/rsi/goals', body, {
      onHeaders: (headers) => {
        const raw = headers.get('x-opensui-autopilot-warning')?.trim();
        if (raw) autopilotWarning = raw;
      },
    });
    return { goal, autopilotWarning };
  },
  getRsiGoal: (goalId: string) => request<RsiGoalDto>(`/api/rsi/goals/${encodeId(goalId)}`),
  getRsiArchive: (goalId: string) => request<RsiArchiveSnapshotDto>(`/api/rsi/goals/${encodeId(goalId)}/archive`),
  stepRsiGoal: (goalId: string) => post<RsiStepResponseDto>(`/api/rsi/goals/${encodeId(goalId)}/step`),
  setRsiAutopilot: (goalId: string, body: { enabled?: boolean; kickoff?: boolean }) =>
    post<RsiAutopilotResponseDto>(`/api/rsi/goals/${encodeId(goalId)}/autopilot`, body),
  pauseRsiGoal: (goalId: string) => post<RsiGoalDto>(`/api/rsi/goals/${encodeId(goalId)}/pause`),
  resumeRsiGoal: (goalId: string) => post<RsiGoalDto>(`/api/rsi/goals/${encodeId(goalId)}/resume`),
  registerRsiCandidate: (goalId: string, body: RegisterRsiCandidateRequest) =>
    post<RsiCandidateDto>(`/api/rsi/goals/${encodeId(goalId)}/candidates`, body),
  evaluateRsiCandidate: (
    goalId: string,
    candidateId: string,
    body: { worktree_path?: string; changed_files?: string[]; cost_usd?: number } = {},
  ) => post<RsiEvaluateResponseDto>(`/api/rsi/goals/${encodeId(goalId)}/candidates/${encodeId(candidateId)}/evaluate`, body),
  promoteRsiCandidate: (goalId: string, candidateId: string) =>
    post<RsiCandidateDto>(`/api/rsi/goals/${encodeId(goalId)}/promote/${encodeId(candidateId)}`),
  applyRsiMetaUpgrade: (
    goalId: string,
    upgradeId: string,
    body: { approved_by_human?: boolean } = {},
  ) =>
    post<RsiMetaUpgradeDto>(
      `/api/rsi/goals/${encodeId(goalId)}/meta-upgrades/${encodeId(upgradeId)}/apply`,
      body,
    ),
  rejectRsiMetaUpgrade: (goalId: string, upgradeId: string) =>
    post<RsiMetaUpgradeDto>(
      `/api/rsi/goals/${encodeId(goalId)}/meta-upgrades/${encodeId(upgradeId)}/reject`,
    ),

  listPlaybooks: () => request<PlaybookSummaryDto[]>('/api/playbooks'),
  createPlaybook: (body: CreatePlaybookRequest) => post<PlaybookSummaryDto>('/api/playbooks', body),
  runPlaybook: (playbookId: string, payload: RunPlaybookRequest = {}) =>
    post<PlaybookRunResponseDto>(`/api/playbooks/${encodeId(playbookId)}/run`, payload),

  createTakeover: (threadId: string, reason?: string, missionItemId?: string) => {
    const body: Record<string, string> = {};
    if (reason) body.user_note = reason;
    if (missionItemId) body.mission_item_id = missionItemId;
    return post<TakeoverResponseDto>(`/api/threads/${encodeId(threadId)}/takeovers`, body);
  },
  listTakeovers: async (threadId?: string): Promise<HumanTakeoverDto[]> =>
    unwrapArray<HumanTakeoverDto>(await request<unknown>(`/api/takeovers${query({ thread_id: threadId ?? null })}`), ['takeovers']),
  releaseTakeover: async (takeoverId: string, note?: string): Promise<TakeoverResponseDto> => {
    // Wave 5 exposes `/release`; current mainline daemons already expose the equivalent `/resume`.
    // Try the new canonical route first so both contracts remain usable during rollout.
    try {
      return await post<TakeoverResponseDto>(`/api/takeovers/${encodeId(takeoverId)}/release`, note ? { user_note: note } : {});
    } catch (error) {
      if (!(error instanceof ApiError) || error.status !== 404) throw error;
      return post<TakeoverResponseDto>(`/api/takeovers/${encodeId(takeoverId)}/resume`, note ? { user_note: note } : {});
    }
  },
  resumeTakeover: (takeoverId: string, note?: string) =>
    post<unknown>(`/api/takeovers/${encodeId(takeoverId)}/resume`, note ? { user_note: note } : {}),

  scanRepoIndex: (repoPath?: string) => postOrQueue<RepoIndexScanResponseDto>('/api/index/scan', repoPath ? { repo_path: repoPath } : {}),
  getWikiPages: (repoPath?: string) => request<WikiPagesResponseDto>(`/api/index/wiki${query({ repo_path: repoPath ?? null })}`),
  regenerateWiki: (repoPath?: string) =>
    post<WikiRegenerateResponseDto>('/api/index/wiki/regenerate', repoPath ? { repo_path: repoPath } : {}),
  getWikiPage: (pageId: string) => request<WikiPageDetailDto>(`/api/index/wiki/${encodeId(pageId)}`),
  searchWiki: (params: { repoPath: string; q: string; category?: string | null; layer?: string | null; limit?: number }) =>
    request<WikiSearchResponseDto>(`/api/wiki/search${query({
      repo_path: params.repoPath,
      q: params.q,
      category: params.category ?? null,
      layer: params.layer ?? null,
      limit: params.limit != null ? String(params.limit) : null,
    })}`),
  upsertWikiPage: (body: WikiUpsertRequestDto) => post<WikiPageDetailDto>('/api/wiki/upsert', body),
  lintWiki: (repoPath: string) => post<WikiLintReportDto>('/api/wiki/lint', { repo_path: repoPath }),
  getWikiCatalog: (repoPath: string) =>
    request<WikiCatalogResponseDto>(`/api/wiki/catalog${query({ repo_path: repoPath })}`),

  getQuotaLimits: () => request<QuotaLimitsResponse>('/api/quota/limits'),
  getQuotaCosts: () => request<QuotaCostsResponse>('/api/quota/costs'),
  probeQuotaNow: () => postOrQueue<QuotaProbeResponseDto>('/api/quota/probe'),
  ingestQuotaSnapshot: (body: QuotaSnapshotIngestRequest) => post<unknown>('/api/quota/snapshots', body),
  routeTask: (body: RouterRouteRequest) => post<RouterDecisionDto>('/api/router/route', body),

  listKnowledgeDirectives: () => request<KnowledgeDirectiveDto[]>('/api/knowledge/directives'),
  scanKnowledge: (body: KnowledgeScanRequest) => post<KnowledgeScanResultDto>('/api/knowledge/scan', body),
  createContextPack: (body: ContextPackRequest) => post<ContextPackResultDto>('/api/index/context-pack', body),

  listForgePrs: () => request<ForgePrSummaryDto[]>('/api/forge/prs'),
  trackForgePr: (body: TrackForgePrRequest) => post<ForgePrSummaryDto>('/api/forge/prs', body),
  getForgePrGuide: (prId: string) => request<ForgePrGuideDto>(`/api/forge/prs/${encodeId(prId)}/guide`),
  readPrGuide: (prId: string) => request<ForgePrGuideDto>(`/api/forge/prs/${encodeId(prId)}/guide`),
  regeneratePrGuide: (prId: string) =>
    post<ForgePrGuideRegenerateResponseDto>(`/api/forge/prs/${encodeId(prId)}/guide/regenerate`),
  reviewForgePr: (prId: string, body: ForgeReviewRequest) =>
    post<ForgeReviewResponse>(`/api/forge/prs/${encodeId(prId)}/review`, body),
  postForgePrReview: (prId: string, body: ForgeReviewPostRequest) =>
    post<ForgeReviewPostResponse>(`/api/forge/prs/${encodeId(prId)}/review/post`, body),

  listAcpRegistry: async (): Promise<AcpRegistryCatalogDto> => {
    const reply = await request<Record<string, unknown>>('/api/acp/registry');
    const candidate = (reply.document ?? reply.registry ?? reply) as Partial<AcpRegistryDocumentDto>;
    return {
      ...reply,
      ...candidate,
      version: typeof candidate.version === 'string' ? candidate.version : 'unknown',
      agents: Array.isArray(candidate.agents) ? candidate.agents : [],
      extensions: Array.isArray(candidate.extensions) ? candidate.extensions : [],
    } as AcpRegistryCatalogDto;
  },
  syncAcpRegistry: () => postOrQueue<AcpRegistrySyncResultDto>('/api/acp/registry/sync'),
  installAcpAgent: (id: string, opts: InstallAcpAgentOptions = {}) =>
    post<AcpAgentInstallResponseDto>(`/api/acp/registry/${encodeId(id)}/install`, opts),
  rollbackAcpAgent: (id: string) => post<AcpAgentInstallResponseDto>(`/api/acp/registry/${encodeId(id)}/rollback`),
  uninstallAcpAgent: (id: string) =>
    post<{ uninstalled: boolean; agent_id: string; catalog: AcpRegistryCatalogDto }>(`/api/acp/registry/${encodeId(id)}/uninstall`),
  updateAcpAgentConfig: (id: string, body: unknown) =>
    patch<{ agent_id: string; override: unknown; catalog: AcpRegistryCatalogDto }>(`/api/acp/registry/${encodeId(id)}/config`, body),
  autoUpdateAcpRegistry: () => postOrQueue<AcpSyncReportDto>('/api/acp/registry/auto-update'),

  listNotificationWebhooks: async (): Promise<NotificationWebhookDto[]> =>
    unwrapArray<NotificationWebhookDto>(await request<unknown>('/api/notifications/webhooks'), ['webhooks']),
  createNotificationWebhook: (body: CreateNotificationWebhookRequest) =>
    post<NotificationWebhookDto>('/api/notifications/webhooks', body, { redactSecrets: [body.url] }),
  deleteNotificationWebhook: (id: string) => del<DeleteNotificationWebhookResponseDto>(`/api/notifications/webhooks/${encodeId(id)}`),

  listIcsTokens: async (): Promise<IcsFeedTokenDto[]> =>
    unwrapArray<IcsFeedTokenDto>(await request<unknown>('/api/routines/tokens'), ['tokens']),
  createIcsToken: (body: CreateIcsTokenRequest) => post<IcsFeedTokenDto>('/api/routines/tokens', body),
  revokeIcsToken: (token: string) => del<RevokeIcsTokenResponseDto>(`/api/routines/tokens/${encodeId(token)}`),

  cleanupWorktree: (body: CleanupWorktreeRequest) => post<unknown>('/api/worktrees/cleanup', body),
  startOAuthTunnel: (body: OAuthTunnelStartRequest) => post<unknown>('/api/oauth-tunnel/start', body),
  completeOAuthTunnel: (body: OAuthTunnelCallbackRequest) => post<unknown>('/api/oauth-tunnel/callback', body),

  getSandboxCapabilities: () => request<SandboxCapabilitiesDto>('/api/sandbox/capabilities'),

  pairConnectDevice: (body: ConnectPairRequest) => post<ConnectPairingSessionDto>('/api/connect/pair', body),
  getConnectPairingOutcome: (sessionId: string) =>
    request<ConnectPairingOutcomeDto>(`/api/connect/pairing/${encodeId(sessionId)}/outcome`),
  cancelConnectPairing: (sessionId: string, sessionGeneration?: number | null) =>
    post<ConnectPairingCancelDto>(
      `/api/connect/pairing/${encodeId(sessionId)}/cancel`,
      typeof sessionGeneration === 'number' && Number.isFinite(sessionGeneration)
        ? { session_generation: sessionGeneration }
        : {},
    ),
  listConnectDevices: (options: { background?: boolean } = {}) =>
    request<ConnectDeviceDto[]>('/api/connect/devices', undefined),
  revokeConnectDevice: (deviceId: string) =>
    post<ConnectRevokeDeviceResponse>(`/api/connect/devices/${encodeId(deviceId)}/revoke`),

  // Wave 4E W2 control-plane routes: queue control, organize/fork/search, secret requests, channels, memory.
  listQueue: async (threadId: string): Promise<QueuedMailboxMessageDto[]> =>
    unwrapArray<QueuedMailboxMessageDto>(await request<unknown>(`/api/threads/${encodeId(threadId)}/queue`), ['queue']),
  editQueueMessage: (threadId: string, msgId: string, content: string) =>
    patch<QueuedMailboxMessageDto>(`/api/threads/${encodeId(threadId)}/queue/${encodeId(msgId)}`, { content }),
  cancelQueueMessage: (threadId: string, msgId: string) =>
    del<QueuedMailboxMessageDto>(`/api/threads/${encodeId(threadId)}/queue/${encodeId(msgId)}`),
  reorderQueueMessage: async (threadId: string, msgId: string, beforeMsgId?: string | null): Promise<QueuedMailboxMessageDto[]> =>
    unwrapArray<QueuedMailboxMessageDto>(
      await post<unknown>(`/api/threads/${encodeId(threadId)}/queue/reorder`, {
        msg_id: msgId,
        before_msg_id: beforeMsgId ?? null,
      }),
      ['queue'],
    ),
  promoteQueueMessage: (threadId: string, msgId: string) =>
    post<{ mailbox: QueuedMailboxMessageDto; steering_message: unknown }>(
      `/api/threads/${encodeId(threadId)}/queue/${encodeId(msgId)}/promote`,
    ),

  organizeThread: (threadId: string, body: ThreadOrganizeRequest) =>
    patch<Thread>(`/api/threads/${encodeId(threadId)}/organize`, body),
  searchThreads: async (q: string, limit = 20): Promise<ThreadSearchHitDto[]> =>
    unwrapArray<ThreadSearchHitDto>(await request<unknown>(`/api/threads/search${query({ q, limit: String(limit) })}`), ['results']),

  listSecretRequests: async (threadId?: string): Promise<SecretRequestDto[]> =>
    unwrapArray<SecretRequestDto>(await request<unknown>(`/api/secrets/requests${query({ thread_id: threadId ?? null })}`), ['requests']),
  createSecretRequest: (body: CreateSecretRequestInput) =>
    post<SecretRequestDto>('/api/secrets/requests', body),
  fulfillSecretRequest: async (requestId: string, value: string): Promise<SecretRequestDto> => {
    try {
      return await post<SecretRequestDto>(`/api/secrets/requests/${encodeId(requestId)}/fulfill`, { value }, { suppressErrorBody: true });
    } catch (error) {
      const status = error instanceof ApiError ? error.status : 0;
      throw opaqueSecretError(status, 'The daemon could not store the secret in the vault.');
    }
  },
  cancelSecretRequest: (requestId: string) =>
    post<SecretRequestDto>(`/api/secrets/requests/${encodeId(requestId)}/cancel`),

  listChannels: async (): Promise<ChannelSummaryDto[]> =>
    unwrapArray<ChannelSummaryDto>(await request<unknown>('/api/channels'), ['channels']),
  createChannel: (body: CreateChannelRequest) => post<ChannelSummaryDto>('/api/channels', body),
  listChannelMessages: async (channelId: string): Promise<TeammateMessageDto[]> =>
    unwrapArray<TeammateMessageDto>(await request<unknown>(`/api/channels/${encodeId(channelId)}/messages`), ['messages']),
  postChannelMessage: (channelId: string, body: PostChannelMessageRequest) =>
    post<TeammateMessageDto>(`/api/channels/${encodeId(channelId)}/messages`, body),
  listAgentMailbox: async (agentId: string): Promise<TeammateMessageDto[]> =>
    unwrapArray<TeammateMessageDto>(await request<unknown>(`/api/agents/${encodeId(agentId)}/mailbox`), ['messages']),
  postAgentMailbox: (agentId: string, body: PostChannelMessageRequest) =>
    post<TeammateMessageDto>(`/api/agents/${encodeId(agentId)}/mailbox`, body),

  listMemoryNotes: async (q?: string, category?: string): Promise<MemoryNoteDto[]> =>
    unwrapArray<MemoryNoteDto>(await request<unknown>(`/api/memory${query({ q: q ?? null, category: category ?? null })}`), ['notes']),
  createMemoryNote: (body: CreateMemoryNoteRequest) => post<MemoryNoteDto>('/api/memory', body),
  patchMemoryNote: (memoryId: string, body: PatchMemoryNoteRequest) =>
    patch<MemoryNoteDto>(`/api/memory/${encodeId(memoryId)}`, body),
  deleteMemoryNote: (memoryId: string) => del<{ deleted: boolean }>(`/api/memory/${encodeId(memoryId)}`),

  // Multi-Machine Linked Environments (Suite 2)
  getSelfEnvironment: () => request<SelfEnvironmentInfoDto>('/api/environments/self'),
  listEnvironments: async (): Promise<LinkedEnvironmentSummaryDto[]> =>
    unwrapArray<LinkedEnvironmentSummaryDto>(await request<unknown>('/api/environments'), ['environments']),
  linkEnvironment: (body: LinkRemoteEnvironmentRequest) =>
    post<LinkedEnvironmentSummaryDto>('/api/environments/link', body, { suppressErrorBody: true }),
  probeEnvironment: (envId: string) =>
    post<LinkedEnvironmentSummaryDto>(`/api/environments/${encodeId(envId)}/probe`, {}),
  revokeEnvironment: (envId: string) =>
    del<{ revoked: boolean; environment_id: string }>(`/api/environments/${encodeId(envId)}`),
  browseRemoteDir: (envId: string, body: BrowseDirRequest = {}) =>
    post<BrowseDirResponse>(`/api/environments/${encodeId(envId)}/fs/browse`, body),
  discoverRemoteProjects: (envId: string) =>
    post<DiscoverProjectsResponse>(`/api/environments/${encodeId(envId)}/fs/discover-projects`, {}),
  listRemoteProviders: async (envId: string): Promise<ProviderCapability[]> =>
    unwrapArray<ProviderCapability>(await request<unknown>(`/api/environments/${encodeId(envId)}/providers`), ['providers']),
  probeRemoteProviderModels: (envId: string, providerId: string, body: ProbeProviderModelsRequest = {}) =>
    post<ProbeProviderModelsResponse>(
      `/api/environments/${encodeId(envId)}/providers/${encodeId(providerId)}/probe-models`,
      body,
    ),
  getUnifiedAttention: () => request<UnifiedAttentionResponseDto>('/api/attention/unified'),
};

export function resetApiAuthForTests(): void {
  authMemory = null;
  preferCookieSession = false;
  authBootstrap = null;
  authOperationQueue = Promise.resolve();
  unauthorizedListeners.clear();
}
