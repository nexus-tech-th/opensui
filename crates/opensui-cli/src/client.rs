use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use reqwest::{Method, StatusCode};
use serde_json::Value;
use zeroize::Zeroize;

pub const DEFAULT_DAEMON_URL: &str = "http://127.0.0.1:4310";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonErrorKind {
    MissingToken,
    InvalidConfig,
    Unreachable,
    Http,
    InvalidResponse,
}

#[derive(Debug)]
pub struct DaemonError {
    kind: DaemonErrorKind,
    status: Option<StatusCode>,
    message: String,
}

impl DaemonError {
    fn new(kind: DaemonErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            status: None,
            message: message.into(),
        }
    }

    fn http(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            kind: DaemonErrorKind::Http,
            status: Some(status),
            message: message.into(),
        }
    }

    pub fn kind(&self) -> DaemonErrorKind {
        self.kind
    }

    pub fn status(&self) -> Option<StatusCode> {
        self.status
    }

    pub fn is_not_found(&self) -> bool {
        self.status == Some(StatusCode::NOT_FOUND)
    }
}

impl fmt::Display for DaemonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for DaemonError {}

/// Shared authenticated HTTP client for the local/remote OpenSUI daemon.
/// The bearer token is kept private, marked sensitive by reqwest, and scrubbed
/// from every error this type produces.
pub struct DaemonClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl Clone for DaemonClient {
    fn clone(&self) -> Self {
        Self {
            base_url: self.base_url.clone(),
            token: self.token.clone(),
            http: self.http.clone(),
        }
    }
}

impl fmt::Debug for DaemonClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonClient")
            .field("base_url", &self.base_url)
            .field("token", &"[redacted]")
            .finish_non_exhaustive()
    }
}

impl Drop for DaemonClient {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

impl DaemonClient {
    pub fn new(base_url: impl AsRef<str>, token: impl Into<String>) -> Result<Self, DaemonError> {
        let token = token.into();
        validate_token(&token)?;
        Ok(Self {
            base_url: normalize_base_url(base_url.as_ref())?,
            token,
            // Daemon endpoints are canonical. A 307/308 must never replay a request
            // containing write-only application credentials at a redirected destination.
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| {
                    DaemonError::new(
                        DaemonErrorKind::InvalidConfig,
                        "could not initialize daemon HTTP client",
                    )
                })?,
        })
    }

