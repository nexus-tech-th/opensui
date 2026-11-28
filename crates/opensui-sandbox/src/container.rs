use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use opensui_protocol::SandboxTier;
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use opensui_worktree::SharedToolchainCachePool;
use serde::{Deserialize, Serialize};

use crate::backend::{
    cache_pool_for_lease, enforce_risk_decision, exec_result_from_raw, execution_environment,
    probe_binary, resolve_cwd, resolve_workspace_path, shared_cache_mounts, write_file_no_follow,
    BinaryProbe, ExecResult, ExecSpec, NetworkMode, NetworkPolicy, ResourceLimits, SandboxBackend,
    SandboxBackendKind, SandboxCapabilities, SandboxLease, SandboxSpec,
};
use crate::error::{SandboxError, SandboxResult};
use crate::process::{run_process, run_process_streaming, safe_inherited_env, SandboxStream};
use crate::trust::SandboxUnavailable;

pub const CONTAINER_WORKSPACE_ROOT: &str = "/workspace";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerRuntimeKind {
    Docker,
    Podman,
}

impl ContainerRuntimeKind {
    pub fn binary_name(&self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerRuntimeProbe {
    pub kind: ContainerRuntimeKind,
    pub binary: BinaryProbe,
    pub daemon_available: bool,
    pub rootless: Option<bool>,
    pub details: Option<String>,
}

impl ContainerRuntimeProbe {
    pub fn usable(&self) -> bool {
        self.binary.available && self.daemon_available && self.rootless == Some(true)
    }

    pub fn unavailable(kind: ContainerRuntimeKind, details: impl Into<String>) -> Self {
        Self {
            kind,
            binary: BinaryProbe::unavailable(kind.binary_name(), details.into()),
            daemon_available: false,
            rootless: None,
            details: None,
        }
    }
}

pub async fn probe_container_runtime(kind: ContainerRuntimeKind) -> ContainerRuntimeProbe {
    let binary = probe_binary(kind.binary_name(), &["--version"]).await;
    if !binary.available {
        return ContainerRuntimeProbe {
            kind,
            binary,
            daemon_available: false,
            rootless: None,
            details: Some("container runtime binary is unavailable".to_string()),
        };
    }

    let path = binary.path.clone().expect("available probe has path");
    let format_arg = match kind {
        ContainerRuntimeKind::Podman => "{{.Host.Security.Rootless}}",
        ContainerRuntimeKind::Docker => "{{json .SecurityOptions}}",
    };
    let info = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::process::Command::new(path)
            .args(["info", "--format", format_arg])
            .output(),
    )
    .await;

    match info {
        Ok(Ok(output)) if output.status.success() => {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .to_lowercase();
            let trimmed = text.trim();
            let rootless = if trimmed == "true" || trimmed.contains("rootless") {
                Some(true)
            } else if trimmed == "false" {
                Some(false)
            } else {
                None
            };
            ContainerRuntimeProbe {
                kind,
                binary,
                daemon_available: true,
                rootless,
                details: None,
            }
        }
        Ok(Ok(output)) => ContainerRuntimeProbe {
            kind,
            binary,
            daemon_available: false,
            rootless: None,
            details: Some(format!(
                "container daemon info exited with status {}",
                output.status.code().unwrap_or(-1)
            )),
        },
        Ok(Err(err)) => ContainerRuntimeProbe {
            kind,
            binary,
            daemon_available: false,
            rootless: None,
            details: Some(format!("container daemon info failed: {err}")),
        },
        Err(_) => ContainerRuntimeProbe {
            kind,
            binary,
            daemon_available: false,
            rootless: None,
            details: Some("container daemon info timed out".to_string()),
        },
    }
}

#[derive(Debug, Clone)]
pub struct ContainerExecPlan {
    pub runtime: ContainerRuntimeKind,
    pub image: String,
    pub workspace_root: PathBuf,
    pub cwd: PathBuf,
    pub command: String,
    pub env: BTreeMap<String, String>,
    pub network_policy: NetworkPolicy,
    pub resource_limits: ResourceLimits,
    pub cache_dirs: Vec<PathBuf>,
}

/// Build hardened rootless-container execution arguments. The host Docker socket
/// and host `$HOME` are never mounted; only the workspace and explicit cache
/// subdirectories are writable mounts.
pub fn build_container_args(plan: &ContainerExecPlan) -> SandboxResult<Vec<OsString>> {
    let _runtime = plan.runtime;
    let mut args = vec![
        OsString::from("run"),
        OsString::from("--rm"),
        OsString::from("--pull=never"),
        OsString::from("--read-only"),
        OsString::from("--cap-drop=ALL"),
        OsString::from("--security-opt=no-new-privileges"),
        OsString::from("--cpus"),
        OsString::from(plan.resource_limits.cpus.to_string()),
        OsString::from("--memory"),
        OsString::from(format!("{}m", plan.resource_limits.memory_mb)),
        OsString::from("--pids-limit"),
        OsString::from(plan.resource_limits.pids_limit.to_string()),
    ];

    let mut proxied_network = false;
    match plan.network_policy.mode {
        NetworkMode::Disabled => {
            args.push(OsString::from("--network=none"));
        }
        NetworkMode::Allowlist => {
            if plan.network_policy.egress_proxy.is_some() {
                proxied_network = true;
            } else {
                // Fail closed when no egress proxy exists to enforce the allowlist.
                args.push(OsString::from("--network=none"));
            }
        }
        NetworkMode::Unrestricted => {}
    }

    args.extend([
        OsString::from("--tmpfs"),
        OsString::from("/tmp:rw,noexec,nosuid,size=256m"),
        OsString::from("--volume"),
        OsString::from(format!(
            "{}:{CONTAINER_WORKSPACE_ROOT}:rw",
            plan.workspace_root.display()
        )),
    ]);

    for cache_dir in &plan.cache_dirs {
        args.push(OsString::from("--volume"));
        args.push(OsString::from(format!(
            "{}:{}:rw",
            cache_dir.display(),
            cache_dir.display()
        )));
    }

    for (key, value) in &plan.env {
        args.push(OsString::from("--env"));
        args.push(OsString::from(format!("{key}={value}")));
    }

    if proxied_network {
        if let Some(proxy) = &plan.network_policy.egress_proxy {
            for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
                args.push(OsString::from("--env"));
                args.push(OsString::from(format!("{key}={proxy}")));
            }
        }
    }

