use std::collections::{BTreeMap, HashMap};
#[cfg(unix)]
use std::ffi::CString;
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opensui_protocol::{AccessPolicy, RiskLevel, SandboxTier};
use opensui_sandbox::container::validate_cache_mount_root;
use opensui_sandbox::{
    build_bwrap_args, build_container_invocation, detect_os_roots, probe_binary,
    probe_container_runtime, tier_scoped_cache_root, BwrapExecPlan, ContainerExecPlan,
    ContainerRuntimeKind, NetworkPolicy, ResourceLimits,
};
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use opensui_worktree::SharedToolchainCachePool;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::adapter::{
    ProviderError, ProviderModelInfo, ProviderTurnRequest, ProviderTurnResponse, TokenUsage,
};

use crate::providers::{provider_home_env, EphemeralSandboxHome};

const DEFAULT_PROTOCOL_TIMEOUT_SECS: u64 = 600;
const MODEL_PROBE_TIMEOUT_SECS: u64 = 15;
const MAX_MODEL_ID_CHARS: usize = 128;
const MAX_MODEL_NAME_CHARS: usize = 160;
const MAX_MODEL_DESC_CHARS: usize = 400;
const MAX_DISCOVERED_MODELS: usize = 256;
const MAX_STDERR_CHARS: usize = 64 * 1024;
const MAX_FILE_WRITE_BYTES: usize = 16 * 1024 * 1024;
#[cfg(unix)]
const MAX_FILE_READ_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_RESPONSE_BYTES: usize = 1024 * 1024;
const DEFAULT_TERMINAL_OUTPUT_LIMIT: usize = 64 * 1024;
const MAX_TERMINAL_OUTPUT_LIMIT: usize = 1024 * 1024;

#[cfg(unix)]
type WorkspacePin = OwnedFd;
#[cfg(not(unix))]
type WorkspacePin = ();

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

/// Parsed model catalog advertised by an ACP agent during `session/new`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpModelCatalog {
    pub models: Vec<ProviderModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_config_option_id: Option<String>,
}

pub(crate) fn sanitize_model_id(raw: &str, redaction: &RedactionRegistry) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_MODEL_ID_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    if redaction.redact_text(trimmed) != trimmed {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) fn sanitize_model_text(
    raw: Option<&str>,
    max_chars: usize,
    redaction: &RedactionRegistry,
) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let cleaned: String = text.chars().filter(|ch| !ch.is_control()).collect();
    let redacted = redaction.redact_text(cleaned.trim());
    let truncated: String = redacted.chars().take(max_chars).collect();
    let final_text = truncated.trim();
    (!final_text.is_empty()).then(|| final_text.to_string())
}

fn push_model_entry(
    out: &mut Vec<ProviderModelInfo>,
    seen: &mut std::collections::HashSet<String>,
    raw_id: Option<&str>,
    raw_name: Option<&str>,
    raw_desc: Option<&str>,
    redaction: &RedactionRegistry,
) {
    if out.len() >= MAX_DISCOVERED_MODELS {
        return;
    }
    let Some(id) = raw_id.and_then(|value| sanitize_model_id(value, redaction)) else {
        return;
    };
    if !seen.insert(id.clone()) {
        return;
    }
    let name = sanitize_model_text(raw_name, MAX_MODEL_NAME_CHARS, redaction);
    let description = sanitize_model_text(raw_desc, MAX_MODEL_DESC_CHARS, redaction);
    out.push(ProviderModelInfo {
        id,
        name,
        description,
    });
}

/// Parse both standard ACP model advertisement shapes from a `session/new` (or `session/load`)
/// JSON-RPC result:
/// 1. `models.availableModels` / `models.available_models` and `models.currentModelId`
/// 2. `configOptions` / `config_options` entries where `category == "model"` or `id == "model"`
///    (supporting both flat and grouped `options` arrays).
pub fn parse_acp_model_catalog(result: &Value, redaction: &RedactionRegistry) -> AcpModelCatalog {
    let mut models = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut current_model_id = None;
    let mut model_config_option_id = None;

    if let Some(models_obj) = result.get("models").and_then(Value::as_object) {
        if let Some(current) = models_obj
            .get("currentModelId")
            .or_else(|| models_obj.get("current_model_id"))
            .and_then(Value::as_str)
            .and_then(|value| sanitize_model_id(value, redaction))
        {
            current_model_id = Some(current);
        }
        if let Some(items) = models_obj
            .get("availableModels")
            .or_else(|| models_obj.get("available_models"))
            .and_then(Value::as_array)
        {
            for item in items {
                let raw_id = item
                    .get("modelId")
                    .or_else(|| item.get("model_id"))
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str);
                let raw_name = item
                    .get("name")
                    .or_else(|| item.get("label"))
                    .and_then(Value::as_str);
                let raw_desc = item.get("description").and_then(Value::as_str);
                push_model_entry(
                    &mut models,
                    &mut seen,
                    raw_id,
                    raw_name,
                    raw_desc,
                    redaction,
                );
            }
        }
    }

    if let Some(config_options) = result
        .get("configOptions")
        .or_else(|| result.get("config_options"))
        .and_then(Value::as_array)
    {
        for opt in config_options {
            let category = opt
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let id = opt.get("id").and_then(Value::as_str).unwrap_or_default();
            if category != "model" && id != "model" {
                continue;
            }
            if model_config_option_id.is_none() && !id.trim().is_empty() {
                model_config_option_id = sanitize_model_id(id, redaction);
            }
            if current_model_id.is_none() {
                current_model_id = opt
                    .get("currentValue")
                    .or_else(|| opt.get("current_value"))
                    .and_then(Value::as_str)
                    .and_then(|value| sanitize_model_id(value, redaction));
            }
            if let Some(items) = opt.get("options").and_then(Value::as_array) {
                for item in items {
                    if let Some(grouped) = item.get("options").and_then(Value::as_array) {
                        for sub in grouped {
                            let raw_id = sub
                                .get("value")
                                .or_else(|| sub.get("id"))
                                .and_then(Value::as_str);
                            let raw_name = sub
                                .get("name")
                                .or_else(|| sub.get("label"))
                                .and_then(Value::as_str);
                            let raw_desc = sub.get("description").and_then(Value::as_str);
                            push_model_entry(
                                &mut models,
                                &mut seen,
                                raw_id,
                                raw_name,
                                raw_desc,
                                redaction,
                            );
                        }
                    } else {
                        let raw_id = item
                            .get("value")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str);
                        let raw_name = item
                            .get("name")
                            .or_else(|| item.get("label"))
                            .and_then(Value::as_str);
                        let raw_desc = item.get("description").and_then(Value::as_str);
                        push_model_entry(
                            &mut models,
                            &mut seen,
                            raw_id,
                            raw_name,
                            raw_desc,
                            redaction,
                        );
                    }
                }
            }
        }
    }

    AcpModelCatalog {
        models,
        current_model_id,
        model_config_option_id,
    }
}

/// Genuine Zed Agent Client Protocol stdio JSON-RPC 2.0 client. One instance
/// executes one provider turn; durable resume is intentionally represented by
/// `session/load` on a newly spawned agent process, not by retaining children.
#[derive(Debug, Clone)]
pub struct AcpProtocolClient {
    setup_timeout: Duration,
    turn_timeout: Duration,
}

impl Default for AcpProtocolClient {
    fn default() -> Self {
        let secs = std::env::var("OPENSUI_PROVIDER_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_PROTOCOL_TIMEOUT_SECS)
            .clamp(5, 3600);
        Self::with_timeout(Duration::from_secs(secs))
    }
}

impl AcpProtocolClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_timeout(turn_timeout: Duration) -> Self {
        Self {
            setup_timeout: turn_timeout.min(Duration::from_secs(30)),
            turn_timeout,
        }
    }

    pub fn with_setup_timeout(mut self, setup_timeout: Duration) -> Self {
        self.setup_timeout = setup_timeout;
        self
    }

    /// Spawn an ACP agent briefly with a bounded 15s timeout, perform `initialize` and
    /// `session/new`, parse advertised models from either `models.availableModels` or
    /// `configOptions`, and always terminate the child cleanly before returning.
    pub async fn probe_models(
        &self,
        command: &AcpCommandSpec,
        cwd: &Path,
        redaction: &RedactionRegistry,
    ) -> Result<AcpModelCatalog, ProviderError> {
        self.probe_models_with_home(command, cwd, None, redaction)
            .await
    }

    /// Spawn an ACP agent briefly using an optional caller-owned credential HOME snapshot
    /// (for example a staged `ManagedCredentialSnapshot`), keeping filesystem reads disabled
    /// and cleaning up the child process before returning.
    pub async fn probe_models_with_home(
        &self,
        command: &AcpCommandSpec,
        cwd: &Path,
        credential_home: Option<&Path>,
        redaction: &RedactionRegistry,
    ) -> Result<AcpModelCatalog, ProviderError> {
        let workspace =
            canonical_workspace(cwd).map_err(|message| provider_error("acp", message))?;
        let scoped_redaction = redaction.fork_ephemeral();
        let mut command = command.clone();
        for (key, value) in &command.env {
            if crate::providers::is_sensitive_auth_key(&key.to_ascii_lowercase())
                && opensui_vault::has_minimum_secret_entropy(value)
            {
                scoped_redaction.register_secret(value);
            }
        }
        let managed_credential_root = match credential_home {
            Some(home) => {
                let prepared = crate::providers::prepare_managed_credential_home(home)?;
                command.env.extend(provider_home_env(&prepared));
                Some(prepared)
            }
            None => None,
        };
        let context = SandboxExecutionContext {
            workspace_root: workspace.clone(),
            workspace_read_only: true,
            execution_cwd: None,
            sandbox_tier: SandboxTier::Tier0LocalTrusted,
            container_image: None,
            managed_credential_root,
        };
        let spawned = spawn_sandboxed_command(&command, &context, &scoped_redaction)
            .await
            .map_err(|message| provider_error("acp", scoped_redaction.redact_text(&message)))?;
        let child = spawned.child;
        #[cfg(windows)]
        let windows_job = spawned.windows_job;
        let mut handler = ClientRequestHandler::new(
            workspace.clone(),
            AccessPolicy::WorkspaceOnly,
            SandboxTier::Tier0LocalTrusted,
            None,
            scoped_redaction.clone(),
        );
        handler.allow_fs_read = false;
        let handler = Arc::new(handler);
        let mut connection = AcpConnection::spawn(
            child,
            #[cfg(windows)]
            windows_job,
            Arc::clone(&handler),
            spawned.env_file,
            spawned.container_cleanup,
        );
        let probe_timeout = self
            .setup_timeout
            .min(Duration::from_secs(MODEL_PROBE_TIMEOUT_SECS));
        let probe_result = tokio::time::timeout(probe_timeout, async {
            let mut events = TurnEventProcessor::new(None, scoped_redaction.clone());
            let initialize = rpc_with_events(
                &connection,
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "auth": {"terminal": false},
                        "fs": {
                            "readTextFile": false,
                            "writeTextFile": false
                        },
                        "terminal": false
                    },
                    "clientInfo": {
                        "name": "opensui",
                        "title": "OpenSUI",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                &mut events,
                probe_timeout,
                None,
            )
            .await
            .map_err(|err| {
                let message =
                    scoped_redaction.redact_text(&format!("ACP initialize failed: {err}"));
                if is_acp_auth_required_error(&err, false) {
                    ProviderError::AuthRequired {
                        provider: "acp".into(),
                        message,
                    }
                } else {
                    provider_error("acp", message)
                }
            })?;

            let negotiated = initialize
                .get("protocolVersion")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            if negotiated != 1 {
                return Err(provider_error(
                    "acp",
                    format!(
                        "unsupported ACP protocol version {negotiated}; OpenSUI supports version 1"
                    ),
                ));
            }
            let auth_methods_non_empty = initialize
                .get("authMethods")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty());

            let created = rpc_with_events(
                &connection,
                "session/new",
                json!({
                    "cwd": workspace.to_string_lossy(),
                    "mcpServers": []
                }),
                &mut events,
                probe_timeout,
                None,
            )
            .await
            .map_err(|err| {
                let message =
                    scoped_redaction.redact_text(&format!("ACP session/new failed: {err}"));
                if is_acp_auth_required_error(&err, auth_methods_non_empty) {
                    ProviderError::AuthRequired {
                        provider: "acp".into(),
                        message,
                    }
                } else {
                    provider_error("acp", message)
                }
            })?;

            Ok(parse_acp_model_catalog(&created, &scoped_redaction))
        })
        .await;
        connection.shutdown().await;

        match probe_result {
            Ok(inner) => inner,
            Err(_) => Err(provider_error(
                "acp",
                format!(
                    "ACP model discovery timed out after {} seconds",
                    probe_timeout.as_secs()
                ),
            )),
        }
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
        let redaction = req.redaction.fork_ephemeral();
        if let Some(token) = &req.mcp_session_token {
            redaction.register_secret(token);
        }
        let mut command = command.clone();
        for (key, value) in &req.secret_env {
            redaction.register_secret(value);
            command.env.insert(key.clone(), value.clone());
        }
        // Managed hosted identities use their exact persistent per-instance root. Legacy
        // unpinned hosted execution keeps inherited host behavior; explicit API-key turns
        // receive a throwaway private HOME as before.
        let managed_home = if let Some(root) = req.managed_credential_root.as_deref() {
            if !matches!(
                req.sandbox_tier,
                SandboxTier::Tier0LocalTrusted | SandboxTier::Tier1OsSandbox
            ) {
                return Err(ProviderError::ExecutionFailed {
                    provider: provider.into(),
                    message: "managed hosted ACP credentials cannot be mounted honestly inside Tier-2/3 execution; use Tier 0/1 or an API-key instance".into(),
                });
            }
            Some(crate::providers::prepare_managed_credential_home(root)?)
        } else {
            None
        };
        let isolated_home = if managed_home.is_none()
            && !req.allow_host_auth_files
            && req.sandbox_tier == SandboxTier::Tier0LocalTrusted
        {
            Some(EphemeralSandboxHome::create(provider, &redaction, false)?)
        } else {
            None
        };
        let mut home_env = BTreeMap::new();
        if managed_home.is_some() || !req.allow_host_auth_files {
            let root = managed_home
                .as_deref()
                .or_else(|| isolated_home.as_ref().map(EphemeralSandboxHome::path));
            home_env = root
                .map(provider_home_env)
                .unwrap_or_else(|| provider_home_env(&std::env::temp_dir()));
            command.env.extend(home_env.clone());
        }
        let context = SandboxExecutionContext {
            workspace_root: workspace.clone(),
            workspace_read_only: matches!(
                req.permission_ceiling,
                AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst
            ),
            execution_cwd: None,
            sandbox_tier: req.sandbox_tier,
            container_image: std::env::var("OPENSUI_PROVIDER_CONTAINER_IMAGE").ok(),
            managed_credential_root: managed_home.clone(),
        };
        let spawned = spawn_sandboxed_command(&command, &context, &redaction)
            .await
            .map_err(|message| ProviderError::ExecutionFailed {
                provider: provider.into(),
                message,
            })?;
        let child = spawned.child;
        #[cfg(windows)]
        let windows_job = spawned.windows_job;

