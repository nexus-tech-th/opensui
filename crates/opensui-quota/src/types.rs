//! Canonical quota telemetry contracts shared by probes, persistence, and routing.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    Session,
    Weekly,
    Monthly,
    Daily,
    BillingPeriod,
    Other,
}

impl QuotaWindowKind {
    pub fn from_duration_mins(mins: Option<u32>) -> Self {
        match mins {
            Some(0..=360) => Self::Session,
            Some(1_320..=1_560) => Self::Daily,
            Some(9_600..=10_500) => Self::Weekly,
            Some(40_000..=45_000) => Self::Monthly,
            Some(_) => Self::Other,
            None => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaUnit {
    PercentOnly,
    Requests,
    Tokens,
    Credits,
    Usd,
    GpuSeconds,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub id: String,
    pub kind: QuotaWindowKind,
    pub label: String,
    pub used_percent: f64,
    #[serde(default)]
    pub resets_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub window_duration_mins: Option<u32>,
    #[serde(default)]
    pub model_ids: Option<Vec<String>>,
    #[serde(default)]
    pub provider_ids: Option<Vec<String>>,
    pub unit: QuotaUnit,
    #[serde(default)]
    pub used_amount: Option<f64>,
    #[serde(default)]
    pub limit_amount: Option<f64>,
}

impl QuotaWindow {
    pub fn remaining_percent(&self) -> f64 {
        (100.0 - self.used_percent).clamp(0.0, 100.0)
    }

    pub fn is_exhausted(&self) -> bool {
        self.used_percent >= 100.0
    }
}

/// Normalize a model/display name into the stable suffix used by Claude-style
/// model-scoped weekly quota windows.
pub fn quota_scope_token(name: &str) -> String {
    name.to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

/// Claude-style `seven_day_<scope>` windows constrain only matching models;
/// unscoped windows apply account-wide and unknown models are not blocked.
pub fn quota_window_limits_model(window: &QuotaWindow, model: &str) -> bool {
    if !window.id.starts_with("seven_day_") {
        return true;
    }
    let suffix = window.id.trim_start_matches("seven_day_");
    quota_scope_token(model).contains(suffix)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeEvidence {
    NativeExact,
    StreamedEvent,
    OAuthEndpoint,
    TranscriptScan,
    /// Token/rate-limit evidence derived from local provider transcript files.
    /// This is intentionally distinct from a provider-exact control-plane response:
    /// it is useful live evidence, but carries scan staleness/dedupe diagnostics.
    TranscriptDerived,
    HttpExternal,
    InferredFromError,
    StaticDocumented,
    Unavailable,
}

/// Compatibility alias used by control-plane callers that describe probe provenance
/// as evidence kind rather than evidence source.
pub type EvidenceKind = ProbeEvidence;

impl ProbeEvidence {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::NativeExact => "NATIVE_EXACT",
            Self::StreamedEvent => "STREAMED_EVENT",
            Self::OAuthEndpoint => "OAUTH_ENDPOINT",
            Self::TranscriptScan => "TRANSCRIPT_SCAN",
            Self::TranscriptDerived => "TRANSCRIPT_DERIVED",
            Self::HttpExternal => "HTTP_EXTERNAL",
            Self::InferredFromError => "INFERRED_FROM_ERROR",
            Self::StaticDocumented => "STATIC_DOCUMENTED",
            Self::Unavailable => "UNAVAILABLE",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "NATIVE_EXACT" => Self::NativeExact,
            "STREAMED_EVENT" => Self::StreamedEvent,
            "OAUTH_ENDPOINT" => Self::OAuthEndpoint,
            "TRANSCRIPT_SCAN" => Self::TranscriptScan,
            "TRANSCRIPT_DERIVED" => Self::TranscriptDerived,
            "HTTP_EXTERNAL" => Self::HttpExternal,
            "INFERRED_FROM_ERROR" => Self::InferredFromError,
            "STATIC_DOCUMENTED" => Self::StaticDocumented,
            _ => Self::Unavailable,
        }
    }

    pub fn is_live_enough_for_hard_stop(self) -> bool {
        !matches!(self, Self::StaticDocumented | Self::Unavailable)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResetCreditOption {
    pub id: String,
    pub label: String,
    pub count: u32,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResetCredits {
    pub available_count: u32,
    #[serde(default)]
    pub next_expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub next_credit_id: Option<String>,
    #[serde(default)]
    pub options: Vec<ResetCreditOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaUnavailable {
    pub reason: String,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub provider_account_id: String,
    pub checked_at: DateTime<Utc>,
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub reset_credits: Option<ResetCredits>,
    pub zero_spend_cap: bool,
    pub evidence: ProbeEvidence,
    #[serde(default)]
    pub staleness_seconds: u64,
    #[serde(default)]
    pub unavailable: Option<QuotaUnavailable>,
    #[serde(default)]
    pub raw_hash: Option<String>,
}

impl QuotaSnapshot {
    /// Routing and dispatch use the same five-minute quota evidence window.
    pub fn is_stale(&self) -> bool {
        self.staleness_seconds > 300
    }

    pub fn worst_window(&self) -> Option<&QuotaWindow> {
        self.windows.iter().max_by(|a, b| {
            a.used_percent
                .partial_cmp(&b.used_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    pub fn worst_remaining_percent(&self) -> Option<f64> {
        self.worst_window().map(QuotaWindow::remaining_percent)
    }

    pub fn next_reset_at(&self) -> Option<DateTime<Utc>> {
        self.windows.iter().filter_map(|w| w.resets_at).min()
    }

    pub fn latest_exhausted_reset_at(&self) -> Option<DateTime<Utc>> {
        latest_exhausted_reset_at(&self.windows)
    }
}

pub fn latest_exhausted_reset_at(windows: &[QuotaWindow]) -> Option<DateTime<Utc>> {
    windows
        .iter()
        .filter(|window| window.is_exhausted())
        .filter_map(|window| window.resets_at)
        .max()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    SubscriptionOAuth,
    ApiKey,
    ManagedHub,
    LocalServer,
    LocalModel,
}

impl AuthKind {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::SubscriptionOAuth => "SUBSCRIPTION_OAUTH",
            Self::ApiKey => "API_KEY",
            Self::ManagedHub => "MANAGED_HUB",
            Self::LocalServer => "LOCAL_SERVER",
            Self::LocalModel => "LOCAL_MODEL",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "SUBSCRIPTION_OAUTH" => Self::SubscriptionOAuth,
            "API_KEY" => Self::ApiKey,
            "MANAGED_HUB" => Self::ManagedHub,
            "LOCAL_SERVER" => Self::LocalServer,
            "LOCAL_MODEL" => Self::LocalModel,
            _ => Self::SubscriptionOAuth,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolStrategy {
    FillFirst,
    Spread,
    LeastLoaded,
    CostOptimized,
    ManualPinned,
}

impl PoolStrategy {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::FillFirst => "FILL_FIRST",
            Self::Spread => "SPREAD",
            Self::LeastLoaded => "LEAST_LOADED",
            Self::CostOptimized => "COST_OPTIMIZED",
            Self::ManualPinned => "MANUAL_PINNED",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "FILL_FIRST" => Self::FillFirst,
            "SPREAD" => Self::Spread,
            "COST_OPTIMIZED" => Self::CostOptimized,
            "MANUAL_PINNED" => Self::ManualPinned,
            _ => Self::LeastLoaded,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderHealthState {
    Unknown,
    Ok,
    ProbeFailed,
    AuthFailed,
    Cooldown,
}

impl ProviderHealthState {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::Ok => "OK",
            Self::ProbeFailed => "PROBE_FAILED",
            Self::AuthFailed => "AUTH_FAILED",
            Self::Cooldown => "COOLDOWN",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "OK" => Self::Ok,
            "PROBE_FAILED" => Self::ProbeFailed,
            "AUTH_FAILED" => Self::AuthFailed,
            "COOLDOWN" => Self::Cooldown,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderAccount {
    pub id: String,
    pub provider: String,
    pub environment_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    pub auth_kind: AuthKind,
    #[serde(default)]
    pub credential_ref: Option<String>,
    #[serde(default)]
    pub credential_fingerprint: Option<String>,
    pub pool_strategy: PoolStrategy,
    pub interactive_reserve_percent: f64,
    pub enabled: bool,
    pub health_state: ProviderHealthState,
    #[serde(default)]
    pub health_message: Option<String>,
    #[serde(default)]
    pub last_probe_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ProviderAccount {
    pub fn dedupe_identity_key(&self) -> String {
        self.email
            .as_ref()
            .map(|value| format!("email:{}", value.to_ascii_lowercase()))
            .or_else(|| {
                self.workspace_id
                    .as_ref()
                    .map(|value| format!("workspace:{value}"))
            })
            .or_else(|| {
                self.credential_fingerprint
                    .as_ref()
                    .map(|value| format!("credential:{value}"))
            })
            .unwrap_or_else(|| format!("account:{}", self.id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    ProviderReported,
    ModelPriced,
    Unpriced,
}

impl CostSource {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::ProviderReported => "PROVIDER_REPORTED",
            Self::ModelPriced => "MODEL_PRICED",
            Self::Unpriced => "UNPRICED",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "PROVIDER_REPORTED" => Self::ProviderReported,
            "MODEL_PRICED" => Self::ModelPriced,
            _ => Self::Unpriced,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageStatus {
    Complete,
    Partial,
    Unavailable,
}

impl UsageStatus {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Complete => "COMPLETE",
            Self::Partial => "PARTIAL",
            Self::Unavailable => "UNAVAILABLE",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "COMPLETE" => Self::Complete,
            "PARTIAL" => Self::Partial,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageScope {
    MainAgent,
    NativeSubagents,
    Compaction,
    Other,
}

impl UsageScope {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::MainAgent => "MAIN_AGENT",
            Self::NativeSubagents => "NATIVE_SUBAGENTS",
            Self::Compaction => "COMPACTION",
            Self::Other => "OTHER",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "MAIN_AGENT" => Self::MainAgent,
            "NATIVE_SUBAGENTS" => Self::NativeSubagents,
            "COMPACTION" => Self::Compaction,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributionConfidence {
    Exact,
    Reconciled,
    Estimated,
}

impl AttributionConfidence {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Exact => "EXACT",
            Self::Reconciled => "RECONCILED",
            Self::Estimated => "ESTIMATED",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "EXACT" => Self::Exact,
            "RECONCILED" => Self::Reconciled,
            _ => Self::Estimated,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLedgerEntry {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub agent_id: String,
    pub thread_id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub turn_seq: Option<i64>,
    #[serde(default)]
    pub delegated_task_id: Option<String>,
    #[serde(default)]
    pub mission_id: Option<String>,
    #[serde(default)]
    pub parity_item_id: Option<String>,
    #[serde(default)]
    pub ticket_id: Option<String>,
    #[serde(default)]
    pub pr_url: Option<String>,
    pub provider: String,
    #[serde(default)]
    pub provider_account_id: Option<String>,
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    #[serde(default)]
    pub provider_session_id: Option<String>,
    #[serde(default)]
    pub native_session_id: Option<String>,
    pub requested_model: String,
    #[serde(default)]
    pub executed_model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub service_tier: Option<String>,
    pub uncached_input_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub output_tokens: i64,
    /// Reasoning tokens are a subset of output tokens and must never be charged twice.
    pub reasoning_tokens: i64,
    pub cost_usd: f64,
    pub cost_source: CostSource,
    #[serde(default)]
    pub input_cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_read_cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_write_cost_usd: Option<f64>,
    #[serde(default)]
    pub output_cost_usd: Option<f64>,
    pub speed_premium_usd: f64,
    pub cache_savings_usd: f64,
    pub usage_status: UsageStatus,
    pub usage_scope: UsageScope,
    pub attribution_confidence: AttributionConfidence,
    #[serde(default)]
    pub dedupe_key: Option<String>,
    #[serde(default)]
    pub source_event_id: Option<String>,
    #[serde(default)]
    pub metadata: serde_json::Value,
}

impl UsageLedgerEntry {
    pub fn new(
        agent_id: impl Into<String>,
        thread_id: impl Into<String>,
        provider: impl Into<String>,
        requested_model: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            occurred_at: Utc::now(),
            agent_id: agent_id.into(),
            thread_id: thread_id.into(),
            run_id: None,
            turn_seq: None,
            delegated_task_id: None,
            mission_id: None,
            parity_item_id: None,
            ticket_id: None,
            pr_url: None,
            provider: provider.into(),
            provider_account_id: None,
            provider_instance_id: None,
            provider_session_id: None,
            native_session_id: None,
            requested_model: requested_model.into(),
            executed_model: None,
            reasoning_effort: None,
            service_tier: None,
            uncached_input_tokens: 0,
            cached_input_tokens: 0,
            cache_creation_tokens: 0,
            cache_creation_1h_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: 0.0,
            cost_source: CostSource::Unpriced,
            input_cost_usd: None,
            cache_read_cost_usd: None,
            cache_write_cost_usd: None,
            output_cost_usd: None,
            speed_premium_usd: 0.0,
            cache_savings_usd: 0.0,
            usage_status: UsageStatus::Complete,
            usage_scope: UsageScope::MainAgent,
            attribution_confidence: AttributionConfidence::Exact,
            dedupe_key: None,
            source_event_id: None,
            metadata: serde_json::json!({}),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScopeType {
    Global,
    Provider,
    Account,
    Agent,
    Mission,
    Project,
}

impl BudgetScopeType {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Global => "GLOBAL",
            Self::Provider => "PROVIDER",
            Self::Account => "ACCOUNT",
            Self::Agent => "AGENT",
            Self::Mission => "MISSION",
            Self::Project => "PROJECT",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "PROVIDER" => Self::Provider,
            "ACCOUNT" => Self::Account,
            "AGENT" => Self::Agent,
            "MISSION" => Self::Mission,
            "PROJECT" => Self::Project,
            _ => Self::Global,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetCreditRedeemPolicy {
    Never,
    Ask,
    Auto,
}

impl ResetCreditRedeemPolicy {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Never => "NEVER",
            Self::Ask => "ASK",
            Self::Auto => "AUTO",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "NEVER" => Self::Never,
            "AUTO" => Self::Auto,
            _ => Self::Ask,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetPolicy {
    pub id: String,
    pub name: String,
    pub scope_type: BudgetScopeType,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub warn_percent: f64,
    pub throttle_percent: f64,
    pub hard_stop_percent: f64,
    pub interactive_reserve_percent: f64,
    #[serde(default)]
    pub monthly_cost_cap_usd: Option<f64>,
    #[serde(default)]
    pub mission_cost_cap_usd: Option<f64>,
    #[serde(default)]
    pub ticket_cost_cap_usd: Option<f64>,
    pub allow_overage: bool,
    pub allow_reset_credit_redeem: ResetCreditRedeemPolicy,
    pub deferrable_batch_reset_margin_seconds: i64,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: "default".to_string(),
            name: "Default budget policy".to_string(),
            scope_type: BudgetScopeType::Global,
            scope_id: None,
            warn_percent: 70.0,
            throttle_percent: 85.0,
            hard_stop_percent: 95.0,
            interactive_reserve_percent: 20.0,
            monthly_cost_cap_usd: None,
            mission_cost_cap_usd: None,
            ticket_cost_cap_usd: None,
            allow_overage: false,
            allow_reset_credit_redeem: ResetCreditRedeemPolicy::Ask,
            deferrable_batch_reset_margin_seconds: 1_800,
            enabled: true,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaceStatus {
    Ahead,
    On,
    Under,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BurnRateProjection {
    pub window_id: String,
    pub used_percent: f64,
    pub burn_rate_percent_per_minute: f64,
    pub pace_status: PaceStatus,
    pub pace_gap_percent: f64,
    #[serde(default)]
    pub projected_exhaustion_seconds: Option<i64>,
    pub summary: String,
}
