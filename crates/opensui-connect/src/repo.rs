use chrono::{DateTime, SecondsFormat, Utc};
use opensui_db::Database;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::RevocationRecord;
use crate::pairing::{DevicePairingAckV1, PairingPostCommitStage};
use crate::push::NotificationKind;
use crate::sync::{
    is_safe_auto_replay_command, CommandReceipt, CommandReceiptStatus, OfflineAction,
    OfflineActionStatus,
};

#[derive(Clone, Debug)]
pub struct PersistedTrustedDeviceEnrollment {
    pub device: ConnectDeviceRecord,
    pub session_generation: u64,
    pub post_commit_stage: PairingPostCommitStage,
    /// Snapshot returned by the exact attention-item claim inside the enrollment transaction.
    /// `None` is used only by legacy/local enrollment paths that have no pairing approval row.
    pub outcome_item: Option<opensui_protocol::AttentionItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectPairingCancellationStatus {
    Cancelled,
    AlreadyCancelled,
    StaleGeneration,
    Expired,
    Rejected,
    Failed,
    Disconnected,
    EnrollmentCommitted,
}

impl ConnectPairingCancellationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled | Self::AlreadyCancelled => "cancelled",
            Self::StaleGeneration => "stale_generation",
            Self::Expired => "expired",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Disconnected => "disconnected",
            Self::EnrollmentCommitted => "enrolled",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConnectPairingCancellation {
    pub status: ConnectPairingCancellationStatus,
    pub session_generation: u64,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub enrollment_committed: bool,
    pub post_commit_stage: Option<PairingPostCommitStage>,
    pub committed_at: Option<DateTime<Utc>>,
    pub acknowledged_at: Option<DateTime<Utc>>,
    pub ready_at: Option<DateTime<Utc>>,
    /// True when cancellation carried an older epoch (`expected_generation < current_generation`)
    /// and was ignored as a deterministic no-op without mutating the newer generation.
    pub stale_generation: bool,
    /// True when cancellation did not write a new terminal state because cancellation, expiry,
    /// rejection, failure, disconnection, or enrollment had already won.
    pub preexisting_terminal: bool,
    pub device_id: Option<String>,
    /// Attention rows newly terminated by this cancellation. Already-cancelled retries return
    /// an empty list so websocket clients do not see duplicate resolution events.
    pub attention_items: Vec<opensui_protocol::AttentionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectPairingOutcomeSnapshot {
    pub pairing_session_id: String,
    pub session_generation: u64,
    pub status: String,
    pub approved: bool,
    pub enrolled: bool,
    pub cancelled: bool,
    pub expired: bool,
    pub reason: Option<String>,
    pub cause: Option<String>,
    pub device_id: Option<String>,
    pub post_commit_stage: Option<PairingPostCommitStage>,
    pub device_acknowledged: bool,
    pub ready: bool,
    pub committed_at: Option<DateTime<Utc>>,
    pub acknowledged_at: Option<DateTime<Utc>>,
    pub ready_at: Option<DateTime<Utc>>,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingAckVerificationOutcome {
    pub pairing_session_id: String,
    pub session_generation: u64,
    pub device_id: String,
    pub post_commit_stage: PairingPostCommitStage,
    pub acknowledged_at: DateTime<Utc>,
    pub ready_at: Option<DateTime<Utc>>,
    pub idempotent_replay: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingReadyPromotionOutcome {
    pub pairing_session_id: String,
    pub session_generation: u64,
    pub device_id: String,
    pub post_commit_stage: PairingPostCommitStage,
    pub ready_at: DateTime<Utc>,
    pub already_ready: bool,
}

#[derive(Clone, Debug)]
pub struct ConnectRepository {
    db: Database,
}

impl ConnectRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    // ---------------- connect_devices ----------------

    pub async fn insert_device(&self, req: NewConnectDevice) -> ConnectResult<ConnectDeviceRecord> {
        let id = format!("dev_{}", Uuid::new_v4().simple());
        self.insert_device_with_id(&id, req).await
    }

    /// Insert a device using a caller-selected stable device identity. Remote pairing uses
    /// this because the signed grant must bind to the same device id that later reconnects
    /// present; arbitrary callers should prefer `insert_device`.
    pub async fn insert_device_with_id(
        &self,
        device_id: &str,
        req: NewConnectDevice,
    ) -> ConnectResult<ConnectDeviceRecord> {
        if device_id.trim().is_empty()
            || device_id.len() > 128
            || device_id.chars().any(char::is_control)
        {
            return Err(ConnectError::InvalidInput(
                "device id must be 1..128 non-control characters".to_string(),
            ));
        }
        let id = device_id.to_string();
        let now = sqlite_now();
        let scopes_json = serde_json::to_string(&req.scopes)?;
        sqlx::query(
            r#"
            INSERT INTO connect_devices (
              id, environment_id, label, platform, app_version, noise_public_key,
              signing_public_key, key_fingerprint, signing_key_fingerprint, scopes_json,
              trust_state, paired_via, enrolled_at, pairing_session_id, expires_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, NULL, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&req.environment_id)
        .bind(&req.label)
        .bind(&req.platform)
        .bind(&req.app_version)
        .bind(&req.noise_public_key)
        .bind(&req.signing_public_key)
        .bind(&req.key_fingerprint)
        .bind(&req.signing_key_fingerprint)
        .bind(scopes_json)
        .bind(&req.paired_via)
        .bind(&req.pairing_session_id)
        .bind(req.expires_at.map(sqlite_timestamp))
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        self.device_by_id(&id).await
    }

    pub async fn device_by_id(&self, device_id: &str) -> ConnectResult<ConnectDeviceRecord> {
        let row = sqlx::query("SELECT * FROM connect_devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(self.db.pool())
            .await?
            .ok_or_else(|| ConnectError::InvalidInput("connect device not found".to_string()))?;
        row_to_device(row)
    }

    pub async fn device_by_fingerprint(
        &self,
        key_fingerprint: &str,
    ) -> ConnectResult<Option<ConnectDeviceRecord>> {
        let row = sqlx::query("SELECT * FROM connect_devices WHERE key_fingerprint = ?")
            .bind(key_fingerprint)
            .fetch_optional(self.db.pool())
            .await?;
        row.map(row_to_device).transpose()
    }

    pub async fn mark_device_trusted(&self, device_id: &str) -> ConnectResult<()> {
        let now = sqlite_now();
        sqlx::query(
            "UPDATE connect_devices SET trust_state = 'trusted', last_seen_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(device_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    /// Revoke a device, terminate active sessions, remove push registration/outbox rows,
    /// and store the signed revocation evidence in one SQLite transaction.
    pub async fn revoke_device(&self, revocation: &RevocationRecord) -> ConnectResult<()> {
        let Some(device_id) = revocation.device_id.as_deref() else {
            return Err(ConnectError::InvalidInput(
                "repository revocation requires a device id".to_string(),
            ));
        };
        revocation.verify_strictness_shape()?;
        let now = sqlite_timestamp(revocation.revoked_at);
        let mut tx = self.db.pool().begin().await?;
        sqlx::query(
            "UPDATE connect_devices SET trust_state = 'revoked', revoked_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE connect_sessions SET closed_at = ?, close_reason = 'device-revoked' WHERE device_id = ? AND closed_at IS NULL",
        )
        .bind(&now)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE push_devices SET unregistered_at = ?, updated_at = ? WHERE connect_device_id = ? AND unregistered_at IS NULL",
        )
        .bind(&now)
        .bind(&now)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE push_outbox SET status = 'cancelled' WHERE push_device_id IN (SELECT id FROM push_devices WHERE connect_device_id = ?) AND status IN ('pending','sending')",
        )
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO connect_revocations (environment_id, device_id, key_fingerprint, reason, revoked_at, signature) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&revocation.environment_id)
        .bind(device_id)
        .bind(&revocation.key_fingerprint)
        .bind(&revocation.reason)
        .bind(&now)
        .bind(&revocation.signature)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // ---------------- pairing session metadata ----------------

    pub async fn insert_pairing_session_metadata(
        &self,
        req: NewPairingSessionMetadata,
    ) -> ConnectResult<String> {
        let id = format!("pair_{}", Uuid::new_v4().simple());
        self.insert_pairing_session_metadata_with_id(&id, req, 1)
            .await
    }

    pub async fn insert_pairing_session_metadata_with_id(
        &self,
        pairing_session_id: &str,
        req: NewPairingSessionMetadata,
        initial_generation: u64,
    ) -> ConnectResult<String> {
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let gen = initial_generation.max(1);
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_sessions (
              id, environment_id, code_hash, lookup_key_hash, psk_secret_ref, routes_json,
              scopes_json, requires_approval, remaining_uses, session_generation, expires_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)
            "#,
        )
        .bind(pairing_session_id)
        .bind(&req.environment_id)
        .bind(&req.code_hash)
        .bind(&req.lookup_key_hash)
        .bind(&req.psk_secret_ref)
        .bind(serde_json::to_string(&req.routes)?)
        .bind(serde_json::to_string(&req.scopes)?)
        .bind(req.requires_approval as i64)
        .bind(gen as i64)
        .bind(sqlite_timestamp(req.expires_at))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_outcomes (
              pairing_session_id, session_generation, correlation_id, outcome, created_at, updated_at
            ) VALUES (?, ?, 'session-created', 'pending', ?, ?)
            "#,
        )
        .bind(pairing_session_id)
        .bind(gen as i64)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(pairing_session_id.to_string())
    }

    pub async fn pairing_session_exists(&self, pairing_session_id: &str) -> ConnectResult<bool> {
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Ok(false);
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connect_pairing_sessions WHERE id = ?) OR EXISTS(SELECT 1 FROM connect_devices WHERE pairing_session_id = ?)",
        )
        .bind(pairing_session_id)
        .bind(pairing_session_id)
        .fetch_one(self.db.pool())
        .await?;
        Ok(exists)
    }

    pub async fn load_pairing_session_generation(
        &self,
        pairing_session_id: &str,
    ) -> ConnectResult<Option<u64>> {
        let gen: Option<i64> = sqlx::query_scalar(
            "SELECT session_generation FROM connect_pairing_sessions WHERE id = ?",
        )
        .bind(pairing_session_id)
        .fetch_optional(self.db.pool())
        .await?;
        Ok(gen.map(|v| v.max(1) as u64))
    }

    pub async fn load_pairing_session_state(
        &self,
        pairing_session_id: &str,
    ) -> ConnectResult<Option<(u64, DateTime<Utc>)>> {
        let row = sqlx::query(
            "SELECT session_generation, expires_at FROM connect_pairing_sessions WHERE id = ?",
        )
        .bind(pairing_session_id)
        .fetch_optional(self.db.pool())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let gen = row.try_get::<i64, _>("session_generation")?.max(1) as u64;
        let expires_at = parse_dt(&row.try_get::<String, _>("expires_at")?)?;
        Ok(Some((gen, expires_at)))
    }

    pub async fn advance_pairing_session_generation(
        &self,
        pairing_session_id: &str,
        correlation_id: &str,
    ) -> ConnectResult<u64> {
        self.advance_pairing_session_generation_with_superseded(pairing_session_id, correlation_id)
            .await
            .map(|(gen, _)| gen)
    }

    pub async fn advance_pairing_session_generation_with_superseded(
        &self,
        pairing_session_id: &str,
        correlation_id: &str,
    ) -> ConnectResult<(u64, Vec<opensui_protocol::AttentionItem>)> {
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let row = sqlx::query(
            r#"
            SELECT session_generation, cancelled_at, consumed_at, committed_generation, expires_at
            FROM connect_pairing_sessions
            WHERE id = ?
            "#,
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let current_gen = row.try_get::<i64, _>("session_generation")?.max(1) as u64;
        let cancelled_at: Option<String> = row.try_get("cancelled_at")?;
        let consumed_at: Option<String> = row.try_get("consumed_at")?;
        let committed_generation: Option<i64> = row.try_get("committed_generation")?;
        let expires_at: String = row.try_get("expires_at")?;
        if cancelled_at.is_some() || consumed_at.is_some() || committed_generation.is_some() {
            return Err(ConnectError::PairingConsumed);
        }
        let expired: bool = sqlx::query_scalar("SELECT julianday(?) <= julianday(?)")
            .bind(&expires_at)
            .bind(&now)
            .fetch_one(&mut *tx)
            .await?;
        if expired {
            return Err(ConnectError::PairingExpired);
        }
        let next_gen = current_gen.saturating_add(1);
        sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET session_generation = ?
            WHERE id = ? AND session_generation = ? AND cancelled_at IS NULL AND committed_generation IS NULL
            "#,
        )
        .bind(next_gen as i64)
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_outcomes (
              pairing_session_id, session_generation, correlation_id, outcome, created_at, updated_at
            ) VALUES (?, ?, ?, 'pending', ?, ?)
            "#,
        )
        .bind(pairing_session_id)
        .bind(next_gen as i64)
        .bind(correlation_id)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        let superseded_open_payload = serde_json::json!({
            "approved": false,
            "superseded": true,
            "session_generation": current_gen,
            "superseded_by_generation": next_gen,
            "cause": "superseded",
            "reason": "superseded by newer pairing generation",
        })
        .to_string();
        let open_rows = sqlx::query(
            r#"
            UPDATE attention_items
            SET resolved_at = ?, resolution_payload = ?
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND COALESCE(CAST(json_extract(context_json, '$.session_generation') AS INTEGER), 1) < ?
            RETURNING *
            "#,
        )
        .bind(&now)
        .bind(&superseded_open_payload)
        .bind(pairing_session_id)
        .bind(next_gen as i64)
        .fetch_all(&mut *tx)
        .await?;

        let superseded_approved_payload = serde_json::json!({
            "choice": "Approve pairing",
            "approved": true,
            "enrolled": false,
            "superseded": true,
            "session_generation": current_gen,
            "superseded_by_generation": next_gen,
            "cause": "superseded",
            "reason": "superseded by newer pairing generation before enrollment completed",
        })
        .to_string();
        let approved_rows = sqlx::query(
            r#"
            UPDATE attention_items
            SET resolution_payload = ?
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND COALESCE(CAST(json_extract(context_json, '$.session_generation') AS INTEGER), 1) < ?
              AND json_extract(resolution_payload, '$.choice') = 'Approve pairing'
              AND NOT EXISTS (
                SELECT 1 FROM json_each(attention_items.resolution_payload)
                WHERE json_each.key <> 'choice'
              )
              AND json_extract(resolution_payload, '$.enrolled') IS NULL
            RETURNING *
            "#,
        )
        .bind(&superseded_approved_payload)
        .bind(pairing_session_id)
        .bind(next_gen as i64)
        .fetch_all(&mut *tx)
        .await?;

        let mut superseded_items = Vec::new();
        for row in open_rows.into_iter().chain(approved_rows) {
            superseded_items.push(opensui_db::attention_item_from_row(row)?);
        }
        tx.commit().await?;
        Ok((next_gen, superseded_items))
    }