    let container_cwd = container_cwd(&plan.workspace_root, &plan.cwd)?;
    args.extend([
        OsString::from("--workdir"),
        container_cwd.into_os_string(),
        OsString::from(&plan.image),
        OsString::from("/bin/sh"),
        OsString::from("-c"),
        OsString::from(&plan.command),
    ]);
    Ok(args)
}

pub fn container_cwd(host_workspace: &Path, host_cwd: &Path) -> SandboxResult<PathBuf> {
    let relative = host_cwd.strip_prefix(host_workspace).map_err(|_| {
        SandboxError::InvalidPath(format!(
            "working directory {} is outside workspace {}",
            host_cwd.display(),
            host_workspace.display()
        ))
    })?;
    let mut container = PathBuf::from(CONTAINER_WORKSPACE_ROOT);
    if !relative.as_os_str().is_empty() {
        container.push(relative);
    }
    Ok(container)
}

/// Reject dangerous mount roots. Explicit cache subdirectories under `$HOME`
/// (for example `~/.opensui/caches/cargo`) are allowed; `$HOME` itself or an
/// ancestor of `$HOME` is not.
pub fn validate_cache_mount_root(root: &Path) -> SandboxResult<()> {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if canonical_root == Path::new("/var/run/docker.sock")
        || canonical_root == Path::new("/run/docker.sock")
    {
        return Err(SandboxError::InvalidSpec(
            "container cache mount must never be the Docker socket".to_string(),
        ));
    }

    if let Ok(home) = std::env::var("HOME") {
        let home_path = PathBuf::from(home);
        let canonical_home = home_path.canonicalize().unwrap_or(home_path);
        if canonical_root == canonical_home || canonical_home.starts_with(&canonical_root) {
            return Err(SandboxError::InvalidSpec(format!(
                "refusing container mount that exposes $HOME or an ancestor: {}",
                canonical_root.display()
            )));
        }
    }
    Ok(())
}

/// Tier 2 rootless container backend for untrusted/semi-trusted verification.
pub struct Tier2RootlessContainerBackend {
    runtime_probe: ContainerRuntimeProbe,
    cache_pool: SharedToolchainCachePool,
    redaction: RedactionRegistry,
}

