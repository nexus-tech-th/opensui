use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;

use crate::error::DbResult;

/// Managed SQLite WAL database handle tuned to eliminate write amplification.
#[derive(Debug, Clone)]
pub struct Database {
    pool: SqlitePool,
    /// File-backed ticket writes use one lazy WAL connection configured with FULL sync.
    /// In-memory databases share their single connection with the ordinary pool.
    pub(crate) vault_ticket_writes: SqlitePool,
    turn_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl Database {
    /// Open or create a persistent SQLite database at `path` with WAL + NORMAL sync + MEMORY temp_store.
    pub async fn connect_file(path: impl AsRef<Path>) -> DbResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(sqlx::Error::Io)?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .pragma("temp_store", "MEMORY");

        let vault_ticket_writes = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(opts.clone().synchronous(SqliteSynchronous::Full));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await?;

        let db = Self {
            vault_ticket_writes,
            pool,
            turn_locks: Arc::new(Mutex::new(HashMap::new())),
        };
        db.migrate().await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(parent) = path.parent() {
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
            if path.exists() {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
        }
        Ok(db)
    }

    /// Create an isolated in-memory SQLite database (ideal for fast deterministic tests).
    pub async fn connect_in_memory() -> DbResult<Self> {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
            .foreign_keys(true)
            .pragma("temp_store", "MEMORY");

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;

        let db = Self {
            vault_ticket_writes: pool.clone(),
            pool,
            turn_locks: Arc::new(Mutex::new(HashMap::new())),
        };
        db.migrate().await?;
        Ok(db)
    }

    pub async fn migrate(&self) -> DbResult<()> {
        sqlx::migrate!("./migrations").run(&self.pool).await?;
        self.repair_legacy_quota_wakes().await
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn ping(&self) -> DbResult<()> {
        sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) fn turn_lock(&self, thread_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self
            .turn_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .entry(thread_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}
