use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::droplet::SuiDropletConfig;

/// All 15 canonical Agent states driving both the Rust Engine and 3D Sui Droplet animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum AgentStatus {
    Idle,
    RoutineChecking,
    Planning,
    Coding,
    WaitingForChildren,
    Verifying,
    SelfHealing,
    Compacting,
    HumanTakeover,
    FailoverSwitching,
    RateLimitWaiting,
    WaitingTeammate,
    NeedsReview,
    NeedsYou,
    Paused,
}

impl AgentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::RoutineChecking => "ROUTINE_CHECKING",
            Self::Planning => "PLANNING",
            Self::Coding => "CODING",
            Self::WaitingForChildren => "WAITING_FOR_CHILDREN",
            Self::Verifying => "VERIFYING",
            Self::SelfHealing => "SELF_HEALING",
            Self::Compacting => "COMPACTING",
            Self::HumanTakeover => "HUMAN_TAKEOVER",
            Self::FailoverSwitching => "FAILOVER_SWITCHING",
            Self::RateLimitWaiting => "RATE_LIMIT_WAITING",
            Self::WaitingTeammate => "WAITING_TEAMMATE",
            Self::NeedsReview => "NEEDS_REVIEW",
            Self::NeedsYou => "NEEDS_YOU",
            Self::Paused => "PAUSED",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "ROUTINE_CHECKING" => Self::RoutineChecking,
            "PLANNING" => Self::Planning,
            "CODING" => Self::Coding,
            "WAITING_FOR_CHILDREN" => Self::WaitingForChildren,
            "VERIFYING" => Self::Verifying,
            "SELF_HEALING" => Self::SelfHealing,
            "COMPACTING" => Self::Compacting,
            "HUMAN_TAKEOVER" => Self::HumanTakeover,
            "FAILOVER_SWITCHING" => Self::FailoverSwitching,
            "RATE_LIMIT_WAITING" => Self::RateLimitWaiting,
            "WAITING_TEAMMATE" => Self::WaitingTeammate,
            "NEEDS_REVIEW" => Self::NeedsReview,
            "NEEDS_YOU" => Self::NeedsYou,
            "PAUSED" => Self::Paused,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum ExecutionRole {
    Orchestrator,
    Specialist,
}

impl ExecutionRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Orchestrator => "ORCHESTRATOR",
            Self::Specialist => "SPECIALIST",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "SPECIALIST" => Self::Specialist,
            _ => Self::Orchestrator,
        }
    }
}

/// Ordered access policy used for strict parent->child permission ceiling checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum AccessPolicy {
    WorkspaceOnly = 0,
    AskFirst = 1,
    AutonomousPr = 2,
    FullAutoMerge = 3,
}

impl AccessPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WorkspaceOnly => "WORKSPACE_ONLY",
            Self::AskFirst => "ASK_FIRST",
            Self::AutonomousPr => "AUTONOMOUS_PR",
            Self::FullAutoMerge => "FULL_AUTO_MERGE",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "ASK_FIRST" => Self::AskFirst,
            "AUTONOMOUS_PR" => Self::AutonomousPr,
            "FULL_AUTO_MERGE" => Self::FullAutoMerge,
            // Fail closed: unknown legacy/corrupt values must never widen permissions.
            _ => Self::WorkspaceOnly,
        }
    }

    /// Returns true if `requested` does not exceed `self` (the parent ceiling).
    pub fn permits(&self, requested: AccessPolicy) -> bool {
        requested <= *self
    }

    /// Returns the narrower (more restrictive) of two access policies.
    pub fn stricter(self, other: AccessPolicy) -> AccessPolicy {
        self.min(other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum BusyMessageMode {
    Queue,
    Steer,
}

impl BusyMessageMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queue => "QUEUE",
            Self::Steer => "STEER",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "STEER" => Self::Steer,
            _ => Self::Queue,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTarget {
    pub provider: String,
    pub model: String,
    #[serde(default = "default_effort")]
    pub reasoning_effort: String,
}

fn default_effort() -> String {
    "high".to_string()
}

/// Strategy controlling how proactively an agent delegates work to Full-Session Child Workers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum DelegationStrategy {
    /// Thin Orchestrator: delegate code exploration, multi-file edits, builds/tests,
    /// reviews, and experiments to Full-Session Child Workers by default so parent
    /// context stays clean.
    #[default]
    DelegateFirst,
    /// Handle small/tightly coupled edits directly; delegate parallel, cross-provider,
    /// or large tasks.
    Balanced,
    /// Prefer handling tasks directly unless explicitly asked to delegate.
    Direct,
}

impl DelegationStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DelegateFirst => "DELEGATE_FIRST",
            Self::Balanced => "BALANCED",
            Self::Direct => "DIRECT",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "BALANCED" => Self::Balanced,
            "DIRECT" => Self::Direct,
            _ => Self::DelegateFirst,
        }
    }
}

