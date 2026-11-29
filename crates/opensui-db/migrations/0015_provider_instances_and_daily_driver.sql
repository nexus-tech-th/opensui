-- 0015_provider_instances_and_daily_driver.sql
-- Provider instance metadata and daily-driver execution selection. This table is
-- strictly non-secret: API keys, OAuth tokens, and session material are never stored here.

CREATE TABLE IF NOT EXISTS provider_instances (
    id TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    auth_method TEXT NOT NULL DEFAULT 'cli_hosted',
    auth_state TEXT NOT NULL DEFAULT 'signed_out',
    account_label TEXT,
    base_url TEXT,
    default_model TEXT,
    default_reasoning_effort TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    is_default INTEGER NOT NULL DEFAULT 0,
    has_api_key INTEGER NOT NULL DEFAULT 0,
    api_key_env_var TEXT,
    last_checked_at TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_provider_instances_provider_enabled
    ON provider_instances(provider_id, enabled, is_default DESC);

ALTER TABLE threads ADD COLUMN provider_instance_id TEXT;
ALTER TABLE agents ADD COLUMN primary_provider_instance_id TEXT;

CREATE INDEX IF NOT EXISTS idx_threads_project_updated
    ON threads(project_id, updated_at DESC);
