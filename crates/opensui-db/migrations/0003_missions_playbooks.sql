-- 0003_missions_playbooks.sql
-- OpenSUI Devin-Class Active Engine: Unified Missions, DAG Items, Playbook Runs,
-- Confidence, Stuck Signals, Target-Path Locks, and Graceful Human Takeover.
--
-- Foreign keys intentionally reference only 0001/0002 core tables or tables created
-- in this migration so the migration chain remains valid standalone and after merges.

CREATE TABLE IF NOT EXISTS missions (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,                    -- GREENFIELD_BUILD, CROSS_PLATFORM_PARITY_SYNC,
                                           -- BACKLOG_DRAIN, CONTINUOUS_MAINTENANCE, INCIDENT_TRIAGE,
                                           -- COGNITION_MAINTENANCE
    name TEXT NOT NULL,
    goal_prompt TEXT NOT NULL,
    owner_agent_id TEXT NOT NULL REFERENCES agents(id),
    orchestrator_thread_id TEXT REFERENCES threads(id),
    status TEXT NOT NULL DEFAULT 'DRAFT',
    config_json TEXT NOT NULL DEFAULT '{}',
    policy_json TEXT NOT NULL DEFAULT '{}',
    target_repos_json TEXT NOT NULL DEFAULT '[]',
    confidence_score REAL,
    confidence_level TEXT,                 -- GREEN, YELLOW, RED
    current_plan_version INTEGER NOT NULL DEFAULT 0,
    last_progress_at TEXT,
    next_wake_at TEXT,
    completed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mission_items (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    item_key TEXT NOT NULL,
    parent_item_id TEXT REFERENCES mission_items(id),
    kind TEXT NOT NULL,                    -- FEATURE, MODULE, TICKET, MIGRATION_UNIT, INCIDENT_HYPOTHESIS,
                                           -- MAINTENANCE_UNIT, MILESTONE, VERIFICATION_GATE, DELTA_SYNC
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'DISCOVERED',
    priority INTEGER NOT NULL DEFAULT 0,
    layer_rank INTEGER NOT NULL DEFAULT 0, -- deterministic bottom-up ordering; parity layers 0..4
    depends_on_json TEXT NOT NULL DEFAULT '[]', -- denormalized item-key cache; relational DAG is authoritative
    input_json TEXT NOT NULL DEFAULT '{}',
    source_paths_json TEXT NOT NULL DEFAULT '[]', -- explicit source side of the file-pair ledger
    target_paths_json TEXT NOT NULL DEFAULT '[]', -- explicit target side of the file-pair ledger / write lock scope
    acceptance_criteria_json TEXT NOT NULL DEFAULT '[]',
    assigned_thread_id TEXT REFERENCES threads(id),
    result_json TEXT,
    verification_status TEXT NOT NULL DEFAULT 'NOT_RUN', -- NOT_RUN, RUNNING, PASSED, FAILED, WAIVED
    review_status TEXT NOT NULL DEFAULT 'NOT_REQUIRED',  -- NOT_REQUIRED, PENDING, CHANGES_REQUESTED, APPROVED
    retry_count INTEGER NOT NULL DEFAULT 0,
    last_error_fingerprint TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(mission_id, item_key)
);

CREATE INDEX IF NOT EXISTS ix_mission_items_dispatch
    ON mission_items(mission_id, status, priority DESC, updated_at);

CREATE INDEX IF NOT EXISTS ix_mission_items_parent
    ON mission_items(parent_item_id);

-- Relational DAG edge table; depends_on_json is only a denormalized prompt/debug cache.
CREATE TABLE IF NOT EXISTS mission_item_dependencies (
    mission_item_id TEXT NOT NULL REFERENCES mission_items(id),
    depends_on_item_id TEXT NOT NULL REFERENCES mission_items(id),
    dependency_kind TEXT NOT NULL DEFAULT 'BLOCKS', -- BLOCKS, DATAFLOW, INTEGRATION, REVIEW
    created_at TEXT NOT NULL,
    PRIMARY KEY (mission_item_id, depends_on_item_id),
    CHECK (mission_item_id <> depends_on_item_id)
);

CREATE INDEX IF NOT EXISTS ix_mission_item_dependencies_blocker
    ON mission_item_dependencies(depends_on_item_id, mission_item_id);

-- Provider-neutral unit of externally originated or delta-generated work. Tickets are
-- control-plane records, not raw tracker payloads; untrusted payloads stay in JSON evidence.
CREATE TABLE IF NOT EXISTS tickets (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    kind TEXT NOT NULL DEFAULT 'SYNC',     -- SYNC, ISSUE, DELIVERY, REVIEW, MAINTENANCE
    external_system TEXT,
    external_id TEXT,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'OPEN',   -- OPEN, IN_PROGRESS, BLOCKED, RESOLVED, CANCELLED
    confidence_level TEXT,                 -- GREEN, YELLOW, RED
    payload_json TEXT NOT NULL DEFAULT '{}',
    unified_diff TEXT,
    coalesce_key TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    resolved_at TEXT,
    UNIQUE(mission_id, coalesce_key)
);

CREATE INDEX IF NOT EXISTS ix_tickets_mission_status
    ON tickets(mission_id, status, updated_at);

CREATE TABLE IF NOT EXISTS confidence_assessments (
    id TEXT PRIMARY KEY,
    mission_id TEXT REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    stage TEXT NOT NULL,                   -- INITIAL, PLAN_READY, PRE_DISPATCH, MID_RUN, REVIEW
    model_reported_level TEXT,
    level TEXT NOT NULL DEFAULT 'RED',          -- GREEN, YELLOW, RED
    deterministic_score REAL NOT NULL,
    components_json TEXT NOT NULL,
    red_flags_json TEXT NOT NULL DEFAULT '[]',
    open_questions_json TEXT NOT NULL DEFAULT '[]',
    decision TEXT NOT NULL,                -- PROCEED, ASK_CLARIFYING, REQUIRE_APPROVAL, REPLAN, ABORT
    created_at TEXT NOT NULL,
    CHECK (mission_id IS NOT NULL OR mission_item_id IS NOT NULL)
);

CREATE INDEX IF NOT EXISTS ix_confidence_assessments_scope
    ON confidence_assessments(mission_id, mission_item_id, created_at);

-- Mutable pending queue used only before dispatch. Coalesced triggers merge here,
-- then draining writes immutable entries into mission_events in the same SQLite transaction.
CREATE TABLE IF NOT EXISTS mission_inbox (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    event_type TEXT NOT NULL,
    coalesce_key TEXT,
    payload_json TEXT NOT NULL,
    occurrence_count INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'PENDING', -- PENDING, DISPATCHED, DROPPED
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    dispatched_at TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_mission_inbox_pending_coalesce
    ON mission_inbox(mission_id, coalesce_key)
    WHERE coalesce_key IS NOT NULL AND status = 'PENDING';

CREATE INDEX IF NOT EXISTS ix_mission_inbox_pending
    ON mission_inbox(mission_id, status, last_seen_at);

-- Append-only truth ledger. Never update rows here; corrections are new events.
CREATE TABLE IF NOT EXISTS mission_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    event_type TEXT NOT NULL,
    inbox_entry_id TEXT REFERENCES mission_inbox(id),
    payload_json TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'system',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_mission_events_mission_seq
    ON mission_events(mission_id, seq);

CREATE INDEX IF NOT EXISTS ix_mission_events_item_seq
    ON mission_events(mission_item_id, seq);

CREATE TABLE IF NOT EXISTS mission_attempts (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT NOT NULL REFERENCES mission_items(id),
    delegated_task_id TEXT REFERENCES delegated_tasks(id),
    ticket_id TEXT REFERENCES tickets(id),
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    role TEXT NOT NULL,                    -- implementation, review, research, verification, planning
    status TEXT NOT NULL DEFAULT 'WORKING', -- WORKING, COMPLETED, FAILED, CANCELLED, RECONCILE_REQUIRED
    context_pack_id TEXT,                  -- forward-compatible reference; context_packs lands in 0005
    output_json TEXT,
    cost_usage_json TEXT NOT NULL DEFAULT '{}',
    started_at TEXT NOT NULL,
    finished_at TEXT
);

CREATE INDEX IF NOT EXISTS ix_mission_attempts_item_status
    ON mission_attempts(mission_item_id, status, started_at);

-- Conservative target-path locks prevent concurrent items from editing overlapping areas.
-- Overlap detection is performed in Rust because glob algebra cannot be enforced by SQLite alone.
CREATE TABLE IF NOT EXISTS target_path_locks (
    id TEXT PRIMARY KEY,
    repo_url TEXT NOT NULL,
    path_glob TEXT NOT NULL,
    owner_mission_item_id TEXT NOT NULL REFERENCES mission_items(id),
    owner_attempt_id TEXT REFERENCES mission_attempts(id),
    mode TEXT NOT NULL DEFAULT 'EXCLUSIVE',  -- EXCLUSIVE, SHARED_READ, INTEGRATION
    status TEXT NOT NULL DEFAULT 'ACTIVE',   -- ACTIVE, RELEASED, BROKEN
    acquired_at TEXT NOT NULL,
    expires_at TEXT,
    released_at TEXT
);

CREATE INDEX IF NOT EXISTS ix_target_path_locks_active
    ON target_path_locks(repo_url, status, path_glob);

-- Every plan is inspectable/editable/replayable; model context is never the only copy.
CREATE TABLE IF NOT EXISTS mission_plans (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    version INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'DRAFT',  -- DRAFT, PROPOSED, APPROVED, SUPERSEDED, REJECTED
    planner_thread_id TEXT REFERENCES threads(id),
    plan_md TEXT NOT NULL,
    dag_json TEXT NOT NULL DEFAULT '{}',
    confidence_assessment_id TEXT REFERENCES confidence_assessments(id),
    approved_by TEXT,
    approved_at TEXT,
    created_at TEXT NOT NULL,
    UNIQUE(mission_id, version)
);

-- User-tunable provider role/capability registry; probe data is separate from user overrides.
CREATE TABLE IF NOT EXISTS provider_capabilities (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    provider_family TEXT NOT NULL,
    reasoning_strength TEXT NOT NULL DEFAULT 'medium',   -- low, medium, high, very_high
    coding_edit_strength TEXT NOT NULL DEFAULT 'medium',
    adversarial_review_strength TEXT NOT NULL DEFAULT 'medium',
    context_window INTEGER,
    vision_capability TEXT NOT NULL DEFAULT 'none',      -- none, screenshot, video, computer_use
    tool_surface_json TEXT NOT NULL DEFAULT '{}',        -- shell, edit, browser, mcp, acp, worktree
    cost_mode TEXT NOT NULL DEFAULT 'unknown',           -- subscription_quota, api_metered, local, unknown
    max_concurrency INTEGER,
    rate_limit_json TEXT NOT NULL DEFAULT '{}',
    role_overrides_json TEXT NOT NULL DEFAULT '{}',
    enabled INTEGER NOT NULL DEFAULT 1,
    probed_at TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, model)
);

CREATE TABLE IF NOT EXISTS stuck_signals (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT REFERENCES mission_items(id),
    thread_id TEXT REFERENCES threads(id),
    attempt_id TEXT REFERENCES mission_attempts(id),
    signal_kind TEXT NOT NULL,
    severity TEXT NOT NULL,                -- INFO, WATCH, WARNING, CRITICAL
    score_penalty REAL NOT NULL DEFAULT 0,
    fingerprint TEXT,
    evidence_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'OPEN',   -- OPEN, RESOLVED, DISMISSED
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS ix_stuck_signals_open
    ON stuck_signals(thread_id, status, severity, last_seen_at);

CREATE TABLE IF NOT EXISTS human_takeovers (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    status TEXT NOT NULL,                  -- HANDOFF_PENDING, HUMAN_CONTROL, RESUME_RECONCILIATION, COMPLETED, CANCELLED
    before_checkpoint_ref TEXT,
    after_checkpoint_ref TEXT,
    takeover_delta_json TEXT,
    user_note TEXT,
    started_at TEXT NOT NULL,
    completed_at TEXT
);

-- At most one live input/control handoff per thread; otherwise agent and human could write concurrently.
CREATE UNIQUE INDEX IF NOT EXISTS ux_human_takeovers_live_thread
    ON human_takeovers(thread_id)
    WHERE status IN ('HANDOFF_PENDING', 'HUMAN_CONTROL', 'RESUME_RECONCILIATION');

CREATE INDEX IF NOT EXISTS ix_human_takeovers_item
    ON human_takeovers(mission_item_id, started_at);

-- Durable checkpointed Playbook Intermediate Representation execution. Node-local
-- outputs and replay counters live in checkpoint_json; large artifacts belong in the
-- content-addressed artifact store introduced by the sandbox/verification migration.
CREATE TABLE IF NOT EXISTS playbook_runs (
    id TEXT PRIMARY KEY,
    mission_id TEXT REFERENCES missions(id),
    thread_id TEXT REFERENCES threads(id),
    playbook_id TEXT NOT NULL,
    playbook_version TEXT NOT NULL,
    ir_json TEXT NOT NULL,
    inputs_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'PENDING', -- PENDING, RUNNING, WAITING_HUMAN, PAUSED, COMPLETED, FAILED, CANCELLED
    checkpoint_json TEXT NOT NULL DEFAULT '{}',
    outputs_json TEXT NOT NULL DEFAULT '{}',
    error TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_playbook_runs_mission
    ON playbook_runs(mission_id, status, updated_at);

CREATE INDEX IF NOT EXISTS ix_playbook_runs_thread
    ON playbook_runs(thread_id, status, updated_at);
