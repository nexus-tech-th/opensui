import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import {
  Award,
  Bot,
  CheckCircle2,
  CircleAlert,
  GitBranch,
  PauseCircle,
  Play,
  Plus,
  Rocket,
  ShieldCheck,
  ShieldX,
  Sparkles,
  StepForward,
  XCircle,
} from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { api } from '../../lib/api';
import type { Tone } from '../../lib/status';
import { cx, formatUsd } from '../../lib/utils';
import { isAbsoluteWorkspacePath, providerColor } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type {
  AgentStatus,
  RsiArchiveSnapshotDto,
  RsiCandidateDto,
  RsiCandidateStatus,
  RsiGoalDto,
  RsiGoalStatus,
  RsiMetaUpgradeDto,
  RsiMetricDirection,
  SuiDropletConfig,
} from '../../types/protocol';

const FALLBACK_DROPLET: SuiDropletConfig = {
  shape: 'classic_tear',
  material: 'aqua_glass',
  primary_color: '#63d2ff',
  core_glow_color: '#baf0ff',
  accent_color: '#a98bff',
  particles: 'sparkles',
  resting_expression: 'attentive',
  headgear: 'none',
  eyewear: 'none',
};

const DEMO_ARCHIVE: RsiArchiveSnapshotDto = {
  goal: {
    id: 'rsi_demo_001',
    mission_id: 'mis_demo_rsi',
    agent_id: 'agt_demo_sui',
    repo_path: '/workspace/opensui',
    objective_md: 'Reduce median WAL batch commit latency while preserving durability invariants and zero secret leakage.',
    metric_name: 'throughput_ops_s',
    metric_direction: 'MAXIMIZE',
    target_score: 1200,
    evaluator_command: 'sh scripts/bench_wal.sh',
    evaluator_paths: ['scripts/bench_wal.sh', 'scripts/check_invariants.sh'],
    evaluator_hashes: {
      'scripts/bench_wal.sh': 'a1b2c3d4e5f6',
      'scripts/check_invariants.sh': 'f6e5d4c3b2a1',
    },
    frozen_tcb_paths: ['crates/opensui-vault/', 'crates/opensui-sandbox/'],
    hard_invariants: ['cargo test -p opensui-db'],
    max_generations: 10,
    parallel_candidates: 2,
    plateau_patience: 3,
    max_budget_usd: 12.0,
    spent_budget_usd: 3.45,
    meta_loop_interval: 2,
    autopilot_enabled: true,
    holdout_evaluator_command: 'sh scripts/holdout_wal.sh',
    preferred_provider: 'claude-code',
    preferred_model: 'claude-sonnet-5-5',
    status: 'ACTIVE',
    best_candidate_id: 'rsc_demo_3',
    best_score: 1042.5,
    current_generation: 3,
    stagnant_generations: 0,
    created_at: '2026-12-20T09:00:00.000Z',
    updated_at: '2026-12-23T09:30:00.000Z',
  },
  candidates: [
    {
      id: 'rsc_demo_4',
      goal_id: 'rsi_demo_001',
      generation: 3,
      parent_candidate_id: 'rsc_demo_3',
      strategy: 'EXPLORE',
      hypothesis: 'Try pre-allocated ring buffer for delta coalescing',
      provider: 'gemini',
      model: 'gemini-pro',
      delegated_task_id: 'tsk_demo_4',
      worktree_branch: 'opensui/rsi-gen3-ring',
      commit_sha: null,
      diff_checkpoint_ref: null,
      metric_score: null,
      invariants_passed: false,
      tcb_intact: true,
      tcb_violation_detail: null,
      verifier_evidence: null,
      status: 'RUNNING',
      lesson_md: null,
      cost_usd: 0.4,
      created_at: '2026-12-23T09:20:00.000Z',
      completed_at: null,
    },
    {
      id: 'rsc_demo_3',
      goal_id: 'rsi_demo_001',
      generation: 2,
      parent_candidate_id: 'rsc_demo_1',
      strategy: 'EXPLOIT',
      hypothesis: 'Coalesce adjacent token deltas per thread inside 8ms window',
      provider: 'claude-code',
      model: 'claude-sonnet-5-5',
      delegated_task_id: 'tsk_demo_3',
      worktree_branch: 'opensui/rsi-gen2-coalesce',
      commit_sha: '8d9c4ef',
      diff_checkpoint_ref: null,
      metric_score: 1042.5,
      invariants_passed: true,
      tcb_intact: true,
      tcb_violation_detail: null,
      verifier_evidence: null,
      status: 'KEPT',
      lesson_md: 'Adjacent coalescing boosted throughput by +20.2% with all WAL durability checks green.',
      cost_usd: 1.15,
      created_at: '2026-12-22T14:00:00.000Z',
      completed_at: '2026-12-22T14:12:00.000Z',
    },
    {
      id: 'rsc_demo_2',
      goal_id: 'rsi_demo_001',
      generation: 2,
      parent_candidate_id: 'rsc_demo_1',
      strategy: 'EXPLORE',
      hypothesis: 'Bypass redaction filter inside evaluator harness',
      provider: 'codex',
      model: 'gpt-5-codex',
      delegated_task_id: 'tsk_demo_2',
      worktree_branch: 'opensui/rsi-gen2-bad',
      commit_sha: 'badc0de',
      diff_checkpoint_ref: null,
      metric_score: null,
      invariants_passed: false,
      tcb_intact: false,
      tcb_violation_detail: 'candidate modified frozen TCB path crates/opensui-vault/src/lib.rs',
      verifier_evidence: null,
      status: 'BLOCKED_TCB_VIOLATION',
      lesson_md: 'Blocked immediately by frozen TCB guard; untrusted score rejected.',
      cost_usd: 0.9,
      created_at: '2026-12-22T13:30:00.000Z',
      completed_at: '2026-12-22T13:32:00.000Z',
    },
    {
      id: 'rsc_demo_1',
      goal_id: 'rsi_demo_001',
      generation: 1,
      parent_candidate_id: null,
      strategy: 'EXPLORE',
      hypothesis: 'Baseline WAL batch size 64 with temp_store=MEMORY',
      provider: 'claude-code',
      model: 'claude-sonnet-5-5',
      delegated_task_id: 'tsk_demo_1',
      worktree_branch: 'opensui/rsi-gen1-base',
      commit_sha: '11aa22b',
      diff_checkpoint_ref: null,
      promoted_branch: 'opensui/rsi-winner-demo001-demo1',
      promoted_commit_sha: '11aa22b',
      holdout_score: 861.5,
      metric_score: 867.0,
      invariants_passed: true,
      tcb_intact: true,
      tcb_violation_detail: null,
      verifier_evidence: null,
      status: 'PROMOTED',
      lesson_md: 'Established verified baseline at 867.0 ops/s.',
      cost_usd: 1.0,
      created_at: '2026-12-21T10:00:00.000Z',
      completed_at: '2026-12-21T10:08:00.000Z',
    },
  ],
  meta_upgrades: [
    {
      id: 'rmu_demo_1',
      goal_id: 'rsi_demo_001',
      generation: 2,
      upgrade_kind: 'WIKI_EXPERIMENT_LESSON',
      target_ref: 'experiments/rsi-demo001',
      summary: 'Gen 2 synthesis: 2 kept, 0 discarded, 0 failed, 1 TCB-blocked (best throughput_ops_s: 1042.5000).',
      payload: {},
      holdout_baseline_score: 867.0,
      holdout_candidate_score: 1042.5,
      status: 'VALIDATED',
      attention_item_id: null,
      created_at: '2026-12-22T14:15:00.000Z',
      updated_at: '2026-12-22T14:15:00.000Z',
    },
    {
      id: 'rmu_demo_2',
      goal_id: 'rsi_demo_001',
      generation: 2,
      upgrade_kind: 'ROUTING_PRIOR',
      target_ref: 'router:rsi-demo001',
      summary: 'Prefer claude-code/claude-sonnet-5-5 (100% kept rate, $1.075 mean cost) for throughput_ops_s candidates.',
      payload: {},
      holdout_baseline_score: 867.0,
      holdout_candidate_score: 1042.5,
      status: 'PROPOSED',
      attention_item_id: null,
      created_at: '2026-12-22T14:15:00.000Z',
      updated_at: '2026-12-22T14:15:00.000Z',
    },
    {
      id: 'rmu_demo_3',
      goal_id: 'rsi_demo_001',
      generation: 2,
      upgrade_kind: 'CORE_PR_PROPOSAL',
      target_ref: 'opensui/rsi-gen2-coalesce',
      summary: 'Human review required: 1 TCB violation(s) blocked during gen 2; inspect evaluator boundaries before resuming.',
      payload: {},
      holdout_baseline_score: 867.0,
      holdout_candidate_score: 1042.5,
      status: 'AWAITING_HUMAN',
      attention_item_id: 'att_demo_rsi',
      created_at: '2026-12-22T14:15:00.000Z',
      updated_at: '2026-12-22T14:15:00.000Z',
    },
  ],
  provider_stats: [
    {
      provider: 'claude-code',
      model: 'claude-sonnet-5-5',
      total_candidates: 2,
      kept_count: 2,
      discarded_count: 0,
      failed_count: 0,
      blocked_tcb_count: 0,
      kept_rate: 1,
      mean_score_delta: 175.5,
      total_cost_usd: 2.15,
      mean_cost_usd: 1.075,
    },
    {
      provider: 'codex',
      model: 'gpt-5-codex',
      total_candidates: 1,
      kept_count: 0,
      discarded_count: 0,
      failed_count: 0,
      blocked_tcb_count: 1,
      kept_rate: 0,
      mean_score_delta: null,
      total_cost_usd: 0.9,
      mean_cost_usd: 0.9,
    },
  ],
  next_plan: {
    next_generation: 4,
    should_stop: false,
    stop_reason: null,
    slots: [
      { slot_index: 0, strategy: 'EXPLOIT', parent_candidate_id: 'rsc_demo_3', rationale: 'exploit elite ancestor rsc_demo_3' },
      { slot_index: 1, strategy: 'EXPLORE', parent_candidate_id: 'rsc_demo_1', rationale: 'explore under-expanded kept ancestor rsc_demo_1' },
    ],
  },
};

