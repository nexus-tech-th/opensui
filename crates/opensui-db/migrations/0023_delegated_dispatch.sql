-- A child can be reserved for one wake before its parent receives the transcript
-- message. Only receipt of that message (or an explicit task-status read) marks delivery.
CREATE TABLE delegated_wake_members (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES delegated_tasks(id) ON DELETE CASCADE,
    effect_id TEXT NOT NULL REFERENCES outbox_effects(id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX idx_delegated_wake_effect ON delegated_wake_members(effect_id);

INSERT OR IGNORE INTO delegated_wake_members(task_id, effect_id)
SELECT task.id, effect.id
FROM outbox_effects AS effect
JOIN json_each(effect.payload_json, '$.delivered_tasks') AS member
JOIN delegated_tasks AS task ON task.id = member.value
WHERE effect.kind = 'WAKE_PARENT' AND effect.status != 'DONE'
  AND task.parent_thread_id = json_extract(effect.payload_json, '$.thread_id')
ORDER BY effect.created_at, effect.id;

-- An old sender could set the cursor and exhaust its retries before the parent
-- received a message. Preserve evidence of actual delivery and reopen missing sends.
UPDATE delegated_tasks AS task SET delivered_at = NULL
WHERE EXISTS (
    SELECT 1 FROM delegated_wake_members AS member
    JOIN outbox_effects AS effect ON effect.id = member.effect_id
    WHERE member.task_id = task.id AND NOT EXISTS (
        SELECT 1 FROM thread_messages AS msg
        WHERE msg.thread_id = task.parent_thread_id AND msg.created_by = 'subagent_wakeup'
          AND (msg.id = json_extract(effect.payload_json, '$.input_message_id')
               OR msg.content = json_extract(effect.payload_json, '$.prompt'))
    )
);
UPDATE outbox_effects AS effect
SET payload_json = json_set(payload_json, '$.recover_legacy_input', json('true')),
    status = CASE WHEN status = 'FAILED' THEN 'PENDING' ELSE status END
WHERE id IN (SELECT effect_id FROM delegated_wake_members)
  AND (status != 'FAILED' OR EXISTS (
      SELECT 1 FROM delegated_wake_members AS member JOIN delegated_tasks AS task ON task.id = member.task_id
      WHERE member.effect_id = effect.id AND task.delivered_at IS NULL
  ));

-- Older quota jobs could hold a child turn without naming its delegation. Retain
-- its original due time and attach the driver before checking for orphaned tasks.
UPDATE outbox_effects AS effect
SET payload_json = json_set(payload_json, '$.delegated_task_id', (
    SELECT id FROM delegated_tasks WHERE work_state = 'working'
      AND child_thread_id = json_extract(effect.payload_json, '$.thread_id') LIMIT 1
), '$.verification_attempt', 0, '$.recover_legacy_input', json('true'))
WHERE effect.kind = 'RETRY_RATE_LIMIT' AND effect.status IN ('PENDING', 'RUNNING')
  AND json_extract(effect.payload_json, '$.delegated_task_id') IS NULL
  AND EXISTS (
      SELECT 1 FROM delegated_tasks AS task
      WHERE task.work_state = 'working' AND task.child_thread_id = json_extract(effect.payload_json, '$.thread_id')
  );

-- The initial child driver used to exist only in memory. Link legacy work to the
-- same outbox path used by new delegations. An outstanding approval belongs to the operator.
INSERT INTO outbox_effects(id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key)
SELECT 'obx_' || lower(hex(randomblob(16))), 'START_TURN',
       json_object('thread_id', task.child_thread_id, 'delegated_task_id', task.id,
                   'verification_attempt', 0, 'created_by', 'system', 'prompt', task.task_prompt,
                   'fresh_context', json('true'), 'recover_legacy_input', json('true')),
       'PENDING', 0, task.created_at, task.created_at, task.updated_at, 'delegated-start:' || task.id
FROM delegated_tasks AS task
WHERE task.work_state = 'working'
  AND NOT EXISTS (SELECT 1 FROM outbox_effects AS effect
                  WHERE json_extract(effect.payload_json, '$.delegated_task_id') = task.id
                    AND effect.status IN ('PENDING', 'RUNNING'))
  AND NOT EXISTS (SELECT 1 FROM attention_items WHERE delegated_task_id = task.id
                  AND kind = 'COMMAND_APPROVAL' AND resolved_at IS NULL);

-- Complete the other side of the old crash window when the child result was
-- committed and the daemon stopped before it reserved the parent's wake.
INSERT INTO outbox_effects(id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key)
SELECT 'obx_' || lower(hex(randomblob(16))), 'WAKE_PARENT',
       json_object('parent_thread_id', task.parent_thread_id), 'PENDING', 0,
       min(task.updated_at), min(task.updated_at), min(task.updated_at), 'recover-child-results:' || task.parent_thread_id
FROM delegated_tasks AS task
WHERE task.work_state IN ('result_available','failed','cancelled') AND task.delivered_at IS NULL
  AND NOT EXISTS (SELECT 1 FROM delegated_wake_members WHERE task_id=task.id)
  AND NOT EXISTS (SELECT 1 FROM delegated_tasks AS sibling WHERE sibling.parent_thread_id=task.parent_thread_id
                  AND sibling.work_state IN ('working','waiting_for_children'))
GROUP BY task.parent_thread_id;

CREATE INDEX idx_outbox_active_delegation
ON outbox_effects(json_extract(payload_json, '$.delegated_task_id'))
WHERE status IN ('PENDING', 'RUNNING');
