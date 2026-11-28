-- 0011_runtime_loops_and_sessions.sql
-- Additive runtime-session and loop-durability contracts for Wave 4B.
-- Existing migrations 0001..0010 are immutable; this migration only creates new
-- tables, adds nullable/defaulted columns, and creates new indexes.

-- Browser cookies carry only this opaque server-side session id plus a CSRF token.
-- The raw daemon bearer token must never be placed in browser cookies.
CREATE TABLE IF NOT EXISTS browser_sessions (
    session_id TEXT PRIMARY KEY,
    csrf_token TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_browser_sessions_expiry
    ON browser_sessions(expires_at);

-- Notification webhook endpoints are vault/secret-store references only. Raw webhook
-- URLs commonly embed secrets and must never be persisted in SQLite.
CREATE TABLE IF NOT EXISTS notification_webhooks (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    label TEXT NOT NULL,
    url_secret_ref TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_notification_webhooks_enabled
    ON notification_webhooks(enabled, kind);

-- Private calendar feed lifecycle metadata. Defaults keep rows minted by 0010 valid.
ALTER TABLE ics_feed_tokens ADD COLUMN label TEXT NOT NULL DEFAULT 'default';
ALTER TABLE ics_feed_tokens ADD COLUMN expires_at TEXT;
ALTER TABLE ics_feed_tokens ADD COLUMN revoked_at TEXT;

CREATE INDEX IF NOT EXISTS idx_ics_feed_tokens_active
    ON ics_feed_tokens(agent_id, revoked_at, expires_at);

-- The canonical durable outbox table is outbox_effects (created in 0001). It is the
-- runtime loop/event outbox referenced by the mission, recovery, and PR workers.
-- Idempotency keys are optional for legacy callers, but when present they are unique
-- so crash/retry paths can INSERT OR IGNORE without duplicating externally visible effects.
ALTER TABLE outbox_effects ADD COLUMN idempotency_key TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_outbox_idempotency_key
    ON outbox_effects(idempotency_key)
    WHERE idempotency_key IS NOT NULL;
