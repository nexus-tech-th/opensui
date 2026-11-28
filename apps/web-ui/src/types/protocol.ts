export type AgentStatus =
  | 'IDLE'
  | 'ROUTINE_CHECKING'
  | 'PLANNING'
  | 'CODING'
  | 'WAITING_FOR_CHILDREN'
  | 'VERIFYING'
  | 'SELF_HEALING'
  | 'COMPACTING'
  | 'HUMAN_TAKEOVER'
  | 'FAILOVER_SWITCHING'
  | 'RATE_LIMIT_WAITING'
  | 'WAITING_TEAMMATE'
  | 'NEEDS_REVIEW'
  | 'NEEDS_YOU'
  | 'PAUSED';

export const AGENT_STATUSES = [
  'IDLE',
  'ROUTINE_CHECKING',
  'PLANNING',
  'CODING',
  'WAITING_FOR_CHILDREN',
  'VERIFYING',
  'SELF_HEALING',
  'COMPACTING',
  'HUMAN_TAKEOVER',
  'FAILOVER_SWITCHING',
  'RATE_LIMIT_WAITING',
  'WAITING_TEAMMATE',
  'NEEDS_REVIEW',
  'NEEDS_YOU',
  'PAUSED',
] as const satisfies readonly AgentStatus[];

export type ExecutionRole = 'ORCHESTRATOR' | 'SPECIALIST';
export type AccessPolicy = 'WORKSPACE_ONLY' | 'ASK_FIRST' | 'AUTONOMOUS_PR' | 'FULL_AUTO_MERGE';
export type BusyMessageMode = 'QUEUE' | 'STEER';

export type DropletShape =
  | 'classic_tear'
  | 'chubby_mochi'
  | 'aqua_jellyfish'
  | 'rain_spirit'
  | 'sui_dragon_chibi';

export const DROPLET_SHAPES = [
  'classic_tear',
  'chubby_mochi',
  'aqua_jellyfish',
  'rain_spirit',
  'sui_dragon_chibi',
] as const satisfies readonly DropletShape[];

export type DropletMaterial = 'aqua_glass' | 'jelly_slime' | 'plush_felt' | 'cyber_mercury';

export const DROPLET_MATERIALS = [
  'aqua_glass',
  'jelly_slime',
  'plush_felt',
  'cyber_mercury',
] as const satisfies readonly DropletMaterial[];

export type RestingExpression =
  | 'cheerful'
  | 'attentive'
  | 'curious'
  | 'proud'
  | 'calm_zen'
  | 'excited'
  | 'shy'
  | 'cool';

export const RESTING_EXPRESSIONS = [
  'cheerful',
  'attentive',
  'curious',
  'proud',
  'calm_zen',
  'excited',
  'shy',
  'cool',
] as const satisfies readonly RestingExpression[];

export type DropletParticles = 'none' | 'bubbles' | 'sparkles' | 'orbit_drops';
export type DropletHeadgear = 'none' | 'lotus_leaf' | 'dev_headphones' | 'builder_helmet' | 'ice_crown' | 'bot_antenna';
export type DropletEyewear = 'none' | 'nerd_glasses' | 'pixel_shades' | 'cyber_visor';

export interface SuiDropletConfig {
  shape: DropletShape;
  material: DropletMaterial;
  primary_color: string;
  core_glow_color: string;
  accent_color: string;
  particles: DropletParticles;
  resting_expression: RestingExpression;
  headgear: DropletHeadgear;
  eyewear: DropletEyewear;
}

export interface ModelTarget {
  provider: string;
  model: string;
  reasoning_effort: string;
}

export interface DelegationPolicy {
  max_concurrent_children: number;
  allowed_providers: string[];
  permission_ceiling: AccessPolicy;
  enforce_cross_provider_review: boolean;
}