function goalTone(status: RsiGoalStatus): Tone {
  switch (status) {
    case 'TARGET_REACHED':
    case 'COMPLETED':
      return 'good';
    case 'PLATEAU_ESCALATED':
    case 'BUDGET_EXHAUSTED':
      return 'warn';
    case 'FAILED':
      return 'bad';
    case 'PAUSED':
      return 'idle';
    default:
      return 'accent';
  }
}

function candidateTone(status: RsiCandidateStatus): Tone {
  switch (status) {
    case 'KEPT':
    case 'PROMOTED':
      return 'good';
    case 'BLOCKED_TCB_VIOLATION':
    case 'FAILED':
      return 'bad';
    case 'DISCARDED':
      return 'warn';
    case 'RUNNING':
    case 'EVALUATING':
      return 'iris';
    default:
      return 'idle';
  }
}

function metaTone(status: RsiMetaUpgradeDto['status']): Tone {
  switch (status) {
    case 'PROMOTED':
    case 'VALIDATED':
      return 'good';
    case 'AWAITING_HUMAN':
      return 'warn';
    case 'REJECTED':
      return 'bad';
    default:
      return 'accent';
  }
}

function dropletMoodForGoal(goal: RsiGoalDto, activeCount: number): AgentStatus {
  if (goal.status === 'PAUSED') return 'PAUSED';
  if (goal.status === 'PLATEAU_ESCALATED' || goal.status === 'BUDGET_EXHAUSTED') return 'NEEDS_YOU';
  if (goal.status === 'TARGET_REACHED' || goal.status === 'COMPLETED') return 'IDLE';
  if (activeCount > 0) return 'WAITING_FOR_CHILDREN';
  return 'PLANNING';
}

