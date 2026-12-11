use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use opensui_protocol::SandboxTier;
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use opensui_worktree::SharedToolchainCachePool;

use crate::backend::{
    cache_pool_for_lease, enforce_risk_decision, exec_result_from_raw, execution_environment,
    forbidden_cache_roots, probe_binary, resolve_cwd, resolve_workspace_path, shared_cache_mounts,
    write_file_no_follow, BinaryProbe, ExecResult, ExecSpec, ExtraBindMount, NetworkMode,
    NetworkPolicy, SandboxBackend, SandboxBackendKind, SandboxCapabilities, SandboxLease,
    SandboxSpec,
};
use crate::error::{SandboxError, SandboxResult};
use crate::process::{run_process, run_process_streaming, SandboxStream};
use crate::trust::SandboxUnavailable;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BwrapOsRoot {
    pub source: PathBuf,
    pub target: PathBuf,
    pub symlink_target: Option<String>,
}

impl BwrapOsRoot {
    pub fn read_only(source: PathBuf, target: PathBuf) -> Self {
        Self {
            source,
            target,
            symlink_target: None,
        }
    }

    pub fn symlink(target: impl Into<String>, link: PathBuf) -> Self {
        Self {
            source: link.clone(),
            target: link,
            symlink_target: Some(target.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BwrapExecPlan {
    pub workspace_root: PathBuf,
    pub workspace_read_only: bool,
    pub cwd: PathBuf,
    pub command: String,
    pub env: BTreeMap<String, String>,
    pub network_policy: NetworkPolicy,
    pub cache_dirs: Vec<PathBuf>,
    pub os_roots: Vec<BwrapOsRoot>,
    pub extra_mounts: Vec<ExtraBindMount>,
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

/// Fail-closed validation for explicit Tier-1 Bubblewrap extra bind mounts.
/// Refuses `/`, `$HOME` and its ancestors, sensitive OS root trees AND their descendants
/// (`/proc/...`, `/dev/...`, `/sys/...`, `/etc/...`, `/run/...`, `/usr/...`, etc.),
/// sensitive user credential / shell-startup paths (`~/.ssh`, `~/.aws`, etc.), read-write
/// mounts of host provider config/hook directories (`~/.claude`, `~/.codex`, `~/.gemini`,
/// `~/.cache/opencode`, etc.), special devices/sockets, and arbitrary source->target
/// remapping/shadowing.
pub fn validate_extra_mount(mount: &ExtraBindMount) -> SandboxResult<()> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let home_canonical = home.as_deref().and_then(|h| h.canonicalize().ok());
    validate_extra_mount_path(
        &mount.source,
        mount.read_only,
        home.as_deref(),
        home_canonical.as_deref(),
    )?;
    validate_extra_mount_path(
        &mount.target,
        mount.read_only,
        home.as_deref(),
        home_canonical.as_deref(),
    )?;

    if mount.source.exists() {
        let meta = std::fs::metadata(&mount.source)?;
        if !(meta.is_file() || meta.is_dir()) {
            return Err(SandboxError::InvalidPath(format!(
                "extra sandbox mount refuses special device/socket/fifo: {}",
                mount.source.display()
            )));
        }
        let canonical_source = mount.source.canonicalize()?;
        validate_extra_mount_path(
            &canonical_source,
            mount.read_only,
            home.as_deref(),
            home_canonical.as_deref(),
        )?;
        // Enforce strict source/target identity: only identical paths OR a read-only mount
        // whose host target is a symlink resolving to `canonical_source` (e.g. ~/.local/bin/claude).
        if mount.source != mount.target {
            let target_matches_canonical_symlink = mount.read_only
                && mount
                    .target
                    .canonicalize()
                    .map(|canon_target| canon_target == canonical_source)
                    .unwrap_or(false);
            if !target_matches_canonical_symlink {
                return Err(SandboxError::InvalidPath(format!(
                    "extra sandbox mount refuses remapped target {} -> {}",
                    mount.source.display(),
                    mount.target.display()
                )));
            }
        }
    } else if mount.source != mount.target {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount refuses remapped target {} -> {}",
            mount.source.display(),
            mount.target.display()
        )));
    }
    Ok(())
}

/// Full context-aware validation used by `Tier1LinuxBwrapBackend::prepare` and `exec`:
/// verifies existence visibly (never silently dropping required mounts) and rejects any
/// overlap with the workspace or shared cache mounts.
pub fn validate_extra_mount_in_context(
    mount: &ExtraBindMount,
    workspace_root: &Path,
    cache_dirs: &[PathBuf],
) -> SandboxResult<()> {
    if !mount.source.exists() {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount source does not exist: {}",
            mount.source.display()
        )));
    }
    validate_extra_mount(mount)?;
    let canonical_source = mount.source.canonicalize()?;
    let canonical_workspace = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    if paths_overlap(&mount.target, &canonical_workspace)
        || paths_overlap(&canonical_source, &canonical_workspace)
    {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount overlaps workspace root: {}",
            mount.target.display()
        )));
    }
    for cache_dir in cache_dirs {
        let canonical_cache = cache_dir
            .canonicalize()
            .unwrap_or_else(|_| cache_dir.to_path_buf());
        if paths_overlap(&mount.target, &canonical_cache)
            || paths_overlap(&canonical_source, &canonical_cache)
        {
            return Err(SandboxError::InvalidPath(format!(
                "extra sandbox mount overlaps shared cache directory: {}",
                mount.target.display()
            )));
        }
    }
    Ok(())
}