impl Tier2RootlessContainerBackend {
    pub fn new(
        runtime_probe: ContainerRuntimeProbe,
        cache_pool: SharedToolchainCachePool,
        redaction: RedactionRegistry,
    ) -> Self {
        Self {
            runtime_probe,
            cache_pool,
            redaction,
        }
    }

    pub async fn detect(
        cache_pool: SharedToolchainCachePool,
        redaction: RedactionRegistry,
    ) -> SandboxResult<Self> {
        let (podman, docker) = tokio::join!(
            probe_container_runtime(ContainerRuntimeKind::Podman),
            probe_container_runtime(ContainerRuntimeKind::Docker)
        );
        let probe = if podman.usable() {
            podman
        } else if docker.usable() {
            docker
        } else {
            return Err(SandboxError::CapabilityUnavailable(format!(
                "no usable rootless container runtime: podman={:?}, docker={:?}",
                podman.details, docker.details
            )));
        };
        Ok(Self::new(probe, cache_pool, redaction))
    }

    fn unavailable_error(&self, spec: &SandboxSpec, reason: String) -> SandboxError {
        SandboxUnavailable::RequireApprovalOrBlock {
            trust_state: spec.repo_trust_state,
            requested_tier: spec.requested_tier,
            required_tier: SandboxTier::Tier2RootlessContainer,
            reason,
        }
        .into()
    }
}

impl Tier2RootlessContainerBackend {
    /// Execute inside the same rootless container as `exec`, while streaming
    /// stdout/stderr chunks to the caller as they arrive.
    pub async fn exec_streaming<F>(
        &self,
        lease: &SandboxLease,
        spec: ExecSpec,
        on_output: F,
    ) -> SandboxResult<ExecResult>
    where
        F: Fn(SandboxStream, &[u8]) + Send + Sync + 'static,
    {
        let decision = CommandRiskClassifier::classify(
            &spec.command,
            SandboxTier::Tier2RootlessContainer,
            &self.redaction,
        );
        enforce_risk_decision(&decision, spec.approval_id.as_deref())?;
        let image = lease.container_image.clone().ok_or_else(|| {
            SandboxError::InvalidSpec(
                "sandbox lease does not contain a container image".to_string(),
            )
        })?;
        let cwd = resolve_cwd(&lease.workspace_root, spec.cwd.as_deref())?;
        let cache_pool = cache_pool_for_lease(&self.cache_pool, lease);
        validate_cache_mount_root(cache_pool.root_dir())?;
        let env = execution_environment(&cache_pool, &spec).await?;
        let cache_dirs = shared_cache_mounts(cache_pool.root_dir())
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
        let plan = ContainerExecPlan {
            runtime: self.runtime_probe.kind,
            image,
            workspace_root: lease.workspace_root.clone(),
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            resource_limits: lease.resource_limits.clone(),
            cache_dirs,
        };
        let args = build_container_args(&plan)?;
        let program = self.runtime_probe.binary.path.clone().ok_or_else(|| {
            SandboxError::CapabilityUnavailable("container runtime path is missing".to_string())
        })?;
        let max_output = spec
            .max_output_bytes
            .unwrap_or(lease.resource_limits.max_output_bytes);
        let outer_env = safe_inherited_env();
        let raw = run_process_streaming(
            &program,
            args.iter().map(OsString::as_os_str),
            &lease.workspace_root,
            &outer_env,
            spec.timeout,
            max_output,
            spec.stdin_text.map(String::into_bytes),
            on_output,
        )
        .await?;
        Ok(exec_result_from_raw(decision, raw, &self.redaction))
    }
}

#[async_trait]
impl SandboxBackend for Tier2RootlessContainerBackend {
    fn tier(&self) -> SandboxTier {
        SandboxTier::Tier2RootlessContainer
    }

