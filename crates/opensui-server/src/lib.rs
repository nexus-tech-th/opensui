use std::future::IntoFuture;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post, put};
use axum::{extract::DefaultBodyLimit, Json, Router};
use futures_util::{SinkExt, StreamExt};
use opensui_engine::orchestrator::EngineMcpBackend;
use opensui_engine::projects_channels::{LineWebhookError, UpdateExternalChatGroupRequest};
use opensui_engine::provider_control::{
    CreateProviderInstanceInput, CreateThreadExecutionOptions, ProviderLoginSubmitInput,
    UpdateProviderInstanceInput,
};
use opensui_engine::{EngineError, OrchestratorEngine, ReviewHeadExpectation};
use opensui_mcp::{JsonRpcRequest, McpServer};
use opensui_protocol::{
    AcpAgentConfigUpdateRequest, AgentStatus, AttentionKind, BrowseDirRequest, CreateAgentRequest,
    CreateLineChannelRequest, CreateProjectRequest, CreatedBy, DelegateTaskRequest, MakeDirRequest,
    ProjectAgentAssignmentInput, ProjectSummary, ProviderAuthMethod, QueueMode, UpdateAgentRequest,
    UpdateLineChannelRequest, UpdateProjectRequest, UpdateThreadExecutionRequest,
    UpsertProjectAgentRequest, WsServerEvent,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::trace::TraceLayer;

mod applications;
pub mod embedded_ui;
pub mod remote_access;
pub mod sign_in;

#[derive(Clone)]
struct CachedIdempotentResponse {
    status: StatusCode,
    content_type: Option<String>,
    body: Bytes,
    stored_at: std::time::Instant,
}

enum CompletedIdempotency {
    Response(CachedIdempotentResponse),
    Oversized { stored_at: std::time::Instant },
}

impl CompletedIdempotency {
    fn stored_at(&self) -> std::time::Instant {
        match self {
            Self::Response(resp) => resp.stored_at,
            Self::Oversized { stored_at } => *stored_at,
        }
    }
}

enum IdempotencyClaim {
    Acquired(IdempotencyGuard),
    Replay(CachedIdempotentResponse),
    ReplayOversized,
    Wait(tokio::sync::watch::Receiver<bool>),
}

struct IdempotencyGuard {
    store: IdempotencyStore,
    key: String,
    done_tx: Arc<tokio::sync::watch::Sender<bool>>,
    settled: bool,
}

impl IdempotencyGuard {
    fn complete(mut self, response: CachedIdempotentResponse) {
        self.settled = true;
        self.store.finish(
            &self.key,
            &self.done_tx,
            CompletedIdempotency::Response(response),
        );
        let _ = self.done_tx.send(true);
    }

    fn complete_oversized(mut self) {
        self.settled = true;
        self.store.finish(
            &self.key,
            &self.done_tx,
            CompletedIdempotency::Oversized {
                stored_at: std::time::Instant::now(),
            },
        );
        let _ = self.done_tx.send(true);
    }
}

impl Drop for IdempotencyGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.store.abort(&self.key, &self.done_tx);
            let _ = self.done_tx.send(true);
        }
    }
}

#[derive(Default)]
struct IdempotencyMaps {
    /// Active in-flight mutations: NEVER TTL-expired and NEVER capacity-evicted.
    in_flight: std::collections::HashMap<String, Arc<tokio::sync::watch::Sender<bool>>>,
    /// Bounded TTL cache of completed mutations (independent of active in-flight slots).
    completed: std::collections::HashMap<String, CompletedIdempotency>,
}

#[derive(Clone, Default)]
struct IdempotencyStore {
    maps: Arc<std::sync::Mutex<IdempotencyMaps>>,
}

impl IdempotencyStore {
    const MAX_COMPLETED_ENTRIES: usize = 512;
    const MAX_CACHE_BODY_BYTES: usize = 256 * 1024;
    const TTL: std::time::Duration = std::time::Duration::from_secs(15 * 60);

    fn prune_completed(
        completed: &mut std::collections::HashMap<String, CompletedIdempotency>,
        now: std::time::Instant,
    ) {
        completed.retain(|_, value| now.duration_since(value.stored_at()) <= Self::TTL);
        while completed.len() >= Self::MAX_COMPLETED_ENTRIES {
            let Some(oldest_key) = completed
                .iter()
                .min_by_key(|(_, value)| value.stored_at())
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            completed.remove(&oldest_key);
        }
    }

    fn claim(&self, key: &str) -> IdempotencyClaim {
        let mut guard = self.maps.lock().expect("idempotency lock");
        let now = std::time::Instant::now();
        if let Some(done_tx) = guard.in_flight.get(key) {
            return IdempotencyClaim::Wait(done_tx.subscribe());
        }
        if let Some(entry) = guard.completed.get(key) {
            if now.duration_since(entry.stored_at()) <= Self::TTL {
                return match entry {
                    CompletedIdempotency::Response(resp) => IdempotencyClaim::Replay(resp.clone()),
                    CompletedIdempotency::Oversized { .. } => IdempotencyClaim::ReplayOversized,
                };
            }
            guard.completed.remove(key);
        }
        let (tx, _rx) = tokio::sync::watch::channel(false);
        let done_tx = Arc::new(tx);
        guard
            .in_flight
            .insert(key.to_string(), Arc::clone(&done_tx));
        IdempotencyClaim::Acquired(IdempotencyGuard {
            store: self.clone(),
            key: key.to_string(),
            done_tx,
            settled: false,
        })
    }

    fn finish(
        &self,
        key: &str,
        expected_tx: &Arc<tokio::sync::watch::Sender<bool>>,
        entry: CompletedIdempotency,
    ) {
        let mut guard = self.maps.lock().expect("idempotency lock");
        // Ownership check: only the active in-flight holder can transition this key to completed.
        let matches_owner = matches!(
            guard.in_flight.get(key),
            Some(done_tx) if Arc::ptr_eq(done_tx, expected_tx)
        );
        if !matches_owner {
            return;
        }
        guard.in_flight.remove(key);
        let now = std::time::Instant::now();
        Self::prune_completed(&mut guard.completed, now);
        guard.completed.insert(key.to_string(), entry);
    }

    fn abort(&self, key: &str, expected_tx: &Arc<tokio::sync::watch::Sender<bool>>) {
        let mut guard = self.maps.lock().expect("idempotency lock");
        let matches_owner = matches!(
            guard.in_flight.get(key),
            Some(done_tx) if Arc::ptr_eq(done_tx, expected_tx)
        );
        if matches_owner {
            guard.in_flight.remove(key);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AllowedHosts {
    entries: Vec<AllowedHost>,
    dynamic_entries: Arc<RwLock<Vec<AllowedHost>>>,
}

impl PartialEq for AllowedHosts {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
            && *self.dynamic_entries.read().expect("allowed hosts lock")
                == *other.dynamic_entries.read().expect("allowed hosts lock")
    }
}

impl Eq for AllowedHosts {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AllowedHost {
    host: String,
    port: Option<u16>,
}

impl AllowedHost {
    fn canonical(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }
}

impl AllowedHosts {
    pub fn parse<I, S>(values: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut entries = Vec::new();
        for value in values {
            let entry = parse_allowed_host_entry(value.as_ref())?;
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        Ok(Self {
            entries,
            dynamic_entries: Arc::new(RwLock::new(Vec::new())),
        })
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var("OPENSUI_ALLOWED_HOSTS") {
            Ok(value) if value.trim().is_empty() => Ok(Self::default()),
            Ok(value) => Self::parse(value.split(',')),
            Err(std::env::VarError::NotPresent) => Ok(Self::default()),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err("OPENSUI_ALLOWED_HOSTS must be valid UTF-8".to_string())
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
            && self
                .dynamic_entries
                .read()
                .expect("allowed hosts lock")
                .is_empty()
    }

    pub fn canonical_entries(&self) -> Vec<String> {
        self.entries
            .iter()
            .chain(
                self.dynamic_entries
                    .read()
                    .expect("allowed hosts lock")
                    .iter(),
            )
            .map(AllowedHost::canonical)
            .collect()
    }

    fn allows_host_header(&self, value: &str) -> bool {
        let Some((host, port)) = split_host_port(value) else {
            return false;
        };
        self.allows_exact(&host, port)
    }

    fn allows_https_origin(&self, hostport: &str) -> bool {
        let Some((host, port)) = split_host_port(hostport) else {
            return false;
        };
        self.allows_exact(&host, port)
    }

    fn allows_http_origin(&self, hostport: &str) -> bool {
        let Some((host, port)) = split_host_port(hostport) else {
            return false;
        };
        port.is_some() && self.allows_exact(&host, port)
    }

    fn allows_exact(&self, host: &str, port: Option<u16>) -> bool {
        self.entries
            .iter()
            .chain(
                self.dynamic_entries
                    .read()
                    .expect("allowed hosts lock")
                    .iter(),
            )
            .any(|entry| entry.host == host && entry.port == port)
    }

    pub(crate) fn insert_entries<I, S>(&self, values: I) -> Result<(), String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut dynamic = self.dynamic_entries.write().expect("allowed hosts lock");
        for value in values {
            let entry = parse_allowed_host_entry(value.as_ref())?;
            if !self.entries.contains(&entry) && !dynamic.contains(&entry) {
                dynamic.push(entry);
            }
        }
        Ok(())
    }
}

pub fn validate_allowed_host(value: &str) -> Result<String, String> {
    parse_allowed_host_entry(value).map(|entry| entry.canonical())
}

pub fn validate_allowed_hosts<I, S>(values: I) -> Result<Vec<String>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    values
        .into_iter()
        .map(|v| validate_allowed_host(v.as_ref()))
        .collect()
}

fn parse_allowed_host_entry(value: &str) -> Result<AllowedHost, String> {
    if value.is_empty() || value.trim() != value {
        return Err("allowed host must not be empty or padded with whitespace".to_string());
    }
    if value.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '/' | '\\' | '?' | '#' | '@' | '%' | '*')
    }) {
        return Err(
            "allowed host must be a hostname or host:port without scheme, path, wildcards, or control characters"
                .to_string(),
        );
    }

    if let Some(rest) = value.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err("allowed IPv6 host must use bracketed host or host:port form".to_string());
        };
        let ip = rest[..end]
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| "allowed IPv6 host is invalid".to_string())?;
        let tail = &rest[end + 1..];
        let port = if tail.is_empty() {
            None
        } else if let Some(port) = tail.strip_prefix(':') {
            Some(parse_allowed_port(port)?)
        } else {
            return Err(
                "allowed IPv6 host has invalid characters after the closing bracket".to_string(),
            );
        };
        return Ok(AllowedHost {
            host: format!("[{ip}]"),
            port,
        });
    }

    if value.matches(':').count() > 1 {
        return Err("allowed IPv6 hosts must use bracketed host or host:port form".to_string());
    }
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => (host, Some(parse_allowed_port(port)?)),
        None => (value, None),
    };
    if !valid_allowed_hostname(host) {
        return Err("allowed host must be a strict RFC-compliant hostname".to_string());
    }
    Ok(AllowedHost {
        host: host.to_ascii_lowercase(),
        port,
    })
}

fn parse_allowed_port(value: &str) -> Result<u16, String> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("allowed host port must contain only digits".to_string());
    }
    let port = value
        .parse::<u16>()
        .map_err(|_| "allowed host port must be between 1 and 65535".to_string())?;
    if port == 0 {
        return Err("allowed host port must be between 1 and 65535".to_string());
    }
    Ok(port)
}

fn valid_allowed_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

fn split_host_port(value: &str) -> Option<(String, Option<u16>)> {
    if value.is_empty() || value.trim() != value || value.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(rest) = value.strip_prefix('[') {
        let end = rest.find(']')?;
        let ip = rest[..end].parse::<std::net::Ipv6Addr>().ok()?;
        let tail = &rest[end + 1..];
        let port = if tail.is_empty() {
            None
        } else {
            let port = tail.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let port = port.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
            Some(port)
        };
        return Some((format!("[{ip}]"), port));
    }
    if value.matches(':').count() > 1 {
        return None;
    }
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => {
            if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let port = port.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
            (host, Some(port))
        }
        None => (value, None),
    };
    if host.is_empty() || host.chars().any(char::is_control) {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

#[derive(Debug, Clone, Copy)]
struct ContractErrorResponse;

#[derive(Clone)]
pub struct AppState {
    pub engine: Arc<OrchestratorEngine>,
    pub mcp: McpServer,
    idempotency: IdempotencyStore,
    allowed_hosts: AllowedHosts,
    access: remote_access::AccessHandle,
    /// Random UUID minted once when this router is built — in practice once per daemon
    /// process. Returned on every HTTP response as `x-opensui-boot-id` and in the first
    /// websocket event, so clients can provably detect a restart/restore/replacement world.
    boot_id: String,
}

pub const BOOT_ID_HEADER: &str = "x-opensui-boot-id";

fn new_boot_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub async fn serve(
    bind: std::net::SocketAddr,
    engine: Arc<OrchestratorEngine>,
) -> Result<(), std::io::Error> {
    serve_with_web_dist(bind, engine, embedded_ui::resolve_web_dist_dir(None)).await
}

pub async fn serve_with_web_dist(
    bind: std::net::SocketAddr,
    engine: Arc<OrchestratorEngine>,
    web_dist: Option<PathBuf>,
) -> Result<(), std::io::Error> {
    serve_with_web_dist_and_allowed_hosts(
        bind,
        engine,
        web_dist,
        AllowedHosts::from_env().unwrap_or_default(),
    )
    .await
}

pub async fn serve_with_web_dist_and_allowed_hosts(
    bind: std::net::SocketAddr,
    engine: Arc<OrchestratorEngine>,
    web_dist: Option<PathBuf>,
    allowed_hosts: AllowedHosts,
) -> Result<(), std::io::Error> {
    let router =
        build_router_with_web_dist_and_allowed_hosts(Arc::clone(&engine), web_dist, allowed_hosts);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!("OpenSUI (水) daemon listening on http://{bind}");
    serve_router_until_shutdown(
        listener,
        router,
        engine,
        None,
        None,
        GRACEFUL_SHUTDOWN_DRAIN_TIMEOUT,
    )
    .await
}

/// Options-only serving entry point used by the CLI. The legacy serve/build_router
/// functions above deliberately never probe Tailscale or open secondary listeners.
pub struct ServeOptions {
    pub bind: SocketAddr,
    pub engine: Arc<OrchestratorEngine>,
    pub web_dist: Option<PathBuf>,
    pub allowed_hosts: AllowedHosts,
    pub tailscale_mode: remote_access::TailscaleMode,
    pub tailscale_config: remote_access::TailscaleRuntimeConfig,
    /// Optional programmatic shutdown trigger (used by embedded hosts and tests).
    /// When `None`, the server listens for OS `SIGINT` / Unix `SIGTERM`.
    pub shutdown_rx: Option<tokio::sync::watch::Receiver<bool>>,
    /// Maximum time allowed to drain HTTP listeners, Tailscale listeners, WebSockets,
    /// and engine background workers after shutdown is requested.
    pub shutdown_drain_timeout: Duration,
}

impl ServeOptions {
    pub fn new(bind: SocketAddr, engine: Arc<OrchestratorEngine>) -> Self {
        Self {
            bind,
            engine,
            web_dist: embedded_ui::resolve_web_dist_dir(None),
            allowed_hosts: AllowedHosts::from_env().unwrap_or_default(),
            tailscale_mode: remote_access::TailscaleMode::Auto,
            tailscale_config: remote_access::TailscaleRuntimeConfig::default(),
            shutdown_rx: None,
            shutdown_drain_timeout: GRACEFUL_SHUTDOWN_DRAIN_TIMEOUT,
        }
    }
}

#[derive(Clone)]
pub struct ServeReady {
    pub local_addr: SocketAddr,
    pub access: remote_access::AccessHandle,
}

impl ServeReady {
    pub fn mint_sign_in_links(&self) -> opensui_protocol::SignInLinksResponse {
        self.access.mint_sign_in_links()
    }

    pub fn remote_access_status(&self) -> opensui_protocol::RemoteAccessStatus {
        self.access.remote_access_status()
    }
}

pub async fn serve_with_options(options: ServeOptions) -> Result<(), std::io::Error> {
    serve_with_options_ready_callback(options, |_| {}).await
}

pub async fn serve_with_options_ready_callback<F>(
    options: ServeOptions,
    on_ready: F,
) -> Result<(), std::io::Error>
where
    F: FnOnce(ServeReady) + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind(options.bind).await?;
    let local_addr = listener.local_addr()?;
    let local_url = remote_access::local_url_for_addr(local_addr);
    let access = remote_access::AccessHandle::new(
        sign_in::SignInCodeStore::new(),
        Some(local_url),
        remote_access::initial_tailscale_access(options.tailscale_mode),
    );
    let engine = Arc::clone(&options.engine);
    let router = build_router_with_access(
        Arc::clone(&engine),
        options.web_dist,
        options.allowed_hosts.clone(),
        access.clone(),
    );
    let tailscale_supervisor = if options.tailscale_mode == remote_access::TailscaleMode::Auto {
        let manager = remote_access::TailscaleListenerManager::new_with_shutdown(
            options.tailscale_config,
            router.clone(),
            access.clone(),
            options.allowed_hosts,
            local_addr,
            engine.subscribe_shutdown(),
        );
        #[cfg(unix)]
        if let Some(v6only) = remote_access::ipv6_listener_is_v6only(&listener) {
            manager.set_ipv6_wildcard_coverage(!v6only);
        }
        // Even a completely stuck injected/CLI probe must never prevent the main
        // listener from serving. Two CLI attempts can legitimately cost about six
        // seconds, so use a slightly larger outer bound than one probe attempt.
        if tokio::time::timeout(Duration::from_secs(8), manager.probe_once())
            .await
            .is_err()
        {
            tracing::warn!("initial Tailscale probe exceeded its outer bound");
            access.set_tailscale(opensui_protocol::TailscaleAccess {
                state: opensui_protocol::TailscaleState::NotConnected,
                url: None,
                ipv4: None,
                ipv6: None,
                dns_name: None,
                detail: Some("initial Tailscale probe timed out".to_string()),
            });
        }
        let run_handle = tokio::spawn(Arc::clone(&manager).run());
        Some((manager, run_handle))
    } else {
        None
    };
    tracing::info!("OpenSUI (水) daemon listening on http://{local_addr}");
    on_ready(ServeReady { local_addr, access });
    serve_router_until_shutdown(
        listener,
        router,
        engine,
        options.shutdown_rx,
        tailscale_supervisor,
        options.shutdown_drain_timeout,
    )
    .await
}

const GRACEFUL_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

async fn wait_for_shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::warn!("failed to install Ctrl+C signal handler: {err}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(err) => {
                tracing::warn!("failed to install SIGTERM signal handler: {err}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("received SIGINT; shutting down OpenSUI (水) daemon"),
        _ = terminate => tracing::info!("received SIGTERM; shutting down OpenSUI (水) daemon"),
    }
}

async fn wait_for_watch_true(rx: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            if *rx.borrow() {
                return;
            }
            std::future::pending::<()>().await;
        }
    }
}

async fn wait_for_shutdown_trigger(
    external_shutdown: Option<tokio::sync::watch::Receiver<bool>>,
    mut engine_shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let engine_wait = wait_for_watch_true(&mut engine_shutdown);

    match external_shutdown {
        Some(mut rx) => {
            let external_wait = wait_for_watch_true(&mut rx);
            tokio::select! {
                _ = external_wait => {}
                _ = engine_wait => {}
            }
        }
        None => {
            tokio::select! {
                _ = wait_for_shutdown_signal() => {}
                _ = engine_wait => {}
            }
        }
    }
}

async fn drain_tailscale_and_workers(
    engine: &Arc<OrchestratorEngine>,
    tailscale_supervisor: Option<(
        Arc<remote_access::TailscaleListenerManager>,
        tokio::task::JoinHandle<()>,
    )>,
    deadline: tokio::time::Instant,
) -> Result<(), std::io::Error> {
    let mut first_error: Option<std::io::Error> = None;

    if let Some((manager, run_handle)) = tailscale_supervisor {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let run_abort = run_handle.abort_handle();
        if tokio::time::timeout(remaining, run_handle).await.is_err() {
            run_abort.abort();
            first_error.get_or_insert_with(|| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Tailscale supervisor task did not stop before shutdown timeout",
                )
            });
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Err(err) = manager.drain_listeners(remaining).await {
            first_error.get_or_insert(err);
        }
    }

    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if let Err(err) = engine.shutdown_background_workers(remaining).await {
        first_error.get_or_insert(err);
    }

    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

