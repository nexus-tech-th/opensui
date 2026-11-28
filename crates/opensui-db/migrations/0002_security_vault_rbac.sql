-- 0002_security_vault_rbac.sql
-- OpenSUI Security Foundation: Sandbox Policies, Secret Requests (no raw secrets!), Risk Decisions, Hash-Chained Audit & RBAC Principals

CREATE TABLE IF NOT EXISTS sandbox_policies (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    minimum_tier INTEGER NOT NULL DEFAULT 0,
    path_policy_json TEXT NOT NULL DEFAULT '{}',
    network_policy_json TEXT NOT NULL DEFAULT '{}',
    command_policy_json TEXT NOT NULL DEFAULT '{}',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS execution_environments (
    id TEXT PRIMARY KEY,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    delegated_task_id TEXT REFERENCES delegated_tasks(id) ON DELETE SET NULL,
    sandbox_tier INTEGER NOT NULL DEFAULT 0,
    runtime TEXT NOT NULL,
    policy_id TEXT REFERENCES sandbox_policies(id) ON DELETE SET NULL,
    container_image TEXT,
    network_profile TEXT,
    started_at TEXT NOT NULL,
    ended_at TEXT,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);

-- NEVER store raw secret values here; values live exclusively in opensui-vault.
CREATE TABLE IF NOT EXISTS secret_requests (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    turn_item_id TEXT,
    requester_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    label TEXT NOT NULL,
    reason TEXT NOT NULL,
    delivery TEXT NOT NULL,
    scope_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL,
    expires_at TEXT,
    consumed_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS secret_usage_events (
    id TEXT PRIMARY KEY,
    secret_request_id TEXT REFERENCES secret_requests(id) ON DELETE SET NULL,
    secret_ref_hash TEXT NOT NULL,
    action TEXT NOT NULL,
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    sandbox_tier INTEGER,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS command_risk_decisions (
    id TEXT PRIMARY KEY,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    command_hash TEXT NOT NULL,
    command_redacted TEXT NOT NULL,
    risk_level TEXT NOT NULL,
    reasons_json TEXT NOT NULL DEFAULT '[]',
    policy_version TEXT NOT NULL,
    approval_id TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    target_type TEXT,
    target_id TEXT,
    thread_id TEXT,
    agent_id TEXT,
    environment_id TEXT NOT NULL DEFAULT 'local',
    payload_json TEXT NOT NULL DEFAULT '{}',
    previous_hash TEXT,
    event_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS principals (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    external_subject TEXT,
    disabled_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS role_assignments (
    id TEXT PRIMARY KEY,
    principal_id TEXT NOT NULL REFERENCES principals(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    scope TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    granted_by TEXT,
    expires_at TEXT,
    created_at TEXT NOT NULL
);
