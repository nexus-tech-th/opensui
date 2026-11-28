use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile, SandboxTier};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("provider '{provider}' not registered")]
    UnknownProvider { provider: String },
    #[error("provider '{provider}' session '{session_id}' expired or cannot resume")]
    SessionExpired {
        provider: String,
        session_id: String,
    },
    #[error("usage limit reached on '{provider}' (resets_at={resets_at:?}): {message}")]
    UsageLimitExceeded {
        provider: String,
        resets_at: Option<DateTime<Utc>>,
        message: String,
    },
    #[error("provider execution failed on '{provider}': {message}")]
    ExecutionFailed { provider: String, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub provider_id: String,
    pub display_name: String,
    pub models: Vec<String>,
    pub supports_resume: bool,
    pub supports_native_compact: bool,
    pub supports_mcp: bool,
    pub binary_available: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub uncached_input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
}

impl TokenUsage {
    pub fn total_context_tokens(&self) -> u64 {
        self.uncached_input_tokens + self.cached_input_tokens + self.output_tokens
    }
}

#[derive(Debug, Clone)]
pub struct ProviderTurnRequest {
    pub thread_id: String,
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: String,
    pub working_dir: PathBuf,
    pub system_instructions: String,
    pub profile: RuntimeInstructionsProfile,
    /// Existing native provider session id if attempting resume.
    pub resume_session_id: Option<String>,
    /// Budgeted Portable Handoff text injected when starting fresh / switching providers.
    pub portable_handoff: Option<String>,
    pub prompt: String,
    /// Optional scoped MCP connection info injected into the provider CLI.
    pub mcp_endpoint_url: Option<String>,
    pub mcp_session_token: Option<String>,
    /// Immutable child ceiling propagated into provider CLI flags. Rust remains authoritative;
    /// these flags are defense-in-depth, never policy by prompt.
    pub permission_ceiling: AccessPolicy,
    /// Minimum/honest execution sandbox tier requested by the control plane.
    pub sandbox_tier: SandboxTier,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderTurnResponse {
    pub provider_session_id: String,
    pub assistant_text: String,
    pub usage: TokenUsage,
    pub resumed_existing_session: bool,
    /// Optional structured output submitted directly by the provider turn.
    pub structured_output: Option<serde_json::Value>,
    /// Optional tool calls requested during scripted/mock execution.
    pub metadata: serde_json::Value,
}

/// Unified provider adapter interface covering ACP CLIs, native CLI harnesses, and deterministic mocks.
#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    fn provider_id(&self) -> &'static str;
    fn capabilities(&self) -> ProviderCapabilities;
    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError>;
}