async fn serve_router_until_shutdown(
    listener: tokio::net::TcpListener,
    router: Router,
    engine: Arc<OrchestratorEngine>,
    external_shutdown: Option<tokio::sync::watch::Receiver<bool>>,
    tailscale_supervisor: Option<(
        Arc<remote_access::TailscaleListenerManager>,
        tokio::task::JoinHandle<()>,
    )>,
    drain_timeout: Duration,
) -> Result<(), std::io::Error> {
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let server = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let mut rx = shutdown_rx;
        let _ = rx.wait_for(|shutting_down| *shutting_down).await;
    })
    .into_future();
    tokio::pin!(server);

    let engine_shutdown = engine.subscribe_shutdown();
    tokio::select! {
        res = &mut server => {
            engine.request_shutdown();
            let _ = shutdown_tx.send(true);
            let deadline = tokio::time::Instant::now() + drain_timeout;
            let drain_res = drain_tailscale_and_workers(&engine, tailscale_supervisor, deadline).await;
            res?;
            drain_res
        }
        _ = wait_for_shutdown_trigger(external_shutdown, engine_shutdown) => {
            engine.request_shutdown();
            let _ = shutdown_tx.send(true);
            let deadline = tokio::time::Instant::now() + drain_timeout;
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let server_res = match tokio::time::timeout(remaining, &mut server).await {
                Ok(res) => res,
                Err(_) => {
                    tracing::warn!(
                        timeout_secs = drain_timeout.as_secs_f64(),
                        "graceful HTTP drain timed out"
                    );
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "graceful HTTP drain timed out with active connections remaining",
                    ))
                }
            };
            let drain_res = drain_tailscale_and_workers(&engine, tailscale_supervisor, deadline).await;
            server_res?;
            drain_res
        }
    }
}

pub fn build_router(engine: Arc<OrchestratorEngine>) -> Router {
    build_router_with_web_dist(engine, embedded_ui::resolve_web_dist_dir(None))
}

pub fn build_router_with_web_dist(
    engine: Arc<OrchestratorEngine>,
    web_dist: Option<PathBuf>,
) -> Router {
    build_router_with_web_dist_and_allowed_hosts(
        engine,
        web_dist,
        AllowedHosts::from_env().unwrap_or_default(),
    )
}

pub fn build_router_with_web_dist_and_allowed_hosts(
    engine: Arc<OrchestratorEngine>,
    web_dist: Option<PathBuf>,
    allowed_hosts: AllowedHosts,
) -> Router {
    build_router_with_access(
        engine,
        web_dist,
        allowed_hosts,
        remote_access::AccessHandle::detached(),
    )
}

#[doc(hidden)]
pub fn build_router_with_access(
    engine: Arc<OrchestratorEngine>,
    web_dist: Option<PathBuf>,
    allowed_hosts: AllowedHosts,
    access: remote_access::AccessHandle,
) -> Router {
    let mcp = McpServer::new(
        engine.mcp_sessions().clone(),
        Arc::new(EngineMcpBackend(Arc::clone(&engine))),
    );
    let state = AppState {
        engine,
        mcp,
        idempotency: IdempotencyStore::default(),
        allowed_hosts,
        access,
        boot_id: new_boot_id(),
    };

    let mut router = Router::new()
        .merge(applications::routes())
        .route("/health", get(health))
        .route("/api/auth/adoption-proof", post(auth_adoption_proof))
        .route("/api/auth/sign-in", post(redeem_sign_in))
        .route("/api/auth/sign-in-links", post(mint_sign_in_links))
        .route(
            "/api/auth/session",
            post(create_auth_session).get(get_auth_session),
        )
        .route(
            "/api/auth/sessions/revoke-all",
            post(revoke_all_browser_sessions),
        )
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/auth/status", get(auth_status))
        .route("/api/remote-access", get(get_remote_access))
        .route("/api/providers", get(list_providers))
        .route(
            "/api/providers/{provider_id}/probe-models",
            post(probe_provider_models),
        )
        .route(
            "/api/provider-instances",
            get(list_provider_instances).post(create_provider_instance),
        )
        .route(
            "/api/provider-instances/{instance_id}",
            patch(update_provider_instance).delete(delete_provider_instance),
        )
        .route(
            "/api/provider-instances/{instance_id}/probe",
            post(probe_provider_instance),
        )
        .route(
            "/api/provider-instances/{instance_id}/login/start",
            post(start_provider_login),
        )
        .route(
            "/api/provider-instances/{instance_id}/login/{session_id}",
            get(poll_provider_login),
        )
        .route(
            "/api/provider-instances/{instance_id}/login/{session_id}/submit",
            post(submit_provider_login),
        )
        .route(
            "/api/provider-instances/{instance_id}/logout",
            post(logout_provider_instance),
        )
        .route("/api/fs/validate-dir", post(validate_directory))
        .route("/api/fs/browse", post(browse_directory))
        .route("/api/fs/discover-projects", post(discover_projects))
        .route("/api/fs/mkdir", post(make_directory))
        .route("/api/agents", get(list_agents).post(create_agent))
        .route("/api/agents/pause-all", post(pause_all_agents))
        .route(
            "/api/agents/{agent_id}",
            patch(update_agent).delete(archive_agent),
        )
        .route("/api/agents/{agent_id}/restore", post(restore_agent))
        .route("/api/threads", get(list_threads).post(create_thread))
        .route(
            "/api/threads/{thread_id}/execution",
            patch(update_thread_execution),
        )
        .route(
            "/api/threads/{thread_id}/messages",
            get(list_messages).post(send_message),
        )
        .route("/api/threads/{thread_id}/fork", post(fork_thread))
        .route("/api/threads/search", get(search_threads))
        .route("/api/threads/{thread_id}/organize", patch(organize_thread))
        .route("/api/threads/{thread_id}/queue", get(list_queue))
        .route(
            "/api/threads/{thread_id}/queue/{msg_id}",
            patch(edit_queue_message).delete(cancel_queue_message),
        )
        .route(
            "/api/threads/{thread_id}/queue/reorder",
            post(reorder_queue_message),
        )
        .route(
            "/api/threads/{thread_id}/queue/{msg_id}/promote",
            post(promote_queue_message),
        )
        .route(
            "/api/secrets/requests",
            get(list_secret_requests).post(create_secret_request),
        )
        .route(
            "/api/secrets/requests/{request_id}/fulfill",
            post(fulfill_secret_request),
        )
        .route(
            "/api/secrets/requests/{request_id}/cancel",
            post(cancel_secret_request),
        )
        .route("/api/projects", get(list_projects).post(create_project))
        .route(
            "/api/projects/{project_id}",
            get(get_project)
                .patch(update_project)
                .delete(delete_project),
        )
        .route("/api/projects/{project_id}/agents", put(set_project_agents))
        .route(
            "/api/projects/{project_id}/agents/{agent_id}",
            put(upsert_project_agent).delete(remove_project_agent),
        )
        .route(
            "/api/channels/line",
            get(list_line_channels).post(create_line_channel),
        )
        .route(
            "/api/channels/line/{channel_id}",
            patch(update_line_channel).delete(delete_line_channel),
        )
        .route("/api/channels/groups", get(list_external_chat_groups))
        .route(
            "/api/channels/groups/{group_id}",
            patch(update_external_chat_group),
        )
        .route(
            "/api/channels/groups/{group_id}/messages",
            get(list_external_group_messages),
        )
        .route(
            "/api/channels/actions/pending",
            get(list_pending_channel_actions),
        )
        .route(
            "/api/channels/actions/{action_id}/resolve",
            post(resolve_channel_action),
        )
        .route("/api/channels", get(list_channels).post(create_channel))
        .route(
            "/api/channels/{channel_id}/messages",
            get(list_channel_messages).post(post_channel_message),
        )
        .route(
            "/api/agents/{agent_id}/mailbox",
            get(list_agent_mailbox).post(post_agent_mailbox),
        )
        .route(
            "/api/memory",
            get(list_memory_notes).post(create_memory_note),
        )
        .route(
            "/api/memory/{memory_id}",
            patch(patch_memory_note).delete(delete_memory_note),
        )
        .route("/api/threads/{thread_id}/compact", post(compact_thread))
        .route("/api/threads/{thread_id}/delegate", post(delegate_task))
        .route(
            "/api/threads/{thread_id}/delegations",
            get(list_delegations),
        )
        .route(
            "/api/threads/{thread_id}/checkpoints",
            get(list_checkpoints),
        )
        .route(
            "/api/threads/{thread_id}/checkpoints/{checkpoint_id}/restore",
            post(restore_thread_checkpoint),
        )
        .route(
            "/api/threads/{thread_id}/takeovers",
            post(create_thread_takeover),
        )
        .route(
            "/api/takeovers/{takeover_id}/resume",
            post(resume_thread_takeover),
        )
        .route("/api/takeovers", get(list_takeovers))
        .route(
            "/api/takeovers/{takeover_id}/release",
            post(resume_thread_takeover),
        )
        .route("/api/worktrees/cleanup", post(cleanup_worktree))
        .route("/api/attention", get(list_attention))
        .route("/api/attention/unified", get(list_unified_attention))
        .route(
            "/api/attention/{attention_id}/resolve",
            post(resolve_attention),
        )
        .route("/api/environments/self", get(get_self_environment))
        .route("/api/environments/link", post(link_remote_environment))
        .route(
            "/api/environments/incoming/register",
            post(register_incoming_link),
        )
        .route("/api/environments/inbound/self", get(inbound_get_self))
        .route(
            "/api/environments/inbound/fs/browse",
            post(inbound_browse_directory),
        )
        .route(
            "/api/environments/inbound/fs/discover-projects",
            post(inbound_discover_projects),
        )
        .route(
            "/api/environments/inbound/providers",
            get(inbound_list_providers),
        )
        .route(
            "/api/environments/inbound/providers/{provider_id}/probe-models",
            post(inbound_probe_provider_models),
        )
        .route(
            "/api/environments/inbound/attention",
            get(inbound_list_attention),
        )
        .route(
            "/api/environments/inbound/delegate",
            post(inbound_remote_delegate),
        )
        .route(
            "/api/environments/inbound/tasks/{task_id}",
            get(get_inbound_remote_task),
        )
        .route(
            "/api/environments/inbound/tasks/{task_id}/cancel",
            post(cancel_inbound_remote_task),
        )
        .route("/api/environments", get(list_linked_environments))
        .route(
            "/api/environments/{env_id}",
            delete(revoke_linked_environment),
        )
        .route(
            "/api/environments/{env_id}/probe",
            post(probe_linked_environment),
        )
        .route(
            "/api/environments/{env_id}/fs/browse",
            post(browse_remote_directory),
        )
        .route(
            "/api/environments/{env_id}/fs/discover-projects",
            post(discover_remote_projects),
        )
        .route(
            "/api/environments/{env_id}/providers",
            get(list_remote_providers),
        )
        .route(
            "/api/environments/{env_id}/providers/{provider_id}/probe-models",
            post(probe_remote_provider_models),
        )
        .route(
            "/api/environments/{env_id}/attention",
            get(list_remote_attention),
        )
        .route(
            "/api/environments/{env_id}/delegate",
            post(delegate_to_remote_environment),
        )
        .route("/api/missions", get(list_missions).post(create_mission))
        .route("/api/missions/{mission_id}", get(get_mission))
        .route("/api/missions/{mission_id}/pause", post(pause_mission))
        .route("/api/missions/{mission_id}/resume", post(resume_mission))
        .route("/api/missions/{mission_id}/dag", get(get_mission_dag))
        .route("/api/missions/{mission_id}/tick", post(tick_mission))
        .route("/api/rsi/goals", get(list_rsi_goals).post(create_rsi_goal))
        .route("/api/rsi/goals/{goal_id}", get(get_rsi_goal))
        .route("/api/rsi/goals/{goal_id}/archive", get(get_rsi_archive))
        .route("/api/rsi/goals/{goal_id}/step", post(step_rsi_goal))
        .route(
            "/api/rsi/goals/{goal_id}/autopilot",
            post(set_rsi_autopilot),
        )
        .route("/api/rsi/goals/{goal_id}/pause", post(pause_rsi_goal))
        .route("/api/rsi/goals/{goal_id}/resume", post(resume_rsi_goal))
        .route(
            "/api/rsi/goals/{goal_id}/candidates",
            post(register_rsi_candidate),
        )
        .route(
            "/api/rsi/goals/{goal_id}/candidates/{candidate_id}/evaluate",
            post(evaluate_rsi_candidate),
        )
        .route(
            "/api/rsi/goals/{goal_id}/promote/{candidate_id}",
            post(promote_rsi_candidate),
        )
        .route(
            "/api/rsi/goals/{goal_id}/meta-upgrades/{upgrade_id}/apply",
            post(apply_rsi_meta_upgrade),
        )
        .route(
            "/api/rsi/goals/{goal_id}/meta-upgrades/{upgrade_id}/reject",
            post(reject_rsi_meta_upgrade),
        )
        .route("/api/playbooks", get(list_playbooks).post(create_playbook))
        .route("/api/playbooks/{playbook_id}/run", post(run_playbook))
        .route("/api/quota/limits", get(quota_limits))
        .route("/api/quota/snapshots", post(ingest_quota_snapshot))
        .route("/api/quota/costs", get(quota_costs))
        .route("/api/quota/probe", post(probe_quota))
        .route("/api/router/route", post(route_task))
        .route("/api/knowledge/directives", get(list_knowledge_directives))
        .route("/api/knowledge/scan", post(scan_knowledge_directives))
        .route("/api/index/context-pack", post(build_context_pack))
        .route("/api/index/scan", post(scan_repo_index))
        .route("/api/index/wiki", get(list_wiki))
        .route("/api/wiki/pages", get(list_wiki))
        .route("/api/wiki/search", get(search_wiki))
        .route("/api/wiki/upsert", post(upsert_wiki))
        .route("/api/wiki/lint", post(lint_wiki))
        .route("/api/wiki/catalog", get(get_wiki_catalog))
        .route("/api/index/wiki/regenerate", post(regenerate_wiki))
        .route("/api/index/wiki/refresh", post(regenerate_wiki))
        .route("/api/wiki/refresh", post(regenerate_wiki))
        .route("/api/index/wiki/{page_id}", get(get_wiki_page))
        .route("/api/forge/prs", get(list_forge_prs).post(track_forge_pr))
        .route("/api/forge/prs/{pr_id}/guide", get(read_pr_guide))
        .route("/api/forge/prs/{pr_id}/review", post(review_forge_pr))
        .route(
            "/api/forge/prs/{pr_id}/review/post",
            post(queue_forge_pr_review_post),
        )
        .route(
            "/api/forge/prs/{pr_id}/guide/regenerate",
            post(regenerate_pr_guide),
        )
        .route("/api/delegations/{task_id}/cancel", post(cancel_delegation))
        .route(
            "/api/forge/webhooks/{trigger_id}",
            post(ingest_forge_webhook),
        )
        .route("/api/sandbox/capabilities", get(sandbox_capabilities))
        .route("/api/connect/pair", post(start_connect_pairing))
        .route("/api/connect/pair/complete", post(complete_connect_pairing))
        .route(
            "/api/connect/pairing/{session_id}/outcome",
            get(get_connect_pairing_outcome),
        )
        .route(
            "/api/connect/pairing/{session_id}/ack",
            post(acknowledge_connect_pairing),
        )
        .route(
            "/api/connect/pairing/{session_id}/cancel",
            post(cancel_connect_pairing),
        )
        .route("/api/secrets", post(create_secret))
        .route("/api/connect/devices", get(list_connect_devices))
        .route(
            "/api/connect/devices/{device_id}/revoke",
            post(revoke_connect_device),
        )
        .route("/api/oauth-tunnel/start", post(start_oauth_tunnel))
        .route("/api/oauth-tunnel/callback", post(oauth_tunnel_callback))
        .route(
            "/api/notifications/webhooks",
            get(list_notification_webhooks).post(create_notification_webhook),
        )
        .route(
            "/api/notifications/webhooks/{webhook_id}",
            delete(delete_notification_webhook),
        )
        .route("/api/acp/registry", get(acp_registry_catalog))
        .route("/api/acp/registry/sync", post(sync_acp_registry))
        .route(
            "/api/acp/registry/auto-update",
            post(auto_update_acp_registry),
        )
        .route(
            "/api/acp/registry/{agent_id}/install",
            post(install_acp_agent),
        )
        .route(
            "/api/acp/registry/{agent_id}/rollback",
            post(rollback_acp_agent),
        )
        .route(
            "/api/acp/registry/{agent_id}/uninstall",
            post(uninstall_acp_agent),
        )
        .route(
            "/api/acp/registry/{agent_id}/config",
            patch(update_acp_agent_config),
        )
        .route(
            "/api/routines/tokens",
            post(create_routine_token).get(list_routine_tokens),
        )
        .route("/api/routines/tokens/{token}", delete(revoke_routine_token))
        .route(
            "/webhooks/line/{channel_id}",
            post(line_webhook).route_layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route("/api/{*rest}", any(api_not_found))
        .route("/routines/{filename}", get(routine_ics_feed))
        .route("/mcp", post(handle_mcp))
        .route("/ws", get(ws_upgrade));

    if let Some(dist) = web_dist {
        let dist = Arc::new(dist);
        router = router.fallback(move |req: Request<axum::body::Body>| {
            let dist = Arc::clone(&dist);
            async move { embedded_ui::disk_web_ui_fallback(req, dist).await }
        });
    } else if embedded_ui::embedded_web_ui_available() {
        router = router.fallback(embedded_ui::embedded_web_ui_fallback);
    }

    // Axum layers apply outside-in from the last call: tracing outermost, then the boot-id
    // stamp, then loopback security. Security early returns (401/403/CSRF/origin/idempotency
    // replay) therefore still pass back out through the boot-id layer and get stamped — even a
    // rejection from a replacement daemon is world evidence the client must be able to see.
    router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            loopback_security_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            boot_id_middleware,
        ))
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &Request<axum::body::Body>| {
                tracing::info_span!(
                    "http_request",
                    method = %request.method(),
                    path = %request.uri().path()
                )
            }),
        )
        .with_state(state)
}

async fn api_not_found() -> Response {
    json_error(StatusCode::NOT_FOUND, "not_found")
}

fn is_exact_line_webhook_path(path: &str) -> bool {
    path.strip_prefix("/webhooks/line/")
        .is_some_and(|channel_id| !channel_id.is_empty() && !channel_id.contains('/'))
}

/// Stamps the daemon boot id on every response, including security-middleware rejections:
/// even a 401 from a replacement daemon is proof the world changed underneath the client.
async fn boot_id_middleware(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let mut resp = next.run(req).await;
    if let Ok(val) = state.boot_id.parse() {
        resp.headers_mut()
            .insert(axum::http::HeaderName::from_static(BOOT_ID_HEADER), val);
    }
    resp
}

/// Loopback daemon security boundary. Host validation defeats DNS rebinding on every route;
/// Origin validation blocks cross-site browser requests even if they cannot read responses;
/// and bearer/cookie authentication makes the local control plane explicit rather than implicitly
/// trusting any process or website that can reach loopback.
async fn loopback_security_middleware(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let auth_path = req.uri().path().starts_with("/api/auth/");
    let mut response = loopback_security_middleware_inner(State(state), req, next).await;
    if auth_path {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store, private"),
        );
    }
    response
}

