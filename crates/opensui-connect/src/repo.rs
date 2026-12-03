use chrono::{DateTime, SecondsFormat, Utc};
use opensui_db::Database;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::RevocationRecord;
use crate::push::NotificationKind;
use crate::sync::{
    is_safe_auto_replay_command, CommandReceipt, CommandReceiptStatus, OfflineAction,
    OfflineActionStatus,
};

#[derive(Clone, Debug)]
pub struct PersistedTrustedDeviceEnrollment {
    pub device: ConnectDeviceRecord,
    /// Snapshot returned by the exact attention-item claim inside the enrollment transaction.
    /// `None` is used only by legacy/local enrollment paths that have no pairing approval row.
    pub outcome_item: Option<opensui_protocol::AttentionItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectPairingCancellationStatus {
    Cancelled,
    AlreadyCancelled,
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
    pub cancelled_at: Option<DateTime<Utc>>,
    pub enrollment_committed: bool,
    /// True when cancellation did not write a new terminal state because cancellation, expiry,
    /// rejection, failure, disconnection, or enrollment had already won.
    pub preexisting_terminal: bool,
    pub device_id: Option<String>,
    /// Attention rows newly terminated by this cancellation. Already-cancelled retries return
    /// an empty list so websocket clients do not see duplicate resolution events.
    pub attention_items: Vec<opensui_protocol::AttentionItem>,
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
        sqlx::query(
            r#"
            INSERT INTO connect_pairing_sessions (
              id, environment_id, code_hash, lookup_key_hash, psk_secret_ref, routes_json,
              scopes_json, requires_approval, remaining_uses, expires_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?)
            "#,
        )
        .bind(&id)
        .bind(&req.environment_id)
        .bind(&req.code_hash)
        .bind(&req.lookup_key_hash)
        .bind(&req.psk_secret_ref)
        .bind(serde_json::to_string(&req.routes)?)
        .bind(serde_json::to_string(&req.scopes)?)
        .bind(req.requires_approval as i64)
        .bind(sqlite_timestamp(req.expires_at))
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    /// Count one typed-code/connection attempt. Expiry, consumption, and the five-attempt
    /// cap are enforced in the host database as well as in the in-memory pairing engine.
    pub async fn record_pairing_attempt(&self, pairing_session_id: &str) -> ConnectResult<u32> {
        let now = sqlite_now();
        let mut tx = self.db.pool().begin().await?;
        let row = sqlx::query(
            "SELECT attempt_count, expires_at, consumed_at FROM connect_pairing_sessions WHERE id = ?",
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let attempt_count: i64 = row.try_get("attempt_count")?;
        let expires_at: String = row.try_get("expires_at")?;
        let consumed_at: Option<String> = row.try_get("consumed_at")?;
        if consumed_at.is_some() {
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

    pub async fn consume_pairing_session(&self, pairing_session_id: &str) -> ConnectResult<()> {
        let now = sqlite_now();
        let result = sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET remaining_uses = 0, consumed_at = ?
            WHERE id = ? AND consumed_at IS NULL AND remaining_uses > 0 AND expires_at > ?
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
        let mut tx = self.db.pool().begin().await?;
        sqlx::query(
            r#"
            INSERT INTO connect_devices (
              id, environment_id, label, platform, app_version, noise_public_key,
              signing_public_key, key_fingerprint, signing_key_fingerprint, scopes_json,
              trust_state, paired_via, enrolled_at, pairing_session_id, expires_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'trusted', ?, ?, ?, ?, ?, ?)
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
                RETURNING *
                "#,
            )
            .bind(payload)
            .bind(attention_id)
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
        let row = sqlx::query("SELECT * FROM connect_devices WHERE id = ?")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?;
        let device = row_to_device(row)?;
        tx.commit().await?;
        Ok(PersistedTrustedDeviceEnrollment {
            device,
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
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let consumed = sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET remaining_uses = 0, consumed_at = ?
            WHERE id = ?
              AND cancelled_at IS NULL
              AND consumed_at IS NULL
              AND remaining_uses > 0
              AND expires_at > ?
            "#,
        )
        .bind(&now)
        .bind(&pairing_session_id)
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
              trust_state, paired_via, enrolled_at, pairing_session_id, expires_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'trusted', ?, ?, ?, ?, ?, ?)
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
        .bind(req.expires_at.map(sqlite_timestamp))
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
        if pairing_session_id.trim().is_empty() || pairing_session_id.len() > 128 {
            return Err(ConnectError::InvalidInput(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let now = sqlite_now();
        let mut tx = self.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let session_row = sqlx::query(
            "SELECT expires_at, cancelled_at FROM connect_pairing_sessions WHERE id = ?",
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ConnectError::PairingNotFound)?;
        let expires_at: String = session_row.try_get("expires_at")?;
        let cancelled_at: Option<String> = session_row.try_get("cancelled_at")?;
        if let Some(cancelled_at) = cancelled_at {
            let parsed = parse_dt(&cancelled_at)?;
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status: ConnectPairingCancellationStatus::AlreadyCancelled,
                cancelled_at: Some(parsed),
                enrollment_committed: false,
                preexisting_terminal: true,
                device_id: None,
                attention_items: Vec::new(),
            });
        }

        let device_id: Option<String> = sqlx::query_scalar(
            "SELECT id FROM connect_devices WHERE pairing_session_id = ? ORDER BY created_at ASC LIMIT 1",
        )
        .bind(pairing_session_id)
        .fetch_optional(&mut *tx)
        .await?;
        let enrolled_attention: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM attention_items
            WHERE kind = 'DEVICE_PAIRING'
              AND json_extract(context_json, '$.pairing_session_id') = ?
              AND json_extract(resolution_payload, '$.enrolled') = 1
            "#,
        )
        .bind(pairing_session_id)
        .fetch_one(&mut *tx)
        .await?;
        if device_id.is_some() || enrolled_attention > 0 {
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status: ConnectPairingCancellationStatus::EnrollmentCommitted,
                cancelled_at: None,
                enrollment_committed: true,
                preexisting_terminal: true,
                device_id,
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
            ORDER BY resolved_at DESC
            LIMIT 32
            "#,
        )
        .bind(pairing_session_id)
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
                cancelled_at: None,
                enrollment_committed: false,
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
            // A daemon/session expiry is already the terminal truth. Cancellation must report that
            // truth, but it still owns cleanup of rows that were open when the operator pressed
            // cancel: leaving them actionable would allow a late approval after expiry.
            let open_payload = serde_json::json!({
                "expired": true,
                "approved": false,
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
                RETURNING *
                "#,
            )
            .bind(&now)
            .bind(&open_payload)
            .bind(pairing_session_id)
            .fetch_all(&mut *tx)
            .await?;
            let approved_payload = serde_json::json!({
                "choice": "Approve pairing",
                "approved": true,
                "expired": true,
                "enrolled": false,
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
            .fetch_all(&mut *tx)
            .await?;
            let mut attention_items = Vec::new();
            for row in open_rows.into_iter().chain(approved_rows) {
                attention_items.push(opensui_db::attention_item_from_row(row)?);
            }
            tx.commit().await?;
            return Ok(ConnectPairingCancellation {
                status: ConnectPairingCancellationStatus::Expired,
                cancelled_at: None,
                enrollment_committed: false,
                preexisting_terminal: true,
                device_id: None,
                attention_items,
            });
        }

        let updated = sqlx::query(
            r#"
            UPDATE connect_pairing_sessions
            SET cancelled_at = ?, remaining_uses = 0, consumed_at = COALESCE(consumed_at, ?)
            WHERE id = ? AND cancelled_at IS NULL AND julianday(expires_at) > julianday(?)
            "#,
        )
        .bind(&now)
        .bind(&now)
        .bind(pairing_session_id)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(ConnectError::PairingConsumed);
        }

        let open_payload = serde_json::json!({
            "approved": false,
            "cancelled": true,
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
            RETURNING *
            "#,
        )
        .bind(&now)
        .bind(&open_payload)
        .bind(pairing_session_id)
        .fetch_all(&mut *tx)
        .await?;
        let approved_payload = serde_json::json!({
            "choice": "Approve pairing",
            "approved": true,
            "enrolled": false,
            "cancelled": true,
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
            cancelled_at: Some(cancelled_at),
            enrollment_committed: false,
            preexisting_terminal: false,
            device_id: None,
            attention_items,
        })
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
              access_level = excluded.access_level,
              scopes_json = excluded.scopes_json,
              permission_ceiling_json = excluded.permission_ceiling_json,
              status = 'active',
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

fn row_to_device(row: sqlx::sqlite::SqliteRow) -> ConnectResult<ConnectDeviceRecord> {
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
}
