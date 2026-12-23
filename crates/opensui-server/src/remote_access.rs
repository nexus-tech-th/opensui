use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use axum::Router;
use opensui_protocol::{
    RemoteAccessStatus, SignInLink, SignInLinkKind, SignInLinksResponse, TailscaleAccess,
    TailscaleState,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

use crate::sign_in::SignInCodeStore;
use crate::AllowedHosts;

pub const TAILSCALE_REPROBE_INTERVAL: Duration = Duration::from_secs(30);
const TAILSCALE_COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const TAILSCALE_OUTPUT_CAP: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailscaleMode {
    Auto,
    Off,
}

impl TailscaleMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            _ => Err("tailscale mode must be auto or off".to_string()),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var("OPENSUI_TAILSCALE") {
            Ok(value) => Self::parse(value.trim()),
            Err(std::env::VarError::NotPresent) => Ok(Self::Auto),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err("OPENSUI_TAILSCALE must be valid UTF-8".to_string())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleNode {
    pub ips: Vec<IpAddr>,
    pub ipv4: Option<IpAddr>,
    pub ipv6: Option<IpAddr>,
    pub dns_name: Option<String>,
    pub short_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TailscaleProbeResult {
    NotInstalled,
    NotConnected { detail: String },
    Running(TailscaleNode),
}

pub type ProbeFuture = Pin<Box<dyn Future<Output = TailscaleProbeResult> + Send>>;
pub type ProbeFn = Arc<dyn Fn() -> ProbeFuture + Send + Sync>;
pub type PeerPredicate = Arc<dyn Fn(SocketAddr) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct AccessHandle {
    sign_in_codes: SignInCodeStore,
    /// Orders credential issuance against "sign out of all browsers". Redeeming a sign-in code
    /// (through to its session INSERT) and minting codes for a cookie session hold the read
    /// side; revoke-all holds the write side across its code clear and session UPDATE. A
    /// sign-in therefore either finishes before the revocation (and is revoked by it) or
    /// starts after it (and finds its code gone). Tokio's RwLock is fair, so a waiting
    /// revoke-all is not starved by a stream of new sign-ins.
    credential_gate: Arc<tokio::sync::RwLock<()>>,
    tailscale: Arc<RwLock<TailscaleAccess>>,
    tailscale_probe_seen: Arc<Mutex<bool>>,
    local_url: Option<String>,
}

impl AccessHandle {
    pub fn new(
        sign_in_codes: SignInCodeStore,
        local_url: Option<String>,
        tailscale: TailscaleAccess,
    ) -> Self {
        Self {
            sign_in_codes,
            credential_gate: Arc::new(tokio::sync::RwLock::new(())),
            tailscale: Arc::new(RwLock::new(tailscale)),
            tailscale_probe_seen: Arc::new(Mutex::new(false)),
            local_url,
        }
    }

    pub fn detached() -> Self {
        Self::new(
            SignInCodeStore::new(),
            None,
            TailscaleAccess {
                state: TailscaleState::Off,
                url: None,
                ipv4: None,
                ipv6: None,
                dns_name: None,
                detail: None,
            },
        )
    }

    pub fn local_url(&self) -> String {
        self.local_url
            .clone()
            .unwrap_or_else(|| "http://127.0.0.1:4310".to_string())
    }

    pub fn remote_access_status(&self) -> RemoteAccessStatus {
        RemoteAccessStatus {
            local_url: self.local_url(),
            tailscale: self
                .tailscale
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        }
    }

    pub fn set_tailscale(&self, next: TailscaleAccess) {
        let first_probe = {
            let mut seen = self
                .tailscale_probe_seen
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let first = !*seen;
            *seen = true;
            first
        };
        let mut guard = self
            .tailscale
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if first_probe {
            match (&next.state, &next.url) {
                (TailscaleState::Ready, Some(url)) => {
                    tracing::info!("Tailscale access: ready ({url})")
                }
                (state, _) => tracing::info!(
                    state = tailscale_state_label(*state),
                    "Tailscale access initial probe result"
                ),
            }
        } else if *guard != next {
            tracing::info!(old_state = ?guard.state, new_state = ?next.state, "Tailscale access state changed");
        }
        *guard = next;
    }

    pub fn sign_in_codes(&self) -> &SignInCodeStore {
        &self.sign_in_codes
    }

    /// See the `credential_gate` field: read side for issuing, write side for revoke-all.
    pub fn credential_gate(&self) -> &tokio::sync::RwLock<()> {
        &self.credential_gate
    }

    #[doc(hidden)]
    pub fn expire_sign_in_codes_for_test(&self) {
        self.sign_in_codes.expire_all_for_test();
    }

    pub fn mint_sign_in_links(&self) -> SignInLinksResponse {
        self.mint_sign_in_links_with_host(None)
    }

    pub(crate) fn mint_sign_in_links_with_host(
        &self,
        host_header: Option<&str>,
    ) -> SignInLinksResponse {
        let remote_access = self.remote_access_status();
        let mut destinations = Vec::new();
        if remote_access.tailscale.state == TailscaleState::Ready {
            if let Some(url) = remote_access.tailscale.url.clone() {
                destinations.push((SignInLinkKind::Tailscale, url));
            }
        }
        let local_base = self
            .local_url
            .clone()
            .or_else(|| host_header.map(|host| format!("http://{host}")))
            .unwrap_or_else(|| "http://127.0.0.1:4310".to_string());
        destinations.push((SignInLinkKind::Local, local_base));

        let kinds = destinations
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>();
        let minted = self.sign_in_codes.mint_batch(&kinds);
        let expires_at = minted
            .first()
            .map(|mint| mint.expires_at)
            .unwrap_or_else(chrono::Utc::now);
        let links = destinations
            .into_iter()
            .zip(minted)
            .map(|((kind, base), mint)| SignInLink {
                kind,
                url: format!("{}/#signin={}", base.trim_end_matches('/'), mint.code),
            })
            .collect();
        SignInLinksResponse {
            expires_at,
            ttl_seconds: self.sign_in_codes.ttl().as_secs() as u32,
            links,
            remote_access,
        }
    }
}

pub fn local_url_for_addr(addr: SocketAddr) -> String {
    let ip = match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => "127.0.0.1".to_string(),
        IpAddr::V6(v6) if v6.is_unspecified() => "[::1]".to_string(),
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    };
    format!("http://{}:{}", ip, addr.port())
}

pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            octets[0] == 100 && (64..=127).contains(&octets[1])
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0
        }
    }
}

