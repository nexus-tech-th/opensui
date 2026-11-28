use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opensui_protocol::{AccessPolicy, RiskLevel, SandboxTier};
use opensui_sandbox::container::validate_cache_mount_root;
use opensui_sandbox::{
    build_bwrap_args, build_container_args, detect_os_roots, probe_binary, probe_container_runtime,
    BwrapExecPlan, ContainerExecPlan, ContainerRuntimeKind, NetworkPolicy, ResourceLimits,
};
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use opensui_worktree::SharedToolchainCachePool;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use uuid::Uuid;

use crate::adapter::{ProviderError, ProviderTurnRequest, ProviderTurnResponse, TokenUsage};

const DEFAULT_PROTOCOL_TIMEOUT_SECS: u64 = 600;
const MAX_STDERR_CHARS: usize = 64 * 1024;
const MAX_FILE_WRITE_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_TERMINAL_OUTPUT_LIMIT: usize = 64 * 1024;
const MAX_TERMINAL_OUTPUT_LIMIT: usize = 1024 * 1024;

/// Resolved executable invocation for an ACP-speaking agent. `program` is either
/// a PATH-resolved executable (`npx`, `uvx`, a user override) or an absolute
/// registry-installed binary path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpCommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Registry-owned install directory. Tier 1/2 interactive launches bind this
    /// exact directory read-only so globally installed agents remain immutable.
    pub install_dir: Option<PathBuf>,
}

impl AcpCommandSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            install_dir: None,
        }
    }
}

/// Genuine Zed Agent Client Protocol stdio JSON-RPC 2.0 client. One instance
/// executes one provider turn; durable resume is intentionally represented by
/// `session/load` on a newly spawned agent process, not by retaining children.
#[derive(Debug, Clone)]
pub struct AcpProtocolClient {
    timeout: Duration,
}

impl Default for AcpProtocolClient {
    fn default() -> Self {
        let secs = std::env::var("OPENSUI_PROVIDER_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_PROTOCOL_TIMEOUT_SECS)
            .clamp(5, 3600);
        Self {
            timeout: Duration::from_secs(secs),
        }
    }
}

impl AcpProtocolClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }

    pub async fn execute_turn(
        &self,
        command: &AcpCommandSpec,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let provider = if req.provider.trim().is_empty() {
            "acp"
        } else {
            req.provider.as_str()
        };
        let workspace = canonical_workspace(&req.working_dir).map_err(|message| {
            ProviderError::ExecutionFailed {
                provider: provider.into(),
                message,
            }
        })?;
        let redaction = RedactionRegistry::new();
        if let Some(token) = &req.mcp_session_token {
            redaction.register_secret(token);
        }
        let context = SandboxExecutionContext {
            workspace_root: workspace.clone(),
            sandbox_tier: req.sandbox_tier,
            container_image: std::env::var("OPENSUI_PROVIDER_CONTAINER_IMAGE").ok(),
        };
        let child = spawn_sandboxed_command(command, &context, &redaction)
            .await
            .map_err(|message| ProviderError::ExecutionFailed {
                provider: provider.into(),
                message,
            })?;

        let handler = Arc::new(ClientRequestHandler::new(
            workspace.clone(),
            req.permission_ceiling,
            req.sandbox_tier,
            context.container_image.clone(),
            redaction.clone(),
        ));
        let mut connection = AcpConnection::spawn(child, Arc::clone(&handler));
        let result = self
            .execute_protocol_turn(
                &mut connection,
                command,
                &req,
                provider,
                &redaction,
                &handler,
            )
            .await;
        connection.shutdown().await;
        result
    }

    async fn execute_protocol_turn(
        &self,
        connection: &mut AcpConnection,
        _command: &AcpCommandSpec,
        req: &ProviderTurnRequest,
        provider: &str,
        redaction: &RedactionRegistry,
        handler: &ClientRequestHandler,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let mut events = TurnEventProcessor::new(req.on_delta.clone(), redaction.clone());
        let setup_timeout = self.timeout.min(Duration::from_secs(30));
        let initialize = rpc_with_events(
            connection,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "auth": {"terminal": false},
                    "fs": {"readTextFile": true, "writeTextFile": true},
                    "terminal": true
                },
                "clientInfo": {
                    "name": "opensui",
                    "title": "OpenSUI",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
            &mut events,
            setup_timeout,
            None,
        )
        .await
        .map_err(|err| provider_error(provider, format!("ACP initialize failed: {err}")))?;

        let negotiated = initialize
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        if negotiated != 1 {
            return Err(provider_error(
                provider,
                format!(
                    "unsupported ACP protocol version {negotiated}; OpenSUI supports version 1"
                ),
            ));
        }
        let capabilities = initialize
            .get("agentCapabilities")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let load_session = capabilities
            .get("loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let supports_system_prompt = capabilities
            .pointer("/sessionCapabilities/systemPrompt")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        let mcp_servers = vec![opensui_mcp_server(req)];
        let cwd = req
            .working_dir
            .canonicalize()
            .unwrap_or_else(|_| req.working_dir.clone())
            .to_string_lossy()
            .to_string();
        let system_prompt = supports_system_prompt.then(|| {
            json!({
                "mode": "append",
                "content": [{"type": "text", "text": req.system_instructions}]
            })
        });

        let use_native_load = req.resume_session_id.is_some() && load_session;
        let (session_id, resumed_existing_session) = if use_native_load {
            let resume_id = req.resume_session_id.clone().expect("checked above");
            let mut params = json!({
                "sessionId": resume_id,
                "cwd": cwd,
                "mcpServers": mcp_servers,
            });
            if let Some(system_prompt) = system_prompt.clone() {
                params["systemPrompt"] = system_prompt;
            }
            match rpc_with_events(
                connection,
                "session/load",
                params,
                &mut events,
                setup_timeout,
                None,
            )
            .await
            {
                Ok(_) => (resume_id, true),
                Err(RpcFailure::Remote { code: -32002, .. }) => {
                    return Err(ProviderError::SessionExpired {
                        provider: provider.into(),
                        session_id: resume_id,
                    });
                }
                Err(err) if err.to_string().to_lowercase().contains("session") => {
                    return Err(ProviderError::SessionExpired {
                        provider: provider.into(),
                        session_id: resume_id,
                    });
                }
                Err(err) => {
                    return Err(provider_error(
                        provider,
                        format!("ACP session/load failed: {err}"),
                    ))
                }
            }
        } else {
            let mut params = json!({
                "cwd": cwd,
                "mcpServers": mcp_servers,
            });
            if let Some(system_prompt) = system_prompt.clone() {
                params["systemPrompt"] = system_prompt;
            }
            let created = rpc_with_events(
                connection,
                "session/new",
                params,
                &mut events,
                setup_timeout,
                None,
            )
            .await
            .map_err(|err| provider_error(provider, format!("ACP session/new failed: {err}")))?;
            let session_id = created
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    provider_error(
                        provider,
                        "ACP session/new response did not contain sessionId",
                    )
                })?
                .to_string();
            (session_id, false)
        };

        events.prompt_active = true;
        let prompt_text = compose_acp_prompt(req, supports_system_prompt, resumed_existing_session);
        let prompt_result = rpc_with_events(
            connection,
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": prompt_text}],
            }),
            &mut events,
            self.timeout,
            Some(session_id.as_str()),
        )
        .await
        .map_err(|err| {
            if err.is_timeout() {
                provider_error(
                    provider,
                    format!(
                        "ACP turn timed out after {} seconds; session/cancel was sent before child termination",
                        self.timeout.as_secs()
                    ),
                )
            } else {
                provider_error(provider, format!("ACP session/prompt failed: {err}"))
            }
        })?;

        let stop_reason = prompt_result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let mut usage = parse_prompt_usage(&prompt_result);
        if usage.uncached_input_tokens == 0 {
            if let Some(used) = events.latest_usage_used {
                usage.uncached_input_tokens = used;
            }
        }
        let assistant_text = events.assistant_text.clone();
        let stderr_tail = connection.stderr_tail();
        let permission_decisions = handler.permission_decisions();
        let metadata = redaction.redact_json(&json!({
            "protocol": "zed-acp-jsonrpc-2.0",
            "protocolVersion": negotiated,
            "stopReason": stop_reason,
            "agentInfo": initialize.get("agentInfo").cloned().unwrap_or(Value::Null),
            "agentCapabilities": capabilities,
            "nativeLoadSession": load_session,
            "resumedUsingSessionLoad": resumed_existing_session,
            "systemPromptDeliveredNatively": supports_system_prompt,
            "mcpServersInjected": 1,
            "toolEvents": events.tool_events,
            "usageUpdate": events.latest_usage,
            "permissionDecisions": permission_decisions,
            "stderrTail": stderr_tail,
        }));

        Ok(ProviderTurnResponse {
            provider_session_id: session_id,
            assistant_text,
            usage,
            resumed_existing_session,
            structured_output: None,
            metadata,
        })
    }
}

