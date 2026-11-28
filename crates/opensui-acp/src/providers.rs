use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use opensui_protocol::AccessPolicy;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use uuid::Uuid;

use crate::adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderTurnRequest,
    ProviderTurnResponse, TokenUsage,
};

pub type MockTurnHandler =
    Arc<dyn Fn(ProviderTurnRequest) -> Result<ProviderTurnResponse, ProviderError> + Send + Sync>;

/// Deterministic mock adapter for fast, zero-flakiness unit & end-to-end orchestration tests.
#[derive(Clone)]
pub struct MockProviderAdapter {
    provider_id: &'static str,
    display_name: String,
    models: Vec<String>,
    handler: MockTurnHandler,
}

impl MockProviderAdapter {
    pub fn new(
        provider_id: &'static str,
        display_name: impl Into<String>,
        models: Vec<String>,
        handler: MockTurnHandler,
    ) -> Self {
        Self {
            provider_id,
            display_name: display_name.into(),
            models,
            handler,
        }
    }

    pub fn echo(provider_id: &'static str) -> Self {
        Self::new(
            provider_id,
            format!("Mock ({provider_id})"),
            vec![format!("{provider_id}-mock-model")],
            Arc::new(|req| {
                let sid = req
                    .resume_session_id
                    .clone()
                    .unwrap_or_else(|| format!("sess_{}", Uuid::new_v4().simple()));
                Ok(ProviderTurnResponse {
                    provider_session_id: sid,
                    assistant_text: format!(
                        "[{}:{}] completed: {}",
                        req.provider, req.model, req.prompt
                    ),
                    usage: TokenUsage {
                        uncached_input_tokens: (req.prompt.len() as u64 / 4).max(16),
                        cached_input_tokens: 0,
                        output_tokens: 64,
                        reasoning_tokens: 16,
                    },
                    resumed_existing_session: req.resume_session_id.is_some(),
                    structured_output: None,
                    metadata: serde_json::json!({"mock": true}),
                })
            }),
        )
    }
}

#[async_trait]
impl ProviderAdapter for MockProviderAdapter {
    fn provider_id(&self) -> &'static str {
        self.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: self.provider_id.to_string(),
            display_name: self.display_name.clone(),
            models: self.models.clone(),
            supports_resume: true,
            supports_native_compact: true,
            supports_mcp: true,
            binary_available: true,
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        (self.handler)(req)
    }
}

fn binary_exists(bin: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().expect("provider probe cache").get(bin) {
        return *hit;
    }
    let found = std::process::Command::new("which")
        .arg(bin)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    cache
        .lock()
        .expect("provider probe cache")
        .insert(bin.to_string(), found);
    found
}

async fn run_cli_with_stdin(
    mut cmd: Command,
    stdin_text: &str,
    provider: &'static str,
    timeout: Duration,
) -> Result<std::process::Output, ProviderError> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_text.as_bytes()).await?;
        stdin.shutdown().await?;
    }
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(ProviderError::ExecutionFailed {
            provider: provider.into(),
            message: format!("provider CLI timed out after {} seconds", timeout.as_secs()),
        }),
    }
}