        let mut handler = ClientRequestHandler::new(
            workspace.clone(),
            req.permission_ceiling,
            req.sandbox_tier,
            context.container_image.clone(),
            redaction.clone(),
        );
        handler.home_env = home_env;
        let handler = Arc::new(handler);
        let mut connection = AcpConnection::spawn(
            child,
            #[cfg(windows)]
            windows_job,
            Arc::clone(&handler),
            spawned.env_file,
            spawned.container_cleanup,
        );
        let result = self
            .execute_protocol_turn(
                &mut connection,
                &command,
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
        let setup_timeout = self.setup_timeout;
        let initialize = rpc_with_events(
            connection,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "auth": {"terminal": false},
                    "fs": {
                        "readTextFile": true,
                        "writeTextFile": req.permission_ceiling >= AccessPolicy::AutonomousPr
                    },
                    "terminal": req.permission_ceiling >= AccessPolicy::AutonomousPr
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

        if req.resume_session_id.is_some() && !load_session && req.portable_handoff.is_none() {
            return Err(ProviderError::SessionExpired {
                provider: provider.into(),
                session_id: req.resume_session_id.clone().unwrap_or_default(),
            });
        }
        let use_native_load = req.resume_session_id.is_some() && load_session;
        let (session_id, resumed_existing_session, discovered_catalog) = if use_native_load {
            let resume_id = req.resume_session_id.clone().expect("checked above");
            let resume_id = validate_acp_session_id(&resume_id, redaction)
                .map_err(|message| provider_error(provider, message))?;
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
                Ok(loaded) => (resume_id, true, parse_acp_model_catalog(&loaded, redaction)),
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
            let session_id = validate_acp_session_id(&session_id, redaction)
                .map_err(|message| provider_error(provider, message))?;
            (
                session_id,
                false,
                parse_acp_model_catalog(&created, redaction),
            )
        };

        let requested_model = req.model.trim();
        let mut model_selection: Option<Value> = None;
        if !requested_model.is_empty() && requested_model != "default" {
            let select_timeout = setup_timeout.min(Duration::from_secs(5));
            let (select_method, select_result) =
                if let Some(config_id) = discovered_catalog.model_config_option_id.as_deref() {
                    (
                        "session/set_config_option",
                        rpc_with_events(
                            connection,
                            "session/set_config_option",
                            json!({
                                "sessionId": session_id,
                                "configId": config_id,
                                "value": requested_model,
                            }),
                            &mut events,
                            select_timeout,
                            None,
                        )
                        .await,
                    )
                } else {
                    (
                        "session/set_model",
                        rpc_with_events(
                            connection,
                            "session/set_model",
                            json!({
                                "sessionId": session_id,
                                "modelId": requested_model,
                            }),
                            &mut events,
                            select_timeout,
                            None,
                        )
                        .await,
                    )
                };
            match select_result {
                Ok(_) => {
                    model_selection = Some(json!({
                        "status": "applied",
                        "method": select_method,
                    }));
                }
                Err(RpcFailure::Remote { code: -32601, .. }) => {
                    tracing::debug!(
                        provider,
                        model = %redaction.redact_text(requested_model),
                        method = select_method,
                        "ACP agent does not implement model selection method; continuing turn"
                    );
                }
                Err(RpcFailure::Transport(msg)) => {
                    return Err(provider_error(
                        provider,
                        format!(
                            "ACP {select_method} transport failed: {}",
                            redaction.redact_text(&msg)
                        ),
                    ));
                }
                Err(err) => {
                    let safe_err = redaction.redact_text(&err.to_string());
                    tracing::debug!(
                        provider,
                        model = %redaction.redact_text(requested_model),
                        method = select_method,
                        error = %safe_err,
                        "ACP agent rejected requested model selection; continuing turn"
                    );
                    model_selection = Some(json!({
                        "status": "rejected",
                        "method": select_method,
                        "error": safe_err,
                    }));
                }
            }
        }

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
            self.turn_timeout,
            Some(session_id.as_str()),
        )
        .await
        .map_err(|err| {
            if let RpcFailure::Timeout { cancel_confirmed } = err {
                let confirmation = match cancel_confirmed {
                    Some(true) => "session/cancel flushed before child termination",
                    Some(false) => {
                        "session/cancel could not be confirmed (agent stdin not draining)"
                    }
                    None => "session/cancel was not applicable",
                };
                provider_error(
                    provider,
                    format!(
                        "ACP turn timed out after {} seconds; {confirmation}",
                        self.turn_timeout.as_secs()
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
        let mut metadata_map = serde_json::Map::new();
        metadata_map.insert("protocol".into(), json!("zed-acp-jsonrpc-2.0"));
        metadata_map.insert("protocolVersion".into(), json!(negotiated));
        metadata_map.insert("stopReason".into(), json!(stop_reason));
        metadata_map.insert(
            "agentInfo".into(),
            initialize.get("agentInfo").cloned().unwrap_or(Value::Null),
        );
        metadata_map.insert("agentCapabilities".into(), capabilities);
        metadata_map.insert("nativeLoadSession".into(), json!(load_session));
        metadata_map.insert(
            "resumedUsingSessionLoad".into(),
            json!(resumed_existing_session),
        );
        metadata_map.insert(
            "systemPromptDeliveredNatively".into(),
            json!(supports_system_prompt),
        );
        metadata_map.insert("mcpServersInjected".into(), json!(1));
        metadata_map.insert("toolEvents".into(), json!(events.tool_events));
        metadata_map.insert("usageUpdate".into(), events.latest_usage);
        metadata_map.insert("permissionDecisions".into(), json!(permission_decisions));
        metadata_map.insert("stderrTail".into(), json!(stderr_tail));
        if let Some(selection) = model_selection {
            metadata_map.insert("model_selection".into(), selection);
        }
        if !discovered_catalog.models.is_empty() {
            metadata_map.insert("discovered_models".into(), json!(discovered_catalog.models));
        }
        let metadata = redaction.redact_json(&Value::Object(metadata_map));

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

fn validate_acp_session_id(value: &str, redaction: &RedactionRegistry) -> Result<String, String> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err("agent returned an invalid sessionId".into());
    }
    if redaction.redact_text(value) != value {
        return Err("agent returned a sessionId containing a registered secret".into());
    }
    Ok(value.to_string())
}

fn compose_acp_prompt(
    req: &ProviderTurnRequest,
    supports_system_prompt: bool,
    resumed_existing_session: bool,
) -> String {
    let mut text = String::new();
    if !resumed_existing_session
        && !supports_system_prompt
        && !req.system_instructions.trim().is_empty()
    {
        text.push_str(req.system_instructions.trim());
        text.push_str("\n\n");
    }
    crate::providers::append_turn_context(&mut text, req, !resumed_existing_session);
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
    Timeout { cancel_confirmed: Option<bool> },
}

fn is_acp_auth_required_error(err: &RpcFailure, auth_methods_non_empty: bool) -> bool {
    match err {
        RpcFailure::Remote { code, message } => {
            if *code == -32000 && auth_methods_non_empty {
                return true;
            }
            let lower = message.to_ascii_lowercase();
            [
                "not signed in",
                "not authenticated",
                "unauthenticated",
                "authentication required",
                "auth required",
                "login required",
                "unauthorized",
                "please sign in",
                "please log in",
                "sign in required",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
        }
        _ => false,
    }
}

impl std::fmt::Display for RpcFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => write!(f, "{message}"),
            Self::Remote { code, message } => write!(f, "JSON-RPC error {code}: {message}"),
            Self::Timeout { cancel_confirmed } => match cancel_confirmed {
                Some(true) => write!(
                    f,
                    "request timed out; session/cancel flushed before child termination"
                ),
                Some(false) => write!(
                    f,
                    "request timed out; session/cancel could not be confirmed (agent stdin not draining)"
                ),
                None => write!(f, "request timed out"),
            },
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
    let (request_key, receiver) = connection.start_request(method, params).await?;
    tokio::pin!(receiver);
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            connection.remove_pending(&request_key);
            return Err(RpcFailure::Timeout {
                cancel_confirmed: None,
            });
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
                let mut cancel_confirmed = None;
                if let Some(session_id) = cancel_session_id {
                    // The flush proof itself must be bounded: a child that stops reading
                    // stdin can leave the writer blocked behind a large prompt. Confirming
                    // forever would prevent the kill path below from ever running.
                    let flush = tokio::time::timeout(
                        Duration::from_millis(500),
                        connection.notify_flushed(
                            "session/cancel",
                            json!({"sessionId": session_id}),
                        ),
                    )
                    .await;
                    cancel_confirmed = Some(matches!(flush, Ok(Ok(()))));
                    if cancel_confirmed == Some(true) {
                        let grace =
                            tokio::time::timeout(Duration::from_secs(2), &mut receiver).await;
                        if let Ok(Ok(Ok(value))) = grace {
                            return Ok(value);
                        }
                    }
                }
                connection.remove_pending(&request_key);
                return Err(RpcFailure::Timeout { cancel_confirmed });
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
                        if self.assistant_text.len() < 1024 * 1024 {
                            let remaining = 1024 * 1024 - self.assistant_text.len();
                            self.assistant_text
                                .push_str(&safe.chars().take(remaining).collect::<String>());
                        }
                        if let Some(callback) = &self.on_delta {
                            callback(safe);
                        }
                    }
                }
            }
            "tool_call" | "tool_call_update" | "plan" => {
                if self.prompt_active && self.tool_events.len() < 256 {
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

#[cfg(unix)]
pub(crate) fn kill_child_process_group(child: &Child) {
    if let Some(pid) = child.id() {
        if pid > 0 && pid <= i32::MAX as u32 {
            let pgid = -(pid as i32);
            unsafe {
                libc::kill(pgid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(all(not(unix), not(windows)))]
pub(crate) fn kill_child_process_group(_child: &Child) {}

fn terminate_child_process_tree(
    child: &Child,
    #[cfg(windows)] windows_job: &opensui_sandbox::WindowsJobGuard,
) -> bool {
    #[cfg(windows)]
    {
        opensui_sandbox::terminate_windows_child_tree(Some(windows_job), child.id())
    }
    #[cfg(not(windows))]
    {
        kill_child_process_group(child);
        false
    }
}

async fn remove_named_container(cleanup: Option<ContainerCleanup>) {
    let Some(cleanup) = cleanup else {
        return;
    };
    let removal = Command::new(cleanup.runtime)
        .arg("rm")
        .arg("-f")
        .arg(cleanup.name)
        .output();
    let _ = tokio::time::timeout(Duration::from_secs(2), removal).await;
}

type PendingResult = Result<Value, RpcFailure>;
type PendingSender = oneshot::Sender<PendingResult>;
type PendingMap = Arc<Mutex<HashMap<String, PendingSender>>>;

enum AcpWriterMessage {
    Json(Value),
    /// A synchronization point in the writer's FIFO queue. Receiving the completion
    /// means every JSON message queued before it has been written and flushed to the
    /// child stdin pipe; in particular a timeout cancellation can never still be mere
    /// in-memory intent when the termination path starts.
    Flushed(oneshot::Sender<()>),
}

struct AcpConnection {
    child: Child,
    #[cfg(windows)]
    windows_job: opensui_sandbox::WindowsJobGuard,
    _env_file: Option<EnvFileGuard>,
    container_cleanup: Option<ContainerCleanup>,
    handler: Arc<ClientRequestHandler>,
    next_id: AtomicU64,
    write_tx: mpsc::UnboundedSender<AcpWriterMessage>,
    pending: PendingMap,
    events: Arc<AsyncMutex<mpsc::UnboundedReceiver<Value>>>,
    stderr: Arc<Mutex<String>>,
    writer_task: tokio::task::JoinHandle<()>,
    stdout_task: tokio::task::JoinHandle<()>,
    stderr_task: tokio::task::JoinHandle<()>,
}

impl AcpConnection {
    fn spawn(
        mut child: Child,
        #[cfg(windows)] windows_job: opensui_sandbox::WindowsJobGuard,
        handler: Arc<ClientRequestHandler>,
        env_file: Option<EnvFileGuard>,
        container_cleanup: Option<ContainerCleanup>,
    ) -> Self {
        let stdin = child.stdin.take().expect("spawned ACP child stdin pipe");
        let stdout = child.stdout.take().expect("spawned ACP child stdout pipe");
        let stderr = child.stderr.take().expect("spawned ACP child stderr pipe");
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<AcpWriterMessage>();
        let writer_task = tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(message) = write_rx.recv().await {
                let message = match message {
                    AcpWriterMessage::Json(message) => message,
                    AcpWriterMessage::Flushed(done) => {
                        let _ = done.send(());
                        continue;
                    }
                };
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
            #[cfg(windows)]
            windows_job,
            _env_file: env_file,
            container_cleanup,
            handler,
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
    ) -> Result<(String, oneshot::Receiver<Result<Value, RpcFailure>>), RpcFailure> {
        let id = self.next_id.fetch_add(1, AtomicOrdering::SeqCst);
        let key = id.to_string();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("ACP pending lock")
            .insert(key.clone(), tx);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.write_tx.send(AcpWriterMessage::Json(message)).is_err() {
            self.pending.lock().expect("ACP pending lock").remove(&key);
            return Err(RpcFailure::Transport(
                "agent stdin is closed before request could be sent".into(),
            ));
        }
        Ok((key, rx))
    }

    fn remove_pending(&self, key: &str) {
        self.pending.lock().expect("ACP pending lock").remove(key);
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), RpcFailure> {
        self.write_tx
            .send(AcpWriterMessage::Json(
                json!({"jsonrpc": "2.0", "method": method, "params": params}),
            ))
            .map_err(|_| RpcFailure::Transport("agent stdin is closed".into()))
    }

    /// Queue a notification and wait until the writer task has actually flushed every
    /// byte ordered before the barrier into the child pipe. Timeout cancellation uses
    /// this stronger ordering guarantee: returning from the timeout path is proof that
    /// `session/cancel` was sent before `shutdown()` may kill the child.
    async fn notify_flushed(&self, method: &str, params: Value) -> Result<(), RpcFailure> {
        self.notify(method, params).await?;
        let (done, flushed) = oneshot::channel();
        self.write_tx
            .send(AcpWriterMessage::Flushed(done))
            .map_err(|_| RpcFailure::Transport("agent stdin is closed".into()))?;
        flushed.await.map_err(|_| {
            RpcFailure::Transport(
                "agent stdin closed before the notification flush completed".into(),
            )
        })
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
        self.handler.terminals.shutdown_all().await;
        self.writer_task.abort();
        // Dropping stdin normally lets well-behaved agents exit. Give them a
        // short grace period, then terminate fail-closed so no provider child
        // survives a completed/aborted OpenSUI turn.
        let exited = tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await;
        if exited.is_err() {
            terminate_child_process_tree(
                &self.child,
                #[cfg(windows)]
                &self.windows_job,
            );
            let _ = self.child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        }
        remove_named_container(self.container_cleanup.clone()).await;
        self.stdout_task.abort();
        self.stderr_task.abort();
    }
}

impl Drop for AcpConnection {
    fn drop(&mut self) {
        terminate_child_process_tree(
            &self.child,
            #[cfg(windows)]
            &self.windows_job,
        );
        let _ = self.child.start_kill();
        self.writer_task.abort();
        self.stdout_task.abort();
        self.stderr_task.abort();
    }
}

pub(crate) async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buffer: &mut String,
    max_bytes: usize,
) -> Result<Option<()>, String> {
    buffer.clear();
    let mut bytes = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|err| format!("framing read failed: {err}"))?;
        if available.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            // EOF without a newline is still a complete final line. Decode only
            // after all bytes are present so multibyte UTF-8 sequences may span
            // arbitrarily small reader chunks.
            *buffer = String::from_utf8(bytes)
                .map_err(|_| "framing line is not valid UTF-8".to_string())?;
            return Ok(Some(()));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let chunk_len = newline.map(|index| index + 1).unwrap_or(available.len());
        if bytes.len().saturating_add(chunk_len) > max_bytes {
            return Err(format!("framing line exceeded {max_bytes} bytes"));
        }
        bytes
            .try_reserve_exact(chunk_len)
            .map_err(|_| "framing line allocation failed".to_string())?;
        bytes.extend_from_slice(&available[..chunk_len]);
        let consumed = chunk_len;
        reader.consume(consumed);
        if newline.is_some() {
            *buffer = String::from_utf8(bytes)
                .map_err(|_| "framing line is not valid UTF-8".to_string())?;
            return Ok(Some(()));
        }
    }
}

static AGENT_REQUEST_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

async fn read_agent_stdout(
    stdout: tokio::process::ChildStdout,
    pending: PendingMap,
    event_tx: mpsc::UnboundedSender<Value>,
    write_tx: mpsc::UnboundedSender<AcpWriterMessage>,
    handler: Arc<ClientRequestHandler>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        match read_bounded_line(&mut reader, &mut line, 4 * 1024 * 1024).await {
            Ok(Some(())) => {}
            Ok(None) | Err(_) => break,
        }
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
            if let Ok(permit) = AGENT_REQUEST_SLOTS.acquire().await {
                tokio::spawn(async move {
                    let _permit = permit;
                    handler.handle_agent_request(message, write_tx).await;
                });
            }
        } else if has_method {
            let _ = event_tx.send(message);
        } else if let Some(id) = id {
            if let Some(key) = request_id_key(&id) {
                let sender = pending.lock().expect("ACP pending lock").remove(&key);
                if let Some(sender) = sender {
                    if let Some(error) = message.get("error") {
                        let _ = sender.send(Err(RpcFailure::Remote {
                            code: error.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                            message: handler.redaction.redact_text(
                                error
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown agent error"),
                            ),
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
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    loop {
        match read_bounded_line(&mut reader, &mut line, 64 * 1024).await {
            Ok(Some(())) => {}
            Ok(None) | Err(_) => break,
        }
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
    workspace_read_only: bool,
    execution_cwd: Option<PathBuf>,
    sandbox_tier: SandboxTier,
    container_image: Option<String>,
    managed_credential_root: Option<PathBuf>,
}

struct EnvFileGuard {
    path: PathBuf,
}

impl Drop for EnvFileGuard {
    fn drop(&mut self) {
        // Unlink the exact temporary path without reopening it. In particular,
        // never follow a symlink an attacker may have substituted after use.
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Clone)]
struct ContainerCleanup {
    runtime: PathBuf,
    name: String,
}

struct SpawnPlan {
    program: PathBuf,
    args: Vec<OsString>,
    raw_windows_arg: Option<String>,
    cwd: PathBuf,
    env: BTreeMap<String, String>,
    env_file: Option<EnvFileGuard>,
    container_cleanup: Option<ContainerCleanup>,
}

#[cfg(any(windows, test))]
fn split_windows_cmd_raw_args(
    program: &str,
    args: &[String],
) -> Result<Option<(Vec<OsString>, String)>, String> {
    if executable_stem(program) != "cmd" {
        return Ok(None);
    }
    let mut prefix: Vec<OsString> = Vec::new();
    let mut has_strip_quotes_flag = false;
    for (index, arg) in args.iter().enumerate() {
        let lower = arg.to_ascii_lowercase();
        if lower == "/s" {
            has_strip_quotes_flag = true;
        }
        if lower == "/c" || lower == "/k" {
            let payload = args[index + 1..].join(" ");
            if payload.trim().is_empty() {
                return Ok(None);
            }
            if !has_strip_quotes_flag {
                prefix.push(OsString::from("/S"));
            }
            prefix.push(OsString::from(arg));
            let raw_arg = opensui_sandbox::format_windows_cmd_raw_arg(&payload)
                .map_err(|err| err.to_string())?;
            return Ok(Some((prefix, raw_arg)));
        }
        if arg.len() > 2 && (lower.starts_with("/c") || lower.starts_with("/k")) {
            let mut parts = vec![arg[2..].to_string()];
            parts.extend(args[index + 1..].iter().cloned());
            let payload = parts.join(" ");
            if payload.trim().is_empty() {
                return Ok(None);
            }
            if !has_strip_quotes_flag {
                prefix.push(OsString::from("/S"));
            }
            prefix.push(OsString::from(&arg[..2]));
            let raw_arg = opensui_sandbox::format_windows_cmd_raw_arg(&payload)
                .map_err(|err| err.to_string())?;
            return Ok(Some((prefix, raw_arg)));
        }
        prefix.push(OsString::from(arg));
    }
    Ok(None)
}

struct SpawnedProcess {
    child: Child,
    #[cfg(windows)]
    windows_job: opensui_sandbox::WindowsJobGuard,
    env_file: Option<EnvFileGuard>,
    container_cleanup: Option<ContainerCleanup>,
}

async fn spawn_sandboxed_command(
    command: &AcpCommandSpec,
    context: &SandboxExecutionContext,
    redaction: &RedactionRegistry,
) -> Result<SpawnedProcess, String> {
    let plan = build_spawn_plan(command, context, redaction).await?;
    let mut process = {
        #[cfg(windows)]
        {
            if let Some(raw_arg) = &plan.raw_windows_arg {
                use std::os::windows::process::CommandExt;
                let mut std_cmd = std::process::Command::new(&plan.program);
                std_cmd.args(&plan.args);
                std_cmd.raw_arg(raw_arg);
                Command::from(std_cmd)
            } else {
                let mut cmd = Command::new(&plan.program);
                cmd.args(&plan.args);
                cmd
            }
        }
        #[cfg(not(windows))]
        {
            let _ = &plan.raw_windows_arg;
            let mut cmd = Command::new(&plan.program);
            cmd.args(&plan.args);
            cmd
        }
    };
    process
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(&plan.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    process.process_group(0);
    #[cfg(windows)]
    let (child, windows_job) =
        opensui_sandbox::spawn_in_windows_job(&mut process).map_err(|err| {
            format!(
                "failed to spawn sandboxed ACP command '{}': {err}",
                command.program
            )
        })?;
    #[cfg(not(windows))]
    let child = process.spawn().map_err(|err| {
        format!(
            "failed to spawn sandboxed ACP command '{}': {err}",
            command.program
        )
    })?;
    Ok(SpawnedProcess {
        child,
        #[cfg(windows)]
        windows_job,
        env_file: plan.env_file,
        container_cleanup: plan.container_cleanup,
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
    if let Some(reason) = semantic_command_risk_error(
        &command.program,
        &command.args,
        context.sandbox_tier,
        redaction,
    ) {
        return Err(format!(
            "ACP command refused by semantic risk policy: {reason}"
        ));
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
    let execution_cwd = context
        .execution_cwd
        .clone()
        .map(|cwd| canonical_workspace(&cwd))
        .transpose()?
        .filter(|cwd| cwd.starts_with(&workspace))
        .unwrap_or_else(|| workspace.clone());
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

    let base_cache_pool = provider_cache_pool();
    let cache_pool = SharedToolchainCachePool::new(tier_scoped_cache_root(
        base_cache_pool.root_dir(),
        context.sandbox_tier,
    ));
    let mut full_env = safe_inherited_env();
    full_env.extend(
        cache_pool
            .prepare_env()
            .await
            .map_err(|err| format!("failed to prepare shared toolchain caches: {err}"))?,
    );
    full_env.extend(command.env.clone());

    match context.sandbox_tier {
        SandboxTier::Tier0LocalTrusted => {
            #[cfg(windows)]
            let program = crate::providers::resolve_executable_on_path(&command.program)
                .unwrap_or_else(|| PathBuf::from(&command.program));
            #[cfg(not(windows))]
            let program = PathBuf::from(&command.program);
            #[cfg(windows)]
            let (args, raw_windows_arg) =
                match split_windows_cmd_raw_args(&command.program, &command.args)? {
                    Some((prefix_args, raw_arg)) => (prefix_args, Some(raw_arg)),
                    None => (command.args.iter().map(OsString::from).collect(), None),
                };
            #[cfg(not(windows))]
            let (args, raw_windows_arg) = (command.args.iter().map(OsString::from).collect(), None);
            Ok(SpawnPlan {
                program,
                args,
                raw_windows_arg,
                cwd: execution_cwd.clone(),
                env: full_env,
                env_file: None,
                container_cleanup: None,
            })
        }
        SandboxTier::Tier1OsSandbox => {
            build_tier1_plan(
                command,
                context,
                workspace,
                execution_cwd.clone(),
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
                execution_cwd.clone(),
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

fn configured_network_policy() -> Result<NetworkPolicy, String> {
    match std::env::var("OPENSUI_ACP_NETWORK_POLICY")
        .unwrap_or_else(|_| "disabled".into())
        .to_ascii_lowercase()
        .as_str()
    {
        "disabled" | "none" | "deny" => Ok(NetworkPolicy::disabled()),
        "unrestricted" | "allow" => Ok(NetworkPolicy::unrestricted()),
        other => Err(format!(
            "unsupported OPENSUI_ACP_NETWORK_POLICY '{other}'; refusing implicit network access"
        )),
    }
}

async fn build_tier1_plan(
    command: &AcpCommandSpec,
    context: &SandboxExecutionContext,
    workspace: PathBuf,
    execution_cwd: PathBuf,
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
        workspace_read_only: context.workspace_read_only,
        cwd: execution_cwd.clone(),
        command: command_line,
        env: BTreeMap::new(),
        network_policy: configured_network_policy()?,
        cache_dirs,
        os_roots: detect_os_roots(),
        extra_mounts: Vec::new(),
    };
    let mut args = build_bwrap_args(&plan);
    if let Some(root) = &context.managed_credential_root {
        insert_bwrap_read_write_mount(&mut args, root);
    }
    if let Some(install_dir) = registry_install_mount(command) {
        insert_bwrap_read_only_mount(&mut args, &install_dir);
    }
    Ok(SpawnPlan {
        program: probe
            .path
            .ok_or_else(|| "bwrap probe did not return an executable path".to_string())?,
        args,
        raw_windows_arg: None,
        cwd: execution_cwd.clone(),
        env,
        env_file: None,
        container_cleanup: None,
    })
}

async fn build_tier2_plan(
    command: &AcpCommandSpec,
    context: &SandboxExecutionContext,
    workspace: PathBuf,
    execution_cwd: PathBuf,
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
        workspace_read_only: context.workspace_read_only,
        cwd: execution_cwd.clone(),
        command: command_line,
        env: BTreeMap::new(),
        network_policy: configured_network_policy()?,
        resource_limits: ResourceLimits::default(),
        cache_dirs,
    };
    let container_name = format!("opensui-acp-{}", Uuid::new_v4().simple());
    let invocation =
        build_container_invocation(&plan, &container_name).map_err(|err| err.to_string())?;
    let mut args = invocation.args().to_vec();
    if args
        .first()
        .map(|arg| arg == OsStr::new("run"))
        .unwrap_or(false)
    {
        args.insert(1, OsString::from("--interactive"));
    }
    if let Some(install_dir) = registry_install_mount(command) {
        insert_container_read_only_mount(&mut args, &install_dir)?;
    }
    let env_file = create_container_env_file(&env)?;
    if let Some(file) = &env_file {
        if args.len() >= 4 {
            let image_index = args.len() - 4;
            args.insert(image_index, OsString::from("--env-file"));
            args.insert(image_index + 1, file.path.clone().into_os_string());
        }
    }
    let runtime_path = runtime
        .binary
        .path
        .clone()
        .ok_or_else(|| "container runtime probe did not return a path".to_string())?;
    Ok(SpawnPlan {
        program: runtime_path.clone(),
        args,
        raw_windows_arg: None,
        cwd: execution_cwd,
        env: safe_inherited_env(),
        env_file,
        container_cleanup: Some(ContainerCleanup {
            runtime: runtime_path,
            name: container_name,
        }),
    })
}

fn create_container_env_file(
    env: &BTreeMap<String, String>,
) -> Result<Option<EnvFileGuard>, String> {
    if env.is_empty() {
        return Ok(None);
    }
    for (key, value) in env {
        if key.contains('\n') || key.contains('\r') || value.contains('\n') || value.contains('\r')
        {
            return Err(format!(
                "container environment entry '{key}' must not contain newlines"
            ));
        }
    }
    let path = std::env::temp_dir().join(format!("opensui-acp-env-{}", Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|err| format!("failed to create private container env file: {err}"))?;
    for (key, value) in env {
        use std::io::Write;
        writeln!(file, "{key}={value}")
            .map_err(|err| format!("failed to write container env file: {err}"))?;
    }
    file.sync_all()
        .map_err(|err| format!("failed to sync container env file: {err}"))?;
    Ok(Some(EnvFileGuard { path }))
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

fn insert_bwrap_read_write_mount(args: &mut Vec<OsString>, root: &Path) {
    let insertion = vec![
        OsString::from("--bind"),
        root.to_path_buf().into_os_string(),
        root.to_path_buf().into_os_string(),
    ];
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

fn insert_container_read_only_mount(
    args: &mut Vec<OsString>,
    install_dir: &Path,
) -> Result<(), String> {
    if args.len() < 4 {
        return Ok(());
    }
    let Some(dir_str) = install_dir.to_str() else {
        return Err(format!(
            "container install mount path is not valid UTF-8: {}",
            install_dir.display()
        ));
    };
    if dir_str.is_empty() || dir_str.contains([',', '\n', '\r', '\0', '"']) {
        return Err(format!(
            "container install mount path contains unsupported mount syntax characters: {}",
            install_dir.display()
        ));
    }
    // `build_container_invocation` ends with IMAGE /bin/sh -c COMMAND. Insert the
    // mount immediately before the image so all runtime flags remain flags.
    let image_index = args.len() - 4;
    let mount = OsString::from(format!(
        "type=bind,source={dir_str},target={dir_str},readonly"
    ));
    args.insert(image_index, OsString::from("--mount"));
    args.insert(image_index + 1, mount);
    Ok(())
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    path.canonicalize().map(|p| strip_verbatim_prefix(&p))
}

fn path_starts_with_root(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut path_components = path.components();
        for root_comp in root.components() {
            let Some(path_comp) = path_components.next() else {
                return false;
            };
            let matches = match (root_comp, path_comp) {
                (Component::RootDir, Component::RootDir) => true,
                (Component::Prefix(a), Component::Prefix(b)) => a
                    .as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy()),
                (Component::Normal(a), Component::Normal(b)) => a
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&b.to_string_lossy()),
                _ => root_comp == path_comp,
            };
            if !matches {
                return false;
            }
        }
        true
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

fn canonical_workspace(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Err(format!("workspace {} is not a directory", path.display()));
    }
    canonicalize_clean(path).map_err(|err| {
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
        "APPDATA",
        "COMSPEC",
        "LOCALAPPDATA",
        "OS",
        "PATHEXT",
        "PROGRAMDATA",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
    ];
    let mut env = BTreeMap::new();
    for key in SAFE_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert((*key).to_string(), value);
        }
    }
    if let Some(augmented) = crate::providers::augmented_path_env() {
        env.insert("PATH".into(), augmented.to_string_lossy().into_owned());
    }
    #[cfg(unix)]
    if !env.contains_key("PATH") {
        env.insert(
            "PATH".into(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
        );
    }
    #[cfg(windows)]
    if !env.contains_key("SystemRoot") {
        env.insert("SystemRoot".into(), r"C:\Windows".into());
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

fn executable_basename(command: &str) -> String {
    command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .to_ascii_lowercase()
}

fn executable_stem(command: &str) -> String {
    let base = executable_basename(command);
    for ext in [".exe", ".cmd", ".bat", ".com", ".ps1"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    base
}

fn risk_rank(level: RiskLevel) -> u8 {
    match level {
        RiskLevel::Allow => 0,
        RiskLevel::AllowWithAudit => 1,
        RiskLevel::RequireTierUpgrade => 2,
        RiskLevel::RequireApproval => 3,
        RiskLevel::Deny => 4,
    }
}

struct ShellPayload {
    script: String,
    is_windows_shell: bool,
    is_cmd: bool,
}

fn is_powershell_flag_prefix(flag: &str, full: &str, min_prefix_len: usize) -> bool {
    flag == full || (flag.starts_with('-') && flag.len() > min_prefix_len && full.starts_with(flag))
}

fn shell_payload(command: &str, args: &[String]) -> Result<Option<ShellPayload>, String> {
    let shell = executable_stem(command);
    if shell == "cmd" {
        let mut index = 0usize;
        while index < args.len() {
            let arg = &args[index];
            let lower = arg.to_ascii_lowercase();
            if lower == "/c" || lower == "/k" {
                let tail = args[index + 1..].join(" ");
                if tail.trim().is_empty() {
                    return Err("cmd /c invocation does not expose a script payload".into());
                }
                return Ok(Some(ShellPayload {
                    script: tail,
                    is_windows_shell: true,
                    is_cmd: true,
                }));
            }
            if arg.len() > 2 && (lower.starts_with("/c") || lower.starts_with("/k")) {
                let mut parts = vec![arg[2..].to_string()];
                parts.extend(args[index + 1..].iter().cloned());
                let tail = parts.join(" ");
                if tail.trim().is_empty() {
                    return Err("cmd /c invocation does not expose a script payload".into());
                }
                return Ok(Some(ShellPayload {
                    script: tail,
                    is_windows_shell: true,
                    is_cmd: true,
                }));
            }
            if matches!(
                lower.as_str(),
                "/d" | "/s"
                    | "/q"
                    | "/a"
                    | "/u"
                    | "/e:on"
                    | "/e:off"
                    | "/f:on"
                    | "/f:off"
                    | "/v:off"
            ) || lower.starts_with("/t:")
            {
                index += 1;
                continue;
            }
            return Err(format!(
                "cmd invocation has unsupported option or operand '{arg}' before /c"
            ));
        }
        return Err("cmd was invoked without a machine-checkable /c or /k payload".into());
    }
    if matches!(shell.as_str(), "powershell" | "pwsh") {
        let mut index = 0usize;
        while index < args.len() {
            let arg = &args[index];
            let lower = arg.to_ascii_lowercase();
            if matches!(lower.as_str(), "-e" | "-en" | "-ec" | "-enc")
                || is_powershell_flag_prefix(&lower, "-encodedcommand", 3)
            {
                return Err(
                    "encoded PowerShell commands (-EncodedCommand) are blocked by policy".into(),
                );
            }
            if lower == "-f" || is_powershell_flag_prefix(&lower, "-file", 2) {
                return Err("PowerShell -File execution is not machine-checkable".into());
            }
            if matches!(lower.as_str(), "-c" | "-cmd")
                || is_powershell_flag_prefix(&lower, "-command", 2)
            {
                let tail = args[index + 1..].join(" ");
                if tail.trim().is_empty() {
                    return Err(
                        "PowerShell -Command invocation does not expose a script payload".into(),
                    );
                }
                return Ok(Some(ShellPayload {
                    script: tail,
                    is_windows_shell: true,
                    is_cmd: false,
                }));
            }
            if matches!(
                lower.as_str(),
                "-nologo"
                    | "-noexit"
                    | "-noninteractive"
                    | "-noprofile"
                    | "-nop"
                    | "-sta"
                    | "-mta"
                    | "-l"
                    | "-login"
            ) {
                index += 1;
                continue;
            }
            if matches!(
                lower.as_str(),
                "-executionpolicy"
                    | "-ep"
                    | "-inputformat"
                    | "-if"
                    | "-outputformat"
                    | "-of"
                    | "-windowstyle"
                    | "-w"
                    | "-workingdirectory"
                    | "-wd"
                    | "-settingsfile"
                    | "-configurationname"
            ) {
                if args.get(index + 1).is_none() {
                    return Err(format!("PowerShell option '{arg}' is missing its value"));
                }
                index += 2;
                continue;
            }
            if arg.starts_with('-') {
                return Err(format!("unknown PowerShell option '{arg}'"));
            }
            return Ok(Some(ShellPayload {
                script: args[index..].join(" "),
                is_windows_shell: true,
                is_cmd: false,
            }));
        }
        return Err(format!(
            "shell '{shell}' was invoked without a machine-checkable -Command payload"
        ));
    }
    if !matches!(
        shell.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "fish"
    ) {
        return Ok(None);
    }
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" || !arg.starts_with('-') {
            return Err(format!(
                "shell '{shell}' has a script operand or option terminator before -c"
            ));
        }
        if arg == "-c" || arg == "--command" {
            let Some(payload) = args.get(index + 1) else {
                return Err("shell -c invocation does not expose a script payload".into());
            };
            return Ok(Some(ShellPayload {
                script: payload.clone(),
                is_windows_shell: false,
                is_cmd: false,
            }));
        }
        if let Some(short) = arg.strip_prefix('-').filter(|_| !arg.starts_with("--")) {
            if short.is_empty() {
                return Err("shell '-' operand precedes a machine-checkable -c payload".into());
            }
            if short == "o" {
                if args.get(index + 1).is_none() {
                    return Err("shell -o option is missing its value".into());
                }
                index += 2;
                continue;
            }
            if !short.chars().all(|ch| matches!(ch, 'c' | 'e' | 'u' | 'l')) {
                return Err(format!("unknown shell short option '-{short}'"));
            }
            if short.contains('c') {
                let Some(payload) = args.get(index + 1) else {
                    return Err("shell -c invocation does not expose a script payload".into());
                };
                return Ok(Some(ShellPayload {
                    script: payload.clone(),
                    is_windows_shell: false,
                    is_cmd: false,
                }));
            }
            index += 1;
            continue;
        }
        return Err(format!("unknown shell option '{arg}'"));
    }
    Err(format!(
        "shell '{shell}' was invoked without a machine-checkable -c payload"
    ))
}

fn finish_shell_word(
    commands: &mut Vec<Vec<String>>,
    command: &mut Vec<String>,
    word: &mut String,
    has_word: &mut bool,
    end_command: bool,
) {
    if *has_word {
        command.push(std::mem::take(word));
        *has_word = false;
    }
    if end_command && !command.is_empty() {
        commands.push(std::mem::take(command));
    }
}

fn has_windows_delayed_expansion(script: &str) -> bool {
    let mut parts = script.split('!');
    let _ = parts.next();
    let _ = parts.next_back();
    parts.any(|inner| !inner.is_empty())
}

fn shell_script_commands(
    script: &str,
    is_windows_shell: bool,
    is_cmd: bool,
) -> Result<Vec<Vec<String>>, String> {
    if script.len() > 1024 * 1024 {
        return Err("shell payload exceeds the machine-analysis size cap".into());
    }
    // Mediated shell payloads are deliberately limited to literal command
    // pipelines. Any expansion or redirection is outside that strict model.
    if script.contains('$') || script.contains('`') {
        return Err("shell payload contains expansion or command substitution".into());
    }
    if is_windows_shell && script.contains('%') {
        return Err("Windows shell payload contains environment expansion".into());
    }
    if is_cmd && has_windows_delayed_expansion(script) {
        return Err("cmd delayed expansion (!VAR!) is not machine-checkable".into());
    }
    if script.contains('<') || script.contains('>') {
        return Err("shell payload contains redirection".into());
    }

    let mut commands = Vec::new();
    let mut command = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = script.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            word.push(ch);
            escaped = false;
            continue;
        }
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            } else if ch == '\\' && active_quote == '"' && !is_windows_shell {
                escaped = true;
            } else {
                word.push(ch);
            }
            has_word = true;
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                has_word = true;
            }
            '\\' => {
                if is_windows_shell {
                    word.push('\\');
                } else {
                    escaped = true;
                }
                has_word = true;
            }
            '^' if is_cmd => {
                return Err("cmd caret obfuscation (^) is not machine-checkable".into());
            }
            c if c.is_whitespace() => {
                let end_command = c == '\n';
                finish_shell_word(
                    &mut commands,
                    &mut command,
                    &mut word,
                    &mut has_word,
                    end_command,
                );
            }
            ';' | '&' | '|' => {
                finish_shell_word(&mut commands, &mut command, &mut word, &mut has_word, true);
                if matches!(ch, '&' | '|') && chars.peek() == Some(&ch) {
                    chars.next();
                }
            }
            '(' | ')' | '{' | '}' => {
                return Err(
                    "shell payload contains an uninspectable subshell/group construct".into(),
                );
            }
            _ => {
                word.push(ch);
                has_word = true;
            }
        }
    }
    if quote.is_some() || (!is_windows_shell && escaped) {
        return Err("shell payload has an unclosed quote or dangling escape".into());
    }
    finish_shell_word(&mut commands, &mut command, &mut word, &mut has_word, true);
    Ok(commands)
}

fn validate_env_assignment_key(assignment: &str) -> Result<(), String> {
    let key = assignment
        .split_once('=')
        .map(|(key, _)| key)
        .unwrap_or_default();
    let valid_key = !key.is_empty()
        && key.chars().enumerate().all(|(index, ch)| {
            if index == 0 {
                ch.is_ascii_alphabetic() || ch == '_'
            } else {
                ch.is_ascii_alphanumeric() || ch == '_'
            }
        });
    if !valid_key {
        return Err("environment assignment does not expose a valid variable name".into());
    }
    if is_dangerous_terminal_env_key(key) {
        return Err(format!(
            "environment assignment '{key}' can alter execution or startup behavior"
        ));
    }
    Ok(())
}

fn unwrap_env_invocation(args: &[String]) -> Result<Option<(String, Vec<String>)>, String> {
    unwrap_env_invocation_inner(args, 0)
}

fn unwrap_env_invocation_inner(
    args: &[String],
    depth: usize,
) -> Result<Option<(String, Vec<String>)>, String> {
    if depth > 2 {
        return Err("env --split-string nesting is too deep to analyze".into());
    }
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if !arg.starts_with('-') && arg.contains('=') {
            validate_env_assignment_key(arg)?;
            index += 1;
            continue;
        }
        match arg.as_str() {
            "-i" | "-0" | "--ignore-environment" => index += 1,
            "-u" | "--unset" | "-C" | "--chdir" => {
                if index + 1 >= args.len() {
                    return Err(format!("env option '{arg}' is missing its value"));
                }
                index += 2;
            }
            "-S" | "--split-string" => {
                let Some(split) = args.get(index + 1) else {
                    return Err(format!("env option '{arg}' is missing its value"));
                };
                if split.contains(['\'', '"', '\\']) {
                    return Err("env --split-string payload is not machine-checkable".into());
                }
                let mut words = split
                    .split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>();
                if words.is_empty() {
                    return Err("env --split-string does not expose an executable".into());
                }
                words.extend(args[index + 2..].iter().cloned());
                return unwrap_env_invocation_inner(&words, depth + 1);
            }
            _ if arg.starts_with("--unset=") || arg.starts_with("--chdir=") => index += 1,
            _ if arg.starts_with('-') => {
                return Err(format!("unknown env option '{arg}'"));
            }
            _ => {
                return Ok(Some((arg.clone(), args[index + 1..].to_vec())));
            }
        }
    }
    Err("env invocation does not expose an executable".into())
}

fn unwrap_sudo_invocation(args: &[String]) -> Result<Option<(String, Vec<String>)>, String> {
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "--" => {
                let mut command_index = index + 1;
                while let Some(word) = args.get(command_index) {
                    if !word.contains('=') {
                        break;
                    }
                    validate_env_assignment_key(word)?;
                    command_index += 1;
                }
                return args
                    .get(command_index)
                    .map(|inner| Some((inner.clone(), args[command_index + 1..].to_vec())))
                    .ok_or_else(|| "sudo -- does not expose an executable".into());
            }
            "-H" | "-S" | "-n" | "-b" | "-E" | "-k" | "-K" | "-v" => index += 1,
            "-u" | "--user" | "-g" | "--group" | "-p" | "--prompt" | "-h" | "--host" => {
                if index + 1 >= args.len() {
                    return Err(format!("sudo option '{arg}' is missing its value"));
                }
                index += 2;
            }
            _ if arg.starts_with("--user=")
                || arg.starts_with("--group=")
                || arg.starts_with("--prompt=")
                || arg.starts_with("--host=") =>
            {
                index += 1
            }
            _ if arg.starts_with('-') => return Err(format!("unknown sudo option '{arg}'")),
            _ if arg.contains('=') => {
                validate_env_assignment_key(arg)?;
                index += 1;
            }
            _ => return Ok(Some((arg.clone(), args[index + 1..].to_vec()))),
        }
    }
    Err("sudo invocation does not expose an executable".into())
}

fn validate_shell_command_segment(words: &[String]) -> Result<(), String> {
    let Some((first, _)) = words.split_first() else {
        return Err("shell segment does not expose a command".into());
    };
    if first == "!" || first.starts_with('!') {
        return Err("shell negation is not machine-checkable".into());
    }
    if first.contains('=') {
        return Err("equals-bearing command positions are not allowed in mediated commands".into());
    }
    if first.contains(['*', '?', '[', ']']) {
        return Err("shell glob metacharacters are not allowed in command position".into());
    }
    if matches!(
        executable_stem(first).as_str(),
        "eval"
            | "builtin"
            | "source"
            | "."
            | "exec"
            | "command"
            | "xargs"
            | "trap"
            | "alias"
            | "function"
            | "set"
            | "shopt"
            | "export"
            | "declare"
            | "typeset"
            | "unset"
            | "readonly"
            | "local"
            | "call"
            | "setlocal"
            | "iex"
            | "invoke-expression"
            | "invoke-command"
            | "icm"
    ) {
        return Err("shell indirection/meta builtins are not machine-checkable".into());
    }
    Ok(())
}

fn semantic_invocations(
    command: &str,
    args: &[String],
    depth: usize,
) -> Result<Vec<String>, String> {
    if depth > 6 {
        return Err("wrapper command nesting is too deep to analyze".into());
    }
    let base = executable_basename(command);
    if matches!(
        executable_stem(command).as_str(),
        "eval"
            | "builtin"
            | "source"
            | "."
            | "xargs"
            | "call"
            | "setlocal"
            | "iex"
            | "invoke-expression"
            | "invoke-command"
            | "icm"
    ) {
        return Err(format!(
            "'{base}' command indirection is not machine-checkable"
        ));
    }
    if matches!(base.as_str(), "command" | "exec")
        && args
            .iter()
            .take_while(|arg| arg.starts_with('-'))
            .next()
            .is_some()
    {
        return Err(format!("'{base}' wrapper flags are not machine-checkable"));
    }
    let mut out = vec![
        std::iter::once(command.to_string())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" "),
        std::iter::once(base.clone())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" "),
    ];

    if let Some(payload) = shell_payload(command, args)? {
        let script_commands =
            shell_script_commands(&payload.script, payload.is_windows_shell, payload.is_cmd)?;
        if script_commands.is_empty() {
            return Err("shell payload does not expose a command".into());
        }
        for words in script_commands {
            validate_shell_command_segment(&words)?;
            let Some((inner, inner_args)) = words.split_first() else {
                continue;
            };
            if inner.contains('$') || inner.contains('%') {
                return Err("shell command position uses an uninspectable expansion".into());
            }
            if matches!(
                executable_basename(inner).as_str(),
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "for"
                    | "while"
                    | "until"
                    | "do"
                    | "done"
                    | "case"
                    | "esac"
                    | "select"
                    | "function"
                    | "coproc"
            ) {
                return Err("shell control-flow constructs are not machine-checkable".into());
            }
            out.extend(semantic_invocations(inner, inner_args, depth + 1)?);
        }
    }

    if base == "env" {
        if let Some((inner, rest)) = unwrap_env_invocation(args)? {
            out.extend(semantic_invocations(&inner, &rest, depth + 1)?);
        }
    } else if base == "sudo" {
        if let Some((inner, rest)) = unwrap_sudo_invocation(args)? {
            out.extend(semantic_invocations(&inner, &rest, depth + 1)?);
        }
    } else if matches!(base.as_str(), "command" | "nohup" | "exec") {
        let Some((inner, rest)) = args.split_first() else {
            return Err(format!("wrapper '{base}' does not expose an executable"));
        };
        out.extend(semantic_invocations(inner, rest, depth + 1)?);
    } else if matches!(base.as_str(), "nice" | "time") {
        let mut index = 0usize;
        while index < args.len() {
            let arg = &args[index];
            if matches!(arg.as_str(), "-n" | "--adjustment") {
                if index + 1 >= args.len() {
                    return Err(format!("wrapper option '{arg}' is missing its value"));
                }
                index += 2;
            } else if arg.starts_with("--adjustment=") || (base == "time" && arg.starts_with('-')) {
                index += 1;
            } else if arg.starts_with('-') {
                return Err(format!("unknown {base} option '{arg}'"));
            } else {
                break;
            }
        }
        if let Some(inner) = args.get(index) {
            out.extend(semantic_invocations(inner, &args[index + 1..], depth + 1)?);
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn invocation_is_catastrophic_rm(invocation: &str) -> bool {
    let words = invocation
        .split_whitespace()
        .map(|word| word.trim_matches(['\'', '"']).to_ascii_lowercase())
        .collect::<Vec<_>>();
    let Some(program) = words.first() else {
        return false;
    };
    if executable_basename(program) != "rm" {
        return false;
    }
    let args = &words[1..];
    let recursive = args.iter().any(|arg| {
        arg.starts_with('-') && (arg.chars().skip(1).any(|ch| ch == 'r') || arg == "--recursive")
    });
    let force = args.iter().any(|arg| {
        arg.starts_with('-') && (arg.chars().skip(1).any(|ch| ch == 'f') || arg == "--force")
    });
    let catastrophic = args.iter().any(|arg| {
        matches!(arg.as_str(), "/" | "/*" | "~" | "~/")
            || arg.starts_with("~/")
            || arg.starts_with("$home")
            || arg.starts_with("${home}")
    });
    recursive && force && catastrophic
}

fn semantic_command_risk_error(
    command: &str,
    args: &[String],
    sandbox_tier: SandboxTier,
    redaction: &RedactionRegistry,
) -> Option<String> {
    let invocations = match semantic_invocations(command, args, 0) {
        Ok(invocations) => invocations,
        Err(reason) => return Some(reason),
    };
    let mut highest: Option<(u8, String)> = None;
    for invocation in invocations {
        if invocation_is_catastrophic_rm(&invocation) {
            highest = Some((
                risk_rank(RiskLevel::Deny),
                format!(
                    "deny in '{}': catastrophic recursive forced deletion of root/home",
                    redaction.redact_text(&invocation)
                ),
            ));
            continue;
        }
        let decision = CommandRiskClassifier::classify(&invocation, sandbox_tier, redaction);
        if matches!(
            decision.risk_level,
            RiskLevel::Allow | RiskLevel::AllowWithAudit
        ) {
            continue;
        }
        let rank = risk_rank(decision.risk_level);
        let reason = format!(
            "{} in '{}': {}",
            decision.risk_level.as_str(),
            redaction.redact_text(&invocation),
            decision.reasons.join("; ")
        );
        if highest
            .as_ref()
            .map(|(current, _)| rank > *current)
            .unwrap_or(true)
        {
            highest = Some((rank, reason));
        }
    }
    highest.map(|(_, reason)| reason)
}

fn command_string(program: &str, args: &[String]) -> String {
    std::iter::once(shell_quote(program))
        .chain(args.iter().map(|arg| shell_quote(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

struct ClientRequestHandler {
    home_env: BTreeMap<String, String>,
    workspace_root: PathBuf,
    permission_ceiling: AccessPolicy,
    sandbox_tier: SandboxTier,
    container_image: Option<String>,
    redaction: RedactionRegistry,
    workspace_fd: Result<WorkspacePin, String>,
    allow_fs_read: bool,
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
        let workspace_root = canonicalize_clean(&workspace_root)
            .unwrap_or_else(|_| strip_verbatim_prefix(&workspace_root));
        #[cfg(unix)]
        let workspace_fd = open_workspace_root(&workspace_root).map_err(|(_, message)| message);
        #[cfg(not(unix))]
        let workspace_fd = Err(
            "descriptor-relative filesystem mediation is unavailable on non-Unix platforms"
                .to_string(),
        );
        Self {
            home_env: BTreeMap::new(),
            workspace_root,
            permission_ceiling,
            sandbox_tier,
            container_image,
            workspace_fd,
            allow_fs_read: true,
            redaction,
            terminals: TerminalManager::new(),
            permission_log: Mutex::new(Vec::new()),
        }
    }

    #[cfg(unix)]
    fn pinned_workspace_fd(&self) -> Result<WorkspacePin, (i64, String)> {
        let fd = self.workspace_fd.as_ref().map_err(|message| {
            (
                -32001,
                format!("canonical workspace descriptor is unavailable: {message}"),
            )
        })?;
        duplicate_workspace_fd(fd)
    }

    #[cfg(not(unix))]
    fn pinned_workspace_fd(&self) -> Result<WorkspacePin, (i64, String)> {
        let message = self
            .workspace_fd
            .as_ref()
            .err()
            .cloned()
            .unwrap_or_else(|| {
                "descriptor-relative filesystem mediation is unavailable on non-Unix platforms"
                    .to_string()
            });
        Err((-32001, message))
    }

    fn permission_decisions(&self) -> Vec<Value> {
        self.permission_log
            .lock()
            .expect("permission log lock")
            .clone()
    }

    async fn handle_agent_request(
        &self,
        message: Value,
        write_tx: mpsc::UnboundedSender<AcpWriterMessage>,
    ) {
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
            "fs/read_text_file" => {
                if self.allow_fs_read {
                    self.handle_read_text_file(&params).await
                } else {
                    Err((
                        -32601,
                        "fs/read_text_file is disabled during model probe".into(),
                    ))
                }
            }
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
        let _ = write_tx.send(AcpWriterMessage::Json(response));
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
        let mut locations = extract_tool_locations(&tool_call);
        if locations.is_empty() && tool_kind != "think" {
            locations = extract_paths_from_tool_input(tool_call.get("rawInput"));
        }
        let locations_inside = !locations.is_empty()
            && locations.iter().all(|location| {
                workspace_path_contained(&self.workspace_root, Path::new(location))
            });
        let mut reason = "allowed read/search operation".to_string();
        let allowed = match tool_kind.as_str() {
            "think" => true,
            "read" | "search" => {
                if locations_inside {
                    true
                } else if locations.is_empty() {
                    reason =
                        "read/search request did not expose a machine-checkable workspace path"
                            .into();
                    false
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
                if locations.is_empty()
                    || !locations
                        .iter()
                        .all(|location| valid_fetch_location(location))
                {
                    reason = "fetch request did not expose verifiable locations".into();
                    false
                } else if self.permission_ceiling >= AccessPolicy::AutonomousPr {
                    reason = "fetch with explicit locations is inside autonomous PR ceiling".into();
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
        let start_line = params
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = params.get("limit").and_then(Value::as_u64);
        let workspace = self.workspace_root.clone();
        #[cfg_attr(not(unix), allow(clippy::let_unit_value))]
        let pinned_root = self.pinned_workspace_fd()?;
        let content = tokio::task::spawn_blocking(move || {
            read_workspace_file_pinned(&workspace, &path, pinned_root)
        })
        .await
        .map_err(|err| (-32000, format!("file reader task failed: {err}")))??;
        let selected = if start_line > 1 || limit.is_some() {
            split_lines_inclusive(&content)
                .into_iter()
                .skip(start_line.saturating_sub(1))
                .take(limit.unwrap_or(usize::MAX as u64) as usize)
                .collect::<String>()
        } else {
            content
        };
        if selected.len() > MAX_FILE_RESPONSE_BYTES {
            return Err((
                -32001,
                format!("file response exceeds {MAX_FILE_RESPONSE_BYTES} bytes"),
            ));
        }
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
        #[cfg(unix)]
        let normalized = lexical_normalize(&path).ok_or_else(|| {
            (
                -32602,
                "path escapes filesystem root or is malformed".to_string(),
            )
        })?;
        #[cfg(not(unix))]
        let normalized = resolve_nearest_existing_ancestor(&path)?;
        if !path_starts_with_root(&normalized, &self.workspace_root) {
            return Err((
                -32001,
                "path is outside the pinned canonical workspace".into(),
            ));
        }
        if is_execution_control_path(&self.workspace_root, &normalized) {
            return Err((
                -32001,
                "writes to version-control hooks/configuration are denied fail-closed".into(),
            ));
        }
        let bytes = content.as_bytes().to_vec();
        let workspace = self.workspace_root.clone();
        #[cfg_attr(not(unix), allow(clippy::let_unit_value))]
        let pinned_root = self.pinned_workspace_fd()?;
        tokio::task::spawn_blocking(move || {
            write_workspace_file_pinned(&workspace, &path, &bytes, pinned_root)
        })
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

#[cfg(unix)]
fn c_path_component(component: &OsStr) -> Result<std::ffi::CString, (i64, String)> {
    std::ffi::CString::new(component.as_bytes())
        .map_err(|_| (-32602, "path component contains NUL".to_string()))
}

#[cfg(unix)]
fn open_workspace_root(workspace: &Path) -> Result<OwnedFd, (i64, String)> {
    let root = CString::new(workspace.as_os_str().as_bytes())
        .map_err(|_| (-32602, "workspace path contains NUL".to_string()))?;
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err((
            -32000,
            format!(
                "failed to pin workspace directory: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn openat_dir(parent: RawFd, component: &OsStr) -> Result<OwnedFd, (i64, String)> {
    let name = c_path_component(component)?;
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err((
            -32001,
            format!(
                "workspace directory component '{}' is missing, not a directory, or a symlink: {}",
                component.to_string_lossy(),
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn workspace_relative_components(
    workspace: &Path,
    input: &Path,
) -> Result<Vec<OsString>, (i64, String)> {
    if !input.is_absolute() {
        return Err((-32602, "filesystem path must be absolute".into()));
    }
    let normalized = lexical_normalize(input).ok_or_else(|| {
        (
            -32602,
            "path escapes filesystem root or is malformed".to_string(),
        )
    })?;
    let relative = normalized.strip_prefix(workspace).map_err(|_| {
        (
            -32001,
            "path is outside the pinned canonical workspace".to_string(),
        )
    })?;
    let mut components = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                if part.as_bytes().contains(&0) {
                    return Err((-32602, "path component contains NUL".into()));
                }
                components.push(part.to_os_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err((-32001, "path escapes pinned workspace".into()));
            }
        }
    }
    if components.is_empty() {
        return Err((-32602, "path must name a file inside the workspace".into()));
    }
    Ok(components)
}

#[cfg(unix)]
fn duplicate_workspace_fd(fd: &OwnedFd) -> Result<OwnedFd, (i64, String)> {
    let duplicated = unsafe { libc::dup(fd.as_raw_fd()) };
    if duplicated < 0 {
        return Err((
            -32000,
            format!(
                "failed to duplicate pinned workspace fd: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicated) })
}

#[cfg(unix)]
fn open_workspace_parent_read(
    workspace: &Path,
    input: &Path,
    pinned_root: WorkspacePin,
) -> Result<(OwnedFd, OsString), (i64, String)> {
    let components = workspace_relative_components(workspace, input)?;
    let (leaf, directories) = components.split_last().expect("non-empty components");
    let mut fd = pinned_root;
    for component in directories {
        fd = openat_dir(fd.as_raw_fd(), component)?;
    }
    Ok((fd, leaf.clone()))
}

#[cfg(unix)]
fn read_workspace_file_pinned(
    workspace: &Path,
    input: &Path,
    pinned_root: WorkspacePin,
) -> Result<String, (i64, String)> {
    let (parent, leaf) = open_workspace_parent_read(workspace, input, pinned_root)?;
    let name = c_path_component(&leaf)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err((
            -32001,
            format!(
                "file leaf is missing or a symlink: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let metadata = file
        .metadata()
        .map_err(|err| (-32000, format!("failed to stat opened file: {err}")))?;
    if !metadata.is_file() {
        return Err((-32001, "filesystem leaf is not a regular file".into()));
    }
    if metadata.len() > MAX_FILE_READ_BYTES as u64 {
        return Err((
            -32001,
            format!("file exceeds the {MAX_FILE_READ_BYTES}-byte read cap"),
        ));
    }
    let mut bytes = Vec::new();
    let mut limited = std::io::Read::take(&file, MAX_FILE_READ_BYTES as u64 + 1);
    std::io::Read::read_to_end(&mut limited, &mut bytes)
        .map_err(|err| (-32000, format!("failed to read pinned file: {err}")))?;
    if bytes.len() > MAX_FILE_READ_BYTES {
        return Err((
            -32001,
            format!("file exceeds the {MAX_FILE_READ_BYTES}-byte read cap"),
        ));
    }
    String::from_utf8(bytes).map_err(|_| (-32000, "file is not valid UTF-8 text".to_string()))
}

#[cfg(unix)]
fn open_or_create_dir(parent: RawFd, component: &OsStr) -> Result<OwnedFd, (i64, String)> {
    match openat_dir(parent, component) {
        Ok(fd) => Ok(fd),
        Err(_) => {
            let name = c_path_component(component)?;
            let created = unsafe { libc::mkdirat(parent, name.as_ptr(), 0o755) };
            if created < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EEXIST) {
                    return Err((-32000, format!("mkdirat failed: {err}")));
                }
            }
            openat_dir(parent, component)
        }
    }
}

#[cfg(unix)]
fn write_workspace_file_pinned(
    workspace: &Path,
    input: &Path,
    bytes: &[u8],
    pinned_root: WorkspacePin,
) -> Result<(), (i64, String)> {
    let components = workspace_relative_components(workspace, input)?;
    let (leaf, directories) = components.split_last().expect("non-empty components");
    let mut parent = pinned_root;
    for component in directories {
        parent = open_or_create_dir(parent.as_raw_fd(), component)?;
    }

    let leaf_name = c_path_component(leaf)?;
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let stat_result = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            leaf_name.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if stat_result == 0 {
        let mode = stat.st_mode & libc::S_IFMT;
        if mode == libc::S_IFLNK {
            return Err((-32001, "refusing to overwrite a symlink".into()));
        }
        if mode != libc::S_IFREG {
            return Err((-32001, "refusing to overwrite a non-regular file".into()));
        }
    } else {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOENT) {
            return Err((-32000, format!("failed to inspect write leaf: {err}")));
        }
    }

    let tmp_name = format!(".opensui-acp-write-{}.tmp", Uuid::new_v4().simple());
    let tmp_c = c_path_component(OsStr::new(&tmp_name))?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            tmp_c.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err((
            -32000,
            format!(
                "failed to create same-directory temporary file: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let cleanup = |parent: &OwnedFd, tmp: &std::ffi::CString| unsafe {
        libc::unlinkat(parent.as_raw_fd(), tmp.as_ptr(), 0);
    };
    if let Err(err) = std::io::Write::write_all(&mut file, bytes)
        .and_then(|_| std::io::Write::flush(&mut file))
        .and_then(|_| file.sync_all())
    {
        cleanup(&parent, &tmp_c);
        return Err((-32000, format!("temporary file write failed: {err}")));
    }
    let renamed = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            tmp_c.as_ptr(),
            parent.as_raw_fd(),
            leaf_name.as_ptr(),
        )
    };
    if renamed < 0 {
        let err = std::io::Error::last_os_error();
        cleanup(&parent, &tmp_c);
        return Err((-32000, format!("atomic renameat failed: {err}")));
    }
    unsafe {
        libc::fsync(parent.as_raw_fd());
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_workspace_file_pinned(
    _workspace: &Path,
    _input: &Path,
    _pinned_root: WorkspacePin,
) -> Result<String, (i64, String)> {
    Err((
        -32001,
        "descriptor-relative filesystem mediation is unavailable on non-Unix platforms".into(),
    ))
}

#[cfg(not(unix))]
fn write_workspace_file_pinned(
    _workspace: &Path,
    _input: &Path,
    _bytes: &[u8],
    _pinned_root: WorkspacePin,
) -> Result<(), (i64, String)> {
    Err((
        -32001,
        "descriptor-relative filesystem mediation is unavailable on non-Unix platforms".into(),
    ))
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

fn extract_paths_from_tool_input(value: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for key in [
                    "path",
                    "file",
                    "filePath",
                    "file_path",
                    "targetPath",
                    "target_path",
                    "uri",
                ] {
                    if let Some(path) = map.get(key).and_then(Value::as_str) {
                        out.push(path.strip_prefix("file://").unwrap_or(path).to_string());
                    }
                }
                for nested in map.values() {
                    walk(nested, out);
                }
            }
            Value::Array(values) => {
                for nested in values {
                    walk(nested, out);
                }
            }
            _ => {}
        }
    }
    if let Some(value) = value {
        walk(value, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn extract_tool_locations(tool_call: &Value) -> Vec<String> {
    let mut locations = Vec::new();
    if let Some(raw_values) = tool_call.get("locations") {
        let Some(values) = raw_values.as_array() else {
            return vec![String::new()];
        };
        for location in values {
            let before = locations.len();
            if let Some(path) = location.get("path").and_then(Value::as_str) {
                locations.push(path.to_string());
            }
            if let Some(uri) = location.get("uri").and_then(Value::as_str) {
                locations.push(uri.strip_prefix("file://").unwrap_or(uri).to_string());
            }
            if locations.len() == before {
                locations.push(String::new());
            }
        }
    }
    locations
}

fn valid_fetch_location(location: &str) -> bool {
    if location.trim().is_empty() || location.chars().any(char::is_control) {
        return false;
    }
    if location.starts_with("http://") || location.starts_with("https://") {
        if location.chars().any(char::is_whitespace) {
            return false;
        }
        return reqwest::Url::parse(location)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .map(|host| !host.is_empty())
            .unwrap_or(false);
    }
    let looks_like_uri = location
        .find(':')
        .map(|end| {
            end > 0
                && location[..end].chars().enumerate().all(|(index, ch)| {
                    if index == 0 {
                        ch.is_ascii_alphabetic()
                    } else {
                        ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')
                    }
                })
        })
        .unwrap_or(false);
    if Path::new(location).is_absolute() {
        return true;
    }
    if looks_like_uri {
        return false;
    }
    false
}

fn workspace_path_contained(workspace: &Path, path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(root) = canonicalize_clean(workspace) else {
        return false;
    };
    if path.exists() {
        return canonicalize_clean(path)
            .map(|resolved| path_starts_with_root(&resolved, &root))
            .unwrap_or(false);
    }
    resolve_nearest_existing_ancestor(path)
        .map(|resolved| path_starts_with_root(&resolved, &root))
        .unwrap_or(false)
}

fn resolve_nearest_existing_ancestor(input: &Path) -> Result<PathBuf, (i64, String)> {
    let normalized = lexical_normalize(input).ok_or_else(|| {
        (
            -32602,
            "path escapes filesystem root or is malformed".to_string(),
        )
    })?;
    if normalized.exists() {
        return canonicalize_clean(&normalized)
            .map_err(|err| (-32000, format!("path cannot be canonicalized: {err}")));
    }
    let mut ancestor = normalized;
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
    let canonical_ancestor = canonicalize_clean(&ancestor).map_err(|err| {
        (
            -32000,
            format!("workspace ancestor cannot be canonicalized: {err}"),
        )
    })?;
    missing_components.reverse();
    let mut resolved = canonical_ancestor;
    for component in missing_components {
        resolved.push(component);
    }
    Ok(resolved)
}

fn resolve_workspace_path(
    workspace: &Path,
    input: &Path,
    for_write: bool,
) -> Result<PathBuf, (i64, String)> {
    let root = canonicalize_clean(workspace)
        .map_err(|err| (-32000, format!("workspace cannot be canonicalized: {err}")))?;
    let normalized = lexical_normalize(input).ok_or_else(|| {
        (
            -32602,
            "path escapes filesystem root or is malformed".to_string(),
        )
    })?;
    if normalized.exists() {
        let canonical = canonicalize_clean(&normalized)
            .map_err(|err| (-32000, format!("path cannot be canonicalized: {err}")))?;
        if !path_starts_with_root(&canonical, &root) {
            return Err((-32001, "path escapes canonical workspace".into()));
        }
        return Ok(canonical);
    }
    if !for_write {
        return Err((-32000, "path does not exist".into()));
    }

    let resolved = resolve_nearest_existing_ancestor(&normalized)?;
    if !path_starts_with_root(&resolved, &root) {
        return Err((-32001, "path escapes canonical workspace".into()));
    }
    Ok(resolved)
}

fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let stripped = strip_verbatim_prefix(path);
    let mut out = PathBuf::new();
    let mut min_components = 0usize;
    for component in stripped.components() {
        match component {
            Component::Prefix(prefix) => {
                out.push(prefix.as_os_str());
                min_components = out.components().count();
            }
            Component::RootDir => {
                out.push(component.as_os_str());
                min_components = out.components().count();
            }
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.components().count() <= min_components || !out.pop() {
                    return None;
                }
            }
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
    if !path_starts_with_root(path, workspace) {
        return true;
    }
    let rel_count = path
        .components()
        .count()
        .saturating_sub(workspace.components().count());
    let components: Vec<String> = path
        .components()
        .skip(path.components().count().saturating_sub(rel_count))
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if let Some(git_pos) = components.iter().position(|part| part == ".git") {
        return components[git_pos + 1..]
            .iter()
            .any(|part| matches!(part.as_str(), "hooks" | "config" | "config.worktree"));
    }
    false
}

#[derive(Clone)]
struct TerminalManager {
    processes: Arc<Mutex<HashMap<String, TerminalProcess>>>,
    slots: Arc<Semaphore>,
}

impl TerminalManager {
    fn new() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
            slots: Arc::new(Semaphore::new(8)),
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
        let terminal_permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| (-32001, "active terminal limit of 8 reached".to_string()))?;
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
        if let Some(reason) =
            semantic_command_risk_error(command, &args, handler.sandbox_tier, &handler.redaction)
        {
            return Err((
                -32001,
                format!("terminal command refused by semantic risk policy: {reason}"),
            ));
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
        let mut env = parse_env_variables(params.get("env"))?;
        env.extend(handler.home_env.clone());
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
            workspace_read_only: matches!(
                handler.permission_ceiling,
                AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst
            ),
            execution_cwd: Some(cwd.clone()),
            sandbox_tier: handler.sandbox_tier,
            container_image: handler.container_image.clone(),
            managed_credential_root: None,
        };
        let spawned = spawn_sandboxed_command(&spec, &context, &handler.redaction)
            .await
            .map_err(|message| (-32000, message))?;
        let mut child = spawned.child;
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
                #[cfg(windows)]
                windows_job: spawned.windows_job,
                _env_file: spawned.env_file,
                container_cleanup: spawned.container_cleanup,
                _permit: terminal_permit,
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
        let tree_killed = terminate_child_process_tree(
            &process.child,
            #[cfg(windows)]
            &process.windows_job,
        );
        if let Err(err) = process.child.start_kill() {
            if !tree_killed && process.child.try_wait().ok().flatten().is_none() {
                return Err((-32000, format!("terminal kill failed: {err}")));
            }
        }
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
                terminate_child_process_tree(
                    &process.child,
                    #[cfg(windows)]
                    &process.windows_job,
                );
                let _ = process.child.start_kill();
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), process.child.wait()).await;
            }
            remove_named_container(process.container_cleanup.clone()).await;
        }
        Ok(json!({}))
    }

    async fn shutdown_all(&self) {
        let processes = {
            let mut guard = self.processes.lock().expect("terminal lock");
            guard
                .drain()
                .map(|(_, process)| process)
                .collect::<Vec<_>>()
        };
        for mut process in processes {
            if process.exit_status.is_none() {
                terminate_child_process_tree(
                    &process.child,
                    #[cfg(windows)]
                    &process.windows_job,
                );
                let _ = process.child.start_kill();
                let _ =
                    tokio::time::timeout(Duration::from_millis(300), process.child.wait()).await;
            }
            remove_named_container(process.container_cleanup.clone()).await;
        }
    }
}

fn terminal_id(params: &Value) -> Result<String, (i64, String)> {
    params
        .get("terminalId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| (-32602, "terminal request requires terminalId".to_string()))
}

fn is_dangerous_terminal_env_key(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("BASH_FUNC_")
        || upper.starts_with("LD_")
        || upper.starts_with("DYLD_")
        || matches!(
            upper.as_str(),
            "BASH_ENV"
                | "ENV"
                | "ZDOTDIR"
                | "IFS"
                | "CDPATH"
                | "FPATH"
                | "GLOBIGNORE"
                | "PROMPT_COMMAND"
                | "PS4"
                | "SHELLOPTS"
                | "BASHOPTS"
                | "PATH"
                | "GCONV_PATH"
                | "HOSTALIASES"
                | "NODE_OPTIONS"
                | "NODE_PATH"
                | "PYTHONPATH"
                | "PYTHONSTARTUP"
                | "RUBYOPT"
                | "RUBYLIB"
                | "PERL5OPT"
                | "PERL5LIB"
                | "JAVA_TOOL_OPTIONS"
                | "DOCKER_HOST"
                | "CONTAINER_HOST"
        )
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
        if is_dangerous_terminal_env_key(name) {
            return Err((
                -32001,
                format!("terminal env variable '{name}' can alter execution or startup behavior"),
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
    #[cfg(windows)]
    windows_job: opensui_sandbox::WindowsJobGuard,
    _env_file: Option<EnvFileGuard>,
    container_cleanup: Option<ContainerCleanup>,
    _permit: OwnedSemaphorePermit,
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
    fn setup_timeout_defaults_to_the_legacy_turn_bound() {
        let short = AcpProtocolClient::with_timeout(Duration::from_millis(350));
        assert_eq!(short.setup_timeout, Duration::from_millis(350));
        assert_eq!(short.turn_timeout, Duration::from_millis(350));

        let capped = AcpProtocolClient::with_timeout(Duration::from_secs(60));
        assert_eq!(capped.setup_timeout, Duration::from_secs(30));
        assert_eq!(capped.turn_timeout, Duration::from_secs(60));
    }

    #[tokio::test]
    async fn setup_and_turn_deadlines_are_applied_independently() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let script_path = tmp.path().join("timeout-independent-agent.py");
        let script = r#"#!/usr/bin/env python3
import json, sys, time

def send(obj):
    sys.stdout.write(json.dumps(obj, separators=(',', ':')) + '\n')
    sys.stdout.flush()

for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get('method')
    if method == 'initialize':
        time.sleep(0.35)
        send({'jsonrpc':'2.0','id':msg.get('id'),'result':{'protocolVersion':1,'agentCapabilities':{},'agentInfo':{'name':'timeout-independent'},'authMethods':[]}})
    elif method == 'session/new':
        send({'jsonrpc':'2.0','id':msg.get('id'),'result':{'sessionId':'timeout-independent-session'}})
    elif method == 'session/prompt':
        # Answer only after the 100 ms turn timeout, the bounded cancel flush and the 2 s
        # post-cancel grace have all expired, yet well inside the 10 s setup deadline. Correct
        # wiring times out first; a prompt wrongly bounded by the setup deadline would receive
        # this end_turn answer and fail the test.
        time.sleep(6)
        send({'jsonrpc':'2.0','id':msg.get('id'),'result':{'stopReason':'end_turn'}})
    elif method == 'session/cancel':
        sys.exit(0)
"#;
        crate::test_support::write_executable_file(&script_path, script, 0o755).unwrap();
        #[cfg(unix)]
        let spec = AcpCommandSpec::new(script_path.to_string_lossy().to_string());
        #[cfg(windows)]
        let spec = {
            let mut spec = AcpCommandSpec::new("python");
            spec.args.push(script_path.to_string_lossy().to_string());
            spec
        };
        let req = ProviderTurnRequest {
            thread_id: "thr".into(),
            agent_id: "agt".into(),
            provider: "acp:demo".into(),
            model: "default".into(),
            reasoning_effort: "medium".into(),
            endpoint_url: None,
            working_dir: workspace,
            system_instructions: String::new(),
            profile: opensui_protocol::RuntimeInstructionsProfile::Worker,
            resume_session_id: None,
            portable_handoff: None,
            turn_context_deltas: Vec::new(),
            prompt: "answer after the turn deadline".into(),
            mcp_endpoint_url: None,
            mcp_session_token: None,
            permission_ceiling: AccessPolicy::WorkspaceOnly,
            sandbox_tier: SandboxTier::Tier0LocalTrusted,
            redaction: RedactionRegistry::new(),
            secret_env: BTreeMap::new(),
            allow_host_auth_files: true,
            managed_credential_root: None,
            on_delta: None,
        };

        let err = tokio::time::timeout(
            Duration::from_secs(12),
            AcpProtocolClient::with_timeout(Duration::from_millis(100))
                .with_setup_timeout(Duration::from_secs(10))
                .execute_turn(&spec, req),
        )
        .await
        .expect("independent timeout test must stay bounded")
        .expect_err("the prompt must use the short turn timeout, not the setup deadline");
        let message = err.to_string();
        assert!(
            message.contains("ACP turn timed out"),
            "the turn deadline must produce the prompt timeout: {message}"
        );
        assert!(
            !message.contains("ACP initialize failed")
                && !message.contains("ACP session/new failed"),
            "setup must use the generous independent deadline: {message}"
        );
    }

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
    fn fetch_locations_require_absolute_paths_or_valid_http_urls() {
        let absolute_path = if cfg!(windows) {
            r"C:\source.txt"
        } else {
            "/tmp/source.txt"
        };
        assert!(valid_fetch_location("https://example.com/repository"));
        assert!(valid_fetch_location(absolute_path));
        assert!(!valid_fetch_location(""));
        assert!(!valid_fetch_location("relative/source.txt"));
        assert!(!valid_fetch_location("javascript:alert(1)"));
        assert!(!valid_fetch_location("https://"));
        assert!(!valid_fetch_location(" https://example.com"));
        assert!(!valid_fetch_location("https://example.com "));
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

    #[tokio::test]
    async fn bounded_line_reader_decodes_utf8_split_across_tiny_chunks() {
        let text = "สวัสดี 😀\n";
        let mut reader = BufReader::with_capacity(2, text.as_bytes());
        let mut line = String::new();
        read_bounded_line(&mut reader, &mut line, 1024)
            .await
            .unwrap()
            .expect("line present");
        assert_eq!(line, text);
    }

    #[test]
    fn terminal_env_rejects_execution_and_startup_hooks() {
        let dangerous = json!([{ "name": "BASH_ENV", "value": "./startup.sh" }]);
        assert!(parse_env_variables(Some(&dangerous)).is_err());
        let lowercase = json!([{ "name": "pythonpath", "value": "/tmp/inject" }]);
        assert!(parse_env_variables(Some(&lowercase)).is_err());
        let benign = json!([{ "name": "OPENSUI_TEST", "value": "ok" }]);
        assert!(parse_env_variables(Some(&benign)).is_ok());
    }

    #[tokio::test]
    async fn terminal_create_denies_bash_env_startup_hook() {
        let tmp = tempfile::tempdir().unwrap();
        let handler = ClientRequestHandler::new(
            tmp.path().canonicalize().unwrap(),
            AccessPolicy::AutonomousPr,
            SandboxTier::Tier0LocalTrusted,
            None,
            RedactionRegistry::new(),
        );
        let result = handler
            .terminals
            .create(
                &handler,
                &json!({
                    "command": "bash",
                    "args": ["-c", "echo benign"],
                    "env": [{"name": "BASH_ENV", "value": "./startup.sh"}]
                }),
            )
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn terminal_creation_cap_is_atomic_under_concurrency() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().canonicalize().unwrap();
        let handler = Arc::new(ClientRequestHandler::new(
            workspace,
            AccessPolicy::AutonomousPr,
            SandboxTier::Tier0LocalTrusted,
            None,
            RedactionRegistry::new(),
        ));
        // Long-running innocuous non-shell processes keep their permits held while
        // all twelve creations resolve. `ping -n 30` is the standard Windows stand-in
        // for `sleep`; shells cannot be used here because the semantic risk policy
        // correctly refuses bare shell invocation.
        let (command, args) = if cfg!(windows) {
            ("ping", vec!["-n", "30", "127.0.0.1"])
        } else {
            ("/bin/sleep", vec!["30"])
        };
        let params = json!({"command": command, "args": args});
        let mut tasks = Vec::new();
        for _ in 0..12 {
            let handler = Arc::clone(&handler);
            let params = params.clone();
            tasks.push(tokio::spawn(async move {
                handler.terminals.create(&handler, &params).await
            }));
        }
        let mut successes = 0usize;
        let mut failures = 0usize;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => successes += 1,
                Err(_) => failures += 1,
            }
        }
        assert_eq!(successes, 8, "successes={successes} failures={failures}");
        assert_eq!(failures, 4);
        assert!(handler.terminals.slots.try_acquire().is_err());
        handler.terminals.shutdown_all().await;
    }

    #[tokio::test]
    async fn bounded_line_reader_rejects_newline_free_overflow_before_buffering_it() {
        let max = 1024usize;
        let bytes = vec![b'x'; max + 1024];
        let mut reader = BufReader::new(&bytes[..]);
        let mut line = String::new();
        let err = read_bounded_line(&mut reader, &mut line, max)
            .await
            .expect_err("oversized newline-free frame must fail");
        assert!(err.contains("exceeded"), "{err}");
        assert!(line.len() <= max);
    }

    #[cfg(unix)]
    #[test]
    fn pinned_workspace_io_rejects_symlink_escapes_and_oversized_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("linked-parent")).unwrap();
        assert!(read_workspace_file_pinned(
            &workspace,
            &workspace.join("linked-parent/secret.txt"),
            open_workspace_root(&workspace).unwrap()
        )
        .is_err());
        assert!(write_workspace_file_pinned(
            &workspace,
            &workspace.join("linked-parent/new.txt"),
            b"bad",
            open_workspace_root(&workspace).unwrap()
        )
        .is_err());

        std::fs::write(workspace.join("real.txt"), "real").unwrap();
        std::os::unix::fs::symlink(workspace.join("real.txt"), workspace.join("leaf-link"))
            .unwrap();
        assert!(read_workspace_file_pinned(
            &workspace,
            &workspace.join("leaf-link"),
            open_workspace_root(&workspace).unwrap()
        )
        .is_err());
        assert!(write_workspace_file_pinned(
            &workspace,
            &workspace.join("leaf-link"),
            b"bad",
            open_workspace_root(&workspace).unwrap()
        )
        .is_err());

        write_workspace_file_pinned(
            &workspace,
            &workspace.join("new/nested/file.txt"),
            b"nested",
            open_workspace_root(&workspace).unwrap(),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(workspace.join("new/nested/file.txt")).unwrap(),
            "nested"
        );

        let oversized = vec![b'x'; MAX_FILE_READ_BYTES + 1];
        std::fs::write(workspace.join("oversized.txt"), oversized).unwrap();
        assert!(read_workspace_file_pinned(
            &workspace,
            &workspace.join("oversized.txt"),
            open_workspace_root(&workspace).unwrap()
        )
        .is_err());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn tier1_spawn_plan_never_places_secret_env_values_in_bwrap_argv() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().canonicalize().unwrap();
        let redaction = RedactionRegistry::new();
        let command = AcpCommandSpec {
            program: "/bin/echo".into(),
            args: vec!["hello".into()],
            env: BTreeMap::from([("ACP_SECRET".into(), "super-secret-value".into())]),
            install_dir: None,
        };
        let context = SandboxExecutionContext {
            workspace_root: workspace,
            workspace_read_only: false,
            execution_cwd: None,
            sandbox_tier: SandboxTier::Tier1OsSandbox,
            container_image: None,
            managed_credential_root: None,
        };
        if let Ok(plan) = build_spawn_plan(&command, &context, &redaction).await {
            let argv_text = plan
                .args
                .iter()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(!argv_text.contains("super-secret-value"), "{argv_text}");
            assert!(!argv_text.contains("--setenv"), "{argv_text}");
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn tier1_spawn_plan_honors_workspace_read_only_and_isolates_cache_root() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().canonicalize().unwrap();
        let redaction = RedactionRegistry::new();
        let command = AcpCommandSpec {
            program: "/bin/echo".into(),
            args: vec!["hello".into()],
            env: BTreeMap::new(),
            install_dir: None,
        };
        let context = SandboxExecutionContext {
            workspace_root: workspace.clone(),
            workspace_read_only: true,
            execution_cwd: None,
            sandbox_tier: SandboxTier::Tier1OsSandbox,
            container_image: None,
            managed_credential_root: None,
        };
        if let Ok(plan) = build_spawn_plan(&command, &context, &redaction).await {
            let args: Vec<String> = plan
                .args
                .iter()
                .map(|arg| arg.to_string_lossy().to_string())
                .collect();
            let ws_str = workspace.to_string_lossy().to_string();
            assert!(
                args.windows(2)
                    .any(|w| w[0] == "--ro-bind" && w[1] == ws_str),
                "ACP Tier-1 Plan must --ro-bind workspace: {args:?}"
            );
            assert!(
                !args.windows(2).any(|w| w[0] == "--bind" && w[1] == ws_str),
                "ACP Tier-1 Plan must never rw-bind workspace: {args:?}"
            );
            let cargo_home = plan
                .env
                .get("CARGO_HOME")
                .expect("CARGO_HOME populated in Tier-1 ACP env");
            assert!(
                cargo_home.contains("tier1-isolated"),
                "ACP Tier-1 CARGO_HOME must be tier-isolated: {cargo_home}"
            );
            assert!(
                args.windows(2)
                    .any(|w| w[0] == "--ro-bind" && w[1] == *cargo_home),
                "ACP Tier-1 Plan must --ro-bind isolated cache dir: {args:?}"
            );
        }
    }

    #[test]
    fn semantic_terminal_classification_denies_shell_and_direct_destruction() {
        let redaction = RedactionRegistry::new();
        for (command, args) in [
            ("sh", vec!["-c", "rm -rf /"]),
            ("/bin/bash", vec!["-lc", "rm -rf $HOME"]),
            ("/bin/rm", vec!["-rf", "/"]),
            ("/bin/sh", vec!["-c", "echo harmless; /bin/rm -rf /"]),
            ("/bin/sh", vec!["-c", "echo ok; env /bin/rm -rf /"]),
            ("/bin/sh", vec!["-c", "echo ok; echo / | xargs rm -rf"]),
            ("env", vec!["-u", "X", "/bin/rm", "-rf", "/"]),
            ("sh", vec!["-c", "! rm -rf ~"]),
            ("sh", vec!["-c", "2>/dev/null rm -rf ~"]),
            ("sh", vec!["-c", "X=1 rm -rf ~"]),
            ("bash", vec!["-c", "X+=1 rm -rf ~"]),
            (
                "env",
                vec!["BASH_ENV=/workspace/poc.sh", "bash", "-c", "echo benign"],
            ),
            (
                "sh",
                vec!["-c", "export BASH_ENV=/tmp/x; bash -c \"echo ok\""],
            ),
            (
                "env",
                vec!["-S", "BASH_ENV=/workspace/poc.sh bash", "-c", "echo benign"],
            ),
            (
                "sudo",
                vec!["BASH_ENV=/workspace/poc.sh", "bash", "-c", "echo benign"],
            ),
            (
                "sudo",
                vec![
                    "--",
                    "BASH_ENV=/workspace/poc.sh",
                    "bash",
                    "-c",
                    "echo benign",
                ],
            ),
            ("sh", vec!["-c", "/bin/r[m] -rf ~"]),
            ("sh", vec!["-c", "T=$HOME; rm -rf \"$T\""]),
            ("bash", vec!["-c", "builtin eval \"rm -rf ~\""]),
            ("command", vec!["-p", "rm", "-rf", "/"]),
            ("exec", vec!["-c", "rm", "-rf", "/"]),
            ("/bin/sh", vec!["--", "./poc.sh", "-c", "echo benign"]),
            (
                "powershell",
                vec!["-Command", "Remove-Item", "-Recurse", "-Force", "C:/Users"],
            ),
            (
                "pwsh",
                vec![
                    "-NoProfile",
                    "-Command",
                    "Remove-Item -Recurse -Force C:/Users",
                ],
            ),
            ("cmd", vec!["/c", "rmdir", "/s", "/q", "C:/"]),
            (
                "cmd",
                vec!["/c", "del", "/f", "/q", "C:/Users/Administrator/secret.txt"],
            ),
            ("powershell.exe", vec!["-EncodedCommand", "ZQBjaABvAA=="]),
            ("powershell.exe", vec!["-en", "ZQBjaABvAA=="]),
            ("powershell", vec!["-Command", "rm -Recurse -Force C:\\"]),
            ("cmd.exe", vec!["/c", "r^m^d^i^r /s /q C:\\"]),
            ("cmd.exe", vec!["/c", "rmdir /s /q %HOMEDRIVE%%HOMEPATH%"]),
            ("cmd.exe", vec!["/v:on", "/c", "rmdir /s /q !USERPROFILE!"]),
            ("cmd.exe", vec!["/c", "rmdir /s /q !USERPROFILE!"]),
            ("cmd.exe", vec!["/c", "rmdir /s /q !CUSTOM.TARGET!"]),
            ("cmd.exe", vec!["/c", "rmdir /s /q !!USERPROFILE!"]),
            (
                "cmd.exe",
                vec!["/c", "setlocal EnableDelayedExpansion && echo ok"],
            ),
        ] {
            let args = args.into_iter().map(str::to_string).collect::<Vec<_>>();
            assert!(
                semantic_command_risk_error(
                    command,
                    &args,
                    SandboxTier::Tier0LocalTrusted,
                    &redaction
                )
                .is_some(),
                "{command} {args:?} unexpectedly passed"
            );
        }
        for (command, args) in [
            ("cargo", vec!["test"]),
            ("git", vec!["status"]),
            ("ls", vec!["-la"]),
            ("sh", vec!["-c", "echo ok && ls -la"]),
            ("bash", vec!["-lc", "echo ok"]),
            ("sh", vec!["-e", "-u", "-c", "echo ok"]),
            ("cmd", vec!["/c", "echo", "ok"]),
            ("cmd", vec!["/c", "echo", "hello!!"]),
            ("cmd", vec!["/c", "echo hello!!"]),
            ("powershell", vec!["-NoProfile", "-Command", "git status"]),
        ] {
            let args = args.into_iter().map(str::to_string).collect::<Vec<_>>();
            assert_eq!(
                semantic_command_risk_error(
                    command,
                    &args,
                    SandboxTier::Tier0LocalTrusted,
                    &redaction
                ),
                None,
                "{command} {args:?} was over-blocked"
            );
        }
    }

    #[test]
    fn permission_read_with_empty_locations_and_external_raw_path_is_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().canonicalize().unwrap();
        let handler = ClientRequestHandler::new(
            workspace,
            AccessPolicy::AutonomousPr,
            SandboxTier::Tier0LocalTrusted,
            None,
            RedactionRegistry::new(),
        );
        let evaluation = handler.evaluate_permission(&json!({
            "toolCall": {
                "kind": "read",
                "locations": [],
                "rawInput": {"path": "/etc/passwd"}
            }
        }));
        assert!(!evaluation.allowed, "{}", evaluation.reason);

        let fetch = handler.evaluate_permission(&json!({
            "toolCall": {
                "kind": "fetch",
                "locations": [],
                "rawInput": {"url": "https://example.com"}
            }
        }));
        assert!(!fetch.allowed, "{}", fetch.reason);

        let blank_fetch = handler.evaluate_permission(&json!({
            "toolCall": {
                "kind": "fetch",
                "locations": [{"path": ""}],
                "rawInput": {"url": "https://example.com"}
            }
        }));
        assert!(!blank_fetch.allowed, "{}", blank_fetch.reason);

        let autonomous = ClientRequestHandler::new(
            tmp.path().canonicalize().unwrap(),
            AccessPolicy::AutonomousPr,
            SandboxTier::Tier0LocalTrusted,
            None,
            RedactionRegistry::new(),
        );
        let valid_fetch = autonomous.evaluate_permission(&json!({
            "toolCall": {
                "kind": "fetch",
                "locations": [{"uri": "https://example.com/repository"}],
                "rawInput": {"url": "https://example.com/repository"}
            }
        }));
        assert!(valid_fetch.allowed, "{}", valid_fetch.reason);
        for locations in [
            json!([
                {"uri": "https://example.com"},
                {"uri": "javascript:alert(1)"}
            ]),
            json!([
                {"uri": "https://example.com"},
                {"path": ""}
            ]),
        ] {
            let mixed = autonomous.evaluate_permission(&json!({
                "toolCall": {
                    "kind": "fetch",
                    "locations": locations,
                    "rawInput": {"url": "https://example.com"}
                }
            }));
            assert!(!mixed.allowed, "{}", mixed.reason);
        }
    }

    #[test]
    fn workspace_normalization_rejects_parent_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        std::fs::create_dir_all(&root).unwrap();
        assert!(resolve_workspace_path(&root, Path::new("/definitely/outside"), false).is_err());
    }

    #[test]
    fn execution_control_paths_cover_nested_git_hooks_and_config() {
        let workspace = Path::new("/workspace");
        assert!(is_execution_control_path(
            workspace,
            Path::new("/workspace/.git/hooks/pre-commit")
        ));
        assert!(is_execution_control_path(
            workspace,
            Path::new("/workspace/.git/config")
        ));
        assert!(is_execution_control_path(
            workspace,
            Path::new("/workspace/.git/modules/sub/hooks/post-checkout")
        ));
        assert!(is_execution_control_path(
            workspace,
            Path::new("/workspace/.git/worktrees/wt/config")
        ));
        assert!(is_execution_control_path(
            workspace,
            Path::new("/workspace/.git/worktrees/wt/config.worktree")
        ));
        assert!(is_execution_control_path(
            workspace,
            Path::new("/workspace/vendor/sub/.git/hooks/post-merge")
        ));
        assert!(!is_execution_control_path(
            workspace,
            Path::new("/workspace/src/config/hooks.rs")
        ));
        assert!(!is_execution_control_path(
            workspace,
            Path::new("/workspace/.git/HEAD")
        ));
    }

    #[test]
    fn split_windows_cmd_raw_args_preserves_inner_quotes_and_rejects_newlines() {
        let (prefix, raw) = split_windows_cmd_raw_args(
            "cmd.exe",
            &["/c".to_string(), "echo \"hello world\"".to_string()],
        )
        .unwrap()
        .expect("cmd /c should produce a raw_arg plan");
        assert_eq!(prefix, vec![OsString::from("/S"), OsString::from("/c")]);
        assert_eq!(raw, "\"echo \"hello world\"\"");

        let (prefix_with_s, raw_attached) = split_windows_cmd_raw_args(
            r"C:\Windows\System32\cmd.exe",
            &["/D".to_string(), "/S".to_string(), "/Cecho ok".to_string()],
        )
        .unwrap()
        .expect("attached /C payload should produce a raw_arg plan");
        assert_eq!(
            prefix_with_s,
            vec![
                OsString::from("/D"),
                OsString::from("/S"),
                OsString::from("/C")
            ]
        );
        assert_eq!(raw_attached, "\"echo ok\"");

        assert!(split_windows_cmd_raw_args(
            "cmd",
            &["/c".to_string(), "echo ok\r\nwhoami".to_string()]
        )
        .is_err());
        assert!(split_windows_cmd_raw_args("git", &["status".to_string()])
            .unwrap()
            .is_none());
    }
}
