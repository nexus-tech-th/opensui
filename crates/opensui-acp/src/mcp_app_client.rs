use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opensui_protocol::{ApplicationToolSummary, ApplicationTransport, InstalledApplication};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use uuid::Uuid;

use crate::acp_protocol::{kill_child_process_group, read_bounded_line};
use crate::providers::{
    pinned_endpoint_client, read_response_text_capped, validate_endpoint_destination,
};

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MCP_APP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_HTTP_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_STDIO_LINE_BYTES: usize = 256 * 1024;
const MAX_TOOL_ARGUMENT_BYTES: usize = 256 * 1024;
const MAX_DISCOVERED_TOOLS: usize = 256;
const MAX_STDERR_TAIL_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct McpProbeOutcome {
    pub tools: Vec<ApplicationToolSummary>,
    pub summary: String,
    pub server_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpToolCallOutcome {
    pub result: serde_json::Value,
    pub is_error: bool,
}

#[derive(Debug, Error)]
pub enum McpAppError {
    #[error("invalid application configuration: {0}")]
    InvalidConfig(String),
    #[error("MCP transport error: {0}")]
    Transport(String),
    #[error("MCP protocol error: {0}")]
    Protocol(String),
    #[error("MCP server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("MCP operation timed out: {0}")]
    Timeout(String),
}

fn invalid_config(message: impl Into<String>) -> McpAppError {
    McpAppError::InvalidConfig(message.into())
}

fn transport_error(redaction: &RedactionRegistry, message: impl AsRef<str>) -> McpAppError {
    McpAppError::Transport(redaction.redact_text(message.as_ref()))
}

fn protocol_error(redaction: &RedactionRegistry, message: impl AsRef<str>) -> McpAppError {
    McpAppError::Protocol(redaction.redact_text(message.as_ref()))
}

fn timeout_error(message: impl Into<String>) -> McpAppError {
    McpAppError::Timeout(message.into())
}

fn credential_redaction(credentials: &BTreeMap<String, String>) -> RedactionRegistry {
    let redaction = RedactionRegistry::new();
    for value in credentials.values() {
        redaction.register_secret(value);
    }
    redaction
}

pub async fn probe_mcp_application(
    app: &InstalledApplication,
    credentials: &BTreeMap<String, String>,
) -> Result<McpProbeOutcome, McpAppError> {
    probe_mcp_application_with_timeout(app, credentials, MCP_APP_TIMEOUT).await
}

pub async fn call_mcp_application_tool(
    app: &InstalledApplication,
    credentials: &BTreeMap<String, String>,
    tool_name: &str,
    arguments: serde_json::Value,
) -> Result<McpToolCallOutcome, McpAppError> {
    call_mcp_application_tool_with_timeout(app, credentials, tool_name, arguments, MCP_APP_TIMEOUT)
        .await
}

async fn probe_mcp_application_with_timeout(
    app: &InstalledApplication,
    credentials: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<McpProbeOutcome, McpAppError> {
    let redaction = credential_redaction(credentials);
    let injection = partition_credentials(app, credentials)?;
    match app.transport {
        ApplicationTransport::Http => {
            probe_http_application(app, injection, redaction, timeout).await
        }
        ApplicationTransport::Stdio => {
            probe_stdio_application(app, injection, redaction, timeout).await
        }
    }
}

async fn call_mcp_application_tool_with_timeout(
    app: &InstalledApplication,
    credentials: &BTreeMap<String, String>,
    tool_name: &str,
    arguments: serde_json::Value,
    timeout: Duration,
) -> Result<McpToolCallOutcome, McpAppError> {
    validate_tool_invocation(tool_name, &arguments)?;
    let redaction = credential_redaction(credentials);
    let injection = partition_credentials(app, credentials)?;
    match app.transport {
        ApplicationTransport::Http => {
            call_http_application_tool(app, injection, redaction, tool_name, arguments, timeout)
                .await
        }
        ApplicationTransport::Stdio => {
            call_stdio_application_tool(app, injection, redaction, tool_name, arguments, timeout)
                .await
        }
    }
}

struct CredentialInjection {
    headers: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
}

/// Split non-secret credential wiring metadata from secret values. The presence
/// of a key in `header_prefixes` is the durable target marker for HTTP headers;
/// all other keys are stdio environment variables. Unexpected keys are rejected
/// so a typo can never silently turn into an unauthenticated probe.
fn partition_credentials(
    app: &InstalledApplication,
    credentials: &BTreeMap<String, String>,
) -> Result<CredentialInjection, McpAppError> {
    let mut headers = BTreeMap::new();
    let mut env = BTreeMap::new();
    for (key, value) in credentials {
        if !app.credential_keys.iter().any(|expected| expected == key) {
            return Err(invalid_config(
                "credential key is not declared by the installed application",
            ));
        }
        if value.contains('\0') {
            return Err(invalid_config(
                "credential values must not contain NUL characters",
            ));
        }
        if app.header_prefixes.contains_key(key) {
            headers.insert(key.clone(), value.clone());
        } else {
            env.insert(key.clone(), value.clone());
        }
    }
    match app.transport {
        ApplicationTransport::Http if !env.is_empty() => Err(invalid_config(
            "HTTP application credentials must declare their target headers",
        )),
        ApplicationTransport::Stdio if !headers.is_empty() => Err(invalid_config(
            "stdio application credentials cannot target HTTP headers",
        )),
        _ => Ok(CredentialInjection { headers, env }),
    }
}

fn validate_header_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 128
        || name
            .chars()
            .any(|ch| ch.is_control() || ch == '\u{7f}' || ch.is_whitespace())
    {
        return Err("credential header name contains forbidden characters".into());
    }
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "upgrade"
    ) {
        return Err("credential header name is forbidden by transport policy".into());
    }
    reqwest::header::HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| "credential header name is not a valid HTTP token".to_string())?;
    Ok(())
}

