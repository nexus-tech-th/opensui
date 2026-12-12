-- 0031_connect_pairing_phase2_hardening.sql
-- Pairing Protocol Hardening Phase 2:
-- 1. Explicit session generation/epoch tracking on pairing sessions and enrolled devices.
-- 2. Generation-scoped durable cancellation records (`connect_pairing_cancellations`).
-- 3. Generation-scoped durable enrollment/lifecycle outcomes (`connect_pairing_outcomes`).
-- 4. Cryptographic device acknowledgement and readiness records (`connect_pairing_acknowledgements`).
-- Security invariant: never store raw PSKs, short codes, or private keys; only public verifying
-- keys, handshake transcript hashes, and signed ack evidence are persisted. All columns are
-- additive; legacy rows default to generation 1 / NULL post-commit stage.

ALTER TABLE connect_pairing_sessions ADD COLUMN session_generation INTEGER NOT NULL DEFAULT 1;
ALTER TABLE connect_pairing_sessions ADD COLUMN post_commit_stage TEXT
  CHECK (post_commit_stage IS NULL OR post_commit_stage IN ('enrollment_committed','device_acknowledged','ready'));
ALTER TABLE connect_pairing_sessions ADD COLUMN committed_generation INTEGER;
ALTER TABLE connect_pairing_sessions ADD COLUMN committed_device_id TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN committed_at TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN acknowledged_at TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN ready_at TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN terminal_outcome TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN terminal_generation INTEGER;
ALTER TABLE connect_pairing_sessions ADD COLUMN terminal_reason TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN terminal_cause TEXT;
ALTER TABLE connect_pairing_sessions ADD COLUMN terminal_at TEXT;

ALTER TABLE connect_devices ADD COLUMN pairing_generation INTEGER;
ALTER TABLE connect_devices ADD COLUMN pairing_stage TEXT
  CHECK (pairing_stage IS NULL OR pairing_stage IN ('enrollment_committed','device_acknowledged','ready'));
ALTER TABLE connect_devices ADD COLUMN acknowledged_at TEXT;
ALTER TABLE connect_devices ADD COLUMN ready_at TEXT;

CREATE INDEX IF NOT EXISTS idx_connect_devices_pairing_session_gen
  ON connect_devices(pairing_session_id, pairing_generation);

CREATE TABLE IF NOT EXISTS connect_pairing_cancellations (
  pairing_session_id TEXT NOT NULL,
  session_generation INTEGER NOT NULL CHECK (session_generation > 0),
  correlation_id TEXT NOT NULL,
  status TEXT NOT NULL
    CHECK (status IN ('cancelled','expired','rejected','failed','disconnected','enrollment_committed')),
  reason TEXT,
  cause TEXT,
  cancelled_at TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY (pairing_session_id, session_generation),
  FOREIGN KEY (pairing_session_id) REFERENCES connect_pairing_sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS connect_pairing_outcomes (
  pairing_session_id TEXT NOT NULL,
  session_generation INTEGER NOT NULL CHECK (session_generation > 0),
  correlation_id TEXT NOT NULL,
  attention_id TEXT,
  device_id TEXT,
  outcome TEXT NOT NULL
    CHECK (outcome IN ('pending','claimed','approved','enrollment_committed','device_acknowledged','ready','cancelled','expired','rejected','failed','disconnected')),
  reason TEXT,
  cause TEXT,
  transcript_hash_b64 TEXT,
  device_signing_public_key TEXT,
  committed_at TEXT,
  acknowledged_at TEXT,
  ready_at TEXT,
  resolved_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY (pairing_session_id, session_generation),
  FOREIGN KEY (pairing_session_id) REFERENCES connect_pairing_sessions(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_connect_pairing_outcomes_attention
  ON connect_pairing_outcomes(attention_id);

CREATE INDEX IF NOT EXISTS idx_connect_pairing_outcomes_device
  ON connect_pairing_outcomes(device_id, pairing_session_id);

CREATE TABLE IF NOT EXISTS connect_pairing_acknowledgements (
  pairing_session_id TEXT NOT NULL,
  session_generation INTEGER NOT NULL CHECK (session_generation > 0),
  device_id TEXT NOT NULL,
  device_signing_public_key TEXT NOT NULL,
  transcript_hash_b64 TEXT NOT NULL,
  ack_nonce TEXT NOT NULL,
  signature TEXT NOT NULL,
  verified_at TEXT NOT NULL,
  ready_at TEXT,
  ready_connect_session_id TEXT,
  PRIMARY KEY (pairing_session_id, session_generation),
  FOREIGN KEY (pairing_session_id) REFERENCES connect_pairing_sessions(id) ON DELETE CASCADE
);
