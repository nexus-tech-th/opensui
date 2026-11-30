//! Finish migration 0024 before exposing the migrated database to the daemon.
use crate::{Database, DbResult};
use serde_json::{json, Value};
use sqlx::{Connection, Row};

impl Database {
    pub(crate) async fn repair_legacy_quota_wakes(&self) -> DbResult<()> {
        let mut conn = self.pool().acquire().await?;
        let pending: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM legacy_quota_wakes)")
            .fetch_one(&mut *conn)
            .await?;
        if !pending {
            return Ok(());
        }

        loop {
            let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
            let Some(row) = sqlx::query(
                "SELECT e.id, e.payload_json, e.idempotency_key FROM legacy_quota_wakes w
                 JOIN outbox_effects e ON e.id=w.effect_id ORDER BY w.effect_id LIMIT 1",
            )
            .fetch_optional(&mut *tx)
            .await?
            else {
                tx.commit().await?;
                return Ok(());
            };
            let id: String = row.try_get("id")?;
            let key: String = row.try_get("idempotency_key")?;
            let mut payload: Value = serde_json::from_str(row.try_get("payload_json")?)?;
            let parent = payload["thread_id"].as_str().unwrap_or_default().to_owned();
            let linked = payload["input_message_id"].as_str();
            let prompt = payload["prompt"].as_str();
            let receipt: Option<(String, String, String)> = sqlx::query_as(
                "SELECT id,content,created_at FROM thread_messages WHERE thread_id=? AND role='subagent_result'
                 AND created_by='subagent_wakeup' AND (id=? OR (? IS NULL AND content=?)) ORDER BY seq LIMIT 1",
            ).bind(&parent).bind(linked).bind(linked).bind(prompt).fetch_optional(&mut *tx).await?;

            let body = prompt
                .or_else(|| receipt.as_ref().map(|(_, text, _)| text.as_str()))
                .unwrap_or_default();
            let mut members: Vec<String> = body
                .lines()
                .filter_map(|line| {
                    let (id, thread) = line
                        .strip_prefix("- Task ID: `")?
                        .split_once("` | Child Thread: `")?;
                    thread.strip_suffix('`')?;
                    Some(id.to_owned())
                })
                .collect();
            let matches = |ids: &[String]| {
                !ids.is_empty()
                    && key
                        == format!(
                            "wake-parent:{parent}:{}",
                            blake3::hash(ids.join(",").as_bytes())
                        )
            };
            if !matches(&members) {
                // Summaries can themselves quote task headings. The original writer
                // stamped the whole batch together; verify these candidate groups
                // with the same digest before changing any member's cursor.
                members.clear();
                let batches: Vec<String> = sqlx::query_scalar(
                    "SELECT json_group_array(id) FROM (
                         SELECT delivered_at,id FROM delegated_tasks WHERE parent_thread_id=? AND delivered_at IS NOT NULL
                         ORDER BY delivered_at,created_at,id
                     ) GROUP BY delivered_at",
                )
                .bind(&parent)
                .fetch_all(&mut *tx)
                .await?;
                for batch in batches {
                    let ids: Vec<String> = serde_json::from_str(&batch)?;
                    if matches(&ids) {
                        members = ids;
                        break;
                    }
                }
            }

            sqlx::query(
                "INSERT OR IGNORE INTO delegated_wake_members(task_id,effect_id)
                 SELECT id,? FROM delegated_tasks WHERE parent_thread_id=? AND id IN (SELECT value FROM json_each(?))",
            ).bind(&id).bind(&parent).bind(serde_json::to_string(&members)?).execute(&mut *tx).await?;
            let received_at = receipt.as_ref().map(|(_, _, date)| date.as_str());
            sqlx::query(
                "UPDATE delegated_tasks SET delivered_at=? WHERE parent_thread_id=?
                 AND id IN (SELECT task_id FROM delegated_wake_members WHERE effect_id=?)",
            )
            .bind(received_at)
            .bind(&parent)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            payload["delivered_tasks"] = json!(members);
            if let Some((input, _, _)) = &receipt {
                payload["input_message_id"] = json!(input);
                payload
                    .as_object_mut()
                    .expect("migrated object")
                    .remove("prompt");
            }
            // Preserve quota due times and prior terminal outcomes with a genuine
            // receipt. Reopen even a previously exhausted send if delivery never landed.
            sqlx::query(
                "UPDATE outbox_effects SET payload_json=?, status=CASE WHEN status='RUNNING'
                 OR (? IS NULL AND status IN ('FAILED','DONE')) THEN 'PENDING' ELSE status END WHERE id=?",
            ).bind(serde_json::to_string(&payload)?).bind(received_at).bind(&id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM legacy_quota_wakes WHERE effect_id=?")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
    }
}
