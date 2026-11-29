import type {
  AccessPolicy,
  Agent,
  AttentionItem,
  ConnectDeviceDto,
  CreateAgentRequest,
  ConnectPairCompleteRequest,
  ConnectPairCompleteResponse,
  ConnectPairingSessionDto,
  ContextPackRequest,
  ContextPackResultDto,
  CreateMissionRequest,
  CreatePlaybookRequest,
  CreateProjectRequest,
  DelegatedTask,
  ExternalChatGroupRecord,
  ExternalChatMessageRecord,
  ForgePrGuideDto,
  ForgePrSummaryDto,
  KnowledgeDirectiveDto,
  KnowledgeScanResultDto,
  LineChannelRecord,
  MissionSummaryDto,
  PlaybookSummaryDto,
  PendingChannelActionRecord,
  ProjectAgentAssignment,
  ProjectSummary,
  ProviderCapability,
  QuotaCostsResponse,
  QuotaLimitsResponse,
  RouterDecisionDto,
  RouterRouteRequest,
  SandboxCapabilitiesDto,
  SuiDropletConfig,
  Thread,
  ThreadMessage,
} from '../types/protocol';
import { crockfordBase32Code, isoNow, uid } from './utils';
import { groupPairingCode, PAIRING_CODE_LENGTH } from './wire';

function minutesAgo(minutes: number): string {
  return new Date(Date.now() - minutes * 60_000).toISOString();
}

function secondsAgo(seconds: number): string {
  return new Date(Date.now() - seconds * 1000).toISOString();
}

function minutesFromNow(minutes: number): string {
  return new Date(Date.now() + minutes * 60_000).toISOString();
}

/** A new droplet is pure water and two eyes. Props and particles are opt-in from the Studio. */
export const defaultDroplet: SuiDropletConfig = {
  shape: 'classic_tear',
  material: 'aqua_glass',
  primary_color: '#46B8FA',
  core_glow_color: '#BFF3FF',
  accent_color: '#1D8FE8',
  particles: 'none',
  resting_expression: 'cheerful',
  headgear: 'none',
  eyewear: 'none',
};

function policy(access: AccessPolicy = 'ASK_FIRST') {
  return {
    max_concurrent_children: 4,
    allowed_providers: ['claude-code', 'codex', 'gemini', 'opencode', 'mock'],
    permission_ceiling: access,
    enforce_cross_provider_review: true,
  };
}

function makeAgent(input: {
  id: string;
  name: string;
  role: string;
  executionRole?: Agent['execution_role'];
  status: Agent['status'];
  config: Partial<SuiDropletConfig>;
  provider: string;
  model: string;
  access?: AccessPolicy;
  instructions: string;
}): Agent {
  const now = isoNow();
  return {
    id: input.id,
    name: input.name,
    role_title: input.role,
    execution_role: input.executionRole ?? 'SPECIALIST',
    workspace_path: `/workspace/opensui/${input.name.toLowerCase()}`,
    standing_instructions: input.instructions,
    status: input.status,
    droplet_config: { ...defaultDroplet, ...input.config },
    primary_provider: input.provider,
    primary_model: input.model,
    reasoning_effort: 'high',
    backup_models: [
      { provider: 'codex', model: 'gpt-5-codex', reasoning_effort: 'high' },
      { provider: 'gemini', model: 'gemini-2.5-pro', reasoning_effort: 'medium' },
    ],
    delegation_policy: policy(input.access ?? 'ASK_FIRST'),
    access_policy: input.access ?? 'ASK_FIRST',
    busy_message_mode: 'QUEUE',
    handoff_token_cap: 16_000,
    auto_compact_threshold_pct: 75,
    hidden_at: null,
    created_at: minutesAgo(4320),
    updated_at: now,
  };
}

function makeThread(input: {
  id: string;
  agentId: string;
  title: string;
  parent?: string | null;
  relationship?: Thread['relationship_to_parent'];
  workState?: Thread['work_state'];
  provider: string;
  model: string;
  used: number;
  limit?: number;
  branch?: string | null;
}): Thread {
  const now = isoNow();
  return {
    id: input.id,
    agent_id: input.agentId,
    project_id: 'proj_parity',
    parent_thread_id: input.parent ?? null,
    relationship_to_parent: input.relationship ?? 'root',
    title: input.title,
    work_state: input.workState ?? 'idle',
    runtime_instructions_profile: input.relationship === 'subagent' ? 'worker' : 'orchestrator',
    permission_ceiling: 'AUTONOMOUS_PR',
    provider: input.provider,
    model: input.model,
    reasoning_effort: 'high',
    provider_session_id: `sess_${input.id}`,
    session_epoch: 3,
    repo_path: '/workspace/opensui-mobile',
    worktree_path: input.branch ? `/workspace/worktrees/${input.branch}` : '/workspace/opensui-mobile',
    worktree_branch: input.branch ?? null,
    context_tokens_used: input.used,
    context_tokens_limit: input.limit ?? 200_000,
    last_user_activity_at: minutesAgo(9),
    last_turn_activity_at: minutesAgo(2),
    last_background_wakeup_at: minutesAgo(4),
    rate_limit_reset_at: null,
    settled_at: null,
    created_at: minutesAgo(140),
    updated_at: now,
  };
}

function msg(input: {
  id: string;
  threadId: string;
  seq: number;
  role: ThreadMessage['role'];
  createdBy?: ThreadMessage['created_by'];
  content: string;
  metadata?: unknown;
  createdAt?: string;
}): ThreadMessage {
  return {
    id: input.id,
    thread_id: input.threadId,
    seq: input.seq,
    session_epoch: 3,
    role: input.role,
    created_by: input.createdBy ?? (input.role === 'user' ? 'user' : 'agent'),
    content: input.content,
    metadata: input.metadata ?? {},
    created_at: input.createdAt ?? minutesAgo(Math.max(1, 30 - input.seq)),
  };
}