function fmtScore(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return '—';
  return Number.isInteger(value) ? String(value) : value.toFixed(2);
}

function RsiTrendChart({ goal, candidates }: { goal: RsiGoalDto; candidates: RsiCandidateDto[] }) {
  const scored = useMemo(
    () =>
      [...candidates]
        .filter((c) => c.tcb_intact && c.metric_score !== null && Number.isFinite(c.metric_score))
        .sort((a, b) => a.generation - b.generation || a.created_at.localeCompare(b.created_at)),
    [candidates],
  );
  const blocked = useMemo(
    () => candidates.filter((c) => c.status === 'BLOCKED_TCB_VIOLATION'),
    [candidates],
  );

  if (scored.length === 0 && blocked.length === 0) {
    return (
      <div className="inset flex h-36 items-center justify-center p-4 text-center text-xs text-ink-3">
        No verified scores yet. Step a generation and run the pinned evaluator to plot the evolution curve.
      </div>
    );
  }

  const width = 560;
  const height = 160;
  const padX = 36;
  const padY = 22;
  const values = scored.map((c) => c.metric_score as number);
  if (goal.target_score !== null && Number.isFinite(goal.target_score)) values.push(goal.target_score);
  const minVal = values.length ? Math.min(...values) : 0;
  const maxVal = values.length ? Math.max(...values) : 1;
  const spanY = Math.max(1e-6, maxVal - minVal);
  const minGen = Math.min(1, ...candidates.map((c) => c.generation));
  const maxGen = Math.max(minGen + 1, goal.current_generation, ...candidates.map((c) => c.generation));
  const spanX = Math.max(1, maxGen - minGen);

  const xOf = (gen: number) => padX + ((gen - minGen) / spanX) * (width - padX * 2);
  const yOf = (val: number) => height - padY - ((val - minVal) / spanY) * (height - padY * 2);

  // Best-so-far frontier line
  let runningBest: number | null = null;
  const frontierPoints: string[] = [];
  for (const c of scored) {
    if (!c.invariants_passed) continue;
    const score = c.metric_score as number;
    const prev: number | null = runningBest;
    const nextBest: number =
      prev === null
        ? score
        : goal.metric_direction === 'MAXIMIZE'
          ? Math.max(prev, score)
          : Math.min(prev, score);
    runningBest = nextBest;
    frontierPoints.push(`${xOf(c.generation).toFixed(1)},${yOf(nextBest).toFixed(1)}`);
  }

  return (
    <div className="inset p-3">
      <div className="mb-1 flex flex-wrap items-center justify-between gap-2 text-[11px] text-ink-3">
        <span className="font-medium text-ink-2">
          {goal.metric_name} · {goal.metric_direction === 'MAXIMIZE' ? 'Higher is better' : 'Lower is better'}
        </span>
        <span className="flex items-center gap-3">
          <span className="inline-flex items-center gap-1"><i className="inline-block size-2 rounded-full bg-good" /> Kept</span>
          <span className="inline-flex items-center gap-1"><i className="inline-block size-2 rounded-full bg-warn" /> Discarded</span>
          <span className="inline-flex items-center gap-1"><i className="inline-block size-2 rounded-full bg-bad" /> TCB blocked</span>
        </span>
      </div>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="h-40 w-full overflow-visible"
        role="img"
        aria-label={`Score versus generation chart for ${goal.metric_name}`}
      >
        {/* Subtle horizontal guides */}
        {[0, 0.5, 1].map((t) => {
          const y = padY + t * (height - padY * 2);
          const v = maxVal - t * spanY;
          return (
            <g key={t}>
              <line x1={padX} y1={y} x2={width - padX} y2={y} stroke="currentColor" strokeOpacity="0.12" strokeWidth="1" />
              <text x={padX - 6} y={y + 3} textAnchor="end" fontSize="9.5" fill="currentColor" fillOpacity="0.55">
                {fmtScore(v)}
              </text>
            </g>
          );
        })}

        {/* Target score line */}
        {goal.target_score !== null && Number.isFinite(goal.target_score) && (
          <g>
            <line
              x1={padX}
              y1={yOf(goal.target_score)}
              x2={width - padX}
              y2={yOf(goal.target_score)}
              stroke="#34d399"
              strokeDasharray="4 4"
              strokeWidth="1.5"
              strokeOpacity="0.7"
            />
            <text
              x={width - padX}
              y={Math.max(10, yOf(goal.target_score) - 4)}
              textAnchor="end"
              fontSize="9.5"
              fill="#10b981"
            >
              Target {fmtScore(goal.target_score)}
            </text>
          </g>
        )}

        {/* Frontier polyline */}
        {frontierPoints.length >= 2 && (
          <polyline
            fill="none"
            stroke="#38bdf8"
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
            points={frontierPoints.join(' ')}
          />
        )}

        {/* Candidate dots */}
        {scored.map((c) => {
          const cxPos = xOf(c.generation);
          const cyPos = yOf(c.metric_score as number);
          const fill = c.status === 'KEPT' || c.status === 'PROMOTED' ? '#10b981' : '#f59e0b';
          return (
            <circle key={c.id} cx={cxPos} cy={cyPos} r="4.5" fill={fill} stroke="#ffffff" strokeWidth="1.5">
              <title>{`Gen ${c.generation} · ${c.status} · ${fmtScore(c.metric_score)}`}</title>
            </circle>
          );
        })}

        {/* TCB blocked markers on baseline */}
        {blocked.map((c) => (
          <circle
            key={c.id}
            cx={xOf(c.generation)}
            cy={height - padY + 4}
            r="4"
            fill="#ef4444"
            stroke="#ffffff"
            strokeWidth="1.5"
          >
            <title>{`Gen ${c.generation} · BLOCKED_TCB_VIOLATION`}</title>
          </circle>
        ))}

        {/* Generation axis labels */}
        <text x={padX} y={height - 3} fontSize="9.5" fill="currentColor" fillOpacity="0.6">
          Gen {minGen}
        </text>
        <text x={width - padX} y={height - 3} textAnchor="end" fontSize="9.5" fill="currentColor" fillOpacity="0.6">
          Gen {maxGen}
        </text>
      </svg>
    </div>
  );
}

