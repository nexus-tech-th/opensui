-- Invocation context needed to continue a run after restart without reinterpreting
-- request-relative paths in the daemon process. This never contains inputs, secrets,
-- or resolved vault values; only opaque scope identifiers and the original workdir.
ALTER TABLE playbook_runs ADD COLUMN invocation_context_json TEXT;

-- Monotonic checkpoint fence. Every playbook checkpoint write is a compare-and-set
-- against the version read by its writer; concurrent gate decisions and continuations
-- therefore cannot overwrite one another with stale in-memory checkpoints.
ALTER TABLE playbook_runs ADD COLUMN checkpoint_version INTEGER NOT NULL DEFAULT 0;

-- Durable correlation for playbook human gates. One row is the single control-plane
-- record joining a run/node/attempt to the exact attention item that may resolve it.
CREATE TABLE IF NOT EXISTS playbook_gate_instances (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES playbook_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    step_key TEXT NOT NULL,
    attention_item_id TEXT NOT NULL REFERENCES attention_items(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'PENDING', -- PENDING, APPLIED, CLOSED
    decision TEXT,
    timeout_at TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT,
    applied_at TEXT,
    UNIQUE(run_id, node_id, attempt),
    UNIQUE(attention_item_id)
);

CREATE INDEX IF NOT EXISTS idx_playbook_gate_instances_run_status
    ON playbook_gate_instances(run_id, status);

CREATE INDEX IF NOT EXISTS idx_playbook_gate_instances_pending_timeout
    ON playbook_gate_instances(status, timeout_at);

-- At most one active PLAYBOOK_ADVANCE driver effect per run. Triggers coalesce into
-- the existing active row; the driver re-derives all work from durable run state.
CREATE UNIQUE INDEX IF NOT EXISTS idx_outbox_active_playbook_advance ON outbox_effects(
    json_extract(payload_json,'$.run_id')
) WHERE kind = 'PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING');
