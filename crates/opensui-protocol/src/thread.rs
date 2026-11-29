use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agent::AccessPolicy;
use crate::prompt::InteractionMode;
use crate::security::SandboxTier;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RelationshipToParent {
    Root,
    Subagent,
    Fork,
    Routine,
}

impl RelationshipToParent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Subagent => "subagent",
            Self::Fork => "fork",
            Self::Routine => "routine",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "subagent" => Self::Subagent,
            "fork" => Self::Fork,
            "routine" => Self::Routine,
            _ => Self::Root,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WorkState {
    Idle,
    Working,
    WaitingForChildren,
    ResultAvailable,
    Compacting,
    RateLimitWaiting,
    Paused,
    Failed,
    Cancelled,
}

impl WorkState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::WaitingForChildren => "waiting_for_children",
            Self::ResultAvailable => "result_available",
            Self::Compacting => "compacting",
            Self::RateLimitWaiting => "rate_limit_waiting",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "working" => Self::Working,
            "waiting_for_children" => Self::WaitingForChildren,
            "result_available" => Self::ResultAvailable,
            "compacting" => Self::Compacting,
            "rate_limit_waiting" => Self::RateLimitWaiting,
            "paused" => Self::Paused,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RuntimeInstructionsProfile {
    Orchestrator,
    Worker,
    Routine,
}

impl RuntimeInstructionsProfile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Worker => "worker",
            Self::Routine => "routine",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "orchestrator" => Self::Orchestrator,
            "routine" => Self::Routine,
            // Fail closed: unknown profiles get the least-privileged worker catalog.
            _ => Self::Worker,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MessageRole {
    User,
    Assistant,
    System,
    SubagentResult,
    ToolSummary,
}

impl MessageRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::SubagentResult => "subagent_result",
            Self::ToolSummary => "tool_summary",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "assistant" => Self::Assistant,
            "system" => Self::System,
            "subagent_result" => Self::SubagentResult,
            "tool_summary" => Self::ToolSummary,
            _ => Self::User,
        }
    }
}

/// Strict actor provenance so system/recovery wakes NEVER masquerade as the human user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CreatedBy {
    User,
    Agent,
    System,
    Routine,
    SubagentWakeup,
}

impl CreatedBy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
            Self::Routine => "routine",
            Self::SubagentWakeup => "subagent_wakeup",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "user" => Self::User,
            "agent" => Self::Agent,
            "routine" => Self::Routine,
            "subagent_wakeup" => Self::SubagentWakeup,
            // Fail closed and never fabricate user provenance for unknown values.
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ContextWindowSnapshot {
    pub tokens_used: u64,
    pub tokens_limit: u64,
    pub utilization_pct: u8,
}

/// App-owned durable thread decoupled from disposable provider CLI/ACP sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Thread {
    pub id: String,
    pub agent_id: String,
    pub project_id: Option<String>,
    pub parent_thread_id: Option<String>,
    pub relationship_to_parent: RelationshipToParent,
    pub title: String,
    pub work_state: WorkState,
    pub runtime_instructions_profile: RuntimeInstructionsProfile,
    pub permission_ceiling: AccessPolicy,
    pub sandbox_tier: SandboxTier,
    pub provider: String,
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    pub model: String,
    pub reasoning_effort: String,
    pub provider_session_id: Option<String>,
    pub session_epoch: u32,
    pub repo_path: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub context_tokens_used: u64,
    pub context_tokens_limit: u64,
    /// Kept strictly separate from background wakeups so idle compaction & presence stay accurate.
    pub last_user_activity_at: Option<DateTime<Utc>>,
    pub last_turn_activity_at: Option<DateTime<Utc>>,
    pub last_background_wakeup_at: Option<DateTime<Utc>>,
    pub rate_limit_reset_at: Option<DateTime<Utc>>,
    pub settled_at: Option<DateTime<Utc>>,
    pub pinned: bool,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub archived: bool,
    pub unread_count: u32,
    pub interaction_mode: InteractionMode,
    pub forked_from_thread_id: Option<String>,
    pub forked_from_message_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ThreadMessage {
    pub id: String,
    pub thread_id: String,
    pub seq: i64,
    pub session_epoch: u32,
    pub role: MessageRole,
    pub created_by: CreatedBy,
    pub content: String,
    pub metadata: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TurnCheckpoint {
    pub id: String,
    pub thread_id: String,
    pub turn_seq: i64,
    pub git_checkpoint_ref: Option<String>,
    pub base_sha: Option<String>,
    pub tree_sha: Option<String>,
    pub changed_files: Vec<String>,
    pub diff_stat: serde_json::Value,
    pub unified_diff: Option<String>,
    pub verify_passed: Option<bool>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WorkStepKind {
    FileEdit,
    CommandRun,
    VerifyResult,
    SubagentSummary,
    Decision,
}

impl WorkStepKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FileEdit => "file_edit",
            Self::CommandRun => "command_run",
            Self::VerifyResult => "verify_result",
            Self::SubagentSummary => "subagent_summary",
            Self::Decision => "decision",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "command_run" => Self::CommandRun,
            "verify_result" => Self::VerifyResult,
            "subagent_summary" => Self::SubagentSummary,
            "decision" => Self::Decision,
            _ => Self::FileEdit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkStep {
    pub id: String,
    pub thread_id: String,
    pub seq: i64,
    pub kind: WorkStepKind,
    pub summary: String,
    pub details: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum QueueMode {
    Queue,
    Steer,
    Restart,
}

impl QueueMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queue => "QUEUE",
            Self::Steer => "STEER",
            Self::Restart => "RESTART",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "STEER" => Self::Steer,
            "RESTART" => Self::Restart,
            _ => Self::Queue,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MailboxMessage {
    pub id: String,
    pub thread_id: String,
    pub coalesce_key: Option<String>,
    pub mode: QueueMode,
    pub fresh_context: bool,
    pub created_by: CreatedBy,
    pub payload_text: String,
    pub metadata: serde_json::Value,
    pub status: String,
    pub queue_position: i64,
    pub created_at: DateTime<Utc>,
    pub dispatched_at: Option<DateTime<Utc>>,
}
