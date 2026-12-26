use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use opensui_acp::ProviderCapabilities;
pub use opensui_connect::LinkedEnvironmentRecord;
use opensui_protocol::{
    AccessPolicy, BrowseDirRequest, BrowseDirResponse, DelegateTaskRequest, DelegatedTask,
    DelegationMode, DelegationRole, DiscoverProjectsResponse, ExecutionRole, IsolationMode,
    ModelTarget, RelationshipToParent, RuntimeInstructionsProfile, SuiDropletConfig, WorkState,
};
use opensui_vault::SecretScope;
use rand::RngCore;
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
pub const INBOUND_LINK_TOKEN_PREFIX: &str = "osui_lnk_";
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
/// Deliberately omits `auth_secret_ref`, `inbound_token_hash`, and any raw token material.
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
        let now = Utc::now();
        let has_auth_token = r.auth_secret_ref.is_some() || r.inbound_token_hash.is_some();
        let base_url = r.routes.first().cloned();
        let status = if r.status == "active" && link_is_expired(&r, now) {
            "expired".to_string()
        } else {
            r.status
        };
        Self {
            id: r.id,
            direction: r.direction,
            local_environment_id: r.local_environment_id,
            remote_environment_id: r.remote_environment_id,
            remote_label: r.remote_label,
            access_level: r.access_level,
            status,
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

/// Target-side enrollment request sent to `POST /api/environments/incoming/register`
/// (authenticated with the target daemon's setup token/session).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterIncomingLinkRequest {
    pub origin_environment_id: String,
    pub origin_label: String,
    pub origin_noise_public_key: String,
    pub origin_signing_public_key: String,
    pub origin_key_fingerprint: String,
    #[serde(default = "default_access_level")]
    pub access_level: String,
    #[serde(default)]
    pub expires_in_days: Option<u32>,
}

/// Returned ONCE by `POST /api/environments/incoming/register`.
/// Custom `Debug` redacts `link_token`.
#[derive(Clone, Serialize, Deserialize)]
pub struct RegisterIncomingLinkResponse {
    pub incoming_link_id: String,
    pub link_origin: String,
    pub link_token: String,
    pub access_level: String,
    pub expires_at: DateTime<Utc>,
    pub remote_self: SelfEnvironmentInfo,
}

impl fmt::Debug for RegisterIncomingLinkResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterIncomingLinkResponse")
            .field("incoming_link_id", &self.incoming_link_id)
            .field("link_origin", &self.link_origin)
            .field("link_token", &"[REDACTED]")
            .field("access_level", &self.access_level)
            .field("expires_at", &self.expires_at)
            .field("remote_self", &self.remote_self)
            .finish()
    }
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

/// Typed failure for incoming link token authentication so HTTP maps invalid/missing tokens
/// to 401 and revoked/expired tokens to 403.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundLinkAuthError {
    Unauthorized(&'static str),
    Forbidden(String),
}

fn is_valid_access_level(level: &str) -> bool {
    VALID_ACCESS_LEVELS.contains(&level)
}

pub fn hash_inbound_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn generate_inbound_link_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    format!(
        "{INBOUND_LINK_TOKEN_PREFIX}{}{hex}",
        Uuid::new_v4().simple()
    )
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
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
            let o = v4.octets();
            o[0] == 0 // 0.0.0.0/8 ("this host on this network")
                || v4.is_link_local() // 169.254.0.0/16 (cloud metadata)
                || v4.is_multicast() // 224.0.0.0/4
                || v4.is_broadcast() // 255.255.255.255
                || o == [168, 63, 129, 16] // Azure WireServer
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            if v6.is_unspecified()
                || v6.is_multicast()
                || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (segs[0] == 0xfd00 && segs[1] == 0x0ec2 && segs[7] == 0x0254)
            // AWS IPv6 IMDS
            {
                return true;
            }
            // NAT64 well-known prefix 64:ff9b::/96 embeds an IPv4 address in the last 32 bits.
            if segs[0] == 0x0064
                && segs[1] == 0xff9b
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0
            {
                let octets = v6.octets();
                let embedded = Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]);
                return is_forbidden_remote_ip(IpAddr::V4(embedded));
            }
            // Deprecated IPv4-compatible IPv6 ::/96 (excluding :: and ::1).
            if segs[0] == 0
                && segs[1] == 0
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0
                && !v6.is_loopback()
            {
                return true;
            }
            false
        }
    }
}

fn ip_is_loopback_or_tailscale(raw_ip: IpAddr) -> bool {
    match raw_ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || is_tailscale_ipv4(v4),
        IpAddr::V6(v6) => v6.is_loopback() || is_tailscale_ipv6(v6),
    }
}

pub fn validate_provider_id(provider_id: &str) -> EngineResult<&str> {
    let trimmed = provider_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed == "."
        || trimmed == ".."
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(EngineError::InvalidState("invalid provider_id".into()));
    }
    Ok(trimmed)
}

pub fn validate_remote_task_id(task_id: &str) -> EngineResult<&str> {
    let trimmed = task_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(EngineError::InvalidState("invalid remote_task_id".into()));
    }
    Ok(trimmed)
}

/// Strict SSRF & transport validator for remote OpenSUI environment base URLs.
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

fn link_secret_scope(scope_key: &str, label: &str) -> SecretScope {
    SecretScope {
        thread_id: format!("env-link:{scope_key}"),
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

fn validate_inbound_repo_path(raw: &str) -> EngineResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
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
    if !canonical.is_dir() || canonical.parent().is_none() {
        return Err(EngineError::InvalidState(
            "remote repo_path must be a non-root directory on target machine".into(),
        ));
    }
    canonical
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| EngineError::InvalidState("remote repo_path is not valid UTF-8".into()))
}