async fn loopback_security_middleware_inner(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let query = req.uri().query().unwrap_or("").to_string();
    let headers = req.headers().clone();

    let exact_line_webhook_path = is_exact_line_webhook_path(&path);
    let signed_line_webhook = method == Method::POST
        && exact_line_webhook_path
        && headers.contains_key("x-line-signature");
    if !valid_host_header(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        &state.allowed_hosts,
    ) && !signed_line_webhook
    {
        // The public LINE webhook ingress is the sole reverse-proxy exception, and only for one
        // exact channel-id path segment. Even an unsigned request to that exact ingress fails as
        // a webhook authentication failure, while deeper/non-matching paths remain host-forbidden.
        if method == Method::POST && exact_line_webhook_path {
            return json_error(StatusCode::UNAUTHORIZED, "invalid_line_signature");
        }
        return json_error(StatusCode::FORBIDDEN, "forbidden_host");
    }

    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let tauri_origin = origin.as_deref().filter(|o| is_tauri_origin(o));

    let origin_sensitive = path.starts_with("/api/")
        || path == "/ws"
        || path == "/mcp"
        || path.starts_with("/routines/")
        || path == "/health";
    if origin_sensitive {
        if let Some(orig) = origin.as_deref() {
            if !valid_origin(orig, &state.allowed_hosts) {
                return json_error(StatusCode::FORBIDDEN, "forbidden_origin");
            }
        }
        if method == Method::OPTIONS {
            return match tauri_origin {
                Some(orig) => tauri_preflight_response(orig),
                None => json_error(StatusCode::FORBIDDEN, "forbidden_origin"),
            };
        }
    }

    let auth = authenticate_request(&state, &headers, &query, &path).await;
    let status_or_logout_public = path == "/api/auth/status"
        || path == "/api/auth/adoption-proof"
        || path == "/api/auth/sign-in";
    let ics_public_feed = method == Method::GET && path.starts_with("/routines/");
    let forge_hmac_webhook = method == Method::POST && path.starts_with("/api/forge/webhooks/");
    let inbound_link_route = path.starts_with("/api/environments/inbound/");
    let auth_required = (path.starts_with("/api/") || path == "/ws")
        && !status_or_logout_public
        && !ics_public_feed
        && !forge_hmac_webhook
        && !inbound_link_route;
    let mut idempotency_guard: Option<IdempotencyGuard> = None;
    if auth_required {
        let Some(auth_mode) = auth else {
            let mut resp = json_error(StatusCode::UNAUTHORIZED, "unauthorized");
            if let Some(orig) = tauri_origin {
                attach_tauri_cors_headers(&mut resp, orig);
            }
            return resp;
        };
        let principal = match &auth_mode {
            AuthMode::Bearer => "bearer".to_string(),
            AuthMode::Session(session) => {
                // Cookie-authenticated WebSocket upgrades must come from the exact same
                // origin as the Host header (or an explicit allowlisted origin). SameSite=Strict
                // cookies are shared across ports on localhost, so allowing any loopback port
                // would let an untrusted local server on another port hijack `/ws`.
                if path == "/ws" {
                    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
                    if !valid_ws_cookie_origin(origin.as_deref(), host, &state.allowed_hosts) {
                        return json_error(StatusCode::FORBIDDEN, "forbidden_origin");
                    }
                }
                format!("session:{}", session.session_id)
            }
        };
        if matches!(
            method,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        ) {
            if let AuthMode::Session(session) = auth_mode {
                let csrf = headers
                    .get("x-opensui-csrf")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !constant_time_token_eq(csrf, &session.csrf_token) {
                    return json_error(StatusCode::FORBIDDEN, "csrf_required");
                }
            }
            if idempotency_cacheable_path(&path) {
                if let Some(raw_key) = headers
                    .get("x-idempotency-key")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|k| !k.is_empty() && k.len() <= 128 && k.is_ascii())
                {
                    let cache_key = format!("{principal}:{method}:{path}:{raw_key}");
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        match state.idempotency.claim(&cache_key) {
                            IdempotencyClaim::Acquired(guard) => {
                                idempotency_guard = Some(guard);
                                break;
                            }
                            IdempotencyClaim::Replay(cached) => {
                                let mut replay = axum::response::Response::builder()
                                    .status(cached.status)
                                    .header("x-idempotency-replayed", "true")
                                    .body(axum::body::Body::from(cached.body))
                                    .unwrap_or_else(|_| {
                                        json_error(
                                            StatusCode::INTERNAL_SERVER_ERROR,
                                            "replay_error",
                                        )
                                    });
                                if let Some(ct) = cached.content_type.and_then(|v| v.parse().ok()) {
                                    replay.headers_mut().insert(header::CONTENT_TYPE, ct);
                                }
                                if origin_sensitive {
                                    if let Some(orig) = tauri_origin {
                                        attach_tauri_cors_headers(&mut replay, orig);
                                    }
                                }
                                return replay;
                            }
                            IdempotencyClaim::ReplayOversized => {
                                let mut conflict = json_error(
                                    StatusCode::CONFLICT,
                                    "idempotency_already_completed_large",
                                );
                                conflict.headers_mut().insert(
                                    "x-idempotency-replayed",
                                    header::HeaderValue::from_static("true"),
                                );
                                if origin_sensitive {
                                    if let Some(orig) = tauri_origin {
                                        attach_tauri_cors_headers(&mut conflict, orig);
                                    }
                                }
                                return conflict;
                            }
                            IdempotencyClaim::Wait(mut rx) => {
                                let wait_result =
                                    tokio::time::timeout_at(deadline, rx.wait_for(|&done| done))
                                        .await;
                                if wait_result.is_err() {
                                    let mut conflict =
                                        json_error(StatusCode::CONFLICT, "idempotency_in_flight");
                                    if origin_sensitive {
                                        if let Some(orig) = tauri_origin {
                                            attach_tauri_cors_headers(&mut conflict, orig);
                                        }
                                    }
                                    return conflict;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut response = next.run(req).await;

    // Unknown API paths must be machine-readable 404s, never the SPA shell with status 200.
    if path.starts_with("/api/")
        && response.status() == StatusCode::NOT_FOUND
        && response
            .extensions()
            .get::<ContractErrorResponse>()
            .is_none()
    {
        response = json_error(StatusCode::NOT_FOUND, "not_found");
    }

    if let Some(guard) = idempotency_guard {
        if !response.status().is_server_error() {
            let status = response.status();
            let resp_headers = response.headers().clone();
            let content_type = resp_headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let mut stream = response.into_body().into_data_stream();
            let mut chunks: Vec<Bytes> = Vec::new();
            let mut total_len: usize = 0;
            let mut oversized = false;
            let mut stream_err = false;
            while let Some(next_chunk) = stream.next().await {
                match next_chunk {
                    Ok(chunk) => {
                        total_len = total_len.saturating_add(chunk.len());
                        chunks.push(chunk);
                        if total_len > IdempotencyStore::MAX_CACHE_BODY_BYTES {
                            oversized = true;
                            break;
                        }
                    }
                    Err(_) => {
                        stream_err = true;
                        break;
                    }
                }
            }
            if stream_err {
                // Dropping `guard` clears InFlight so the client can safely retry.
                drop(guard);
                response = json_error(StatusCode::INTERNAL_SERVER_ERROR, "response_stream_error");
            } else if oversized {
                // Never convert a valid >256 KiB response into a 500: pass through the full
                // response stream intact and mark the key completed-oversized so retries cannot
                // double-execute the mutation.
                guard.complete_oversized();
                let prefix_stream =
                    futures_util::stream::iter(chunks.into_iter().map(Ok::<Bytes, axum::Error>));
                let full_body = axum::body::Body::from_stream(prefix_stream.chain(stream));
                let mut rebuilt = axum::response::Response::builder()
                    .status(status)
                    .body(full_body)
                    .unwrap_or_else(|_| {
                        json_error(StatusCode::INTERNAL_SERVER_ERROR, "response_error")
                    });
                *rebuilt.headers_mut() = resp_headers;
                response = rebuilt;
            } else {
                let mut combined = Vec::with_capacity(total_len);
                for chunk in chunks {
                    combined.extend_from_slice(&chunk);
                }
                let bytes = Bytes::from(combined);
                guard.complete(CachedIdempotentResponse {
                    status,
                    content_type,
                    body: bytes.clone(),
                    stored_at: std::time::Instant::now(),
                });
                let mut rebuilt = axum::response::Response::builder()
                    .status(status)
                    .body(axum::body::Body::from(bytes))
                    .unwrap_or_else(|_| {
                        json_error(StatusCode::INTERNAL_SERVER_ERROR, "response_error")
                    });
                *rebuilt.headers_mut() = resp_headers;
                response = rebuilt;
            }
        } else {
            // 5xx responses release the InFlight claim so the client can retry.
            drop(guard);
        }
    }

    if origin_sensitive {
        if let Some(orig) = tauri_origin {
            attach_tauri_cors_headers(&mut response, orig);
        }
    }
    response
}

fn idempotency_cacheable_path(path: &str) -> bool {
    path.starts_with("/api/")
        && !path.starts_with("/api/secrets")
        && !path.starts_with("/api/auth/")
        && !path.starts_with("/api/connect/pair")
        && !path.starts_with("/api/oauth-tunnel/")
        && !path.starts_with("/api/routines/tokens")
}

#[derive(Clone)]
enum AuthMode {
    Bearer,
    Session(opensui_protocol::BrowserSession),
}

async fn authenticate_request(
    state: &AppState,
    headers: &HeaderMap,
    query: &str,
    path: &str,
) -> Option<AuthMode> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let x_token = headers.get("x-opensui-token").and_then(|v| v.to_str().ok());
    // P2-3: query-string tokens are only ever valid for the websocket upgrade path.
    // Normal /api/* HTTP endpoints must use Authorization or X-OpenSUI-Token headers so
    // bearer material never leaks into URLs, browser history, or access logs.
    let query_token = (path == "/ws").then(|| {
        query.split('&').find_map(|part| {
            let (k, v) = part.split_once('=')?;
            (k == "token").then_some(v)
        })
    });
    if [bearer, x_token, query_token.flatten()]
        .into_iter()
        .flatten()
        .any(|candidate| constant_time_token_eq(candidate, state.engine.daemon_token()))
    {
        return Some(AuthMode::Bearer);
    }
    let session_id = cookie_value(headers, "opensui_browser_session")?;
    let mut session = state
        .engine
        .db()
        .validate_browser_session(&session_id)
        .await
        .ok()
        .flatten()?;
    // 30-day sliding browser sessions: active sessions with less than 29 days left
    // are renewed to now+30d. Because a fresh renewal has more than 29 days left for
    // the following day, ordinary use writes at most once per session per day.
    let now = chrono::Utc::now();
    if session.expires_at - now < chrono::Duration::days(29) {
        if let Ok(Some(extended)) = state
            .engine
            .db()
            .extend_browser_session(&session.session_id, now + chrono::Duration::days(30))
            .await
        {
            session = extended;
        }
    }
    Some(AuthMode::Session(session))
}

pub(crate) fn browser_session_cookie(session_id: &str, secure: bool) -> String {
    let mut cookie = format!(
        "opensui_browser_session={session_id}; HttpOnly; SameSite=Strict; Path=/; Max-Age=34560000"
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Detect HTTPS requests either directly (forwarded-proto) or through a non-loopback
/// https Origin header, so session cookies can conditionally carry the Secure attribute.
fn request_is_https(headers: &HeaderMap) -> bool {
    if headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|proto| proto.eq_ignore_ascii_case("https"))
        .unwrap_or(false)
    {
        return true;
    }
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(|origin| {
            origin.starts_with("https://")
                && !origin.starts_with("https://127.")
                && !origin.starts_with("https://localhost")
                && !origin.starts_with("https://[::1]")
        })
        .unwrap_or(false)
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .map(str::trim)
                .find_map(|part| part.strip_prefix(&prefix).map(str::to_string))
        })
}

fn json_error(status: StatusCode, code: &'static str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn valid_host_header(host: Option<&str>, allowed_hosts: &AllowedHosts) -> bool {
    valid_loopback_host(host) || host.is_some_and(|value| allowed_hosts.allows_host_header(value))
}

fn valid_loopback_host(host: Option<&str>) -> bool {
    let Some((host, _port)) = host.and_then(split_host_port) else {
        return false;
    };
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn is_tauri_origin(origin: &str) -> bool {
    matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    )
}

fn attach_tauri_cors_headers(resp: &mut Response, origin: &str) {
    if let Ok(val) = origin.parse() {
        resp.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
    }
    resp.headers_mut()
        .insert(header::VARY, header::HeaderValue::from_static("Origin"));
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        header::HeaderValue::from_static("x-opensui-boot-id, x-opensui-autopilot-warning"),
    );
}

fn tauri_preflight_response(origin: &str) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    attach_tauri_cors_headers(&mut resp, origin);
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::HeaderValue::from_static(
            // Every custom request header the web/desktop client sends must be listed here or the
            // browser blocks the preflighted request in the Tauri WebView. Response-only headers
            // (x-opensui-boot-id) need no entry.
            "authorization, content-type, x-opensui-token, x-opensui-csrf, x-opensui-expected-boot-id, x-idempotency-key",
        ),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_MAX_AGE,
        header::HeaderValue::from_static("600"),
    );
    resp
}

fn split_origin(origin: &str) -> Option<(&'static str, &str)> {
    let (scheme, rest) = if let Some(rest) = origin.strip_prefix("http://") {
        ("http", rest)
    } else {
        let rest = origin.strip_prefix("https://")?;
        ("https", rest)
    };
    if rest.is_empty()
        || rest
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    Some((scheme, rest))
}

fn valid_origin(origin: &str, allowed_hosts: &AllowedHosts) -> bool {
    if is_tauri_origin(origin) {
        return true;
    }
    let Some((scheme, hostport)) = split_origin(origin) else {
        return false;
    };
    if valid_loopback_host(Some(hostport)) {
        return true;
    }
    match scheme {
        "https" => allowed_hosts.allows_https_origin(hostport),
        "http" => allowed_hosts.allows_http_origin(hostport),
        _ => false,
    }
}

/// Strict same-origin check for cookie-authenticated `/ws` upgrades.
/// Browser cookies ignore ports on localhost, so `Origin` must be present and match the
/// exact `Host` header (scheme + host + port), a Tauri app origin, or an explicit origin
/// listed in `OPENSUI_ALLOWED_WS_ORIGINS`.
fn valid_ws_cookie_origin(
    origin: Option<&str>,
    host: Option<&str>,
    allowed_hosts: &AllowedHosts,
) -> bool {
    let Some(origin) = origin.map(str::trim).filter(|o| !o.is_empty()) else {
        return false;
    };
    if is_tauri_origin(origin) {
        return true;
    }
    if let Ok(extra) = std::env::var("OPENSUI_ALLOWED_WS_ORIGINS") {
        if extra
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|allowed| allowed.eq_ignore_ascii_case(origin))
        {
            return true;
        }
    }
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    let Some((_scheme, origin_hostport)) = split_origin(origin) else {
        return false;
    };
    let trusted_host = valid_loopback_host(Some(host)) || allowed_hosts.allows_host_header(host);
    trusted_host && origin_hostport.eq_ignore_ascii_case(host)
}

/// Constant-time token comparison without any length-dependent early return: both inputs
/// are hashed to fixed-size digests first, so neither length nor content timing leaks.
fn constant_time_token_eq(a: &str, b: &str) -> bool {
    let ha = blake3::hash(a.as_bytes());
    let hb = blake3::hash(b.as_bytes());
    ha.as_bytes()
        .iter()
        .zip(hb.as_bytes().iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

async fn update_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(patch): Json<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let typed_patch: UpdateAgentRequest = serde_json::from_value(patch.clone()).map_err(|err| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid agent patch: {err}"),
        )
    })?;
    let status_patch = patch
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string);
    let previous_policy = state
        .engine
        .db()
        .get_agent(&agent_id)
        .await
        .ok()
        .map(|a| a.access_policy);
    let mut agent = state
        .engine
        .update_agent(&agent_id, typed_patch)
        .await
        .map_err(|e| api_err(&state, e))?;
    // Preserve the pre-existing status-control surface; execution/behavior fields use the
    // typed daily-driver patch above.
    if let Some(status) = status_patch {
        agent = state
            .engine
            .db()
            .update_agent(&agent_id, &json!({ "status": status }))
            .await
            .map_err(|e| api_err(&state, e))?;
    }
    // If the operator lowered the agent's access policy, immediately cancel any active
    // turns so they cannot keep executing under their wider prior ceiling.
    if previous_policy.is_some_and(|prev| agent.access_policy < prev) {
        state.engine.cancel_active_turns_for_agent(&agent.id).await;
    }
    state
        .engine
        .broadcast_ws(WsServerEvent::AgentStatusChanged {
            agent_id: agent.id.clone(),
            status: agent.status,
            active_children: 0,
        });
    Ok(Json(agent))
}

async fn pause_all_agents(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agents = state
        .engine
        .db()
        .list_agents()
        .await
        .map_err(|e| api_err(&state, e))?;
    let mut paused_count = 0u32;
    for agent in agents {
        if !matches!(agent.status, AgentStatus::Paused) {
            state
                .engine
                .db()
                .update_agent_status(&agent.id, AgentStatus::Paused)
                .await
                .map_err(|e| api_err(&state, e))?;
            state
                .engine
                .broadcast_ws(WsServerEvent::AgentStatusChanged {
                    agent_id: agent.id,
                    status: AgentStatus::Paused,
                    active_children: 0,
                });
            paused_count += 1;
        }
    }
    Ok(Json(json!({ "paused_count": paused_count })))
}

async fn fork_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let title = body.get("title").and_then(Value::as_str);
    let up_to_message_id = body.get("up_to_message_id").and_then(Value::as_str);
    let thread = state
        .engine
        .fork_thread_context(&thread_id, title, up_to_message_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(thread)))
}

async fn get_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .get_mission_summary(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn review_forge_pr(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let decision = body.get("decision").and_then(Value::as_str).unwrap_or("");
    let comment = body.get("comment").and_then(Value::as_str);
    let post_to_forge = match body.get("post_to_forge") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(api_err(
                &state,
                EngineError::InvalidState("post_to_forge must be a boolean when present".into()),
            ));
        }
    };
    let expected_guide_seq = match body.get("guide_generation_seq") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(seq) = v.as_i64() else {
                return Err(api_err(
                    &state,
                    EngineError::InvalidState(
                        "guide_generation_seq must be an integer or null".into(),
                    ),
                ));
            };
            Some(seq)
        }
    };
    let expected_head = match body.get("expected_head_sha") {
        None => ReviewHeadExpectation::Unspecified,
        Some(Value::Null) => ReviewHeadExpectation::Observed(None),
        Some(value) => {
            let Some(head) = value.as_str() else {
                return Err(api_err(
                    &state,
                    EngineError::InvalidState("expected_head_sha must be a string or null".into()),
                ));
            };
            ReviewHeadExpectation::Observed(Some(head.to_string()))
        }
    };
    let expected_guide_id = match body.get("guide_id") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let Some(guide_id) = value.as_str() else {
                return Err(api_err(
                    &state,
                    EngineError::InvalidState("guide_id must be a string or null".into()),
                ));
            };
            Some(guide_id.to_string())
        }
    };
    // Guide evidence is all-or-nothing at the HTTP edge as well: exactly one half of the
    // pair (or an empty row id) is rejected before the engine is ever invoked.
    let incomplete = match (expected_guide_seq, expected_guide_id.as_deref()) {
        (Some(_), None) | (None, Some(_)) => true,
        (_, Some(guide_id)) => guide_id.trim().is_empty(),
        (None, None) => false,
    };
    if incomplete {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "forge_pr_review_evidence_conflict",
                "reason": "guide_evidence_incomplete",
                "message": "Review evidence is incomplete: guide_generation_seq and guide_id must both be present and non-empty, or both absent. Refresh the PR and guide, then decide again.",
            })),
        )
            .into_response());
    }
    match state
        .engine
        .review_forge_pr_with_posting(
            &id,
            decision,
            comment,
            post_to_forge,
            expected_head,
            expected_guide_seq,
            expected_guide_id.as_deref(),
        )
        .await
    {
        Ok(value) => Ok(Json(value).into_response()),
        Err(EngineError::ForgePrReviewEvidenceConflict { reason }) => {
            Ok((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "forge_pr_review_evidence_conflict",
                    "reason": reason,
                    "message": "This review's evidence changed or came from a different daemon. Refresh the PR and guide, then decide again.",
                })),
            )
                .into_response())
        }
        Err(EngineError::ForgePrHeadConflict {
            expected_head_sha,
            current_head_sha,
        }) => {
            let current = current_head_sha.as_deref().unwrap_or("unknown");
            Ok((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "forge_pr_head_conflict",
                    "message": format!("Pull request head moved while the review was being recorded. The daemon is now at {current}; refresh the card before deciding."),
                    "expected_head_sha": expected_head_sha,
                    "current_head_sha": current_head_sha,
                })),
            )
                .into_response())
        }
        Err(err) => Err(api_err(&state, err)),
    }
}

async fn queue_forge_pr_review_post(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let raw_generation = body.get("expected_generation");
    let Some(generation) = raw_generation.and_then(Value::as_i64) else {
        return Err(api_err(
            &state,
            EngineError::InvalidState(
                "expected_generation must be the current posting generation integer".into(),
            ),
        ));
    };
    match state
        .engine
        .queue_forge_pr_review_post(&id, generation)
        .await
    {
        Ok(value) => Ok(Json(value).into_response()),
        Err(EngineError::ForgePrReviewPostConflict {
            reason,
            generation,
            status,
            posting_reason,
        }) => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "forge_pr_review_post_conflict",
                "reason": reason,
                "generation": generation,
                "posting_status": status,
                "posting_reason": posting_reason,
                "message": match reason {
                    "stale_generation" => "This review changed after the page was loaded. Refresh the pull request before posting again.",
                    "no_review_decision" => "No owner review decision is available to post.",
                    _ => "This review is not currently in a state that can be posted to GitHub.",
                },
            })),
        )
            .into_response()),
        Err(err) => Err(api_err(&state, err)),
    }
}

async fn cancel_delegation(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let reason = body.get("reason").and_then(Value::as_str);
    let cancelled = state
        .engine
        .cancel_delegated_task_cascade(&task_id, reason)
        .await
        .map_err(|e| api_err(&state, e))?;
    let task = state
        .engine
        .db()
        .get_delegated_task(&task_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    state
        .engine
        .broadcast_ws(WsServerEvent::DelegationUpdated { task });
    Ok(Json(
        json!({ "cancelled": true, "cancelled_task_ids": cancelled }),
    ))
}

async fn complete_connect_pairing(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .complete_connect_pairing(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_secret(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let name = body.get("name").and_then(Value::as_str).unwrap_or("");
    let value = body.get("value").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() || !opensui_vault::has_minimum_secret_entropy(value) {
        return Err((
            StatusCode::BAD_REQUEST,
            "secret name is required and secret value must have at least 6 non-whitespace characters and at most 16 KiB"
                .into(),
        ));
    }
    let thread_id = body
        .get("scope_thread_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let agent_id = if let Some(tid) = &thread_id {
        state
            .engine
            .db()
            .get_thread(tid)
            .await
            .map_err(|e| api_err(&state, e))?
            .agent_id
    } else {
        "system".to_string()
    };
    let scope = opensui_vault::SecretScope {
        thread_id: thread_id
            .clone()
            .unwrap_or_else(|| "operator-global".into()),
        agent_id,
        label: name.to_string(),
    };
    let secret_ref = state
        .engine
        .store_secret_recoverable(scope, value, chrono::Duration::days(30), false)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "secret_ref": secret_ref,
            "name": name,
        })),
    ))
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "service": "opensui-server",
        "version": env!("CARGO_PKG_VERSION"),
        "auth_required": true,
    }))
}

