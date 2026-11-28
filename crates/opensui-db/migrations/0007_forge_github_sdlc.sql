-- 0007_forge_github_sdlc.sql
-- OpenSUI v3.0: provider-neutral forge intake, autonomous PR watches, CI healing,
-- review response state, mobile review guides, outbound action lineage, and stacks.
--
-- Ownership note: this migration intentionally references only durable core tables
-- from 0001/0002 (agents, threads, delegated_tasks) plus tables created here.
-- ticket_id and mission_id are indexed TEXT projection columns because those
-- tables are introduced by later mission migrations and must not be required for
-- opensui-db to migrate standalone.

-- 1. Connected forge/tracker credentials and host capability state.
CREATE TABLE forge_accounts (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    host TEXT NOT NULL,
    account_kind TEXT NOT NULL,
    actor_login TEXT NOT NULL,
    credential_ref TEXT NOT NULL,
    credential_fingerprint TEXT NOT NULL,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, host, actor_login, credential_fingerprint)
);

-- 2. Inbound webhook endpoints owned by OpenSUI.
CREATE TABLE webhook_triggers (
    id TEXT PRIMARY KEY,
    agent_id TEXT REFERENCES agents(id),
    mission_id TEXT,
    name TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    signing_secret_ref TEXT NOT NULL,
    signing_scheme TEXT NOT NULL DEFAULT 'hmac-sha256-v1',
    endpoint_token_hash TEXT NOT NULL UNIQUE,
    repo_scope_json TEXT NOT NULL DEFAULT '[]',
    filter_rules_json TEXT NOT NULL DEFAULT '[]',
    coalesce_policy TEXT NOT NULL DEFAULT 'latest_wins',
    prompt_injection_mode TEXT NOT NULL DEFAULT 'data_only',
    enabled INTEGER NOT NULL DEFAULT 1,
    last_received_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX webhook_triggers_mission_idx ON webhook_triggers(mission_id);

-- 3. Durable inbound deliveries with replay/coalesce semantics.
CREATE TABLE webhook_deliveries (
    id TEXT PRIMARY KEY,
    trigger_id TEXT NOT NULL REFERENCES webhook_triggers(id),
    delivery_id TEXT NOT NULL,
    semantic_event_key TEXT,
    event_type TEXT NOT NULL,
    provider TEXT,
    repository TEXT,
    object_kind TEXT,
    object_key TEXT,
    actor_login TEXT,
    actor_is_bot INTEGER,
    caused_by_opensui INTEGER NOT NULL DEFAULT 0,
    caused_object_ids_json TEXT NOT NULL DEFAULT '[]',
    payload_json TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    received_at TEXT NOT NULL,
    outcome TEXT NOT NULL,
    skip_reason TEXT,
    coalesce_key TEXT,
    run_thread_id TEXT REFERENCES threads(id),
    error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(trigger_id, delivery_id)
);
CREATE INDEX webhook_deliveries_waiting_idx
    ON webhook_deliveries(coalesce_key, received_at)
    WHERE outcome = 'waiting';
CREATE INDEX webhook_deliveries_object_idx
    ON webhook_deliveries(provider, repository, object_kind, object_key, received_at);
CREATE INDEX webhook_deliveries_semantic_idx
    ON webhook_deliveries(trigger_id, semantic_event_key, received_at);

-- 4. Normalized issue/tracker links and sync state.
CREATE TABLE issue_links (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    ticket_id TEXT,
    provider TEXT NOT NULL,
    host TEXT NOT NULL,
    scope TEXT NOT NULL,
    issue_key TEXT NOT NULL,
    display_key TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    state_category TEXT,
    state_name TEXT,
    linked_by TEXT NOT NULL DEFAULT 'agent',
    snapshot_json TEXT NOT NULL DEFAULT '{}',
    last_synced_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(thread_id, provider, host, scope, issue_key)
);
CREATE INDEX issue_links_object_idx
    ON issue_links(provider, host, scope, issue_key);
CREATE INDEX issue_links_ticket_idx ON issue_links(ticket_id);

-- 5. Canonical pull request projection cache. The forge host remains the source of truth.
CREATE TABLE pull_requests (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    host TEXT NOT NULL,
    repository TEXT NOT NULL,
    number INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    author_login TEXT,
    head_branch TEXT NOT NULL,
    base_branch TEXT NOT NULL,
    head_sha TEXT,
    state TEXT NOT NULL,
    is_draft INTEGER NOT NULL DEFAULT 0,
    mergeability TEXT,
    rebase_required INTEGER,
    review_decision TEXT,
    checks_state TEXT,
    additions INTEGER,
    deletions INTEGER,
    changed_files INTEGER,
    labels_json TEXT NOT NULL DEFAULT '[]',
    reviewers_json TEXT NOT NULL DEFAULT '[]',
    snapshot_json TEXT NOT NULL DEFAULT '{}',
    first_seen_at TEXT NOT NULL,
    last_synced_at TEXT NOT NULL,
    merged_at TEXT,
    closed_at TEXT,
    merge_commit_sha TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, host, repository, number)
);
CREATE INDEX pull_requests_head_idx ON pull_requests(repository, head_branch, head_sha);

