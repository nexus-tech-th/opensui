-- 0022_vault_recovery_tickets.sql
-- Additive internal control-plane recovery tickets for uncertain vault stores.
-- Rows contain only opaque deletion-only AEAD recovery handles. They never contain
-- plaintext secrets, bearer MACs, usable SecretRef values, scopes, provider names,
-- or producer error text.

CREATE TABLE IF NOT EXISTS vault_recovery_tickets (
    id TEXT PRIMARY KEY,
    sealed_handle TEXT NOT NULL,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_vault_recovery_tickets_retry
    ON vault_recovery_tickets(next_retry_at, created_at);
