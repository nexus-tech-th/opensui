-- Old quota deferrals preserved the wake's key and input, but replaced its kind
-- and dropped its member list. Retain a restartable worklist for the data repair:
-- the original batch key is a BLAKE3 digest which SQLite cannot verify itself.
CREATE TABLE legacy_quota_wakes (
    effect_id TEXT PRIMARY KEY NOT NULL REFERENCES outbox_effects(id) ON DELETE CASCADE
) WITHOUT ROWID;

INSERT INTO legacy_quota_wakes(effect_id)
SELECT id FROM outbox_effects
WHERE kind = 'RETRY_RATE_LIMIT' AND json_extract(payload_json,'$.created_by') = 'subagent_wakeup'
  AND idempotency_key = 'wake-parent:' || json_extract(payload_json,'$.thread_id') || ':' || substr(idempotency_key,-64)
  AND substr(idempotency_key,-64) NOT GLOB '*[^0-9a-f]*'
  AND (json_type(payload_json,'$.prompt')='text' OR json_type(payload_json,'$.input_message_id')='text');

UPDATE outbox_effects
SET kind='WAKE_PARENT',
    payload_json=json_set(json_remove(payload_json,'$.delegated_task_id','$.verification_attempt'),
                          '$.parent_thread_id',json_extract(payload_json,'$.thread_id'),
                          '$.recover_legacy_input',json('true'))
WHERE id IN (SELECT effect_id FROM legacy_quota_wakes);

-- If the receiving parent is itself a running child, 0023 may have mistaken
-- its incoming wake for the driver of its own delegation.
INSERT INTO outbox_effects(id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key)
SELECT 'obx_' || lower(hex(randomblob(16))), 'START_TURN',
       json_object('thread_id',task.child_thread_id,'delegated_task_id',task.id,
                   'verification_attempt',0,'created_by','system','prompt',task.task_prompt,
                   'fresh_context',json('true'),'recover_legacy_input',json('true')),
       'PENDING',0,task.created_at,task.created_at,task.updated_at,'recover-nested-child:' || task.id
FROM delegated_tasks AS task
WHERE task.work_state='working'
  AND task.child_thread_id IN (SELECT json_extract(effect.payload_json,'$.thread_id')
                               FROM legacy_quota_wakes JOIN outbox_effects AS effect ON effect.id=effect_id)
  AND NOT EXISTS (SELECT 1 FROM outbox_effects WHERE status IN ('PENDING','RUNNING')
                  AND json_extract(payload_json,'$.delegated_task_id')=task.id)
  AND NOT EXISTS (SELECT 1 FROM attention_items WHERE delegated_task_id=task.id
                  AND kind='COMMAND_APPROVAL' AND resolved_at IS NULL);

-- Terminal tasks committed on version 23 before their wake was reserved can
-- have no remaining child driver, particularly after cancellation during approval.
INSERT INTO outbox_effects(id,kind,payload_json,status,attempts,run_after,created_at,updated_at,idempotency_key)
SELECT 'obx_' || lower(hex(randomblob(16))), 'WAKE_PARENT',json_object('parent_thread_id',task.parent_thread_id),
       'PENDING',0,min(task.updated_at),min(task.updated_at),min(task.updated_at),'recover-v23-results:' || task.parent_thread_id
FROM delegated_tasks AS task
WHERE task.work_state IN ('result_available','failed','cancelled') AND task.delivered_at IS NULL
  AND NOT EXISTS (SELECT 1 FROM delegated_wake_members WHERE task_id=task.id)
  AND NOT EXISTS (SELECT 1 FROM delegated_tasks AS sibling WHERE sibling.parent_thread_id=task.parent_thread_id
                  AND sibling.work_state IN ('working','waiting_for_children'))
  AND NOT EXISTS (SELECT 1 FROM outbox_effects WHERE kind='WAKE_PARENT' AND status IN ('PENDING','RUNNING')
                  AND json_extract(payload_json,'$.parent_thread_id')=task.parent_thread_id
                  AND json_extract(payload_json,'$.prompt') IS NULL AND json_extract(payload_json,'$.input_message_id') IS NULL)
GROUP BY task.parent_thread_id;