async fn list_providers(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.engine.providers().list_capabilities())
}

#[derive(Default, Deserialize)]
struct ProbeProviderModelsBody {
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    install_if_missing: bool,
}

struct EphemeralProbeDir(PathBuf);

impl EphemeralProbeDir {
    fn create() -> Result<Self, (StatusCode, String)> {
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let path = base.join(format!("opensui-probe-{}", uuid::Uuid::new_v4().simple()));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("failed to create ephemeral probe directory: {err}"),
                    ));
                }
            }
        }
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to allocate unique ephemeral probe directory".to_string(),
        ))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for EphemeralProbeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn resolve_probe_cwd(
    raw: Option<&str>,
) -> Result<(PathBuf, Option<EphemeralProbeDir>), (StatusCode, String)> {
    let trimmed = raw.map(str::trim).filter(|value| !value.is_empty());
    match trimmed {
        Some(value) => {
            if value.contains('\0') {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "cwd must not contain NUL bytes".to_string(),
                ));
            }
            let path = std::path::Path::new(value);
            if !path.is_absolute() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "cwd must be an absolute directory path".to_string(),
                ));
            }
            if path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "cwd must not contain '..' path segments".to_string(),
                ));
            }
            let sym_meta = std::fs::symlink_metadata(path).map_err(|err| {
                (
                    StatusCode::BAD_REQUEST,
                    format!("invalid cwd directory: {err}"),
                )
            })?;
            if sym_meta.file_type().is_symlink() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "cwd must not be a symlink".to_string(),
                ));
            }
            if !sym_meta.is_dir() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "cwd must point to an existing directory".to_string(),
                ));
            }
            let canonical = path.canonicalize().map_err(|err| {
                (
                    StatusCode::BAD_REQUEST,
                    format!("invalid cwd directory: {err}"),
                )
            })?;
            if !canonical.is_dir() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "cwd must point to an existing directory".to_string(),
                ));
            }
            Ok((canonical, None))
        }
        None => {
            let ephemeral = EphemeralProbeDir::create()?;
            let path = ephemeral
                .path()
                .canonicalize()
                .unwrap_or_else(|_| ephemeral.path().to_path_buf());
            Ok((path, Some(ephemeral)))
        }
    }
}

fn sanitize_probe_model_id(
    raw: &str,
    redaction: &opensui_vault::RedactionRegistry,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    if redaction.redact_text(trimmed) != trimmed {
        return None;
    }
    Some(trimmed.to_string())
}

async fn probe_provider_models(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
    body: Result<Option<Json<ProbeProviderModelsBody>>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let body = body
        .map_err(|err| (StatusCode::BAD_REQUEST, err.body_text()))?
        .map(|Json(b)| b)
        .unwrap_or_default();
    let (cwd, _ephemeral_dir) = resolve_probe_cwd(body.cwd.as_deref())?;
    let redaction = state.engine.redaction();
    let adapter = state.engine.providers().get(&provider_id).map_err(|err| {
        (
            StatusCode::NOT_FOUND,
            redaction.redact_text(&err.to_string()),
        )
    })?;
    let mut result = adapter
        .probe_models(&cwd, body.refresh, body.install_if_missing, redaction)
        .await
        .map_err(|err| api_err(&state, err))?;
    if let Some(warning) = result.warning.take() {
        result.warning = Some(redaction.redact_text(&warning));
    }
    let mut seen_models = std::collections::HashSet::new();
    result.models = result
        .models
        .into_iter()
        .filter_map(|id| {
            let safe = sanitize_probe_model_id(&id, redaction)?;
            seen_models.insert(safe.clone()).then_some(safe)
        })
        .collect();
    let mut seen_details = std::collections::HashSet::new();
    result.model_details = result
        .model_details
        .into_iter()
        .filter_map(|mut detail| {
            let safe_id = sanitize_probe_model_id(&detail.id, redaction)?;
            if !seen_details.insert(safe_id.clone()) {
                return None;
            }
            detail.id = safe_id;
            detail.name = detail
                .name
                .take()
                .map(|s| redaction.redact_text(&s))
                .filter(|s| !s.trim().is_empty());
            detail.description = detail
                .description
                .take()
                .map(|s| redaction.redact_text(&s))
                .filter(|s| !s.trim().is_empty());
            Some(detail)
        })
        .collect();
    Ok(Json(result))
}

#[derive(Default, Deserialize)]
struct IncludeArchivedQuery {
    #[serde(default)]
    include_archived: bool,
}

async fn list_agents(
    State(state): State<AppState>,
    Query(query): Query<IncludeArchivedQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agents = state
        .engine
        .list_agents_filtered(query.include_archived)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(agents))
}

async fn create_agent(
    State(state): State<AppState>,
    Json(req): Json<CreateAgentRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agent = state
        .engine
        .create_agent(req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok((StatusCode::CREATED, Json(agent)))
}

#[derive(Deserialize)]
struct CreateThreadBody {
    agent_id: String,
    title: String,
    repo_path: Option<String>,
    parent_thread_id: Option<String>,
    project_id: Option<String>,
    provider: Option<String>,
    #[serde(
        default,
        deserialize_with = "opensui_protocol::projects::deserialize_double_option"
    )]
    provider_instance_id: Option<Option<String>>,
    model: Option<String>,
    reasoning_effort: Option<String>,
}

async fn list_threads(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let threads = state
        .engine
        .db()
        .list_threads(None)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(threads))
}

async fn create_thread(
    State(state): State<AppState>,
    Json(body): Json<CreateThreadBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    if let Some(parent) = body.parent_thread_id.as_deref() {
        let value = state
            .engine
            .transfer_thread("fork", parent, None, Some(&body.title))
            .await
            .map_err(|e| api_err(&state, e))?;
        let forked_id = value
            .get("forked_thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "fork missing thread id".to_string(),
                )
            })?;
        let thread = state
            .engine
            .db()
            .get_thread(forked_id)
            .await
            .map_err(|e| api_err(&state, e))?;
        return Ok((StatusCode::CREATED, Json(thread)).into_response());
    }
    let thread = state
        .engine
        .create_thread_with_options(
            &body.agent_id,
            &body.title,
            body.repo_path.as_deref(),
            CreateThreadExecutionOptions {
                project_id: body.project_id,
                provider: body.provider,
                provider_instance_id: body.provider_instance_id,
                model: body.model,
                reasoning_effort: body.reasoning_effort,
            },
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(thread)).into_response())
}

#[derive(Deserialize)]
struct MessageWindowQuery {
    after_seq: Option<i64>,
    before_seq: Option<i64>,
    limit: Option<i64>,
}

async fn list_messages(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Query(query): Query<MessageWindowQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let msgs = state
        .engine
        .db()
        .list_messages_window(
            &thread_id,
            query.after_seq,
            query.before_seq,
            query.limit.unwrap_or(200),
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(msgs))
}

#[derive(Deserialize)]
struct SendMessageBody {
    content: String,
    #[serde(default)]
    fresh_context: bool,
    mode: Option<String>,
}

async fn send_message(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let mode = body.mode.as_deref().unwrap_or("steer");
    if mode == "queue" {
        let item = state
            .engine
            .db()
            .enqueue_mailbox(
                &thread_id,
                None,
                QueueMode::Queue,
                body.fresh_context,
                CreatedBy::User,
                &state.engine.redaction().redact_text(&body.content),
                json!({}),
            )
            .await
            .map_err(|e| api_err(&state, e))?;
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({"queued": true, "mailbox_id": item.id})),
        )
            .into_response());
    }
    let fresh = body.fresh_context || mode == "restart";
    let reply = state
        .engine
        .execute_turn(&thread_id, &body.content, CreatedBy::User, fresh)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(reply).into_response())
}

async fn compact_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let bundle = state
        .engine
        .compact_thread(&thread_id)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({
        "estimated_tokens": bundle.estimated_tokens,
        "included_messages": bundle.included_messages,
        "omitted_messages": bundle.omitted_messages,
    })))
}

async fn delegate_task(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(req): Json<DelegateTaskRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let task = state
        .engine
        .spawn_delegated_task(&thread_id, req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn list_delegations(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let tasks = state
        .engine
        .db()
        .list_child_delegations(&thread_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(tasks))
}

async fn list_checkpoints(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let cps = state
        .engine
        .db()
        .list_checkpoints(&thread_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(cps))
}

async fn list_attention(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let items = state
        .engine
        .db()
        .list_open_attention_items()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(items))
}

fn environment_api_err(state: &AppState, err: EngineError) -> (StatusCode, String) {
    let status = match &err {
        EngineError::PermissionDenied(_) => StatusCode::FORBIDDEN,
        EngineError::NotFound(_) => StatusCode::NOT_FOUND,
        EngineError::InvalidState(_) => StatusCode::BAD_REQUEST,
        EngineError::Conflict(_) => StatusCode::CONFLICT,
        _ => return api_err(state, err),
    };
    let safe = state.engine.redaction().redact_text(&err.to_string());
    (status, safe)
}

async fn get_self_environment(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.engine.get_self_environment_info())
}

async fn list_linked_environments(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let envs = state
        .engine
        .list_linked_environment_summaries()
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(envs))
}

async fn link_remote_environment(
    State(state): State<AppState>,
    Json(req): Json<opensui_engine::environments::LinkRemoteEnvironmentRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let linked = state
        .engine
        .link_remote_environment(req)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(linked)))
}

async fn probe_linked_environment(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let probed = state
        .engine
        .probe_linked_environment(&env_id)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(probed))
}

async fn revoke_linked_environment(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let revoked = state
        .engine
        .revoke_linked_environment(&env_id)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(
        json!({ "revoked": revoked, "environment_id": env_id }),
    ))
}

async fn browse_remote_directory(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
    body: Result<Option<Json<BrowseDirRequest>>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let req = body
        .map_err(|err| (StatusCode::BAD_REQUEST, err.body_text()))?
        .map(|Json(b)| b)
        .unwrap_or(BrowseDirRequest {
            path: None,
            show_hidden: false,
        });
    let res = state
        .engine
        .browse_remote_directory(&env_id, req)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

async fn discover_remote_projects(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let res = state
        .engine
        .discover_remote_projects(&env_id)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

async fn list_remote_providers(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let res = state
        .engine
        .list_remote_providers(&env_id)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

async fn probe_remote_provider_models(
    State(state): State<AppState>,
    Path((env_id, provider_id)): Path<(String, String)>,
    body: Result<Option<Json<Value>>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let payload = body
        .map_err(|err| (StatusCode::BAD_REQUEST, err.body_text()))?
        .map(|Json(b)| b)
        .unwrap_or_else(|| json!({}));
    let res = state
        .engine
        .probe_remote_provider_models(&env_id, &provider_id, payload)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

async fn list_remote_attention(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let res = state
        .engine
        .list_remote_attention_items(&env_id)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

async fn list_unified_attention(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let res = state
        .engine
        .list_unified_attention_items()
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
struct RemoteDelegateHttpBody {
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(flatten)]
    request: DelegateTaskRequest,
}

async fn delegate_to_remote_environment(
    State(state): State<AppState>,
    Path(env_id): Path<String>,
    Json(body): Json<RemoteDelegateHttpBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let res = state
        .engine
        .delegate_to_remote_environment(body.parent_thread_id.as_deref(), &env_id, body.request)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok((StatusCode::ACCEPTED, Json(res)))
}

async fn register_incoming_link(
    State(state): State<AppState>,
    Json(req): Json<opensui_engine::environments::RegisterIncomingLinkRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let enrolled = state
        .engine
        .register_incoming_link(req)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(enrolled)))
}

async fn require_incoming_link(
    state: &AppState,
    headers: &axum::http::HeaderMap,
) -> Result<opensui_engine::environments::LinkedEnvironmentRecord, (StatusCode, String)> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    state
        .engine
        .authenticate_incoming_link_token(bearer)
        .await
        .map_err(|err| match err {
            opensui_engine::environments::InboundLinkAuthError::Unauthorized(msg) => {
                (StatusCode::UNAUTHORIZED, msg.to_string())
            }
            opensui_engine::environments::InboundLinkAuthError::Forbidden(msg) => (
                StatusCode::FORBIDDEN,
                state.engine.redaction().redact_text(&msg),
            ),
        })
}

async fn inbound_get_self(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _incoming = require_incoming_link(&state, &headers).await?;
    Ok(Json(state.engine.get_self_environment_info()))
}

async fn inbound_browse_directory(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: Result<Option<Json<BrowseDirRequest>>, JsonRejection>,
) -> Result<Response, Response> {
    if let Err(err) = require_incoming_link(&state, &headers).await {
        return Err(err.into_response());
    }
    let req = body
        .map_err(|err| (StatusCode::BAD_REQUEST, err.body_text()).into_response())?
        .map(|Json(b)| b)
        .unwrap_or(BrowseDirRequest {
            path: None,
            show_hidden: false,
        });
    let response = state
        .engine
        .browse_directory(req)
        .await
        .map_err(|err| fs_api_err(&state, err))?;
    Ok(Json(response).into_response())
}

async fn inbound_discover_projects(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, Response> {
    if let Err(err) = require_incoming_link(&state, &headers).await {
        return Err(err.into_response());
    }
    let response = state
        .engine
        .discover_projects()
        .await
        .map_err(|err| fs_api_err(&state, err))?;
    Ok(Json(response).into_response())
}

async fn inbound_list_providers(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _incoming = require_incoming_link(&state, &headers).await?;
    Ok(Json(state.engine.providers().list_capabilities()))
}

async fn inbound_probe_provider_models(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(provider_id): Path<String>,
    body: Result<Option<Json<ProbeProviderModelsBody>>, JsonRejection>,
) -> Result<Response, Response> {
    if let Err(err) = require_incoming_link(&state, &headers).await {
        return Err(err.into_response());
    }
    if let Err(err) = opensui_engine::environments::validate_provider_id(&provider_id) {
        return Err(environment_api_err(&state, err).into_response());
    }
    // P1 #1: Inbound link probes may NEVER install binaries or execute inside caller-chosen cwd.
    let mut parsed = body
        .map_err(|err| (StatusCode::BAD_REQUEST, err.body_text()).into_response())?
        .map(|Json(b)| b)
        .unwrap_or_default();
    if parsed.install_if_missing {
        return Err((
            StatusCode::FORBIDDEN,
            "inbound link probes are not permitted to install provider binaries".to_string(),
        )
            .into_response());
    }
    parsed.cwd = None;
    match probe_provider_models(State(state), Path(provider_id), Ok(Some(Json(parsed)))).await {
        Ok(ok) => Ok(ok.into_response()),
        Err(err) => Err(err.into_response()),
    }
}

async fn inbound_list_attention(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let _incoming = require_incoming_link(&state, &headers).await?;
    let redaction = state.engine.redaction();
    let items: Vec<opensui_protocol::AttentionItem> = state
        .engine
        .db()
        .list_open_attention_items()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .into_iter()
        // P2 #9: Never leak local-only device pairing SAS codes across linked machines.
        .filter(|item| item.kind != opensui_protocol::AttentionKind::DevicePairing)
        .map(|mut item| {
            item.title = redaction.redact_text(&item.title);
            item.summary = redaction.redact_text(&item.summary);
            item.options = item
                .options
                .into_iter()
                .map(|o| redaction.redact_text(&o))
                .collect();
            item.context = item.context.map(|ctx| redaction.redact_json(&ctx));
            item
        })
        .collect();
    Ok(Json(items))
}

async fn inbound_remote_delegate(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(req): Json<opensui_engine::environments::InboundRemoteDelegationRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    // Derive origin identity, link_origin, and access level EXCLUSIVELY from the DB row.
    // Any spoofed X-OpenSUI-* headers sent by the caller are completely ignored.
    let incoming = require_incoming_link(&state, &headers).await?;
    let res = state
        .engine
        .accept_inbound_remote_delegation(&incoming, req)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok((StatusCode::ACCEPTED, Json(res)))
}

#[derive(Debug, Default, Deserialize)]
struct InboundCancelBody {
    #[serde(default)]
    reason: Option<String>,
}

async fn cancel_inbound_remote_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: axum::http::HeaderMap,
    body: Result<Option<Json<InboundCancelBody>>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let incoming = require_incoming_link(&state, &headers).await?;
    let reason = body
        .map_err(|err| (StatusCode::BAD_REQUEST, err.body_text()))?
        .and_then(|Json(b)| b.reason);
    let res = state
        .engine
        .cancel_inbound_remote_task(&task_id, &incoming, reason.as_deref())
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

async fn get_inbound_remote_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let incoming = require_incoming_link(&state, &headers).await?;
    let res = state
        .engine
        .get_inbound_remote_task(&task_id, &incoming)
        .await
        .map_err(|e| environment_api_err(&state, e))?;
    Ok(Json(res))
}

fn attention_channel_decision(payload: &Value) -> String {
    if let Some(raw) = payload.get("decision").and_then(Value::as_str) {
        let normalized = raw.to_ascii_lowercase();
        return match normalized.as_str() {
            "approved" | "pick" => "approve".to_string(),
            "rejected" | "cancel" | "cancelled" => "reject".to_string(),
            _ => normalized,
        };
    }
    if let Some(choice) = payload.get("choice").and_then(Value::as_str) {
        let normalized = choice.trim().to_ascii_lowercase();
        if matches!(
            normalized.as_str(),
            "reject" | "rejected" | "cancel" | "cancelled" | "decline" | "no"
        ) {
            return "reject".to_string();
        }
        // LINE project-picker attention choices are project options rather than explicit verbs;
        // selecting one is an approval of the pending action.
        return "approve".to_string();
    }
    "approve".to_string()
}

async fn resolve_attention(
    State(state): State<AppState>,
    Path(attention_id): Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    if contains_raw_secret_field(&payload, state.engine.redaction()) {
        return Err((
            StatusCode::BAD_REQUEST,
            "raw secret fields are forbidden; use an opaque secret reference".into(),
        ));
    }
    let redacted = state.engine.redaction().redact_json(&payload);
    let mut existing_kind: Option<AttentionKind> = None;
    let mut existing_rsi_item: Option<opensui_protocol::AttentionItem> = None;
    let mut pairing_session_id: Option<String> = None;
    if let Ok(existing) = state.engine.db().get_attention_item(&attention_id).await {
        existing_kind = Some(existing.kind);
        let ctx_type = existing
            .context
            .as_ref()
            .and_then(|c| c.get("type"))
            .and_then(Value::as_str);
        if matches!(
            ctx_type,
            Some("rsi_goal_stop" | "rsi_goal_status" | "rsi_meta_upgrade")
        ) {
            opensui_engine::OrchestratorEngine::validate_rsi_attention_choice(&existing, &payload)
                .map_err(|e| rsi_api_err(&state, e))?;
            existing_rsi_item = Some(existing.clone());
        }
        pairing_session_id = existing
            .context
            .as_ref()
            .and_then(|context| context.get("pairing_session_id"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        if existing.kind == AttentionKind::DevicePairing {
            let canonical = opensui_protocol::canonical_device_pairing_choice(&payload).is_some();
            if !canonical {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "device pairing resolution must contain exactly one canonical choice: Approve pairing or Reject pairing".into(),
                ));
            }
        }
        if existing.kind == AttentionKind::DevicePairing
            && existing.resolved_at.is_none()
            && state
                .engine
                .device_pairing_waiter_gone(&attention_id)
                .await
                .map_err(|e| api_err(&state, e))?
        {
            return Err((
                StatusCode::CONFLICT,
                "attention item is already resolved because the pairing waiter is gone".into(),
            ));
        }
        if existing.kind == AttentionKind::DevicePairing
            && payload.get("choice").and_then(Value::as_str) == Some("Approve pairing")
            && pairing_session_id.as_deref().is_some_and(|session| {
                !state.engine.pairing_session_is_usable_for_approval(session)
            })
        {
            return Err((
                StatusCode::CONFLICT,
                "this pairing session already ended".into(),
            ));
        }
    }
    if existing_kind == Some(AttentionKind::PlaybookGate) {
        let outcome = state
            .engine
            .clone()
            .resolve_playbook_gate_attention(&attention_id, &redacted, "opensui-owner")
            .await
            .map_err(|e| api_err(&state, e))?;
        let item = outcome.item.clone();
        let audit_thread_id = item.thread_id.clone();
        let _ = state
            .engine
            .audit()
            .record(
                "user",
                "owner",
                "attention.resolve",
                Some("attention_item"),
                Some(&attention_id),
                audit_thread_id.as_deref(),
                Some(&item.agent_id),
                redacted,
            )
            .await;
        state.engine.broadcast_ws(WsServerEvent::AttentionResolved {
            attention_id: attention_id.clone(),
            item: Some(item.clone()),
        });
        state
            .engine
            .attention_answered_elsewhere(&attention_id)
            .await;
        return Ok(Json(json!({
            "resolved": true,
            "attention_id": attention_id,
            "item": item,
            "playbook_gate": outcome,
        })));
    }
    let linked_action = state
        .engine
        .db()
        .get_pending_channel_action_by_attention_item(&attention_id)
        .await
        .map_err(|e| api_err(&state, e))?;

    let mut action_resolution = None;
    let mut resolution_thread_id = None;
    let (item, pairing_siblings, handled_by_pairing_actor) =
        if let Some(linked_action) = linked_action {
            let decision = attention_channel_decision(&payload);
            let choice = payload.get("choice").and_then(Value::as_str);
            let mut selected_project_id = payload
                .get("selected_project_id")
                .and_then(Value::as_str)
                .or_else(|| payload.get("project_id").and_then(Value::as_str))
                .map(str::to_string)
                .or_else(|| {
                    choice
                        .filter(|choice| {
                            linked_action
                                .candidate_project_ids
                                .iter()
                                .any(|candidate| candidate == choice)
                        })
                        .map(str::to_string)
                });
            if selected_project_id.is_none() {
                if let Some(choice) = choice {
                    for candidate in &linked_action.candidate_project_ids {
                        let Ok(project) = state.engine.db().get_project(candidate).await else {
                            continue;
                        };
                        let display = format!("{} ({})", project.name, project.slug);
                        if choice == display
                            || choice == project.name
                            || choice == project.slug
                            || choice == project.id
                        {
                            selected_project_id = Some(candidate.clone());
                            break;
                        }
                    }
                }
            }
            let outcome = state
                .engine
                .clone()
                .resolve_attention_item_unified(
                    &attention_id,
                    &decision,
                    selected_project_id.as_deref(),
                    "opensui-owner",
                )
                .await
                .map_err(|e| api_err(&state, e))?;
            resolution_thread_id = outcome.thread_id.clone();
            action_resolution = Some(json!({
                "action": outcome.action,
                "already_resolved": outcome.already_resolved,
                "thread_id": outcome.thread_id,
            }));
            (
                state
                    .engine
                    .db()
                    .get_attention_item(&attention_id)
                    .await
                    .map_err(|e| api_err(&state, e))?,
                Vec::new(),
                false,
            )
        } else if existing_kind == Some(AttentionKind::DevicePairing) {
            let (item, siblings) = state
                .engine
                .resolve_device_pairing_attention(&attention_id, redacted.clone())
                .await
                .map_err(|e| api_err(&state, e))?;
            (item, siblings, true)
        } else {
            (
                state
                    .engine
                    .resolve_operator_attention(&attention_id, redacted.clone())
                    .await
                    .map_err(|e| api_err(&state, e))?,
                Vec::new(),
                false,
            )
        };
    let mut rsi_action_resolution: Option<Value> = None;
    if existing_rsi_item.is_some() {
        match state
            .engine
            .resolve_rsi_attention_action(&item, &redacted)
            .await
        {
            Ok(Some(val)) => {
                rsi_action_resolution = Some(state.engine.redaction().redact_json(&val));
            }
            Ok(None) => {}
            Err(err) => {
                if !err.is_conflict() {
                    let _ = state.engine.reopen_rsi_attention_item(&attention_id).await;
                }
                return Err(rsi_api_err(&state, err));
            }
        }
    }
    if !handled_by_pairing_actor {
        state.engine.invalidate_pairing_session_if_rejected(&item);
    }
    let audit_thread_id = item.thread_id.clone().or(resolution_thread_id.clone());
    let _ = state
        .engine
        .audit()
        .record(
            "user",
            "owner",
            "attention.resolve",
            Some("attention_item"),
            Some(&attention_id),
            audit_thread_id.as_deref(),
            Some(&item.agent_id),
            redacted,
        )
        .await;
    if !handled_by_pairing_actor {
        state.engine.broadcast_ws(WsServerEvent::AttentionResolved {
            attention_id: attention_id.clone(),
            item: Some(item.clone()),
        });
        for sibling in pairing_siblings {
            state.engine.broadcast_ws(WsServerEvent::AttentionResolved {
                attention_id: sibling.id.clone(),
                item: Some(sibling),
            });
        }
        if item.kind == AttentionKind::DevicePairing {
            if let Some(session_id) = pairing_session_id.as_deref() {
                match item
                    .resolution_payload
                    .as_ref()
                    .and_then(|payload| payload.get("choice"))
                    .and_then(Value::as_str)
                {
                    Some("Approve pairing") => {
                        state
                            .engine
                            .end_open_pairing_siblings(
                                session_id,
                                Some(&item.id),
                                "paired_elsewhere",
                            )
                            .await;
                    }
                    Some("Reject pairing") => {
                        state
                            .engine
                            .end_open_pairing_siblings(session_id, Some(&item.id), "rejected")
                            .await;
                    }
                    _ => {}
                }
            }
        }
    }
    state
        .engine
        .attention_answered_elsewhere(&attention_id)
        .await;
    let mut response = json!({ "resolved": true, "attention_id": attention_id, "item": item });
    if let (Some(object), Some(action_resolution)) = (response.as_object_mut(), action_resolution) {
        object.insert("channel_action".into(), action_resolution);
        if let Some(thread_id) = resolution_thread_id {
            object.insert("thread_id".into(), json!(thread_id));
        }
    }
    if let (Some(object), Some(rsi_action)) = (response.as_object_mut(), rsi_action_resolution) {
        object.insert("rsi_action".into(), rsi_action);
    }
    Ok(Json(response))
}

async fn acp_registry_catalog(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .acp_catalog_snapshot()
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn sync_acp_registry(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .acp_sync_registry_now()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn auto_update_acp_registry(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .acp_auto_update_now()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn install_acp_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    body: Bytes,
) -> ApiResult<impl IntoResponse> {
    let allow_unverified_hashless = if body.iter().all(|byte| byte.is_ascii_whitespace()) {
        false
    } else {
        serde_json::from_slice::<Value>(&body)
            .map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "install body must be JSON".to_string(),
                )
            })?
            .get("allow_unverified_hashless")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    state
        .engine
        .acp_install_agent_now(&agent_id, allow_unverified_hashless)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn rollback_acp_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .acp_rollback_agent_now(&agent_id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

type ApiResult<T> = Result<T, (StatusCode, String)>;

// JSON type errors may include submitted strings. Secret-bearing routes only
// expose the status and a fixed message, including when deserialization fails.
fn private_json_error(err: JsonRejection) -> (StatusCode, String) {
    (err.status(), "Invalid request body".into())
}

/// Unauthenticated loopback HMAC proof used by the Desktop app to verify that the daemon
/// it adopted really is the OpenSUI control plane holding the configured daemon token.
/// The endpoint never echoes the token; it only returns a keyed HMAC over the caller's
/// nonce. Exempt from bearer/session auth but still inside the loopback Host/Origin boundary.
async fn auth_adoption_proof(
    State(state): State<AppState>,
    request: Request<axum::body::Body>,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr)
        .or_else(|| {
            request
                .extensions()
                .get::<ConnectInfo<remote_access::TailscalePeerAddr>>()
                .map(|ConnectInfo(addr)| addr.0)
        });
    if peer.is_some_and(|addr| {
        let ip = match addr.ip() {
            IpAddr::V6(v6) => v6
                .to_ipv4_mapped()
                .map(IpAddr::V4)
                .unwrap_or(IpAddr::V6(v6)),
            ip => ip,
        };
        !ip.is_loopback()
    }) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "forbidden",
                "message": "The adoption proof is only available to loopback peers.",
            })),
        )
            .into_response();
    }
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let body = match axum::body::to_bytes(request.into_body(), 1024 * 1024).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
        Err(_) => None,
    };
    let Some(body) = body else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_nonce");
    };
    let nonce = body.get("nonce").and_then(Value::as_str).unwrap_or("");
    let valid_nonce = (16..=128).contains(&nonce.len())
        && nonce.is_ascii()
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid_nonce {
        return json_error(StatusCode::BAD_REQUEST, "invalid_nonce");
    }
    type HmacSha256 = Hmac<Sha256>;
    let mut mac = match HmacSha256::new_from_slice(state.engine.daemon_token().as_bytes()) {
        Ok(mac) => mac,
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "hmac_failure"),
    };
    mac.update(format!("opensui-adoption-v1:{nonce}").as_bytes());
    let proof = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    (
        StatusCode::OK,
        Json(json!({
            "service": "opensui-server",
            "version": env!("CARGO_PKG_VERSION"),
            "nonce": nonce,
            "proof": proof,
        })),
    )
        .into_response()
}