fn provider_error(provider: &str, message: impl Into<String>) -> ProviderError {
    ProviderError::ExecutionFailed {
        provider: provider.into(),
        message: message.into(),
    }
}

fn compose_acp_prompt(
    req: &ProviderTurnRequest,
    supports_system_prompt: bool,
    resumed_existing_session: bool,
) -> String {
    let mut text = String::new();
    if !resumed_existing_session {
        if !supports_system_prompt && !req.system_instructions.trim().is_empty() {
            text.push_str(req.system_instructions.trim());
            text.push_str("\n\n");
        }
        if let Some(handoff) = &req.portable_handoff {
            text.push_str(handoff);
            text.push_str("\n---\n");
        }
    }
    text.push_str(&req.prompt);
    text
}

fn opensui_mcp_server(req: &ProviderTurnRequest) -> Value {
    let command = std::env::current_exe()
        .ok()
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_else(|| "opensui".to_string());
    let mut env = Vec::new();
    if let Some(url) = &req.mcp_endpoint_url {
        env.push(json!({"name": "OPENSUI_MCP_URL", "value": url}));
    }
    if let Some(token) = &req.mcp_session_token {
        env.push(json!({"name": "OPENSUI_MCP_TOKEN", "value": token}));
    }
    json!({
        "name": "opensui",
        "command": command,
        "args": ["mcp-bridge"],
        "env": env,
    })
}

#[derive(Debug)]
enum RpcFailure {
    Transport(String),
    Remote { code: i64, message: String },
    Timeout,
}

impl RpcFailure {
    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }
}

impl std::fmt::Display for RpcFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => write!(f, "{message}"),
            Self::Remote { code, message } => write!(f, "JSON-RPC error {code}: {message}"),
            Self::Timeout => write!(f, "request timed out"),
        }
    }
}

async fn rpc_with_events(
    connection: &AcpConnection,
    method: &str,
    params: Value,
    events: &mut TurnEventProcessor,
    timeout: Duration,
    cancel_session_id: Option<&str>,
) -> Result<Value, RpcFailure> {
    let receiver = connection.start_request(method, params).await?;
    tokio::pin!(receiver);
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RpcFailure::Timeout);
        }
        tokio::select! {
            response = &mut receiver => {
                // stdout ordering guarantees that notifications emitted before
                // this response have already been enqueued by the reader task.
                // Drain them before completing so the final agent chunk cannot
                // be lost to a select() race.
                for notification in connection.drain_ready_events() {
                    events.process(&notification);
                }
                return match response {
                    Ok(Ok(value)) => Ok(value),
                    Ok(Err(err)) => Err(err),
                    Err(_) => Err(RpcFailure::Transport("response channel closed".into())),
                };
            }
            notification = connection.next_event() => {
                match notification {
                    Some(value) => events.process(&value),
                    None => {
                        // stdout EOF means no more events can arrive; the response
                        // future is resolved by the pending-request cleanup.
                        match (&mut receiver).await {
                            Ok(Ok(value)) => return Ok(value),
                            Ok(Err(err)) => return Err(err),
                            Err(_) => return Err(RpcFailure::Transport("agent stdout closed".into())),
                        }
                    }
                }
            }
            _ = tokio::time::sleep(remaining) => {
                if let Some(session_id) = cancel_session_id {
                    let _ = connection
                        .notify("session/cancel", json!({"sessionId": session_id}))
                        .await;
                    let grace = tokio::time::timeout(Duration::from_secs(2), &mut receiver).await;
                    if let Ok(Ok(Ok(value))) = grace {
                        return Ok(value);
                    }
                }
                return Err(RpcFailure::Timeout);
            }
        }
    }
}

struct TurnEventProcessor {
    on_delta: Option<Arc<dyn Fn(String) + Send + Sync>>,
    redaction: RedactionRegistry,
    assistant_text: String,
    tool_events: Vec<Value>,
    latest_usage: Value,
    latest_usage_used: Option<u64>,
    prompt_active: bool,
}

impl TurnEventProcessor {
    fn new(
        on_delta: Option<Arc<dyn Fn(String) + Send + Sync>>,
        redaction: RedactionRegistry,
    ) -> Self {
        Self {
            on_delta,
            redaction,
            assistant_text: String::new(),
            tool_events: Vec::new(),
            latest_usage: Value::Null,
            latest_usage_used: None,
            prompt_active: false,
        }
    }