-- 6. Thread-to-PR links.
CREATE TABLE thread_pull_requests (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    source TEXT NOT NULL,
    linked_at TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'agent',
    UNIQUE(thread_id, pull_request_id)
);

-- 7. Durable PR watch state machine.
CREATE TABLE pr_watches (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    until TEXT NOT NULL DEFAULT 'checks',
    state TEXT NOT NULL DEFAULT 'watching',
    started_at TEXT NOT NULL,
    ended_at TEXT,
    end_reason TEXT,
    baseline_head_sha TEXT,
    head_sha TEXT,
    failed_checks_json TEXT NOT NULL DEFAULT '[]',
    passed_checks_json TEXT NOT NULL DEFAULT '[]',
    owed_checks_json TEXT NOT NULL DEFAULT '[]',
    awaiting_approval_json TEXT NOT NULL DEFAULT '[]',
    remarks_through TEXT,
    remark_ids_json TEXT NOT NULL DEFAULT '[]',
    conflicting INTEGER NOT NULL DEFAULT 0,
    rebase_required INTEGER,
    merge_queue_removal_id TEXT,
    checks_awaited_since TEXT,
    checks_pending INTEGER,
    comment_only_wakes INTEGER NOT NULL DEFAULT 0,
    consecutive_read_failures INTEGER NOT NULL DEFAULT 0,
    last_read_at TEXT,
    next_poll_after TEXT,
    watch_state_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(thread_id, pull_request_id)
);
CREATE INDEX pr_watches_poll_idx
    ON pr_watches(state, next_poll_after)
    WHERE state = 'watching';

-- 8. Check/CI observations per PR head.
CREATE TABLE ci_runs (
    id TEXT PRIMARY KEY,
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    provider TEXT NOT NULL,
    host TEXT NOT NULL,
    repository TEXT NOT NULL,
    pr_number INTEGER NOT NULL,
    head_sha TEXT NOT NULL,
    check_name TEXT NOT NULL,
    workflow_name TEXT,
    external_id TEXT,
    url TEXT,
    status TEXT NOT NULL,
    conclusion TEXT,
    required INTEGER NOT NULL DEFAULT 0,
    started_at TEXT,
    completed_at TEXT,
    log_tail TEXT,
    log_truncated INTEGER NOT NULL DEFAULT 0,
    annotations_json TEXT NOT NULL DEFAULT '[]',
    failure_signature TEXT,
    classification TEXT,
    classification_json TEXT NOT NULL DEFAULT '{}',
    rerun_count INTEGER NOT NULL DEFAULT 0,
    first_seen_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(pull_request_id, head_sha, check_name)
);
CREATE INDEX ci_runs_failure_idx
    ON ci_runs(pull_request_id, head_sha, status, failure_signature);