async fn create_auth_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let x_token = headers.get("x-opensui-token").and_then(|v| v.to_str().ok());
    let bearer_ok = bearer
        .map(|candidate| constant_time_token_eq(candidate, state.engine.daemon_token()))
        .unwrap_or(false);
    let x_token_ok = x_token
        .map(|candidate| constant_time_token_eq(candidate, state.engine.daemon_token()))
        .unwrap_or(false);
    if !bearer_ok && !x_token_ok {
        return Err((
            StatusCode::UNAUTHORIZED,
            "browser sessions can only be minted with the direct daemon bearer token".into(),
        ));
    }
    if let Some(response) = boot_id_mismatch_response(&state, &headers) {
        return Ok(response);
    }
    mint_browser_session_response(&state, &headers).await
}

fn boot_id_mismatch_response(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    // Server-enforced world binding: a client that already accepted a boot id names it, and the
    // comparison happens BEFORE anything is created. The browser processes Set-Cookie before
    // JavaScript can ever read a response header, so client-side world checks can never cover
    // the case where this mint response is itself the first evidence of the replacement. With
    // no header — first load, nothing accepted yet — behaviour is unchanged.
    let expected = headers
        .get("x-opensui-expected-boot-id")
        .and_then(|v| v.to_str().ok())?;
    if expected == state.boot_id {
        return None;
    }
    let mut response = (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "auth_world_mismatch",
            "message": "The daemon was replaced before this sign-in completed. No session was created; try again against the current daemon.",
        })),
    )
        .into_response();
    insert_auth_cache_headers(&mut response);
    Some(response)
}

async fn mint_browser_session_response(
    state: &AppState,
    headers: &HeaderMap,
) -> ApiResult<Response> {
    let session = state
        .engine
        .db()
        .create_browser_session(chrono::Utc::now() + chrono::Duration::days(30))
        .await
        .map_err(|e| api_err(state, e))?;
    let mut response = Json(json!({
        "session_id": session.session_id,
        "csrf_token": session.csrf_token,
        "expires_at": session.expires_at,
    }))
    .into_response();
    // `Secure` is only attached when the request actually arrived over HTTPS (directly
    // or via a trusted proxy header / non-loopback https origin). Plain loopback
    // http://127.0.0.1 development keeps working because browsers reject Secure
    // cookies over insecure http.
    let cookie = browser_session_cookie(&session.session_id, request_is_https(headers));
    if let Ok(value) = cookie.parse() {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    insert_auth_cache_headers(&mut response);
    Ok(response)
}

fn insert_auth_cache_headers(response: &mut Response) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, private"),
    );
}

fn auth_error_response(status: StatusCode, error: &str, message: &str) -> Response {
    let mut response = (
        status,
        Json(json!({
            "error": error,
            "message": message,
        })),
    )
        .into_response();
    insert_auth_cache_headers(&mut response);
    response
}

async fn mint_sign_in_links(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<impl IntoResponse> {
    if !body.iter().all(|byte| byte.is_ascii_whitespace()) {
        let valid = serde_json::from_slice::<Value>(&body)
            .map(|value| value.is_object())
            .unwrap_or(false);
        if !valid {
            return Ok(auth_error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Request body must be a JSON object.",
            ));
        }
    }
    // Re-check the caller's credential inside the credential gate: a cookie session that the
    // middleware accepted a moment ago may have been revoked by a concurrent "sign out of all
    // browsers", and its links must not outlive it.
    let _gate = state.access.credential_gate().read().await;
    if authenticate_request(&state, &headers, "", "/api/auth/sign-in-links")
        .await
        .is_none()
    {
        return Ok(auth_error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "This browser was signed out before the sign-in link could be made. Sign in again.",
        ));
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let response = state.access.mint_sign_in_links_with_host(host);
    let mut http_response = Json(response).into_response();
    insert_auth_cache_headers(&mut http_response);
    Ok(http_response)
}

async fn redeem_sign_in(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> ApiResult<Response> {
    // Boot mismatch is checked before parsing and before the single-use code is consumed.
    if let Some(response) = boot_id_mismatch_response(&state, &headers) {
        return Ok(response);
    }
    let Ok(Json(body)) = body else {
        return Ok(auth_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Request body must be a JSON object with a string code.",
        ));
    };
    let Some(code) = body.get("code").and_then(Value::as_str) else {
        return Ok(auth_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Request body must be a JSON object with a string code.",
        ));
    };
    // Held from consuming the code through the session INSERT, so a concurrent revoke-all
    // either sees this session row or runs before the code was consumed (and removes it).
    let _gate = state.access.credential_gate().read().await;
    if !state.access.sign_in_codes().redeem(code) {
        return Ok(auth_error_response(
            StatusCode::UNAUTHORIZED,
            "sign_in_link_invalid",
            "This sign-in link has expired or was already used. Run `opensui link` on the computer running OpenSUI to get a new one.",
        ));
    }
    mint_browser_session_response(&state, &headers).await
}

