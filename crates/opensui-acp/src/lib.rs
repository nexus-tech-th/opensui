pub mod acp_protocol;
pub mod acp_registry;
pub mod adapter;
pub mod app_catalog;
pub mod auth_runner;
pub mod handoff;
pub mod instructions;
pub mod mcp_app_client;
mod mcp_process_group;
pub mod mcp_provisioned;
mod mcp_stdio_sandbox;
pub mod providers;
pub mod registry;

#[cfg(test)]
mod test_support;

pub use acp_protocol::{
    parse_acp_model_catalog, AcpCommandSpec, AcpModelCatalog, AcpProtocolClient,
};
pub use acp_registry::{
    auto_update_mode_from_env, verify_launch_integrity, AcpAgentLaunch, AcpAgentOverride,
    AcpAutoUpdateMode, AcpBinaryTarget, AcpDistribution, AcpDistributionKind, AcpNpxDistribution,
    AcpRegistryAgent, AcpRegistryCatalogAgent, AcpRegistryCatalogSnapshot, AcpRegistryDocument,
    AcpRegistryError, AcpRegistryManager, AcpRegistryOverrides, AcpRegistrySource,
    AcpRegistryState, AcpRegistrySyncResult, AcpSyncFailure, AcpSyncReport, AcpUvxDistribution,
    CachedAgentModels, InstalledAcpAgent, MODELS_CACHE_TTL_SECS, REGISTRY_MODELS_CACHE_FILE,
};
pub use adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderModelInfo,
    ProviderModelProbeResult, ProviderTurnRequest, ProviderTurnResponse, TokenUsage,
};
pub use app_catalog::{
    builtin_application_catalog, builtin_application_catalog_with_availability,
    find_catalog_application,
};
pub use auth_runner::{ProviderAuthError, ProviderAuthManager, ProviderProbeOutcome};
pub use handoff::{ContextHandoffService, PortableHandoffBundle};
pub use instructions::{
    portable_handoff_delta, upsert_portable_handoff_delta, InstructionBuilder,
    PORTABLE_HANDOFF_FRAMING,
};
pub use mcp_app_client::{
    call_mcp_application_tool, probe_mcp_application, McpAppError, McpProbeOutcome,
    McpToolCallOutcome,
};
pub use providers::{
    augmented_path_env, augmented_tool_search_dirs, canonical_api_key_env_var,
    sweep_stale_sandbox_homes, ClaudeCliAdapter, CodexCliAdapter, DevinCliAdapter,
    GeminiCliAdapter, LocalOpenAiAdapter, MockProviderAdapter, OpenCodeAcpAdapter,
};
pub use registry::{AcpRegistryAdapter, AcpRegistryProviderMetadata, ProviderRegistry};
