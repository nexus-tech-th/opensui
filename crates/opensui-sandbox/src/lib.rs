pub mod artifacts;
pub mod backend;
pub mod bwrap;
pub mod container;
pub mod environment;
pub mod error;
pub mod local;
mod process;
pub mod trust;

pub use artifacts::{ArtifactKind, ArtifactLinks, ArtifactRef, ArtifactStore};
pub use backend::{
    format_windows_cmd_raw_arg, probe_binary, probe_host_capabilities,
    probe_host_capabilities_on_path, tier_scoped_cache_root, BinaryProbe, CaptureTarget,
    ExecResult, ExecSpec, ExtraBindMount, HostCapabilityProbes, NetworkMode, NetworkPolicy,
    RecordingHandle, ResourceLimits, SandboxBackend, SandboxBackendKind, SandboxCapabilities,
    SandboxLease, SandboxSpec,
};
pub use bwrap::{
    build_bwrap_args, detect_os_roots, validate_extra_mount, validate_extra_mount_in_context,
    BwrapExecPlan, BwrapOsRoot, Tier1LinuxBwrapBackend,
};
pub use container::{
    build_container_invocation, probe_container_runtime, ContainerExecPlan, ContainerRuntimeKind,
    ContainerRuntimeProbe, Tier2RootlessContainerBackend,
};
pub use environment::{
    ArtifactRetention, DockerEnvironmentConfig, EnvironmentBlueprint, EnvironmentPlatform,
    EnvironmentSecretRef, EnvironmentStep, ENVIRONMENT_BLUEPRINT_PATH,
};
pub use error::{SandboxError, SandboxResult};
pub use local::Tier0LocalBackend;
pub use process::SandboxStream;
#[cfg(windows)]
pub use process::{
    spawn_in_windows_job, terminate_windows_child_tree, terminate_windows_process_tree,
    WindowsJobGuard,
};
pub use trust::{RepoTrustState, SandboxUnavailable, TierAvailability, TrustedRepositoryPolicy};
