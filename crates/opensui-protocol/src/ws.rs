use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agent::AgentStatus;
use crate::delegation::{AttentionItem, DelegatedTask};
use crate::thread::{ContextWindowSnapshot, ThreadMessage, TurnCheckpoint, WorkState};

/// Real-time events broadcast from `opensui-server` over WebSocket to PWA / Desktop / Mobile UI.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum WsServerEvent {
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
    },
}