export interface Agent {
  id: string;
  name: string;
  role_title: string;
  execution_role: ExecutionRole;
  workspace_path: string;
  standing_instructions: string;
  status: AgentStatus;
  droplet_config: SuiDropletConfig;
  primary_provider: string;
  primary_model: string;
  reasoning_effort: string;
  backup_models: ModelTarget[];
  delegation_policy: DelegationPolicy;
  access_policy: AccessPolicy;
  busy_message_mode: BusyMessageMode;
  handoff_token_cap: number;
  auto_compact_threshold_pct: number;
  hidden_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface CreateAgentRequest {
  name: string;
  role_title: string;
  execution_role: ExecutionRole;
  workspace_path: string;
  standing_instructions: string;
  droplet_config: SuiDropletConfig;
  primary_provider: string;
  primary_model: string;
  reasoning_effort: string;
  backup_models: ModelTarget[];
  delegation_policy: DelegationPolicy;
  access_policy: AccessPolicy;
  busy_message_mode: BusyMessageMode;
  handoff_token_cap: number;
  auto_compact_threshold_pct: number;
}

export type RelationshipToParent = 'root' | 'subagent' | 'fork' | 'routine';
export type WorkState =
  | 'idle'
  | 'working'
  | 'waiting_for_children'
  | 'result_available'
  | 'compacting'
  | 'rate_limit_waiting'
  | 'paused'
  | 'failed'
  | 'cancelled';
export type RuntimeInstructionsProfile = 'orchestrator' | 'worker' | 'routine';
export type MessageRole = 'user' | 'assistant' | 'system' | 'subagent_result' | 'tool_summary';
export type CreatedBy = 'user' | 'agent' | 'system' | 'routine' | 'subagent_wakeup';
/** Wire value for `POST /api/threads/{id}/messages` `mode` (lowercase on the wire). */
export type MessageMode = 'queue' | 'steer' | 'restart';

export interface Thread {
  id: string;
  agent_id: string;
  project_id: string | null;
  parent_thread_id: string | null;
  relationship_to_parent: RelationshipToParent;
  title: string;
  work_state: WorkState;
  runtime_instructions_profile: RuntimeInstructionsProfile;
  permission_ceiling: AccessPolicy;
  provider: string;
  model: string;
  reasoning_effort: string;
  provider_session_id: string | null;
  session_epoch: number;
  repo_path: string | null;
  worktree_path: string | null;
  worktree_branch: string | null;
  context_tokens_used: number;
  context_tokens_limit: number;
  last_user_activity_at: string | null;
  last_turn_activity_at: string | null;
  last_background_wakeup_at: string | null;
  rate_limit_reset_at: string | null;
  settled_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface ThreadMessage {
  id: string;
  thread_id: string;
  seq: number;
  session_epoch: number;
  role: MessageRole;
  created_by: CreatedBy;
  content: string;
  metadata: unknown;
  created_at: string;
}

export type DelegationRole = 'implementation' | 'research' | 'review' | 'design' | 'test' | 'general';
export type IsolationMode = 'shared' | 'worktree';
export type DelegationMode = 'async' | 'wait';

export interface DelegateTaskRequest {
  client_request_id: string | null;
  title: string;
  task: string;
  role: DelegationRole;
  target: ModelTarget | null;
  isolation: IsolationMode;
  base_ref: string | null;
  target_paths: string[];
  verify_command: string | null;
  max_retries: number;
  requested_access_policy: AccessPolicy | null;
  output_schema: unknown | null;
  mode: DelegationMode;
}

export interface DelegatedTask {
  id: string;
  client_request_id: string | null;
  parent_thread_id: string;
  child_thread_id: string;
  role: DelegationRole;
  title: string;
  task_prompt: string;
  isolation: IsolationMode;
  target_paths: string[];
  verify_command: string | null;
  max_retries: number;
  retry_count: number;
  output_schema: unknown | null;
  /** Provider/model that actually runs the child. Absent on daemons older than the Wave 3 contract. */
  provider?: string | null;
  model?: string | null;
  work_state: WorkState;
  summary: string | null;
  output_json: unknown | null;
  delivered_at: string | null;
  created_at: string;
  updated_at: string;
}

export type AttentionKind =
  | 'DIFF_APPROVAL'
  | 'ARCHITECTURE_QUESTION'
  | 'SECRET_REQUEST'
  | 'BUILD_BLOCKER'
  /** Raised when a verify command needs explicit human approval before it may run. */
  | 'COMMAND_APPROVAL';

export interface AttentionItem {
  id: string;
  agent_id: string;
  thread_id: string | null;
  delegated_task_id: string | null;
  kind: AttentionKind;
  title: string;
  summary: string;
  options: string[];
  resolved_at: string | null;
  resolution_payload: unknown | null;
  created_at: string;
}

export interface ContextWindowSnapshot {
  tokens_used: number;
  tokens_limit: number;
  utilization_pct: number;
}

export interface TurnCheckpoint {
  id: string;
  thread_id: string;
  turn_seq: number;
  git_checkpoint_ref: string | null;
  base_sha: string | null;
  tree_sha: string | null;
  changed_files: string[];
  diff_stat: unknown;
  unified_diff: string | null;
  verify_passed: boolean | null;
  created_at: string;
}

export type WsServerEvent =
  | { type: 'agent_status_changed'; agent_id: string; status: AgentStatus; active_children: number }
  | { type: 'thread_state_changed'; thread_id: string; work_state: WorkState; context: ContextWindowSnapshot }
  | { type: 'token_delta'; thread_id: string; message_id: string; delta: string }
  | { type: 'message_appended'; message: ThreadMessage }
  | { type: 'delegation_updated'; task: DelegatedTask }
  | { type: 'checkpoint_recorded'; checkpoint: TurnCheckpoint }
  | { type: 'attention_raised'; item: AttentionItem }
  | { type: 'attention_resolved'; attention_id: string };

/** Lowercase tier ids as returned by `GET /api/sandbox/capabilities`. */
export type SandboxTierId = 'tier0' | 'tier1' | 'tier2';

/** `GET /api/providers` */
export interface ProviderCapability {
  provider_id: string;
  display_name: string;
  binary_available: boolean;
  models: string[];
  supports_mcp: boolean;
  supports_resume: boolean;
  supports_native_compact?: boolean;
}

export const MISSION_KINDS = [
  'GREENFIELD_BUILD',
  'PARITY_SYNC',
  'BACKLOG_SWEEP',
  'PR_WATCH',
  'DEPENDENCY_UPGRADE',
  'CUSTOM',
] as const;

export type MissionKind = (typeof MISSION_KINDS)[number];

export const MISSION_STATUSES = [
  'DRAFT',
  'SCOPING',
  'NEEDS_INPUT',
  'PLAN_READY',
  'AWAITING_APPROVAL',
  'ACTIVE',
  'EXECUTING',
  'WAITING_FOR_WORKERS',
  'VERIFYING',
  'REVIEWING',
  'LEARNING',
  'WATCHING',
  'BLOCKED_NEEDS_HUMAN',
  'PAUSED',
  'REPLANNING',
  'COMPLETING',
  'COMPLETE',
  'FAILED',
  'CANCELLED',
] as const;

/** `UNKNOWN` is a client-only sentinel so an unrecognised status is never relabelled as something else. */
export type MissionStatus = (typeof MISSION_STATUSES)[number] | 'UNKNOWN';

export interface MissionSummaryDto {
  id: string;
  title: string;
  /** Canonical `MissionKind`; kept as a string so unknown daemon values are shown honestly. */
  mode: MissionKind | (string & {});
  status: MissionStatus;
  progress_pct: number;
  active_items: number;
  completed_items: number;
  blocked_items: number;
  updated_at: string;
}

export interface CreateMissionRequest {
  title: string;
  mode: MissionKind;
  repo_path?: string;
  goal?: string;
}

export interface PlaybookSummaryDto {
  id: string;
  slug: string;
  title: string;
  description: string;
  node_count: number;
  is_valid: boolean;
  updated_at: string;
}

export interface CreatePlaybookRequest {
  slug: string;
  title: string;
  markdown: string;
}

export interface QuotaProviderLimitDto {
  provider_id: string;
  /** Distinguishes pooled accounts of the same provider. */
  account_id?: string | null;
  label: string;
  account_email?: string | null;
  used_pct: number;
  remaining_pct: number;
  human_reserve_pct: number;
  burn_rate_pct_per_hour: number;
  reset_at?: string | null;
  status: string;
  active_model: string;
}

export interface QuotaLimitsResponse {
  providers: QuotaProviderLimitDto[];
  global_human_reserve_pct: number;
}

export interface QuotaProviderCostDto {
  provider_id: string;
  input_tokens: number;
  output_tokens: number;
  cached_tokens: number;
  cost_usd: number;
}

export interface QuotaCostsResponse {
  total_usd_today: number;
  total_usd_month: number;
  by_provider: QuotaProviderCostDto[];
}

export interface RouterRouteRequest {
  task_kind: string;
  prompt_tokens?: number;
  require_reasoning?: boolean;
}

export interface RouterDecisionDto {
  provider_id: string;
  model_id: string;
  reason: string;
  fallback_chain: string[];
  reserved_human_headroom_pct: number;
}

export interface KnowledgeDirectiveDto {
  id: string;
  name: string;
  scope: string;
  path: string;
  token_estimate: number;
  status: string;
}

export interface KnowledgeScanRequest {
  repo_path: string;
}

export interface KnowledgeScanResultDto {
  scanned: number;
  directives: number;
  conflicts: number;
}

export interface ContextPackRequest {
  repo_path: string;
  query: string;
  token_budget?: number;
}

export interface ContextPackCitationDto {
  path: string;
  symbol?: string | null;
  score: number;
}

export interface ContextPackResultDto {
  total_tokens: number;
  citations: ContextPackCitationDto[];
  summary_markdown: string;
}

export interface ForgePrSummaryDto {
  id: string;
  number: number;
  repo: string;
  title: string;
  branch: string;
  status: string;
  checks_state: string;
  risk_level: string;
  estimated_review_seconds: number;
  url?: string | null;
}

export interface ForgePrWalkthroughStepDto {
  order: number;
  title: string;
  file_path: string;
  explanation: string;
  risk_note?: string | null;
}

export interface ForgePrGuideDto {
  pr_id: string;
  summary: string;
  risk_level: string;
  estimated_review_seconds: number;
  walkthrough_steps: ForgePrWalkthroughStepDto[];
}

export interface SandboxTierCapabilityDto {
  tier: SandboxTierId | (string & {});
  available: boolean;
  label: string;
}

export interface SandboxCapabilitiesDto {
  active_tier: string;
  bwrap_available: boolean;
  container_runtime?: string | null;
  tiers: SandboxTierCapabilityDto[];
}

export interface ConnectPairRequest {
  device_name?: string;
  relay_url?: string;
}

export interface ConnectPairingSessionDto {
  session_id: string;
  /** Contains the one-time pre-shared key. Encode into a QR matrix only — never render as text. */
  qr_uri: string;
  /** 12-character Crockford code, `XXXX-XXXX-XXXX`. */
  short_code: string;
  /** Pre-handshake value. It is NOT a verified SAS and must not be presented as one. */
  sas_fingerprint: string;
  sas_verified?: boolean;
  expires_at: string;
}

export interface ConnectPairCompleteRequest {
  session_id: string;
  short_code: string;
  device_name?: string;
  platform?: string;
}

export interface ConnectPairCompleteResponse {
  device: ConnectDeviceDto;
  /** SAS derived from the completed Noise transcript. */
  sas_fingerprint: string;
  verified: boolean;
}

export interface ConnectDeviceDto {
  device_id: string;
  name: string;
  platform: string;
  access_level: string;
  fingerprint: string;
  last_seen_at?: string | null;
  revoked: boolean;
}

export interface ConnectRevokeDeviceResponse {
  device_id: string;
  revoked: true;
}

/** `POST /api/secrets`. The raw `value` is sent once and never retained by this client. */
export interface CreateSecretRequest {
  name: string;
  value: string;
  scope_thread_id?: string;
}

export interface CreateSecretResponse {
  /** Opaque reference. Safe to hold in memory and forward; it is not the secret. */
  secret_ref: string | Record<string, unknown>;
  name: string;
}

export type ForgeReviewDecision = 'approve' | 'request_changes';

export interface ForgeReviewRequest {
  decision: ForgeReviewDecision;
  comment?: string;
}

export interface ForgeReviewResponse {
  pr_id: string;
  decision: ForgeReviewDecision;
  status: string;
}

export interface UpdateAgentRequest {
  name?: string;
  role_title?: string;
  droplet_config?: SuiDropletConfig;
  primary_provider?: string;
  primary_model?: string;
  reasoning_effort?: string;
  access_policy?: AccessPolicy;
  status?: AgentStatus;
}

export interface PauseAllAgentsResponse {
  paused_count: number;
}