async fn revoke_all_browser_sessions(State(state): State<AppState>) -> ApiResult<Response> {
    // Exclusive against every in-flight sign-in redemption and cookie-session mint (see
    // `AccessHandle::credential_gate`), so nothing issued concurrently survives the revocation.
    let _gate = state.access.credential_gate().write().await;
    // Unused sign-in links are credentials too: a browser holding one must not be able to sign
    // back in after "sign out of all browsers". Clear them before revoking sessions and again
    // after, so a link minted by a session that is being revoked cannot outlive it.
    state.access.sign_in_codes().revoke_all();
    let revoked = state
        .engine
        .db()
        .revoke_all_browser_sessions()
        .await
        .map_err(|e| api_err(&state, e))?;
    state.access.sign_in_codes().revoke_all();
    let mut response = Json(opensui_protocol::RevokeAllSessionsResponse {
        revoked: revoked.min(u32::MAX as u64) as u32,
    })
    .into_response();
    if let Ok(value) =
        "opensui_browser_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0".parse()
    {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    insert_auth_cache_headers(&mut response);
    Ok(response)
}

async fn get_remote_access(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    Ok(Json(state.access.remote_access_status()))
}

async fn auth_logout(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(session_id) = cookie_value(&headers, "opensui_browser_session") {
        let _ = state.engine.db().revoke_browser_session(&session_id).await;
    }
    let mut response = Json(json!({"logged_out": true})).into_response();
    if let Ok(value) =
        "opensui_browser_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0".parse()
    {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, private"),
    );
    Ok(response)
}

async fn auth_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> ApiResult<impl IntoResponse> {
    let query_string = query
        .get("token")
        .map(|t| format!("token={t}"))
        .unwrap_or_default();
    let mode = match authenticate_request(&state, &headers, &query_string, "/api/auth/status").await
    {
        Some(AuthMode::Bearer) => "bearer",
        Some(AuthMode::Session(_)) => "session",
        None => "none",
    };
    let mut response = Json(json!({"authenticated": mode != "none", "mode": mode})).into_response();
    insert_auth_cache_headers(&mut response);
    Ok(response)
}

async fn get_mission_dag(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .mission_dag(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn tick_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .mission_tick(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

fn rsi_api_err(state: &AppState, err: EngineError) -> (StatusCode, String) {
    let redacted = state.engine.redaction().redact_text(&err.to_string());
    if err.is_invalid_input() {
        (StatusCode::BAD_REQUEST, redacted)
    } else if err.is_not_found() {
        (StatusCode::NOT_FOUND, redacted)
    } else if matches!(err, EngineError::PermissionDenied(_)) {
        (StatusCode::FORBIDDEN, redacted)
    } else if err.is_conflict() {
        (StatusCode::CONFLICT, redacted)
    } else {
        api_err(state, err)
    }
}

fn redacted_rsi_json(state: &AppState, value: impl serde::Serialize) -> Json<Value> {
    let raw = serde_json::to_value(value).unwrap_or(Value::Null);
    Json(state.engine.redaction().redact_json(&raw))
}

async fn list_rsi_goals(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_rsi_goals()
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn create_rsi_goal(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let params: opensui_engine::rsi_runtime::CreateRsiGoalParams = serde_json::from_value(body)
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                state
                    .engine
                    .redaction()
                    .redact_text(&format!("invalid RSI goal payload: {e}")),
            )
        })?;
    let (goal, kickoff_warning) = state
        .engine
        .create_rsi_goal_with_autopilot_report(params)
        .await
        .map_err(|e| rsi_api_err(&state, e))?;
    let mut response = (StatusCode::CREATED, redacted_rsi_json(&state, goal)).into_response();
    if let Some(warning) = kickoff_warning {
        let single_line: String = warning
            .chars()
            .filter(|c| c.is_ascii() && !c.is_ascii_control())
            .take(512)
            .collect();
        if let Ok(val) = axum::http::HeaderValue::from_str(&single_line) {
            response
                .headers_mut()
                .insert("x-opensui-autopilot-warning", val);
        }
    }
    Ok(response)
}

async fn get_rsi_goal(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .get_rsi_goal(&goal_id)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn get_rsi_archive(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .get_rsi_archive(&goal_id)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn step_rsi_goal(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .step_rsi_goal(&goal_id)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn set_rsi_autopilot(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult<impl IntoResponse> {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let params: opensui_engine::rsi_runtime::RsiAutopilotParams = serde_json::from_value(payload)
        .map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            state
                .engine
                .redaction()
                .redact_text(&format!("invalid autopilot payload: {e}")),
        )
    })?;
    let enabled = params.enabled.unwrap_or(true);
    let kickoff = params.kickoff.unwrap_or(false);
    state
        .engine
        .set_rsi_autopilot(&goal_id, enabled, kickoff)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn pause_rsi_goal(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .set_rsi_goal_paused(&goal_id, true)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn resume_rsi_goal(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .set_rsi_goal_paused(&goal_id, false)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn register_rsi_candidate(
    State(state): State<AppState>,
    Path(goal_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    opensui_engine::rsi_runtime::reject_forged_evaluation_fields(&body)
        .map_err(|e| rsi_api_err(&state, e))?;
    let params: opensui_engine::rsi_runtime::RegisterRsiCandidateParams =
        serde_json::from_value(body).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                state
                    .engine
                    .redaction()
                    .redact_text(&format!("invalid candidate payload: {e}")),
            )
        })?;
    let candidate = state
        .engine
        .register_rsi_candidate(&goal_id, params)
        .await
        .map_err(|e| rsi_api_err(&state, e))?;
    Ok((StatusCode::CREATED, redacted_rsi_json(&state, candidate)))
}

async fn evaluate_rsi_candidate(
    State(state): State<AppState>,
    Path((goal_id, candidate_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> ApiResult<impl IntoResponse> {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let worktree_path = payload.get("worktree_path").and_then(Value::as_str);
    let changed_files: Option<Vec<String>> = match payload.get("changed_files") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                "changed_files must be an array of strings".to_string(),
            )
        })?),
    };
    let cost_usd = opensui_engine::rsi_runtime::parse_optional_cost_usd(payload.get("cost_usd"))
        .map_err(|e| rsi_api_err(&state, e))?;
    state
        .engine
        .evaluate_rsi_candidate(
            &goal_id,
            &candidate_id,
            worktree_path,
            changed_files,
            cost_usd,
        )
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn promote_rsi_candidate(
    State(state): State<AppState>,
    Path((goal_id, candidate_id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .promote_rsi_candidate(&goal_id, &candidate_id)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn apply_rsi_meta_upgrade(
    State(state): State<AppState>,
    Path((goal_id, upgrade_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> ApiResult<impl IntoResponse> {
    let payload = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let params: opensui_engine::rsi_runtime::ApplyRsiMetaUpgradeParams =
        serde_json::from_value(payload).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                state
                    .engine
                    .redaction()
                    .redact_text(&format!("invalid meta-upgrade apply payload: {e}")),
            )
        })?;
    state
        .engine
        .apply_rsi_meta_upgrade(&goal_id, &upgrade_id, params.approved_by_human)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn reject_rsi_meta_upgrade(
    State(state): State<AppState>,
    Path((goal_id, upgrade_id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .reject_rsi_meta_upgrade(&goal_id, &upgrade_id)
        .await
        .map(|v| redacted_rsi_json(&state, v))
        .map_err(|e| rsi_api_err(&state, e))
}

async fn run_playbook(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    if body
        .get("inputs")
        .is_some_and(|inputs| contains_raw_secret_field(inputs, state.engine.redaction()))
        || body
            .get("ir")
            .is_some_and(|ir| contains_raw_secret_field(ir, state.engine.redaction()))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "playbook run payload must use vault secret references (opensui-secret://... or sec_...), never raw secrets"
                .into(),
        ));
    }
    state
        .engine
        .run_playbook(&id, &body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_thread_takeover(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let v = state
        .engine
        .create_thread_takeover(&id, &body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn resume_thread_takeover(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .resume_thread_takeover(&id, &body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn restore_thread_checkpoint(
    State(state): State<AppState>,
    Path((thread_id, checkpoint_id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .restore_thread_checkpoint(&thread_id, &checkpoint_id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn cleanup_worktree(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .cleanup_worktree_api(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn probe_quota(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .probe_quota_now()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

fn wiki_api_err(state: &AppState, err: EngineError) -> (StatusCode, String) {
    let redacted = state.engine.redaction().redact_text(&err.to_string());
    if err.is_invalid_input() {
        (StatusCode::BAD_REQUEST, redacted)
    } else if err.is_not_found() {
        (StatusCode::NOT_FOUND, redacted)
    } else if matches!(err, EngineError::PermissionDenied(_)) {
        (StatusCode::FORBIDDEN, redacted)
    } else {
        api_err(state, err)
    }
}

#[derive(Deserialize)]
struct WikiQuery {
    repo_path: String,
}

#[derive(Deserialize)]
struct WikiSearchQuery {
    repo_path: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    layer: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn list_wiki(
    State(state): State<AppState>,
    Query(query): Query<WikiQuery>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_wiki(&query.repo_path)
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn search_wiki(
    State(state): State<AppState>,
    Query(query): Query<WikiSearchQuery>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .search_wiki(
            &query.repo_path,
            &query.q,
            query.category.as_deref(),
            query.layer.as_deref(),
            query.limit.unwrap_or(20).clamp(1, 100),
        )
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn upsert_wiki(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body
        .get("repo_path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or((StatusCode::BAD_REQUEST, "repo_path is required".to_string()))?;
    state
        .engine
        .upsert_llm_wiki_page(repo_path, &body, None)
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn lint_wiki(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body
        .get("repo_path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or((StatusCode::BAD_REQUEST, "repo_path is required".to_string()))?;
    state
        .engine
        .lint_wiki(repo_path, None)
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn get_wiki_catalog(
    State(state): State<AppState>,
    Query(query): Query<WikiQuery>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .get_wiki_catalog(&query.repo_path)
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn scan_repo_index(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body
        .get("repo_path")
        .and_then(Value::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "repo_path is required".to_string()))?;
    let value = state
        .engine
        .scan_repo_index(repo_path)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(value))
}

async fn regenerate_wiki(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body.get("repo_path").and_then(Value::as_str).unwrap_or("");
    state
        .engine
        .regenerate_wiki(repo_path)
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn get_wiki_page(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .get_wiki_page(&id)
        .await
        .map(Json)
        .map_err(|e| wiki_api_err(&state, e))
}

async fn regenerate_pr_guide(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .regenerate_pr_guide(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_notification_webhooks(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_notification_webhooks()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_notification_webhook(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let v = state
        .engine
        .upsert_notification_webhook(&body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn delete_notification_webhook(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .delete_notification_webhook(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_routine_token(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let v = state
        .engine
        .mint_ics_token(&body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn revoke_routine_token(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .revoke_ics_token(&token)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

// ---------- Wave 4E W2: queue control, organize/search, secrets, channels, memory ----------

async fn list_queue(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let items = state
        .engine
        .db()
        .list_queued_messages(&thread_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "queue": items })))
}

async fn edit_queue_message(
    State(state): State<AppState>,
    Path((thread_id, msg_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `content`".to_string()))?;
    let redacted = state.engine.redaction().redact_text(content);
    let msg = state
        .engine
        .db()
        .edit_queued_message(&thread_id, &msg_id, &redacted)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(msg))
}

async fn cancel_queue_message(
    State(state): State<AppState>,
    Path((thread_id, msg_id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    let msg = state
        .engine
        .db()
        .cancel_queued_message(&thread_id, &msg_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(msg))
}

async fn reorder_queue_message(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let msg_id = body
        .get("msg_id")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `msg_id`".to_string()))?;
    let before_msg_id = body.get("before_msg_id").and_then(Value::as_str);
    let queue = state
        .engine
        .db()
        .reorder_queued_message(&thread_id, msg_id, before_msg_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "queue": queue })))
}

async fn promote_queue_message(
    State(state): State<AppState>,
    Path((thread_id, msg_id)): Path<(String, String)>,
) -> ApiResult<impl IntoResponse> {
    let (mailbox, steering) = state
        .engine
        .promote_queued_message_to_steer(&thread_id, &msg_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(
        json!({ "mailbox": mailbox, "steering_message": steering }),
    ))
}

async fn organize_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    use opensui_protocol::{InteractionMode, ThreadOrganizeAction, ThreadOrganizeRequest};
    let action = match body.get("action").and_then(Value::as_str).unwrap_or("") {
        "pin" => ThreadOrganizeAction::Pin,
        "unpin" => ThreadOrganizeAction::Unpin,
        "snooze" => ThreadOrganizeAction::Snooze,
        "unsnooze" => ThreadOrganizeAction::Unsnooze,
        "settle" => ThreadOrganizeAction::Settle,
        "unsettle" => ThreadOrganizeAction::Unsettle,
        "archive" => ThreadOrganizeAction::Archive,
        "unarchive" => ThreadOrganizeAction::Unarchive,
        "mark_unread" => ThreadOrganizeAction::MarkUnread,
        "mark_read" => ThreadOrganizeAction::MarkRead,
        "set_interaction_mode" => ThreadOrganizeAction::SetInteractionMode,
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("unknown organize action '{other}'"),
            ));
        }
    };
    let snoozed_until = body
        .get("snoozed_until")
        .and_then(Value::as_str)
        .map(|value| {
            chrono::DateTime::parse_from_rfc3339(value)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .map_err(|_| {
                    (
                        StatusCode::BAD_REQUEST,
                        "snoozed_until must be RFC3339".to_string(),
                    )
                })
        })
        .transpose()?;
    let interaction_mode = body
        .get("interaction_mode")
        .and_then(Value::as_str)
        .map(InteractionMode::from_db);
    let thread = state
        .engine
        .organize_thread(
            &thread_id,
            &ThreadOrganizeRequest {
                action,
                snoozed_until,
                interaction_mode,
            },
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(thread))
}

#[derive(Deserialize)]
struct ThreadSearchQuery {
    q: Option<String>,
    limit: Option<i64>,
}

async fn search_threads(
    State(state): State<AppState>,
    Query(query): Query<ThreadSearchQuery>,
) -> ApiResult<impl IntoResponse> {
    let q = query.q.unwrap_or_default();
    let hits = state
        .engine
        .search_threads(&q, query.limit.unwrap_or(20))
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "results": hits })))
}

#[derive(Deserialize)]
struct SecretRequestListQuery {
    thread_id: Option<String>,
}

async fn list_secret_requests(
    State(state): State<AppState>,
    Query(query): Query<SecretRequestListQuery>,
) -> ApiResult<impl IntoResponse> {
    let requests = state
        .engine
        .db()
        .list_secret_requests(query.thread_id.as_deref())
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "requests": requests })))
}

async fn create_secret_request(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let thread_id = body
        .get("thread_id")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `thread_id`".to_string()))?;
    let label = body
        .get("label")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `label`".to_string()))?;
    let reason = body.get("reason").and_then(Value::as_str).unwrap_or("");
    let thread = state
        .engine
        .db()
        .get_thread(thread_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    let agent_id = body
        .get("agent_id")
        .and_then(Value::as_str)
        .unwrap_or(&thread.agent_id);
    let request = state
        .engine
        .create_secret_request(
            thread_id,
            agent_id,
            label,
            reason,
            body.get("expires_in_seconds").and_then(Value::as_i64),
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(request)))
}

async fn fulfill_secret_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let value = body
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `value`".to_string()))?;
    if !opensui_vault::has_minimum_secret_entropy(value) {
        return Err((
            StatusCode::BAD_REQUEST,
            "secret value must be at least 6 bytes (6 non-whitespace characters) and at most 16 KiB so redaction protection can safely guard it without false positives"
                .to_string(),
        ));
    }
    // The raw value flows directly into the vault inside the engine; it is never
    // written to SQLite, events, attention items, or logs.
    let request = state
        .engine
        .fulfill_secret_request(&request_id, value)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(request))
}

async fn cancel_secret_request(
    State(state): State<AppState>,
    Path(request_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let request = state
        .engine
        .cancel_secret_request(&request_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(request))
}

async fn list_channels(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    let channels = state
        .engine
        .db()
        .list_channels()
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "channels": channels })))
}

async fn create_channel(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `name`".to_string()))?;
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let lead_agent_id = body
        .get("lead_agent_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "missing `lead_agent_id`".to_string(),
            )
        })?;
    let member_agent_ids: Vec<String> = body
        .get("member_agent_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let redaction = state.engine.redaction();
    let safe_name = redaction.redact_text(name);
    let safe_description = redaction.redact_text(description);
    let workspace_path = body
        .get("workspace_path")
        .and_then(Value::as_str)
        .map(|path| redaction.redact_text(path));
    let summary = state
        .engine
        .db()
        .create_channel(
            &safe_name,
            &safe_description,
            lead_agent_id,
            &member_agent_ids,
            workspace_path.as_deref(),
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(summary)))
}

async fn list_channel_messages(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let messages = state
        .engine
        .db()
        .list_channel_messages(&channel_id, 200)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "messages": messages })))
}

async fn post_channel_message(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let content = body
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `body`".to_string()))?;
    let record = state
        .engine
        .post_channel_message(
            &channel_id,
            body.get("from_agent_id").and_then(Value::as_str),
            content,
            body.get("reply_to_id").and_then(Value::as_str),
            body.get("reply_required")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            body.get("causation_id").and_then(Value::as_str),
            None,
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    let status = if record.status == opensui_protocol::TeammateMessageStatus::Rejected {
        StatusCode::CONFLICT
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(record)))
}

async fn list_agent_mailbox(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let messages = state
        .engine
        .db()
        .list_agent_teammate_mailbox(&agent_id, 200)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "messages": messages })))
}

async fn post_agent_mailbox(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let content = body
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing `body`".to_string()))?;
    let record = state
        .engine
        .send_teammate_message(
            None,
            body.get("from_agent_id").and_then(Value::as_str),
            &agent_id,
            body.get("thread_id").and_then(Value::as_str),
            content,
            body.get("reply_to_id").and_then(Value::as_str),
            body.get("reply_required")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            body.get("causation_id").and_then(Value::as_str),
            None,
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    let status = if record.status == opensui_protocol::TeammateMessageStatus::Rejected {
        StatusCode::CONFLICT
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(record)))
}

#[derive(Deserialize)]
struct MemoryListQuery {
    q: Option<String>,
    category: Option<String>,
}

async fn list_memory_notes(
    State(state): State<AppState>,
    Query(query): Query<MemoryListQuery>,
) -> ApiResult<impl IntoResponse> {
    let notes = state
        .engine
        .list_memory_notes(query.q, query.category)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "notes": notes })))
}

async fn create_memory_note(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let category = body
        .get("category")
        .and_then(Value::as_str)
        .map(str::to_string);
    let pinned = body.get("pinned").and_then(Value::as_bool).unwrap_or(false);
    let essential = body
        .get("essential")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let note = state
        .engine
        .create_memory_note(title, content, category, pinned, essential)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(note)))
}

async fn patch_memory_note(
    State(state): State<AppState>,
    Path(memory_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let note = state
        .engine
        .patch_memory_note(&memory_id, body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(note))
}

async fn delete_memory_note(
    State(state): State<AppState>,
    Path(memory_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let deleted = state
        .engine
        .delete_memory_note(&memory_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    if deleted {
        Ok(Json(json!({ "deleted": true })))
    } else {
        Err((StatusCode::NOT_FOUND, "memory note not found".to_string()))
    }
}

/// `GET /api/auth/session`: lets a reloaded browser page recover its in-memory CSRF
/// token from the valid `opensui_browser_session` cookie without ever persisting the
/// daemon bearer token in browser storage. Bearer-only callers (CLI/scripts) receive
/// their mode but no CSRF material; unauthenticated requests never reach here because
/// the middleware rejects them with 401.
async fn get_auth_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let mut response = match authenticate_request(&state, &headers, "", "/api/auth/session").await {
        Some(AuthMode::Session(session)) => Json(json!({
            "authenticated": true,
            "mode": "session",
            "session_id": session.session_id,
            "csrf_token": session.csrf_token,
            "expires_at": session.expires_at,
        }))
        .into_response(),
        Some(AuthMode::Bearer) => Json(json!({
            "authenticated": true,
            "mode": "bearer",
        }))
        .into_response(),
        None => {
            return Err((
                StatusCode::UNAUTHORIZED,
                "no valid browser session or bearer token".into(),
            ));
        }
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, private"),
    );
    Ok(response)
}

#[derive(Deserialize)]
struct TakeoverListQuery {
    thread_id: Option<String>,
}

async fn list_takeovers(
    State(state): State<AppState>,
    Query(query): Query<TakeoverListQuery>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .takeover_status(query.thread_id.as_deref(), None)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

/// `GET /api/routines/tokens`: metadata-only projection of ICS feed tokens. The raw
/// opaque token string is never returned after creation; `id` is a stable keyed
/// fingerprint (truncated blake3) suitable for list-keying without being usable as a
/// credential.
async fn list_routine_tokens(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    let tokens = state
        .engine
        .db()
        .list_ics_feed_tokens()
        .await
        .map_err(|e| api_err(&state, e))?;
    let projected: Vec<Value> = tokens
        .iter()
        .map(|token| {
            let fingerprint =
                blake3::hash(token.token.as_bytes()).to_hex().as_str()[..16].to_string();
            json!({
                "id": fingerprint,
                "agent_id": token.agent_id,
                "label": token.label,
                "created_at": token.created_at,
                "expires_at": token.expires_at,
                "revoked_at": token.revoked_at,
            })
        })
        .collect();
    Ok(Json(json!({ "tokens": projected })))
}

fn project_summary_value(summary: &ProjectSummary) -> Result<Value, serde_json::Error> {
    let mut value = serde_json::to_value(&summary.project)?;
    if let Some(object) = value.as_object_mut() {
        object.insert("agents".into(), serde_json::to_value(&summary.agents)?);
        object.insert("agent_count".into(), json!(summary.agents.len()));
        object.insert("active_thread_count".into(), json!(summary.thread_count));
        object.insert(
            "bound_group_count".into(),
            json!(summary.external_group_count),
        );
    }
    Ok(value)
}

async fn project_summary_json(
    engine: &OrchestratorEngine,
    project_id: &str,
) -> opensui_engine::EngineResult<Value> {
    let summary = engine.db().get_project_summary(project_id).await?;
    Ok(project_summary_value(&summary)?)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SetProjectAgentsBody {
    Object {
        agents: Vec<ProjectAgentAssignmentInput>,
    },
    LegacyObject {
        assignments: Vec<ProjectAgentAssignmentInput>,
    },
    Direct(Vec<ProjectAgentAssignmentInput>),
}

impl SetProjectAgentsBody {
    fn into_assignments(self) -> Vec<ProjectAgentAssignmentInput> {
        match self {
            Self::Object {
                agents: assignments,
            }
            | Self::LegacyObject { assignments }
            | Self::Direct(assignments) => assignments,
        }
    }
}

async fn list_projects(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let summaries = state
        .engine
        .list_projects_with_summary()
        .await
        .map_err(|e| api_err(&state, e))?;
    let mut projects = Vec::with_capacity(summaries.len());
    for summary in &summaries {
        projects.push(project_summary_value(summary).map_err(|e| api_err(&state, e))?);
    }
    Ok(Json(json!({ "projects": projects })))
}

async fn create_project(
    State(state): State<AppState>,
    Json(req): Json<CreateProjectRequest>,
) -> Result<Response, Response> {
    let project = state
        .engine
        .create_project(req)
        .await
        .map_err(|err| project_api_err(&state, err))?;
    let summary = project_summary_json(&state.engine, &project.id)
        .await
        .map_err(|err| project_api_err(&state, err))?;
    Ok((StatusCode::CREATED, Json(json!({ "project": summary }))).into_response())
}

async fn get_project(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let summary = state
        .engine
        .db()
        .get_project_summary(&project_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    let project = project_summary_value(&summary).map_err(|e| api_err(&state, e))?;
    let bound_groups = state
        .engine
        .list_groups_bound_to_project(&project_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    let threads = state
        .engine
        .list_threads_for_project(&project_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "project": project,
        "agents": summary.agents,
        "bound_groups": bound_groups,
        "threads": threads,
    })))
}

async fn update_project(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(req): Json<UpdateProjectRequest>,
) -> Result<Response, Response> {
    state
        .engine
        .update_project(&project_id, req)
        .await
        .map_err(|err| project_api_err(&state, err))?;
    let project = project_summary_json(&state.engine, &project_id)
        .await
        .map_err(|err| project_api_err(&state, err))?;
    Ok(Json(json!({ "project": project })).into_response())
}

async fn delete_project(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let deleted = state
        .engine
        .delete_project(&project_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    if deleted {
        Ok(Json(json!({ "deleted": true })).into_response())
    } else {
        Ok(json_error(StatusCode::NOT_FOUND, "not_found"))
    }
}

async fn set_project_agents(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Json(body): Json<SetProjectAgentsBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agents = state
        .engine
        .set_project_agents(&project_id, &body.into_assignments())
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "agents": agents })))
}

async fn upsert_project_agent(
    State(state): State<AppState>,
    Path((project_id, agent_id)): Path<(String, String)>,
    Json(req): Json<UpsertProjectAgentRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agents = state
        .engine
        .upsert_project_agent(&project_id, &agent_id, req)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "agents": agents })))
}

async fn remove_project_agent(
    State(state): State<AppState>,
    Path((project_id, agent_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let deleted = state
        .engine
        .remove_project_agent(&project_id, &agent_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    if deleted {
        Ok(Json(json!({ "removed": true })).into_response())
    } else {
        Ok(json_error(StatusCode::NOT_FOUND, "not_found"))
    }
}

async fn list_line_channels(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let channels = state
        .engine
        .list_line_channels()
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "channels": channels })))
}

async fn create_line_channel(
    State(state): State<AppState>,
    Json(req): Json<CreateLineChannelRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let channel = state
        .engine
        .create_line_channel(req)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(json!({ "channel": channel }))).into_response())
}

async fn update_line_channel(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
    Json(req): Json<UpdateLineChannelRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let channel = state
        .engine
        .update_line_channel(&channel_id, req)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "channel": channel })))
}

async fn delete_line_channel(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let deleted = state
        .engine
        .delete_line_channel(&channel_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    if deleted {
        Ok(Json(json!({ "deleted": true })).into_response())
    } else {
        Ok(json_error(StatusCode::NOT_FOUND, "not_found"))
    }
}

async fn list_external_chat_groups(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let groups = state
        .engine
        .list_external_chat_groups_with_details()
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "groups": groups })))
}

async fn update_external_chat_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    Json(req): Json<UpdateExternalChatGroupRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    state
        .engine
        .update_external_chat_group(&group_id, req)
        .await
        .map_err(|e| api_err(&state, e))?;
    let group = state
        .engine
        .get_external_chat_group_with_details(&group_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "group": group })))
}

#[derive(Debug, Deserialize)]
struct ExternalMessagesQuery {
    limit: Option<i64>,
    before_id: Option<String>,
    q: Option<String>,
    sender: Option<String>,
}

async fn list_external_group_messages(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    Query(query): Query<ExternalMessagesQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let messages = if let Some(search) = query.q.as_deref().filter(|q| !q.trim().is_empty()) {
        state
            .engine
            .search_external_group_messages(&group_id, search, query.sender.as_deref(), limit)
            .await
    } else {
        state
            .engine
            .list_external_group_messages(&group_id, limit, query.before_id.as_deref())
            .await
    }
    .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "messages": messages })))
}

async fn list_pending_channel_actions(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let actions = state
        .engine
        .db()
        .list_pending_channel_actions(Some(opensui_protocol::PendingChannelActionStatus::Pending))
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "actions": actions })))
}

#[derive(Debug, Deserialize)]
struct ResolveChannelActionBody {
    decision: Option<String>,
    selected_project_id: Option<String>,
    project_id: Option<String>,
}

async fn resolve_channel_action(
    State(state): State<AppState>,
    Path(action_id): Path<String>,
    Json(body): Json<ResolveChannelActionBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let decision = body.decision.as_deref().unwrap_or("approve");
    let selected = body
        .selected_project_id
        .as_deref()
        .or(body.project_id.as_deref());
    let engine = state.engine.clone();
    let outcome = engine
        .resolve_channel_action_operator(&action_id, decision, selected)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "action": outcome.action,
        "thread_id": outcome.thread_id,
    })))
}