    fn process(&mut self, notification: &Value) {
        if notification.get("method").and_then(Value::as_str) != Some("session/update") {
            return;
        }
        let Some(update) = notification.pointer("/params/update") else {
            return;
        };
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "agent_message_chunk" => {
                if !self.prompt_active {
                    return;
                }
                if let Some(text) = extract_content_text(update.get("content")) {
                    let safe = self.redaction.redact_text(&text);
                    if !safe.is_empty() {
                        self.assistant_text.push_str(&safe);
                        if let Some(callback) = &self.on_delta {
                            callback(safe);
                        }
                    }
                }
            }
            "tool_call" | "tool_call_update" | "plan" => {
                if self.prompt_active {
                    self.tool_events.push(self.redaction.redact_json(update));
                }
            }
            "usage_update" => {
                self.latest_usage = self.redaction.redact_json(update);
                self.latest_usage_used = update.get("used").and_then(Value::as_u64);
            }
            _ => {}
        }
    }
}

fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    if let Some(text) = content.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    if let Some(blocks) = content.as_array() {
        let text = blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<String>();
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

fn parse_prompt_usage(result: &Value) -> TokenUsage {
    let usage = result.get("usage").cloned().unwrap_or_else(|| json!({}));
    fn number(value: &Value, keys: &[&str]) -> u64 {
        match value {
            Value::Object(map) => {
                for key in keys {
                    if let Some(found) = map.get(*key).and_then(Value::as_u64) {
                        return found;
                    }
                }
                map.values().map(|nested| number(nested, keys)).sum()
            }
            Value::Array(values) => values.iter().map(|nested| number(nested, keys)).sum(),
            _ => 0,
        }
    }
    TokenUsage {
        uncached_input_tokens: number(
            &usage,
            &["inputTokens", "input_tokens", "uncachedInputTokens", "used"],
        ),
        cached_input_tokens: number(&usage, &["cachedInputTokens", "cached_input_tokens"]),
        output_tokens: number(&usage, &["outputTokens", "output_tokens"]),
        reasoning_tokens: number(&usage, &["reasoningTokens", "reasoning_tokens"]),
    }
}

type PendingResult = Result<Value, RpcFailure>;
type PendingSender = oneshot::Sender<PendingResult>;
type PendingMap = Arc<Mutex<HashMap<String, PendingSender>>>;

struct AcpConnection {
    child: Child,
    next_id: AtomicU64,
    write_tx: mpsc::UnboundedSender<Value>,
    pending: PendingMap,
    events: Arc<AsyncMutex<mpsc::UnboundedReceiver<Value>>>,
    stderr: Arc<Mutex<String>>,
    writer_task: tokio::task::JoinHandle<()>,
    stdout_task: tokio::task::JoinHandle<()>,
    stderr_task: tokio::task::JoinHandle<()>,
}

impl AcpConnection {
    fn spawn(mut child: Child, handler: Arc<ClientRequestHandler>) -> Self {
        let stdin = child.stdin.take().expect("spawned ACP child stdin pipe");
        let stdout = child.stdout.take().expect("spawned ACP child stdout pipe");
        let stderr = child.stderr.take().expect("spawned ACP child stderr pipe");
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Value>();
        let writer_task = tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(message) = write_rx.recv().await {
                let Ok(mut encoded) = serde_json::to_string(&message) else {
                    continue;
                };
                encoded.push('\n');
                if stdin.write_all(encoded.as_bytes()).await.is_err()
                    || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (event_tx, event_rx) = mpsc::unbounded_channel::<Value>();
        let stdout_task = tokio::spawn(read_agent_stdout(
            stdout,
            Arc::clone(&pending),
            event_tx,
            write_tx.clone(),
            Arc::clone(&handler),
        ));
        let stderr_buffer = Arc::new(Mutex::new(String::new()));
        let stderr_task = tokio::spawn(read_agent_stderr(
            stderr,
            Arc::clone(&stderr_buffer),
            handler.redaction.clone(),
        ));

        Self {
            child,
            next_id: AtomicU64::new(1),
            write_tx,
            pending,
            events: Arc::new(AsyncMutex::new(event_rx)),
            stderr: stderr_buffer,
            writer_task,
            stdout_task,
            stderr_task,
        }
    }

    async fn start_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<oneshot::Receiver<Result<Value, RpcFailure>>, RpcFailure> {
        let id = self.next_id.fetch_add(1, AtomicOrdering::SeqCst);
        let key = id.to_string();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("ACP pending lock")
            .insert(key.clone(), tx);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.write_tx.send(message).is_err() {
            self.pending.lock().expect("ACP pending lock").remove(&key);
            return Err(RpcFailure::Transport(
                "agent stdin is closed before request could be sent".into(),
            ));
        }
        Ok(rx)
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), RpcFailure> {
        self.write_tx
            .send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .map_err(|_| RpcFailure::Transport("agent stdin is closed".into()))
    }

    async fn next_event(&self) -> Option<Value> {
        self.events.lock().await.recv().await
    }

    fn drain_ready_events(&self) -> Vec<Value> {
        let mut out = Vec::new();
        if let Ok(mut receiver) = self.events.try_lock() {
            while let Ok(value) = receiver.try_recv() {
                out.push(value);
            }
        }
        out
    }

    fn stderr_tail(&self) -> String {
        let guard = self.stderr.lock().expect("ACP stderr lock");
        tail_chars(&guard, 4_000)
    }

    async fn shutdown(&mut self) {
        self.writer_task.abort();
        // Dropping stdin normally lets well-behaved agents exit. Give them a
        // short grace period, then terminate fail-closed so no provider child
        // survives a completed/aborted OpenSUI turn.
        let exited = tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await;
        if exited.is_err() {
            let _ = self.child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        }
        self.stdout_task.abort();
        self.stderr_task.abort();
    }
}

async fn read_agent_stdout(
    stdout: tokio::process::ChildStdout,
    pending: PendingMap,
    event_tx: mpsc::UnboundedSender<Value>,
    write_tx: mpsc::UnboundedSender<Value>,
    handler: Arc<ClientRequestHandler>,
) {
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let has_method = message.get("method").and_then(Value::as_str).is_some();
        let id = message.get("id").cloned();
        if has_method && id.is_some() {
            let handler = Arc::clone(&handler);
            let write_tx = write_tx.clone();
            tokio::spawn(async move {
                handler.handle_agent_request(message, write_tx).await;
            });
        } else if has_method {
            let _ = event_tx.send(message);
        } else if let Some(id) = id {
            if let Some(key) = request_id_key(&id) {
                let sender = pending.lock().expect("ACP pending lock").remove(&key);
                if let Some(sender) = sender {
                    if let Some(error) = message.get("error") {
                        let _ = sender.send(Err(RpcFailure::Remote {
                            code: error.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                            message: error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown agent error")
                                .to_string(),
                        }));
                    } else {
                        let _ =
                            sender.send(Ok(message.get("result").cloned().unwrap_or(Value::Null)));
                    }
                }
            }
        }
    }

    let mut pending = pending.lock().expect("ACP pending lock");
    for (_, sender) in pending.drain() {
        let _ = sender.send(Err(RpcFailure::Transport(
            "agent process closed stdout before sending a response".into(),
        )));
    }
}

async fn read_agent_stderr(
    stderr: tokio::process::ChildStderr,
    output: Arc<Mutex<String>>,
    redaction: RedactionRegistry,
) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let safe = redaction.redact_text(&line);
        let mut guard = output.lock().expect("ACP stderr lock");
        guard.push_str(&safe);
        guard.push('\n');
        if guard.len() > MAX_STDERR_CHARS {
            *guard = tail_chars(&guard, MAX_STDERR_CHARS);
        }
    }
}

