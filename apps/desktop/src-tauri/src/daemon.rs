use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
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
}

impl Default for GracefulShutdownPlan {
    fn default() -> Self {
        Self::new(DEFAULT_SHUTDOWN_GRACE)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DaemonLaunchPlan {
    pub program: String,
    pub args: Vec<String>,
    pub bind: DaemonBind,
    pub health_check_url: Url,
    pub shutdown_plan: GracefulShutdownPlan,
}

impl DaemonLaunchPlan {
    pub fn new(
        program: impl Into<String>,
        bind: DaemonBind,
        allow_non_loopback: bool,
        shutdown_grace: Duration,
    ) -> Result<Self, DaemonBindValidationError> {
        bind.validate(allow_non_loopback)?;
        let bind_authority = bind.authority();
        Ok(Self {
            program: program.into(),
            args: vec!["serve".to_owned(), "--bind".to_owned(), bind_authority],
            bind,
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
            Self::Stopped | Self::Launching | Self::Failed { .. } => None,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Healthy { .. })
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

    pub fn shutdown_steps(&self) -> &[ShutdownStep] {
        self.launch_plan.shutdown_plan.steps()
    }
}

impl Default for DaemonSupervisorModel {
    fn default() -> Self {
        Self::new(DaemonLaunchPlan::default())
    }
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
        assert_eq!(plan.program, "opensui");
        assert_eq!(plan.args, ["serve", "--bind", "127.0.0.1:4310"]);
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
}
