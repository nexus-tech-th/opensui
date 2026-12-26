use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use opensui_acp::ProviderCapabilities;
use opensui_connect::LinkedEnvironmentRecord;
use opensui_protocol::{
    AccessPolicy, BrowseDirRequest, BrowseDirResponse, CreateAgentRequest, DelegateTaskRequest,
    DelegatedTask, DelegationMode, DelegationRole, DiscoverProjectsResponse, ExecutionRole,
    IsolationMode, ModelTarget, RelationshipToParent, RuntimeInstructionsProfile, SuiDropletConfig,
    WorkState,
};
use opensui_vault::SecretScope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::{
    effective_thread_access_policy, render_child_wake_bounded, sanitize_and_bound_child_summary,
    OrchestratorEngine,
};

const VALID_ACCESS_LEVELS: [&str; 4] = [
    "read-only",
    "approval-required",
    "task-delegate",
    "full-access",
];
const MAX_REMOTE_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DNS_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROXY_TIMEOUT: Duration = Duration::from_secs(15);
const UNIFIED_ATTENTION_TIMEOUT: Duration = Duration::from_secs(3);
const REMOTE_POLL_INITIAL_MS: u64 = 150;
const REMOTE_POLL_MAX_MS: u64 = 2_000;
const REMOTE_POLL_DEADLINE: Duration = Duration::from_secs(15 * 60);
const LINK_AGENT_ID: &str = "opensui-connect";
const NON_CHAINING_ERROR: &str =
    "cross-machine delegation cannot be chained across linked environments";

/// Self identity returned by `GET /api/environments/self`. Contains public keys only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelfEnvironmentInfo {
    pub environment_id: String,
    pub host_label: String,
    pub os: String,
    pub arch: String,
    pub version: String,
    pub sandbox_tier: String,
    pub ready_provider_count: usize,
    pub provider_ids: Vec<String>,
    pub signing_public_key: String,
    pub noise_public_key: String,
    pub key_fingerprint: String,
}

/// Public summary of a linked environment returned over HTTP and MCP.
/// Deliberately omits `auth_secret_ref` and never contains raw token material.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkedEnvironmentSummary {
    pub id: String,
    pub direction: String,
    pub local_environment_id: String,
    pub remote_environment_id: String,
    pub remote_label: String,
    pub access_level: String,
    pub status: String,
    pub base_url: Option<String>,
    pub routes: Vec<String>,
    pub capabilities: Value,
    pub last_reached_at: Option<DateTime<Utc>>,
    pub last_probed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub has_auth_token: bool,
    pub remote_key_fingerprint: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<LinkedEnvironmentRecord> for LinkedEnvironmentSummary {
    fn from(r: LinkedEnvironmentRecord) -> Self {
        let has_auth_token = r.auth_secret_ref.is_some();
        let base_url = r.routes.first().cloned();
        Self {
            id: r.id,
            direction: r.direction,
            local_environment_id: r.local_environment_id,
            remote_environment_id: r.remote_environment_id,
            remote_label: r.remote_label,
            access_level: r.access_level,
            status: r.status,
            base_url,
            routes: r.routes,
            capabilities: r.remote_host_capabilities,
            last_reached_at: r.last_reached_at,
            last_probed_at: r.last_probed_at,
            last_error: r.last_error,
            expires_at: r.expires_at,
            revoked_at: r.revoked_at,
            has_auth_token,
            remote_key_fingerprint: r.remote_key_fingerprint,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// Request payload for `POST /api/environments/link`.
/// Custom `Debug` redacts `auth_token` so accidental formatting can never leak credentials.
#[derive(Clone, Deserialize)]
pub struct LinkRemoteEnvironmentRequest {
    pub label: String,
    pub base_url: String,
    #[serde(default = "default_access_level")]
    pub access_level: String,
    pub auth_token: String,
    #[serde(default)]
    pub expires_in_days: Option<u32>,
}

impl fmt::Debug for LinkRemoteEnvironmentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkRemoteEnvironmentRequest")
            .field("label", &self.label)
            .field("base_url", &self.base_url)
            .field("access_level", &self.access_level)
            .field("auth_token", &"[REDACTED]")
            .field("expires_in_days", &self.expires_in_days)
            .finish()
    }
}

fn default_access_level() -> String {
    "task-delegate".to_string()
}

/// Inbound cross-machine delegation request sent from Daemon A to Daemon B.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundRemoteDelegationRequest {
    #[serde(default)]
    pub client_request_id: Option<String>,
    pub title: String,
    pub task: String,
    pub repo_path: String,
    #[serde(default = "default_delegation_role")]
    pub role: DelegationRole,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_isolation")]
    pub isolation: IsolationMode,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub verify_command: Option<String>,
    #[serde(default)]
    pub permission_ceiling: Option<AccessPolicy>,
    #[serde(default)]
    pub output_schema: Option<Value>,
}

fn default_delegation_role() -> DelegationRole {
    DelegationRole::General
}
fn default_isolation() -> IsolationMode {
    IsolationMode::Shared
}

/// Bounded response returned by Daemon B for inbound delegations and task polling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundRemoteTaskResponse {
    pub task_id: String,
    pub thread_id: String,
    pub work_state: WorkState,
    pub summary: Option<String>,
    pub output_json: Option<Value>,
}

/// Response returned to callers of `POST /api/environments/{env_id}/delegate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDelegationDispatchResult {
    pub target_environment_id: String,
    pub remote_task_id: String,
    pub remote_thread_id: String,
    pub work_state: WorkState,
    pub summary: Option<String>,
    pub output_json: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_task: Option<DelegatedTask>,
}

/// Validated remote environment URL pinned to DNS-resolved socket addresses.
#[derive(Debug, Clone)]
pub struct ValidatedRemoteEndpoint {
    pub normalized_url: String,
    pub host: String,
    pub resolved_addrs: Vec<SocketAddr>,
}

fn is_valid_access_level(level: &str) -> bool {
    VALID_ACCESS_LEVELS.contains(&level)
}

fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    // Tailscale CGNAT range: 100.64.0.0/10
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
    // Tailscale IPv6 ULA: fd7a:115c:a1e0::/48
    segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
}

fn is_tailscale_hostname(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower
        .strip_suffix(".ts.net")
        .is_some_and(|prefix| !prefix.is_empty() && !prefix.starts_with('.'))
}

fn is_localhost_hostname(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost")
}

fn is_forbidden_remote_ip(raw_ip: IpAddr) -> bool {
    match raw_ip.to_canonical() {
        IpAddr::V4(v4) => {
            v4.is_unspecified() // 0.0.0.0/8 (includes 0.0.0.0)
                || v4.is_link_local() // 169.254.0.0/16 (cloud metadata)
                || v4.is_multicast() // 224.0.0.0/4
                || v4.is_broadcast() // 255.255.255.255
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            v6.is_unspecified() // ::
                || v6.is_multicast() // ff00::/8
                || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (segs[0] == 0xfd00 && segs[1] == 0x0ec2 && segs[7] == 0x0254)
            // fd00:ec2::254 AWS metadata
        }
    }
}