fn request_id_key(id: &Value) -> Option<String> {
    if let Some(number) = id.as_u64() {
        Some(number.to_string())
    } else if let Some(number) = id.as_i64() {
        Some(number.to_string())
    } else {
        id.as_str().map(|value| format!("s:{value}"))
    }
}

fn tail_chars(value: &str, max_chars: usize) -> String {
    if value.len() <= max_chars {
        return value.to_string();
    }
    let mut start = value.len().saturating_sub(max_chars);
    while start < value.len() && !value.is_char_boundary(start) {
        start += 1;
    }
    value[start..].to_string()
}

#[derive(Clone)]
struct SandboxExecutionContext {
    workspace_root: PathBuf,
    sandbox_tier: SandboxTier,
    container_image: Option<String>,
}

struct SpawnPlan {
    program: PathBuf,
    args: Vec<OsString>,
    cwd: PathBuf,
    env: BTreeMap<String, String>,
}

async fn spawn_sandboxed_command(
    command: &AcpCommandSpec,
    context: &SandboxExecutionContext,
    redaction: &RedactionRegistry,
) -> Result<Child, String> {
    let plan = build_spawn_plan(command, context, redaction).await?;
    let mut process = Command::new(&plan.program);
    process
        .args(&plan.args)
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(&plan.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    process.spawn().map_err(|err| {
        format!(
            "failed to spawn sandboxed ACP command '{}': {err}",
            command.program
        )
    })
}

async fn build_spawn_plan(
    command: &AcpCommandSpec,
    context: &SandboxExecutionContext,
    redaction: &RedactionRegistry,
) -> Result<SpawnPlan, String> {
    if command.program.trim().is_empty()
        || command.program.contains('\0')
        || command.program.contains('\n')
        || command.program.contains('\r')
    {
        return Err("ACP command program must be one non-empty executable".into());
    }
    if command
        .args
        .iter()
        .any(|arg| arg.contains('\0') || arg.contains('\n') || arg.contains('\r'))
    {
        return Err("ACP command arguments must not contain NUL or newlines".into());
    }
    for (key, value) in &command.env {
        if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
            return Err(format!(
                "ACP command environment variable '{}' is not representable safely",
                key.replace('\0', "\\0")
            ));
        }
    }

    let workspace = canonical_workspace(&context.workspace_root)?;
    let command_line = command_string(&command.program, &command.args);
    let decision = CommandRiskClassifier::classify(&command_line, context.sandbox_tier, redaction);
    match decision.risk_level {
        RiskLevel::Allow | RiskLevel::AllowWithAudit => {}
        RiskLevel::RequireApproval | RiskLevel::RequireTierUpgrade | RiskLevel::Deny => {
            return Err(format!(
                "ACP command refused by deterministic risk policy ({}): {}",
                decision.risk_level.as_str(),
                decision.reasons.join("; ")
            ))
        }
    }

    let cache_pool = provider_cache_pool();
    let mut full_env = safe_inherited_env();
    full_env.extend(
        cache_pool
            .prepare_env()
            .await
            .map_err(|err| format!("failed to prepare shared toolchain caches: {err}"))?,
    );
    full_env.extend(command.env.clone());

    match context.sandbox_tier {
        SandboxTier::Tier0LocalTrusted => Ok(SpawnPlan {
            program: PathBuf::from(&command.program),
            args: command.args.iter().map(OsString::from).collect(),
            cwd: workspace,
            env: full_env,
        }),
        SandboxTier::Tier1OsSandbox => {
            build_tier1_plan(
                command,
                context,
                workspace,
                command_line,
                full_env,
                &cache_pool,
            )
            .await
        }
        SandboxTier::Tier2RootlessContainer => {
            build_tier2_plan(
                command,
                context,
                workspace,
                command_line,
                full_env,
                &cache_pool,
            )
            .await
        }
        SandboxTier::Tier3MicroVm => {
            Err("Tier 3 microVM ACP execution is not implemented; refusing silent downgrade".into())
        }
    }
}

async fn build_tier1_plan(
    command: &AcpCommandSpec,
    _context: &SandboxExecutionContext,
    workspace: PathBuf,
    command_line: String,
    env: BTreeMap<String, String>,
    cache_pool: &SharedToolchainCachePool,
) -> Result<SpawnPlan, String> {
    let probe = probe_binary("bwrap", &["--version"]).await;
    if !probe.available {
        return Err(format!(
            "requested Tier 1 sandbox is unavailable: {}",
            probe.details.unwrap_or_else(|| "bwrap missing".into())
        ));
    }
    let cache_dirs = shared_cache_mounts(cache_pool.root_dir())
        .into_iter()
        .filter(|path| path.is_dir())
        .collect();
    let plan = BwrapExecPlan {
        workspace_root: workspace.clone(),
        cwd: workspace.clone(),
        command: command_line,
        env,
        network_policy: NetworkPolicy::unrestricted(),
        cache_dirs,
        os_roots: detect_os_roots(),
    };
    let mut args = build_bwrap_args(&plan);
    if let Some(install_dir) = registry_install_mount(command) {
        insert_bwrap_read_only_mount(&mut args, &install_dir);
    }
    Ok(SpawnPlan {
        program: probe
            .path
            .ok_or_else(|| "bwrap probe did not return an executable path".to_string())?,
        args,
        cwd: workspace,
        env: safe_inherited_env(),
    })
}

