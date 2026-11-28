use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::QuotaResult;
use crate::types::{ProbeEvidence, ProviderAccount, QuotaSnapshot, QuotaWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeReason {
    Startup,
    Periodic,
    PreRoute,
    PostFailure,
    ResetDue,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaProbeInput {
    pub provider_account: ProviderAccount,
    #[serde(default)]
    pub instance_environment: BTreeMap<String, String>,
    #[serde(default)]
    pub active_model: Option<String>,
    pub probe_reason: ProbeReason,
    /// When true, probes must use local/control-plane data only and must not call upstream APIs.
    pub cheap_local_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaProbeOutput {
    pub snapshot: QuotaSnapshot,
    /// Provider adapters may attach non-secret diagnostic metadata here.
    #[serde(default)]
    pub diagnostics: serde_json::Value,
}

impl QuotaProbeOutput {
    pub fn new(snapshot: QuotaSnapshot) -> Self {
        Self {
            snapshot,
            diagnostics: serde_json::json!({}),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderStreamEvent {
    pub provider: String,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub observed_at: DateTime<Utc>,
}

/// Sparse quota window update. `None` means "not present in this update" and
/// therefore must never erase a previously known field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindowUpdate {
    pub window_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub window_duration_mins: Option<u32>,
    #[serde(default)]
    pub model_ids: Option<Vec<String>>,
    #[serde(default)]
    pub provider_ids: Option<Vec<String>>,
    #[serde(default)]
    pub used_amount: Option<f64>,
    #[serde(default)]
    pub limit_amount: Option<f64>,
    #[serde(default)]
    pub evidence: Option<ProbeEvidence>,
    #[serde(default)]
    pub exhausted: Option<bool>,
}

impl QuotaWindowUpdate {
    pub fn for_window(window_id: impl Into<String>) -> Self {
        Self {
            window_id: window_id.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    UsageLimit,
    RateLimit,
    Billing,
    Authentication,
    ProviderUnavailable,
    Network,
    Timeout,
    EmptyAnswer,
    ModelNotFound,
    InvalidRequest,
    ProviderInternalError,
    Unknown,
}

impl FailureClass {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::UsageLimit => "USAGE_LIMIT",
            Self::RateLimit => "RATE_LIMIT",
            Self::Billing => "BILLING",
            Self::Authentication => "AUTHENTICATION",
            Self::ProviderUnavailable => "PROVIDER_UNAVAILABLE",
            Self::Network => "NETWORK",
            Self::Timeout => "TIMEOUT",
            Self::EmptyAnswer => "EMPTY_ANSWER",
            Self::ModelNotFound => "MODEL_NOT_FOUND",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::ProviderInternalError => "PROVIDER_INTERNAL_ERROR",
            Self::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderFailure {
    pub provider: String,
    #[serde(default)]
    pub provider_account_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailureClassification {
    pub class: FailureClass,
    #[serde(default)]
    pub reset_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub retry_after_seconds: Option<u64>,
    pub confidence: ProbeEvidence,
    #[serde(default)]
    pub shared_quota_pool_hint: bool,
}

impl FailureClassification {
    pub fn unknown() -> Self {
        Self {
            class: FailureClass::Unknown,
            reset_at: None,
            retry_after_seconds: None,
            confidence: ProbeEvidence::Unavailable,
            shared_quota_pool_hint: false,
        }
    }
}

#[async_trait]
pub trait ProviderQuotaProbe: Send + Sync {
    fn kind(&self) -> &'static str;

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput>;

    fn parse_stream_event(&self, _event: &ProviderStreamEvent) -> Option<QuotaWindowUpdate> {
        None
    }

    fn classify_failure(&self, _failure: &ProviderFailure) -> FailureClassification {
        FailureClassification::unknown()
    }
}

/// Applies a sparse update while preserving every field absent from that update.
pub fn apply_window_update(window: &mut QuotaWindow, update: &QuotaWindowUpdate) {
    if let Some(label) = &update.label {
        window.label = label.clone();
    }
    if let Some(used_percent) = update.used_percent {
        window.used_percent = used_percent.clamp(0.0, 100.0);
    }
    if let Some(resets_at) = update.resets_at {
        window.resets_at = Some(resets_at);
    }
    if let Some(window_duration_mins) = update.window_duration_mins {
        window.window_duration_mins = Some(window_duration_mins);
    }
    if let Some(model_ids) = &update.model_ids {
        window.model_ids = Some(model_ids.clone());
    }
    if let Some(provider_ids) = &update.provider_ids {
        window.provider_ids = Some(provider_ids.clone());
    }
    if let Some(used_amount) = update.used_amount {
        window.used_amount = Some(used_amount);
    }
    if let Some(limit_amount) = update.limit_amount {
        window.limit_amount = Some(limit_amount);
    }
}

/// Merge sparse window updates into a canonical window list. Existing windows and
/// fields are retained unless the update explicitly carries a replacement value.
pub fn merge_window_updates(
    previous: &[QuotaWindow],
    updates: &[QuotaWindowUpdate],
) -> Vec<QuotaWindow> {
    let mut merged = previous.to_vec();
    for update in updates {
        if let Some(existing) = merged.iter_mut().find(|window| window.id == update.window_id) {
            apply_window_update(existing, update);
        } else if update.used_percent.is_some() || update.label.is_some() {
            let duration = update.window_duration_mins;
            merged.push(QuotaWindow {
                id: update.window_id.clone(),
                kind: crate::types::QuotaWindowKind::from_duration_mins(duration),
                label: update
                    .label
                    .clone()
                    .unwrap_or_else(|| update.window_id.clone()),
                used_percent: update.used_percent.unwrap_or(0.0).clamp(0.0, 100.0),
                resets_at: update.resets_at,
                window_duration_mins: update.window_duration_mins,
                model_ids: update.model_ids.clone(),
                provider_ids: update.provider_ids.clone(),
                unit: crate::types::QuotaUnit::PercentOnly,
                used_amount: update.used_amount,
                limit_amount: update.limit_amount,
            });
        }
    }
    merged
}

#[derive(Default)]
pub struct ProbeRegistry {
    probes: BTreeMap<String, Arc<dyn ProviderQuotaProbe>>,
}

impl ProbeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, provider: impl Into<String>, probe: Arc<dyn ProviderQuotaProbe>) {
        self.probes.insert(provider.into(), probe);
    }

    pub fn probe_for(&self, provider: &str) -> Option<Arc<dyn ProviderQuotaProbe>> {
        self.probes.get(provider).cloned()
    }

    pub async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        let provider = input.provider_account.provider.clone();
        let probe = self.probe_for(&provider).ok_or_else(|| {
            crate::error::QuotaError::Unavailable(format!("no quota probe registered for {provider}"))
        })?;
        probe.probe(input).await
    }

    pub fn parse_stream_event(&self, event: &ProviderStreamEvent) -> Option<QuotaWindowUpdate> {
        self.probe_for(&event.provider)
            .and_then(|probe| probe.parse_stream_event(event))
    }
}
