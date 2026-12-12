use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use opensui_protocol::{CommandRiskDecision, RiskLevel, SandboxTier};
use opensui_vault::RedactionRegistry;
use opensui_worktree::SharedToolchainCachePool;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::artifacts::ArtifactRef;
use crate::error::{SandboxError, SandboxResult};
use crate::process::{safe_inherited_env, RawProcessOutput};
use crate::trust::RepoTrustState;

/// Resolve the host shell used by the explicitly trusted Tier 0 backend. Unix keeps
/// POSIX `/bin/sh -c` semantics unchanged; Windows uses the host `ComSpec` command
/// processor with `/D /S /C` so Tier 0 remains functional without pretending that
/// either shell is a security boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellCommandInvocation {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    /// Pre-quoted trailing argument passed via `CommandExt::raw_arg` on Windows `cmd.exe /D /S /C`.
    pub(crate) raw_windows_arg: Option<String>,
}

/// Validate and wrap a Windows `cmd.exe /D /S /C` command line in outer double quotes
/// without MSVC `CommandLineToArgvW` backslash-escaping inner quotes.
#[cfg(any(windows, test))]
pub(crate) fn format_windows_cmd_raw_arg(command: &str) -> SandboxResult<String> {
    if command.contains(['\0', '\r', '\n']) {
        return Err(SandboxError::InvalidSpec(
            "Windows cmd.exe shell command must not contain NUL, CR, or LF characters".to_string(),
        ));
    }
    Ok(format!("\"{command}\""))
}

pub(crate) fn host_shell_invocation(command: &str) -> SandboxResult<ShellCommandInvocation> {
    #[cfg(unix)]
    {
        if command.contains('\0') {
            return Err(SandboxError::InvalidSpec(
                "shell command must not contain NUL bytes".to_string(),
            ));
        }
        Ok(ShellCommandInvocation {
            program: PathBuf::from("/bin/sh"),
            args: vec![OsString::from("-c"), OsString::from(command)],
            raw_windows_arg: None,
        })
    }
    #[cfg(windows)]
    {
        let program = std::env::var_os("ComSpec")
            .or_else(|| std::env::var_os("COMSPEC"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        let raw_arg = format_windows_cmd_raw_arg(command)?;
        Ok(ShellCommandInvocation {
            program,
            args: vec![
                OsString::from("/D"),
                OsString::from("/S"),
                OsString::from("/C"),
            ],
            raw_windows_arg: Some(raw_arg),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackendKind {
    LocalProcess,
    LinuxBubblewrap,
    RootlessContainer,
}

impl SandboxBackendKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LocalProcess => "local_process",
            Self::LinuxBubblewrap => "linux_bubblewrap",
            Self::RootlessContainer => "rootless_container",
        }
    }
}

/// Honest probe result for a host binary or logical host capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinaryProbe {
    pub name: String,
    pub path: Option<PathBuf>,
    pub available: bool,
    pub version: Option<String>,
    pub details: Option<String>,
}

impl BinaryProbe {
    pub fn unavailable(name: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path: None,
            available: false,
            version: None,
            details: Some(details.into()),
        }
    }
}

/// Host-wide surface probes. These are facts, not product claims: if a binary or
/// platform surface is absent the probe reports unavailable rather than pretending support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilityProbes {
    pub bwrap: BinaryProbe,
    pub docker: BinaryProbe,
    pub podman: BinaryProbe,
    pub adb: BinaryProbe,
    pub xcrun_simctl: BinaryProbe,
    pub playwright: BinaryProbe,
    pub probed_at: DateTime<Utc>,
}

pub async fn probe_host_capabilities() -> HostCapabilityProbes {
    probe_host_capabilities_on_path(None).await
}

