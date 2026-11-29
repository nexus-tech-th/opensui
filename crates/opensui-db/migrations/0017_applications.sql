-- 0017_applications.sql
-- Curated/custom MCP application installations. This table is strictly non-secret:
-- credential values remain in opensui-vault and are never persisted here.

CREATE TABLE IF NOT EXISTS applications (
    id TEXT PRIMARY KEY,
    slug TEXT,
    name TEXT NOT NULL,
    tagline TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL DEFAULT 'coding',
    transport TEXT NOT NULL DEFAULT 'http',
    url TEXT,
    command TEXT,
    args_json TEXT NOT NULL DEFAULT '[]',
    auth_kind TEXT NOT NULL DEFAULT 'none',
    credential_keys_json TEXT NOT NULL DEFAULT '[]',
    header_prefixes_json TEXT NOT NULL DEFAULT '{}',
    has_credentials INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'not_tested',
    agent_access_mode TEXT NOT NULL DEFAULT 'all_agents',
    allowed_agent_ids_json TEXT NOT NULL DEFAULT '[]',
    discovered_tools_json TEXT NOT NULL DEFAULT '[]',
    last_probed_at TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_applications_enabled_name ON applications(enabled, name);
CREATE INDEX IF NOT EXISTS idx_applications_slug ON applications(slug);