fn build_http_headers(
    injection: &CredentialInjection,
    app: &InstalledApplication,
) -> Result<Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>, McpAppError> {
    let mut out = Vec::with_capacity(injection.headers.len());
    for (name, secret) in &injection.headers {
        validate_header_name(name).map_err(invalid_config)?;
        let prefix = app
            .header_prefixes
            .get(name)
            .map(String::as_str)
            .unwrap_or_default();
        if prefix.len() > 64 || prefix.chars().any(char::is_control) {
            return Err(invalid_config(
                "credential header prefix contains forbidden characters",
            ));
        }
        let combined = format!("{prefix}{secret}");
        if combined.len() > 16_384 {
            return Err(invalid_config(
                "credential header value exceeds the 16 KiB secret ceiling",
            ));
        }
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid_config("credential header name is not a valid HTTP token"))?;
        let header_value = reqwest::header::HeaderValue::from_str(&combined).map_err(|_| {
            invalid_config("credential value cannot be represented as a safe HTTP header")
        })?;
        out.push((header_name, header_value));
    }
    Ok(out)
}

fn validate_tool_invocation(tool_name: &str, arguments: &Value) -> Result<(), McpAppError> {
    if tool_name.is_empty() || tool_name.len() > 256 || tool_name.chars().any(char::is_control) {
        return Err(invalid_config(
            "tool name must be 1..=256 chars with no control characters",
        ));
    }
    let encoded = serde_json::to_string(arguments)
        .map_err(|_| invalid_config("tool arguments are not serializable"))?;
    if encoded.len() > MAX_TOOL_ARGUMENT_BYTES {
        return Err(invalid_config(format!(
            "tool arguments exceed the {MAX_TOOL_ARGUMENT_BYTES} byte cap"
        )));
    }
    Ok(())
}

fn initialize_params() -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
            "name": "opensui",
            "version": env!("CARGO_PKG_VERSION"),
        }
    })
}

#[derive(Debug, Clone, Copy)]
struct Deadline {
    end: Instant,
}

impl Deadline {
    fn new(timeout: Duration) -> Self {
        Self {
            end: Instant::now() + timeout,
        }
    }

    fn remaining(&self) -> Result<Duration, McpAppError> {
        self.end
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| timeout_error("the 15 second MCP operation deadline expired"))
    }
}

struct HttpMcpContext {
    client: reqwest::Client,
    url: String,
    credential_headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
    session_id: Option<String>,
    redaction: RedactionRegistry,
    deadline: Deadline,
}

