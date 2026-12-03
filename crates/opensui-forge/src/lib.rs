pub mod cache;
pub mod ci_healer;
pub mod coordinator;
pub mod error;
pub mod guide_engine;
pub mod intake;
pub mod merge_governor;
pub mod provider;
pub mod rate_limit;
pub mod repo;
pub mod retry;
pub mod review;
pub mod review_guide;
pub mod testing;
pub mod types;
pub mod watch;
pub mod webhook;

pub use cache::{CacheFetch, CacheRead, CachedResponse, ETagCache};
pub use ci_healer::{
    AutoHealAction, AutoHealDecision, CiFailureClass, CiFailureClassification, CiFailureHistory,
    CiFailurePacket, HealingBudget, HealingBudgetInput, LogReducer, ReducedLog,
    build_failure_packet, classify_failure, evaluate_auto_heal_action, failure_signature,
    strip_ansi, wrap_untrusted_ci_log,
};
pub use coordinator::{
    ForgeActionIntent, ForgeWatchCoordinator, ForgeWatchSyncError, ForgeWatchTickReport,
    ForgeWatchWake,
};
pub use error::{ForgeError, ForgeResult};
pub use guide_engine::{
    has_parsed_diff_evidence,
    parse_numstat, parse_unified_diff, DiffHunkSummary, DiffKeyLine, FileRiskClassification,
    GeneratedReviewGuide, GitDiffEvidence, GuideRisk, ParsedFileDiff, ParsedUnifiedDiff,
    ReviewGuideEngine, ReviewGuideInput,
};
pub use intake::{
    CoalescePolicy, DeliveryOutcome, IntakeGuardInput, IntakeSkipReason, IntakeVerdict,
    PayloadCoalesce, coalesce_payload, default_coalesce_key, evaluate_intake_guard,
    guard_public_repo_write, is_self_echo, parse_control_command, payload_semantic_hash,
};
pub use merge_governor::{
    MergeEvaluation, MergeGovernorInput, MergeReadiness, SecretScanFinding, SecretScanner,
    assert_can_write_at_head, evaluate_merge_readiness, unresolved_blocking_threads,
};
pub use provider::{
    CiLogTail, CreateIssueRequest, ForgeProvider, IssueTracker, MergeMethod,
    MergePullRequestRequest, MergePullRequestResult, PullRequestProvider, PullRequestReview,
    PullRequestReviewListing, PullRequestReviewState, ReviewEvent, ReviewLineComment,
    RerunFailedJobsResult, SubmitReviewRequest, SubmittedReview,
};
pub use rate_limit::{
    CredentialRateLimiter, RateLimitAdmission, RateLimitKey, RateLimitResource, RateLimitSnapshot,
    RequestClass, cooldown_from_retry_after,
};
pub use repo::{
    AutoFixAttemptInput, CiRunRecordInput, DeliveryInsertOutcome, DeliveryRecordInput,
    ForgeActionInput, ForgeActionInsertOutcome, ForgeActionRecovery, ForgeRepository,
    IssueLinkInput, StackLayerInput, WebhookTriggerInput, new_forge_id, stable_pull_request_id,
};
pub use retry::{RetryClass, backoff_at, classify_provider_error, idempotency_key};
pub use review::{
    ReviewResponseAction, ReviewResponseContext, ReviewResponsePlan, ReviewThreadClassification,
    assert_expected_head, classify_review_thread, plan_review_response,
};
pub use review_guide::{
    CiSummary, CoverageValidation, DecisionSummary, GuideAttention, GuideCoverage, GuideExcerpt,
    GuideFile, GuideNote, GuideStop, MechanicalGroup, ReviewGuide, RiskHeatmapEntry,
    VerificationCommand, VerificationProof, VisualEvidence, validate_and_update_coverage,
    validate_coverage,
};
pub use testing::FakeForgeProvider;
pub use types::*;
pub use watch::{
    COMMENT_ONLY_WAKE_CAP, PrWatchEvaluation, PrWatchState, WakeIntent, WakeReason, WatchChange,
    WatchChangeKind, WatchEnd, WatchLifecycle, WatchUntil, evaluate_pr_watch,
    evaluate_watch_transition, is_actionable_remark, next_poll_delay_seconds,
};
pub use webhook::{
    DEFAULT_BODY_LIMIT_BYTES, DEFAULT_CLOCK_SKEW_SECONDS, DEFAULT_MAX_AGE_SECONDS, SignatureScheme,
    VerifiedScheme,
    VerifiedWebhook, WebhookRequest, WebhookVerifier, constant_time_eq, github_signature_hex,
    require_delivery_id, validate_delivery_id, validate_timestamp, wrap_untrusted_event_data,
};
