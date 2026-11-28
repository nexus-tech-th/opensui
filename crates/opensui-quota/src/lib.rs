//! AI quota telemetry, exact usage accounting, pricing, pooling, and burn-rate analysis.

pub mod burn_rate;
pub mod collector;
pub mod error;
pub mod ledger;
pub mod pool;
pub mod pricing;
pub mod probe;
pub mod probes;
pub mod recovery;
pub mod repository;
pub mod types;

pub use burn_rate::BurnRateAnalyzer;
pub use collector::{
    capture_local_instance_environment, discover_local_accounts, AccountCollectionOutcome,
    QuotaCollector,
};
pub use error::{QuotaError, QuotaResult};
pub use ledger::{
    cumulative_delta, parse_claude_transcript_record, parse_codex_token_usage,
    parse_codex_usage_record, TranscriptUsageRecord,
};
pub use pool::{AccountPoolAggregator, AccountPoolSummary};
pub use pricing::{CostBreakdown, ModelPricing, PricingEngine, TokenUsage};
pub use probe::{
    FailureClass, FailureClassification, ProbeReason, ProbeRegistry, ProviderFailure,
    ProviderQuotaProbe, ProviderStreamEvent, QuotaProbeInput, QuotaProbeOutput, QuotaWindowUpdate,
};
pub use probes::{
    ClaudeQuotaProbe, CodexQuotaProbe, GenericHttpQuotaProbe, LocalGpuProbe, MockQuotaProbe,
    OpenCodeQuotaProbe,
};
pub use recovery::{arm_key, recovery_state_at, resume_key, RecoveryState};
pub use repository::{CostSummary, QuotaRepository, StoredQuotaSnapshot, UsageLimitRecoveryRow};
pub use types::*;
