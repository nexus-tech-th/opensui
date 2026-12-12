use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Tiered execution sandboxing spectrum (Tier 0 honest local -> Tier 3 MicroVM).
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS,
)]
#[ts(export)]
pub enum SandboxTier {
    #[default]
    Tier0LocalTrusted = 0,
    Tier1OsSandbox = 1,
    Tier2RootlessContainer = 2,
    Tier3MicroVm = 3,
}

impl SandboxTier {
    pub fn from_i64(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::Tier0LocalTrusted),
            1 => Some(Self::Tier1OsSandbox),
            2 => Some(Self::Tier2RootlessContainer),
            3 => Some(Self::Tier3MicroVm),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tier0LocalTrusted => "tier0",
            Self::Tier1OsSandbox => "tier1",
            Self::Tier2RootlessContainer => "tier2",
            Self::Tier3MicroVm => "tier3",
        }
    }

    /// Default execution tier for newly created threads on this host OS.
    /// Linux uses Bubblewrap Tier 1 isolation by default; platforms without
    /// Linux namespaces default honestly to Tier 0 while failing closed if a
    /// higher tier is explicitly requested.
    pub fn default_for_host() -> Self {
        if cfg!(target_os = "linux") {
            Self::Tier1OsSandbox
        } else {
            Self::Tier0LocalTrusted
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum RiskLevel {
    Allow,
    AllowWithAudit,
    RequireApproval,
    RequireTierUpgrade,
    Deny,
}

impl RiskLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowWithAudit => "audit",
            Self::RequireApproval => "approval",
            Self::RequireTierUpgrade => "tier_upgrade",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CommandRiskDecision {
    pub risk_level: RiskLevel,
    pub reasons: Vec<String>,
    pub policy_version: String,
    pub command_redacted: String,
    pub command_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AuditEvent {
    pub seq: i64,
    pub actor_type: String,
    pub actor_id: String,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub thread_id: Option<String>,
    pub agent_id: Option<String>,
    pub environment_id: String,
    pub payload: serde_json::Value,
    pub previous_hash: Option<String>,
    pub event_hash: String,
    pub created_at: DateTime<Utc>,
}
