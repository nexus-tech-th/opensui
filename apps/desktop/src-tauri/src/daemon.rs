use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::ffi::OsString;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use url::Url;

pub const DEFAULT_DAEMON_PORT: u16 = 4310;
pub const DEFAULT_HEALTH_PATH: &str = "/health";
pub const DEFAULT_ADOPTION_PROOF_PATH: &str = "/api/auth/adoption-proof";
pub const MAX_HEALTH_ATTEMPTS: u8 = 40;
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const ADOPTION_PROOF_MESSAGE_PREFIX: &str = "opensui-adoption-v1:";
const ADOPTION_PROOF_MAX_RESPONSE_BYTES: u64 = 16 * 1024;
type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonBind {
    address: SocketAddr,
}

impl DaemonBind {
    pub const fn loopback(port: u16) -> Self {
        Self {
            address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        }
    }

    pub const fn ipv6_loopback(port: u16) -> Self {
        Self {
            address: SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        }
    }

    pub const fn new(address: SocketAddr) -> Self {
        Self { address }
    }

    pub fn validate(&self, allow_non_loopback: bool) -> Result<(), DaemonBindValidationError> {
        if self.address.port() == 0 {
            return Err(DaemonBindValidationError::ZeroPort);
        }
        if !allow_non_loopback && !self.address.ip().is_loopback() {
            return Err(DaemonBindValidationError::NonLoopbackBind(
                self.address.ip(),
            ));
        }
        Ok(())
    }

    pub const fn socket_addr(self) -> SocketAddr {
        self.address
    }

    pub fn authority(self) -> String {
        self.address.to_string()
    }

    pub fn health_check_url(self) -> Url {
        Url::parse(&format!("http://{}{}", self.address, DEFAULT_HEALTH_PATH))
            .expect("a validated socket address always forms a valid loopback health URL")
    }

    pub fn adoption_proof_url(self) -> Url {
        Url::parse(&format!(
            "http://{}{}",
            self.address, DEFAULT_ADOPTION_PROOF_PATH
        ))
        .expect("a validated socket address always forms a valid loopback adoption-proof URL")
    }
}

