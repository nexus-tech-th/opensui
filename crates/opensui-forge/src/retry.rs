use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::ForgeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryClass {
    RetryableTransport,
    RetryAfterRequired,
    AuthFatal,
    NotFoundFatal,
    ValidationFatal,
    Unknown,
}

pub fn classify_provider_error(error: &ForgeError) -> RetryClass {
    match error {
        ForgeError::RateLimited { .. } => RetryClass::RetryAfterRequired,
        ForgeError::Transport(_) => RetryClass::RetryableTransport,
        ForgeError::Unauthorized { .. } => RetryClass::AuthFatal,
        ForgeError::NotFound(_) => RetryClass::NotFoundFatal,
        ForgeError::InvalidInput(_)
        | ForgeError::MalformedData(_)
        | ForgeError::UnprocessableEntity { .. }
        | ForgeError::PaginationIncomplete { .. } => RetryClass::ValidationFatal,
        _ => RetryClass::Unknown,
    }
}

/// Deterministic bounded exponential backoff with jitter-free unit-test behavior.
pub fn backoff_at(now: DateTime<Utc>, attempt: u32, base_seconds: u64) -> DateTime<Utc> {
    let exponent = attempt.saturating_sub(1).min(6);
    let seconds = base_seconds.saturating_mul(1u64 << exponent).min(3600);
    now + Duration::seconds(seconds as i64)
}

pub fn idempotency_key(parts: &[&str]) -> String {
    crate::types::sha256_hex(parts.join("|").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded() {
        let now = Utc::now();
        assert_eq!(backoff_at(now, 1, 30), now + Duration::seconds(30));
        assert_eq!(backoff_at(now, 2, 30), now + Duration::seconds(60));
        assert_eq!(backoff_at(now, 99, 30), now + Duration::seconds(1920));
        assert_eq!(backoff_at(now, 99, 60), now + Duration::seconds(3600));
    }
}
