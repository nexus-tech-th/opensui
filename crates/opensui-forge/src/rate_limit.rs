use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

pub const DEFAULT_RESERVE_PERCENT: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RateLimitKey {
    pub provider: String,
    pub host: String,
    pub credential_fingerprint: String,
    pub resource: RateLimitResource,
}

impl RateLimitKey {
    pub fn new(
        provider: impl Into<String>,
        host: impl Into<String>,
        credential_fingerprint: impl Into<String>,
        resource: RateLimitResource,
    ) -> Self {
        Self {
            provider: provider.into(),
            host: host.into(),
            credential_fingerprint: credential_fingerprint.into(),
            resource,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitResource {
    Core,
    Graphql,
    Search,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestClass {
    /// User-visible or safety-critical reads/writes. These may use the reserve but are
    /// still stopped by a hard provider cooldown.
    Critical,
    /// Background watches, backfills, and speculative polling. These must preserve the
    /// configured human/interactive reserve.
    Background,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitSnapshot {
    pub limit: u32,
    pub remaining: u32,
    pub reset_at: Option<DateTime<Utc>>,
    pub observed_at: DateTime<Utc>,
    pub retry_after: Option<DateTime<Utc>>,
    pub used: Option<u32>,
}

impl RateLimitSnapshot {
    pub fn reserve_floor(&self, reserve_percent: u32) -> u32 {
        (u64::from(self.limit) * u64::from(reserve_percent)).div_ceil(100) as u32
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateLimitAdmission {
    Allow,
    Cooldown { resume_at: DateTime<Utc> },
    ReserveProtected { remaining: u32, reserve_floor: u32 },
    Exhausted { reset_at: Option<DateTime<Utc>> },
}

impl RateLimitAdmission {
    pub fn allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

#[derive(Debug, Clone, Default)]
struct CredentialState {
    snapshot: Option<RateLimitSnapshot>,
    cooldown_until: Option<DateTime<Utc>>,
}

/// Credential-scoped admission control for REST/GraphQL quota. This type is deliberately
/// provider-neutral and synchronous so it can be used inside tests and adapters without I/O.
#[derive(Debug, Clone)]
pub struct CredentialRateLimiter {
    reserve_percent: u32,
    states: Arc<Mutex<HashMap<RateLimitKey, CredentialState>>>,
}

impl CredentialRateLimiter {
    pub fn new(reserve_percent: u32) -> Self {
        Self {
            reserve_percent: reserve_percent.min(100),
            states: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn github_default() -> Self {
        Self::new(DEFAULT_RESERVE_PERCENT)
    }

    pub fn reserve_percent(&self) -> u32 {
        self.reserve_percent
    }

    pub fn observe(&self, key: RateLimitKey, snapshot: RateLimitSnapshot) {
        let mut states = self.states.lock().expect("rate limiter lock");
        let entry = states.entry(key).or_default();
        entry.snapshot = Some(snapshot);
    }

    pub fn record_cooldown(&self, key: RateLimitKey, retry_after: DateTime<Utc>) {
        let mut states = self.states.lock().expect("rate limiter lock");
        states.entry(key).or_default().cooldown_until = Some(retry_after);
    }

    pub fn clear_expired_cooldown(&self, key: &RateLimitKey, now: DateTime<Utc>) {
        let mut states = self.states.lock().expect("rate limiter lock");
        if let Some(entry) = states.get_mut(key) {
            if entry.cooldown_until.is_some_and(|until| until <= now) {
                entry.cooldown_until = None;
            }
        }
    }

    pub fn admit(
        &self,
        key: &RateLimitKey,
        class: RequestClass,
        now: DateTime<Utc>,
    ) -> RateLimitAdmission {
        self.clear_expired_cooldown(key, now);
        let states = self.states.lock().expect("rate limiter lock");
        let Some(entry) = states.get(key) else {
            return RateLimitAdmission::Allow;
        };

        if let Some(until) = entry.cooldown_until {
            if until > now {
                return RateLimitAdmission::Cooldown { resume_at: until };
            }
        }

        let Some(snapshot) = &entry.snapshot else {
            return RateLimitAdmission::Allow;
        };

        if let Some(reset_at) = snapshot.reset_at {
            if reset_at <= now {
                return RateLimitAdmission::Allow;
            }
        }

        if snapshot.remaining == 0 {
            return RateLimitAdmission::Exhausted {
                reset_at: snapshot.reset_at,
            };
        }

        if class == RequestClass::Background {
            let floor = snapshot.reserve_floor(self.reserve_percent);
            if snapshot.remaining <= floor {
                return RateLimitAdmission::ReserveProtected {
                    remaining: snapshot.remaining,
                    reserve_floor: floor,
                };
            }
        }

        RateLimitAdmission::Allow
    }

    pub fn snapshot(&self, key: &RateLimitKey) -> Option<RateLimitSnapshot> {
        self.states
            .lock()
            .expect("rate limiter lock")
            .get(key)
            .and_then(|state| state.snapshot.clone())
    }
}

impl Default for CredentialRateLimiter {
    fn default() -> Self {
        Self::github_default()
    }
}

/// Compute a bounded cooldown from a provider `Retry-After` value. Values are capped so a
/// hostile or malformed upstream cannot pause a credential indefinitely.
pub fn cooldown_from_retry_after(now: DateTime<Utc>, retry_after_seconds: u64) -> DateTime<Utc> {
    now + Duration::seconds(retry_after_seconds.min(3600) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(fp: &str) -> RateLimitKey {
        RateLimitKey::new("github", "github.com", fp, RateLimitResource::Core)
    }

    #[test]
    fn background_reads_halt_at_ten_percent_reserve_but_critical_reads_continue() {
        let limiter = CredentialRateLimiter::github_default();
        let now = Utc::now();
        let key = key("cred-a");
        limiter.observe(
            key.clone(),
            RateLimitSnapshot {
                limit: 5000,
                remaining: 500,
                reset_at: Some(now + Duration::minutes(30)),
                observed_at: now,
                retry_after: None,
                used: Some(4500),
            },
        );

        assert!(matches!(
            limiter.admit(&key, RequestClass::Background, now),
            RateLimitAdmission::ReserveProtected {
                remaining: 500,
                reserve_floor: 500
            }
        ));
        assert!(limiter.admit(&key, RequestClass::Critical, now).allowed());
    }

    #[test]
    fn cooldown_is_scoped_to_exact_credential() {
        let limiter = CredentialRateLimiter::github_default();
        let now = Utc::now();
        let a = key("cred-a");
        let b = key("cred-b");
        limiter.record_cooldown(a.clone(), now + Duration::seconds(60));

        assert!(matches!(
            limiter.admit(&a, RequestClass::Critical, now),
            RateLimitAdmission::Cooldown { .. }
        ));
        assert!(limiter.admit(&b, RequestClass::Critical, now).allowed());
    }

    #[test]
    fn zero_remaining_is_exhausted_until_reset() {
        let limiter = CredentialRateLimiter::github_default();
        let now = Utc::now();
        let key = key("cred-a");
        limiter.observe(
            key.clone(),
            RateLimitSnapshot {
                limit: 5000,
                remaining: 0,
                reset_at: Some(now + Duration::minutes(10)),
                observed_at: now,
                retry_after: None,
                used: Some(5000),
            },
        );
        assert!(matches!(
            limiter.admit(&key, RequestClass::Critical, now),
            RateLimitAdmission::Exhausted { .. }
        ));
    }
}