async fn new_http_context(
    app: &InstalledApplication,
    injection: CredentialInjection,
    redaction: RedactionRegistry,
    timeout: Duration,
    deadline: Deadline,
) -> Result<HttpMcpContext, McpAppError> {
    let url = app
        .url
        .as_deref()
        .ok_or_else(|| invalid_config("HTTP application is missing its MCP endpoint URL"))?;
    let endpoint = tokio::time::timeout(deadline.remaining()?, validate_endpoint_destination(url))
        .await
        .map_err(|_| timeout_error("timed out while validating the MCP endpoint destination"))?
        .map_err(|message| transport_error(&redaction, message))?;
    let loopback_only = !endpoint.resolved_addrs.is_empty()
        && endpoint
            .resolved_addrs
            .iter()
            .all(|address| address.ip().is_loopback());
    if endpoint.normalized_url.starts_with("http://")
        && !injection.headers.is_empty()
        && !loopback_only
    {
        return Err(invalid_config(
            "credential-bearing remote MCP endpoints must use HTTPS; cleartext HTTP is allowed only on loopback",
        ));
    }
    let client = pinned_endpoint_client(&endpoint, timeout)
        .map_err(|message| transport_error(&redaction, message))?;
    let credential_headers = build_http_headers(&injection, app)?;
    Ok(HttpMcpContext {
        client,
        url: endpoint.normalized_url,
        credential_headers,
        session_id: None,
        redaction,
        deadline,
    })
}

async fn probe_http_application(
    app: &InstalledApplication,
    injection: CredentialInjection,
    redaction: RedactionRegistry,
    timeout: Duration,
) -> Result<McpProbeOutcome, McpAppError> {
    let deadline = Deadline::new(timeout);
    let mut context =
        new_http_context(app, injection, redaction.clone(), timeout, deadline).await?;
    let initialize = http_rpc(&mut context, Some(1), "initialize", initialize_params())
        .await?
        .ok_or_else(|| protocol_error(&redaction, "initialize did not return a response"))?;
    http_rpc(&mut context, None, "notifications/initialized", json!({})).await?;
    discover_tools(
        ToolListTransport::Http(&mut context),
        &initialize,
        &redaction,
    )
    .await
}

async fn call_http_application_tool(
    app: &InstalledApplication,
    injection: CredentialInjection,
    redaction: RedactionRegistry,
    tool_name: &str,
    arguments: Value,
    timeout: Duration,
) -> Result<McpToolCallOutcome, McpAppError> {
    let deadline = Deadline::new(timeout);
    let mut context =
        new_http_context(app, injection, redaction.clone(), timeout, deadline).await?;
    http_rpc(&mut context, Some(1), "initialize", initialize_params()).await?;
    http_rpc(&mut context, None, "notifications/initialized", json!({})).await?;
    let result = http_rpc(
        &mut context,
        Some(3),
        "tools/call",
        json!({
            "name": tool_name,
            "arguments": arguments,
        }),
    )
    .await?
    .ok_or_else(|| protocol_error(&redaction, "tools/call did not return a response"))?;
    let result = redaction.redact_json(&result);
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(McpToolCallOutcome { result, is_error })
}

