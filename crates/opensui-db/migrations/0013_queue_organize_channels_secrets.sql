-- 0013_queue_organize_channels_secrets.sql
-- Wave 4E W2 additive control-plane contract: deterministic mailbox queue control,
-- thread organization/fork metadata, interactive secret request resolution, and
-- teammate/channel messaging with causation-based anti-loop evidence.
-- Existing migrations 0001..0012 are immutable; this migration only adds defaulted
-- columns, new tables, and new indexes.

-- Thread organization and interaction-mode metadata. `settled_at` already exists in
-- 0001_agents_threads_core.sql, so it is intentionally not re-added here (SQLite does
-- not support ADD COLUMN IF NOT EXISTS and duplicate columns would make migration fail).
ALTER TABLE threads ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN snoozed_until TEXT;
ALTER TABLE threads ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN unread_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN interaction_mode TEXT NOT NULL DEFAULT 'default';
ALTER TABLE threads ADD COLUMN forked_from_thread_id TEXT;
ALTER TABLE threads ADD COLUMN forked_from_message_id TEXT;

CREATE INDEX IF NOT EXISTS idx_threads_organization
    ON threads(archived, pinned DESC, snoozed_until, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_threads_fork_origin
    ON threads(forked_from_thread_id, forked_from_message_id);

-- Deterministic mailbox ordering. Legacy rows receive stable positions derived from
-- their original FIFO ordering; new inserts use max(queue_position)+1 inside the
-- repository's immediate write transaction.
ALTER TABLE mailbox_messages ADD COLUMN queue_position INTEGER NOT NULL DEFAULT 0;

UPDATE mailbox_messages
SET queue_position = (
    SELECT COUNT(*)
    FROM mailbox_messages AS older
    WHERE older.thread_id = mailbox_messages.thread_id
      AND (
          older.created_at < mailbox_messages.created_at
          OR (older.created_at = mailbox_messages.created_at AND older.rowid <= mailbox_messages.rowid)
      )
);

CREATE INDEX IF NOT EXISTS idx_mailbox_queue_order
    ON mailbox_messages(thread_id, status, queue_position ASC, created_at ASC);

-- 0002 already created secret_requests without plaintext storage. Add only the missing
-- resolution/handle metadata required by the interactive private-card flow.
ALTER TABLE secret_requests ADD COLUMN secret_ref TEXT;
ALTER TABLE secret_requests ADD COLUMN resolved_at TEXT;
ALTER TABLE secret_requests ADD COLUMN attention_item_id TEXT;

CREATE INDEX IF NOT EXISTS idx_secret_requests_thread_status
    ON secret_requests(thread_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_secret_requests_attention
    ON secret_requests(attention_item_id);

-- Sui Channels v1. Membership is explicit so channel-post authorization is enforced
-- in Rust rather than inferred from prompt text.
CREATE TABLE IF NOT EXISTS channels (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    lead_agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    workspace_path TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_channels_lead ON channels(lead_agent_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS channel_members (
    channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    role TEXT NOT NULL DEFAULT 'member',
    joined_at TEXT NOT NULL,
    PRIMARY KEY (channel_id, agent_id)
);

CREATE INDEX IF NOT EXISTS idx_channel_members_agent ON channel_members(agent_id, joined_at DESC);

-- Direct teammate and channel messages. `causation_id` points at the message that caused
-- this wakeup and `hop_count` is the server-derived chain depth; the control plane halts
-- chains at the hard hop ceiling instead of bouncing agents forever.
CREATE TABLE IF NOT EXISTS teammate_messages (
    id TEXT PRIMARY KEY,
    channel_id TEXT REFERENCES channels(id) ON DELETE CASCADE,
    from_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    to_agent_id TEXT REFERENCES agents(id) ON DELETE SET NULL,
    thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    body TEXT NOT NULL,
    reply_to_id TEXT REFERENCES teammate_messages(id) ON DELETE SET NULL,
    reply_required INTEGER NOT NULL DEFAULT 0,
    causation_id TEXT REFERENCES teammate_messages(id) ON DELETE SET NULL,
    hop_count INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'PENDING',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_teammate_messages_channel
    ON teammate_messages(channel_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_teammate_messages_agent
    ON teammate_messages(to_agent_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_teammate_messages_causation
    ON teammate_messages(causation_id, hop_count);
