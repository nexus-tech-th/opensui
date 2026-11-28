-- 0004_cognition_memory.sql
-- OpenSUI Cognition Plane: unified SKILL.md directives, memory drives, learning loop,
-- retrieval usage telemetry, and explicit cross-vendor conflict records.
--
-- Migration ownership note: mission_id / mission_item_id are deliberately indexed TEXT
-- columns without foreign keys because the mission schema lands in a later migration.
-- This keeps 0004 independently applicable after 0001/0002.

CREATE TABLE IF NOT EXISTS directives (
    id TEXT PRIMARY KEY,
    directive_kind TEXT NOT NULL,          -- RULE, KNOWLEDGE, PLAYBOOK, WORKFLOW
    scope_kind TEXT NOT NULL,              -- PERSONAL, REPOSITORY, ORGANIZATION, ENTERPRISE, BOT
    scope_id TEXT NOT NULL,
    scope_json TEXT NOT NULL DEFAULT '{}',
    source_kind TEXT NOT NULL,             -- REPO_FILE, MEMORY_DRIVE, LOCAL_GIT, DATABASE_IMPORTED
    repo_id TEXT,
    path TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    macro TEXT,
    invocation_policy TEXT NOT NULL DEFAULT 'MODEL_OR_USER', -- MODEL_OR_USER, USER_ONLY, AUTO_REQUIRED, NEVER
    sensitivity TEXT NOT NULL DEFAULT 'INTERNAL',           -- PUBLIC, INTERNAL, CONFIDENTIAL, SECRET_ADJACENT
    provider_share_policy TEXT NOT NULL DEFAULT 'APPROVED_PROVIDERS', -- APPROVED_PROVIDERS, LOCAL_ONLY, ORCHESTRATOR_ONLY, NEVER_INJECT
    trigger_json TEXT NOT NULL DEFAULT '{}',
    pinned_repos_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    conflict_state TEXT NOT NULL DEFAULT 'NONE',            -- NONE, DUPLICATE, CONFLICT_CANONICAL, CONFLICT_SHADOWED
    current_version INTEGER NOT NULL DEFAULT 1,
    content_hash TEXT NOT NULL,
    usage_count INTEGER NOT NULL DEFAULT 0,
    helpful_count INTEGER NOT NULL DEFAULT 0,
    misleading_count INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(scope_kind, scope_id, name)
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_directives_scope_macro
    ON directives(scope_kind, scope_id, macro)
    WHERE macro IS NOT NULL;

CREATE TABLE IF NOT EXISTS directive_conflicts (
    id TEXT PRIMARY KEY,
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    name TEXT NOT NULL,
    canonical_directive_id TEXT NOT NULL REFERENCES directives(id) ON DELETE CASCADE,
    canonical_source_path TEXT NOT NULL,
    canonical_content_hash TEXT NOT NULL,
    conflicting_source_path TEXT NOT NULL,
    conflicting_content_hash TEXT NOT NULL,
    resolution_policy TEXT NOT NULL DEFAULT 'HIGHEST_PRIORITY_SOURCE',
    status TEXT NOT NULL DEFAULT 'OPEN',   -- OPEN, RESOLVED, IGNORED
    created_at TEXT NOT NULL,
    resolved_at TEXT,
    UNIQUE(scope_kind, scope_id, name, conflicting_source_path)
);

CREATE TABLE IF NOT EXISTS directive_versions (
    id TEXT PRIMARY KEY,
    directive_id TEXT NOT NULL REFERENCES directives(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    body_md TEXT NOT NULL,
    frontmatter_json TEXT NOT NULL DEFAULT '{}',
    change_reason TEXT,
    source_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    approved_by TEXT,
    created_at TEXT NOT NULL,
    UNIQUE(directive_id, version)
);

CREATE TABLE IF NOT EXISTS memory_drives (
    id TEXT PRIMARY KEY,
    owner_kind TEXT NOT NULL,              -- USER, BOT, AGENT
    owner_id TEXT NOT NULL,
    repo_path TEXT NOT NULL,
    remote_url TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    dreaming_enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(owner_kind, owner_id, repo_path)
);

CREATE TABLE IF NOT EXISTS memory_entries (
    id TEXT PRIMARY KEY,
    drive_id TEXT NOT NULL REFERENCES memory_drives(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    line_no INTEGER,
    entry_hash TEXT NOT NULL,
    body TEXT NOT NULL,
    source_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    source_url TEXT,
    added_at TEXT NOT NULL,
    last_used_at TEXT,
    use_count INTEGER NOT NULL DEFAULT 0,
    usefulness_score REAL NOT NULL DEFAULT 0,
    stale_at TEXT,
    redaction_status TEXT NOT NULL DEFAULT 'PASSED', -- PASSED, REDACTED, BLOCKED
    sensitivity TEXT NOT NULL DEFAULT 'INTERNAL',
    provider_share_policy TEXT NOT NULL DEFAULT 'APPROVED_PROVIDERS',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    UNIQUE(drive_id, entry_hash)
);

CREATE TABLE IF NOT EXISTS learning_events (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,                    -- USER_CORRECTION, PR_REVIEW_FEEDBACK, ROLLBACK, HUMAN_TAKEOVER,
                                           -- NEEDS_YOU_ANSWER, VERIFICATION_RECOVERY, SESSION_INSIGHT
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    mission_id TEXT,
    mission_item_id TEXT,
    payload_json TEXT NOT NULL,
    evidence_refs_json TEXT NOT NULL DEFAULT '[]',
    processed_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS learning_candidates (
    id TEXT PRIMARY KEY,
    learning_event_id TEXT REFERENCES learning_events(id) ON DELETE SET NULL,
    candidate_kind TEXT NOT NULL,          -- MEMORY_ENTRY, KNOWLEDGE, PLAYBOOK_UPDATE, RULE_UPDATE, SKILL_SCRIPT
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    title TEXT NOT NULL,
    proposed_body_md TEXT NOT NULL,
    rationale TEXT NOT NULL,
    confidence REAL NOT NULL,
    risk_level TEXT NOT NULL DEFAULT 'LOW',
    status TEXT NOT NULL DEFAULT 'PENDING', -- PENDING, APPROVED, REJECTED, APPLIED, SUPERSEDED
    target_directive_id TEXT REFERENCES directives(id) ON DELETE SET NULL,
    approved_by TEXT,
    applied_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS directive_usage (
    id TEXT PRIMARY KEY,
    directive_id TEXT NOT NULL REFERENCES directives(id) ON DELETE CASCADE,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    mission_id TEXT,
    mission_item_id TEXT,
    invocation_kind TEXT NOT NULL,         -- AUTO_RETRIEVAL, EXPLICIT_MACRO, HARD_SCOPE, USER_INVOKED
    relevance_score REAL,
    outcome TEXT,                          -- USEFUL, MISLEADING, UNUSED, UNKNOWN
    notes TEXT,
    created_at TEXT NOT NULL
);

-- Projections for lexical retrieval. These indexes are rebuildable from canonical
-- Markdown files and must never become the only copy of directive or memory prose.
CREATE VIRTUAL TABLE IF NOT EXISTS directives_fts USING fts5(
    directive_id UNINDEXED,
    name,
    description,
    body,
    tokenize = 'unicode61'
);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_entries_fts USING fts5(
    memory_entry_id UNINDEXED,
    path,
    body,
    tokenize = 'unicode61'
);

CREATE INDEX IF NOT EXISTS ix_directives_scope_enabled
    ON directives(scope_kind, scope_id, enabled, directive_kind);

CREATE INDEX IF NOT EXISTS ix_directives_repo_enabled
    ON directives(repo_id, enabled, directive_kind);

CREATE INDEX IF NOT EXISTS ix_directive_conflicts_open
    ON directive_conflicts(status, scope_kind, scope_id, name);

CREATE INDEX IF NOT EXISTS ix_memory_entries_drive_path
    ON memory_entries(drive_id, path, added_at);

CREATE INDEX IF NOT EXISTS ix_learning_events_mission
    ON learning_events(mission_id, mission_item_id, created_at);

CREATE INDEX IF NOT EXISTS ix_learning_candidates_pending
    ON learning_candidates(status, risk_level, created_at);

CREATE INDEX IF NOT EXISTS ix_directive_usage_mission
    ON directive_usage(mission_id, mission_item_id, created_at);

CREATE INDEX IF NOT EXISTS ix_directive_usage_stats
    ON directive_usage(directive_id, outcome, created_at);