fn validate_extra_mount_path(
    path: &Path,
    read_only: bool,
    home: Option<&Path>,
    home_canonical: Option<&Path>,
) -> SandboxResult<()> {
    use std::path::Component;

    if !path.is_absolute() {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount must be absolute: {}",
            path.display()
        )));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount must not contain parent traversal: {}",
            path.display()
        )));
    }
    // Broad roots refused as exact mounts.
    const EXACT_FORBIDDEN_ROOTS: &[&str] = &["/", "/home", "/Users", "/var", "/tmp", "/opt"];
    if EXACT_FORBIDDEN_ROOTS
        .iter()
        .any(|root| path == Path::new(root))
    {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount refuses broad host root: {}",
            path.display()
        )));
    }
    // Control-plane/OS/runtime subtrees refused BOTH at the root AND for every descendant
    // (blocks `/proc/1/environ`, `/dev/sda`, `/sys/...`, `/etc/shadow`, `/run/docker.sock`, etc.).
    const FORBIDDEN_SUBTREES: &[&str] = &[
        "/proc",
        "/dev",
        "/sys",
        "/etc",
        "/run",
        "/boot",
        "/root",
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/var/run",
        "/var/lib/docker",
        "/var/lib/containers",
    ];
    if FORBIDDEN_SUBTREES
        .iter()
        .any(|root| path == Path::new(root) || path.starts_with(root))
    {
        return Err(SandboxError::InvalidPath(format!(
            "extra sandbox mount refuses protected host subtree: {}",
            path.display()
        )));
    }
    for home_root in [home, home_canonical].into_iter().flatten() {
        if path == home_root || home_root.starts_with(path) {
            return Err(SandboxError::InvalidPath(format!(
                "extra sandbox mount refuses HOME or HOME ancestor: {}",
                path.display()
            )));
        }
        if let Ok(rel) = path.strip_prefix(home_root) {
            let first = rel
                .components()
                .next()
                .and_then(|c| c.as_os_str().to_str())
                .unwrap_or("");
            const SENSITIVE_HOME_ENTRIES: &[&str] = &[
                ".ssh",
                ".gnupg",
                ".aws",
                ".kube",
                ".docker",
                ".netrc",
                ".npmrc",
                ".pypirc",
                ".gitconfig",
                ".git-credentials",
                ".bashrc",
                ".zshrc",
                ".profile",
                ".bash_profile",
                ".zprofile",
                ".env",
                ".password-store",
            ];
            if SENSITIVE_HOME_ENTRIES.contains(&first) {
                return Err(SandboxError::InvalidPath(format!(
                    "extra sandbox mount refuses sensitive HOME path: {}",
                    path.display()
                )));
            }
            // Refuse mounting broad XDG container roots directly.
            if matches!(
                rel.to_str(),
                Some(
                    ".local"
                        | ".local/bin"
                        | ".local/share"
                        | ".local/state"
                        | ".config"
                        | ".cache"
                )
            ) {
                return Err(SandboxError::InvalidPath(format!(
                    "extra sandbox mount refuses broad HOME container directory: {}",
                    path.display()
                )));
            }
            // Never allow read-write mounts of host provider config/hook/state directories
            // inside Tier-1 sandboxes; writing hooks there would escape to host CLI runs.
            if !read_only {
                const RW_FORBIDDEN_PROVIDER_HOME_PREFIXES: &[&str] = &[
                    ".claude",
                    ".claude.json",
                    ".codex",
                    ".gemini",
                    ".opencode",
                    ".config/opencode",
                    ".config/codex",
                    ".config/gemini",
                    ".local/share/opencode",
                    ".local/state/opencode",
                    ".cache/opencode",
                ];
                if RW_FORBIDDEN_PROVIDER_HOME_PREFIXES
                    .iter()
                    .any(|prefix| rel == Path::new(prefix) || rel.starts_with(prefix))
                {
                    return Err(SandboxError::InvalidPath(format!(
                        "extra sandbox mount refuses read-write host provider config path: {}",
                        path.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Build a hardened Bubblewrap command line. The workspace (read-only in Plan/WorkspaceOnly
/// turns) and explicit shared cache directories are the default host mounts; OS roots are
/// read-only, `/tmp` is private, validated extra mounts bind writable paths before immutable
/// read-only paths, and `--share-net` is present only for an explicitly unrestricted network policy.
pub fn build_bwrap_args(plan: &BwrapExecPlan) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--unshare-all"),
        OsString::from("--die-with-parent"),
        OsString::from("--new-session"),
    ];

    for root in &plan.os_roots {
        if let Some(target) = &root.symlink_target {
            args.push(OsString::from("--symlink"));
            args.push(OsString::from(target));
            args.push(root.target.clone().into_os_string());
        } else {
            args.push(OsString::from("--ro-bind"));
            args.push(root.source.clone().into_os_string());
            args.push(root.target.clone().into_os_string());
        }
    }

    let workspace_bind = if plan.workspace_read_only {
        "--ro-bind"
    } else {
        "--bind"
    };
    args.extend([
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--dev"),
        OsString::from("/dev"),
        OsString::from("--tmpfs"),
        OsString::from("/tmp"),
        OsString::from(workspace_bind),
        plan.workspace_root.clone().into_os_string(),
        plan.workspace_root.clone().into_os_string(),
    ]);

    // In read-only Plan / WorkspaceOnly turns, shared caches are also mounted `--ro-bind`
    // so the sandbox has zero persistent writable host directories.
    let cache_bind = if plan.workspace_read_only {
        "--ro-bind"
    } else {
        "--bind"
    };
    for cache_dir in &plan.cache_dirs {
        args.push(OsString::from(cache_bind));
        args.push(cache_dir.clone().into_os_string());
        args.push(cache_dir.clone().into_os_string());
    }

    // Apply writable extra mounts first, then read-only extra mounts second so an
    // immutable binary mount nested under a writable mount stays read-only.
    for mount in plan.extra_mounts.iter().filter(|m| !m.read_only) {
        if validate_extra_mount(mount).is_ok() {
            args.push(OsString::from("--bind"));
            args.push(mount.source.clone().into_os_string());
            args.push(mount.target.clone().into_os_string());
        }
    }
    for mount in plan.extra_mounts.iter().filter(|m| m.read_only) {
        if validate_extra_mount(mount).is_ok() {
            args.push(OsString::from("--ro-bind"));
            args.push(mount.source.clone().into_os_string());
            args.push(mount.target.clone().into_os_string());
        }
    }

    // Environment is intentionally NOT represented in argv. `--setenv` values are
    // world-readable through /proc/<pid>/cmdline; the backend instead launches bwrap
    // with a scrubbed process environment, which bwrap inherits without `--clearenv`.
    if plan.network_policy.mode == NetworkMode::Unrestricted {
        args.push(OsString::from("--share-net"));
    }

    args.extend([
        OsString::from("--chdir"),
        plan.cwd.clone().into_os_string(),
        OsString::from("--"),
        OsString::from("/bin/sh"),
        OsString::from("-c"),
        OsString::from(&plan.command),
    ]);
    args
}

/// Detect the OS roots required for a usable userspace while preserving merged-/usr
/// symlinks honestly instead of blindly binding non-existent host paths.
pub fn detect_os_roots() -> Vec<BwrapOsRoot> {
    let mut roots = Vec::new();
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"] {
        let path = PathBuf::from(path);
        if !path.exists() {
            continue;
        }
        if let Ok(target) = std::fs::read_link(&path) {
            let target = target.to_string_lossy().to_string();
            roots.push(BwrapOsRoot::symlink(target, path));
        } else {
            roots.push(BwrapOsRoot::read_only(path.clone(), path));
        }
    }
    roots
}

/// Tier 1 Linux namespace/mount isolation backend using Bubblewrap.
pub struct Tier1LinuxBwrapBackend {
    probe: BinaryProbe,
    cache_pool: SharedToolchainCachePool,
    redaction: RedactionRegistry,
}

impl Tier1LinuxBwrapBackend {
    pub fn new(
        bwrap_path: PathBuf,
        cache_pool: SharedToolchainCachePool,
        redaction: RedactionRegistry,
    ) -> Self {
        let available = bwrap_path.is_file();
        Self {
            probe: BinaryProbe {
                name: "bwrap".to_string(),
                path: Some(bwrap_path),
                available,
                version: None,
                details: (!available).then(|| "configured bwrap path is not a file".to_string()),
            },
            cache_pool,
            redaction,
        }
    }

    pub async fn detect(
        cache_pool: SharedToolchainCachePool,
        redaction: RedactionRegistry,
    ) -> SandboxResult<Self> {
        let probe = probe_binary("bwrap", &["--version"]).await;
        if !probe.available {
            return Err(SandboxError::CapabilityUnavailable(
                probe
                    .details
                    .clone()
                    .unwrap_or_else(|| "bwrap is unavailable".to_string()),
            ));
        }
        Ok(Self {
            probe,
            cache_pool,
            redaction,
        })
    }

    fn unavailable_error(&self, spec: &SandboxSpec, reason: String) -> SandboxError {
        SandboxUnavailable::RequireApprovalOrBlock {
            trust_state: spec.repo_trust_state,
            requested_tier: spec.requested_tier,
            required_tier: SandboxTier::Tier1OsSandbox,
            reason,
        }
        .into()
    }
}

impl Tier1LinuxBwrapBackend {
    /// Execute inside the same Bubblewrap namespace plan as `exec`, while
    /// streaming stdout/stderr chunks to the caller as they arrive.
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
            SandboxTier::Tier1OsSandbox,
            &self.redaction,
        );
        enforce_risk_decision(&decision, spec.approval_id.as_deref())?;
        let cwd = resolve_cwd(&lease.workspace_root, spec.cwd.as_deref())?;
        let base_cache_root = lease
            .shared_cache_root
            .as_deref()
            .unwrap_or_else(|| self.cache_pool.root_dir());
        let cache_pool = cache_pool_for_lease(&self.cache_pool, lease);
        let env = execution_environment(&cache_pool, &spec).await?;
        let cache_dirs: Vec<PathBuf> = shared_cache_mounts(cache_pool.root_dir())
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
        let forbidden_caches = forbidden_cache_roots(base_cache_root, SandboxTier::Tier1OsSandbox);
        for mount in &lease.extra_mounts {
            validate_extra_mount_in_context(mount, &lease.workspace_root, &forbidden_caches)?;
        }
        let plan = BwrapExecPlan {
            workspace_root: lease.workspace_root.clone(),
            workspace_read_only: lease.workspace_read_only,
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            cache_dirs,
            os_roots: detect_os_roots(),
            extra_mounts: lease.extra_mounts.clone(),
        };
        let args = build_bwrap_args(&plan);
        let program = self.probe.path.clone().ok_or_else(|| {
            SandboxError::CapabilityUnavailable("bwrap path is missing".to_string())
        })?;
        let max_output = spec
            .max_output_bytes
            .unwrap_or(lease.resource_limits.max_output_bytes);
        let process_env = plan.env.clone();
        let raw = run_process_streaming(
            &program,
            args.iter().map(OsString::as_os_str),
            &lease.workspace_root,
            &process_env,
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
impl SandboxBackend for Tier1LinuxBwrapBackend {
    fn tier(&self) -> SandboxTier {
        SandboxTier::Tier1OsSandbox
    }

    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities {
            backend: SandboxBackendKind::LinuxBubblewrap,
            tier: SandboxTier::Tier1OsSandbox,
            available: self.probe.available,
            honest_label: "Tier 1 Linux OS sandbox (Bubblewrap namespaces)".to_string(),
            filesystem_isolation: true,
            process_isolation: true,
            network_isolation: true,
            network_policy_enforcement: false,
            resource_limits: false,
            shared_cache_mounts: true,
            browser_automation: false,
            android_emulator: false,
            ios_simulator: false,
            screenshots: false,
            recording: false,
            probes: vec![self.probe.clone()],
            limitations: vec![
                "Bubblewrap is a namespace toolkit, not a complete sandbox policy by itself".to_string(),
                "network allowlists require Tier 2 egress proxy enforcement; Tier 1 supports only network disabled or explicitly unrestricted".to_string(),
                "no cgroup CPU/memory/pids enforcement at this tier".to_string(),
            ],
        }
    }

    async fn prepare(&self, spec: SandboxSpec) -> SandboxResult<SandboxLease> {
        if spec.requested_tier != SandboxTier::Tier1OsSandbox {
            return Err(SandboxError::InvalidSpec(format!(
                "Tier1LinuxBwrapBackend cannot satisfy requested tier {:?}",
                spec.requested_tier
            )));
        }
        if !self.probe.available {
            return Err(self.unavailable_error(
                &spec,
                self.probe
                    .details
                    .clone()
                    .unwrap_or_else(|| "bwrap capability probe is unavailable".to_string()),
            ));
        }
        if spec.network_policy.mode == NetworkMode::Allowlist {
            return Err(SandboxError::InvalidSpec(
                "Tier 1 Bubblewrap cannot enforce network allowlists; use Tier 2 egress proxy or disable networking"
                    .to_string(),
            ));
        }
        if !spec.workspace_root.is_dir() {
            return Err(SandboxError::InvalidPath(format!(
                "workspace {} is not a directory",
                spec.workspace_root.display()
            )));
        }
        let workspace = spec.workspace_root.canonicalize()?;
        let base_cache_root = spec
            .shared_cache_root
            .as_deref()
            .unwrap_or_else(|| self.cache_pool.root_dir());
        let forbidden_caches = forbidden_cache_roots(base_cache_root, SandboxTier::Tier1OsSandbox);
        for mount in &spec.extra_mounts {
            validate_extra_mount_in_context(mount, &workspace, &forbidden_caches)?;
        }
        Ok(SandboxLease::new(
            &spec,
            SandboxBackendKind::LinuxBubblewrap,
            workspace,
        ))
    }

    async fn exec(&self, lease: &SandboxLease, spec: ExecSpec) -> SandboxResult<ExecResult> {
        let decision = CommandRiskClassifier::classify(
            &spec.command,
            SandboxTier::Tier1OsSandbox,
            &self.redaction,
        );
        enforce_risk_decision(&decision, spec.approval_id.as_deref())?;

        let cwd = resolve_cwd(&lease.workspace_root, spec.cwd.as_deref())?;
        let base_cache_root = lease
            .shared_cache_root
            .as_deref()
            .unwrap_or_else(|| self.cache_pool.root_dir());
        let cache_pool = cache_pool_for_lease(&self.cache_pool, lease);
        let env = execution_environment(&cache_pool, &spec).await?;
        let cache_dirs: Vec<PathBuf> = shared_cache_mounts(cache_pool.root_dir())
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
        let forbidden_caches = forbidden_cache_roots(base_cache_root, SandboxTier::Tier1OsSandbox);
        for mount in &lease.extra_mounts {
            validate_extra_mount_in_context(mount, &lease.workspace_root, &forbidden_caches)?;
        }
        let plan = BwrapExecPlan {
            workspace_root: lease.workspace_root.clone(),
            workspace_read_only: lease.workspace_read_only,
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            cache_dirs,
            os_roots: detect_os_roots(),
            extra_mounts: lease.extra_mounts.clone(),
        };
        let args = build_bwrap_args(&plan);
        let program = self.probe.path.clone().ok_or_else(|| {
            SandboxError::CapabilityUnavailable("bwrap path is missing".to_string())
        })?;
        let max_output = spec
            .max_output_bytes
            .unwrap_or(lease.resource_limits.max_output_bytes);
        let process_env = plan.env.clone();
        let raw = run_process(
            &program,
            args.iter().map(OsString::as_os_str),
            &lease.workspace_root,
            &process_env,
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn plan(network_policy: NetworkPolicy) -> BwrapExecPlan {
        let mut env = BTreeMap::new();
        env.insert("CARGO_HOME".to_string(), "/cache/cargo".to_string());
        BwrapExecPlan {
            workspace_root: PathBuf::from("/work/repo"),
            workspace_read_only: false,
            cwd: PathBuf::from("/work/repo/crates/app"),
            command: "cargo test".to_string(),
            env,
            network_policy,
            cache_dirs: vec![PathBuf::from("/cache/cargo")],
            os_roots: vec![BwrapOsRoot::read_only(
                PathBuf::from("/usr"),
                PathBuf::from("/usr"),
            )],
            extra_mounts: Vec::new(),
        }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn bwrap_command_line_is_hardened_and_private_by_default() {
        let args = strings(&build_bwrap_args(&plan(NetworkPolicy::disabled())));
        for required in [
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--ro-bind",
            "--tmpfs",
            "/tmp",
            "--bind",
            "/work/repo",
            "--chdir",
            "/work/repo/crates/app",
        ] {
            assert!(args.iter().any(|arg| arg == required), "missing {required}");
        }
        assert!(!args.iter().any(|arg| arg == "--share-net"));
        assert_eq!(args.last().map(String::as_str), Some("cargo test"));
    }

    #[test]
    fn environment_values_never_appear_in_bwrap_argv() {
        let mut plan = plan(NetworkPolicy::disabled());
        plan.env.insert(
            "OPENSUI_MCP_TOKEN".to_string(),
            "secret-token-must-not-be-argv".to_string(),
        );
        let args = strings(&build_bwrap_args(&plan));
        assert!(!args.iter().any(|arg| arg == "--setenv"));
        assert!(!args
            .iter()
            .any(|arg| arg.contains("secret-token-must-not-be-argv")));
        assert!(!args.iter().any(|arg| arg.contains("OPENSUI_MCP_TOKEN")));
    }

    #[test]
    fn share_net_is_present_only_for_unrestricted_policy() {
        let args = strings(&build_bwrap_args(&plan(NetworkPolicy::unrestricted())));
        assert!(args.iter().any(|arg| arg == "--share-net"));

        let args = strings(&build_bwrap_args(&plan(NetworkPolicy::allowlist(
            vec!["github.com".to_string()],
            Some("http://egress-proxy:8080".to_string()),
        ))));
        assert!(!args.iter().any(|arg| arg == "--share-net"));
    }

    #[tokio::test]
    async fn missing_bwrap_fails_closed_with_require_approval_or_block() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let backend = Tier1LinuxBwrapBackend::new(
            tmp.path().join("missing-bwrap"),
            SharedToolchainCachePool::new(tmp.path().join("caches")),
            RedactionRegistry::new(),
        );
        let err = backend
            .prepare(SandboxSpec::new(
                "missing",
                &workspace,
                SandboxTier::Tier1OsSandbox,
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, SandboxError::Unavailable(_)));
        assert!(err
            .to_string()
            .contains("requires approval or must be blocked"));
    }

    #[tokio::test]
    async fn executes_inside_bwrap_when_host_capability_exists() {
        let probe = probe_binary("bwrap", &["--version"]).await;
        if !probe.available {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let backend = Tier1LinuxBwrapBackend::new(
            probe.path.clone().unwrap(),
            SharedToolchainCachePool::new(tmp.path().join("caches")),
            RedactionRegistry::new(),
        );
        let lease = backend
            .prepare(SandboxSpec::new(
                "real-bwrap",
                &workspace,
                SandboxTier::Tier1OsSandbox,
            ))
            .await
            .unwrap();
        std::env::set_var("OPENSUI_UNALLOWED_HOST_MARKER", "must-not-enter-sandbox");
        let mut env_spec = ExecSpec::new(
            "printf '%s|%s|%s' \"${OPENSUI_TEST_TOKEN:-missing}\" \"${OPENSUI_UNALLOWED_HOST_MARKER:-}\" \"${DOCKER_HOST:-}\"",
        );
        env_spec.env.insert(
            "OPENSUI_TEST_TOKEN".to_string(),
            "injected-through-process-environment".to_string(),
        );
        env_spec.env.insert(
            "DOCKER_HOST".to_string(),
            "unix:///host-control-must-not-enter".to_string(),
        );
        let result = backend.exec(&lease, env_spec).await.unwrap();
        std::env::remove_var("OPENSUI_UNALLOWED_HOST_MARKER");
        assert!(result.success, "stderr: {}", result.stderr);
        assert_eq!(result.stdout, "injected-through-process-environment||");

        tokio::fs::write(tmp.path().join("outside.txt"), b"outside-secret-content")
            .await
            .unwrap();
        let outside = backend
            .exec(&lease, ExecSpec::new("cat ../outside.txt"))
            .await
            .unwrap();
        assert!(!outside.success);
        assert!(!outside.combined_output().contains("outside-secret-content"));
    }

    #[test]
    fn extra_mounts_reject_sensitive_descendants_rw_host_configs_and_overlaps() {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/home/test-user"));
        for bad in [
            PathBuf::from("/"),
            PathBuf::from("/etc"),
            PathBuf::from("/etc/shadow"),
            PathBuf::from("/proc/1/environ"),
            PathBuf::from("/dev/sda"),
            PathBuf::from("/sys/kernel"),
            PathBuf::from("/run/docker.sock"),
            PathBuf::from("/var/run/docker.sock"),
            PathBuf::from("/usr/bin/sh"),
            home.clone(),
            home.join(".ssh"),
            home.join(".ssh/id_rsa"),
            home.join(".aws"),
            home.join(".gnupg"),
            home.join(".bashrc"),
            home.join(".local/bin"),
            PathBuf::from("/tmp/../etc/passwd"),
        ] {
            let mount = ExtraBindMount::read_only(bad.clone(), bad);
            assert!(
                validate_extra_mount(&mount).is_err(),
                "must refuse sensitive extra mount {:?}",
                mount.source
            );
        }

        // Read-write mounts of host provider config/hook dirs must ALWAYS be rejected.
        for rw_provider in [
            home.join(".claude"),
            home.join(".claude/settings.json"),
            home.join(".claude.json"),
            home.join(".codex"),
            home.join(".codex/hooks.json"),
            home.join(".gemini"),
            home.join(".local/share/opencode"),
            home.join(".cache/opencode/packages"),
        ] {
            let rw_mount = ExtraBindMount::read_write(rw_provider.clone(), rw_provider);
            assert!(
                validate_extra_mount(&rw_mount).is_err(),
                "must refuse rw host provider config mount {:?}",
                rw_mount.source
            );
        }

        // Context validation rejects workspace overlap, cache overlap, missing source, and target remapping.
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let cache = tmp.path().join("cache");
        let sbx_home = tmp.path().join("sbx-home");
        let bin_file = tmp.path().join("tool-bin");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&sbx_home).unwrap();
        std::fs::write(&bin_file, "#!/bin/sh\n").unwrap();

        assert!(validate_extra_mount_in_context(
            &ExtraBindMount::read_only(ws.clone(), ws.clone()),
            &ws,
            std::slice::from_ref(&cache),
        )
        .is_err());
        assert!(validate_extra_mount_in_context(
            &ExtraBindMount::read_only(cache.clone(), cache.clone()),
            &ws,
            std::slice::from_ref(&cache),
        )
        .is_err());
        assert!(validate_extra_mount_in_context(
            &ExtraBindMount::read_only(tmp.path().join("missing"), tmp.path().join("missing")),
            &ws,
            std::slice::from_ref(&cache),
        )
        .is_err());
        assert!(validate_extra_mount_in_context(
            &ExtraBindMount::read_only(bin_file.clone(), tmp.path().join("shadowed-target")),
            &ws,
            std::slice::from_ref(&cache),
        )
        .is_err());

        // Ephemeral sandbox home (rw) + read-only binary mount both pass and order rw before ro.
        let mut p = plan(NetworkPolicy::disabled());
        p.workspace_read_only = true;
        p.extra_mounts = vec![
            ExtraBindMount::read_only(bin_file.clone(), bin_file.clone()),
            ExtraBindMount::read_write(sbx_home.clone(), sbx_home.clone()),
        ];
        let args = strings(&build_bwrap_args(&p));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--ro-bind" && w[1] == "/work/repo"));
        let rw_pos = args
            .windows(2)
            .position(|w| w[0] == "--bind" && w[1] == sbx_home.to_string_lossy())
            .expect("rw ephemeral home bind present");
        let ro_pos = args
            .windows(2)
            .position(|w| w[0] == "--ro-bind" && w[1] == bin_file.to_string_lossy())
            .expect("ro binary bind present");
        assert!(
            rw_pos < ro_pos,
            "read-only binary mount must come AFTER writable ephemeral home mount"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/cache/cargo"),
            "Plan/WorkspaceOnly must also mount cache_dirs --ro-bind: {args:?}"
        );
        assert!(
            !args
                .windows(2)
                .any(|w| w[0] == "--bind" && w[1] == "/cache/cargo"),
            "Plan/WorkspaceOnly must never rw-bind cache_dirs: {args:?}"
        );
    }

    #[tokio::test]
    async fn tier1_isolates_cache_root_from_tier0_and_enforces_ro_cache_in_plan() {
        let tmp = tempfile::tempdir().unwrap();
        let base_cache = tmp.path().join("caches");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&base_cache).unwrap();
        std::fs::create_dir_all(base_cache.join("cargo")).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let t0 = crate::tier_scoped_cache_root(&base_cache, SandboxTier::Tier0LocalTrusted);
        let t1 = crate::tier_scoped_cache_root(&base_cache, SandboxTier::Tier1OsSandbox);
        let t2 = crate::tier_scoped_cache_root(&base_cache, SandboxTier::Tier2RootlessContainer);
        assert_eq!(t0, base_cache);
        assert_eq!(t1, base_cache.join("tier1-isolated"));
        assert_eq!(t2, base_cache.join("tier2-isolated"));
        assert_eq!(
            crate::tier_scoped_cache_root(&t1, SandboxTier::Tier1OsSandbox),
            t1,
            "tier_scoped_cache_root must be idempotent"
        );

        let Ok(backend) = Tier1LinuxBwrapBackend::detect(
            SharedToolchainCachePool::new(&base_cache),
            RedactionRegistry::new(),
        )
        .await
        else {
            return;
        };

        // Extra mounts targeting Tier-0 base cache root must be refused fail-closed.
        let mut bad_spec = SandboxSpec::new("bad-cache-mount", &ws, SandboxTier::Tier1OsSandbox);
        bad_spec.shared_cache_root = Some(base_cache.clone());
        bad_spec.extra_mounts = vec![ExtraBindMount::read_write(
            base_cache.join("cargo"),
            base_cache.join("cargo"),
        )];
        assert!(
            backend.prepare(bad_spec).await.is_err(),
            "Tier-1 must refuse extra mounts overlapping Tier-0 base cache root"
        );

        // Real bwrap Plan execution: CARGO_HOME must be under tier1-isolated AND read-only.
        let mut plan_spec = SandboxSpec::new("plan-cache-ro", &ws, SandboxTier::Tier1OsSandbox);
        plan_spec.shared_cache_root = Some(base_cache.clone());
        plan_spec.workspace_read_only = true;
        let lease = backend.prepare(plan_spec).await.unwrap();
        let res = backend
            .exec(
                &lease,
                ExecSpec::new(
                    "if touch \"$CARGO_HOME/config.toml\" 2>/dev/null; then c=WRITABLE; else c=READ_ONLY; fi; printf '%s|%s' \"$CARGO_HOME\" \"$c\"",
                ),
            )
            .await
            .unwrap();
        assert!(res.success, "bwrap exec failed: {}", res.stderr);
        assert!(
            res.stdout.contains("tier1-isolated/cargo|READ_ONLY"),
            "expected isolated read-only CARGO_HOME in Plan mode, got: {}",
            res.stdout
        );
        assert!(
            !base_cache.join("cargo/config.toml").exists(),
            "Tier-0 CARGO_HOME must remain completely untouched"
        );
    }
}