pub fn is_tailscale_peer(peer: SocketAddr) -> bool {
    is_tailscale_ip(peer.ip())
}

pub struct PeerFilteringTcpListener {
    listener: TcpListener,
    predicate: PeerPredicate,
}

impl PeerFilteringTcpListener {
    pub fn new(listener: TcpListener, predicate: PeerPredicate) -> Self {
        Self {
            listener,
            predicate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailscalePeerAddr(pub SocketAddr);

impl Connected<IncomingStream<'_, PeerFilteringTcpListener>> for TailscalePeerAddr {
    fn connect_info(stream: IncomingStream<'_, PeerFilteringTcpListener>) -> Self {
        *stream.remote_addr()
    }
}

impl Listener for PeerFilteringTcpListener {
    type Io = TcpStream;
    type Addr = TailscalePeerAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.listener.accept().await {
                Ok((stream, peer)) => {
                    if (self.predicate)(peer) {
                        return (stream, TailscalePeerAddr(peer));
                    }
                    drop(stream);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Tailscale listener accept failed");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.listener.local_addr().map(TailscalePeerAddr)
    }
}

#[derive(Clone)]
pub struct TailscaleRuntimeConfig {
    pub probe: ProbeFn,
    pub peer_predicate: PeerPredicate,
    pub reprobe_interval: Duration,
}

impl Default for TailscaleRuntimeConfig {
    fn default() -> Self {
        Self {
            probe: cli_probe_fn(),
            peer_predicate: Arc::new(is_tailscale_peer),
            reprobe_interval: TAILSCALE_REPROBE_INTERVAL,
        }
    }
}

pub struct TailscaleListenerManager {
    config: TailscaleRuntimeConfig,
    router: Router,
    access: AccessHandle,
    allowed_hosts: AllowedHosts,
    main_bind: SocketAddr,
    bound_ips: Mutex<HashMap<IpAddr, ()>>,
    ipv6_wildcard_covers_v4: AtomicBool,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    listener_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

async fn wait_for_shutdown_signal_rx(rx: &mut tokio::sync::watch::Receiver<bool>) {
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

impl TailscaleListenerManager {
    pub fn new(
        config: TailscaleRuntimeConfig,
        router: Router,
        access: AccessHandle,
        allowed_hosts: AllowedHosts,
        main_bind: SocketAddr,
    ) -> Arc<Self> {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        Self::new_with_shutdown(config, router, access, allowed_hosts, main_bind, rx)
    }

    pub fn new_with_shutdown(
        config: TailscaleRuntimeConfig,
        router: Router,
        access: AccessHandle,
        allowed_hosts: AllowedHosts,
        main_bind: SocketAddr,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            router,
            access,
            allowed_hosts,
            main_bind,
            bound_ips: Mutex::new(HashMap::new()),
            ipv6_wildcard_covers_v4: AtomicBool::new(ipv6_wildcard_is_dual_stack()),
            shutdown_rx,
            listener_tasks: Mutex::new(Vec::new()),
        })
    }

    /// Override whether an `[::]` main listener also accepts IPv4, using the real
    /// socket's `IPV6_V6ONLY` state. Compile-time platform defaults are only a
    /// fallback; a host sysctl can make them wrong.
    pub fn set_ipv6_wildcard_coverage(&self, covers_v4: bool) {
        self.ipv6_wildcard_covers_v4
            .store(covers_v4, AtomicOrdering::Relaxed);
    }

    pub async fn probe_once(self: &Arc<Self>) {
        match (self.config.probe)().await {
            TailscaleProbeResult::NotInstalled => self.access.set_tailscale(empty_tailscale(
                TailscaleState::NotInstalled,
                Some("tailscale binary was not found".to_string()),
            )),
            TailscaleProbeResult::NotConnected { detail } => self
                .access
                .set_tailscale(empty_tailscale(TailscaleState::NotConnected, Some(detail))),
            TailscaleProbeResult::Running(node) => self.reconcile_running(node).await,
        }
    }

    pub async fn run(self: Arc<Self>) {
        let mut shutdown = self.shutdown_rx.clone();
        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                biased;
                _ = wait_for_shutdown_signal_rx(&mut shutdown) => break,
                _ = tokio::time::sleep(self.config.reprobe_interval) => {}
            }
            if *shutdown.borrow() {
                break;
            }
            self.probe_once().await;
        }
    }

    pub async fn drain_listeners(&self, timeout: Duration) -> Result<(), std::io::Error> {
        let handles = self
            .listener_tasks
            .lock()
            .expect("tailscale listener tasks lock")
            .drain(..)
            .collect::<Vec<_>>();
        if handles.is_empty() {
            return Ok(());
        }
        let abort_handles: Vec<_> = handles.iter().map(|h| h.abort_handle()).collect();
        match tokio::time::timeout(timeout, async {
            for handle in handles {
                let _ = handle.await;
            }
        })
        .await
        {
            Ok(()) => Ok(()),
            Err(_) => {
                for abort in abort_handles {
                    abort.abort();
                }
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Tailscale listeners did not finish draining before shutdown timeout",
                ))
            }
        }
    }

    async fn reconcile_running(self: &Arc<Self>, node: TailscaleNode) {
        if *self.shutdown_rx.borrow() {
            return;
        }
        let port = self.main_bind.port();
        self.add_allowlist_entries(&node, port);

        let mut successful_ips = Vec::new();
        let mut errors = Vec::new();
        for ip in &node.ips {
            if *self.shutdown_rx.borrow() {
                break;
            }
            if self.main_covers(*ip)
                || self
                    .bound_ips
                    .lock()
                    .expect("tailscale listener lock")
                    .contains_key(ip)
            {
                successful_ips.push(*ip);
                continue;
            }
            let bind_addr = SocketAddr::new(*ip, port);
            match TcpListener::bind(bind_addr).await {
                Ok(listener) => {
                    let filtered = PeerFilteringTcpListener::new(
                        listener,
                        Arc::clone(&self.config.peer_predicate),
                    );
                    let service = self
                        .router
                        .clone()
                        .into_make_service_with_connect_info::<TailscalePeerAddr>();
                    let ip = *ip;
                    let mut listener_shutdown = self.shutdown_rx.clone();
                    let handle = tokio::spawn(async move {
                        let serve =
                            axum::serve(filtered, service).with_graceful_shutdown(async move {
                                wait_for_shutdown_signal_rx(&mut listener_shutdown).await;
                            });
                        if let Err(err) = serve.await {
                            tracing::warn!(%ip, error = %err, "Tailscale listener stopped");
                        }
                    });
                    self.listener_tasks
                        .lock()
                        .expect("tailscale listener tasks lock")
                        .push(handle);
                    self.bound_ips
                        .lock()
                        .expect("tailscale listener lock")
                        .insert(ip, ());
                    successful_ips.push(ip);
                }
                Err(err) => {
                    errors.push(format!("{bind_addr}: {err}"));
                }
            }
        }

        if successful_ips.is_empty() {
            let detail = errors
                .first()
                .cloned()
                .unwrap_or_else(|| "no Tailscale listener could be bound".to_string());
            self.access.set_tailscale(TailscaleAccess {
                state: TailscaleState::Error,
                url: None,
                ipv4: node.ipv4.map(|ip| ip.to_string()),
                ipv6: node.ipv6.map(|ip| ip.to_string()),
                dns_name: node.dns_name,
                detail: Some(detail),
            });
            return;
        }

        for error in &errors {
            tracing::warn!(detail = %error, "a Tailscale IP listener could not be bound");
        }
        let preferred = node
            .ipv4
            .filter(|ip| successful_ips.contains(ip))
            .or_else(|| node.ipv6.filter(|ip| successful_ips.contains(ip)))
            .or_else(|| successful_ips.first().copied());
        let url = preferred.map(|ip| match ip {
            IpAddr::V4(v4) => format!("http://{}:{}", v4, port),
            IpAddr::V6(v6) => format!("http://[{}]:{}", v6, port),
        });
        self.access.set_tailscale(TailscaleAccess {
            state: TailscaleState::Ready,
            url,
            ipv4: node.ipv4.map(|ip| ip.to_string()),
            ipv6: node.ipv6.map(|ip| ip.to_string()),
            dns_name: node.dns_name,
            detail: None,
        });
    }

    fn main_covers(&self, ip: IpAddr) -> bool {
        let main = self.main_bind.ip();
        if main == ip {
            return true;
        }
        match main {
            IpAddr::V4(v4) => v4.is_unspecified() && ip.is_ipv4(),
            IpAddr::V6(v6) => {
                v6.is_unspecified()
                    && (ip.is_ipv6() || self.ipv6_wildcard_covers_v4.load(AtomicOrdering::Relaxed))
            }
        }
    }

    fn add_allowlist_entries(&self, node: &TailscaleNode, port: u16) {
        let mut entries = Vec::new();
        for ip in &node.ips {
            match ip {
                IpAddr::V4(v4) => entries.push(format!("{v4}:{port}")),
                IpAddr::V6(v6) => entries.push(format!("[{v6}]:{port}")),
            }
        }
        if let Some(dns) = &node.dns_name {
            entries.push(format!("{dns}:{port}"));
            entries.push(dns.clone());
        }
        if let Some(short) = &node.short_name {
            entries.push(format!("{short}:{port}"));
        }
        if let Err(err) = self.allowed_hosts.insert_entries(entries) {
            tracing::warn!(error = %err, "automatic Tailscale host allowlist entry was invalid");
        }
    }
}

