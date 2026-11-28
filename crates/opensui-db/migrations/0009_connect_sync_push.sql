-- 0009_connect_sync_push.sql
-- OpenSUI Connect: accountless device pairing, Noise sessions/routes, linked environments,
-- resumable sync receipts/state, zero-knowledge relay registrations, and sealed push outbox.
-- Security invariant: *_secret_ref columns are opaque references to OS secure storage or
-- opensui-vault only. Raw pairing secrets, push tokens, private keys, prompts, and notification
-- plaintext MUST never be stored in SQLite.

CREATE TABLE IF NOT EXISTS connect_devices (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  label TEXT NOT NULL,
  platform TEXT NOT NULL,
  app_version TEXT,
  noise_public_key TEXT NOT NULL,
  signing_public_key TEXT NOT NULL,
  key_fingerprint TEXT NOT NULL UNIQUE,
  signing_key_fingerprint TEXT NOT NULL,
  scopes_json TEXT NOT NULL,
  trust_state TEXT NOT NULL DEFAULT 'pending'
    CHECK (trust_state IN ('pending','trusted','revoked')),
  paired_via TEXT NOT NULL,
  last_seen_at TEXT,
  expires_at TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE INDEX IF NOT EXISTS idx_connect_devices_environment
  ON connect_devices(environment_id, trust_state);

CREATE TABLE IF NOT EXISTS connect_pairing_sessions (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  code_hash TEXT UNIQUE,
  lookup_key_hash TEXT UNIQUE,
  psk_secret_ref TEXT NOT NULL,
  routes_json TEXT NOT NULL DEFAULT '[]',
  scopes_json TEXT NOT NULL DEFAULT '[]',
  requires_approval INTEGER NOT NULL DEFAULT 1,
  remaining_uses INTEGER NOT NULL DEFAULT 1,
  attempt_count INTEGER NOT NULL DEFAULT 0,
  expires_at TEXT NOT NULL,
  consumed_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE INDEX IF NOT EXISTS idx_connect_pairing_sessions_expiry
  ON connect_pairing_sessions(environment_id, expires_at, consumed_at);

CREATE TABLE IF NOT EXISTS connect_sessions (
  id TEXT PRIMARY KEY,
  device_id TEXT NOT NULL REFERENCES connect_devices(id) ON DELETE CASCADE,
  environment_id TEXT NOT NULL,
  noise_session_id TEXT NOT NULL,
  transcript_hash TEXT NOT NULL,
  route_kind TEXT NOT NULL,
  remote_addr_hash TEXT,
  protocol_version INTEGER NOT NULL,
  connected_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  last_activity_at TEXT,
  expires_at TEXT,
  closed_at TEXT,
  close_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_connect_sessions_device
  ON connect_sessions(device_id, closed_at);

CREATE TABLE IF NOT EXISTS connect_environment_routes (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  route_kind TEXT NOT NULL
    CHECK (route_kind IN ('localhost','lan','tailnet','wireguard','webrtc-direct','public-https','relay-ws')),
  base_url TEXT NOT NULL,
  priority INTEGER NOT NULL,
  learned INTEGER NOT NULL DEFAULT 0,
  trusted INTEGER NOT NULL DEFAULT 0,
  last_ok_at TEXT,
  last_error TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(environment_id, base_url)
);

CREATE INDEX IF NOT EXISTS idx_connect_environment_routes_priority
  ON connect_environment_routes(environment_id, priority ASC);

CREATE TABLE IF NOT EXISTS linked_environments (
  id TEXT PRIMARY KEY,
  direction TEXT NOT NULL CHECK (direction IN ('outgoing','incoming')),
  local_environment_id TEXT NOT NULL,
  remote_environment_id TEXT NOT NULL,
  remote_label TEXT NOT NULL,
  remote_noise_public_key TEXT NOT NULL,
  remote_signing_public_key TEXT NOT NULL,
  remote_key_fingerprint TEXT NOT NULL,
  access_level TEXT NOT NULL
    CHECK (access_level IN ('read-only','approval-required','task-delegate','full-access')),
  scopes_json TEXT NOT NULL,
  permission_ceiling_json TEXT NOT NULL,
  link_origin TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active'
    CHECK (status IN ('pending','active','expired','revoked')),
  routes_json TEXT NOT NULL DEFAULT '[]',
  relay_urls_json TEXT NOT NULL DEFAULT '[]',
  last_reached_at TEXT,
  last_error TEXT,
  expires_at TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(direction, local_environment_id, remote_environment_id)
);

CREATE TABLE IF NOT EXISTS connect_revocations (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  environment_id TEXT NOT NULL,
  device_id TEXT,
  key_fingerprint TEXT,
  reason TEXT NOT NULL,
  revoked_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  signature TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_connect_revocations_environment
  ON connect_revocations(environment_id, seq DESC);

CREATE TABLE IF NOT EXISTS sync_command_receipts (
  id TEXT PRIMARY KEY,
  device_id TEXT NOT NULL REFERENCES connect_devices(id) ON DELETE CASCADE,
  client_request_id TEXT NOT NULL,
  command_type TEXT NOT NULL,
  status TEXT NOT NULL
    CHECK (status IN ('accepted','running','completed','failed','rejected')),
  result_json TEXT,
  error_json TEXT,
  first_event_seq INTEGER,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  completed_at TEXT,
  UNIQUE(device_id, client_request_id)
);

CREATE INDEX IF NOT EXISTS idx_sync_command_receipts_retention
  ON sync_command_receipts(created_at);

CREATE TABLE IF NOT EXISTS sync_client_states (
  device_id TEXT NOT NULL REFERENCES connect_devices(id) ON DELETE CASCADE,
  stream_key TEXT NOT NULL,
  cursor TEXT,
  cursor_seq INTEGER,
  synchronized_at TEXT,
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY (device_id, stream_key)
);

CREATE TABLE IF NOT EXISTS relay_registrations (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  relay_url TEXT NOT NULL,
  mailbox_id TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  status TEXT NOT NULL DEFAULT 'disabled'
    CHECK (status IN ('disabled','connecting','connected','error')),
  last_connected_at TEXT,
  last_error TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(environment_id, relay_url)
);

CREATE TABLE IF NOT EXISTS push_devices (
  id TEXT PRIMARY KEY,
  connect_device_id TEXT NOT NULL REFERENCES connect_devices(id) ON DELETE CASCADE,
  platform TEXT NOT NULL CHECK (platform IN ('ios','android','web')),
  provider TEXT NOT NULL CHECK (provider IN ('apns','fcm','webpush')),
  push_token_secret_ref TEXT,
  webpush_endpoint TEXT,
  webpush_p256dh TEXT,
  webpush_auth_secret_ref TEXT,
  notification_key_ref TEXT NOT NULL,
  language TEXT,
  level TEXT NOT NULL DEFAULT 'needs-me',
  preview_mode TEXT NOT NULL DEFAULT 'redacted',
  sound TEXT,
  muted_until TEXT,
  live_activity_push_token_secret_ref TEXT,
  live_activity_started_at TEXT,
  away INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  unregistered_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_push_devices_connect_device
  ON push_devices(connect_device_id, unregistered_at);

CREATE TABLE IF NOT EXISTS push_outbox (
  id TEXT PRIMARY KEY,
  push_device_id TEXT NOT NULL REFERENCES push_devices(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  sealed_payload BLOB NOT NULL,
  payload_nonce BLOB NOT NULL,
  priority INTEGER NOT NULL DEFAULT 5 CHECK (priority BETWEEN 0 AND 10),
  ttl_seconds INTEGER NOT NULL DEFAULT 86400,
  status TEXT NOT NULL DEFAULT 'pending'
    CHECK (status IN ('pending','sending','sent','failed','cancelled')),
  attempts INTEGER NOT NULL DEFAULT 0,
  run_after TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  last_error TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  sent_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_push_outbox_due
  ON push_outbox(status, run_after);

-- Client-side offline action queue shape. Hosts may also use this table for local
-- first-party clients; mobile/browser implementations store the same contract in
-- their own application database. Destructive actions must transition through
-- needs_user_confirmation rather than being silently replayed.
CREATE TABLE IF NOT EXISTS client_outbox_actions (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  client_request_id TEXT NOT NULL UNIQUE,
  command_type TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  precondition_json TEXT,
  optimistic_projection_json TEXT,
  status TEXT NOT NULL
    CHECK (status IN ('queued','sending','acknowledged','failed','needs_user_confirmation')),
  attempts INTEGER NOT NULL DEFAULT 0,
  next_retry_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  sent_at TEXT,
  ack_seq INTEGER,
  error_json TEXT
);

CREATE INDEX IF NOT EXISTS idx_client_outbox_actions_due
  ON client_outbox_actions(environment_id, status, next_retry_at);