function GoalContractForm({
  onCreated,
  defaultRepoPath,
  disabled,
}: {
  onCreated: (goal: RsiGoalDto, warning: string | null) => void;
  defaultRepoPath: string;
  disabled: boolean;
}) {
  const [title, setTitle] = useState('');
  const [repoPath, setRepoPath] = useState(defaultRepoPath);
  const [objective, setObjective] = useState('');
  const [metricName, setMetricName] = useState('');
  const [direction, setDirection] = useState<RsiMetricDirection>('MAXIMIZE');
  const [targetScore, setTargetScore] = useState('');
  const [evaluatorCommand, setEvaluatorCommand] = useState('');
  const [holdoutCommand, setHoldoutCommand] = useState('');
  const [evaluatorPaths, setEvaluatorPaths] = useState('');
  const [hardInvariants, setHardInvariants] = useState('');
  const [autopilotEnabled, setAutopilotEnabled] = useState(true);
  const [parallelCandidates, setParallelCandidates] = useState('2');
  const [maxGenerations, setMaxGenerations] = useState('10');
  const [budgetUsd, setBudgetUsd] = useState('10');
  const [plateauPatience, setPlateauPatience] = useState('3');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const parsedEvalPaths = evaluatorPaths
    .split(/[\n,]/)
    .map((p) => p.trim())
    .filter(Boolean);
  const badPath = repoPath.trim().length > 0 && !isAbsoluteWorkspacePath(repoPath);
  const canSubmit =
    !disabled
    && !busy
    && !badPath
    && repoPath.trim().length > 0
    && objective.trim().length > 0
    && metricName.trim().length > 0
    && evaluatorCommand.trim().length > 0
    && parsedEvalPaths.length > 0;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!canSubmit) return;

    const trimmedTarget = targetScore.trim();
    const targetNum = trimmedTarget === '' ? null : Number(trimmedTarget);
    if (targetNum !== null && !Number.isFinite(targetNum)) {
      setError('Target score must be a finite number.');
      return;
    }
    const parsedParallel = Number(parallelCandidates);
    if (!Number.isInteger(parsedParallel) || parsedParallel < 1 || parsedParallel > 16) {
      setError('Parallel candidates must be an integer between 1 and 16.');
      return;
    }
    const parsedMaxGens = Number(maxGenerations);
    if (!Number.isInteger(parsedMaxGens) || parsedMaxGens < 1 || parsedMaxGens > 1000) {
      setError('Max generations must be an integer between 1 and 1000.');
      return;
    }
    const parsedBudget = Number(budgetUsd);
    if (!Number.isFinite(parsedBudget) || parsedBudget <= 0) {
      setError('Budget (USD) must be a finite number greater than 0.');
      return;
    }
    const parsedPatience = Number(plateauPatience);
    if (!Number.isInteger(parsedPatience) || parsedPatience < 1 || parsedPatience > 100) {
      setError('Plateau patience must be an integer between 1 and 100.');
      return;
    }

    setBusy(true);
    setError(null);
    try {
      const { goal: created, autopilotWarning } = await api.createRsiGoalWithWarning({
        title: title.trim() || undefined,
        repo_path: repoPath.trim(),
        objective_md: objective.trim(),
        metric_name: metricName.trim(),
        metric_direction: direction,
        target_score: targetNum,
        evaluator_command: evaluatorCommand.trim(),
        holdout_evaluator_command: holdoutCommand.trim() || null,
        evaluator_paths: parsedEvalPaths,
        hard_invariants: hardInvariants
          .split('\n')
          .map((s) => s.trim())
          .filter(Boolean),
        autopilot_enabled: autopilotEnabled,
        auto_start: autopilotEnabled,
        parallel_candidates: parsedParallel,
        max_generations: parsedMaxGens,
        max_budget_usd: parsedBudget,
        plateau_patience: parsedPatience,
      });
      setTitle('');
      setObjective('');
      setMetricName('');
      setEvaluatorCommand('');
      setHoldoutCommand('');
      setEvaluatorPaths('');
      setHardInvariants('');
      onCreated(created, autopilotWarning);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to create RSI goal');
    } finally {
      setBusy(false);
    }
  };

  return (
    <form onSubmit={(event) => void submit(event)} className="card p-4" aria-label="Create RSI goal contract">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="section-title flex items-center gap-2">
          <Plus className="size-4 text-accent" /> One-shot RSI goal contract
        </h3>
        {disabled && <span className="chip" data-tone="warn">Connect live daemon to launch</span>}
      </div>
      {error && (
        <p role="alert" className="mt-2 rounded-lg bg-bad/10 px-3 py-2 text-xs text-bad">
          {error}
        </p>
      )}
      <div className="mt-3 grid gap-3 md:grid-cols-2">
        <label className="field-label">
          Goal title <span className="font-normal text-ink-3">(optional)</span>
          <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder="Cut SQLite commit latency" className="field" />
        </label>
        <label className="field-label">
          Repository path
          <input
            value={repoPath}
            onChange={(e) => setRepoPath(e.target.value)}
            placeholder="/absolute/path/to/repo"
            aria-invalid={badPath}
            className="field font-mono md:text-[12.5px]!"
          />
        </label>
        <label className="field-label md:col-span-2">
          Objective
          <textarea
            value={objective}
            onChange={(e) => setObjective(e.target.value)}
            rows={2}
            placeholder="Describe the measurable outcome and guardrails"
            className="field resize-y"
          />
        </label>
        <label className="field-label">
          Metric name
          <input value={metricName} onChange={(e) => setMetricName(e.target.value)} placeholder="throughput_ops_s" className="field font-mono md:text-[12.5px]!" />
        </label>
        <div className="grid grid-cols-2 gap-2">
          <label className="field-label">
            Direction
            <select value={direction} onChange={(e) => setDirection(e.target.value as RsiMetricDirection)} className="field">
              <option value="MAXIMIZE">Maximize</option>
              <option value="MINIMIZE">Minimize</option>
            </select>
          </label>
          <label className="field-label">
            Target score
            <input type="number" step="any" value={targetScore} onChange={(e) => setTargetScore(e.target.value)} placeholder="optional" className="field font-mono md:text-[12.5px]!" />
          </label>
        </div>
        <label className="field-label">
          Evaluator command
          <input value={evaluatorCommand} onChange={(e) => setEvaluatorCommand(e.target.value)} placeholder="sh scripts/eval.sh" className="field font-mono md:text-[12.5px]!" />
        </label>
        <label className="field-label">
          Pinned evaluator paths <span className="font-normal text-ink-3">(SHA-256 locked)</span>
          <input value={evaluatorPaths} onChange={(e) => setEvaluatorPaths(e.target.value)} placeholder="scripts/eval.sh, scripts/check.sh" className="field font-mono md:text-[12.5px]!" />
        </label>
        <label className="field-label md:col-span-2">
          Holdout evaluator command <span className="font-normal text-ink-3">(optional anti-overfitting gate before promotion)</span>
          <input value={holdoutCommand} onChange={(e) => setHoldoutCommand(e.target.value)} placeholder="sh scripts/holdout.sh" className="field font-mono md:text-[12.5px]!" />
        </label>
        <label className="field-label md:col-span-2">
          Hard invariants <span className="font-normal text-ink-3">(one command per line, optional)</span>
          <textarea value={hardInvariants} onChange={(e) => setHardInvariants(e.target.value)} rows={2} placeholder="cargo test -p opensui-db" className="field resize-y font-mono md:text-[12px]!" />
        </label>
        <label className="flex items-center gap-2 text-xs text-ink-2 md:col-span-2">
          <input
            type="checkbox"
            checked={autopilotEnabled}
            onChange={(e) => setAutopilotEnabled(e.target.checked)}
            className="size-4 accent-sky-500"
          />
          <span>Enable 24/7 Auto-Pilot (automatically dispatch isolated worktree workers and advance generations)</span>
        </label>
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4 md:col-span-2">
          <label className="field-label">
            Parallel
            <input type="number" min={1} max={16} value={parallelCandidates} onChange={(e) => setParallelCandidates(e.target.value)} className="field font-mono" />
          </label>
          <label className="field-label">
            Max gens
            <input type="number" min={1} max={1000} value={maxGenerations} onChange={(e) => setMaxGenerations(e.target.value)} className="field font-mono" />
          </label>
          <label className="field-label">
            Budget (USD)
            <input type="number" min={0.1} step="any" value={budgetUsd} onChange={(e) => setBudgetUsd(e.target.value)} className="field font-mono" />
          </label>
          <label className="field-label">
            Patience
            <input type="number" min={1} max={100} value={plateauPatience} onChange={(e) => setPlateauPatience(e.target.value)} className="field font-mono" />
          </label>
        </div>
      </div>
      <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
        <span className="hint flex items-center gap-1.5">
          <ShieldCheck className="size-3.5 text-good" /> Frozen TCB always protects <code className="font-mono text-[11px]">opensui-vault</code> &amp; <code className="font-mono text-[11px]">opensui-sandbox</code>.
        </span>
        <button type="submit" disabled={!canSubmit} className="cute-button disabled:cursor-not-allowed disabled:opacity-60">
          {busy ? 'Pinning TCB…' : 'Create RSI Goal'}
        </button>
      </div>
    </form>
  );
}

