-- 0028_connect_pairing_cancellation_provenance.sql
-- Pairing cancellation is durable control-plane state, and device enrollment provenance is
-- recorded with the trusted device row. Both columns are additive; pre-existing devices keep
-- NULL enrolled_at/pairing_session_id and are presented as unknown provenance.

ALTER TABLE connect_pairing_sessions ADD COLUMN cancelled_at TEXT;

ALTER TABLE connect_devices ADD COLUMN enrolled_at TEXT;
ALTER TABLE connect_devices ADD COLUMN pairing_session_id TEXT;

CREATE INDEX IF NOT EXISTS idx_connect_devices_pairing_session
  ON connect_devices(pairing_session_id);
