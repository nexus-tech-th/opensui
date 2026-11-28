use std::sync::Arc;

use opensui_protocol::{DelegateTaskRequest, InteractionMode, QueueMode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;

use crate::auth::{McpSessionRegistry, SessionClaims};
use crate::backend::ControlPlaneBackend;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("unauthorized MCP session token")]
    Unauthorized,
    #[error("tool '{tool}' is not permitted for this session profile")]
    ToolNotAllowed { tool: String },
    #[error("invalid params: {0}")]
    InvalidParams(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("schema validation failed: {0}")]
    SchemaValidation(String),
    #[error("internal control-plane error: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<serde_json::Value>,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<serde_json::Value>,
}

/// Built-in Control-Plane MCP Server (`opensui-mcp`) injected into every spawned CLI/ACP harness.
#[derive(Clone)]
pub struct McpServer {
    sessions: McpSessionRegistry,
    backend: Arc<dyn ControlPlaneBackend>,
}

impl McpServer {
    pub fn new(sessions: McpSessionRegistry, backend: Arc<dyn ControlPlaneBackend>) -> Self {
        Self { sessions, backend }
    }

    pub fn sessions(&self) -> &McpSessionRegistry {
        &self.sessions
    }

    pub async fn handle_rpc(&self, bearer_token: &str, req: JsonRpcRequest) -> JsonRpcResponse {
        // Compatibility wrapper for older in-process callers. Transport code must use
        // handle_rpc_optional so JSON-RPC notifications truly receive no response message.
        self.handle_rpc_optional(bearer_token, req.clone())
            .await
            .unwrap_or_else(|| JsonRpcResponse {
                jsonrpc: "2.0".into(),
                id: req.id.clone().unwrap_or(serde_json::Value::Null),
                result: Some(json!({})),
                error: None,
            })
    }

