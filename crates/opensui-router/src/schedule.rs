use chrono::{DateTime, Duration, Utc};
use opensui_quota::{BudgetPolicy, BurnRateProjection, QuotaSnapshot};
use serde::{Deserialize, Serialize};

use crate::policy::BudgetGuardEvaluator;
use crate::types::{PriorityClass, RouteCandidate, TaskRole};

pub const DEFAULT_DEFERRABLE_RESET_MARGIN_SECONDS: i64 = 1_800;
pub const RESET_GRACE_SECONDS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleRequest {
    pub priority_class: PriorityClass,
    pub task_role: TaskRole,
    pub now: DateTime<Utc>,
    pub desired_concurrency: u32,
    pub estimated_batch_duration_seconds: i64,
    pub coalesce_key: String,
    pub candidate: RouteCandidate,
    #[serde(default)]
    pub burn_projection: Option<BurnRateProjection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleDecision {
    pub start_at: DateTime<Utc>,
    pub deferred: bool,
    pub concurrency: u32,
    pub coalesce_key: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ResetAwareScheduler;

impl ResetAwareScheduler {
    /// Decide when and how wide a 24/7 workload may start. Heavy deferrable batches
    /// are moved behind an imminent reset, and concurrency shrinks when projected
    /// exhaustion is closer than the batch duration.
    pub fn schedule(&self, request: &ScheduleRequest, policy: &BudgetPolicy) -> ScheduleDecision {
        let snapshot: Option<&QuotaSnapshot> = request.candidate.quota.as_ref();
        let guard = BudgetGuardEvaluator.evaluate(
            request.priority_class,
            policy,
            &request.candidate.account,
            snapshot,
            &request.candidate.model,
            true,
        );
        let reset_at = snapshot.and_then(QuotaSnapshot::next_reset_at);
        let margin = if policy.deferrable_batch_reset_margin_seconds > 0 {
            policy.deferrable_batch_reset_margin_seconds
        } else {
            DEFAULT_DEFERRABLE_RESET_MARGIN_SECONDS
        };

        if !guard.admit {
            if let Some(reset_at) = reset_at {
                let start_at = reset_at + Duration::seconds(RESET_GRACE_SECONDS);
                if start_at > request.now {
                    return ScheduleDecision {
                        start_at,
                        deferred: true,
                        concurrency: 0,
                        coalesce_key: request.coalesce_key.clone(),
                        reason: format!(
                            "quota guard {} is active; retry after reset grace",
                            guard.state.as_db_str()
                        ),
                    };
                }
            }
            return ScheduleDecision {
                start_at: request.now,
                deferred: false,
                concurrency: 0,
                coalesce_key: request.coalesce_key.clone(),
                reason: format!(
                    "quota guard {} blocks admission with no known reset",
                    guard.state.as_db_str()
                ),
            };
        }

        if request.priority_class == PriorityClass::DeferrableBulk {
            if let Some(reset_at) = reset_at {
                let seconds_to_reset = (reset_at - request.now).num_seconds();
                if seconds_to_reset > 0 && seconds_to_reset < margin {
                    return ScheduleDecision {
                        start_at: reset_at + Duration::seconds(RESET_GRACE_SECONDS),
                        deferred: true,
                        concurrency: request.desired_concurrency,
                        coalesce_key: request.coalesce_key.clone(),
                        reason: format!(
                            "deferrable bulk batch waits for quota reset in {}s to use a fresh window",
                            seconds_to_reset
                        ),
                    };
                }
            }
        }

        let mut concurrency = request.desired_concurrency.max(1);
        let mut reason = "start now".to_string();
        if let Some(projection) = &request.burn_projection {
            if let Some(exhaustion_seconds) = projection.projected_exhaustion_seconds {
                if exhaustion_seconds < request.estimated_batch_duration_seconds {
                    let scaled = (concurrency / 2).max(1);
                    if scaled < concurrency {
                        concurrency = scaled;
                        reason = format!(
                            "projected exhaustion in {}s is sooner than batch duration; concurrency scaled down",
                            exhaustion_seconds
                        );
                    } else {
                        reason = format!(
                            "projected exhaustion in {}s is sooner than batch duration; concurrency already minimal",
                            exhaustion_seconds
                        );
                    }
                }
            }
        }

        ScheduleDecision {
            start_at: request.now,
            deferred: false,
            concurrency,
            coalesce_key: request.coalesce_key.clone(),
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use opensui_quota::{
        AuthKind, PoolStrategy, ProbeEvidence, ProviderAccount, ProviderHealthState, QuotaUnit,
        QuotaWindow, QuotaWindowKind,
    };

    use super::*;
    use crate::types::RouteCandidate;

    fn candidate_with_reset(used: f64, reset_seconds: i64, now: DateTime<Utc>) -> RouteCandidate {
        let account = ProviderAccount {
            id: "acct".into(),
            provider: "codex".into(),
            environment_id: "local".into(),
            label: None,
            email: None,
            workspace_id: None,
            plan: None,
            auth_kind: AuthKind::SubscriptionOAuth,
            credential_ref: None,
            credential_fingerprint: None,
            pool_strategy: PoolStrategy::LeastLoaded,
            interactive_reserve_percent: 20.0,
            enabled: true,
            health_state: ProviderHealthState::Ok,
            health_message: None,
            last_probe_at: None,
            created_at: now,
            updated_at: now,
        };
        RouteCandidate {
            provider: "codex".into(),
            account,
            model: "gpt".into(),
            quality_fit: 1.0,
            expected_cost_usd: None,
            latency_ms: None,
            cache_affinity: 0.0,
            reliability: 1.0,
            quota: Some(QuotaSnapshot {
                provider_account_id: "acct".into(),
                checked_at: now,
                windows: vec![QuotaWindow {
                    id: "primary".into(),
                    kind: QuotaWindowKind::Session,
                    label: "Session".into(),
                    used_percent: used,
                    resets_at: Some(now + Duration::seconds(reset_seconds)),
                    window_duration_mins: Some(300),
                    model_ids: None,
                    provider_ids: None,
                    unit: QuotaUnit::PercentOnly,
                    used_amount: None,
                    limit_amount: None,
                }],
                reset_credits: None,
                zero_spend_cap: false,
                evidence: ProbeEvidence::NativeExact,
                staleness_seconds: 0,
                unavailable: None,
                raw_hash: None,
            }),
            installed: true,
            authenticated: true,
            permission_allowed: true,
            supports_required_capabilities: true,
            known_failure_cooldown: false,
            manual_retry_allowed: false,
            shared_quota_group: None,
        }
    }

    #[test]
    fn deferrable_bulk_waits_for_reset_within_thirty_minutes() {
        let now = Utc::now();
        let request = ScheduleRequest {
            priority_class: PriorityClass::DeferrableBulk,
            task_role: TaskRole::BulkParityBatch,
            now,
            desired_concurrency: 8,
            estimated_batch_duration_seconds: 3600,
            coalesce_key: "batch".into(),
            candidate: candidate_with_reset(10.0, 600, now),
            burn_projection: None,
        };
        let decision = ResetAwareScheduler.schedule(&request, &BudgetPolicy::default());
        assert!(decision.deferred);
        assert_eq!(decision.start_at, now + Duration::seconds(630));
    }

    #[test]
    fn imminent_projected_exhaustion_scales_concurrency() {
        let now = Utc::now();
        let candidate = candidate_with_reset(10.0, 7200, now);
        let request = ScheduleRequest {
            priority_class: PriorityClass::MissionNormal,
            task_role: TaskRole::Implementation,
            now,
            desired_concurrency: 8,
            estimated_batch_duration_seconds: 3600,
            coalesce_key: "batch".into(),
            candidate,
            burn_projection: Some(BurnRateProjection {
                window_id: "primary".into(),
                used_percent: 50.0,
                burn_rate_percent_per_minute: 1.0,
                pace_status: opensui_quota::PaceStatus::Ahead,
                pace_gap_percent: 20.0,
                projected_exhaustion_seconds: Some(1200),
                summary: "soon".into(),
            }),
        };
        let decision = ResetAwareScheduler.schedule(&request, &BudgetPolicy::default());
        assert_eq!(decision.concurrency, 4);
    }
}