async fn build_tier2_plan(
    command: &AcpCommandSpec,
    context: &SandboxExecutionContext,
    workspace: PathBuf,
    command_line: String,
    env: BTreeMap<String, String>,
    cache_pool: &SharedToolchainCachePool,
) -> Result<SpawnPlan, String> {
    validate_cache_mount_root(cache_pool.root_dir()).map_err(|err| err.to_string())?;
    let (podman, docker) = tokio::join!(
        probe_container_runtime(ContainerRuntimeKind::Podman),
        probe_container_runtime(ContainerRuntimeKind::Docker)
    );
    let runtime = if podman.usable() {
        podman
    } else if docker.usable() {
        docker
    } else {
        return Err(
            "requested Tier 2 sandbox is unavailable: no usable rootless container runtime".into(),
        );
    };
    let image = context.container_image.clone().ok_or_else(|| {
        "requested Tier 2 sandbox requires OPENSUI_PROVIDER_CONTAINER_IMAGE".to_string()
    })?;
    let cache_dirs = shared_cache_mounts(cache_pool.root_dir())
        .into_iter()
        .filter(|path| path.is_dir())
        .collect();
    let plan = ContainerExecPlan {
        runtime: runtime.kind,
        image,
        workspace_root: workspace.clone(),
        cwd: workspace.clone(),
        command: command_line,
        env,
        network_policy: NetworkPolicy::unrestricted(),
        resource_limits: ResourceLimits::default(),
        cache_dirs,
    };
    let mut args = build_container_args(&plan).map_err(|err| err.to_string())?;
    if args
        .first()
        .map(|arg| arg == OsStr::new("run"))
        .unwrap_or(false)
    {
        args.insert(1, OsString::from("--interactive"));
    }
    if let Some(install_dir) = registry_install_mount(command) {
        insert_container_read_only_mount(&mut args, &install_dir);
    }
    Ok(SpawnPlan {
        program: runtime
            .binary
            .path
            .ok_or_else(|| "container runtime probe did not return a path".to_string())?,
        args,
        cwd: workspace,
        env: safe_inherited_env(),
    })
}

fn registry_install_mount(command: &AcpCommandSpec) -> Option<PathBuf> {
    let install_dir = command.install_dir.as_ref()?;
    let program = Path::new(&command.program);
    if program.starts_with(install_dir) && install_dir.is_dir() {
        install_dir.canonicalize().ok()
    } else {
        None
    }
}

fn insert_bwrap_read_only_mount(args: &mut Vec<OsString>, install_dir: &Path) {
    let insertion = vec![
        OsString::from("--ro-bind"),
        install_dir.to_path_buf().into_os_string(),
        install_dir.to_path_buf().into_os_string(),
    ];
    // Insert after the broad `/tmp`, workspace, and cache mounts so the exact
    // immutable install mount is not masked by them. Bubblewrap applies mounts
    // in command-line order.
    let index = args
        .iter()
        .position(|arg| arg == OsStr::new("--setenv"))
        .or_else(|| args.iter().position(|arg| arg == OsStr::new("--chdir")));
    if let Some(index) = index {
        for (offset, arg) in insertion.into_iter().enumerate() {
            args.insert(index + offset, arg);
        }
    }
}

fn insert_container_read_only_mount(args: &mut Vec<OsString>, install_dir: &Path) {
    if args.len() < 4 {
        return;
    }
    // `build_container_args` ends with IMAGE /bin/sh -c COMMAND. Insert the
    // mount immediately before the image so all runtime flags remain flags.
    let image_index = args.len() - 4;
    let mount = OsString::from(format!(
        "{}:{}:ro",
        install_dir.display(),
        install_dir.display()
    ));
    args.insert(image_index, OsString::from("--volume"));
    args.insert(image_index + 1, mount);
}

fn canonical_workspace(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Err(format!("workspace {} is not a directory", path.display()));
    }
    path.canonicalize().map_err(|err| {
        format!(
            "workspace {} cannot be canonicalized: {err}",
            path.display()
        )
    })
}

fn provider_cache_pool() -> SharedToolchainCachePool {
    if let Ok(root) = std::env::var("OPENSUI_SHARED_CACHE_ROOT") {
        return SharedToolchainCachePool::new(root);
    }
    SharedToolchainCachePool::default_home()
}

fn safe_inherited_env() -> BTreeMap<String, String> {
    const SAFE_KEYS: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "TERM",
        "TMPDIR",
        "SHELL",
        "XDG_RUNTIME_DIR",
        "DOCKER_HOST",
        "CONTAINER_HOST",
    ];
    let mut env = BTreeMap::new();
    for key in SAFE_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert((*key).to_string(), value);
        }
    }
    if !env.contains_key("PATH") {
        env.insert(
            "PATH".into(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
        );
    }
    env
}