fn tailscale_state_label(state: TailscaleState) -> &'static str {
    match state {
        TailscaleState::Ready => "ready",
        TailscaleState::Off => "off",
        TailscaleState::NotInstalled => "not_installed",
        TailscaleState::NotConnected => "not_connected",
        TailscaleState::Error => "error",
    }
}

fn ipv6_wildcard_is_dual_stack() -> bool {
    // Rust/OS defaults leave IPV6_V6ONLY disabled for `[::]` listeners on Linux and
    // macOS, so those sockets accept IPv4-mapped IPv6 peers as well as IPv6 peers.
    cfg!(any(target_os = "linux", target_os = "macos"))
}

/// Read the real socket state: on Linux `net.ipv6.bindv6only` and on macOS the
/// IPv6-only default can make a `[::]` listener IPv4-unreachable even though
/// the platform usually dual-stacks. Ask the bound socket instead of guessing.
#[cfg(unix)]
pub fn ipv6_listener_is_v6only(listener: &tokio::net::TcpListener) -> Option<bool> {
    use std::os::unix::io::AsRawFd;
    let fd = listener.as_raw_fd();
    let mut value: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::IPPROTO_IPV6,
            libc::IPV6_V6ONLY,
            (&mut value as *mut libc::c_int).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc == 0 {
        Some(value != 0)
    } else {
        None
    }
}