async fn http_rpc(
    context: &mut HttpMcpContext,
    id: Option<u64>,
    method: &str,
    params: Value,
) -> Result<Option<Value>, McpAppError> {
    let mut payload = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    });
    if let Some(id) = id {
        payload["id"] = json!(id);
    }
    let mut request = context
        .client
        .post(&context.url)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&payload);
    for (name, value) in &context.credential_headers {
        request = request.header(name.clone(), value.clone());
    }
    if let Some(session_id) = &context.session_id {
        request = request.header("mcp-session-id", session_id);
    }

    let remaining = context.deadline.remaining()?;
    let response = tokio::time::timeout(remaining, request.send())
        .await
        .map_err(|_| timeout_error("timed out while waiting for the MCP HTTP response"))?
        .map_err(|err| transport_error(&context.redaction, err.to_string()))?;

    if let Some(value) = response.headers().get("mcp-session-id") {
        let session_id = value.to_str().map_err(|_| {
            protocol_error(
                &context.redaction,
                "MCP session id is not valid HTTP header text",
            )
        })?;
        if session_id.len() > 512 || session_id.chars().any(char::is_control) {
            return Err(protocol_error(
                &context.redaction,
                "MCP session id is malformed",
            ));
        }
        context.redaction.register_secret(session_id);
        context.session_id = Some(session_id.to_string());
    }

    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let remaining = context.deadline.remaining()?;
    let body = match tokio::time::timeout(
        remaining,
        read_response_text_capped(response, MAX_HTTP_RESPONSE_BYTES),
    )
    .await
    {
        Err(_) => {
            return Err(timeout_error(
                "timed out while reading the MCP HTTP response body",
            ))
        }
        Ok(Ok(body)) => body,
        Ok(Err(err)) => {
            if status.is_success() {
                return Err(transport_error(&context.redaction, err));
            }
            format!("<response body unavailable: {}>", err)
        }
    };

    if !status.is_success() {
        let detail = if status.is_redirection() {
            format!(
                "HTTP {} redirect refused; redirects are never followed for MCP applications",
                status.as_u16()
            )
        } else {
            format!("HTTP {}: {}", status.as_u16(), body.trim())
        };
        return Err(transport_error(&context.redaction, detail));
    }
    if id.is_none() {
        return Ok(None);
    }
    let expected_id = id.expect("request id checked");
    let message =
        parse_jsonrpc_response_body(&body, &content_type, expected_id, &context.redaction)?;
    extract_jsonrpc_result(&message, expected_id, &context.redaction).map(Some)
}

fn parse_jsonrpc_response_body(
    body: &str,
    content_type: &str,
    expected_id: u64,
    redaction: &RedactionRegistry,
) -> Result<Value, McpAppError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(protocol_error(
            redaction,
            "MCP response body was empty for a request that requires a result",
        ));
    }
    let messages = if content_type.contains("text/event-stream") || trimmed.starts_with("data:") {
        parse_sse_json_messages(trimmed).map_err(|message| protocol_error(redaction, message))?
    } else {
        vec![serde_json::from_str::<Value>(trimmed).map_err(|err| {
            protocol_error(
                redaction,
                format!("MCP response body is not valid JSON-RPC: {err}"),
            )
        })?]
    };
    for message in messages {
        if message.get("id").and_then(Value::as_u64) == Some(expected_id) {
            return Ok(message);
        }
    }
    Err(protocol_error(
        redaction,
        "MCP response stream did not contain the matching JSON-RPC response id",
    ))
}

fn parse_sse_json_messages(body: &str) -> Result<Vec<Value>, String> {
    let mut messages = Vec::new();
    let mut data = String::new();
    let flush_event = |data: &mut String, messages: &mut Vec<Value>| -> Result<(), String> {
        if data.trim().is_empty() {
            data.clear();
            return Ok(());
        }
        let value = serde_json::from_str::<Value>(data)
            .map_err(|err| format!("SSE data event is not valid JSON-RPC: {err}"))?;
        messages.push(value);
        data.clear();
        Ok(())
    };

    for raw_line in body.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            flush_event(&mut data, &mut messages)?;
            continue;
        }
        if line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    flush_event(&mut data, &mut messages)?;
    if messages.is_empty() {
        return Err("SSE response contained no JSON-RPC data events".into());
    }
    Ok(messages)
}

fn extract_jsonrpc_result(
    message: &Value,
    expected_id: u64,
    redaction: &RedactionRegistry,
) -> Result<Value, McpAppError> {
    if message.get("id").and_then(Value::as_u64) != Some(expected_id) {
        return Err(protocol_error(
            redaction,
            "JSON-RPC response id does not match the request",
        ));
    }
    if let Some(error) = message.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32000);
        let raw_message = error
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| error.to_string());
        return Err(McpAppError::Server {
            code,
            message: redaction.redact_text(&raw_message),
        });
    }
    message
        .get("result")
        .cloned()
        .ok_or_else(|| protocol_error(redaction, "JSON-RPC response did not contain result"))
}

enum ToolListTransport<'a> {
    Http(&'a mut HttpMcpContext),
    Stdio(&'a mut StdioMcpSession, &'a Deadline),
}

