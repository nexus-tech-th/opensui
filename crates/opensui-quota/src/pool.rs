use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::types::{PaceStatus, ProviderAccount, ProviderHealthState, QuotaSnapshot};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountPoolSegment {
    pub account_id: String,
    pub environment_id: String,
    pub dedupe_key: String,
    pub label: Option<String>,
    pub plan: Option<String>,
    pub weight: f64,
    pub weight_share: f64,
    pub used_percent: f64,
    pub remaining_percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolRefillForecast {
    pub account_id: String,
    pub at: DateTime<Utc>,
    /// Percentage of the total weighted pool expected to refill at `at`.
    pub restored_pool_percent: f64,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoolPace {
    pub status: PaceStatus,
    pub gap_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountPoolSummary {
    pub provider: String,
    pub segments: Vec<AccountPoolSegment>,
    pub total_weight: f64,
    pub weighted_used_percent: f64,
    pub weighted_remaining_percent: f64,
    pub pace: Option<PoolPace>,
    pub next_refill: Option<PoolRefillForecast>,
}

pub struct AccountPoolAggregator;

impl AccountPoolAggregator {
    /// Aggregate enabled accounts, deduplicating the same identity across environments.
    /// Duplicate rows are represented by the enabled row with the freshest healthy snapshot.
    pub fn aggregate(
        provider: &str,
        accounts: &[ProviderAccount],
        snapshots: &HashMap<String, QuotaSnapshot>,
        now: DateTime<Utc>,
    ) -> AccountPoolSummary {
        let mut by_identity: HashMap<String, ProviderAccount> = HashMap::new();
        for account in accounts
            .iter()
            .filter(|account| account.provider == provider && account.enabled)
        {
            let key = account.dedupe_identity_key();
            by_identity
                .entry(key)
                .and_modify(|existing| {
                    let existing_snapshot = snapshots.get(&existing.id);
                    let challenger_snapshot = snapshots.get(&account.id);
                    let challenger_better = match (existing_snapshot, challenger_snapshot) {
                        (Some(old), Some(new)) => {
                            new.checked_at > old.checked_at
                                || (account.health_state == ProviderHealthState::Ok
                                    && existing.health_state != ProviderHealthState::Ok)
                        }
                        (None, Some(_)) => true,
                        (Some(_), None) => false,
                        (None, None) => account.updated_at > existing.updated_at,
                    };
                    if challenger_better {
                        *existing = account.clone();
                    }
                })
                .or_insert_with(|| account.clone());
        }

        let mut raw_segments = Vec::new();
        for account in by_identity.values() {
            let Some(snapshot) = snapshots.get(&account.id) else {
                continue;
            };
            let Some(window) = snapshot.worst_window() else {
                continue;
            };
            raw_segments.push((account.clone(), snapshot.clone(), window.clone()));
        }

        let total_weight: f64 = raw_segments
            .iter()
            .map(|(account, _, _)| plan_weight(account.plan.as_deref()))
            .sum();
        let total_weight = if total_weight > 0.0 {
            total_weight
        } else {
            1.0
        };

        let mut weighted_used = 0.0;
        let mut weighted_elapsed = 0.0;
        let mut pace_samples = 0usize;
        let mut segments = Vec::new();
        let mut refills = Vec::new();

        for (account, _snapshot, window) in raw_segments {
            let weight = plan_weight(account.plan.as_deref());
            let share = weight / total_weight;
            weighted_used += window.used_percent * share;
            if let (Some(duration_mins), Some(reset_at)) =
                (window.window_duration_mins, window.resets_at)
            {
                if duration_mins > 0 && reset_at > now {
                    let total_ms = i64::from(duration_mins) * 60_000;
                    let remaining_ms = (reset_at - now).num_milliseconds().clamp(0, total_ms);
                    let elapsed_share = 1.0 - remaining_ms as f64 / total_ms as f64;
                    weighted_elapsed += elapsed_share * 100.0 * share;
                    pace_samples += 1;
                }
            }
            if let Some(reset_at) = window.resets_at {
                if reset_at > now && window.used_percent > 0.0 {
                    let restored = window.used_percent * share;
                    refills.push(PoolRefillForecast {
                        account_id: account.id.clone(),
                        at: reset_at,
                        restored_pool_percent: restored,
                        summary: format!("Refill +{restored:.0}% of pool at {reset_at}"),
                    });
                }
            }
            segments.push(AccountPoolSegment {
                account_id: account.id.clone(),
                environment_id: account.environment_id.clone(),
                dedupe_key: account.dedupe_identity_key(),
                label: account.label.clone(),
                plan: account.plan.clone(),
                weight,
                weight_share: share,
                used_percent: window.used_percent,
                remaining_percent: window.remaining_percent(),
                resets_at: window.resets_at,
            });
        }

        segments.sort_by(|a, b| a.account_id.cmp(&b.account_id));
        refills.sort_by_key(|forecast| forecast.at);
        let pace = if pace_samples > 0 {
            let gap = weighted_used - weighted_elapsed;
            let status = if gap > 5.0 {
                PaceStatus::Ahead
            } else if gap < -5.0 {
                PaceStatus::Under
            } else {
                PaceStatus::On
            };
            Some(PoolPace {
                status,
                gap_percent: gap,
            })
        } else {
            None
        };

        AccountPoolSummary {
            provider: provider.to_string(),
            segments,
            total_weight,
            weighted_used_percent: weighted_used.clamp(0.0, 100.0),
            weighted_remaining_percent: (100.0 - weighted_used).clamp(0.0, 100.0),
            pace,
            next_refill: refills.into_iter().next(),
        }
    }
}

/// Weight plans by approximate session capacity. Public examples use
/// Plus/Pro/Pro100/Pro200-style tiers; unknown plans conservatively weight as one seat.
pub fn plan_weight(plan: Option<&str>) -> f64 {
    let Some(plan) = plan.map(str::to_ascii_lowercase) else {
        return 1.0;
    };
    if plan.contains("pro200") || plan.contains("ultra") {
        20.0
    } else if plan.contains("pro100")
        || plan.contains("max")
        || (plan.contains("pro") && !plan.contains("plus"))
    {
        5.0
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::types::{
        AuthKind, PoolStrategy, ProviderHealthState, QuotaUnit, QuotaWindow, QuotaWindowKind,
    };

    fn account(id: &str, env: &str, email: Option<&str>, plan: &str) -> ProviderAccount {
        let now = Utc::now();
        ProviderAccount {
            id: id.into(),
            provider: "codex".into(),
            environment_id: env.into(),
            label: Some(id.into()),
            email: email.map(str::to_string),
            workspace_id: None,
            plan: Some(plan.into()),
            auth_kind: AuthKind::SubscriptionOAuth,
            credential_ref: None,
            credential_fingerprint: email.map(|value| format!("fp-{value}")),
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

    fn snapshot(account_id: &str, used: f64, reset_mins: i64) -> QuotaSnapshot {
        let now = Utc::now();
        QuotaSnapshot {
            provider_account_id: account_id.into(),
            checked_at: now,
            windows: vec![QuotaWindow {
                id: "primary".into(),
                kind: QuotaWindowKind::Session,
                label: "Session".into(),
                used_percent: used,
                resets_at: Some(now + Duration::minutes(reset_mins)),
                window_duration_mins: Some(300),
                model_ids: None,
                provider_ids: None,
                unit: QuotaUnit::PercentOnly,
                used_amount: None,
                limit_amount: None,
            }],
            reset_credits: None,
            zero_spend_cap: false,
            evidence: crate::types::ProbeEvidence::NativeExact,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        }
    }

    #[test]
    fn dedupes_same_email_across_environments_and_weights_plans() {
        let now = Utc::now();
        let accounts = vec![
            account("a-desktop", "desktop", Some("dev@example.com"), "plus"),
            account("a-vps", "vps", Some("dev@example.com"), "plus"),
            account("b", "vps", Some("other@example.com"), "pro200"),
        ];
        let mut snapshots = HashMap::new();
        snapshots.insert("a-vps".to_string(), snapshot("a-vps", 50.0, 100));
        snapshots.insert("b".to_string(), snapshot("b", 10.0, 100));
        let pool = AccountPoolAggregator::aggregate("codex", &accounts, &snapshots, now);
        assert_eq!(pool.segments.len(), 2);
        assert!(pool
            .segments
            .iter()
            .any(|segment| segment.account_id == "a-vps"));
        assert_eq!(pool.total_weight, 21.0);
    }
}
