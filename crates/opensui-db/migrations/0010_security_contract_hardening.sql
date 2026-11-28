-- 0010_security_contract_hardening.sql
-- Additive security/wire-contract hardening: scoped delegation idempotency metadata,
-- concrete provider/model provenance, first-class playbook templates, opaque private
-- ICS feed tokens, and encrypted-at-rest vault entries. Existing migrations are immutable.

ALTER TABLE threads ADD COLUMN sandbox_tier INTEGER NOT NULL DEFAULT 1;
ALTER TABLE delegated_tasks ADD COLUMN provider TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE delegated_tasks ADD COLUMN model TEXT NOT NULL DEFAULT 'unknown';

-- Idempotency is scoped to the parent thread. The original global UNIQUE constraint
-- from 0001 remains for backward compatibility, but all control-plane lookups and new
-- writes are scoped by parent_thread_id so cross-parent replay/confusion is impossible.
CREATE UNIQUE INDEX IF NOT EXISTS idx_delegated_tasks_parent_client_request
    ON delegated_tasks(parent_thread_id, client_request_id);

CREATE TABLE IF NOT EXISTS playbook_templates (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    markdown TEXT NOT NULL,
    node_count INTEGER NOT NULL DEFAULT 0,
    is_valid INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ics_feed_tokens (
    token TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ics_feed_tokens_agent ON ics_feed_tokens(agent_id);

-- Encrypted vault entries. ciphertext is ChaCha20-Poly1305 output keyed by the local
-- vault master key; plaintext never touches SQLite or disk.
CREATE TABLE IF NOT EXISTS vault_secrets (
    id TEXT PRIMARY KEY,
    scope_thread_id TEXT NOT NULL,
    scope_agent_id TEXT NOT NULL,
    scope_label TEXT NOT NULL,
    nonce_hex TEXT NOT NULL,
    ciphertext_hex TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    one_use INTEGER NOT NULL DEFAULT 1,
    consumed INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
