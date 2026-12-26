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
            "environment_links" => self.backend.environment_links(caller).await,
            "mission_dag" => self.backend.mission_dag(caller, args).await,
            "takeover_status" => self.backend.takeover_status(caller, args).await,
            "wiki_list" => self.backend.wiki_list(caller, args).await,
            "wiki_read" => {
                let repo_path = opt_str(&args, "repo_path")?;
                let page_key = opt_str(&args, "page_key")?;
                let page_id = opt_str(&args, "page_id")?;
                let special = opt_str(&args, "special")?;
                if let Some(kind) = special {
                    if !matches!(kind, "index" | "log") {
                        return Err(McpError::InvalidParams(
                            "`special` must be 'index' or 'log'".into(),
                        ));
                    }
                }
                if page_key.is_none() && page_id.is_none() && special.is_none() {
                    return Err(McpError::InvalidParams(
                        "provide one of `page_key`, `page_id`, or `special`".into(),
                    ));
                }
                let normalized = json!({
                    "repo_path": repo_path,
                    "page_key": page_key,
                    "page_id": page_id,
                    "special": special,
                });
                self.backend.wiki_read(caller, normalized).await
            }
            "wiki_search" => {
                let query = req_str(&args, "query")?;
                let repo_path = opt_str(&args, "repo_path")?;
                let category = opt_str(&args, "category")?;
                let layer = opt_str(&args, "layer")?;
                let limit = clamped_i64_arg(&args, "limit", 20, 1, 100)?;
                let normalized = json!({
                    "repo_path": repo_path,
                    "query": query,
                    "category": category,
                    "layer": layer,
                    "limit": limit,
                });
                self.backend.wiki_search(caller, normalized).await
            }
            "wiki_upsert" => {
                let repo_path = opt_str(&args, "repo_path")?;
                let page_key = req_str(&args, "page_key")?;
                let title = req_str(&args, "title")?;
                let category = req_str(&args, "category")?;
                let purpose = req_str(&args, "purpose")?;
                let body_md = req_str(&args, "body_md")?;
                let diagram_mermaid = opt_str(&args, "diagram_mermaid")?;
                let tags: Vec<String> = match args.get("tags") {
                    None | Some(serde_json::Value::Null) => Vec::new(),
                    Some(value) => serde_json::from_value(value.clone()).map_err(|_| {
                        McpError::InvalidParams("`tags` must be an array of strings".into())
                    })?,
                };
                let sources = match args.get("sources") {
                    None | Some(serde_json::Value::Null) => json!([]),
                    Some(value) if value.is_array() => value.clone(),
                    Some(_) => {
                        return Err(McpError::InvalidParams("`sources` must be an array".into()));
                    }
                };
                let normalized = json!({
                    "repo_path": repo_path,
                    "page_key": page_key,
                    "title": title,
                    "category": category,
                    "purpose": purpose,
                    "body_md": body_md,
                    "tags": tags,
                    "sources": sources,
                    "diagram_mermaid": diagram_mermaid,
                });
                self.backend.wiki_upsert(caller, normalized).await
            }
            "wiki_lint" => {
                let normalized = json!({ "repo_path": opt_str(&args, "repo_path")? });
                self.backend.wiki_lint(caller, normalized).await
            }
            "rsi_goal_status" => {
                let goal_id = req_str(&args, "goal_id")?;
                self.backend
                    .rsi_goal_status(caller, json!({ "goal_id": goal_id }))
                    .await
            }
            "rsi_archive_list" => {
                let goal_id = req_str(&args, "goal_id")?;
                self.backend
                    .rsi_archive_list(caller, json!({ "goal_id": goal_id }))
                    .await
            }
            "rsi_register_candidate" => {
                let goal_id = req_str(&args, "goal_id")?;
                let _hypothesis = req_str(&args, "hypothesis")?;
                if let Some(obj) = args.as_object() {
                    for forbidden in [
                        "metric_score",
                        "invariants_passed",
                        "tcb_intact",
                        "tcb_violation_detail",
                        "verifier_evidence",
                        "status",
                    ] {
                        if obj.contains_key(forbidden) {
                            return Err(McpError::InvalidParams(format!(
                                "field `{forbidden}` is control-plane-owned and forbidden in rsi_register_candidate"
                            )));
                        }
                    }
                }
                let _ = goal_id;
                self.backend.rsi_register_candidate(caller, args).await
            }
            "rsi_evaluate_candidate" => {
                let _goal_id = req_str(&args, "goal_id")?;
                let _candidate_id = req_str(&args, "candidate_id")?;
                self.backend.rsi_evaluate_candidate(caller, args).await
            }
            "pull_request_watch" => self.backend.pull_request_watch(caller, args).await,
            "quota_probe" => self.backend.quota_probe(caller, args).await,
            "project_list" => self.backend.project_list(caller).await,
            "project_request_confirmation" => {
                let task_summary = req_str(&args, "task_summary")?;
                let reason = req_str(&args, "reason")?;
                let candidate_project_ids: Vec<String> = match args.get("candidate_project_ids") {
                    None | Some(serde_json::Value::Null) => Vec::new(),
                    Some(value) => serde_json::from_value(value.clone()).map_err(|_| {
                        McpError::InvalidParams(
                            "`candidate_project_ids` must be an array of strings".into(),
                        )
                    })?,
                };
                let normalized = json!({
                    "project_id": opt_str(&args, "project_id")?,
                    "candidate_project_ids": candidate_project_ids,
                    "task_summary": task_summary,
                    "reason": reason,
                    "group_id": opt_str(&args, "group_id")?,
                });
                self.backend
                    .project_request_confirmation(caller, normalized)
                    .await
            }
            "channel_history_recent" => {
                let group_id = req_str(&args, "group_id")?;
                let limit = clamped_i64_arg(&args, "limit", 50, 1, 100)?;
                let before_message_id = opt_str(&args, "before_message_id")?;
                self.backend
                    .channel_history_recent(caller, group_id, limit, before_message_id)
                    .await
            }
            "channel_history_search" => {
                let group_id = req_str(&args, "group_id")?;
                let query = req_str(&args, "query")?;
                let sender = opt_str(&args, "sender")?;
                let limit = clamped_i64_arg(&args, "limit", 50, 1, 100)?;
                self.backend
                    .channel_history_search(caller, group_id, query, sender, limit)
                    .await
            }
            "channel_history_around" => {
                let group_id = req_str(&args, "group_id")?;
                let message_id = req_str(&args, "message_id")?;
                let before = clamped_i64_arg(&args, "before", 10, 0, 50)?;
                let after = clamped_i64_arg(&args, "after", 10, 0, 50)?;
                self.backend
                    .channel_history_around(caller, group_id, message_id, before, after)
                    .await
            }
            "app_list" => {
                let applications = self.backend.list_applications_for_session(caller).await?;
                Ok(json!({ "applications": applications }))
            }
            "app_call_tool" => {
                let application_id = req_str(&args, "application_id")?;
                let tool_name = req_str(&args, "tool_name")?;
                let arguments = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
                if !arguments.is_object() {
                    return Err(McpError::InvalidParams(
                        "`arguments` must be an object".into(),
                    ));
                }
                self.backend
                    .call_application_tool_for_session(caller, application_id, tool_name, arguments)
                    .await
            }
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

