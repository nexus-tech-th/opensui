-- 0001_agents_threads_core.sql
-- OpenSUI Phase 1 Core: Agents, Durable Threads, Delegation Lineage, Checkpoints, Mailbox, Events/Outbox

CREATE TABLE IF NOT EXISTS agents (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    role_title TEXT NOT NULL,
    execution_role TEXT NOT NULL DEFAULT 'ORCHESTRATOR',
    workspace_path TEXT NOT NULL,
    standing_instructions TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'IDLE',
    droplet_config_json TEXT NOT NULL,
    primary_provider TEXT NOT NULL,
    primary_model TEXT NOT NULL,
    reasoning_effort TEXT NOT NULL DEFAULT 'high',
    backup_models_json TEXT NOT NULL DEFAULT '[]',
    delegation_policy_json TEXT NOT NULL DEFAULT '{}',
    access_policy TEXT NOT NULL DEFAULT 'ASK_FIRST',
    busy_message_mode TEXT NOT NULL DEFAULT 'QUEUE',
    handoff_token_cap INTEGER NOT NULL DEFAULT 16000,
    auto_compact_threshold_pct INTEGER NOT NULL DEFAULT 75,
    hidden_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS threads (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    project_id TEXT,
    parent_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    relationship_to_parent TEXT NOT NULL DEFAULT 'root',
    title TEXT NOT NULL,
    work_state TEXT NOT NULL DEFAULT 'idle',
    runtime_instructions_profile TEXT NOT NULL DEFAULT 'orchestrator',
    permission_ceiling TEXT NOT NULL DEFAULT 'ASK_FIRST',
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    reasoning_effort TEXT NOT NULL DEFAULT 'high',
    provider_session_id TEXT,
    session_epoch INTEGER NOT NULL DEFAULT 1,
    repo_path TEXT,
    worktree_path TEXT,
    worktree_branch TEXT,
    context_tokens_used INTEGER NOT NULL DEFAULT 0,
    context_tokens_limit INTEGER NOT NULL DEFAULT 200000,
    last_user_activity_at TEXT,
    last_turn_activity_at TEXT,
    last_background_wakeup_at TEXT,
    rate_limit_reset_at TEXT,
    settled_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_threads_agent ON threads(agent_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_threads_parent ON threads(parent_thread_id);

CREATE TABLE IF NOT EXISTS thread_messages (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    session_epoch INTEGER NOT NULL,
    role TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'user',
    content TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    UNIQUE(thread_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_thread_messages_thread_seq ON thread_messages(thread_id, seq ASC);

CREATE TABLE IF NOT EXISTS delegated_tasks (
    id TEXT PRIMARY KEY,
    client_request_id TEXT UNIQUE,
    parent_thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    child_thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    title TEXT NOT NULL,
    task_prompt TEXT NOT NULL,
    isolation TEXT NOT NULL DEFAULT 'shared',
    target_paths_json TEXT NOT NULL DEFAULT '[]',
    verify_command TEXT,
    max_retries INTEGER NOT NULL DEFAULT 3,
    retry_count INTEGER NOT NULL DEFAULT 0,
    output_schema_json TEXT,
    work_state TEXT NOT NULL DEFAULT 'working',
    summary TEXT,
    output_json TEXT,
    delivered_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_delegated_tasks_parent ON delegated_tasks(parent_thread_id, work_state);
CREATE INDEX IF NOT EXISTS idx_delegated_tasks_child ON delegated_tasks(child_thread_id);

CREATE TABLE IF NOT EXISTS turn_checkpoints (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    turn_seq INTEGER NOT NULL,
    git_checkpoint_ref TEXT,
    base_sha TEXT,
    tree_sha TEXT,
    changed_files_json TEXT NOT NULL DEFAULT '[]',
    diff_stat_json TEXT NOT NULL DEFAULT '{}',
    unified_diff TEXT,
    verify_passed INTEGER,
    created_at TEXT NOT NULL,
    UNIQUE(thread_id, turn_seq)
);

CREATE TABLE IF NOT EXISTS work_steps (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL,
    details_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    UNIQUE(thread_id, seq)
);

CREATE TABLE IF NOT EXISTS mailbox_messages (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    coalesce_key TEXT,
    mode TEXT NOT NULL DEFAULT 'QUEUE',
    fresh_context INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL DEFAULT 'user',
    payload_text TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'PENDING',
    created_at TEXT NOT NULL,
    dispatched_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_mailbox_pending ON mailbox_messages(thread_id, status, created_at ASC);
CREATE UNIQUE INDEX IF NOT EXISTS idx_mailbox_pending_coalesce
    ON mailbox_messages(thread_id, coalesce_key)
    WHERE status = 'PENDING' AND coalesce_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS orchestration_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id TEXT,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_thread ON orchestration_events(thread_id, seq ASC);

CREATE TABLE IF NOT EXISTS outbox_effects (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'PENDING',
    attempts INTEGER NOT NULL DEFAULT 0,
    run_after TEXT NOT NULL,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_outbox_due ON outbox_effects(status, run_after ASC);

CREATE TABLE IF NOT EXISTS attention_items (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    delegated_task_id TEXT REFERENCES delegated_tasks(id) ON DELETE SET NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    options_json TEXT NOT NULL DEFAULT '[]',
    resolved_at TEXT,
    resolution_payload TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_attention_open ON attention_items(resolved_at, created_at DESC);

CREATE TABLE IF NOT EXISTS routines (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    trigger_kind TEXT NOT NULL,
    trigger_config_json TEXT NOT NULL DEFAULT '{}',
    prompt_template TEXT NOT NULL,
    fresh_context INTEGER NOT NULL DEFAULT 1,
    quiet_on_no_update INTEGER NOT NULL DEFAULT 1,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_run_at TEXT,
    created_at TEXT NOT NULL
);