fn anchor_ceiling_for_link(access_level: &str) -> AccessPolicy {
    match access_level {
        "full-access" => AccessPolicy::FullAutoMerge,
        "task-delegate" => AccessPolicy::AskFirst,
        _ => AccessPolicy::WorkspaceOnly,
    }
}

fn clamp_inbound_permission_ceiling(
    access_level: &str,
    requested: Option<AccessPolicy>,
) -> EngineResult<AccessPolicy> {
    match access_level {
        "read-only" => Err(EngineError::PermissionDenied(
            "read-only incoming link cannot execute delegated tasks".into(),
        )),
        "approval-required" => Ok(AccessPolicy::WorkspaceOnly),
        // Never allow FullAutoMerge on non-full-access links even if caller asks for it.
        "task-delegate" => Ok(requested
            .unwrap_or(AccessPolicy::WorkspaceOnly)
            .min(AccessPolicy::AskFirst)),
        "full-access" => Ok(requested.unwrap_or(AccessPolicy::WorkspaceOnly)),
        _ => Err(EngineError::PermissionDenied(
            "incoming link has unrecognized access level".into(),
        )),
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

fn ensure_key_pinning(
    existing: Option<&LinkedEnvironmentRecord>,
    new_fingerprint: &str,
    direction_label: &str,
) -> EngineResult<()> {
    if let Some(prev) = existing {
        let now = Utc::now();
        let active_pin =
            prev.status == "active" && prev.revoked_at.is_none() && !link_is_expired(prev, now);
        if active_pin
            && !prev.remote_key_fingerprint.is_empty()
            && prev.remote_key_fingerprint != new_fingerprint
        {
            return Err(EngineError::Conflict(format!(
                "refusing to replace active {direction_label} link {} because remote key fingerprint changed (revoke first if host was intentionally replaced)",
                prev.id
            )));
        }
    }
    Ok(())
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

    /// Returns both outgoing and incoming link summaries (no raw tokens, hashes, or vault refs).
    pub async fn list_linked_environment_summaries(
        &self,
    ) -> EngineResult<Vec<LinkedEnvironmentSummary>> {
        let records = self.connect_repo.list_linked_environments(None).await?;
        Ok(records
            .into_iter()
            .map(LinkedEnvironmentSummary::from)
            .collect())
    }

    /// Returns only outgoing link summaries (for MCP `environment_links`).
    pub async fn list_outgoing_linked_environment_summaries(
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

    /// Target-side enrollment: creates or rotates a `direction = 'incoming'` row in SQLite
    /// storing ONLY the BLAKE3 hash of a freshly generated scoped `osui_lnk_...` token.
    pub async fn register_incoming_link(
        &self,
        req: RegisterIncomingLinkRequest,
    ) -> EngineResult<RegisterIncomingLinkResponse> {
        let origin_env = req.origin_environment_id.trim();
        if origin_env.is_empty()
            || origin_env.len() > 128
            || !origin_env.is_ascii()
            || origin_env.chars().any(char::is_control)
        {
            return Err(EngineError::InvalidState(
                "origin_environment_id must be a valid non-empty ASCII identifier".into(),
            ));
        }
        if origin_env == self.environment_id() {
            return Err(EngineError::InvalidState(
                "cannot register an incoming link from this same environment".into(),
            ));
        }
        let access_level = req.access_level.trim().to_ascii_lowercase();
        if !is_valid_access_level(&access_level) {
            return Err(EngineError::InvalidState(format!(
                "access_level must be one of: {}",
                VALID_ACCESS_LEVELS.join(", ")
            )));
        }
        if req.origin_noise_public_key.trim().is_empty()
            || req.origin_signing_public_key.trim().is_empty()
            || req.origin_key_fingerprint.trim().is_empty()
        {
            return Err(EngineError::InvalidState(
                "origin public keys and key fingerprint are required".into(),
            ));
        }

        let existing = self
            .connect_repo
            .get_linked_environment_by_remote_id("incoming", self.environment_id(), origin_env)
            .await?;
        ensure_key_pinning(
            existing.as_ref(),
            req.origin_key_fingerprint.trim(),
            "incoming",
        )?;

        let label = {
            let trimmed = req.origin_label.trim();
            if trimmed.is_empty() {
                "Linked caller".to_string()
            } else {
                self.redaction()
                    .redact_text(&trimmed.chars().take(80).collect::<String>())
            }
        };
        let expires_days = req.expires_in_days.unwrap_or(30).clamp(1, 365);
        let expires_at = Utc::now() + chrono::Duration::days(i64::from(expires_days));
        let link_origin = format!("link:{origin_env}:{}", self.environment_id());

        let link_token = generate_inbound_link_token();
        self.redaction().register_secret(&link_token);
        let token_hash = hash_inbound_token(&link_token);

        let incoming_link_id = self
            .connect_repo
            .upsert_incoming_linked_environment(
                opensui_connect::NewLinkedEnvironmentRow {
                    direction: "incoming".to_string(),
                    local_environment_id: self.environment_id().to_string(),
                    remote_environment_id: origin_env.to_string(),
                    remote_label: label,
                    remote_noise_public_key: req.origin_noise_public_key.trim().to_string(),
                    remote_signing_public_key: req.origin_signing_public_key.trim().to_string(),
                    remote_key_fingerprint: req.origin_key_fingerprint.trim().to_string(),
                    access_level: access_level.clone(),
                    scopes: vec![access_level.clone()],
                    permission_ceiling: vec![access_level.clone()],
                    link_origin: link_origin.clone(),
                    routes: json!([]),
                    relay_urls: json!([]),
                    expires_at: Some(expires_at),
                },
                &token_hash,
            )
            .await?;

        Ok(RegisterIncomingLinkResponse {
            incoming_link_id,
            link_origin,
            link_token,
            access_level,
            expires_at,
            remote_self: self.get_self_environment_info(),
        })
    }

    /// Authenticate a scoped inbound link bearer token against Daemon B's authoritative
    /// `direction = 'incoming'` database row. Caller headers are never trusted.
    pub async fn authenticate_incoming_link_token(
        &self,
        raw_token: &str,
    ) -> Result<LinkedEnvironmentRecord, InboundLinkAuthError> {
        let token = raw_token.trim();
        if !token.starts_with(INBOUND_LINK_TOKEN_PREFIX) || token.len() < 40 {
            return Err(InboundLinkAuthError::Unauthorized(
                "invalid inbound link token",
            ));
        }
        let expected_hash = hash_inbound_token(token);
        let Some(record) = self
            .connect_repo
            .get_incoming_link_by_token_hash(&expected_hash)
            .await
            .map_err(|_| InboundLinkAuthError::Unauthorized("inbound link lookup failed"))?
        else {
            return Err(InboundLinkAuthError::Unauthorized(
                "unknown or revoked inbound link token",
            ));
        };
        let stored_hash = record
            .inbound_token_hash
            .as_deref()
            .ok_or(InboundLinkAuthError::Unauthorized("inbound link revoked"))?;
        if !constant_time_eq_bytes(stored_hash.as_bytes(), expected_hash.as_bytes()) {
            return Err(InboundLinkAuthError::Unauthorized(
                "invalid inbound link token",
            ));
        }
        if record.direction != "incoming"
            || record.status != "active"
            || record.revoked_at.is_some()
        {
            return Err(InboundLinkAuthError::Forbidden(format!(
                "incoming link {} is not active",
                record.id
            )));
        }
        if link_is_expired(&record, Utc::now()) {
            return Err(InboundLinkAuthError::Forbidden(format!(
                "incoming link {} has expired",
                record.id
            )));
        }
        Ok(record)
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
        // Outgoing tokens are stored under stable scope keyed by remote_environment_id.
        let stable_scope_key = format!(
            "out:{}:{}",
            self.environment_id(),
            record.remote_environment_id
        );
        self.vault()
            .resolve_secret_by_id_for_scope(
                secret_id,
                &format!("env-link:{stable_scope_key}"),
                LINK_AGENT_ID,
            )
            .or_else(|_| {
                self.vault().resolve_secret_by_id_for_scope(
                    secret_id,
                    &format!("env-link:{}", record.id),
                    LINK_AGENT_ID,
                )
            })
            .map_err(|_| {
                EngineError::PermissionDenied(format!(
                    "linked environment {} credential is unavailable or expired",
                    record.id
                ))
            })
    }

    #[allow(clippy::too_many_arguments)]
    async fn remote_http_json_pinned(
        &self,
        endpoint: &ValidatedRemoteEndpoint,
        client: &reqwest::Client,
        token: &str,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> EngineResult<Value> {
        let url = format!("{}{}", endpoint.normalized_url, path);
        let mut req = client.request(method, &url).bearer_auth(token);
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

    async fn remote_http_json(
        &self,
        base_url: &str,
        token: &str,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> EngineResult<Value> {
        let endpoint = validate_remote_environment_url(base_url).await?;
        let client = build_pinned_client(&endpoint, timeout)?;
        self.remote_http_json_pinned(&endpoint, &client, token, method, path, body)
            .await
    }

    async fn probe_remote_endpoint_with_token(
        &self,
        base_url: &str,
        token: &str,
    ) -> EngineResult<(SelfEnvironmentInfo, Vec<ProviderCapabilities>, String)> {
        // Single DNS lookup & single pinned client for consecutive probe requests.
        let endpoint = validate_remote_environment_url(base_url).await?;
        let client = build_pinned_client(&endpoint, PROBE_TIMEOUT)?;
        let self_val = self
            .remote_http_json_pinned(
                &endpoint,
                &client,
                token,
                reqwest::Method::GET,
                "/api/environments/inbound/self",
                None,
            )
            .await?;
        let info: SelfEnvironmentInfo = serde_json::from_value(self_val).map_err(|err| {
            EngineError::InvalidState(sanitize_error_for_caller(
                self.redaction(),
                &format!("invalid remote self payload: {err}"),
            ))
        })?;
        if info.environment_id.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "remote environment reported an empty environment_id".into(),
            ));
        }
        let providers_val = self
            .remote_http_json_pinned(
                &endpoint,
                &client,
                token,
                reqwest::Method::GET,
                "/api/environments/inbound/providers",
                None,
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
        let setup_token = req.auth_token.trim().to_string();
        if setup_token.is_empty() {
            return Err(EngineError::InvalidState(
                "auth_token must not be empty".into(),
            ));
        }
        if setup_token.chars().filter(|c| !c.is_whitespace()).count() < 6 {
            return Err(EngineError::InvalidState(
                "auth_token must contain at least 6 non-whitespace characters".into(),
            ));
        }
        // Register setup token immediately so even a failed first request cannot leak it.
        self.redaction().register_secret(&setup_token);

        let label = {
            let trimmed = req.label.trim();
            if trimmed.is_empty() {
                "Linked machine".to_string()
            } else {
                self.redaction()
                    .redact_text(&trimmed.chars().take(80).collect::<String>())
            }
        };
        let expires_days = req.expires_in_days.unwrap_or(30).clamp(1, 365);
        let ttl = chrono::Duration::days(i64::from(expires_days));
        let expires_at = Utc::now() + ttl;

        // Validate URL once and reuse a single pinned client for preflight, enrollment, and probe.
        let endpoint = validate_remote_environment_url(&req.base_url).await?;
        let client = build_pinned_client(&endpoint, PROBE_TIMEOUT)?;
        let self_info = self.get_self_environment_info();

        // P2 #5: Preflight /api/environments/self BEFORE mutating B via /incoming/register so
        // self-links or active key-pinning mismatches never overwrite B's active inbound_token_hash.
        let pre_self_val = self
            .remote_http_json_pinned(
                &endpoint,
                &client,
                &setup_token,
                reqwest::Method::GET,
                "/api/environments/self",
                None,
            )
            .await?;
        let pre_self: SelfEnvironmentInfo =
            serde_json::from_value(pre_self_val).map_err(|err| {
                EngineError::InvalidState(sanitize_error_for_caller(
                    self.redaction(),
                    &format!("invalid /api/environments/self payload: {err}"),
                ))
            })?;
        if pre_self.environment_id.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "remote environment reported an empty environment_id".into(),
            ));
        }
        if pre_self.environment_id == self.environment_id() {
            return Err(EngineError::InvalidState(
                "cannot link this environment to itself".into(),
            ));
        }
        let existing = self
            .connect_repo
            .get_linked_environment_by_remote_id(
                "outgoing",
                self.environment_id(),
                &pre_self.environment_id,
            )
            .await?;
        ensure_key_pinning(existing.as_ref(), &pre_self.key_fingerprint, "outgoing")?;
        let old_secret_ref = existing.as_ref().and_then(|r| r.auth_secret_ref.clone());

        // Use the setup token ONLY for target-side enrollment, then discard it.
        let enroll_payload = json!(RegisterIncomingLinkRequest {
            origin_environment_id: self_info.environment_id.clone(),
            origin_label: self_info.host_label.clone(),
            origin_noise_public_key: self_info.noise_public_key.clone(),
            origin_signing_public_key: self_info.signing_public_key.clone(),
            origin_key_fingerprint: self_info.key_fingerprint.clone(),
            access_level: access_level.clone(),
            expires_in_days: Some(expires_days),
        });
        let enroll_val = self
            .remote_http_json_pinned(
                &endpoint,
                &client,
                &setup_token,
                reqwest::Method::POST,
                "/api/environments/incoming/register",
                Some(&enroll_payload),
            )
            .await?;
        let enrolled: RegisterIncomingLinkResponse =
            serde_json::from_value(enroll_val).map_err(|err| {
                EngineError::InvalidState(sanitize_error_for_caller(
                    self.redaction(),
                    &format!("invalid /api/environments/incoming/register payload: {err}"),
                ))
            })?;
        // Immediately register the returned scoped link token in RedactionRegistry.
        self.redaction().register_secret(&enrolled.link_token);

        if enrolled.remote_self.environment_id != pre_self.environment_id
            || enrolled.remote_self.key_fingerprint != pre_self.key_fingerprint
        {
            return Err(EngineError::Conflict(
                "remote environment identity changed between preflight and enrollment".into(),
            ));
        }

        // Probe providers using the freshly issued SCOPED link token (same pinned client).
        let providers_val = self
            .remote_http_json_pinned(
                &endpoint,
                &client,
                &enrolled.link_token,
                reqwest::Method::GET,
                "/api/environments/inbound/providers",
                None,
            )
            .await?;
        let remote_providers: Vec<ProviderCapabilities> =
            serde_json::from_value(providers_val).unwrap_or_default();

        // P1 #5 Vault-Before-Active: store ONLY the scoped per-link token in vault BEFORE
        // activating the DB row so an active link can never lack a valid secret reference.
        let stable_scope_key = format!(
            "out:{}:{}",
            self.environment_id(),
            enrolled.remote_self.environment_id
        );
        let secret_ref = self.vault().store_secret(
            link_secret_scope(&stable_scope_key, &label),
            &enrolled.link_token,
            ttl,
            false,
        )?;

        let caps_json = capabilities_value_from_probe(&enrolled.remote_self, &remote_providers);
        let routes = vec![endpoint.normalized_url.clone()];
        let link_id = match self
            .connect_repo
            .upsert_outgoing_linked_environment_with_auth_ref(
                opensui_connect::NewLinkedEnvironmentRow {
                    direction: "outgoing".to_string(),
                    local_environment_id: self.environment_id().to_string(),
                    remote_environment_id: enrolled.remote_self.environment_id.clone(),
                    remote_label: label,
                    remote_noise_public_key: enrolled.remote_self.noise_public_key.clone(),
                    remote_signing_public_key: enrolled.remote_self.signing_public_key.clone(),
                    remote_key_fingerprint: enrolled.remote_self.key_fingerprint.clone(),
                    access_level: enrolled.access_level.clone(),
                    scopes: vec![enrolled.access_level.clone()],
                    permission_ceiling: vec![enrolled.access_level.clone()],
                    link_origin: enrolled.link_origin,
                    routes: json!(routes),
                    relay_urls: json!([]),
                    expires_at: Some(enrolled.expires_at.min(expires_at)),
                },
                &secret_ref.id,
                &caps_json,
                &routes,
            )
            .await
        {
            Ok(id) => id,
            Err(err) => {
                let _ = self.vault().drop_secret(&secret_ref.id);
                return Err(EngineError::Connect(err));
            }
        };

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
                // P2 #6: Enforce key fingerprint pinning during health probes too.
                if let Err(pin_err) =
                    ensure_key_pinning(Some(&record), &info.key_fingerprint, "outgoing")
                {
                    let safe_err =
                        sanitize_error_for_caller(self.redaction(), &pin_err.to_string());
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
                    return Err(pin_err);
                }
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

    /// Revokes either an outgoing link (dropping its vaulted token) or an incoming link
    /// (clearing its BLAKE3 token hash so the caller immediately loses access).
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
                "/api/environments/inbound/fs/browse",
                Some(&body),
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
                "/api/environments/inbound/fs/discover-projects",
                Some(&json!({})),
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
                "/api/environments/inbound/providers",
                None,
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
        let safe_provider = validate_provider_id(provider_id)?;
        let encoded_provider = safe_provider.replace(':', "%3A");
        let record = self.resolve_active_linked_env(env_id).await?;
        let base_url = record.routes.first().ok_or_else(|| {
            EngineError::InvalidState(format!("linked environment {} has no base URL", record.id))
        })?;
        let token = self.resolve_link_token(&record)?;
        let path = format!("/api/environments/inbound/providers/{encoded_provider}/probe-models");
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                &path,
                Some(&req),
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
                "/api/environments/inbound/attention",
                None,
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

    /// Best-effort cancellation propagation from Daemon A to Daemon B. Must be called outside
    /// any SQLite lock so network I/O never blocks database transactions.
    pub async fn cancel_remote_delegation_best_effort(
        &self,
        env_id: &str,
        remote_task_id: &str,
        reason: Option<&str>,
    ) {
        let Ok(safe_remote_id) = validate_remote_task_id(remote_task_id) else {
            return;
        };
        let Ok(record) = self.resolve_active_linked_env(env_id).await else {
            return;
        };
        let Some(base_url) = record.routes.first() else {
            return;
        };
        let Ok(token) = self.resolve_link_token(&record) else {
            return;
        };
        let path = format!("/api/environments/inbound/tasks/{safe_remote_id}/cancel");
        let payload = json!({ "reason": reason.unwrap_or("cancelled by caller environment") });
        let _ = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                &path,
                Some(&payload),
                Duration::from_secs(5),
            )
            .await;
    }

    /// Dispatch a delegated task from this daemon (A) to a linked remote environment (B).
    /// Sends ONLY the scoped per-link bearer token; Daemon B derives origin identity and
    /// access level strictly from its own incoming link DB row.
    pub async fn delegate_to_remote_environment(
        self: &Arc<Self>,
        parent_thread_id: Option<&str>,
        env_id: &str,
        req: DelegateTaskRequest,
    ) -> EngineResult<RemoteDelegationDispatchResult> {
        self.delegate_to_remote_environment_with_fence(parent_thread_id, env_id, req, None)
            .await
    }

    pub async fn delegate_to_remote_environment_with_fence(
        self: &Arc<Self>,
        parent_thread_id: Option<&str>,
        env_id: &str,
        req: DelegateTaskRequest,
        claim_fence: Option<(&str, u32)>,
    ) -> EngineResult<RemoteDelegationDispatchResult> {
        let mut parent_ceiling = AccessPolicy::WorkspaceOnly;
        let mut parent_thread_opt = None;
        let mut parent_agent_opt = None;
        if let Some(tid) = parent_thread_id {
            self.assert_not_remote_originated(tid).await?;
            if let Some(cid) = req.client_request_id.as_deref() {
                if let Some(existing) = self
                    .db()
                    .find_delegated_task_by_request_id(tid, cid)
                    .await?
                {
                    return Ok(RemoteDelegationDispatchResult {
                        target_environment_id: existing
                            .target_environment_id
                            .clone()
                            .unwrap_or_else(|| env_id.to_string()),
                        remote_task_id: existing.remote_task_id.clone().unwrap_or_default(),
                        remote_thread_id: existing.remote_thread_id.clone().unwrap_or_default(),
                        work_state: existing.work_state,
                        summary: existing.summary.clone(),
                        output_json: existing.output_json.clone(),
                        local_task: Some(existing),
                    });
                }
            }
            let parent = self.db().get_thread(tid).await?;
            let agent = self.db().get_agent(&parent.agent_id).await?;
            // P1 #4: Enforce delegation policy and concurrency consistently on direct HTTP
            // POST /api/environments/{env_id}/delegate as well as spawn_delegated_task.
            if let Some(target_req) = &req.target {
                if !agent.delegation_policy.allowed_providers.is_empty()
                    && !agent
                        .delegation_policy
                        .allowed_providers
                        .iter()
                        .any(|p| p == &target_req.provider)
                {
                    return Err(EngineError::PermissionDenied(format!(
                        "provider {} is outside delegation policy allowed_providers",
                        target_req.provider
                    )));
                }
            }
            if agent.delegation_policy.enforce_cross_provider_review
                && req.role == DelegationRole::Review
            {
                if let Some(target_req) = &req.target {
                    if target_req.provider == parent.provider {
                        return Err(EngineError::PermissionDenied(
                            "cross-provider review policy forbids same-provider reviewer".into(),
                        ));
                    }
                }
            }
            let active = self.db().count_active_child_delegations(&parent.id).await?;
            if active >= agent.delegation_policy.max_concurrent_children {
                return Err(EngineError::ConcurrencyLimit(format!(
                    "parent {} already has {} active children (limit {})",
                    parent.id, active, agent.delegation_policy.max_concurrent_children
                )));
            }
            parent_ceiling = effective_thread_access_policy(&agent, &parent);
            parent_thread_opt = Some(parent);
            parent_agent_opt = Some(agent);
        }
        if let Some((effect_id, attempts)) = claim_fence {
            let held: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
            )
            .bind(effect_id)
            .bind(attempts as i64)
            .fetch_one(self.db().pool())
            .await?;
            if !held {
                return Err(EngineError::DriverLeaseLost);
            }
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
        let requested = req.requested_access_policy.unwrap_or(parent_ceiling);
        let effective_ceiling = if parent_thread_opt.is_some() {
            if !parent_ceiling.permits(requested) {
                return Err(EngineError::PermissionDenied(format!(
                    "requested access policy {:?} exceeds parent ceiling {:?}",
                    requested, parent_ceiling
                )));
            }
            clamp_inbound_permission_ceiling(&record.access_level, Some(requested))?
        } else {
            // When no parent thread is supplied, clamp to WorkspaceOnly unless full-access.
            if record.access_level == "full-access" {
                requested
            } else {
                AccessPolicy::WorkspaceOnly
            }
        };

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
        let val = self
            .remote_http_json(
                base_url,
                &token,
                reqwest::Method::POST,
                "/api/environments/inbound/delegate",
                Some(&body),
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
        // Validate remote_task_id before storing or interpolating into poll URLs.
        let safe_remote_task_id = validate_remote_task_id(&remote_resp.task_id)?.to_string();

        let local_task = if let (Some(parent), Some(agent)) =
            (&parent_thread_opt, &parent_agent_opt)
        {
            let chosen_provider = provider.unwrap_or_else(|| parent.provider.clone());
            let chosen_model = model.unwrap_or_else(|| parent.model.clone());
            let proxy_child_id = format!("thr_{}", Uuid::new_v4().simple());

            // Atomic single transaction: claim fence + replay check + concurrency check +
            // proxy child thread + tracking row.
            let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
            if let Some((effect_id, attempts)) = claim_fence {
                let held: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE id=? AND status='RUNNING' AND attempts=?)",
                )
                .bind(effect_id)
                .bind(attempts as i64)
                .fetch_one(&mut *tx)
                .await?;
                if !held {
                    let _ = tx.rollback().await;
                    return Err(EngineError::DriverLeaseLost);
                }
            }
            let existing = if let Some(cid) = req.client_request_id.as_deref() {
                sqlx::query("SELECT id FROM delegated_tasks WHERE parent_thread_id = ? AND client_request_id = ?")
                    .bind(&parent.id)
                    .bind(cid)
                    .fetch_optional(&mut *tx)
                    .await?
            } else {
                None
            };
            let (tracked, freshly_created) = if let Some(row) = existing {
                let id: String = sqlx::Row::try_get(&row, "id")?;
                let task = self
                    .db()
                    .get_delegated_task_in_transaction(&mut tx, &id)
                    .await?;
                (task, false)
            } else {
                let active_in_tx = self
                    .db()
                    .count_active_child_delegations_in_transaction(&mut tx, &parent.id)
                    .await?;
                if active_in_tx >= agent.delegation_policy.max_concurrent_children {
                    let _ = tx.rollback().await;
                    return Err(EngineError::ConcurrencyLimit(format!(
                        "parent {} already has {} active children (limit {})",
                        parent.id, active_in_tx, agent.delegation_policy.max_concurrent_children
                    )));
                }
                self.db()
                    .create_thread_in_transaction(
                        &mut tx,
                        &proxy_child_id,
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
                    .update_thread_state_in_transaction(
                        &mut tx,
                        &proxy_child_id,
                        WorkState::Working,
                    )
                    .await?;
                let task = self
                    .db()
                    .create_remote_delegated_task_in_transaction(
                        &mut tx,
                        req.client_request_id.as_deref(),
                        &parent.id,
                        &proxy_child_id,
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
                        &safe_remote_task_id,
                        &remote_resp.thread_id,
                    )
                    .await?;
                (task, true)
            };
            tx.commit().await?;

            if freshly_created {
                let _ = self
                    .db()
                    .append_event(
                        Some(&parent.id),
                        "delegation.created",
                        json!({
                            "task_id": tracked.id,
                            "child_thread_id": tracked.child_thread_id,
                            "target_environment_id": record.id,
                            "remote_task_id": safe_remote_task_id,
                            "provider": tracked.provider,
                            "model": tracked.model,
                        }),
                    )
                    .await;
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
                    let remote_tid = safe_remote_task_id.clone();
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
            remote_task_id: safe_remote_task_id,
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

    /// Startup reconciliation: resumes polling for active linked environments and honestly
    /// marks orphaned remote tracking rows failed if their link was revoked, expired, or removed.
    pub async fn reconcile_interrupted_remote_delegations(self: &Arc<Self>) -> EngineResult<u32> {
        let working = self.db().list_working_remote_delegated_tasks().await?;
        let mut reconciled = 0u32;
        for task in working {
            let (Some(env_id), Some(remote_tid)) = (
                task.target_environment_id.as_deref(),
                task.remote_task_id.as_deref(),
            ) else {
                self.finalize_remote_tracked_task(
                    &task.id,
                    &task.parent_thread_id,
                    WorkState::Failed,
                    "Remote delegation interrupted by daemon restart (missing remote task reference).",
                    None,
                )
                .await;
                reconciled += 1;
                continue;
            };
            if validate_remote_task_id(remote_tid).is_err()
                || self.resolve_active_linked_env(env_id).await.is_err()
            {
                self.finalize_remote_tracked_task(
                    &task.id,
                    &task.parent_thread_id,
                    WorkState::Failed,
                    "Remote delegation interrupted by daemon restart: linked environment is no longer active.",
                    None,
                )
                .await;
                reconciled += 1;
                continue;
            }
            let engine = Arc::clone(self);
            let local_task_id = task.id.clone();
            let parent_id = task.parent_thread_id.clone();
            let env_link_id = env_id.to_string();
            let remote_task_id = remote_tid.to_string();
            tokio::spawn(async move {
                engine
                    .poll_remote_delegation_until_terminal(
                        &local_task_id,
                        &parent_id,
                        &env_link_id,
                        &remote_task_id,
                    )
                    .await;
            });
            reconciled += 1;
        }
        Ok(reconciled)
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
        let Ok(safe_remote_id) = validate_remote_task_id(remote_task_id) else {
            self.finalize_remote_tracked_task(
                local_task_id,
                parent_thread_id,
                WorkState::Failed,
                "Invalid remote task identifier.",
                None,
            )
            .await;
            return;
        };
        let deadline = tokio::time::Instant::now() + REMOTE_POLL_DEADLINE;
        let mut delay_ms = REMOTE_POLL_INITIAL_MS;
        let path = format!("/api/environments/inbound/tasks/{safe_remote_id}");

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
            match self
                .remote_http_json(
                    base_url,
                    &token,
                    reqwest::Method::GET,
                    &path,
                    None,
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

    /// Reuses one least-privilege anchor agent (`agt_in_{incoming.id}`, `ExecutionRole::Specialist`)
    /// and one deterministic anchor parent thread (`thr_in_{incoming.id}`), both created idempotently
    /// inside `BEGIN IMMEDIATE` and sized to `incoming.access_level` (never Request 1's ceiling).
    async fn ensure_remote_inbound_anchor_thread(
        &self,
        incoming: &LinkedEnvironmentRecord,
        repo_path: &str,
        provider: &str,
        model: &str,
    ) -> EngineResult<opensui_protocol::Thread> {
        let anchor_ceiling = anchor_ceiling_for_link(&incoming.access_level);
        let anchor_policy = opensui_protocol::DelegationPolicy {
            allowed_providers: vec![],
            permission_ceiling: anchor_ceiling,
            ..Default::default()
        };
        let agent_id = format!("agt_in_{}", incoming.id);
        let agent_name = format!("Remote Link {}", incoming.id);
        let deterministic_thread_id = format!("thr_in_{}", incoming.id);
        let now_s = Utc::now().to_rfc3339();
        let droplet_json = serde_json::to_string(&SuiDropletConfig::default())?;
        let policy_json = serde_json::to_string(&anchor_policy)?;

        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            r#"
            INSERT OR IGNORE INTO agents (
                id, name, role_title, execution_role, workspace_path, standing_instructions,
                status, droplet_config_json, primary_provider, primary_provider_instance_id,
                target_environment_id,
                primary_model, reasoning_effort, backup_models_json, delegation_policy_json,
                access_policy, busy_message_mode, handoff_token_cap, auto_compact_threshold_pct,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, 'IDLE', ?, ?, NULL, NULL, ?, 'high', '[]', ?, ?, 'QUEUE', 16000, 75, ?, ?)
            "#,
        )
        .bind(&agent_id)
        .bind(&agent_name)
        .bind("Remote delegated worker")
        .bind(ExecutionRole::Specialist.as_str())
        .bind(repo_path)
        .bind("Executes bounded delegated tasks received from a linked OpenSUI environment. Never chains delegations to other linked environments.")
        .bind(&droplet_json)
        .bind(provider)
        .bind(model)
        .bind(&policy_json)
        .bind(anchor_ceiling.as_str())
        .bind(&now_s)
        .bind(&now_s)
        .execute(&mut *tx)
        .await?;

        // Sync anchor agent ceiling if incoming.access_level changed on re-link.
        sqlx::query(
            "UPDATE agents SET access_policy = ?, delegation_policy_json = ?, updated_at = ? WHERE id = ?",
        )
        .bind(anchor_ceiling.as_str())
        .bind(&policy_json)
        .bind(&now_s)
        .bind(&agent_id)
        .execute(&mut *tx)
        .await?;

        let exists: Option<(String,)> =
            sqlx::query_as("SELECT id FROM threads WHERE id = ? LIMIT 1")
                .bind(&deterministic_thread_id)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            self.db()
                .create_thread_in_transaction(
                    &mut tx,
                    &deterministic_thread_id,
                    &agent_id,
                    None,
                    RelationshipToParent::Root,
                    &format!("Inbound {}", incoming.id),
                    RuntimeInstructionsProfile::Worker,
                    anchor_ceiling,
                    provider,
                    model,
                    "high",
                    Some(repo_path),
                    None,
                    None,
                )
                .await?;
        } else {
            // Sync anchor thread ceiling if incoming.access_level changed on re-link.
            sqlx::query("UPDATE threads SET permission_ceiling = ?, updated_at = ? WHERE id = ?")
                .bind(anchor_ceiling.as_str())
                .bind(&now_s)
                .bind(&deterministic_thread_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(self.db().get_thread(&deterministic_thread_id).await?)
    }

    /// Receive and execute a cross-machine delegation on Daemon B using ONLY the
    /// server-authenticated `incoming` link row. Caller headers are never trusted.
    pub async fn accept_inbound_remote_delegation(
        self: &Arc<Self>,
        incoming: &LinkedEnvironmentRecord,
        req: InboundRemoteDelegationRequest,
    ) -> EngineResult<InboundRemoteTaskResponse> {
        if incoming.direction != "incoming"
            || incoming.status != "active"
            || incoming.revoked_at.is_some()
            || link_is_expired(incoming, Utc::now())
        {
            return Err(EngineError::PermissionDenied(
                "incoming link is not active".into(),
            ));
        }
        let ceiling =
            clamp_inbound_permission_ceiling(&incoming.access_level, req.permission_ceiling)?;
        let origin_env = incoming.remote_environment_id.as_str();
        let origin_link = incoming.link_origin.as_str();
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

        let parent_thread = self
            .ensure_remote_inbound_anchor_thread(
                incoming,
                &repo_path,
                &chosen_provider,
                &chosen_model,
            )
            .await?;

        // Namespace idempotency key by receiving-side link_origin so multiple callers never collide.
        let namespaced_cid = req
            .client_request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cid| format!("remote:{origin_link}:{cid}"));
        if let Some(cid) = namespaced_cid.as_deref() {
            if let Some(existing) = self
                .db()
                .find_delegated_task_by_request_id(&parent_thread.id, cid)
                .await?
            {
                if existing.origin_link_id.as_deref() != Some(origin_link) {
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

        let worktree_handle = if req.isolation == IsolationMode::Worktree {
            let slug = format!(
                "remote-{}-{}",
                req.role.as_str(),
                &Uuid::new_v4().simple().to_string()[..8]
            );
            Some(
                self.worktree_manager()
                    .create_worktree(&repo_path, &slug, None)
                    .await?,
            )
        } else {
            None
        };
        let worktree_path = worktree_handle
            .as_ref()
            .map(|h| h.worktree_path.to_string_lossy().to_string());
        let worktree_branch = worktree_handle.as_ref().map(|h| h.branch.clone());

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
        let tx_res = async {
            let outcome = self
                .spawn_delegated_task_writes_in_tx_with_repo(
                    &mut tx,
                    &parent_thread.id,
                    &child_thread_id,
                    &delegate_req,
                    Some(&repo_path),
                    worktree_path.as_deref(),
                    worktree_branch.as_deref(),
                    None,
                )
                .await?;
            let stamped_task = self
                .db()
                .set_delegated_task_origin_in_transaction(
                    &mut tx,
                    &outcome.task.id,
                    origin_env,
                    origin_link,
                )
                .await?;
            Ok::<_, EngineError>((outcome, stamped_task))
        }
        .await;

        let (outcome, stamped_task) = match tx_res {
            Ok(pair) => {
                if let Err(err) = tx.commit().await {
                    if let Some(handle) = &worktree_handle {
                        let _ = self.worktree_manager().remove_worktree(handle, true).await;
                    }
                    return Err(EngineError::Sqlx(err));
                }
                pair
            }
            Err(err) => {
                let _ = tx.rollback().await;
                if let Some(handle) = &worktree_handle {
                    let _ = self.worktree_manager().remove_worktree(handle, true).await;
                }
                return Err(err);
            }
        };

        if !outcome.freshly_published {
            if let Some(handle) = &worktree_handle {
                let _ = self.worktree_manager().remove_worktree(handle, true).await;
            }
        } else {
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
    /// server-authenticated `incoming` link row.
    pub async fn get_inbound_remote_task(
        &self,
        task_id: &str,
        incoming: &LinkedEnvironmentRecord,
    ) -> EngineResult<InboundRemoteTaskResponse> {
        let safe_id = validate_remote_task_id(task_id)?;
        let task = self.db().get_delegated_task(safe_id).await?;
        if task.origin_link_id.as_deref() != Some(incoming.link_origin.as_str()) {
            return Err(EngineError::PermissionDenied(
                "task does not belong to the authenticated incoming link".into(),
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

    /// Cancel an inbound delegated task on Daemon B strictly scoped to the authenticated
    /// non-read-only `incoming` link row.
    pub async fn cancel_inbound_remote_task(
        self: &Arc<Self>,
        task_id: &str,
        incoming: &LinkedEnvironmentRecord,
        reason: Option<&str>,
    ) -> EngineResult<InboundRemoteTaskResponse> {
        if incoming.access_level == "read-only" {
            return Err(EngineError::PermissionDenied(
                "read-only incoming link cannot cancel delegated tasks".into(),
            ));
        }
        let safe_id = validate_remote_task_id(task_id)?;
        let task = self.db().get_delegated_task(safe_id).await?;
        if task.origin_link_id.as_deref() != Some(incoming.link_origin.as_str()) {
            return Err(EngineError::PermissionDenied(
                "task does not belong to the authenticated incoming link".into(),
            ));
        }
        let _ = self.cancel_delegated_task_cascade(safe_id, reason).await?;
        let updated = self.db().get_delegated_task(safe_id).await?;
        Ok(InboundRemoteTaskResponse {
            task_id: updated.id,
            thread_id: updated.child_thread_id,
            work_state: updated.work_state,
            summary: updated
                .summary
                .map(|s| sanitize_and_bound_child_summary(&s, 1600, self.redaction())),
            output_json: updated
                .output_json
                .map(|v| self.redaction().redact_json(&v)),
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
            "https://168.63.129.16",
            "http://0.1.2.3:3000",
            "https://0.1.2.3:443",
            "http://example.com",
            "http://8.8.8.8:8080",
            "http://0.0.0.0:3000",
            "https://0.0.0.0",
            "https://[::]",
            "https://[fe80::1]",
            "https://[fd00:ec2::254]",
            "https://[::ffff:169.254.169.254]",
            "https://[64:ff9b::169.254.169.254]",
            "https://[64:ff9b::168.63.129.16]",
            "https://[::1.2.3.4]",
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
        assert!(validate_provider_id("acp:claude-code").is_ok());
        assert!(validate_provider_id("acp/../../etc").is_err());
        assert!(validate_provider_id("..").is_err());
        assert!(validate_provider_id(".hidden").is_err());
        assert!(validate_provider_id("claude-code").is_ok());
        assert!(validate_remote_task_id("tsk_abc123-XYZ").is_ok());
        assert!(validate_remote_task_id("../escape").is_err());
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