fn opt_str<'a>(args: &'a serde_json::Value, key: &str) -> Result<Option<&'a str>, McpError> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| McpError::InvalidParams(format!("`{key}` must be a string"))),
    }
}

fn clamped_i64_arg(
    args: &serde_json::Value,
    key: &str,
    default: i64,
    min: i64,
    max: i64,
) -> Result<i64, McpError> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(default.clamp(min, max)),
        Some(value) => value
            .as_i64()
            .map(|number| number.clamp(min, max))
            .ok_or_else(|| McpError::InvalidParams(format!("`{key}` must be an integer"))),
    }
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
            | "project_request_confirmation"
            | "request_secret"
            | "wiki_upsert"
            | "rsi_register_candidate"
            | "rsi_evaluate_candidate"
            | "pull_request_watch"
            | "quota_probe"
            | "app_call_tool"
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
                    "mode": { "type": "string", "enum": ["async", "wait"] },
                    "target_environment_id": { "type": "string", "description": "Optional linked remote environment ID to execute the task on (non-chaining)." },
                    "remote_repo_path": { "type": "string", "description": "Optional absolute repository path on the target remote environment." }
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
            "inputSchema": { "type": "object", "required": ["to_agent_id", "body"], "properties": { "to_agent_id": { "type": "string" }, "body": { "type": "string" }, "thread_id": { "type": "string" }, "reply_to_id": { "type": "string" }, "reply_required": { "type": "boolean" }, "causation_id": { "type": "string" } } }
        }),
        json!({
            "name": "channel_post",
            "description": "Post to a Sui channel as the calling member agent. @Agent mentions route to that member; otherwise the channel lead is notified.",
            "inputSchema": { "type": "object", "required": ["channel_id", "body"], "properties": { "channel_id": { "type": "string" }, "body": { "type": "string" }, "reply_to_id": { "type": "string" }, "reply_required": { "type": "boolean" }, "causation_id": { "type": "string" } } }
        }),
        json!({
            "name": "project_list",
            "description": "List active team projects visible to this control-plane session for deterministic project routing.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "project_request_confirmation",
            "description": "Create a durable project-selection confirmation request for an external channel when routing is absent or ambiguous. Owner/allowed-approver policy and single-winner resolution are enforced by the control plane.",
            "inputSchema": {
                "type": "object",
                "required": ["task_summary", "reason"],
                "properties": {
                    "project_id": { "type": "string" },
                    "candidate_project_ids": { "type": "array", "items": { "type": "string" } },
                    "task_summary": { "type": "string" },
                    "reason": { "type": "string" },
                    "group_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "channel_history_recent",
            "description": "Read the canonical deduplicated recent history of an authorized external chat group in chronological order.",
            "inputSchema": { "type": "object", "required": ["group_id"], "properties": { "group_id": { "type": "string" }, "limit": { "type": "integer" }, "before_message_id": { "type": "string" } } }
        }),
        json!({
            "name": "channel_history_search",
            "description": "Safely full-text search the canonical deduplicated history of an authorized external chat group, optionally filtered by sender.",
            "inputSchema": { "type": "object", "required": ["group_id", "query"], "properties": { "group_id": { "type": "string" }, "query": { "type": "string" }, "sender": { "type": "string" }, "limit": { "type": "integer" } } }
        }),
        json!({
            "name": "channel_history_around",
            "description": "Read an exact chronological context window around one canonical external chat message for reply-quote and evidence inspection.",
            "inputSchema": { "type": "object", "required": ["group_id", "message_id"], "properties": { "group_id": { "type": "string" }, "message_id": { "type": "string" }, "before": { "type": "integer" }, "after": { "type": "integer" } } }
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
            "name": "environment_links",
            "description": "List this machine's environment identity and active linked remote environments (zero secrets). Remote-originated threads are denied.",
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
            "name": "wiki_read",
            "description": "Read a workspace-contained wiki page (by page_key or page_id) or the special catalog/log file (index or log).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo_path": { "type": "string" },
                    "page_key": { "type": "string" },
                    "page_id": { "type": "string" },
                    "special": { "type": "string", "enum": ["index", "log"] }
                }
            }
        }),
        json!({
            "name": "wiki_search",
            "description": "Full-text search Layer 1 code-map and Layer 2 LLM-compiled wiki pages in the caller workspace.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "repo_path": { "type": "string" },
                    "query": { "type": "string" },
                    "category": { "type": "string", "enum": ["architecture", "concepts", "entities", "experiments", "custom"] },
                    "layer": { "type": "string", "enum": ["CODE_MAP", "LLM_COMPILED"] },
                    "limit": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "wiki_upsert",
            "description": "Create or update a redacted Git-backed LLM-compiled wiki page under .opensui/wiki/<category>/<page_key>.md. Disabled in Plan mode and Routine profiles.",
            "inputSchema": {
                "type": "object",
                "required": ["page_key", "title", "category", "purpose", "body_md"],
                "properties": {
                    "repo_path": { "type": "string" },
                    "page_key": { "type": "string" },
                    "title": { "type": "string" },
                    "category": { "type": "string", "enum": ["architecture", "concepts", "entities", "experiments", "custom"] },
                    "purpose": { "type": "string" },
                    "body_md": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "sources": { "type": "array" },
                    "diagram_mermaid": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "wiki_lint",
            "description": "Run zero-LLM wiki lint and stale detection (broken wikilinks, orphans, stale pages, missing source files, duplicate candidates).",
            "inputSchema": {
                "type": "object",
                "properties": { "repo_path": { "type": "string" } }
            }
        }),
        json!({
            "name": "rsi_goal_status",
            "description": "Read-only status for a lineage-scoped Recursive Self-Improvement (RSI) goal, pinned evaluator contract, and best verified score.",
            "inputSchema": {
                "type": "object",
                "required": ["goal_id"],
                "properties": { "goal_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "rsi_archive_list",
            "description": "Read-only lineage archive, provider efficiency stats, meta-loop proposals, and next exploit/explore plan for an RSI goal.",
            "inputSchema": {
                "type": "object",
                "required": ["goal_id"],
                "properties": { "goal_id": { "type": "string" } }
            }
        }),
        json!({
            "name": "rsi_register_candidate",
            "description": "Orchestrator-only. Register a candidate hypothesis/branch for an RSI goal. Scores, invariants, and TCB integrity are NEVER accepted from the caller.",
            "inputSchema": {
                "type": "object",
                "required": ["goal_id", "hypothesis"],
                "properties": {
                    "goal_id": { "type": "string" },
                    "candidate_id": { "type": "string" },
                    "generation": { "type": "integer" },
                    "hypothesis": { "type": "string" },
                    "strategy": { "type": "string", "enum": ["EXPLOIT", "EXPLORE", "META_UPGRADE"] },
                    "parent_candidate_id": { "type": "string" },
                    "provider": { "type": "string" },
                    "model": { "type": "string" },
                    "delegated_task_id": { "type": "string" },
                    "worktree_branch": { "type": "string" },
                    "commit_sha": { "type": "string" },
                    "diff_checkpoint_ref": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "rsi_evaluate_candidate",
            "description": "Orchestrator-only. Verify frozen TCB/evaluator hashes, run hard invariants and pinned evaluator inside Rust control plane, commit verified score, and ingest lesson into LLM Wiki.",
            "inputSchema": {
                "type": "object",
                "required": ["goal_id", "candidate_id"],
                "properties": {
                    "goal_id": { "type": "string" },
                    "candidate_id": { "type": "string" },
                    "worktree_path": { "type": "string" },
                    "changed_files": { "type": "array", "items": { "type": "string" } },
                    "cost_usd": { "type": "number" }
                }
            }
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
        json!({
            "name": "app_list",
            "description": "List enabled installed MCP applications visible to the calling agent, with credential values omitted.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "app_call_tool",
            "description": "Call a tool on an installed MCP application visible to the calling agent. Credentials are injected by the control plane and never exposed to the caller.",
            "inputSchema": {
                "type": "object",
                "required": ["application_id", "tool_name"],
                "properties": {
                    "application_id": { "type": "string" },
                    "tool_name": { "type": "string" },
                    "arguments": { "type": "object" }
                }
            }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::McpSessionRegistry;
    use async_trait::async_trait;
    use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct StubBackend {
        calls: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    }

    impl StubBackend {
        fn record(
            &self,
            tool: &str,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.calls
                .lock()
                .expect("stub backend calls")
                .push((tool.to_string(), args.clone()));
            Ok(json!({ "tool": tool, "args": args }))
        }

        fn unsupported<T>() -> Result<T, McpError> {
            Err(McpError::Internal("stub backend method not used".into()))
        }

        fn call_count(&self) -> usize {
            self.calls.lock().expect("stub backend calls").len()
        }
    }

    #[async_trait]
    impl ControlPlaneBackend for StubBackend {
        async fn orchestrator_capabilities(
            &self,
            _caller: &SessionClaims,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn delegate_task(
            &self,
            _caller: &SessionClaims,
            _request: DelegateTaskRequest,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn task_status(
            &self,
            _caller: &SessionClaims,
            _task_id: &str,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn task_cancel(
            &self,
            _caller: &SessionClaims,
            _task_id: &str,
            _reason: Option<&str>,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn submit_output(
            &self,
            _caller: &SessionClaims,
            _output: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn thread_read(
            &self,
            _caller: &SessionClaims,
            _thread_id: &str,
            _after_seq: i64,
            _limit: i64,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn thread_send(
            &self,
            _caller: &SessionClaims,
            _thread_id: &str,
            _message: &str,
            _mode: QueueMode,
            _fresh_context: bool,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn thread_transfer(
            &self,
            _caller: &SessionClaims,
            _action: &str,
            _source_thread_id: Option<&str>,
            _target_thread_id: Option<&str>,
            _title: Option<&str>,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn thread_organize(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn send_teammate_message(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn channel_post(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn request_secret(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn ask_user(
            &self,
            _caller: &SessionClaims,
            _title: &str,
            _summary: &str,
            _options: Vec<String>,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn routine_no_update(
            &self,
            _caller: &SessionClaims,
            _note: Option<&str>,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn mission_status(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn context_pack_get(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn directive_search(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn quota_status(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn forge_pr_status(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn forge_read_pr_guide(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn sandbox_capabilities(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn mission_dag(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn takeover_status(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn wiki_list(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn wiki_read(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("wiki_read", args)
        }

        async fn wiki_search(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("wiki_search", args)
        }

        async fn wiki_upsert(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("wiki_upsert", args)
        }

        async fn wiki_lint(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("wiki_lint", args)
        }
        async fn rsi_goal_status(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("rsi_goal_status", args)
        }
        async fn rsi_archive_list(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("rsi_archive_list", args)
        }
        async fn rsi_register_candidate(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("rsi_register_candidate", args)
        }
        async fn rsi_evaluate_candidate(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("rsi_evaluate_candidate", args)
        }

        async fn pull_request_watch(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn quota_probe(
            &self,
            _caller: &SessionClaims,
            _args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            Self::unsupported()
        }

        async fn project_list(
            &self,
            _caller: &SessionClaims,
        ) -> Result<serde_json::Value, McpError> {
            self.record("project_list", json!({}))
        }

        async fn project_request_confirmation(
            &self,
            _caller: &SessionClaims,
            args: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record("project_request_confirmation", args)
        }

        async fn channel_history_recent(
            &self,
            _caller: &SessionClaims,
            group_id: &str,
            limit: i64,
            before_message_id: Option<&str>,
        ) -> Result<serde_json::Value, McpError> {
            self.record(
                "channel_history_recent",
                json!({
                    "group_id": group_id,
                    "limit": limit,
                    "before_message_id": before_message_id,
                }),
            )
        }

        async fn channel_history_search(
            &self,
            _caller: &SessionClaims,
            group_id: &str,
            query: &str,
            sender: Option<&str>,
            limit: i64,
        ) -> Result<serde_json::Value, McpError> {
            self.record(
                "channel_history_search",
                json!({
                    "group_id": group_id,
                    "query": query,
                    "sender": sender,
                    "limit": limit,
                }),
            )
        }

        async fn channel_history_around(
            &self,
            _caller: &SessionClaims,
            group_id: &str,
            message_id: &str,
            before: i64,
            after: i64,
        ) -> Result<serde_json::Value, McpError> {
            self.record(
                "channel_history_around",
                json!({
                    "group_id": group_id,
                    "message_id": message_id,
                    "before": before,
                    "after": after,
                }),
            )
        }

        async fn list_applications_for_session(
            &self,
            _claims: &SessionClaims,
        ) -> Result<Vec<serde_json::Value>, McpError> {
            self.calls
                .lock()
                .expect("stub backend calls")
                .push(("app_list".into(), json!({})));
            Ok(vec![json!({"id": "app_1", "name": "GitHub"})])
        }

        async fn call_application_tool_for_session(
            &self,
            _claims: &SessionClaims,
            application_id: &str,
            tool_name: &str,
            arguments: serde_json::Value,
        ) -> Result<serde_json::Value, McpError> {
            self.record(
                "app_call_tool",
                json!({
                    "application_id": application_id,
                    "tool_name": tool_name,
                    "arguments": arguments,
                }),
            )
        }
    }

    fn test_server() -> (McpServer, String, StubBackend) {
        let sessions = McpSessionRegistry::new();
        let backend = StubBackend::default();
        let token = sessions.issue_token(
            "thr_test",
            "agt_test",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
        );
        let server = McpServer::new(sessions, Arc::new(backend.clone()));
        (server, token, backend)
    }

    async fn call_tool(
        server: &McpServer,
        token: &str,
        name: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let response = server
            .handle_rpc(
                token,
                JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    id: Some(json!(1)),
                    method: "tools/call".into(),
                    params: json!({ "name": name, "arguments": arguments }),
                },
            )
            .await;
        response.result.expect("tool call result")
    }

    #[tokio::test]
    async fn tools_list_contains_all_project_and_channel_history_tools() {
        let (server, token, _backend) = test_server();
        let response = server
            .handle_rpc(
                &token,
                JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    id: Some(json!(1)),
                    method: "tools/list".into(),
                    params: json!({}),
                },
            )
            .await;
        let tools = response
            .result
            .and_then(|result| result.get("tools").cloned())
            .and_then(|tools| tools.as_array().cloned())
            .expect("tools list array");
        let names = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(|name| name.as_str()))
            .collect::<Vec<_>>();
        for expected in [
            "project_list",
            "project_request_confirmation",
            "channel_history_recent",
            "channel_history_search",
            "channel_history_around",
        ] {
            assert!(names.contains(&expected), "missing MCP tool {expected}");
        }

        let confirmation = tools
            .iter()
            .find(|tool| {
                tool.get("name").and_then(|name| name.as_str())
                    == Some("project_request_confirmation")
            })
            .expect("confirmation schema");
        let required = confirmation
            .pointer("/inputSchema/required")
            .and_then(|required| required.as_array())
            .expect("confirmation required array");
        assert!(required.iter().any(|value| value == "task_summary"));
        assert!(required.iter().any(|value| value == "reason"));
    }

    #[tokio::test]
    async fn project_and_channel_tools_validate_normalize_clamp_and_dispatch() {
        let (server, token, backend) = test_server();

        let project_list = call_tool(&server, &token, "project_list", json!({})).await;
        assert!(project_list.get("isError").is_none());
        assert_eq!(project_list["structuredContent"]["tool"], "project_list");

        let confirmation = call_tool(
            &server,
            &token,
            "project_request_confirmation",
            json!({
                "project_id": "prj_1",
                "candidate_project_ids": ["prj_1", "prj_2"],
                "task_summary": "Fix checkout regression",
                "reason": "ambiguous project mention",
                "group_id": "ecg_1"
            }),
        )
        .await;
        assert!(confirmation.get("isError").is_none());
        assert_eq!(
            confirmation["structuredContent"]["args"]["candidate_project_ids"],
            json!(["prj_1", "prj_2"])
        );
        assert_eq!(
            confirmation["structuredContent"]["args"]["task_summary"],
            "Fix checkout regression"
        );

        let recent = call_tool(
            &server,
            &token,
            "channel_history_recent",
            json!({ "group_id": "ecg_1", "limit": 10_000, "before_message_id": "ecm_9" }),
        )
        .await;
        assert_eq!(recent["structuredContent"]["args"]["limit"], 100);
        assert_eq!(
            recent["structuredContent"]["args"]["before_message_id"],
            "ecm_9"
        );

        let search = call_tool(
            &server,
            &token,
            "channel_history_search",
            json!({ "group_id": "ecg_1", "query": "foo\" OR (bar*", "sender": "Alice", "limit": -10 }),
        )
        .await;
        assert_eq!(search["structuredContent"]["args"]["limit"], 1);
        assert_eq!(
            search["structuredContent"]["args"]["query"],
            "foo\" OR (bar*"
        );

        let around = call_tool(
            &server,
            &token,
            "channel_history_around",
            json!({ "group_id": "ecg_1", "message_id": "ecm_4", "before": 999, "after": -3 }),
        )
        .await;
        assert_eq!(around["structuredContent"]["args"]["before"], 50);
        assert_eq!(around["structuredContent"]["args"]["after"], 0);
        assert_eq!(backend.call_count(), 5);
    }

    #[tokio::test]
    async fn project_and_channel_tools_reject_missing_or_mistyped_arguments_before_backend() {
        let (server, token, backend) = test_server();
        for (tool, arguments) in [
            (
                "project_request_confirmation",
                json!({ "task_summary": "missing reason" }),
            ),
            (
                "project_request_confirmation",
                json!({ "task_summary": "x", "reason": "y", "candidate_project_ids": "not-array" }),
            ),
            ("channel_history_recent", json!({ "limit": 20 })),
            (
                "channel_history_recent",
                json!({ "group_id": "ecg_1", "limit": "twenty" }),
            ),
            (
                "channel_history_recent",
                json!({ "group_id": "ecg_1", "before_message_id": 42 }),
            ),
            ("channel_history_search", json!({ "group_id": "ecg_1" })),
            ("channel_history_around", json!({ "group_id": "ecg_1" })),
        ] {
            let result = call_tool(&server, &token, tool, arguments).await;
            assert_eq!(
                result.get("isError"),
                Some(&json!(true)),
                "tool {tool} must reject invalid input"
            );
            assert!(result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("invalid params"));
        }
        assert_eq!(backend.call_count(), 0);
    }

    #[tokio::test]
    async fn plan_mode_denies_project_confirmation_but_allows_read_only_history_tools() {
        let sessions = McpSessionRegistry::new();
        let backend = StubBackend::default();
        let token = sessions.issue_token_with_mode(
            "thr_plan",
            "agt_plan",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            InteractionMode::Plan,
        );
        let server = McpServer::new(sessions, Arc::new(backend.clone()));

        let denied = call_tool(
            &server,
            &token,
            "project_request_confirmation",
            json!({ "task_summary": "x", "reason": "y" }),
        )
        .await;
        assert_eq!(denied.get("isError"), Some(&json!(true)));
        assert!(denied["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Plan mode"));
        assert_eq!(backend.call_count(), 0);

        let allowed = call_tool(
            &server,
            &token,
            "channel_history_recent",
            json!({ "group_id": "ecg_1" }),
        )
        .await;
        assert!(allowed.get("isError").is_none());
        assert_eq!(backend.call_count(), 1);
    }

    #[tokio::test]
    async fn application_tools_are_registered_and_dispatch_to_backend() {
        let (server, token, backend) = test_server();
        let response = server
            .handle_rpc(
                &token,
                JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    id: Some(json!(1)),
                    method: "tools/list".into(),
                    params: json!({}),
                },
            )
            .await;
        let tools = response.result.expect("tools result");
        let tools = tools["tools"].as_array().expect("tools array");
        for expected in ["app_list", "app_call_tool"] {
            assert!(
                tools
                    .iter()
                    .any(|tool| tool.get("name").and_then(serde_json::Value::as_str)
                        == Some(expected)),
                "missing {expected}"
            );
        }

        let listed = call_tool(&server, &token, "app_list", json!({})).await;
        assert!(listed.get("isError").is_none());
        assert_eq!(
            listed["structuredContent"]["applications"][0]["id"],
            json!("app_1")
        );

        let called = call_tool(
            &server,
            &token,
            "app_call_tool",
            json!({
                "application_id": "app_1",
                "tool_name": "search_issues",
                "arguments": {"query": "checkout"}
            }),
        )
        .await;
        assert!(called.get("isError").is_none());
        assert_eq!(
            called["structuredContent"]["args"]["application_id"],
            json!("app_1")
        );
        assert_eq!(
            called["structuredContent"]["args"]["arguments"]["query"],
            json!("checkout")
        );
        assert_eq!(backend.call_count(), 2);
    }

    #[tokio::test]
    async fn app_call_tool_rejects_non_object_arguments_and_is_denied_in_plan_mode() {
        let (server, token, backend) = test_server();
        let invalid = call_tool(
            &server,
            &token,
            "app_call_tool",
            json!({"application_id":"app_1","tool_name":"x","arguments":[]}),
        )
        .await;
        assert_eq!(invalid.get("isError"), Some(&json!(true)));
        assert_eq!(backend.call_count(), 0);

        let sessions = McpSessionRegistry::new();
        let backend = StubBackend::default();
        let plan_token = sessions.issue_token_with_mode(
            "thr_plan",
            "agt_plan",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            InteractionMode::Plan,
        );
        let plan_server = McpServer::new(sessions, Arc::new(backend.clone()));
        let denied = call_tool(
            &plan_server,
            &plan_token,
            "app_call_tool",
            json!({"application_id":"app_1","tool_name":"x","arguments":{}}),
        )
        .await;
        assert_eq!(denied.get("isError"), Some(&json!(true)));
        assert!(denied["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Plan mode"));
        assert_eq!(backend.call_count(), 0);
    }

    #[tokio::test]
    async fn wiki_tools_validate_dispatch_and_block_upsert_in_plan_mode() {
        let (server, token, backend) = test_server();
        let bad_read = call_tool(&server, &token, "wiki_read", json!({})).await;
        assert_eq!(bad_read.get("isError"), Some(&json!(true)));

        let bad_special = call_tool(
            &server,
            &token,
            "wiki_read",
            json!({"special": "../secret"}),
        )
        .await;
        assert_eq!(bad_special.get("isError"), Some(&json!(true)));

        let read_ok = call_tool(&server, &token, "wiki_read", json!({"special": "index"})).await;
        assert!(read_ok.get("isError").is_none());

        let search_ok = call_tool(
            &server,
            &token,
            "wiki_search",
            json!({"query": "sqlite", "limit": 999}),
        )
        .await;
        assert!(search_ok.get("isError").is_none());
        assert_eq!(search_ok["structuredContent"]["args"]["limit"], 100);

        let lint_ok = call_tool(&server, &token, "wiki_lint", json!({})).await;
        assert!(lint_ok.get("isError").is_none());
        assert_eq!(backend.call_count(), 3);

        let sessions = McpSessionRegistry::new();
        let plan_backend = StubBackend::default();
        let plan_token = sessions.issue_token_with_mode(
            "thr_plan",
            "agt_plan",
            RuntimeInstructionsProfile::Worker,
            AccessPolicy::WorkspaceOnly,
            InteractionMode::Plan,
        );
        let plan_server = McpServer::new(sessions, Arc::new(plan_backend.clone()));
        let denied = call_tool(
            &plan_server,
            &plan_token,
            "wiki_upsert",
            json!({
                "page_key": "note",
                "title": "Note",
                "category": "concepts",
                "purpose": "Purpose",
                "body_md": "Body"
            }),
        )
        .await;
        assert_eq!(denied.get("isError"), Some(&json!(true)));
        assert!(denied["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Plan mode"));
        assert_eq!(plan_backend.call_count(), 0);

        let allowed_read = call_tool(
            &plan_server,
            &plan_token,
            "wiki_read",
            json!({"special": "log"}),
        )
        .await;
        assert!(allowed_read.get("isError").is_none());
        assert_eq!(plan_backend.call_count(), 1);
    }

    #[tokio::test]
    async fn rsi_mcp_tools_block_plan_mode_and_forged_scores() {
        let sessions = McpSessionRegistry::new();
        let backend = StubBackend::default();
        let orch_token = sessions.issue_token(
            "thr_orch",
            "agt_orch",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
        );
        let plan_token = sessions.issue_token_with_mode(
            "thr_plan",
            "agt_orch",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            InteractionMode::Plan,
        );
        let server = McpServer::new(sessions, Arc::new(backend.clone()));

        let forged = call_tool(
            &server,
            &orch_token,
            "rsi_register_candidate",
            json!({
                "goal_id": "rsi_1",
                "hypothesis": "cheat",
                "metric_score": 999999.0
            }),
        )
        .await;
        assert_eq!(forged.get("isError"), Some(&json!(true)));
        assert_eq!(backend.call_count(), 0);

        let plan_reg = call_tool(
            &server,
            &plan_token,
            "rsi_register_candidate",
            json!({ "goal_id": "rsi_1", "hypothesis": "legit" }),
        )
        .await;
        assert_eq!(plan_reg.get("isError"), Some(&json!(true)));

        let plan_eval = call_tool(
            &server,
            &plan_token,
            "rsi_evaluate_candidate",
            json!({ "goal_id": "rsi_1", "candidate_id": "rsc_1" }),
        )
        .await;
        assert_eq!(plan_eval.get("isError"), Some(&json!(true)));
        assert_eq!(backend.call_count(), 0);

        let plan_read = call_tool(
            &server,
            &plan_token,
            "rsi_goal_status",
            json!({ "goal_id": "rsi_1" }),
        )
        .await;
        assert!(plan_read.get("isError").is_none());
        assert_eq!(backend.call_count(), 1);
    }
}
