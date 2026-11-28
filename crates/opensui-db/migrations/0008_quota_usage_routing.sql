-- 0008_quota_usage_routing.sql
-- OpenSUI AI quota telemetry, exact usage ledger, cost governance, routing audit,
-- usage-limit recovery, provider failure holds, and pricing overrides.
--
-- Migration boundary rule: this migration may foreign-key only into 0001/0002
-- tables or tables created here. Mission/parity/ticket ids are therefore indexed
-- TEXT attribution columns without cross-migration foreign keys.

CREATE TABLE IF NOT EXISTS provider_accounts (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    environment_id TEXT NOT NULL DEFAULT 'local',
    label TEXT,
    email TEXT,
    workspace_id TEXT,
    plan TEXT,
    auth_kind TEXT NOT NULL,
    credential_ref TEXT,
    credential_fingerprint TEXT,
    pool_strategy TEXT NOT NULL DEFAULT 'LEAST_LOADED',
    interactive_reserve_percent REAL NOT NULL DEFAULT 20.0,
    enabled INTEGER NOT NULL DEFAULT 1,
    health_state TEXT NOT NULL DEFAULT 'UNKNOWN',
    health_message TEXT,
    last_probe_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, environment_id, credential_fingerprint)
);

CREATE INDEX IF NOT EXISTS idx_provider_accounts_provider_enabled
    ON provider_accounts(provider, enabled);
CREATE INDEX IF NOT EXISTS idx_provider_accounts_workspace
    ON provider_accounts(workspace_id);
CREATE INDEX IF NOT EXISTS idx_provider_accounts_email
    ON provider_accounts(email);

