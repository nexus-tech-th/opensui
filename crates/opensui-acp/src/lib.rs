pub mod acp_protocol;
pub mod acp_registry;
pub mod adapter;
pub mod handoff;
pub mod instructions;
pub mod providers;
pub mod registry;

pub use acp_protocol::{AcpCommandSpec, AcpProtocolClient};
pub use acp_registry::{
    AcpAgentLaunch, AcpAgentOverride, AcpBinaryTarget, AcpDistribution, AcpDistributionKind,
    AcpNpxDistribution, AcpRegistryAgent, AcpRegistryDocument, AcpRegistryError,
    AcpRegistryManager, AcpRegistryOverrides, AcpRegistrySource, AcpRegistryState,
    AcpRegistrySyncResult, AcpSyncFailure, AcpSyncReport, AcpUvxDistribution, InstalledAcpAgent,
};
pub use adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderTurnRequest,
    ProviderTurnResponse, TokenUsage,
};
pub use handoff::{ContextHandoffService, PortableHandoffBundle};
pub use instructions::InstructionBuilder;
pub use providers::{
    ClaudeCliAdapter, CodexCliAdapter, GeminiCliAdapter, LocalOpenAiAdapter, MockProviderAdapter,
    OpenCodeAcpAdapter,
};
pub use registry::{AcpRegistryAdapter, AcpRegistryProviderMetadata, ProviderRegistry};
