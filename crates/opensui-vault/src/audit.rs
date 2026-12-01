use chrono::{DateTime, Utc};
use opensui_db::{Database, DbResult};
use sqlx::Row;

use crate::redaction::RedactionRegistry;

/// Append-only hash-chained security audit logger (BLAKE3 chain).
#[derive(Clone)]
pub struct AuditLogger {
    db: Database,
    redaction: RedactionRegistry,
    environment_id: String,
}

impl AuditLogger {
    pub fn new(
        db: Database,
        redaction: RedactionRegistry,
        environment_id: impl Into<String>,
    ) -> Self {
        Self {
            db,
            redaction,
            environment_id: environment_id.into(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record(
        &self,
        actor_type: &str,
        actor_id: &str,
        action: &str,
        target_type: Option<&str>,
        target_id: Option<&str>,
        thread_id: Option<&str>,
        agent_id: Option<&str>,
        payload: serde_json::Value,
    ) -> DbResult<i64> {
        let redacted = self.redaction.redact_json(&payload);
        let payload_json = serde_json::to_string(&redacted)?;
        let now = Utc::now();

        // Hash-chain read + append must be one immediate SQLite write transaction.
        // Otherwise two concurrent writers can read the same tip and fork the chain.
        let mut conn = self.db.pool().acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result = self
            .record_on_conn(
                &mut conn,
                actor_type,
                actor_id,
                action,
                target_type,
                target_id,
                thread_id,
                agent_id,
                &payload_json,
                now,
            )
            .await;
        match result {
            Ok(rowid) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(rowid)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    /// Transaction-composable audit append: the hash-chain read and insert run on
    /// the caller's connection or transaction, so the audit record commits — or
    /// rolls back — atomically with the control-plane writes it describes. The
    /// caller must hold the SQLite write lock (BEGIN IMMEDIATE), which serializes
    /// the chain exactly as the standalone `record` does.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_in_transaction(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        actor_type: &str,
        actor_id: &str,
        action: &str,
        target_type: Option<&str>,
        target_id: Option<&str>,
        thread_id: Option<&str>,
        agent_id: Option<&str>,
        payload: serde_json::Value,
    ) -> DbResult<i64> {
        let redacted = self.redaction.redact_json(&payload);
        let payload_json = serde_json::to_string(&redacted)?;
        self.record_on_conn(
            &mut *tx,
            actor_type,
            actor_id,
            action,
            target_type,
            target_id,
            thread_id,
            agent_id,
            &payload_json,
            Utc::now(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_on_conn(
        &self,
        conn: &mut sqlx::SqliteConnection,
        actor_type: &str,
        actor_id: &str,
        action: &str,
        target_type: Option<&str>,
        target_id: Option<&str>,
        thread_id: Option<&str>,
        agent_id: Option<&str>,
        payload_json: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> DbResult<i64> {
        let prev: Option<String> =
            sqlx::query_scalar("SELECT event_hash FROM audit_events ORDER BY seq DESC LIMIT 1")
                .fetch_optional(&mut *conn)
                .await?;
        let event_hash = compute_event_hash(
            prev.as_deref(),
            actor_type,
            actor_id,
            action,
            target_type,
            target_id,
            payload_json,
            now,
        );
        let inserted = sqlx::query(
            r#"
            INSERT INTO audit_events (
                actor_type, actor_id, action, target_type, target_id, thread_id, agent_id,
                environment_id, payload_json, previous_hash, event_hash, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(actor_type)
        .bind(actor_id)
        .bind(action)
        .bind(target_type)
        .bind(target_id)
        .bind(thread_id)
        .bind(agent_id)
        .bind(&self.environment_id)
        .bind(payload_json)
        .bind(prev.as_deref())
        .bind(&event_hash)
        .bind(now.to_rfc3339())
        .execute(&mut *conn)
        .await?;
        Ok(inserted.last_insert_rowid())
    }

    /// Verify the integrity of every row in the local BLAKE3 audit hash chain.
    /// Rows are streamed in bounded pages so a table larger than any fixed cap cannot
    /// hide tampering beyond the first page.
    pub async fn verify_chain(&self) -> DbResult<bool> {
        self.verify_chain_with_batch_size(5_000).await
    }

    async fn verify_chain_with_batch_size(&self, batch_size: i64) -> DbResult<bool> {
        let mut expected_prev: Option<String> = None;
        let mut last_seq = 0_i64;
        loop {
            let rows = sqlx::query(
                r#"
                SELECT seq, actor_type, actor_id, action, target_type, target_id,
                       payload_json, previous_hash, event_hash, created_at
                FROM audit_events
                WHERE seq > ?
                ORDER BY seq ASC
                LIMIT ?
                "#,
            )
            .bind(last_seq)
            .bind(batch_size)
            .fetch_all(self.db.pool())
            .await?;
            if rows.is_empty() {
                return Ok(true);
            }
            let row_count = rows.len();
            for row in rows {
                let seq: i64 = row.try_get("seq")?;
                let previous_hash: Option<String> = row.try_get("previous_hash")?;
                if previous_hash != expected_prev {
                    return Ok(false);
                }
                let actor_type: String = row.try_get("actor_type")?;
                let actor_id: String = row.try_get("actor_id")?;
                let action: String = row.try_get("action")?;
                let target_type: Option<String> = row.try_get("target_type")?;
                let target_id: Option<String> = row.try_get("target_id")?;
                let payload_json: String = row.try_get("payload_json")?;
                let event_hash: String = row.try_get("event_hash")?;
                let created_at_text: String = row.try_get("created_at")?;
                let created_at = DateTime::parse_from_rfc3339(&created_at_text)
                    .map_err(|err| sqlx::Error::Decode(Box::new(err)))?
                    .with_timezone(&Utc);
                let recomputed = compute_event_hash(
                    previous_hash.as_deref(),
                    &actor_type,
                    &actor_id,
                    &action,
                    target_type.as_deref(),
                    target_id.as_deref(),
                    &payload_json,
                    created_at,
                );
                if recomputed != event_hash {
                    return Ok(false);
                }
                expected_prev = Some(event_hash);
                last_seq = seq;
            }
            if row_count < batch_size as usize {
                return Ok(true);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_event_hash(
    prev_hash: Option<&str>,
    actor_type: &str,
    actor_id: &str,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<&str>,
    payload_json: &str,
    created_at: DateTime<Utc>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(prev_hash.unwrap_or("GENESIS").as_bytes());
    hasher.update(b"|");
    hasher.update(actor_type.as_bytes());
    hasher.update(b"|");
    hasher.update(actor_id.as_bytes());
    hasher.update(b"|");
    hasher.update(action.as_bytes());
    hasher.update(b"|");
    hasher.update(target_type.unwrap_or("").as_bytes());
    hasher.update(b"|");
    hasher.update(target_id.unwrap_or("").as_bytes());
    hasher.update(b"|");
    hasher.update(payload_json.as_bytes());
    hasher.update(b"|");
    hasher.update(created_at.to_rfc3339().as_bytes());
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn audit_hash_chain_verifies_and_redacts_secrets() {
        let db = Database::connect_in_memory().await.unwrap();
        let reg = RedactionRegistry::new();
        reg.register_secret("top-secret-api-key-999");
        let audit = AuditLogger::new(db.clone(), reg, "local");

        audit
            .record(
                "agent",
                "agt_1",
                "delegate.create",
                Some("task"),
                Some("tsk_1"),
                Some("thr_1"),
                Some("agt_1"),
                serde_json::json!({"note": "used top-secret-api-key-999"}),
            )
            .await
            .unwrap();
        audit
            .record(
                "system",
                "verifier",
                "verify.pass",
                Some("task"),
                Some("tsk_1"),
                Some("thr_1"),
                Some("agt_1"),
                serde_json::json!({"exit_code": 0}),
            )
            .await
            .unwrap();

        assert!(audit.verify_chain().await.unwrap());
        let events = db.list_audit_events(10).await.unwrap();
        assert_eq!(events.len(), 2);
        assert!(!events[0]
            .payload
            .to_string()
            .contains("top-secret-api-key-999"));
    }
    #[tokio::test]
    async fn audit_chain_verification_paginates_and_detects_tampering_after_page_boundary() {
        let db = Database::connect_in_memory().await.unwrap();
        let audit = AuditLogger::new(db.clone(), RedactionRegistry::new(), "local");
        for ix in 0..7 {
            audit
                .record(
                    "system",
                    "test",
                    &format!("event.{ix}"),
                    None,
                    None,
                    None,
                    None,
                    serde_json::json!({"ix": ix}),
                )
                .await
                .unwrap();
        }
        assert!(audit.verify_chain_with_batch_size(3).await.unwrap());
        sqlx::query("UPDATE audit_events SET payload_json = '{\"tampered\":true}' WHERE seq = 5")
            .execute(db.pool())
            .await
            .unwrap();
        assert!(!audit.verify_chain_with_batch_size(3).await.unwrap());
    }
}
