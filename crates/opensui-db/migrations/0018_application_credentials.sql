-- 0018_application_credentials.sql
-- Opaque vault bindings for installed MCP application credentials. Secret values never
-- live in SQLite: each row stores only the vault SecretRef JSON and a hash of the
-- non-secret transport/credential wiring it is valid for.

CREATE TABLE IF NOT EXISTS application_credentials (
    application_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
    credential_key TEXT NOT NULL,
    secret_ref_json TEXT NOT NULL,
    wiring_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (application_id, credential_key)
);

CREATE INDEX IF NOT EXISTS idx_application_credentials_application
ON application_credentials(application_id);
