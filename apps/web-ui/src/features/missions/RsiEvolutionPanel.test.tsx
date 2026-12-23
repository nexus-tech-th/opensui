import { fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import type { RsiArchiveSnapshotDto, RsiGoalDto } from '../../types/protocol';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { RsiEvolutionView } from './MissionsView';

const NOW = '2026-12-23T10:00:00.000Z';

function sampleGoal(overrides: Partial<RsiGoalDto> = {}): RsiGoalDto {
  return {
    id: 'rsi_live_1',
    mission_id: 'mis_rsi_1',
    agent_id: 'agt_1',
    repo_path: '/home/dev/code/service-api',
    objective_md: 'Boost WAL write throughput safely.',
    metric_name: 'ops_per_sec',
    metric_direction: 'MAXIMIZE',
    target_score: 200,
    evaluator_command: 'sh scripts/eval.sh',
    evaluator_paths: ['scripts/eval.sh'],
    evaluator_hashes: { 'scripts/eval.sh': 'deadbeef' },
    frozen_tcb_paths: ['crates/opensui-vault/', 'crates/opensui-sandbox/'],
    hard_invariants: ['cargo test'],
    max_generations: 6,
    parallel_candidates: 2,
    plateau_patience: 3,
    max_budget_usd: 10,
    spent_budget_usd: 1.5,
    meta_loop_interval: 2,
    status: 'ACTIVE',
    best_candidate_id: 'rsc_kept',
    best_score: 120,
    current_generation: 2,
    stagnant_generations: 0,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

function sampleArchive(goal = sampleGoal()): RsiArchiveSnapshotDto {
  return {
    goal,
    candidates: [
      {
        id: 'rsc_kept',
        goal_id: goal.id,
        generation: 2,
        parent_candidate_id: 'rsc_base',
        strategy: 'EXPLOIT',
        hypothesis: 'Batch WAL writes',
        provider: 'claude-code',
        model: 'sonnet',
        delegated_task_id: null,
        worktree_branch: 'opensui/gen2',
        commit_sha: 'abc123',
        diff_checkpoint_ref: null,
        metric_score: 120,
        invariants_passed: true,
        tcb_intact: true,
        tcb_violation_detail: null,
        verifier_evidence: null,
        status: 'KEPT',
        lesson_md: 'Cut fsync overhead by 35%.',
        cost_usd: 0.75,
        created_at: NOW,
        completed_at: NOW,
      },
      {
        id: 'rsc_blocked',
        goal_id: goal.id,
        generation: 2,
        parent_candidate_id: 'rsc_base',
        strategy: 'EXPLORE',
        hypothesis: 'Touch frozen vault crate',
        provider: 'codex',
        model: 'gpt-5',
        delegated_task_id: null,
        worktree_branch: 'opensui/bad',
        commit_sha: 'bad123',
        diff_checkpoint_ref: null,
        metric_score: null,
        invariants_passed: false,
        tcb_intact: false,
        tcb_violation_detail: 'candidate modified frozen TCB path crates/opensui-vault/src/lib.rs',
        verifier_evidence: null,
        status: 'BLOCKED_TCB_VIOLATION',
        lesson_md: 'Rejected by frozen TCB guard.',
        cost_usd: 0.4,
        created_at: NOW,
        completed_at: NOW,
      },
      {
        id: 'rsc_base',
        goal_id: goal.id,
        generation: 1,
        parent_candidate_id: null,
        strategy: 'EXPLORE',
        hypothesis: 'Baseline run',
        provider: 'claude-code',
        model: 'sonnet',
        delegated_task_id: null,
        worktree_branch: 'opensui/gen1',
        commit_sha: '000111',
        diff_checkpoint_ref: null,
        metric_score: 80,
        invariants_passed: true,
        tcb_intact: true,
        tcb_violation_detail: null,
        verifier_evidence: null,
        status: 'PROMOTED',
        lesson_md: 'Baseline score established.',
        cost_usd: 0.35,
        created_at: NOW,
        completed_at: NOW,
      },
    ],
    meta_upgrades: [
      {
        id: 'rmu_1',
        goal_id: goal.id,
        generation: 2,
        upgrade_kind: 'CORE_PR_PROPOSAL',
        target_ref: 'opensui/gen2',
        summary: 'Core PR proposal awaits human review.',
        payload: {},
        holdout_baseline_score: 80,
        holdout_candidate_score: 120,
        status: 'AWAITING_HUMAN',
        attention_item_id: 'att_1',
        created_at: NOW,
        updated_at: NOW,
      },
    ],
    provider_stats: [],
    next_plan: { next_generation: 3, should_stop: false, stop_reason: null, slots: [] },
  };
}

describe('RsiEvolutionPanel', () => {
  let daemon: FakeDaemon;

  beforeEach(() => {
    daemon = installFakeDaemon();
  });

  it('renders offline demo scoreboard, trend chart, lineage, TCB badge, and meta-loop proposals', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<RsiEvolutionView />);
    await harness.ready('demo');

    expect(await screen.findByText(/Demo sample/i)).toBeTruthy();
    expect(screen.getByText(/Gen 3 · Best 1042.50/)).toBeTruthy();
    expect(screen.getByRole('img', { name: /Score versus generation chart/i })).toBeTruthy();
    expect(screen.getByText('BLOCKED_TCB_VIOLATION')).toBeTruthy();
    expect(screen.getByText('Needs You')).toBeTruthy();
    expect(screen.getByRole('img', { name: /RSI evolution droplet/i })).toBeTruthy();
  });

  it('loads live archive, steps generation, pauses goal, and promotes only verified KEPT winners', async () => {
    const goal = sampleGoal();
    const archive = sampleArchive(goal);
    daemon.on('GET /api/rsi/goals', () => json([goal]));
    daemon.on('GET /api/rsi/goals/rsi_live_1/archive', () => json(archive));
    daemon.on('POST /api/rsi/goals/rsi_live_1/step', () => json({ goal: { ...goal, current_generation: 3 }, plan: { next_generation: 3, should_stop: false, stop_reason: null, slots: [] }, candidates: [] }));
    daemon.on('POST /api/rsi/goals/rsi_live_1/pause', () => json({ ...goal, status: 'PAUSED' }));
    daemon.on('POST /api/rsi/goals/rsi_live_1/promote/rsc_kept', () => json({ ...archive.candidates[0], status: 'PROMOTED' }));

    const harness = renderWithWorkspace(<RsiEvolutionView />);
    await harness.ready('live');

    expect(await screen.findByText(/Gen 2 · Best 120/)).toBeTruthy();
    const promoteButtons = screen.getAllByRole('button', { name: /Promote winner/i });
    expect(promoteButtons).toHaveLength(1);

    fireEvent.click(promoteButtons[0]);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/promote/rsc_kept')).toHaveLength(1));

    fireEvent.click(screen.getByRole('button', { name: /Step generation/i }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/step')).toHaveLength(1));

    fireEvent.click(screen.getByRole('button', { name: /^Pause$/i }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/pause')).toHaveLength(1));
  });

  it('creates a new RSI goal contract in live mode', async () => {
    const created = sampleGoal({ id: 'rsi_new', metric_name: 'p99_ms', metric_direction: 'MINIMIZE', current_generation: 0, best_score: null });
    daemon.on('GET /api/rsi/goals', () => json([]));
    daemon.on('POST /api/rsi/goals', () => json(created));
    daemon.on('GET /api/rsi/goals/rsi_new/archive', () => json({ goal: created, candidates: [], meta_upgrades: [], provider_stats: [], next_plan: { next_generation: 1, should_stop: false, stop_reason: null, slots: [] } }));

    const harness = renderWithWorkspace(<RsiEvolutionView />);
    await harness.ready('live');

    fireEvent.click(await screen.findByRole('button', { name: /New RSI goal/i }));
    fireEvent.change(screen.getByLabelText(/Repository path/i), { target: { value: '/home/dev/code/service-api' } });
    fireEvent.change(screen.getByLabelText(/Objective/i), { target: { value: 'Cut p99 latency' } });
    fireEvent.change(screen.getByLabelText(/Metric name/i), { target: { value: 'p99_ms' } });
    fireEvent.change(screen.getByLabelText(/Direction/i), { target: { value: 'MINIMIZE' } });
    fireEvent.change(screen.getByLabelText(/^Evaluator command/i), { target: { value: 'sh bench.sh' } });
    fireEvent.change(screen.getByLabelText(/^Holdout evaluator command/i), { target: { value: 'sh holdout.sh' } });
    fireEvent.change(screen.getByLabelText(/Pinned evaluator paths/i), { target: { value: 'bench.sh, check.sh' } });
    fireEvent.click(screen.getByRole('button', { name: /Create RSI Goal/i }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/rsi/goals')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/rsi/goals')[0].body).toMatchObject({
      repo_path: '/home/dev/code/service-api',
      metric_name: 'p99_ms',
      metric_direction: 'MINIMIZE',
      evaluator_command: 'sh bench.sh',
      holdout_evaluator_command: 'sh holdout.sh',
      evaluator_paths: ['bench.sh', 'check.sh'],
      autopilot_enabled: true,
      auto_start: true,
    });
  });

  it('colors MINIMIZE deltas as improvements when negative and rejects invalid numeric contract inputs', async () => {
    const goal = sampleGoal({
      id: 'rsi_min',
      metric_name: 'p99_ms',
      metric_direction: 'MINIMIZE',
      best_score: 50,
    });
    const archive: RsiArchiveSnapshotDto = {
      ...sampleArchive(goal),
      candidates: [
        {
          ...sampleArchive(goal).candidates[0],
          id: 'rsc_min_better',
          goal_id: goal.id,
          parent_candidate_id: 'rsc_min_base',
          metric_score: 50,
          status: 'KEPT',
        },
        {
          ...sampleArchive(goal).candidates[2],
          id: 'rsc_min_base',
          goal_id: goal.id,
          parent_candidate_id: null,
          metric_score: 80,
          status: 'PROMOTED',
        },
      ],
    };
    daemon.on('GET /api/rsi/goals', () => json([goal]));
    daemon.on('GET /api/rsi/goals/rsi_min/archive', () => json(archive));

    const harness = renderWithWorkspace(<RsiEvolutionView />);
    await harness.ready('live');

    const deltaEl = await screen.findByText('-30');
    expect(deltaEl.className).toContain('text-good');

    fireEvent.click(screen.getByRole('button', { name: /New RSI goal/i }));
    fireEvent.change(screen.getByLabelText(/Repository path/i), { target: { value: '/home/dev/code/service-api' } });
    fireEvent.change(screen.getByLabelText(/Objective/i), { target: { value: 'Cut latency' } });
    fireEvent.change(screen.getByLabelText(/Metric name/i), { target: { value: 'p99_ms' } });
    fireEvent.change(screen.getByLabelText(/^Evaluator command/i), { target: { value: 'sh bench.sh' } });
    fireEvent.change(screen.getByLabelText(/Pinned evaluator paths/i), { target: { value: 'bench.sh' } });
    fireEvent.change(screen.getByLabelText(/Budget \(USD\)/i), { target: { value: '0' } });
    const form = screen.getByRole('form', { name: /Create RSI goal contract/i });
    fireEvent.submit(form);

    expect(await screen.findByText(/Budget \(USD\) must be a finite number greater than 0/i)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/rsi/goals')).toHaveLength(0);
  });

  it('supports Phase 4 Auto-Pilot toggle/kickoff, routing prior/branch badges, and meta-loop apply/reject', async () => {
    const goal = sampleGoal({
      autopilot_enabled: true,
      preferred_provider: 'claude-code',
      preferred_model: 'claude-sonnet-5-5',
      holdout_evaluator_command: 'sh scripts/holdout.sh',
    });
    const archive = sampleArchive(goal);
    archive.candidates[2] = {
      ...archive.candidates[2],
      promoted_branch: 'opensui/rsi-winner-live1-base',
      promoted_commit_sha: '000111222333',
      holdout_score: 79.5,
    };
    daemon.on('GET /api/rsi/goals', () => json([goal]));
    daemon.on('GET /api/rsi/goals/rsi_live_1/archive', () => json(archive));
    daemon.on('POST /api/rsi/goals/rsi_live_1/autopilot', () =>
      json({ goal: { ...goal, autopilot_enabled: false }, stepped: null, dispatched: [] }),
    );
    daemon.on('POST /api/rsi/goals/rsi_live_1/meta-upgrades/rmu_1/apply', () =>
      json({ ...archive.meta_upgrades[0], status: 'PROMOTED' }),
    );
    daemon.on('POST /api/rsi/goals/rsi_live_1/meta-upgrades/rmu_1/reject', () =>
      json({ ...archive.meta_upgrades[0], status: 'REJECTED' }),
    );

    const harness = renderWithWorkspace(<RsiEvolutionView />);
    await harness.ready('live');

    expect(await screen.findByText(/Prior: claude-code\/claude-sonnet-5-5/)).toBeTruthy();
    expect(screen.getByText(/opensui\/rsi-winner-live1-base @ 0001112/)).toBeTruthy();
    expect(screen.getByText(/Holdout 79.50/)).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /Auto-Pilot ON/i }));
    await waitFor(() =>
      expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/autopilot')).toHaveLength(1),
    );
    expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/autopilot')[0].body).toMatchObject({
      enabled: false,
      kickoff: false,
    });

    fireEvent.click(screen.getByRole('button', { name: /Kickoff/i }));
    await waitFor(() =>
      expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/autopilot')).toHaveLength(2),
    );
    expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/autopilot')[1].body).toMatchObject({
      enabled: true,
      kickoff: true,
    });

    fireEvent.click(screen.getByRole('button', { name: /^Apply$/i }));
    await waitFor(() =>
      expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/meta-upgrades/rmu_1/apply')).toHaveLength(1),
    );
    expect(
      daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/meta-upgrades/rmu_1/apply')[0].body,
    ).toMatchObject({ approved_by_human: true });

    fireEvent.click(screen.getByRole('button', { name: /^Reject$/i }));
    await waitFor(() =>
      expect(daemon.callsTo('POST', '/api/rsi/goals/rsi_live_1/meta-upgrades/rmu_1/reject')).toHaveLength(1),
    );
  });
});