async fn line_webhook(
    State(state): State<AppState>,
    Path(channel_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > 1024 * 1024 {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large");
    }
    let Some(signature) = headers
        .get("x-line-signature")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty())
    else {
        return json_error(StatusCode::UNAUTHORIZED, "invalid_line_signature");
    };
    match state
        .engine
        .clone()
        .ingest_line_webhook(&channel_id, &body, signature)
        .await
    {
        Ok(summary) => (StatusCode::OK, Json(summary)).into_response(),
        Err(LineWebhookError::Unauthorized(_)) => {
            json_error(StatusCode::UNAUTHORIZED, "invalid_line_signature")
        }
        Err(LineWebhookError::Internal(_)) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "line_webhook_processing_failed",
        ),
    }
}

// ================= Provider instance control plane =================

async fn list_provider_instances(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (instances, catalog) = state
        .engine
        .list_provider_instances()
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "instances": instances, "catalog": catalog })))
}

async fn create_provider_instance(
    State(state): State<AppState>,
    body: Result<Json<CreateProviderInstanceInput>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let Json(input) = body.map_err(private_json_error)?;
    let instance = state
        .engine
        .create_provider_instance(input)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(json!({ "instance": instance }))))
}

async fn update_provider_instance(
    State(state): State<AppState>,
    Path(instance_id): Path<String>,
    body: Result<Json<UpdateProviderInstanceInput>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let Json(input) = body.map_err(private_json_error)?;
    let instance = state
        .engine
        .update_provider_instance(&instance_id, input)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "instance": instance })))
}

async fn delete_provider_instance(
    State(state): State<AppState>,
    Path(instance_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let result = state
        .engine
        .delete_provider_instance_with_report(&instance_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "deleted": result.deleted,
        "instance_id": instance_id,
        "credential_cleanup": result.credential_cleanup,
    })))
}

async fn probe_provider_instance(
    State(state): State<AppState>,
    Path(instance_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (instance, discovered_models, binary_available, summary) = state
        .engine
        .probe_provider_instance(&instance_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "instance": instance,
        "discovered_models": discovered_models,
        "binary_available": binary_available,
        "summary": summary,
    })))
}

#[derive(Default, Deserialize)]
struct ProviderLoginStartBody {
    #[serde(default)]
    method: Option<ProviderAuthMethod>,
}

async fn start_provider_login(
    State(state): State<AppState>,
    Path(instance_id): Path<String>,
    body: Result<Option<Json<ProviderLoginStartBody>>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let method = body
        .map_err(private_json_error)?
        .and_then(|Json(body)| body.method);
    let session = state
        .engine
        .start_provider_login(&instance_id, method)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "session": session })))
}

async fn poll_provider_login(
    State(state): State<AppState>,
    Path((instance_id, session_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (session, instance) = state
        .engine
        .poll_provider_login(&instance_id, &session_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "session": session, "instance": instance })))
}

async fn submit_provider_login(
    State(state): State<AppState>,
    Path((instance_id, session_id)): Path<(String, String)>,
    body: Result<Json<ProviderLoginSubmitInput>, JsonRejection>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let Json(input) = body.map_err(private_json_error)?;
    let (session, instance) = state
        .engine
        .submit_provider_login(&instance_id, &session_id, input)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "session": session, "instance": instance })))
}

async fn logout_provider_instance(
    State(state): State<AppState>,
    Path(instance_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let result = state
        .engine
        .logout_provider_instance_with_report(&instance_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "instance": result.instance,
        "credential_cleanup": result.credential_cleanup,
    })))
}

async fn update_thread_execution(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(req): Json<UpdateThreadExecutionRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let thread = state
        .engine
        .update_thread_execution(&thread_id, req)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(thread))
}

#[derive(Default, Deserialize)]
struct ArchiveAgentQuery {
    #[serde(default)]
    force: bool,
}

async fn archive_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Query(query): Query<ArchiveAgentQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agent = state
        .engine
        .archive_agent(&agent_id, query.force)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "archived": true, "agent": agent })))
}

async fn restore_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agent = state
        .engine
        .restore_agent(&agent_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(agent))
}

async fn uninstall_acp_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (uninstalled, catalog) = state
        .engine
        .uninstall_acp_agent(&agent_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "uninstalled": uninstalled,
        "agent_id": agent_id,
        "catalog": catalog,
    })))
}

async fn update_acp_agent_config(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(req): Json<AcpAgentConfigUpdateRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (override_entry, catalog) = state
        .engine
        .update_acp_agent_config(&agent_id, req)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({
        "agent_id": agent_id,
        "override": override_entry,
        "catalog": catalog,
    })))
}

#[derive(Deserialize)]
struct ValidateDirBody {
    path: String,
}

async fn validate_directory(
    State(state): State<AppState>,
    Json(body): Json<ValidateDirBody>,
) -> Result<Response, Response> {
    let response = state
        .engine
        .validate_directory(&body.path)
        .await
        .map_err(|e| fs_api_err(&state, e))?;
    Ok(Json(response).into_response())
}

async fn browse_directory(
    State(state): State<AppState>,
    Json(req): Json<BrowseDirRequest>,
) -> Result<Response, Response> {
    let response = state
        .engine
        .browse_directory(req)
        .await
        .map_err(|err| fs_api_err(&state, err))?;
    Ok(Json(response).into_response())
}

async fn discover_projects(
    State(state): State<AppState>,
    Json(_body): Json<Value>,
) -> Result<Response, Response> {
    let response = state
        .engine
        .discover_projects()
        .await
        .map_err(|err| fs_api_err(&state, err))?;
    Ok(Json(response).into_response())
}

