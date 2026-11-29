use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use opensui_protocol::SandboxTier;
use opensui_sandbox::{
    ExecResult, ExecSpec, NetworkPolicy, SandboxBackend, SandboxError, SandboxLease, SandboxSpec,
    Tier0LocalBackend, Tier1LinuxBwrapBackend, Tier2RootlessContainerBackend,
};
use opensui_vault::RedactionRegistry;
use opensui_worktree::SharedToolchainCachePool;

use crate::error::{VerifyError, VerifyResult};

/// One-shot control-plane command verification request. The requested sandbox tier is
/// strict: this API either satisfies exactly that tier or fails closed; it never silently
/// downgrades a Tier 1/2/3 request to a trusted local process.
#[derive(Debug, Clone)]
pub struct VerifyCommandSandboxRequest {
    pub workspace_root: PathBuf,
    pub command: String,
    pub requested_tier: SandboxTier,
    pub network_policy: NetworkPolicy,
    pub container_image: Option<String>,
    pub cache_pool: SharedToolchainCachePool,
    pub redaction: RedactionRegistry,
    pub timeout: Duration,
    pub approval_id: Option<String>,
    pub extra_env: BTreeMap<String, String>,
}

impl VerifyCommandSandboxRequest {
    pub fn new(
        workspace_root: impl Into<PathBuf>,
        command: impl Into<String>,
        requested_tier: SandboxTier,
        cache_pool: SharedToolchainCachePool,
        redaction: RedactionRegistry,
    ) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            command: command.into(),
            requested_tier,
            network_policy: NetworkPolicy::disabled(),
            container_image: None,
            cache_pool,
            redaction,
            timeout: Duration::from_secs(120),
            approval_id: None,
            extra_env: BTreeMap::new(),
        }
    }
}

/// Execute one verification command inside the honestly selected backend for the
/// requested tier. This is the small API `opensui-engine` wires in Wave 4B so the
/// engine no longer hand-builds bwrap commands or falls back to Tier 0 silently.
pub async fn verify_command_with_sandbox(
    request: VerifyCommandSandboxRequest,
) -> VerifyResult<ExecResult> {
    let lease = prepare_exact_tier_lease(&request).await?;
    let mut spec = ExecSpec::new(&request.command);
    spec.timeout = request.timeout;
    spec.approval_id = request.approval_id.clone();
    spec.env = request.extra_env.clone();
    match request.requested_tier {
        SandboxTier::Tier0LocalTrusted => {
            let backend =
                Tier0LocalBackend::new(request.cache_pool.clone(), request.redaction.clone());
            backend.exec(&lease, spec).await.map_err(VerifyError::from)
        }
        SandboxTier::Tier1OsSandbox => {
            let backend = Tier1LinuxBwrapBackend::detect(
                request.cache_pool.clone(),
                request.redaction.clone(),
            )
            .await?;
            backend.exec(&lease, spec).await.map_err(VerifyError::from)
        }
        SandboxTier::Tier2RootlessContainer => {
            let backend = Tier2RootlessContainerBackend::detect(
                request.cache_pool.clone(),
                request.redaction.clone(),
            )
            .await?;
            backend.exec(&lease, spec).await.map_err(VerifyError::from)
        }
        SandboxTier::Tier3MicroVm => Err(SandboxError::CapabilityUnavailable(
            "Tier 3 microVM verification is not implemented; refusing silent downgrade".to_string(),
        )
        .into()),
    }
}

async fn prepare_exact_tier_lease(
    request: &VerifyCommandSandboxRequest,
) -> VerifyResult<SandboxLease> {
    if request.requested_tier == SandboxTier::Tier3MicroVm {
        return Err(SandboxError::CapabilityUnavailable(
            "Tier 3 microVM verification is not implemented; refusing silent downgrade".to_string(),
        )
        .into());
    }
    let mut spec = SandboxSpec::new(
        format!("verify-command-{}", uuid::Uuid::new_v4().simple()),
        &request.workspace_root,
        request.requested_tier,
    );
    spec.network_policy = request.network_policy.clone();
    spec.container_image = request.container_image.clone();
    spec.shared_cache_root = Some(request.cache_pool.root_dir().to_path_buf());
    match request.requested_tier {
        SandboxTier::Tier0LocalTrusted => {
            let backend =
                Tier0LocalBackend::new(request.cache_pool.clone(), request.redaction.clone());
            backend.prepare(spec).await.map_err(VerifyError::from)
        }
        SandboxTier::Tier1OsSandbox => {
            let backend = Tier1LinuxBwrapBackend::detect(
                request.cache_pool.clone(),
                request.redaction.clone(),
            )
            .await?;
            backend.prepare(spec).await.map_err(VerifyError::from)
        }
        SandboxTier::Tier2RootlessContainer => {
            let backend = Tier2RootlessContainerBackend::detect(
                request.cache_pool.clone(),
                request.redaction.clone(),
            )
            .await?;
            backend.prepare(spec).await.map_err(VerifyError::from)
        }
        SandboxTier::Tier3MicroVm => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_sandbox::NetworkMode;

    #[test]
    fn verification_request_defaults_to_network_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let request = VerifyCommandSandboxRequest::new(
            tmp.path(),
            "true",
            SandboxTier::Tier1OsSandbox,
            SharedToolchainCachePool::new(tmp.path().join("caches")),
            RedactionRegistry::new(),
        );
        assert_eq!(request.network_policy.mode, NetworkMode::Disabled);
    }
}