fn cli_timeout() -> Duration {
    Duration::from_secs(
        std::env::var("OPENSUI_PROVIDER_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(600)
            .clamp(5, 3600),
    )
}

fn compose_cli_prompt(req: &ProviderTurnRequest) -> String {
    let mut prompt = String::new();
    if let Some(handoff) = &req.portable_handoff {
        prompt.push_str(handoff);
        prompt.push_str("\n---\n");
    }
    prompt.push_str(&req.prompt);
    prompt
}

/// Real Claude Code CLI adapter (`claude -p ... --output-format json`) with `kill_on_drop(true)`.
#[derive(Debug, Default, Clone)]
pub struct ClaudeCliAdapter;

#[async_trait]
impl ProviderAdapter for ClaudeCliAdapter {
    fn provider_id(&self) -> &'static str {
        "claude-code"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "claude-code".to_string(),
            display_name: "Claude Code".to_string(),
            models: vec![
                "claude-opus-5-5".to_string(),
                "claude-sonnet-5-5".to_string(),
                "claude-haiku-5-5".to_string(),
            ],
            supports_resume: true,
            supports_native_compact: true,
            supports_mcp: true,
            binary_available: binary_exists("claude"),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = compose_cli_prompt(&req);
        let mut cmd = Command::new("claude");
        cmd.current_dir(&req.working_dir)
            .kill_on_drop(true)
            .arg("-p")
            .arg("--output-format")
            .arg("json")
            .arg("--model")
            .arg(&req.model)
            .arg("--append-system-prompt")
            .arg(&req.system_instructions);

        match req.permission_ceiling {
            AccessPolicy::WorkspaceOnly => {
                cmd.arg("--permission-mode")
                    .arg("workspace-only")
                    .arg("--allowedTools")
                    .arg("Read,Grep,Glob,Edit,Write");
            }
            AccessPolicy::AskFirst => {
                cmd.arg("--permission-mode").arg("default");
            }
            AccessPolicy::AutonomousPr => {
                cmd.arg("--permission-mode").arg("acceptEdits");
            }
            AccessPolicy::FullAutoMerge => {
                cmd.arg("--permission-mode").arg("bypassPermissions");
            }
        }

        if let Some(sid) = &req.resume_session_id {
            cmd.arg("--resume").arg(sid);
        }
        if let (Some(url), Some(tok)) = (&req.mcp_endpoint_url, &req.mcp_session_token) {
            let bridge = serde_json::json!({
                "mcpServers": {
                    "opensui": {
                        "command": "opensui",
                        "args": ["mcp-bridge", "--url", url, "--token", tok]
                    }
                }
            });
            let mut path = std::env::temp_dir();
            path.push(format!("opensui-mcp-{}.json", Uuid::new_v4().simple()));
            if tokio::fs::write(
                &path,
                serde_json::to_vec_pretty(&bridge).unwrap_or_default(),
            )
            .await
            .is_ok()
            {
                cmd.arg("--mcp-config").arg(&path);
            }
            cmd.env("OPENSUI_MCP_URL", url);
            cmd.env("OPENSUI_MCP_TOKEN", tok);
        }

        let output = run_cli_with_stdin(cmd, &prompt, "claude-code", cli_timeout()).await?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !output.status.success() {
            let lower = format!("{stdout} {stderr}").to_lowercase();
            if lower.contains("rate limit")
                || lower.contains("usage limit")
                || lower.contains("429")
            {
                return Err(ProviderError::UsageLimitExceeded {
                    provider: "claude-code".into(),
                    resets_at: None,
                    message: stderr.trim().to_string(),
                });
            }
            if req.resume_session_id.is_some() && lower.contains("session") {
                return Err(ProviderError::SessionExpired {
                    provider: "claude-code".into(),
                    session_id: req.resume_session_id.unwrap_or_default(),
                });
            }
            return Err(ProviderError::ExecutionFailed {
                provider: "claude-code".into(),
                message: if stderr.is_empty() { stdout } else { stderr },
            });
        }

        let parsed: serde_json::Value =
            serde_json::from_str(&stdout).unwrap_or_else(|_| serde_json::json!({"result": stdout}));
        let session_id = parsed
            .get("session_id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or(req.resume_session_id.clone())
            .unwrap_or_else(|| format!("claude_{}", Uuid::new_v4().simple()));
        let text = parsed
            .get("result")
            .and_then(|v| v.as_str())
            .unwrap_or(&stdout)
            .to_string();

        Ok(ProviderTurnResponse {
            provider_session_id: session_id,
            assistant_text: text,
            usage: parse_claude_usage(&parsed),
            resumed_existing_session: req.resume_session_id.is_some(),
            structured_output: None,
            metadata: parsed,
        })
    }
}

fn parse_claude_usage(parsed: &serde_json::Value) -> TokenUsage {
    let usage = parsed
        .get("usage")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let get = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| usage.get(*k).and_then(|v| v.as_u64()))
            .unwrap_or(0)
    };
    TokenUsage {
        uncached_input_tokens: get(&["input_tokens", "uncached_input_tokens"]),
        cached_input_tokens: get(&["cache_read_input_tokens", "cached_input_tokens"]),
        output_tokens: get(&["output_tokens"]),
        reasoning_tokens: get(&["reasoning_tokens"]),
    }
}

