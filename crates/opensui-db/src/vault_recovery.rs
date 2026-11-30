use std::fmt;

use chrono::{DateTime, Utc};
use sqlx::Row;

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
    /// Reserve one bounded cleanup ticket before a risky vault store is opened.
    /// The count check and insert share one immediate transaction; no vault or other
    /// blocking I/O is performed while that transaction is open.
    pub async fn reserve_vault_recovery_ticket(
        &self,
        id: &str,
        sealed_handle: &str,
        max_tickets: i64,
    ) -> DbResult<bool> {
        let mut tx = self
            .vault_ticket_writes
            .begin_with("BEGIN IMMEDIATE")
            .await?;
        let reserved =
            Self::reserve_vault_recovery_ticket_on(&mut tx, id, sealed_handle, max_tickets).await?;
        tx.commit().await?;
        Ok(reserved)
    }

    pub(crate) async fn reserve_vault_recovery_ticket_on(
        conn: &mut sqlx::SqliteConnection,
        id: &str,
        sealed_handle: &str,
        max_tickets: i64,
    ) -> DbResult<bool> {
        let now = Utc::now().to_rfc3339();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM vault_recovery_tickets")
            .fetch_one(&mut *conn)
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
        .execute(conn)
        .await?;
        Ok(true)
    }

    /// Use the same serialized writer as publication so an interrupted commit is
    /// resolved before a caller decides whether an individual ticket is armed.
    pub async fn vault_recovery_handle_if_armed(&self, id: &str) -> DbResult<Option<String>> {
        Ok(
            sqlx::query_scalar("SELECT sealed_handle FROM vault_recovery_tickets WHERE id = ?")
                .bind(id)
                .fetch_optional(&self.vault_ticket_writes)
                .await?,
        )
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
        sqlx::query(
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
        .execute(&self.vault_ticket_writes)
        .await?;
        Ok(())
    }

    pub async fn delete_vault_recovery_ticket(&self, id: &str) -> DbResult<bool> {
        let result = sqlx::query("DELETE FROM vault_recovery_tickets WHERE id = ?")
            .bind(id)
            .execute(&self.vault_ticket_writes)
            .await?;
        Ok(result.rows_affected() != 0)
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
    async fn cancelled_ticket_transactions_preserve_pool_settings_and_do_not_publish() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::connect_file(dir.path().join("state.sqlite"))
            .await
            .unwrap();
        let sync = |pool: sqlx::SqlitePool| async move {
            sqlx::query_scalar::<_, i64>("PRAGMA synchronous")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        assert_eq!(sync(db.pool().clone()).await, 1);
        assert_eq!(sync(db.vault_ticket_writes.clone()).await, 2);

        let writer = db.clone();
        let (ready, in_transaction) = tokio::sync::oneshot::channel();
        let writing = tokio::spawn(async move {
            let mut tx = writer
                .vault_ticket_writes
                .begin_with("BEGIN IMMEDIATE")
                .await
                .unwrap();
            sqlx::query("INSERT INTO vault_recovery_tickets (id,sealed_handle,created_at,updated_at) VALUES ('interrupted','fixture','','')")
                .execute(&mut *tx).await.unwrap();
            ready.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        in_transaction.await.unwrap();
        writing.abort();
        assert!(writing.await.unwrap_err().is_cancelled());
        assert!(db
            .reserve_vault_recovery_ticket("next", "fixture", 1)
            .await
            .unwrap());
        assert_eq!(db.count_vault_recovery_tickets().await.unwrap(), 1);
        assert_eq!(sync(db.pool().clone()).await, 1);
        assert_eq!(sync(db.vault_ticket_writes.clone()).await, 2);
    }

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