fn shared_cache_mounts(root: &Path) -> Vec<PathBuf> {
    [
        "cargo",
        "sccache",
        "gradle",
        "pnpm-store",
        "npm-cache",
        "bun-cache",
    ]
    .iter()
    .map(|name| root.join(name))
    .collect()
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn command_string(program: &str, args: &[String]) -> String {
    std::iter::once(shell_quote(program))
        .chain(args.iter().map(|arg| shell_quote(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

struct ClientRequestHandler {
    workspace_root: PathBuf,
    permission_ceiling: AccessPolicy,
    sandbox_tier: SandboxTier,
    container_image: Option<String>,
    redaction: RedactionRegistry,
    terminals: TerminalManager,
    permission_log: Mutex<Vec<Value>>,
}

impl ClientRequestHandler {
    fn new(
        workspace_root: PathBuf,
        permission_ceiling: AccessPolicy,
        sandbox_tier: SandboxTier,
        container_image: Option<String>,
        redaction: RedactionRegistry,
    ) -> Self {
        Self {
            workspace_root,
            permission_ceiling,
            sandbox_tier,
            container_image,
            redaction,
            terminals: TerminalManager::new(),
            permission_log: Mutex::new(Vec::new()),
        }
    }

    fn permission_decisions(&self) -> Vec<Value> {
        self.permission_log
            .lock()
            .expect("permission log lock")
            .clone()
    }

    async fn handle_agent_request(&self, message: Value, write_tx: mpsc::UnboundedSender<Value>) {
        let Some(id) = message.get("id").cloned() else {
            return;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let result = match method.as_str() {
            "session/request_permission" => self.handle_permission_request(&params).await,
            "fs/read_text_file" => self.handle_read_text_file(&params).await,
            "fs/write_text_file" => self.handle_write_text_file(&params).await,
            "terminal/create" => self.terminals.create(self, &params).await,
            "terminal/output" => self.terminals.output(&params),
            "terminal/wait_for_exit" => self.terminals.wait_for_exit(&params).await,
            "terminal/kill" => self.terminals.kill(&params),
            "terminal/release" => self.terminals.release(&params).await,
            _ => Err((
                -32601,
                format!("OpenSUI ACP client does not implement method '{method}'"),
            )),
        };
        let response = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": code, "message": self.redaction.redact_text(&message)}
            }),
        };
        let _ = write_tx.send(response);
    }

    async fn handle_permission_request(&self, params: &Value) -> Result<Value, (i64, String)> {
        let options = params
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if options.is_empty() {
            return Err((-32602, "permission request contained no options".into()));
        }
        let evaluation = self.evaluate_permission(params);
        let desired_prefix = if evaluation.allowed {
            "allow"
        } else {
            "reject"
        };
        let preferred_order: &[&str] = if evaluation.allowed {
            &["allow_once", "allow_always"]
        } else {
            &["reject_once", "reject_always"]
        };
        let mut selected = None;
        for wanted in preferred_order {
            selected = options
                .iter()
                .find(|option| option.get("kind").and_then(Value::as_str) == Some(*wanted));
            if selected.is_some() {
                break;
            }
        }
        if selected.is_none() {
            selected = options.iter().find(|option| {
                option
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(|kind| kind.starts_with(desired_prefix))
                    .unwrap_or(false)
            });
        }
        let outcome = if let Some(option) = selected {
            json!({"outcome": "selected", "optionId": option.get("optionId").cloned().unwrap_or(Value::Null)})
        } else {
            json!({"outcome": "cancelled"})
        };
        self.permission_log
            .lock()
            .expect("permission log lock")
            .push(self.redaction.redact_json(&json!({
                "allowed": evaluation.allowed,
                "reason": evaluation.reason,
                "toolKind": evaluation.tool_kind,
                "command": evaluation.command,
                "locations": evaluation.locations,
                "outcome": outcome,
            })));
        Ok(json!({"outcome": outcome}))
    }

    fn evaluate_permission(&self, params: &Value) -> PermissionEvaluation {
        let tool_call = params.get("toolCall").cloned().unwrap_or_else(|| json!({}));
        let tool_kind = tool_call
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("other")
            .to_string();
        let command = extract_command_from_tool_input(tool_call.get("rawInput"));
        let locations = extract_tool_locations(&tool_call);
        let locations_inside = locations
            .iter()
            .all(|location| workspace_path_contained(&self.workspace_root, Path::new(location)));
        let mut reason = "allowed read/search operation".to_string();
        let allowed = match tool_kind.as_str() {
            "read" | "search" | "think" => {
                if locations_inside {
                    true
                } else {
                    reason = "tool locations escape the canonical workspace".into();
                    false
                }
            }
            "edit" | "delete" | "move" => {
                if self.permission_ceiling < AccessPolicy::AutonomousPr {
                    reason = format!(
                        "{} writes exceed permission ceiling {}",
                        tool_kind,
                        self.permission_ceiling.as_str()
                    );
                    false
                } else if locations.is_empty() {
                    reason = "write request did not expose machine-checkable locations".into();
                    false
                } else if !locations_inside {
                    reason = "write locations escape the canonical workspace".into();
                    false
                } else {
                    reason = "workspace-scoped write is inside autonomous PR ceiling".into();
                    true
                }
            }
            "execute" => {
                if self.permission_ceiling < AccessPolicy::AutonomousPr {
                    reason = format!(
                        "command execution exceeds permission ceiling {}",
                        self.permission_ceiling.as_str()
                    );
                    false
                } else if !locations_inside {
                    reason = "execution locations escape the canonical workspace".into();
                    false
                } else if let Some(command) = &command {
                    let decision = CommandRiskClassifier::classify(
                        command,
                        self.sandbox_tier,
                        &self.redaction,
                    );
                    match decision.risk_level {
                        RiskLevel::Allow | RiskLevel::AllowWithAudit => {
                            reason = "command passed deterministic risk classifier".into();
                            true
                        }
                        RiskLevel::RequireApproval
                        | RiskLevel::RequireTierUpgrade
                        | RiskLevel::Deny => {
                            reason = format!(
                                "command refused by deterministic risk classifier ({}): {}",
                                decision.risk_level.as_str(),
                                decision.reasons.join("; ")
                            );
                            false
                        }
                    }
                } else {
                    reason = "execution request did not expose a machine-checkable command".into();
                    false
                }
            }
            "fetch" => {
                if self.permission_ceiling >= AccessPolicy::AutonomousPr {
                    reason = "fetch is inside autonomous PR ceiling".into();
                    true
                } else {
                    reason = "network fetch is outside the interactive permission ceiling".into();
                    false
                }
            }
            _ => {
                reason = format!("tool kind '{tool_kind}' is not auto-approvable");
                false
            }
        };
        PermissionEvaluation {
            allowed,
            reason,
            tool_kind,
            command,
            locations,
        }
    }

    async fn handle_read_text_file(&self, params: &Value) -> Result<Value, (i64, String)> {
        let path = required_path(params)?;
        let resolved = resolve_workspace_path(&self.workspace_root, &path, false)?;
        let content = tokio::fs::read_to_string(&resolved)
            .await
            .map_err(|err| (-32000, format!("failed to read file: {err}")))?;
        let start_line = params
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = params.get("limit").and_then(Value::as_u64);
        let selected = if start_line > 1 || limit.is_some() {
            split_lines_inclusive(&content)
                .into_iter()
                .skip(start_line.saturating_sub(1))
                .take(limit.unwrap_or(usize::MAX as u64) as usize)
                .collect::<String>()
        } else {
            content
        };
        Ok(json!({"content": self.redaction.redact_text(&selected)}))
    }

    async fn handle_write_text_file(&self, params: &Value) -> Result<Value, (i64, String)> {
        if self.permission_ceiling < AccessPolicy::AutonomousPr {
            return Err((
                -32001,
                format!(
                    "fs/write_text_file denied by permission ceiling {}",
                    self.permission_ceiling.as_str()
                ),
            ));
        }
        let path = required_path(params)?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    -32602,
                    "fs/write_text_file requires string content".to_string(),
                )
            })?;
        if content.len() > MAX_FILE_WRITE_BYTES {
            return Err((
                -32001,
                format!("file write exceeds {MAX_FILE_WRITE_BYTES} bytes"),
            ));
        }
        let resolved = resolve_workspace_path(&self.workspace_root, &path, true)?;
        if is_execution_control_path(&self.workspace_root, &resolved) {
            return Err((
                -32001,
                "writes to version-control hooks/configuration are denied fail-closed".into(),
            ));
        }
        let bytes = content.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || write_file_no_follow(&resolved, &bytes))
            .await
            .map_err(|err| (-32000, format!("file writer task failed: {err}")))??;
        Ok(json!({}))
    }
}

struct PermissionEvaluation {
    allowed: bool,
    reason: String,
    tool_kind: String,
    command: Option<String>,
    locations: Vec<String>,
}

