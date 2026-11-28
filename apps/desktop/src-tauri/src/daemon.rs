use serde::{Deserialize, Serialize};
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
pub const MAX_HEALTH_ATTEMPTS: u8 = 20;
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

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
    if cfg!(windows) {
        "opensui.exe"
    } else {
        "opensui"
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

    let binary_name = opensui_cli_binary_name();
    if let Some(executable) = executable_path {
        if let Some(parent) = executable.parent() {
            let sibling = parent.join(binary_name);
            if sibling.is_file() {
                let sibling = normalize_path_lexically(&sibling);
                return Ok(DaemonBinaryResolution {
                    binary: sibling.to_string_lossy().into_owned(),
                    source: DaemonBinarySource::Sibling,
                });
            }
        }
    }

    for (candidate, source) in workspace_binary_candidates(executable_path, current_dir) {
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

fn workspace_binary_candidates(
    executable_path: Option<&Path>,
    current_dir: Option<&Path>,
) -> Vec<(PathBuf, DaemonBinarySource)> {
    let binary_name = opensui_cli_binary_name();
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
        Err(_) => DaemonProbeOutcome::Unreachable,
    }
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

    pub fn launch_or_adopt(&self) -> Result<DaemonAttachOutcome, DaemonProcessError> {
        self.lock_model().begin_launch()?;
        match probe_existing_daemon(
            &self.launch_plan.health_check_url,
            crate::loopback_http::LOOPBACK_HTTP_TIMEOUT,
        ) {
            DaemonProbeOutcome::HealthyOpenSui => {
                self.lock_model().mark_adopted()?;
                Ok(DaemonAttachOutcome::Adopted)
            }
            DaemonProbeOutcome::UnrecognizedService => {
                let reason =
                    "loopback daemon endpoint is already occupied by an unrecognized service";
                self.lock_model().mark_failed(reason);
                Err(DaemonProcessError::EndpointOccupiedByUnrecognizedService)
            }
            DaemonProbeOutcome::Unreachable => {
                self.spawn_after_begin().map(DaemonAttachOutcome::Spawned)
            }
        }
    }

    fn spawn_after_begin(&self) -> Result<u32, DaemonProcessError> {
        let spawn_result = Command::new(&self.launch_plan.binary)
            .args(&self.launch_plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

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

        let healthy = crate::loopback_http::get(
            &self.launch_plan.health_check_url,
            crate::loopback_http::LOOPBACK_HTTP_TIMEOUT,
        )
        .map(|response| is_opensui_health_response(&response))
        .unwrap_or(false);

        let mut model = self.lock_model();
        let _ = model.record_health_check(healthy);
        model.state.clone()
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
    }

    #[test]
    fn ipv6_loopback_is_accepted_and_bracketed_in_health_url() {
        let bind = DaemonBind::ipv6_loopback(4310);
        bind.validate(false).expect("IPv6 loopback is valid");
        assert_eq!(bind.health_check_url().as_str(), "http://[::1]:4310/health");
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

    #[cfg(unix)]
    fn unused_loopback_port() -> u16 {
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("test loopback listener binds")
            .local_addr()
            .expect("test listener address is available")
            .port()
    }

    #[cfg(unix)]
    fn sleep_process_plan(port: u16, grace: Duration) -> DaemonLaunchPlan {
        let mut plan = DaemonLaunchPlan::new(
            "/bin/sleep",
            DaemonBind::loopback(port),
            false,
            grace,
            "opensui-test-data",
        )
        .expect("test process plan is valid loopback");
        plan.args = vec!["30".to_owned()];
        plan
    }

    #[cfg(unix)]
    fn spawn_test_health_server() -> (u16, Arc<std::sync::atomic::AtomicBool>, JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;

        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("test health server binds");
        listener
            .set_nonblocking(true)
            .expect("test health server is nonblocking");
        let port = listener
            .local_addr()
            .expect("test health server address is available")
            .port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buffer = [0_u8; 1024];
                        let _ = stream.read(&mut buffer);
                        let body = r#"{"service":"opensui-server","status":"ok"}"#;
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        (port, stop, handle)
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
        let (port, stop_server, server_handle) = spawn_test_health_server();
        let supervisor =
            DaemonProcessSupervisor::new(sleep_process_plan(port, Duration::from_millis(100)))
                .expect("process supervisor accepts loopback plan");

        let outcome = supervisor
            .launch_or_adopt()
            .expect("healthy OpenSUI daemon is adopted");
        assert_eq!(outcome, DaemonAttachOutcome::Adopted);
        assert!(matches!(
            supervisor.lifecycle(),
            DaemonLifecycleState::Adopted {
                healthy: true,
                consecutive_failures: 0
            }
        ));

        supervisor
            .shutdown()
            .expect("adopted daemon is detached without being killed");
        assert_eq!(supervisor.lifecycle(), DaemonLifecycleState::Stopped);
        stop_server.store(true, std::sync::atomic::Ordering::SeqCst);
        server_handle.join().expect("test health server stops");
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

        let (port, stop_server, server_handle) = spawn_test_health_server();
        let supervisor = Arc::new(
            DaemonProcessSupervisor::new(sleep_process_plan(port, Duration::from_millis(200)))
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

        stop_server.store(true, std::sync::atomic::Ordering::SeqCst);
        server_handle.join().expect("test health server stops");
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
}