fn empty_tailscale(state: TailscaleState, detail: Option<String>) -> TailscaleAccess {
    TailscaleAccess {
        state,
        url: None,
        ipv4: None,
        ipv6: None,
        dns_name: None,
        detail,
    }
}

pub fn initial_tailscale_access(mode: TailscaleMode) -> TailscaleAccess {
    match mode {
        TailscaleMode::Off => empty_tailscale(TailscaleState::Off, None),
        TailscaleMode::Auto => empty_tailscale(
            TailscaleState::NotConnected,
            Some("Tailscale status has not been probed yet".to_string()),
        ),
    }
}

pub fn cli_probe_fn() -> ProbeFn {
    Arc::new(|| Box::pin(probe_tailscale_cli()))
}

pub async fn probe_tailscale_cli() -> TailscaleProbeResult {
    let Some(binary) = find_tailscale_binary() else {
        return TailscaleProbeResult::NotInstalled;
    };
    let first = run_tailscale_command(&binary, &["status", "--json", "--peers=false"]).await;
    let output = match first {
        Ok(output) if output.status.success() => output,
        Ok(output) if output.looks_like_unknown_peers_flag() => {
            match run_tailscale_command(&binary, &["status", "--json"]).await {
                Ok(retry) => retry,
                Err(err) => return TailscaleProbeResult::NotConnected { detail: err },
            }
        }
        Ok(output) => {
            return TailscaleProbeResult::NotConnected {
                detail: output.detail(),
            }
        }
        Err(err) => return TailscaleProbeResult::NotConnected { detail: err },
    };
    if !output.status.success() {
        return TailscaleProbeResult::NotConnected {
            detail: output.detail(),
        };
    }
    match parse_tailscale_status(&output.stdout) {
        Ok(ParsedTailscaleStatus {
            backend_state,
            node,
        }) if backend_state == "Running" => match node {
            Some(node) if !node.ips.is_empty() => TailscaleProbeResult::Running(node),
            _ => TailscaleProbeResult::NotConnected {
                detail: "Running but no usable Tailscale IP was reported".to_string(),
            },
        },
        Ok(parsed) => TailscaleProbeResult::NotConnected {
            detail: parsed.backend_state,
        },
        Err(err) => TailscaleProbeResult::NotConnected { detail: err },
    }
}

pub struct ParsedTailscaleStatus {
    pub backend_state: String,
    pub node: Option<TailscaleNode>,
}

pub fn parse_tailscale_status(bytes: &[u8]) -> Result<ParsedTailscaleStatus, String> {
    #[derive(serde::Deserialize)]
    struct StatusJson {
        #[serde(rename = "BackendState")]
        backend_state: Option<String>,
        #[serde(rename = "Self")]
        self_node: Option<SelfJson>,
        #[serde(rename = "TailscaleIPs")]
        top_ips: Option<Vec<String>>,
    }
    #[derive(serde::Deserialize)]
    struct SelfJson {
        #[serde(rename = "TailscaleIPs")]
        ips: Option<Vec<String>>,
        #[serde(rename = "DNSName")]
        dns_name: Option<String>,
    }

    let parsed: StatusJson = serde_json::from_slice(bytes)
        .map_err(|_| "tailscale status output was not valid JSON".to_string())?;
    let backend_state = parsed.backend_state.unwrap_or_default();
    if backend_state.is_empty() {
        return Err("tailscale status output did not include BackendState".to_string());
    }
    let raw_ips = parsed
        .self_node
        .as_ref()
        .and_then(|self_node| self_node.ips.clone())
        .or(parsed.top_ips)
        .unwrap_or_default();
    let mut ips = Vec::new();
    for raw in raw_ips {
        if let Ok(ip) = raw.parse::<IpAddr>() {
            if is_tailscale_ip(ip) && !ips.contains(&ip) {
                ips.push(ip);
            }
        }
    }
    let ipv4 = ips.iter().copied().find(|ip| ip.is_ipv4());
    let ipv6 = ips.iter().copied().find(|ip| ip.is_ipv6());
    let dns_name = parsed
        .self_node
        .and_then(|self_node| self_node.dns_name)
        .map(|dns| dns.trim_end_matches('.').to_string())
        .filter(|dns| !dns.is_empty());
    let short_name = dns_name
        .as_deref()
        .and_then(|dns| dns.split('.').next())
        .filter(|label| !label.is_empty())
        .map(str::to_string);
    Ok(ParsedTailscaleStatus {
        backend_state,
        node: Some(TailscaleNode {
            ips,
            ipv4,
            ipv6,
            dns_name,
            short_name,
        }),
    })
}

pub fn find_tailscale_binary() -> Option<PathBuf> {
    if let Some(path) = explicit_tailscale_binary() {
        return Some(path);
    }
    if let Some(path) = binary_on_path("tailscale") {
        return Some(path);
    }
    platform_tailscale_fallbacks()
        .into_iter()
        .find(|candidate| is_executable_file(candidate))
}

fn explicit_tailscale_binary() -> Option<PathBuf> {
    let explicit = std::env::var_os("OPENSUI_TAILSCALE_BIN")?;
    if explicit.is_empty() {
        return None;
    }
    let path = PathBuf::from(explicit);
    if path.is_absolute() {
        Some(path)
    } else {
        tracing::warn!(
            value = %path.display(),
            "ignoring relative OPENSUI_TAILSCALE_BIN; an absolute path is required"
        );
        None
    }
}

