use std::fmt;

use chrono::{DateTime, Utc};
use sqlx::{Connection, Row};

use crate::error::DbResult;
use crate::pool::Database;
use crate::repos::parse_dt;

/// Internal private control-plane cleanup ticket for a vault store whose reference was
/// never safely returned. `sealed_handle` is a deletion-only opaque AEAD token; it is
/// deliberately never serialized into events or public DTOs.
pub struct VaultRecoveryTicket {
    id: String,
    sealed_handle: String,
    attempt_count: i64,
    next_retry_at: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl VaultRecoveryTicket {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Opaque deletion-only token used solely by the control-plane reconciler. It is
    /// never serialized into a public DTO or event payload.
    pub fn sealed_handle(&self) -> &str {
        &self.sealed_handle
    }

    pub fn attempt_count(&self) -> i64 {
        self.attempt_count
    }
}

impl fmt::Debug for VaultRecoveryTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VaultRecoveryTicket")
            .field("id", &self.id)
            .field("sealed_handle", &"<opaque>")
            .field("attempt_count", &self.attempt_count)
            .field("next_retry_at", &self.next_retry_at)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

impl Database {
    /// Recovery tickets are the safety margin for power-loss/crash recovery, so their
    /// reservation, deletion, and resealing commits must be durable before the engine
    /// acts on them. Temporarily use FULL sync only on this short operation rather than
    /// making every ordinary streamed/control-plane write pay FULL-sync write latency.
    async fn acquire_recovery_ticket_connection(
        &self,
    ) -> DbResult<sqlx::pool::PoolConnection<sqlx::Sqlite>> {
        let mut conn = self.pool().acquire().await?;
        sqlx::query("PRAGMA synchronous = FULL")
            .execute(&mut *conn)
            .await?;
        Ok(conn)
    }

    async fn reset_recovery_ticket_connection(conn: &mut sqlx::pool::PoolConnection<sqlx::Sqlite>) {
        let _ = sqlx::query("PRAGMA synchronous = NORMAL")
            .execute(&mut **conn)
            .await;
    }

    /// Reserve one bounded cleanup ticket before a risky vault store is opened.
    /// The count check and insert share one immediate transaction; no vault or other
    /// blocking I/O is performed while that transaction is open.
    pub async fn reserve_vault_recovery_ticket(
        &self,
        id: &str,
        sealed_handle: &str,
        max_tickets: i64,
    ) -> DbResult<bool> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.acquire_recovery_ticket_connection().await?;
        let result: DbResult<bool> = async {
            let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM vault_recovery_tickets")
                .fetch_one(&mut *tx)
                .await?;
            if count >= max_tickets {
                return Ok(false);
            }
            sqlx::query(
                r#"
                INSERT INTO vault_recovery_tickets (
                    id, sealed_handle, attempt_count, next_retry_at, created_at, updated_at
                ) VALUES (?, ?, 0, 0, ?, ?)
                "#,
            )
            .bind(id)
            .bind(sealed_handle)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(true)
        }
        .await;
        Self::reset_recovery_ticket_connection(&mut conn).await;
        result
    }

    /// Re-create or refresh a safety-critical cleanup ticket when the outcome of an
    /// earlier delete was uncertain. This deliberately bypasses the admission cap:
    /// dropping an already-minted handle would be less safe than temporarily exceeding it.
    pub async fn upsert_vault_recovery_ticket(
        &self,
        id: &str,
        sealed_handle: &str,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.acquire_recovery_ticket_connection().await?;
        let result = sqlx::query(
            r#"
            INSERT INTO vault_recovery_tickets (
                id, sealed_handle, attempt_count, next_retry_at, created_at, updated_at
            ) VALUES (?, ?, 0, 0, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                sealed_handle = excluded.sealed_handle,
                next_retry_at = 0,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(id)
        .bind(sealed_handle)
        .bind(&now)
        .bind(&now)
        .execute(&mut *conn)
        .await;
        Self::reset_recovery_ticket_connection(&mut conn).await;
        result?;
        Ok(())
    }

    pub async fn delete_vault_recovery_ticket(&self, id: &str) -> DbResult<bool> {
        let mut conn = self.acquire_recovery_ticket_connection().await?;
        let result = sqlx::query("DELETE FROM vault_recovery_tickets WHERE id = ?")
            .bind(id)
            .execute(&mut *conn)
            .await;
        Self::reset_recovery_ticket_connection(&mut conn).await;
        Ok(result?.rows_affected() != 0)
    }

    pub async fn list_due_vault_recovery_tickets(
        &self,
        now_unix: i64,
        limit: i64,
    ) -> DbResult<Vec<VaultRecoveryTicket>> {
        let rows = sqlx::query(
            r#"
            SELECT id, sealed_handle, attempt_count, next_retry_at, created_at, updated_at
            FROM vault_recovery_tickets
            WHERE next_retry_at <= ?
            ORDER BY created_at ASC, id ASC
            LIMIT ?
            "#,
        )
        .bind(now_unix)
        .bind(limit.clamp(1, 128))
        .fetch_all(self.pool())
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(VaultRecoveryTicket {
                    id: row.try_get("id")?,
                    sealed_handle: row.try_get("sealed_handle")?,
                    attempt_count: row.try_get("attempt_count")?,
                    next_retry_at: row.try_get("next_retry_at")?,
                    created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
                    updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
                })
            })
            .collect()
    }

    pub async fn schedule_vault_recovery_retry(
        &self,
        id: &str,
        attempt_count: i64,
        next_retry_at: i64,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE vault_recovery_tickets
            SET attempt_count = ?, next_retry_at = ?, updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(attempt_count)
        .bind(next_retry_at)
        .bind(now)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    #[cfg(test)]
    pub async fn count_vault_recovery_tickets(&self) -> DbResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM vault_recovery_tickets")
                .fetch_one(self.pool())
                .await?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migration_0022_adds_private_bounded_recovery_ticket_schema() {
        let db = Database::connect_in_memory().await.unwrap();
        let columns = sqlx::query("PRAGMA table_info(vault_recovery_tickets)")
            .fetch_all(db.pool())
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.get::<String, _>("name"))
            .collect::<Vec<_>>();
        for required in [
            "id",
            "sealed_handle",
            "attempt_count",
            "next_retry_at",
            "created_at",
            "updated_at",
        ] {
            assert!(columns.iter().any(|column| column == required));
        }
        assert!(!columns.iter().any(|column| {
            matches!(
                column.as_str(),
                "plaintext" | "secret" | "mac" | "scope" | "provider" | "error"
            )
        }));

        assert!(db
            .reserve_vault_recovery_ticket("ticket-one", "osv1.fixture", 1)
            .await
            .unwrap());
        assert!(!db
            .reserve_vault_recovery_ticket("ticket-two", "osv1.fixture", 1)
            .await
            .unwrap());
        let due = db
            .list_due_vault_recovery_tickets(i64::MAX, 10)
            .await
            .unwrap();
        assert_eq!(due.len(), 1);
        assert!(!format!("{:?}", due[0]).contains("osv1.fixture"));
        db.schedule_vault_recovery_retry("ticket-one", 2, i64::MAX)
            .await
            .unwrap();
        assert!(db
            .list_due_vault_recovery_tickets(0, 10)
            .await
            .unwrap()
            .is_empty());
        assert!(db.delete_vault_recovery_ticket("ticket-one").await.unwrap());
        assert_eq!(db.count_vault_recovery_tickets().await.unwrap(), 0);
    }
}
