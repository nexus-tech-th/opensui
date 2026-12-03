use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agent::AgentStatus;
use crate::delegation::{AttentionItem, DelegatedTask};
use crate::thread::{ContextWindowSnapshot, Thread, ThreadMessage, TurnCheckpoint, WorkState};

/// Real-time events broadcast from `opensui-server` over WebSocket to PWA / Desktop / Mobile UI.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum WsServerEvent {
    /// The first event every websocket sends after it opens. The boot id is a random UUID
    /// generated once per daemon process start: a client that observes it change is provably
    /// talking to a different daemon world (restart, restore, or replacement at the same
    /// endpoint) and must treat every ordering fact the old world vouched for as void.
    ServerHello {
        boot_id: String,
    },
    AgentStatusChanged {
        agent_id: String,
        status: AgentStatus,
        active_children: u32,
    },
    ThreadStateChanged {
        thread_id: String,
        work_state: WorkState,
        context: ContextWindowSnapshot,
    },
    /// Durable thread organization/mode metadata changed (pin, snooze, settle, archive,
    /// unread state, fork linkage, or interaction mode). The full thread is redacted metadata.
    ThreadUpdated {
        thread: Thread,
    },
    /// Ephemeral live token delta (NOT committed per token to SQLite; coalesced by stream_batcher).
    TokenDelta {
        thread_id: String,
        message_id: String,
        delta: String,
    },
    MessageAppended {
        message: ThreadMessage,
    },
    DelegationUpdated {
        task: DelegatedTask,
    },
    CheckpointRecorded {
        checkpoint: TurnCheckpoint,
    },
    AttentionRaised {
        item: AttentionItem,
    },
    AttentionResolved {
        attention_id: String,
        /// Backward-compatible resolved item snapshot. Pairing clients use its context and
        /// resolution payload to settle sessions approved from another browser/device.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        item: Option<AttentionItem>,
    },
    /// Mission projection changed. The payload is serialized by `opensui-missions`;
    /// protocol deliberately keeps it acyclic instead of depending on a higher-layer crate.
    MissionUpdated {
        mission: serde_json::Value,
    },
    /// Quota/routing projection changed. The payload is serialized by `opensui-quota`
    /// or `opensui-router` while this Layer-0 contract remains dependency-free.
    QuotaUpdated {
        quota: serde_json::Value,
    },
    /// A notification dispatch attempt changed state. The payload is already redacted
    /// by the control plane and must never contain secrets or sensitive message bodies.
    NotificationDispatched {
        notification: serde_json::Value,
    },
    /// Pull-request projection changed. The payload is a redacted control-plane DTO;
    /// protocol stays dependency-free like the mission and quota projections.
    ForgePrUpdated {
        pr: serde_json::Value,
    },
    /// Official ACP registry catalog/install state changed. Details are control-plane
    /// metadata only (versions, checksums, counts); no secret-bearing command output is included.
    AcpRegistryUpdated {
        action: String,
        agent_id: Option<String>,
        version: Option<String>,
        details: serde_json::Value,
    },
}
