use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};

use crate::error::{ForgeError, ForgeResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedResponse {
    pub etag: String,
    pub body: serde_json::Value,
    pub status: u16,
    pub stored_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheFetch {
    Fresh {
        etag: Option<String>,
        status: u16,
        body: serde_json::Value,
    },
    NotModified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheRead {
    Fresh(serde_json::Value),
    Revalidated(CachedResponse),
}

/// Provider-neutral in-memory ETag cache. GitHub does not count a conditional request
/// that receives `304 Not Modified` against the primary REST quota, so watchers use this
/// path before parsing or persisting anything.
#[derive(Debug, Clone, Default)]
pub struct ETagCache {
    entries: Arc<Mutex<HashMap<String, CachedResponse>>>,
    in_flight: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl ETagCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn etag_for(&self, key: &str) -> Option<String> {
        self.entries
            .lock()
            .expect("etag cache lock")
            .get(key)
            .map(|entry| entry.etag.clone())
    }

    pub fn get(&self, key: &str) -> Option<CachedResponse> {
        self.entries
            .lock()
            .expect("etag cache lock")
            .get(key)
            .cloned()
    }

    pub fn store(
        &self,
        key: &str,
        etag: impl Into<String>,
        status: u16,
        body: serde_json::Value,
    ) -> CachedResponse {
        let entry = CachedResponse {
            etag: etag.into(),
            body,
            status,
            stored_at: Utc::now(),
        };
        self.entries
            .lock()
            .expect("etag cache lock")
            .insert(key.to_string(), entry.clone());
        entry
    }

    pub fn invalidate(&self, key: &str) {
        self.entries.lock().expect("etag cache lock").remove(key);
    }

    /// Coalesce concurrent reads for the same cache key. The first caller performs the
    /// provider read; concurrent callers wait and then reuse the fresh cache entry when possible.
    pub async fn get_or_fetch<F, Fut>(&self, key: &str, fetch: F) -> ForgeResult<CacheRead>
    where
        F: FnOnce(Option<String>) -> Fut + Send,
        Fut: std::future::Future<Output = ForgeResult<CacheFetch>> + Send,
    {
        let key_lock = {
            let mut in_flight = self.in_flight.lock().expect("etag in-flight lock");
            in_flight
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = key_lock.lock().await;

        let prior = self.get(key);
        let response = fetch(prior.as_ref().map(|entry| entry.etag.clone())).await?;
        match response {
            CacheFetch::Fresh { etag, status, body } => {
                let entry = if let Some(etag) = etag {
                    self.store(key, etag, status, body.clone())
                } else {
                    self.invalidate(key);
                    CachedResponse {
                        etag: String::new(),
                        body: body.clone(),
                        status,
                        stored_at: Utc::now(),
                    }
                };
                Ok(CacheRead::Fresh(entry.body))
            }
            CacheFetch::NotModified => {
                let entry = prior.ok_or_else(|| {
                    ForgeError::MalformedData(
                        "provider returned 304 for a key with no cached response".into(),
                    )
                })?;
                Ok(CacheRead::Revalidated(entry))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_reuses_etag_body_on_304() {
        let cache = ETagCache::new();
        cache.store(
            "github:core:org/repo:pr:42",
            "W/\"v1\"",
            200,
            serde_json::json!({"head":"abc"}),
        );
        assert_eq!(
            cache.etag_for("github:core:org/repo:pr:42"),
            Some("W/\"v1\"".into())
        );

        let cached = cache.get("github:core:org/repo:pr:42").unwrap();
        assert_eq!(cached.body["head"], "abc");
    }

    #[tokio::test]
    async fn not_modified_revalidates_cached_body() {
        let cache = ETagCache::new();
        cache.store("k", "etag-1", 200, serde_json::json!({"x":1}));
        let read = cache
            .get_or_fetch("k", |etag| async move {
                assert_eq!(etag.as_deref(), Some("etag-1"));
                Ok(CacheFetch::NotModified)
            })
            .await
            .unwrap();
        match read {
            CacheRead::Revalidated(entry) => assert_eq!(entry.body, serde_json::json!({"x":1})),
            other => panic!("expected revalidated cache read, got {other:?}"),
        }
    }
}
