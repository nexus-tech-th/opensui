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

export type ExecutionRole = 'ORCHESTRATOR' | 'SPECIALIST';
export type AccessPolicy = 'WORKSPACE_ONLY' | 'ASK_FIRST' | 'AUTONOMOUS_PR' | 'FULL_AUTO_MERGE';
export type BusyMessageMode = 'QUEUE' | 'STEER';

export type DropletShape =
  | 'classic_tear'
  | 'chubby_mochi'
  | 'aqua_jellyfish'
  | 'rain_spirit'
  | 'sui_dragon_chibi';

export type DropletMaterial = 'aqua_glass' | 'jelly_slime' | 'plush_felt' | 'cyber_mercury';

export type RestingExpression =
  | 'cheerful'
  | 'attentive'
  | 'curious'
  | 'proud'
  | 'calm_zen'
  | 'excited'
  | 'shy'
  | 'cool';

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
export type QueueMode = 'QUEUE' | 'STEER' | 'RESTART';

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
  work_state: WorkState;
  summary: string | null;
  output_json: unknown | null;
  delivered_at: string | null;
  created_at: string;
  updated_at: string;
}

export type AttentionKind = 'DIFF_APPROVAL' | 'ARCHITECTURE_QUESTION' | 'SECRET_REQUEST' | 'BUILD_BLOCKER';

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

export type SandboxTier = 'Tier0LocalTrusted' | 'Tier1OsSandbox' | 'Tier2RootlessContainer' | 'Tier3MicroVm';

export interface ProviderCapability {
  id?: string;
  provider?: string;
  display_name?: string;
  models?: string[];
  available?: boolean;
  [key: string]: unknown;
}