async fn discover_tools(
    mut transport: ToolListTransport<'_>,
    initialize: &Value,
    redaction: &RedactionRegistry,
) -> Result<McpProbeOutcome, McpAppError> {
    let mut tools = Vec::new();
    let mut seen_cursors = BTreeSet::new();
    let mut params = json!({});
    let mut id = 2;
    let mut bytes = 0;
    let truncated = loop {
        let page = match &mut transport {
            ToolListTransport::Http(context) => http_rpc(context, Some(id), "tools/list", params)
                .await?
                .ok_or_else(|| protocol_error(redaction, "tools/list did not return a response"))?,
            ToolListTransport::Stdio(session, deadline) => {
                stdio_rpc(session, id, "tools/list", params, deadline, redaction).await?
            }
        };
        // Keep the discovery budget shared across all pages in a single probe.
        bytes += page.to_string().len();
        if bytes > MAX_HTTP_RESPONSE_BYTES {
            return Err(invalid_config(
                "MCP tool directory exceeds the response size limit",
            ));
        }
        let remaining = MAX_DISCOVERED_TOOLS - tools.len();
        let (items, total) = parse_tool_summaries(&page, redaction, remaining)?;
        tools.extend(items);
        let cursor = match page.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value),
            _ => {
                return Err(protocol_error(
                    redaction,
                    "invalid tools/list continuation cursor",
                ))
            }
        };
        if tools.len() == MAX_DISCOVERED_TOOLS {
            break total > remaining || cursor.is_some();
        }
        let Some(cursor) = cursor else { break false };
        if !seen_cursors.insert(cursor.clone()) {
            return Err(protocol_error(
                redaction,
                "repeated tools/list continuation cursor",
            ));
        }
        params = json!({ "cursor": cursor });
        id += 1;
    };
    let server_name = initialize
        .pointer("/serverInfo/name")
        .and_then(Value::as_str)
        .map(|name| redaction.redact_text(name));
    let mut summary = match &server_name {
        Some(name) => format!("Connected to {name}: {} MCP tools discovered", tools.len()),
        None => format!("Connected: {} MCP tools discovered", tools.len()),
    };
    if truncated {
        summary.push_str(&format!("; showing first {MAX_DISCOVERED_TOOLS}"));
    }
    Ok(McpProbeOutcome {
        tools,
        summary,
        server_name,
    })
}

fn parse_tool_summaries(
    result: &Value,
    redaction: &RedactionRegistry,
    limit: usize,
) -> Result<(Vec<ApplicationToolSummary>, usize), McpAppError> {
    let redacted = redaction.redact_json(result);
    let tools = redacted
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            protocol_error(redaction, "tools/list result did not contain a tools array")
        })?;
    let total = tools.len();
    let mut out = Vec::with_capacity(total.min(limit));
    for tool in tools.iter().take(limit) {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol_error(redaction, "MCP tool entry did not contain a name"))?;
        if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            return Err(protocol_error(
                redaction,
                "MCP server returned a malformed tool name",
            ));
        }
        out.push(ApplicationToolSummary {
            name: name.to_string(),
            description: tool
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
            input_schema: tool.get("inputSchema").cloned(),
        });
    }
    Ok((out, total))
}

fn validate_stdio_command(command: &str, args: &[String]) -> Result<(), McpAppError> {
    if command.trim().is_empty() || command.len() > 512 || command.chars().any(char::is_control) {
        return Err(invalid_config(
            "stdio command must be non-empty and contain no control characters",
        ));
    }
    if args.len() > 64 {
        return Err(invalid_config(
            "stdio application cannot have more than 64 arguments",
        ));
    }
    if args
        .iter()
        .any(|arg| arg.is_empty() || arg.len() > 2048 || arg.chars().any(char::is_control))
    {
        return Err(invalid_config(
            "stdio arguments must be non-empty and contain no control characters",
        ));
    }
    Ok(())
}

fn validate_env_key(key: &str) -> Result<(), String> {
    if key.len() > 128 {
        return Err("environment variable key must be at most 128 chars".into());
    }
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return Err("environment variable key must not be empty".into());
    };
    if !first.is_ascii_uppercase()
        || !chars.all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
    {
        return Err("environment variable key must match [A-Z][A-Z0-9_]*".into());
    }
    if key.starts_with("DYLD_")
        || matches!(
            key,
            "PATH"
                | "LD_PRELOAD"
                | "LD_LIBRARY_PATH"
                | "HOME"
                | "SHELL"
                | "USER"
                | "RUSTFLAGS"
                | "NODE_OPTIONS"
                | "PYTHONPATH"
                | "IFS"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "ALL_PROXY"
        )
    {
        return Err("environment variable key is denied by stdio policy".into());
    }
    Ok(())
}