export function createDemoMissions(): MissionSummaryDto[] {
  return [
    {
      id: 'mission_parity',
      title: 'iOS ➔ Android Parity Matrix',
      mode: 'PARITY_SYNC',
      status: 'EXECUTING',
      progress_pct: 58,
      active_items: 12,
      completed_items: 27,
      blocked_items: 1,
      updated_at: minutesAgo(2),
    },
    {
      id: 'mission_openSUI_wave2',
      title: 'OpenSUI Wave 2 Control Plane',
      mode: 'GREENFIELD_BUILD',
      status: 'VERIFYING',
      progress_pct: 74,
      active_items: 5,
      completed_items: 18,
      blocked_items: 0,
      updated_at: minutesAgo(6),
    },
    {
      id: 'mission_quiet_watch',
      title: 'Quiet Repository Watchtower',
      mode: 'PR_WATCH',
      status: 'WATCHING',
      progress_pct: 91,
      active_items: 2,
      completed_items: 44,
      blocked_items: 0,
      updated_at: minutesAgo(11),
    },
  ];
}

export function createOfflineMission(input: CreateMissionRequest): MissionSummaryDto {
  return {
    id: uid('mission'),
    title: input.title,
    mode: input.mode,
    status: 'ACTIVE',
    progress_pct: 0,
    active_items: 0,
    completed_items: 0,
    blocked_items: 0,
    updated_at: isoNow(),
  };
}

export function createDemoPlaybooks(): PlaybookSummaryDto[] {
  return [
    {
      id: 'playbook_parity_sync',
      slug: 'cross-platform-parity-sync',
      title: 'Cross-Platform Parity Sync',
      description: 'Bottom-up layer ordering, file-pair ledger, parallel worktree fan-out, verification evidence, and human approval gate.',
      node_count: 6,
      is_valid: true,
      updated_at: minutesAgo(18),
    },
    {
      id: 'playbook_ci_healer',
      slug: 'ci-auto-healer',
      title: 'CI Auto-Healer',
      description: 'Watch checks, reproduce failures in a sandbox, bound retries, and escalate with evidence instead of looping forever.',
      node_count: 5,
      is_valid: true,
      updated_at: minutesAgo(31),
    },
    {
      id: 'playbook_dreaming',
      slug: 'memory-dreaming',
      title: 'Memory Dreaming & Dedupe',
      description: 'Nightly cognition maintenance that consolidates lessons into reviewable Git-backed memory commits.',
      node_count: 4,
      is_valid: false,
      updated_at: minutesAgo(52),
    },
  ];
}

