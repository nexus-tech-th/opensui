-- 0014_projects_and_line_channels.sql
-- Team Projects + LINE OA external-channel control-plane metadata. This migration is
-- strictly additive and intentionally stores no LINE channel_secret or access token;
-- secret material belongs only in opensui-vault.

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    repo_path TEXT,
    default_branch TEXT NOT NULL DEFAULT 'main',
    aliases_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    default_access_policy TEXT NOT NULL DEFAULT 'ASK_FIRST',
    start_confirmation_mode TEXT NOT NULL DEFAULT 'always_confirm',
    archived INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_projects_active
    ON projects(archived, updated_at DESC, slug ASC);

CREATE TABLE IF NOT EXISTS project_agents (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    role_in_project TEXT NOT NULL DEFAULT 'member',
    is_primary INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, agent_id)
);

CREATE INDEX IF NOT EXISTS idx_project_agents_project
    ON project_agents(project_id, is_primary DESC, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_project_agents_agent
    ON project_agents(agent_id, created_at DESC);

-- Metadata for a LINE Official Account channel. Secret-bearing LINE credentials are
-- deliberately absent here; they are brokered through opensui-vault opaque references.
CREATE TABLE IF NOT EXISTS line_channels (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    routing_mode TEXT NOT NULL DEFAULT 'dedicated',
    agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    bot_user_id TEXT,
    bot_display_name TEXT,
    mention_aliases_json TEXT NOT NULL DEFAULT '[]',
    owner_user_ids_json TEXT NOT NULL DEFAULT '[]',
    allowed_approver_user_ids_json TEXT NOT NULL DEFAULT '[]',
    allowed_group_ids_json TEXT NOT NULL DEFAULT '[]',
    approval_actor_policy TEXT NOT NULL DEFAULT 'owner_and_allowed_only',
    default_confirmation_mode TEXT NOT NULL DEFAULT 'always_confirm',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_line_channels_agent
    ON line_channels(agent_id, enabled, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_line_channels_enabled
    ON line_channels(enabled, updated_at DESC);

CREATE TABLE IF NOT EXISTS external_chat_groups (
    id TEXT PRIMARY KEY,
    platform TEXT NOT NULL,
    external_group_id TEXT NOT NULL,
    chat_type TEXT NOT NULL,
    title TEXT,
    default_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    multi_project INTEGER NOT NULL DEFAULT 0,
    retention_days INTEGER NOT NULL DEFAULT 90,
    last_message_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(platform, external_group_id)
);

CREATE INDEX IF NOT EXISTS idx_external_chat_groups_project
    ON external_chat_groups(default_project_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_external_chat_groups_activity
    ON external_chat_groups(platform, last_message_at DESC);

CREATE TABLE IF NOT EXISTS external_group_agent_access (
    group_id TEXT NOT NULL REFERENCES external_chat_groups(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    can_read_history INTEGER NOT NULL DEFAULT 1,
    can_reply INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    PRIMARY KEY (group_id, agent_id)
);

CREATE INDEX IF NOT EXISTS idx_external_group_agent_access_agent
    ON external_group_agent_access(agent_id, can_read_history, can_reply);

-- Canonical shared group history. The UNIQUE(group_id, external_message_id) invariant
-- is the durable one-group/one-history rule: webhook redelivery or multiple agent
-- observers can never duplicate the same external group message.
CREATE TABLE IF NOT EXISTS external_chat_messages (
    id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL REFERENCES external_chat_groups(id) ON DELETE CASCADE,
    external_message_id TEXT NOT NULL,
    sender_external_id TEXT,
    sender_display_name TEXT,
    sender_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    message_type TEXT NOT NULL DEFAULT 'text',
    content_text TEXT,
    quoted_message_id TEXT,
    quote_token TEXT,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    UNIQUE(group_id, external_message_id)
);

-- SQLite cannot index the implicit rowid pseudocolumn by name. This index covers the
-- group/recent-message prefix; rowid is still used as the deterministic tie-breaker in
-- repository queries after the indexed created_at narrowing.
CREATE INDEX IF NOT EXISTS idx_external_chat_messages_group_recent
    ON external_chat_messages(group_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_external_chat_messages_sender
    ON external_chat_messages(group_id, sender_external_id, created_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS external_chat_messages_fts USING fts5(
    message_id UNINDEXED,
    group_id UNINDEXED,
    sender_display_name,
    content_text,
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS external_chat_messages_fts_after_insert
AFTER INSERT ON external_chat_messages
BEGIN
    INSERT INTO external_chat_messages_fts(
        rowid, message_id, group_id, sender_display_name, content_text
    ) VALUES (
        new.rowid, new.id, new.group_id, coalesce(new.sender_display_name, ''), coalesce(new.content_text, '')
    );
END;

CREATE TRIGGER IF NOT EXISTS external_chat_messages_fts_after_delete
AFTER DELETE ON external_chat_messages
BEGIN
    DELETE FROM external_chat_messages_fts WHERE rowid = old.rowid;
END;

CREATE TRIGGER IF NOT EXISTS external_chat_messages_fts_after_update
AFTER UPDATE ON external_chat_messages
BEGIN
    DELETE FROM external_chat_messages_fts WHERE rowid = old.rowid;
    INSERT INTO external_chat_messages_fts(
        rowid, message_id, group_id, sender_display_name, content_text
    ) VALUES (
        new.rowid, new.id, new.group_id, coalesce(new.sender_display_name, ''), coalesce(new.content_text, '')
    );
END;

-- Provider webhook redelivery dedupe independent of message-level dedupe. Platforms
-- may retry deliveries; exactly one row means exactly one accepted delivery.
CREATE TABLE IF NOT EXISTS external_webhook_events (
    platform TEXT NOT NULL,
    webhook_event_id TEXT NOT NULL,
    channel_id TEXT REFERENCES line_channels(id) ON DELETE SET NULL,
    received_at TEXT NOT NULL,
    PRIMARY KEY (platform, webhook_event_id)
);

CREATE INDEX IF NOT EXISTS idx_external_webhook_events_channel
    ON external_webhook_events(channel_id, received_at DESC);

CREATE TABLE IF NOT EXISTS pending_channel_actions (
    id TEXT PRIMARY KEY,
    platform TEXT NOT NULL,
    channel_id TEXT REFERENCES line_channels(id) ON DELETE CASCADE,
    group_id TEXT REFERENCES external_chat_groups(id) ON DELETE CASCADE,
    external_chat_id TEXT,
    agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    requester_external_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    task_prompt TEXT NOT NULL,
    candidate_project_ids_json TEXT NOT NULL DEFAULT '[]',
    selected_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    attention_item_id TEXT REFERENCES attention_items(id) ON DELETE SET NULL,
    quote_token TEXT,
    status TEXT NOT NULL DEFAULT 'PENDING',
    resolved_by TEXT,
    expires_at TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_pending_channel_actions_status_expiry
    ON pending_channel_actions(status, expires_at);
CREATE INDEX IF NOT EXISTS idx_pending_channel_actions_attention
    ON pending_channel_actions(attention_item_id);
CREATE INDEX IF NOT EXISTS idx_pending_channel_actions_group
    ON pending_channel_actions(group_id, status, created_at DESC);

-- Projects are durable thread grouping roots. The project_id column already existed in
-- 0001; this index makes project-centric thread projection queries deterministic.
CREATE INDEX IF NOT EXISTS idx_threads_project_updated
    ON threads(project_id, updated_at DESC);
