use chrono::{DateTime, Utc};
use opensui_forge::{
    cooldown_from_retry_after, CacheFetch, CacheRead, CredentialRateLimiter, ETagCache, ForgeError,
    ForgeResult, RateLimitAdmission, RateLimitKey, RateLimitResource, RateLimitSnapshot,
    RequestClass,
};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, IF_NONE_MATCH, USER_AGENT};
use reqwest::{Method, StatusCode};

use crate::auth::GitHubCredential;

pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const USER_AGENT_VALUE: &str = "opensui-github/0.1 (+https://github.com/nexus-tech-th/opensui)";

/// Production reqwest REST/GraphQL transport with ETag conditional reads and
/// credential-scoped quota admission. No response body or error message includes the token.
#[derive(Clone)]
pub struct GitHubRestClient {
    client: reqwest::Client,
    api_base: String,
    host: String,
    credential: Option<GitHubCredential>,
    credential_fingerprint: String,
    cache: ETagCache,
    rate_limiter: CredentialRateLimiter,
}

impl std::fmt::Debug for GitHubRestClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubRestClient")
            .field("api_base", &self.api_base)
            .field("host", &self.host)
            .field("credential_fingerprint", &self.credential_fingerprint)
            .finish_non_exhaustive()
    }
}

impl GitHubRestClient {
    pub fn new(
        api_base: impl Into<String>,
        host: impl Into<String>,
        credential: Option<GitHubCredential>,
    ) -> ForgeResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT_VALUE)
            .build()
            .map_err(|err| ForgeError::Transport(err.to_string()))?;
        let credential_fingerprint = credential
            .as_ref()
            .map(|credential| credential.reference.fingerprint.clone())
            .unwrap_or_else(|| "anonymous".into());
        Ok(Self {
            client,
            api_base: api_base.into().trim_end_matches('/').to_string(),
            host: host.into(),
            credential,
            credential_fingerprint,
            cache: ETagCache::new(),
            rate_limiter: CredentialRateLimiter::github_default(),
        })
    }

    pub fn github_com(credential: Option<GitHubCredential>) -> ForgeResult<Self> {
        Self::new(GITHUB_API_BASE, "github.com", credential)
    }

    pub fn with_cache(mut self, cache: ETagCache) -> Self {
        self.cache = cache;
        self
    }

    pub fn with_rate_limiter(mut self, rate_limiter: CredentialRateLimiter) -> Self {
        self.rate_limiter = rate_limiter;
        self
    }

    pub fn cache(&self) -> &ETagCache {
        &self.cache
    }

    pub fn rate_limiter(&self) -> &CredentialRateLimiter {
        &self.rate_limiter
    }

    pub fn rate_key(&self, resource: RateLimitResource) -> RateLimitKey {
        RateLimitKey::new(
            "github",
            self.host.clone(),
            self.credential_fingerprint.clone(),
            resource,
        )
    }

    pub async fn get_json_conditional(
        &self,
        path: &str,
        cache_key: &str,
        class: RequestClass,
    ) -> ForgeResult<CacheRead> {
        let credential_scoped_key = format!("{}:{cache_key}", self.credential_fingerprint);
        self.cache
            .get_or_fetch(&credential_scoped_key, |etag| async move {
                self.get_json_once(path, etag, class, RateLimitResource::Core)
                    .await
            })
            .await
    }

    pub async fn get_json(
        &self,
        path: &str,
        class: RequestClass,
    ) -> ForgeResult<serde_json::Value> {
        match self
            .get_json_conditional(path, &format!("github:{}:{}", self.host, path), class)
            .await?
        {
            CacheRead::Fresh(body) => Ok(body),
            CacheRead::Revalidated(entry) => Ok(entry.body),
        }
    }

    pub async fn get_paginated(
        &self,
        path: &str,
        cache_key_prefix: &str,
        class: RequestClass,
        max_pages: u32,
    ) -> ForgeResult<Vec<serde_json::Value>> {
        let mut items = Vec::new();
        let mut page = 1u32;
        loop {
            let separator = if path.contains('?') { '&' } else { '?' };
            let page_path = format!("{path}{separator}per_page=100&page={page}");
            let cache_key = format!("{cache_key_prefix}:page:{page}");
            let body = match self
                .get_json_conditional(&page_path, &cache_key, class)
                .await?
            {
                CacheRead::Fresh(body) => body,
                CacheRead::Revalidated(entry) => entry.body,
            };
            let Some(array) = body.as_array() else {
                return Err(ForgeError::MalformedData(format!(
                    "paginated github endpoint `{path}` did not return a json array"
                )));
            };
            let count = array.len();
            items.extend(array.iter().cloned());
            if count < 100 {
                break;
            }
            page += 1;
            if page > max_pages {
                return Err(ForgeError::MalformedData(format!(
                    "paginated github endpoint `{path}` exceeded safety page cap {max_pages}"
                )));
            }
        }
        Ok(items)
    }

    /// Fresh uncached JSON GET. Security-sensitive idempotency scans must not reuse an
    /// ETag-cached page because a crash-recovery marker may have appeared after that cache entry.
    pub async fn get_json_uncached(
        &self,
        path: &str,
        class: RequestClass,
    ) -> ForgeResult<serde_json::Value> {
        Ok(self.get_json_uncached_with_headers(path, class).await?.0)
    }

    pub(crate) async fn get_json_uncached_with_headers(
        &self,
        path: &str,
        class: RequestClass,
    ) -> ForgeResult<(serde_json::Value, HeaderMap)> {
        let resource = RateLimitResource::Core;
        self.admit(resource, class)?;
        let mut request = self.client.get(self.url_for(path));
        request = self.authenticated(request);
        let response = request
            .send()
            .await
            .map_err(|err| ForgeError::Transport(err.to_string()))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.observe_rate_headers(resource, &headers);
        if status == StatusCode::TOO_MANY_REQUESTS || is_hard_rate_limit(status, &headers) {
            self.record_retry_cooldown(resource, &headers);
            return Err(rate_limited_error(&headers));
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(api_error(status, body));
        }
        let body = response.json::<serde_json::Value>().await.map_err(|err| {
            ForgeError::MalformedData(format!("invalid github json response: {err}"))
        })?;
        Ok((body, headers))
    }

    async fn get_json_once(
        &self,
        path: &str,
        etag: Option<String>,
        class: RequestClass,
        resource: RateLimitResource,
    ) -> ForgeResult<CacheFetch> {
        self.admit(resource, class)?;
        let url = self.url_for(path);
        let mut request = self.client.get(url);
        request = self.authenticated(request);
        if let Some(etag) = etag {
            if !etag.is_empty() {
                request = request.header(IF_NONE_MATCH, etag);
            }
        }
        let response = request
            .send()
            .await
            .map_err(|err| ForgeError::Transport(err.to_string()))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.observe_rate_headers(resource, &headers);

        if status == StatusCode::NOT_MODIFIED {
            return Ok(CacheFetch::NotModified);
        }
        if status == StatusCode::TOO_MANY_REQUESTS || is_hard_rate_limit(status, &headers) {
            self.record_retry_cooldown(resource, &headers);
            return Err(rate_limited_error(&headers));
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(api_error(status, body));
        }
        let etag = headers
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response.json::<serde_json::Value>().await.map_err(|err| {
            ForgeError::MalformedData(format!("invalid github json response: {err}"))
        })?;
        Ok(CacheFetch::Fresh {
            etag,
            status: status.as_u16(),
            body,
        })
    }

    pub async fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> ForgeResult<serde_json::Value> {
        self.send_json(Method::POST, path, Some(body), RateLimitResource::Core)
            .await
    }

    pub async fn patch_json(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> ForgeResult<serde_json::Value> {
        self.send_json(Method::PATCH, path, Some(body), RateLimitResource::Core)
            .await
    }

    pub async fn put_json(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> ForgeResult<serde_json::Value> {
        self.send_json(Method::PUT, path, Some(body), RateLimitResource::Core)
            .await
    }

    pub async fn post_empty(&self, path: &str) -> ForgeResult<serde_json::Value> {
        self.send_json(Method::POST, path, None, RateLimitResource::Core)
            .await
    }

    async fn send_json(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
        resource: RateLimitResource,
    ) -> ForgeResult<serde_json::Value> {
        self.admit(resource, RequestClass::Critical)?;
        let mut request = self.client.request(method, self.url_for(path));
        request = self.authenticated(request);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .map_err(|err| ForgeError::Transport(err.to_string()))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.observe_rate_headers(resource, &headers);
        if status == StatusCode::TOO_MANY_REQUESTS || is_hard_rate_limit(status, &headers) {
            self.record_retry_cooldown(resource, &headers);
            return Err(rate_limited_error(&headers));
        }
        let body_text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(api_error(status, body_text));
        }
        if body_text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&body_text).map_err(|err| {
            ForgeError::MalformedData(format!("invalid github json response: {err}"))
        })
    }

    pub async fn get_text(&self, path: &str, class: RequestClass) -> ForgeResult<String> {
        self.admit(RateLimitResource::Core, class)?;
        let mut request = self.client.get(self.url_for(path));
        request = self.authenticated(request);
        let response = request
            .send()
            .await
            .map_err(|err| ForgeError::Transport(err.to_string()))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.observe_rate_headers(RateLimitResource::Core, &headers);
        if status == StatusCode::TOO_MANY_REQUESTS || is_hard_rate_limit(status, &headers) {
            self.record_retry_cooldown(RateLimitResource::Core, &headers);
            return Err(rate_limited_error(&headers));
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(api_error(status, body));
        }
        response
            .text()
            .await
            .map_err(|err| ForgeError::Transport(err.to_string()))
    }

    pub async fn graphql(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> ForgeResult<serde_json::Value> {
        let payload = serde_json::json!({
            "query": query,
            "variables": variables,
        });
        self.admit(RateLimitResource::Graphql, RequestClass::Critical)?;
        let mut request = self.client.post(self.url_for("/graphql"));
        request = self.authenticated(request).json(&payload);
        let response = request
            .send()
            .await
            .map_err(|err| ForgeError::Transport(err.to_string()))?;
        let status = response.status();
        let headers = response.headers().clone();
        self.observe_rate_headers(RateLimitResource::Graphql, &headers);
        if status == StatusCode::TOO_MANY_REQUESTS || is_hard_rate_limit(status, &headers) {
            self.record_retry_cooldown(RateLimitResource::Graphql, &headers);
            return Err(rate_limited_error(&headers));
        }
        let body: serde_json::Value = response.json().await.map_err(|err| {
            ForgeError::MalformedData(format!("invalid github graphql json: {err}"))
        })?;
        if !status.is_success() {
            return Err(api_error(status, body.to_string()));
        }
        if let Some(errors) = body.get("errors").and_then(|value| value.as_array()) {
            if !errors.is_empty() {
                return Err(ForgeError::Transport(format!(
                    "github graphql errors: {}",
                    concise_json(&serde_json::Value::Array(errors.clone()), 500)
                )));
            }
        }
        body.get("data")
            .cloned()
            .ok_or_else(|| ForgeError::MalformedData("github graphql response missing data".into()))
    }

    fn admit(&self, resource: RateLimitResource, class: RequestClass) -> ForgeResult<()> {
        let key = self.rate_key(resource);
        match self.rate_limiter.admit(&key, class, Utc::now()) {
            RateLimitAdmission::Allow => Ok(()),
            RateLimitAdmission::Cooldown { resume_at } => Err(ForgeError::RateLimited {
                retry_after_seconds: (resume_at - Utc::now()).num_seconds().max(1) as u64,
            }),
            RateLimitAdmission::ReserveProtected { .. } => Err(ForgeError::RateLimited {
                retry_after_seconds: 60,
            }),
            RateLimitAdmission::Exhausted { reset_at } => Err(ForgeError::RateLimited {
                retry_after_seconds: reset_at
                    .map(|reset| (reset - Utc::now()).num_seconds().max(1) as u64)
                    .unwrap_or(60),
            }),
        }
    }

    fn observe_rate_headers(&self, resource: RateLimitResource, headers: &HeaderMap) {
        let limit = header_u32(headers, "x-ratelimit-limit");
        let remaining = header_u32(headers, "x-ratelimit-remaining");
        let used = header_u32(headers, "x-ratelimit-used");
        let reset_at = header_u64(headers, "x-ratelimit-reset")
            .and_then(|seconds| DateTime::from_timestamp(seconds as i64, 0));
        if let (Some(limit), Some(remaining)) = (limit, remaining) {
            self.rate_limiter.observe(
                self.rate_key(resource),
                RateLimitSnapshot {
                    limit,
                    remaining,
                    reset_at,
                    observed_at: Utc::now(),
                    retry_after: retry_after_at(headers),
                    used,
                },
            );
        }
    }

    fn record_retry_cooldown(&self, resource: RateLimitResource, headers: &HeaderMap) {
        let retry_at =
            retry_after_at(headers).unwrap_or_else(|| cooldown_from_retry_after(Utc::now(), 60));
        self.rate_limiter
            .record_cooldown(self.rate_key(resource), retry_at);
    }

    fn authenticated(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut request = request.header(USER_AGENT, USER_AGENT_VALUE);
        if let Some(credential) = &self.credential {
            if let Ok(value) = HeaderValue::from_str(&format!("Bearer {}", credential.token())) {
                request = request.header(AUTHORIZATION, value);
            }
        }
        request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    fn url_for(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!(
                "{}{}",
                self.api_base,
                if path.starts_with('/') {
                    path.to_string()
                } else {
                    format!("/{path}")
                }
            )
        }
    }
}

