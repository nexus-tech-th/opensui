use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct TokenBucketConfig {
    pub capacity: u32,
    pub refill_per_second: f64,
}

impl TokenBucketConfig {
    pub fn new(capacity: u32, refill_per_second: f64) -> Self {
        Self {
            capacity,
            refill_per_second,
        }
    }
}

#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

/// In-memory per-IP/per-mailbox token bucket. Keys live only in memory for abuse
/// control and are never exported through metrics or logs by this type.
#[derive(Debug)]
pub struct TokenBucketRateLimiter {
    config: TokenBucketConfig,
    buckets: Mutex<HashMap<String, TokenBucket>>,
    checks: AtomicU64,
}

impl TokenBucketRateLimiter {
    pub fn new(config: TokenBucketConfig) -> Self {
        Self {
            config,
            buckets: Mutex::new(HashMap::new()),
            checks: AtomicU64::new(0),
        }
    }

    pub fn check(&self, key: &str) -> bool {
        self.check_many(key, 1)
    }

    pub fn check_many(&self, key: &str, cost: u32) -> bool {
        let now = Instant::now();
        let mut guard = self.buckets.lock().expect("rate limiter lock");
        if self.checks.fetch_add(1, Ordering::Relaxed) % 1024 == 1023 {
            guard.retain(|_, bucket| {
                now.duration_since(bucket.last_refill) <= Duration::from_secs(600)
            });
        }
        let bucket = guard.entry(key.to_string()).or_insert(TokenBucket {
            tokens: self.config.capacity as f64,
            last_refill: now,
        });
        let elapsed = now.duration_since(bucket.last_refill).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.config.refill_per_second)
            .min(self.config.capacity as f64);
        bucket.last_refill = now;
        if bucket.tokens >= f64::from(cost) {
            bucket.tokens -= f64::from(cost);
            true
        } else {
            false
        }
    }

    pub fn evict_idle_entries(&self, max_idle: Duration) {
        let now = Instant::now();
        self.buckets
            .lock()
            .expect("rate limiter lock")
            .retain(|_, bucket| now.duration_since(bucket.last_refill) <= max_idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_bucket_allows_burst_then_limits() {
        let limiter = TokenBucketRateLimiter::new(TokenBucketConfig::new(2, 0.0));
        assert!(limiter.check("ip"));
        assert!(limiter.check("ip"));
        assert!(!limiter.check("ip"));
        assert!(limiter.check("other"));
    }
}
