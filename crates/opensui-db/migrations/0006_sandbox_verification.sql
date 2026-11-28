-- 0006_sandbox_verification.sql
-- OpenSUI Sandbox Isolation & Independent Verification Evidence
--
-- Foreign-key discipline: this migration may reference only tables created in
-- 0001/0002 (agents, threads, delegated_tasks) or tables created in this file.
-- Mission lineage is stored as indexed TEXT because mission tables are introduced
-- by a later parallel migration and must not be required for standalone opensui-db tests.

CREATE TABLE IF NOT EXISTS environment_profiles (
    id TEXT PRIMARY KEY,
    repo_url TEXT NOT NULL,
    name TEXT NOT NULL,
    platform TEXT NOT NULL,
    backend TEXT NOT NULL,
    config_path TEXT NOT NULL,
    config_hash TEXT NOT NULL,
    initialize_json TEXT NOT NULL DEFAULT '[]',
    maintenance_json TEXT NOT NULL DEFAULT '[]',
    knowledge_json TEXT NOT NULL DEFAULT '{}',
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    secret_refs_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'UNPROBED',
    fingerprint TEXT,
    last_probed_at TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(repo_url, name, platform)
);

CREATE INDEX IF NOT EXISTS ix_environment_profiles_repo
    ON environment_profiles(repo_url, status, platform);

CREATE TABLE IF NOT EXISTS sandbox_sessions (
    id TEXT PRIMARY KEY,
    backend TEXT NOT NULL,
    sandbox_tier INTEGER NOT NULL,
    lease_key TEXT NOT NULL UNIQUE,
    environment_profile_id TEXT REFERENCES environment_profiles(id) ON DELETE SET NULL,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    delegated_task_id TEXT REFERENCES delegated_tasks(id) ON DELETE SET NULL,
    mission_id TEXT,
    mission_item_id TEXT,
    attempt_id TEXT,
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    worktree_path TEXT,
    status TEXT NOT NULL DEFAULT 'PREPARING',
    environment_fingerprint TEXT,
    created_at TEXT NOT NULL,
    released_at TEXT
);

CREATE INDEX IF NOT EXISTS ix_sandbox_sessions_mission
    ON sandbox_sessions(mission_id, mission_item_id, attempt_id);
CREATE INDEX IF NOT EXISTS ix_sandbox_sessions_thread
    ON sandbox_sessions(thread_id, status, created_at);

CREATE TABLE IF NOT EXISTS verification_runs (
    id TEXT PRIMARY KEY,
    mission_id TEXT,
    mission_item_id TEXT,
    attempt_id TEXT,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    sandbox_session_id TEXT REFERENCES sandbox_sessions(id) ON DELETE SET NULL,
    executor TEXT NOT NULL,
    independence_level INTEGER NOT NULL DEFAULT 1,
    run_kind TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'QUEUED',
    base_sha TEXT,
    head_sha TEXT,
    environment_fingerprint TEXT,
    failure_fingerprint TEXT,
    summary TEXT,
    artifact_manifest_hash TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_verification_runs_item_status
    ON verification_runs(mission_item_id, status, created_at);
CREATE INDEX IF NOT EXISTS ix_verification_runs_mission
    ON verification_runs(mission_id, mission_item_id, attempt_id);
CREATE INDEX IF NOT EXISTS ix_verification_runs_thread
    ON verification_runs(thread_id, status, created_at);

-- Content-addressed artifact metadata. Artifact bytes live on disk under the
-- content-addressed artifact store; SQLite stores only verifiable references,
-- bounded metadata, retention, and lineage. artifact_hash is indexed rather than
-- unique so multiple runs may link independent metadata rows to identical bytes.
CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    artifact_hash TEXT NOT NULL,
    kind TEXT NOT NULL,
    storage_uri TEXT NOT NULL,
    mime_type TEXT,
    byte_size INTEGER NOT NULL DEFAULT 0,
    verification_run_id TEXT REFERENCES verification_runs(id) ON DELETE SET NULL,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    mission_id TEXT,
    mission_item_id TEXT,
    attempt_id TEXT,
    created_by TEXT NOT NULL DEFAULT 'system',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    expires_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_artifacts_hash
    ON artifacts(artifact_hash);
CREATE INDEX IF NOT EXISTS ix_artifacts_verification_run
    ON artifacts(verification_run_id, kind, created_at);
CREATE INDEX IF NOT EXISTS ix_artifacts_mission
    ON artifacts(mission_id, mission_item_id, attempt_id);

CREATE TABLE IF NOT EXISTS verification_assertions (
    id TEXT PRIMARY KEY,
    verification_run_id TEXT NOT NULL REFERENCES verification_runs(id) ON DELETE CASCADE,
    mission_id TEXT,
    mission_item_id TEXT,
    attempt_id TEXT,
    assertion_key TEXT NOT NULL,
    action_description TEXT NOT NULL,
    expected_declared_before TEXT NOT NULL,
    observed_result TEXT,
    status TEXT NOT NULL DEFAULT 'UNTESTED',
    evidence_json TEXT NOT NULL DEFAULT '{}',
    started_at TEXT,
    finished_at TEXT,
    UNIQUE(verification_run_id, assertion_key)
);

CREATE INDEX IF NOT EXISTS ix_verification_assertions_run
    ON verification_assertions(verification_run_id, status);
CREATE INDEX IF NOT EXISTS ix_verification_assertions_mission
    ON verification_assertions(mission_id, mission_item_id, attempt_id);

CREATE TABLE IF NOT EXISTS review_findings (
    id TEXT PRIMARY KEY,
    mission_id TEXT,
    mission_item_id TEXT,
    attempt_id TEXT,
    verification_run_id TEXT REFERENCES verification_runs(id) ON DELETE SET NULL,
    reviewer_attempt_id TEXT,
    reviewer_provider TEXT,
    reviewer_model TEXT,
    implementer_provider TEXT,
    severity TEXT NOT NULL,
    kind TEXT NOT NULL,
    file_path TEXT,
    line_start INTEGER,
    line_end INTEGER,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    fingerprint TEXT,
    confidence REAL NOT NULL DEFAULT 0.5,
    status TEXT NOT NULL DEFAULT 'OPEN',
    fixed_by_attempt_id TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS ix_review_findings_item_status
    ON review_findings(mission_item_id, status, severity);
CREATE INDEX IF NOT EXISTS ix_review_findings_fingerprint
    ON review_findings(mission_item_id, fingerprint, status);
CREATE INDEX IF NOT EXISTS ix_review_findings_mission
    ON review_findings(mission_id, mission_item_id, attempt_id);
