-- Causal wake ordering compares the parent thread expression of every still-live
-- WAKE_PARENT row on each claim. Without a matching partial expression index that
-- correlated scan is quadratic in the number of pending wakes and runs inside the
-- immediate claim transaction.
CREATE INDEX IF NOT EXISTS idx_outbox_active_wake_parent ON outbox_effects(
    COALESCE(json_extract(payload_json,'$.parent_thread_id'), json_extract(payload_json,'$.thread_id'))
) WHERE kind = 'WAKE_PARENT' AND status IN ('PENDING','RUNNING');