struct EphemeralHome {
    path: PathBuf,
}

impl EphemeralHome {
    fn create() -> Result<Self, String> {
        for _ in 0..16 {
            let path =
                std::env::temp_dir().join(format!("opensui-mcp-home-{}", Uuid::new_v4().simple()));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ =
                            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
                    }
                    return Ok(Self { path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(format!("failed to create isolated HOME directory: {err}")),
            }
        }
        Err("failed to allocate a unique isolated HOME directory".into())
    }
}

impl Drop for EphemeralHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct StdioMcpSession {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_tail: Arc<Mutex<String>>,
    stderr_task: tokio::task::JoinHandle<()>,
    _home: EphemeralHome,
}

impl StdioMcpSession {
    async fn spawn(
        app: &InstalledApplication,
        injection: &CredentialInjection,
        redaction: &RedactionRegistry,
    ) -> Result<Self, McpAppError> {
        let command = app
            .command
            .as_deref()
            .ok_or_else(|| invalid_config("stdio application is missing its command"))?;
        validate_stdio_command(command, &app.args)?;
        for key in injection.env.keys() {
            validate_env_key(key).map_err(invalid_config)?;
        }
        let home =
            EphemeralHome::create().map_err(|message| transport_error(redaction, message))?;
        let mut process = Command::new(command);
        process
            .args(&app.args)
            .current_dir(&home.path)
            .env_clear()
            .env("PATH", safe_child_path())
            .env("HOME", &home.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in &injection.env {
            process.env(key, value);
        }
        #[cfg(unix)]
        process.process_group(0);
        let mut child = process.spawn().map_err(|err| {
            transport_error(
                redaction,
                format!("failed to spawn stdio MCP application: {err}"),
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| transport_error(redaction, "stdio child stdin pipe was unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| transport_error(redaction, "stdio child stdout pipe was unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| transport_error(redaction, "stdio child stderr pipe was unavailable"))?;
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_task = tokio::spawn(read_stdio_stderr(stderr, Arc::clone(&stderr_tail)));
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_tail,
            stderr_task,
            _home: home,
        })
    }

    fn stderr_tail(&self, redaction: &RedactionRegistry) -> String {
        let tail = self.stderr_tail.lock().expect("stdio stderr tail");
        redaction.redact_text(&tail)
    }

    async fn shutdown(&mut self) {
        if let Some(stdin) = self.stdin.take() {
            drop(stdin);
        }
        let exited = tokio::time::timeout(Duration::from_millis(300), self.child.wait()).await;
        if exited.is_err() {
            // The timed-out wait above cannot have reaped the child, so the PID/process
            // group is still owned by this process. Kill the isolated process group
            // before the final wait; after reaping we never signal this PID again.
            kill_child_process_group(&self.child);
            let _ = self.child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        }
        self.stderr_task.abort();
    }
}

#[cfg(unix)]
fn safe_child_path() -> &'static str {
    "/usr/local/bin:/usr/bin:/bin"
}

#[cfg(not(unix))]
fn safe_child_path() -> &'static str {
    ""
}

async fn read_stdio_stderr(mut stderr: ChildStderr, tail: Arc<Mutex<String>>) {
    let mut buffer = [0u8; 4096];
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let text = String::from_utf8_lossy(&buffer[..read]);
                let mut guard = tail.lock().expect("stdio stderr tail");
                guard.push_str(&text);
                if guard.len() > MAX_STDERR_TAIL_BYTES {
                    let mut start = guard.len() - MAX_STDERR_TAIL_BYTES;
                    while !guard.is_char_boundary(start) {
                        start += 1;
                    }
                    guard.drain(..start);
                }
            }
        }
    }
}