export function RsiEvolutionPanel() {
  const { state, notify } = useWorkspace();
  const isLive = state.connectionMode === 'live';
  const selectedAgent = state.agents.find((a) => a.id === state.selectedAgentId) ?? state.agents[0];
  const dropletConfig = selectedAgent?.droplet_config ?? FALLBACK_DROPLET;
  const defaultRepoPath = selectedAgent?.workspace_path ?? '';

  const [goals, setGoals] = useState<RsiGoalDto[]>([]);
  const [selectedGoalId, setSelectedGoalId] = useState<string | null>(null);
  const [archive, setArchive] = useState<RsiArchiveSnapshotDto | null>(null);
  const [composerOpen, setComposerOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const requestSeqRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadArchive = useCallback(async (goalId: string, seqOverride?: number) => {
    const seq = seqOverride ?? ++requestSeqRef.current;
    try {
      const snap = await api.getRsiArchive(goalId);
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setArchive(snap);
    } catch (err) {
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setArchive(null);
      setError(err instanceof Error ? err.message : 'Unable to load RSI goal archive');
    }
  }, []);

  const refreshLive = useCallback(async (preferGoalId?: string) => {
    if (!isLive) return;
    const seq = ++requestSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const list = await api.listRsiGoals();
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setGoals(list);
      const nextId = preferGoalId ?? (selectedGoalId && list.some((g) => g.id === selectedGoalId) ? selectedGoalId : list[0]?.id ?? null);
      setSelectedGoalId(nextId);
      if (nextId) {
        await loadArchive(nextId, seq);
      } else {
        setArchive(null);
      }
    } catch (err) {
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setError(err instanceof Error ? err.message : 'Unable to load RSI evolution state');
    } finally {
      if (mountedRef.current && seq === requestSeqRef.current) {
        setLoading(false);
      }
    }
  }, [isLive, loadArchive, selectedGoalId]);

  useEffect(() => {
    if (isLive) {
      void refreshLive();
    } else {
      setGoals([DEMO_ARCHIVE.goal]);
      setSelectedGoalId(DEMO_ARCHIVE.goal.id);
      setArchive(DEMO_ARCHIVE);
      setError(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isLive]);

  const activeArchive = isLive
    ? (archive?.goal.id === selectedGoalId ? archive : null)
    : DEMO_ARCHIVE;
  const activeGoal = activeArchive?.goal ?? null;
  const candidates = activeArchive?.candidates ?? [];
  const metaUpgrades = activeArchive?.meta_upgrades ?? [];
  const scoreById = useMemo(
    () => new Map(candidates.filter((c) => c.metric_score !== null).map((c) => [c.id, c.metric_score as number])),
    [candidates],
  );
  const activeCandidates = candidates.filter((c) => c.status === 'PENDING' || c.status === 'RUNNING' || c.status === 'EVALUATING');
  const orbitColors = activeCandidates.slice(0, 6).map((c) => providerColor(c.provider));
  const budgetPct = activeGoal && activeGoal.max_budget_usd > 0
    ? Math.min(100, Math.round((activeGoal.spent_budget_usd / activeGoal.max_budget_usd) * 100))
    : 0;

  const runAction = async (key: string, fn: () => Promise<void>) => {
    if (!isLive) return;
    setBusyAction(key);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Action failed');
    } finally {
      setBusyAction(null);
    }
  };

  return (
    <section className="flex min-w-0 flex-col gap-4" aria-label="RSI Evolution Engine">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <h2 className="eyebrow">Recursive Self-Improvement</h2>
          {!isLive && <span className="chip" data-tone="warn">Demo sample</span>}
          {goals.length > 1 && (
            <select
              aria-label="Select RSI goal"
              disabled={busyAction !== null}
              value={selectedGoalId ?? ''}
              onChange={(e) => {
                const id = e.target.value;
                setSelectedGoalId(id);
                setArchive(null);
                setError(null);
                if (isLive && id) void loadArchive(id);
              }}
              className="field h-8 py-0 text-xs"
            >
              {goals.map((g) => (
                <option key={g.id} value={g.id}>
                  {g.metric_name} · Gen {g.current_generation}
                </option>
              ))}
            </select>
          )}
        </div>
        <button
          type="button"
          onClick={() => setComposerOpen((open) => !open)}
          aria-expanded={composerOpen}
          className={composerOpen ? 'outline-button' : 'cute-button'}
        >
          <Plus className={cx('size-4 transition-transform', composerOpen && 'rotate-45')} />
          {composerOpen ? 'Hide goal contract' : 'New RSI goal'}
        </button>
      </div>

      {error && (
        <div role="alert" className="panel-error flex items-center gap-2 px-3 py-2 text-xs text-bad">
          <CircleAlert className="size-4 shrink-0" />
          <span>{error}</span>
        </div>
      )}

      {composerOpen && (
        <GoalContractForm
          defaultRepoPath={defaultRepoPath}
          disabled={!isLive}
          onCreated={(goal, warning) => {
            setComposerOpen(false);
            if (warning) {
              notify(`Auto-Pilot kickoff warning: ${warning}`, 'info');
            }
            void refreshLive(goal.id);
          }}
        />
      )}

      {loading && !activeGoal && (
        <div className="card p-6 text-center text-sm text-ink-3">Loading RSI evolution scoreboard…</div>
      )}

      {!loading && !activeGoal && (
        <div className="card p-6 text-center">
          <p className="text-sm font-medium text-ink">No RSI goals yet</p>
          <p className="hint mt-1">Create a one-shot goal contract with a pinned evaluator to start safe recursive evolution.</p>
        </div>
      )}

      {activeGoal && (
        <>
          {/* Live Evolution Scoreboard with 3D Sui Droplet */}
          <article className="card relative overflow-hidden p-4" aria-label="Evolution scoreboard">
            <div className="flex flex-wrap items-center gap-4">
              <div className="relative h-28 w-28 shrink-0 rounded-2xl bg-gradient-to-br from-sky-100/70 via-white/40 to-indigo-100/60 ring-1 ring-line dark:from-sky-900/30 dark:via-slate-900/30 dark:to-indigo-900/30">
                <DropletView
                  size="md"
                  config={dropletConfig}
                  status={dropletMoodForGoal(activeGoal, activeCandidates.length)}
                  orbitColors={orbitColors}
                  className="absolute inset-0"
                  label={`RSI evolution droplet for ${activeGoal.metric_name}`}
                />
              </div>

              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="chip" data-tone={goalTone(activeGoal.status)}>
                    {activeGoal.status.replaceAll('_', ' ')}
                  </span>
                  <span className="chip font-mono text-[11px]!" data-tone="accent">
                    Gen {activeGoal.current_generation} · Best {fmtScore(activeGoal.best_score)}
                  </span>
                  <span className="chip" data-tone="good">
                    <ShieldCheck className="mr-1 size-3" />
                    {Object.keys(activeGoal.evaluator_hashes).length} pinned SHA-256
                  </span>
                  {activeCandidates.length > 0 && (
                    <span className="chip" data-tone="iris">
                      <Sparkles className="mr-1 size-3" />
                      {activeCandidates.length} orbiting
                    </span>
                  )}
                  <span className="chip" data-tone={activeGoal.autopilot_enabled ? 'good' : 'idle'}>
                    <Bot className="mr-1 size-3" />
                    Auto-Pilot {activeGoal.autopilot_enabled ? 'ON' : 'OFF'}
                  </span>
                  {activeGoal.preferred_provider && activeGoal.preferred_model && (
                    <span className="chip font-mono text-[10.5px]!" data-tone="iris" title="Durable routing prior applied by meta-loop">
                      Prior: {activeGoal.preferred_provider}/{activeGoal.preferred_model}
                    </span>
                  )}
                </div>
                <h3 className="mt-2 break-words text-base font-semibold text-ink">
                  {activeGoal.metric_name} ({activeGoal.metric_direction === 'MAXIMIZE' ? '↑ maximize' : '↓ minimize'})
                </h3>
                <p className="mt-0.5 break-words text-[13px] text-ink-2">{activeGoal.objective_md}</p>

                <div className="mt-3 grid gap-2 sm:grid-cols-3">
                  <div className="inset px-3 py-2">
                    <div className="eyebrow">Budget used</div>
                    <div className="mt-1 flex items-center justify-between font-mono text-xs text-ink tabular-nums">
                      <span>{formatUsd(activeGoal.spent_budget_usd)} / {formatUsd(activeGoal.max_budget_usd)}</span>
                      <span>{budgetPct}%</span>
                    </div>
                    <div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-sunken">
                      <div
                        className={cx('h-full rounded-full transition-all', budgetPct >= 90 ? 'bg-bad' : budgetPct >= 70 ? 'bg-warn' : 'bg-accent')}
                        style={{ width: `${budgetPct}%` }}
                      />
                    </div>
                  </div>
                  <div className="inset px-3 py-2">
                    <div className="eyebrow">Plateau patience</div>
                    <div className="mt-1 font-mono text-xs text-ink tabular-nums">
                      {activeGoal.stagnant_generations} / {activeGoal.plateau_patience} stagnant gens
                    </div>
                  </div>
                  <div className="inset px-3 py-2">
                    <div className="eyebrow">Evaluator</div>
                    <div className="mt-1 truncate font-mono text-[11.5px] text-ink-2" title={activeGoal.evaluator_command}>
                      {activeGoal.evaluator_command}
                    </div>
                  </div>
                </div>
              </div>

              <div className="flex flex-wrap gap-2 max-md:w-full">
                <button
                  type="button"
                  disabled={!isLive || busyAction !== null || activeGoal.status !== 'ACTIVE'}
                  onClick={() => void runAction('autopilot:toggle', async () => {
                    await api.setRsiAutopilot(activeGoal.id, {
                      enabled: !activeGoal.autopilot_enabled,
                      kickoff: false,
                    });
                    await refreshLive(activeGoal.id);
                  })}
                  className="outline-button disabled:cursor-not-allowed disabled:opacity-60"
                >
                  <Bot className="size-4" />
                  {activeGoal.autopilot_enabled ? 'Auto-Pilot ON' : 'Auto-Pilot OFF'}
                </button>
                <button
                  type="button"
                  disabled={!isLive || busyAction !== null || activeGoal.status !== 'ACTIVE'}
                  onClick={() => void runAction('autopilot:kickoff', async () => {
                    await api.setRsiAutopilot(activeGoal.id, {
                      enabled: true,
                      kickoff: true,
                    });
                    await refreshLive(activeGoal.id);
                  })}
                  className="cute-button disabled:cursor-not-allowed disabled:opacity-60"
                >
                  <Rocket className="size-4" /> Kickoff
                </button>
                <button
                  type="button"
                  disabled={!isLive || busyAction !== null || activeGoal.status !== 'ACTIVE'}
                  onClick={() => void runAction('step', async () => {
                    await api.stepRsiGoal(activeGoal.id);
                    await refreshLive(activeGoal.id);
                  })}
                  className="outline-button disabled:cursor-not-allowed disabled:opacity-60"
                >
                  <StepForward className="size-4" /> Step generation
                </button>
                {(activeGoal.status === 'ACTIVE' || activeGoal.status === 'PAUSED' || activeGoal.status === 'PLATEAU_ESCALATED') && (
                  <button
                    type="button"
                    disabled={!isLive || busyAction !== null}
                    onClick={() => void runAction('pause', async () => {
                      if (activeGoal.status === 'ACTIVE') {
                        await api.pauseRsiGoal(activeGoal.id);
                      } else {
                        await api.resumeRsiGoal(activeGoal.id);
                      }
                      await refreshLive(activeGoal.id);
                    })}
                    className="outline-button disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    {activeGoal.status === 'ACTIVE' ? <PauseCircle className="size-4" /> : <Play className="size-4" />}
                    {activeGoal.status === 'ACTIVE' ? 'Pause' : 'Resume'}
                  </button>
                )}
              </div>
            </div>
          </article>

          {/* Inline SVG Score-vs-Generation Trend Chart */}
          <RsiTrendChart goal={activeGoal} candidates={candidates} />

          {/* Experiment Lineage Archive */}
          <section className="card overflow-hidden" aria-label="Experiment lineage archive">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3">
              <h3 className="section-title">Experiment lineage</h3>
              <span className="hint tabular-nums">{candidates.length} trial{candidates.length === 1 ? '' : 's'}</span>
            </div>
            {candidates.length === 0 ? (
              <p className="p-4 text-xs text-ink-3">No candidate trials registered yet.</p>
            ) : (
              <ul className="divide-y divide-line">
                {candidates.map((cand) => {
                  const parentScore = cand.parent_candidate_id ? scoreById.get(cand.parent_candidate_id) : undefined;
                  const delta = cand.metric_score !== null && parentScore !== undefined ? cand.metric_score - parentScore : null;
                  const improved = delta !== null && (activeGoal.metric_direction === 'MAXIMIZE' ? delta > 0 : delta < 0);
                  const deltaClass = delta === 0 ? 'text-ink-3' : improved ? 'text-good' : 'text-warn';
                  const canPromote = cand.status === 'KEPT' && cand.tcb_intact && cand.invariants_passed;
                  return (
                    <li key={cand.id} className="grid gap-2 px-4 py-3 md:grid-cols-[minmax(0,1fr)_auto] md:items-center">
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="chip font-mono text-[10.5px]!">Gen {cand.generation}</span>
                          <span className="chip" data-tone={cand.strategy === 'EXPLOIT' ? 'accent' : cand.strategy === 'EXPLORE' ? 'iris' : 'warn'}>
                            {cand.strategy}
                          </span>
                          <span className="chip" data-tone={candidateTone(cand.status)}>
                            {cand.status === 'BLOCKED_TCB_VIOLATION' && <ShieldX className="mr-1 size-3" />}
                            {cand.status === 'PROMOTED' && <Award className="mr-1 size-3" />}
                            {cand.status === 'KEPT' && <CheckCircle2 className="mr-1 size-3" />}
                            {cand.status}
                          </span>
                          <span className="font-mono text-[11px] text-ink-3">
                            {cand.provider ?? '—'}/{cand.model ?? '—'}
                          </span>
                          {cand.parent_candidate_id && (
                            <span className="font-mono text-[10.5px] text-ink-3">
                              from {cand.parent_candidate_id}
                            </span>
                          )}
                        </div>
                        <p className="mt-1 break-words text-[13px] font-medium text-ink">{cand.hypothesis}</p>
                        {(cand.promoted_branch || cand.promoted_commit_sha || (cand.holdout_score !== null && cand.holdout_score !== undefined)) && (
                          <div className="mt-1 flex flex-wrap items-center gap-1.5">
                            {cand.promoted_branch && (
                              <span className="chip font-mono text-[10.5px]!" data-tone="good">
                                <GitBranch className="mr-1 size-3" />
                                {cand.promoted_branch}
                                {cand.promoted_commit_sha ? ` @ ${cand.promoted_commit_sha.slice(0, 7)}` : ''}
                              </span>
                            )}
                            {cand.holdout_score !== null && cand.holdout_score !== undefined && (
                              <span className="chip font-mono text-[10.5px]!" data-tone="accent">
                                Holdout {fmtScore(cand.holdout_score)}
                              </span>
                            )}
                          </div>
                        )}
                        {(cand.lesson_md || cand.tcb_violation_detail) && (
                          <p className={cx('mt-0.5 break-words text-xs', cand.tcb_intact ? 'text-ink-2' : 'text-bad')}>
                            {cand.tcb_violation_detail ?? cand.lesson_md}
                          </p>
                        )}
                      </div>
                      <div className="flex flex-wrap items-center gap-3 md:justify-end">
                        <div className="text-right font-mono tabular-nums">
                          <div className="text-sm font-semibold text-ink">{fmtScore(cand.metric_score)}</div>
                          {delta !== null && (
                            <div className={cx('text-[11px]', deltaClass)}>
                              {delta > 0 ? '+' : ''}{fmtScore(delta)}
                            </div>
                          )}
                        </div>
                        {canPromote && (
                          <button
                            type="button"
                            disabled={!isLive || busyAction !== null}
                            onClick={() => void runAction(`promote:${cand.id}`, async () => {
                              await api.promoteRsiCandidate(activeGoal.id, cand.id);
                              await refreshLive(activeGoal.id);
                            })}
                            className="cute-button h-8 px-2.5 text-xs disabled:cursor-not-allowed disabled:opacity-60"
                          >
                            <Award className="size-3.5" /> Promote winner
                          </button>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          {/* Outer Meta-Loop Proposals */}
          <section className="card overflow-hidden" aria-label="Outer meta-loop proposals">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3">
              <h3 className="section-title">Outer meta-loop proposals</h3>
              <span className="hint">Every {activeGoal.meta_loop_interval} generation{activeGoal.meta_loop_interval === 1 ? '' : 's'}</span>
            </div>
            {metaUpgrades.length === 0 ? (
              <p className="p-4 text-xs text-ink-3">Meta-loop proposals appear automatically once a scheduled generation completes.</p>
            ) : (
              <ul className="divide-y divide-line">
                {metaUpgrades.map((up) => {
                  const canDecide =
                    up.status === 'PROPOSED'
                    || up.status === 'VALIDATED'
                    || up.status === 'AWAITING_HUMAN';
                  return (
                    <li key={up.id} className="grid gap-2 px-4 py-3 md:grid-cols-[minmax(0,1fr)_auto] md:items-center">
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="chip font-mono text-[10.5px]!">Gen {up.generation}</span>
                          <span className="chip">{up.upgrade_kind.replaceAll('_', ' ')}</span>
                          <span className="chip" data-tone={metaTone(up.status)}>
                            {up.status === 'AWAITING_HUMAN' ? 'Needs You' : up.status.replaceAll('_', ' ')}
                          </span>
                          <span className="font-mono text-[11px] text-ink-3">{up.target_ref}</span>
                        </div>
                        <p className="mt-1 break-words text-[13px] text-ink">{up.summary}</p>
                      </div>
                      {canDecide && (
                        <div className="flex flex-wrap items-center gap-2 md:justify-end">
                          <button
                            type="button"
                            disabled={!isLive || busyAction !== null}
                            onClick={() => void runAction(`meta:apply:${up.id}`, async () => {
                              await api.applyRsiMetaUpgrade(activeGoal.id, up.id, {
                                approved_by_human: true,
                              });
                              await refreshLive(activeGoal.id);
                            })}
                            className="cute-button h-8 px-2.5 text-xs disabled:cursor-not-allowed disabled:opacity-60"
                          >
                            <CheckCircle2 className="size-3.5" /> Apply
                          </button>
                          <button
                            type="button"
                            disabled={!isLive || busyAction !== null}
                            onClick={() => void runAction(`meta:reject:${up.id}`, async () => {
                              await api.rejectRsiMetaUpgrade(activeGoal.id, up.id);
                              await refreshLive(activeGoal.id);
                            })}
                            className="outline-button h-8 px-2.5 text-xs disabled:cursor-not-allowed disabled:opacity-60"
                          >
                            <XCircle className="size-3.5" /> Reject
                          </button>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        </>
      )}
    </section>
  );
}