    fn capabilities(&self) -> SandboxCapabilities {
        let rootless_label = match self.runtime_probe.rootless {
            Some(true) => "rootless",
            Some(false) => "not confirmed rootless",
            None => "rootless status unknown",
        };
        SandboxCapabilities {
            backend: SandboxBackendKind::RootlessContainer,
            tier: SandboxTier::Tier2RootlessContainer,
            available: self.runtime_probe.usable(),
            honest_label: format!(
                "Tier 2 {} container isolation ({rootless_label})",
                self.runtime_probe.kind.as_str()
            ),
            filesystem_isolation: true,
            process_isolation: true,
            network_isolation: true,
            network_policy_enforcement: false,
            resource_limits: true,
            shared_cache_mounts: true,
            browser_automation: false,
            android_emulator: false,
            ios_simulator: false,
            screenshots: false,
            recording: false,
            probes: vec![self.runtime_probe.binary.clone()],
            limitations: vec![
                "containers share the host kernel; use Tier 3 for hostile multi-tenant workloads".to_string(),
                "network allowlists require a correctly configured egress proxy in the runtime network path; proxy environment variables alone are advisory".to_string(),
                "Docker socket and host $HOME are never mounted".to_string(),
            ],
        }
    }

    async fn prepare(&self, spec: SandboxSpec) -> SandboxResult<SandboxLease> {
        if spec.requested_tier != SandboxTier::Tier2RootlessContainer {
            return Err(SandboxError::InvalidSpec(format!(
                "Tier2RootlessContainerBackend cannot satisfy requested tier {:?}",
                spec.requested_tier
            )));
        }
        if !self.runtime_probe.binary.available || !self.runtime_probe.daemon_available {
            return Err(self.unavailable_error(
                &spec,
                self.runtime_probe.details.clone().unwrap_or_else(|| {
                    "container runtime capability probe is unavailable".to_string()
                }),
            ));
        }
        if self.runtime_probe.rootless != Some(true) {
            return Err(self.unavailable_error(
                &spec,
                format!(
                    "{} runtime is not confirmed rootless; refusing Tier 2 execution",
                    self.runtime_probe.kind.as_str()
                ),
            ));
        }
        if spec
            .container_image
            .as_deref()
            .is_none_or(|image| image.trim().is_empty())
        {
            return Err(SandboxError::InvalidSpec(
                "Tier 2 execution requires an explicit container image".to_string(),
            ));
        }
        if spec.network_policy.mode == NetworkMode::Allowlist
            && spec.network_policy.allowlist.is_empty()
        {
            return Err(SandboxError::InvalidSpec(
                "network allowlist mode requires at least one destination".to_string(),
            ));
        }
        if let Some(root) = &spec.shared_cache_root {
            validate_cache_mount_root(root)?;
        } else {
            validate_cache_mount_root(self.cache_pool.root_dir())?;
        }
        if !spec.workspace_root.is_dir() {
            return Err(SandboxError::InvalidPath(format!(
                "workspace {} is not a directory",
                spec.workspace_root.display()
            )));
        }
        let workspace = spec.workspace_root.canonicalize()?;
        Ok(SandboxLease::new(
            &spec,
            SandboxBackendKind::RootlessContainer,
            workspace,
        ))
    }

    async fn exec(&self, lease: &SandboxLease, spec: ExecSpec) -> SandboxResult<ExecResult> {
        let decision = CommandRiskClassifier::classify(
            &spec.command,
            SandboxTier::Tier2RootlessContainer,
            &self.redaction,
        );
        enforce_risk_decision(&decision, spec.approval_id.as_deref())?;

        let image = lease.container_image.clone().ok_or_else(|| {
            SandboxError::InvalidSpec(
                "sandbox lease does not contain a container image".to_string(),
            )
        })?;
        let cwd = resolve_cwd(&lease.workspace_root, spec.cwd.as_deref())?;
        let cache_pool = cache_pool_for_lease(&self.cache_pool, lease);
        validate_cache_mount_root(cache_pool.root_dir())?;
        let env = execution_environment(&cache_pool, &spec).await?;
        let cache_dirs = shared_cache_mounts(cache_pool.root_dir())
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
        let plan = ContainerExecPlan {
            runtime: self.runtime_probe.kind,
            image,
            workspace_root: lease.workspace_root.clone(),
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            resource_limits: lease.resource_limits.clone(),
            cache_dirs,
        };
        let args = build_container_args(&plan)?;
        let program = self.runtime_probe.binary.path.clone().ok_or_else(|| {
            SandboxError::CapabilityUnavailable("container runtime path is missing".to_string())
        })?;
        let max_output = spec
            .max_output_bytes
            .unwrap_or(lease.resource_limits.max_output_bytes);
        let outer_env = safe_inherited_env();
        let raw = run_process(
            &program,
            args.iter().map(OsString::as_os_str),
            &lease.workspace_root,
            &outer_env,
            spec.timeout,
            max_output,
        )
        .await?;

        Ok(exec_result_from_raw(decision, raw, &self.redaction))
    }