fn binary_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        // Empty, `.`, and relative PATH entries are resolved against the process's
        // current working directory by platform exec logic. Never execute through
        // those entries: the probe must use a stable absolute executable path.
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(name);
        let exact_candidate_is_executable_name =
            !cfg!(windows) || Path::new(name).extension().is_some();
        if exact_candidate_is_executable_name
            && candidate.is_absolute()
            && is_executable_file(&candidate)
        {
            return Some(exact_disk_path_casing(&candidate));
        }
        #[cfg(windows)]
        {
            let path_exts =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in path_exts.split(';').filter(|ext| !ext.trim().is_empty()) {
                let ext = ext.trim_start_matches('.');
                let exe = dir.join(format!("{name}.{ext}"));
                if exe.is_absolute() && is_executable_file(&exe) {
                    return Some(exact_disk_path_casing(&exe));
                }
            }
        }
    }
    None
}

fn exact_disk_path_casing(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
            let target = file_name.to_string_lossy();
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let disk_name = entry.file_name();
                    if disk_name.to_string_lossy().eq_ignore_ascii_case(&target) {
                        return parent.join(disk_name);
                    }
                }
            }
        }
    }
    path.to_path_buf()
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn platform_tailscale_fallbacks() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        vec![
            PathBuf::from("/usr/bin/tailscale"),
            PathBuf::from("/usr/local/bin/tailscale"),
            PathBuf::from("/snap/bin/tailscale"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/usr/local/bin/tailscale"),
            PathBuf::from("/opt/homebrew/bin/tailscale"),
            PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
        ]
    } else if cfg!(windows) {
        let root = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        vec![root.join(r"Tailscale\tailscale.exe")]
    } else {
        vec![]
    }
}

struct TailscaleCommandOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl TailscaleCommandOutput {
    fn detail(&self) -> String {
        let stderr = String::from_utf8_lossy(&self.stderr);
        let stdout = String::from_utf8_lossy(&self.stdout);
        let text = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        let first = text
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        let detail = if first.is_empty() {
            format!("tailscale status exited with {}", self.status)
        } else {
            first.trim().chars().take(180).collect()
        };
        detail
    }

    fn looks_like_unknown_peers_flag(&self) -> bool {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&self.stderr),
            String::from_utf8_lossy(&self.stdout)
        )
        .to_ascii_lowercase();
        combined.contains("unknown flag")
            || combined.contains("flag provided but not defined")
            || combined.contains("unrecognized option")
            || combined.contains("unknown shorthand")
    }
}

async fn run_tailscale_command(
    binary: &Path,
    args: &[&str],
) -> Result<TailscaleCommandOutput, String> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env_clear()
        .env("LANG", "C");
    #[cfg(unix)]
    command.process_group(0);
    for key in ["PATH", "HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    for key in [
        "USERPROFILE",
        "SystemRoot",
        "ComSpec",
        "COMSPEC",
        "PATHEXT",
        "ProgramData",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("could not run {}: {err}", binary.display()))?;
    #[cfg(unix)]
    let process_group = child.id().map(|pid| pid as i32);
    let stdout = child.stdout.take().expect("stdout pipe");
    let stderr = child.stderr.take().expect("stderr pipe");
    let stdout_task = AbortOnDrop::new(tokio::spawn(read_capped(stdout)));
    let stderr_task = AbortOnDrop::new(tokio::spawn(read_capped(stderr)));
    #[cfg(unix)]
    let mut process_group_guard = ProcessGroupKillOnDrop::new(process_group);

    // This timeout owns the entire asynchronous operation: process wait plus both
    // pipe readers. Dropping it aborts the reader guards; the process-group kill
    // additionally prevents grandchildren inherited through the pipes from keeping
    // this attempt alive after the direct tailscale process exits.
    let operation = async move {
        let status = child
            .wait()
            .await
            .map_err(|err| format!("could not wait for tailscale: {err}"))?;
        let stdout = stdout_task
            .await
            .map_err(|_| "could not read tailscale stdout".to_string())?
            .map_err(|err| format!("could not read tailscale stdout: {err}"))?;
        let stderr = stderr_task
            .await
            .map_err(|_| "could not read tailscale stderr".to_string())?
            .map_err(|err| format!("could not read tailscale stderr: {err}"))?;
        #[cfg(unix)]
        process_group_guard.disarm();
        Ok(TailscaleCommandOutput {
            status,
            stdout,
            stderr,
        })
    };
    match tokio::time::timeout(TAILSCALE_COMMAND_TIMEOUT, operation).await {
        Ok(result) => result,
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = process_group {
                // SAFETY: the child was spawned in its own process group with
                // process_group(0). If exec/setup failed before the group existed,
                // kill simply returns an error which is deliberately ignored.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            Err("tailscale status timed out after 3 seconds".to_string())
        }
    }
}

#[cfg(unix)]
struct ProcessGroupKillOnDrop {
    pid: Option<i32>,
}

#[cfg(unix)]
impl ProcessGroupKillOnDrop {
    fn new(pid: Option<i32>) -> Self {
        Self { pid }
    }