pub const DEFAULT_MAX_CHILD_SUMMARY_CHARS: usize = 1_200;
pub const MIN_MAX_CHILD_SUMMARY_CHARS: usize = 256;
pub const MAX_MAX_CHILD_SUMMARY_CHARS: usize = 16_384;

fn default_max_child_summary_chars() -> usize {
    DEFAULT_MAX_CHILD_SUMMARY_CHARS
}

pub fn clamp_max_child_summary_chars(value: usize) -> usize {
    value.clamp(MIN_MAX_CHILD_SUMMARY_CHARS, MAX_MAX_CHILD_SUMMARY_CHARS)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DelegationPolicy {
    pub max_concurrent_children: u32,
    pub allowed_providers: Vec<String>,
    pub permission_ceiling: AccessPolicy,
    pub enforce_cross_provider_review: bool,
    #[serde(default)]
    pub strategy: DelegationStrategy,
    #[serde(default = "default_max_child_summary_chars")]
    pub max_child_summary_chars: usize,
}

impl DelegationPolicy {
    /// Returns `max_child_summary_chars` clamped to `256..=16_384`.
    pub fn clamped_max_child_summary_chars(&self) -> usize {
        clamp_max_child_summary_chars(self.max_child_summary_chars)
    }
}

impl Default for DelegationPolicy {
    fn default() -> Self {
        Self {
            max_concurrent_children: 4,
            allowed_providers: vec![
                "claude-code".to_string(),
                "codex".to_string(),
                "gemini".to_string(),
                "opencode".to_string(),
                "mock".to_string(),
            ],
            permission_ceiling: AccessPolicy::AutonomousPr,
            enforce_cross_provider_review: true,
            strategy: DelegationStrategy::default(),
            max_child_summary_chars: DEFAULT_MAX_CHILD_SUMMARY_CHARS,
        }
    }
}

/// Persistent AI Teammate ("น้องหยดน้ำ") stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub role_title: String,
    pub execution_role: ExecutionRole,
    pub workspace_path: String,
    pub standing_instructions: String,
    pub status: AgentStatus,
    pub droplet_config: SuiDropletConfig,
    pub primary_provider: String,
    #[serde(default)]
    pub primary_provider_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
    pub primary_model: String,
    pub reasoning_effort: String,
    pub backup_models: Vec<ModelTarget>,
    pub delegation_policy: DelegationPolicy,
    pub access_policy: AccessPolicy,
    pub busy_message_mode: BusyMessageMode,
    pub handoff_token_cap: u32,
    pub auto_compact_threshold_pct: u8,
    pub hidden_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateAgentRequest {
    pub name: String,
    pub role_title: String,
    #[serde(default = "default_exec_role")]
    pub execution_role: ExecutionRole,
    pub workspace_path: String,
    #[serde(default)]
    pub standing_instructions: String,
    #[serde(default)]
    pub droplet_config: SuiDropletConfig,
    pub primary_provider: String,
    #[serde(default)]
    pub primary_provider_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
    pub primary_model: String,
    #[serde(default = "default_effort")]
    pub reasoning_effort: String,
    #[serde(default)]
    pub backup_models: Vec<ModelTarget>,
    #[serde(default)]
    pub delegation_policy: DelegationPolicy,
    #[serde(default = "default_access_policy")]
    pub access_policy: AccessPolicy,
    #[serde(default = "default_busy_mode")]
    pub busy_message_mode: BusyMessageMode,
    #[serde(default = "default_handoff_cap")]
    pub handoff_token_cap: u32,
    #[serde(default = "default_compact_pct")]
    pub auto_compact_threshold_pct: u8,
}

/// Full operator patch for durable agent execution and behavior settings.
/// `primary_provider_instance_id` uses double-option semantics: absent means
/// unchanged, JSON `null` clears the override, and a string pins the instance.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateAgentRequest {
    pub name: Option<String>,
    pub role_title: Option<String>,
    pub workspace_path: Option<String>,
    pub standing_instructions: Option<String>,
    pub primary_provider: Option<String>,
    #[serde(default, with = "crate::providers::double_option_string")]
    #[ts(type = "string | null")]
    #[ts(optional)]
    pub primary_provider_instance_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
    pub primary_model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub backup_models: Option<Vec<ModelTarget>>,
    pub delegation_policy: Option<DelegationPolicy>,
    pub access_policy: Option<AccessPolicy>,
    pub busy_message_mode: Option<BusyMessageMode>,
    pub droplet_config: Option<SuiDropletConfig>,
    pub handoff_token_cap: Option<u32>,
    pub auto_compact_threshold_pct: Option<u8>,
}