    /// Build a client from `OPENSUI_DAEMON_URL` and the caller-selected data dir.
    pub fn from_env(data_dir: &Path) -> Result<Self, DaemonError> {
        let base_url = std::env::var("OPENSUI_DAEMON_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_DAEMON_URL.to_string());
        Self::from_data_dir(data_dir, base_url)
    }

    pub fn from_data_dir(data_dir: &Path, base_url: impl AsRef<str>) -> Result<Self, DaemonError> {
        let token_path = daemon_token_path(data_dir);
        let token = read_daemon_token(&token_path)?;
        Self::new(base_url, token)
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn get(&self, path: &str) -> Result<Value, DaemonError> {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, DaemonError> {
        self.send(Method::POST, path, Some(body)).await
    }

    pub async fn put(&self, path: &str, body: &Value) -> Result<Value, DaemonError> {
        self.send(Method::PUT, path, Some(body)).await
    }

    pub async fn patch(&self, path: &str, body: &Value) -> Result<Value, DaemonError> {
        self.send(Method::PATCH, path, Some(body)).await
    }

    pub async fn delete(&self, path: &str) -> Result<Value, DaemonError> {
        self.send(Method::DELETE, path, None).await
    }

    pub async fn post_empty(&self, path: &str) -> Result<Value, DaemonError> {
        self.post(path, &serde_json::json!({})).await
    }

    /// Write operator credentials and return caller-safe error receipts. Error text may be
    /// useful for validation, but it is never trusted blindly: every exact write-only secret
    /// value supplied in the request is redacted before status/message extraction.
    pub async fn write_private(
        &self,
        method: Method,
        path: &str,
        body: &Value,
    ) -> Result<Value, DaemonError> {
        let response = self.request(method, path, Some(body)).await?;
        let status = response.status();
        let mut text = response
            .text()
            .await
            .map_err(|err| self.transport_error(err))?;
        if !status.is_success() {
            let mut secrets = sensitive_strings_in_json(body);
            secrets.push(self.token.clone());
            let secret_refs = secrets.iter().map(String::as_str).collect::<Vec<_>>();
            let safe_text = redact_secret_text(&text, &secret_refs);
            text.zeroize();
            return Err(self.response_error(status, &safe_text));
        }
        let parsed = serde_json::from_str(&text).map_err(|_| {
            DaemonError::new(
                DaemonErrorKind::InvalidResponse,
                "Invalid daemon response to write-only request.",
            )
        });
        text.zeroize();
        parsed
    }

    fn endpoint(&self, path: &str) -> String {
        let suffix = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        format!("{}{}", self.base_url, suffix)
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response, DaemonError> {
        let url = self.endpoint(path);
        let mut request = self
            .http
            .request(method, &url)
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }

        request
            .send()
            .await
            .map_err(|err| self.transport_error(err))
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, DaemonError> {
        let response = self.request(method, path, body).await?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|err| self.transport_error(err))?;
        if !status.is_success() {
            return Err(self.response_error(status, &text));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|_| {
            DaemonError::new(
                DaemonErrorKind::InvalidResponse,
                format!(
                    "OpenSUI daemon at {} returned a non-JSON response — is the daemon version compatible?",
                    self.base_url
                ),
            )
        })
    }

    fn transport_error(&self, err: reqwest::Error) -> DaemonError {
        let detail = redact_secret_text(&err.to_string(), &[self.token.as_str()]);
        if err.is_connect() || err.is_timeout() {
            DaemonError::new(
                DaemonErrorKind::Unreachable,
                format!(
                    "OpenSUI daemon not reachable at {} — run `opensui serve` first (or set OPENSUI_DAEMON_URL): {}",
                    self.base_url, detail
                ),
            )
        } else {
            DaemonError::new(
                DaemonErrorKind::Unreachable,
                format!(
                    "OpenSUI daemon request to {} failed before a response was received: {}",
                    self.base_url, detail
                ),
            )
        }
    }

    fn response_error(&self, status: StatusCode, body: &str) -> DaemonError {
        let extracted = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|value| {
                value
                    .get("message")
                    .or_else(|| value.get("error"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| body.trim().to_string());
        let detail = redact_secret_text(&extracted, &[self.token.as_str()]);
        let detail = truncate_chars(&detail, 500);
        let message = match status {
            StatusCode::UNAUTHORIZED => format!(
                "OpenSUI daemon at {} rejected authentication — run `opensui init` to repair the local token file, then restart `opensui serve`",
                self.base_url
            ),
            StatusCode::FORBIDDEN => format!(
                "OpenSUI daemon at {} refused this loopback/request origin: {}",
                self.base_url, detail
            ),
            StatusCode::NOT_FOUND => format!(
                "OpenSUI daemon endpoint not found at {} — the daemon may be older than this CLI; restart or upgrade `opensui serve` ({})",
                self.base_url, detail
            ),
            _ if detail.is_empty() => format!(
                "OpenSUI daemon request failed with HTTP {}",
                status.as_u16()
            ),
            _ => format!(
                "OpenSUI daemon request failed with HTTP {}: {}",
                status.as_u16(),
                detail
            ),
        };
        DaemonError::http(status, message)
    }
}

pub fn daemon_token_path(data_dir: &Path) -> PathBuf {
    data_dir.join("daemon.token")
}

fn read_daemon_token(path: &Path) -> Result<String, DaemonError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            DaemonError::new(
                DaemonErrorKind::MissingToken,
                format!(
                    "OpenSUI daemon token file is missing at {} — run `opensui init` first",
                    path.display()
                ),
            )
        } else {
            DaemonError::new(
                DaemonErrorKind::MissingToken,
                format!(
                    "OpenSUI daemon token file at {} cannot be read — run `opensui init` to repair it",
                    path.display()
                ),
            )
        }
    })?;
    let token = raw.trim().to_string();
    validate_token(&token).map_err(|_| {
        DaemonError::new(
            DaemonErrorKind::MissingToken,
            format!(
                "OpenSUI daemon token file at {} is empty or malformed — run `opensui init` to repair it",
                path.display()
            ),
        )
    })?;
    Ok(token)
}

fn validate_token(token: &str) -> Result<(), DaemonError> {
    if token.len() >= 32
        && token.is_ascii()
        && !token.chars().any(char::is_whitespace)
        && token.chars().all(|ch| !ch.is_control())
    {
        Ok(())
    } else {
        Err(DaemonError::new(
            DaemonErrorKind::InvalidConfig,
            "OpenSUI daemon token is empty or malformed — run `opensui init` to repair it",
        ))
    }
}

fn normalize_base_url(raw: &str) -> Result<String, DaemonError> {
    let parsed = reqwest::Url::parse(raw.trim()).map_err(|_| {
        DaemonError::new(
            DaemonErrorKind::InvalidConfig,
            "OPENSUI_DAEMON_URL must be a valid http:// or https:// URL",
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(DaemonError::new(
            DaemonErrorKind::InvalidConfig,
            "OPENSUI_DAEMON_URL must use http:// or https:// and include a host",
        ));
    }
    let host = parsed.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);
    if parsed.scheme() == "http" && !loopback {
        return Err(DaemonError::new(
            DaemonErrorKind::InvalidConfig,
            "OPENSUI_DAEMON_URL must use https:// for non-loopback remote daemons; plain http:// would expose the bearer token",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DaemonError::new(
            DaemonErrorKind::InvalidConfig,
            "OPENSUI_DAEMON_URL must not contain embedded credentials",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(DaemonError::new(
            DaemonErrorKind::InvalidConfig,
            "OPENSUI_DAEMON_URL must not contain a query string or fragment",
        ));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// Probe the intentionally unauthenticated `/health` endpoint. This is not an
/// `/api/*` operation; operational daemon APIs always go through `DaemonClient`.
pub async fn probe_health(base_url: impl AsRef<str>) -> Result<Value, DaemonError> {
    let base_url = normalize_base_url(base_url.as_ref())?;
    let url = format!("{base_url}/health");
    let response = reqwest::Client::new()
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|err| {
            let detail = redact_secret_text(&err.to_string(), &[]);
            if err.is_connect() || err.is_timeout() {
                DaemonError::new(
                    DaemonErrorKind::Unreachable,
                    format!(
                        "OpenSUI daemon not reachable at {base_url} — run `opensui serve` first: {detail}"
                    ),
                )
            } else {
                DaemonError::new(
                    DaemonErrorKind::Unreachable,
                    format!("OpenSUI daemon health probe failed at {base_url}: {detail}"),
                )
            }
        })?;
    let status = response.status();
    let text = response.text().await.map_err(|err| {
        DaemonError::new(
            DaemonErrorKind::InvalidResponse,
            format!("OpenSUI daemon health response could not be read: {err}"),
        )
    })?;
    if !status.is_success() {
        return Err(DaemonError::http(
            status,
            format!(
                "OpenSUI daemon health probe returned HTTP {}",
                status.as_u16()
            ),
        ));
    }
    serde_json::from_str(&text).map_err(|_| {
        DaemonError::new(
            DaemonErrorKind::InvalidResponse,
            "OpenSUI daemon health probe returned non-JSON data",
        )
    })
}

/// Redact known sensitive values plus common `psk=`, `token=`, JSON secret, and
/// Bearer shapes from diagnostics. This function is intentionally conservative:
/// it is better to hide too much of an error string than to echo a credential.
fn sensitive_strings_in_json(value: &Value) -> Vec<String> {
    fn key_is_sensitive(key: &str) -> bool {
        let key = key.to_ascii_lowercase();
        key.contains("secret")
            || key.contains("token")
            || key.contains("password")
            || key.contains("credential")
            || key.contains("authorization")
            || key == "api_key"
            || key.ends_with("_key")
            || key == "key"
            || key == "callback_url"
            || key == "code"
    }

    fn walk(value: &Value, inherited_sensitive: bool, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let sensitive =
                        inherited_sensitive || key_is_sensitive(key) || key == "credentials";
                    walk_child(child, sensitive, out);
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk_child(child, inherited_sensitive, out);
                }
            }
            _ => {}
        }
    }

    fn walk_child(value: &Value, sensitive_context: bool, out: &mut Vec<String>) {
        match value {
            Value::String(secret)
                if sensitive_context && secret.len() >= 4 && secret.len() <= 16 * 1024 =>
            {
                out.push(secret.clone());
                // OAuth loopback URLs carry credential material in query parameters. Redact
                // both the full URL and individual parameter values so a server cannot leak
                // the code by reflecting only a substring of the submitted callback.
                if let Ok(url) = reqwest::Url::parse(secret) {
                    for (_, value) in url.query_pairs() {
                        if value.len() >= 4 && value.len() <= 16 * 1024 {
                            out.push(value.into_owned());
                        }
                    }
                }
            }
            Value::Object(_) | Value::Array(_) => walk(value, sensitive_context, out),
            _ => {}
        }
    }

    let mut out = Vec::new();
    walk(value, false, &mut out);
    out.sort();
    out.dedup();
    out
}

pub fn redact_secret_text(input: &str, exact_secrets: &[&str]) -> String {
    let mut out = input.to_string();
    for secret in exact_secrets {
        if secret.len() >= 4 {
            out = out.replace(secret, "[redacted]");
        }
    }

    static QUERY_SECRET_RE: OnceLock<Regex> = OnceLock::new();
    static JSON_SECRET_RE: OnceLock<Regex> = OnceLock::new();
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    let query_re = QUERY_SECRET_RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(psk|token|secret|api[_-]?key|password|code)=([^\s&'"}\)]+)"#)
            .expect("query secret regex")
    });
    let json_re = JSON_SECRET_RE.get_or_init(|| {
        Regex::new(r#"(?i)("(?:psk|token|secret|api[_-]?key|password|code)"\s*:\s*")[^"]*(")"#)
            .expect("json secret regex")
    });
    let bearer_re = BEARER_RE
        .get_or_init(|| Regex::new(r"(?i)bearer\s+[A-Za-z0-9._~+/=-]{8,}").expect("bearer regex"));

    out = query_re.replace_all(&out, "$1=[redacted]").to_string();
    out = json_re.replace_all(&out, "$1[redacted]$2").to_string();
    out = bearer_re.replace_all(&out, "Bearer [redacted]").to_string();
    out
}

pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_exact_query_json_and_bearer_secrets() {
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let input = format!(
            "failed token={token} psk=ABC123 secret=xyz {{\"api_key\":\"abcdef\"}} Bearer {token}"
        );
        let redacted = redact_secret_text(&input, &[token]);
        assert!(!redacted.contains(token));
        assert!(!redacted.contains("ABC123"));
        assert!(!redacted.contains("abcdef"));
        assert!(redacted.contains("[redacted]"));
    }

    #[test]
    fn percent_encoding_uses_uppercase_hex() {
        assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn sensitive_json_collection_includes_credential_objects_without_plain_fields() {
        let body = serde_json::json!({
            "name": "safe display",
            "credentials": {"tokens": ["nested-secret-123"], "endpoint": "https://example.invalid"},
            "config": {"api_key": "sk-exact-secret-456", "note": "not secret"}
        });
        let secrets = sensitive_strings_in_json(&body);
        assert!(secrets.iter().any(|v| v == "nested-secret-123"));
        assert!(secrets.iter().any(|v| v == "sk-exact-secret-456"));
        assert!(!secrets.iter().any(|v| v == "safe display"));
        assert!(!secrets.iter().any(|v| v == "not secret"));
        let callback = serde_json::json!({"callback_url": "https://127.0.0.1/callback?code=oauth-secret-789&state=state-456"});
        let callback_secrets = sensitive_strings_in_json(&callback);
        assert!(callback_secrets.iter().any(|v| v == "oauth-secret-789"));
        assert!(callback_secrets.iter().any(|v| v == "state-456"));
    }

    #[tokio::test]
    async fn write_private_error_receipt_redacts_exact_credentials() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "sk-write-private-exact-55aa";
        let body_text = format!("validation failed for api_key value {secret}");
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let _ = socket.read(&mut buf).await.unwrap();
            let response = format!(
                "HTTP/1.1 422 Unprocessable Entity\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body_text.len(), body_text
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let client = DaemonClient::new(format!("http://{addr}"), token).unwrap();
        let err = client
            .write_private(
                Method::POST,
                "/api/provider-instances",
                &serde_json::json!({"api_key": secret, "credentials": {"nested": "nested-secret-99"}}),
            )
            .await
            .unwrap_err();
        let rendered = err.to_string();
        assert!(rendered.contains("HTTP 422"));
        assert!(rendered.contains("validation failed"));
        assert!(!rendered.contains(secret));
        assert!(rendered.contains("[redacted]"));
    }

    #[test]
    fn daemon_url_allows_loopback_http_and_remote_https_only() {
        assert!(normalize_base_url("http://127.0.0.1:4310").is_ok());
        assert!(normalize_base_url("http://localhost:4310").is_ok());
        assert!(normalize_base_url("http://[::1]:4310").is_ok());
        assert!(normalize_base_url("https://remote.example").is_ok());
        let err = normalize_base_url("http://remote.example").unwrap_err();
        assert_eq!(err.kind(), DaemonErrorKind::InvalidConfig);
        assert!(err.to_string().contains("https://"));
    }
}
