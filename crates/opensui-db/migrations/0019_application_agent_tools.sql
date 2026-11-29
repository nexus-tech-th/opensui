-- 0019_application_agent_tools.sql
-- Explicit operator grants for application MCP tools visible to agents. Grants store no
-- credentials and are bound to the non-secret destination/wiring hash so credential or
-- endpoint replacement cannot silently preserve authority.

CREATE TABLE IF NOT EXISTS application_agent_tool_grants (
    application_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL,
    wiring_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (application_id, tool_name)
);

CREATE INDEX IF NOT EXISTS idx_application_agent_tool_grants_application
ON application_agent_tool_grants(application_id);