impl Default for DaemonBind {
    fn default() -> Self {
        Self::loopback(DEFAULT_DAEMON_PORT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DaemonBindValidationError {
    #[error("daemon bind port 0 is ambiguous; choose an explicit loopback port")]
    ZeroPort,
    #[error(
        "daemon bind `{0}` is not loopback; explicitly configure allow_non_loopback to opt in"
    )]
    NonLoopbackBind(IpAddr),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum ShutdownStep {
    SendTerminate,
    WaitForExit { timeout_ms: u64 },
    ForceKill,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GracefulShutdownPlan {
    steps: Vec<ShutdownStep>,
}

impl GracefulShutdownPlan {
    pub fn new(grace_period: Duration) -> Self {
        Self {
            steps: vec![
                ShutdownStep::SendTerminate,
                ShutdownStep::WaitForExit {
                    timeout_ms: grace_period.as_millis().min(u64::MAX as u128) as u64,
                },
                ShutdownStep::ForceKill,
            ],
        }
    }

    pub fn steps(&self) -> &[ShutdownStep] {
        &self.steps
    }

    pub fn wait_timeout(&self) -> Duration {
        self.steps
            .iter()
            .find_map(|step| match step {
                ShutdownStep::WaitForExit { timeout_ms } => {
                    Some(Duration::from_millis(*timeout_ms))
                }
                ShutdownStep::SendTerminate | ShutdownStep::ForceKill => None,
            })
            .unwrap_or(DEFAULT_SHUTDOWN_GRACE)
    }
}

impl Default for GracefulShutdownPlan {
    fn default() -> Self {
        Self::new(DEFAULT_SHUTDOWN_GRACE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonBinarySource {
    EnvOverride,
    Sibling,
    WorkspaceDebug,
    WorkspaceRelease,
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonBinaryResolution {
    pub binary: String,
    pub source: DaemonBinarySource,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DaemonBinaryResolutionError {
    #[error("OPENSUI_CLI_PATH points to `{0}`, but no executable file exists there")]
    EnvOverrideMissing(String),
}

pub fn opensui_cli_binary_name() -> &'static str {
    opensui_cli_binary_name_for_platform(cfg!(windows))
}

pub fn opensui_cli_binary_name_for_platform(is_windows: bool) -> &'static str {
    if is_windows {
        "opensui.exe"
    } else {
        "opensui"
    }
}

pub fn opensui_target_sidecar_name(target_triple: &str, is_windows: bool) -> String {
    if is_windows {
        format!("opensui-{target_triple}.exe")
    } else {
        format!("opensui-{target_triple}")
    }
}

pub fn resolve_opensui_binary_from_environment(
) -> Result<DaemonBinaryResolution, DaemonBinaryResolutionError> {
    let env_override = std::env::var_os("OPENSUI_CLI_PATH");
    let executable = std::env::current_exe().ok();
    let current_dir = std::env::current_dir().ok();
    resolve_opensui_binary_with_inputs(env_override, executable.as_deref(), current_dir.as_deref())
}

pub fn resolve_opensui_binary_with_inputs(
    env_override: Option<OsString>,
    executable_path: Option<&Path>,
    current_dir: Option<&Path>,
) -> Result<DaemonBinaryResolution, DaemonBinaryResolutionError> {
    resolve_opensui_binary_with_platform_inputs(
        env_override,
        executable_path,
        current_dir,
        option_env!("TAURI_ENV_TARGET_TRIPLE"),
        cfg!(windows),
    )
}

pub fn resolve_opensui_binary_with_platform_inputs(
    env_override: Option<OsString>,
    executable_path: Option<&Path>,
    current_dir: Option<&Path>,
    target_triple: Option<&str>,
    is_windows: bool,
) -> Result<DaemonBinaryResolution, DaemonBinaryResolutionError> {
    if let Some(path) = env_override.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(DaemonBinaryResolutionError::EnvOverrideMissing(
                path.display().to_string(),
            ));
        }
        let path = normalize_path_lexically(&path);
        return Ok(DaemonBinaryResolution {
            binary: path.to_string_lossy().into_owned(),
            source: DaemonBinarySource::EnvOverride,
        });
    }

    let binary_name = opensui_cli_binary_name_for_platform(is_windows);
    for sibling in sibling_binary_candidates(executable_path, target_triple, is_windows) {
        if sibling.is_file() {
            let sibling = normalize_path_lexically(&sibling);
            return Ok(DaemonBinaryResolution {
                binary: sibling.to_string_lossy().into_owned(),
                source: DaemonBinarySource::Sibling,
            });
        }
    }

    for (candidate, source) in
        workspace_binary_candidates_for_binary(executable_path, current_dir, binary_name)
    {
        if candidate.is_file() {
            let candidate = normalize_path_lexically(&candidate);
            return Ok(DaemonBinaryResolution {
                binary: candidate.to_string_lossy().into_owned(),
                source,
            });
        }
    }

    Ok(DaemonBinaryResolution {
        binary: "opensui".to_owned(),
        source: DaemonBinarySource::Path,
    })
}

fn sibling_binary_candidates(
    executable_path: Option<&Path>,
    target_triple: Option<&str>,
    is_windows: bool,
) -> Vec<PathBuf> {
    let Some(parent) = executable_path.and_then(Path::parent) else {
        return Vec::new();
    };

    let binary_name = opensui_cli_binary_name_for_platform(is_windows);
    let mut dirs = vec![parent];
    if parent.file_name() == Some(std::ffi::OsStr::new("deps")) {
        if let Some(cargo_profile_dir) = parent.parent() {
            if cargo_profile_dir
                .components()
                .rev()
                .skip(1)
                .take(2)
                .any(|component| component.as_os_str() == "target")
            {
                dirs.push(cargo_profile_dir);
            }
        }
    }

    let mut candidates = Vec::new();
    for dir in dirs {
        candidates.push(dir.join(binary_name));
        if let Some(triple) = target_triple.filter(|value| !value.trim().is_empty()) {
            candidates.push(dir.join(opensui_target_sidecar_name(triple, is_windows)));
        }
    }
    candidates
}

fn normalize_path_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn workspace_binary_candidates_for_binary(
    executable_path: Option<&Path>,
    current_dir: Option<&Path>,
    binary_name: &str,
) -> Vec<(PathBuf, DaemonBinarySource)> {
    let mut candidates: Vec<(PathBuf, DaemonBinarySource)> = Vec::new();
    let mut push = |path: PathBuf, source: DaemonBinarySource| {
        if !candidates.iter().any(|(existing, _)| existing == &path) {
            candidates.push((path, source));
        }
    };

    if let Some(cwd) = current_dir {
        push(
            cwd.join("../../target/debug").join(binary_name),
            DaemonBinarySource::WorkspaceDebug,
        );
        push(
            cwd.join("../../target/release").join(binary_name),
            DaemonBinarySource::WorkspaceRelease,
        );
    }

    let mut bases = Vec::new();
    if let Some(parent) = executable_path.and_then(Path::parent) {
        bases.push(parent.to_path_buf());
    }
    if let Some(cwd) = current_dir {
        bases.push(cwd.to_path_buf());
    }

    for base in bases {
        for ancestor in base.ancestors().take(10) {
            if looks_like_opensui_workspace_root(ancestor) {
                push(
                    ancestor.join("target/debug").join(binary_name),
                    DaemonBinarySource::WorkspaceDebug,
                );
                push(
                    ancestor.join("target/release").join(binary_name),
                    DaemonBinarySource::WorkspaceRelease,
                );
            }
        }
    }
    candidates
}

fn looks_like_opensui_workspace_root(path: &Path) -> bool {
    path.join("Cargo.toml").is_file() && path.join("crates/opensui-cli").is_dir()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DaemonLaunchPlan {
    pub binary: String,
    pub args: Vec<String>,
    pub bind: DaemonBind,
    pub data_dir: PathBuf,
    pub health_check_url: Url,
    pub shutdown_plan: GracefulShutdownPlan,
}

impl DaemonLaunchPlan {
    pub fn new(
        program: impl Into<String>,
        bind: DaemonBind,
        allow_non_loopback: bool,
        shutdown_grace: Duration,
        data_dir: impl AsRef<Path>,
    ) -> Result<Self, DaemonBindValidationError> {
        bind.validate(allow_non_loopback)?;
        let bind_authority = bind.authority();
        let data_dir = data_dir.as_ref().to_path_buf();
        let data_dir_arg = data_dir.to_string_lossy().into_owned();
        Ok(Self {
            binary: program.into(),
            args: vec![
                "--data-dir".to_owned(),
                data_dir_arg,
                "serve".to_owned(),
                "--bind".to_owned(),
                bind_authority,
            ],
            bind,
            data_dir,
            health_check_url: bind.health_check_url(),
            shutdown_plan: GracefulShutdownPlan::new(shutdown_grace),
        })
    }
}

impl Default for DaemonLaunchPlan {
    fn default() -> Self {
        Self::new(
            "opensui",
            DaemonBind::default(),
            false,
            DEFAULT_SHUTDOWN_GRACE,
            crate::config::data_dir_from_env(),
        )
        .expect("the built-in loopback daemon launch plan must remain valid")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DaemonLifecycleState {
    #[default]
    Stopped,
    Launching,
    Starting {
        pid: u32,
        health_attempts: u8,
    },
    Healthy {
        pid: u32,
    },
    Degraded {
        pid: u32,
        consecutive_failures: u8,
    },
    Adopted {
        healthy: bool,
        consecutive_failures: u8,
    },
    Stopping {
        pid: u32,
    },
    Failed {
        reason: String,
    },
}

impl DaemonLifecycleState {
    pub fn pid(&self) -> Option<u32> {
        match self {
            Self::Starting { pid, .. }
            | Self::Healthy { pid }
            | Self::Degraded { pid, .. }
            | Self::Stopping { pid } => Some(*pid),
            Self::Stopped | Self::Launching | Self::Adopted { .. } | Self::Failed { .. } => None,
        }
    }

    pub fn is_ready(&self) -> bool {
        match self {
            Self::Healthy { .. } => true,
            Self::Adopted { healthy, .. } => *healthy,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DaemonLifecycleError {
    #[error("cannot launch daemon while it is {0:?}")]
    InvalidLaunchState(DaemonLifecycleState),
    #[error("cannot mark daemon spawned while it is {0:?}")]
    InvalidSpawnState(DaemonLifecycleState),
    #[error("cannot record daemon health while it is {0:?}")]
    InvalidHealthState(DaemonLifecycleState),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DaemonSupervisorModel {
    pub launch_plan: DaemonLaunchPlan,
    pub state: DaemonLifecycleState,
}

impl DaemonSupervisorModel {
    pub fn new(launch_plan: DaemonLaunchPlan) -> Self {
        Self {
            launch_plan,
            state: DaemonLifecycleState::Stopped,
        }
    }

    pub fn begin_launch(&mut self) -> Result<(), DaemonLifecycleError> {
        match self.state {
            DaemonLifecycleState::Stopped | DaemonLifecycleState::Failed { .. } => {
                self.state = DaemonLifecycleState::Launching;
                Ok(())
            }
            _ => Err(DaemonLifecycleError::InvalidLaunchState(self.state.clone())),
        }
    }

    pub fn mark_spawned(&mut self, pid: u32) -> Result<(), DaemonLifecycleError> {
        match self.state {
            DaemonLifecycleState::Launching => {
                self.state = DaemonLifecycleState::Starting {
                    pid,
                    health_attempts: 0,
                };
                Ok(())
            }
            _ => Err(DaemonLifecycleError::InvalidSpawnState(self.state.clone())),
        }
    }

    pub fn mark_adopted(&mut self) -> Result<(), DaemonLifecycleError> {
        match self.state {
            DaemonLifecycleState::Launching => {
                self.state = DaemonLifecycleState::Adopted {
                    healthy: true,
                    consecutive_failures: 0,
                };
                Ok(())
            }
            _ => Err(DaemonLifecycleError::InvalidSpawnState(self.state.clone())),
        }
    }

    pub fn record_health_check(&mut self, healthy: bool) -> Result<(), DaemonLifecycleError> {
        let next = match self.state.clone() {
            DaemonLifecycleState::Starting {
                pid,
                health_attempts,
            } => {
                if healthy {
                    DaemonLifecycleState::Healthy { pid }
                } else {
                    let health_attempts = health_attempts.saturating_add(1);
                    if health_attempts >= MAX_HEALTH_ATTEMPTS {
                        DaemonLifecycleState::Failed {
                            reason: format!(
                                "daemon did not become healthy after {MAX_HEALTH_ATTEMPTS} probes"
                            ),
                        }
                    } else {
                        DaemonLifecycleState::Starting {
                            pid,
                            health_attempts,
                        }
                    }
                }
            }
            DaemonLifecycleState::Healthy { pid } => {
                if healthy {
                    DaemonLifecycleState::Healthy { pid }
                } else {
                    DaemonLifecycleState::Degraded {
                        pid,
                        consecutive_failures: 1,
                    }
                }
            }
            DaemonLifecycleState::Degraded {
                pid,
                consecutive_failures,
            } => {
                if healthy {
                    DaemonLifecycleState::Healthy { pid }
                } else {
                    let consecutive_failures = consecutive_failures.saturating_add(1);
                    if consecutive_failures >= MAX_HEALTH_ATTEMPTS {
                        DaemonLifecycleState::Failed {
                            reason: format!(
                                "daemon health degraded for {MAX_HEALTH_ATTEMPTS} consecutive probes"
                            ),
                        }
                    } else {
                        DaemonLifecycleState::Degraded {
                            pid,
                            consecutive_failures,
                        }
                    }
                }
            }
            DaemonLifecycleState::Adopted {
                consecutive_failures,
                ..
            } => {
                if healthy {
                    DaemonLifecycleState::Adopted {
                        healthy: true,
                        consecutive_failures: 0,
                    }
                } else {
                    let consecutive_failures = consecutive_failures.saturating_add(1);
                    if consecutive_failures >= MAX_HEALTH_ATTEMPTS {
                        DaemonLifecycleState::Failed {
                            reason: format!(
                                "adopted daemon health failed for {MAX_HEALTH_ATTEMPTS} consecutive probes"
                            ),
                        }
                    } else {
                        DaemonLifecycleState::Adopted {
                            healthy: false,
                            consecutive_failures,
                        }
                    }
                }
            }
            state => return Err(DaemonLifecycleError::InvalidHealthState(state)),
        };
        self.state = next;
        Ok(())
    }

    pub fn begin_shutdown(&mut self) {
        if let Some(pid) = self.state.pid() {
            self.state = DaemonLifecycleState::Stopping { pid };
        }
    }

    pub fn mark_process_exited(&mut self) {
        self.state = match &self.state {
            DaemonLifecycleState::Stopping { .. } => DaemonLifecycleState::Stopped,
            DaemonLifecycleState::Stopped | DaemonLifecycleState::Failed { .. } => {
                self.state.clone()
            }
            _ => DaemonLifecycleState::Failed {
                reason: "daemon child process exited unexpectedly".to_owned(),
            },
        };
    }

    pub fn mark_detached(&mut self) {
        if matches!(self.state, DaemonLifecycleState::Adopted { .. }) {
            self.state = DaemonLifecycleState::Stopped;
        }
    }

    pub fn reset_to_stopped(&mut self) {
        if matches!(self.state, DaemonLifecycleState::Launching) {
            self.state = DaemonLifecycleState::Stopped;
        }
    }

    pub fn mark_failed(&mut self, reason: impl Into<String>) {
        self.state = DaemonLifecycleState::Failed {
            reason: reason.into(),
        };
    }

    pub fn shutdown_steps(&self) -> &[ShutdownStep] {
        self.launch_plan.shutdown_plan.steps()
    }
}

impl Default for DaemonSupervisorModel {
    fn default() -> Self {
        Self::new(DaemonLaunchPlan::default())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonProbeOutcome {
    HealthyOpenSui,
    UnrecognizedService,
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonAttachOutcome {
    Adopted,
    Spawned(u32),
}

pub fn probe_existing_daemon(url: &Url, timeout: Duration) -> DaemonProbeOutcome {
    match crate::loopback_http::get(url, timeout) {
        Ok(response) if is_opensui_health_response(&response) => DaemonProbeOutcome::HealthyOpenSui,
        Ok(_) => DaemonProbeOutcome::UnrecognizedService,
        Err(error) if is_spawn_eligible_connect_error(&error) => DaemonProbeOutcome::Unreachable,
        Err(_) => DaemonProbeOutcome::UnrecognizedService,
    }
}

fn is_spawn_eligible_connect_error(error: &crate::loopback_http::LoopbackHttpError) -> bool {
    let crate::loopback_http::LoopbackHttpError::Connect(source) = error else {
        return false;
    };
    matches!(
        source.kind(),
        io::ErrorKind::ConnectionRefused | io::ErrorKind::AddrNotAvailable
    )
}

fn is_opensui_health_response(response: &crate::loopback_http::LoopbackHttpResponse) -> bool {
    if !response.is_success() {
        return false;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&response.body) else {
        return false;
    };
    body.get("service").and_then(|value| value.as_str()) == Some("opensui-server")
        && body.get("status").and_then(|value| value.as_str()) == Some("ok")
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DaemonOwnershipProofError {
    #[error("local daemon token is missing or empty, so ownership cannot be proven")]
    MissingDaemonToken,
    #[error("local daemon token could not be read ({reason}), so ownership cannot be proven")]
    DaemonTokenReadFailed { reason: String },
    #[error("a cryptographically random adoption nonce could not be generated ({reason})")]
    NonceGenerationFailed { reason: String },
    #[error("the adoption-proof endpoint is not yet accepting loopback connections")]
    ProofEndpointUnavailable,
    #[error("the adoption-proof request could not be completed ({reason})")]
    ProofRequestFailed { reason: String },
    #[error("the adoption-proof response was not HTTP 200 with the required JSON shape")]
    InvalidProofResponse,
    #[error("the adoption-proof response did not identify opensui-server")]
    WrongService,
    #[error("the adoption-proof response nonce did not match the challenge")]
    NonceMismatch,
    #[error("the adoption-proof HMAC-SHA256 did not match the local daemon token")]
    ProofMismatch,
}

fn verify_daemon_ownership(
    adoption_proof_url: &Url,
    data_dir: &Path,
    timeout: Duration,
) -> Result<(), DaemonOwnershipProofError> {
    let token = match crate::config::read_daemon_token(data_dir) {
        Ok(Some(token)) => token,
        Ok(None) => return Err(DaemonOwnershipProofError::MissingDaemonToken),
        Err(error) => {
            return Err(DaemonOwnershipProofError::DaemonTokenReadFailed {
                reason: error.to_string(),
            });
        }
    };
    verify_daemon_ownership_with_token(adoption_proof_url, &token, timeout)
}

pub(crate) fn verify_daemon_ownership_with_token(
    adoption_proof_url: &Url,
    daemon_token: &str,
    timeout: Duration,
) -> Result<(), DaemonOwnershipProofError> {
    let nonce = generate_adoption_nonce()?;
    let body = serde_json::to_vec(&serde_json::json!({ "nonce": nonce }))
        .expect("serializing a fixed hexadecimal nonce as JSON cannot fail");
    let response = crate::loopback_http::request_with_response_limit(
        "POST",
        adoption_proof_url,
        None,
        Some(&body),
        timeout,
        ADOPTION_PROOF_MAX_RESPONSE_BYTES,
    )
    .map_err(|error| match error {
        crate::loopback_http::LoopbackHttpError::Connect(source)
            if matches!(
                source.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::AddrNotAvailable
            ) =>
        {
            DaemonOwnershipProofError::ProofEndpointUnavailable
        }
        error => DaemonOwnershipProofError::ProofRequestFailed {
            reason: error.to_string(),
        },
    })?;
    validate_adoption_proof_response(&response, daemon_token, &nonce)
}

fn generate_adoption_nonce() -> Result<String, DaemonOwnershipProofError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| {
        DaemonOwnershipProofError::NonceGenerationFailed {
            reason: error.to_string(),
        }
    })?;
    Ok(hex_encode(&bytes))
}

fn validate_adoption_proof_response(
    response: &crate::loopback_http::LoopbackHttpResponse,
    daemon_token: &str,
    sent_nonce: &str,
) -> Result<(), DaemonOwnershipProofError> {
    if response.status != 200 {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&response.body) else {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    };
    if body
        .get("version")
        .and_then(|value| value.as_str())
        .is_none()
    {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    }
    let Some(service) = body.get("service").and_then(|value| value.as_str()) else {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    };
    if service != "opensui-server" {
        return Err(DaemonOwnershipProofError::WrongService);
    }
    let Some(response_nonce) = body.get("nonce").and_then(|value| value.as_str()) else {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    };
    if response_nonce != sent_nonce {
        return Err(DaemonOwnershipProofError::NonceMismatch);
    }
    let Some(proof) = body.get("proof").and_then(|value| value.as_str()) else {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    };
    let Some(proof_bytes) = decode_hex_sha256(proof) else {
        return Err(DaemonOwnershipProofError::InvalidProofResponse);
    };
    if adoption_proof_mac(daemon_token, sent_nonce)
        .verify_slice(&proof_bytes)
        .is_ok()
    {
        Ok(())
    } else {
        Err(DaemonOwnershipProofError::ProofMismatch)
    }
}

fn adoption_proof_mac(daemon_token: &str, nonce: &str) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(daemon_token.as_bytes())
        .expect("HMAC-SHA256 accepts keys of any length");
    mac.update(format!("{ADOPTION_PROOF_MESSAGE_PREFIX}{nonce}").as_bytes());
    mac
}

#[cfg(test)]
pub(crate) fn adoption_proof_hex(daemon_token: &str, nonce: &str) -> String {
    hex_encode(
        &adoption_proof_mac(daemon_token, nonce)
            .finalize()
            .into_bytes(),
    )
}

fn is_lowercase_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn decode_hex_sha256(value: &str) -> Option<[u8; 32]> {
    if !is_lowercase_hex_sha256(value) {
        return None;
    }
    let bytes = value.as_bytes();
    let mut decoded = [0_u8; 32];
    for index in 0..32 {
        let high = hex_nibble(bytes[index * 2])?;
        let low = hex_nibble(bytes[index * 2 + 1])?;
        decoded[index] = (high << 4) | low;
    }
    Some(decoded)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[usize::from(byte >> 4)] as char);
        encoded.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    encoded
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonProcessError {
    #[error("daemon lifecycle transition failed: {0}")]
    Lifecycle(#[from] DaemonLifecycleError),
    #[error("failed to spawn daemon binary `{binary}`: {source}")]
    Spawn {
        binary: String,
        #[source]
        source: io::Error,
    },
    #[error("loopback daemon endpoint is already occupied by an unrecognized service")]
    EndpointOccupiedByUnrecognizedService,
    #[error("loopback daemon listener failed ownership verification ({0}); possible port conflict or rogue process; refusing adoption")]
    OwnershipVerificationFailed(#[from] DaemonOwnershipProofError),
    #[error("daemon process I/O failed: {0}")]
    Io(#[from] io::Error),
}

pub struct DaemonProcessSupervisor {
    launch_plan: DaemonLaunchPlan,
    model: Mutex<DaemonSupervisorModel>,
    child: Mutex<Option<DaemonChild>>,
}

impl DaemonProcessSupervisor {
    pub fn new(launch_plan: DaemonLaunchPlan) -> Result<Self, DaemonBindValidationError> {
        launch_plan.bind.validate(false)?;
        Ok(Self {
            model: Mutex::new(DaemonSupervisorModel::new(launch_plan.clone())),
            launch_plan,
            child: Mutex::new(None),
        })
    }

    pub fn new_attach_only(
        bind: DaemonBind,
        data_dir: impl AsRef<Path>,
    ) -> Result<Self, DaemonBindValidationError> {
        let plan = DaemonLaunchPlan::new("opensui", bind, false, DEFAULT_SHUTDOWN_GRACE, data_dir)?;
        Self::new(plan)
    }

    pub fn launch_plan(&self) -> &DaemonLaunchPlan {
        &self.launch_plan
    }

    pub fn lifecycle(&self) -> DaemonLifecycleState {
        self.lock_model().state.clone()
    }

    pub fn launch(&self) -> Result<u32, DaemonProcessError> {
        self.lock_model().begin_launch()?;
        self.spawn_after_begin()
    }

    pub fn try_attach_existing(&self) -> Result<bool, DaemonProcessError> {
        self.lock_model().begin_launch()?;
        match self.probe_and_adopt_existing() {
            Ok(true) => Ok(true),
            Ok(false) => {
                self.lock_model().reset_to_stopped();
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub fn launch_or_adopt(&self) -> Result<DaemonAttachOutcome, DaemonProcessError> {
        self.lock_model().begin_launch()?;
        if self.probe_and_adopt_existing()? {
            Ok(DaemonAttachOutcome::Adopted)
        } else {
            self.spawn_after_begin().map(DaemonAttachOutcome::Spawned)
        }
    }

    fn probe_and_adopt_existing(&self) -> Result<bool, DaemonProcessError> {
        match probe_existing_daemon(
            &self.launch_plan.health_check_url,
            crate::loopback_http::LOOPBACK_HTTP_TIMEOUT,
        ) {
            DaemonProbeOutcome::HealthyOpenSui => {
                let adoption_proof_url = self.launch_plan.bind.adoption_proof_url();
                if let Err(error) = verify_daemon_ownership(
                    &adoption_proof_url,
                    &self.launch_plan.data_dir,
                    crate::loopback_http::LOOPBACK_HTTP_TIMEOUT,
                ) {
                    let error = DaemonProcessError::from(error);
                    self.lock_model().mark_failed(error.to_string());
                    return Err(error);
                }
                self.lock_model().mark_adopted()?;
                Ok(true)
            }
            DaemonProbeOutcome::UnrecognizedService => {
                let reason =
                    "loopback daemon endpoint is already occupied by an unrecognized service";
                self.lock_model().mark_failed(reason);
                Err(DaemonProcessError::EndpointOccupiedByUnrecognizedService)
            }
            DaemonProbeOutcome::Unreachable => Ok(false),
        }
    }

    fn spawn_after_begin(&self) -> Result<u32, DaemonProcessError> {
        let mut command = Command::new(&self.launch_plan.binary);
        command
            .args(&self.launch_plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let spawn_result = command.spawn();

        let mut child = match spawn_result {
            Ok(child) => child,
            Err(source) => {
                let binary = self.launch_plan.binary.clone();
                self.lock_model().mark_failed(format!(
                    "failed to spawn daemon binary `{binary}`: {source}"
                ));
                return Err(DaemonProcessError::Spawn { binary, source });
            }
        };

        let pid = child.id();
        let mark_result = self.lock_model().mark_spawned(pid);
        if let Err(error) = mark_result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DaemonProcessError::Lifecycle(error));
        }

        *self.lock_child() = Some(DaemonChild::new(child));
        Ok(pid)
    }

    pub fn poll_once(&self) -> DaemonLifecycleState {
        self.reap_exited_child();
        let state = self.lifecycle();
        if !matches!(
            state,
            DaemonLifecycleState::Starting { .. }
                | DaemonLifecycleState::Healthy { .. }
                | DaemonLifecycleState::Degraded { .. }
                | DaemonLifecycleState::Adopted { .. }
        ) {
            return state;
        }

        let requires_ownership_proof = matches!(state, DaemonLifecycleState::Starting { .. });
        let ownership_proven = if requires_ownership_proof {
            verify_daemon_ownership(
                &self.launch_plan.bind.adoption_proof_url(),
                &self.launch_plan.data_dir,
                crate::loopback_http::LOOPBACK_HTTP_TIMEOUT,
            )
            .is_ok()
        } else {
            true
        };
        let healthy = ownership_proven
            && crate::loopback_http::get(
                &self.launch_plan.health_check_url,
                crate::loopback_http::LOOPBACK_HTTP_TIMEOUT,
            )
            .map(|response| is_opensui_health_response(&response))
            .unwrap_or(false);

        let (next_state, startup_failure_reason) = {
            let mut model = self.lock_model();
            let record_succeeded = model.record_health_check(healthy).is_ok();
            let next_state = model.state.clone();
            let startup_failure_reason = if requires_ownership_proof && record_succeeded {
                match &next_state {
                    DaemonLifecycleState::Failed { reason }
                        if reason.starts_with("daemon did not become healthy after") =>
                    {
                        Some(reason.clone())
                    }
                    _ => None,
                }
            } else {
                None
            };
            (next_state, startup_failure_reason)
        };
        if let Some(reason) = startup_failure_reason {
            self.terminate_failed_startup_child(&reason);
        }
        next_state
    }

    pub fn wait_until_ready(&self, poll_interval: Duration) -> DaemonLifecycleState {
        const CONCURRENT_LAUNCH_ADOPT_ATTEMPTS: usize = 15;
        let poll_interval = poll_interval.max(Duration::from_millis(10));
        loop {
            let state = self.poll_once();
            if state.is_ready() {
                return state;
            }
            if let DaemonLifecycleState::Failed { ref reason } = state {
                if reason == "daemon child process exited unexpectedly"
                    && self.lock_child().is_none()
                {
                    if let Some(recovered) = self.try_adopt_concurrent_winner(
                        poll_interval,
                        CONCURRENT_LAUNCH_ADOPT_ATTEMPTS,
                    ) {
                        return recovered;
                    }
                    // Restore original failure reason if no concurrent daemon became healthy.
                    self.lock_model().mark_failed(reason.clone());
                }
                return self.lifecycle();
            }
            if matches!(
                state,
                DaemonLifecycleState::Stopped | DaemonLifecycleState::Stopping { .. }
            ) {
                return state;
            }
            thread::sleep(poll_interval);
        }
    }

    fn try_adopt_concurrent_winner(
        &self,
        poll_interval: Duration,
        attempts: usize,
    ) -> Option<DaemonLifecycleState> {
        for attempt in 0..attempts {
            match self.try_attach_existing() {
                Ok(true) => return Some(self.lifecycle()),
                Ok(false) => {
                    if attempt + 1 < attempts {
                        thread::sleep(poll_interval);
                    }
                }
                Err(_) => {
                    // Rogue/unrecognized process on the loopback port: fail closed immediately.
                    return Some(self.lifecycle());
                }
            }
        }
        None
    }

    fn terminate_failed_startup_child(&self, failure_reason: &str) {
        let child = self.lock_child().take();
        let Some(mut child) = child else {
            return;
        };
        if let Err(error) = child.force_kill_and_wait() {
            self.lock_model().mark_failed(format!(
                "{failure_reason}; failed to terminate and reap spawned daemon child: {error}"
            ));
        }
    }

    pub fn shutdown(&self) -> Result<(), DaemonProcessError> {
        if matches!(self.lifecycle(), DaemonLifecycleState::Adopted { .. }) {
            self.lock_model().mark_detached();
            return Ok(());
        }
        self.lock_model().begin_shutdown();
        let child = self.lock_child().take();
        let Some(mut child) = child else {
            self.lock_model().mark_process_exited();
            return Ok(());
        };

        let grace = self.launch_plan.shutdown_plan.wait_timeout();
        match child.shutdown_gracefully(grace) {
            Ok(()) => {
                self.lock_model().mark_process_exited();
                Ok(())
            }
            Err(error) => {
                self.lock_model().mark_failed(format!(
                    "daemon child process did not shut down cleanly: {error}"
                ));
                Err(DaemonProcessError::Io(error))
            }
        }
    }

    fn reap_exited_child(&self) {
        let exited = {
            let mut child_guard = self.lock_child();
            let Some(child) = child_guard.as_mut() else {
                return;
            };
            match child.try_wait() {
                Ok(Some(_)) => {
                    child_guard.take();
                    true
                }
                Ok(None) => false,
                Err(_) => {
                    child_guard.take();
                    true
                }
            }
        };

        if exited {
            self.lock_model().mark_process_exited();
        }
    }

    fn lock_model(&self) -> MutexGuard<'_, DaemonSupervisorModel> {
        self.model
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_child(&self) -> MutexGuard<'_, Option<DaemonChild>> {
        self.child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for DaemonProcessSupervisor {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

struct DaemonChild {
    child: Child,
}

impl DaemonChild {
    fn new(child: Child) -> Self {
        Self { child }
    }

    fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }

    fn shutdown_gracefully(&mut self, grace: Duration) -> io::Result<()> {
        let terminate_result = self.terminate();
        match self.wait_timeout(grace) {
            Ok(true) => terminate_result,
            Ok(false) => {
                let force_result = self.force_kill_and_wait();
                terminate_result.and(force_result)
            }
            Err(wait_error) => {
                let force_result = self.force_kill_and_wait();
                terminate_result?;
                force_result?;
                Err(wait_error)
            }
        }
    }

    fn force_kill_and_wait(&mut self) -> io::Result<()> {
        if let Err(kill_error) = self.child.kill() {
            match self.child.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => return Err(kill_error),
                Err(wait_error) => return Err(wait_error),
            }
        }
        self.child.wait()?;
        Ok(())
    }

    fn terminate(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }
        self.terminate_platform()
    }

    #[cfg(unix)]
    fn terminate_platform(&mut self) -> io::Result<()> {
        let status = Command::new("kill")
            .arg("-TERM")
            .arg(self.child.id().to_string())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "kill -TERM exited with status {status}"
            )))
        }
    }

    #[cfg(not(unix))]
    fn terminate_platform(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    fn wait_timeout(&mut self, timeout: Duration) -> io::Result<bool> {
        let started = Instant::now();
        loop {
            if self.child.try_wait()?.is_some() {
                return Ok(true);
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(20).min(timeout - elapsed));
        }
    }
}

pub fn spawn_health_monitor<F>(
    supervisor: &Arc<DaemonProcessSupervisor>,
    interval: Duration,
    mut on_state: F,
) -> JoinHandle<()>
where
    F: FnMut(DaemonLifecycleState) + Send + 'static,
{
    let weak = Arc::downgrade(supervisor);
    let interval = interval.max(Duration::from_millis(10));
    thread::spawn(move || loop {
        let Some(supervisor) = weak.upgrade() else {
            break;
        };
        let state = supervisor.poll_once();
        let terminal = matches!(
            state,
            DaemonLifecycleState::Stopped
                | DaemonLifecycleState::Stopping { .. }
                | DaemonLifecycleState::Failed { .. }
        );
        on_state(state);
        if terminal {
            break;
        }
        drop(supervisor);
        thread::sleep(interval);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bind_is_explicit_loopback_and_builds_health_url() {
        let bind = DaemonBind::default();
        bind.validate(false).expect("default bind is valid");
        assert_eq!(bind.socket_addr().to_string(), "127.0.0.1:4310");
        assert_eq!(
            bind.health_check_url().as_str(),
            "http://127.0.0.1:4310/health"
        );
        assert_eq!(
            bind.adoption_proof_url().as_str(),
            "http://127.0.0.1:4310/api/auth/adoption-proof"
        );
    }

    #[test]
    fn ipv6_loopback_is_accepted_and_bracketed_in_health_url() {
        let bind = DaemonBind::ipv6_loopback(4310);
        bind.validate(false).expect("IPv6 loopback is valid");
        assert_eq!(bind.health_check_url().as_str(), "http://[::1]:4310/health");
        assert_eq!(
            bind.adoption_proof_url().as_str(),
            "http://[::1]:4310/api/auth/adoption-proof"
        );
    }

    #[test]
    fn generated_adoption_nonce_is_32_random_bytes_encoded_as_lowercase_hex() {
        let nonce = generate_adoption_nonce().expect("system randomness generates a nonce");
        assert_eq!(nonce.len(), 64);
        assert!(nonce
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[test]
    fn adoption_proof_hmac_matches_independent_sha256_vector() {
        let nonce = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            adoption_proof_hex("test-daemon-token", nonce),
            "cc2d0ca6ea71dc2f0452b48e4531044261ae93316a99724155a97174bb28cc9f"
        );
    }

    #[test]
    fn zero_port_and_non_loopback_bind_are_refused_by_default() {
        let zero = DaemonBind::loopback(0);
        assert_eq!(
            zero.validate(false),
            Err(DaemonBindValidationError::ZeroPort)
        );

        let public = DaemonBind::new("0.0.0.0:4310".parse().expect("socket address parses"));
        assert_eq!(
            public.validate(false),
            Err(DaemonBindValidationError::NonLoopbackBind(IpAddr::V4(
                Ipv4Addr::UNSPECIFIED
            )))
        );
        public
            .validate(true)
            .expect("explicit non-loopback opt-in is accepted");
    }

    #[test]
    fn launch_plan_uses_opensui_serve_and_loopback_authority() {
        let plan = DaemonLaunchPlan::default();
        assert_eq!(plan.binary, "opensui");
        assert_eq!(plan.args[0], "--data-dir");
        assert!(!plan.args[1].is_empty());
        assert_eq!(plan.args[2..], ["serve", "--bind", "127.0.0.1:4310"]);
        assert_eq!(
            plan.health_check_url.as_str(),
            "http://127.0.0.1:4310/health"
        );
    }

    #[test]
    fn graceful_shutdown_plan_waits_before_force_kill() {
        let plan = GracefulShutdownPlan::new(Duration::from_millis(2500));
        assert_eq!(
            plan.steps(),
            &[
                ShutdownStep::SendTerminate,
                ShutdownStep::WaitForExit { timeout_ms: 2500 },
                ShutdownStep::ForceKill,
            ]
        );
    }

    #[test]
    fn supervisor_happy_path_reaches_healthy_and_gracefully_stops() {
        let mut supervisor = DaemonSupervisorModel::default();
        supervisor.begin_launch().expect("launch begins");
        supervisor.mark_spawned(4242).expect("spawn is recorded");
        supervisor
            .record_health_check(false)
            .expect("first probe failure is retryable");
        assert_eq!(
            supervisor.state,
            DaemonLifecycleState::Starting {
                pid: 4242,
                health_attempts: 1
            }
        );
        supervisor
            .record_health_check(true)
            .expect("second probe succeeds");
        assert!(supervisor.state.is_ready());
        supervisor.begin_shutdown();
        assert_eq!(
            supervisor.state,
            DaemonLifecycleState::Stopping { pid: 4242 }
        );
        supervisor.mark_process_exited();
        assert_eq!(supervisor.state, DaemonLifecycleState::Stopped);
    }

    #[test]
    fn supervisor_recovers_from_degraded_health() {
        let mut supervisor = DaemonSupervisorModel::default();
        supervisor.begin_launch().expect("launch begins");
        supervisor.mark_spawned(7).expect("spawn is recorded");
        supervisor
            .record_health_check(true)
            .expect("daemon becomes healthy");
        supervisor
            .record_health_check(false)
            .expect("healthy daemon can degrade");
        assert_eq!(
            supervisor.state,
            DaemonLifecycleState::Degraded {
                pid: 7,
                consecutive_failures: 1
            }
        );
        supervisor
            .record_health_check(true)
            .expect("degraded daemon can recover");
        assert_eq!(supervisor.state, DaemonLifecycleState::Healthy { pid: 7 });
    }

    #[test]
    fn supervisor_fails_closed_after_health_probe_budget_is_exhausted() {
        let mut supervisor = DaemonSupervisorModel::default();
        supervisor.begin_launch().expect("launch begins");
        supervisor.mark_spawned(99).expect("spawn is recorded");
        for _ in 0..MAX_HEALTH_ATTEMPTS {
            supervisor
                .record_health_check(false)
                .expect("probe result is accepted while state machine is active");
        }
        assert!(matches!(
            supervisor.state,
            DaemonLifecycleState::Failed { ref reason } if reason.contains("did not become healthy")
        ));
    }

    #[test]
    fn unexpected_process_exit_is_distinct_from_graceful_shutdown() {
        let mut supervisor = DaemonSupervisorModel::default();
        supervisor.begin_launch().expect("launch begins");
        supervisor.mark_spawned(123).expect("spawn is recorded");
        supervisor.mark_process_exited();
        assert!(matches!(
            supervisor.state,
            DaemonLifecycleState::Failed { ref reason } if reason.contains("unexpectedly")
        ));
    }

    fn unique_test_dir(label: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time is after Unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "opensui-desktop-daemon-{label}-{}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn binary_resolution_prefers_explicit_env_override() {
        let root = unique_test_dir("env-override");
        let binary = root.join(opensui_cli_binary_name());
        std::fs::create_dir_all(&root).expect("test directory is created");
        std::fs::write(&binary, "#!/bin/sh\n").expect("test binary is created");

        let resolution =
            resolve_opensui_binary_with_inputs(Some(OsString::from(&binary)), None, None)
                .expect("explicit binary resolves");
        assert_eq!(resolution.binary, binary.to_string_lossy());
        assert_eq!(resolution.source, DaemonBinarySource::EnvOverride);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn binary_resolution_uses_sibling_then_workspace_debug_before_release_and_path() {
        let root = unique_test_dir("resolution-order");
        let bundled = root.join("bundle");
        let desktop = root.join("apps/desktop");
        let workspace_target = root.join("target");
        for directory in [&bundled, &desktop, &workspace_target] {
            std::fs::create_dir_all(directory).expect("test directory is created");
        }
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").expect("workspace marker");
        std::fs::create_dir_all(root.join("crates/opensui-cli")).expect("cli crate marker");
        let executable = bundled.join(if cfg!(windows) {
            "opensui-desktop.exe"
        } else {
            "opensui-desktop"
        });
        std::fs::write(&executable, "desktop").expect("desktop executable placeholder");
        let sibling = bundled.join(opensui_cli_binary_name());
        std::fs::write(&sibling, "cli").expect("sibling cli placeholder");

        let resolution =
            resolve_opensui_binary_with_inputs(None, Some(&executable), Some(&desktop))
                .expect("sibling binary resolves");
        assert_eq!(resolution.binary, sibling.to_string_lossy());
        assert_eq!(resolution.source, DaemonBinarySource::Sibling);

        std::fs::remove_file(&sibling).expect("sibling placeholder is removed");
        let debug = workspace_target
            .join("debug")
            .join(opensui_cli_binary_name());
        let release = workspace_target
            .join("release")
            .join(opensui_cli_binary_name());
        std::fs::create_dir_all(debug.parent().expect("debug parent"))
            .expect("debug directory is created");
        std::fs::create_dir_all(release.parent().expect("release parent"))
            .expect("release directory is created");
        std::fs::write(&debug, "debug cli").expect("debug cli placeholder");
        std::fs::write(&release, "release cli").expect("release cli placeholder");
        let resolution =
            resolve_opensui_binary_with_inputs(None, Some(&executable), Some(&desktop))
                .expect("workspace debug binary resolves");
        assert_eq!(resolution.binary, debug.to_string_lossy());
        assert_eq!(resolution.source, DaemonBinarySource::WorkspaceDebug);

        std::fs::remove_file(&debug).expect("debug placeholder is removed");
        let resolution =
            resolve_opensui_binary_with_inputs(None, Some(&executable), Some(&desktop))
                .expect("workspace release binary resolves");
        assert_eq!(resolution.binary, release.to_string_lossy());
        assert_eq!(resolution.source, DaemonBinarySource::WorkspaceRelease);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn binary_resolution_falls_back_to_path_and_rejects_missing_env_override() {
        let root = unique_test_dir("path-fallback");
        let resolution = resolve_opensui_binary_with_inputs(None, None, Some(&root))
            .expect("PATH fallback always produces a command");
        assert_eq!(resolution.binary, "opensui");
        assert_eq!(resolution.source, DaemonBinarySource::Path);

        let missing = root.join("missing-opensui");
        let error = resolve_opensui_binary_with_inputs(Some(OsString::from(&missing)), None, None)
            .expect_err("missing explicit override is a configuration error");
        assert!(error.to_string().contains("OPENSUI_CLI_PATH"));
    }

    #[test]
    fn binary_resolution_handles_macos_app_linux_and_windows_sidecar_layouts() {
        let root = unique_test_dir("platform-sidecars");

        // macOS .app/Contents/MacOS/opensui sibling
        let mac_dir = root.join("OpenSUI.app/Contents/MacOS");
        std::fs::create_dir_all(&mac_dir).expect("macOS bundle dir");
        let mac_desktop = mac_dir.join("opensui-desktop");
        let mac_cli = mac_dir.join("opensui");
        std::fs::write(&mac_desktop, "desktop").expect("mac desktop placeholder");
        std::fs::write(&mac_cli, "cli").expect("mac cli placeholder");
        let mac_resolution = resolve_opensui_binary_with_platform_inputs(
            None,
            Some(&mac_desktop),
            None,
            Some("aarch64-apple-darwin"),
            false,
        )
        .expect("macOS sibling resolves");
        assert_eq!(mac_resolution.binary, mac_cli.to_string_lossy());
        assert_eq!(mac_resolution.source, DaemonBinarySource::Sibling);

        // Linux AppImage/deb usr/bin/opensui sibling
        let linux_dir = root.join("appimage/usr/bin");
        std::fs::create_dir_all(&linux_dir).expect("linux bundle dir");
        let linux_desktop = linux_dir.join("opensui-desktop");
        let linux_cli = linux_dir.join("opensui");
        std::fs::write(&linux_desktop, "desktop").expect("linux desktop placeholder");
        std::fs::write(&linux_cli, "cli").expect("linux cli placeholder");
        let linux_resolution = resolve_opensui_binary_with_platform_inputs(
            None,
            Some(&linux_desktop),
            None,
            Some("x86_64-unknown-linux-gnu"),
            false,
        )
        .expect("linux sibling resolves");
        assert_eq!(linux_resolution.binary, linux_cli.to_string_lossy());
        assert_eq!(linux_resolution.source, DaemonBinarySource::Sibling);

        // Windows NSIS install sibling opensui.exe (must ignore Unix `opensui` without `.exe`)
        let win_dir = root.join("windows-install");
        std::fs::create_dir_all(&win_dir).expect("windows dir");
        let win_desktop = win_dir.join("opensui-desktop.exe");
        let win_cli = win_dir.join("opensui.exe");
        std::fs::write(&win_desktop, "desktop").expect("win desktop placeholder");
        std::fs::write(win_dir.join("opensui"), "not-exe").expect("non-exe placeholder");
        std::fs::write(&win_cli, "cli").expect("win cli placeholder");
        let win_resolution = resolve_opensui_binary_with_platform_inputs(
            None,
            Some(&win_desktop),
            None,
            Some("x86_64-pc-windows-msvc"),
            true,
        )
        .expect("Windows .exe sibling resolves");
        assert_eq!(win_resolution.binary, win_cli.to_string_lossy());
        assert_eq!(win_resolution.source, DaemonBinarySource::Sibling);

        // Target-triple suffixed sidecar fallback (`opensui-<triple>.exe`)
        std::fs::remove_file(&win_cli).expect("remove plain opensui.exe");
        let win_triple_cli = win_dir.join("opensui-x86_64-pc-windows-msvc.exe");
        std::fs::write(&win_triple_cli, "cli").expect("win target-triple cli placeholder");
        let win_triple_resolution = resolve_opensui_binary_with_platform_inputs(
            None,
            Some(&win_desktop),
            None,
            Some("x86_64-pc-windows-msvc"),
            true,
        )
        .expect("Windows target-triple sibling resolves");
        assert_eq!(
            win_triple_resolution.binary,
            win_triple_cli.to_string_lossy()
        );
        assert_eq!(win_triple_resolution.source, DaemonBinarySource::Sibling);

        // Cargo `target/<profile>/deps` test executable resolves sidecar in `target/<profile>`
        let deps_dir = root.join("target/debug/deps");
        std::fs::create_dir_all(&deps_dir).expect("cargo deps dir");
        let deps_exe = deps_dir.join("opensui_desktop-test");
        let profile_cli = root.join("target/debug/opensui");
        std::fs::write(&deps_exe, "test-bin").expect("test bin placeholder");
        std::fs::write(&profile_cli, "cli").expect("profile cli placeholder");
        let deps_resolution = resolve_opensui_binary_with_platform_inputs(
            None,
            Some(&deps_exe),
            None,
            Some("x86_64-unknown-linux-gnu"),
            false,
        )
        .expect("Cargo deps sibling resolves");
        assert_eq!(deps_resolution.binary, profile_cli.to_string_lossy());
        assert_eq!(deps_resolution.source, DaemonBinarySource::Sibling);

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    fn unused_loopback_port() -> u16 {
        use std::io::Read;
        use std::net::{TcpListener, TcpStream};

        for _ in 0..8 {
            let listener =
                TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("test loopback listener binds");
            let listen_addr = listener
                .local_addr()
                .expect("test listener address is available");
            let client = TcpStream::connect(listen_addr).expect("test loopback client connects");
            let port = client
                .local_addr()
                .expect("test client address is available")
                .port();
            let (mut server, _) = listener.accept().expect("test loopback client is accepted");
            drop(client);
            server
                .set_read_timeout(Some(Duration::from_millis(250)))
                .expect("test server read timeout is configured");
            let mut eof = [0_u8; 1];
            if !matches!(server.read(&mut eof), Ok(0)) {
                continue;
            }
            drop(server);
            drop(listener);

            match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => return port,
                Ok(probe) => drop(probe),
                Err(_) => {}
            }
        }

        panic!("failed to reserve a closed loopback test port")
    }

    #[cfg(unix)]
    fn sleep_process_plan(port: u16, grace: Duration) -> DaemonLaunchPlan {
        sleep_process_plan_with_data_dir(port, grace, Path::new("opensui-test-data"))
    }

    #[cfg(unix)]
    fn sleep_process_plan_with_data_dir(
        port: u16,
        grace: Duration,
        data_dir: &Path,
    ) -> DaemonLaunchPlan {
        let mut plan = DaemonLaunchPlan::new(
            "/bin/sleep",
            DaemonBind::loopback(port),
            false,
            grace,
            data_dir,
        )
        .expect("test process plan is valid loopback");
        plan.args = vec!["30".to_owned()];
        plan
    }

    #[cfg(unix)]
    fn test_data_dir(label: &str, token_contents: Option<&str>) -> PathBuf {
        let data_dir = unique_test_dir(label);
        std::fs::create_dir_all(&data_dir).expect("test data directory is created");
        if let Some(contents) = token_contents {
            crate::config::write_test_daemon_token(
                &crate::config::daemon_token_path(&data_dir),
                contents,
            );
        }
        data_dir
    }

    #[cfg(unix)]
    const TEST_DAEMON_TOKEN: &str = "test-daemon-token-0123456789abcdef";

    #[cfg(unix)]
    #[derive(Clone, Copy)]
    enum TestAdoptionProofMode {
        Valid,
        WrongProof,
        NotFound,
        ValidProofForDifferentNonce,
        OversizedProof,
    }

    #[cfg(unix)]
    struct MockDaemonServer {
        port: u16,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    #[cfg(unix)]
    impl MockDaemonServer {
        fn captured_requests(&self) -> Vec<String> {
            self.requests
                .lock()
                .expect("captured request lock is available")
                .clone()
        }
    }

    #[cfg(unix)]
    impl Drop for MockDaemonServer {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    #[cfg(unix)]
    fn spawn_mock_daemon_server(
        daemon_token: &str,
        proof_mode: TestAdoptionProofMode,
    ) -> MockDaemonServer {
        use std::sync::atomic::Ordering;

        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("mock daemon server binds");
        listener
            .set_nonblocking(true)
            .expect("mock daemon server is nonblocking");
        let port = listener
            .local_addr()
            .expect("mock daemon server address is available")
            .port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let thread_requests = Arc::clone(&requests);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let daemon_token = daemon_token.to_owned();
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if let Ok(request) = read_test_http_request(&mut stream) {
                            thread_requests
                                .lock()
                                .expect("captured request lock is available")
                                .push(request.clone());
                            let (status, body) =
                                mock_daemon_response(&request, &daemon_token, proof_mode);
                            let _ = write_test_http_response(&mut stream, status, &body);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        MockDaemonServer {
            port,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    #[cfg(unix)]
    fn read_test_http_request(stream: &mut std::net::TcpStream) -> io::Result<String> {
        use std::io::Read;

        stream.set_read_timeout(Some(Duration::from_millis(500)))?;
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 1024];
        let header_end = loop {
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            if bytes.len() > 16 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "test HTTP headers are too large",
                ));
            }
            let read = stream.read(&mut buffer)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "test HTTP request ended before headers completed",
                ));
            }
            bytes.extend_from_slice(&buffer[..read]);
        };
        let content_length = std::str::from_utf8(&bytes[..header_end])
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "test HTTP headers are not UTF-8",
                )
            })?
            .lines()
            .skip(1)
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if !name.trim().eq_ignore_ascii_case("content-length") {
                    return None;
                }
                value.trim().parse::<usize>().ok()
            })
            .unwrap_or(0);
        while bytes.len() < header_end + content_length {
            let read = stream.read(&mut buffer)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "test HTTP request ended before body completed",
                ));
            }
            bytes.extend_from_slice(&buffer[..read]);
        }
        bytes.truncate(header_end + content_length);
        String::from_utf8(bytes).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "test HTTP request is not UTF-8")
        })
    }

    #[cfg(unix)]
    fn write_test_http_response(
        stream: &mut std::net::TcpStream,
        status: u16,
        body: &str,
    ) -> io::Result<()> {
        use std::io::Write;

        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            _ => "Error",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes())
    }

    #[cfg(unix)]
    fn mock_daemon_response(
        request: &str,
        daemon_token: &str,
        proof_mode: TestAdoptionProofMode,
    ) -> (u16, String) {
        let mut request_line = request.split_whitespace();
        let method = request_line.next();
        let target = request_line.next();
        if method == Some("GET") && target == Some("/health") {
            return (
                200,
                r#"{"service":"opensui-server","status":"ok"}"#.to_owned(),
            );
        }
        if method != Some("POST") || target != Some("/api/auth/adoption-proof") {
            return (404, r#"{"error":"not_found"}"#.to_owned());
        }
        if matches!(proof_mode, TestAdoptionProofMode::NotFound) {
            return (404, r#"{"error":"not_found"}"#.to_owned());
        }
        let body = request
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .unwrap_or("");
        let nonce = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|value| {
                value
                    .get("nonce")
                    .and_then(|nonce| nonce.as_str())
                    .map(str::to_owned)
            });
        let Some(nonce) = nonce else {
            return (400, r#"{"error":"missing_nonce"}"#.to_owned());
        };
        if !is_lowercase_hex_sha256(&nonce) {
            return (400, r#"{"error":"invalid_nonce"}"#.to_owned());
        }
        let response_nonce = if matches!(
            proof_mode,
            TestAdoptionProofMode::ValidProofForDifferentNonce
        ) {
            flip_first_hex_char(&nonce)
        } else {
            nonce
        };
        let mut proof = reference_adoption_proof(daemon_token, &response_nonce);
        if matches!(proof_mode, TestAdoptionProofMode::WrongProof) {
            proof = flip_first_hex_char(&proof);
        }
        let mut response = serde_json::json!({
            "service": "opensui-server",
            "version": "test-daemon",
            "nonce": response_nonce,
            "proof": proof,
        });
        if matches!(proof_mode, TestAdoptionProofMode::OversizedProof) {
            response["padding"] = serde_json::Value::String("x".repeat(17 * 1024));
        }
        (200, response.to_string())
    }

    #[cfg(unix)]
    fn reference_adoption_proof(daemon_token: &str, nonce: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(daemon_token.as_bytes())
            .expect("HMAC-SHA256 accepts keys of any length");
        mac.update(format!("opensui-adoption-v1:{nonce}").as_bytes());
        hex_encode(&mac.finalize().into_bytes())
    }

    #[cfg(unix)]
    fn flip_first_hex_char(value: &str) -> String {
        let mut chars = value.chars();
        let Some(first) = chars.next() else {
            return "0".to_owned();
        };
        let flipped = if first == '0' { '1' } else { '0' };
        format!("{flipped}{}", chars.as_str())
    }

    #[cfg(unix)]
    fn spawn_raw_listener(response: Option<&'static [u8]>) -> (u16, JoinHandle<()>) {
        let listener =
            std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("raw test listener binds");
        let port = listener
            .local_addr()
            .expect("raw listener address is available")
            .port();
        let handle = thread::spawn(move || {
            use std::io::Write as _;

            if let Ok((mut stream, _)) = listener.accept() {
                if let Some(response) = response {
                    let _ = stream.write_all(response);
                }
            }
        });
        (port, handle)
    }

    #[cfg(unix)]
    fn assert_unauthenticated_proof_request(request: &str, daemon_token: &str) {
        assert!(request.starts_with("POST /api/auth/adoption-proof HTTP/1.1"));
        let lowercase = request.to_ascii_lowercase();
        assert!(
            !lowercase.contains("\r\nauthorization:"),
            "proof request carried an authorization header"
        );
        assert!(
            !lowercase.contains("\r\nx-opensui-token:"),
            "proof request carried an x-opensui-token header"
        );
        assert!(
            !lowercase.contains("\r\ncookie:"),
            "proof request carried a cookie header"
        );
        assert!(
            !request.contains(daemon_token),
            "proof request embedded the daemon token"
        );
    }

    #[cfg(unix)]
    fn assert_no_request_contains_token(requests: &[String], daemon_token: &str) {
        assert!(
            requests
                .iter()
                .all(|request| !request.contains(daemon_token)),
            "a loopback request embedded the daemon token"
        );
    }

    #[cfg(target_os = "linux")]
    fn linux_process_exists(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    #[test]
    fn process_supervisor_constructor_refuses_non_loopback_even_with_plan_opt_in() {
        let public_bind = DaemonBind::new("0.0.0.0:4310".parse().expect("socket address parses"));
        let plan = DaemonLaunchPlan::new(
            "/bin/sleep",
            public_bind,
            true,
            Duration::from_millis(10),
            "opensui-test-data",
        )
        .expect("explicit opt-in can construct the pure plan");
        assert!(matches!(
            DaemonProcessSupervisor::new(plan),
            Err(DaemonBindValidationError::NonLoopbackBind(IpAddr::V4(
                Ipv4Addr::UNSPECIFIED
            )))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn launch_or_adopt_adopts_existing_opensui_daemon_without_owning_it() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("adopt-valid", Some(&token_contents));
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::Valid);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(100),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");

        let outcome = supervisor
            .launch_or_adopt()
            .expect("proven OpenSUI daemon is adopted");
        assert_eq!(outcome, DaemonAttachOutcome::Adopted);
        assert!(matches!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Adopted {
                healthy: true,
                consecutive_failures: 0
            }
        ));

        let requests = server.captured_requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("GET /health HTTP/1.1"));
        assert_unauthenticated_proof_request(&requests[1], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);

        supervisor
            .shutdown()
            .expect("adopted daemon is detached without being killed");
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn impersonating_daemon_with_wrong_proof_is_refused_without_revealing_token() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("adopt-wrong-proof", Some(&token_contents));
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::WrongProof);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(100),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");

        let error = supervisor
            .launch_or_adopt()
            .expect_err("an incorrect HMAC proof must never be adopted");
        assert!(matches!(
            error,
            DaemonProcessError::OwnershipVerificationFailed(
                DaemonOwnershipProofError::ProofMismatch
            )
        ));
        assert!(matches!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Failed { ref reason }
                if reason.contains("possible port conflict or rogue process")
        ));

        let requests = server.captured_requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("GET /health HTTP/1.1"));
        assert_unauthenticated_proof_request(&requests[1], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn daemon_without_adoption_proof_endpoint_is_refused_without_revealing_token() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("adopt-proof-404", Some(&token_contents));
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::NotFound);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(100),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");

        let error = supervisor
            .launch_or_adopt()
            .expect_err("a missing adoption-proof endpoint must never be adopted");
        assert!(matches!(
            error,
            DaemonProcessError::OwnershipVerificationFailed(
                DaemonOwnershipProofError::InvalidProofResponse
            )
        ));
        let requests = server.captured_requests();
        assert_eq!(requests.len(), 2);
        assert_unauthenticated_proof_request(&requests[1], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn oversized_adoption_proof_response_is_rejected_before_body_completion() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("adopt-oversized-proof", Some(&token_contents));
        let server =
            spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::OversizedProof);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(100),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");

        let error = supervisor
            .launch_or_adopt()
            .expect_err("oversized adoption-proof response must fail closed");
        assert!(matches!(
            error,
            DaemonProcessError::OwnershipVerificationFailed(
                DaemonOwnershipProofError::ProofRequestFailed { .. }
            )
        ));
        let error_message = error.to_string();
        assert!(error_message.contains("rogue process"));
        assert!(error_message.contains("16384"));
        assert!(matches!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Failed { ref reason } if reason.contains("rogue process")
        ));
        let requests = server.captured_requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("GET /health HTTP/1.1"));
        assert!(requests[1].starts_with("POST /api/auth/adoption-proof HTTP/1.1"));
        assert_unauthenticated_proof_request(&requests[1], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn adoption_proof_for_a_different_nonce_is_rejected_as_replay() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("adopt-nonce-replay", Some(&token_contents));
        let server = spawn_mock_daemon_server(
            TEST_DAEMON_TOKEN,
            TestAdoptionProofMode::ValidProofForDifferentNonce,
        );
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(100),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");

        let error = supervisor
            .launch_or_adopt()
            .expect_err("a proof bound to another nonce must never be adopted");
        assert!(matches!(
            error,
            DaemonProcessError::OwnershipVerificationFailed(
                DaemonOwnershipProofError::NonceMismatch
            )
        ));
        let requests = server.captured_requests();
        assert_eq!(requests.len(), 2);
        assert_unauthenticated_proof_request(&requests[1], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn missing_or_empty_daemon_token_refuses_adoption_before_proof_request() {
        for (label, token_contents) in [
            ("adopt-missing-token", None),
            ("adopt-empty-token", Some(" \n\t")),
        ] {
            let data_dir = test_data_dir(label, token_contents);
            let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::Valid);
            let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
                server.port,
                Duration::from_millis(100),
                &data_dir,
            ))
            .expect("process supervisor accepts loopback plan");

            let error = supervisor
                .launch_or_adopt()
                .expect_err("ownership cannot be proven without a local daemon token");
            assert!(matches!(
                error,
                DaemonProcessError::OwnershipVerificationFailed(
                    DaemonOwnershipProofError::MissingDaemonToken
                )
            ));
            let requests = server.captured_requests();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].starts_with("GET /health HTTP/1.1"));
            assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);
            let _ = std::fs::remove_dir_all(data_dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn launch_or_adopt_spawns_only_when_connecting_to_a_free_port() {
        let port = unused_loopback_port();
        let data_dir = test_data_dir("adopt-free-port", None);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            port,
            Duration::from_millis(200),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");

        let outcome = supervisor
            .launch_or_adopt()
            .expect("connection refused means the port is free to spawn on");
        assert!(matches!(outcome, DaemonAttachOutcome::Spawned(_)));
        supervisor.shutdown().expect("spawned child shuts down");
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn launch_or_adopt_fails_closed_when_listener_resets_or_speaks_garbage() {
        let cases: [(&str, Option<&'static [u8]>); 2] = [
            ("reset-after-accept", None),
            ("garbage-http", Some(b"NOT HTTP\r\n\r\n")),
        ];
        for (label, response) in cases {
            let (port, listener_handle) = spawn_raw_listener(response);
            let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
            let data_dir = test_data_dir(label, Some(&token_contents));
            let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
                port,
                Duration::from_millis(100),
                &data_dir,
            ))
            .expect("process supervisor accepts loopback plan");

            let error = supervisor
                .launch_or_adopt()
                .expect_err("post-connect malformed listeners must fail closed");
            assert!(matches!(
                error,
                DaemonProcessError::EndpointOccupiedByUnrecognizedService
            ));
            assert!(matches!(
                supervisor.lifecycle(),
                DaemonLifecycleState::Failed { ref reason }
                    if reason.contains("unrecognized service")
            ));
            listener_handle.join().expect("raw listener exits");
            let _ = std::fs::remove_dir_all(data_dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn spawned_child_rereads_token_created_after_first_poll() {
        use std::sync::mpsc;

        let data_dir = test_data_dir("first-run-token-at-t0", None);
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::Valid);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(200),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");
        let pid = supervisor.launch().expect("real child process spawns");

        let first = supervisor.poll_once();
        assert_eq!(
            first,
            DaemonLifecycleState::Starting {
                pid,
                health_attempts: 1
            }
        );
        assert!(server.captured_requests().is_empty());

        let token_path = crate::config::daemon_token_path(&data_dir);
        let (written_tx, written_rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            crate::config::write_test_daemon_token(&token_path, &format!("{TEST_DAEMON_TOKEN}\n"));
            written_tx
                .send(())
                .expect("token write completion is reported");
        });
        written_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("background token write completes");
        writer.join().expect("background token writer exits");

        let second = supervisor.poll_once();
        assert_eq!(second, DaemonLifecycleState::Healthy { pid });
        let requests = server.captured_requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("POST /api/auth/adoption-proof HTTP/1.1"));
        assert!(requests[1].starts_with("GET /health HTTP/1.1"));
        assert_unauthenticated_proof_request(&requests[0], TEST_DAEMON_TOKEN);

        supervisor.shutdown().expect("child shuts down gracefully");
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn spawned_child_readiness_proves_ownership_before_health() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("spawn-proof-ready", Some(&token_contents));
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::Valid);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(200),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");
        let pid = supervisor.launch().expect("real child process spawns");

        let state = supervisor.poll_once();
        assert_eq!(state, DaemonLifecycleState::Healthy { pid });
        let requests = server.captured_requests();
        assert!(requests.len() >= 2);
        assert!(requests[0].starts_with("POST /api/auth/adoption-proof HTTP/1.1"));
        assert!(requests[1].starts_with("GET /health HTTP/1.1"));
        assert_unauthenticated_proof_request(&requests[0], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);

        supervisor.shutdown().expect("child shuts down gracefully");
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn spawned_child_readiness_does_not_use_health_when_proof_is_wrong() {
        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("spawn-wrong-proof", Some(&token_contents));
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::WrongProof);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(200),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");
        let pid = supervisor.launch().expect("real child process spawns");

        let state = supervisor.poll_once();
        assert_eq!(
            state,
            DaemonLifecycleState::Starting {
                pid,
                health_attempts: 1
            }
        );
        let requests = server.captured_requests();
        assert_eq!(requests.len(), 1);
        assert_unauthenticated_proof_request(&requests[0], TEST_DAEMON_TOKEN);
        assert_no_request_contains_token(&requests, TEST_DAEMON_TOKEN);

        supervisor.shutdown().expect("child shuts down gracefully");
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn process_supervisor_spawns_real_child_and_gracefully_reaps_it() {
        let port = unused_loopback_port();
        let supervisor =
            DaemonProcessSupervisor::new(sleep_process_plan(port, Duration::from_millis(500)))
                .expect("process supervisor accepts loopback plan");
        let pid = supervisor.launch().expect("real child process spawns");
        assert_eq!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Starting {
                pid,
                health_attempts: 0
            }
        );

        supervisor.shutdown().expect("child shuts down gracefully");
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        #[cfg(target_os = "linux")]
        assert!(!linux_process_exists(pid));
    }

    #[cfg(unix)]
    #[test]
    fn startup_health_budget_exhaustion_kills_and_reaps_spawned_child() {
        let port = unused_loopback_port();
        let data_dir = test_data_dir("startup-health-budget-reap", None);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            port,
            Duration::from_millis(100),
            &data_dir,
        ))
        .expect("process supervisor accepts loopback plan");
        let pid = supervisor.launch().expect("real child process spawns");

