use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OrchestrationEvent {
    pub seq: i64,
    pub thread_id: Option<String>,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum OutboxKind {
    StartTurn,
    WakeParent,
    CreateCheckpoint,
    RunVerify,
    SendNotify,
    RetryRateLimit,
    PlaybookGateReconcile,
    PlaybookAdvance,
    ForgeSubmitReview,
}

impl OutboxKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::StartTurn => "START_TURN",
            Self::WakeParent => "WAKE_PARENT",
            Self::CreateCheckpoint => "CREATE_CHECKPOINT",
            Self::RunVerify => "RUN_VERIFY",
            Self::SendNotify => "SEND_NOTIFY",
            Self::RetryRateLimit => "RETRY_RATE_LIMIT",
            Self::PlaybookGateReconcile => "PLAYBOOK_GATE_RECONCILE",
            Self::PlaybookAdvance => "PLAYBOOK_ADVANCE",
            Self::ForgeSubmitReview => "FORGE_SUBMIT_REVIEW",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "WAKE_PARENT" => Self::WakeParent,
            "CREATE_CHECKPOINT" => Self::CreateCheckpoint,
            "RUN_VERIFY" => Self::RunVerify,
            "SEND_NOTIFY" => Self::SendNotify,
            "RETRY_RATE_LIMIT" => Self::RetryRateLimit,
            "PLAYBOOK_GATE_RECONCILE" => Self::PlaybookGateReconcile,
            "PLAYBOOK_ADVANCE" => Self::PlaybookAdvance,
            "FORGE_SUBMIT_REVIEW" => Self::ForgeSubmitReview,
            _ => Self::StartTurn,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OutboxEffect {
    pub id: String,
    pub kind: OutboxKind,
    pub payload: serde_json::Value,
    pub status: String,
    pub attempts: u32,
    pub run_after: DateTime<Utc>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
