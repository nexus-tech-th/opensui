import type {
  AccessPolicy,
  Agent,
  AttentionItem,
  DelegatedTask,
  SuiDropletConfig,
  Thread,
  ThreadMessage,
} from '../types/protocol';
import { isoNow, uid } from './utils';

function minutesAgo(minutes: number): string {
  return new Date(Date.now() - minutes * 60_000).toISOString();
}

function secondsAgo(seconds: number): string {
  return new Date(Date.now() - seconds * 1000).toISOString();
}

export const defaultDroplet: SuiDropletConfig = {
  shape: 'classic_tear',
  material: 'aqua_glass',
  primary_color: '#5CC8FF',
  core_glow_color: '#A8F0FF',
  accent_color: '#38BDF8',
  particles: 'bubbles',
  resting_expression: 'cheerful',
  headgear: 'lotus_leaf',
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

export interface DemoWorkspace {
  agents: Agent[];
  threads: Thread[];
  messagesByThread: Record<string, ThreadMessage[]>;
  delegationsByThread: Record<string, DelegatedTask[]>;
  attention: AttentionItem[];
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
        primary_color: '#54c8ff',
        core_glow_color: '#b7f5ff',
        accent_color: '#2f9df5',
        particles: 'orbit_drops',
        resting_expression: 'cheerful',
        headgear: 'lotus_leaf',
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
        primary_color: '#63e6be',
        core_glow_color: '#c2ffe9',
        accent_color: '#20c997',
        particles: 'bubbles',
        resting_expression: 'attentive',
        headgear: 'dev_headphones',
        eyewear: 'nerd_glasses',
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
        shape: 'aqua_jellyfish',
        material: 'plush_felt',
        primary_color: '#b69cff',
        core_glow_color: '#eee7ff',
        accent_color: '#8f75f4',
        particles: 'sparkles',
        resting_expression: 'calm_zen',
        headgear: 'bot_antenna',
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
        shape: 'sui_dragon_chibi',
        material: 'cyber_mercury',
        primary_color: '#ff8bc7',
        core_glow_color: '#ffe0ef',
        accent_color: '#9b7bff',
        particles: 'sparkles',
        resting_expression: 'cool',
        eyewear: 'cyber_visor',
        headgear: 'ice_crown',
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
      title: '🧵 Port Auth #1',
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
      title: '🧵 Fix CI',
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
        content: '✨ LoginScreen.kt port is ready for a 60-second human review. Diff: +210/-12 across 4 files, with hidden checkpoint `refs/opensui/checkpoints/thr_kori_main/18`.',
        metadata: {
          ui_card: 'review_guide',
          title: 'พอร์ตหน้า LoginScreen.kt เสร็จแล้ว',
          additions: 210,
          deletions: 12,
          files: 4,
          verdict: 'Verified by Mizu + fresh Sora review',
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
  ];

  return { agents, threads, messagesByThread, delegationsByThread, attention };
}

export function createOfflineAgent(name: string, role: string, config: SuiDropletConfig, prompt: string): Agent {
  return makeAgent({
    id: uid('agent'),
    name,
    role,
    status: 'IDLE',
    provider: 'mock',
    model: 'Demo Droplet',
    instructions: prompt,
    config,
  });
}
