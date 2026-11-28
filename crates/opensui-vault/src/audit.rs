use chrono::{DateTime, Utc};
use opensui_db::{Database, DbResult};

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
        let result = async {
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
                &payload_json,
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
            .bind(&payload_json)
            .bind(prev.as_deref())
            .bind(&event_hash)
            .bind(now.to_rfc3339())
            .execute(&mut *conn)
            .await?;
            Ok::<i64, sqlx::Error>(inserted.last_insert_rowid())
        }
        .await;
        match result {
            Ok(rowid) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(rowid)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err.into())
            }
        }
    }

    /// Verify the integrity of the local BLAKE3 audit hash chain.
    pub async fn verify_chain(&self) -> DbResult<bool> {
        let events = self.db.list_audit_events(100_000).await?;
        let mut expected_prev: Option<String> = None;
        for ev in events {
            if ev.previous_hash != expected_prev {
                return Ok(false);
            }
            let payload_json = serde_json::to_string(&ev.payload)?;
            let recomputed = compute_event_hash(
                ev.previous_hash.as_deref(),
                &ev.actor_type,
                &ev.actor_id,
                &ev.action,
                ev.target_type.as_deref(),
                ev.target_id.as_deref(),
                &payload_json,
                ev.created_at,
            );
            if recomputed != ev.event_hash {
                return Ok(false);
            }
            expected_prev = Some(ev.event_hash);
        }
        Ok(true)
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
}