    fn disarm(&mut self) {
        self.pid = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupKillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            // SAFETY: the child was spawned in its own process group. This guard is
            // dropped either after a timeout/cancellation (when descendants must not
            // survive) or not at all after disarmament on orderly output collection.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> AbortOnDrop<T> {
    fn new(handle: tokio::task::JoinHandle<T>) -> Self {
        Self(handle)
    }
}

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        // SAFETY: the wrapper never moves the join handle after pinning.
        unsafe { Pin::new_unchecked(&mut self.get_unchecked_mut().0) }.poll(cx)
    }
}

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn read_capped<R>(reader: R) -> std::io::Result<Vec<u8>>
where
    R: AsyncRead + Unpin,
{
    let mut limited = reader.take((TAILSCALE_OUTPUT_CAP + 1) as u64);
    let mut out = Vec::new();
    limited.read_to_end(&mut out).await?;
    out.truncate(TAILSCALE_OUTPUT_CAP);
    Ok(out)
}

#[allow(dead_code)]
fn unused_type_markers(_: Ipv4Addr, _: Ipv6Addr) {}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn parse_one(input: &str) -> ParsedTailscaleStatus {
        parse_tailscale_status(input.as_bytes()).unwrap()
    }

    #[test]
    fn parses_running_ipv4_ipv6_and_trailing_dns_dot() {
        let parsed = parse_one(
            r#"{
            "BackendState":"Running",
            "Self":{"TailscaleIPs":["100.80.42.103","fd7a:115c:a1e0::733b:2a68","8.8.8.8"],"DNSName":"quasarws.tailc0687c.ts.net."}
        }"#,
        );
        assert_eq!(parsed.backend_state, "Running");
        let node = parsed.node.unwrap();
        assert_eq!(node.ipv4.unwrap().to_string(), "100.80.42.103");
        assert_eq!(node.ipv6.unwrap().to_string(), "fd7a:115c:a1e0::733b:2a68");
        assert_eq!(node.dns_name.as_deref(), Some("quasarws.tailc0687c.ts.net"));
        assert_eq!(node.short_name.as_deref(), Some("quasarws"));
        assert_eq!(node.ips.len(), 2);
    }

    #[test]
    fn parses_needslogin_stopped_missing_self_and_garbage() {
        assert_eq!(
            parse_one(r#"{"BackendState":"NeedsLogin"}"#).backend_state,
            "NeedsLogin"
        );
        assert_eq!(
            parse_one(r#"{"BackendState":"Stopped"}"#).backend_state,
            "Stopped"
        );
        assert!(parse_one(r#"{"BackendState":"Running"}"#)
            .node
            .unwrap()
            .ips
            .is_empty());
        assert!(parse_tailscale_status(b"garbage").is_err());
    }

    #[test]
    fn tailscale_range_edges_are_exact() {
        for (raw, expected) in [
            ("100.63.255.255", false),
            ("100.64.0.0", true),
            ("100.127.255.255", true),
            ("100.128.0.0", false),
            ("fd79:115c:a1e0::", false),
            ("fd7a:115c:a1e0::", true),
            ("fd7a:115c:a1e0:ffff::", true),
            ("fd7a:115c:a1e1::", false),
        ] {
            assert_eq!(is_tailscale_ip(raw.parse().unwrap()), expected, "{raw}");
        }
    }

    #[test]
    fn local_url_formats_loopback_wildcards_and_ipv6() {
        assert_eq!(
            local_url_for_addr("0.0.0.0:4310".parse().unwrap()),
            "http://127.0.0.1:4310"
        );
        assert_eq!(
            local_url_for_addr("[::]:4310".parse().unwrap()),
            "http://[::1]:4310"
        );
        assert_eq!(
            local_url_for_addr("[fd7a:115c:a1e0::1]:4310".parse().unwrap()),
            "http://[fd7a:115c:a1e0::1]:4310"
        );
    }

    #[test]
    fn env_tailscale_binary_is_used_first() {
        let _guard = ENV_LOCK.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("tailscale-stub");
        std::fs::write(
            &stub,
            "#!/bin/sh\nprintf '{\"BackendState\":\"NeedsLogin\"}'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("OPENSUI_TAILSCALE_BIN", &stub);
        assert_eq!(find_tailscale_binary(), Some(stub.clone()));
        std::env::remove_var("OPENSUI_TAILSCALE_BIN");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn command_timeout_kills_a_sleeping_stub() {
        let _guard = ENV_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("tailscale-sleep");
        std::fs::write(&stub, "#!/bin/sh\nsleep 10\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::env::set_var("OPENSUI_TAILSCALE_BIN", &stub);
        let started = std::time::Instant::now();
        let result = probe_tailscale_cli().await;
        std::env::remove_var("OPENSUI_TAILSCALE_BIN");
        assert!(matches!(result, TailscaleProbeResult::NotConnected { .. }));
        assert!(started.elapsed() < Duration::from_secs(6));
    }

    #[tokio::test]
    async fn peer_filtering_listener_drops_refused_peers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let allowed = Arc::new(AtomicUsize::new(0));
        let allowed_clone = Arc::clone(&allowed);
        let predicate: PeerPredicate = Arc::new(move |peer| {
            allowed_clone.fetch_add(1, Ordering::SeqCst);
            peer.ip().is_loopback()
        });
        let mut filtered = PeerFilteringTcpListener::new(listener, predicate);
        let connect =
            tokio::spawn(async move { tokio::net::TcpStream::connect(addr).await.unwrap() });
        let (_stream, peer) = filtered.accept().await;
        assert!(peer.0.ip().is_loopback());
        connect.await.unwrap();
        assert_eq!(allowed.load(Ordering::SeqCst), 1);
    }

    fn injected_node(ip: IpAddr) -> TailscaleNode {
        TailscaleNode {
            ips: vec![ip],
            ipv4: ip.is_ipv4().then_some(ip),
            ipv6: ip.is_ipv6().then_some(ip),
            dns_name: Some("quasarws.tailc0687c.ts.net".to_string()),
            short_name: Some("quasarws".to_string()),
        }
    }

    fn injected_probe(node: TailscaleNode) -> ProbeFn {
        Arc::new(move || {
            let node = node.clone();
            Box::pin(async move { TailscaleProbeResult::Running(node) })
        })
    }

    fn test_router() -> Router {
        use axum::routing::get;
        Router::new().route("/health", get(|| async { "ok" }))
    }

    #[tokio::test]
    async fn allowlist_entries_are_refused_before_detection_and_accepted_after() {
        let probe_ip: IpAddr = "127.0.0.2".parse().unwrap();
        let main = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let main_addr = main.local_addr().unwrap();
        drop(main);
        let node = injected_node(probe_ip);
        let access = AccessHandle::detached();
        let hosts = crate::AllowedHosts::default();
        let host_header = format!("{probe_ip}:{}", main_addr.port());
        assert!(!crate::valid_host_header(Some(&host_header), &hosts));
        let manager = TailscaleListenerManager::new(
            TailscaleRuntimeConfig {
                probe: injected_probe(node),
                peer_predicate: Arc::new(|_| false),
                reprobe_interval: Duration::from_secs(3600),
            },
            test_router(),
            access,
            hosts.clone(),
            main_addr,
        );
        manager.probe_once().await;
        assert!(crate::valid_host_header(Some(&host_header), &hosts));
        assert!(crate::valid_host_header(
            Some(&format!("quasarws.tailc0687c.ts.net:{}", main_addr.port())),
            &hosts
        ));
        assert!(crate::valid_host_header(
            Some(&format!("quasarws:{}", main_addr.port())),
            &hosts
        ));
    }

    #[tokio::test]
    async fn main_bind_covering_an_ip_skips_a_second_listener_bind() {
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let main = TcpListener::bind(SocketAddr::new(ip, 0)).await.unwrap();
        let main_addr = main.local_addr().unwrap();
        let manager = TailscaleListenerManager::new(
            TailscaleRuntimeConfig {
                probe: injected_probe(injected_node(ip)),
                peer_predicate: Arc::new(|_| true),
                reprobe_interval: Duration::from_secs(3600),
            },
            test_router(),
            AccessHandle::detached(),
            crate::AllowedHosts::default(),
            main_addr,
        );
        manager.probe_once().await;
        assert!(manager
            .bound_ips
            .lock()
            .expect("tailscale listener lock")
            .is_empty());
        assert_eq!(
            manager.access.remote_access_status().tailscale.state,
            TailscaleState::Ready
        );
        drop(main);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn injected_loopback_tailscale_listener_serves_router_and_drops_refused_peer() {
        let probe_ip: IpAddr = "127.0.0.2".parse().unwrap();
        let main = match TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(_) => return,
        };
        let main_addr = main.local_addr().unwrap();
        if TcpListener::bind(SocketAddr::new(probe_ip, 0))
            .await
            .is_err()
        {
            return; // some Linux environments only wire 127.0.0.1/32
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        let predicate: PeerPredicate = Arc::new(move |_| {
            // First accepted HTTP connection is dropped; later ones are served.
            calls_clone.fetch_add(1, Ordering::SeqCst) > 0
        });
        let manager = TailscaleListenerManager::new(
            TailscaleRuntimeConfig {
                probe: injected_probe(injected_node(probe_ip)),
                peer_predicate: predicate,
                reprobe_interval: Duration::from_secs(3600),
            },
            test_router(),
            AccessHandle::detached(),
            crate::AllowedHosts::default(),
            main_addr,
        );
        manager.probe_once().await;
        assert_eq!(
            manager.access.remote_access_status().tailscale.state,
            TailscaleState::Ready
        );
        let url = format!("http://{}:{}/health", probe_ip, main_addr.port());
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        assert!(client.get(&url).send().await.is_err());
        let response = client.get(&url).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "ok");
        drop(main);
    }

    fn write_executable(path: &Path, contents: &str) {
        std::fs::write(path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn path_lookup_ignores_relative_empty_and_dot_entries() {
        let _guard = ENV_LOCK.blocking_lock();
        let original = std::env::var_os("PATH");
        let dir = tempfile::tempdir().unwrap();
        let executable_name = if cfg!(windows) {
            "tailscale-test-binary.exe"
        } else {
            "tailscale-test-binary"
        };
        let executable = dir.path().join(executable_name);
        let contents = if cfg!(windows) {
            "@echo off\r\nexit /b 0\r\n"
        } else {
            "#!/bin/sh\nexit 0\n"
        };
        write_executable(&executable, contents);

        std::env::set_var("PATH", dir.path());
        assert_eq!(
            binary_on_path("tailscale-test-binary"),
            Some(executable.clone())
        );
        assert!(binary_on_path("tailscale-test-binary")
            .unwrap()
            .is_absolute());

        let separator = if cfg!(windows) { ";" } else { ":" };
        let missing_absolute = if cfg!(windows) {
            r"C:\opensui-missing"
        } else {
            "/x"
        };
        for value in [
            ".".to_string(),
            format!("{separator}{missing_absolute}"),
            "relative/dir".to_string(),
        ] {
            std::env::set_var("PATH", &value);
            assert_eq!(
                binary_on_path("tailscale-test-binary"),
                None,
                "PATH={value}"
            );
        }

        std::env::set_var("PATH", format!("{separator}{}", dir.path().display()));
        assert_eq!(binary_on_path("tailscale-test-binary"), Some(executable));
        match original {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
    }

    #[test]
    fn explicit_tailscale_binary_requires_an_absolute_path() {
        let _guard = ENV_LOCK.blocking_lock();
        let original = std::env::var_os("OPENSUI_TAILSCALE_BIN");
        std::env::set_var("OPENSUI_TAILSCALE_BIN", "relative/tailscale");
        assert_eq!(explicit_tailscale_binary(), None);
        match original {
            Some(value) => std::env::set_var("OPENSUI_TAILSCALE_BIN", value),
            None => std::env::remove_var("OPENSUI_TAILSCALE_BIN"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_bounds_pipe_readers_when_a_grandchild_holds_stdout_open() {
        let _guard = ENV_LOCK.lock().await;
        let original = std::env::var_os("OPENSUI_TAILSCALE_BIN");
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("tailscale-grandchild");
        write_executable(
            &stub,
            "#!/bin/sh\nprintf '%s\n' '{\"BackendState\":\"Running\",\"Self\":{\"TailscaleIPs\":[\"100.64.0.1\"]}}'\n(sleep 20) &\nexit 0\n",
        );
        std::env::set_var("OPENSUI_TAILSCALE_BIN", &stub);
        let started = std::time::Instant::now();
        let result = probe_tailscale_cli().await;
        match original {
            Some(value) => std::env::set_var("OPENSUI_TAILSCALE_BIN", value),
            None => std::env::remove_var("OPENSUI_TAILSCALE_BIN"),
        }
        assert!(
            matches!(result, TailscaleProbeResult::NotConnected { .. }),
            "{result:?}"
        );
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(2700), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(6), "{elapsed:?}");
    }

    fn coverage_manager(main_ip: IpAddr) -> Arc<TailscaleListenerManager> {
        TailscaleListenerManager::new(
            TailscaleRuntimeConfig {
                probe: Arc::new(|| Box::pin(async { TailscaleProbeResult::NotInstalled })),
                peer_predicate: Arc::new(|_| true),
                reprobe_interval: Duration::from_secs(3600),
            },
            test_router(),
            AccessHandle::detached(),
            crate::AllowedHosts::default(),
            SocketAddr::new(main_ip, 4399),
        )
    }

    #[test]
    fn wildcard_main_bind_coverage_matches_socket_family_behavior() {
        let v4: IpAddr = "100.64.0.1".parse().unwrap();
        let v6: IpAddr = "fd7a:115c:a1e0::1".parse().unwrap();
        let v4_wildcard = coverage_manager("0.0.0.0".parse().unwrap());
        assert!(v4_wildcard.main_covers(v4));
        assert!(!v4_wildcard.main_covers(v6));

        let v6_wildcard = coverage_manager("::".parse().unwrap());
        assert!(v6_wildcard.main_covers(v6));
        assert_eq!(
            v6_wildcard.main_covers(v4),
            cfg!(any(target_os = "linux", target_os = "macos")),
            "dual-stack wildcard coverage"
        );

        let exact_v4 = coverage_manager(v4);
        assert!(exact_v4.main_covers(v4));
        assert!(!exact_v4.main_covers(v6));
        let exact_v6 = coverage_manager(v6);
        assert!(exact_v6.main_covers(v6));
        assert!(!exact_v6.main_covers(v4));
    }

    fn node_with_ips(ips: &[&str]) -> TailscaleNode {
        let ips = ips
            .iter()
            .map(|ip| ip.parse::<IpAddr>().unwrap())
            .collect::<Vec<_>>();
        TailscaleNode {
            ipv4: ips.iter().copied().find(|ip| ip.is_ipv4()),
            ipv6: ips.iter().copied().find(|ip| ip.is_ipv6()),
            dns_name: Some("quasarws.tailc0687c.ts.net".to_string()),
            short_name: Some("quasarws".to_string()),
            ips,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ipv6_listener_v6only_is_read_from_the_real_socket() {
        let listener = tokio::net::TcpListener::bind("[::]:0").await.unwrap();
        let detected = ipv6_listener_is_v6only(&listener);
        assert!(detected.is_some(), "getsockopt must succeed on unix");
        if cfg!(target_os = "linux") {
            if let Ok(sysctl) = std::fs::read_to_string("/proc/sys/net/ipv6/bindv6only") {
                let system_v6only = sysctl.trim() == "1";
                assert_eq!(
                    detected,
                    Some(system_v6only),
                    "socket state must match the host default"
                );
            }
        }
    }

    #[tokio::test]
    async fn wildcard_main_bind_coverage_handles_v4_v6_and_dual_tailnet_nodes() {
        let v4 = "100.64.0.1";
        let v6 = "fd7a:115c:a1e0::1";
        for (main, v4_covered) in [
            ("0.0.0.0", true),
            ("::", cfg!(any(target_os = "linux", target_os = "macos"))),
        ] {
            for (ips, expect_ready) in [
                (vec![v4], v4_covered),
                (vec![v6], main == "::"),
                (vec![v4, v6], v4_covered || main == "::"),
            ] {
                let node = node_with_ips(&ips);
                let manager = TailscaleListenerManager::new(
                    TailscaleRuntimeConfig {
                        probe: injected_probe(node),
                        peer_predicate: Arc::new(|_| true),
                        reprobe_interval: Duration::from_secs(3600),
                    },
                    test_router(),
                    AccessHandle::detached(),
                    crate::AllowedHosts::default(),
                    SocketAddr::new(main.parse().unwrap(), 4399),
                );
                manager.probe_once().await;
                let state = manager.access.remote_access_status().tailscale;
                assert_eq!(
                    state.state,
                    if expect_ready {
                        TailscaleState::Ready
                    } else {
                        TailscaleState::Error
                    },
                    "main={main} ips={ips:?} state={state:?}"
                );
                if expect_ready {
                    assert!(manager
                        .bound_ips
                        .lock()
                        .expect("tailscale listener lock")
                        .is_empty());
                }
            }
        }
    }
}