-- 9. Auto-heal attempts and anti-runaway budget accounting.
CREATE TABLE auto_fix_attempts (
    id TEXT PRIMARY KEY,
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    ci_run_id TEXT REFERENCES ci_runs(id),
    thread_id TEXT REFERENCES threads(id),
    delegated_task_id TEXT REFERENCES delegated_tasks(id),
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    failure_signature TEXT,
    prompt_digest TEXT NOT NULL,
    base_head_sha TEXT,
    pushed_commit_sha TEXT,
    verify_passed INTEGER,
    error_summary TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX auto_fix_attempts_budget_idx
    ON auto_fix_attempts(pull_request_id, kind, created_at);
CREATE INDEX auto_fix_attempts_signature_idx
    ON auto_fix_attempts(pull_request_id, failure_signature, created_at);

-- 10. Review threads/comments processed by the safe responder.
CREATE TABLE pr_review_threads (
    id TEXT PRIMARY KEY,
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    external_thread_id TEXT NOT NULL,
    path TEXT,
    line INTEGER,
    side TEXT,
    is_resolved INTEGER NOT NULL DEFAULT 0,
    is_outdated INTEGER NOT NULL DEFAULT 0,
    classification TEXT,
    first_comment_id TEXT,
    latest_comment_id TEXT,
    latest_author_login TEXT,
    latest_body_excerpt TEXT,
    processed_through_comment_id TEXT,
    resolution_commit_sha TEXT,
    responder_state TEXT NOT NULL DEFAULT 'unprocessed',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(pull_request_id, external_thread_id)
);
CREATE INDEX pr_review_threads_state_idx
    ON pr_review_threads(pull_request_id, responder_state, is_resolved);

-- 11. Stored mobile-first review guides.
CREATE TABLE pr_review_guides (
    id TEXT PRIMARY KEY,
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    head_sha TEXT NOT NULL,
    guide_version INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL,
    decision_summary_json TEXT NOT NULL DEFAULT '{}',
    risk_heatmap_json TEXT NOT NULL DEFAULT '[]',
    architecture_flow_json TEXT NOT NULL DEFAULT '[]',
    verification_proof_json TEXT NOT NULL DEFAULT '{}',
    stops_json TEXT NOT NULL DEFAULT '[]',
    mechanical_groups_json TEXT NOT NULL DEFAULT '[]',
    coverage_json TEXT NOT NULL DEFAULT '{}',
    model_provider TEXT,
    model_id TEXT,
    generation_started_at TEXT,
    generated_at TEXT,
    failed_at TEXT,
    failure_detail TEXT,
    coverage_complete INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(pull_request_id, head_sha, guide_version)
);
CREATE INDEX pr_review_guides_status_idx
    ON pr_review_guides(pull_request_id, status, head_sha);

-- 12. Outbound forge actions for idempotency, audit, and self-loop detection.
CREATE TABLE forge_actions (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    host TEXT NOT NULL,
    repository TEXT,
    object_kind TEXT,
    object_key TEXT,
    action TEXT NOT NULL,
    status TEXT NOT NULL,
    actor_login TEXT NOT NULL,
    thread_id TEXT REFERENCES threads(id),
    ticket_id TEXT,
    auto_fix_attempt_id TEXT REFERENCES auto_fix_attempts(id),
    idempotency_key TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    response_object_ids_json TEXT NOT NULL DEFAULT '[]',
    error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, host, idempotency_key)
);
CREATE INDEX forge_actions_object_idx
    ON forge_actions(provider, host, repository, object_kind, object_key, created_at);
CREATE INDEX forge_actions_ticket_idx ON forge_actions(ticket_id);

-- 13. Stacked PR relationships and operation state.
CREATE TABLE pr_stack_layers (
    id TEXT PRIMARY KEY,
    pull_request_id TEXT NOT NULL REFERENCES pull_requests(id),
    stack_key TEXT NOT NULL,
    stack_kind TEXT NOT NULL,
    position INTEGER NOT NULL,
    size INTEGER NOT NULL,
    base_layer_pr_id TEXT REFERENCES pull_requests(id),
    updated_at TEXT NOT NULL,
    UNIQUE(stack_key, position),
    UNIQUE(pull_request_id, stack_key)
);
