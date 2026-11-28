//! Shared router contracts.

use chrono::{DateTime, Utc};
use opensui_quota::{ProviderAccount, QuotaSnapshot};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriorityClass {
    InteractiveUser,
    MissionCritical,
    MissionNormal,
    BackgroundRoutine,
    DeferrableBulk,
}

impl PriorityClass {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::InteractiveUser => "INTERACTIVE_USER",
            Self::MissionCritical => "MISSION_CRITICAL",
            Self::MissionNormal => "MISSION_NORMAL",
            Self::BackgroundRoutine => "BACKGROUND_ROUTINE",
            Self::DeferrableBulk => "DEFERRABLE_BULK",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "INTERACTIVE_USER" => Self::InteractiveUser,
            "MISSION_CRITICAL" => Self::MissionCritical,
            "BACKGROUND_ROUTINE" => Self::BackgroundRoutine,
            "DEFERRABLE_BULK" => Self::DeferrableBulk,
            _ => Self::MissionNormal,
        }
    }

    pub fn is_interactive(self) -> bool {
        matches!(self, Self::InteractiveUser)
    }

    pub fn may_use_reserve_by_default(self) -> bool {
        matches!(self, Self::InteractiveUser | Self::MissionCritical)
    }

    pub fn is_background(self) -> bool {
        matches!(self, Self::BackgroundRoutine | Self::DeferrableBulk)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRole {
    Research,
    Implementation,
    Repair,
    AdversarialReview,
    VerificationAnalysis,
    RoutineSweep,
    Architecture,
    BulkParityBatch,
}

impl TaskRole {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Research => "RESEARCH",
            Self::Implementation => "IMPLEMENTATION",
            Self::Repair => "REPAIR",
            Self::AdversarialReview => "ADVERSARIAL_REVIEW",
            Self::VerificationAnalysis => "VERIFICATION_ANALYSIS",
            Self::RoutineSweep => "ROUTINE_SWEEP",
            Self::Architecture => "ARCHITECTURE",
            Self::BulkParityBatch => "BULK_PARITY_BATCH",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "RESEARCH" => Self::Research,
            "IMPLEMENTATION" => Self::Implementation,
            "REPAIR" => Self::Repair,
            "ADVERSARIAL_REVIEW" => Self::AdversarialReview,
            "VERIFICATION_ANALYSIS" => Self::VerificationAnalysis,
            "ROUTINE_SWEEP" => Self::RoutineSweep,
            "ARCHITECTURE" => Self::Architecture,
            "BULK_PARITY_BATCH" => Self::BulkParityBatch,
            _ => Self::Implementation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardState {
    Normal,
    Warn,
    Throttle,
    HardStop,
    ReserveOnly,
    Exhausted,
    MissingEvidence,
}

impl GuardState {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Warn => "WARN",
            Self::Throttle => "THROTTLE",
            Self::HardStop => "HARD_STOP",
            Self::ReserveOnly => "RESERVE_ONLY",
            Self::Exhausted => "EXHAUSTED",
            Self::MissingEvidence => "MISSING_EVIDENCE",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "WARN" => Self::Warn,
            "THROTTLE" => Self::Throttle,
            "HARD_STOP" => Self::HardStop,
            "RESERVE_ONLY" => Self::ReserveOnly,
            "EXHAUSTED" => Self::Exhausted,
            "MISSING_EVIDENCE" => Self::MissingEvidence,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuardDecision {
    pub state: GuardState,
    pub admit: bool,
    pub window_id: Option<String>,
    pub used_percent: Option<f64>,
    pub effective_ceiling_percent: f64,
    pub uses_interactive_reserve: bool,
    pub evidence: Option<opensui_quota::ProbeEvidence>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteCandidate {
    pub provider: String,
    pub account: ProviderAccount,
    pub model: String,
    /// Task/model fit normalized to 0..1 by the model catalog or operator policy.
    pub quality_fit: f64,
    #[serde(default)]
    pub expected_cost_usd: Option<f64>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// Warm prompt/session affinity normalized to 0..1.
    pub cache_affinity: f64,
    /// Recent success/probe health normalized to 0..1.
    pub reliability: f64,
    #[serde(default)]
    pub quota: Option<QuotaSnapshot>,
    #[serde(default = "default_true")]
    pub installed: bool,
    #[serde(default = "default_true")]
    pub authenticated: bool,
    #[serde(default = "default_true")]
    pub permission_allowed: bool,
    #[serde(default = "default_true")]
    pub supports_required_capabilities: bool,
    #[serde(default)]
    pub known_failure_cooldown: bool,
    #[serde(default)]
    pub manual_retry_allowed: bool,
    /// Models in the same account may share one quota pool; this key makes that explicit.
    #[serde(default)]
    pub shared_quota_group: Option<String>,
}

fn default_true() -> bool {
    true
}

impl RouteCandidate {
    pub fn identity(&self) -> String {
        format!("{}:{}/{}", self.provider, self.account.id, self.model)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteRequest {
    pub priority_class: PriorityClass,
    pub task_role: TaskRole,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub delegated_task_id: Option<String>,
    #[serde(default)]
    pub mission_id: Option<String>,
    #[serde(default)]
    pub parity_item_id: Option<String>,
    #[serde(default)]
    pub ticket_id: Option<String>,
    /// Provider/model that produced the implementation under adversarial review.
    #[serde(default)]
    pub implementation_provider: Option<String>,
    #[serde(default)]
    pub implementation_model: Option<String>,
    #[serde(default)]
    pub implementation_account_id: Option<String>,
    /// True when continuing existing work rather than starting a clean prompt.
    pub continuation: bool,
    #[serde(default)]
    pub mission_critical_may_use_reserve: bool,
}

impl Default for RouteRequest {
    fn default() -> Self {
        Self {
            priority_class: PriorityClass::MissionNormal,
            task_role: TaskRole::Implementation,
            agent_id: None,
            thread_id: None,
            delegated_task_id: None,
            mission_id: None,
            parity_item_id: None,
            ticket_id: None,
            implementation_provider: None,
            implementation_model: None,
            implementation_account_id: None,
            continuation: false,
            mission_critical_may_use_reserve: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub quality_fit: f64,
    pub quota_headroom: f64,
    pub reserve_pressure: f64,
    pub expected_cost: f64,
    pub latency: f64,
    pub cache_affinity: f64,
    pub reliability: f64,
    pub penalties: f64,
    pub total: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateEvaluation {
    pub candidate_identity: String,
    pub provider: String,
    pub provider_account_id: String,
    pub model: String,
    pub admitted: bool,
    pub reject_reasons: Vec<String>,
    pub guard: GuardDecision,
    #[serde(default)]
    pub score: Option<ScoreBreakdown>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteExplanation {
    pub policy_id: String,
    pub scoring_weights: ScoringWeights,
    pub candidates: Vec<CandidateEvaluation>,
    pub selected_candidate: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScoringWeights {
    pub quality_fit: f64,
    pub quota_headroom: f64,
    pub reserve_pressure: f64,
    pub expected_cost: f64,
    pub latency: f64,
    pub cache_affinity: f64,
    pub reliability: f64,
}

impl Default for ScoringWeights {
    fn default() -> Self {
        Self {
            quality_fit: 0.30,
            quota_headroom: 0.20,
            reserve_pressure: 0.15,
            expected_cost: 0.12,
            latency: 0.10,
            cache_affinity: 0.08,
            reliability: 0.05,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupTarget {
    pub provider: String,
    pub provider_account_id: String,
    pub model: String,
    pub score: f64,
}

/// Admission result for one orchestrated turn. `Allow` means the preferred
/// candidate was selected; `Failover` means a healthy backup was selected after
/// quota, reserve, health, permission, or capability filtering; `DeferUntilReset`
/// means no healthy candidate may run without violating the human reserve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdmitDecision {
    Allow(RouteDecision),
    Failover(RouteDecision),
    DeferUntilReset(DateTime<Utc>),
}

impl AdmitDecision {
    pub fn decision(&self) -> Option<&RouteDecision> {
        match self {
            Self::Allow(decision) | Self::Failover(decision) => Some(decision),
            Self::DeferUntilReset(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteDecision {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub priority_class: PriorityClass,
    pub task_role: TaskRole,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub delegated_task_id: Option<String>,
    #[serde(default)]
    pub mission_id: Option<String>,
    #[serde(default)]
    pub parity_item_id: Option<String>,
    #[serde(default)]
    pub ticket_id: Option<String>,
    pub chosen_provider: String,
    pub chosen_provider_account_id: String,
    pub chosen_model: String,
    pub backup_chain: Vec<BackupTarget>,
    pub guard_state: GuardState,
    pub score: f64,
    pub explanation: RouteExplanation,
    pub created_by: String,
}