fn required_path(params: &Value) -> Result<PathBuf, (i64, String)> {
    let value = params.get("path").and_then(Value::as_str).ok_or_else(|| {
        (
            -32602,
            "filesystem request requires an absolute path".to_string(),
        )
    })?;
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err((-32602, "filesystem path must be absolute".into()));
    }
    Ok(path)
}

fn extract_command_from_tool_input(value: Option<&Value>) -> Option<String> {
    let value = value?;
    match value {
        Value::String(command) => Some(command.clone()),
        Value::Object(map) => {
            for key in ["command", "cmd", "shellCommand", "shell_command"] {
                if let Some(command) = map.get(key).and_then(Value::as_str) {
                    return Some(command.to_string());
                }
            }
            if let Some(program) = map.get("program").and_then(Value::as_str) {
                let args = map
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                return Some(command_string(program, &args));
            }
            map.values()
                .find_map(|nested| extract_command_from_tool_input(Some(nested)))
        }
        Value::Array(values) => values
            .iter()
            .find_map(|nested| extract_command_from_tool_input(Some(nested))),
        _ => None,
    }
}

fn extract_tool_locations(tool_call: &Value) -> Vec<String> {
    let mut locations = Vec::new();
    if let Some(values) = tool_call.get("locations").and_then(Value::as_array) {
        for location in values {
            if let Some(path) = location.get("path").and_then(Value::as_str) {
                locations.push(path.to_string());
            } else if let Some(uri) = location.get("uri").and_then(Value::as_str) {
                if let Some(path) = uri.strip_prefix("file://") {
                    locations.push(path.to_string());
                }
            }
        }
    }
    locations
}

fn workspace_path_contained(workspace: &Path, path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(root) = workspace.canonicalize() else {
        return false;
    };
    if path.exists() {
        return path
            .canonicalize()
            .map(|resolved| resolved.starts_with(&root))
            .unwrap_or(false);
    }
    lexical_normalize(path)
        .map(|normalized| normalized.starts_with(&root))
        .unwrap_or(false)
}

fn resolve_workspace_path(
    workspace: &Path,
    input: &Path,
    for_write: bool,
) -> Result<PathBuf, (i64, String)> {
    let root = workspace
        .canonicalize()
        .map_err(|err| (-32000, format!("workspace cannot be canonicalized: {err}")))?;
    let normalized = lexical_normalize(input).ok_or_else(|| {
        (
            -32602,
            "path escapes filesystem root or is malformed".to_string(),
        )
    })?;
    if normalized.exists() {
        let canonical = normalized
            .canonicalize()
            .map_err(|err| (-32000, format!("path cannot be canonicalized: {err}")))?;
        if !canonical.starts_with(&root) {
            return Err((-32001, "path escapes canonical workspace".into()));
        }
        return Ok(canonical);
    }
    if !for_write {
        return Err((-32000, "path does not exist".into()));
    }

    let mut ancestor = normalized.clone();
    let mut missing_components = Vec::new();
    loop {
        if ancestor.exists() {
            break;
        }
        let Some(file_name) = ancestor.file_name().map(|v| v.to_os_string()) else {
            return Err((-32602, "path has no existing workspace ancestor".into()));
        };
        missing_components.push(file_name);
        if !ancestor.pop() {
            return Err((-32602, "path has no parent".into()));
        }
    }
    let canonical_ancestor = ancestor.canonicalize().map_err(|err| {
        (
            -32000,
            format!("workspace ancestor cannot be canonicalized: {err}"),
        )
    })?;
    if !canonical_ancestor.starts_with(&root) {
        return Err((-32001, "path escapes canonical workspace".into()));
    }
    missing_components.reverse();
    let mut resolved = canonical_ancestor;
    for component in missing_components {
        resolved.push(component);
    }
    if !resolved.starts_with(&root) {
        return Err((-32001, "path escapes canonical workspace".into()));
    }
    Ok(resolved)
}

fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::from(path.components().next()?.as_os_str());
    for component in path.components().skip(1) {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Some(out)
}

fn split_lines_inclusive(content: &str) -> Vec<String> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (index, byte) in content.bytes().enumerate() {
        if byte == b'\n' {
            lines.push(content[start..=index].to_string());
            start = index + 1;
        }
    }
    if start < content.len() {
        lines.push(content[start..].to_string());
    }
    lines
}

fn is_execution_control_path(workspace: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(workspace) else {
        return true;
    };
    let components: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    components.len() >= 2
        && components.first().map(String::as_str) == Some(".git")
        && matches!(
            components.get(1).map(String::as_str),
            Some("hooks") | Some("config")
        )
}

fn write_file_no_follow(path: &Path, bytes: &[u8]) -> Result<(), (i64, String)> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| (-32000, format!("mkdir failed: {err}")))?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(path)
        .map_err(|err| (-32000, format!("open for write failed: {err}")))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|err| (-32000, format!("write failed: {err}")))?;
    Ok(())
}

#[derive(Clone)]
struct TerminalManager {
    processes: Arc<Mutex<HashMap<String, TerminalProcess>>>,
}

