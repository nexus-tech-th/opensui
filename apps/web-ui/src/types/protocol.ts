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

export type DelegationStrategy = 'DELEGATE_FIRST' | 'BALANCED' | 'DIRECT';

export interface DelegationPolicy {
  max_concurrent_children: number;
  allowed_providers: string[];
  permission_ceiling: AccessPolicy;
  enforce_cross_provider_review: boolean;
  /** Optional for backward compatibility with older daemons; defaults to `DELEGATE_FIRST`. */
  strategy?: DelegationStrategy;
  /** Optional for backward compatibility with older daemons; defaults to `1200` (clamped `256..=16384`). */
  max_child_summary_chars?: number;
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
  primary_provider_instance_id?: string | null;
  target_environment_id?: string | null;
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
  primary_provider_instance_id?: string | null;
  target_environment_id?: string | null;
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
  provider_instance_id?: string | null;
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
  pinned?: boolean;
  archived?: boolean;
  unread?: boolean;
  snoozed_until?: string | null;
  interaction_mode?: 'default' | 'plan';
  forked_from_thread_id?: string | null;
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
  target_environment_id?: string | null;
  remote_repo_path?: string | null;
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
  target_environment_id?: string | null;
  remote_task_id?: string | null;
  remote_thread_id?: string | null;
  origin_environment_id?: string | null;
  origin_link_id?: string | null;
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
  | 'COMMAND_APPROVAL'
  | 'DEVICE_PAIRING'
  | 'PLAYBOOK_GATE';

export interface AttentionItem {
  id: string;
  agent_id: string;
  thread_id: string | null;
  delegated_task_id: string | null;
  kind: AttentionKind;
  title: string;
  summary: string;
  options: string[];
  context?: unknown | null;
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
  /** First frame every websocket sends after opening: the daemon's per-process boot identity. */
  | { type: 'server_hello'; boot_id: string }
  | { type: 'agent_status_changed'; agent_id: string; status: AgentStatus; active_children: number }
  | { type: 'thread_state_changed'; thread_id: string; work_state: WorkState; context: ContextWindowSnapshot }
  | { type: 'token_delta'; thread_id: string; message_id: string; delta: string }
  | { type: 'message_appended'; message: ThreadMessage }
  | { type: 'delegation_updated'; task: DelegatedTask }
  | { type: 'checkpoint_recorded'; checkpoint: TurnCheckpoint }
  | { type: 'attention_raised'; item: AttentionItem }
  | { type: 'attention_resolved'; attention_id: string; item?: AttentionItem }
  /** Serialized by `opensui-missions`; the exact projection is forward-compatible. */
  | { type: 'mission_updated'; mission: unknown }
  /** Quota probe/routing projection. Usually a signal to refresh detailed quota panels. */
  | { type: 'quota_updated'; quota: unknown }
  /** Redacted outbound notification status projection. */
  | { type: 'notification_dispatched'; notification: unknown }
  /** Full pull-request projection after owner-review posting state changes. */
  | { type: 'forge_pr_updated'; pr: ForgePrSummaryDto };

/** Lowercase tier ids as returned by `GET /api/sandbox/capabilities`. */
export type SandboxTierId = 'tier0' | 'tier1' | 'tier2';

/** Rich metadata for a model advertised by a provider or ACP agent. */
export interface ProviderModelInfo {
  id: string;
  name?: string | null;
  description?: string | null;
}

export interface ProbeProviderModelsRequest {
  refresh?: boolean;
  cwd?: string;
  install_if_missing?: boolean;
  provider_instance_id?: string;
}

export interface ProbeProviderModelsResponse {
  provider_id: string;
  models: string[];
  model_details: ProviderModelInfo[];
  source: string;
  cached_at?: string | null;
  binary_available: boolean;
  installed: boolean;
  auth_required?: boolean;
  warning?: string | null;
}

/** `GET /api/providers` */
export interface ProviderCapability {
  provider_id: string;
  display_name: string;
  binary_available: boolean;
  installed?: boolean;
  models: string[];
  model_details?: ProviderModelInfo[];
  models_source?: string | null;
  supports_mcp: boolean;
  supports_resume: boolean;
  supports_native_compact?: boolean;
}

export type ProviderAuthState = 'signed_out' | 'pending' | 'signed_in' | 'expired' | 'error';
export type ProviderAuthMethod = 'cli_hosted' | 'oauth_browser' | 'device_code' | 'api_key' | 'local_endpoint';
export type ProviderAuthSessionStatus = 'starting' | 'awaiting_user' | 'completed' | 'failed' | 'cancelled' | 'expired';

export interface ProviderInstance {
  id: string;
  provider_id: string;
  display_name: string;
  auth_method: ProviderAuthMethod;
  auth_state: ProviderAuthState;
  account_label: string | null;
  base_url: string | null;
  default_model: string | null;
  default_reasoning_effort: string | null;
  enabled: boolean;
  is_default: boolean;
  has_api_key: boolean;
  api_key_env_var: string | null;
  last_checked_at: string | null;
  last_error: string | null;
  created_at: string;
  updated_at: string;
}

export interface ProviderCatalogEntry {
  provider_id: string;
  display_name: string;
  description: string;
  category: string;
  supported_auth_methods: ProviderAuthMethod[];
  default_auth_method: ProviderAuthMethod;
  api_key_env_var: string | null;
  supports_base_url: boolean;
  default_base_url: string | null;
  models: string[];
  binary_available: boolean;
  supports_resume: boolean;
  supports_mcp: boolean;
}

export type ApplicationTransport = 'http' | 'stdio';
export type ApplicationAuthKind = 'none' | 'api_key' | 'oauth_link' | 'local';
export type ApplicationStatus = 'connected' | 'needs_credentials' | 'disabled' | 'error' | 'not_tested';
export type ApplicationAgentAccessMode = 'all_agents' | 'selected_agents';
export type ApplicationCredentialTarget = 'header' | 'env';

export interface ApplicationCredentialField {
  key: string;
  label: string;
  target: ApplicationCredentialTarget;
  header_prefix: string | null;
  placeholder: string;
  required: boolean;
  help: string | null;
}

export interface ApplicationPromptExample {
  id: string;
  text: string;
}

export interface ApplicationStdioProvisioning {
  npm_package: string;
  npm_version: string;
  npm_bin_name: string;
  npm_bin_path: string;
  install_root: string;
  install_dir: string;
  executable_path: string;
  minimum_node_version: string;
  provision_command: string;
}

export type ApplicationStdioAvailabilityStatus = 'available' | 'missing_provisioning' | 'missing_runtime' | 'unsupported_platform';

export interface ApplicationStdioAvailability {
  status: ApplicationStdioAvailabilityStatus;
  executable_present: boolean;
  node_version: string | null;
  node_meets_minimum: boolean;
  bubblewrap_available: boolean;
  prlimit_available: boolean;
  user_namespaces_available: boolean;
  detail: string;
}

export interface ApplicationCatalogEntry {
  slug: string;
  name: string;
  tagline: string;
  description: string;
  category: string;
  creator_name: string;
  icon_emoji: string;
  icon_color: string;
  transport: ApplicationTransport;
  default_url: string | null;
  default_command: string | null;
  default_args: string[];
  auth_kind: ApplicationAuthKind;
  credential_fields: ApplicationCredentialField[];
  prompts: ApplicationPromptExample[];
  website_url: string | null;
  docs_url: string | null;
  stdio_provisioning?: ApplicationStdioProvisioning;
  stdio_availability?: ApplicationStdioAvailability;
}

export interface ApplicationToolSummary {
  name: string;
  description: string | null;
  input_schema: unknown | null;
  annotations?: Record<string, unknown>;
  output_schema?: Record<string, unknown>;
}

export interface InstalledApplication {
  id: string;
  slug: string | null;
  name: string;
  tagline: string;
  category: string;
  transport: ApplicationTransport;
  allow_stdio_network: boolean;
  url: string | null;
  command: string | null;
  args: string[];
  auth_kind: ApplicationAuthKind;
  credential_keys: string[];
  header_prefixes: Record<string, string>;
  has_credentials: boolean;
  enabled: boolean;
  status: ApplicationStatus;
  agent_access_mode: ApplicationAgentAccessMode;
  allowed_agent_ids: string[];
  discovered_tools: ApplicationToolSummary[];
  last_probed_at: string | null;
  last_error: string | null;
  created_at: string;
  updated_at: string;
}

export type ApplicationCredentials = Record<string, string>;

export interface CreateApplicationRequest {
  slug?: string | null;
  client_request_id?: string;
  name: string;
  tagline?: string;
  category?: string;
  transport: ApplicationTransport;
  allow_stdio_network?: boolean;
  url?: string | null;
  command?: string | null;
  args?: string[];
  auth_kind?: ApplicationAuthKind;
  credentials?: ApplicationCredentials;
  header_prefixes?: Record<string, string>;
  enabled?: boolean;
  agent_access_mode?: ApplicationAgentAccessMode;
  allowed_agent_ids?: string[];
}

export interface UpdateApplicationRequest {
  base_revision: string;
  name?: string;
  tagline?: string;
  category?: string;
  transport?: ApplicationTransport;
  allow_stdio_network?: boolean;
  url?: string | null;
  command?: string | null;
  args?: string[];
  auth_kind?: ApplicationAuthKind;
  credentials?: ApplicationCredentials;
  clear_credentials?: boolean;
  header_prefixes?: Record<string, string>;
  enabled?: boolean;
  agent_access_mode?: ApplicationAgentAccessMode;
  allowed_agent_ids?: string[];
}

export interface CallApplicationToolRequest {
  tool_name: string;
  arguments?: unknown;
}

export interface ApplicationAgentToolPermissions {
  tools: string[];
}

export interface ApplicationToolGrantSnapshot {
  application_revision: string;
  tools: string[];
}

export interface ProviderAuthSessionPublic {
  session_id: string;
  instance_id: string;
  provider_id: string;
  method: ProviderAuthMethod;
  status: ProviderAuthSessionStatus;
  authorization_url: string | null;
  device_code: string | null;
  callback_port: number | null;
  oauth_tunnel_session_id: string | null;
  instructions: string;
  output_tail: string[];
  account_label: string | null;
  expires_at: string;
  error: string | null;
}

export interface BrowseDirRequest {
  /** Absolute path, "~" or "~/sub/dir". Absent or blank means the daemon user's home. */
  path?: string | null;
  show_hidden?: boolean;
}

export interface BrowseDirResponse {
  path: string;
  display_path: string;
  parent: string | null;
  home: string | null;
  roots: string[];
  host_label: string;
  is_git_repo: boolean;
  git_branch: string | null;
  entries: DirEntryInfo[];
  truncated: boolean;
}

export interface DirEntryInfo {
  name: string;
  path: string;
  is_git_repo: boolean;
  git_branch: string | null;
  is_symlink: boolean;
  hidden: boolean;
}

export interface DiscoverProjectsResponse {
  host_label: string;
  roots_scanned: string[];
  candidates: ProjectCandidate[];
  truncated: boolean;
}

export interface ProjectCandidate {
  name: string;
  path: string;
  display_path: string;
  git_branch: string | null;
  last_activity_at: string | null;
  existing_project_id: string | null;
}

export interface MakeDirRequest {
  parent: string;
  name: string;
}

export interface MakeDirResponse {
  path: string;
}

export interface ValidateDirResponse {
  valid: boolean;
  exists: boolean;
  is_dir: boolean;
  is_git_repo: boolean;
  canonical_path: string | null;
  git_branch: string | null;
  message: string;
}

export interface CreateProviderInstanceRequest {
  provider_id: string;
  display_name?: string;
  auth_method?: ProviderAuthMethod;
  base_url?: string | null;
  default_model?: string | null;
  default_reasoning_effort?: string | null;
  enabled?: boolean;
  is_default?: boolean;
  api_key?: string;
}

export interface UpdateProviderInstanceRequest {
  display_name?: string;
  auth_method?: ProviderAuthMethod;
  base_url?: string | null;
  default_model?: string | null;
  default_reasoning_effort?: string | null;
  enabled?: boolean;
  is_default?: boolean;
  api_key?: string;
}

export interface StartProviderLoginRequest {
  method?: ProviderAuthMethod;
  use_oauth_tunnel?: boolean;
}

export interface SubmitProviderLoginRequest {
  callback_url?: string;
  code?: string;
  cancel?: boolean;
}

export interface CreateThreadRequest {
  agent_id: string;
  title: string;
  repo_path: string | null;
  parent_thread_id?: string;
  project_id?: string | null;
  provider?: string;
  provider_instance_id?: string | null;
  model?: string;
  reasoning_effort?: string;
}

export interface UpdateThreadExecutionRequest {
  provider?: string;
  provider_instance_id?: string | null;
  model?: string;
  reasoning_effort?: string;
  reset_session?: boolean;
}

export const MISSION_KINDS = [
  'GREENFIELD_BUILD',
  'PARITY_SYNC',
  'BACKLOG_SWEEP',
  'PR_WATCH',
  'DEPENDENCY_UPGRADE',
  'RECURSIVE_SELF_IMPROVEMENT',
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
  has_verification?: boolean;
  is_valid: boolean;
  validation_error?: string | null;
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
  effective_human_reserve_pct: number;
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

export type ForgeReviewPostingStatus =
  | 'local_only'
  | 'not_posted'
  | 'pending'
  | 'posting'
  | 'posted'
  | 'posted_as_comment'
  | 'failed';

export interface OwnerReviewPostingDto {
  generation: number;
  decision: ForgeReviewDecision;
  reviewed_head_sha: string | null;
  status: ForgeReviewPostingStatus;
  reason: string | null;
  github_review_id: string | null;
  github_review_html_url: string | null;
  posted_event: 'APPROVE' | 'REQUEST_CHANGES' | 'COMMENT' | null;
  attempt_count: number;
  error_detail: string | null;
  first_attempted_at: string | null;
  last_attempted_at: string | null;
  posted_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface ForgePrSummaryDto {
  id: string;
  number: number;
  repo: string;
  provider: string;
  host: string;
  title: string;
  branch: string;
  status: string;
  head_sha: string | null;
  /** Newest guide generation the server has stored for this PR's current head (0 = none). */
  latest_guide_seq: number;
  review_decision: string | null;
  owner_review_decision: string | null;
  owner_reviewed_head_sha: string | null;
  owner_reviewed_at: string | null;
  checks_state: string;
  risk_level: string;
  estimated_review_seconds: number;
  url?: string | null;
  owner_review_posting?: OwnerReviewPostingDto | null;
}

export interface ForgePrWalkthroughStepDto {
  order: number;
  title: string;
  file_path: string;
  explanation: string;
  risk_note?: string | null;
}

export interface ForgePrGuideDto {
  /** Server-side row identity of this exact guide: decisions are bound to it as defense in
   *  depth, so evidence from a different daemon database can never be acted on even if
   *  client-side world detection ever misses a case. */
  guide_id?: string;
  pr_id: string;
  head_sha: string;
  /** Server-side generation ordering signal: a regeneration always carries a newer generated_at. */
  generated_at?: string | null;
  /** Monotonic per-PR generation sequence reserved by the server before generation starts. */
  generation_seq?: number | null;
  guide_version?: number;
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

export type PairingPostCommitStage = 'enrollment_committed' | 'device_acknowledged' | 'ready';

export interface ConnectPairingSessionDto {
  session_id: string;
  session_generation?: number | null;
  /** Contains the one-time pre-shared key. Encode into a QR matrix only — never render as text. */
  qr_uri: string;
  /** 12-character Crockford code, `XXXX-XXXX-XXXX`. */
  short_code: string;
  /** Pre-handshake value. It is NOT a verified SAS and must not be presented as one. */
  sas_fingerprint: string;
  sas_verified?: boolean;
  expires_at: string;
}

export interface ConnectDeviceDto {
  device_id: string;
  name: string;
  platform: string;
  access_level: string;
  fingerprint: string;
  /** How the daemon says the device was enrolled, when it reports it (for example `remote-noise-xxpsk3` or `local-tofu`). */
  paired_via?: string | null;
  /** Daemon enrollment timestamp; NULL on legacy rows means unknown. */
  enrolled_at?: string | null;
  /** Durable pairing-session correlation; NULL on legacy rows means unknown. */
  pairing_session_id?: string | null;
  pairing_generation?: number | null;
  pairing_stage?: PairingPostCommitStage | string | null;
  acknowledged_at?: string | null;
  ready_at?: string | null;
  /** Noise-transcript safety code, only when the daemon actually reports one. */
  sas_fingerprint?: string | null;
  last_seen_at?: string | null;
  /** Daemon-owned enrollment state. Pairing success is shown only for `trusted`. */
  trust_state?: string | null;
  revoked: boolean;
}

export interface ConnectPairingOutcomeDto {
  session_id: string;
  session_generation?: number | null;
  status: 'pending' | 'approved' | 'enrolled' | 'rejected' | 'expired' | 'failed' | 'disconnected' | 'cancelled' | string;
  reason?: string | null;
  cause?: string | null;
  sibling?: boolean | null;
  device_id?: string | null;
  attention_id?: string | null;
  created_at?: string | null;
  resolved_at?: string | null;
  expires_at?: string | null;
  post_commit_stage?: PairingPostCommitStage | string | null;
  enrollment_committed?: boolean | null;
  device_acknowledged?: boolean | null;
  ready?: boolean | null;
  committed_at?: string | null;
  acknowledged_at?: string | null;
  ready_at?: string | null;
}

export interface ConnectPairingCancelDto {
  session_id: string;
  session_generation?: number | null;
  stale_generation?: boolean | null;
  cancelled: boolean;
  already_cancelled?: boolean | null;
  status: 'cancelled' | 'expired' | 'enrolled' | 'rejected' | 'failed' | 'disconnected' | 'stale_generation' | string;
  enrollment_committed?: boolean | null;
  post_commit_stage?: PairingPostCommitStage | string | null;
  device_acknowledged?: boolean | null;
  ready?: boolean | null;
  committed_at?: string | null;
  acknowledged_at?: string | null;
  ready_at?: string | null;
  preexisting_terminal?: boolean | null;
  device_id?: string | null;
  cancelled_at?: string | null;
  resolved_attention_ids?: string[] | null;
  message?: string | null;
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
  /** Absent means true on the server; false records the owner decision locally only. */
  post_to_forge?: boolean;
  /** Head rendered to the reviewer; null when the card itself had no verifiable head. */
  expected_head_sha?: string | null;
  /** Generation of the guide displayed when the decision was made; the server verifies it
   *  belongs to the PR's current head inside the decision transaction and rejects with a
   *  structured 409 otherwise, writing nothing. Omitted for card-only decisions. */
  guide_generation_seq?: number;
  /** Row identity of the rendered guide, verified inside the decision transaction against this
   *  daemon's own database — a matching (pr, seq, head) triple with a foreign row id writes
   *  nothing. */
  guide_id?: string;
}

export interface ForgeReviewResponse {
  pr_id: string;
  decision: ForgeReviewDecision;
  status: string;
  owner_review_decision: string | null;
  owner_reviewed_head_sha: string | null;
  owner_reviewed_at: string | null;
  post_to_forge?: boolean;
  posting: OwnerReviewPostingDto | null;
}

export interface ForgeReviewPostRequest {
  expected_generation: number;
}

export interface ForgeReviewPostResponse {
  pr_id: string;
  posting: OwnerReviewPostingDto;
}

export interface UpdateAgentRequest {
  name?: string;
  role_title?: string;
  workspace_path?: string;
  standing_instructions?: string;
  droplet_config?: SuiDropletConfig;
  primary_provider?: string;
  primary_provider_instance_id?: string | null;
  target_environment_id?: string | null;
  primary_model?: string;
  reasoning_effort?: string;
  backup_models?: ModelTarget[];
  delegation_policy?: DelegationPolicy;
  access_policy?: AccessPolicy;
  status?: AgentStatus;
}

export interface PauseAllAgentsResponse {
  paused_count: number;
}

/* ---------------------------------------------------------------------------------------------- */
/* Wave 5 control-plane API DTOs                                                                   */
/* ---------------------------------------------------------------------------------------------- */

/** `POST /api/auth/session` — the CSRF token is memory-only in the browser client. */
export interface AuthSessionDto {
  session_id: string;
  csrf_token: string;
  expires_at: string;
}

/** `GET /api/auth/session`; older daemons only expose the smaller `/api/auth/status` shape. */
export interface AuthSessionStatusDto {
  authenticated: boolean;
  session_id?: string | null;
  csrf_token?: string | null;
  expires_at?: string | null;
  mode?: 'session' | 'bearer' | 'none' | (string & {});
}

export interface AuthLogoutDto {
  logged_out: boolean;
}

export type SignInLinkKind = 'tailscale' | 'local';
export interface SignInLink { kind: SignInLinkKind; url: string }
export interface SignInLinksResponse {
  expires_at: string;
  ttl_seconds: number;
  links: SignInLink[];
  remote_access: RemoteAccessStatus;
}
export interface SignInRequest { code: string }
export type TailscaleState = 'ready' | 'off' | 'not_installed' | 'not_connected' | 'error';
export interface TailscaleAccess {
  state: TailscaleState;
  url: string | null;
  ipv4: string | null;
  ipv6: string | null;
  dns_name: string | null;
  detail: string | null;
}
export interface RemoteAccessStatus { local_url: string; tailscale: TailscaleAccess }
export interface RevokeAllSessionsResponse { revoked: number }

/** Full mission projection inside `GET /api/missions/{id}/dag` and `mission_updated`. */
export interface MissionRecordDto {
  id: string;
  kind?: string;
  mode?: string;
  name?: string;
  title?: string;
  goal_prompt?: string;
  owner_agent_id?: string;
  orchestrator_thread_id?: string | null;
  status?: string;
  config?: unknown;
  policy?: unknown;
  target_repos?: string[];
  confidence_score?: number | null;
  confidence_level?: string | null;
  current_plan_version?: number;
  last_progress_at?: string | null;
  next_wake_at?: string | null;
  completed_at?: string | null;
  created_at?: string;
  updated_at?: string;
  [key: string]: unknown;
}

export interface MissionItemDto {
  id: string;
  mission_id: string;
  item_key: string;
  parent_item_id?: string | null;
  kind?: string;
  title: string;
  status?: string;
  priority?: number;
  layer_rank?: number;
  depends_on?: string[];
  input?: unknown;
  source_paths?: string[];
  target_paths?: string[];
  acceptance_criteria?: string[];
  assigned_thread_id?: string | null;
  result?: unknown;
  verification_status?: string;
  review_status?: string;
  retry_count?: number;
  last_error_fingerprint?: string | null;
  created_at?: string;
  updated_at?: string;
  [key: string]: unknown;
}

export interface MissionDependencyDto {
  id?: string;
  mission_id?: string;
  mission_item_id?: string;
  item_id?: string;
  depends_on_item_id?: string;
  depends_on_mission_item_id?: string;
  [key: string]: unknown;
}

export interface MissionDagDto {
  mission: MissionRecordDto;
  items: MissionItemDto[];
  dependencies: MissionDependencyDto[];
  file_pairs: Array<Record<string, unknown>>;
  stuck_signals: Array<Record<string, unknown>>;
}

export interface MissionTickResponseDto {
  mission_id: string;
  skipped?: boolean;
  reason?: string;
  watcher?: unknown;
  ready_count?: number;
  dispatched?: Array<Record<string, unknown>>;
  dispatch_errors?: Array<Record<string, unknown>>;
  stuck_signals_recorded?: number;
  [key: string]: unknown;
}

export interface RunPlaybookRequest {
  inputs?: Record<string, unknown>;
  run_id?: string;
  thread_id?: string;
  mission_id?: string;
  agent_id?: string;
  repo_path?: string;
  ir?: unknown;
  [key: string]: unknown;
}

export interface PlaybookRunResponseDto {
  run_id: string;
  status: string;
  executed_nodes: string[];
  waiting_human_nodes: string[];
  outputs: unknown;
  checkpoint?: unknown;
  [key: string]: unknown;
}

export type TakeoverStatus =
  | 'AGENT_CONTROL'
  | 'HANDOFF_PENDING'
  | 'HUMAN_CONTROL'
  | 'RESUME_RECONCILIATION'
  | 'COMPLETED'
  | 'CANCELLED'
  | (string & {});

export type LeaseOwner = 'Agent' | 'Transitioning' | 'Human' | (string & {});

export interface ControlLeaseDto {
  thread_id: string;
  owner: LeaseOwner;
  write_locked: boolean;
  input_locked: boolean;
  acquired_at: string;
  expires_at?: string | null;
}

export interface ChangedFileDto {
  path: string;
  change_kind: string;
  diff_stat: string;
  unified_diff_excerpt?: string | null;
}

export interface CommandRecordDto {
  command_redacted: string;
  exit_code?: number | null;
  output_tail_redacted: string;
  ran_at: string;
}

export interface TakeoverDeltaDto {
  files_changed: ChangedFileDto[];
  commands_run: CommandRecordDto[];
  browser_state_changes: string[];
  user_note?: string | null;
  before_checkpoint_ref: string;
  after_checkpoint_ref: string;
}

export interface HumanTakeoverDto {
  id: string;
  thread_id: string;
  mission_item_id?: string | null;
  status: TakeoverStatus;
  before_checkpoint_ref?: string | null;
  after_checkpoint_ref?: string | null;
  takeover_delta?: TakeoverDeltaDto | null;
  user_note?: string | null;
  started_at: string;
  completed_at?: string | null;
}

export interface TakeoverResponseDto {
  takeover: HumanTakeoverDto;
  lease?: ControlLeaseDto;
}

export interface RepoIndexScanResponseDto {
  repo_index_id: string;
  head_sha?: string | null;
  file_count: number;
  symbol_count: number;
  edge_count: number;
  chunk_count: number;
  recipe_count: number;
  cache_hit: boolean;
  [key: string]: unknown;
}

export type WikiLayer = 'CODE_MAP' | 'LLM_COMPILED';

export type WikiCategory = 'architecture' | 'concepts' | 'entities' | 'experiments' | 'custom';

export interface WikiPageSummaryDto {
  id: string;
  repo_index_id?: string;
  page_key: string;
  title: string;
  purpose?: string;
  parent_page_key?: string | null;
  generated_by?: string;
  source_head_sha?: string | null;
  stale?: boolean;
  generated_at?: string;
  source_count?: number;
  wiki_layer?: WikiLayer;
  category?: WikiCategory;
  markdown_path?: string | null;
  tags?: string[];
  wikilinks?: string[];
  updated_by_thread_id?: string | null;
  updated_at?: string | null;
  [key: string]: unknown;
}

export interface WikiPagesResponseDto {
  repo_index_id: string;
  pages: WikiPageSummaryDto[];
}

export interface WikiRegenerateResponseDto {
  repo_index_id: string;
  page_count: number;
  preserved_llm_page_count?: number;
  stale_llm_page_count?: number;
  pages: WikiPageSummaryDto[];
}

export interface WikiPageSourceDto {
  file_path: string;
  symbol_id?: string | null;
  start_line?: number | null;
  end_line?: number | null;
  citation_note?: string | null;
}

export interface WikiPageDetailDto extends WikiPageSummaryDto {
  body_md?: string;
  markdown?: string;
  diagram_mermaid?: string | null;
  sources?: WikiPageSourceDto[];
}

export interface WikiSearchResultDto {
  id: string;
  repo_index_id: string;
  page_key: string;
  title: string;
  purpose: string;
  wiki_layer: WikiLayer;
  category: WikiCategory;
  markdown_path?: string | null;
  tags: string[];
  wikilinks: string[];
  stale: boolean;
  snippet: string;
  rank: number;
  generated_at: string;
}

export interface WikiSearchResponseDto {
  repo_index_id: string;
  query: string;
  results: WikiSearchResultDto[];
}

export interface WikiUpsertRequestDto {
  repo_path: string;
  page_key: string;
  title: string;
  category: WikiCategory;
  purpose: string;
  body_md: string;
  tags?: string[];
  sources?: Array<string | WikiPageSourceDto>;
  diagram_mermaid?: string | null;
}

export type WikiLintIssueKind =
  | 'broken_wikilink'
  | 'orphan_page'
  | 'stale_page'
  | 'missing_source_file'
  | 'duplicate_page_candidate';

export interface WikiLintIssueDto {
  kind: WikiLintIssueKind;
  severity: string;
  page_key: string;
  detail: string;
  target?: string | null;
}

export interface WikiLintReportDto {
  repo_index_id: string;
  checked_pages: number;
  llm_page_count: number;
  code_map_page_count: number;
  stale_count: number;
  newly_marked_stale: number;
  issues: WikiLintIssueDto[];
  generated_at: string;
}

export interface WikiChangeLogEntryDto {
  id: string;
  repo_index_id: string;
  action: string;
  page_key?: string | null;
  summary: string;
  source_thread_id?: string | null;
  source_head_sha?: string | null;
  created_at: string;
}

export interface WikiCatalogResponseDto {
  repo_index_id: string;
  index_md: string;
  log_md: string;
  category_counts: Record<string, number>;
  layer_counts: Record<string, number>;
  stale_count: number;
  recent_log: WikiChangeLogEntryDto[];
}

export interface QuotaProbeAccountDto {
  account_id: string;
  provider: string;
  ok: boolean;
  error?: string | null;
}

export interface QuotaProbeResponseDto {
  probed_at: string;
  accounts?: QuotaProbeAccountDto[];
  account_count?: number;
  ok_count?: number;
  [key: string]: unknown;
}

export interface ForgePrGuideRegenerateResponseDto {
  guide_id: string;
  risk_level: string;
  coverage_complete: boolean;
  has_diff_evidence: boolean;
  [key: string]: unknown;
}

/* Official Zed ACP registry wire types. They intentionally mirror `opensui-acp` without secret or
 * process environment material beyond the command metadata the daemon deliberately exposes. */
export interface AcpRegistryDocumentDto {
  version: string;
  agents: AcpRegistryAgentDto[];
  extensions?: AcpRegistryAgentDto[];
}

export interface AcpRegistryAgentDto {
  id: string;
  provider_id?: string;
  name: string;
  version: string;
  description: string;
  repository?: string | null;
  website?: string | null;
  authors?: string[];
  license?: string | null;
  license_url?: string | null;
  icon?: string | null;
  distribution?: AcpDistributionDto;
  distribution_kind?: AcpDistributionKind;
  installed?: boolean;
  installed_version?: string | null;
  previous_version?: string | null;
  checksum_verified?: boolean;
  update_available?: boolean;
  disabled?: boolean;
  pinned_version?: string | null;
  preview?: AcpPreviewChannelDto | null;
}

export interface AcpPreviewChannelDto {
  version: string;
  distribution: AcpDistributionDto;
}

export interface AcpDistributionDto {
  binary?: Record<string, AcpBinaryTargetDto> | null;
  npx?: AcpNpxDistributionDto | null;
  uvx?: AcpUvxDistributionDto | null;
}

export interface AcpBinaryTargetDto {
  archive: string;
  sha256?: string | null;
  cmd: string;
  args?: string[];
  env?: Record<string, string>;
}

export interface AcpNpxDistributionDto {
  package: string;
  args?: string[];
  env?: Record<string, string>;
}

export interface AcpUvxDistributionDto {
  package: string;
  args?: string[];
  env?: Record<string, string>;
}

export type AcpRegistrySource = 'network' | 'not_modified' | 'cache_fallback' | (string & {});
export type AcpDistributionKind = 'binary' | 'npx' | 'uvx' | 'override' | (string & {});

export interface AcpAgentOverrideDto {
  disabled?: boolean;
  pinned_version?: string | null;
  version?: string | null;
  command?: string | null;
  args?: string[] | null;
  env?: Record<string, string> | null;
  distribution?: AcpDistributionDto | null;
}

export interface AcpAgentLaunchDto {
  version: string;
  distribution_kind: AcpDistributionKind;
  program: string;
  args?: string[];
  env?: Record<string, string>;
  install_dir?: string | null;
  checksum_verified?: boolean;
  observed_sha256?: string | null;
}

export interface InstalledAcpAgentDto {
  agent_id: string;
  active: AcpAgentLaunchDto;
  previous?: AcpAgentLaunchDto | null;
  updated_at: string;
}

export interface AcpRegistryCatalogDto extends AcpRegistryDocumentDto {
  last_synced_at?: string | null;
  auto_update_enabled?: boolean;
  auto_update_mode?: string;
  source?: AcpRegistrySource;
  etag?: string | null;
  fetched_at?: string | null;
  registry_url?: string | null;
  last_status?: string | null;
  used_cache_fallback?: boolean;
  overridden_agents?: string[];
  installed?: Record<string, InstalledAcpAgentDto> | InstalledAcpAgentDto[];
  overrides?: Record<string, AcpAgentOverrideDto>;
  [key: string]: unknown;
}

export interface AcpRegistrySyncResultDto {
  synced: boolean;
  not_modified: boolean;
  agent_count: number;
  updated_at?: string;
  source: AcpRegistrySource;
  used_cache_fallback: boolean;
  /** Optional wrapped document for custom mocks/extensions; daemon returns summary fields above. */
  document?: AcpRegistryDocumentDto;
  etag?: string | null;
  overridden_agents?: string[];
  [key: string]: unknown;
}

export interface InstallAcpAgentOptions {
  channel?: 'stable' | 'preview' | (string & {});
  version?: string;
  distribution?: 'binary' | 'npx' | 'uvx' | (string & {});
  allow_unverified_hashless?: boolean;
  [key: string]: unknown;
}

export interface AcpAgentInstallResponseDto {
  id?: string;
  agent_id?: string;
  provider_id?: string;
  installed?: boolean | InstalledAcpAgentDto;
  version?: string;
  active_version?: string;
  previous_version?: string | null;
  distribution_kind?: string;
  checksum_verified?: boolean;
  observed_sha256?: string | null;
  allow_unverified_hashless?: boolean;
  launch?: AcpAgentLaunchDto;
  rolled_back?: boolean;
  [key: string]: unknown;
}

export interface AcpSyncFailureDto {
  agent_id: string;
  error: string;
}

export interface AcpSyncReportDto {
  checked: number;
  updated: number;
  skipped: number;
  failed: number;
  mode?: string;
  total_catalog_agents?: number;
  updated_agents: string[];
  skipped_agents?: string[];
  failed_agents: AcpSyncFailureDto[];
  [key: string]: unknown;
}

export type NotificationWebhookKind = 'telegram' | 'discord' | 'slack' | 'generic' | (string & {});

export interface NotificationWebhookDto {
  id: string;
  kind: NotificationWebhookKind;
  label: string;
  enabled: boolean;
  url_secret_ref?: unknown;
  created_at?: string;
  [key: string]: unknown;
}

export interface CreateNotificationWebhookRequest {
  id?: string;
  kind: NotificationWebhookKind;
  label: string;
  /** Sent once to the daemon vault; the client never retains it in workspace state. */
  url: string;
  enabled?: boolean;
}

export interface DeleteNotificationWebhookResponseDto {
  deleted: boolean;
}

export interface IcsFeedTokenDto {
  /** Stable non-secret 16-hex fingerprint returned by GET and POST /api/routines/tokens. */
  id: string;
  /** Raw `ics_` bearer token returned ONLY once at creation; omitted from listings. */
  token?: string;
  agent_id: string;
  label?: string | null;
  expires_at?: string | null;
  created_at?: string;
  feed_path?: string;
  revoked_at?: string | null;
  revoked?: boolean;
  [key: string]: unknown;
}

export interface CreateIcsTokenRequest {
  agent_id?: string;
  agentId?: string;
  label?: string;
  expires_at?: string;
}

export interface RevokeIcsTokenResponseDto {
  revoked: boolean;
}

export interface QuotaWindowDto {
  id: string;
  kind: string;
  label: string;
  used_percent: number;
  resets_at?: string | null;
  window_duration_mins?: number | null;
  model_ids?: string[] | null;
  provider_ids?: string[] | null;
  unit: string;
  used_amount?: number | null;
  limit_amount?: number | null;
}

export interface QuotaSnapshotDto {
  provider_account_id: string;
  checked_at: string;
  windows: QuotaWindowDto[];
  reset_credits?: unknown;
  zero_spend_cap: boolean;
  evidence: string;
  staleness_seconds?: number;
  unavailable?: { reason: string; message?: string | null } | null;
  raw_hash?: string | null;
}

/** The daemon accepts either a bare serialized snapshot or `{ snapshot }`; the wrapped form is explicit. */
export interface QuotaSnapshotIngestRequest {
  snapshot?: QuotaSnapshotDto;
}

export interface CleanupWorktreeRequest {
  repo_root: string;
  worktree_path: string;
  branch: string;
  base_ref?: string;
  mode?: 'refuse_if_dirty' | 'checkpoint_if_dirty' | 'force_with_approval';
  /** Required together with `mode: "force_with_approval"`; the server rejects force otherwise. */
  approved?: boolean;
}

export interface RestoreCheckpointResponseDto {
  restored: boolean;
  checkpoint_id: string;
  restored_ref: string;
  safety_checkpoint_ref: string;
}

export interface TrackForgePrRequest {
  repo: string;
  number: number;
  url?: string;
  branch?: string;
  title?: string;
  [key: string]: unknown;
}

export interface OAuthTunnelStartRequest {
  provider: string;
  redirect_uri?: string;
  [key: string]: unknown;
}

export interface OAuthTunnelCallbackRequest {
  state: string;
  code?: string;
  error?: string;
  [key: string]: unknown;
}

export type ThreadOrganizeAction =
  | 'pin'
  | 'unpin'
  | 'snooze'
  | 'unsnooze'
  | 'settle'
  | 'unsettle'
  | 'archive'
  | 'unarchive'
  | 'mark_unread'
  | 'mark_read'
  | 'set_interaction_mode';

export type InteractionMode = 'default' | 'plan';

export interface ThreadOrganizeRequest {
  action: ThreadOrganizeAction;
  snoozed_until?: string | null;
  interaction_mode?: InteractionMode;
}

export interface ThreadForkRequest {
  title?: string;
  up_to_message_id?: string;
}

export interface ThreadSearchHitDto {
  thread: Thread;
  snippet?: string | null;
  matched_in: string;
}

export interface QueuedMailboxMessageDto {
  id: string;
  thread_id: string;
  coalesce_key?: string | null;
  mode: string;
  fresh_context: boolean;
  created_by: string;
  payload_text: string;
  metadata?: unknown;
  status: string;
  queue_position: number;
  created_at: string;
  dispatched_at?: string | null;
}

export type SecretRequestStatus = 'PENDING' | 'FULFILLED' | 'CANCELLED' | 'EXPIRED';

export interface SecretRequestDto {
  id: string;
  thread_id: string;
  agent_id: string;
  label: string;
  reason: string;
  status: SecretRequestStatus;
  secret_ref?: string | null;
  attention_item_id?: string | null;
  created_at: string;
  resolved_at?: string | null;
  expires_at?: string | null;
}

export interface CreateSecretRequestInput {
  thread_id: string;
  label: string;
  reason?: string;
  agent_id?: string;
  expires_in_seconds?: number;
}

export interface ChannelDto {
  id: string;
  name: string;
  description: string;
  lead_agent_id: string;
  workspace_path?: string | null;
  created_at: string;
  updated_at: string;
}

export interface ChannelMemberDto {
  channel_id: string;
  agent_id: string;
  role: string;
  joined_at: string;
}

export interface ChannelSummaryDto {
  channel: ChannelDto;
  members: ChannelMemberDto[];
}

export interface CreateChannelRequest {
  name: string;
  description?: string;
  lead_agent_id: string;
  member_agent_ids?: string[];
  workspace_path?: string;
}

export interface TeammateMessageDto {
  id: string;
  channel_id?: string | null;
  from_agent_id?: string | null;
  to_agent_id?: string | null;
  thread_id?: string | null;
  body: string;
  reply_to_id?: string | null;
  reply_required: boolean;
  causation_id?: string | null;
  hop_count: number;
  status: 'PENDING' | 'QUEUED' | 'REJECTED' | 'CANCELLED';
  created_at: string;
}

export interface PostChannelMessageRequest {
  body: string;
  from_agent_id?: string;
  reply_to_id?: string;
  reply_required?: boolean;
  causation_id?: string;
}

export interface MemoryNoteDto {
  id: string;
  title: string;
  content: string;
  category: string;
  pinned: boolean;
  essential: boolean;
  created_at: string;
  updated_at: string;
}

export interface CreateMemoryNoteRequest {
  title: string;
  content: string;
  category?: string;
  pinned?: boolean;
  essential?: boolean;
}

export interface PatchMemoryNoteRequest {
  title?: string;
  content?: string;
  category?: string;
  pinned?: boolean;
  essential?: boolean;
}

export type ProjectStartConfirmationMode = 'always_confirm' | 'confirm_when_unsure' | 'auto_start';

export interface ProjectSummary {
  id: string;
  name: string;
  slug: string;
  description: string | null;
  repo_path: string;
  default_branch: string;
  aliases: string[];
  tags: string[];
  start_confirmation_mode: ProjectStartConfirmationMode;
  agent_count?: number;
  bound_group_count?: number;
  bound_groups_count?: number;
  active_thread_count?: number;
  created_at: string;
  updated_at: string;
  archived_at?: string | null;
}

export interface CreateProjectRequest {
  name: string;
  slug?: string;
  description?: string;
  repo_path: string;
  default_branch?: string;
  aliases?: string[];
  tags?: string[];
  start_confirmation_mode?: ProjectStartConfirmationMode;
}

export interface UpdateProjectRequest {
  name?: string;
  slug?: string;
  description?: string;
  repo_path?: string;
  default_branch?: string;
  aliases?: string[];
  tags?: string[];
  start_confirmation_mode?: ProjectStartConfirmationMode;
}

export interface ProjectAgentAssignment {
  project_id: string;
  agent_id: string;
  role_in_project: string;
  is_primary: boolean;
  created_at?: string;
  updated_at?: string;
}

export interface ProjectAgentAssignmentInput {
  agent_id: string;
  role_in_project: string;
  is_primary: boolean;
}

export interface ProjectAgentUpsertRequest {
  role_in_project?: string;
  is_primary?: boolean;
  make_primary_if_none?: boolean;
}

export type ThreadRecord = Thread;

export interface ProjectDetailResponse {
  project: ProjectSummary;
  agents: ProjectAgentAssignment[];
  bound_groups: ExternalChatGroupRecord[];
  threads: ThreadRecord[];
}

export interface ListProjectsResponse {
  projects: ProjectSummary[];
}

export interface ProjectResponse {
  project: ProjectSummary;
}

export interface ProjectAgentsResponse {
  agents: ProjectAgentAssignment[];
}

export type LineRoutingMode = 'dedicated' | 'group_hub';
export type LineApprovalActorPolicy = 'owner_and_allowed_only' | 'requester_or_allowed';
export type LineConfirmationMode = ProjectStartConfirmationMode;

export interface LineChannelRecord {
  id: string;
  name: string;
  routing_mode: LineRoutingMode;
  agent_id: string | null;
  bot_user_id: string | null;
  bot_display_name: string | null;
  mention_aliases: string[];
  owner_user_ids: string[];
  allowed_approver_user_ids: string[];
  allowed_group_ids: string[];
  approval_actor_policy: LineApprovalActorPolicy;
  default_confirmation_mode: LineConfirmationMode;
  enabled: boolean;
  has_channel_secret: boolean;
  has_access_token: boolean;
  webhook_path?: string;
  webhook_url?: string;
  created_at: string;
  updated_at: string;
}

export interface CreateLineChannelRequest {
  name: string;
  routing_mode: LineRoutingMode;
  agent_id?: string;
  bot_user_id?: string;
  bot_display_name?: string;
  mention_aliases: string[];
  owner_user_ids: string[];
  allowed_approver_user_ids: string[];
  allowed_group_ids: string[];
  approval_actor_policy: LineApprovalActorPolicy;
  default_confirmation_mode: LineConfirmationMode;
  channel_secret: string;
  channel_access_token: string;
}

export interface UpdateLineChannelRequest {
  name?: string;
  routing_mode?: LineRoutingMode;
  agent_id?: string | null;
  bot_user_id?: string | null;
  bot_display_name?: string | null;
  mention_aliases?: string[];
  owner_user_ids?: string[];
  allowed_approver_user_ids?: string[];
  allowed_group_ids?: string[];
  approval_actor_policy?: LineApprovalActorPolicy;
  default_confirmation_mode?: LineConfirmationMode;
  channel_secret?: string;
  channel_access_token?: string;
}

export interface ListLineChannelsResponse {
  channels: LineChannelRecord[];
}

export interface LineChannelResponse {
  channel: LineChannelRecord;
}

export interface ExternalChatGroupRecord {
  id: string;
  platform: string;
  external_group_id: string;
  chat_type: string;
  title: string;
  default_project_id: string | null;
  multi_project: boolean;
  retention_days: number;
  allowed_agent_ids: string[];
  message_count: number;
  last_message_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface UpdateExternalChatGroupRequest {
  title?: string;
  default_project_id?: string | null;
  multi_project?: boolean;
  allowed_agent_ids?: string[];
  retention_days?: number;
}

export interface ListExternalChatGroupsResponse {
  groups: ExternalChatGroupRecord[];
}

export interface ExternalChatGroupResponse {
  group: ExternalChatGroupRecord;
}

export interface ExternalChatMessageRecord {
  id: string;
  group_id: string;
  external_message_id: string;
  sender_external_id: string | null;
  sender_display_name: string | null;
  sender_agent_id: string | null;
  message_type: string;
  content_text: string;
  quoted_message_id: string | null;
  quote_token: string | null;
  mentions: string[];
  created_at: string;
}

export interface ListExternalChatMessagesResponse {
  messages: ExternalChatMessageRecord[];
}

export type PendingChannelActionKind = 'confirm_project_start' | 'pick_project' | string;
export type PendingChannelActionStatus = 'PENDING' | 'APPROVED' | 'REJECTED' | 'CANCELLED' | 'EXPIRED';

export interface PendingChannelActionRecord {
  id: string;
  platform: string;
  channel_id: string | null;
  group_id: string | null;
  external_chat_id: string | null;
  agent_id: string | null;
  requester_external_id: string | null;
  kind: PendingChannelActionKind;
  task_prompt: string;
  candidate_project_ids: string[];
  selected_project_id: string | null;
  attention_item_id: string | null;
  quote_token: string | null;
  status: PendingChannelActionStatus;
  resolved_by: string | null;
  expires_at: string;
  created_at: string;
  resolved_at: string | null;
}

export interface ListPendingChannelActionsResponse {
  actions: PendingChannelActionRecord[];
}

export interface ResolvePendingChannelActionRequest {
  decision: 'approve' | 'reject';
  selected_project_id?: string;
}

export interface ResolvePendingChannelActionResponse {
  action: PendingChannelActionRecord;
  thread_id?: string | null;
}

/* ---------------------------------------------------------------------------------------------- */
/* Phase 3: Native Recursive Self-Improvement (RSI) Evolution Engine                              */
/* ---------------------------------------------------------------------------------------------- */

export type RsiMetricDirection = 'MAXIMIZE' | 'MINIMIZE';

export type RsiGoalStatus =
  | 'ACTIVE'
  | 'PAUSED'
  | 'TARGET_REACHED'
  | 'PLATEAU_ESCALATED'
  | 'BUDGET_EXHAUSTED'
  | 'COMPLETED'
  | 'FAILED';

export type RsiCandidateStrategy = 'EXPLOIT' | 'EXPLORE' | 'META_UPGRADE';

export type RsiCandidateStatus =
  | 'PENDING'
  | 'RUNNING'
  | 'EVALUATING'
  | 'KEPT'
  | 'DISCARDED'
  | 'FAILED'
  | 'BLOCKED_TCB_VIOLATION'
  | 'PROMOTED';

export type RsiMetaUpgradeKind =
  | 'WIKI_EXPERIMENT_LESSON'
  | 'SKILL_UPDATE'
  | 'PLAYBOOK_UPDATE'
  | 'ROUTING_PRIOR'
  | 'CORE_PR_PROPOSAL';

export type RsiMetaUpgradeStatus =
  | 'PROPOSED'
  | 'VALIDATED'
  | 'PROMOTED'
  | 'REJECTED'
  | 'AWAITING_HUMAN';

export interface RsiGoalDto {
  id: string;
  mission_id: string;
  agent_id: string;
  repo_path: string;
  base_commit_sha?: string | null;
  objective_md: string;
  metric_name: string;
  metric_direction: RsiMetricDirection;
  target_score: number | null;
  evaluator_command: string;
  evaluator_paths: string[];
  evaluator_hashes: Record<string, string>;
  frozen_tcb_paths: string[];
  hard_invariants: string[];
  max_generations: number;
  parallel_candidates: number;
  plateau_patience: number;
  max_budget_usd: number;
  spent_budget_usd: number;
  meta_loop_interval: number;
  autopilot_enabled?: boolean;
  holdout_evaluator_command?: string | null;
  preferred_provider?: string | null;
  preferred_model?: string | null;
  status: RsiGoalStatus;
  best_candidate_id: string | null;
  best_score: number | null;
  current_generation: number;
  stagnant_generations: number;
  created_at: string;
  updated_at: string;
}

export interface RsiCandidateDto {
  id: string;
  goal_id: string;
  generation: number;
  parent_candidate_id: string | null;
  strategy: RsiCandidateStrategy;
  hypothesis: string;
  provider: string | null;
  model: string | null;
  delegated_task_id: string | null;
  worktree_branch: string | null;
  commit_sha: string | null;
  diff_checkpoint_ref: string | null;
  promoted_branch?: string | null;
  promoted_commit_sha?: string | null;
  holdout_score?: number | null;
  metric_score: number | null;
  invariants_passed: boolean;
  tcb_intact: boolean;
  tcb_violation_detail: string | null;
  verifier_evidence: unknown | null;
  status: RsiCandidateStatus;
  lesson_md: string | null;
  cost_usd: number;
  created_at: string;
  completed_at: string | null;
}

export interface RsiMetaUpgradeDto {
  id: string;
  goal_id: string;
  generation: number;
  upgrade_kind: RsiMetaUpgradeKind;
  target_ref: string;
  summary: string;
  payload: unknown;
  holdout_baseline_score: number | null;
  holdout_candidate_score: number | null;
  status: RsiMetaUpgradeStatus;
  attention_item_id: string | null;
  created_at: string;
  updated_at: string;
}

export interface RsiProviderEfficiencyStatDto {
  provider: string;
  model: string;
  total_candidates: number;
  kept_count: number;
  discarded_count: number;
  failed_count: number;
  blocked_tcb_count: number;
  kept_rate: number;
  mean_score_delta: number | null;
  total_cost_usd: number;
  mean_cost_usd: number;
}

export interface RsiParentSelectionSlotDto {
  slot_index: number;
  strategy: RsiCandidateStrategy;
  parent_candidate_id: string | null;
  rationale: string;
}

export interface RsiParentSelectionPlanDto {
  next_generation: number;
  should_stop: boolean;
  stop_reason: string | null;
  slots: RsiParentSelectionSlotDto[];
}

export interface RsiArchiveSnapshotDto {
  goal: RsiGoalDto;
  candidates: RsiCandidateDto[];
  meta_upgrades: RsiMetaUpgradeDto[];
  provider_stats: RsiProviderEfficiencyStatDto[];
  next_plan: RsiParentSelectionPlanDto;
}

export interface CreateRsiGoalRequest {
  repo_path: string;
  title?: string;
  objective_md: string;
  metric_name: string;
  metric_direction: RsiMetricDirection;
  target_score?: number | null;
  evaluator_command: string;
  evaluator_paths: string[];
  frozen_tcb_paths?: string[];
  hard_invariants?: string[];
  max_generations?: number;
  parallel_candidates?: number;
  plateau_patience?: number;
  max_budget_usd?: number;
  meta_loop_interval?: number;
  autopilot_enabled?: boolean;
  holdout_evaluator_command?: string | null;
  auto_start?: boolean;
}

export interface RegisterRsiCandidateRequest {
  candidate_id?: string;
  generation?: number;
  parent_candidate_id?: string | null;
  strategy?: RsiCandidateStrategy;
  hypothesis: string;
  provider?: string;
  model?: string;
  delegated_task_id?: string;
  worktree_branch?: string;
  commit_sha?: string;
  diff_checkpoint_ref?: string;
}

export interface RsiStepResponseDto {
  goal: RsiGoalDto;
  plan: RsiParentSelectionPlanDto;
  candidates: RsiCandidateDto[];
  attention_item?: AttentionItem | null;
}

export interface RsiAutopilotResponseDto {
  goal: RsiGoalDto;
  stepped?: RsiStepResponseDto | null;
  dispatched: RsiCandidateDto[];
}

export interface RsiEvaluateResponseDto {
  goal: RsiGoalDto;
  candidate: RsiCandidateDto;
  transitioned_goal_status?: RsiGoalStatus | null;
  meta_upgrades_created: RsiMetaUpgradeDto[];
  attention_item?: AttentionItem | null;
  wiki_page_key: string;
  wiki_sync_warning?: string | null;
}

/* ---------------------------------------------------------------------------------------------- */
/* Multi-Machine Linked Environments (Suite 2)                                                     */
/* ---------------------------------------------------------------------------------------------- */

export type LinkedEnvironmentAccessLevel = 'read-only' | 'approval-required' | 'task-delegate' | 'full-access';

export interface SelfEnvironmentInfoDto {
  environment_id: string;
  host_label: string;
  os: string;
  arch: string;
  version: string;
  sandbox_tier: string;
  ready_provider_count: number;
  provider_ids: string[];
  signing_public_key: string;
  noise_public_key: string;
  key_fingerprint: string;
}

export interface LinkedEnvironmentCapabilitiesDto {
  os?: string;
  arch?: string;
  version?: string;
  host_label?: string;
  sandbox_tier?: string;
  ready_provider_count?: number;
  provider_ids?: string[];
  provider_count?: number;
}

export interface LinkedEnvironmentSummaryDto {
  id: string;
  direction: 'outgoing' | 'incoming';
  local_environment_id: string;
  remote_environment_id: string;
  remote_label: string;
  access_level: LinkedEnvironmentAccessLevel;
  status: 'pending' | 'active' | 'expired' | 'revoked';
  base_url: string | null;
  routes: string[];
  capabilities: LinkedEnvironmentCapabilitiesDto;
  last_reached_at: string | null;
  last_probed_at: string | null;
  last_error: string | null;
  expires_at: string | null;
  revoked_at: string | null;
  has_auth_token: boolean;
  remote_key_fingerprint: string;
  created_at: string;
  updated_at: string;
}

export interface LinkRemoteEnvironmentRequest {
  label: string;
  base_url: string;
  access_level: LinkedEnvironmentAccessLevel;
  auth_token: string;
  expires_in_days?: number;
}

export interface RemoteAttentionItemDto extends AttentionItem {
  environment_id: string;
  remote_environment_id: string;
  environment_label: string;
}

export interface UnifiedAttentionWarningDto {
  environment_id: string;
  environment_label: string;
  error: string;
}

export interface UnifiedAttentionResponseDto {
  local: AttentionItem[];
  remote: RemoteAttentionItemDto[];
  warnings: UnifiedAttentionWarningDto[];
}
