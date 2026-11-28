use chrono::{DateTime, Utc};
use opensui_quota::probe::canonical_provider_id;
use opensui_quota::BudgetPolicy;
use uuid::Uuid;

use crate::error::{RouterError, RouterResult};
use crate::gate::{UsageLimitGate, UsageLimitKey};
use crate::policy::BudgetGuardEvaluator;
use crate::types::{
    AdmitDecision, BackupTarget, CandidateEvaluation, GuardState, RouteCandidate, RouteDecision,
    RouteExplanation, RouteRequest, ScoreBreakdown, ScoringWeights, TaskRole,
};

const SHARED_QUOTA_FALSE_FAILOVER_PENALTY: f64 = 0.25;
const CROSS_PROVIDER_HANDOFF_PENALTY: f64 = 0.08;
const SAME_PROVIDER_REVIEW_PENALTY: f64 = 0.20;
const MISSING_EVIDENCE_PENALTY: f64 = 0.05;

#[derive(Debug, Clone, Copy, Default)]
pub struct SmartModelRouter {
    pub weights: ScoringWeights,
}

impl SmartModelRouter {
    pub fn new(weights: ScoringWeights) -> Self {
        Self { weights }
    }

    /// Route after consulting the operational usage-limit gate. Candidates held by
    /// usage-limit, provider-failure, credential-refusal, or shared-quota states are
    /// converted into hard-filter cooldowns before the otherwise pure scoring pass.
    pub fn route_with_gate(
        &self,
        request: &RouteRequest,
        candidates: &[RouteCandidate],
        policy: &BudgetPolicy,
        gate: &mut UsageLimitGate,
        now: DateTime<Utc>,
    ) -> RouterResult<RouteDecision> {
        let mut gated = candidates.to_vec();
        for candidate in &mut gated {
            let key = UsageLimitKey::new(
                candidate.provider.clone(),
                Some(candidate.account.id.clone()),
                candidate.model.clone(),
            );
            let state =
                gate.check_with_shared_group(&key, candidate.shared_quota_group.as_deref(), now);
            if !state.is_open() {
                candidate.known_failure_cooldown = true;
            }
        }
        self.route(request, &gated, policy)
    }

    /// Admit one turn for Wave 4B orchestration. Candidates are ordered by caller
    /// preference: the first candidate is the preferred primary. If routing chooses
    /// it, admission is `Allow`; if quota/reserve/health filtering selects another
    /// healthy candidate, admission is `Failover`; if no candidate can run without
    /// violating the human reserve, admission defers to the earliest known reset.
    pub fn admit_turn(
        &self,
        request: &RouteRequest,
        candidates: &[RouteCandidate],
        policy: &BudgetPolicy,
    ) -> RouterResult<AdmitDecision> {
        self.admit_turn_with_preference(
            request,
            candidates,
            policy,
            candidates.first().map(|candidate| {
                (
                    candidate.provider.as_str(),
                    candidate.account.id.as_str(),
                    candidate.model.as_str(),
                )
            }),
        )
    }

