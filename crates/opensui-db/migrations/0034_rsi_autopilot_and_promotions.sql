-- 0034_rsi_autopilot_and_promotions.sql
-- Additive Phase 4 schema for True 24/7 Auto-Pilot RSI, real Git branch promotions,
-- holdout anti-overfitting evaluation, and durable meta-loop routing priors.

ALTER TABLE rsi_goals ADD COLUMN autopilot_enabled INTEGER NOT NULL DEFAULT 1;
ALTER TABLE rsi_goals ADD COLUMN holdout_evaluator_command TEXT;
ALTER TABLE rsi_goals ADD COLUMN preferred_provider TEXT;
ALTER TABLE rsi_goals ADD COLUMN preferred_model TEXT;

ALTER TABLE rsi_candidates ADD COLUMN promoted_branch TEXT;
ALTER TABLE rsi_candidates ADD COLUMN promoted_commit_sha TEXT;
ALTER TABLE rsi_candidates ADD COLUMN holdout_score REAL;

ALTER TABLE rsi_meta_upgrades ADD COLUMN claimed_at TEXT;

CREATE INDEX IF NOT EXISTS ix_rsi_candidates_delegated_task
    ON rsi_candidates(delegated_task_id)
    WHERE delegated_task_id IS NOT NULL;
