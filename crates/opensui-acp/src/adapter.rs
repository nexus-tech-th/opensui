use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile, SandboxTier, TurnContextDelta};
use opensui_vault::RedactionRegistry;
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

#[derive(Clone)]
pub struct ProviderTurnRequest {
    pub thread_id: String,
    pub agent_id: String,
    pub provider: String,
    pub model: String,
    pub reasoning_effort: String,
    /// Optional provider-instance-specific HTTP endpoint. Local/OpenAI-compatible
    /// adapters validate this as http/https before use; CLI providers ignore it.
    pub endpoint_url: Option<String>,
    pub working_dir: PathBuf,
    pub system_instructions: String,
    pub profile: RuntimeInstructionsProfile,
    /// Existing native provider session id if attempting resume.
    pub resume_session_id: Option<String>,
    /// Budgeted Portable Handoff text retained for session-continuity decisions. New
    /// compiler-generated context is carried in `turn_context_deltas`; legacy callers that
    /// only set this field still have it rendered by provider adapters.
    pub portable_handoff: Option<String>,
    /// Dynamic per-turn context separated from cacheable system instructions.
    pub turn_context_deltas: Vec<TurnContextDelta>,
    pub prompt: String,
    /// Optional scoped MCP connection info injected into the provider CLI.
    pub mcp_endpoint_url: Option<String>,
    pub mcp_session_token: Option<String>,
    /// Immutable child ceiling propagated into provider CLI flags. Rust remains authoritative;
    /// these flags are defense-in-depth, never policy by prompt.
    pub permission_ceiling: AccessPolicy,
    /// Minimum/honest execution sandbox tier requested by the control plane.
    pub sandbox_tier: SandboxTier,
    /// Shared live redaction registry containing registered vault secrets + built-in patterns.
    /// Every sandboxed provider execution uses this registry so vault secrets never leak via
    /// provider stdout/stderr or failure diagnostics.
    pub redaction: RedactionRegistry,
    /// Scoped secrets redeemed from `opensui-vault` for this thread's execution environment.
    /// Injected strictly via scrubbed child process environment (never in prompts, SQLite, or argv).
    pub secret_env: BTreeMap<String, String>,
    /// Whether provider CLI execution may reuse minimal host CLI login files. Explicit
    /// vault API-key instances set this false so host OAuth/account credentials cannot
    /// silently fallback, be exposed, or cross account boundaries.
    pub allow_host_auth_files: bool,
    /// Persistent per-provider-instance credential home for managed hosted OAuth/device
    /// identities. When set, this exact private root is the CLI HOME for execution;
    /// legacy unpinned execution leaves it unset and preserves host-home behavior.
    pub managed_credential_root: Option<PathBuf>,
    /// Optional incremental assistant-text observer. Providers emit truthful text
    /// deltas parsed from their JSONL/event streams; this is never raw stdout noise.
    pub on_delta: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

impl fmt::Debug for ProviderTurnRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderTurnRequest")
            .field("thread_id", &self.thread_id)
            .field("agent_id", &self.agent_id)
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("endpoint_url", &self.endpoint_url)
            .field("working_dir", &self.working_dir)
            .field("system_instructions", &self.system_instructions)
            .field("profile", &self.profile)
            .field("resume_session_id", &self.resume_session_id)
            .field("portable_handoff", &self.portable_handoff)
            .field("turn_context_deltas", &self.turn_context_deltas)
            .field("prompt", &self.prompt)
            .field("mcp_endpoint_url", &self.mcp_endpoint_url)
            .field(
                "mcp_session_token",
                &self.mcp_session_token.as_ref().map(|_| "<redacted>"),
            )
            .field("permission_ceiling", &self.permission_ceiling)
            .field("sandbox_tier", &self.sandbox_tier)
            .field(
                "secret_env_keys",
                &self.secret_env.keys().collect::<Vec<_>>(),
            )
            .field(
                "managed_credential_root",
                &self
                    .managed_credential_root
                    .as_ref()
                    .map(|_| "<configured>"),
            )
            .field("on_delta", &self.on_delta.as_ref().map(|_| "<callback>"))
            .finish()
    }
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