CREATE TABLE IF NOT EXISTS quota_snapshots (
    id TEXT PRIMARY KEY,
    provider_account_id TEXT NOT NULL REFERENCES provider_accounts(id) ON DELETE CASCADE,
    checked_at TEXT NOT NULL,
    windows_json TEXT NOT NULL,
    reset_credits_json TEXT,
    zero_spend_cap INTEGER NOT NULL DEFAULT 0,
    evidence TEXT NOT NULL,
    unavailable_json TEXT,
    raw_hash TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_quota_snapshots_account_time
    ON quota_snapshots(provider_account_id, checked_at DESC);
CREATE INDEX IF NOT EXISTS idx_quota_snapshots_evidence
    ON quota_snapshots(evidence, checked_at DESC);

CREATE TABLE IF NOT EXISTS quota_latest (
    provider_account_id TEXT PRIMARY KEY REFERENCES provider_accounts(id) ON DELETE CASCADE,
    snapshot_id TEXT NOT NULL REFERENCES quota_snapshots(id) ON DELETE CASCADE,
    windows_json TEXT NOT NULL,
    worst_remaining_percent REAL,
    next_reset_at TEXT,
    pace_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS usage_ledger (
    id TEXT PRIMARY KEY,
    occurred_at TEXT NOT NULL,

    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    run_id TEXT,
    turn_seq INTEGER,
    delegated_task_id TEXT REFERENCES delegated_tasks(id) ON DELETE SET NULL,
    mission_id TEXT,
    parity_item_id TEXT,
    ticket_id TEXT,
    pr_url TEXT,

    provider TEXT NOT NULL,
    provider_account_id TEXT REFERENCES provider_accounts(id) ON DELETE SET NULL,
    provider_instance_id TEXT,
    provider_session_id TEXT,
    native_session_id TEXT,
    requested_model TEXT NOT NULL,
    executed_model TEXT,
    reasoning_effort TEXT,
    service_tier TEXT,

    uncached_input_tokens INTEGER NOT NULL DEFAULT 0,
    cached_input_tokens INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
    cache_creation_1h_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,

    cost_usd REAL NOT NULL DEFAULT 0,
    cost_source TEXT NOT NULL DEFAULT 'UNPRICED',
    input_cost_usd REAL,
    cache_read_cost_usd REAL,
    cache_write_cost_usd REAL,
    output_cost_usd REAL,
    speed_premium_usd REAL NOT NULL DEFAULT 0,
    cache_savings_usd REAL NOT NULL DEFAULT 0,

    usage_status TEXT NOT NULL DEFAULT 'COMPLETE',
    usage_scope TEXT NOT NULL DEFAULT 'MAIN_AGENT',
    attribution_confidence TEXT NOT NULL DEFAULT 'EXACT',
    dedupe_key TEXT,
    source_event_id TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    UNIQUE(provider, dedupe_key)
);

CREATE INDEX IF NOT EXISTS idx_usage_ledger_time ON usage_ledger(occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_agent_time ON usage_ledger(agent_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_thread_turn ON usage_ledger(thread_id, turn_seq);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_mission ON usage_ledger(mission_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_parity_item ON usage_ledger(parity_item_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_ticket ON usage_ledger(ticket_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_pr_url ON usage_ledger(pr_url, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_account_time ON usage_ledger(provider_account_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_usage_ledger_dedupe ON usage_ledger(provider, dedupe_key);

CREATE TABLE IF NOT EXISTS budget_policies (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    scope_type TEXT NOT NULL DEFAULT 'GLOBAL',
    scope_id TEXT,
    warn_percent REAL NOT NULL DEFAULT 70.0,
    throttle_percent REAL NOT NULL DEFAULT 85.0,
    hard_stop_percent REAL NOT NULL DEFAULT 95.0,
    interactive_reserve_percent REAL NOT NULL DEFAULT 20.0,
    monthly_cost_cap_usd REAL,
    mission_cost_cap_usd REAL,
    ticket_cost_cap_usd REAL,
    allow_overage INTEGER NOT NULL DEFAULT 0,
    allow_reset_credit_redeem TEXT NOT NULL DEFAULT 'ASK',
    deferrable_batch_reset_margin_seconds INTEGER NOT NULL DEFAULT 1800,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_budget_policies_scope
    ON budget_policies(scope_type, scope_id, enabled);

CREATE TABLE IF NOT EXISTS routing_decisions (
    id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    priority_class TEXT NOT NULL,
    task_role TEXT NOT NULL,
    agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    delegated_task_id TEXT REFERENCES delegated_tasks(id) ON DELETE SET NULL,
    mission_id TEXT,
    parity_item_id TEXT,
    ticket_id TEXT,
    chosen_provider TEXT NOT NULL,
    chosen_provider_account_id TEXT REFERENCES provider_accounts(id) ON DELETE SET NULL,
    chosen_model TEXT NOT NULL,
    backup_chain_json TEXT NOT NULL DEFAULT '[]',
    guard_state TEXT NOT NULL,
    score REAL,
    explanation_json TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'system'
);

CREATE INDEX IF NOT EXISTS idx_routing_decisions_time ON routing_decisions(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_routing_decisions_thread ON routing_decisions(thread_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_routing_decisions_mission ON routing_decisions(mission_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_routing_decisions_ticket ON routing_decisions(ticket_id, created_at DESC);

CREATE TABLE IF NOT EXISTS usage_limit_recoveries (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    provider_account_id TEXT REFERENCES provider_accounts(id) ON DELETE SET NULL,
    model TEXT NOT NULL,
    failure_class TEXT NOT NULL,
    reset_at TEXT,
    auto_resume INTEGER NOT NULL DEFAULT 1,
    snooze_until TEXT,
    state TEXT NOT NULL DEFAULT 'ARMED',
    arm_key TEXT NOT NULL UNIQUE,
    resume_key TEXT UNIQUE,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_usage_limit_recoveries_due
    ON usage_limit_recoveries(state, reset_at);
CREATE INDEX IF NOT EXISTS idx_usage_limit_recoveries_thread
    ON usage_limit_recoveries(thread_id, state);

CREATE TABLE IF NOT EXISTS provider_failure_holds (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    provider_account_id TEXT REFERENCES provider_accounts(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    cause_code TEXT NOT NULL,
    ends_at TEXT,
    spent INTEGER NOT NULL DEFAULT 0,
    refused INTEGER NOT NULL DEFAULT 0,
    not_offered INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, provider_account_id, model)
);

CREATE INDEX IF NOT EXISTS idx_provider_failure_holds_end
    ON provider_failure_holds(ends_at);

CREATE TABLE IF NOT EXISTS usage_price_overrides (
    id TEXT PRIMARY KEY,
    provider TEXT,
    model TEXT NOT NULL,
    map_to_model TEXT,
    input_cost_per_million_usd REAL,
    output_cost_per_million_usd REAL,
    cache_read_cost_per_million_usd REAL,
    cache_write_cost_per_million_usd REAL,
    cache_write_1h_cost_per_million_usd REAL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, model)
);