    async fn read_file(&self, lease: &SandboxLease, path: &Path) -> SandboxResult<Vec<u8>> {
        let resolved = resolve_workspace_path(&lease.workspace_root, path, false)?;
        Ok(tokio::fs::read(resolved).await?)
    }

    async fn write_file(
        &self,
        lease: &SandboxLease,
        path: &Path,
        bytes: &[u8],
    ) -> SandboxResult<()> {
        let resolved = resolve_workspace_path(&lease.workspace_root, path, true)?;
        write_file_no_follow(&resolved, bytes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(network_policy: NetworkPolicy) -> ContainerExecPlan {
        let mut env = BTreeMap::new();
        env.insert("CARGO_HOME".to_string(), "/cache/cargo".to_string());
        ContainerExecPlan {
            runtime: ContainerRuntimeKind::Podman,
            image: "docker.io/library/rust:1.82".to_string(),
            workspace_root: PathBuf::from("/work/repo"),
            cwd: PathBuf::from("/work/repo/crates/app"),
            command: "cargo test".to_string(),
            env,
            network_policy,
            resource_limits: ResourceLimits {
                cpus: 1.5,
                memory_mb: 1024,
                pids_limit: 128,
                max_output_bytes: 1024,
            },
            cache_dirs: vec![PathBuf::from("/cache/cargo")],
        }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn container_arguments_are_hardened() {
        let args = strings(&build_container_args(&plan(NetworkPolicy::disabled())).unwrap());
        for required in [
            "run",
            "--rm",
            "--pull=never",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--cpus",
            "1.5",
            "--memory",
            "1024m",
            "--pids-limit",
            "128",
            "--network=none",
            "/work/repo:/workspace:rw",
            "/cache/cargo:/cache/cargo:rw",
            "--workdir",
            "/workspace/crates/app",
            "docker.io/library/rust:1.82",
        ] {
            assert!(args.iter().any(|arg| arg == required), "missing {required}");
        }
        assert!(!args.iter().any(|arg| arg.contains("docker.sock")));
    }

    #[test]
    fn allowlist_without_proxy_fails_closed_to_network_none() {
        let args = strings(
            &build_container_args(&plan(NetworkPolicy::allowlist(
                vec!["github.com".to_string()],
                None,
            )))
            .unwrap(),
        );
        assert!(args.iter().any(|arg| arg == "--network=none"));
    }

    #[test]
    fn allowlist_with_proxy_uses_egress_proxy_env_and_no_direct_none() {
        let args = strings(
            &build_container_args(&plan(NetworkPolicy::allowlist(
                vec!["github.com".to_string()],
                Some("http://egress-proxy:8080".to_string()),
            )))
            .unwrap(),
        );
        assert!(!args.iter().any(|arg| arg == "--network=none"));
        assert!(args
            .iter()
            .any(|arg| arg == "HTTPS_PROXY=http://egress-proxy:8080"));
    }

    #[test]
    fn home_or_home_ancestor_mount_root_is_rejected() {
        let home = std::env::var("HOME").unwrap();
        assert!(validate_cache_mount_root(Path::new(&home)).is_err());
        assert!(validate_cache_mount_root(Path::new("/")).is_err());
    }

    #[tokio::test]
    async fn missing_container_runtime_fails_closed_with_require_approval_or_block() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let probe = ContainerRuntimeProbe::unavailable(ContainerRuntimeKind::Podman, "missing");
        let backend = Tier2RootlessContainerBackend::new(
            probe,
            SharedToolchainCachePool::new(tmp.path().join("caches")),
            RedactionRegistry::new(),
        );
        let mut spec = SandboxSpec::new(
            "missing-runtime",
            &workspace,
            SandboxTier::Tier2RootlessContainer,
        );
        spec.container_image = Some("docker.io/library/alpine:3".to_string());
        let err = backend.prepare(spec).await.unwrap_err();
        assert!(matches!(err, SandboxError::Unavailable(_)));
        assert!(err
            .to_string()
            .contains("requires approval or must be blocked"));
    }
}
