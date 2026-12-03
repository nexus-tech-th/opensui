use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

pub const RESET_GRACE_SECONDS: i64 = 30;
pub const PROVIDER_FAILURE_HOLD_MINUTES: i64 = 10;
pub const CREDENTIAL_REFUSAL_BASE_MINUTES: i64 = 10;
pub const CREDENTIAL_REFUSAL_MAX_MINUTES: i64 = 60;
pub const RECHECK_INTERVAL_MINUTES: i64 = 15;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UsageLimitKey {
    pub provider: String,
    pub account_id: Option<String>,
    pub model: String,
}

impl UsageLimitKey {
    pub fn new(
        provider: impl Into<String>,
        account_id: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            account_id,
            model: model.into(),
        }
    }

    /// NUL-separated operational key compatible with OpenBot's gate semantics.
    pub fn operational_key(&self) -> String {
        format!(
            "{}\0{}\0{}",
            self.provider,
            self.account_id.as_deref().unwrap_or(""),
            self.model
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GateState {
    Open,
    UsageLimited {
        until: DateTime<Utc>,
    },
    ProviderFailureHold {
        until: DateTime<Utc>,
    },
    CredentialRefusalHold {
        until: DateTime<Utc>,
        refusal_count: u32,
    },
    SharedQuotaLimited {
        until: DateTime<Utc>,
        limited_model: String,
    },
}

impl GateState {
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }
}

#[derive(Debug, Clone)]
struct UsageLimitState {
    reset_at: Option<DateTime<Utc>>,
    shared_quota_group: Option<String>,
    last_recheck_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct CredentialHoldState {
    refusal_count: u32,
    ends_at: DateTime<Utc>,
}

/// Operational usage-limit gate keyed by `(provider, account_id, model)`.
/// It is deliberately injectable with `now` so reset/cooldown behavior is deterministic
/// in tests and durable callers can reconcile the same rules after restart.
#[derive(Debug, Default)]
pub struct UsageLimitGate {
    usage_limits: HashMap<UsageLimitKey, UsageLimitState>,
    failure_holds: HashMap<UsageLimitKey, DateTime<Utc>>,
    credential_holds: HashMap<UsageLimitKey, CredentialHoldState>,
}

impl UsageLimitGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reached(
        &mut self,
        key: UsageLimitKey,
        reset_at: Option<DateTime<Utc>>,
        shared_quota_group: Option<String>,
    ) {
        self.usage_limits.insert(
            key,
            UsageLimitState {
                reset_at,
                shared_quota_group,
                last_recheck_at: None,
            },
        );
    }

    pub fn record_provider_failure(&mut self, key: UsageLimitKey, now: DateTime<Utc>) {
        self.failure_holds
            .insert(key, now + Duration::minutes(PROVIDER_FAILURE_HOLD_MINUTES));
    }

    /// Credential refusals use exponential holds: 10m, 20m, 40m, then capped at 60m.
    pub fn record_credential_refusal(
        &mut self,
        key: UsageLimitKey,
        now: DateTime<Utc>,
    ) -> DateTime<Utc> {
        let prior = self.credential_holds.get(&key);
        let count = prior.map(|state| state.refusal_count).unwrap_or(0) + 1;
        let minutes = (CREDENTIAL_REFUSAL_BASE_MINUTES * 2i64.saturating_pow(count - 1))
            .min(CREDENTIAL_REFUSAL_MAX_MINUTES);
        let ends_at = now + Duration::minutes(minutes);
        self.credential_holds.insert(
            key,
            CredentialHoldState {
                refusal_count: count,
                ends_at,
            },
        );
        ends_at
    }

    pub fn check(&mut self, key: &UsageLimitKey, now: DateTime<Utc>) -> GateState {
        self.check_with_shared_group(key, None, now)
    }

    pub fn check_with_shared_group(
        &mut self,
        key: &UsageLimitKey,
        shared_quota_group: Option<&str>,
        now: DateTime<Utc>,
    ) -> GateState {
        if let Some(until) = self.credential_holds.get(key).map(|state| state.ends_at) {
            if until > now {
                let refusal_count = self
                    .credential_holds
                    .get(key)
                    .map(|state| state.refusal_count)
                    .unwrap_or(0);
                return GateState::CredentialRefusalHold {
                    until,
                    refusal_count,
                };
            }
            self.credential_holds.remove(key);
        }

        if let Some(until) = self.failure_holds.get(key).copied() {
            if until > now {
                return GateState::ProviderFailureHold { until };
            }
            self.failure_holds.remove(key);
        }

        if let Some(state) = self.usage_limits.get(key).cloned() {
            if let Some(reset_at) = state.reset_at {
                let until = reset_at + Duration::seconds(RESET_GRACE_SECONDS);
                if until > now {
                    return GateState::UsageLimited { until };
                }
                self.usage_limits.remove(key);
            } else {
                return GateState::UsageLimited {
                    until: now + Duration::minutes(RECHECK_INTERVAL_MINUTES),
                };
            }
        }

        if let (Some(account_id), Some(group)) = (&key.account_id, shared_quota_group) {
            let mut found: Option<(DateTime<Utc>, String)> = None;
            for (other, state) in &self.usage_limits {
                if other == key || other.account_id.as_ref() != Some(account_id) {
                    continue;
                }
                if state.shared_quota_group.as_deref() != Some(group) {
                    continue;
                }
                if let Some(reset_at) = state.reset_at {
                    let until = reset_at + Duration::seconds(RESET_GRACE_SECONDS);
                    if until > now && found.as_ref().is_none_or(|(current, _)| until > *current) {
                        found = Some((until, other.model.clone()));
                    }
                }
            }
            if let Some((until, limited_model)) = found {
                return GateState::SharedQuotaLimited {
                    until,
                    limited_model,
                };
            }
        }

        GateState::Open
    }

    pub fn mark_rechecked(&mut self, key: &UsageLimitKey, now: DateTime<Utc>) {
        if let Some(state) = self.usage_limits.get_mut(key) {
            state.last_recheck_at = Some(now);
        }
    }

    pub fn recheck_due(&self, key: &UsageLimitKey, now: DateTime<Utc>) -> bool {
        self.usage_limits.get(key).is_some_and(|state| {
            state
                .last_recheck_at
                .is_none_or(|last| now - last >= Duration::minutes(RECHECK_INTERVAL_MINUTES))
        })
    }

    pub fn account_reset(&mut self, provider: &str, account_id: &str) {
        self.usage_limits.retain(|key, _| {
            !(key.provider == provider && key.account_id.as_deref() == Some(account_id))
        });
        self.failure_holds.retain(|key, _| {
            !(key.provider == provider && key.account_id.as_deref() == Some(account_id))
        });
    }

    pub fn credential_changed(&mut self, provider: &str, account_id: &str) {
        self.account_reset(provider, account_id);
        self.credential_holds.retain(|key, _| {
            !(key.provider == provider && key.account_id.as_deref() == Some(account_id))
        });
    }

    pub fn len(&self) -> usize {
        self.usage_limits.len() + self.failure_holds.len() + self.credential_holds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(model: &str) -> UsageLimitKey {
        UsageLimitKey::new("codex", Some("acct".into()), model)
    }

    #[test]
    fn reset_grace_prevents_early_release() {
        let now = Utc::now();
        let reset = now + Duration::minutes(1);
        let mut gate = UsageLimitGate::new();
        gate.reached(key("gpt"), Some(reset), Some("shared".into()));
        assert!(matches!(
            gate.check(&key("gpt"), reset + Duration::seconds(29)),
            GateState::UsageLimited { .. }
        ));
        assert!(gate
            .check(&key("gpt"), reset + Duration::seconds(31))
            .is_open());
    }

    #[test]
    fn credential_refusal_is_exponential_and_capped() {
        let now = Utc::now();
        let mut gate = UsageLimitGate::new();
        let first = gate.record_credential_refusal(key("gpt"), now);
        assert_eq!((first - now).num_minutes(), 10);
        let second = gate.record_credential_refusal(key("gpt"), now);
        assert_eq!((second - now).num_minutes(), 20);
        gate.record_credential_refusal(key("gpt"), now);
        let fourth = gate.record_credential_refusal(key("gpt"), now);
        assert_eq!((fourth - now).num_minutes(), 60);
    }

    #[test]
    fn shared_quota_group_blocks_sibling_model() {
        let now = Utc::now();
        let reset = now + Duration::minutes(5);
        let mut gate = UsageLimitGate::new();
        gate.reached(key("gemini-pro"), Some(reset), Some("acct-quota".into()));
        let state = gate.check_with_shared_group(&key("gemini-flash"), Some("acct-quota"), now);
        assert!(matches!(state, GateState::SharedQuotaLimited { .. }));
    }
}