    /// Explicit-preference variant of `admit_turn` for callers whose candidate list
    /// is not ordered by preference.
    pub fn admit_turn_with_preference(
        &self,
        request: &RouteRequest,
        candidates: &[RouteCandidate],
        policy: &BudgetPolicy,
        preferred: Option<(&str, &str, &str)>,
    ) -> RouterResult<AdmitDecision> {
        match self.route(request, candidates, policy) {
            Ok(decision) => {
                let preferred_matches = preferred.is_none_or(|(provider, account, model)| {
                    canonical_provider_id(&decision.chosen_provider)
                        == canonical_provider_id(provider)
                        && decision.chosen_provider_account_id == account
                        && decision.chosen_model == model
                });
                if preferred_matches {
                    Ok(AdmitDecision::Allow(decision))
                } else {
                    Ok(AdmitDecision::Failover(decision))
                }
            }
            Err(error) => {
                if let Some(reset_at) = earliest_future_reset(candidates) {
                    Ok(AdmitDecision::DeferUntilReset(reset_at))
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Gate-aware admission variant. Operational usage-limit state is applied as a
    /// cooldown before reserve-aware routing and failover classification.
    pub fn admit_turn_with_gate(
        &self,
        request: &RouteRequest,
        candidates: &[RouteCandidate],
        policy: &BudgetPolicy,
        gate: &mut UsageLimitGate,
        now: DateTime<Utc>,
    ) -> RouterResult<AdmitDecision> {
        let mut gated = candidates.to_vec();
        for candidate in &mut gated {
            let key = UsageLimitKey::new(
                candidate.provider.clone(),
                Some(candidate.account.id.clone()),
                candidate.model.clone(),
            );
            let state =
                gate.check_with_shared_group(&key, candidate.shared_quota_group.as_deref(), now);
            if !state.is_open() {
                candidate.known_failure_cooldown = true;
            }
        }
        match self.route(request, &gated, policy) {
            Ok(decision) => {
                let preferred = candidates.first().map(|candidate| {
                    (
                        candidate.provider.as_str(),
                        candidate.account.id.as_str(),
                        candidate.model.as_str(),
                    )
                });
                let preferred_matches = preferred.is_none_or(|(provider, account, model)| {
                    canonical_provider_id(&decision.chosen_provider)
                        == canonical_provider_id(provider)
                        && decision.chosen_provider_account_id == account
                        && decision.chosen_model == model
                });
                if preferred_matches {
                    Ok(AdmitDecision::Allow(decision))
                } else {
                    Ok(AdmitDecision::Failover(decision))
                }
            }
            Err(error) => {
                if let Some(reset_at) = earliest_future_reset(candidates) {
                    Ok(AdmitDecision::DeferUntilReset(reset_at))
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Choose a provider/account/model using hard filters followed by weighted,
    /// explainable scoring. This function is pure: no network or blocking I/O occurs here.
    pub fn route(
        &self,
        request: &RouteRequest,
        candidates: &[RouteCandidate],
        policy: &BudgetPolicy,
    ) -> RouterResult<RouteDecision> {
        let evaluator = BudgetGuardEvaluator;
        let mut evaluations: Vec<(RouteCandidate, CandidateEvaluation)> = candidates
            .iter()
            .cloned()
            .map(|candidate| {
                let evaluation = self.evaluate_hard_filters(request, &candidate, policy, evaluator);
                (candidate, evaluation)
            })
            .collect();

        self.apply_adversarial_review_rule(request, &mut evaluations);

        let admitted: Vec<(RouteCandidate, CandidateEvaluation)> = evaluations
            .iter()
            .filter(|(_, evaluation)| evaluation.admitted)
            .cloned()
            .collect();
        if admitted.is_empty() {
            let explanation = RouteExplanation {
                policy_id: policy.id.clone(),
                scoring_weights: self.weights,
                candidates: evaluations
                    .into_iter()
                    .map(|(_, evaluation)| evaluation)
                    .collect(),
                selected_candidate: None,
                summary: no_viable_backup_summary(request),
            };
            return Err(RouterError::NoViableRoute(explanation.summary));
        }

        let cost_bounds = bounds(
            admitted
                .iter()
                .filter_map(|(candidate, _)| candidate.expected_cost_usd),
        );
        let latency_bounds = bounds(
            admitted
                .iter()
                .filter_map(|(candidate, _)| candidate.latency_ms.map(|v| v as f64)),
        );
        let mut scored: Vec<(RouteCandidate, CandidateEvaluation)> = admitted
            .into_iter()
            .map(|(candidate, mut evaluation)| {
                let score = self.score_candidate(
                    request,
                    &candidate,
                    &evaluation,
                    cost_bounds,
                    latency_bounds,
                );
                evaluation.score = Some(score);
                (candidate, evaluation)
            })
            .collect();
        scored.sort_by(|(a, evaluation_a), (b, evaluation_b)| {
            let score_a = evaluation_a
                .score
                .as_ref()
                .map(|score| score.total)
                .unwrap_or(0.0);
            let score_b = evaluation_b
                .score
                .as_ref()
                .map(|score| score.total)
                .unwrap_or(0.0);
            score_b
                .partial_cmp(&score_a)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.identity().cmp(&b.identity()))
        });

        let rejected_evaluations = evaluations
            .into_iter()
            .filter(|(_, evaluation)| !evaluation.admitted)
            .map(|(_, evaluation)| evaluation);
        let mut all_evaluations: Vec<CandidateEvaluation> = scored
            .iter()
            .map(|(_, evaluation)| evaluation.clone())
            .collect();
        all_evaluations.extend(rejected_evaluations);

        let Some((chosen, chosen_evaluation)) = scored.first() else {
            return Err(RouterError::NoViableRoute("no admitted candidates".into()));
        };
        let chosen_score = chosen_evaluation
            .score
            .as_ref()
            .map(|score| score.total)
            .unwrap_or(0.0);
        let backup_chain = scored
            .iter()
            .skip(1)
            .take(8)
            .map(|(candidate, evaluation)| BackupTarget {
                provider: candidate.provider.clone(),
                provider_account_id: candidate.account.id.clone(),
                model: candidate.model.clone(),
                score: evaluation
                    .score
                    .as_ref()
                    .map(|score| score.total)
                    .unwrap_or(0.0),
            })
            .collect::<Vec<_>>();
        let summary = format!(
            "selected {} on account {} for {:?}/{:?} with score {:.3}; {} backup(s), {} rejected candidate(s)",
            chosen.model,
            chosen.account.id,
            request.priority_class,
            request.task_role,
            chosen_score,
            backup_chain.len(),
            all_evaluations.iter().filter(|evaluation| !evaluation.admitted).count(),
        );
        let explanation = RouteExplanation {
            policy_id: policy.id.clone(),
            scoring_weights: self.weights,
            candidates: all_evaluations,
            selected_candidate: Some(chosen.identity()),
            summary,
        };
        Ok(RouteDecision {
            id: Uuid::new_v4(),
            created_at: Utc::now(),
            priority_class: request.priority_class,
            task_role: request.task_role,
            agent_id: request.agent_id.clone(),
            thread_id: request.thread_id.clone(),
            delegated_task_id: request.delegated_task_id.clone(),
            mission_id: request.mission_id.clone(),
            parity_item_id: request.parity_item_id.clone(),
            ticket_id: request.ticket_id.clone(),
            chosen_provider: chosen.provider.clone(),
            chosen_provider_account_id: chosen.account.id.clone(),
            chosen_model: chosen.model.clone(),
            backup_chain,
            guard_state: chosen_evaluation.guard.state,
            score: chosen_score,
            explanation,
            created_by: "system".to_string(),
        })
    }

    fn evaluate_hard_filters(
        &self,
        request: &RouteRequest,
        candidate: &RouteCandidate,
        policy: &BudgetPolicy,
        evaluator: BudgetGuardEvaluator,
    ) -> CandidateEvaluation {
        let mut reject_reasons = Vec::new();
        if !candidate.account.enabled {
            reject_reasons.push("account disabled".into());
        }
        if !candidate.installed {
            reject_reasons.push("provider is not installed/enabled".into());
        }
        if !candidate.authenticated {
            reject_reasons.push("credential is not usable/authenticated".into());
        }
        if !candidate.permission_allowed {
            reject_reasons.push("permission ceiling or project policy forbids candidate".into());
        }
        if !candidate.supports_required_capabilities {
            reject_reasons.push("model does not support required modality/context/tools".into());
        }
        if candidate.known_failure_cooldown && !candidate.manual_retry_allowed {
            reject_reasons.push("candidate is in provider failure cooldown".into());
        }

        let guard = evaluator.evaluate(
            request.priority_class,
            policy,
            &candidate.account,
            candidate.quota.as_ref(),
            &candidate.model,
            request.mission_critical_may_use_reserve,
        );
        if !guard.admit {
            reject_reasons.push(format!(
                "budget guard {}: {}",
                guard.state.as_db_str(),
                guard.reason
            ));
        }

        CandidateEvaluation {
            candidate_identity: candidate.identity(),
            provider: candidate.provider.clone(),
            provider_account_id: candidate.account.id.clone(),
            model: candidate.model.clone(),
            admitted: reject_reasons.is_empty(),
            reject_reasons,
            guard,
            score: None,
        }
    }

    fn apply_adversarial_review_rule(
        &self,
        request: &RouteRequest,
        evaluations: &mut [(RouteCandidate, CandidateEvaluation)],
    ) {
        if request.task_role != TaskRole::AdversarialReview {
            return;
        }
        let Some(implementation_provider) = request.implementation_provider.as_deref() else {
            return;
        };
        let has_cross_provider_viable = evaluations.iter().any(|(candidate, evaluation)| {
            evaluation.admitted
                && canonical_provider_id(&candidate.provider)
                    != canonical_provider_id(implementation_provider)
        });
        if !has_cross_provider_viable {
            return;
        }
        for (candidate, evaluation) in evaluations.iter_mut() {
            if evaluation.admitted
                && canonical_provider_id(&candidate.provider)
                    == canonical_provider_id(implementation_provider)
            {
                evaluation.admitted = false;
                evaluation.reject_reasons.push(
                    "adversarial review must use a different provider when a viable alternative exists"
                        .into(),
                );
            }
        }
    }

    fn score_candidate(
        &self,
        request: &RouteRequest,
        candidate: &RouteCandidate,
        evaluation: &CandidateEvaluation,
        cost_bounds: Option<(f64, f64)>,
        latency_bounds: Option<(f64, f64)>,
    ) -> ScoreBreakdown {
        let quality_fit = effective_quality_fit(
            request.task_role,
            &candidate.provider,
            &candidate.model,
            candidate.quality_fit,
        );
        let used_percent = evaluation
            .guard
            .used_percent
            .unwrap_or(50.0)
            .clamp(0.0, 100.0);
        let quota_headroom = if evaluation.guard.state == GuardState::MissingEvidence {
            0.5
        } else {
            (100.0 - used_percent) / 100.0
        };
        let reserve_pressure = if evaluation.guard.uses_interactive_reserve {
            0.0
        } else if evaluation.guard.state == GuardState::MissingEvidence {
            0.5
        } else {
            let ceiling = evaluation.guard.effective_ceiling_percent.max(1.0);
            ((ceiling - used_percent).max(0.0) / ceiling).clamp(0.0, 1.0)
        };
        let expected_cost = candidate
            .expected_cost_usd
            .map(|cost| inverse_normalized(cost, cost_bounds))
            .unwrap_or(0.5);
        let latency = candidate
            .latency_ms
            .map(|latency| inverse_normalized(latency as f64, latency_bounds))
            .unwrap_or(0.5);
        let cache_affinity = candidate.cache_affinity.clamp(0.0, 1.0);
        let reliability = candidate.reliability.clamp(0.0, 1.0);

        let mut penalties = 0.0;
        if request.continuation
            && request
                .implementation_provider
                .as_deref()
                .is_some_and(|provider| {
                    canonical_provider_id(provider) != canonical_provider_id(&candidate.provider)
                })
        {
            penalties += CROSS_PROVIDER_HANDOFF_PENALTY;
        }
        if request.implementation_account_id.as_deref() == Some(candidate.account.id.as_str())
            && candidate.shared_quota_group.is_some()
        {
            penalties += SHARED_QUOTA_FALSE_FAILOVER_PENALTY;
        }
        if request.task_role == TaskRole::AdversarialReview
            && request
                .implementation_provider
                .as_deref()
                .is_some_and(|provider| {
                    canonical_provider_id(provider) == canonical_provider_id(&candidate.provider)
                })
        {
            penalties += SAME_PROVIDER_REVIEW_PENALTY;
        }
        if evaluation.guard.state == GuardState::MissingEvidence {
            penalties += MISSING_EVIDENCE_PENALTY;
        }

        let total = self.weights.quality_fit * quality_fit
            + self.weights.quota_headroom * quota_headroom
            + self.weights.reserve_pressure * reserve_pressure
            + self.weights.expected_cost * expected_cost
            + self.weights.latency * latency
            + self.weights.cache_affinity * cache_affinity
            + self.weights.reliability * reliability
            - penalties;
        ScoreBreakdown {
            quality_fit,
            quota_headroom,
            reserve_pressure,
            expected_cost,
            latency,
            cache_affinity,
            reliability,
            penalties,
            total,
        }
    }
}

fn earliest_future_reset(candidates: &[RouteCandidate]) -> Option<DateTime<Utc>> {
    let now = Utc::now();
    candidates
        .iter()
        .filter_map(|candidate| candidate.quota.as_ref())
        .flat_map(|snapshot| snapshot.windows.iter())
        .filter_map(|window| window.resets_at)
        .filter(|reset| *reset > now)
        .min()
}

fn is_high_cognition_role(role: TaskRole) -> bool {
    matches!(
        role,
        TaskRole::Implementation | TaskRole::Architecture | TaskRole::AdversarialReview
    )
}

fn flagship_model_fit(model: &str) -> Option<f64> {
    let normalized = model.to_ascii_lowercase();
    if normalized.starts_with("claude-opus-5-5") || normalized == "opus" {
        Some(1.00)
    } else if normalized.starts_with("gpt-6.2-sol") {
        Some(0.99)
    } else if normalized.starts_with("swe-2-1-medium") {
        Some(0.98)
    } else if normalized.starts_with("claude-sonnet-5-5") || normalized == "sonnet" {
        Some(0.96)
    } else if normalized.starts_with("gpt-6.2-astra") {
        Some(0.94)
    } else if normalized.starts_with("gemini-2.5-pro") {
        Some(0.93)
    } else {
        None
    }
}

/// Model-catalog-aware quality used inside the router. External callers may provide
/// task-specific fit, but a generic provider fallback must not outrank flagship
/// coding/reasoning models merely because the caller used a coarse substring heuristic.
fn effective_quality_fit(role: TaskRole, provider: &str, model: &str, reported: f64) -> f64 {
    let reported = reported.clamp(0.0, 1.0);
    if !is_high_cognition_role(role) {
        return reported;
    }
    let normalized_provider = canonical_provider_id(provider);
    let normalized_model = model.to_ascii_lowercase();
    if normalized_provider == "opencode" && normalized_model == "default" {
        return reported.min(0.25);
    }
    if let Some(flagship) = flagship_model_fit(&normalized_model) {
        return reported.max(flagship);
    }
    reported
}

fn bounds(values: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    let values: Vec<f64> = values.collect();
    let min = values.iter().copied().reduce(f64::min)?;
    let max = values.iter().copied().reduce(f64::max)?;
    Some((min, max))
}

fn inverse_normalized(value: f64, bounds: Option<(f64, f64)>) -> f64 {
    let Some((min, max)) = bounds else {
        return 0.5;
    };
    if (max - min).abs() < f64::EPSILON {
        return 1.0;
    }
    (1.0 - (value - min) / (max - min)).clamp(0.0, 1.0)
}

fn no_viable_backup_summary(request: &RouteRequest) -> String {
    format!(
        "No backup model can take over now for {:?}/{:?}. Models in one account can share one quota pool; wait for reset, redeem a reset credit if available, choose another account/provider, or use a local model.",
        request.priority_class, request.task_role
    )
}

#[cfg(test)]
mod tests {
    use opensui_quota::{
        AuthKind, PoolStrategy, ProbeEvidence, ProviderAccount, ProviderHealthState, QuotaSnapshot,
        QuotaUnit, QuotaWindow, QuotaWindowKind,
    };

    use super::*;

    fn account(id: &str, provider: &str) -> ProviderAccount {
        let now = Utc::now();
        ProviderAccount {
            id: id.into(),
            provider: provider.into(),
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

    pub(crate) fn candidate(
        provider: &str,
        account_id: &str,
        model: &str,
        used: f64,
        quality: f64,
    ) -> RouteCandidate {
        RouteCandidate {
            provider: provider.into(),
            account: account(account_id, provider),
            model: model.into(),
            quality_fit: quality,
            expected_cost_usd: Some(1.0),
            latency_ms: Some(1_000),
            cache_affinity: 0.5,
            reliability: 0.95,
            quota: Some(QuotaSnapshot {
                provider_account_id: account_id.into(),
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
            shared_quota_group: Some(format!("{account_id}-pool")),
        }
    }

    #[test]
    fn chooses_backup_when_primary_window_is_exhausted() {
        let router = SmartModelRouter::default();
        let candidates = vec![
            candidate("claude", "claude-a", "opus", 100.0, 1.0),
            candidate("codex", "codex-a", "gpt-5-codex", 20.0, 0.8),
        ];
        let decision = router
            .route(
                &RouteRequest::default(),
                &candidates,
                &BudgetPolicy::default(),
            )
            .unwrap();
        assert_eq!(decision.chosen_provider, "codex");
        assert!(decision
            .explanation
            .candidates
            .iter()
            .any(|evaluation| evaluation.provider == "claude" && !evaluation.admitted));
    }

    #[test]
    fn adversarial_review_requires_cross_provider_when_available() {
        let router = SmartModelRouter::default();
        let candidates = vec![
            candidate("claude", "claude-a", "sonnet", 10.0, 1.0),
            candidate("codex", "codex-a", "gpt", 20.0, 0.2),
        ];
        let request = RouteRequest {
            task_role: TaskRole::AdversarialReview,
            implementation_provider: Some("claude".into()),
            implementation_model: Some("opus".into()),
            ..RouteRequest::default()
        };
        let decision = router
            .route(&request, &candidates, &BudgetPolicy::default())
            .unwrap();
        assert_eq!(decision.chosen_provider, "codex");
    }

    #[test]
    fn score_uses_exact_weight_sum_before_penalties() {
        let router = SmartModelRouter::default();
        let c = candidate("claude", "acct", "opus", 0.0, 1.0);
        let request = RouteRequest::default();
        let evaluation = router.evaluate_hard_filters(
            &request,
            &c,
            &BudgetPolicy::default(),
            BudgetGuardEvaluator,
        );
        let score = router.score_candidate(
            &request,
            &c,
            &evaluation,
            Some((1.0, 1.0)),
            Some((1_000.0, 1_000.0)),
        );
        // quality 1 + headroom 1 + reserve 1 + cost 1 + latency 1 weighted;
        // cache and reliability are candidate supplied.
        let expected = 0.30 + 0.20 + 0.15 + 0.12 + 0.10 + 0.08 * 0.5 + 0.05 * 0.95;
        assert!((score.total - expected).abs() < 0.000_001);
    }

    #[test]
    fn route_with_gate_rejects_usage_limited_candidate_and_shared_pool_sibling() {
        let router = SmartModelRouter::default();
        let mut gate = crate::gate::UsageLimitGate::new();
        let now = Utc::now();
        gate.reached(
            crate::gate::UsageLimitKey::new("claude", Some("claude-a".into()), "opus"),
            Some(now + chrono::Duration::minutes(5)),
            Some("claude-a-pool".into()),
        );
        let candidates = vec![
            candidate("claude", "claude-a", "opus", 10.0, 1.0),
            candidate("codex", "codex-a", "gpt", 10.0, 0.5),
        ];
        let decision = router
            .route_with_gate(
                &RouteRequest::default(),
                &candidates,
                &BudgetPolicy::default(),
                &mut gate,
                now,
            )
            .unwrap();
        assert_eq!(decision.chosen_provider, "codex");
    }
}

#[cfg(test)]
mod admission_tests {
    use chrono::Duration;
    use opensui_quota::{
        AuthKind, PoolStrategy, ProbeEvidence, ProviderAccount, ProviderHealthState, QuotaSnapshot,
        QuotaUnit, QuotaWindow, QuotaWindowKind,
    };

    use super::*;
    use crate::types::{AdmitDecision, PriorityClass};

    fn account(id: &str, provider: &str) -> ProviderAccount {
        let now = Utc::now();
        ProviderAccount {
            id: id.into(),
            provider: provider.into(),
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

    fn candidate(
        provider: &str,
        account_id: &str,
        model: &str,
        used: f64,
        quality: f64,
        reset: bool,
    ) -> RouteCandidate {
        RouteCandidate {
            provider: provider.into(),
            account: account(account_id, provider),
            model: model.into(),
            quality_fit: quality,
            expected_cost_usd: Some(1.0),
            latency_ms: Some(1_000),
            cache_affinity: 0.5,
            reliability: 0.95,
            quota: Some(QuotaSnapshot {
                provider_account_id: account_id.into(),
                checked_at: Utc::now(),
                windows: vec![QuotaWindow {
                    id: "primary".into(),
                    kind: QuotaWindowKind::Session,
                    label: "Session".into(),
                    used_percent: used,
                    resets_at: reset.then(|| Utc::now() + Duration::hours(2)),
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
            shared_quota_group: Some(format!("{account_id}-pool")),
        }
    }

    #[test]
    fn flagship_models_outrank_generic_opencode_default_for_implementation() {
        let decision = SmartModelRouter::default()
            .route(
                &RouteRequest::default(),
                &[
                    candidate("opencode", "opencode-a", "default", 10.0, 1.0, true),
                    candidate("claude", "claude-a", "claude-sonnet-5-5", 10.0, 0.4, true),
                ],
                &BudgetPolicy::default(),
            )
            .unwrap();
        assert_eq!(decision.chosen_model, "claude-sonnet-5-5");
    }

    #[test]
    fn admit_turn_fails_over_when_primary_would_consume_human_reserve() {
        let request = RouteRequest {
            priority_class: PriorityClass::BackgroundRoutine,
            ..RouteRequest::default()
        };
        let decision = SmartModelRouter::default()
            .admit_turn(
                &request,
                &[
                    candidate("claude", "claude-a", "claude-opus-5-5", 84.0, 1.0, true),
                    candidate("codex", "codex-a", "gpt-6.2-sol", 20.0, 0.5, true),
                ],
                &BudgetPolicy::default(),
            )
            .unwrap();
        match decision {
            AdmitDecision::Failover(route) => assert_eq!(route.chosen_provider, "codex"),
            other => panic!("expected failover, got {other:?}"),
        }
    }

    #[test]
    fn admit_turn_defers_until_reset_when_all_work_would_violate_reserve() {
        let request = RouteRequest {
            priority_class: PriorityClass::BackgroundRoutine,
            ..RouteRequest::default()
        };
        let decision = SmartModelRouter::default()
            .admit_turn(
                &request,
                &[candidate(
                    "claude",
                    "claude-a",
                    "claude-opus-5-5",
                    84.0,
                    1.0,
                    true,
                )],
                &BudgetPolicy::default(),
            )
            .unwrap();
        assert!(matches!(decision, AdmitDecision::DeferUntilReset(reset) if reset > Utc::now()));
    }

    #[test]
    fn admit_turn_allows_healthy_preferred_candidate() {
        let decision = SmartModelRouter::default()
            .admit_turn(
                &RouteRequest::default(),
                &[candidate(
                    "claude",
                    "claude-a",
                    "claude-opus-5-5",
                    10.0,
                    1.0,
                    true,
                )],
                &BudgetPolicy::default(),
            )
            .unwrap();
        assert!(matches!(decision, AdmitDecision::Allow(_)));
    }
}