pub async fn probe_host_capabilities_on_path(
    path_override: Option<&OsStr>,
) -> HostCapabilityProbes {
    let (bwrap, docker, podman, adb, xcrun_simctl, playwright) = tokio::join!(
        probe_binary_on_path("bwrap", "bwrap", &["--version"], path_override),
        probe_container_daemon_on_path("docker", path_override),
        probe_container_daemon_on_path("podman", path_override),
        probe_binary_on_path("adb", "adb", &["version"], path_override),
        probe_binary_on_path(
            "xcrun",
            "xcrun simctl",
            &["simctl", "--version"],
            path_override
        ),
        probe_binary_on_path("playwright", "playwright", &["--version"], path_override),
    );

    HostCapabilityProbes {
        bwrap,
        docker,
        podman,
        adb,
        xcrun_simctl,
        playwright,
        probed_at: Utc::now(),
    }
}

pub async fn probe_binary(program: &str, version_args: &[&str]) -> BinaryProbe {
    probe_binary_on_path(program, program, version_args, None).await
}

/// Probe a container runtime honestly for host-capability reporting. A bare
/// `--version` only proves that a CLI binary exists; Tier 2 is available only
/// when the daemon/control socket answers an `info` query cleanly.
async fn probe_container_daemon_on_path(
    program: &str,
    path_override: Option<&OsStr>,
) -> BinaryProbe {
    let binary = probe_binary_on_path(program, program, &["--version"], path_override).await;
    if !binary.available {
        return binary;
    }
    let path = binary.path.clone().expect("available probe has path");
    let format_arg = if program == "podman" {
        "{{.Host.Security.Rootless}}"
    } else {
        "{{json .SecurityOptions}}"
    };
    let probe = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new(&path)
            .args(["info", "--format", format_arg])
            .output(),
    )
    .await;
    match probe {
        Ok(Ok(output)) if output.status.success() => BinaryProbe {
            available: true,
            ..binary
        },
        Ok(Ok(output)) => BinaryProbe {
            available: false,
            details: Some(format!(
                "container daemon info exited with status {}; version alone is insufficient for Tier 2",
                output.status.code().unwrap_or(-1)
            )),
            ..binary
        },
        Ok(Err(err)) => BinaryProbe {
            available: false,
            details: Some(format!("container daemon info failed to execute: {err}")),
            ..binary
        },
        Err(_) => BinaryProbe {
            available: false,
            details: Some("container daemon info timed out; version alone is insufficient for Tier 2".to_string()),
            ..binary
        },
    }
}

pub async fn probe_binary_on_path(
    program: &str,
    display_name: &str,
    version_args: &[&str],
    path_override: Option<&OsStr>,
) -> BinaryProbe {
    let Some(path) = locate_binary(program, path_override) else {
        return BinaryProbe::unavailable(display_name, "binary not found in PATH");
    };

    // Retry briefly on ETXTBSY (Text file busy) which can transiently occur on Linux when
    // another thread forks concurrently with a freshly written executable.
    let mut probe = None;
    for attempt in 0..3 {
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::process::Command::new(&path)
                .args(version_args)
                .output(),
        )
        .await;
        let is_etxtbsy = matches!(
            &res,
            Ok(Err(err)) if err.raw_os_error() == Some(26)
        );
        if is_etxtbsy && attempt < 2 {
            tokio::time::sleep(Duration::from_millis(15 * (attempt + 1))).await;
            continue;
        }
        probe = Some(res);
        break;
    }
    let probe = probe.expect("probe loop executes at least once");

    match probe {
        Ok(Ok(output)) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let version = stdout
                .lines()
                .chain(stderr.lines())
                .find(|line| !line.trim().is_empty())
                .map(|line| line.trim().chars().take(200).collect());
            BinaryProbe {
                name: display_name.to_string(),
                path: Some(path),
                available: true,
                version,
                details: None,
            }
        }
        Ok(Ok(output)) => BinaryProbe {
            name: display_name.to_string(),
            path: Some(path),
            available: false,
            version: None,
            details: Some(format!(
                "probe exited with status {}",
                output.status.code().unwrap_or(-1)
            )),
        },
        Ok(Err(err)) => BinaryProbe {
            name: display_name.to_string(),
            path: Some(path),
            available: false,
            version: None,
            details: Some(format!("probe failed to execute: {err}")),
        },
        Err(_) => BinaryProbe {
            name: display_name.to_string(),
            path: Some(path),
            available: false,
            version: None,
            details: Some("probe timed out after 2 seconds".to_string()),
        },
    }
}

