-- 0033_rsi_evolution_engine.sql
-- Additive Phase 3 schema for the Native Recursive Self-Improvement (RSI) Engine:
--   1. rsi_goals: immutable pinned evaluator contract, frozen TCB prefixes, budgets, and evolution state.
--   2. rsi_candidates: generational lineage, exploit/explore strategy, verified scores, and TCB audit outcome.
--   3. rsi_meta_upgrades: outer meta-loop proposals (Wiki lessons, routing priors, skills/playbooks, human-gated core PRs).

CREATE TABLE IF NOT EXISTS rsi_goals (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL UNIQUE REFERENCES missions(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    repo_path TEXT NOT NULL,
    base_commit_sha TEXT,
    objective_md TEXT NOT NULL,
    metric_name TEXT NOT NULL,
    metric_direction TEXT NOT NULL
        CHECK (metric_direction IN ('MAXIMIZE', 'MINIMIZE')),
    target_score REAL,
    evaluator_command TEXT NOT NULL,
    evaluator_paths_json TEXT NOT NULL DEFAULT '[]',
    evaluator_hashes_json TEXT NOT NULL DEFAULT '{}',
    frozen_tcb_paths_json TEXT NOT NULL DEFAULT '[]',
    hard_invariants_json TEXT NOT NULL DEFAULT '[]',
    max_generations INTEGER NOT NULL DEFAULT 10,
    parallel_candidates INTEGER NOT NULL DEFAULT 2,
    plateau_patience INTEGER NOT NULL DEFAULT 3,
    max_budget_usd REAL NOT NULL DEFAULT 10.0,
    spent_budget_usd REAL NOT NULL DEFAULT 0.0,
    meta_loop_interval INTEGER NOT NULL DEFAULT 3,
    status TEXT NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN (
            'ACTIVE',
            'PAUSED',
            'TARGET_REACHED',
            'PLATEAU_ESCALATED',
            'BUDGET_EXHAUSTED',
            'COMPLETED',
            'FAILED'
        )),
    best_candidate_id TEXT,
    best_score REAL,
    current_generation INTEGER NOT NULL DEFAULT 0,
    stagnant_generations INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rsi_candidates (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES rsi_goals(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    parent_candidate_id TEXT REFERENCES rsi_candidates(id) ON DELETE SET NULL,
    strategy TEXT NOT NULL
        CHECK (strategy IN ('EXPLOIT', 'EXPLORE', 'META_UPGRADE')),
    hypothesis TEXT NOT NULL,
    provider TEXT,
    model TEXT,
    delegated_task_id TEXT,
    worktree_branch TEXT,
    commit_sha TEXT,
    diff_checkpoint_ref TEXT,
    metric_score REAL,
    invariants_passed INTEGER NOT NULL DEFAULT 0,
    tcb_intact INTEGER NOT NULL DEFAULT 1,
    tcb_violation_detail TEXT,
    verifier_evidence_json TEXT,
    status TEXT NOT NULL DEFAULT 'PENDING'
        CHECK (status IN (
            'PENDING',
            'RUNNING',
            'EVALUATING',
            'KEPT',
            'DISCARDED',
            'FAILED',
            'BLOCKED_TCB_VIOLATION',
            'PROMOTED'
        )),
    lesson_md TEXT,
    cost_usd REAL NOT NULL DEFAULT 0.0,
    created_at TEXT NOT NULL,
    completed_at TEXT
);

CREATE TABLE IF NOT EXISTS rsi_meta_upgrades (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES rsi_goals(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    upgrade_kind TEXT NOT NULL
        CHECK (upgrade_kind IN (
            'WIKI_EXPERIMENT_LESSON',
            'SKILL_UPDATE',
            'PLAYBOOK_UPDATE',
            'ROUTING_PRIOR',
            'CORE_PR_PROPOSAL'
        )),
    target_ref TEXT NOT NULL,
    summary TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    holdout_baseline_score REAL,
    holdout_candidate_score REAL,
    status TEXT NOT NULL DEFAULT 'PROPOSED'
        CHECK (status IN (
            'PROPOSED',
            'VALIDATED',
            'PROMOTED',
            'REJECTED',
            'AWAITING_HUMAN'
        )),
    attention_item_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(goal_id, generation, upgrade_kind)
);

CREATE INDEX IF NOT EXISTS ix_rsi_goals_status_updated
    ON rsi_goals(status, updated_at DESC);

CREATE INDEX IF NOT EXISTS ix_rsi_candidates_goal_gen
    ON rsi_candidates(goal_id, generation DESC);

CREATE INDEX IF NOT EXISTS ix_rsi_candidates_goal_status_score
    ON rsi_candidates(goal_id, status, metric_score);

CREATE INDEX IF NOT EXISTS ix_rsi_meta_upgrades_goal_status_gen
    ON rsi_meta_upgrades(goal_id, status, generation DESC);
