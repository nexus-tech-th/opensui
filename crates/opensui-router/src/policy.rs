use opensui_quota::{BudgetPolicy, ProbeEvidence, ProviderAccount, QuotaSnapshot, QuotaWindow};

use crate::types::{GuardDecision, GuardState, PriorityClass};

fn missing_evidence_decision(
    priority: PriorityClass,
    mission_critical_may_use_reserve: bool,
    reserve_ceiling: f64,
    evidence: Option<ProbeEvidence>,
    window_id: Option<String>,
    used_percent: Option<f64>,
    reason: &str,
) -> GuardDecision {
    let admit = priority == PriorityClass::InteractiveUser
        || (priority == PriorityClass::MissionCritical && mission_critical_may_use_reserve);
    GuardDecision {
        state: GuardState::MissingEvidence,
        admit,
        window_id,
        used_percent,
        effective_ceiling_percent: reserve_ceiling,
        uses_interactive_reserve: false,
        evidence,
        reason: if admit {
            format!("{reason}; interactive/critical work may proceed explicitly")
        } else {
            format!("{reason}; non-interactive work is refused so paid quota cannot burn down while telemetry is unknown")
        },
    }
}

pub fn effective_interactive_reserve_percent(
    policy: &BudgetPolicy,
    account: &ProviderAccount,
) -> f64 {
    if account.interactive_reserve_percent > 0.0 {
        account.interactive_reserve_percent
    } else {
        policy.interactive_reserve_percent
    }
    .clamp(0.0, 95.0)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BudgetGuardEvaluator;

impl BudgetGuardEvaluator {
    pub fn evaluate(
        &self,
        priority: PriorityClass,
        policy: &BudgetPolicy,
        account: &ProviderAccount,
        snapshot: Option<&QuotaSnapshot>,
        model: &str,
        mission_critical_may_use_reserve: bool,
    ) -> GuardDecision {
        let reserve = effective_interactive_reserve_percent(policy, account);
        let reserve_ceiling = (100.0 - reserve).max(0.0);
        let Some(snapshot) = snapshot else {
            return missing_evidence_decision(
                priority,
                mission_critical_may_use_reserve,
                reserve_ceiling,
                None,
                None,
                None,
                "no quota evidence",
            );
        };
        if snapshot.is_stale() {
            return missing_evidence_decision(
                priority,
                mission_critical_may_use_reserve,
                reserve_ceiling,
                Some(snapshot.evidence),
                None,
                None,
                "quota telemetry is stale",
            );
        }
        let Some(window) = relevant_window(snapshot, model) else {
            return missing_evidence_decision(
                priority,
                mission_critical_may_use_reserve,
                reserve_ceiling,
                Some(snapshot.evidence),
                None,
                None,
                "quota snapshot has no relevant window",
            );
        };
        self.evaluate_window(
            priority,
            policy,
            snapshot.evidence,
            window,
            reserve_ceiling,
            mission_critical_may_use_reserve,
        )
    }

    pub fn evaluate_window(
        &self,
        priority: PriorityClass,
        policy: &BudgetPolicy,
        evidence: ProbeEvidence,
        window: &QuotaWindow,
        reserve_ceiling: f64,
        mission_critical_may_use_reserve: bool,
    ) -> GuardDecision {
        let used = window.used_percent.clamp(0.0, 100.0);
        let can_use_reserve = priority.is_interactive()
            || (priority == PriorityClass::MissionCritical && mission_critical_may_use_reserve);
        let uses_reserve = !priority.is_interactive() && used >= reserve_ceiling;
        let static_only = !evidence.is_live_enough_for_hard_stop();

        // Public documentation quotas are capacity hints only. They may influence
        // score and dashboards, but must never hard-stop or exhaust-block real work
        // without live/streamed/inferred evidence.
        if static_only {
            return GuardDecision {
                state: if used >= policy.warn_percent {
                    GuardState::Warn
                } else {
                    GuardState::Normal
                },
                admit: true,
                window_id: Some(window.id.clone()),
                used_percent: Some(used),
                effective_ceiling_percent: reserve_ceiling,
                uses_interactive_reserve: false,
                evidence: Some(evidence),
                reason: "documentation-only quota evidence cannot hard-stop work".into(),
            };
        }

        if used >= 100.0 {
            return GuardDecision {
                state: GuardState::Exhausted,
                admit: false,
                window_id: Some(window.id.clone()),
                used_percent: Some(used),
                effective_ceiling_percent: reserve_ceiling,
                uses_interactive_reserve: false,
                evidence: Some(evidence),
                reason: format!("quota window {} is exhausted", window.id),
            };
        }

        if used >= policy.hard_stop_percent {
            let admit = can_use_reserve;
            return GuardDecision {
                state: GuardState::HardStop,
                admit,
                window_id: Some(window.id.clone()),
                used_percent: Some(used),
                effective_ceiling_percent: reserve_ceiling,
                uses_interactive_reserve: can_use_reserve,
                evidence: Some(evidence),
                reason: if admit {
                    "interactive/critical work may use the protected reserve".into()
                } else {
                    "hard guard blocks new non-interactive turns".into()
                },
            };
        }

        if !can_use_reserve && used >= reserve_ceiling {
            return GuardDecision {
                state: GuardState::ReserveOnly,
                admit: false,
                window_id: Some(window.id.clone()),
                used_percent: Some(used),
                effective_ceiling_percent: reserve_ceiling,
                uses_interactive_reserve: true,
                evidence: Some(evidence),
                reason: format!(
                    "background admission stopped at {reserve_ceiling:.0}% to preserve the interactive human reserve"
                ),
            };
        }

        if used >= policy.throttle_percent {
            let admit = !priority.is_background();
            return GuardDecision {
                state: GuardState::Throttle,
                admit,
                window_id: Some(window.id.clone()),
                used_percent: Some(used),
                effective_ceiling_percent: reserve_ceiling,
                uses_interactive_reserve: uses_reserve,
                evidence: Some(evidence),
                reason: if admit {
                    "throttled: mission work may continue with reduced fan-out".into()
                } else {
                    "throttled: background routines and bulk batches are paused".into()
                },
            };
        }

        if used >= policy.warn_percent {
            return GuardDecision {
                state: GuardState::Warn,
                admit: true,
                window_id: Some(window.id.clone()),
                used_percent: Some(used),
                effective_ceiling_percent: reserve_ceiling,
                uses_interactive_reserve: uses_reserve,
                evidence: Some(evidence),
                reason: "soft warning: reduce fan-out and prefer cheaper models".into(),
            };
        }

        GuardDecision {
            state: GuardState::Normal,
            admit: true,
            window_id: Some(window.id.clone()),
            used_percent: Some(used),
            effective_ceiling_percent: reserve_ceiling,
            uses_interactive_reserve: uses_reserve,
            evidence: Some(evidence),
            reason: "quota headroom normal".into(),
        }
    }
}

/// Prefer model-scoped windows for the candidate model. Account-wide windows are
/// those without a model scope. If both exist, the worst applicable window governs.
pub fn relevant_window<'a>(snapshot: &'a QuotaSnapshot, model: &str) -> Option<&'a QuotaWindow> {
    let mut applicable: Vec<&QuotaWindow> = snapshot
        .windows
        .iter()
        .filter(|window| {
            window
                .model_ids
                .as_ref()
                .is_none_or(|models| models.iter().any(|candidate| candidate == model))
                && opensui_quota::quota_window_limits_model(window, model)
        })
        .collect();
    applicable.sort_by(|a, b| {
        b.used_percent
            .partial_cmp(&a.used_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    applicable.into_iter().next()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use opensui_quota::{AuthKind, PoolStrategy, ProviderHealthState, QuotaUnit, QuotaWindowKind};

    use super::*;

    fn account() -> ProviderAccount {
        let now = Utc::now();
        ProviderAccount {
            id: "acct".into(),
            provider: "claude".into(),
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
        }
    }

    fn snapshot(used: f64, evidence: ProbeEvidence) -> QuotaSnapshot {
        QuotaSnapshot {
            provider_account_id: "acct".into(),
            checked_at: Utc::now(),
            windows: vec![QuotaWindow {
                id: "primary".into(),
                kind: QuotaWindowKind::Session,
                label: "Session".into(),
                used_percent: used,
                resets_at: None,
                window_duration_mins: Some(300),
                model_ids: None,
                provider_ids: None,
                unit: QuotaUnit::PercentOnly,
                used_amount: None,
                limit_amount: None,
            }],
            reset_credits: None,
            zero_spend_cap: false,
            evidence,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        }
    }

    #[test]
    fn zero_account_reserve_uses_policy_reserve() {
        let policy = BudgetPolicy::default();
        let mut account = account();
        account.interactive_reserve_percent = 0.0;
        assert_eq!(
            effective_interactive_reserve_percent(&policy, &account),
            20.0
        );
        let decision = BudgetGuardEvaluator.evaluate(
            PriorityClass::BackgroundRoutine,
            &policy,
            &account,
            None,
            "model",
            true,
        );
        assert_eq!(decision.effective_ceiling_percent, 80.0);

        account.interactive_reserve_percent = 10.0;
        assert_eq!(
            effective_interactive_reserve_percent(&policy, &account),
            10.0
        );
    }

    #[test]
    fn reserve_stops_background_at_84_but_not_interactive() {
        let policy = BudgetPolicy::default();
        let snap = snapshot(84.0, ProbeEvidence::NativeExact);
        let evaluator = BudgetGuardEvaluator;
        let background = evaluator.evaluate(
            PriorityClass::BackgroundRoutine,
            &policy,
            &account(),
            Some(&snap),
            "model",
            true,
        );
        let interactive = evaluator.evaluate(
            PriorityClass::InteractiveUser,
            &policy,
            &account(),
            Some(&snap),
            "model",
            true,
        );
        assert!(!background.admit);
        assert_eq!(background.state, GuardState::ReserveOnly);
        assert!(interactive.admit);
    }

    #[test]
    fn usage_95_hard_stops_noninteractive_but_static_docs_do_not() {
        let policy = BudgetPolicy::default();
        let live = snapshot(95.0, ProbeEvidence::NativeExact);
        let docs = snapshot(95.0, ProbeEvidence::StaticDocumented);
        let evaluator = BudgetGuardEvaluator;
        let hard = evaluator.evaluate(
            PriorityClass::MissionNormal,
            &policy,
            &account(),
            Some(&live),
            "model",
            true,
        );
        assert!(!hard.admit);
        assert_eq!(hard.state, GuardState::HardStop);
        let static_decision = evaluator.evaluate(
            PriorityClass::MissionNormal,
            &policy,
            &account(),
            Some(&docs),
            "model",
            true,
        );
        assert!(static_decision.admit);
        assert_ne!(static_decision.state, GuardState::HardStop);
        let docs_exhausted = snapshot(100.0, ProbeEvidence::StaticDocumented);
        let static_exhausted = evaluator.evaluate(
            PriorityClass::MissionNormal,
            &policy,
            &account(),
            Some(&docs_exhausted),
            "model",
            true,
        );
        assert!(static_exhausted.admit);
        assert_ne!(static_exhausted.state, GuardState::Exhausted);
    }
    #[test]
    fn missing_or_stale_telemetry_fails_closed_for_noninteractive_work() {
        let policy = BudgetPolicy::default();
        let evaluator = BudgetGuardEvaluator;
        for priority in [
            PriorityClass::MissionNormal,
            PriorityClass::BackgroundRoutine,
            PriorityClass::DeferrableBulk,
        ] {
            let decision = evaluator.evaluate(priority, &policy, &account(), None, "model", true);
            assert!(!decision.admit, "{priority:?}");
            assert_eq!(decision.state, GuardState::MissingEvidence);
        }
        for priority in [
            PriorityClass::InteractiveUser,
            PriorityClass::MissionCritical,
        ] {
            let decision = evaluator.evaluate(priority, &policy, &account(), None, "model", true);
            assert!(decision.admit, "{priority:?}");
        }

        let mut stale = snapshot(10.0, ProbeEvidence::NativeExact);
        stale.staleness_seconds = 301;
        let decision = evaluator.evaluate(
            PriorityClass::BackgroundRoutine,
            &policy,
            &account(),
            Some(&stale),
            "model",
            true,
        );
        assert!(!decision.admit);
        assert_eq!(decision.state, GuardState::MissingEvidence);
    }
    #[test]
    fn mission_critical_requires_reserve_permission_when_evidence_missing() {
        let policy = BudgetPolicy::default();
        let evaluator = BudgetGuardEvaluator;
        let denied = evaluator.evaluate(
            PriorityClass::MissionCritical,
            &policy,
            &account(),
            None,
            "model",
            false,
        );
        assert!(!denied.admit);
        assert_eq!(denied.state, GuardState::MissingEvidence);
        let allowed = evaluator.evaluate(
            PriorityClass::MissionCritical,
            &policy,
            &account(),
            None,
            "model",
            true,
        );
        assert!(allowed.admit);
    }
}