impl TerminalManager {
    fn new() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn create(
        &self,
        handler: &ClientRequestHandler,
        params: &Value,
    ) -> Result<Value, (i64, String)> {
        if handler.permission_ceiling < AccessPolicy::AutonomousPr {
            return Err((
                -32001,
                format!(
                    "terminal/create denied by permission ceiling {}",
                    handler.permission_ceiling.as_str()
                ),
            ));
        }
        let command = params
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| (-32602, "terminal/create requires command".to_string()))?;
        let args = params
            .get("args")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let command_line = command_string(command, &args);
        let decision = CommandRiskClassifier::classify(
            &command_line,
            handler.sandbox_tier,
            &handler.redaction,
        );
        match decision.risk_level {
            RiskLevel::Allow | RiskLevel::AllowWithAudit => {}
            RiskLevel::RequireApproval | RiskLevel::RequireTierUpgrade | RiskLevel::Deny => {
                return Err((
                    -32001,
                    format!(
                        "terminal command refused by deterministic risk classifier: {}",
                        decision.reasons.join("; ")
                    ),
                ));
            }
        }
        let cwd = params
            .get("cwd")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| handler.workspace_root.clone());
        let cwd = resolve_workspace_path(&handler.workspace_root, &cwd, false)?;
        if !cwd.is_dir() {
            return Err((-32602, "terminal cwd is not a directory".into()));
        }
        let env = parse_env_variables(params.get("env"))?;
        let output_limit = params
            .get("outputByteLimit")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_TERMINAL_OUTPUT_LIMIT)
            .clamp(1024, MAX_TERMINAL_OUTPUT_LIMIT);
        let spec = AcpCommandSpec {
            program: command.to_string(),
            args,
            env,
            install_dir: None,
        };
        let context = SandboxExecutionContext {
            workspace_root: handler.workspace_root.clone(),
            sandbox_tier: handler.sandbox_tier,
            container_image: handler.container_image.clone(),
        };
        let mut child = spawn_sandboxed_command(&spec, &context, &handler.redaction)
            .await
            .map_err(|message| (-32000, message))?;
        let output = Arc::new(Mutex::new(TerminalOutput::new(output_limit)));
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(read_terminal_stream(stdout, Arc::clone(&output)));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(read_terminal_stream(stderr, Arc::clone(&output)));
        }
        let terminal_id = format!("term_{}", Uuid::new_v4().simple());
        self.processes.lock().expect("terminal lock").insert(
            terminal_id.clone(),
            TerminalProcess {
                child,
                output,
                exit_status: None,
                released: false,
            },
        );
        Ok(json!({"terminalId": terminal_id}))
    }

    fn output(&self, params: &Value) -> Result<Value, (i64, String)> {
        let terminal_id = terminal_id(params)?;
        let mut processes = self.processes.lock().expect("terminal lock");
        let process = processes
            .get_mut(&terminal_id)
            .ok_or_else(|| (-32002, "unknown terminal".to_string()))?;
        refresh_terminal_status(process);
        let output = process.output.lock().expect("terminal output lock");
        Ok(json!({
            "output": output.output,
            "truncated": output.truncated,
            "exitStatus": process.exit_status,
        }))
    }

    async fn wait_for_exit(&self, params: &Value) -> Result<Value, (i64, String)> {
        let terminal_id = terminal_id(params)?;
        loop {
            let status = {
                let mut processes = self.processes.lock().expect("terminal lock");
                let process = processes
                    .get_mut(&terminal_id)
                    .ok_or_else(|| (-32002, "unknown terminal".to_string()))?;
                refresh_terminal_status(process);
                process.exit_status.clone()
            };
            if let Some(status) = status {
                return Ok(json!({"exitCode": status.exit_code, "signal": status.signal}));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn kill(&self, params: &Value) -> Result<Value, (i64, String)> {
        let terminal_id = terminal_id(params)?;
        let mut processes = self.processes.lock().expect("terminal lock");
        let process = processes
            .get_mut(&terminal_id)
            .ok_or_else(|| (-32002, "unknown terminal".to_string()))?;
        process
            .child
            .start_kill()
            .map_err(|err| (-32000, format!("terminal kill failed: {err}")))?;
        Ok(json!({}))
    }

    async fn release(&self, params: &Value) -> Result<Value, (i64, String)> {
        let terminal_id = terminal_id(params)?;
        let process = {
            let mut processes = self.processes.lock().expect("terminal lock");
            processes
                .get_mut(&terminal_id)
                .ok_or_else(|| (-32002, "unknown terminal".to_string()))?
                .released = true;
            processes.remove(&terminal_id)
        };
        if let Some(mut process) = process {
            if process.exit_status.is_none() {
                let _ = process.child.start_kill();
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), process.child.wait()).await;
            }
        }
        Ok(json!({}))
    }
}

fn terminal_id(params: &Value) -> Result<String, (i64, String)> {
    params
        .get("terminalId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| (-32602, "terminal request requires terminalId".to_string()))
}

fn parse_env_variables(value: Option<&Value>) -> Result<BTreeMap<String, String>, (i64, String)> {
    let mut env = BTreeMap::new();
    let Some(value) = value else {
        return Ok(env);
    };
    let Some(values) = value.as_array() else {
        return Ok(env);
    };
    for item in values {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err((
                -32602,
                "terminal env contains an invalid variable name".into(),
            ));
        }
        let value = item
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if value.contains('\0') {
            return Err((-32602, "terminal env contains a NUL byte".into()));
        }
        env.insert(name.to_string(), value.to_string());
    }
    Ok(env)
}

struct TerminalProcess {
    child: Child,
    output: Arc<Mutex<TerminalOutput>>,
    exit_status: Option<TerminalExitStatus>,
    released: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
struct TerminalExitStatus {
    #[serde(rename = "exitCode")]
    exit_code: Option<u32>,
    signal: Option<String>,
}

struct TerminalOutput {
    output: String,
    truncated: bool,
    limit: usize,
}

impl TerminalOutput {
    fn new(limit: usize) -> Self {
        Self {
            output: String::new(),
            truncated: false,
            limit,
        }
    }

    fn append_lossy(&mut self, bytes: &[u8]) {
        self.output.push_str(&String::from_utf8_lossy(bytes));
        if self.output.len() > self.limit {
            self.output = tail_chars(&self.output, self.limit);
            self.truncated = true;
        }
    }
}

async fn read_terminal_stream<R>(mut reader: R, output: Arc<Mutex<TerminalOutput>>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(count) => output
                .lock()
                .expect("terminal output lock")
                .append_lossy(&buffer[..count]),
        }
    }
}

fn refresh_terminal_status(process: &mut TerminalProcess) {
    if process.exit_status.is_some() {
        return;
    }
    if let Ok(Some(status)) = process.child.try_wait() {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            process.exit_status = Some(TerminalExitStatus {
                exit_code: status.code().map(|code| code.max(0) as u32),
                signal: status.signal().map(|signal| signal.to_string()),
            });
        }
        #[cfg(not(unix))]
        {
            process.exit_status = Some(TerminalExitStatus {
                exit_code: status.code().map(|code| code.max(0) as u32),
                signal: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_protocol::AccessPolicy;

    #[test]
    fn command_extraction_understands_common_tool_input_shapes() {
        assert_eq!(
            extract_command_from_tool_input(Some(&json!({"command": "cargo test"}))).as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            extract_command_from_tool_input(Some(
                &json!({"program": "git", "args": ["status", "-s"]})
            ))
            .as_deref(),
            Some("'git' 'status' '-s'")
        );
    }

    #[test]
    fn permission_evaluation_denies_execute_in_workspace_only() {
        let tmp = tempfile::tempdir().unwrap();
        let handler = ClientRequestHandler::new(
            tmp.path().canonicalize().unwrap(),
            AccessPolicy::WorkspaceOnly,
            SandboxTier::Tier0LocalTrusted,
            None,
            RedactionRegistry::new(),
        );
        let evaluation = handler.evaluate_permission(&json!({
            "toolCall": {"kind": "execute", "rawInput": {"command": "echo safe"}}
        }));
        assert!(!evaluation.allowed);
    }

    #[test]
    fn workspace_normalization_rejects_parent_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        std::fs::create_dir_all(&root).unwrap();
        assert!(resolve_workspace_path(&root, Path::new("/definitely/outside"), false).is_err());
    }
}