fn default_exec_role() -> ExecutionRole {
    ExecutionRole::Orchestrator
}
fn default_access_policy() -> AccessPolicy {
    AccessPolicy::AskFirst
}
fn default_busy_mode() -> BusyMessageMode {
    BusyMessageMode::Queue
}
fn default_handoff_cap() -> u32 {
    16_000
}
fn default_compact_pct() -> u8 {
    75
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_policy_defaults_to_delegate_first_and_1200_chars() {
        let policy = DelegationPolicy::default();
        assert_eq!(policy.strategy, DelegationStrategy::DelegateFirst);
        assert_eq!(policy.max_child_summary_chars, 1_200);
        assert_eq!(policy.clamped_max_child_summary_chars(), 1_200);
    }

    #[test]
    fn delegation_strategy_round_trips_and_defaults_unknown_values() {
        assert_eq!(DelegationStrategy::DelegateFirst.as_str(), "DELEGATE_FIRST");
        assert_eq!(DelegationStrategy::Balanced.as_str(), "BALANCED");
        assert_eq!(DelegationStrategy::Direct.as_str(), "DIRECT");
        assert_eq!(
            DelegationStrategy::from_db("BALANCED"),
            DelegationStrategy::Balanced
        );
        assert_eq!(
            DelegationStrategy::from_db("DIRECT"),
            DelegationStrategy::Direct
        );
        assert_eq!(
            DelegationStrategy::from_db("UNKNOWN_LEGACY"),
            DelegationStrategy::DelegateFirst
        );

        let serialized = serde_json::to_string(&DelegationStrategy::DelegateFirst).unwrap();
        assert_eq!(serialized, "\"DELEGATE_FIRST\"");
        let parsed: DelegationStrategy = serde_json::from_str("\"BALANCED\"").unwrap();
        assert_eq!(parsed, DelegationStrategy::Balanced);
    }

    #[test]
    fn legacy_delegation_policy_json_defaults_new_fields_and_preserves_existing() {
        let legacy = r#"{
            "max_concurrent_children": 2,
            "allowed_providers": ["codex"],
            "permission_ceiling": "WORKSPACE_ONLY",
            "enforce_cross_provider_review": false
        }"#;
        let parsed: DelegationPolicy = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.max_concurrent_children, 2);
        assert_eq!(parsed.allowed_providers, vec!["codex"]);
        assert_eq!(parsed.permission_ceiling, AccessPolicy::WorkspaceOnly);
        assert!(!parsed.enforce_cross_provider_review);
        assert_eq!(parsed.strategy, DelegationStrategy::DelegateFirst);
        assert_eq!(parsed.max_child_summary_chars, 1_200);
    }

    #[test]
    fn max_child_summary_chars_clamps_defensively() {
        let mut policy = DelegationPolicy {
            max_child_summary_chars: 0,
            ..DelegationPolicy::default()
        };
        assert_eq!(policy.clamped_max_child_summary_chars(), 256);
        policy.max_child_summary_chars = 100;
        assert_eq!(policy.clamped_max_child_summary_chars(), 256);
        policy.max_child_summary_chars = 1_200;
        assert_eq!(policy.clamped_max_child_summary_chars(), 1_200);
        policy.max_child_summary_chars = 999_999;
        assert_eq!(policy.clamped_max_child_summary_chars(), 16_384);
    }
}