    pub async fn handle_rpc_optional(
        &self,
        bearer_token: &str,
        req: JsonRpcRequest,
    ) -> Option<JsonRpcResponse> {
        if req.id.is_none() && req.method.starts_with("notifications/") {
            return None;
        }
        let id = req.id.clone().unwrap_or(serde_json::Value::Null);
        let Some(claims) = self.sessions.resolve(bearer_token) else {
            return Some(err_resp(id, -32001, "Unauthorized MCP session token"));
        };

        match req.method.as_str() {
            "initialize" => Some(ok_resp(
                id,
                json!({
                    "protocolVersion": "2024-11-05",
                    "serverInfo": {
                        "name": "opensui-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": {
                        "tools": { "listChanged": false }
                    }
                }),
            )),
            "notifications/initialized" => Some(ok_resp(id, json!({}))),
            "tools/list" => {
                let tools: Vec<serde_json::Value> = catalog_definitions()
                    .into_iter()
                    .filter(|t| {
                        t.get("name")
                            .and_then(|n| n.as_str())
                            .map(|name| claims.pinned_tools.iter().any(|p| p == name))
                            .unwrap_or(false)
                    })
                    .collect();
                Some(ok_resp(id, json!({ "tools": tools })))
            }
            "tools/call" => {
                let name = match req.params.get("name").and_then(|v| v.as_str()) {
                    Some(n) => n,
                    None => return Some(err_resp(id, -32602, "Missing tool `name`")),
                };
                if !claims.pinned_tools.iter().any(|p| p == name) {
                    return Some(err_resp(
                        id,
                        -32003,
                        &format!("Tool '{name}' is not allowed for this session profile"),
                    ));
                }
                let args = req
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                match self.dispatch_tool(&claims, name, args).await {
                    Ok(value) => Some(ok_resp(
                        id,
                        json!({
                            "content": [{
                                "type": "text",
                                "text": serde_json::to_string_pretty(&value).unwrap_or_default()
                            }],
                            "structuredContent": value
                        }),
                    )),
                    Err(e) => Some(ok_resp(
                        id,
                        json!({
                            "content": [{
                                "type": "text",
                                "text": e.to_string(),
                            }],
                            "isError": true
                        }),
                    )),
                }
            }
            other => Some(err_resp(
                id,
                -32601,
                &format!("Unknown MCP method: {other}"),
            )),
        }
    }

    async fn dispatch_tool(
        &self,
        caller: &SessionClaims,
        name: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        if caller.interaction_mode == InteractionMode::Plan && plan_mode_denies_tool(name) {
            return Err(McpError::PermissionDenied(format!(
                "tool '{name}' mutates control-plane or execution state and is disabled in Plan mode"
            )));
        }
        match name {
            "orchestrator_capabilities" => self.backend.orchestrator_capabilities(caller).await,
            "delegate_task" => {
                let req: DelegateTaskRequest = serde_json::from_value(args)
                    .map_err(|e| McpError::InvalidParams(e.to_string()))?;
                self.backend.delegate_task(caller, req).await
            }
            "task_status" => {
                let task_id = req_str(&args, "task_id")?;
                self.backend.task_status(caller, task_id).await
            }
            "task_cancel" => {
                let task_id = req_str(&args, "task_id")?;
                let reason = args.get("reason").and_then(|v| v.as_str());
                self.backend.task_cancel(caller, task_id, reason).await
            }
            "submit_output" => {
                let output = args
                    .get("output")
                    .cloned()
                    .ok_or_else(|| McpError::InvalidParams("missing `output`".into()))?;
                self.backend.submit_output(caller, output).await
            }
            "thread_read" => {
                let thread_id = req_str(&args, "thread_id")?;
                let after_seq = args.get("after_seq").and_then(|v| v.as_i64()).unwrap_or(0);
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(50)
                    .min(100);
                self.backend
                    .thread_read(caller, thread_id, after_seq, limit)
                    .await
            }
            "thread_send" => {
                let thread_id = req_str(&args, "thread_id")?;
                let message = req_str(&args, "message")?;
                let mode = args
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .map(QueueMode::from_db)
                    .unwrap_or(QueueMode::Queue);
                let fresh = args
                    .get("fresh_context")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.backend
                    .thread_send(caller, thread_id, message, mode, fresh)
                    .await
            }
            "thread_transfer" => {
                let action = req_str(&args, "action")?;
                let src = args.get("source_thread_id").and_then(|v| v.as_str());
                let dst = args.get("target_thread_id").and_then(|v| v.as_str());
                let title = args.get("title").and_then(|v| v.as_str());
                self.backend
                    .thread_transfer(caller, action, src, dst, title)
                    .await
            }
            "thread_organize" => self.backend.thread_organize(caller, args).await,
            "send_teammate_message" => self.backend.send_teammate_message(caller, args).await,
            "channel_post" => self.backend.channel_post(caller, args).await,
            "request_secret" => self.backend.request_secret(caller, args).await,
            "ask_user" => {
                let title = req_str(&args, "title")?;
                let summary = req_str(&args, "summary")?;
                let options: Vec<String> = args
                    .get("options")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                self.backend.ask_user(caller, title, summary, options).await
            }
            "routine_no_update" => {
                let note = args.get("note").and_then(|v| v.as_str());
                self.backend.routine_no_update(caller, note).await
            }
            "mission_status" => self.backend.mission_status(caller, args).await,
            "context_pack_get" => self.backend.context_pack_get(caller, args).await,
            "directive_search" => self.backend.directive_search(caller, args).await,
            "quota_status" => self.backend.quota_status(caller, args).await,
            "forge_pr_status" => self.backend.forge_pr_status(caller, args).await,
            "forge_read_pr_guide" => self.backend.forge_read_pr_guide(caller, args).await,
            "sandbox_capabilities" => self.backend.sandbox_capabilities(caller, args).await,
            "mission_dag" => self.backend.mission_dag(caller, args).await,
            "takeover_status" => self.backend.takeover_status(caller, args).await,
            "wiki_list" => self.backend.wiki_list(caller, args).await,
            "pull_request_watch" => self.backend.pull_request_watch(caller, args).await,
            "quota_probe" => self.backend.quota_probe(caller, args).await,
            other => Err(McpError::ToolNotAllowed {
                tool: other.to_string(),
            }),
        }
    }
}

/// Validates submitted JSON data against a required output JSON Schema.
pub fn validate_output_against_schema(
    schema: &serde_json::Value,
    instance: &serde_json::Value,
) -> Result<(), McpError> {
    let validator = jsonschema::validator_for(schema)
        .map_err(|e| McpError::SchemaValidation(format!("invalid schema: {e}")))?;
    if let Err(err) = validator.validate(instance) {
        return Err(McpError::SchemaValidation(err.to_string()));
    }
    Ok(())
}

fn req_str<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, McpError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| McpError::InvalidParams(format!("missing string field `{key}`")))
}

fn ok_resp(id: serde_json::Value, result: serde_json::Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

fn err_resp(id: serde_json::Value, code: i32, message: &str) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(json!({ "code": code, "message": message })),
    }
}

