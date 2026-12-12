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
use crate::process::{container_launcher_env, run_process, run_process_streaming, SandboxStream};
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
    pub workspace_read_only: bool,
    pub cwd: PathBuf,
    pub command: String,
    pub env: BTreeMap<String, String>,
    pub network_policy: NetworkPolicy,
    pub resource_limits: ResourceLimits,
    pub cache_dirs: Vec<PathBuf>,
}

#[derive(Debug)]
struct ContainerEnvFile {
    path: PathBuf,
    len: u64,
}

impl ContainerEnvFile {
    fn create(env: &BTreeMap<String, String>) -> SandboxResult<Option<Self>> {
        if env.is_empty() {
            return Ok(None);
        }
        let mut contents = String::new();
        for (key, value) in env {
            validate_env_entry(key, value)?;
            contents.push_str(key);
            contents.push('=');
            contents.push_str(value);
            contents.push('\n');
        }

        let mut last_error = None;
        for _ in 0..8 {
            let path = std::env::temp_dir().join(format!(
                "opensui-container-env-{}.env",
                uuid::Uuid::new_v4().simple()
            ));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(mut file) => {
                    use std::io::Write;
                    file.write_all(contents.as_bytes())?;
                    file.sync_all()?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
                    }
                    return Ok(Some(Self {
                        path,
                        len: contents.len() as u64,
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_error = Some(err);
                }
                Err(err) => return Err(err.into()),
            }
        }
        Err(SandboxError::Io(last_error.unwrap_or_else(|| {
            std::io::Error::other("failed to allocate a unique container env file")
        })))
    }

    fn scrub_and_remove(&self) {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(&self.path) {
            let zeros = vec![0u8; self.len as usize];
            if file.write_all(&zeros).is_ok() {
                let _ = file.sync_all();
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for ContainerEnvFile {
    fn drop(&mut self) {
        self.scrub_and_remove();
    }
}

/// Prepared container runtime invocation. The env-file guard must remain alive until
/// the runtime process exits; dropping it scrubs and removes the private `0600` file.
#[derive(Debug)]
pub struct ContainerInvocation {
    args: Vec<OsString>,
    container_name: String,
    _env_file: Option<ContainerEnvFile>,
}

impl ContainerInvocation {
    pub fn args(&self) -> &[OsString] {
        &self.args
    }

    pub fn container_name(&self) -> &str {
        &self.container_name
    }
}

fn validate_env_entry(key: &str, value: &str) -> SandboxResult<()> {
    let valid_key = !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !key.chars().next().is_some_and(|ch| ch.is_ascii_digit());
    if !valid_key {
        return Err(SandboxError::InvalidSpec(
            "container environment variable key is not a safe shell-independent identifier"
                .to_string(),
        ));
    }
    if key.contains(['\n', '\r', '\0']) || value.contains(['\n', '\r', '\0']) {
        return Err(SandboxError::InvalidSpec(
            "container environment entries must not contain newlines or NUL bytes".to_string(),
        ));
    }
    Ok(())
}

fn validate_mount_path(path: &Path, label: &str) -> SandboxResult<String> {
    let Some(text) = path.as_os_str().to_str() else {
        return Err(SandboxError::InvalidPath(format!(
            "container {label} mount path is not valid UTF-8: {}",
            path.display()
        )));
    };
    if text.is_empty() || text.contains([',', '\n', '\r', '\0', '"']) {
        return Err(SandboxError::InvalidPath(format!(
            "container {label} mount path contains unsupported mount syntax characters: {}",
            path.display()
        )));
    }
    Ok(text.to_string())
}

fn bind_mount_arg(
    source: &Path,
    target: &Path,
    label: &str,
    read_only: bool,
) -> SandboxResult<OsString> {
    let source = validate_mount_path(source, label)?;
    let target = validate_mount_path(target, label)?;
    if read_only {
        Ok(OsString::from(format!(
            "type=bind,source={source},target={target},readonly"
        )))
    } else {
        Ok(OsString::from(format!(
            "type=bind,source={source},target={target}"
        )))
    }
}

fn validate_container_name(name: &str) -> SandboxResult<()> {
    let valid = !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'));
    if valid {
        Ok(())
    } else {
        Err(SandboxError::InvalidSpec(
            "container name contains unsupported characters".to_string(),
        ))
    }
}

/// Build a hardened rootless-container invocation. Secret-bearing environment values
/// are written to a private randomized `0600` env file and passed with `--env-file`;
/// they never appear in the container runtime's world-readable argv.
pub fn build_container_invocation(
    plan: &ContainerExecPlan,
    container_name: impl Into<String>,
) -> SandboxResult<ContainerInvocation> {
    let container_name = container_name.into();
    validate_container_name(&container_name)?;
    let _runtime = plan.runtime;
    let mut args = vec![
        OsString::from("run"),
        OsString::from("--rm"),
        OsString::from("--pull=never"),
        OsString::from("--name"),
        OsString::from(&container_name),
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

    match plan.network_policy.mode {
        NetworkMode::Disabled => {
            args.push(OsString::from("--network=none"));
        }
        NetworkMode::Allowlist => {
            return Err(SandboxError::InvalidSpec(
                "network allowlist enforcement is unsupported by this container backend; refusing advisory proxy-environment fallback".to_string(),
            ));
        }
        NetworkMode::Unrestricted => {}
    }

    args.extend([
        OsString::from("--tmpfs"),
        OsString::from("/tmp:rw,noexec,nosuid,size=256m"),
        OsString::from("--mount"),
        bind_mount_arg(
            &plan.workspace_root,
            Path::new(CONTAINER_WORKSPACE_ROOT),
            "workspace",
            plan.workspace_read_only,
        )?,
    ]);

    for cache_dir in &plan.cache_dirs {
        args.push(OsString::from("--mount"));
        args.push(bind_mount_arg(
            cache_dir,
            cache_dir,
            "cache",
            plan.workspace_read_only,
        )?);
    }

    let env_file = ContainerEnvFile::create(&plan.env)?;
    if let Some(env_file) = &env_file {
        args.push(OsString::from("--env-file"));
        args.push(env_file.path.clone().into_os_string());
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
    Ok(ContainerInvocation {
        args,
        container_name,
        _env_file: env_file,
    })
}

pub fn container_cwd(host_workspace: &Path, host_cwd: &Path) -> SandboxResult<PathBuf> {
    let relative = host_cwd.strip_prefix(host_workspace).map_err(|_| {
        SandboxError::InvalidPath(format!(
            "working directory {} is outside workspace {}",
            host_cwd.display(),
            host_workspace.display()
        ))
    })?;
    // Container targets are always POSIX paths inside the Linux OCI container,
    // regardless of host OS path separators.
    let mut container = String::from(CONTAINER_WORKSPACE_ROOT);
    for component in relative.components() {
        if let std::path::Component::Normal(part) = component {
            container.push('/');
            container.push_str(&part.to_string_lossy());
        }
    }
    Ok(PathBuf::from(container))
}

fn strip_verbatim_for_guard(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn host_paths_match(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn host_path_is_ancestor_or_equal(ancestor: &Path, descendant: &Path) -> bool {
    if host_paths_match(ancestor, descendant) {
        return true;
    }
    if cfg!(windows) {
        let mut d_comps = descendant.components();
        for a_comp in ancestor.components() {
            let Some(d_comp) = d_comps.next() else {
                return false;
            };
            let matches = a_comp
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&d_comp.as_os_str().to_string_lossy());
            if !matches {
                return false;
            }
        }
        true
    } else {
        descendant.starts_with(ancestor)
    }
}

/// Reject dangerous mount roots. Explicit cache subdirectories under `$HOME` / `%USERPROFILE%`
/// (for example `~/.opensui/caches/cargo`) are allowed; `$HOME` / `%USERPROFILE%`, an
/// ancestor of the user profile, filesystem/drive roots, OS system roots, or Docker sockets are not.
pub fn validate_cache_mount_root(root: &Path) -> SandboxResult<()> {
    let canonical_root =
        strip_verbatim_for_guard(&root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
    if canonical_root == Path::new("/var/run/docker.sock")
        || canonical_root == Path::new("/run/docker.sock")
    {
        return Err(SandboxError::InvalidSpec(
            "container cache mount must never be the Docker socket".to_string(),
        ));
    }

    if canonical_root.as_os_str().is_empty() || canonical_root.parent().is_none() {
        return Err(SandboxError::InvalidSpec(format!(
            "refusing container mount of filesystem root: {}",
            canonical_root.display()
        )));
    }

    let mut protected_roots: Vec<PathBuf> = Vec::new();
    for env_key in ["HOME", "USERPROFILE"] {
        if let Some(val) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let p = PathBuf::from(val);
            protected_roots.push(strip_verbatim_for_guard(&p.canonicalize().unwrap_or(p)));
        }
    }
    if let (Some(drive), Some(path)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
    {
        let mut combined = PathBuf::from(drive);
        combined.push(path);
        if combined.is_absolute() {
            protected_roots.push(strip_verbatim_for_guard(
                &combined.canonicalize().unwrap_or(combined),
            ));
        }
    }
    for home in protected_roots {
        if host_path_is_ancestor_or_equal(&canonical_root, &home) {
            return Err(SandboxError::InvalidSpec(format!(
                "refusing container mount that exposes home directory or an ancestor: {}",
                canonical_root.display()
            )));
        }
    }

    for system_env in [
        "SystemRoot",
        "WINDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ] {
        if let Some(val) = std::env::var_os(system_env).filter(|v| !v.is_empty()) {
            let p = PathBuf::from(val);
            let sys = strip_verbatim_for_guard(&p.canonicalize().unwrap_or(p));
            if host_path_is_ancestor_or_equal(&canonical_root, &sys) {
                return Err(SandboxError::InvalidSpec(format!(
                    "refusing container mount that exposes Windows system root: {}",
                    canonical_root.display()
                )));
            }
        }
    }

    Ok(())
}

fn new_container_name() -> String {
    format!("opensui-sbx-{}", uuid::Uuid::new_v4().simple())
}

async fn remove_timed_out_container(
    runtime: &Path,
    container_name: &str,
    launcher_env: &BTreeMap<String, String>,
) {
    let _ = run_process(
        runtime,
        [
            std::ffi::OsStr::new("rm"),
            std::ffi::OsStr::new("-f"),
            std::ffi::OsStr::new(container_name),
        ],
        Path::new("/"),
        launcher_env,
        Duration::from_secs(10),
        64 * 1024,
    )
    .await;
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
            workspace_read_only: lease.workspace_read_only,
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            resource_limits: lease.resource_limits.clone(),
            cache_dirs,
        };
        let container_name = new_container_name();
        let invocation = build_container_invocation(&plan, container_name)?;
        let program = self.runtime_probe.binary.path.clone().ok_or_else(|| {
            SandboxError::CapabilityUnavailable("container runtime path is missing".to_string())
        })?;
        let max_output = spec
            .max_output_bytes
            .unwrap_or(lease.resource_limits.max_output_bytes);
        let launcher_env = container_launcher_env();
        let raw = run_process_streaming(
            &program,
            invocation.args().iter().map(OsString::as_os_str),
            &lease.workspace_root,
            &launcher_env,
            spec.timeout,
            max_output,
            spec.stdin_text.map(String::into_bytes),
            on_output,
        )
        .await?;
        if raw.timed_out {
            remove_timed_out_container(&program, invocation.container_name(), &launcher_env).await;
        }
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
                "network allowlist enforcement is not implemented by this backend; allowlist requests fail closed rather than using advisory proxy environment variables".to_string(),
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
        if spec.network_policy.mode == NetworkMode::Allowlist {
            return Err(SandboxError::InvalidSpec(
                "network allowlist enforcement is unsupported by Tier 2 containers; refusing advisory proxy-environment fallback".to_string(),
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
            workspace_read_only: lease.workspace_read_only,
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            resource_limits: lease.resource_limits.clone(),
            cache_dirs,
        };
        let container_name = new_container_name();
        let invocation = build_container_invocation(&plan, container_name)?;
        let program = self.runtime_probe.binary.path.clone().ok_or_else(|| {
            SandboxError::CapabilityUnavailable("container runtime path is missing".to_string())
        })?;
        let max_output = spec
            .max_output_bytes
            .unwrap_or(lease.resource_limits.max_output_bytes);
        let launcher_env = container_launcher_env();
        let raw = run_process(
            &program,
            invocation.args().iter().map(OsString::as_os_str),
            &lease.workspace_root,
            &launcher_env,
            spec.timeout,
            max_output,
        )
        .await?;
        if raw.timed_out {
            remove_timed_out_container(&program, invocation.container_name(), &launcher_env).await;
        }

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
            workspace_read_only: false,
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

    fn invocation_args(plan: &ContainerExecPlan) -> (ContainerInvocation, Vec<String>) {
        let invocation = build_container_invocation(plan, "opensui-sbx-test").unwrap();
        let args = strings(invocation.args());
        (invocation, args)
    }

    #[test]
    fn container_arguments_are_hardened() {
        let (_invocation, args) = invocation_args(&plan(NetworkPolicy::disabled()));
        for required in [
            "run",
            "--rm",
            "--pull=never",
            "--name",
            "opensui-sbx-test",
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
            "type=bind,source=/work/repo,target=/workspace",
            "type=bind,source=/cache/cargo,target=/cache/cargo",
            "--env-file",
            "--workdir",
            "/workspace/crates/app",
            "docker.io/library/rust:1.82",
        ] {
            assert!(args.iter().any(|arg| arg == required), "missing {required}");
        }
        assert!(!args.iter().any(|arg| arg.contains("docker.sock")));
        assert!(!args.iter().any(|arg| arg == "--env"));
    }

    #[test]
    fn environment_file_is_private_scrubbed_and_kept_out_of_argv() {
        let mut plan = plan(NetworkPolicy::disabled());
        plan.env.insert(
            "OPENSUI_MCP_TOKEN".to_string(),
            "secret-token-must-not-be-argv".to_string(),
        );
        let invocation = build_container_invocation(&plan, "opensui-sbx-test").unwrap();
        let args = strings(invocation.args());
        assert!(args.iter().any(|arg| arg == "--env-file"));
        assert!(!args
            .iter()
            .any(|arg| arg.contains("secret-token-must-not-be-argv")));
        assert!(!args.iter().any(|arg| arg.contains("OPENSUI_MCP_TOKEN=")));
        let env_file = invocation._env_file.as_ref().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&env_file.path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let path = env_file.path.clone();
        assert!(path.exists());
        drop(invocation);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn caller_supplied_container_host_variables_are_excluded_from_env_file() {
        let tmp = tempfile::tempdir().unwrap();
        let mut spec = ExecSpec::new("true");
        spec.env.insert(
            "DOCKER_HOST".to_string(),
            "unix:///host-control".to_string(),
        );
        spec.env.insert(
            "CONTAINER_HOST".to_string(),
            "unix:///host-control".to_string(),
        );
        let scrubbed = crate::backend::execution_environment(
            &SharedToolchainCachePool::new(tmp.path().join("caches")),
            &spec,
        )
        .await
        .unwrap();
        assert!(!scrubbed.contains_key("DOCKER_HOST"));
        assert!(!scrubbed.contains_key("CONTAINER_HOST"));

        let mut plan = plan(NetworkPolicy::disabled());
        plan.env = scrubbed;
        let invocation = build_container_invocation(&plan, "opensui-sbx-test").unwrap();
        let env_file = invocation._env_file.as_ref().unwrap();
        let contents = std::fs::read_to_string(&env_file.path).unwrap();
        assert!(!contents.contains("DOCKER_HOST"));
        assert!(!contents.contains("CONTAINER_HOST"));
        assert!(!contents.contains("host-control"));
    }

    #[test]
    fn invalid_environment_entries_are_rejected() {
        for (key, value) in [
            ("BAD-KEY", "value"),
            ("1BAD", "value"),
            ("GOOD", "line1\nline2"),
            ("GOOD", "nul\0byte"),
        ] {
            let mut plan = plan(NetworkPolicy::disabled());
            plan.env.insert(key.to_string(), value.to_string());
            assert!(
                build_container_invocation(&plan, "opensui-sbx-test").is_err(),
                "{key}={value}"
            );
        }
    }

    #[test]
    fn allowlist_fails_closed_even_when_proxy_is_configured() {
        for proxy in [None, Some("http://egress-proxy:8080".to_string())] {
            let err = build_container_invocation(
                &plan(NetworkPolicy::allowlist(
                    vec!["github.com".to_string()],
                    proxy,
                )),
                "opensui-sbx-test",
            )
            .unwrap_err();
            assert!(err.to_string().contains("allowlist"));
        }
    }

    #[test]
    fn structured_mounts_allow_colons_and_reject_mount_syntax_metacharacters() {
        let mut colon_plan = plan(NetworkPolicy::disabled());
        colon_plan.workspace_root = PathBuf::from("/work/repo:with-colon");
        colon_plan.cwd = colon_plan.workspace_root.clone();
        colon_plan.cache_dirs = vec![PathBuf::from("/cache/cargo:with-colon")];
        let (_invocation, args) = invocation_args(&colon_plan);
        assert!(args
            .iter()
            .any(|arg| arg == "type=bind,source=/work/repo:with-colon,target=/workspace"));

        let mut invalid_plan = plan(NetworkPolicy::disabled());
        invalid_plan.cache_dirs = vec![PathBuf::from("/cache/bad,comma")];
        assert!(build_container_invocation(&invalid_plan, "opensui-sbx-test").is_err());
        invalid_plan.cache_dirs = vec![PathBuf::from("/cache/bad\nnewline")];
        assert!(build_container_invocation(&invalid_plan, "opensui-sbx-test").is_err());
    }

    #[test]
    fn home_or_home_ancestor_mount_root_is_rejected() {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .expect("HOME or USERPROFILE should be set");
        let home_path = PathBuf::from(&home);
        assert!(validate_cache_mount_root(&home_path).is_err());
        if let Some(parent) = home_path.parent() {
            assert!(validate_cache_mount_root(parent).is_err());
        }
        assert!(validate_cache_mount_root(Path::new("/")).is_err());
        if let Some(sys_root) = std::env::var_os("SystemRoot") {
            assert!(validate_cache_mount_root(Path::new(&sys_root)).is_err());
        }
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

    #[test]
    fn workspace_read_only_mounts_workspace_and_caches_readonly() {
        let mut ro_plan = plan(NetworkPolicy::disabled());
        ro_plan.workspace_read_only = true;
        let (_invocation, args) = invocation_args(&ro_plan);
        assert!(args
            .iter()
            .any(|arg| arg == "type=bind,source=/work/repo,target=/workspace,readonly"));
        assert!(args
            .iter()
            .any(|arg| arg == "type=bind,source=/cache/cargo,target=/cache/cargo,readonly"));
    }
}