async fn make_directory(
    State(state): State<AppState>,
    Json(req): Json<MakeDirRequest>,
) -> Result<Response, Response> {
    let response = state
        .engine
        .make_directory(req)
        .await
        .map_err(|err| fs_api_err(&state, err))?;
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

fn coded_status(code: &str, folder_not_found_status: StatusCode) -> StatusCode {
    match code {
        "invalid_path" | "invalid_name" | "not_a_directory" | "protected_path" => {
            StatusCode::BAD_REQUEST
        }
        "folder_not_found" => folder_not_found_status,
        "permission_denied" => StatusCode::FORBIDDEN,
        "timeout" => StatusCode::GATEWAY_TIMEOUT,
        "already_exists" | "project_path_taken" | "slug_taken" => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn typed_api_err(
    state: &AppState,
    err: EngineError,
    folder_not_found_status: StatusCode,
) -> Response {
    let coded = match &err {
        EngineError::Coded(coded) => coded,
        _ => return api_err(state, err).into_response(),
    };
    let mut body = serde_json::Map::new();
    body.insert("error".into(), json!(coded.code));
    body.insert(
        "message".into(),
        json!(state.engine.redaction().redact_text(&coded.message)),
    );
    if let Some(project_id) = &coded.project_id {
        body.insert("project_id".into(), json!(project_id));
    }
    if let Some(slug) = &coded.slug {
        body.insert("slug".into(), json!(slug));
    }
    let mut response = (
        coded_status(coded.code, folder_not_found_status),
        Json(Value::Object(body)),
    )
        .into_response();
    response.extensions_mut().insert(ContractErrorResponse);
    response
}

fn fs_api_err(state: &AppState, err: EngineError) -> Response {
    typed_api_err(state, err, StatusCode::NOT_FOUND)
}

fn project_api_err(state: &AppState, err: EngineError) -> Response {
    typed_api_err(state, err, StatusCode::BAD_REQUEST)
}

fn api_err(state: &AppState, err: impl std::fmt::Display) -> (StatusCode, String) {
    let redacted = state.engine.redaction().redact_text(&err.to_string());
    let lower = redacted.to_ascii_lowercase();
    let status = if lower.contains("unauthorized") || lower.contains("unauthenticated") {
        StatusCode::UNAUTHORIZED
    } else if lower.contains("permission")
        || lower.contains("forbidden")
        || lower.contains("outside caller scope")
        || lower.contains("traversal")
    {
        StatusCode::FORBIDDEN
    } else if lower.contains("not found") || lower.contains("notfound") {
        StatusCode::NOT_FOUND
    } else if lower.contains("already resolved")
        || lower.contains("already committed")
        || lower.contains("already consumed")
        || lower.contains("already cancelled")
        || lower.contains("already ended")
        || lower.contains("stale generation")
        || lower.contains("no longer eligible")
        || lower.contains("conflict")
        || lower.contains("unique constraint")
    {
        StatusCode::CONFLICT
    } else if lower.contains("active pairing actor limit exceeded") {
        StatusCode::SERVICE_UNAVAILABLE
    } else if lower.contains("device pairing acknowledgement") && lower.contains("signature") {
        StatusCode::FORBIDDEN
    } else if lower.contains("device pairing acknowledgement")
        || lower.contains("invalid")
        || lower.contains("validation failed")
        || lower.contains("playbook error:")
        || lower.contains("cannot")
        || lower.contains("requires")
        || lower.contains("denied")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, redacted)
}

fn contains_raw_secret_field(value: &Value, redaction: &opensui_vault::RedactionRegistry) -> bool {
    opensui_vault::contains_raw_secret_field(value, redaction)
}

async fn list_missions(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_mission_summaries()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_mission(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("greenfield_build");
    let repo_path = body.get("repo_path").and_then(Value::as_str);
    let goal = body.get("goal").and_then(Value::as_str);
    let dto = state
        .engine
        .create_mission_with_config(title, mode, repo_path, goal, body.get("config"))
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn pause_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .set_mission_paused(&id, true)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn resume_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .set_mission_paused(&id, false)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_playbooks(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_playbooks()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_playbook(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let slug = body.get("slug").and_then(Value::as_str).unwrap_or("");
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let markdown = body.get("markdown").and_then(Value::as_str).unwrap_or("");
    let dto = state
        .engine
        .create_playbook(slug, title, markdown)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn quota_limits(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .quota_limits()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn ingest_quota_snapshot(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let v = state
        .engine
        .ingest_quota_snapshot(body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn quota_costs(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .quota_costs()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn route_task(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .route_task(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_knowledge_directives(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_knowledge_directives()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn scan_knowledge_directives(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body.get("repo_path").and_then(Value::as_str).unwrap_or(".");
    state
        .engine
        .scan_knowledge_directives(repo_path)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn build_context_pack(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body.get("repo_path").and_then(Value::as_str).unwrap_or("");
    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    let budget = body
        .get("token_budget")
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    state
        .engine
        .build_context_pack(repo_path, query, budget)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_forge_prs(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_forge_prs()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn track_forge_pr(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let dto = state
        .engine
        .track_forge_pr(&body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn read_pr_guide(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .read_pr_guide(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn ingest_forge_webhook(
    State(state): State<AppState>,
    Path(trigger_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<impl IntoResponse> {
    let header_str = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| headers.get(*name))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let Some(delivery_id) = header_str(&["x-github-delivery", "x-delivery-id"]) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing webhook delivery id".into(),
        ));
    };
    let signature = header_str(&["x-hub-signature-256", "x-hub-signature"]);
    let timestamp = header_str(&["x-github-timestamp", "x-timestamp"]);
    // P2-7: X-GitHub-Event carries the semantic event type for real GitHub webhooks.
    let github_event = header_str(&["x-github-event"]);
    state
        .engine
        .ingest_forge_webhook(
            &trigger_id,
            &delivery_id,
            signature.as_deref(),
            timestamp.as_deref(),
            &body,
            github_event.as_deref(),
        )
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn sandbox_capabilities(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .sandbox_capabilities()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn start_connect_pairing(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let dto = state
        .engine
        .start_connect_pairing(
            body.get("device_name").and_then(Value::as_str),
            body.get("relay_url").and_then(Value::as_str),
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

#[derive(Debug, Default, serde::Deserialize)]
struct CancelPairingQuery {
    session_generation: Option<u64>,
    correlation_id: Option<String>,
}

async fn cancel_connect_pairing(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    axum::extract::Query(query): axum::extract::Query<CancelPairingQuery>,
    body: axum::body::Bytes,
) -> ApiResult<impl IntoResponse> {
    let parsed_body = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<Value>(&body).ok()
    };
    let expected_generation = query.session_generation.or_else(|| {
        parsed_body
            .as_ref()
            .and_then(|v| v.get("session_generation"))
            .and_then(Value::as_u64)
    });
    let correlation_id = query.correlation_id.or_else(|| {
        parsed_body
            .as_ref()
            .and_then(|v| v.get("correlation_id"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    state
        .engine
        .cancel_connect_pairing_for_generation(
            &session_id,
            expected_generation,
            correlation_id.as_deref(),
        )
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn acknowledge_connect_pairing(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .acknowledge_connect_pairing_json(&session_id, &body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn get_connect_pairing_outcome(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .connect_pairing_outcome(&session_id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_connect_devices(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_connect_devices()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn revoke_connect_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .revoke_connect_device(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn start_oauth_tunnel(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .oauth_tunnel_start(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn oauth_tunnel_callback(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .oauth_tunnel_callback(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn routine_ics_feed(
    State(state): State<AppState>,
    Path(filename): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let text = state
        .engine
        .routine_ics_feed(&filename)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((
        [(header::CONTENT_TYPE, "text/calendar; charset=utf-8")],
        text,
    ))
}

async fn handle_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(rpc): Json<JsonRpcRequest>,
) -> impl IntoResponse {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    match state.mcp.handle_rpc_optional(token, rpc).await {
        Some(resp) => Json(resp).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.engine.subscribe_ws();
    let mut send_shutdown = state.engine.subscribe_shutdown();
    let mut recv_shutdown = state.engine.subscribe_shutdown();

    let boot_id = state.boot_id.clone();
    let mut send_task = tokio::spawn(async move {
        // The hello is always the first frame: a reconnecting client learns which world it
        // has attached to before applying any broadcast ordering facts.
        let hello = opensui_protocol::ws::WsServerEvent::ServerHello { boot_id };
        if let Ok(text) = serde_json::to_string(&hello) {
            if sender.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
        loop {
            tokio::select! {
                biased;
                _ = wait_for_watch_true(&mut send_shutdown) => {
                    let _ = sender.send(Message::Close(None)).await;
                    break;
                }
                ev = rx.recv() => match ev {
                    Ok(ev) => {
                        if let Ok(text) = serde_json::to_string(&ev) {
                            if sender.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "websocket consumer lagged; continuing live stream");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    let mut exited_due_to_shutdown = false;
    loop {
        tokio::select! {
            biased;
            _ = wait_for_watch_true(&mut recv_shutdown) => {
                exited_due_to_shutdown = true;
                break;
            }
            next = receiver.next() => match next {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            }
        }
    }
    if exited_due_to_shutdown {
        if tokio::time::timeout(Duration::from_millis(250), &mut send_task)
            .await
            .is_err()
        {
            send_task.abort();
        }
    } else {
        send_task.abort();
    }
}

#[cfg(test)]
mod idempotency_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    #[tokio::test]
    async fn oversized_response_streams_through_without_500_and_blocks_duplicate_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db,
            opensui_acp::ProviderRegistry::new(),
            tmp.path().join("worktrees"),
            opensui_vault::RedactionRegistry::new(),
            None,
        );
        let token = engine.daemon_token().to_string();
        let mcp = McpServer::new(
            engine.mcp_sessions().clone(),
            Arc::new(EngineMcpBackend(Arc::clone(&engine))),
        );
        let state = AppState {
            engine,
            mcp,
            idempotency: IdempotencyStore::default(),
            allowed_hosts: AllowedHosts::default(),
            access: remote_access::AccessHandle::detached(),

            boot_id: new_boot_id(),
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_handler = Arc::clone(&calls);
        let router = Router::new()
            .route(
                "/api/test/large",
                post(move || {
                    let calls = Arc::clone(&calls_handler);
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        // Multi-chunk 300 KiB response (> 256 KiB cache cap).
                        let chunks = (0..10).map(|_| {
                            Ok::<Bytes, std::io::Error>(Bytes::from(vec![b'a'; 30 * 1024]))
                        });
                        let body =
                            axum::body::Body::from_stream(futures_util::stream::iter(chunks));
                        axum::response::Response::builder()
                            .status(StatusCode::CREATED)
                            .header(header::CONTENT_TYPE, "application/octet-stream")
                            .body(body)
                            .unwrap()
                    }
                }),
            )
            .layer(middleware::from_fn_with_state(
                state.clone(),
                loopback_security_middleware,
            ))
            .with_state(state);

        let make_req = || {
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/test/large")
                .header(header::HOST, "127.0.0.1:4310")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-idempotency-key", "big-stream-key")
                .body(axum::body::Body::empty())
                .unwrap()
        };

        let first = router.clone().oneshot(make_req()).await.unwrap();
        assert_eq!(first.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(first.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes.len(), 300 * 1024);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Retry with the same key must NOT re-execute the handler and must return 409.
        let retry = router.clone().oneshot(make_req()).await.unwrap();
        assert_eq!(retry.status(), StatusCode::CONFLICT);
        assert!(retry.headers().contains_key("x-idempotency-replayed"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn in_flight_entry_is_never_evicted_by_completed_cache_pressure() {
        let store = IdempotencyStore::default();
        let active_guard = match store.claim("active-key") {
            IdempotencyClaim::Acquired(g) => g,
            _ => panic!("expected initial claim"),
        };

        // Flood more than MAX_COMPLETED_ENTRIES completed keys.
        for i in 0..(IdempotencyStore::MAX_COMPLETED_ENTRIES + 64) {
            let g = match store.claim(&format!("done-{i}")) {
                IdempotencyClaim::Acquired(g) => g,
                _ => panic!("expected claim for done-{i}"),
            };
            g.complete(CachedIdempotentResponse {
                status: StatusCode::OK,
                content_type: Some("application/json".into()),
                body: Bytes::from_static(b"{}"),
                stored_at: std::time::Instant::now(),
            });
        }

        // The active in-flight key must still force duplicates to wait, never re-acquire.
        assert!(
            matches!(store.claim("active-key"), IdempotencyClaim::Wait(_)),
            "active in-flight entry must never be evicted by completed entries"
        );
        drop(active_guard);
    }

    #[test]
    fn raw_secret_guard_rejects_camel_case_keys_and_secret_shaped_values_but_allows_vault_refs() {
        let redaction = opensui_vault::RedactionRegistry::new();
        redaction.register_secret("registered-canary-value-987654");
        let google_suffix = "_-12345678ABCDEFGHIJKLMNOPQRSTUVWXY";
        assert_eq!(google_suffix.len(), 35);
        let google_key = format!("AIza{google_suffix}");

        // CamelCase, kebab-case, separatorless, mixed-case, and additional sensitive key names must be rejected.
        for bad in [
            json!({"inputs": {"accessToken": "plain"}}),
            json!({"inputs": {"accesstoken": "plain"}}),
            json!({"inputs": {"privateKey": "plain"}}),
            json!({"inputs": {"privatekey": "plain"}}),
            json!({"inputs": {"clientSecret": "plain"}}),
            json!({"inputs": {"clientsecret": "plain"}}),
            json!({"inputs": {"refreshToken": "plain"}}),
            json!({"inputs": {"refreshtoken": "plain"}}),
            json!({"inputs": {"APIKey": "plain"}}),
            json!({"inputs": {"aPiKeY": "plain"}}),
            json!({"inputs": {"cookie": "sid=abc"}}),
            json!({"inputs": {"bearer": "xyz"}}),
            json!({"inputs": {"githubToken": "plain"}}),
            // Secret-shaped values under innocuous keys or inside arrays must also be rejected (case-insensitively).
            json!({"inputs": {"note": "ghp_1234567890abcdefghij123456"}}),
            json!({"inputs": {"note": "GHP_1234567890abcdefghij123456"}}),
            json!({"inputs": {"note": "SK-1234567890abcdefghij"}}),
            json!({"inputs": {"note": "akia1234567890abcdef"}}),
            json!({"inputs": {"note": google_key}}),
            json!({"inputs": {"header": "Basic dXNlcjpwYXNz"}}),
            json!({"inputs": {"header": "Bearer tok_12345678"}}),
            json!({"inputs": {"pem": "-----BEGIN RSA PRIVATE KEY-----\nMIIE..."}}),
            json!({"inputs": {"items": ["ok", "registered-canary-value-987654"]}}),
            // Vault prefix smuggling (with whitespace, slash segments, or embedded credential shapes) must be rejected.
            json!({"inputs": {"accessToken": "sec_fake Bearer secret12345678"}}),
            json!({"inputs": {"accessToken": "opensui-secret://x/ghp_12345678901234567890"}}),
            json!({"inputs": {"note": "sec_x-ghp_12345678901234567890"}}),
        ] {
            assert!(
                contains_raw_secret_field(&bad, &redaction),
                "expected secret guard to reject: {bad}"
            );
        }

        // Valid opaque vault references and normal non-secret inputs must pass.
        for ok in [
            json!({"inputs": {"accessToken": "opensui-secret://sec_deploy_1"}}),
            json!({"inputs": {"privateKey": "sec_ssh_key_01"}}),
            json!({"inputs": {"branch": "main", "retries": 2, "dry_run": true}}),
        ] {
            assert!(
                !contains_raw_secret_field(&ok, &redaction),
                "expected secret guard to allow: {ok}"
            );
        }
    }
}

#[cfg(test)]
mod pairing_attention_tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test]
    async fn late_pairing_resolve_without_live_waiter_is_conflict_and_marks_expired() {
        let tmp = tempfile::tempdir().unwrap();
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db.clone(),
            opensui_acp::ProviderRegistry::new(),
            tmp.path().join("worktrees"),
            opensui_vault::RedactionRegistry::new(),
            None,
        );
        let agent = engine
            .create_agent(CreateAgentRequest {
                name: "pairing-test".into(),
                role_title: "Orchestrator".into(),
                execution_role: opensui_protocol::ExecutionRole::Orchestrator,
                workspace_path: tmp.path().to_string_lossy().to_string(),
                standing_instructions: String::new(),
                droplet_config: Default::default(),
                primary_provider: "mock".into(),
                primary_provider_instance_id: None,
                primary_model: "mock-model".into(),
                reasoning_effort: "medium".into(),
                backup_models: vec![],
                delegation_policy: Default::default(),
                access_policy: opensui_protocol::AccessPolicy::WorkspaceOnly,
                busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
                handoff_token_cap: 8000,
                auto_compact_threshold_pct: 75,
                target_environment_id: None,
            })
            .await
            .unwrap();
        let item = db
            .create_attention_item_with_context(
                &agent.id,
                None,
                None,
                AttentionKind::DevicePairing,
                "Approve remote device pairing",
                "summary",
                &["Approve pairing".into(), "Reject pairing".into()],
                Some(json!({
                    "type":"device_pairing",
                    "pairing_session_id":"sess_detached",
                    "device_id":"dev_detached",
                    "device_label":"Phone",
                    "platform":"android",
                    "requested_scopes":["read-only"],
                    "sas":"SAS"
                })),
            )
            .await
            .unwrap();
        let mcp = McpServer::new(
            engine.mcp_sessions().clone(),
            Arc::new(EngineMcpBackend(Arc::clone(&engine))),
        );
        let state = AppState {
            engine,
            mcp,
            idempotency: IdempotencyStore::default(),
            allowed_hosts: AllowedHosts::default(),
            access: remote_access::AccessHandle::detached(),

            boot_id: new_boot_id(),
        };
        let router = Router::new()
            .route(
                "/api/attention/{attention_id}/resolve",
                post(resolve_attention),
            )
            .with_state(state);
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("/api/attention/{}/resolve", item.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(axum::body::Body::from(r#"{"choice":"Approve pairing"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let stored = db.get_attention_item(&item.id).await.unwrap();
        assert!(stored.resolved_at.is_some());
        assert_eq!(
            stored.resolution_payload.unwrap(),
            json!({"expired":true,"approved":false})
        );
    }

    #[tokio::test]
    async fn device_pairing_resolution_rejects_noncanonical_decision_shapes() {
        let tmp = tempfile::tempdir().unwrap();
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db.clone(),
            opensui_acp::ProviderRegistry::new(),
            tmp.path().join("worktrees"),
            opensui_vault::RedactionRegistry::new(),
            None,
        );
        let agent = engine
            .create_agent(CreateAgentRequest {
                name: "pairing-canonical-test".into(),
                role_title: "Orchestrator".into(),
                execution_role: opensui_protocol::ExecutionRole::Orchestrator,
                workspace_path: tmp.path().to_string_lossy().to_string(),
                standing_instructions: String::new(),
                droplet_config: Default::default(),
                primary_provider: "mock".into(),
                primary_provider_instance_id: None,
                primary_model: "mock-model".into(),
                reasoning_effort: "medium".into(),
                backup_models: vec![],
                delegation_policy: Default::default(),
                access_policy: opensui_protocol::AccessPolicy::WorkspaceOnly,
                busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
                handoff_token_cap: 8000,
                auto_compact_threshold_pct: 75,
                target_environment_id: None,
            })
            .await
            .unwrap();
        let mcp = McpServer::new(
            engine.mcp_sessions().clone(),
            Arc::new(EngineMcpBackend(Arc::clone(&engine))),
        );
        let state = AppState {
            engine,
            mcp,
            idempotency: IdempotencyStore::default(),
            allowed_hosts: AllowedHosts::default(),
            access: remote_access::AccessHandle::detached(),

            boot_id: new_boot_id(),
        };
        let router = Router::new()
            .route(
                "/api/attention/{attention_id}/resolve",
                post(resolve_attention),
            )
            .with_state(state);
        for (index, payload) in [
            json!({"approved":true}),
            json!({"option":"Approve pairing"}),
            json!({"choice":"Approve pairing","approved":true}),
            json!({"choice":"Approve pairing","option":"Approve pairing"}),
        ]
        .into_iter()
        .enumerate()
        {
            let item = db
                .create_attention_item_with_context(
                    &agent.id,
                    None,
                    None,
                    AttentionKind::DevicePairing,
                    "Approve remote device pairing",
                    "summary",
                    &["Approve pairing".into(), "Reject pairing".into()],
                    Some(json!({"type":"device_pairing","pairing_session_id":format!("sess_{index}"),"device_id":"dev","device_label":"Phone","platform":"android","requested_scopes":["read-only"],"sas":"SAS"})),
                )
                .await
                .unwrap();
            let response = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri(format!("/api/attention/{}/resolve", item.id))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "payload {payload} must not be a pairing decision"
            );
            assert!(db
                .get_attention_item(&item.id)
                .await
                .unwrap()
                .resolved_at
                .is_none());
        }
    }

    #[tokio::test]
    async fn pairing_outcome_endpoint_recovers_terminal_claim_without_pairing_verification_material(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db.clone(),
            opensui_acp::ProviderRegistry::new(),
            tmp.path().join("worktrees"),
            opensui_vault::RedactionRegistry::new(),
            None,
        );
        let agent = engine
            .create_agent(CreateAgentRequest {
                name: "pairing-outcome-test".into(),
                role_title: "Orchestrator".into(),
                execution_role: opensui_protocol::ExecutionRole::Orchestrator,
                workspace_path: tmp.path().to_string_lossy().to_string(),
                standing_instructions: String::new(),
                droplet_config: Default::default(),
                primary_provider: "mock".into(),
                primary_provider_instance_id: None,
                primary_model: "mock-model".into(),
                reasoning_effort: "medium".into(),
                backup_models: vec![],
                delegation_policy: Default::default(),
                access_policy: opensui_protocol::AccessPolicy::WorkspaceOnly,
                busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
                handoff_token_cap: 8000,
                auto_compact_threshold_pct: 75,
                target_environment_id: None,
            })
            .await
            .unwrap();
        let item = db
            .create_attention_item_with_context(
                &agent.id,
                None,
                None,
                AttentionKind::DevicePairing,
                "Approve remote device pairing",
                "Remote device `Phone` (dev_outcome) requests scopes read-only. Compare SAS `SECRET-SAS` on both devices before approving.",
                &["Approve pairing".into(), "Reject pairing".into()],
                Some(json!({"type":"device_pairing","pairing_session_id":"sess_outcome","device_id":"dev_outcome","device_label":"Phone","platform":"android","requested_scopes":["read-only"],"sas":"SECRET-SAS"})),
            )
            .await
            .unwrap();
        db.resolve_device_pairing_attention_item(&item.id, json!({"choice":"Approve pairing"}))
            .await
            .unwrap();
        db.commit_device_pairing_enrollment_outcome(&item.id, true, "device enrollment committed")
            .await
            .unwrap();
        let mcp = McpServer::new(
            engine.mcp_sessions().clone(),
            Arc::new(EngineMcpBackend(Arc::clone(&engine))),
        );
        let state = AppState {
            engine,
            mcp,
            idempotency: IdempotencyStore::default(),
            allowed_hosts: AllowedHosts::default(),
            access: remote_access::AccessHandle::detached(),

            boot_id: new_boot_id(),
        };
        let router = Router::new()
            .route(
                "/api/connect/pairing/{session_id}/outcome",
                get(get_connect_pairing_outcome),
            )
            .with_state(state);
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/connect/pairing/sess_outcome/outcome")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["status"], "enrolled");
        assert_eq!(body["reason"], "device enrollment committed");
        assert_eq!(body["device_id"], "dev_outcome");
        assert_eq!(body["attention_id"], item.id);
        assert_eq!(body["sibling"], false);
        assert!(body.get("item").is_none());
        assert!(body.get("summary").is_none());
        let raw = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!raw.contains("SECRET-SAS"));
    }
}

#[cfg(test)]
mod boot_id_tests {
    use super::*;
    use futures_util::StreamExt;
    use tower::ServiceExt;

    async fn test_engine() -> (tempfile::TempDir, Arc<OrchestratorEngine>) {
        let tmp = tempfile::tempdir().unwrap();
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let engine = OrchestratorEngine::new(
            db,
            opensui_acp::ProviderRegistry::new(),
            tmp.path().join("worktrees"),
            opensui_vault::RedactionRegistry::new(),
            None,
        );
        (tmp, engine)
    }

    fn boot_id_of(resp: &Response) -> &str {
        resp.headers()
            .get(BOOT_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .expect("every response carries the boot id header")
    }

    #[tokio::test]
    async fn boot_id_is_stable_across_requests_within_one_process() {
        let (_tmp, engine) = test_engine().await;
        let router = build_router(engine);
        for _ in 0..2 {
            let resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/health")
                        .header("host", "localhost")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
        }
        let first = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/health")
                    .header("host", "localhost")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let second = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/health")
                    .header("host", "localhost")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(!boot_id_of(&first).is_empty());
        assert_eq!(boot_id_of(&first), boot_id_of(&second));
    }

    #[tokio::test]
    async fn boot_id_differs_across_process_instances() {
        let boot_of_fresh_instance = || async {
            let (_tmp, engine) = test_engine().await;
            let resp = build_router(engine)
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/health")
                        .header("host", "localhost")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            boot_id_of(&resp).to_string()
        };
        let id_a = boot_of_fresh_instance().await;
        let id_b = boot_of_fresh_instance().await;
        assert!(!id_a.is_empty());
        assert_ne!(
            id_a, id_b,
            "two daemon instances must never share a boot id"
        );
    }

    #[tokio::test]
    async fn boot_id_header_is_present_on_security_error_and_static_responses() {
        let (_tmp, engine) = test_engine().await;
        let token = engine.daemon_token().to_string();
        let router = build_router(engine);

        async fn stamped(
            router: Router,
            request: axum::http::Request<axum::body::Body>,
            label: &str,
        ) {
            let resp = router.oneshot(request).await.unwrap();
            assert!(
                !boot_id_of(&resp).is_empty(),
                "{label}: status {} must carry the boot id header",
                resp.status()
            );
        }

        let bare = |uri: &str| {
            axum::http::Request::builder()
                .uri(uri)
                .header("host", "localhost")
                .body(axum::body::Body::empty())
                .unwrap()
        };

        // 401: an authenticated API path with no credentials is rejected by security, yet stamped.
        stamped(
            router.clone(),
            bare("/api/agents"),
            "unauthorized api response",
        )
        .await;
        // 403: a forbidden Host header never reaches the router inner layers, yet is stamped.
        let forbidden_host = axum::http::Request::builder()
            .uri("/api/agents")
            .header("host", "evil.example.com")
            .body(axum::body::Body::empty())
            .unwrap();
        stamped(router.clone(), forbidden_host, "forbidden host response").await;
        // 403: a forbidden cross-site Origin on an API path.
        let forbidden_origin = axum::http::Request::builder()
            .uri("/api/agents")
            .header("host", "localhost")
            .header("origin", "https://evil.example.com")
            .body(axum::body::Body::empty())
            .unwrap();
        stamped(
            router.clone(),
            forbidden_origin,
            "forbidden origin response",
        )
        .await;
        // Unknown API 404: routed past security with a valid bearer token.
        let unknown_api = axum::http::Request::builder()
            .uri("/api/definitely-not-a-route")
            .header("host", "localhost")
            .header("authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        stamped(router.clone(), unknown_api, "unknown api 404").await;
        // Static/SPA fallback responses are stamped too.
        stamped(router.clone(), bare("/"), "static root response").await;
        // Tauri preflight: an OPTIONS from a Tauri origin is a security early return, yet stamped.
        let preflight = axum::http::Request::builder()
            .method("OPTIONS")
            .uri("/api/agents")
            .header("host", "localhost")
            .header("origin", "tauri://localhost")
            .body(axum::body::Body::empty())
            .unwrap();
        stamped(router.clone(), preflight, "tauri preflight response").await;
        // Idempotent replay: the replayed response is a security-layer early return, yet
        // stamped — and the second response must provably BE the replay, not a re-execution.
        let mut first_replayed_marker = false;
        let mut second_replayed_marker = false;
        for attempt in 0..2 {
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/api/forge/prs/pr_x/guide/regenerate")
                .header("host", "localhost")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .header("x-idempotency-key", "boot-stamp-probe")
                .body(axum::body::Body::from("{}"))
                .unwrap();
            let resp = router.clone().oneshot(req).await.unwrap();
            assert!(
                !boot_id_of(&resp).is_empty(),
                "idempotency attempt {attempt}: status {} must carry the boot id header",
                resp.status()
            );
            let marker = resp
                .headers()
                .get("x-idempotency-replayed")
                .and_then(|v| v.to_str().ok())
                == Some("true");
            if attempt == 0 {
                first_replayed_marker = marker;
            } else {
                second_replayed_marker = marker;
            }
        }
        assert!(
            !first_replayed_marker,
            "the first execution is never a replay"
        );
        assert!(
            second_replayed_marker,
            "the second response must be the cached replay, proving the handler ran exactly once"
        );
    }

    #[tokio::test]
    async fn websocket_hello_is_the_first_frame_and_carries_the_boot_id() {
        let (_tmp, engine) = test_engine().await;
        let token = engine.daemon_token().to_string();
        let router = build_router(engine);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        // The same router's HTTP responses and its websocket hello must agree on one boot id.
        let http_boot = reqwest::Client::new()
            .get(format!("http://{addr}/health"))
            .header("host", "localhost")
            .send()
            .await
            .unwrap();
        let http_boot = http_boot
            .headers()
            .get(BOOT_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();

        let url = format!("ws://{addr}/ws?token={token}");
        let request =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(&url)
                .unwrap();
        let (mut socket, _resp) = tokio_tungstenite::connect_async(request).await.unwrap();
        let first = socket.next().await.expect("hello frame arrives").unwrap();
        let text = first.into_text().unwrap();
        let event: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(event["type"], serde_json::json!("server_hello"));
        assert_eq!(event["boot_id"], serde_json::json!(http_boot));
    }

    #[tokio::test]
    async fn embedded_shutdown_stops_main_tailscale_ws_and_background_workers() {
        let (_tmp, engine) = test_engine().await;
        let token = engine.daemon_token().to_string();
        engine.start_background_workers();

        let secondary_loopback_available =
            tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 2], 0)))
                .await
                .is_ok();

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let mut options =
            ServeOptions::new(SocketAddr::from(([127, 0, 0, 1], 0)), Arc::clone(&engine));
        options.web_dist = None;
        if secondary_loopback_available {
            options.tailscale_mode = remote_access::TailscaleMode::Auto;
            options.tailscale_config = remote_access::TailscaleRuntimeConfig {
                probe: Arc::new(|| {
                    Box::pin(async {
                        remote_access::TailscaleProbeResult::Running(remote_access::TailscaleNode {
                            ipv4: Some(std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2))),
                            ipv6: None,
                            ips: vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2))],
                            dns_name: None,
                            short_name: None,
                        })
                    })
                }),
                peer_predicate: Arc::new(|_| true),
                reprobe_interval: Duration::from_secs(60),
            };
        } else {
            options.tailscale_mode = remote_access::TailscaleMode::Off;
        }
        options.shutdown_rx = Some(shutdown_rx);

        let serve_task = tokio::spawn(async move {
            serve_with_options_ready_callback(options, |ready| {
                let _ = ready_tx.send(ready.local_addr);
            })
            .await
        });

        let main_addr = tokio::time::timeout(Duration::from_secs(5), ready_rx)
            .await
            .expect("server did not report ready")
            .expect("ready channel dropped");
        let ts_addr = SocketAddr::from(([127, 0, 0, 2], main_addr.port()));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert!(client
            .get(format!("http://{main_addr}/health"))
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
        if secondary_loopback_available {
            assert!(client
                .get(format!("http://{ts_addr}/health"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success());
        }

        // Verify abrupt client WebSocket disconnects abort sender tasks and release subscribers.
        let url = format!("ws://{main_addr}/ws?token={token}");
        for _ in 0..4 {
            let req =
                tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(
                    &url,
                )
                .unwrap();
            let (mut ws_probe, _resp) = tokio_tungstenite::connect_async(req).await.unwrap();
            let _hello = ws_probe.next().await.expect("hello frame").unwrap();
            drop(ws_probe);
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while engine.ws_receiver_count() > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("abruptly closed WebSockets must abort their sender tasks and drop subscribers");

        // Hold an active WebSocket connection open across shutdown to prove WS drains cleanly.
        let req =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(&url)
                .unwrap();
        let (mut ws, _resp) = tokio_tungstenite::connect_async(req).await.unwrap();
        let _hello = ws.next().await.expect("hello frame").unwrap();

        shutdown_tx.send(true).unwrap();

        let res = tokio::time::timeout(Duration::from_secs(5), serve_task)
            .await
            .expect("embedded server did not shut down within 5s")
            .expect("serve task panicked");
        assert!(res.is_ok(), "expected clean shutdown Ok(()), got {res:?}");
        assert!(engine.is_shutting_down());
        assert!(
            tokio::net::TcpStream::connect(main_addr).await.is_err(),
            "main listener must stop accepting connections after shutdown"
        );
        if secondary_loopback_available {
            assert!(
                tokio::net::TcpStream::connect(ts_addr).await.is_err(),
                "Tailscale listener must stop accepting connections after shutdown"
            );
        }
    }

    #[tokio::test]
    async fn early_request_shutdown_latches_even_with_zero_subscribers() {
        let (_tmp, engine) = test_engine().await;
        engine.request_shutdown();
        assert!(engine.is_shutting_down());
        assert!(*engine.subscribe_shutdown().borrow());
    }

    #[tokio::test]
    async fn graceful_shutdown_waits_for_in_flight_request_and_errors_on_timeout() {
        let (_tmp1, engine1) = test_engine().await;
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let started_tx = Arc::new(std::sync::Mutex::new(Some(started_tx)));
        let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
        let slow_router = Router::new().route(
            "/slow",
            axum::routing::get({
                let started_tx = Arc::clone(&started_tx);
                let release_rx = Arc::clone(&release_rx);
                move || {
                    let started_tx = Arc::clone(&started_tx);
                    let release_rx = Arc::clone(&release_rx);
                    async move {
                        if let Some(tx) = started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = release_rx.lock().await.take() {
                            let _ = rx.await;
                        }
                        "drained"
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let serve_task = tokio::spawn(serve_router_until_shutdown(
            listener,
            slow_router,
            engine1,
            Some(shutdown_rx),
            None,
            Duration::from_secs(3),
        ));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let req_task = tokio::spawn(async move {
            client
                .get(format!("http://{addr}/slow"))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        });
        started_rx.await.unwrap();
        shutdown_tx.send(true).unwrap();
        tokio::time::sleep(Duration::from_millis(75)).await;
        assert!(
            !serve_task.is_finished(),
            "server must wait for in-flight request before finishing shutdown"
        );
        release_tx.send(()).unwrap();
        assert_eq!(req_task.await.unwrap(), "drained");
        let res = tokio::time::timeout(Duration::from_secs(3), serve_task)
            .await
            .unwrap()
            .unwrap();
        assert!(res.is_ok(), "in-flight request drained cleanly: {res:?}");

        // Second check: a request that exceeds the drain timeout must return TimedOut, not Ok(()).
        let (_tmp2, engine2) = test_engine().await;
        let (stuck_started_tx, stuck_started_rx) = tokio::sync::oneshot::channel();
        let stuck_started_tx = Arc::new(std::sync::Mutex::new(Some(stuck_started_tx)));
        let stuck_router = Router::new().route(
            "/stuck",
            axum::routing::get({
                let stuck_started_tx = Arc::clone(&stuck_started_tx);
                move || {
                    let stuck_started_tx = Arc::clone(&stuck_started_tx);
                    async move {
                        if let Some(tx) = stuck_started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        std::future::pending::<()>().await;
                        "never"
                    }
                }
            }),
        );
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let (shutdown_tx2, shutdown_rx2) = tokio::sync::watch::channel(false);
        let serve_task2 = tokio::spawn(serve_router_until_shutdown(
            listener2,
            stuck_router,
            engine2,
            Some(shutdown_rx2),
            None,
            Duration::from_millis(150),
        ));
        let client2 = reqwest::Client::builder().no_proxy().build().unwrap();
        let _stuck_req = tokio::spawn(async move {
            let _ = client2.get(format!("http://{addr2}/stuck")).send().await;
        });
        stuck_started_rx.await.unwrap();
        shutdown_tx2.send(true).unwrap();
        let err = tokio::time::timeout(Duration::from_secs(3), serve_task2)
            .await
            .unwrap()
            .unwrap()
            .expect_err("drain timeout must surface an error instead of returning Ok(())");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