fn plan_mode_denies_tool(name: &str) -> bool {
    matches!(
        name,
        "delegate_task"
            | "task_cancel"
            | "submit_output"
            | "thread_send"
            | "thread_transfer"
            | "thread_organize"
            | "send_teammate_message"
            | "channel_post"
            | "pull_request_watch"
            | "quota_probe"
    )
}

fn catalog_definitions() -> Vec<serde_json::Value> {
    vec![
        json!({
            "name": "orchestrator_capabilities",
            "description": "List available providers, models, and orchestration capabilities.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "delegate_task",
            "description": "Delegate implementation to a child thread. The task brief must be self-contained, ownership-scoped, and contain no secrets. Async completion is reactive: end your turn after spawning; never poll in a loop.",
            "inputSchema": {
                "type": "object",
                "required": ["title", "task"],
                "properties": {
                    "client_request_id": { "type": "string" },
                    "title": { "type": "string" },
                    "task": { "type": "string" },
                    "role": { "type": "string" },
                    "target": { "type": "object" },
                    "requested_access_policy": { "type": "string" },
                    "base_ref": { "type": "string" },
                    "max_retries": { "type": "integer" },
                    "isolation": { "type": "string", "enum": ["shared", "worktree"] },
                    "target_paths": { "type": "array", "items": { "type": "string" } },
                    "verify_command": { "type": "string" },
                    "output_schema": { "type": "object" },
                    "mode": { "type": "string", "enum": ["async", "wait"] }
                }
            }
        }),
        json!({
            "name": "task_status",
            "description": "Read a delegated task's durable state, concise summary, and structured output when a wakeup, user question, or settlement decision requires inspection.",
            "inputSchema": { "type": "object", "required": ["task_id"], "properties": { "task_id": { "type": "string" } } }
        }),
        json!({
            "name": "task_cancel",
            "description": "Cancel a delegated task and cascade-cancel all its descendants.",
            "inputSchema": { "type": "object", "required": ["task_id"], "properties": { "task_id": { "type": "string" }, "reason": { "type": "string" } } }
        }),
        json!({
            "name": "submit_output",
            "description": "Submit schema-validated JSON output for a delegated task.",
            "inputSchema": { "type": "object", "required": ["output"], "properties": { "output": {} } }
        }),
        json!({
            "name": "thread_read",
            "description": "Read paginated messages from a thread.",
            "inputSchema": { "type": "object", "required": ["thread_id"], "properties": { "thread_id": { "type": "string" }, "after_seq": { "type": "integer" }, "limit": { "type": "integer" } } }
        }),
        json!({
            "name": "thread_send",
            "description": "Send a message to an existing thread (queue, steer, or restart).",
            "inputSchema": { "type": "object", "required": ["thread_id", "message"], "properties": { "thread_id": { "type": "string" }, "message": { "type": "string" }, "mode": { "type": "string" }, "fresh_context": { "type": "boolean" } } }
        }),
        json!({
            "name": "thread_transfer",
            "description": "Fork a side thread or merge_back distilled delta findings into a parent thread.",
            "inputSchema": { "type": "object", "required": ["action"], "properties": { "action": { "type": "string", "enum": ["fork", "merge_back"] }, "source_thread_id": { "type": "string" }, "target_thread_id": { "type": "string" }, "title": { "type": "string" } } }
        }),
        json!({
            "name": "thread_organize",
            "description": "Update durable organization metadata for a lineage-visible thread (pin, snooze, settle, archive, unread state, or interaction mode).",
            "inputSchema": { "type": "object", "required": ["action"], "properties": { "thread_id": { "type": "string" }, "action": { "type": "string" }, "snoozed_until": { "type": "string" }, "interaction_mode": { "type": "string", "enum": ["default", "plan"] } } }
        }),
        json!({
            "name": "send_teammate_message",
            "description": "Send a direct teammate message with causation lineage. Rust enforces the hard four-hop anti-loop ceiling and never permits self-loops.",
            "inputSchema": { "type": "object", "required": ["to_agent_id", "body"], "properties": { "to_agent_id": { "type": "string" }, "body": { "type": "string" }, "thread_id": { "type": "string" }, "reply_to_id": { "type": "string" }, "reply_required": { "type": "boolean" }, "causation_id": { "type": "string" }, "hop_count": { "type": "integer" } } }
        }),
        json!({
            "name": "channel_post",
            "description": "Post to a Sui channel as the calling member agent. @Agent mentions route to that member; otherwise the channel lead is notified.",
            "inputSchema": { "type": "object", "required": ["channel_id", "body"], "properties": { "channel_id": { "type": "string" }, "body": { "type": "string" }, "reply_to_id": { "type": "string" }, "reply_required": { "type": "boolean" }, "causation_id": { "type": "string" }, "hop_count": { "type": "integer" } } }
        }),
        json!({
            "name": "request_secret",
            "description": "Request a private secret through a masked human card. The response later references only an opaque vault secret_ref; never ask for plaintext in chat.",
            "inputSchema": { "type": "object", "required": ["label", "reason"], "properties": { "label": { "type": "string" }, "reason": { "type": "string" }, "thread_id": { "type": "string" }, "expires_in_seconds": { "type": "integer" } } }
        }),
        json!({
            "name": "ask_user",
            "description": "Surface a structured human-decision card only for genuine approvals, blockers, or decisions that cannot be safely inferred.",
            "inputSchema": { "type": "object", "required": ["title", "summary"], "properties": { "title": { "type": "string" }, "summary": { "type": "string" }, "options": { "type": "array", "items": { "type": "string" } } } }
        }),
        json!({
            "name": "routine_no_update",
            "description": "End an ephemeral routine run silently when nothing requires attention.",
            "inputSchema": { "type": "object", "properties": { "note": { "type": "string" } } }
        }),
        json!({
            "name": "mission_status",
            "description": "List or inspect mission progress only within the current thread lineage; mission state is durable control-plane truth, not prompt memory.",
            "inputSchema": { "type": "object", "properties": { "mission_id": { "type": "string" } } }
        }),
        json!({
            "name": "context_pack_get",
            "description": "Build and persist a token-budgeted repository context pack with citations.",
            "inputSchema": { "type": "object", "required": ["repo_path", "query"], "properties": { "repo_path": { "type": "string" }, "query": { "type": "string" }, "token_budget": { "type": "integer" } } }
        }),
        json!({
            "name": "directive_search",
            "description": "Retrieve scoped SKILL.md directives relevant to a repository, paths, and query.",
            "inputSchema": { "type": "object", "required": ["query"], "properties": { "query": { "type": "string" }, "repo_id": { "type": "string" }, "repo_path": { "type": "string" }, "target_paths": { "type": "array", "items": { "type": "string" } } } }
        }),
        json!({
            "name": "quota_status",
            "description": "Inspect provider quota windows, burn rate, 20% human reserve headroom, and the recommended route.",
            "inputSchema": { "type": "object", "properties": { "provider_id": { "type": "string" }, "task_kind": { "type": "string" } } }
        }),
        json!({
            "name": "forge_pr_status",
            "description": "List tracked pull requests or inspect one pull request projection.",
            "inputSchema": { "type": "object", "properties": { "pr_id": { "type": "string" } } }
        }),
        json!({
            "name": "forge_read_pr_guide",
            "description": "Read the 60-second mobile review guide for a tracked pull request.",
            "inputSchema": { "type": "object", "required": ["pr_id"], "properties": { "pr_id": { "type": "string" } } }
        }),
        json!({
            "name": "sandbox_capabilities",
            "description": "Report honest Tier 0/1/2 sandbox availability probed on the host.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "mission_dag",
            "description": "Inspect the lineage-scoped mission DAG: items, dependencies, file ownership pairs, verification state, and stuck signals.",
            "inputSchema": { "type": "object", "required": ["mission_id"], "properties": { "mission_id": { "type": "string" } } }
        }),
        json!({
            "name": "takeover_status",
            "description": "Inspect lineage-scoped human takeover leases so work is not resumed or duplicated while a person is editing.",
            "inputSchema": { "type": "object", "properties": { "thread_id": { "type": "string" }, "takeover_id": { "type": "string" } } }
        }),
        json!({
            "name": "wiki_list",
            "description": "List generated living-wiki pages only for the indexed repository or lineage visible to this session.",
            "inputSchema": { "type": "object", "required": ["repo_path"], "properties": { "repo_path": { "type": "string" } } }
        }),
        json!({
            "name": "pull_request_watch",
            "description": "Orchestrator-only read access to durable PR watch projections and CI/review transitions. Delegated workers never receive PR-watch or monitoring instructions.",
            "inputSchema": { "type": "object", "properties": { "pr_id": { "type": "string" }, "watch_id": { "type": "string" } } }
        }),
        json!({
            "name": "quota_probe",
            "description": "Trigger immediate provider quota telemetry collection and return per-account outcomes.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ]
}