async fn write_stdio_message(
    session: &mut StdioMcpSession,
    message: &Value,
    deadline: &Deadline,
    redaction: &RedactionRegistry,
) -> Result<(), McpAppError> {
    let mut encoded = serde_json::to_string(message)
        .map_err(|_| protocol_error(redaction, "failed to encode JSON-RPC message"))?;
    encoded.push('\n');
    let stdin = session
        .stdin
        .as_mut()
        .ok_or_else(|| transport_error(redaction, "stdio child stdin is closed"))?;
    let remaining = deadline.remaining()?;
    let write = async {
        stdin.write_all(encoded.as_bytes()).await?;
        stdin.flush().await?;
        Ok::<(), std::io::Error>(())
    };
    tokio::time::timeout(remaining, write)
        .await
        .map_err(|_| timeout_error("timed out while writing to the stdio MCP server"))?
        .map_err(|err| transport_error(redaction, format!("failed to write MCP message: {err}")))
}

async fn stdio_rpc(
    session: &mut StdioMcpSession,
    id: u64,
    method: &str,
    params: Value,
    deadline: &Deadline,
    redaction: &RedactionRegistry,
) -> Result<Value, McpAppError> {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    write_stdio_message(session, &payload, deadline, redaction).await?;
    let mut line = String::new();
    loop {
        let remaining = deadline.remaining()?;
        let read = tokio::time::timeout(
            remaining,
            read_bounded_line(&mut session.stdout, &mut line, MAX_STDIO_LINE_BYTES),
        )
        .await;
        match read {
            Err(_) => {
                return Err(timeout_error(format!(
                    "timed out waiting for stdio MCP response to {method}"
                )))
            }
            Ok(Err(err)) => return Err(transport_error(redaction, err)),
            Ok(Ok(None)) => {
                let stderr = session.stderr_tail(redaction);
                return Err(transport_error(
                    redaction,
                    if stderr.trim().is_empty() {
                        "stdio MCP server closed stdout before responding".to_string()
                    } else {
                        format!(
                            "stdio MCP server closed stdout before responding; stderr tail: {}",
                            stderr.trim()
                        )
                    },
                ));
            }
            Ok(Ok(Some(()))) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let message = serde_json::from_str::<Value>(&line).map_err(|err| {
            protocol_error(
                redaction,
                format!("stdio MCP server emitted invalid JSON-RPC: {err}"),
            )
        })?;
        let has_method = message.get("method").and_then(Value::as_str).is_some();
        if has_method {
            if let Some(server_request_id) = message.get("id").cloned() {
                let refusal = json!({
                    "jsonrpc": "2.0",
                    "id": server_request_id,
                    "error": {
                        "code": -32601,
                        "message": "OpenSUI application probes do not implement server-initiated requests"
                    }
                });
                write_stdio_message(session, &refusal, deadline, redaction).await?;
            }
            continue;
        }
        if message.get("id").and_then(Value::as_u64) == Some(id) {
            return extract_jsonrpc_result(&message, id, redaction);
        }
    }
}

async fn stdio_notify(
    session: &mut StdioMcpSession,
    method: &str,
    deadline: &Deadline,
    redaction: &RedactionRegistry,
) -> Result<(), McpAppError> {
    let payload = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": {},
    });
    write_stdio_message(session, &payload, deadline, redaction).await
}

async fn probe_stdio_application(
    app: &InstalledApplication,
    injection: CredentialInjection,
    redaction: RedactionRegistry,
    timeout: Duration,
) -> Result<McpProbeOutcome, McpAppError> {
    let mut session = StdioMcpSession::spawn(app, &injection, &redaction).await?;
    let deadline = Deadline::new(timeout);
    let result = async {
        let initialize = stdio_rpc(
            &mut session,
            1,
            "initialize",
            initialize_params(),
            &deadline,
            &redaction,
        )
        .await?;
        stdio_notify(
            &mut session,
            "notifications/initialized",
            &deadline,
            &redaction,
        )
        .await?;
        discover_tools(
            ToolListTransport::Stdio(&mut session, &deadline),
            &initialize,
            &redaction,
        )
        .await
    }
    .await;
    session.shutdown().await;
    result
}

