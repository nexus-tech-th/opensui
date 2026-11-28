use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use opensui_protocol::SandboxTier;
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use opensui_worktree::SharedToolchainCachePool;

use crate::backend::{
    cache_pool_for_lease, enforce_risk_decision, exec_result_from_raw, execution_environment,
    probe_binary, resolve_cwd, resolve_workspace_path, shared_cache_mounts, write_file_no_follow,
    BinaryProbe, ExecResult, ExecSpec, NetworkMode, NetworkPolicy, SandboxBackend,
    SandboxBackendKind, SandboxCapabilities, SandboxLease, SandboxSpec,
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
    pub cwd: PathBuf,
    pub command: String,
    pub env: BTreeMap<String, String>,
    pub network_policy: NetworkPolicy,
    pub cache_dirs: Vec<PathBuf>,
    pub os_roots: Vec<BwrapOsRoot>,
}

/// Build a hardened Bubblewrap command line. The workspace and explicit shared
/// cache directories are the only read-write host paths; OS roots are read-only,
/// `/tmp` is private, and `--share-net` is present only for an explicitly
/// unrestricted network policy.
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

    args.extend([
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--dev"),
        OsString::from("/dev"),
        OsString::from("--tmpfs"),
        OsString::from("/tmp"),
        OsString::from("--bind"),
        plan.workspace_root.clone().into_os_string(),
        plan.workspace_root.clone().into_os_string(),
    ]);

    for cache_dir in &plan.cache_dirs {
        args.push(OsString::from("--bind"));
        args.push(cache_dir.clone().into_os_string());
        args.push(cache_dir.clone().into_os_string());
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
        let cache_pool = cache_pool_for_lease(&self.cache_pool, lease);
        let env = execution_environment(&cache_pool, &spec).await?;
        let cache_dirs = shared_cache_mounts(cache_pool.root_dir())
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
        let plan = BwrapExecPlan {
            workspace_root: lease.workspace_root.clone(),
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            cache_dirs,
            os_roots: detect_os_roots(),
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
        let cache_pool = cache_pool_for_lease(&self.cache_pool, lease);
        let env = execution_environment(&cache_pool, &spec).await?;
        let cache_dirs = shared_cache_mounts(cache_pool.root_dir())
            .into_iter()
            .filter(|path| path.is_dir())
            .collect();
        let plan = BwrapExecPlan {
            workspace_root: lease.workspace_root.clone(),
            cwd,
            command: spec.command.clone(),
            env,
            network_policy: lease.network_policy.clone(),
            cache_dirs,
            os_roots: detect_os_roots(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(network_policy: NetworkPolicy) -> BwrapExecPlan {
        let mut env = BTreeMap::new();
        env.insert("CARGO_HOME".to_string(), "/cache/cargo".to_string());
        BwrapExecPlan {
            workspace_root: PathBuf::from("/work/repo"),
            cwd: PathBuf::from("/work/repo/crates/app"),
            command: "cargo test".to_string(),
            env,
            network_policy,
            cache_dirs: vec![PathBuf::from("/cache/cargo")],
            os_roots: vec![BwrapOsRoot::read_only(
                PathBuf::from("/usr"),
                PathBuf::from("/usr"),
            )],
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
}
