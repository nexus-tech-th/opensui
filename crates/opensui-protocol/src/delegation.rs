use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agent::{AccessPolicy, ModelTarget};
use crate::thread::WorkState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DelegationRole {
    Implementation,
    Research,
    Review,
    Design,
    Test,
    General,
}

impl DelegationRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Implementation => "implementation",
            Self::Research => "research",
            Self::Review => "review",
            Self::Design => "design",
            Self::Test => "test",
            Self::General => "general",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "implementation" => Self::Implementation,
            "research" => Self::Research,
            "review" => Self::Review,
            "design" => Self::Design,
            "test" => Self::Test,
            _ => Self::General,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum IsolationMode {
    Shared,
    Worktree,
}

impl IsolationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Worktree => "worktree",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "worktree" => Self::Worktree,
            _ => Self::Shared,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DelegationMode {
    #[default]
    Async,
    Wait,
}

/// Request payload for `opensui-mcp::delegate_task`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DelegateTaskRequest {
    pub client_request_id: Option<String>,
    pub title: String,
    /// Clean task brief with ZERO parent chat bloat.
    pub task: String,
    #[serde(default = "default_role")]
    pub role: DelegationRole,
    pub target: Option<ModelTarget>,
    #[serde(default = "default_isolation")]
    pub isolation: IsolationMode,
    pub base_ref: Option<String>,
    #[serde(default)]
    pub target_paths: Vec<String>,
    pub verify_command: Option<String>,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    pub requested_access_policy: Option<AccessPolicy>,
    pub output_schema: Option<serde_json::Value>,
    #[serde(default)]
    pub mode: DelegationMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_repo_path: Option<String>,
}

fn default_role() -> DelegationRole {
    DelegationRole::General
}
fn default_isolation() -> IsolationMode {
    IsolationMode::Shared
}
fn default_max_retries() -> u32 {
    3
}

/// Durable full-session delegated task record (T3 Code Orchestrator V2 style).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DelegatedTask {
    pub id: String,
    pub client_request_id: Option<String>,
    pub parent_thread_id: String,
    pub child_thread_id: String,
    pub role: DelegationRole,
    pub title: String,
    pub task_prompt: String,
    /// Concrete provider/model selected for the child turn (contract A12).
    pub provider: String,
    pub model: String,
    pub isolation: IsolationMode,
    pub target_paths: Vec<String>,
    pub verify_command: Option<String>,
    pub max_retries: u32,
    pub retry_count: u32,
    pub output_schema: Option<serde_json::Value>,
    pub work_state: WorkState,
    pub summary: Option<String>,
    pub output_json: Option<serde_json::Value>,
    pub delivered_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_link_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum AttentionKind {
    DiffApproval,
    ArchitectureQuestion,
    SecretRequest,
    BuildBlocker,
    CommandApproval,
    DevicePairing,
    PlaybookGate,
}

impl AttentionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DiffApproval => "DIFF_APPROVAL",
            Self::ArchitectureQuestion => "ARCHITECTURE_QUESTION",
            Self::SecretRequest => "SECRET_REQUEST",
            Self::BuildBlocker => "BUILD_BLOCKER",
            Self::CommandApproval => "COMMAND_APPROVAL",
            Self::DevicePairing => "DEVICE_PAIRING",
            Self::PlaybookGate => "PLAYBOOK_GATE",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "DIFF_APPROVAL" => Self::DiffApproval,
            "ARCHITECTURE_QUESTION" => Self::ArchitectureQuestion,
            "SECRET_REQUEST" => Self::SecretRequest,
            "COMMAND_APPROVAL" => Self::CommandApproval,
            "DEVICE_PAIRING" => Self::DevicePairing,
            "PLAYBOOK_GATE" => Self::PlaybookGate,
            _ => Self::BuildBlocker,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttentionItem {
    pub id: String,
    pub agent_id: String,
    pub thread_id: Option<String>,
    pub delegated_task_id: Option<String>,
    pub kind: AttentionKind,
    pub title: String,
    pub summary: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub context: Option<serde_json::Value>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolution_payload: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

/// Return the canonical human decision for a device-pairing attention item.
/// The control plane deliberately accepts exactly one decision field: `choice`.
/// Legacy `approved`, `option`, mixed payloads, and unrelated extra fields are not decisions.
pub fn canonical_device_pairing_choice(payload: &serde_json::Value) -> Option<&str> {
    let object = payload.as_object()?;
    if object.len() != 1 {
        return None;
    }
    match object.get("choice")?.as_str()? {
        choice @ ("Approve pairing" | "Reject pairing") => Some(choice),
        _ => None,
    }
}

/// Shared approval predicate used by the HTTP guard, pairing waiter, and cleanup paths.
pub fn device_pairing_resolution_is_approved(item: &AttentionItem) -> bool {
    item.resolution_payload
        .as_ref()
        .and_then(canonical_device_pairing_choice)
        == Some("Approve pairing")
}