fn ip_is_loopback_or_tailscale(raw_ip: IpAddr) -> bool {
    match raw_ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || is_tailscale_ipv4(v4),
        IpAddr::V6(v6) => v6.is_loopback() || is_tailscale_ipv6(v6),
    }
}

/// Strict SSRF & transport validator for remote OpenSUI environment base URLs.
///
/// - Rejects control chars, embedded credentials, query strings, fragments, non-http(s) schemes.
/// - Rejects cloud metadata, link-local, unspecified, multicast, and broadcast IPs.
/// - Permits `https://` for any non-blocked host.
/// - Permits `http://` ONLY for loopback (`localhost`, `127.0.0.0/8`, `::1`) or Tailscale
///   (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`, `*.ts.net`).
/// - Resolves hostnames with a bounded 3s timeout and verifies every resolved address.
pub async fn validate_remote_environment_url(raw: &str) -> EngineResult<ValidatedRemoteEndpoint> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(EngineError::InvalidState(
            "remote environment URL must not contain control characters".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err(EngineError::InvalidState(
            "remote environment URL must be a non-empty URL without whitespace".into(),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| EngineError::InvalidState("remote environment URL is invalid".into()))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(EngineError::InvalidState(
            "remote environment URL must use https:// or http:// (loopback/Tailscale only)".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::InvalidState(
            "remote environment URL must not embed credentials".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(EngineError::InvalidState(
            "remote environment URL must not contain query strings or fragments".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| {
            EngineError::InvalidState("remote environment URL must include a host".into())
        })?
        .to_string();
    let host_unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host.as_str());
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });

    let resolved_addrs = if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        if is_forbidden_remote_ip(ip) {
            return Err(EngineError::InvalidState(
                "remote environment IP destination is forbidden".into(),
            ));
        }
        if scheme == "http" && !ip_is_loopback_or_tailscale(ip) {
            return Err(EngineError::InvalidState(
                "plain http:// is allowed only for loopback or Tailscale addresses; use https://"
                    .into(),
            ));
        }
        vec![SocketAddr::new(ip, port)]
    } else {
        if scheme == "http"
            && !is_localhost_hostname(host_unbracketed)
            && !is_tailscale_hostname(host_unbracketed)
        {
            return Err(EngineError::InvalidState(
                "plain http:// is allowed only for localhost, *.ts.net, or Tailscale/loopback IPs; use https://".into(),
            ));
        }
        let lookup = tokio::time::timeout(
            DNS_TIMEOUT,
            tokio::net::lookup_host((host_unbracketed, port)),
        )
        .await
        .map_err(|_| {
            EngineError::InvalidState("remote environment DNS resolution timed out".into())
        })?
        .map_err(|_| {
            EngineError::InvalidState("remote environment DNS resolution failed".into())
        })?;
        let addrs: Vec<SocketAddr> = lookup.collect();
        if addrs.is_empty() {
            return Err(EngineError::InvalidState(
                "remote environment DNS resolution returned no addresses".into(),
            ));
        }
        for addr in &addrs {
            if is_forbidden_remote_ip(addr.ip()) {
                return Err(EngineError::InvalidState(
                    "remote environment host resolves to a forbidden IP destination".into(),
                ));
            }
            if scheme == "http" && !ip_is_loopback_or_tailscale(addr.ip()) {
                return Err(EngineError::InvalidState(
                    "plain http:// host resolved outside loopback and Tailscale ranges".into(),
                ));
            }
        }
        addrs
    };

    let normalized_url = parsed.as_str().trim_end_matches('/').to_string();
    Ok(ValidatedRemoteEndpoint {
        normalized_url,
        host: host_unbracketed.to_string(),
        resolved_addrs,
    })
}

fn build_pinned_client(
    endpoint: &ValidatedRemoteEndpoint,
    timeout: Duration,
) -> EngineResult<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .resolve_to_addrs(&endpoint.host, &endpoint.resolved_addrs)
        .build()
        .map_err(|err| {
            EngineError::InvalidState(format!(
                "failed to build HTTP client for remote host: {err}"
            ))
        })
}

async fn read_body_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> EngineResult<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(EngineError::InvalidState(format!(
            "remote response exceeded {max_bytes} byte limit"
        )));
    }
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        EngineError::InvalidState(format!("failed reading remote response: {err}"))
    })? {
        if chunk.len() > max_bytes.saturating_sub(out.len()) {
            return Err(EngineError::InvalidState(format!(
                "remote response exceeded {max_bytes} byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn link_secret_scope(link_id: &str, label: &str) -> SecretScope {
    SecretScope {
        thread_id: format!("env-link:{link_id}"),
        agent_id: LINK_AGENT_ID.to_string(),
        label: format!("Linked environment token: {label}"),
    }
}

fn detect_host_label() -> String {
    for key in ["OPENSUI_HOST_LABEL", "HOSTNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(64).collect();
            }
        }
    }
    "opensui-host".to_string()
}

fn validate_link_origin_header(raw: &str) -> EngineResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || !trimmed.is_ascii()
        || trimmed.chars().any(char::is_control)
    {
        return Err(EngineError::PermissionDenied(
            "missing or invalid X-OpenSUI-Link-Origin header".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_origin_env_header(raw: &str, local_env_id: &str) -> EngineResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed.is_ascii()
        || trimmed.chars().any(char::is_control)
    {
        return Err(EngineError::PermissionDenied(
            "missing or invalid X-OpenSUI-Origin-Environment-Id header".into(),
        ));
    }
    if trimmed == local_env_id {
        return Err(EngineError::PermissionDenied(
            "inbound cross-machine delegation cannot originate from this same environment".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_inbound_repo_path(raw: &str) -> EngineResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Err(EngineError::InvalidState(
            "remote repo_path must point to an existing non-root directory".into(),
        ));
    }
    let path = Path::new(trimmed);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(EngineError::PermissionDenied(
            "remote repo_path must not contain parent-directory traversal".into(),
        ));
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| {
        EngineError::InvalidState("remote repo_path does not exist on target machine".into())
    })?;
    if !canonical.is_dir() || canonical.as_os_str() == "/" {
        return Err(EngineError::InvalidState(
            "remote repo_path must be a non-root directory on target machine".into(),
        ));
    }
    canonical
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| EngineError::InvalidState("remote repo_path is not valid UTF-8".into()))
}

fn access_policy_str_for_link(level: &str) -> &'static str {
    match level {
        "read-only" => "read-only",
        "approval-required" => "approval-required",
        "full-access" => "full-access",
        _ => "task-delegate",
    }
}

fn sanitize_error_for_caller(redaction: &opensui_vault::RedactionRegistry, msg: &str) -> String {
    let redacted = redaction.redact_text(msg);
    let mut out = String::new();
    for ch in redacted.chars().take(400) {
        if !ch.is_control() || ch == '\n' || ch == '\t' {
            out.push(ch);
        }
    }
    out
}

fn link_is_expired(record: &LinkedEnvironmentRecord, now: DateTime<Utc>) -> bool {
    record.expires_at.is_some_and(|exp| exp <= now)
}

fn capabilities_value_from_probe(
    info: &SelfEnvironmentInfo,
    providers: &[ProviderCapabilities],
) -> Value {
    json!({
        "os": info.os,
        "arch": info.arch,
        "version": info.version,
        "host_label": info.host_label,
        "sandbox_tier": info.sandbox_tier,
        "ready_provider_count": info.ready_provider_count,
        "provider_ids": info.provider_ids,
        "provider_count": providers.len(),
    })
}

impl OrchestratorEngine {
    pub fn get_self_environment_info(&self) -> SelfEnvironmentInfo {
        let caps = self.providers().list_capabilities();
        let ready_providers: Vec<String> = caps
            .iter()
            .filter(|p| p.installed || p.binary_available)
            .map(|p| p.provider_id.clone())
            .collect();
        let id = self.connect_identity();
        let signing_public_key = id.signing_public_key_b64();
        let noise_public_key = id.noise_public_key_b64();
        let key_fingerprint = id.noise_fingerprint(true);
        let sandbox_tier = opensui_protocol::SandboxTier::default_for_host()
            .as_str()
            .to_string();
        SelfEnvironmentInfo {
            environment_id: self.environment_id().to_string(),
            host_label: detect_host_label(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            sandbox_tier,
            ready_provider_count: ready_providers.len(),
            provider_ids: ready_providers,
            signing_public_key,
            noise_public_key,
            key_fingerprint,
        }
    }

    pub async fn list_linked_environment_summaries(
        &self,
    ) -> EngineResult<Vec<LinkedEnvironmentSummary>> {
        let records = self
            .connect_repo
            .list_linked_environments(Some("outgoing"))
            .await?;
        Ok(records
            .into_iter()
            .map(LinkedEnvironmentSummary::from)
            .collect())
    }

    async fn resolve_active_linked_env(
        &self,
        env_id_or_remote_id: &str,
    ) -> EngineResult<LinkedEnvironmentRecord> {
        let target = env_id_or_remote_id.trim();
        if target.is_empty() {
            return Err(EngineError::InvalidState(
                "target environment ID cannot be empty".into(),
            ));
        }
        let record = match self.connect_repo.get_linked_environment(target).await? {
            Some(rec) => rec,
            None => self
                .connect_repo
                .get_linked_environment_by_remote_id("outgoing", self.environment_id(), target)
                .await?
                .ok_or_else(|| {
                    EngineError::NotFound(format!("linked environment {target} not found"))
                })?,
        };
        if record.direction != "outgoing" {
            return Err(EngineError::PermissionDenied(format!(
                "linked environment {} is not an outgoing link",
                record.id
            )));
        }
        if record.status != "active" || record.revoked_at.is_some() {
            return Err(EngineError::PermissionDenied(format!(
                "linked environment {} is not active (status: {})",
                record.id, record.status
            )));
        }
        if link_is_expired(&record, Utc::now()) {
            return Err(EngineError::PermissionDenied(format!(
                "linked environment {} has expired",
                record.id
            )));
        }
        Ok(record)
    }

    fn resolve_link_token(&self, record: &LinkedEnvironmentRecord) -> EngineResult<String> {
        let secret_id = record.auth_secret_ref.as_deref().ok_or_else(|| {
            EngineError::PermissionDenied(format!(
                "linked environment {} has no vaulted credential",
                record.id
            ))
        })?;
        self.vault()
            .resolve_secret_by_id_for_scope(
                secret_id,
                &format!("env-link:{}", record.id),
                LINK_AGENT_ID,
            )
            .map_err(|_| {
                EngineError::PermissionDenied(format!(
                    "linked environment {} credential is unavailable or expired",
                    record.id
                ))
            })
    }

    #[allow(clippy::too_many_arguments)]
    async fn remote_http_json(
        &self,
        base_url: &str,
        token: &str,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        extra_headers: &[(&str, &str)],
        timeout: Duration,
    ) -> EngineResult<Value> {
        let endpoint = validate_remote_environment_url(base_url).await?;
        let client = build_pinned_client(&endpoint, timeout)?;
        let url = format!("{}{}", endpoint.normalized_url, path);
        let mut req = client.request(method, &url).bearer_auth(token);
        for (name, val) in extra_headers {
            req = req.header(*name, *val);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await.map_err(|err| {
            let msg = sanitize_error_for_caller(
                self.redaction(),
                &format!("failed contacting remote environment: {err}"),
            );
            EngineError::InvalidState(msg)
        })?;
        let status = resp.status();
        let bytes = read_body_capped(resp, MAX_REMOTE_RESPONSE_BYTES).await?;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            let safe = sanitize_error_for_caller(self.redaction(), &text);
            return Err(match status.as_u16() {
                401 | 403 => EngineError::PermissionDenied(format!(
                    "remote environment rejected request ({status}): {safe}"
                )),
                404 => EngineError::NotFound(format!(
                    "remote environment returned not found ({status}): {safe}"
                )),
                _ => EngineError::InvalidState(format!(
                    "remote environment returned {status}: {safe}"
                )),
            });
        }
        serde_json::from_slice::<Value>(&bytes).map_err(|err| {
            EngineError::InvalidState(sanitize_error_for_caller(
                self.redaction(),
                &format!("remote environment returned invalid JSON: {err}"),
            ))
        })
    }

    async fn probe_remote_endpoint_with_token(
        &self,
        base_url: &str,
        token: &str,
    ) -> EngineResult<(SelfEnvironmentInfo, Vec<ProviderCapabilities>, String)> {
        let endpoint = validate_remote_environment_url(base_url).await?;
        let self_val = self
            .remote_http_json(
                &endpoint.normalized_url,
                token,
                reqwest::Method::GET,
                "/api/environments/self",
                None,
                &[],
                PROBE_TIMEOUT,
            )
            .await?;
        let info: SelfEnvironmentInfo = serde_json::from_value(self_val).map_err(|err| {
            EngineError::InvalidState(sanitize_error_for_caller(
                self.redaction(),
                &format!("invalid /api/environments/self payload: {err}"),
            ))
        })?;
        if info.environment_id.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "remote environment reported an empty environment_id".into(),
            ));
        }
        let providers_val = self
            .remote_http_json(
                &endpoint.normalized_url,
                token,
                reqwest::Method::GET,
                "/api/providers",
                None,
                &[],
                PROBE_TIMEOUT,
            )
            .await?;
        let providers: Vec<ProviderCapabilities> =
            serde_json::from_value(providers_val).unwrap_or_default();
        Ok((info, providers, endpoint.normalized_url))
    }

    pub async fn link_remote_environment(
        &self,
        req: LinkRemoteEnvironmentRequest,
    ) -> EngineResult<LinkedEnvironmentSummary> {
        let access_level = req.access_level.trim().to_ascii_lowercase();
        if !is_valid_access_level(&access_level) {
            return Err(EngineError::InvalidState(format!(
                "access_level must be one of: {}",
                VALID_ACCESS_LEVELS.join(", ")
            )));
        }
        let token = req.auth_token.trim().to_string();
        if token.is_empty() {
            return Err(EngineError::InvalidState(
                "auth_token must not be empty".into(),
            ));
        }
        if token.chars().filter(|c| !c.is_whitespace()).count() < 6 {
            return Err(EngineError::InvalidState(
                "auth_token must contain at least 6 non-whitespace characters".into(),
            ));
        }
        // Register token immediately so even a failed first probe cannot leak it into errors/logs.
        self.redaction().register_secret(&token);

        let label = req.label.trim();
        let label = if label.is_empty() {
            "Linked machine".to_string()
        } else {
            self.redaction()
                .redact_text(&label.chars().take(80).collect::<String>())
        };
        let expires_days = req.expires_in_days.unwrap_or(30).clamp(1, 365);
        let ttl = chrono::Duration::days(i64::from(expires_days));
        let expires_at = Utc::now() + ttl;

        // Probe outside SQLite locks.
        let (remote_info, remote_providers, normalized_url) = self
            .probe_remote_endpoint_with_token(&req.base_url, &token)
            .await?;

        if remote_info.environment_id == self.environment_id() {
            return Err(EngineError::InvalidState(
                "cannot link this environment to itself".into(),
            ));
        }

        // Preserve any previous secret ref so we can drop it after the new link commits.
        let existing = self
            .connect_repo
            .get_linked_environment_by_remote_id(
                "outgoing",
                self.environment_id(),
                &remote_info.environment_id,
            )
            .await?;
        let old_secret_ref = existing.as_ref().and_then(|r| r.auth_secret_ref.clone());

        let link_origin = format!(
            "link:{}:{}",
            self.environment_id(),
            remote_info.environment_id
        );
        let link_id = self
            .connect_repo
            .upsert_linked_environment(opensui_connect::NewLinkedEnvironmentRow {
                direction: "outgoing".to_string(),
                local_environment_id: self.environment_id().to_string(),
                remote_environment_id: remote_info.environment_id.clone(),
                remote_label: label.clone(),
                remote_noise_public_key: remote_info.noise_public_key.clone(),
                remote_signing_public_key: remote_info.signing_public_key.clone(),
                remote_key_fingerprint: remote_info.key_fingerprint.clone(),
                access_level: access_policy_str_for_link(&access_level).to_string(),
                scopes: vec![access_level.clone()],
                permission_ceiling: vec![access_level.clone()],
                link_origin,
                routes: json!([normalized_url]),
                relay_urls: json!([]),
                expires_at: Some(expires_at),
            })
            .await?;

        let secret_ref =
            self.vault()
                .store_secret(link_secret_scope(&link_id, &label), &token, ttl, false)?;

        if let Err(err) = self
            .connect_repo
            .update_linked_environment_auth_ref(&link_id, Some(&secret_ref.id))
            .await
        {
            let _ = self.vault().drop_secret(&secret_ref.id);
            return Err(EngineError::Connect(err));
        }

        let caps_json = capabilities_value_from_probe(&remote_info, &remote_providers);
        let routes = vec![normalized_url];
        self.connect_repo
            .update_linked_environment_health(&link_id, true, None, Some(&caps_json), Some(&routes))
            .await?;

        if let Some(old_ref) = old_secret_ref {
            if old_ref != secret_ref.id {
                let _ = self.vault().drop_secret(&old_ref);
            }
        }

        let updated = self
            .connect_repo
            .get_linked_environment(&link_id)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("linked environment {link_id}")))?;
        Ok(LinkedEnvironmentSummary::from(updated))
    }

    pub async fn probe_linked_environment(
        &self,
        env_id: &str,
    ) -> EngineResult<LinkedEnvironmentSummary> {
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        match self
            .probe_remote_endpoint_with_token(base_url, &token)
            .await
        {
            Ok((info, providers, normalized_url)) => {
                let caps_json = capabilities_value_from_probe(&info, &providers);
                let routes = vec![normalized_url];
                self.connect_repo
                    .update_linked_environment_health(
                        &record.id,
                        true,
                        None,
                        Some(&caps_json),
                        Some(&routes),
                    )
                    .await?;
            }
            Err(err) => {
                let safe_err = sanitize_error_for_caller(self.redaction(), &err.to_string());
                let _ = self
                    .connect_repo
                    .update_linked_environment_health(
                        &record.id,
                        false,
                        Some(&safe_err),
                        None,
                        None,
                    )
                    .await;
                return Err(err);
            }
        }
        let updated = self
            .connect_repo
            .get_linked_environment(&record.id)
            .await?
            .ok_or_else(|| EngineError::NotFound(format!("linked environment {}", record.id)))?;
        Ok(LinkedEnvironmentSummary::from(updated))
    }

    pub async fn revoke_linked_environment(&self, env_id: &str) -> EngineResult<bool> {
        let existing = match self.connect_repo.get_linked_environment(env_id).await? {
            Some(rec) => rec,
            None => self
                .connect_repo
                .get_linked_environment_by_remote_id("outgoing", self.environment_id(), env_id)
                .await?
                .ok_or_else(|| {
                    EngineError::NotFound(format!("linked environment {env_id} not found"))
                })?,
        };
        let old_secret_ref = existing.auth_secret_ref.clone();
        let revoked = self
            .connect_repo
            .revoke_linked_environment(&existing.id, "revoked by operator")
            .await?;
        if let Some(secret_id) = old_secret_ref {
            let _ = self.vault().drop_secret(&secret_id);
        }
        Ok(revoked)
    }

    pub async fn browse_remote_directory(
        &self,
        env_id: &str,
        req: BrowseDirRequest,
    ) -> EngineResult<BrowseDirResponse> {
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        let body = serde_json::to_value(&req)?;
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                "/api/fs/browse",
                Some(&body),
                &[],
                PROXY_TIMEOUT,
            )
            .await?;
        serde_json::from_value(val).map_err(|err| {
            EngineError::InvalidState(sanitize_error_for_caller(
                self.redaction(),
                &format!("invalid remote browse response: {err}"),
            ))
        })
    }

    pub async fn discover_remote_projects(
        &self,
        env_id: &str,
    ) -> EngineResult<DiscoverProjectsResponse> {
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                "/api/fs/discover-projects",
                Some(&json!({})),
                &[],
                PROXY_TIMEOUT,
            )
            .await?;
        serde_json::from_value(val).map_err(|err| {
            EngineError::InvalidState(sanitize_error_for_caller(
                self.redaction(),
                &format!("invalid remote discover-projects response: {err}"),
            ))
        })
    }

    pub async fn list_remote_providers(
        &self,
        env_id: &str,
    ) -> EngineResult<Vec<ProviderCapabilities>> {
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::GET,
                "/api/providers",
                None,
                &[],
                PROXY_TIMEOUT,
            )
            .await?;
        serde_json::from_value(val).map_err(|err| {
            EngineError::InvalidState(sanitize_error_for_caller(
                self.redaction(),
                &format!("invalid remote providers response: {err}"),
            ))
        })
    }

    pub async fn probe_remote_provider_models(
        &self,
        env_id: &str,
        provider_id: &str,
        req: Value,
    ) -> EngineResult<Value> {
        if provider_id.trim().is_empty()
            || !provider_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(EngineError::InvalidState("invalid provider_id".into()));
        }
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        let path = format!("/api/providers/{provider_id}/probe-models");
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                &path,
                Some(&req),
                &[],
                Duration::from_secs(30),
            )
            .await?;
        Ok(self.redaction().redact_json(&val))
    }

    pub async fn list_remote_attention_items(&self, env_id: &str) -> EngineResult<Vec<Value>> {
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::GET,
                "/api/attention",
                None,
                &[],
                UNIFIED_ATTENTION_TIMEOUT,
            )
            .await?;
        let items = val
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|item| self.redaction().redact_json(&item))
            .collect();
        Ok(items)
    }

    pub async fn list_unified_attention_items(self: &Arc<Self>) -> EngineResult<Value> {
        let local_items = self.db().list_open_attention_items().await?;
        let links = self
            .connect_repo
            .list_linked_environments(Some("outgoing"))
            .await?;
        let now = Utc::now();
        let active_links: Vec<LinkedEnvironmentRecord> = links
            .into_iter()
            .filter(|r| r.status == "active" && r.revoked_at.is_none() && !link_is_expired(r, now))
            .collect();

        let mut join_set = tokio::task::JoinSet::new();
        for link in active_links {
            let engine = Arc::clone(self);
            join_set.spawn(async move {
                let env_id = link.id.clone();
                let label = link.remote_label.clone();
                let remote_env_id = link.remote_environment_id.clone();
                let res = tokio::time::timeout(
                    UNIFIED_ATTENTION_TIMEOUT,
                    engine.list_remote_attention_items(&env_id),
                )
                .await;
                (env_id, remote_env_id, label, res)
            });
        }

        let mut remote_items: Vec<Value> = Vec::new();
        let mut warnings: Vec<Value> = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            let Ok((env_id, remote_env_id, label, result)) = joined else {
                continue;
            };
            match result {
                Ok(Ok(items)) => {
                    for mut item in items {
                        if let Some(obj) = item.as_object_mut() {
                            obj.insert("environment_id".to_string(), json!(env_id));
                            obj.insert("remote_environment_id".to_string(), json!(remote_env_id));
                            obj.insert("environment_label".to_string(), json!(label));
                        }
                        remote_items.push(item);
                    }
                }
                Ok(Err(err)) => {
                    warnings.push(json!({
                        "environment_id": env_id,
                        "environment_label": label,
                        "error": sanitize_error_for_caller(self.redaction(), &err.to_string()),
                    }));
                }
                Err(_) => {
                    warnings.push(json!({
                        "environment_id": env_id,
                        "environment_label": label,
                        "error": "timed out fetching attention items",
                    }));
                }
            }
        }

        Ok(json!({
            "local": local_items,
            "remote": remote_items,
            "warnings": warnings,
        }))
    }

    /// Enforce that `thread_id` (and its local ancestor chain) did not originate from a linked
    /// remote environment, preventing transitive A -> B -> C delegation chains.
    pub async fn assert_not_remote_originated(&self, thread_id: &str) -> EngineResult<()> {
        if self
            .db()
            .find_origin_fence_for_thread(thread_id)
            .await?
            .is_some()
        {
            return Err(EngineError::PermissionDenied(NON_CHAINING_ERROR.into()));
        }
        Ok(())
    }

    /// Dispatch a delegated task from this daemon (A) to a linked remote environment (B).
    /// Enforces active link state, expiry, access level (`read-only` denied), permission ceiling
    /// narrowing, and strict non-chaining before sending anything over the network.
    pub async fn delegate_to_remote_environment(
        self: &Arc<Self>,
        parent_thread_id: Option<&str>,
        env_id: &str,
        req: DelegateTaskRequest,
    ) -> EngineResult<RemoteDelegationDispatchResult> {
        // Non-chaining fence runs FIRST before any link lookup or network I/O.
        let mut parent_ceiling = AccessPolicy::WorkspaceOnly;
        let mut parent_thread_opt = None;
        let mut parent_agent_opt = None;
        if let Some(tid) = parent_thread_id {
            self.assert_not_remote_originated(tid).await?;
            let parent = self.db().get_thread(tid).await?;
            let agent = self.db().get_agent(&parent.agent_id).await?;
            parent_ceiling = effective_thread_access_policy(&agent, &parent);
            parent_thread_opt = Some(parent);
            parent_agent_opt = Some(agent);
        }

        let record = self.resolve_active_linked_env(env_id).await?;
        if record.access_level == "read-only" {
            return Err(EngineError::PermissionDenied(format!(
                "linked environment {} is read-only and cannot execute delegated tasks",
                record.id
            )));
        }
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;

        // Never widen permission ceiling across machines.
        let mut effective_ceiling = req.requested_access_policy.unwrap_or(parent_ceiling);
        if parent_thread_opt.is_some() && !parent_ceiling.permits(effective_ceiling) {
            return Err(EngineError::PermissionDenied(format!(
                "requested access policy {:?} exceeds parent ceiling {:?}",
                effective_ceiling, parent_ceiling
            )));
        }
        if record.access_level == "approval-required" {
            effective_ceiling = AccessPolicy::WorkspaceOnly;
        }

        let remote_repo_path = req
            .remote_repo_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                parent_thread_opt
                    .as_ref()
                    .and_then(|t| t.repo_path.as_deref())
            })
            .or_else(|| parent_agent_opt.as_ref().map(|a| a.workspace_path.as_str()))
            .ok_or_else(|| {
                EngineError::InvalidState(
                    "remote_repo_path is required when delegating to a linked environment".into(),
                )
            })?
            .to_string();

        let (provider, model) = match &req.target {
            Some(t) => (Some(t.provider.clone()), Some(t.model.clone())),
            None => (None, None),
        };
        let inbound_payload = InboundRemoteDelegationRequest {
            client_request_id: req.client_request_id.clone(),
            title: self.redaction().redact_text(&req.title),
            task: self.redaction().redact_text(&req.task),
            repo_path: remote_repo_path,
            role: req.role,
            provider: provider.clone(),
            model: model.clone(),
            isolation: req.isolation,
            target_paths: req.target_paths.clone(),
            verify_command: req
                .verify_command
                .as_deref()
                .map(|c| self.redaction().redact_text(c)),
            permission_ceiling: Some(effective_ceiling),
            output_schema: req.output_schema.clone(),
        };
        let body = serde_json::to_value(&inbound_payload)?;
        let extra_headers = [
            ("X-OpenSUI-Link-Origin", record.link_origin.as_str()),
            ("X-OpenSUI-Origin-Environment-Id", self.environment_id()),
            ("X-OpenSUI-Link-Access-Level", record.access_level.as_str()),
        ];
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                "/api/environments/inbound/delegate",
                Some(&body),
                &extra_headers,
                Duration::from_secs(30),
            )
            .await?;
        let remote_resp: InboundRemoteTaskResponse =
            serde_json::from_value(val).map_err(|err| {
                EngineError::InvalidState(sanitize_error_for_caller(
                    self.redaction(),
                    &format!("invalid inbound delegate response from remote environment: {err}"),
                ))
            })?;

        let local_task =
            if let (Some(parent), Some(agent)) = (&parent_thread_opt, &parent_agent_opt) {
                let chosen_provider = provider.unwrap_or_else(|| parent.provider.clone());
                let chosen_model = model.unwrap_or_else(|| parent.model.clone());
                let proxy_child = self
                    .db()
                    .create_thread(
                        &agent.id,
                        Some(&parent.id),
                        RelationshipToParent::Subagent,
                        &format!("[{}] {}", record.remote_label, inbound_payload.title),
                        RuntimeInstructionsProfile::Worker,
                        effective_ceiling,
                        &chosen_provider,
                        &chosen_model,
                        &parent.reasoning_effort,
                        parent.repo_path.as_deref(),
                        None,
                        None,
                    )
                    .await?;
                self.db()
                    .update_thread_state(&proxy_child.id, WorkState::Working)
                    .await?;
                let tracked = self
                    .db()
                    .create_remote_delegated_task(
                        req.client_request_id.as_deref(),
                        &parent.id,
                        &proxy_child.id,
                        req.role,
                        &inbound_payload.title,
                        &inbound_payload.task,
                        req.isolation,
                        &req.target_paths,
                        inbound_payload.verify_command.as_deref(),
                        req.max_retries,
                        req.output_schema.as_ref(),
                        &chosen_provider,
                        &chosen_model,
                        &record.id,
                        &remote_resp.task_id,
                        &remote_resp.thread_id,
                    )
                    .await?;
                self.emit_ws(opensui_protocol::WsServerEvent::DelegationUpdated {
                    task: tracked.clone(),
                });

                if matches!(
                    remote_resp.work_state,
                    WorkState::ResultAvailable | WorkState::Failed | WorkState::Cancelled
                ) {
                    let final_summary = remote_resp
                        .summary
                        .clone()
                        .unwrap_or_else(|| "Remote delegated task finished.".to_string());
                    self.finalize_remote_tracked_task(
                        &tracked.id,
                        &parent.id,
                        remote_resp.work_state,
                        &final_summary,
                        remote_resp.output_json.as_ref(),
                    )
                    .await;
                } else {
                    let engine = Arc::clone(self);
                    let local_task_id = tracked.id.clone();
                    let parent_id = parent.id.clone();
                    let env_link_id = record.id.clone();
                    let remote_tid = remote_resp.task_id.clone();
                    tokio::spawn(async move {
                        engine
                            .poll_remote_delegation_until_terminal(
                                &local_task_id,
                                &parent_id,
                                &env_link_id,
                                &remote_tid,
                            )
                            .await;
                    });
                }
                Some(
                    self.db()
                        .get_delegated_task(&tracked.id)
                        .await
                        .unwrap_or(tracked),
                )
            } else {
                None
            };

        Ok(RemoteDelegationDispatchResult {
            target_environment_id: record.id,
            remote_task_id: remote_resp.task_id,
            remote_thread_id: remote_resp.thread_id,
            work_state: remote_resp.work_state,
            summary: remote_resp
                .summary
                .map(|s| sanitize_and_bound_child_summary(&s, 1600, self.redaction())),
            output_json: remote_resp
                .output_json
                .map(|v| self.redaction().redact_json(&v)),
            local_task,
        })
    }

    async fn finalize_remote_tracked_task(
        self: &Arc<Self>,
        local_task_id: &str,
        parent_thread_id: &str,
        state: WorkState,
        summary: &str,
        output_json: Option<&Value>,
    ) {
        let max_chars = self.parent_max_child_summary_chars(parent_thread_id).await;
        let redaction = self.redaction();
        let safe_summary = sanitize_and_bound_child_summary(summary, max_chars, redaction);
        if let Some(output) = output_json {
            let safe_out = redaction.redact_json(output);
            if let Ok(out_s) = serde_json::to_string(&safe_out) {
                let _ = sqlx::query(
                    "UPDATE delegated_tasks SET output_json = ?, updated_at = ? WHERE id = ? AND work_state NOT IN ('result_available','failed','cancelled')",
                )
                .bind(out_s)
                .bind(Utc::now().to_rfc3339())
                .bind(local_task_id)
                .execute(self.db().pool())
                .await;
            }
        }
        match self
            .db()
            .finish_delegation_and_reserve_wake(
                local_task_id,
                state,
                &safe_summary,
                None,
                |parent, children| {
                    render_child_wake_bounded(parent, children, max_chars, redaction)
                },
            )
            .await
        {
            Ok((updated, wake)) => {
                self.emit_ws(opensui_protocol::WsServerEvent::DelegationUpdated { task: updated });
                let attempt_status = match state {
                    WorkState::ResultAvailable => opensui_missions::AttemptStatus::Completed,
                    WorkState::Cancelled => opensui_missions::AttemptStatus::Cancelled,
                    _ => opensui_missions::AttemptStatus::Failed,
                };
                self.handle_rsi_delegated_task_terminal(
                    local_task_id,
                    attempt_status,
                    &safe_summary,
                )
                .await;
                let _ = self.try_deliver_parent_wake(parent_thread_id, wake).await;
            }
            Err(err) => {
                tracing::debug!(
                    task_id = %local_task_id,
                    error = %self.redaction().redact_text(&err.to_string()),
                    "remote delegation finalization skipped or already terminal"
                );
            }
        }
    }

    async fn poll_remote_delegation_until_terminal(
        self: &Arc<Self>,
        local_task_id: &str,
        parent_thread_id: &str,
        env_link_id: &str,
        remote_task_id: &str,
    ) {
        let deadline = tokio::time::Instant::now() + REMOTE_POLL_DEADLINE;
        let mut delay_ms = REMOTE_POLL_INITIAL_MS;
        let path = format!("/api/environments/inbound/tasks/{remote_task_id}");

        loop {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            delay_ms = (delay_ms * 2).min(REMOTE_POLL_MAX_MS);

            if let Ok(local) = self.db().get_delegated_task(local_task_id).await {
                if matches!(
                    local.work_state,
                    WorkState::ResultAvailable | WorkState::Failed | WorkState::Cancelled
                ) {
                    return;
                }
            } else {
                return;
            }

            if tokio::time::Instant::now() >= deadline {
                self.finalize_remote_tracked_task(
                    local_task_id,
                    parent_thread_id,
                    WorkState::Failed,
                    "Remote delegated task timed out waiting for completion.",
                    None,
                )
                .await;
                return;
            }

            let Ok(record) = self.resolve_active_linked_env(env_link_id).await else {
                self.finalize_remote_tracked_task(
                    local_task_id,
                    parent_thread_id,
                    WorkState::Failed,
                    "Linked environment was revoked or expired while remote task was running.",
                    None,
                )
                .await;
                return;
            };
            let Some(base_url) = record.routes.first() else {
                continue;
            };
            let Ok(token) = self.resolve_link_token(&record) else {
                self.finalize_remote_tracked_task(
                    local_task_id,
                    parent_thread_id,
                    WorkState::Failed,
                    "Linked environment credential is no longer available.",
                    None,
                )
                .await;
                return;
            };
            let headers = [("X-OpenSUI-Link-Origin", record.link_origin.as_str())];
            match self
                .remote_http_json(
                    base_url,
                    &token,
                    reqwest::Method::GET,
                    &path,
                    None,
                    &headers,
                    PROBE_TIMEOUT,
                )
                .await
            {
                Ok(val) => {
                    let Ok(resp) = serde_json::from_value::<InboundRemoteTaskResponse>(val) else {
                        continue;
                    };
                    if matches!(
                        resp.work_state,
                        WorkState::ResultAvailable | WorkState::Failed | WorkState::Cancelled
                    ) {
                        let summary = resp
                            .summary
                            .unwrap_or_else(|| "Remote delegated task finished.".to_string());
                        self.finalize_remote_tracked_task(
                            local_task_id,
                            parent_thread_id,
                            resp.work_state,
                            &summary,
                            resp.output_json.as_ref(),
                        )
                        .await;
                        return;
                    }
                }
                Err(EngineError::PermissionDenied(msg)) => {
                    self.finalize_remote_tracked_task(
                        local_task_id,
                        parent_thread_id,
                        WorkState::Failed,
                        &msg,
                        None,
                    )
                    .await;
                    return;
                }
                Err(_) => {
                    // Transient network/restart blip: keep polling until deadline.
                }
            }
        }
    }

    async fn ensure_remote_inbound_anchor_thread(
        &self,
        origin_environment_id: &str,
        repo_path: &str,
        provider: &str,
        model: &str,
        ceiling: AccessPolicy,
    ) -> EngineResult<opensui_protocol::Thread> {
        let agent_name = format!(
            "Remote Origin {}",
            origin_environment_id.chars().take(24).collect::<String>()
        );
        let agents = self.db().list_agents_filtered(true).await?;
        let agent = match agents
            .into_iter()
            .find(|a| a.name == agent_name && a.hidden_at.is_none())
        {
            Some(existing) => existing,
            None => {
                self.db()
                    .create_agent(CreateAgentRequest {
                        name: agent_name,
                        role_title: "Remote delegated worker".into(),
                        execution_role: ExecutionRole::Orchestrator,
                        workspace_path: repo_path.to_string(),
                        standing_instructions: "Executes bounded delegated tasks received from a linked OpenSUI environment. Never chains delegations to other linked environments.".into(),
                        droplet_config: SuiDropletConfig::default(),
                        primary_provider: provider.to_string(),
                        primary_provider_instance_id: None,
                        target_environment_id: None,
                        primary_model: model.to_string(),
                        reasoning_effort: "high".into(),
                        backup_models: vec![],
                        delegation_policy: opensui_protocol::DelegationPolicy {
                            allowed_providers: vec![],
                            permission_ceiling: ceiling,
                            ..Default::default()
                        },
                        access_policy: ceiling,
                        busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
                        handoff_token_cap: 16_000,
                        auto_compact_threshold_pct: 75,
                    })
                    .await?
            }
        };
        let parent_thread = self
            .db()
            .create_thread(
                &agent.id,
                None,
                RelationshipToParent::Root,
                &format!("Inbound from {origin_environment_id}"),
                RuntimeInstructionsProfile::Worker,
                ceiling,
                provider,
                model,
                "high",
                Some(repo_path),
                None,
                None,
            )
            .await?;
        Ok(parent_thread)
    }

    /// Receive and execute a cross-machine delegation on this daemon (B).
    /// Stamps `origin_environment_id` and `origin_link_id` atomically inside the publishing
    /// transaction so transitive A -> B -> C chaining is impossible from the first instant.
    pub async fn accept_inbound_remote_delegation(
        self: &Arc<Self>,
        origin_environment_id: &str,
        link_origin: &str,
        access_level: &str,
        req: InboundRemoteDelegationRequest,
    ) -> EngineResult<InboundRemoteTaskResponse> {
        let origin_env = validate_origin_env_header(origin_environment_id, self.environment_id())?;
        let origin_link = validate_link_origin_header(link_origin)?;
        let normalized_level = access_level.trim().to_ascii_lowercase();
        if !is_valid_access_level(&normalized_level) {
            return Err(EngineError::PermissionDenied(
                "invalid X-OpenSUI-Link-Access-Level header".into(),
            ));
        }
        if normalized_level == "read-only" {
            return Err(EngineError::PermissionDenied(
                "read-only link cannot execute inbound delegated tasks".into(),
            ));
        }
        let repo_path = validate_inbound_repo_path(&req.repo_path)?;

        let caps = self.providers().list_capabilities();
        let chosen_provider = match req
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(requested) => {
                if !caps.iter().any(|c| c.provider_id == requested) {
                    return Err(EngineError::InvalidState(format!(
                        "requested provider '{requested}' is not registered on target machine"
                    )));
                }
                requested.to_string()
            }
            None => caps
                .iter()
                .find(|c| c.installed || c.binary_available)
                .or_else(|| caps.first())
                .map(|c| c.provider_id.clone())
                .ok_or_else(|| {
                    EngineError::InvalidState(
                        "target machine has no registered provider to execute task".into(),
                    )
                })?,
        };
        let chosen_model = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                caps.iter()
                    .find(|c| c.provider_id == chosen_provider)
                    .and_then(|c| c.models.first().cloned())
            })
            .unwrap_or_else(|| "default".to_string());

        let mut ceiling = req
            .permission_ceiling
            .unwrap_or(AccessPolicy::WorkspaceOnly);
        if normalized_level == "approval-required" {
            ceiling = AccessPolicy::WorkspaceOnly;
        }

        // Namespace idempotency key by receiving-side link_origin so multiple callers never collide.
        let namespaced_cid = req
            .client_request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cid| format!("remote:{origin_link}:{cid}"));
        if let Some(cid) = namespaced_cid.as_deref() {
            if let Some(existing) = self.db().find_delegated_task_by_client_id(cid).await? {
                if existing.origin_link_id.as_deref() != Some(origin_link.as_str()) {
                    return Err(EngineError::PermissionDenied(
                        "inbound delegated task belongs to a different link origin".into(),
                    ));
                }
                return Ok(InboundRemoteTaskResponse {
                    task_id: existing.id,
                    thread_id: existing.child_thread_id,
                    work_state: existing.work_state,
                    summary: existing
                        .summary
                        .map(|s| sanitize_and_bound_child_summary(&s, 1600, self.redaction())),
                    output_json: existing
                        .output_json
                        .map(|v| self.redaction().redact_json(&v)),
                });
            }
        }

        let parent_thread = self
            .ensure_remote_inbound_anchor_thread(
                &origin_env,
                &repo_path,
                &chosen_provider,
                &chosen_model,
                ceiling,
            )
            .await?;

        let (worktree_path, worktree_branch) = if req.isolation == IsolationMode::Worktree {
            let slug = format!(
                "remote-{}-{}",
                req.role.as_str(),
                &Uuid::new_v4().simple().to_string()[..8]
            );
            let handle = self
                .worktree_manager()
                .create_worktree(&repo_path, &slug, None)
                .await?;
            (
                Some(handle.worktree_path.to_string_lossy().to_string()),
                Some(handle.branch),
            )
        } else {
            (None, None)
        };

        let delegate_req = DelegateTaskRequest {
            client_request_id: namespaced_cid,
            title: self.redaction().redact_text(&req.title),
            task: self.redaction().redact_text(&req.task),
            role: req.role,
            target: Some(ModelTarget {
                provider: chosen_provider,
                model: chosen_model,
                reasoning_effort: "high".into(),
            }),
            isolation: req.isolation,
            base_ref: None,
            target_paths: req.target_paths,
            verify_command: req.verify_command,
            max_retries: 1,
            requested_access_policy: Some(ceiling),
            output_schema: req.output_schema,
            mode: DelegationMode::Async,
            target_environment_id: None,
            remote_repo_path: None,
        };

        let child_thread_id = format!("thr_{}", Uuid::new_v4().simple());
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let outcome = match self
            .spawn_delegated_task_writes_in_tx(
                &mut tx,
                &parent_thread.id,
                &child_thread_id,
                &delegate_req,
                worktree_path.as_deref(),
                worktree_branch.as_deref(),
                None,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        };
        let stamped_task = self
            .db()
            .set_delegated_task_origin_in_transaction(
                &mut tx,
                &outcome.task.id,
                &origin_env,
                &origin_link,
            )
            .await?;
        tx.commit().await?;

        if outcome.freshly_published {
            let mut stamped_outcome = outcome;
            stamped_outcome.task = stamped_task.clone();
            let _ = self
                .finalize_delegation_spawn_projections(
                    &stamped_outcome,
                    &delegate_req,
                    ceiling,
                    worktree_path.as_deref(),
                    true,
                )
                .await;
            let engine = Arc::clone(self);
            let task_id = stamped_task.id.clone();
            let repo_key = repo_path.clone();
            tokio::spawn(async move {
                let _ = engine
                    .run_delegated_child_closed_loop(&task_id, &repo_key)
                    .await;
            });
        }

        Ok(InboundRemoteTaskResponse {
            task_id: stamped_task.id,
            thread_id: stamped_task.child_thread_id,
            work_state: stamped_task.work_state,
            summary: stamped_task
                .summary
                .map(|s| sanitize_and_bound_child_summary(&s, 1600, self.redaction())),
            output_json: stamped_task
                .output_json
                .map(|v| self.redaction().redact_json(&v)),
        })
    }

    /// Return bounded redacted state for an inbound delegated task, strictly scoped to the
    /// originating `link_origin` so callers cannot inspect tasks from other links.
    pub async fn get_inbound_remote_task(
        &self,
        task_id: &str,
        expected_origin_link: &str,
    ) -> EngineResult<InboundRemoteTaskResponse> {
        let expected = validate_link_origin_header(expected_origin_link)?;
        let task = self.db().get_delegated_task(task_id).await?;
        if task.origin_link_id.as_deref() != Some(expected.as_str()) {
            return Err(EngineError::PermissionDenied(
                "task does not belong to the presenting link origin".into(),
            ));
        }
        Ok(InboundRemoteTaskResponse {
            task_id: task.id,
            thread_id: task.child_thread_id,
            work_state: task.work_state,
            summary: task
                .summary
                .map(|s| sanitize_and_bound_child_summary(&s, 1600, self.redaction())),
            output_json: task.output_json.map(|v| self.redaction().redact_json(&v)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn url_validator_enforces_ssrf_and_transport_rules() {
        for blocked in [
            "http://169.254.169.254",
            "http://169.254.169.254/latest/meta-data",
            "https://169.254.169.254",
            "http://example.com",
            "http://8.8.8.8:8080",
            "http://0.0.0.0:3000",
            "https://0.0.0.0",
            "https://[::]",
            "https://[fe80::1]",
            "https://[fd00:ec2::254]",
            "https://[::ffff:169.254.169.254]",
            "file:///etc/passwd",
            "ftp://127.0.0.1:21",
            "https://user:pass@127.0.0.1:3000",
            "http://127.0.0.1:3000?foo=bar",
            "http://127.0.0.1:3000#frag",
            "http://127.0.0.1:3000\n",
        ] {
            assert!(
                validate_remote_environment_url(blocked).await.is_err(),
                "expected URL to be rejected: {blocked}"
            );
        }

        for allowed in [
            "http://127.0.0.1:3000",
            "http://127.0.0.1:3000/",
            "http://[::1]:3000",
            "http://100.64.0.10:3000",
            "http://100.127.255.254:3000",
            "http://[fd7a:115c:a1e0::1]:3000",
            "https://127.0.0.1:8443",
        ] {
            let res = validate_remote_environment_url(allowed).await;
            assert!(
                res.is_ok(),
                "expected URL to be allowed: {allowed}: {res:?}"
            );
        }
        assert!(is_tailscale_hostname("mac-studio.tail1234.ts.net"));
        assert!(!is_tailscale_hostname("ts.net"));
        assert!(!is_tailscale_hostname("evil-ts.net"));
    }

    #[test]
    fn link_request_debug_redacts_token() {
        let req = LinkRemoteEnvironmentRequest {
            label: "Mac".into(),
            base_url: "http://127.0.0.1:4100".into(),
            access_level: "task-delegate".into(),
            auth_token: "super-secret-token-value-12345".into(),
            expires_in_days: Some(30),
        };
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("super-secret-token-value-12345"));
        assert!(dbg.contains("[REDACTED]"));
    }
}