export function createOfflinePlaybook(input: CreatePlaybookRequest): PlaybookSummaryDto {
  return {
    id: uid('playbook'),
    slug: input.slug,
    title: input.title,
    description: input.markdown.split('\n').find((line) => line.trim().length > 0)?.replace(/^#+\s*/, '').slice(0, 140) ?? 'Custom OpenSUI playbook',
    node_count: Math.max(1, (input.markdown.match(/"kind"\s*:/g) ?? input.markdown.match(/^##?\s+/gm) ?? []).length),
    // The demo only checks that a PIR block exists; the daemon runs the real validator.
    is_valid: /```(json opensui-pir|opensui-pir|json)\s*\n/.test(input.markdown),
    updated_at: isoNow(),
  };
}

export function createDemoQuotaLimits(): QuotaLimitsResponse {
  return {
    global_human_reserve_pct: 20,
    providers: [
      {
        provider_id: 'claude-code',
        account_id: 'claude-code:demo',
        label: 'Claude',
        account_email: 'you@example.com',
        used_pct: 64,
        remaining_pct: 36,
        human_reserve_pct: 20,
        burn_rate_pct_per_hour: 6.5,
        reset_at: minutesFromNow(118),
        status: 'on pace',
        active_model: 'Claude Sonnet 4.5',
      },
      {
        provider_id: 'codex',
        account_id: 'codex:demo',
        label: 'Codex',
        account_email: 'workspace-pool@example.com',
        used_pct: 48,
        remaining_pct: 52,
        human_reserve_pct: 20,
        burn_rate_pct_per_hour: 3.2,
        reset_at: minutesFromNow(264),
        status: 'comfortable',
        active_model: 'GPT-5 Codex',
      },
      {
        provider_id: 'gemini',
        account_id: 'gemini:demo',
        label: 'Gemini',
        account_email: null,
        used_pct: 37,
        remaining_pct: 63,
        human_reserve_pct: 20,
        burn_rate_pct_per_hour: 1.4,
        reset_at: minutesFromNow(421),
        status: 'comfortable',
        active_model: 'Gemini 2.5 Pro',
      },
      {
        provider_id: 'opencode',
        account_id: 'opencode:demo',
        label: 'OpenCode',
        account_email: 'byo-subscription@example.com',
        used_pct: 73,
        remaining_pct: 27,
        human_reserve_pct: 20,
        burn_rate_pct_per_hour: 8.8,
        reset_at: minutesFromNow(88),
        status: 'near autonomous ceiling',
        active_model: 'OpenCode Sonnet',
      },
      {
        provider_id: 'local-gpu',
        account_id: 'local-gpu:demo',
        label: 'Local GPU',
        account_email: null,
        used_pct: 22,
        remaining_pct: 78,
        human_reserve_pct: 20,
        burn_rate_pct_per_hour: 0.7,
        reset_at: null,
        status: 'always on',
        active_model: 'Qwen3 Coder 32B',
      },
    ],
  };
}

export function createDemoQuotaCosts(): QuotaCostsResponse {
  return {
    total_usd_today: 3.13,
    total_usd_month: 42.87,
    by_provider: [
      { provider_id: 'claude-code', input_tokens: 212_400, output_tokens: 41_800, cached_tokens: 96_200, cost_usd: 1.84 },
      { provider_id: 'codex', input_tokens: 98_500, output_tokens: 18_900, cached_tokens: 37_100, cost_usd: 0.37 },
      { provider_id: 'gemini', input_tokens: 142_000, output_tokens: 27_400, cached_tokens: 22_600, cost_usd: 0.92 },
      { provider_id: 'local-gpu', input_tokens: 88_000, output_tokens: 19_500, cached_tokens: 0, cost_usd: 0 },
    ],
  };
}

export function createDemoRouteDecision(input: RouterRouteRequest): RouterDecisionDto {
  const reasoning = Boolean(input.require_reasoning) || /review|architecture|reason/i.test(input.task_kind);
  const large = (input.prompt_tokens ?? 0) > 80_000;
  const provider = reasoning ? 'claude-code' : large ? 'gemini' : /verify|test|implement|code/i.test(input.task_kind) ? 'codex' : 'local-gpu';
  const model =
    provider === 'claude-code'
      ? 'Claude Sonnet 4.5'
      : provider === 'gemini'
        ? 'Gemini 2.5 Pro'
        : provider === 'codex'
          ? 'GPT-5 Codex'
          : 'Qwen3 Coder 32B';
  return {
    provider_id: provider,
    model_id: model,
    reason: reasoning
      ? 'Reasoning-sensitive work stays on the strongest interactive model while preserving the human reserve.'
      : large
        ? 'Large context fits Gemini best right now; cheaper local and Codex fallbacks remain available.'
        : 'Implementation and verification fit the current Codex quota window at the lowest expected cost.',
    fallback_chain: provider === 'codex' ? ['claude-code', 'gemini', 'local-gpu'] : ['codex', 'gemini', 'local-gpu'],
    reserved_human_headroom_pct: 20,
  };
}

export function createDemoKnowledgeDirectives(): KnowledgeDirectiveDto[] {
  return [
    { id: 'directive_agents', name: 'AGENTS.md Covenant', scope: 'repo', path: 'AGENTS.md', token_estimate: 2_800, status: 'active' },
    { id: 'directive_spec', name: 'Master Spec v3.0', scope: 'repo', path: 'docs/SPEC.md', token_estimate: 18_400, status: 'indexed' },
    { id: 'directive_ui', name: 'UI Addendum', scope: 'repo', path: 'docs/UI_ADDENDUM.md', token_estimate: 5_900, status: 'indexed' },
    { id: 'directive_memory', name: 'Personal Memory Drive', scope: 'user', path: '~/.opensui/cognition/MEMORY.md', token_estimate: 1_700, status: 'fresh' },
  ];
}

export function createDemoKnowledgeScanResult(repoPath: string): KnowledgeScanResultDto {
  return {
    scanned: repoPath.includes('opensui') ? 148 : 32,
    directives: 4,
    conflicts: repoPath.includes('conflict') ? 1 : 0,
  };
}

export function createDemoContextPack(input: ContextPackRequest): ContextPackResultDto {
  const budget = input.token_budget ?? 8_000;
  return {
    total_tokens: Math.min(budget, 4_860),
    citations: [
      { path: 'docs/SPEC.md', symbol: 'Mission State Machine', score: 0.94 },
      { path: 'apps/web-ui/src/state/workspace.tsx', symbol: 'WorkspaceProvider', score: 0.91 },
      { path: 'apps/web-ui/src/lib/api.ts', symbol: 'api', score: 0.89 },
    ],
    summary_markdown: [
      '## Demo context pack',
      '',
      `Query: **${input.query}** in \`${input.repo_path}\`.`,
      '',
      '### Read these first',
      '- `docs/SPEC.md` — mission state machine',
      '- `apps/web-ui/src/state/workspace.tsx` — live and demo wiring',
      '',
      '### Verify with',
      '```bash',
      'pnpm exec tsc --noEmit && pnpm test',
      '```',
    ].join('\n'),
  };
}

export function createDemoForgePrs(): ForgePrSummaryDto[] {
  return [
    {
      id: 'pr_login_parity',
      number: 42,
      repo: 'opensui/mobile-parity',
      title: 'Port LoginScreen.kt parity slice',
      branch: 'parity/auth-login',
      status: 'open',
      checks_state: 'passing',
      risk_level: 'low',
      estimated_review_seconds: 45,
      url: 'https://github.com/opensui/mobile-parity/pull/42',
    },
    {
      id: 'pr_ci_healer',
      number: 43,
      repo: 'opensui/mobile-parity',
      title: 'Stabilize Android CI Gradle wrapper',
      branch: 'fix/android-ci',
      status: 'open',
      checks_state: 'failing',
      risk_level: 'medium',
      estimated_review_seconds: 60,
      url: 'https://github.com/opensui/mobile-parity/pull/43',
    },
  ];
}

export function createDemoForgePrGuide(prId: string): ForgePrGuideDto {
  const risky = prId.includes('ci');
  return {
    pr_id: prId,
    summary: risky
      ? 'CI wrapper stabilization with one meaningful supply-chain checkpoint to verify before approval.'
      : 'Login parity slice is small, evidence-backed, and shaped for a fast mobile review.',
    risk_level: risky ? 'medium' : 'low',
    estimated_review_seconds: risky ? 60 : 45,
    walkthrough_steps: [
      {
        order: 1,
        title: risky ? 'Confirm wrapper provenance' : 'Scan the auth state reducer',
        file_path: risky ? 'gradle/wrapper/gradle-wrapper.properties' : 'feature/auth/LoginViewModel.kt',
        explanation: risky
          ? 'Check the distribution URL and checksum first; this is the only supply-chain-sensitive line in the diff.'
          : 'Verify loading, error, biometric-success, and fallback states mirror the iOS source instead of dropping edge cases.',
        risk_note: risky ? 'Never approve a wrapper checksum change without provenance evidence.' : null,
      },
      {
        order: 2,
        title: 'Read the behavioral diff hotspot',
        file_path: risky ? '.github/workflows/android-ci.yml' : 'feature/auth/LoginScreen.kt',
        explanation: risky
          ? 'Confirm the CI change only pins the toolchain and does not widen secret or write permissions.'
          : 'The UI wiring should preserve error recovery and accessibility labels; most visual lines are mechanical parity mapping.',
      },
      {
        order: 3,
        title: 'Check evidence, then decide',
        file_path: risky ? 'artifacts/ci/verification.md' : 'artifacts/auth/login-parity.md',
        explanation: risky
          ? 'A clean-sandbox reproduction and bounded retry receipt are attached; no infinite self-healing loop ran.'
          : '42/42 unit tests, lint, screen recording, and hidden rollback checkpoint are attached. Approve if the hotspot looks right.',
      },
    ],
  };
}

export function createDemoSandboxCapabilities(): SandboxCapabilitiesDto {
  return {
    active_tier: 'tier1',
    bwrap_available: true,
    container_runtime: null,
    tiers: [
      { tier: 'tier0', available: true, label: 'Tier 0 · trusted local process' },
      { tier: 'tier1', available: true, label: 'Tier 1 · Linux bubblewrap OS sandbox' },
      { tier: 'tier2', available: false, label: 'Tier 2 · rootless container' },
    ],
  };
}

export function createDemoConnectDevices(): ConnectDeviceDto[] {
  return [
    {
      device_id: 'device_iphone_sui',
      name: 'My Companion Phone',
      platform: 'ios',
      access_level: 'approve-and-review',
      fingerprint: 'SAS 7F4A-9C2E-31D8',
      last_seen_at: minutesAgo(1),
      revoked: false,
    },
    {
      device_id: 'device_macbook_air',
      name: 'MacBook Air',
      platform: 'macos',
      access_level: 'full-control-plane',
      fingerprint: 'SAS B91E-04AF-D776',
      last_seen_at: minutesAgo(18),
      revoked: false,
    },
    {
      device_id: 'device_old_ipad',
      name: 'Old iPad',
      platform: 'ipados',
      access_level: 'read-only',
      fingerprint: 'SAS 44C0-AA19-0E62',
      last_seen_at: minutesAgo(4320),
      revoked: true,
    },
  ];
}

export function createDemoPairingSession(deviceName = 'Companion device'): ConnectPairingSessionDto {
  const sessionId = uid('pair');
  const raw = crockfordBase32Code(PAIRING_CODE_LENGTH);
  return {
    session_id: sessionId,
    // A demo offer carries no key material; real offers do, which is why this is never shown as text.
    qr_uri: `opensui://pair?demo=1&session=${encodeURIComponent(sessionId)}&name=${encodeURIComponent(deviceName)}`,
    short_code: groupPairingCode(raw),
    sas_fingerprint: '',
    sas_verified: false,
    expires_at: minutesFromNow(5),
  };
}

export function createDemoPairingCompletion(request: ConnectPairCompleteRequest): ConnectPairCompleteResponse {
  const sas = groupPairingCode(crockfordBase32Code(PAIRING_CODE_LENGTH));
  return {
    device: {
      device_id: uid('device'),
      name: request.device_name?.trim() || 'My Companion Phone',
      platform: request.platform ?? 'ios',
      access_level: 'task-delegate',
      fingerprint: `DEMO ${sas}`,
      last_seen_at: isoNow(),
      revoked: false,
    },
    sas_fingerprint: sas,
    verified: true,
  };
}

export function createDemoProviderCapabilities(): ProviderCapability[] {
  const provider = (provider_id: string, display_name: string, models: string[], binary_available = true): ProviderCapability => ({
    provider_id,
    display_name,
    binary_available,
    models,
    supports_mcp: provider_id !== 'local',
    supports_resume: provider_id === 'claude-code',
  });
  return [
    provider('claude-code', 'Claude Code', ['claude-sonnet-5-5', 'claude-opus-5-5']),
    provider('codex', 'Codex', ['gpt-5-codex']),
    provider('gemini', 'Gemini CLI', ['gemini-2.5-pro']),
    provider('opencode', 'OpenCode', ['opencode-default']),
    provider('local', 'Local (OpenAI-compatible)', ['qwen3-coder-32b'], false),
  ];
}

export interface DemoFolder {
  id: string;
  name: string;
  agentIds: string[];
  children: DemoFolder[];
}

/** Sample folder layout for the demo workspace only. Live mode derives folders from real paths. */
export const demoFolderTree: DemoFolder[] = [
  {
    id: 'mobile-team',
    name: 'Mobile Parity Team',
    agentIds: [],
    children: [
      {
        id: 'ios-android-sync',
        name: '# ios-android-sync',
        agentIds: ['agent_kori'],
        children: [
          { id: 'device-evidence', name: '# device-evidence', agentIds: ['agent_mizu'], children: [] },
          { id: 'ios-watchtower', name: '# ios-watchtower', agentIds: ['agent_aqua'], children: [] },
        ],
      },
    ],
  },
  {
    id: 'backend-team',
    name: 'Backend Team',
    agentIds: [],
    children: [
      { id: 'control-plane', name: '# control-plane', agentIds: ['agent_sora'], children: [] },
    ],
  },
];

export const demoPinnedAgentIds = ['agent_kori', 'agent_sora'];

export interface DemoWorkspace {
  providers: ProviderCapability[];
  agents: Agent[];
  threads: Thread[];
  messagesByThread: Record<string, ThreadMessage[]>;
  delegationsByThread: Record<string, DelegatedTask[]>;
  attention: AttentionItem[];
  missions: MissionSummaryDto[];
  playbooks: PlaybookSummaryDto[];
  quotaLimits: QuotaLimitsResponse;
  quotaCosts: QuotaCostsResponse;
  knowledgeDirectives: KnowledgeDirectiveDto[];
  forgePrs: ForgePrSummaryDto[];
  sandboxCapabilities: SandboxCapabilitiesDto;
  connectDevices: ConnectDeviceDto[];
}

export function createDemoWorkspace(): DemoWorkspace {
  const agents: Agent[] = [
    makeAgent({
      id: 'agent_kori',
      name: 'Kori',
      role: 'Android Parity Lead',
      executionRole: 'ORCHESTRATOR',
      status: 'WAITING_FOR_CHILDREN',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      access: 'AUTONOMOUS_PR',
      instructions: 'Own the iOS → Android parity mission. Verify before asking the human.',
      config: {
        shape: 'classic_tear',
        material: 'aqua_glass',
        primary_color: '#3fb2f9',
        core_glow_color: '#c4f4ff',
        accent_color: '#1785e6',
        resting_expression: 'cheerful',
      },
    }),
    makeAgent({
      id: 'agent_mizu',
      name: 'Mizu',
      role: 'Verification Rainkeeper',
      status: 'VERIFYING',
      provider: 'codex',
      model: 'GPT-5 Codex',
      instructions: 'Run builds, tests, browser and device evidence. Never trust claims without artifacts.',
      config: {
        shape: 'chubby_mochi',
        material: 'jelly_slime',
        primary_color: '#34d3a6',
        core_glow_color: '#ccfbea',
        accent_color: '#0f9f77',
        resting_expression: 'attentive',
      },
    }),
    makeAgent({
      id: 'agent_aqua',
      name: 'Aqua',
      role: 'iOS Source Watcher',
      status: 'ROUTINE_CHECKING',
      provider: 'gemini',
      model: 'Gemini 2.5 Pro',
      instructions: 'Watch iOS source diffs quietly and produce tiny delta sync tickets only when SHA changes.',
      config: {
        shape: 'rain_spirit',
        material: 'plush_felt',
        primary_color: '#a996fb',
        core_glow_color: '#ede9fe',
        accent_color: '#7c66ea',
        resting_expression: 'calm_zen',
      },
    }),
    makeAgent({
      id: 'agent_sora',
      name: 'Sora',
      role: 'Cross-Model PR Reviewer',
      status: 'NEEDS_REVIEW',
      provider: 'opencode',
      model: 'OpenCode Sonnet',
      instructions: 'Perform fresh adversarial review, summarize risks honestly, and prepare mobile review guides.',
      config: {
        shape: 'chubby_mochi',
        material: 'cyber_mercury',
        primary_color: '#f58cc0',
        core_glow_color: '#ffe3f0',
        accent_color: '#9b7bff',
        resting_expression: 'cool',
      },
    }),
  ];

  const threads: Thread[] = [
    makeThread({
      id: 'thr_kori_main',
      agentId: 'agent_kori',
      title: 'Main Chat',
      workState: 'waiting_for_children',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      used: 68_420,
    }),
    makeThread({
      id: 'thr_kori_auth',
      agentId: 'agent_kori',
      title: 'Port Auth #1',
      parent: 'thr_kori_main',
      relationship: 'fork',
      workState: 'working',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      used: 22_810,
      branch: 'parity/auth-login',
    }),
    makeThread({
      id: 'thr_kori_ci',
      agentId: 'agent_kori',
      title: 'Fix CI',
      parent: 'thr_kori_main',
      relationship: 'fork',
      workState: 'rate_limit_waiting',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      used: 15_320,
      branch: 'fix/android-ci',
    }),
    makeThread({
      id: 'thr_mizu_main',
      agentId: 'agent_mizu',
      title: 'Main Chat',
      workState: 'working',
      provider: 'codex',
      model: 'GPT-5 Codex',
      used: 41_222,
    }),
    makeThread({
      id: 'thr_aqua_main',
      agentId: 'agent_aqua',
      title: 'Main Chat',
      workState: 'idle',
      provider: 'gemini',
      model: 'Gemini 2.5 Pro',
      used: 11_840,
    }),
    makeThread({
      id: 'thr_sora_main',
      agentId: 'agent_sora',
      title: 'Main Chat',
      workState: 'result_available',
      provider: 'opencode',
      model: 'OpenCode Sonnet',
      used: 56_702,
    }),
  ];

  const messagesByThread: Record<string, ThreadMessage[]> = {
    thr_kori_main: [
      msg({
        id: 'msg_kori_1',
        threadId: 'thr_kori_main',
        seq: 1,
        role: 'user',
        content: 'Kori, please keep the iOS ➔ Android parity mission moving and only tap me when evidence is ready.',
      }),
      msg({
        id: 'msg_kori_2',
        threadId: 'thr_kori_main',
        seq: 2,
        role: 'assistant',
        content:
          'Absolutely — I split the remaining parity work into safe parallel worktrees. @Mizu is validating Gradle evidence while two child droplets review the auth port.',
        metadata: { mentions: ['agent_mizu'] },
      }),
      msg({
        id: 'msg_kori_3',
        threadId: 'thr_kori_main',
        seq: 3,
        role: 'tool_summary',
        createdBy: 'system',
        content: 'Gradle testDebugUnitTest passed 42/42. Browser smoke evidence attached. No raw secrets entered the transcript.',
      }),
      msg({
        id: 'msg_kori_4',
        threadId: 'thr_kori_main',
        seq: 4,
        role: 'assistant',
        content: '`LoginScreen.kt` port is ready for a **60-second human review**. Diff: +210/-12 across 4 files, with hidden checkpoint `refs/opensui/checkpoints/thr_kori_main/18`.',
        metadata: {
          ui_card: 'review_guide',
          pr_id: 'pr_login_parity',
          title: 'พอร์ตหน้า LoginScreen.kt เสร็จแล้ว',
          additions: 210,
          deletions: 12,
          files: 4,
          verdict: 'Verified by Mizu + fresh Sora review',
          evidence: ['Demo fixture: Gradle testDebugUnitTest 42/42', 'Demo fixture: hidden checkpoint recorded'],
        },
        createdAt: minutesAgo(2),
      }),
    ],
    thr_kori_auth: [
      msg({
        id: 'msg_auth_1',
        threadId: 'thr_kori_auth',
        seq: 1,
        role: 'system',
        createdBy: 'system',
        content: 'Side thread branched from Main Chat at message 2. Target lock: feature/auth/**.',
      }),
      msg({
        id: 'msg_auth_2',
        threadId: 'thr_kori_auth',
        seq: 2,
        role: 'assistant',
        content: 'Porting `Features/Auth/LoginView.swift` into idiomatic Kotlin while preserving loading, error, and biometric states.',
      }),
    ],
    thr_kori_ci: [
      msg({
        id: 'msg_ci_1',
        threadId: 'thr_kori_ci',
        seq: 1,
        role: 'system',
        createdBy: 'system',
        content: 'RATE_LIMIT_WAITING: recovery armed for the next provider window. Background wakeups do not count as user activity.',
      }),
    ],
    thr_mizu_main: [
      msg({
        id: 'msg_mizu_1',
        threadId: 'thr_mizu_main',
        seq: 1,
        role: 'assistant',
        content: 'I am reproducing the Android test matrix in a clean worktree before signing the verification receipt.',
      }),
    ],
    thr_aqua_main: [
      msg({
        id: 'msg_aqua_1',
        threadId: 'thr_aqua_main',
        seq: 1,
        role: 'assistant',
        content: 'iOS source SHA is unchanged since the last sync — zero token burn, quiet routine complete.',
      }),
    ],
    thr_sora_main: [
      msg({
        id: 'msg_sora_1',
        threadId: 'thr_sora_main',
        seq: 1,
        role: 'assistant',
        content: 'Fresh adversarial review complete: one low-risk copy nit, no architectural blockers, evidence bundle is ready.',
      }),
    ],
  };

  const delegationsByThread: Record<string, DelegatedTask[]> = {
    thr_kori_main: [
      {
        id: 'task_codex_review',
        provider: 'codex',
        model: 'gpt-5-codex',
        client_request_id: 'req_auth_review',
        parent_thread_id: 'thr_kori_main',
        child_thread_id: 'thr_child_codex_review',
        role: 'review',
        title: 'Codex fresh adversarial review',
        task_prompt: 'Review the Kotlin auth port for correctness, security, and hidden regressions.',
        isolation: 'worktree',
        target_paths: ['feature/auth/**'],
        verify_command: './gradlew testDebugUnitTest',
        max_retries: 3,
        retry_count: 0,
        output_schema: { type: 'object', required: ['verdict', 'findings'] },
        work_state: 'working',
        summary: null,
        output_json: null,
        delivered_at: null,
        created_at: secondsAgo(18),
        updated_at: isoNow(),
      },
      {
        id: 'task_gemini_research',
        provider: 'gemini',
        model: 'gemini-2.5-pro',
        client_request_id: 'req_biometric_research',
        parent_thread_id: 'thr_kori_main',
        child_thread_id: 'thr_child_gemini_research',
        role: 'research',
        title: 'Gemini biometric parity research',
        task_prompt: 'Compare iOS LocalAuthentication behavior with Android BiometricPrompt edge cases.',
        isolation: 'shared',
        target_paths: [],
        verify_command: null,
        max_retries: 2,
        retry_count: 0,
        output_schema: null,
        work_state: 'waiting_for_children',
        summary: null,
        output_json: null,
        delivered_at: null,
        created_at: minutesAgo(4),
        updated_at: isoNow(),
      },
      {
        id: 'task_claude_impl',
        provider: 'claude-code',
        model: 'claude-sonnet-5-5',
        client_request_id: 'req_login_impl',
        parent_thread_id: 'thr_kori_main',
        child_thread_id: 'thr_child_claude_impl',
        role: 'implementation',
        title: 'Claude LoginScreen implementation',
        task_prompt: 'Implement LoginScreen.kt and ViewModel parity slice in an isolated worktree.',
        isolation: 'worktree',
        target_paths: ['feature/auth/LoginScreen.kt', 'feature/auth/LoginViewModel.kt'],
        verify_command: './gradlew :feature:auth:testDebugUnitTest',
        max_retries: 3,
        retry_count: 1,
        output_schema: null,
        work_state: 'result_available',
        summary: 'Implemented screen, reducer, biometric fallback, and 42 focused tests.',
        output_json: { files_changed: 4, tests_passed: 42 },
        delivered_at: minutesAgo(3),
        created_at: minutesAgo(16),
        updated_at: minutesAgo(3),
      },
    ],
  };

  const attention: AttentionItem[] = [
    {
      id: 'att_pr_review',
      agent_id: 'agent_sora',
      thread_id: 'thr_sora_main',
      delegated_task_id: null,
      kind: 'DIFF_APPROVAL',
      title: 'Approve LoginScreen.kt parity PR?',
      summary: '+210/-12 · 42/42 tests passed · screen recording and hidden checkpoint attached.',
      options: ['Approve & Open PR', 'ดู 60s Review Guide', 'Request Changes'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(2),
    },
    {
      id: 'att_arch_question',
      agent_id: 'agent_kori',
      thread_id: 'thr_kori_main',
      delegated_task_id: null,
      kind: 'ARCHITECTURE_QUESTION',
      title: 'Where should biometric fallback live?',
      summary: 'Kori found two valid placements and needs one product decision before continuing.',
      options: ['Repository layer', 'Feature ViewModel', 'Keep iOS structure'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(7),
    },
    {
      id: 'att_secret',
      agent_id: 'agent_mizu',
      thread_id: 'thr_mizu_main',
      delegated_task_id: null,
      kind: 'SECRET_REQUEST',
      title: 'Browserstack device credential needed',
      summary: 'Mizu needs a brokered secret for one cloud-device verification run. It will never enter chat or SQLite.',
      options: ['Provide once', 'Use existing vault item', 'Skip cloud devices'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(13),
    },
    {
      id: 'att_build_blocker',
      agent_id: 'agent_kori',
      thread_id: 'thr_kori_ci',
      delegated_task_id: null,
      kind: 'BUILD_BLOCKER',
      title: 'Gradle wrapper checksum mismatch',
      summary: 'Self-healing hit max retries. Choose a safe recovery action; dirty worktree has a hidden checkpoint.',
      options: ['Restore checkpoint', 'Retry in Tier 2 sandbox', 'Pause mission'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(22),
    },
    {
      id: 'att_command',
      agent_id: 'agent_mizu',
      thread_id: 'thr_mizu_main',
      delegated_task_id: null,
      kind: 'COMMAND_APPROVAL',
      title: 'Allow the device smoke matrix to run with sudo?',
      summary: [
        'Verification command held pending human approval:',
        '$ sudo udevadm control --reload-rules && ./gradlew :app:connectedDebugAndroidTest',
        'Reasons: privilege escalation',
      ].join('\n'),
      options: ['Approve and run', 'Deny'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(4),
    },
  ];

  return {
    providers: createDemoProviderCapabilities(),
    agents,
    threads,
    messagesByThread,
    delegationsByThread,
    attention,
    missions: createDemoMissions(),
    playbooks: createDemoPlaybooks(),
    quotaLimits: createDemoQuotaLimits(),
    quotaCosts: createDemoQuotaCosts(),
    knowledgeDirectives: createDemoKnowledgeDirectives(),
    forgePrs: createDemoForgePrs(),
    sandboxCapabilities: createDemoSandboxCapabilities(),
    connectDevices: createDemoConnectDevices(),
  };
}

export function createOfflineAgent(request: CreateAgentRequest): Agent {
  const now = isoNow();
  return {
    ...request,
    id: uid('agent'),
    status: 'IDLE',
    hidden_at: null,
    created_at: now,
    updated_at: now,
  };
}

export function createDemoProjects(): ProjectSummary[] {
  return [
    {
      id: 'proj_parity',
      name: 'Mobile Parity',
      slug: 'mobile-parity',
      description: 'Port the iOS app to Android with evidence-backed review loops.',
      repo_path: '/workspace/opensui-mobile',
      default_branch: 'main',
      aliases: ['@parity', 'checkout'],
      tags: ['mobile', 'android'],
      start_confirmation_mode: 'confirm_when_unsure',
      agent_count: 3,
      bound_group_count: 1,
      active_thread_count: 3,
      created_at: minutesAgo(10_080),
      updated_at: minutesAgo(12),
      archived_at: null,
    },
    {
      id: 'proj_ops',
      name: 'LINE Ops Hub',
      slug: 'line-ops-hub',
      description: 'Coordinate owner requests arriving through the shared LINE OA group.',
      repo_path: '/workspace/opensui-ops',
      default_branch: 'main',
      aliases: ['@erp', '@ops'],
      tags: ['line', 'operations'],
      start_confirmation_mode: 'always_confirm',
      agent_count: 2,
      bound_group_count: 1,
      active_thread_count: 1,
      created_at: minutesAgo(8_640),
      updated_at: minutesAgo(24),
      archived_at: null,
    },
  ];
}

export function createDemoProjectAssignments(): Record<string, ProjectAgentAssignment[]> {
  return {
    proj_parity: [
      { project_id: 'proj_parity', agent_id: 'agent_kori', role_in_project: 'Lead', is_primary: true, created_at: minutesAgo(9_000), updated_at: minutesAgo(20) },
      { project_id: 'proj_parity', agent_id: 'agent_mizu', role_in_project: 'QA', is_primary: false, created_at: minutesAgo(9_000), updated_at: minutesAgo(20) },
      { project_id: 'proj_parity', agent_id: 'agent_sora', role_in_project: 'Review', is_primary: false, created_at: minutesAgo(9_000), updated_at: minutesAgo(20) },
    ],
    proj_ops: [
      { project_id: 'proj_ops', agent_id: 'agent_sora', role_in_project: 'Lead', is_primary: true, created_at: minutesAgo(8_000), updated_at: minutesAgo(30) },
      { project_id: 'proj_ops', agent_id: 'agent_aqua', role_in_project: 'Research', is_primary: false, created_at: minutesAgo(8_000), updated_at: minutesAgo(30) },
    ],
  };
}

export function createOfflineProject(input: CreateProjectRequest): ProjectSummary {
  const now = isoNow();
  return {
    id: uid('proj'),
    name: input.name.trim(),
    slug: input.slug?.trim() || input.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'project',
    description: input.description?.trim() || null,
    repo_path: input.repo_path.trim(),
    default_branch: input.default_branch?.trim() || 'main',
    aliases: input.aliases ?? [],
    tags: input.tags ?? [],
    start_confirmation_mode: input.start_confirmation_mode ?? 'always_confirm',
    agent_count: 0,
    bound_group_count: 0,
    active_thread_count: 0,
    created_at: now,
    updated_at: now,
    archived_at: null,
  };
}

export function createDemoLineChannels(): LineChannelRecord[] {
  return [
    {
      id: 'line_chan_dedicated',
      name: 'Kori Direct OA',
      routing_mode: 'dedicated',
      agent_id: 'agent_kori',
      bot_user_id: 'Udemo_kori_bot',
      bot_display_name: 'Kori OA',
      mention_aliases: ['@kori', '@parity'],
      owner_user_ids: ['Uowner_demo'],
      allowed_approver_user_ids: ['Ulead_demo'],
      allowed_group_ids: [],
      approval_actor_policy: 'owner_and_allowed_only',
      default_confirmation_mode: 'confirm_when_unsure',
      has_channel_secret: true,
      has_access_token: true,
      enabled: true,
      webhook_path: '/webhooks/line/line_chan_dedicated',
      created_at: minutesAgo(4_320),
      updated_at: minutesAgo(45),
    },
    {
      id: 'line_chan_hub',
      name: 'Team Group Hub OA',
      routing_mode: 'group_hub',
      agent_id: null,
      bot_user_id: 'Udemo_hub_bot',
      bot_display_name: 'OpenSUI Hub',
      mention_aliases: ['@mizu', '@agent1', '@sui'],
      owner_user_ids: ['Uowner_demo'],
      allowed_approver_user_ids: ['Ulead_demo', 'Uops_demo'],
      allowed_group_ids: ['Cdemo_team_group'],
      approval_actor_policy: 'owner_and_allowed_only',
      default_confirmation_mode: 'always_confirm',
      has_channel_secret: true,
      has_access_token: false,
      enabled: true,
      webhook_path: '/webhooks/line/line_chan_hub',
      created_at: minutesAgo(2_880),
      updated_at: minutesAgo(16),
    },
  ];
}

export function createDemoExternalChatGroups(): ExternalChatGroupRecord[] {
  return [
    {
      id: 'line_group_team',
      platform: 'line',
      external_group_id: 'Cdemo_team_group',
      chat_type: 'group',
      title: 'OpenSUI Team Group',
      default_project_id: 'proj_ops',
      multi_project: true,
      retention_days: 30,
      allowed_agent_ids: ['agent_kori', 'agent_mizu', 'agent_sora'],
      message_count: 37,
      last_message_at: minutesAgo(3),
      created_at: minutesAgo(4_000),
      updated_at: minutesAgo(3),
    },
    {
      id: 'line_group_parity',
      platform: 'line',
      external_group_id: 'Cdemo_parity_group',
      chat_type: 'group',
      title: 'Mobile Parity War Room',
      default_project_id: 'proj_parity',
      multi_project: false,
      retention_days: 14,
      allowed_agent_ids: ['agent_kori', 'agent_mizu'],
      message_count: 18,
      last_message_at: minutesAgo(22),
      created_at: minutesAgo(3_500),
      updated_at: minutesAgo(22),
    },
  ];
}

export function createDemoExternalChatMessages(): ExternalChatMessageRecord[] {
  return [
    {
      id: 'line_msg_1',
      group_id: 'line_group_team',
      external_message_id: 'evt_demo_1',
      sender_external_id: 'Uowner_demo',
      sender_display_name: 'Owner',
      sender_agent_id: null,
      message_type: 'text',
      content_text: '@mizu please check whether checkout is ready for the ERP pilot.',
      quoted_message_id: null,
      quote_token: null,
      mentions: ['Udemo_hub_bot'],
      created_at: minutesAgo(3),
    },
    {
      id: 'line_msg_2',
      group_id: 'line_group_team',
      external_message_id: 'evt_demo_2',
      sender_external_id: 'Ulead_demo',
      sender_display_name: 'Ploy',
      sender_agent_id: null,
      message_type: 'text',
      content_text: 'If unsure, ask before starting. This one touches production migration notes.',
      quoted_message_id: null,
      quote_token: null,
      mentions: [],
      created_at: minutesAgo(7),
    },
    {
      id: 'line_msg_3',
      group_id: 'line_group_team',
      external_message_id: 'evt_demo_3',
      sender_external_id: 'Uowner_demo',
      sender_display_name: 'Owner',
      sender_agent_id: null,
      message_type: 'text',
      content_text: 'checkout rollout status?',
      quoted_message_id: 'evt_demo_1',
      quote_token: 'quote_demo_1',
      mentions: [],
      created_at: minutesAgo(11),
    },
    {
      id: 'line_msg_4',
      group_id: 'line_group_parity',
      external_message_id: 'evt_demo_4',
      sender_external_id: 'Uowner_demo',
      sender_display_name: 'Owner',
      sender_agent_id: null,
      message_type: 'text',
      content_text: '@kori prepare the Login parity review when CI is green.',
      quoted_message_id: null,
      quote_token: null,
      mentions: ['Udemo_kori_bot'],
      created_at: minutesAgo(22),
    },
  ];
}

export function createDemoPendingChannelActions(): PendingChannelActionRecord[] {
  return [
    {
      id: 'line_action_pick',
      platform: 'line',
      channel_id: 'line_chan_hub',
      group_id: 'line_group_team',
      external_chat_id: 'Cdemo_team_group',
      agent_id: 'agent_mizu',
      requester_external_id: 'Uowner_demo',
      kind: 'pick_project',
      task_prompt: '@mizu please start the checkout investigation.',
      candidate_project_ids: ['proj_ops', 'proj_parity'],
      selected_project_id: null,
      attention_item_id: null,
      quote_token: null,
      status: 'PENDING',
      resolved_by: null,
      expires_at: minutesFromNow(58),
      created_at: minutesAgo(2),
      resolved_at: null,
    },
    {
      id: 'line_action_confirm',
      platform: 'line',
      channel_id: 'line_chan_dedicated',
      group_id: 'line_group_parity',
      external_chat_id: 'Cdemo_parity_group',
      agent_id: 'agent_kori',
      requester_external_id: 'Uowner_demo',
      kind: 'confirm_project_start',
      task_prompt: '@kori start the Login parity follow-up.',
      candidate_project_ids: ['proj_parity'],
      selected_project_id: 'proj_parity',
      attention_item_id: null,
      quote_token: null,
      status: 'PENDING',
      resolved_by: null,
      expires_at: minutesFromNow(55),
      created_at: minutesAgo(5),
      resolved_at: null,
    },
  ];
}
