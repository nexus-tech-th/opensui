use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use opensui_protocol::OrchestrationEvent;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};
use crate::identity::{DeviceId, EnvironmentId};

pub const DEFAULT_REPLAY_WINDOW: u64 = 10_000;
pub const MAX_SYNC_PAGE_LIMIT: u32 = 1_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncSubscribeCollection {
    pub collection: String,
    /// `(key, version)` pairs currently held by the client projection cache.
    pub have: Vec<(String, String)>,
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncRow {
    pub key: String,
    pub version: String,
    pub data: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CollectionSyncServerMessage {
    Changes {
        collection: String,
        upserts: Vec<SyncRow>,
        deletes: Vec<String>,
        synced: bool,
    },
    Barrier {
        id: String,
    },
    Unavailable {
        collection: String,
        reason: String,
    },
}

/// Compute a privacy-safe collection diff. Deletes are derived only from keys the
/// client already attested in `have`, so rows outside the viewer's scope are never leaked.
pub fn compute_collection_diff(
    collection: &str,
    server_rows: Vec<SyncRow>,
    have: &[(String, String)],
    synced: bool,
) -> CollectionSyncServerMessage {
    use std::collections::HashMap;
    let server_by_key: HashMap<&str, &SyncRow> = server_rows
        .iter()
        .map(|row| (row.key.as_str(), row))
        .collect();
    let mut upserts = Vec::new();
    for row in &server_rows {
        let current = have
            .iter()
            .find(|(key, _)| key == &row.key)
            .map(|(_, version)| version.as_str());
        if current != Some(row.version.as_str()) {
            upserts.push(row.clone());
        }
    }
    let deletes = have
        .iter()
        .map(|(key, _)| key)
        .filter(|key| !server_by_key.contains_key(key.as_str()))
        .cloned()
        .collect();
    CollectionSyncServerMessage::Changes {
        collection: collection.to_string(),
        upserts,
        deletes,
        synced,
    }
}

/// Stable row version: first 16 bytes of SHA-256 over canonical serialized row data,
/// encoded without padding. Callers must pass canonical/projection JSON rather than
/// transport-specific whitespace-dependent text.
pub fn sync_row_version(canonical_row_json: &serde_json::Value) -> ConnectResult<String> {
    let bytes = serde_json::to_vec(canonical_row_json)?;
    let digest = Sha256::digest(&bytes);
    Ok(URL_SAFE_NO_PAD.encode(&digest[..16]))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubscribeThread {
    pub thread_id: String,
    pub after_seq: Option<u64>,
    pub limit: u32,
    pub accept_bounded_snapshot: bool,
    pub accept_deduped_bodies: bool,
    pub max_chunk_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadSyncItem {
    Snapshot {
        snapshot_seq: u64,
        projection: serde_json::Value,
        history_cursor: Option<String>,
        partial: bool,
    },
    Event {
        seq: u64,
        event: OrchestrationEvent,
    },
    UnknownEvent {
        seq: u64,
        event_type: String,
    },
    Cursor {
        seq: u64,
    },
    SnapshotRequired {
        reason: SnapshotRequiredReason,
        minimum_supported_seq: u64,
    },
    Synchronized {
        seq: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotRequiredReason {
    InitialSnapshot,
    CursorTooOld,
    ReplayWindowExceeded,
    MissingSequenceRange,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadSyncDecision {
    InitialSnapshotRequired,
    Resume {
        items: Vec<ThreadSyncItem>,
        synchronized: bool,
    },
    SnapshotRequired {
        reason: SnapshotRequiredReason,
        minimum_supported_seq: u64,
    },
}

/// Plan a bounded per-thread log resume. Per-thread sequences are independent of the
/// global SQLite row id; callers must provide the ordered durable events visible to
/// this subscriber. Unknown event types advance the cursor without crashing clients.
pub fn plan_thread_sync(
    visible_events: &[OrchestrationEvent],
    request: &SubscribeThread,
    known_event_types: &[&str],
    replay_window: u64,
) -> ConnectResult<ThreadSyncDecision> {
    if request.thread_id.trim().is_empty() {
        return Err(ConnectError::InvalidInput(
            "thread sync requires a thread id".to_string(),
        ));
    }
    if request.limit == 0 || request.limit > MAX_SYNC_PAGE_LIMIT {
        return Err(ConnectError::InvalidInput(format!(
            "thread sync limit must be 1..={MAX_SYNC_PAGE_LIMIT}"
        )));
    }
    let replay_window = if replay_window == 0 {
        DEFAULT_REPLAY_WINDOW
    } else {
        replay_window
    };
    let Some(after_seq) = request.after_seq else {
        return Ok(ThreadSyncDecision::InitialSnapshotRequired);
    };

    let mut events: Vec<&OrchestrationEvent> = visible_events.iter().collect();
    events.sort_by_key(|event| event.seq);
    let max_seq = events
        .last()
        .map(|event| event.seq as u64)
        .unwrap_or(after_seq);
    if max_seq.saturating_sub(after_seq) > replay_window {
        return Ok(ThreadSyncDecision::SnapshotRequired {
            reason: SnapshotRequiredReason::ReplayWindowExceeded,
            minimum_supported_seq: max_seq.saturating_sub(replay_window),
        });
    }

    if let Some(first) = events.first() {
        let first_seq = first.seq as u64;
        if after_seq.saturating_add(1) < first_seq {
            return Ok(ThreadSyncDecision::SnapshotRequired {
                reason: SnapshotRequiredReason::MissingSequenceRange,
                minimum_supported_seq: first_seq,
            });
        }
    }

    let mut items = Vec::new();
    let mut last_seq = after_seq;
    for event in events
        .into_iter()
        .filter(|event| event.seq as u64 > after_seq)
        .take(request.limit as usize)
    {
        let seq = event.seq as u64;
        if seq != last_seq.saturating_add(1) {
            return Ok(ThreadSyncDecision::SnapshotRequired {
                reason: SnapshotRequiredReason::MissingSequenceRange,
                minimum_supported_seq: last_seq.saturating_add(1),
            });
        }
        if known_event_types.contains(&event.event_type.as_str()) {
            items.push(ThreadSyncItem::Event {
                seq,
                event: event.clone(),
            });
        } else {
            items.push(ThreadSyncItem::UnknownEvent {
                seq,
                event_type: event.event_type.clone(),
            });
        }
        last_seq = seq;
    }

    let synchronized = last_seq >= max_seq;
    if synchronized {
        items.push(ThreadSyncItem::Synchronized { seq: last_seq });
    } else {
        items.push(ThreadSyncItem::Cursor { seq: last_seq });
    }
    Ok(ThreadSyncDecision::Resume {
        items,
        synchronized,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    Token,
    TerminalChunk,
    Progress,
    Typing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EphemeralDelta {
    pub stream_key: String,
    pub epoch: u64,
    pub offset: u64,
    pub kind: DeltaKind,
    pub payload: serde_json::Value,
}

impl EphemeralDelta {
    /// Ephemeral deltas are droppable under backpressure but must never overwrite a
    /// newer epoch or a newer offset in the same epoch.
    pub fn is_newer_than(&self, other: &Self) -> bool {
        self.stream_key == other.stream_key
            && (self.epoch > other.epoch
                || (self.epoch == other.epoch && self.offset > other.offset))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DataFreshness {
    OfflineCache,
    Connecting,
    Syncing,
    Synchronized {
        seq: u64,
        at: DateTime<Utc>,
    },
    SnapshotRequired,
    Stale {
        last_seq: u64,
        disconnected_for_ms: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandPrecondition {
    pub expected_thread_seq: Option<u64>,
    pub expected_projection_version: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflineActionStatus {
    Queued,
    Sending,
    Acknowledged,
    Failed,
    NeedsUserConfirmation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OfflineAction {
    pub client_request_id: Uuid,
    pub environment_id: EnvironmentId,
    pub command_type: String,
    pub payload: serde_json::Value,
    pub precondition: Option<CommandPrecondition>,
    pub optimistic_projection: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub status: OfflineActionStatus,
    pub attempts: u32,
    pub next_retry_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandReceiptStatus {
    Accepted,
    Running,
    Completed,
    Failed,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandReceipt {
    pub client_request_id: Uuid,
    pub device_id: DeviceId,
    pub command_type: String,
    pub status: CommandReceiptStatus,
    pub result_json: Option<serde_json::Value>,
    pub error_json: Option<serde_json::Value>,
    pub first_event_seq: Option<u64>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayDecision {
    WaitForSynchronization,
    AutoReplay,
    AlreadyAcknowledged,
    NeedsUserConfirmation,
}

/// Conservative command-safety classifier. Server-side command registrations should
/// provide a declarative safety bit in production; this default denies automatic
/// replay to destructive/irreversible/approval-shaped command names.
pub fn is_safe_auto_replay_command(command_type: &str) -> bool {
    let command = command_type.to_ascii_lowercase();
    let destructive_markers = [
        "delete",
        "destroy",
        "force_push",
        "force-push",
        "approve_high_risk",
        "merge_pr",
        "close_pr",
        "revoke",
        "drop",
        "reset_hard",
    ];
    !destructive_markers
        .iter()
        .any(|marker| command.contains(marker))
}

pub fn replay_decision(
    action: &OfflineAction,
    receipt: Option<&CommandReceipt>,
    synchronized: bool,
) -> ReplayDecision {
    if receipt.is_some() {
        return ReplayDecision::AlreadyAcknowledged;
    }
    if !synchronized {
        return ReplayDecision::WaitForSynchronization;
    }
    if !is_safe_auto_replay_command(&action.command_type) {
        return ReplayDecision::NeedsUserConfirmation;
    }
    ReplayDecision::AutoReplay
}

/// Minimal in-memory client outbox state machine used by native clients and tests.
/// Durable browser/mobile implementations persist the same fields in IndexedDB/SQLite.
#[derive(Debug, Default)]
pub struct ClientOutbox {
    actions: Vec<OfflineAction>,
}

impl ClientOutbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn queue(&mut self, mut action: OfflineAction) -> ConnectResult<()> {
        if action.client_request_id.is_nil() {
            return Err(ConnectError::InvalidInput(
                "offline action requires a stable client_request_id".to_string(),
            ));
        }
        if self
            .actions
            .iter()
            .any(|existing| existing.client_request_id == action.client_request_id)
        {
            return Err(ConnectError::InvalidInput(
                "duplicate client_request_id in outbox".to_string(),
            ));
        }
        if !is_safe_auto_replay_command(&action.command_type) {
            action.status = OfflineActionStatus::NeedsUserConfirmation;
        }
        self.actions.push(action);
        Ok(())
    }

    pub fn actions(&self) -> &[OfflineAction] {
        &self.actions
    }

    pub fn decision_for(
        &self,
        client_request_id: Uuid,
        receipt: Option<&CommandReceipt>,
        synchronized: bool,
    ) -> ConnectResult<ReplayDecision> {
        let action = self
            .actions
            .iter()
            .find(|action| action.client_request_id == client_request_id)
            .ok_or_else(|| ConnectError::InvalidInput("offline action not found".to_string()))?;
        Ok(replay_decision(action, receipt, synchronized))
    }

    pub fn mark_acknowledged(
        &mut self,
        client_request_id: Uuid,
        ack_seq: u64,
    ) -> ConnectResult<()> {
        let action = self
            .actions
            .iter_mut()
            .find(|action| action.client_request_id == client_request_id)
            .ok_or_else(|| ConnectError::InvalidInput("offline action not found".to_string()))?;
        let _ack_seq = ack_seq;
        action.status = OfflineActionStatus::Acknowledged;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, ty: &str) -> OrchestrationEvent {
        OrchestrationEvent {
            seq,
            thread_id: Some("thr".to_string()),
            event_type: ty.to_string(),
            payload: serde_json::json!({"seq": seq}),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn collection_diff_upserts_changed_and_deletes_only_client_known_keys() {
        let rows = vec![
            SyncRow {
                key: "a".to_string(),
                version: "2".to_string(),
                data: serde_json::json!({"v": 2}),
            },
            SyncRow {
                key: "b".to_string(),
                version: "1".to_string(),
                data: serde_json::json!({"v": 1}),
            },
        ];
        let have = vec![
            ("a".to_string(), "1".to_string()),
            ("deleted".to_string(), "1".to_string()),
        ];
        let diff = compute_collection_diff("threads", rows, &have, true);
        let CollectionSyncServerMessage::Changes {
            upserts, deletes, ..
        } = diff
        else {
            panic!("expected changes")
        };
        assert_eq!(upserts.len(), 2);
        assert_eq!(deletes, vec!["deleted"]);
    }

    #[test]
    fn thread_sync_resumes_after_seq_and_marks_unknown_events() {
        let events = vec![
            event(1, "message"),
            event(2, "future-event"),
            event(3, "message"),
        ];
        let request = SubscribeThread {
            thread_id: "thr".to_string(),
            after_seq: Some(1),
            limit: 10,
            accept_bounded_snapshot: true,
            accept_deduped_bodies: true,
            max_chunk_bytes: 64 * 1024,
        };
        let decision = plan_thread_sync(&events, &request, &["message"], 100).unwrap();
        let ThreadSyncDecision::Resume {
            items,
            synchronized,
        } = decision
        else {
            panic!("expected resume")
        };
        assert!(synchronized);
        assert!(matches!(
            items[0],
            ThreadSyncItem::UnknownEvent { seq: 2, .. }
        ));
        assert!(matches!(items[2], ThreadSyncItem::Synchronized { seq: 3 }));
    }

    #[test]
    fn thread_sync_requires_snapshot_when_first_replayed_event_has_a_gap() {
        let events = vec![
            event(1, "message"),
            event(2, "message"),
            event(105, "message"),
        ];
        let request = SubscribeThread {
            thread_id: "thr".to_string(),
            after_seq: Some(100),
            limit: 10,
            accept_bounded_snapshot: true,
            accept_deduped_bodies: true,
            max_chunk_bytes: 64 * 1024,
        };
        let decision = plan_thread_sync(&events, &request, &["message"], 1000).unwrap();
        assert!(matches!(
            decision,
            ThreadSyncDecision::SnapshotRequired {
                reason: SnapshotRequiredReason::MissingSequenceRange,
                minimum_supported_seq: 101,
            }
        ));
    }

    #[test]
    fn thread_sync_requires_snapshot_outside_bounded_replay_window() {
        let events = (1..=20)
            .map(|seq| event(seq, "message"))
            .collect::<Vec<_>>();
        let request = SubscribeThread {
            thread_id: "thr".to_string(),
            after_seq: Some(1),
            limit: 10,
            accept_bounded_snapshot: true,
            accept_deduped_bodies: true,
            max_chunk_bytes: 64 * 1024,
        };
        let decision = plan_thread_sync(&events, &request, &["message"], 5).unwrap();
        assert!(matches!(
            decision,
            ThreadSyncDecision::SnapshotRequired {
                reason: SnapshotRequiredReason::ReplayWindowExceeded,
                ..
            }
        ));
    }

    #[test]
    fn outbox_reuses_stable_id_and_never_auto_replays_destructive_actions() {
        let mut outbox = ClientOutbox::new();
        let destructive = OfflineAction {
            client_request_id: Uuid::new_v4(),
            environment_id: "env".to_string(),
            command_type: "git.force_push".to_string(),
            payload: serde_json::json!({}),
            precondition: None,
            optimistic_projection: None,
            created_at: Utc::now(),
            status: OfflineActionStatus::Queued,
            attempts: 0,
            next_retry_at: None,
        };
        let id = destructive.client_request_id;
        outbox.queue(destructive).unwrap();
        assert_eq!(
            outbox.decision_for(id, None, true).unwrap(),
            ReplayDecision::NeedsUserConfirmation
        );

        let receipt = CommandReceipt {
            client_request_id: id,
            device_id: "dev".to_string(),
            command_type: "git.force_push".to_string(),
            status: CommandReceiptStatus::Completed,
            result_json: None,
            error_json: None,
            first_event_seq: Some(1),
            completed_at: Some(Utc::now()),
        };
        assert_eq!(
            outbox.decision_for(id, Some(&receipt), false).unwrap(),
            ReplayDecision::AlreadyAcknowledged
        );
    }

    #[test]
    fn safe_actions_wait_for_sync_before_auto_replay() {
        let action = OfflineAction {
            client_request_id: Uuid::new_v4(),
            environment_id: "env".to_string(),
            command_type: "thread.send_message".to_string(),
            payload: serde_json::json!({}),
            precondition: None,
            optimistic_projection: None,
            created_at: Utc::now(),
            status: OfflineActionStatus::Queued,
            attempts: 0,
            next_retry_at: None,
        };
        assert_eq!(
            replay_decision(&action, None, false),
            ReplayDecision::WaitForSynchronization
        );
        assert_eq!(
            replay_decision(&action, None, true),
            ReplayDecision::AutoReplay
        );
    }
}