async fn call_stdio_application_tool(
    app: &InstalledApplication,
    injection: CredentialInjection,
    redaction: RedactionRegistry,
    tool_name: &str,
    arguments: Value,
    timeout: Duration,
) -> Result<McpToolCallOutcome, McpAppError> {
    let mut session = StdioMcpSession::spawn(app, &injection, &redaction).await?;
    let deadline = Deadline::new(timeout);
    let result = async {
        stdio_rpc(
            &mut session,
            1,
            "initialize",
            initialize_params(),
            &deadline,
            &redaction,
        )
        .await?;
        stdio_notify(
            &mut session,
            "notifications/initialized",
            &deadline,
            &redaction,
        )
        .await?;
        let result = stdio_rpc(
            &mut session,
            3,
            "tools/call",
            json!({
                "name": tool_name,
                "arguments": arguments,
            }),
            &deadline,
            &redaction,
        )
        .await?;
        let result = redaction.redact_json(&result);
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(McpToolCallOutcome { result, is_error })
    }
    .await;
    session.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_protocol::{
        ApplicationAgentAccessMode, ApplicationAuthKind, ApplicationStatus, ApplicationTransport,
    };

    #[test]
    fn header_name_policy_rejects_transport_injection_and_hop_by_hop_headers() {
        for bad in [
            "Host",
            "host",
            "Content-Length",
            "Transfer-Encoding",
            "Connection",
            "Proxy-Authorization",
            "X-Bad\r\nName",
            "X Bad",
        ] {
            assert!(validate_header_name(bad).is_err(), "{bad} must be rejected");
        }
        assert!(validate_header_name("Authorization").is_ok());
        assert!(validate_header_name("x-api-key").is_ok());
    }

    #[test]
    fn stdio_env_key_policy_is_strict_and_denies_loader_proxy_and_identity_overrides() {
        for bad in [
            "",
            "lowercase",
            "1TOKEN",
            "HAS-DASH",
            "PATH",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "HOME",
            "SHELL",
            "USER",
            "RUSTFLAGS",
            "NODE_OPTIONS",
            "PYTHONPATH",
            "IFS",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
        ] {
            assert!(validate_env_key(bad).is_err(), "{bad} must be rejected");
        }
        assert!(validate_env_key("A").is_ok());
        assert!(validate_env_key("FAKE_MCP_TOKEN_2").is_ok());
    }

    #[test]
    fn sse_parser_handles_multiline_data_events_and_ignores_comments() {
        let parsed = parse_sse_json_messages(
            ": comment\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\ndata: \"id\":7,\"result\":{}}\n\n",
        )
        .unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["id"], json!(7));
    }

    fn timeout_app(command: &str) -> InstalledApplication {
        let now = chrono::Utc::now();
        InstalledApplication {
            id: "app_timeout".into(),
            slug: None,
            name: "Timeout".into(),
            tagline: String::new(),
            category: "coding".into(),
            transport: ApplicationTransport::Stdio,
            url: None,
            command: Some(command.into()),
            args: vec![],
            auth_kind: ApplicationAuthKind::None,
            credential_keys: vec![],
            header_prefixes: BTreeMap::new(),
            has_credentials: false,
            enabled: true,
            status: ApplicationStatus::NotTested,
            agent_access_mode: ApplicationAgentAccessMode::AllAgents,
            allowed_agent_ids: vec![],
            discovered_tools: vec![],
            last_probed_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[cfg(unix)]
    fn unix_process_still_alive(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !stat.contains(") Z"),
            Err(_) => false,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_timeout_kills_the_isolated_process_group_before_reaping() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("grandchild.pid");
        let script_path = dir.path().join("hang-mcp.sh");
        let script = format!(
            "#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwhile IFS= read -r line; do\n  :\ndone\nwait\n",
            pid_path.display()
        );
        std::fs::write(&script_path, script).unwrap();
        let mut app = timeout_app("/bin/sh");
        app.args = vec![script_path.to_string_lossy().into_owned()];
        let started = Instant::now();
        let err =
            probe_mcp_application_with_timeout(&app, &BTreeMap::new(), Duration::from_millis(200))
                .await
                .expect_err("hanging server must time out");
        assert!(matches!(err, McpAppError::Timeout(_)), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));

        let pid_text = std::fs::read_to_string(&pid_path).expect("grandchild pid file");
        let pid: i32 = pid_text.trim().parse().unwrap();
        let mut reaped_or_dead = false;
        for _ in 0..40 {
            if !unix_process_still_alive(pid) {
                reaped_or_dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            reaped_or_dead,
            "grandchild process {pid} survived the timeout process-group kill"
        );
    }
}
