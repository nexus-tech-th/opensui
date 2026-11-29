use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::prompt::InteractionMode;
use crate::thread::Thread;

/// Hard control-plane hop ceiling for peer and channel wakeups. Reaching this many
/// agent-to-agent hops halts the chain instead of creating an infinite wakeup loop.
pub const MAX_TEAMMATE_HOP_COUNT: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ThreadOrganizeAction {
    Pin,
    Unpin,
    Snooze,
    Unsnooze,
    Settle,
    Unsettle,
    Archive,
    Unarchive,
    MarkUnread,
    MarkRead,
    SetInteractionMode,
}

impl ThreadOrganizeAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pin => "pin",
            Self::Unpin => "unpin",
            Self::Snooze => "snooze",
            Self::Unsnooze => "unsnooze",
            Self::Settle => "settle",
            Self::Unsettle => "unsettle",
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
            Self::MarkUnread => "mark_unread",
            Self::MarkRead => "mark_read",
            Self::SetInteractionMode => "set_interaction_mode",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ThreadOrganizeRequest {
    pub action: ThreadOrganizeAction,
    #[serde(default)]
    pub snoozed_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub interaction_mode: Option<InteractionMode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ThreadSearchHit {
    pub thread: Thread,
    pub snippet: Option<String>,
    pub matched_in: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum SecretRequestStatus {
    Pending,
    Fulfilled,
    Cancelled,
    Expired,
}

impl SecretRequestStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Fulfilled => "FULFILLED",
            Self::Cancelled => "CANCELLED",
            Self::Expired => "EXPIRED",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "FULFILLED" => Self::Fulfilled,
            "CANCELLED" => Self::Cancelled,
            "EXPIRED" => Self::Expired,
            _ => Self::Pending,
        }
    }
}

/// Metadata for an interactive private secret request. `secret_ref` is an opaque vault
/// handle serialized by the control plane; plaintext secret values are never stored here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SecretRequest {
    pub id: String,
    pub thread_id: String,
    pub agent_id: String,
    pub label: String,
    pub reason: String,
    pub status: SecretRequestStatus,
    pub secret_ref: Option<String>,
    pub attention_item_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub lead_agent_id: String,
    pub workspace_path: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ChannelMember {
    pub channel_id: String,
    pub agent_id: String,
    pub role: String,
    pub joined_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ChannelSummary {
    pub channel: Channel,
    pub members: Vec<ChannelMember>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum TeammateMessageStatus {
    Pending,
    Queued,
    Rejected,
    Cancelled,
}

impl TeammateMessageStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Queued => "QUEUED",
            Self::Rejected => "REJECTED",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "QUEUED" => Self::Queued,
            "REJECTED" => Self::Rejected,
            "CANCELLED" => Self::Cancelled,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeammateMessage {
    pub id: String,
    pub channel_id: Option<String>,
    pub from_agent_id: Option<String>,
    pub to_agent_id: Option<String>,
    pub thread_id: Option<String>,
    pub body: String,
    pub reply_to_id: Option<String>,
    pub reply_required: bool,
    pub causation_id: Option<String>,
    pub hop_count: u32,
    pub status: TeammateMessageStatus,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryNote {
    pub id: String,
    pub title: String,
    pub content: String,
    pub category: String,
    pub pinned: bool,
    pub essential: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