    /// Record a lifecycle outcome (`claimed`, `approved`, `rejected`, `failed`, `disconnected`,
    /// `expired`) strictly guarded by `(pairing_session_id, session_generation)`. Stale epochs
    /// and attempts to overwrite an already-committed generation are rejected cleanly (`Ok(false)`).
    #[allow(clippy::too_many_arguments)]
    pub async fn record_pairing_lifecycle_outcome(
        &self,
        pairing_session_id: &str,
        session_generation: u64,
        correlation_id: &str,
        attention_id: Option<&str>,
        device_id: Option<&str>,
        outcome: &str,
        reason: Option<&str>,
        cause: Option<&str>,
        resolved_at: Option<DateTime<Utc>>,
    ) -> ConnectResult<bool> {
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let gen = session_generation.max(1);
        let now = sqlite_now();
        let resolved_str = resolved_at.map(sqlite_timestamp);
        let is_terminal_failure = matches!(
            outcome,
            "cancelled" | "expired" | "rejected" | "failed" | "disconnected"
        );
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let session_row = sqlx::query(
            r#"
            SELECT session_generation, committed_generation, cancelled_at
            FROM connect_pairing_sessions
            WHERE id = ?
            "#,
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let db_gen = session_row.try_get::<i64, _>("session_generation")?.max(1) as u64;
        let committed_generation: Option<i64> = session_row.try_get("committed_generation")?;
        let cancelled_at: Option<String> = session_row.try_get("cancelled_at")?;
        if db_gen != gen || committed_generation.is_some() {
            tx.commit().await?;
            return Ok(false);
        }
        if cancelled_at.is_some() && is_terminal_failure && outcome != "cancelled" {
            tx.commit().await?;
            return Ok(false);
        }
        let existing_outcome: Option<String> = sqlx::query_scalar(
            "SELECT outcome FROM connect_pairing_outcomes WHERE pairing_session_id = ? AND session_generation = ?",
        )
        .bind(pairing_session_id)
        .bind(gen as i64)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(existing) = existing_outcome.as_deref() {
            if matches!(
                existing,
                "enrollment_committed"
                    | "device_acknowledged"
                    | "ready"
                    | "cancelled"
                    | "expired"
                    | "rejected"
            ) {
                tx.commit().await?;
                return Ok(false);
            }
        }
        if is_terminal_failure {
            let cancel_row: Option<String> = sqlx::query_scalar(
                "SELECT status FROM connect_pairing_cancellations WHERE pairing_session_id = ? AND session_generation = ?",
            )
            .bind(pairing_session_id)
            .bind(gen as i64)
            .fetch_optional(&mut *tx)
            .await?;
            if cancel_row.is_some() {
                tx.commit().await?;
                return Ok(false);
            }
            let cancel_at = resolved_str.clone().unwrap_or_else(|| now.clone());
            sqlx::query(
                r#"
                INSERT INTO connect_pairing_cancellations (
                  pairing_session_id, session_generation, correlation_id, status, reason, cause, cancelled_at, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(pairing_session_id, session_generation) DO NOTHING
                "#,
            )
            .bind(pairing_session_id)
            .bind(gen as i64)
            .bind(correlation_id)
            .bind(outcome)
            .bind(reason)
            .bind(cause.or(Some(outcome)))
            .bind(&cancel_at)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                UPDATE connect_pairing_sessions
                SET terminal_outcome = ?,
                    terminal_generation = ?,
                    terminal_reason = ?,
                    terminal_cause = ?,
                    terminal_at = ?,
                    remaining_uses = CASE WHEN ? IN ('cancelled','expired','rejected') THEN 0 ELSE remaining_uses END,
                    consumed_at = CASE WHEN ? IN ('cancelled','expired','rejected') THEN COALESCE(consumed_at, ?) ELSE consumed_at END
                WHERE id = ?
                  AND session_generation = ?
                  AND committed_generation IS NULL
                "#,
            )
            .bind(outcome)
            .bind(gen as i64)
            .bind(reason)
            .bind(cause.or(Some(outcome)))
            .bind(&cancel_at)
            .bind(outcome)
            .bind(outcome)
            .bind(&now)
            .bind(pairing_session_id)
            .bind(gen as i64)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_outcomes (
              pairing_session_id, session_generation, correlation_id, attention_id, device_id,
              outcome, reason, cause, resolved_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
              correlation_id = excluded.correlation_id,
              attention_id = COALESCE(excluded.attention_id, connect_pairing_outcomes.attention_id),
              device_id = COALESCE(excluded.device_id, connect_pairing_outcomes.device_id),
              outcome = excluded.outcome,
              reason = COALESCE(excluded.reason, connect_pairing_outcomes.reason),
              cause = COALESCE(excluded.cause, connect_pairing_outcomes.cause),
              resolved_at = COALESCE(excluded.resolved_at, connect_pairing_outcomes.resolved_at),
              updated_at = excluded.updated_at
            WHERE connect_pairing_outcomes.outcome NOT IN ('enrollment_committed', 'device_acknowledged', 'ready')
            "#,
        )
        .bind(pairing_session_id)
        .bind(gen as i64)
        .bind(correlation_id)
        .bind(attention_id)
        .bind(device_id)
        .bind(outcome)
        .bind(reason)
        .bind(cause)
        .bind(&resolved_str)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Count one typed-code/connection attempt. Expiry, cancellation, consumption, and the
    /// five-attempt cap are enforced in the host database as well as in the in-memory engine.
    pub async fn record_pairing_attempt(&self, pairing_session_id: &str) -> ConnectResult<u32> {
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let row = sqlx::query(
            "SELECT attempt_count, expires_at, consumed_at, cancelled_at, committed_generation FROM connect_pairing_sessions WHERE id = ?",
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let attempt_count: i64 = row.try_get("attempt_count")?;
        let expires_at: String = row.try_get("expires_at")?;
        let consumed_at: Option<String> = row.try_get("consumed_at")?;
        let cancelled_at: Option<String> = row.try_get("cancelled_at")?;
        let committed_generation: Option<i64> = row.try_get("committed_generation")?;
        if consumed_at.is_some() || cancelled_at.is_some() || committed_generation.is_some() {
            return Err(ConnectError::PairingConsumed);
        }
        if expires_at <= now {
            return Err(ConnectError::PairingExpired);
        }
        if attempt_count >= 5 {
            return Err(ConnectError::PairingAttemptLimitExceeded);
        }
        let next = attempt_count + 1;
        sqlx::query("UPDATE connect_pairing_sessions SET attempt_count = ? WHERE id = ?")
            .bind(next)
            .bind(pairing_session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(next as u32)
    }

    pub async fn pairing_session_attempt_count(
        &self,
        pairing_session_id: &str,
    ) -> ConnectResult<Option<u32>> {
        let count: Option<i64> =
            sqlx::query_scalar("SELECT attempt_count FROM connect_pairing_sessions WHERE id = ?")
                .bind(pairing_session_id)
                .fetch_optional(self.db.pool())
                .await?;
        Ok(count.map(|value| value.max(0) as u32))
    }

    pub async fn consume_pairing_session(&self, pairing_session_id: &str) -> ConnectResult<()> {
        let now = sqlite_now();
        let result = sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET remaining_uses = 0, consumed_at = ?
            WHERE id = ? AND cancelled_at IS NULL AND consumed_at IS NULL AND remaining_uses > 0 AND expires_at > ?
            "#,
        )
        .bind(&now)
        .bind(pairing_session_id)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        if result.rows_affected() == 0 {
            return Err(ConnectError::PairingConsumed);
        }
        Ok(())
    }

    /// Persist a newly enrolled device, its trusted state, and the first connect session in
    /// one SQLite transaction. The repository always owns all three writes, so there is no
    /// partially trusted device when any insertion fails.
    pub async fn persist_trusted_device_enrollment(
        &self,
        device_id: &str,
        req: NewConnectDevice,
        session: NewConnectSession,
    ) -> ConnectResult<ConnectDeviceRecord> {
        self.persist_trusted_device_enrollment_with_outcome(device_id, req, session, None)
            .await
            .map(|persisted| persisted.device)
    }

    /// Persist device, trust, first session, and the exact approval outcome in one SQLite
    /// transaction. The attention id is the acyclic transaction hook supplied by the control
    /// plane: if reaping/drop compensation already claimed a terminal outcome, the conditional
    /// UPDATE affects no row and the whole enrollment rolls back before any host hello is sent.
    /// Note: `enrolled` means committed host state only; delivery of the grant to the phone is
    /// not confirmed, so a stream that dies before the host hello is queued can leave a trusted
    /// device the phone cannot use until the user revokes/repairs it.
    pub async fn persist_trusted_device_enrollment_with_outcome(
        &self,
        device_id: &str,
        req: NewConnectDevice,
        session: NewConnectSession,
        outcome_attention_id: Option<&str>,
    ) -> ConnectResult<PersistedTrustedDeviceEnrollment> {
        self.persist_trusted_device_enrollment_with_outcome_and_generation(
            device_id,
            req,
            session,
            outcome_attention_id,
            None,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn persist_trusted_device_enrollment_with_outcome_and_generation(
        &self,
        device_id: &str,
        req: NewConnectDevice,
        session: NewConnectSession,
        outcome_attention_id: Option<&str>,
        expected_generation: Option<u64>,
        transcript_hash_b64: Option<&str>,
        correlation_id: Option<&str>,
    ) -> ConnectResult<PersistedTrustedDeviceEnrollment> {
        if device_id.trim().is_empty()
            || device_id.len() > 128
            || device_id.chars().any(char::is_control)
        {
            return Err(ConnectError::InvalidInput(
                "device id must be 1..128 non-control characters".to_string(),
            ));
        }
        if session.device_id != device_id || session.environment_id != req.environment_id {
            return Err(ConnectError::InvalidInput(
                "enrollment session must belong to the enrolled device and environment".to_string(),
            ));
        }
        let id = device_id.to_string();
        let now = sqlite_now();
        let scopes_json = serde_json::to_string(&req.scopes)?;
        let session_id = format!("csess_{}", Uuid::new_v4().simple());
        let corr = correlation_id.unwrap_or("enrollment-commit");
        let tx_hash = transcript_hash_b64.unwrap_or(&session.transcript_hash);
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let effective_generation: u64 = if let Some(pairing_sid) = req.pairing_session_id.as_deref()
        {
            let session_row = sqlx::query(
                r#"
                SELECT session_generation, cancelled_at, committed_generation, expires_at
                FROM connect_pairing_sessions
                WHERE id = ?
                "#,
            )
            .bind(pairing_sid)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ConnectError::PairingNotFound)?;
            let db_gen = session_row.try_get::<i64, _>("session_generation")?.max(1) as u64;
            let cancelled_at: Option<String> = session_row.try_get("cancelled_at")?;
            let committed_generation: Option<i64> = session_row.try_get("committed_generation")?;
            let expires_at: String = session_row.try_get("expires_at")?;
            if let Some(expected) = expected_generation {
                if expected != db_gen {
                    return Err(ConnectError::PairingStaleGeneration {
                        expected_generation: expected,
                        current_generation: db_gen,
                    });
                }
            }
            if cancelled_at.is_some() || committed_generation.is_some() {
                return Err(ConnectError::PairingConsumed);
            }
            let expired: bool = sqlx::query_scalar("SELECT julianday(?) <= julianday(?)")
                .bind(&expires_at)
                .bind(&now)
                .fetch_one(&mut *tx)
                .await?;
            if expired {
                return Err(ConnectError::PairingExpired);
            }
            db_gen
        } else {
            expected_generation.unwrap_or(1).max(1)
        };
        if let Some(pairing_sid) = req.pairing_session_id.as_deref() {
            let cancelled: Option<String> = sqlx::query_scalar(
                "SELECT status FROM connect_pairing_cancellations WHERE pairing_session_id = ? AND session_generation = ?",
            )
            .bind(pairing_sid)
            .bind(effective_generation as i64)
            .fetch_optional(&mut *tx)
            .await?;
            if cancelled.is_some() {
                return Err(ConnectError::PairingConsumed);
            }
            let existing_outcome: Option<String> = sqlx::query_scalar(
                "SELECT outcome FROM connect_pairing_outcomes WHERE pairing_session_id = ? AND session_generation = ?",
            )
            .bind(pairing_sid)
            .bind(effective_generation as i64)
            .fetch_optional(&mut *tx)
            .await?;
            if matches!(
                existing_outcome.as_deref(),
                Some(
                    "cancelled"
                        | "expired"
                        | "rejected"
                        | "failed"
                        | "disconnected"
                        | "enrollment_committed"
                        | "device_acknowledged"
                        | "ready"
                )
            ) {
                return Err(ConnectError::PairingConsumed);
            }
        }
        sqlx::query(
            r#"
            INSERT INTO connect_devices (
              id, environment_id, label, platform, app_version, noise_public_key,
              signing_public_key, key_fingerprint, signing_key_fingerprint, scopes_json,
              trust_state, paired_via, enrolled_at, pairing_session_id,
              pairing_generation, pairing_stage, expires_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'trusted', ?, ?, ?, ?, 'enrollment_committed', ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&req.environment_id)
        .bind(&req.label)
        .bind(&req.platform)
        .bind(&req.app_version)
        .bind(&req.noise_public_key)
        .bind(&req.signing_public_key)
        .bind(&req.key_fingerprint)
        .bind(&req.signing_key_fingerprint)
        .bind(scopes_json)
        .bind(&req.paired_via)
        .bind(&now)
        .bind(&req.pairing_session_id)
        .bind(effective_generation as i64)
        .bind(req.expires_at.map(sqlite_timestamp))
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO connect_sessions (
              id, device_id, environment_id, noise_session_id, transcript_hash,
              route_kind, remote_addr_hash, protocol_version, expires_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&session_id)
        .bind(&id)
        .bind(&req.environment_id)
        .bind(&session.noise_session_id)
        .bind(&session.transcript_hash)
        .bind(&session.route_kind)
        .bind(&session.remote_addr_hash)
        .bind(session.protocol_version as i64)
        .bind(session.expires_at.map(sqlite_timestamp))
        .execute(&mut *tx)
        .await?;
        let outcome_item = if let Some(attention_id) = outcome_attention_id {
            let payload = serde_json::json!({
                "choice": "Approve pairing",
                "approved": true,
                "enrolled": true,
                "post_commit_stage": PairingPostCommitStage::EnrollmentCommitted.as_str(),
                "session_generation": effective_generation,
                "device_acknowledged": false,
                "ready": false,
                "committed_at": now,
                "reason": "device enrollment committed",
            })
            .to_string();
            let claimed = sqlx::query(
                r#"
                UPDATE attention_items
                SET resolution_payload = ?
                WHERE id = ?
                  AND kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NOT NULL
                  AND json_extract(resolution_payload, '$.choice') = 'Approve pairing'
                  AND NOT EXISTS (
                    SELECT 1 FROM json_each(attention_items.resolution_payload)
                    WHERE json_each.key <> 'choice'
                  )
                  AND json_extract(resolution_payload, '$.enrolled') IS NULL
                  AND (
                    json_extract(context_json, '$.session_generation') IS NULL
                    OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
                  )
                RETURNING *
                "#,
            )
            .bind(payload)
            .bind(attention_id)
            .bind(effective_generation as i64)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(row) = claimed else {
                return Err(ConnectError::InvalidInput(
                    "pairing enrollment outcome was already terminated".to_string(),
                ));
            };
            Some(opensui_db::attention_item_from_row(row)?)
        } else {
            None
        };
        if let Some(pairing_sid) = req.pairing_session_id.as_deref() {
            sqlx::query(
                r#"
                UPDATE connect_pairing_sessions
                SET remaining_uses = 0,
                    consumed_at = COALESCE(consumed_at, ?),
                    post_commit_stage = 'enrollment_committed',
                    committed_generation = ?,
                    committed_device_id = ?,
                    committed_at = ?
                WHERE id = ?
                  AND session_generation = ?
                  AND cancelled_at IS NULL
                  AND committed_generation IS NULL
                "#,
            )
            .bind(&now)
            .bind(effective_generation as i64)
            .bind(&id)
            .bind(&now)
            .bind(pairing_sid)
            .bind(effective_generation as i64)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                INSERT INTO connect_pairing_outcomes (
                  pairing_session_id, session_generation, correlation_id, attention_id, device_id,
                  outcome, reason, transcript_hash_b64, device_signing_public_key,
                  committed_at, resolved_at, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, 'enrollment_committed', 'device enrollment committed', ?, ?, ?, ?, ?, ?)
                ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
                  correlation_id = excluded.correlation_id,
                  attention_id = COALESCE(excluded.attention_id, connect_pairing_outcomes.attention_id),
                  device_id = excluded.device_id,
                  outcome = 'enrollment_committed',
                  reason = excluded.reason,
                  cause = NULL,
                  transcript_hash_b64 = excluded.transcript_hash_b64,
                  device_signing_public_key = excluded.device_signing_public_key,
                  committed_at = excluded.committed_at,
                  resolved_at = COALESCE(connect_pairing_outcomes.resolved_at, excluded.resolved_at),
                  updated_at = excluded.updated_at
                WHERE connect_pairing_outcomes.outcome NOT IN ('device_acknowledged', 'ready')
                "#,
            )
            .bind(pairing_sid)
            .bind(effective_generation as i64)
            .bind(corr)
            .bind(outcome_attention_id)
            .bind(&id)
            .bind(tx_hash)
            .bind(&req.signing_public_key)
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }
        let row = sqlx::query("SELECT * FROM connect_devices WHERE id = ?")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?;
        let device = row_to_device(row)?;
        tx.commit().await?;
        Ok(PersistedTrustedDeviceEnrollment {
            device,
            session_generation: effective_generation,
            post_commit_stage: PairingPostCommitStage::EnrollmentCommitted,
            outcome_item,
        })
    }

    /// Persist an operator-verified local-TOFU device as trusted and consume its pairing session
    /// in the same SQLite transaction. There is no Noise session row in this flow; fabricating a
    /// transcript would be dishonest. The conditional consume also makes cancellation race-safe.
    pub async fn persist_trusted_local_device_enrollment(
        &self,
        device_id: &str,
        req: NewConnectDevice,
    ) -> ConnectResult<ConnectDeviceRecord> {
        self.persist_trusted_local_device_enrollment_at_generation(device_id, req, None, None)
            .await
    }

    pub async fn persist_trusted_local_device_enrollment_at_generation(
        &self,
        device_id: &str,
        req: NewConnectDevice,
        expected_generation: Option<u64>,
        correlation_id: Option<&str>,
    ) -> ConnectResult<ConnectDeviceRecord> {
        if device_id.trim().is_empty()
            || device_id.len() > 128
            || device_id.chars().any(char::is_control)
        {
            return Err(ConnectError::InvalidInput(
                "device id must be 1..128 non-control characters".to_string(),
            ));
        }
        let pairing_session_id = req.pairing_session_id.clone().ok_or_else(|| {
            ConnectError::InvalidInput(
                "local tofu enrollment lacks pairing session provenance".into(),
            )
        })?;
        let now = sqlite_now();
        let scopes_json = serde_json::to_string(&req.scopes)?;
        let corr = correlation_id.unwrap_or("local-tofu-commit");
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let session_row = sqlx::query(
            r#"
            SELECT session_generation, cancelled_at, consumed_at, committed_generation, remaining_uses, expires_at
            FROM connect_pairing_sessions
            WHERE id = ?
            "#,
        )
        .bind(&pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let db_gen = session_row.try_get::<i64, _>("session_generation")?.max(1) as u64;
        if let Some(expected) = expected_generation {
            if expected != db_gen {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: db_gen,
                });
            }
        }
        let cancelled_at: Option<String> = session_row.try_get("cancelled_at")?;
        let consumed_at: Option<String> = session_row.try_get("consumed_at")?;
        let committed_generation: Option<i64> = session_row.try_get("committed_generation")?;
        let remaining_uses: i64 = session_row.try_get("remaining_uses")?;
        let expires_at: String = session_row.try_get("expires_at")?;
        if cancelled_at.is_some()
            || consumed_at.is_some()
            || committed_generation.is_some()
            || remaining_uses <= 0
        {
            return Err(ConnectError::PairingConsumed);
        }
        let expired: bool = sqlx::query_scalar("SELECT julianday(?) <= julianday(?)")
            .bind(&expires_at)
            .bind(&now)
            .fetch_one(&mut *tx)
            .await?;
        if expired {
            return Err(ConnectError::PairingExpired);
        }
        let has_cancel: Option<String> = sqlx::query_scalar(
            "SELECT status FROM connect_pairing_cancellations WHERE pairing_session_id = ? AND session_generation = ?",
        )
        .bind(&pairing_session_id)
        .bind(db_gen as i64)
        .fetch_optional(&mut *tx)
        .await?;
        if has_cancel.is_some() {
            return Err(ConnectError::PairingConsumed);
        }
        let consumed = sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET remaining_uses = 0,
                consumed_at = ?,
                post_commit_stage = 'enrollment_committed',
                committed_generation = ?,
                committed_device_id = ?,
                committed_at = ?
            WHERE id = ?
              AND session_generation = ?
              AND cancelled_at IS NULL
              AND consumed_at IS NULL
              AND committed_generation IS NULL
              AND remaining_uses > 0
              AND julianday(expires_at) > julianday(?)
            "#,
        )
        .bind(&now)
        .bind(db_gen as i64)
        .bind(device_id)
        .bind(&now)
        .bind(&pairing_session_id)
        .bind(db_gen as i64)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        if consumed.rows_affected() == 0 {
            return Err(ConnectError::PairingConsumed);
        }
        sqlx::query(
            r#"
            INSERT INTO connect_devices (
              id, environment_id, label, platform, app_version, noise_public_key,
              signing_public_key, key_fingerprint, signing_key_fingerprint, scopes_json,
              trust_state, paired_via, enrolled_at, pairing_session_id,
              pairing_generation, pairing_stage, expires_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'trusted', ?, ?, ?, ?, 'enrollment_committed', ?, ?, ?)
            "#,
        )
        .bind(device_id)
        .bind(&req.environment_id)
        .bind(&req.label)
        .bind(&req.platform)
        .bind(&req.app_version)
        .bind(&req.noise_public_key)
        .bind(&req.signing_public_key)
        .bind(&req.key_fingerprint)
        .bind(&req.signing_key_fingerprint)
        .bind(scopes_json)
        .bind(&req.paired_via)
        .bind(&now)
        .bind(&pairing_session_id)
        .bind(db_gen as i64)
        .bind(req.expires_at.map(sqlite_timestamp))
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_outcomes (
              pairing_session_id, session_generation, correlation_id, device_id,
              outcome, reason, transcript_hash_b64, device_signing_public_key,
              committed_at, resolved_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, 'enrollment_committed', 'local-tofu enrollment committed', '', ?, ?, ?, ?, ?)
            ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
              correlation_id = excluded.correlation_id,
              device_id = excluded.device_id,
              outcome = 'enrollment_committed',
              reason = excluded.reason,
              cause = NULL,
              transcript_hash_b64 = '',
              device_signing_public_key = excluded.device_signing_public_key,
              committed_at = excluded.committed_at,
              resolved_at = COALESCE(connect_pairing_outcomes.resolved_at, excluded.resolved_at),
              updated_at = excluded.updated_at
            WHERE connect_pairing_outcomes.outcome NOT IN ('device_acknowledged', 'ready')
            "#,
        )
        .bind(&pairing_session_id)
        .bind(db_gen as i64)
        .bind(corr)
        .bind(device_id)
        .bind(&req.signing_public_key)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query("SELECT * FROM connect_devices WHERE id = ?")
            .bind(device_id)
            .fetch_one(&mut *tx)
            .await?;
        let device = row_to_device(row)?;
        tx.commit().await?;
        Ok(device)
    }

    /// Durably cancel a pairing offer and race enrollment terminal claims in one immediate
    /// transaction. Open approvals become cancelled; an approved but not-yet-enrolled row is
    /// terminally claimed with the same shape guard used by enrollment persistence, so exactly
    /// one of cancellation and enrollment can win. A pre-existing terminal outcome keeps
    /// precedence over the cancel request: cancellation must never rewrite an expired, rejected,
    /// disconnected, failed, or enrolled history into a contradictory cancelled history.
    pub async fn cancel_pairing_session(
        &self,
        pairing_session_id: &str,
    ) -> ConnectResult<ConnectPairingCancellation> {
        self.cancel_pairing_session_for_generation(pairing_session_id, None, "cancel-request")
            .await
    }

    pub async fn cancel_pairing_session_for_generation(
        &self,
        pairing_session_id: &str,
        expected_generation: Option<u64>,
        correlation_id: &str,
    ) -> ConnectResult<ConnectPairingCancellation> {
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let session_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connect_pairing_sessions WHERE id = ?)",
        )
        .bind(pairing_session_id)
        .fetch_one(&mut *tx)
        .await?;
        if !session_exists {
            return Err(ConnectError::PairingNotFound);
        }
        let session_row = sqlx::query(
            r#"
            SELECT expires_at, cancelled_at, session_generation, post_commit_stage,
                   committed_generation, committed_device_id, committed_at, acknowledged_at, ready_at
            FROM connect_pairing_sessions
            WHERE id = ?
            "#,
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let expires_at: String = session_row.try_get("expires_at")?;
        let cancelled_at: Option<String> = session_row.try_get("cancelled_at")?;
        let current_gen = session_row.try_get::<i64, _>("session_generation")?.max(1) as u64;
        let row_stage = session_row
            .try_get::<Option<String>, _>("post_commit_stage")?
            .as_deref()
            .and_then(PairingPostCommitStage::parse);
        let committed_generation: Option<i64> = session_row.try_get("committed_generation")?;
        let committed_device_id: Option<String> = session_row.try_get("committed_device_id")?;
        let committed_at = parse_opt_dt(session_row.try_get("committed_at")?)?;
        let acknowledged_at = parse_opt_dt(session_row.try_get("acknowledged_at")?)?;
        let ready_at = parse_opt_dt(session_row.try_get("ready_at")?)?;

        let device_row = sqlx::query(
            "SELECT * FROM connect_devices WHERE pairing_session_id = ? ORDER BY created_at ASC LIMIT 1",
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?;
        let device = device_row.map(row_to_device).transpose()?;
        let device_id = committed_device_id.or_else(|| device.as_ref().map(|d| d.id.clone()));
        let post_commit_stage = row_stage
            .or_else(|| device.as_ref().and_then(|d| d.pairing_stage))
            .or_else(|| {
                if device_id.is_some() || committed_generation.is_some() {
                    Some(PairingPostCommitStage::EnrollmentCommitted)
                } else {
                    None
                }
            });
        let acknowledged_at =
            acknowledged_at.or_else(|| device.as_ref().and_then(|d| d.acknowledged_at));
        let ready_at = ready_at.or_else(|| device.as_ref().and_then(|d| d.ready_at));

        if let Some(expected) = expected_generation {
            if expected < current_gen {
                let cancelled_parsed = cancelled_at.as_deref().map(parse_dt).transpose()?;
                let status = if device_id.is_some() || post_commit_stage.is_some() {
                    ConnectPairingCancellationStatus::EnrollmentCommitted
                } else if cancelled_parsed.is_some() {
                    ConnectPairingCancellationStatus::AlreadyCancelled
                } else {
                    ConnectPairingCancellationStatus::StaleGeneration
                };
                tx.commit().await?;
                return Ok(ConnectPairingCancellation {
                    status,
                    session_generation: current_gen,
                    cancelled_at: cancelled_parsed,
                    enrollment_committed: post_commit_stage.is_some(),
                    post_commit_stage,
                    committed_at,
                    acknowledged_at,
                    ready_at,
                    stale_generation: true,
                    preexisting_terminal: true,
                    device_id,
                    attention_items: Vec::new(),
                });
            }
            if expected > current_gen {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: current_gen,
                });
            }
        }

        if let Some(cancelled_at) = cancelled_at {
            let parsed = parse_dt(&cancelled_at)?;
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status: ConnectPairingCancellationStatus::AlreadyCancelled,
                session_generation: current_gen,
                cancelled_at: Some(parsed),
                enrollment_committed: false,
                post_commit_stage: None,
                committed_at: None,
                acknowledged_at: None,
                ready_at: None,
                stale_generation: false,
                preexisting_terminal: true,
                device_id: None,
                attention_items: Vec::new(),
            });
        }

        let enrolled_attention: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM attention_items
            WHERE kind = 'DEVICE_PAIRING'
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND json_extract(resolution_payload, '$.enrolled') = 1
              AND (
                json_extract(context_json, '$.session_generation') IS NULL
                OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
              )
            "#,
        )
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .fetch_one(&mut *tx)
        .await?;
        if device_id.is_some() || committed_generation.is_some() || enrolled_attention > 0 {
            let resolved_stage =
                post_commit_stage.or(Some(PairingPostCommitStage::EnrollmentCommitted));
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status: ConnectPairingCancellationStatus::EnrollmentCommitted,
                session_generation: current_gen,
                cancelled_at: None,
                enrollment_committed: true,
                post_commit_stage: resolved_stage,
                committed_at,
                acknowledged_at,
                ready_at,
                stale_generation: false,
                preexisting_terminal: true,
                device_id,
                attention_items: Vec::new(),
            });
        }

        let existing_cancel_row: Option<(String, String)> = sqlx::query(
            r#"
            SELECT status, cancelled_at
            FROM connect_pairing_cancellations
            WHERE pairing_session_id = ? AND session_generation = ?
            "#,
        )
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .fetch_optional(&mut *tx)
        .await?
        .map(|row| Ok::<_, sqlx::Error>((row.try_get("status")?, row.try_get("cancelled_at")?)))
        .transpose()?;
        if let Some((status_str, cancelled_ts)) = existing_cancel_row {
            let status = match status_str.as_str() {
                "expired" => ConnectPairingCancellationStatus::Expired,
                "rejected" => ConnectPairingCancellationStatus::Rejected,
                "failed" => ConnectPairingCancellationStatus::Failed,
                "disconnected" => ConnectPairingCancellationStatus::Disconnected,
                _ => ConnectPairingCancellationStatus::AlreadyCancelled,
            };
            let parsed = if status == ConnectPairingCancellationStatus::AlreadyCancelled {
                Some(parse_dt(&cancelled_ts)?)
            } else {
                None
            };
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status,
                session_generation: current_gen,
                cancelled_at: parsed,
                enrollment_committed: false,
                post_commit_stage: None,
                committed_at: None,
                acknowledged_at: None,
                ready_at: None,
                stale_generation: false,
                preexisting_terminal: true,
                device_id: None,
                attention_items: Vec::new(),
            });
        }

        // Inspect already-terminal attention outcomes inside the same immediate transaction. Exact
        // `{choice: Approve pairing}` rows are deliberately excluded: they are claims in progress,
        // not terminal outcomes, and cancellation may still race their enrollment commit below.
        let terminal_rows = sqlx::query(
            r#"
            SELECT * FROM attention_items
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND (
                json_extract(context_json, '$.session_generation') IS NULL
                OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
              )
            ORDER BY resolved_at DESC
            LIMIT 32
            "#,
        )
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .fetch_all(&mut *tx)
        .await?;
        let terminal_items = terminal_rows
            .into_iter()
            .map(opensui_db::attention_item_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        let terminal_status = |item: &opensui_protocol::AttentionItem| {
            let payload = item.resolution_payload.as_ref()?;
            let bool_key =
                |key: &str| payload.get(key).and_then(|value| value.as_bool()) == Some(true);
            let str_key = |key: &str| payload.get(key).and_then(|value| value.as_str());
            if bool_key("cancelled") || str_key("cause") == Some("cancelled") {
                return Some(ConnectPairingCancellationStatus::AlreadyCancelled);
            }
            if bool_key("enrolled") {
                return Some(ConnectPairingCancellationStatus::EnrollmentCommitted);
            }
            if bool_key("expired") || str_key("cause") == Some("expired") {
                return Some(ConnectPairingCancellationStatus::Expired);
            }
            if str_key("choice") == Some("Reject pairing") || str_key("cause") == Some("rejected") {
                return Some(ConnectPairingCancellationStatus::Rejected);
            }
            if payload.get("enrolled").and_then(|value| value.as_bool()) == Some(false) {
                if str_key("cause") == Some("disconnected")
                    || str_key("reason") == Some("the phone disconnected before pairing finished")
                {
                    return Some(ConnectPairingCancellationStatus::Disconnected);
                }
                return Some(ConnectPairingCancellationStatus::Failed);
            }
            None
        };
        let is_sibling = |item: &opensui_protocol::AttentionItem| {
            item.resolution_payload
                .as_ref()
                .and_then(|payload| payload.get("sibling"))
                .and_then(|value| value.as_bool())
                == Some(true)
        };
        let existing_terminal = terminal_items
            .iter()
            .filter_map(|item| terminal_status(item).map(|status| (item, status)))
            .filter(|(_, status)| *status != ConnectPairingCancellationStatus::EnrollmentCommitted)
            .find(|(item, _)| !is_sibling(item))
            .or_else(|| {
                terminal_items
                    .iter()
                    .filter_map(|item| terminal_status(item).map(|status| (item, status)))
                    .find(|(_, status)| {
                        *status != ConnectPairingCancellationStatus::EnrollmentCommitted
                    })
            });
        if let Some((item, status)) = existing_terminal {
            let outcome_device_id = item
                .context
                .as_ref()
                .and_then(|context| context.get("device_id"))
                .and_then(|value| value.as_str())
                .map(str::to_string);
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status,
                session_generation: current_gen,
                cancelled_at: None,
                enrollment_committed: false,
                post_commit_stage: None,
                committed_at: None,
                acknowledged_at: None,
                ready_at: None,
                stale_generation: false,
                preexisting_terminal: true,
                device_id: outcome_device_id,
                attention_items: Vec::new(),
            });
        }

        let session_expired: bool = sqlx::query_scalar("SELECT julianday(?) <= julianday(?)")
            .bind(&expires_at)
            .bind(&now)
            .fetch_one(&mut *tx)
            .await?;
        if session_expired {
            sqlx::query(
                r#"
                INSERT INTO connect_pairing_cancellations (
                  pairing_session_id, session_generation, correlation_id, status, reason, cause, cancelled_at, created_at
                ) VALUES (?, ?, ?, 'expired', 'pairing session expired', 'expired', ?, ?)
                ON CONFLICT(pairing_session_id, session_generation) DO NOTHING
                "#,
            )
            .bind(pairing_session_id)
            .bind(current_gen as i64)
            .bind(correlation_id)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                UPDATE connect_pairing_sessions
                SET remaining_uses = 0,
                    consumed_at = COALESCE(consumed_at, ?),
                    terminal_outcome = COALESCE(terminal_outcome, 'expired'),
                    terminal_generation = COALESCE(terminal_generation, ?),
                    terminal_reason = COALESCE(terminal_reason, 'pairing session expired'),
                    terminal_cause = COALESCE(terminal_cause, 'expired'),
                    terminal_at = COALESCE(terminal_at, ?)
                WHERE id = ? AND session_generation = ?
                "#,
            )
            .bind(&now)
            .bind(current_gen as i64)
            .bind(&now)
            .bind(pairing_session_id)
            .bind(current_gen as i64)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                INSERT INTO connect_pairing_outcomes (
                  pairing_session_id, session_generation, correlation_id, outcome, reason, cause, resolved_at, created_at, updated_at
                ) VALUES (?, ?, ?, 'expired', 'pairing session expired', 'expired', ?, ?, ?)
                ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
                  outcome = 'expired',
                  reason = excluded.reason,
                  cause = excluded.cause,
                  resolved_at = COALESCE(connect_pairing_outcomes.resolved_at, excluded.resolved_at),
                  updated_at = excluded.updated_at
                WHERE connect_pairing_outcomes.outcome NOT IN ('enrollment_committed', 'device_acknowledged', 'ready')
                "#,
            )
            .bind(pairing_session_id)
            .bind(current_gen as i64)
            .bind(correlation_id)
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            let open_payload = serde_json::json!({
                "expired": true,
                "approved": false,
                "session_generation": current_gen,
                "reason": "pairing session expired",
                "cause": "expired",
            })
            .to_string();
            let open_rows = sqlx::query(
                r#"
                UPDATE attention_items
                SET resolved_at = ?, resolution_payload = ?
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NULL
                  AND json_extract(context_json, '$.pairing_session_id') = ?
                  AND (
                    json_extract(context_json, '$.session_generation') IS NULL
                    OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
                  )
                RETURNING *
                "#,
            )
            .bind(&now)
            .bind(&open_payload)
            .bind(pairing_session_id)
            .bind(current_gen as i64)
            .fetch_all(&mut *tx)
            .await?;
            let approved_payload = serde_json::json!({
                "choice": "Approve pairing",
                "approved": true,
                "expired": true,
                "enrolled": false,
                "session_generation": current_gen,
                "reason": "pairing session expired before enrollment completed",
                "cause": "expired",
            })
            .to_string();
            let approved_rows = sqlx::query(
                r#"
                UPDATE attention_items
                SET resolution_payload = ?
                WHERE kind = 'DEVICE_PAIRING'
                  AND resolved_at IS NOT NULL
                  AND json_extract(context_json, '$.pairing_session_id') = ?
                  AND (
                    json_extract(context_json, '$.session_generation') IS NULL
                    OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
                  )
                  AND json_extract(resolution_payload, '$.choice') = 'Approve pairing'
                  AND NOT EXISTS (
                    SELECT 1 FROM json_each(attention_items.resolution_payload)
                    WHERE json_each.key <> 'choice'
                  )
                  AND json_extract(resolution_payload, '$.enrolled') IS NULL
                RETURNING *
                "#,
            )
            .bind(&approved_payload)
            .bind(pairing_session_id)
            .bind(current_gen as i64)
            .fetch_all(&mut *tx)
            .await?;
            let mut attention_items = Vec::new();
            for row in open_rows.into_iter().chain(approved_rows) {
                attention_items.push(opensui_db::attention_item_from_row(row)?);
            }
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status: ConnectPairingCancellationStatus::Expired,
                session_generation: current_gen,
                cancelled_at: None,
                enrollment_committed: false,
                post_commit_stage: None,
                committed_at: None,
                acknowledged_at: None,
                ready_at: None,
                stale_generation: false,
                preexisting_terminal: true,
                device_id: None,
                attention_items,
            });
        }

        let updated = sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET cancelled_at = ?,
                remaining_uses = 0,
                consumed_at = COALESCE(consumed_at, ?),
                terminal_outcome = 'cancelled',
                terminal_generation = ?,
                terminal_reason = 'pairing cancelled by owner',
                terminal_cause = 'cancelled',
                terminal_at = ?
            WHERE id = ?
              AND session_generation = ?
              AND cancelled_at IS NULL
              AND committed_generation IS NULL
              AND julianday(expires_at) > julianday(?)
            "#,
        )
        .bind(&now)
        .bind(&now)
        .bind(current_gen as i64)
        .bind(&now)
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(ConnectError::PairingConsumed);
        }

        sqlx::query(
            r#"
            INSERT INTO connect_pairing_cancellations (
              pairing_session_id, session_generation, correlation_id, status, reason, cause, cancelled_at, created_at
            ) VALUES (?, ?, ?, 'cancelled', 'pairing cancelled by owner', 'cancelled', ?, ?)
            "#,
        )
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .bind(correlation_id)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_outcomes (
              pairing_session_id, session_generation, correlation_id, outcome, reason, cause, resolved_at, created_at, updated_at
            ) VALUES (?, ?, ?, 'cancelled', 'pairing cancelled by owner', 'cancelled', ?, ?, ?)
            ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
              correlation_id = excluded.correlation_id,
              outcome = 'cancelled',
              reason = excluded.reason,
              cause = excluded.cause,
              resolved_at = COALESCE(connect_pairing_outcomes.resolved_at, excluded.resolved_at),
              updated_at = excluded.updated_at
            WHERE connect_pairing_outcomes.outcome NOT IN ('enrollment_committed', 'device_acknowledged', 'ready')
            "#,
        )
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .bind(correlation_id)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        let open_payload = serde_json::json!({
            "approved": false,
            "cancelled": true,
            "session_generation": current_gen,
            "reason": "pairing cancelled by owner",
            "cause": "cancelled",
        })
        .to_string();
        let open_rows = sqlx::query(
            r#"
            UPDATE attention_items
            SET resolved_at = ?, resolution_payload = ?
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND (
                json_extract(context_json, '$.session_generation') IS NULL
                OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
              )
            RETURNING *
            "#,
        )
        .bind(&now)
        .bind(&open_payload)
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .fetch_all(&mut *tx)
        .await?;
        let approved_payload = serde_json::json!({
            "choice": "Approve pairing",
            "approved": true,
            "enrolled": false,
            "cancelled": true,
            "session_generation": current_gen,
            "reason": "pairing cancelled before enrollment completed",
            "cause": "cancelled",
        })
        .to_string();
        let approved_rows = sqlx::query(
            r#"
            UPDATE attention_items
            SET resolution_payload = ?
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND (
                json_extract(context_json, '$.session_generation') IS NULL
                OR CAST(json_extract(context_json, '$.session_generation') AS INTEGER) = ?
              )
              AND json_extract(resolution_payload, '$.choice') = 'Approve pairing'
              AND NOT EXISTS (
                SELECT 1 FROM json_each(attention_items.resolution_payload)
                WHERE json_each.key <> 'choice'
              )
              AND json_extract(resolution_payload, '$.enrolled') IS NULL
            RETURNING *
            "#,
        )
        .bind(&approved_payload)
        .bind(pairing_session_id)
        .bind(current_gen as i64)
        .fetch_all(&mut *tx)
        .await?;
        let mut attention_items = Vec::new();
        for row in open_rows.into_iter().chain(approved_rows) {
            attention_items.push(opensui_db::attention_item_from_row(row)?);
        }
        let cancelled_at = parse_dt(&now)?;
        tx.commit().await?;
        Ok(ConnectPairingCancellation {
            status: ConnectPairingCancellationStatus::Cancelled,
            session_generation: current_gen,
            cancelled_at: Some(cancelled_at),
            enrollment_committed: false,
            post_commit_stage: None,
            committed_at: None,
            acknowledged_at: None,
            ready_at: None,
            stale_generation: false,
            preexisting_terminal: false,
            device_id: None,
            attention_items,
        })
    }

    /// Strictly verify an Ed25519 signed `DevicePairingAckV1` payload against the durably
    /// committed device's public verifying key, session id, epoch generation, and transcript
    /// hash before recording `device_acknowledged`. Idempotent replays at the same key and
    /// signature never downgrade an already-`ready` pairing.
    pub async fn verify_and_record_device_acknowledgement(
        &self,
        pairing_session_id: &str,
        ack: &DevicePairingAckV1,
        correlation_id: &str,
    ) -> ConnectResult<PairingAckVerificationOutcome> {
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let session_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connect_pairing_sessions WHERE id = ?)",
        )
        .bind(pairing_session_id)
        .fetch_one(&mut *tx)
        .await?;
        if !session_exists {
            return Err(ConnectError::PairingNotFound);
        }
        let device_row = sqlx::query(
            r#"
            SELECT * FROM connect_devices
            WHERE id = ? AND pairing_session_id = ?
            LIMIT 1
            "#,
        )
        .bind(&ack.device_id)
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            ConnectError::DeviceAcknowledgementFailed(
                "enrolled device not found for pairing session".to_string(),
            )
        })?;
        let device = row_to_device(device_row)?;
        if device.trust_state != "trusted" || device.revoked_at.is_some() {
            return Err(ConnectError::RemoteDeviceRejected);
        }
        if device.expires_at.is_some_and(|exp| exp <= Utc::now()) {
            return Err(ConnectError::RemoteDeviceRejected);
        }

        let outcome_row = sqlx::query(
            r#"
            SELECT session_generation, transcript_hash_b64, outcome
            FROM connect_pairing_outcomes
            WHERE pairing_session_id = ? AND device_id = ?
            ORDER BY session_generation DESC
            LIMIT 1
            "#,
        )
        .bind(pairing_session_id)
        .bind(&device.id)
        .fetch_optional(&mut *tx)
        .await?;
        let committed_gen = device
            .pairing_generation
            .or_else(|| {
                outcome_row
                    .as_ref()
                    .and_then(|r| r.try_get::<i64, _>("session_generation").ok())
                    .map(|g| g.max(1) as u64)
            })
            .unwrap_or(1);

        let stored_tx_hash: Option<String> = outcome_row
            .as_ref()
            .and_then(|r| r.try_get::<Option<String>, _>("transcript_hash_b64").ok())
            .flatten();
        let expected_transcript = if device.paired_via == "remote-noise-xxpsk3" {
            let from_outcome = stored_tx_hash.filter(|s| !s.is_empty());
            if let Some(hash) = from_outcome {
                hash
            } else {
                let from_session: Option<String> = sqlx::query_scalar(
                    "SELECT transcript_hash FROM connect_sessions WHERE device_id = ? ORDER BY connected_at ASC LIMIT 1",
                )
                .bind(&device.id)
                .fetch_optional(&mut *tx)
                .await?;
                from_session.filter(|s| !s.is_empty()).ok_or_else(|| {
                    ConnectError::DeviceAcknowledgementFailed(
                        "missing handshake transcript hash for remote Noise enrollment".to_string(),
                    )
                })?
            }
        } else {
            stored_tx_hash.unwrap_or_default()
        };

        ack.verify_strict(
            &device.id,
            &device.signing_public_key,
            pairing_session_id,
            committed_gen,
            Some(&expected_transcript),
        )?;

        let existing_ack = sqlx::query(
            r#"
            SELECT device_id, device_signing_public_key, transcript_hash_b64, signature, verified_at, ready_at
            FROM connect_pairing_acknowledgements
            WHERE pairing_session_id = ? AND session_generation = ?
            "#,
        )
        .bind(pairing_session_id)
        .bind(committed_gen as i64)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = existing_ack {
            let prev_device_id: String = row.try_get("device_id")?;
            let prev_sig: String = row.try_get("signature")?;
            let prev_tx: String = row.try_get("transcript_hash_b64")?;
            if prev_device_id != ack.device_id
                || prev_tx != ack.transcript_hash_b64
                || prev_sig != ack.signature
            {
                return Err(ConnectError::DeviceAcknowledgementFailed(
                    "conflicting acknowledgement already recorded for this generation".to_string(),
                ));
            }
            let verified_at = parse_dt(&row.try_get::<String, _>("verified_at")?)?;
            let ready_at = parse_opt_dt(row.try_get("ready_at")?)?;
            let stage = if device.pairing_stage == Some(PairingPostCommitStage::Ready)
                || ready_at.is_some()
            {
                PairingPostCommitStage::Ready
            } else {
                PairingPostCommitStage::DeviceAcknowledged
            };
            tx.commit().await?;
            return Ok(PairingAckVerificationOutcome {
                pairing_session_id: pairing_session_id.to_string(),
                session_generation: committed_gen,
                device_id: device.id,
                post_commit_stage: stage,
                acknowledged_at: verified_at,
                ready_at,
                idempotent_replay: true,
            });
        }

        let acknowledged_dt = parse_dt(&now)?;
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_acknowledgements (
              pairing_session_id, session_generation, device_id, device_signing_public_key,
              transcript_hash_b64, ack_nonce, signature, verified_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(pairing_session_id)
        .bind(committed_gen as i64)
        .bind(&device.id)
        .bind(&ack.device_signing_public_key)
        .bind(&ack.transcript_hash_b64)
        .bind(correlation_id)
        .bind(&ack.signature)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE connect_devices
            SET pairing_generation = COALESCE(pairing_generation, ?),
                pairing_stage = CASE WHEN pairing_stage = 'ready' THEN 'ready' ELSE 'device_acknowledged' END,
                acknowledged_at = COALESCE(acknowledged_at, ?),
                updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(committed_gen as i64)
        .bind(&now)
        .bind(&now)
        .bind(&device.id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET post_commit_stage = CASE WHEN post_commit_stage = 'ready' THEN 'ready' ELSE 'device_acknowledged' END,
                acknowledged_at = COALESCE(acknowledged_at, ?)
            WHERE id = ? AND committed_generation = ?
            "#,
        )
        .bind(&now)
        .bind(pairing_session_id)
        .bind(committed_gen as i64)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            INSERT INTO connect_pairing_outcomes (
              pairing_session_id, session_generation, correlation_id, device_id,
              outcome, reason, transcript_hash_b64, device_signing_public_key,
              committed_at, acknowledged_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, 'device_acknowledged', 'device cryptographically acknowledged enrollment', ?, ?, COALESCE(?, ?), ?, ?, ?)
            ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
              correlation_id = excluded.correlation_id,
              device_id = excluded.device_id,
              outcome = CASE
                WHEN connect_pairing_outcomes.outcome = 'ready' THEN 'ready'
                ELSE 'device_acknowledged'
              END,
              reason = CASE
                WHEN connect_pairing_outcomes.outcome = 'ready' THEN connect_pairing_outcomes.reason
                ELSE 'device cryptographically acknowledged enrollment'
              END,
              acknowledged_at = COALESCE(connect_pairing_outcomes.acknowledged_at, excluded.acknowledged_at),
              updated_at = excluded.updated_at
            "#,
        )
        .bind(pairing_session_id)
        .bind(committed_gen as i64)
        .bind(correlation_id)
        .bind(&device.id)
        .bind(&ack.transcript_hash_b64)
        .bind(&device.signing_public_key)
        .bind(device.enrolled_at.map(sqlite_timestamp))
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE attention_items
            SET resolution_payload = json_set(
                  resolution_payload,
                  '$.post_commit_stage',
                  CASE
                    WHEN json_extract(resolution_payload, '$.post_commit_stage') = 'ready' THEN 'ready'
                    ELSE 'device_acknowledged'
                  END,
                  '$.device_acknowledged',
                  json('true'),
                  '$.acknowledged_at',
                  COALESCE(json_extract(resolution_payload, '$.acknowledged_at'), ?)
                )
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND json_extract(resolution_payload, '$.enrolled') = 1
            "#,
        )
        .bind(&now)
        .bind(pairing_session_id)
        .execute(&mut *tx)
        .await?;

        let final_stage = if device.pairing_stage == Some(PairingPostCommitStage::Ready) {
            PairingPostCommitStage::Ready
        } else {
            PairingPostCommitStage::DeviceAcknowledged
        };
        tx.commit().await?;
        Ok(PairingAckVerificationOutcome {
            pairing_session_id: pairing_session_id.to_string(),
            session_generation: committed_gen,
            device_id: device.id,
            post_commit_stage: final_stage,
            acknowledged_at: acknowledged_dt,
            ready_at: device.ready_at,
            idempotent_replay: false,
        })
    }

    /// Promote an `enrollment_committed` or `device_acknowledged` pairing to `ready` once an
    /// authenticated reconnect/resume succeeds using the newly enrolled device credentials.
    pub async fn mark_pairing_ready_for_reconnect(
        &self,
        device_id: &str,
        connect_session_id: &str,
        expected_generation: Option<u64>,
    ) -> ConnectResult<Option<PairingReadyPromotionOutcome>> {
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let Some(device_row) = sqlx::query("SELECT * FROM connect_devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            tx.commit().await?;
            return Ok(None);
        };
        let device = row_to_device(device_row)?;
        if device.trust_state != "trusted" || device.revoked_at.is_some() {
            return Err(ConnectError::RemoteDeviceRejected);
        }
        let Some(pairing_sid) = device.pairing_session_id.clone() else {
            tx.commit().await?;
            return Ok(None);
        };
        let gen = device.pairing_generation.unwrap_or(1).max(1);
        if let Some(expected) = expected_generation {
            if expected != gen {
                return Err(ConnectError::PairingStaleGeneration {
                    expected_generation: expected,
                    current_generation: gen,
                });
            }
        }
        let already_ready = device.pairing_stage == Some(PairingPostCommitStage::Ready);
        let ready_ts = device
            .ready_at
            .map(sqlite_timestamp)
            .unwrap_or_else(|| now.clone());
        let ready_dt = parse_dt(&ready_ts)?;

        sqlx::query(
            r#"
            UPDATE connect_devices
            SET pairing_generation = COALESCE(pairing_generation, ?),
                pairing_stage = 'ready',
                ready_at = COALESCE(ready_at, ?),
                last_seen_at = ?,
                updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(gen as i64)
        .bind(&ready_ts)
        .bind(&now)
        .bind(&now)
        .bind(&device.id)
        .execute(&mut *tx)
        .await?;

        let session_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM connect_pairing_sessions WHERE id = ?)",
        )
        .bind(&pairing_sid)
        .fetch_one(&mut *tx)
        .await?;

        if session_exists {
            sqlx::query(
                r#"
                UPDATE connect_pairing_sessions
                SET post_commit_stage = 'ready',
                    ready_at = COALESCE(ready_at, ?)
                WHERE id = ? AND (committed_generation IS NULL OR committed_generation = ?)
                "#,
            )
            .bind(&ready_ts)
            .bind(&pairing_sid)
            .bind(gen as i64)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"
                INSERT INTO connect_pairing_outcomes (
                  pairing_session_id, session_generation, correlation_id, device_id,
                  outcome, reason, device_signing_public_key,
                  committed_at, acknowledged_at, ready_at, created_at, updated_at
                ) VALUES (?, ?, ?, ?, 'ready', 'device completed authenticated reconnect', ?, COALESCE(?, ?), ?, ?, ?, ?)
                ON CONFLICT(pairing_session_id, session_generation) DO UPDATE SET
                  correlation_id = excluded.correlation_id,
                  device_id = excluded.device_id,
                  outcome = 'ready',
                  reason = 'device completed authenticated reconnect',
                  ready_at = COALESCE(connect_pairing_outcomes.ready_at, excluded.ready_at),
                  updated_at = excluded.updated_at
                "#,
            )
            .bind(&pairing_sid)
            .bind(gen as i64)
            .bind(connect_session_id)
            .bind(&device.id)
            .bind(&device.signing_public_key)
            .bind(device.enrolled_at.map(sqlite_timestamp))
            .bind(&now)
            .bind(device.acknowledged_at.map(sqlite_timestamp))
            .bind(&ready_ts)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"
                UPDATE connect_pairing_acknowledgements
                SET ready_at = COALESCE(ready_at, ?),
                    ready_connect_session_id = COALESCE(ready_connect_session_id, ?)
                WHERE pairing_session_id = ? AND session_generation = ?
                "#,
            )
            .bind(&ready_ts)
            .bind(connect_session_id)
            .bind(&pairing_sid)
            .bind(gen as i64)
            .execute(&mut *tx)
            .await?;
        }

        sqlx::query(
            r#"
            UPDATE attention_items
            SET resolution_payload = json_set(
                  resolution_payload,
                  '$.post_commit_stage',
                  'ready',
                  '$.ready',
                  json('true'),
                  '$.ready_at',
                  COALESCE(json_extract(resolution_payload, '$.ready_at'), ?)
                )
            WHERE kind = 'DEVICE_PAIRING'
              AND resolved_at IS NOT NULL
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND json_extract(resolution_payload, '$.enrolled') = 1
            "#,
        )
        .bind(&ready_ts)
        .bind(&pairing_sid)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(Some(PairingReadyPromotionOutcome {
            pairing_session_id: pairing_sid,
            session_generation: gen,
            device_id: device.id,
            post_commit_stage: PairingPostCommitStage::Ready,
            ready_at: ready_dt,
            already_ready,
        }))
    }

    /// Durable recovery snapshot for a pairing session across HTTP polling and daemon restarts.
    /// Never exposes verification material (PSKs, short codes, QR URIs, SAS, or transcript hashes).
    pub async fn pairing_outcome_snapshot(
        &self,
        pairing_session_id: &str,
    ) -> ConnectResult<Option<ConnectPairingOutcomeSnapshot>> {
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let session_row = sqlx::query(
            r#"
            SELECT expires_at, cancelled_at, consumed_at, session_generation, post_commit_stage,
                   committed_generation, committed_device_id, committed_at, acknowledged_at,
                   ready_at, terminal_outcome, terminal_generation, terminal_reason, terminal_cause, terminal_at
            FROM connect_pairing_sessions
            WHERE id = ?
            "#,
        )
        .bind(pairing_session_id)
        .fetch_optional(self.db.pool())
        .await?;

        let device_row = sqlx::query(
            "SELECT * FROM connect_devices WHERE pairing_session_id = ? ORDER BY created_at DESC LIMIT 1",
        )
        .bind(pairing_session_id)
        .fetch_optional(self.db.pool())
        .await?;
        let device = device_row.map(row_to_device).transpose()?;

        let outcome_row = sqlx::query(
            r#"
            SELECT session_generation, device_id, outcome, reason, cause,
                   committed_at, acknowledged_at, ready_at, resolved_at
            FROM connect_pairing_outcomes
            WHERE pairing_session_id = ?
            ORDER BY
              CASE outcome
                WHEN 'ready' THEN 5
                WHEN 'device_acknowledged' THEN 4
                WHEN 'enrollment_committed' THEN 3
                ELSE 1
              END DESC,
              session_generation DESC
            LIMIT 1
            "#,
        )
        .bind(pairing_session_id)
        .fetch_optional(self.db.pool())
        .await?;

        let cancel_row = sqlx::query(
            r#"
            SELECT session_generation, status, reason, cause, cancelled_at
            FROM connect_pairing_cancellations
            WHERE pairing_session_id = ?
            ORDER BY session_generation DESC
            LIMIT 1
            "#,
        )
        .bind(pairing_session_id)
        .fetch_optional(self.db.pool())
        .await?;

        if let Some(srow) = session_row {
            let current_gen = srow.try_get::<i64, _>("session_generation")?.max(1) as u64;
            let s_stage = srow
                .try_get::<Option<String>, _>("post_commit_stage")?
                .as_deref()
                .and_then(PairingPostCommitStage::parse);
            let s_cancelled = parse_opt_dt(srow.try_get("cancelled_at")?)?;
            let s_expires_at = parse_dt(&srow.try_get::<String, _>("expires_at")?)?;
            let s_committed_gen = srow.try_get::<Option<i64>, _>("committed_generation")?;
            let s_device_id: Option<String> = srow.try_get("committed_device_id")?;
            let s_committed_at = parse_opt_dt(srow.try_get("committed_at")?)?;
            let s_ack_at = parse_opt_dt(srow.try_get("acknowledged_at")?)?;
            let s_ready_at = parse_opt_dt(srow.try_get("ready_at")?)?;
            let s_term_outcome: Option<String> = srow.try_get("terminal_outcome")?;
            let s_term_gen: Option<i64> = srow.try_get("terminal_generation")?;
            let s_term_reason: Option<String> = srow.try_get("terminal_reason")?;
            let s_term_cause: Option<String> = srow.try_get("terminal_cause")?;
            let s_term_at = parse_opt_dt(srow.try_get("terminal_at")?)?;

            let out_stage = outcome_row
                .as_ref()
                .and_then(|r| r.try_get::<String, _>("outcome").ok())
                .and_then(|o| PairingPostCommitStage::parse(&o));
            let stage = [
                s_stage,
                device.as_ref().and_then(|d| d.pairing_stage),
                out_stage,
                if s_committed_gen.is_some() || device.is_some() {
                    Some(PairingPostCommitStage::EnrollmentCommitted)
                } else {
                    None
                },
            ]
            .into_iter()
            .flatten()
            .max_by_key(|s| s.rank());

            let ack_at = s_ack_at
                .or_else(|| device.as_ref().and_then(|d| d.acknowledged_at))
                .or_else(|| {
                    outcome_row
                        .as_ref()
                        .and_then(|r| {
                            r.try_get::<Option<String>, _>("acknowledged_at")
                                .ok()
                                .flatten()
                        })
                        .and_then(|v| parse_dt(&v).ok())
                });
            let ready_at = s_ready_at
                .or_else(|| device.as_ref().and_then(|d| d.ready_at))
                .or_else(|| {
                    outcome_row
                        .as_ref()
                        .and_then(|r| r.try_get::<Option<String>, _>("ready_at").ok().flatten())
                        .and_then(|v| parse_dt(&v).ok())
                });
            let committed_at = s_committed_at
                .or_else(|| device.as_ref().and_then(|d| d.enrolled_at))
                .or_else(|| {
                    outcome_row
                        .as_ref()
                        .and_then(|r| {
                            r.try_get::<Option<String>, _>("committed_at")
                                .ok()
                                .flatten()
                        })
                        .and_then(|v| parse_dt(&v).ok())
                });

            if let Some(post_stage) = stage {
                let device_id = s_device_id
                    .or_else(|| device.as_ref().map(|d| d.id.clone()))
                    .or_else(|| {
                        outcome_row.as_ref().and_then(|r| {
                            r.try_get::<Option<String>, _>("device_id").ok().flatten()
                        })
                    });
                let effective_gen = s_committed_gen
                    .map(|g| g.max(1) as u64)
                    .or_else(|| device.as_ref().and_then(|d| d.pairing_generation))
                    .unwrap_or(current_gen);
                let reason = match post_stage {
                    PairingPostCommitStage::Ready => {
                        Some("device completed authenticated reconnect".to_string())
                    }
                    PairingPostCommitStage::DeviceAcknowledged => {
                        Some("device cryptographically acknowledged enrollment".to_string())
                    }
                    PairingPostCommitStage::EnrollmentCommitted => {
                        Some("device enrollment committed".to_string())
                    }
                };
                return Ok(Some(ConnectPairingOutcomeSnapshot {
                    pairing_session_id: pairing_session_id.to_string(),
                    session_generation: effective_gen,
                    status: "enrolled".to_string(),
                    approved: true,
                    enrolled: true,
                    cancelled: false,
                    expired: false,
                    reason,
                    cause: None,
                    device_id,
                    post_commit_stage: Some(post_stage),
                    device_acknowledged: post_stage.is_acknowledged_or_ready(),
                    ready: post_stage == PairingPostCommitStage::Ready,
                    committed_at,
                    acknowledged_at: ack_at,
                    ready_at,
                    resolved_at: committed_at,
                }));
            }

            if s_cancelled.is_some() {
                return Ok(Some(ConnectPairingOutcomeSnapshot {
                    pairing_session_id: pairing_session_id.to_string(),
                    session_generation: current_gen,
                    status: "cancelled".to_string(),
                    approved: false,
                    enrolled: false,
                    cancelled: true,
                    expired: false,
                    reason: Some("pairing cancelled by owner".to_string()),
                    cause: Some("cancelled".to_string()),
                    device_id: None,
                    post_commit_stage: None,
                    device_acknowledged: false,
                    ready: false,
                    committed_at: None,
                    acknowledged_at: None,
                    ready_at: None,
                    resolved_at: s_cancelled,
                }));
            }

            if let Some(crow) = cancel_row.as_ref() {
                let cgen = crow.try_get::<i64, _>("session_generation")?.max(1) as u64;
                if cgen == current_gen {
                    let status: String = crow.try_get("status")?;
                    let cancelled = status == "cancelled";
                    let expired = status == "expired";
                    return Ok(Some(ConnectPairingOutcomeSnapshot {
                        pairing_session_id: pairing_session_id.to_string(),
                        session_generation: current_gen,
                        status,
                        approved: false,
                        enrolled: false,
                        cancelled,
                        expired,
                        reason: crow.try_get("reason")?,
                        cause: crow.try_get("cause")?,
                        device_id: None,
                        post_commit_stage: None,
                        device_acknowledged: false,
                        ready: false,
                        committed_at: None,
                        acknowledged_at: None,
                        ready_at: None,
                        resolved_at: parse_opt_dt(crow.try_get("cancelled_at")?)?,
                    }));
                }
            }

            if let Some(term_outcome) = s_term_outcome {
                if s_term_gen.is_none_or(|g| g.max(1) as u64 == current_gen) {
                    return Ok(Some(ConnectPairingOutcomeSnapshot {
                        pairing_session_id: pairing_session_id.to_string(),
                        session_generation: current_gen,
                        cancelled: term_outcome == "cancelled",
                        expired: term_outcome == "expired",
                        status: term_outcome,
                        approved: false,
                        enrolled: false,
                        reason: s_term_reason,
                        cause: s_term_cause,
                        device_id: None,
                        post_commit_stage: None,
                        device_acknowledged: false,
                        ready: false,
                        committed_at: None,
                        acknowledged_at: None,
                        ready_at: None,
                        resolved_at: s_term_at,
                    }));
                }
            }

            if let Some(item) = self
                .db
                .get_device_pairing_terminal_outcome_for_generation(
                    pairing_session_id,
                    Some(current_gen),
                )
                .await?
            {
                if let Some(snapshot) =
                    snapshot_from_attention_item(pairing_session_id, current_gen, &item)
                {
                    return Ok(Some(snapshot));
                }
            }

            if s_expires_at <= Utc::now() {
                return Ok(Some(ConnectPairingOutcomeSnapshot {
                    pairing_session_id: pairing_session_id.to_string(),
                    session_generation: current_gen,
                    status: "expired".to_string(),
                    approved: false,
                    enrolled: false,
                    cancelled: false,
                    expired: true,
                    reason: Some("pairing session expired".to_string()),
                    cause: Some("expired".to_string()),
                    device_id: None,
                    post_commit_stage: None,
                    device_acknowledged: false,
                    ready: false,
                    committed_at: None,
                    acknowledged_at: None,
                    ready_at: None,
                    resolved_at: Some(s_expires_at),
                }));
            }

            return Ok(None);
        }

        // Fallback for callers/tests without a `connect_pairing_sessions` row.
        if let Some(dev) = device {
            let stage = dev
                .pairing_stage
                .unwrap_or(PairingPostCommitStage::EnrollmentCommitted);
            return Ok(Some(ConnectPairingOutcomeSnapshot {
                pairing_session_id: pairing_session_id.to_string(),
                session_generation: dev.pairing_generation.unwrap_or(1),
                status: "enrolled".to_string(),
                approved: true,
                enrolled: true,
                cancelled: false,
                expired: false,
                reason: Some("device enrollment committed".to_string()),
                cause: None,
                device_id: Some(dev.id),
                post_commit_stage: Some(stage),
                device_acknowledged: stage.is_acknowledged_or_ready(),
                ready: stage == PairingPostCommitStage::Ready,
                committed_at: dev.enrolled_at,
                acknowledged_at: dev.acknowledged_at,
                ready_at: dev.ready_at,
                resolved_at: dev.enrolled_at,
            }));
        }

        if let Some(item) = self
            .db
            .get_device_pairing_terminal_outcome(pairing_session_id)
            .await?
        {
            return Ok(snapshot_from_attention_item(pairing_session_id, 1, &item));
        }

        Ok(None)
    }

    // ---------------- sessions/routes/linked environments ----------------

    pub async fn insert_connect_session(&self, req: NewConnectSession) -> ConnectResult<String> {
        let id = format!("csess_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO connect_sessions (
              id, device_id, environment_id, noise_session_id, transcript_hash,
              route_kind, remote_addr_hash, protocol_version, expires_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&req.device_id)
        .bind(&req.environment_id)
        .bind(&req.noise_session_id)
        .bind(&req.transcript_hash)
        .bind(&req.route_kind)
        .bind(&req.remote_addr_hash)
        .bind(req.protocol_version as i64)
        .bind(req.expires_at.map(sqlite_timestamp))
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn close_connect_session(&self, session_id: &str, reason: &str) -> ConnectResult<()> {
        sqlx::query("UPDATE connect_sessions SET closed_at = ?, close_reason = ? WHERE id = ?")
            .bind(sqlite_now())
            .bind(reason)
            .bind(session_id)
            .execute(self.db.pool())
            .await?;
        Ok(())
    }

    pub async fn upsert_environment_route(
        &self,
        req: NewEnvironmentRoute,
    ) -> ConnectResult<String> {
        let id = format!("route_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO connect_environment_routes (
              id, environment_id, route_kind, base_url, priority, learned, trusted
            ) VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(environment_id, base_url) DO UPDATE SET
              route_kind = excluded.route_kind,
              priority = excluded.priority,
              learned = excluded.learned,
              trusted = excluded.trusted,
              updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
            "#,
        )
        .bind(&id)
        .bind(&req.environment_id)
        .bind(&req.route_kind)
        .bind(&req.base_url)
        .bind(req.priority as i64)
        .bind(req.learned as i64)
        .bind(req.trusted as i64)
        .execute(self.db.pool())
        .await?;
        let row = sqlx::query(
            "SELECT id FROM connect_environment_routes WHERE environment_id = ? AND base_url = ?",
        )
        .bind(&req.environment_id)
        .bind(&req.base_url)
        .fetch_one(self.db.pool())
        .await?;
        Ok(row.try_get("id")?)
    }

    pub async fn upsert_linked_environment(
        &self,
        req: NewLinkedEnvironmentRow,
    ) -> ConnectResult<String> {
        let id = format!("link_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO linked_environments (
              id, direction, local_environment_id, remote_environment_id, remote_label,
              remote_noise_public_key, remote_signing_public_key, remote_key_fingerprint,
              access_level, scopes_json, permission_ceiling_json, link_origin, status,
              routes_json, relay_urls_json, expires_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'active', ?, ?, ?)
            ON CONFLICT(direction, local_environment_id, remote_environment_id) DO UPDATE SET
              remote_label = excluded.remote_label,
              remote_noise_public_key = excluded.remote_noise_public_key,
              remote_signing_public_key = excluded.remote_signing_public_key,
              remote_key_fingerprint = excluded.remote_key_fingerprint,
              access_level = excluded.access_level,
              scopes_json = excluded.scopes_json,
              permission_ceiling_json = excluded.permission_ceiling_json,
              link_origin = excluded.link_origin,
              status = 'active',
              revoked_at = NULL,
              last_error = NULL,
              routes_json = excluded.routes_json,
              relay_urls_json = excluded.relay_urls_json,
              expires_at = excluded.expires_at,
              updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
            "#,
        )
        .bind(&id)
        .bind(&req.direction)
        .bind(&req.local_environment_id)
        .bind(&req.remote_environment_id)
        .bind(&req.remote_label)
        .bind(&req.remote_noise_public_key)
        .bind(&req.remote_signing_public_key)
        .bind(&req.remote_key_fingerprint)
        .bind(&req.access_level)
        .bind(serde_json::to_string(&req.scopes)?)
        .bind(serde_json::to_string(&req.permission_ceiling)?)
        .bind(&req.link_origin)
        .bind(serde_json::to_string(&req.routes)?)
        .bind(serde_json::to_string(&req.relay_urls)?)
        .bind(req.expires_at.map(sqlite_timestamp))
        .execute(self.db.pool())
        .await?;
        let row = sqlx::query(
            "SELECT id FROM linked_environments WHERE direction = ? AND local_environment_id = ? AND remote_environment_id = ?",
        )
        .bind(&req.direction)
        .bind(&req.local_environment_id)
        .bind(&req.remote_environment_id)
        .fetch_one(self.db.pool())
        .await?;
        Ok(row.try_get("id")?)
    }

    /// Atomically insert or update an outgoing link together with its already-stored
    /// vault secret reference so an active outgoing link can never exist with `auth_secret_ref = NULL`.
    pub async fn upsert_outgoing_linked_environment_with_auth_ref(
        &self,
        req: NewLinkedEnvironmentRow,
        auth_secret_ref: &str,
        capabilities_json: &serde_json::Value,
        routes: &[String],
    ) -> ConnectResult<String> {
        let now = sqlite_now();
        let id = format!("link_{}", Uuid::new_v4().simple());
        let caps_s = serde_json::to_string(capabilities_json)?;
        let routes_s = serde_json::to_string(routes)?;
        sqlx::query(
            r#"
            INSERT INTO linked_environments (
              id, direction, local_environment_id, remote_environment_id, remote_label,
              remote_noise_public_key, remote_signing_public_key, remote_key_fingerprint,
              access_level, scopes_json, permission_ceiling_json, link_origin, status,
              routes_json, relay_urls_json, auth_secret_ref, remote_host_capabilities_json,
              last_probed_at, last_reached_at, expires_at
            ) VALUES (?, 'outgoing', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'active', ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(direction, local_environment_id, remote_environment_id) DO UPDATE SET
              remote_label = excluded.remote_label,
              remote_noise_public_key = excluded.remote_noise_public_key,
              remote_signing_public_key = excluded.remote_signing_public_key,
              remote_key_fingerprint = excluded.remote_key_fingerprint,
              access_level = excluded.access_level,
              scopes_json = excluded.scopes_json,
              permission_ceiling_json = excluded.permission_ceiling_json,
              link_origin = excluded.link_origin,
              status = 'active',
              revoked_at = NULL,
              last_error = NULL,
              routes_json = excluded.routes_json,
              relay_urls_json = excluded.relay_urls_json,
              auth_secret_ref = excluded.auth_secret_ref,
              remote_host_capabilities_json = excluded.remote_host_capabilities_json,
              last_probed_at = excluded.last_probed_at,
              last_reached_at = excluded.last_reached_at,
              expires_at = excluded.expires_at,
              updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
            "#,
        )
        .bind(&id)
        .bind(&req.local_environment_id)
        .bind(&req.remote_environment_id)
        .bind(&req.remote_label)
        .bind(&req.remote_noise_public_key)
        .bind(&req.remote_signing_public_key)
        .bind(&req.remote_key_fingerprint)
        .bind(&req.access_level)
        .bind(serde_json::to_string(&req.scopes)?)
        .bind(serde_json::to_string(&req.permission_ceiling)?)
        .bind(&req.link_origin)
        .bind(&routes_s)
        .bind(serde_json::to_string(&req.relay_urls)?)
        .bind(auth_secret_ref)
        .bind(&caps_s)
        .bind(&now)
        .bind(&now)
        .bind(req.expires_at.map(sqlite_timestamp))
        .execute(self.db.pool())
        .await?;
        let row = sqlx::query(
            "SELECT id FROM linked_environments WHERE direction = 'outgoing' AND local_environment_id = ? AND remote_environment_id = ?",
        )
        .bind(&req.local_environment_id)
        .bind(&req.remote_environment_id)
        .fetch_one(self.db.pool())
        .await?;
        Ok(row.try_get("id")?)
    }

    /// Atomically insert or update a target-side incoming link with its BLAKE3 token hash.
    /// Raw inbound tokens are NEVER persisted to SQLite.
    pub async fn upsert_incoming_linked_environment(
        &self,
        req: NewLinkedEnvironmentRow,
        inbound_token_hash: &str,
    ) -> ConnectResult<String> {
        let id = format!("link_in_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO linked_environments (
              id, direction, local_environment_id, remote_environment_id, remote_label,
              remote_noise_public_key, remote_signing_public_key, remote_key_fingerprint,
              access_level, scopes_json, permission_ceiling_json, link_origin, status,
              routes_json, relay_urls_json, inbound_token_hash, expires_at
            ) VALUES (?, 'incoming', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'active', ?, ?, ?, ?)
            ON CONFLICT(direction, local_environment_id, remote_environment_id) DO UPDATE SET
              remote_label = excluded.remote_label,
              remote_noise_public_key = excluded.remote_noise_public_key,
              remote_signing_public_key = excluded.remote_signing_public_key,
              remote_key_fingerprint = excluded.remote_key_fingerprint,
              access_level = excluded.access_level,
              scopes_json = excluded.scopes_json,
              permission_ceiling_json = excluded.permission_ceiling_json,
              link_origin = excluded.link_origin,
              status = 'active',
              revoked_at = NULL,
              last_error = NULL,
              routes_json = excluded.routes_json,
              relay_urls_json = excluded.relay_urls_json,
              inbound_token_hash = excluded.inbound_token_hash,
              expires_at = excluded.expires_at,
              updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
            "#,
        )
        .bind(&id)
        .bind(&req.local_environment_id)
        .bind(&req.remote_environment_id)
        .bind(&req.remote_label)
        .bind(&req.remote_noise_public_key)
        .bind(&req.remote_signing_public_key)
        .bind(&req.remote_key_fingerprint)
        .bind(&req.access_level)
        .bind(serde_json::to_string(&req.scopes)?)
        .bind(serde_json::to_string(&req.permission_ceiling)?)
        .bind(&req.link_origin)
        .bind(serde_json::to_string(&req.routes)?)
        .bind(serde_json::to_string(&req.relay_urls)?)
        .bind(inbound_token_hash)
        .bind(req.expires_at.map(sqlite_timestamp))
        .execute(self.db.pool())
        .await?;
        let row = sqlx::query(
            "SELECT id FROM linked_environments WHERE direction = 'incoming' AND local_environment_id = ? AND remote_environment_id = ?",
        )
        .bind(&req.local_environment_id)
        .bind(&req.remote_environment_id)
        .fetch_one(self.db.pool())
        .await?;
        Ok(row.try_get("id")?)
    }

    pub async fn get_incoming_link_by_token_hash(
        &self,
        inbound_token_hash: &str,
    ) -> ConnectResult<Option<LinkedEnvironmentRecord>> {
        let row = sqlx::query(
            "SELECT * FROM linked_environments WHERE direction = 'incoming' AND inbound_token_hash = ? LIMIT 1",
        )
        .bind(inbound_token_hash)
        .fetch_optional(self.db.pool())
        .await?;
        row.map(row_to_linked_environment).transpose()
    }

    pub async fn list_linked_environments(
        &self,
        direction: Option<&str>,
    ) -> ConnectResult<Vec<LinkedEnvironmentRecord>> {
        let rows = if let Some(dir) = direction {
            sqlx::query(
                "SELECT * FROM linked_environments WHERE direction = ? ORDER BY updated_at DESC, id ASC",
            )
            .bind(dir)
            .fetch_all(self.db.pool())
            .await?
        } else {
            sqlx::query("SELECT * FROM linked_environments ORDER BY updated_at DESC, id ASC")
                .fetch_all(self.db.pool())
                .await?
        };
        rows.into_iter().map(row_to_linked_environment).collect()
    }

    pub async fn get_linked_environment(
        &self,
        id: &str,
    ) -> ConnectResult<Option<LinkedEnvironmentRecord>> {
        let row = sqlx::query("SELECT * FROM linked_environments WHERE id = ?")
            .bind(id)
            .fetch_optional(self.db.pool())
            .await?;
        row.map(row_to_linked_environment).transpose()
    }

    pub async fn get_linked_environment_by_remote_id(
        &self,
        direction: &str,
        local_env_id: &str,
        remote_env_id: &str,
    ) -> ConnectResult<Option<LinkedEnvironmentRecord>> {
        let row = sqlx::query(
            "SELECT * FROM linked_environments WHERE direction = ? AND local_environment_id = ? AND remote_environment_id = ?",
        )
        .bind(direction)
        .bind(local_env_id)
        .bind(remote_env_id)
        .fetch_optional(self.db.pool())
        .await?;
        row.map(row_to_linked_environment).transpose()
    }

    pub async fn update_linked_environment_auth_ref(
        &self,
        id: &str,
        auth_secret_ref: Option<&str>,
    ) -> ConnectResult<()> {
        sqlx::query(
            "UPDATE linked_environments SET auth_secret_ref = ?, updated_at = ? WHERE id = ?",
        )
        .bind(auth_secret_ref)
        .bind(sqlite_now())
        .bind(id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn update_linked_environment_health(
        &self,
        id: &str,
        reached_ok: bool,
        error: Option<&str>,
        capabilities_json: Option<&serde_json::Value>,
        routes: Option<&[String]>,
    ) -> ConnectResult<()> {
        let now = sqlite_now();
        let caps_s = capabilities_json.map(serde_json::to_string).transpose()?;
        let routes_s = routes.map(serde_json::to_string).transpose()?;
        sqlx::query(
            r#"
            UPDATE linked_environments SET
              last_probed_at = ?,
              last_reached_at = CASE WHEN ? THEN ? ELSE last_reached_at END,
              last_error = ?,
              remote_host_capabilities_json = COALESCE(?, remote_host_capabilities_json),
              routes_json = COALESCE(?, routes_json),
              updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(&now)
        .bind(reached_ok as i64)
        .bind(&now)
        .bind(error)
        .bind(caps_s)
        .bind(routes_s)
        .bind(&now)
        .bind(id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn revoke_linked_environment(&self, id: &str, reason: &str) -> ConnectResult<bool> {
        let now = sqlite_now();
        let res = sqlx::query(
            r#"
            UPDATE linked_environments SET
              status = 'revoked',
              revoked_at = COALESCE(revoked_at, ?),
              auth_secret_ref = NULL,
              inbound_token_hash = NULL,
              last_error = ?,
              updated_at = ?
            WHERE id = ? AND status != 'revoked'
            "#,
        )
        .bind(&now)
        .bind(reason)
        .bind(&now)
        .bind(id)
        .execute(self.db.pool())
        .await?;
        Ok(res.rows_affected() > 0)
    }

    // ---------------- idempotent sync command receipts/cursors ----------------

    /// Insert a receipt exactly once. If `(device_id, client_request_id)` already exists,
    /// the original receipt is returned unchanged, providing stable idempotent replay.
    pub async fn insert_command_receipt_once(
        &self,
        receipt: &CommandReceipt,
    ) -> ConnectResult<CommandReceipt> {
        let id = format!("rcpt_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT OR IGNORE INTO sync_command_receipts (
              id, device_id, client_request_id, command_type, status, result_json,
              error_json, first_event_seq, completed_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&receipt.device_id)
        .bind(receipt.client_request_id.to_string())
        .bind(&receipt.command_type)
        .bind(command_receipt_status_str(receipt.status))
        .bind(
            receipt
                .result_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(
            receipt
                .error_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(receipt.first_event_seq.map(|v| v as i64))
        .bind(receipt.completed_at.map(sqlite_timestamp))
        .execute(self.db.pool())
        .await?;
        self.command_receipt(&receipt.device_id, receipt.client_request_id)
            .await?
            .ok_or_else(|| {
                ConnectError::InvalidInput("command receipt missing after insert".to_string())
            })
    }

    pub async fn command_receipt(
        &self,
        device_id: &str,
        client_request_id: Uuid,
    ) -> ConnectResult<Option<CommandReceipt>> {
        let row = sqlx::query(
            "SELECT * FROM sync_command_receipts WHERE device_id = ? AND client_request_id = ?",
        )
        .bind(device_id)
        .bind(client_request_id.to_string())
        .fetch_optional(self.db.pool())
        .await?;
        row.map(row_to_receipt).transpose()
    }

    pub async fn complete_command_receipt(
        &self,
        device_id: &str,
        client_request_id: Uuid,
        status: CommandReceiptStatus,
        result_json: Option<serde_json::Value>,
        error_json: Option<serde_json::Value>,
        first_event_seq: Option<u64>,
    ) -> ConnectResult<()> {
        sqlx::query(
            r#"
            UPDATE sync_command_receipts
            SET status = ?, result_json = ?, error_json = ?, first_event_seq = ?, completed_at = ?
            WHERE device_id = ? AND client_request_id = ?
            "#,
        )
        .bind(command_receipt_status_str(status))
        .bind(
            result_json
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(error_json.as_ref().map(serde_json::to_string).transpose()?)
        .bind(first_event_seq.map(|v| v as i64))
        .bind(sqlite_now())
        .bind(device_id)
        .bind(client_request_id.to_string())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn upsert_sync_client_state(
        &self,
        device_id: &str,
        stream_key: &str,
        cursor: Option<&str>,
        cursor_seq: Option<u64>,
        synchronized_at: DateTime<Utc>,
    ) -> ConnectResult<()> {
        sqlx::query(
            r#"
            INSERT INTO sync_client_states (device_id, stream_key, cursor, cursor_seq, synchronized_at)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(device_id, stream_key) DO UPDATE SET
              cursor = excluded.cursor,
              cursor_seq = excluded.cursor_seq,
              synchronized_at = excluded.synchronized_at,
              updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
            "#,
        )
        .bind(device_id)
        .bind(stream_key)
        .bind(cursor)
        .bind(cursor_seq.map(|v| v as i64))
        .bind(sqlite_timestamp(synchronized_at))
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    // ---------------- relay registrations and sealed push outbox ----------------

    pub async fn upsert_relay_registration(
        &self,
        environment_id: &str,
        relay_url: &str,
        mailbox_id: &str,
        enabled: bool,
        status: &str,
    ) -> ConnectResult<String> {
        let id = format!("relayreg_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO relay_registrations (id, environment_id, relay_url, mailbox_id, enabled, status)
            VALUES (?, ?, ?, ?, ?, ?)
            ON CONFLICT(environment_id, relay_url) DO UPDATE SET
              mailbox_id = excluded.mailbox_id,
              enabled = excluded.enabled,
              status = excluded.status,
              updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
            "#,
        )
        .bind(&id)
        .bind(environment_id)
        .bind(relay_url)
        .bind(mailbox_id)
        .bind(enabled as i64)
        .bind(status)
        .execute(self.db.pool())
        .await?;
        let row = sqlx::query(
            "SELECT id FROM relay_registrations WHERE environment_id = ? AND relay_url = ?",
        )
        .bind(environment_id)
        .bind(relay_url)
        .fetch_one(self.db.pool())
        .await?;
        Ok(row.try_get("id")?)
    }

    pub async fn insert_push_device(&self, req: NewPushDevice) -> ConnectResult<String> {
        let id = format!("pushdev_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO push_devices (
              id, connect_device_id, platform, provider, push_token_secret_ref,
              webpush_endpoint, webpush_p256dh, webpush_auth_secret_ref,
              notification_key_ref, language, level, preview_mode, sound
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&req.connect_device_id)
        .bind(&req.platform)
        .bind(&req.provider)
        .bind(&req.push_token_secret_ref)
        .bind(&req.webpush_endpoint)
        .bind(&req.webpush_p256dh)
        .bind(&req.webpush_auth_secret_ref)
        .bind(&req.notification_key_ref)
        .bind(&req.language)
        .bind(&req.level)
        .bind(&req.preview_mode)
        .bind(&req.sound)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn enqueue_push_outbox(
        &self,
        push_device_id: &str,
        kind: NotificationKind,
        sealed_payload: &[u8],
        payload_nonce: &[u8],
        priority: u8,
        ttl_seconds: u32,
    ) -> ConnectResult<String> {
        let id = format!("push_{}", Uuid::new_v4().simple());
        self.enqueue_push_outbox_with_id(
            &id,
            push_device_id,
            kind,
            sealed_payload,
            payload_nonce,
            priority,
            ttl_seconds,
        )
        .await
    }

    /// Enqueue using a caller-generated id. The push coordinator uses the same value as
    /// the sealed envelope's associated-data message id, making the stored ciphertext
    /// decryptable without adding plaintext or secret columns to the outbox schema.
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_push_outbox_with_id(
        &self,
        push_id: &str,
        push_device_id: &str,
        kind: NotificationKind,
        sealed_payload: &[u8],
        payload_nonce: &[u8],
        priority: u8,
        ttl_seconds: u32,
    ) -> ConnectResult<String> {
        if priority > 10 {
            return Err(ConnectError::InvalidInput(
                "push priority must be between 0 and 10".to_string(),
            ));
        }
        if push_id.trim().is_empty() || push_id.len() > 128 || push_id.chars().any(char::is_control)
        {
            return Err(ConnectError::InvalidInput(
                "push outbox id must be 1..128 non-control characters".to_string(),
            ));
        }
        if payload_nonce.len() != 12 || sealed_payload.is_empty() {
            return Err(ConnectError::InvalidInput(
                "sealed push payload and 12-byte nonce are required".to_string(),
            ));
        }
        let id = push_id.to_string();
        sqlx::query(
            r#"
            INSERT INTO push_outbox (
              id, push_device_id, kind, sealed_payload, payload_nonce, priority, ttl_seconds
            ) VALUES (?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(push_device_id)
        .bind(kind.as_str())
        .bind(sealed_payload)
        .bind(payload_nonce)
        .bind(priority as i64)
        .bind(ttl_seconds as i64)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn push_device_by_id(
        &self,
        push_device_id: &str,
    ) -> ConnectResult<Option<PushDeviceRecord>> {
        let row = sqlx::query("SELECT * FROM push_devices WHERE id = ?")
            .bind(push_device_id)
            .fetch_optional(self.db.pool())
            .await?;
        row.map(row_to_push_device).transpose()
    }

    pub async fn active_push_devices_for_connect_device(
        &self,
        connect_device_id: &str,
    ) -> ConnectResult<Vec<PushDeviceRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM push_devices
            WHERE connect_device_id = ? AND unregistered_at IS NULL
            ORDER BY created_at ASC
            "#,
        )
        .bind(connect_device_id)
        .fetch_all(self.db.pool())
        .await?;
        rows.into_iter().map(row_to_push_device).collect()
    }

    /// Cancel one pending or in-flight push row when cancellation is still meaningful.
    /// Rows already marked sent are immutable evidence of an attempted delivery.
    pub async fn cancel_pending_push_outbox(&self, push_id: &str) -> ConnectResult<bool> {
        let result = sqlx::query(
            "UPDATE push_outbox SET status = 'cancelled' WHERE id = ? AND status IN ('pending','sending')",
        )
        .bind(push_id)
        .execute(self.db.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn due_push_outbox(&self, limit: u32) -> ConnectResult<Vec<PushOutboxRow>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM push_outbox
            WHERE status = 'pending' AND run_after <= ?
            ORDER BY priority DESC, created_at ASC
            LIMIT ?
            "#,
        )
        .bind(sqlite_now())
        .bind(limit as i64)
        .fetch_all(self.db.pool())
        .await?;
        rows.into_iter().map(row_to_push_outbox).collect()
    }

    pub async fn mark_push_outbox(
        &self,
        push_id: &str,
        status: &str,
        last_error: Option<&str>,
    ) -> ConnectResult<()> {
        let sent_at = if status == "sent" {
            Some(sqlite_now())
        } else {
            None
        };
        sqlx::query(
            "UPDATE push_outbox SET status = ?, attempts = attempts + 1, last_error = ?, sent_at = COALESCE(?, sent_at) WHERE id = ?",
        )
        .bind(status)
        .bind(last_error)
        .bind(sent_at)
        .bind(push_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    // ---------------- client offline outbox actions ----------------

    /// Enqueue an offline action using its stable client_request_id as the idempotency
    /// key. Re-enqueue returns the original row id without overwriting payload/status.
    /// Destructive actions are stored for explicit user confirmation, never auto-replay.
    pub async fn enqueue_client_outbox_action_once(
        &self,
        action: &OfflineAction,
    ) -> ConnectResult<String> {
        if action.client_request_id.is_nil() {
            return Err(ConnectError::InvalidInput(
                "offline action requires a stable client_request_id".to_string(),
            ));
        }
        let status = if is_safe_auto_replay_command(&action.command_type) {
            action.status
        } else {
            OfflineActionStatus::NeedsUserConfirmation
        };
        let id = format!("outbox_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT OR IGNORE INTO client_outbox_actions (
              id, environment_id, client_request_id, command_type, payload_json,
              precondition_json, optimistic_projection_json, status, attempts,
              next_retry_at, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(&action.environment_id)
        .bind(action.client_request_id.to_string())
        .bind(&action.command_type)
        .bind(serde_json::to_string(&action.payload)?)
        .bind(
            action
                .precondition
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(
            action
                .optimistic_projection
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        )
        .bind(outbox_status_str(status))
        .bind(action.attempts as i64)
        .bind(action.next_retry_at.map(sqlite_timestamp))
        .bind(sqlite_timestamp(action.created_at))
        .execute(self.db.pool())
        .await?;
        let row = sqlx::query("SELECT id FROM client_outbox_actions WHERE client_request_id = ?")
            .bind(action.client_request_id.to_string())
            .fetch_one(self.db.pool())
            .await?;
        Ok(row.try_get("id")?)
    }

    /// Due actions eligible for automatic replay. Needs-confirmation rows are deliberately
    /// excluded even when their retry time arrives.
    pub async fn due_client_outbox_actions(
        &self,
        environment_id: &str,
        limit: u32,
    ) -> ConnectResult<Vec<ClientOutboxActionRow>> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM client_outbox_actions
            WHERE environment_id = ? AND status = 'queued'
              AND (next_retry_at IS NULL OR next_retry_at <= ?)
            ORDER BY created_at ASC LIMIT ?
            "#,
        )
        .bind(environment_id)
        .bind(sqlite_now())
        .bind(limit as i64)
        .fetch_all(self.db.pool())
        .await?;
        rows.into_iter().map(row_to_client_outbox_action).collect()
    }

    pub async fn client_outbox_action(
        &self,
        client_request_id: Uuid,
    ) -> ConnectResult<Option<ClientOutboxActionRow>> {
        let row = sqlx::query("SELECT * FROM client_outbox_actions WHERE client_request_id = ?")
            .bind(client_request_id.to_string())
            .fetch_optional(self.db.pool())
            .await?;
        row.map(row_to_client_outbox_action).transpose()
    }

    pub async fn mark_client_outbox_action_status(
        &self,
        client_request_id: Uuid,
        status: OfflineActionStatus,
        error_json: Option<serde_json::Value>,
    ) -> ConnectResult<()> {
        sqlx::query(
            "UPDATE client_outbox_actions SET status = ?, attempts = attempts + 1, error_json = ? WHERE client_request_id = ?",
        )
        .bind(outbox_status_str(status))
        .bind(error_json.as_ref().map(serde_json::to_string).transpose()?)
        .bind(client_request_id.to_string())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn mark_client_outbox_action_acknowledged(
        &self,
        client_request_id: Uuid,
        ack_seq: u64,
    ) -> ConnectResult<()> {
        sqlx::query(
            "UPDATE client_outbox_actions SET status = 'acknowledged', ack_seq = ?, sent_at = COALESCE(sent_at, ?) WHERE client_request_id = ?",
        )
        .bind(ack_seq as i64)
        .bind(sqlite_now())
        .bind(client_request_id.to_string())
        .execute(self.db.pool())
        .await?;
        Ok(())
    }
}

// Input/output row types

#[derive(Clone, Debug)]
pub struct NewConnectDevice {
    pub environment_id: String,
    pub label: String,
    pub platform: String,
    pub app_version: Option<String>,
    pub noise_public_key: String,
    pub signing_public_key: String,
    pub key_fingerprint: String,
    pub signing_key_fingerprint: String,
    pub scopes: Vec<String>,
    pub paired_via: String,
    pub pairing_session_id: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectDeviceRecord {
    pub id: String,
    pub environment_id: String,
    pub label: String,
    pub platform: String,
    pub app_version: Option<String>,
    pub noise_public_key: String,
    pub signing_public_key: String,
    pub key_fingerprint: String,
    pub signing_key_fingerprint: String,
    pub scopes: Vec<String>,
    pub trust_state: String,
    pub paired_via: String,
    pub enrolled_at: Option<DateTime<Utc>>,
    pub pairing_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_stage: Option<PairingPostCommitStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct NewPairingSessionMetadata {
    pub environment_id: String,
    pub code_hash: Option<String>,
    pub lookup_key_hash: Option<String>,
    /// Vault/secure-storage reference only; raw PSKs are forbidden here.
    pub psk_secret_ref: String,
    pub routes: serde_json::Value,
    pub scopes: Vec<String>,
    pub requires_approval: bool,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct NewConnectSession {
    pub device_id: String,
    pub environment_id: String,
    pub noise_session_id: String,
    pub transcript_hash: String,
    pub route_kind: String,
    pub remote_addr_hash: Option<String>,
    pub protocol_version: u8,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct NewEnvironmentRoute {
    pub environment_id: String,
    pub route_kind: String,
    pub base_url: String,
    pub priority: u8,
    pub learned: bool,
    pub trusted: bool,
}

#[derive(Clone, Debug)]
pub struct NewLinkedEnvironmentRow {
    pub direction: String,
    pub local_environment_id: String,
    pub remote_environment_id: String,
    pub remote_label: String,
    pub remote_noise_public_key: String,
    pub remote_signing_public_key: String,
    pub remote_key_fingerprint: String,
    pub access_level: String,
    pub scopes: Vec<String>,
    pub permission_ceiling: Vec<String>,
    pub link_origin: String,
    pub routes: serde_json::Value,
    pub relay_urls: serde_json::Value,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkedEnvironmentRecord {
    pub id: String,
    pub direction: String,
    pub local_environment_id: String,
    pub remote_environment_id: String,
    pub remote_label: String,
    pub remote_noise_public_key: String,
    pub remote_signing_public_key: String,
    pub remote_key_fingerprint: String,
    pub access_level: String,
    pub scopes: Vec<String>,
    pub permission_ceiling: Vec<String>,
    pub link_origin: String,
    pub status: String,
    pub routes: Vec<String>,
    pub relay_urls: Vec<String>,
    pub auth_secret_ref: Option<String>,
    pub inbound_token_hash: Option<String>,
    pub remote_host_capabilities: serde_json::Value,
    pub last_reached_at: Option<DateTime<Utc>>,
    pub last_probed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct NewPushDevice {
    pub connect_device_id: String,
    pub platform: String,
    pub provider: String,
    pub push_token_secret_ref: Option<String>,
    pub webpush_endpoint: Option<String>,
    pub webpush_p256dh: Option<String>,
    pub webpush_auth_secret_ref: Option<String>,
    pub notification_key_ref: String,
    pub language: Option<String>,
    pub level: String,
    pub preview_mode: String,
    pub sound: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientOutboxActionRow {
    pub id: String,
    pub action: OfflineAction,
    pub ack_seq: Option<u64>,
    pub error_json: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PushDeviceRecord {
    pub id: String,
    pub connect_device_id: String,
    pub platform: String,
    pub provider: String,
    pub notification_key_ref: String,
    pub language: Option<String>,
    pub level: String,
    pub preview_mode: String,
    pub sound: Option<String>,
    pub away: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PushOutboxRow {
    pub id: String,
    pub push_device_id: String,
    pub kind: String,
    pub sealed_payload: Vec<u8>,
    pub payload_nonce: Vec<u8>,
    pub priority: u8,
    pub ttl_seconds: u32,
    pub status: String,
    pub attempts: u32,
    pub run_after: DateTime<Utc>,
}

fn snapshot_from_attention_item(
    pairing_session_id: &str,
    default_generation: u64,
    item: &opensui_protocol::AttentionItem,
) -> Option<ConnectPairingOutcomeSnapshot> {
    let payload = item.resolution_payload.as_ref()?;
    let bool_key = |key: &str| payload.get(key).and_then(|v| v.as_bool()) == Some(true);
    let str_key = |key: &str| payload.get(key).and_then(|v| v.as_str());
    let generation = item
        .context
        .as_ref()
        .and_then(|ctx| ctx.get("session_generation"))
        .and_then(|v| v.as_u64())
        .or_else(|| payload.get("session_generation").and_then(|v| v.as_u64()))
        .unwrap_or(default_generation)
        .max(1);
    let device_id = item
        .context
        .as_ref()
        .and_then(|ctx| ctx.get("device_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let enrolled = bool_key("enrolled");
    let expired = bool_key("expired") || str_key("cause") == Some("expired");
    let cancelled = bool_key("cancelled") || str_key("cause") == Some("cancelled");
    let approved = bool_key("approved") || str_key("choice") == Some("Approve pairing");
    let post_commit_stage = if enrolled {
        str_key("post_commit_stage")
            .and_then(PairingPostCommitStage::parse)
            .or(Some(PairingPostCommitStage::EnrollmentCommitted))
    } else {
        None
    };
    let status = if cancelled {
        "cancelled"
    } else if expired {
        "expired"
    } else if enrolled {
        "enrolled"
    } else if str_key("choice") == Some("Reject pairing") || str_key("cause") == Some("rejected") {
        "rejected"
    } else if payload.get("enrolled").and_then(|v| v.as_bool()) == Some(false) {
        if str_key("cause") == Some("disconnected")
            || str_key("reason") == Some("the phone disconnected before pairing finished")
        {
            "disconnected"
        } else {
            "failed"
        }
    } else if approved {
        "approved"
    } else {
        return None;
    };
    Some(ConnectPairingOutcomeSnapshot {
        pairing_session_id: pairing_session_id.to_string(),
        session_generation: generation,
        status: status.to_string(),
        approved,
        enrolled,
        cancelled,
        expired,
        reason: str_key("reason").map(str::to_string),
        cause: str_key("cause").map(str::to_string),
        device_id,
        post_commit_stage,
        device_acknowledged: post_commit_stage
            .is_some_and(PairingPostCommitStage::is_acknowledged_or_ready),
        ready: post_commit_stage == Some(PairingPostCommitStage::Ready),
        committed_at: str_key("committed_at").and_then(|s| parse_dt(s).ok()),
        acknowledged_at: str_key("acknowledged_at").and_then(|s| parse_dt(s).ok()),
        ready_at: str_key("ready_at").and_then(|s| parse_dt(s).ok()),
        resolved_at: item.resolved_at,
    })
}

fn row_to_linked_environment(
    row: sqlx::sqlite::SqliteRow,
) -> ConnectResult<LinkedEnvironmentRecord> {
    let scopes_s: String = row.try_get("scopes_json")?;
    let ceiling_s: String = row.try_get("permission_ceiling_json")?;
    let routes_s: String = row.try_get("routes_json")?;
    let relays_s: String = row.try_get("relay_urls_json")?;
    let caps_s: String = row
        .try_get::<Option<String>, _>("remote_host_capabilities_json")?
        .unwrap_or_else(|| "{}".to_string());
    Ok(LinkedEnvironmentRecord {
        id: row.try_get("id")?,
        direction: row.try_get("direction")?,
        local_environment_id: row.try_get("local_environment_id")?,
        remote_environment_id: row.try_get("remote_environment_id")?,
        remote_label: row.try_get("remote_label")?,
        remote_noise_public_key: row.try_get("remote_noise_public_key")?,
        remote_signing_public_key: row.try_get("remote_signing_public_key")?,
        remote_key_fingerprint: row.try_get("remote_key_fingerprint")?,
        access_level: row.try_get("access_level")?,
        scopes: serde_json::from_str(&scopes_s).unwrap_or_default(),
        permission_ceiling: serde_json::from_str(&ceiling_s).unwrap_or_default(),
        link_origin: row.try_get("link_origin")?,
        status: row.try_get("status")?,
        routes: serde_json::from_str(&routes_s).unwrap_or_default(),
        relay_urls: serde_json::from_str(&relays_s).unwrap_or_default(),
        auth_secret_ref: row.try_get("auth_secret_ref")?,
        inbound_token_hash: row.try_get("inbound_token_hash")?,
        remote_host_capabilities: serde_json::from_str(&caps_s)
            .unwrap_or_else(|_| serde_json::json!({})),
        last_reached_at: parse_opt_dt(row.try_get("last_reached_at")?)?,
        last_probed_at: parse_opt_dt(row.try_get("last_probed_at")?)?,
        last_error: row.try_get("last_error")?,
        expires_at: parse_opt_dt(row.try_get("expires_at")?)?,
        revoked_at: parse_opt_dt(row.try_get("revoked_at")?)?,
        created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
        updated_at: parse_dt(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_device(row: sqlx::sqlite::SqliteRow) -> ConnectResult<ConnectDeviceRecord> {
    let pairing_generation = row
        .try_get::<Option<i64>, _>("pairing_generation")?
        .map(|v| v.max(1) as u64);
    let pairing_stage = row
        .try_get::<Option<String>, _>("pairing_stage")?
        .as_deref()
        .and_then(PairingPostCommitStage::parse);
    let acknowledged_at = parse_opt_dt(row.try_get("acknowledged_at")?)?;
    let ready_at = parse_opt_dt(row.try_get("ready_at")?)?;
    Ok(ConnectDeviceRecord {
        id: row.try_get("id")?,
        environment_id: row.try_get("environment_id")?,
        label: row.try_get("label")?,
        platform: row.try_get("platform")?,
        app_version: row.try_get("app_version")?,
        noise_public_key: row.try_get("noise_public_key")?,
        signing_public_key: row.try_get("signing_public_key")?,
        key_fingerprint: row.try_get("key_fingerprint")?,
        signing_key_fingerprint: row.try_get("signing_key_fingerprint")?,
        scopes: serde_json::from_str(&row.try_get::<String, _>("scopes_json")?)?,
        trust_state: row.try_get("trust_state")?,
        paired_via: row.try_get("paired_via")?,
        enrolled_at: parse_opt_dt(row.try_get("enrolled_at")?)?,
        pairing_session_id: row.try_get("pairing_session_id")?,
        pairing_generation,
        pairing_stage,
        acknowledged_at,
        ready_at,
        last_seen_at: parse_opt_dt(row.try_get("last_seen_at")?)?,
        expires_at: parse_opt_dt(row.try_get("expires_at")?)?,
        revoked_at: parse_opt_dt(row.try_get("revoked_at")?)?,
    })
}

fn row_to_receipt(row: sqlx::sqlite::SqliteRow) -> ConnectResult<CommandReceipt> {
    let status: String = row.try_get("status")?;
    let result_json: Option<String> = row.try_get("result_json")?;
    let error_json: Option<String> = row.try_get("error_json")?;
    Ok(CommandReceipt {
        client_request_id: Uuid::parse_str(&row.try_get::<String, _>("client_request_id")?)
            .map_err(|_| ConnectError::InvalidInput("invalid receipt uuid".to_string()))?,
        device_id: row.try_get("device_id")?,
        command_type: row.try_get("command_type")?,
        status: parse_receipt_status(&status)?,
        result_json: result_json.map(|v| serde_json::from_str(&v)).transpose()?,
        error_json: error_json.map(|v| serde_json::from_str(&v)).transpose()?,
        first_event_seq: row
            .try_get::<Option<i64>, _>("first_event_seq")?
            .map(|v| v as u64),
        completed_at: parse_opt_dt(row.try_get("completed_at")?)?,
    })
}

fn row_to_client_outbox_action(
    row: sqlx::sqlite::SqliteRow,
) -> ConnectResult<ClientOutboxActionRow> {
    let payload: String = row.try_get("payload_json")?;
    let precondition: Option<String> = row.try_get("precondition_json")?;
    let optimistic: Option<String> = row.try_get("optimistic_projection_json")?;
    let status: String = row.try_get("status")?;
    let error_json: Option<String> = row.try_get("error_json")?;
    Ok(ClientOutboxActionRow {
        id: row.try_get("id")?,
        action: OfflineAction {
            client_request_id: Uuid::parse_str(&row.try_get::<String, _>("client_request_id")?)
                .map_err(|_| {
                    ConnectError::InvalidInput("invalid outbox client request id".to_string())
                })?,
            environment_id: row.try_get("environment_id")?,
            command_type: row.try_get("command_type")?,
            payload: serde_json::from_str(&payload)?,
            precondition: precondition.map(|v| serde_json::from_str(&v)).transpose()?,
            optimistic_projection: optimistic.map(|v| serde_json::from_str(&v)).transpose()?,
            created_at: parse_dt(&row.try_get::<String, _>("created_at")?)?,
            status: parse_outbox_status(&status)?,
            attempts: row.try_get::<i64, _>("attempts")? as u32,
            next_retry_at: parse_opt_dt(row.try_get("next_retry_at")?)?,
        },
        ack_seq: row
            .try_get::<Option<i64>, _>("ack_seq")?
            .map(|value| value as u64),
        error_json: error_json.map(|v| serde_json::from_str(&v)).transpose()?,
    })
}

fn row_to_push_device(row: sqlx::sqlite::SqliteRow) -> ConnectResult<PushDeviceRecord> {
    Ok(PushDeviceRecord {
        id: row.try_get("id")?,
        connect_device_id: row.try_get("connect_device_id")?,
        platform: row.try_get("platform")?,
        provider: row.try_get("provider")?,
        notification_key_ref: row.try_get("notification_key_ref")?,
        language: row.try_get("language")?,
        level: row.try_get("level")?,
        preview_mode: row.try_get("preview_mode")?,
        sound: row.try_get("sound")?,
        away: row.try_get::<i64, _>("away")? != 0,
    })
}

fn row_to_push_outbox(row: sqlx::sqlite::SqliteRow) -> ConnectResult<PushOutboxRow> {
    Ok(PushOutboxRow {
        id: row.try_get("id")?,
        push_device_id: row.try_get("push_device_id")?,
        kind: row.try_get("kind")?,
        sealed_payload: row.try_get("sealed_payload")?,
        payload_nonce: row.try_get("payload_nonce")?,
        priority: row.try_get::<i64, _>("priority")? as u8,
        ttl_seconds: row.try_get::<i64, _>("ttl_seconds")? as u32,
        status: row.try_get("status")?,
        attempts: row.try_get::<i64, _>("attempts")? as u32,
        run_after: parse_dt(&row.try_get::<String, _>("run_after")?)?,
    })
}

fn sqlite_now() -> String {
    sqlite_timestamp(Utc::now())
}

fn sqlite_timestamp(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_dt(value: &str) -> ConnectResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| ConnectError::InvalidInput("invalid sqlite timestamp".to_string()))
}

fn parse_opt_dt(value: Option<String>) -> ConnectResult<Option<DateTime<Utc>>> {
    value.map(|v| parse_dt(&v)).transpose()
}

fn outbox_status_str(status: OfflineActionStatus) -> &'static str {
    match status {
        OfflineActionStatus::Queued => "queued",
        OfflineActionStatus::Sending => "sending",
        OfflineActionStatus::Acknowledged => "acknowledged",
        OfflineActionStatus::Failed => "failed",
        OfflineActionStatus::NeedsUserConfirmation => "needs_user_confirmation",
    }
}

fn parse_outbox_status(value: &str) -> ConnectResult<OfflineActionStatus> {
    match value {
        "queued" => Ok(OfflineActionStatus::Queued),
        "sending" => Ok(OfflineActionStatus::Sending),
        "acknowledged" => Ok(OfflineActionStatus::Acknowledged),
        "failed" => Ok(OfflineActionStatus::Failed),
        "needs_user_confirmation" => Ok(OfflineActionStatus::NeedsUserConfirmation),
        _ => Err(ConnectError::InvalidInput(
            "unknown offline action status".to_string(),
        )),
    }
}

fn command_receipt_status_str(status: CommandReceiptStatus) -> &'static str {
    match status {
        CommandReceiptStatus::Accepted => "accepted",
        CommandReceiptStatus::Running => "running",
        CommandReceiptStatus::Completed => "completed",
        CommandReceiptStatus::Failed => "failed",
        CommandReceiptStatus::Rejected => "rejected",
    }
}

fn parse_receipt_status(value: &str) -> ConnectResult<CommandReceiptStatus> {
    match value {
        "accepted" => Ok(CommandReceiptStatus::Accepted),
        "running" => Ok(CommandReceiptStatus::Running),
        "completed" => Ok(CommandReceiptStatus::Completed),
        "failed" => Ok(CommandReceiptStatus::Failed),
        "rejected" => Ok(CommandReceiptStatus::Rejected),
        _ => Err(ConnectError::InvalidInput(
            "unknown command receipt status".to_string(),
        )),
    }
}

trait RevocationShapeCheck {
    fn verify_strictness_shape(&self) -> ConnectResult<()>;
}

impl RevocationShapeCheck for RevocationRecord {
    fn verify_strictness_shape(&self) -> ConnectResult<()> {
        if self.v != 1 || self.signature.is_empty() {
            return Err(ConnectError::SignatureVerificationFailed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{IdentityKeypair, RevocationRecord};
    use crate::push::{
        derive_notification_key, seal_notification, NotificationKind, SealedNotificationPayload,
    };

    async fn repo() -> ConnectRepository {
        ConnectRepository::new(Database::connect_in_memory().await.unwrap())
    }

    fn new_device(fp: &str) -> NewConnectDevice {
        NewConnectDevice {
            environment_id: "env-1".to_string(),
            label: "Pixel".to_string(),
            platform: "android".to_string(),
            app_version: Some("1.0".to_string()),
            noise_public_key: "noise".to_string(),
            signing_public_key: "signing".to_string(),
            key_fingerprint: fp.to_string(),
            signing_key_fingerprint: format!("sig-{fp}"),
            scopes: vec!["orchestration:read".to_string()],
            paired_via: "qr".to_string(),
            pairing_session_id: None,
            expires_at: None,
        }
    }

    #[tokio::test]
    async fn command_receipt_insert_is_idempotent() {
        let repo = repo().await;
        let device = repo.insert_device(new_device("dev:fp1")).await.unwrap();
        let receipt = CommandReceipt {
            client_request_id: Uuid::new_v4(),
            device_id: device.id.clone(),
            command_type: "thread.send_message".to_string(),
            status: CommandReceiptStatus::Completed,
            result_json: Some(serde_json::json!({"ok": true})),
            error_json: None,
            first_event_seq: Some(42),
            completed_at: Some(Utc::now()),
        };
        let first = repo.insert_command_receipt_once(&receipt).await.unwrap();
        let mut changed = receipt.clone();
        changed.result_json = Some(serde_json::json!({"ok": false}));
        let second = repo.insert_command_receipt_once(&changed).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(second.first_event_seq, Some(42));
    }

    #[tokio::test]
    async fn sealed_push_round_trips_through_outbox_without_plaintext_columns() {
        let repo = repo().await;
        let device = repo.insert_device(new_device("dev:fp2")).await.unwrap();
        let push_device = repo
            .insert_push_device(NewPushDevice {
                connect_device_id: device.id,
                platform: "android".to_string(),
                provider: "fcm".to_string(),
                push_token_secret_ref: Some("vault://push-token".to_string()),
                webpush_endpoint: None,
                webpush_p256dh: None,
                webpush_auth_secret_ref: None,
                notification_key_ref: "vault://notification-key".to_string(),
                language: Some("en".to_string()),
                level: "needs-me".to_string(),
                preview_mode: "redacted".to_string(),
                sound: None,
            })
            .await
            .unwrap();
        let key = derive_notification_key(b"ikm", "env-1", "dev").unwrap();
        let payload = SealedNotificationPayload {
            v: 1,
            environment_id: "env-1".to_string(),
            device_id: "dev".to_string(),
            thread_id: Some("thr-secret".to_string()),
            attention_id: None,
            kind: NotificationKind::NeedsYou,
            title: "private title".to_string(),
            body: "private body".to_string(),
            deep_link: "opensui://thread/thr-secret".to_string(),
            created_at: Utc::now(),
        };
        let sealed = seal_notification(&payload, &key, "push-1").unwrap();
        repo.enqueue_push_outbox(
            &push_device,
            NotificationKind::NeedsYou,
            &sealed.ciphertext,
            &sealed.nonce,
            10,
            3600,
        )
        .await
        .unwrap();
        let due = repo.due_push_outbox(10).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].priority, 10);
        assert!(!due[0]
            .sealed_payload
            .windows(b"private body".len())
            .any(|w| w == b"private body"));
    }

    #[tokio::test]
    async fn client_outbox_repository_is_idempotent_and_excludes_destructive_auto_replay() {
        let repo = repo().await;
        let action = crate::sync::OfflineAction {
            client_request_id: Uuid::new_v4(),
            environment_id: "env-1".to_string(),
            command_type: "git.force_push".to_string(),
            payload: serde_json::json!({"branch": "main"}),
            precondition: None,
            optimistic_projection: None,
            created_at: Utc::now(),
            status: crate::sync::OfflineActionStatus::Queued,
            attempts: 0,
            next_retry_at: None,
        };
        let first = repo
            .enqueue_client_outbox_action_once(&action)
            .await
            .unwrap();
        let second = repo
            .enqueue_client_outbox_action_once(&action)
            .await
            .unwrap();
        assert_eq!(first, second);
        let stored = repo
            .client_outbox_action(action.client_request_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.action.status,
            crate::sync::OfflineActionStatus::NeedsUserConfirmation
        );
        assert!(repo
            .due_client_outbox_actions("env-1", 10)
            .await
            .unwrap()
            .is_empty());
        repo.mark_client_outbox_action_acknowledged(action.client_request_id, 44)
            .await
            .unwrap();
        let acknowledged = repo
            .client_outbox_action(action.client_request_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(acknowledged.ack_seq, Some(44));
    }

    #[tokio::test]
    async fn revocation_closes_sessions_and_cancels_push_atomically() {
        let repo = repo().await;
        let issuer = IdentityKeypair::generate();
        let device = repo.insert_device(new_device("dev:fp3")).await.unwrap();
        repo.mark_device_trusted(&device.id).await.unwrap();
        let session = repo
            .insert_connect_session(NewConnectSession {
                device_id: device.id.clone(),
                environment_id: device.environment_id.clone(),
                noise_session_id: "noise-session".to_string(),
                transcript_hash: "transcript".to_string(),
                route_kind: "relay-ws".to_string(),
                remote_addr_hash: None,
                protocol_version: 1,
                expires_at: None,
            })
            .await
            .unwrap();
        let revocation = RevocationRecord::issue(
            &issuer,
            &device.environment_id,
            Some(device.id.clone()),
            Some(device.key_fingerprint.clone()),
            "user revoked",
        )
        .unwrap();
        repo.revoke_device(&revocation).await.unwrap();
        let device_after = repo.device_by_id(&device.id).await.unwrap();
        assert_eq!(device_after.trust_state, "revoked");
        assert!(device_after.revoked_at.is_some());
        let closed: Option<String> =
            sqlx::query_scalar("SELECT closed_at FROM connect_sessions WHERE id = ?")
                .bind(&session)
                .fetch_one(repo.database().pool())
                .await
                .unwrap();
        assert!(closed.is_some());
    }

    #[tokio::test]
    async fn trusted_enrollment_rolls_back_device_when_session_insert_fails() {
        let repo = repo().await;
        sqlx::query(
            "CREATE TRIGGER fail_connect_session_enrollment BEFORE INSERT ON connect_sessions BEGIN SELECT RAISE(ABORT,'forced session failure'); END",
        )
        .execute(repo.database().pool())
        .await
        .unwrap();
        let result = repo
            .persist_trusted_device_enrollment(
                "dev_atomic",
                new_device("dev:atomic-fp"),
                NewConnectSession {
                    device_id: "dev_atomic".to_string(),
                    environment_id: "env-1".to_string(),
                    noise_session_id: "noise-atomic".to_string(),
                    transcript_hash: "transcript".to_string(),
                    route_kind: "relay-ws".to_string(),
                    remote_addr_hash: None,
                    protocol_version: 1,
                    expires_at: None,
                },
            )
            .await;
        assert!(result.is_err());
        let devices: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM connect_devices WHERE id = 'dev_atomic'")
                .fetch_one(repo.database().pool())
                .await
                .unwrap();
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM connect_sessions WHERE device_id = 'dev_atomic'",
        )
        .fetch_one(repo.database().pool())
        .await
        .unwrap();
        assert_eq!(
            devices, 0,
            "a failed session insert must roll back the trusted device row"
        );
        assert_eq!(sessions, 0);
    }

    async fn approved_pairing_attention(
        repo: &ConnectRepository,
        session_id: &str,
    ) -> opensui_protocol::AttentionItem {
        let agent = repo
            .database()
            .create_agent(opensui_protocol::CreateAgentRequest {
                name: "Connect Test".into(),
                role_title: "Test Orchestrator".into(),
                execution_role: opensui_protocol::ExecutionRole::Orchestrator,
                workspace_path: "/tmp/connect-test".into(),
                standing_instructions: String::new(),
                droplet_config: opensui_protocol::SuiDropletConfig::default(),
                primary_provider: "mock".into(),
                primary_provider_instance_id: None,
                primary_model: "mock-model".into(),
                reasoning_effort: "high".into(),
                backup_models: vec![],
                delegation_policy: opensui_protocol::DelegationPolicy::default(),
                access_policy: opensui_protocol::AccessPolicy::AskFirst,
                busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
                handoff_token_cap: 16_000,
                auto_compact_threshold_pct: 75,
                target_environment_id: None,
            })
            .await
            .unwrap();
        let item = repo
            .database()
            .create_attention_item_with_context(
                &agent.id,
                None,
                None,
                opensui_protocol::AttentionKind::DevicePairing,
                "Approve remote device pairing",
                "summary",
                &["Approve pairing".into(), "Reject pairing".into()],
                Some(serde_json::json!({
                    "type":"device_pairing",
                    "pairing_session_id":session_id,
                    "device_id":"dev_atomic_outcome",
                    "device_label":"Pixel",
                    "platform":"android",
                    "requested_scopes":["orchestration:read"],
                    "sas":"AAAA-BBBB-CCCC",
                    "expires_at":(chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc3339(),
                })),
            )
            .await
            .unwrap();
        repo.database()
            .resolve_device_pairing_attention_item(
                &item.id,
                serde_json::json!({"choice":"Approve pairing"}),
            )
            .await
            .unwrap()
            .0
    }

    fn atomic_enrollment_session() -> NewConnectSession {
        NewConnectSession {
            device_id: "dev_atomic_outcome".to_string(),
            environment_id: "env-1".to_string(),
            noise_session_id: "noise-atomic-outcome".to_string(),
            transcript_hash: "transcript".to_string(),
            route_kind: "relay-ws".to_string(),
            remote_addr_hash: None,
            protocol_version: 1,
            expires_at: None,
        }
    }

    #[tokio::test]
    async fn enrollment_commit_claims_exact_outcome_and_reaper_becomes_noop() {
        let repo = repo().await;
        repo.insert_pairing_session_metadata_with_id(
            "sess_enrollment_wins",
            NewPairingSessionMetadata {
                environment_id: "env-1".into(),
                code_hash: None,
                lookup_key_hash: Some("lookup_enrollment_wins".into()),
                psk_secret_ref: "memory://pairing-psk/test".into(),
                routes: serde_json::json!([]),
                scopes: vec!["orchestration:read".into()],
                requires_approval: true,
                expires_at: Utc::now() + chrono::Duration::minutes(5),
            },
            1,
        )
        .await
        .unwrap();
        let item = approved_pairing_attention(&repo, "sess_enrollment_wins").await;
        let mut enrollment_device = new_device("dev:atomic-outcome-fp");
        enrollment_device.pairing_session_id = Some("sess_enrollment_wins".to_string());
        let persisted = repo
            .persist_trusted_device_enrollment_with_outcome(
                "dev_atomic_outcome",
                enrollment_device,
                atomic_enrollment_session(),
                Some(&item.id),
            )
            .await
            .unwrap();
        assert_eq!(persisted.device.trust_state, "trusted");
        assert_eq!(
            persisted.device.pairing_session_id.as_deref(),
            Some("sess_enrollment_wins")
        );
        assert!(persisted.device.enrolled_at.is_some());
        let outcome = persisted.outcome_item.unwrap();
        assert_eq!(outcome.id, item.id);
        assert_eq!(outcome.resolution_payload.unwrap()["enrolled"], true);
        assert!(repo
            .database()
            .commit_device_pairing_enrollment_outcome(
                &item.id,
                false,
                "pairing could not be completed"
            )
            .await
            .unwrap()
            .is_none());
        assert!(repo
            .database()
            .list_unterminal_approved_device_pairing_attention_items(chrono::Utc::now())
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn cancellation_after_approval_wins_terminal_claim_before_enrollment() {
        let repo = repo().await;
        let expires_at = chrono::Utc::now() + chrono::Duration::minutes(5);
        sqlx::query(
            "INSERT INTO connect_pairing_sessions (
               id, environment_id, psk_secret_ref, routes_json, scopes_json, requires_approval,
               remaining_uses, expires_at
             ) VALUES ('sess_cancel_after_approval','env-1','vault:test-ref','{}','[]',1,1,?)",
        )
        .bind(expires_at.to_rfc3339())
        .execute(repo.database().pool())
        .await
        .unwrap();
        let item = approved_pairing_attention(&repo, "sess_cancel_after_approval").await;
        let cancelled = repo
            .cancel_pairing_session("sess_cancel_after_approval")
            .await
            .unwrap();
        assert_eq!(
            cancelled.status,
            ConnectPairingCancellationStatus::Cancelled
        );
        assert_eq!(cancelled.attention_items.len(), 1);
        let payload = cancelled.attention_items[0]
            .resolution_payload
            .as_ref()
            .unwrap();
        assert_eq!(payload["cancelled"], true);
        assert_eq!(payload["enrolled"], false);

        // The exact terminal enrollment claim can no longer win, and the enrollment transaction
        // therefore rolls back without inserting either the device or its first Noise session.
        let mut enrollment_device = new_device("dev:cancelled-before-enrollment");
        enrollment_device.pairing_session_id = Some("sess_cancel_after_approval".into());
        let result = repo
            .persist_trusted_device_enrollment_with_outcome(
                "dev_atomic_outcome",
                enrollment_device,
                atomic_enrollment_session(),
                Some(&item.id),
            )
            .await;
        assert!(result.is_err());
        let devices: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connect_devices WHERE pairing_session_id = 'sess_cancel_after_approval'")
            .fetch_one(repo.database().pool())
            .await
            .unwrap();
        assert_eq!(devices, 0);
    }

    #[tokio::test]
    async fn reaper_winning_terminal_failure_rolls_back_late_enrollment_atomically() {
        let repo = repo().await;
        let item = approved_pairing_attention(&repo, "sess_reaper_wins").await;
        let failure = repo
            .database()
            .commit_device_pairing_enrollment_outcome(
                &item.id,
                false,
                "pairing could not be completed",
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failure.resolution_payload.unwrap()["enrolled"], false);
        let result = repo
            .persist_trusted_device_enrollment_with_outcome(
                "dev_atomic_outcome",
                new_device("dev:reaper-wins-fp"),
                atomic_enrollment_session(),
                Some(&item.id),
            )
            .await;
        assert!(result.is_err());
        let devices: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM connect_devices WHERE id = 'dev_atomic_outcome'",
        )
        .fetch_one(repo.database().pool())
        .await
        .unwrap();
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM connect_sessions WHERE device_id = 'dev_atomic_outcome'",
        )
        .fetch_one(repo.database().pool())
        .await
        .unwrap();
        assert_eq!(devices, 0);
        assert_eq!(sessions, 0);
    }

    #[tokio::test]
    async fn generation_guarded_cancellation_and_cryptographic_ack_ready_flow_in_sqlite() {
        let repo = repo().await;
        let device_key = crate::IdentityKeypair::generate();
        let tx_hash_b64 = crate::identity::encode_b64u(&[11u8; 32]);
        let session_id = "sess_phase2_sqlite";
        let secret_psk_sentinel = "SENSITIVE_PSK_SHOULD_NEVER_PERSIST";

        repo.insert_pairing_session_metadata_with_id(
            session_id,
            NewPairingSessionMetadata {
                environment_id: "env_phase2".into(),
                code_hash: None,
                lookup_key_hash: Some("lookup_hash_nonsecret".into()),
                psk_secret_ref: "memory://pairing-psk/opaque-ref".into(),
                routes: serde_json::json!([]),
                scopes: vec!["task-delegate".into()],
                requires_approval: true,
                expires_at: Utc::now() + chrono::Duration::minutes(10),
            },
            1,
        )
        .await
        .unwrap();

        let gen2 = repo
            .advance_pairing_session_generation(session_id, "retry-gen2")
            .await
            .unwrap();
        assert_eq!(gen2, 2);

        // Older generation 1 cancellation is a deterministic no-op in SQLite.
        let stale_cancel = repo
            .cancel_pairing_session_for_generation(session_id, Some(1), "stale-cancel-1")
            .await
            .unwrap();
        assert!(stale_cancel.stale_generation);
        assert_eq!(stale_cancel.session_generation, 2);

        // Commit generation 2 remote enrollment.
        let mut dev = new_device("dev:phase2-fp");
        dev.environment_id = "env_phase2".into();
        dev.pairing_session_id = Some(session_id.into());
        dev.signing_public_key = device_key.signing_public_key_b64();
        dev.signing_key_fingerprint = device_key.signing_fingerprint();
        dev.noise_public_key = device_key.noise_public_key_b64();
        dev.paired_via = "remote-noise-xxpsk3".into();
        let mut sess = atomic_enrollment_session();
        sess.device_id = "dev_phase2".into();
        sess.environment_id = "env_phase2".into();
        sess.transcript_hash = tx_hash_b64.clone();

        let persisted = repo
            .persist_trusted_device_enrollment_with_outcome_and_generation(
                "dev_phase2",
                dev,
                sess,
                None,
                Some(2),
                Some(&tx_hash_b64),
                Some("commit-gen2"),
            )
            .await
            .unwrap();
        assert_eq!(persisted.session_generation, 2);
        assert_eq!(
            persisted.post_commit_stage,
            PairingPostCommitStage::EnrollmentCommitted
        );

        // Stale gen-1 cancellation arriving after commit is still a no-op and preserves floor.
        let post_commit_cancel = repo
            .cancel_pairing_session_for_generation(session_id, Some(1), "late-stale-cancel")
            .await
            .unwrap();
        assert!(post_commit_cancel.stale_generation);
        assert!(post_commit_cancel.enrollment_committed);
        assert_eq!(
            post_commit_cancel.post_commit_stage,
            Some(PairingPostCommitStage::EnrollmentCommitted)
        );

        // Tampered ack or wrong signer fails closed.
        let wrong_signer = crate::IdentityKeypair::generate();
        let bad_ack =
            DevicePairingAckV1::sign(&wrong_signer, "dev_phase2", session_id, 2, &tx_hash_b64);
        assert!(repo
            .verify_and_record_device_acknowledgement(session_id, &bad_ack, "ack-bad")
            .await
            .is_err());

        let valid_ack =
            DevicePairingAckV1::sign(&device_key, "dev_phase2", session_id, 2, &tx_hash_b64);
        let ack_outcome = repo
            .verify_and_record_device_acknowledgement(session_id, &valid_ack, "ack-ok")
            .await
            .unwrap();
        assert!(!ack_outcome.idempotent_replay);
        assert_eq!(
            ack_outcome.post_commit_stage,
            PairingPostCommitStage::DeviceAcknowledged
        );

        // Replay is idempotent.
        let replay = repo
            .verify_and_record_device_acknowledgement(session_id, &valid_ack, "ack-replay")
            .await
            .unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(
            replay.post_commit_stage,
            PairingPostCommitStage::DeviceAcknowledged
        );

        // First authenticated reconnect promotes to ready, and replay of ack never downgrades ready.
        let ready = repo
            .mark_pairing_ready_for_reconnect("dev_phase2", "csess_ready_1", Some(2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready.post_commit_stage, PairingPostCommitStage::Ready);
        let replay_after_ready = repo
            .verify_and_record_device_acknowledgement(session_id, &valid_ack, "ack-after-ready")
            .await
            .unwrap();
        assert_eq!(
            replay_after_ready.post_commit_stage,
            PairingPostCommitStage::Ready
        );

        let snapshot = repo
            .pairing_outcome_snapshot(session_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.session_generation, 2);
        assert_eq!(
            snapshot.post_commit_stage,
            Some(PairingPostCommitStage::Ready)
        );
        assert!(snapshot.device_acknowledged);
        assert!(snapshot.ready);
        let serialized = format!("{snapshot:?}");
        assert!(!serialized.contains(secret_psk_sentinel));
        assert!(!serialized.contains(&tx_hash_b64));
    }

    #[tokio::test]
    async fn missing_pairing_session_rejects_lifecycle_writes_and_creates_zero_orphan_rows() {
        let repo = repo().await;
        let missing_id = "pair_missing_orphan_guard";

        let outcome_err = repo
            .record_pairing_lifecycle_outcome(
                missing_id,
                1,
                "corr-missing",
                None,
                None,
                "expired",
                Some("pairing session expired"),
                Some("expired"),
                Some(Utc::now()),
            )
            .await
            .unwrap_err();
        assert!(matches!(outcome_err, ConnectError::PairingNotFound));

        let cancel_err = repo
            .cancel_pairing_session_for_generation(missing_id, Some(1), "corr-cancel-missing")
            .await
            .unwrap_err();
        assert!(matches!(cancel_err, ConnectError::PairingNotFound));

        let outcomes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM connect_pairing_outcomes WHERE pairing_session_id = ?",
        )
        .bind(missing_id)
        .fetch_one(repo.database().pool())
        .await
        .unwrap();
        let cancels: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM connect_pairing_cancellations WHERE pairing_session_id = ?",
        )
        .bind(missing_id)
        .fetch_one(repo.database().pool())
        .await
        .unwrap();
        let acks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM connect_pairing_acknowledgements WHERE pairing_session_id = ?",
        )
        .bind(missing_id)
        .fetch_one(repo.database().pool())
        .await
        .unwrap();
        assert_eq!(outcomes, 0);
        assert_eq!(cancels, 0);
        assert_eq!(acks, 0);
    }
}
