pub mod acp_protocol;
pub mod acp_registry;
pub mod adapter;
pub mod handoff;
pub mod instructions;
pub mod providers;
pub mod registry;

pub use acp_protocol::{AcpCommandSpec, AcpProtocolClient};
pub use acp_registry::{
    auto_update_mode_from_env, AcpAgentLaunch, AcpAgentOverride, AcpAutoUpdateMode,
    AcpBinaryTarget, AcpDistribution, AcpDistributionKind, AcpNpxDistribution, AcpRegistryAgent,
    AcpRegistryCatalogAgent, AcpRegistryCatalogSnapshot, AcpRegistryDocument, AcpRegistryError,
    AcpRegistryManager, AcpRegistryOverrides, AcpRegistrySource, AcpRegistryState,
    AcpRegistrySyncResult, AcpSyncFailure, AcpSyncReport, AcpUvxDistribution, InstalledAcpAgent,
};
pub use adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderTurnRequest,
    ProviderTurnResponse, TokenUsage,
};
pub use handoff::{ContextHandoffService, PortableHandoffBundle};
pub use instructions::{
    portable_handoff_delta, upsert_portable_handoff_delta, InstructionBuilder,
    PORTABLE_HANDOFF_FRAMING,
};
pub use providers::{
    sweep_stale_sandbox_homes, ClaudeCliAdapter, CodexCliAdapter, GeminiCliAdapter,
    LocalOpenAiAdapter, MockProviderAdapter, OpenCodeAcpAdapter,
};
pub use registry::{AcpRegistryAdapter, AcpRegistryProviderMetadata, ProviderRegistry};