/// Real Codex CLI adapter (`codex exec ...`) with `kill_on_drop(true)`.
#[derive(Debug, Default, Clone)]
pub struct CodexCliAdapter;

#[async_trait]
impl ProviderAdapter for CodexCliAdapter {
    fn provider_id(&self) -> &'static str {
        "codex"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            models: vec![
                "gpt-6.2-sol".to_string(),
                "gpt-6.2-astra".to_string(),
                "gpt-6.1-terra".to_string(),
            ],
            supports_resume: true,
            supports_native_compact: true,
            supports_mcp: true,
            binary_available: binary_exists("codex"),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let mut cmd = Command::new("codex");
        cmd.current_dir(&req.working_dir)
            .kill_on_drop(true)
            .arg("exec")
            .arg("--model")
            .arg(&req.model)
            .arg("--sandbox")
            .arg(match req.permission_ceiling {
                AccessPolicy::WorkspaceOnly => "read-only",
                _ => "workspace-write",
            });
        if let Some(url) = &req.mcp_endpoint_url {
            cmd.env("OPENSUI_MCP_URL", url);
        }
        if let Some(tok) = &req.mcp_session_token {
            cmd.env("OPENSUI_MCP_TOKEN", tok);
        }

        let output = run_cli_with_stdin(cmd, &prompt, "codex", cli_timeout()).await?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !output.status.success() {
            let lower = format!("{stdout} {stderr}").to_lowercase();
            if lower.contains("usage limit")
                || lower.contains("rate limit")
                || lower.contains("429")
            {
                return Err(ProviderError::UsageLimitExceeded {
                    provider: "codex".into(),
                    resets_at: None,
                    message: stderr.trim().to_string(),
                });
            }
            return Err(ProviderError::ExecutionFailed {
                provider: "codex".into(),
                message: if stderr.is_empty() { stdout } else { stderr },
            });
        }

        Ok(ProviderTurnResponse {
            provider_session_id: req
                .resume_session_id
                .clone()
                .unwrap_or_else(|| format!("codex_{}", Uuid::new_v4().simple())),
            assistant_text: stdout,
            usage: TokenUsage::default(),
            resumed_existing_session: false,
            structured_output: None,
            metadata: serde_json::json!({}),
        })
    }
}

/// Real OpenCode adapter (`opencode run ...` / ACP-capable) with `kill_on_drop(true)`.
#[derive(Debug, Default, Clone)]
pub struct OpenCodeAcpAdapter;

#[async_trait]
impl ProviderAdapter for OpenCodeAcpAdapter {
    fn provider_id(&self) -> &'static str {
        "opencode"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "opencode".to_string(),
            display_name: "OpenCode (ACP)".to_string(),
            models: vec!["default".to_string()],
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available: binary_exists("opencode"),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let mut cmd = Command::new("opencode");
        cmd.current_dir(&req.working_dir)
            .kill_on_drop(true)
            .arg("run");
        if let Some(url) = &req.mcp_endpoint_url {
            cmd.env("OPENSUI_MCP_URL", url);
        }
        if let Some(tok) = &req.mcp_session_token {
            cmd.env("OPENSUI_MCP_TOKEN", tok);
        }

        let output = run_cli_with_stdin(cmd, &prompt, "opencode", cli_timeout()).await?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !output.status.success() {
            return Err(ProviderError::ExecutionFailed {
                provider: "opencode".into(),
                message: if stderr.is_empty() { stdout } else { stderr },
            });
        }
        Ok(ProviderTurnResponse {
            provider_session_id: req
                .resume_session_id
                .clone()
                .unwrap_or_else(|| format!("opencode_{}", Uuid::new_v4().simple())),
            assistant_text: stdout,
            usage: TokenUsage::default(),
            resumed_existing_session: false,
            structured_output: None,
            metadata: serde_json::json!({}),
        })
    }
}

/// Real Gemini CLI adapter (`gemini -p ...` / ACP-capable) with `kill_on_drop(true)`.
#[derive(Debug, Default, Clone)]
pub struct GeminiCliAdapter;

