-- 0035_multi_machine_linked_environments.sql
-- Additive schema for Suite 2: Multi-Machine Linked Environments,
-- cross-machine delegation provenance/non-chaining, agent target machines,
-- and distributed RSI goals.
--
-- Security invariant: raw remote machine tokens are NEVER stored in SQLite.
-- `auth_secret_ref` holds ONLY an opaque opensui-vault secret ID.

ALTER TABLE linked_environments ADD COLUMN auth_secret_ref TEXT;
ALTER TABLE linked_environments ADD COLUMN remote_host_capabilities_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE linked_environments ADD COLUMN last_probed_at TEXT;

ALTER TABLE delegated_tasks ADD COLUMN target_environment_id TEXT;
ALTER TABLE delegated_tasks ADD COLUMN remote_task_id TEXT;
ALTER TABLE delegated_tasks ADD COLUMN remote_thread_id TEXT;
ALTER TABLE delegated_tasks ADD COLUMN origin_environment_id TEXT;
ALTER TABLE delegated_tasks ADD COLUMN origin_link_id TEXT;

ALTER TABLE agents ADD COLUMN target_environment_id TEXT;

ALTER TABLE rsi_goals ADD COLUMN target_environment_id TEXT;

CREATE INDEX IF NOT EXISTS idx_linked_environments_dir_status
    ON linked_environments(direction, status);

CREATE INDEX IF NOT EXISTS idx_delegated_tasks_target_env
    ON delegated_tasks(target_environment_id)
    WHERE target_environment_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_delegated_tasks_origin_link
    ON delegated_tasks(origin_link_id)
    WHERE origin_link_id IS NOT NULL;