        let mut final_state = supervisor.lifecycle();
        for _ in 0..MAX_HEALTH_ATTEMPTS {
            final_state = supervisor.poll_once();
        }

        assert!(matches!(
            final_state,
            DaemonLifecycleState::Failed { ref reason }
                if reason.contains("did not become healthy")
        ));
        assert!(
            supervisor.lock_child().is_none(),
            "failed startup child handle must be removed after termination"
        );
        #[cfg(target_os = "linux")]
        assert!(
            !linux_process_exists(pid),
            "failed startup child pid {pid} survived or remained as an unreaped zombie"
        );
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn process_supervisor_force_kills_child_that_ignores_terminate() {
        let port = unused_loopback_port();
        let mut plan = DaemonLaunchPlan::new(
            "/bin/sh",
            DaemonBind::loopback(port),
            false,
            Duration::from_millis(60),
            "opensui-test-data",
        )
        .expect("test shell plan is valid loopback");
        plan.args = vec![
            "-c".to_owned(),
            "trap '' TERM; while :; do :; done".to_owned(),
        ];
        let supervisor = DaemonProcessSupervisor::new(plan).expect("supervisor is created");
        let pid = supervisor.launch().expect("shell child spawns");

        supervisor
            .shutdown()
            .expect("force kill cleanup completes after terminate is ignored");
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        #[cfg(target_os = "linux")]
        assert!(!linux_process_exists(pid));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_process_supervisor_cleans_up_child_process() {
        let port = unused_loopback_port();
        let pid = {
            let supervisor =
                DaemonProcessSupervisor::new(sleep_process_plan(port, Duration::from_millis(200)))
                    .expect("process supervisor accepts loopback plan");
            supervisor.launch().expect("real child process spawns")
        };

        #[cfg(target_os = "linux")]
        assert!(!linux_process_exists(pid));
    }

    #[cfg(unix)]
    #[test]
    fn health_monitor_polls_real_loopback_http_and_stops_after_graceful_shutdown() {
        use std::sync::mpsc;

        let token_contents = format!("{TEST_DAEMON_TOKEN}\n");
        let data_dir = test_data_dir("health-monitor-proof", Some(&token_contents));
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::Valid);
        let supervisor = Arc::new(
            DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
                server.port,
                Duration::from_millis(200),
                &data_dir,
            ))
            .expect("process supervisor accepts loopback plan"),
        );
        supervisor.launch().expect("real child process spawns");
        let (tx, rx) = mpsc::channel();
        let monitor = spawn_health_monitor(&supervisor, Duration::from_millis(10), move |state| {
            let _ = tx.send(state);
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_ready = false;
        while Instant::now() < deadline && !saw_ready {
            if rx
                .recv_timeout(Duration::from_millis(100))
                .map(|state| state.is_ready())
                .unwrap_or(false)
            {
                saw_ready = true;
            }
        }
        assert!(saw_ready, "health monitor did not observe a healthy daemon");

        supervisor.shutdown().expect("child shuts down gracefully");
        monitor
            .join()
            .expect("health monitor exits after supervised shutdown");
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn poll_detects_real_unexpected_child_exit_and_marks_failure() {
        let port = unused_loopback_port();
        let mut plan = sleep_process_plan(port, Duration::from_millis(100));
        plan.args = vec!["0".to_owned()];
        let supervisor = DaemonProcessSupervisor::new(plan).expect("supervisor is created");
        supervisor.launch().expect("short-lived child spawns");

        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let state = supervisor.poll_once();
            if matches!(state, DaemonLifecycleState::Failed { .. }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "child exit was not detected before the deadline; last state {state:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Failed { ref reason } if reason.contains("unexpectedly")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn spawn_failure_is_recorded_without_creating_a_process_handle() {
        let port = unused_loopback_port();
        let mut plan = DaemonLaunchPlan::new(
            "/opensui/definitely/missing-daemon-binary",
            DaemonBind::loopback(port),
            false,
            Duration::from_millis(10),
            "opensui-test-data",
        )
        .expect("missing-binary test plan is valid loopback");
        plan.args = vec![];
        let supervisor = DaemonProcessSupervisor::new(plan).expect("supervisor is created");
        assert!(matches!(
            supervisor.launch(),
            Err(DaemonProcessError::Spawn { .. })
        ));
        assert!(matches!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Failed { ref reason } if reason.contains("failed to spawn")
        ));
        supervisor
            .shutdown()
            .expect("failed supervisor shutdown is a no-op");
    }

    #[cfg(unix)]
    #[test]
    fn try_attach_existing_returns_false_without_spawning_on_closed_port() {
        let port = unused_loopback_port();
        let data_dir = test_data_dir("attach-only-closed", None);
        let supervisor =
            DaemonProcessSupervisor::new_attach_only(DaemonBind::loopback(port), &data_dir)
                .expect("attach-only supervisor accepts loopback bind");

        assert!(!supervisor
            .try_attach_existing()
            .expect("closed loopback port is non-fatal in attach-only mode"));
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        assert!(supervisor.lock_child().is_none());

        supervisor
            .shutdown()
            .expect("stopping an unattached supervisor is a no-op");
        let _ = std::fs::remove_dir_all(data_dir);
    }

    #[cfg(unix)]
    #[test]
    fn wait_until_ready_waits_for_token_and_health_then_reaps_only_spawned_child() {
        let data_dir = test_data_dir("wait-until-ready", None);
        let server = spawn_mock_daemon_server(TEST_DAEMON_TOKEN, TestAdoptionProofMode::Valid);
        let supervisor = DaemonProcessSupervisor::new(sleep_process_plan_with_data_dir(
            server.port,
            Duration::from_millis(200),
            &data_dir,
        ))
        .expect("supervisor accepts loopback plan");
        let pid = supervisor.launch().expect("real child process spawns");

        let token_path = crate::config::daemon_token_path(&data_dir);
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            crate::config::write_test_daemon_token(&token_path, &format!("{TEST_DAEMON_TOKEN}\n"));
        });

        let final_state = supervisor.wait_until_ready(Duration::from_millis(20));
        writer.join().expect("token writer thread finishes");
        assert_eq!(final_state, DaemonLifecycleState::Healthy { pid });

        supervisor
            .shutdown()
            .expect("spawned child shuts down and is reaped");
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        #[cfg(target_os = "linux")]
        assert!(!linux_process_exists(pid));
        let _ = std::fs::remove_dir_all(data_dir);
    }
}