#[async_trait]
impl ProviderAdapter for GeminiCliAdapter {
    fn provider_id(&self) -> &'static str {
        "gemini"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "gemini".to_string(),
            display_name: "Gemini CLI (ACP)".to_string(),
            models: vec!["gemini-2.5-pro".to_string(), "gemini-2.5-flash".to_string()],
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available: binary_exists("gemini"),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let mut cmd = Command::new("gemini");
        cmd.current_dir(&req.working_dir)
            .kill_on_drop(true)
            .arg("-m")
            .arg(&req.model)
            .arg("-p");
        if let Some(url) = &req.mcp_endpoint_url {
            cmd.env("OPENSUI_MCP_URL", url);
        }
        if let Some(tok) = &req.mcp_session_token {
            cmd.env("OPENSUI_MCP_TOKEN", tok);
        }

        let output = run_cli_with_stdin(cmd, &prompt, "gemini", cli_timeout()).await?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !output.status.success() {
            let lower = format!("{stdout} {stderr}").to_lowercase();
            if lower.contains("quota") || lower.contains("rate limit") || lower.contains("429") {
                return Err(ProviderError::UsageLimitExceeded {
                    provider: "gemini".into(),
                    resets_at: None,
                    message: stderr.trim().to_string(),
                });
            }
            return Err(ProviderError::ExecutionFailed {
                provider: "gemini".into(),
                message: if stderr.is_empty() { stdout } else { stderr },
            });
        }
        Ok(ProviderTurnResponse {
            provider_session_id: req
                .resume_session_id
                .clone()
                .unwrap_or_else(|| format!("gemini_{}", Uuid::new_v4().simple())),
            assistant_text: stdout,
            usage: TokenUsage::default(),
            resumed_existing_session: false,
            structured_output: None,
            metadata: serde_json::json!({}),
        })
    }
}

/// Local OpenAI-compatible HTTP adapter for Ollama (`http://127.0.0.1:11434/v1`) or vLLM.
#[derive(Debug, Clone)]
pub struct LocalOpenAiAdapter {
    base_url: String,
    client: reqwest::Client,
}

impl Default for LocalOpenAiAdapter {
    fn default() -> Self {
        let base_url = std::env::var("OPENSUI_LOCAL_OPENAI_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:11434/v1".to_string());
        Self {
            base_url,
            client: reqwest::Client::new(),
        }
    }
}

impl LocalOpenAiAdapter {
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            client: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl ProviderAdapter for LocalOpenAiAdapter {
    fn provider_id(&self) -> &'static str {
        "local"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "local".to_string(),
            display_name: "Local LLM (Ollama / vLLM)".to_string(),
            models: vec![
                "qwen2.5-coder:32b".to_string(),
                "deepseek-r1:32b".to_string(),
            ],
            supports_resume: false,
            supports_native_compact: false,
            supports_mcp: false,
            binary_available: binary_exists("ollama")
                || std::env::var("OPENSUI_LOCAL_OPENAI_URL").is_ok(),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let user_content = compose_cli_prompt(&req);
        let body = serde_json::json!({
            "model": req.model,
            "messages": [
                { "role": "system", "content": req.system_instructions },
                { "role": "user", "content": user_content }
            ]
        });

        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: e.to_string(),
            })?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: e.to_string(),
            })?;
        if !status.is_success() {
            return Err(ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: format!("HTTP {status}: {text}"),
            });
        }

        let parsed: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: format!("invalid JSON response: {e}"),
            })?;
        let assistant_text = parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let prompt_tokens = parsed["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        let completion_tokens = parsed["usage"]["completion_tokens"].as_u64().unwrap_or(0);

        Ok(ProviderTurnResponse {
            provider_session_id: format!("local_{}", Uuid::new_v4().simple()),
            assistant_text,
            usage: TokenUsage {
                uncached_input_tokens: prompt_tokens,
                cached_input_tokens: 0,
                output_tokens: completion_tokens,
                reasoning_tokens: 0,
            },
            resumed_existing_session: false,
            structured_output: None,
            metadata: serde_json::json!({ "endpoint": url }),
        })
    }
}