fn locate_binary(program: &str, path_override: Option<&OsStr>) -> Option<PathBuf> {
    let path_value = path_override
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"))?;
    for dir in std::env::split_paths(&path_value) {
        let candidate = dir.join(program);
        let exact_candidate_is_executable_name =
            !cfg!(windows) || Path::new(program).extension().is_some();
        if exact_candidate_is_executable_name && candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let path_exts =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in path_exts.split(';').filter(|ext| !ext.trim().is_empty()) {
                let ext = ext.trim_start_matches('.');
                let candidate = dir.join(format!("{program}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    Disabled,
    Allowlist,
    Unrestricted,
}

/// Network intent for a sandbox lease. Backends that cannot enforce an allowlist
/// must fail closed or disable networking; they must not silently open egress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPolicy {
    pub mode: NetworkMode,
    pub allowlist: Vec<String>,
    pub egress_proxy: Option<String>,
}

impl Default for NetworkPolicy {
    fn default() -> Self {
        Self::disabled()
    }
}

impl NetworkPolicy {
    pub fn disabled() -> Self {
        Self {
            mode: NetworkMode::Disabled,
            allowlist: Vec::new(),
            egress_proxy: None,
        }
    }

    pub fn unrestricted() -> Self {
        Self {
            mode: NetworkMode::Unrestricted,
            allowlist: Vec::new(),
            egress_proxy: None,
        }
    }

    pub fn allowlist(destinations: Vec<String>, egress_proxy: Option<String>) -> Self {
        Self {
            mode: NetworkMode::Allowlist,
            allowlist: destinations,
            egress_proxy,
        }
    }

    pub fn requests_network(&self) -> bool {
        !matches!(self.mode, NetworkMode::Disabled)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceLimits {
    pub cpus: f32,
    pub memory_mb: u64,
    pub pids_limit: u64,
    pub max_output_bytes: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            cpus: 2.0,
            memory_mb: 4096,
            pids_limit: 512,
            max_output_bytes: 8 * 1024 * 1024,
        }
    }
}

/// Explicitly allowlisted bind mount requested for a sandboxed execution (for example,
/// a host-installed provider CLI binary, MCP bridge binary, or scoped provider config).
/// Backends validate every extra mount fail-closed and reject sensitive host roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraBindMount {
    pub source: PathBuf,
    pub target: PathBuf,
    pub read_only: bool,
}

impl ExtraBindMount {
    pub fn read_only(source: impl Into<PathBuf>, target: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            read_only: true,
        }
    }

    pub fn read_write(source: impl Into<PathBuf>, target: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            read_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxSpec {
    pub lease_key: String,
    pub workspace_root: PathBuf,
    pub requested_tier: SandboxTier,
    pub repo_trust_state: RepoTrustState,
    pub network_policy: NetworkPolicy,
    pub container_image: Option<String>,
    pub environment_fingerprint: Option<String>,
    pub resource_limits: ResourceLimits,
    pub shared_cache_root: Option<PathBuf>,
    #[serde(default)]
    pub extra_mounts: Vec<ExtraBindMount>,
    #[serde(default)]
    pub workspace_read_only: bool,
    pub metadata: serde_json::Value,
}

impl SandboxSpec {
    pub fn new(
        lease_key: impl Into<String>,
        workspace_root: impl Into<PathBuf>,
        requested_tier: SandboxTier,
    ) -> Self {
        Self {
            lease_key: lease_key.into(),
            workspace_root: workspace_root.into(),
            requested_tier,
            repo_trust_state: RepoTrustState::OwnerVerified,
            network_policy: NetworkPolicy::default(),
            container_image: None,
            environment_fingerprint: None,
            resource_limits: ResourceLimits::default(),
            shared_cache_root: None,
            extra_mounts: Vec::new(),
            workspace_read_only: false,
            metadata: serde_json::json!({}),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecSpec {
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub timeout: Duration,
    pub max_output_bytes: Option<usize>,
    pub approval_id: Option<String>,
    /// Optional structured argv form of `command`. Tier 0 Windows uses this to avoid
    /// lossy cmd.exe quoting for provider CLI arguments; Unix shell behavior is unchanged.
    /// The shell-command string remains the policy classification and evidence representation.
    #[serde(default)]
    pub direct_argv: Option<Vec<String>>,
    /// Optional stdin bytes supplied to the child process. Keeping prompts here
    /// avoids shell-expanding attacker-controlled prompt text as part of `command`.
    pub stdin_text: Option<String>,
}

impl ExecSpec {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            cwd: None,
            env: BTreeMap::new(),
            timeout: Duration::from_secs(10 * 60),
            max_output_bytes: None,
            approval_id: None,
            direct_argv: None,
            stdin_text: None,
        }
    }

    pub fn with_stdin_text(mut self, stdin_text: impl Into<String>) -> Self {
        self.stdin_text = Some(stdin_text.into());
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxLease {
    pub id: String,
    pub lease_key: String,
    pub backend: SandboxBackendKind,
    pub tier: SandboxTier,
    pub workspace_root: PathBuf,
    pub network_policy: NetworkPolicy,
    pub environment_fingerprint: Option<String>,
    pub resource_limits: ResourceLimits,
    pub shared_cache_root: Option<PathBuf>,
    pub container_image: Option<String>,
    #[serde(default)]
    pub extra_mounts: Vec<ExtraBindMount>,
    #[serde(default)]
    pub workspace_read_only: bool,
    pub created_at: DateTime<Utc>,
    pub metadata: serde_json::Value,
}

impl SandboxLease {
    pub fn new(spec: &SandboxSpec, backend: SandboxBackendKind, workspace_root: PathBuf) -> Self {
        Self {
            id: format!("sbx_{}", Uuid::new_v4().simple()),
            lease_key: spec.lease_key.clone(),
            backend,
            tier: spec.requested_tier,
            workspace_root,
            network_policy: spec.network_policy.clone(),
            environment_fingerprint: spec.environment_fingerprint.clone(),
            resource_limits: spec.resource_limits.clone(),
            shared_cache_root: spec.shared_cache_root.clone(),
            container_image: spec.container_image.clone(),
            extra_mounts: spec.extra_mounts.clone(),
            workspace_read_only: spec.workspace_read_only,
            created_at: Utc::now(),
            metadata: spec.metadata.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecResult {
    pub command_redacted: String,
    pub exit_code: i32,
    pub success: bool,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub output_truncated: bool,
    pub risk_decision: CommandRiskDecision,
}

impl ExecResult {
    pub fn combined_output(&self) -> String {
        if self.stderr.is_empty() {
            self.stdout.clone()
        } else if self.stdout.is_empty() {
            self.stderr.clone()
        } else {
            format!("{}\n{}", self.stdout, self.stderr)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxCapabilities {
    pub backend: SandboxBackendKind,
    pub tier: SandboxTier,
    pub available: bool,
    pub honest_label: String,
    pub filesystem_isolation: bool,
    pub process_isolation: bool,
    pub network_isolation: bool,
    pub network_policy_enforcement: bool,
    pub resource_limits: bool,
    pub shared_cache_mounts: bool,
    pub browser_automation: bool,
    pub android_emulator: bool,
    pub ios_simulator: bool,
    pub screenshots: bool,
    pub recording: bool,
    pub probes: Vec<BinaryProbe>,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTarget {
    ShellSession,
    Browser,
    Desktop,
    AndroidEmulator,
    IosSimulator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingHandle {
    pub id: String,
    pub target: CaptureTarget,
    pub started_at: DateTime<Utc>,
}

/// Common backend contract used by workers and by independent control-plane verification.
#[async_trait]
pub trait SandboxBackend: Send + Sync {
    fn tier(&self) -> SandboxTier;
    fn capabilities(&self) -> SandboxCapabilities;
    async fn prepare(&self, spec: SandboxSpec) -> SandboxResult<SandboxLease>;
    async fn exec(&self, lease: &SandboxLease, spec: ExecSpec) -> SandboxResult<ExecResult>;
    async fn read_file(&self, lease: &SandboxLease, path: &Path) -> SandboxResult<Vec<u8>>;
    async fn write_file(
        &self,
        lease: &SandboxLease,
        path: &Path,
        bytes: &[u8],
    ) -> SandboxResult<()>;

    async fn screenshot(
        &self,
        lease: &SandboxLease,
        target: CaptureTarget,
    ) -> SandboxResult<ArtifactRef> {
        let _ = (lease, target);
        Err(SandboxError::CapabilityUnavailable(
            "screenshot capture is not implemented by this backend".to_string(),
        ))
    }

    async fn record_start(
        &self,
        lease: &SandboxLease,
        target: CaptureTarget,
    ) -> SandboxResult<RecordingHandle> {
        let _ = (lease, target);
        Err(SandboxError::CapabilityUnavailable(
            "recording is not implemented by this backend".to_string(),
        ))
    }

    async fn record_stop(&self, handle: RecordingHandle) -> SandboxResult<ArtifactRef> {
        let _ = handle;
        Err(SandboxError::CapabilityUnavailable(
            "recording is not implemented by this backend".to_string(),
        ))
    }
}

pub(crate) fn enforce_risk_decision(
    decision: &CommandRiskDecision,
    approval_id: Option<&str>,
) -> SandboxResult<()> {
    let reasons = decision.reasons.join("; ");
    match decision.risk_level {
        RiskLevel::Allow | RiskLevel::AllowWithAudit => Ok(()),
        RiskLevel::RequireApproval if approval_id.is_some_and(|id| !id.trim().is_empty()) => Ok(()),
        RiskLevel::RequireApproval => Err(SandboxError::CommandRequiresApproval(reasons)),
        RiskLevel::RequireTierUpgrade => Err(SandboxError::CommandRequiresTierUpgrade(reasons)),
        RiskLevel::Deny => Err(SandboxError::CommandDenied(reasons)),
    }
}

pub(crate) async fn execution_environment(
    cache_pool: &SharedToolchainCachePool,
    spec: &ExecSpec,
) -> SandboxResult<BTreeMap<String, String>> {
    let mut env = safe_inherited_env();
    env.extend(cache_pool.prepare_env().await?);
    env.extend(spec.env.clone());
    // Caller-supplied spec entries must not reintroduce host container control-plane
    // sockets into Tier 1/2 child environments. Compare case-insensitively because
    // Windows environment variable lookup ignores ASCII case (`docker_host`).
    env.retain(|key, _| {
        !matches!(
            key.to_ascii_uppercase().as_str(),
            "DOCKER_HOST" | "CONTAINER_HOST"
        )
    });
    Ok(env)
}

pub(crate) fn exec_result_from_raw(
    risk_decision: CommandRiskDecision,
    raw: RawProcessOutput,
    redaction: &RedactionRegistry,
) -> ExecResult {
    let stdout = redaction.redact_text(&String::from_utf8_lossy(&raw.stdout.bytes));
    let stderr = redaction.redact_text(&String::from_utf8_lossy(&raw.stderr.bytes));
    let exit_code = raw.exit_code.unwrap_or(-1);
    ExecResult {
        command_redacted: risk_decision.command_redacted.clone(),
        exit_code,
        success: !raw.timed_out && exit_code == 0,
        timed_out: raw.timed_out,
        duration_ms: raw.duration_ms,
        stdout,
        stderr,
        output_truncated: raw.stdout.truncated || raw.stderr.truncated,
        risk_decision,
    }
}

pub(crate) fn resolve_workspace_path(
    workspace_root: &Path,
    path: &Path,
    for_write: bool,
) -> SandboxResult<PathBuf> {
    let root = workspace_root.canonicalize().map_err(|err| {
        SandboxError::InvalidPath(format!(
            "workspace {} cannot be canonicalized: {err}",
            workspace_root.display()
        ))
    })?;
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };

    if candidate.exists() {
        let canonical = candidate.canonicalize().map_err(|err| {
            SandboxError::InvalidPath(format!(
                "path {} cannot be canonicalized: {err}",
                candidate.display()
            ))
        })?;
        if !canonical.starts_with(&root) {
            return Err(SandboxError::InvalidPath(format!(
                "path {} escapes workspace {}",
                path.display(),
                root.display()
            )));
        }
        return Ok(canonical);
    }

    if !for_write {
        return Err(SandboxError::InvalidPath(format!(
            "path {} does not exist",
            path.display()
        )));
    }

    let parent = candidate.parent().ok_or_else(|| {
        SandboxError::InvalidPath(format!("path {} has no parent", candidate.display()))
    })?;
    let canonical_parent = parent.canonicalize().map_err(|err| {
        SandboxError::InvalidPath(format!(
            "parent directory {} cannot be canonicalized: {err}",
            parent.display()
        ))
    })?;
    if !canonical_parent.starts_with(&root) {
        return Err(SandboxError::InvalidPath(format!(
            "path {} escapes workspace {}",
            path.display(),
            root.display()
        )));
    }
    let file_name = candidate.file_name().ok_or_else(|| {
        SandboxError::InvalidPath(format!("path {} does not name a file", path.display()))
    })?;
    Ok(canonical_parent.join(file_name))
}

/// Write a host-side workspace file without following a final-component symlink.
/// `resolve_workspace_path` performs the canonical workspace-boundary check; this
/// helper closes the narrow TOCTOU window between that check and opening the file.
pub(crate) async fn write_file_no_follow(path: &Path, bytes: &[u8]) -> SandboxResult<()> {
    let path = path.to_path_buf();
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&path)?;
        file.write_all(&bytes)?;
        file.sync_all()
    })
    .await
    .map_err(|err| {
        SandboxError::Io(std::io::Error::other(format!(
            "file writer task failed: {err}"
        )))
    })??;
    Ok(())
}

pub(crate) fn resolve_cwd(workspace_root: &Path, cwd: Option<&Path>) -> SandboxResult<PathBuf> {
    match cwd {
        Some(path) => {
            let resolved = resolve_workspace_path(workspace_root, path, false)?;
            if !resolved.is_dir() {
                return Err(SandboxError::InvalidPath(format!(
                    "working directory {} is not a directory",
                    resolved.display()
                )));
            }
            Ok(resolved)
        }
        None => workspace_root.canonicalize().map_err(SandboxError::from),
    }
}

/// Derive the tier-isolated toolchain cache root so sandboxed Tier >=1 executions
/// NEVER share a writable `CARGO_HOME` / `GRADLE_USER_HOME` / `SCCACHE_DIR` root with
/// unsandboxed Tier 0 runs (preventing `CARGO_HOME/config.toml` runner escapes).
pub fn tier_scoped_cache_root(base: &Path, tier: SandboxTier) -> PathBuf {
    let suffix = match tier {
        SandboxTier::Tier0LocalTrusted => return base.to_path_buf(),
        SandboxTier::Tier1OsSandbox => "tier1-isolated",
        SandboxTier::Tier2RootlessContainer => "tier2-isolated",
        SandboxTier::Tier3MicroVm => "tier3-isolated",
    };
    if base.file_name().and_then(|name| name.to_str()) == Some(suffix) {
        base.to_path_buf()
    } else {
        base.join(suffix)
    }
}

pub(crate) fn forbidden_cache_roots(base: &Path, tier: SandboxTier) -> Vec<PathBuf> {
    let tier_root = tier_scoped_cache_root(base, tier);
    let mut roots = vec![base.to_path_buf(), tier_root.clone()];
    roots.extend(shared_cache_mounts(base));
    roots.extend(shared_cache_mounts(&tier_root));
    roots
}

pub(crate) fn cache_pool_for_lease(
    default_pool: &SharedToolchainCachePool,
    lease: &SandboxLease,
) -> SharedToolchainCachePool {
    let base = lease
        .shared_cache_root
        .as_ref()
        .cloned()
        .unwrap_or_else(|| default_pool.root_dir().to_path_buf());
    SharedToolchainCachePool::new(tier_scoped_cache_root(&base, lease.tier))
}

pub(crate) fn shared_cache_mounts(root: &Path) -> Vec<PathBuf> {
    [
        "cargo",
        "sccache",
        "gradle",
        "pnpm-store",
        "npm-cache",
        "bun-cache",
    ]
    .iter()
    .map(|name| root.join(name))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Install test executables atomically so a parallel fork cannot exec a still-open writer (ETXTBSY).
    fn write_executable_file(path: &Path, contents: &str, mode: u32) -> std::io::Result<()> {
        use std::io::Write;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT_TEMP_EXECUTABLE: AtomicUsize = AtomicUsize::new(0);
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_else(|| "executable".into());
        let temp = path.with_file_name(format!(
            ".{file_name}.tmp-{}-{}",
            std::process::id(),
            NEXT_TEMP_EXECUTABLE.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp)?;
                file.write_all(contents.as_bytes())?;
                file.sync_all()?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode))?;
            }
            #[cfg(not(unix))]
            let _ = mode;
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    fn fake_binary(dir: &Path, name: &str, output: &str) {
        #[cfg(unix)]
        {
            let path = dir.join(name);
            write_executable_file(&path, &format!("#!/bin/sh\necho '{output}'\n"), 0o755).unwrap();
        }
        #[cfg(windows)]
        {
            let path = dir.join(format!("{name}.cmd"));
            write_executable_file(&path, &format!("@echo off\r\necho {output}\r\n"), 0o755)
                .unwrap();
        }
    }

    #[tokio::test]
    async fn probes_host_capabilities_honestly_from_path() {
        let tmp = tempfile::tempdir().unwrap();
        for (name, output) in [
            ("bwrap", "bubblewrap 0.10.0"),
            ("docker", "Docker version 27"),
            ("podman", "podman version 5"),
            ("adb", "Android Debug Bridge"),
            ("xcrun", "simctl version"),
            ("playwright", "Version 1.49"),
        ] {
            fake_binary(tmp.path(), name, output);
        }

        let path = std::ffi::OsString::from(tmp.path());
        let probes = probe_host_capabilities_on_path(Some(&path)).await;
        assert!(probes.bwrap.available);
        assert!(probes.docker.available);
        assert!(probes.podman.available);
        assert!(probes.adb.available);
        assert!(probes.xcrun_simctl.available);
        assert!(probes.playwright.available);
    }

    #[tokio::test]
    async fn missing_binaries_are_reported_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let path = std::ffi::OsString::from(tmp.path());
        let probes = probe_host_capabilities_on_path(Some(&path)).await;
        assert!(!probes.bwrap.available);
        assert!(!probes.docker.available);
        assert!(!probes.playwright.available);
    }

    #[test]
    fn workspace_path_resolution_rejects_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();

        let err = resolve_workspace_path(&root, &outside, false).unwrap_err();
        assert!(err.to_string().contains("escapes workspace"));
    }

    #[test]
    fn workspace_path_resolution_rejects_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link.txt")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&outside, root.join("link.txt")).unwrap();

        let err = resolve_workspace_path(&root, Path::new("link.txt"), false).unwrap_err();
        assert!(err.to_string().contains("escapes workspace"));
    }

    #[test]
    fn windows_cmd_raw_arg_preserves_quotes_and_rejects_control_separators() {
        let quoted = format_windows_cmd_raw_arg(r#"findstr "^" & echo "hello world""#).unwrap();
        assert_eq!(quoted, r#""findstr "^" & echo "hello world"""#);

        for bad in ["echo a\necho b", "echo a\recho b", "echo a\0b"] {
            assert!(
                format_windows_cmd_raw_arg(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn execution_environment_scrubs_container_host_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = SharedToolchainCachePool::new(tmp.path().join("cache"));
        let mut spec = ExecSpec::new("echo ok");
        spec.env.insert(
            "docker_host".to_string(),
            "unix:///var/run/docker.sock".to_string(),
        );
        spec.env.insert(
            "Container_Host".to_string(),
            "tcp://127.0.0.1:2375".to_string(),
        );
        spec.env.insert("SAFE_VAR".to_string(), "kept".to_string());

        let env = execution_environment(&cache, &spec).await.unwrap();
        assert!(!env.keys().any(|k| k.eq_ignore_ascii_case("DOCKER_HOST")));
        assert!(!env.keys().any(|k| k.eq_ignore_ascii_case("CONTAINER_HOST")));
        assert_eq!(env.get("SAFE_VAR").map(String::as_str), Some("kept"));
    }
}