fn header_u32(headers: &HeaderMap, name: &str) -> Option<u32> {
    headers.get(name)?.to_str().ok()?.parse().ok()
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.parse().ok()
}

fn retry_after_at(headers: &HeaderMap) -> Option<DateTime<Utc>> {
    let seconds = header_u64(headers, "retry-after")?;
    Some(cooldown_from_retry_after(Utc::now(), seconds))
}

fn is_hard_rate_limit(status: StatusCode, headers: &HeaderMap) -> bool {
    status == StatusCode::FORBIDDEN
        && (header_u32(headers, "x-ratelimit-remaining") == Some(0)
            || headers.get("retry-after").is_some())
}

fn rate_limited_error(headers: &HeaderMap) -> ForgeError {
    let retry_after_seconds = header_u64(headers, "retry-after")
        .or_else(|| {
            header_u64(headers, "x-ratelimit-reset").map(|reset| {
                let now = Utc::now().timestamp().max(0) as u64;
                reset.saturating_sub(now).max(1)
            })
        })
        .unwrap_or(60);
    ForgeError::RateLimited {
        retry_after_seconds,
    }
}

fn api_error(status: StatusCode, body: String) -> ForgeError {
    let concise = body.chars().take(500).collect::<String>();
    match status.as_u16() {
        401 | 403 => ForgeError::Unauthorized { scope: concise },
        404 => ForgeError::NotFound(concise),
        422 => ForgeError::UnprocessableEntity { message: concise },
        _ => ForgeError::Transport(format!(
            "github api status {}: {}",
            status.as_u16(),
            concise
        )),
    }
}

fn concise_json(value: &serde_json::Value, max_chars: usize) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "[]".into())
        .chars()
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::GitHubCredential;
    use opensui_forge::AuthorAssociation;
    use opensui_forge::CredentialReference;

    #[test]
    fn client_does_not_expose_token_in_debug() {
        let credential = GitHubCredential::new(
            "ghp_secret_token_12345678901234567890",
            CredentialReference {
                secret_ref: "test".into(),
                fingerprint: "fp".into(),
                account_kind: "token".into(),
                actor_login: "actor".into(),
                scopes: vec![],
            },
        );
        let client =
            GitHubRestClient::new("http://127.0.0.1", "github.test", Some(credential)).unwrap();
        let debug = format!("{client:?}");
        assert!(!debug.contains("ghp_secret"));
        assert!(debug.contains("fp"));
    }

    #[test]
    fn association_parser_is_case_insensitive() {
        assert_eq!(
            AuthorAssociation::from_provider_str("MEMBER"),
            AuthorAssociation::Member
        );
        assert_eq!(
            AuthorAssociation::from_provider_str("collaborator"),
            AuthorAssociation::Collaborator
        );
    }
}
