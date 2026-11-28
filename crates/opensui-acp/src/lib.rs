pub mod adapter;
pub mod handoff;
pub mod instructions;
pub mod providers;
pub mod registry;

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
pub use registry::ProviderRegistry;
