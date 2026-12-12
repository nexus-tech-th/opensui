use std::collections::{BTreeMap, BTreeSet};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opensui_protocol::{
    ApplicationToolSummary, ApplicationTransport, InstalledApplication,
    MAX_APPLICATION_DISCOVERED_TOOLS_JSON_BYTES, MAX_APPLICATION_ERROR_BYTES,
    MAX_APPLICATION_TOOL_ANNOTATIONS_BYTES, MAX_APPLICATION_TOOL_SCHEMA_BYTES,
};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};

use crate::mcp_process_group::ProcessGroupSupervisor;
use crate::mcp_stdio_sandbox::build_stdio_sandbox_plan;
#[cfg(target_os = "macos")]
use crate::mcp_stdio_sandbox::macos;
#[cfg(target_os = "linux")]
use crate::mcp_stdio_sandbox::STDIO_RLIMIT_NOFILE;
use crate::providers::{pinned_endpoint_client, validate_endpoint_destination};

const MCP_PROTOCOL_VERSION_2025_03_26: &str = "2025-03-26";
const MCP_PROTOCOL_VERSION_2025_06_18: &str = "2025-06-18";
const MCP_PROTOCOL_VERSION: &str = MCP_PROTOCOL_VERSION_2025_06_18;
const COMPATIBLE_MCP_PROTOCOL_VERSIONS: &[&str] = &[
    MCP_PROTOCOL_VERSION_2025_03_26,
    MCP_PROTOCOL_VERSION_2025_06_18,
];
const MCP_APP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_TRANSPORT_INGRESS_BYTES: usize = 512 * 1024;
const MAX_STDIO_LINE_BYTES: usize = 256 * 1024;
const MAX_JSONRPC_BATCH_MESSAGES: usize = 64;
const MAX_TOOL_ARGUMENT_BYTES: usize = 256 * 1024;
const MAX_TOOL_RESULT_BYTES: usize = 64 * 1024;
const MAX_DISCOVERED_TOOLS: usize = 256;
const MAX_TOOLS_LIST_PAGES: usize = 32;
const MAX_STDERR_TAIL_BYTES: usize = MAX_APPLICATION_ERROR_BYTES;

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

fn bound_utf8_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    const SUFFIX: &str = "…[truncated]";
    let budget = max_bytes.saturating_sub(SUFFIX.len());
    let mut end = budget;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = value[..end].to_string();
    out.push_str(SUFFIX);
    out
}

fn bounded_redacted_text(redaction: &RedactionRegistry, message: impl AsRef<str>) -> String {
    let redacted = redaction.redact_text(message.as_ref());
    bound_utf8_bytes(&redacted, MAX_APPLICATION_ERROR_BYTES)
}

fn transport_error(redaction: &RedactionRegistry, message: impl AsRef<str>) -> McpAppError {
    McpAppError::Transport(bounded_redacted_text(redaction, message))
}

fn protocol_error(redaction: &RedactionRegistry, message: impl AsRef<str>) -> McpAppError {
    McpAppError::Protocol(bounded_redacted_text(redaction, message))
}

fn serialized_json_len(value: &Value) -> usize {
    serde_json::to_string(value)
        .map(|encoded| encoded.len())
        .unwrap_or(usize::MAX)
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

fn validate_negotiated_protocol_version(
    initialize: &Value,
    redaction: &RedactionRegistry,
) -> Result<String, McpAppError> {
    let Some(version) = initialize.get("protocolVersion").and_then(Value::as_str) else {
        return Err(protocol_error(
            redaction,
            "MCP initialize response did not include a protocol version",
        ));
    };
    if !COMPATIBLE_MCP_PROTOCOL_VERSIONS.contains(&version) {
        return Err(protocol_error(
            redaction,
            "MCP server negotiated an unsupported protocol version",
        ));
    }
    Ok(version.to_string())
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

    fn remaining_duration(&self) -> Duration {
        self.end
            .checked_duration_since(Instant::now())
            .unwrap_or(Duration::ZERO)
    }

    fn remaining(&self) -> Result<Duration, McpAppError> {
        let remaining = self.remaining_duration();
        if remaining.is_zero() {
            Err(timeout_error(
                "the 15 second MCP operation deadline expired",
            ))
        } else {
            Ok(remaining)
        }
    }
}

#[derive(Debug)]
struct IngressBudget {
    consumed: usize,
    max: usize,
}

impl IngressBudget {
    fn new(max: usize) -> Self {
        Self { consumed: 0, max }
    }

    fn remaining(&self) -> usize {
        self.max.saturating_sub(self.consumed)
    }

    fn consume(&mut self, bytes: usize) -> Result<(), String> {
        let next = self.consumed.saturating_add(bytes);
        if next > self.max {
            self.consumed = self.max;
            return Err(format!(
                "MCP transport input exceeds bounded discovery limits ({} bytes)",
                self.max
            ));
        }
        self.consumed = next;
        Ok(())
    }
}

fn consume_ingress(
    budget: &mut IngressBudget,
    bytes: usize,
    redaction: &RedactionRegistry,
) -> Result<(), McpAppError> {
    budget
        .consume(bytes)
        .map_err(|message| protocol_error(redaction, message))
}

fn jsonrpc_batches_allowed(negotiated_protocol_version: Option<&str>) -> bool {
    negotiated_protocol_version == Some(MCP_PROTOCOL_VERSION_2025_03_26)
}

struct HttpMcpContext {
    client: reqwest::Client,
    url: String,
    credential_headers: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>,
    session_id: Option<String>,
    negotiated_protocol_version: Option<String>,
    redaction: RedactionRegistry,
    deadline: Deadline,
    ingress: IngressBudget,
}

impl Drop for HttpMcpContext {
    fn drop(&mut self) {
        let Some(session_id) = self.session_id.take() else {
            return;
        };
        if self.deadline.remaining_duration().is_zero() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let client = self.client.clone();
        let url = self.url.clone();
        let credential_headers = self.credential_headers.clone();
        let version = self.negotiated_protocol_version.clone();
        let deadline = self.deadline;
        handle.spawn(async move {
            let remaining = deadline.remaining_duration().min(Duration::from_secs(1));
            if remaining.is_zero() {
                return;
            }
            let mut request = client.delete(&url);
            for (name, value) in credential_headers {
                request = request.header(name, value);
            }
            request = request.header("mcp-session-id", session_id);
            if let Some(version) = version {
                request = request.header("MCP-Protocol-Version", version);
            }
            let _ = tokio::time::timeout(remaining, request.send()).await;
        });
    }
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
        // The validator supplies DNS pinning and forbids userinfo/query/fragment, but the
        // exact operator-configured MCP path (including a trailing slash) is authoritative.
        url: url.to_string(),
        credential_headers,
        session_id: None,
        negotiated_protocol_version: None,
        redaction,
        deadline,
        ingress: IngressBudget::new(MAX_TRANSPORT_INGRESS_BYTES),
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
    let result = async {
        let initialize = http_rpc(&mut context, Some(1), "initialize", initialize_params())
            .await?
            .result
            .ok_or_else(|| protocol_error(&redaction, "initialize did not return a response"))?;
        let negotiated = validate_negotiated_protocol_version(&initialize, &redaction)?;
        context.negotiated_protocol_version = Some(negotiated);
        http_rpc(&mut context, None, "notifications/initialized", json!({})).await?;
        discover_tools(
            ToolListTransport::Http(&mut context),
            &initialize,
            &redaction,
        )
        .await
    }
    .await;
    cleanup_http_session(&mut context).await;
    result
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
    let result = async {
        let initialize = http_rpc(&mut context, Some(1), "initialize", initialize_params())
            .await?
            .result
            .ok_or_else(|| protocol_error(&redaction, "initialize did not return a response"))?;
        let negotiated = validate_negotiated_protocol_version(&initialize, &redaction)?;
        context.negotiated_protocol_version = Some(negotiated);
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
        .result
        .ok_or_else(|| protocol_error(&redaction, "tools/call did not return a response"))?;
        let result = redaction.redact_json(&result);
        Ok::<_, McpAppError>(bounded_tool_call_result(result))
    }
    .await;
    cleanup_http_session(&mut context).await;
    result
}

fn bounded_tool_call_result(result: Value) -> McpToolCallOutcome {
    let serialized_len = serialized_json_len(&result);
    if serialized_len <= MAX_TOOL_RESULT_BYTES {
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return McpToolCallOutcome { result, is_error };
    }
    let diagnostic = json!({
        "content": [{
            "type": "text",
            "text": format!(
                "MCP tool result omitted because its redacted serialized size exceeded the {MAX_TOOL_RESULT_BYTES} byte safety cap"
            ),
        }],
        "isError": true,
        "_opensui": {
            "omitted oversized result": true,
            "serialized bytes": serialized_len,
        }
    });
    McpToolCallOutcome {
        result: diagnostic,
        is_error: true,
    }
}

enum JsonRpcMessageKind<'a> {
    Request { id: &'a Value, method: &'a str },
    Notification,
    Response,
}

fn valid_jsonrpc_id(id: &Value) -> bool {
    id.is_string() || id.as_u64().is_some() || id.as_i64().is_some()
}

fn classify_jsonrpc_message(message: &Value) -> Result<JsonRpcMessageKind<'_>, String> {
    let object = message
        .as_object()
        .ok_or_else(|| "JSON-RPC message is not an object".to_string())?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err("JSON-RPC message does not use version 2.0".into());
    }
    if let Some(method_value) = object.get("method") {
        let method = method_value
            .as_str()
            .ok_or_else(|| "JSON-RPC request method is not a string".to_string())?;
        if method.is_empty() {
            return Err("JSON-RPC request method is empty".into());
        }
        if let Some(id) = object.get("id") {
            if !valid_jsonrpc_id(id) {
                return Err("JSON-RPC request id is not a string or integer".into());
            }
            return Ok(JsonRpcMessageKind::Request { id, method });
        }
        return Ok(JsonRpcMessageKind::Notification);
    }

    let id = object
        .get("id")
        .ok_or_else(|| "JSON-RPC response did not contain an id".to_string())?;
    if !valid_jsonrpc_id(id) {
        return Err("JSON-RPC response id is not a string or integer".into());
    }
    let has_result = object.contains_key("result");
    let has_error = object.contains_key("error");
    if has_result == has_error {
        return Err("JSON-RPC response must contain exactly one of result or error".into());
    }
    if has_error && !object.get("error").is_some_and(Value::is_object) {
        return Err("JSON-RPC error response is malformed".into());
    }
    Ok(JsonRpcMessageKind::Response)
}

struct JsonRpcEnvelope {
    messages: Vec<Value>,
    batched: bool,
}

fn parse_jsonrpc_envelope(value: Value, allow_batch: bool) -> Result<JsonRpcEnvelope, String> {
    let (messages, batched) = match value {
        Value::Array(messages) => (messages, true),
        message => (vec![message], false),
    };
    if batched {
        if !allow_batch {
            return Err(
                "JSON-RPC batching is illegal for the negotiated MCP protocol version".into(),
            );
        }
        if messages.is_empty() {
            return Err("JSON-RPC batch must not be empty".into());
        }
        if messages.len() > MAX_JSONRPC_BATCH_MESSAGES {
            return Err(format!(
                "JSON-RPC batch exceeds the {MAX_JSONRPC_BATCH_MESSAGES} message bound"
            ));
        }
    }
    let mut has_call = false;
    let mut has_response = false;
    for message in &messages {
        match classify_jsonrpc_message(message)? {
            JsonRpcMessageKind::Request { .. } | JsonRpcMessageKind::Notification => {
                has_call = true;
            }
            JsonRpcMessageKind::Response => {
                has_response = true;
            }
        }
    }
    if batched && has_call && has_response {
        return Err("JSON-RPC batch illegally mixes calls and responses".into());
    }
    Ok(JsonRpcEnvelope { messages, batched })
}

fn server_initiated_control_response(method: &str, id: &Value) -> Value {
    if method == "ping" {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {},
        })
    } else {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": "OpenSUI does not implement server-initiated MCP requests"
            }
        })
    }
}

fn grouped_control_responses(responses: Vec<Value>, batched: bool) -> Option<Value> {
    if responses.is_empty() {
        return None;
    }
    if batched {
        Some(Value::Array(responses))
    } else {
        responses.into_iter().next()
    }
}

struct HttpRpcOutcome {
    result: Option<Value>,
}

fn apply_http_context_headers(
    context: &HttpMcpContext,
    mut request: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    for (name, value) in &context.credential_headers {
        request = request.header(name.clone(), value.clone());
    }
    if let Some(session_id) = &context.session_id {
        request = request.header("mcp-session-id", session_id);
    }
    if let Some(version) = &context.negotiated_protocol_version {
        request = request.header("MCP-Protocol-Version", version);
    }
    request
}

async fn send_context_request(
    context: &HttpMcpContext,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, McpAppError> {
    let remaining = context.deadline.remaining()?;
    tokio::time::timeout(remaining, request.send())
        .await
        .map_err(|_| timeout_error("timed out while waiting for the MCP HTTP response"))?
        .map_err(|err| transport_error(&context.redaction, err.to_string()))
}

fn capture_http_session_id(
    context: &mut HttpMcpContext,
    response: &reqwest::Response,
) -> Result<(), McpAppError> {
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
    Ok(())
}

async fn read_response_bytes_with_deadline(
    context: &mut HttpMcpContext,
    mut response: reqwest::Response,
    timeout_message: &'static str,
) -> Result<Vec<u8>, McpAppError> {
    if response
        .content_length()
        .is_some_and(|length| length > context.ingress.remaining() as u64)
    {
        return Err(protocol_error(
            &context.redaction,
            "MCP transport input exceeds bounded discovery limits",
        ));
    }
    let mut bytes = Vec::new();
    loop {
        let remaining = context.deadline.remaining()?;
        let chunk = match tokio::time::timeout(remaining, response.chunk()).await {
            Err(_) => return Err(timeout_error(timeout_message)),
            Ok(Ok(chunk)) => chunk,
            Ok(Err(err)) => {
                return Err(transport_error(
                    &context.redaction,
                    format!("failed to read response body: {err}"),
                ))
            }
        };
        let Some(chunk) = chunk else { break };
        consume_ingress(&mut context.ingress, chunk.len(), &context.redaction)?;
        bytes
            .try_reserve_exact(chunk.len())
            .map_err(|_| protocol_error(&context.redaction, "MCP response allocation failed"))?;
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn http_rpc(
    context: &mut HttpMcpContext,
    id: Option<u64>,
    method: &str,
    params: Value,
) -> Result<HttpRpcOutcome, McpAppError> {
    let mut payload = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    });
    if let Some(id) = id {
        payload["id"] = json!(id);
    }
    let request = apply_http_context_headers(
        context,
        context
            .client
            .post(&context.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(&payload),
    );
    let response = send_context_request(context, request).await?;
    capture_http_session_id(context, &response)?;

    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if !status.is_success() {
        let detail = if status.is_redirection() {
            format!(
                "HTTP {} redirect refused; redirects are never followed for MCP applications",
                status.as_u16()
            )
        } else {
            let bytes = read_response_bytes_with_deadline(
                context,
                response,
                "timed out while reading the MCP HTTP error response body",
            )
            .await
            .unwrap_or_default();
            let body = String::from_utf8_lossy(&bytes);
            format!("HTTP {}: {}", status.as_u16(), body.trim())
        };
        return Err(transport_error(&context.redaction, detail));
    }

    let Some(expected_id) = id else {
        read_response_bytes_with_deadline(
            context,
            response,
            "timed out while reading the MCP HTTP acknowledgement body",
        )
        .await?;
        return Ok(HttpRpcOutcome { result: None });
    };

    if content_type.contains("text/event-stream") {
        let message = read_streaming_sse_jsonrpc_response(context, response, expected_id).await?;
        return Ok(HttpRpcOutcome {
            result: Some(message),
        });
    }

    let bytes = read_response_bytes_with_deadline(
        context,
        response,
        "timed out while reading the MCP HTTP response body",
    )
    .await?;
    let body = String::from_utf8_lossy(&bytes);
    let values = parse_jsonrpc_response_values(&body, &content_type, &context.redaction)?;
    let mut matched = None;
    for value in values {
        let envelope = parse_jsonrpc_envelope(
            value,
            jsonrpc_batches_allowed(context.negotiated_protocol_version.as_deref()),
        )
        .map_err(|message| protocol_error(&context.redaction, message))?;
        if let Some(result) = handle_http_jsonrpc_envelope(context, envelope, expected_id).await? {
            if matched.is_some() {
                return Err(protocol_error(
                    &context.redaction,
                    "MCP response contained duplicate matching JSON-RPC response ids",
                ));
            }
            matched = Some(result);
        }
    }
    let result = matched.ok_or_else(|| {
        protocol_error(
            &context.redaction,
            "MCP response stream did not contain the matching JSON-RPC response id",
        )
    })?;
    Ok(HttpRpcOutcome {
        result: Some(result),
    })
}

struct SseJsonParser {
    pending_line: Vec<u8>,
    event_data: Vec<u8>,
    skip_lf_after_cr: bool,
}

impl SseJsonParser {
    fn new() -> Self {
        Self {
            pending_line: Vec::new(),
            event_data: Vec::new(),
            skip_lf_after_cr: false,
        }
    }

    fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Value>, String> {
        let mut messages = Vec::new();
        for byte in chunk.iter().copied() {
            if self.skip_lf_after_cr {
                self.skip_lf_after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\r' => {
                    self.finish_line(&mut messages)?;
                    self.skip_lf_after_cr = true;
                }
                b'\n' => self.finish_line(&mut messages)?,
                _ => self.pending_line.push(byte),
            }
        }
        Ok(messages)
    }

    fn finish(&mut self) -> Result<Vec<Value>, String> {
        let mut messages = Vec::new();
        if !self.pending_line.is_empty() {
            self.finish_line(&mut messages)?;
        }
        self.dispatch_event(&mut messages)?;
        self.skip_lf_after_cr = false;
        Ok(messages)
    }

    fn finish_line(&mut self, messages: &mut Vec<Value>) -> Result<(), String> {
        if self.pending_line.is_empty() {
            self.dispatch_event(messages)?;
            return Ok(());
        }
        let line = std::str::from_utf8(&self.pending_line)
            .map_err(|_| "SSE line is not valid UTF-8".to_string())?;
        if line.starts_with(':') {
            self.pending_line.clear();
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("data:") {
            if !self.event_data.is_empty() {
                self.event_data.push(b'\n');
            }
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            self.event_data.extend_from_slice(rest.as_bytes());
        }
        self.pending_line.clear();
        Ok(())
    }

    fn dispatch_event(&mut self, messages: &mut Vec<Value>) -> Result<(), String> {
        if self.event_data.is_empty() {
            return Ok(());
        }
        let data = std::str::from_utf8(&self.event_data)
            .map_err(|_| "SSE data event is not valid UTF-8".to_string())?;
        let value = serde_json::from_str::<Value>(data)
            .map_err(|err| format!("SSE data event is not valid JSON-RPC: {err}"))?;
        messages.push(value);
        self.event_data.clear();
        Ok(())
    }
}

async fn send_jsonrpc_control_response(
    context: &mut HttpMcpContext,
    payload: &Value,
) -> Result<(), McpAppError> {
    let request = apply_http_context_headers(
        context,
        context
            .client
            .post(&context.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(payload),
    );
    let response = send_context_request(context, request).await?;
    capture_http_session_id(context, &response)?;
    let status = response.status();
    let bytes = read_response_bytes_with_deadline(
        context,
        response,
        "timed out while reading the MCP control response body",
    )
    .await?;
    if !status.is_success() {
        let body = String::from_utf8_lossy(&bytes);
        return Err(transport_error(
            &context.redaction,
            format!(
                "MCP server rejected a server-initiated request response with HTTP {}: {}",
                status.as_u16(),
                body.trim()
            ),
        ));
    }
    Ok(())
}

async fn handle_http_jsonrpc_envelope(
    context: &mut HttpMcpContext,
    envelope: JsonRpcEnvelope,
    expected_id: u64,
) -> Result<Option<Value>, McpAppError> {
    let mut control_responses = Vec::new();
    let mut matched = None;
    for message in &envelope.messages {
        match classify_jsonrpc_message(message)
            .map_err(|message| protocol_error(&context.redaction, message))?
        {
            JsonRpcMessageKind::Request { id, method } => {
                control_responses.push(server_initiated_control_response(method, id));
            }
            JsonRpcMessageKind::Notification => {}
            JsonRpcMessageKind::Response => {
                if message.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    if matched.is_some() {
                        return Err(protocol_error(
                            &context.redaction,
                            "MCP response contained duplicate matching JSON-RPC response ids",
                        ));
                    }
                    matched = Some(extract_jsonrpc_result(
                        message,
                        expected_id,
                        &context.redaction,
                    )?);
                }
            }
        }
    }
    if let Some(payload) = grouped_control_responses(control_responses, envelope.batched) {
        send_jsonrpc_control_response(context, &payload).await?;
    }
    Ok(matched)
}

async fn read_streaming_sse_jsonrpc_response(
    context: &mut HttpMcpContext,
    mut response: reqwest::Response,
    expected_id: u64,
) -> Result<Value, McpAppError> {
    let mut parser = SseJsonParser::new();
    let mut matched = None;
    loop {
        let remaining = context.deadline.remaining()?;
        let chunk = match tokio::time::timeout(remaining, response.chunk()).await {
            Err(_) => {
                return Err(timeout_error(
                    "timed out while reading the streaming MCP SSE response",
                ))
            }
            Ok(Ok(chunk)) => chunk,
            Ok(Err(err)) => return Err(transport_error(&context.redaction, err.to_string())),
        };
        let Some(chunk) = chunk else {
            let values = parser
                .finish()
                .map_err(|message| protocol_error(&context.redaction, message))?;
            for value in values {
                let envelope = parse_jsonrpc_envelope(
                    value,
                    jsonrpc_batches_allowed(context.negotiated_protocol_version.as_deref()),
                )
                .map_err(|message| protocol_error(&context.redaction, message))?;
                if let Some(result) =
                    handle_http_jsonrpc_envelope(context, envelope, expected_id).await?
                {
                    if matched.is_some() {
                        return Err(protocol_error(
                            &context.redaction,
                            "MCP response contained duplicate matching JSON-RPC response ids",
                        ));
                    }
                    matched = Some(result);
                }
            }
            return matched.ok_or_else(|| {
                protocol_error(
                    &context.redaction,
                    "MCP response stream did not contain the matching JSON-RPC response id",
                )
            });
        };
        consume_ingress(&mut context.ingress, chunk.len(), &context.redaction)?;
        let values = parser
            .feed(&chunk)
            .map_err(|message| protocol_error(&context.redaction, message))?;
        for value in values {
            let envelope = parse_jsonrpc_envelope(
                value,
                jsonrpc_batches_allowed(context.negotiated_protocol_version.as_deref()),
            )
            .map_err(|message| protocol_error(&context.redaction, message))?;
            if let Some(result) =
                handle_http_jsonrpc_envelope(context, envelope, expected_id).await?
            {
                if matched.is_some() {
                    return Err(protocol_error(
                        &context.redaction,
                        "MCP response contained duplicate matching JSON-RPC response ids",
                    ));
                }
                matched = Some(result);
            }
        }
        if let Some(result) = matched.take() {
            return Ok(result);
        }
    }
}

async fn cleanup_http_session(context: &mut HttpMcpContext) {
    let Some(session_id) = context.session_id.take() else {
        return;
    };
    let mut request = context.client.delete(&context.url);
    for (name, value) in &context.credential_headers {
        request = request.header(name.clone(), value.clone());
    }
    request = request.header("mcp-session-id", session_id);
    if let Some(version) = &context.negotiated_protocol_version {
        request = request.header("MCP-Protocol-Version", version);
    }
    // Session deletion is intentionally single-shot and short. A refusal or network
    // ambiguity is never retried because the server-side state after such a failure
    // is unknowable; servers still retain their own session expiry as the backstop.
    let remaining = context
        .deadline
        .remaining_duration()
        .min(Duration::from_secs(1));
    if !remaining.is_zero() {
        let _ = tokio::time::timeout(remaining, async {
            if let Ok(response) = request.send().await {
                let _ = read_response_bytes_with_deadline(
                    context,
                    response,
                    "timed out while reading the MCP session cleanup response body",
                )
                .await;
            }
        })
        .await;
    }
}

fn parse_jsonrpc_response_values(
    body: &str,
    content_type: &str,
    redaction: &RedactionRegistry,
) -> Result<Vec<Value>, McpAppError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(protocol_error(
            redaction,
            "MCP response body was empty for a request that requires a result",
        ));
    }
    if content_type.contains("text/event-stream") || trimmed.starts_with("data:") {
        return parse_sse_json_messages(trimmed)
            .map_err(|message| protocol_error(redaction, message));
    }
    serde_json::from_str::<Value>(trimmed)
        .map(|value| vec![value])
        .map_err(|err| {
            protocol_error(
                redaction,
                format!("MCP response body is not valid JSON-RPC: {err}"),
            )
        })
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
            message: bounded_redacted_text(redaction, &raw_message),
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
    let mut pages = 0usize;
    let truncated = loop {
        if pages >= MAX_TOOLS_LIST_PAGES {
            return Err(protocol_error(
                redaction,
                "MCP tool directory exceeds bounded discovery limits",
            ));
        }
        pages += 1;
        let page = match &mut transport {
            ToolListTransport::Http(context) => {
                let outcome = http_rpc(context, Some(id), "tools/list", params).await?;
                outcome.result.ok_or_else(|| {
                    protocol_error(redaction, "tools/list did not return a response")
                })?
            }
            ToolListTransport::Stdio(session, deadline) => {
                stdio_rpc(session, id, "tools/list", params, deadline, redaction)
                    .await?
                    .result
            }
        };
        let remaining = MAX_DISCOVERED_TOOLS - tools.len();
        let (items, total) = parse_tool_summaries(&page, redaction, remaining)?;
        tools.extend(items);
        if serialized_json_len(&json!(tools)) > MAX_APPLICATION_DISCOVERED_TOOLS_JSON_BYTES {
            return Err(protocol_error(
                redaction,
                "MCP tool directory exceeds bounded discovery limits",
            ));
        }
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
    // Redact only after every interpolation boundary is complete. A server-controlled
    // suffix must never combine with fixed text to recreate a registered secret.
    let summary = redaction.redact_text(&summary);
    Ok(McpProbeOutcome {
        tools,
        summary,
        server_name,
    })
}

fn optional_metadata_object(
    tool: &Value,
    key: &str,
    max_bytes: usize,
    redaction: &RedactionRegistry,
) -> Result<Option<Value>, McpAppError> {
    let Some(value) = tool.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_object() {
        return Err(protocol_error(
            redaction,
            format!("MCP tool metadata field {key} is invalid"),
        ));
    }
    if serialized_json_len(value) > max_bytes {
        return Err(protocol_error(
            redaction,
            "MCP tool directory metadata exceeds bounded size limits",
        ));
    }
    Ok(Some(value.clone()))
}

fn validate_annotation_shape(
    annotations: &Value,
    redaction: &RedactionRegistry,
) -> Result<(), McpAppError> {
    let Some(object) = annotations.as_object() else {
        return Err(protocol_error(
            redaction,
            "MCP tool annotations are invalid",
        ));
    };
    for (key, value) in object {
        match key.as_str() {
            "title" if !value.is_string() => {
                return Err(protocol_error(
                    redaction,
                    "MCP tool annotations are invalid",
                ))
            }
            "readOnlyHint" | "destructiveHint" | "idempotentHint" | "openWorldHint"
                if !value.is_boolean() =>
            {
                return Err(protocol_error(
                    redaction,
                    "MCP tool annotations are invalid",
                ))
            }
            _ => {}
        }
        if key.len() > 128 || serialized_json_len(value) > 4 * 1024 {
            return Err(protocol_error(
                redaction,
                "MCP tool annotations exceed bounded size limits",
            ));
        }
    }
    Ok(())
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
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string);
        if description
            .as_deref()
            .is_some_and(|value| value.len() > 16_384)
        {
            return Err(protocol_error(
                redaction,
                "MCP tool description exceeds bounded size limits",
            ));
        }
        let input_schema = optional_metadata_object(
            tool,
            "inputSchema",
            MAX_APPLICATION_TOOL_SCHEMA_BYTES,
            redaction,
        )?;
        let output_schema = optional_metadata_object(
            tool,
            "outputSchema",
            MAX_APPLICATION_TOOL_SCHEMA_BYTES,
            redaction,
        )?;
        let annotations = optional_metadata_object(
            tool,
            "annotations",
            MAX_APPLICATION_TOOL_ANNOTATIONS_BYTES,
            redaction,
        )?;
        if let Some(annotations) = &annotations {
            validate_annotation_shape(annotations, redaction)?;
        }
        out.push(ApplicationToolSummary {
            name: name.to_string(),
            description,
            input_schema,
            annotations,
            output_schema,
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
    if key.starts_with("LD_")
        || key.starts_with("DYLD_")
        || key.starts_with("XDG_")
        || matches!(
            key,
            "PATH"
                | "HOME"
                | "TMPDIR"
                | "LOGNAME"
                | "LANG"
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

struct StdioMcpSession {
    process_group: ProcessGroupSupervisor,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_tail: Arc<Mutex<String>>,
    stderr_task: tokio::task::JoinHandle<()>,
    negotiated_protocol_version: Option<String>,
    ingress: IngressBudget,
}

#[cfg(target_os = "linux")]
fn apply_stdio_process_limits() -> std::io::Result<()> {
    for (resource, limit) in [
        (libc::RLIMIT_NOFILE, STDIO_RLIMIT_NOFILE),
        (libc::RLIMIT_CORE, 0),
    ] {
        let value = libc::rlimit {
            rlim_cur: limit,
            rlim_max: limit,
        };
        if unsafe { libc::setrlimit(resource, &value) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

impl StdioMcpSession {
    async fn spawn(
        app: &InstalledApplication,
        injection: &CredentialInjection,
        redaction: &RedactionRegistry,
        deadline: &Deadline,
    ) -> Result<Self, McpAppError> {
        let command = app
            .command
            .as_deref()
            .ok_or_else(|| invalid_config("stdio application is missing its command"))?;
        let resolved = crate::mcp_provisioned::resolve_canonical_npx(command, &app.args);
        let command = resolved
            .as_ref()
            .map(|wiring| wiring.command.as_str())
            .unwrap_or(command);
        let args = resolved
            .as_ref()
            .map(|wiring| wiring.args.as_slice())
            .unwrap_or(&app.args);
        validate_stdio_command(command, args)?;
        for key in injection.env.keys() {
            validate_env_key(key).map_err(invalid_config)?;
        }
        #[cfg(target_os = "macos")]
        macos::validate_credentials(&injection.env).map_err(invalid_config)?;
        let command = command.to_owned();
        let args = args.to_vec();
        let allow_network = app.allow_stdio_network;
        let plan = tokio::time::timeout(
            deadline.remaining()?,
            tokio::task::spawn_blocking(move || {
                build_stdio_sandbox_plan(&command, &args, allow_network)
            }),
        )
        .await
        .map_err(|_| timeout_error("timed out while planning the stdio MCP sandbox"))?
        .map_err(|_| transport_error(redaction, "failed to plan the stdio MCP sandbox"))?
        .map_err(|message| {
            if let Some(wiring) = resolved.filter(|_| cfg!(target_os = "linux")) {
                return transport_error(
                    redaction,
                    format!(
                        "{message}. Provision {} on the daemon host with `{}`.",
                        wiring.package_spec,
                        crate::mcp_provisioned::MCP_STDIO_PROVISION_COMMAND
                    ),
                );
            }
            transport_error(redaction, message)
        })?;
        let mut process = Command::new(&plan.program);
        #[cfg(target_os = "linux")]
        let credential_fd =
            crate::mcp_stdio_sandbox::pass_app_environment(&mut process, &injection.env).map_err(
                |_| transport_error(redaction, "failed to prepare sandbox credential descriptor"),
            )?;
        process
            .args(&plan.args)
            .current_dir("/")
            .env_clear()
            .envs(&plan.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        process.process_group(0);
        #[cfg(target_os = "linux")]
        unsafe {
            process.pre_exec(apply_stdio_process_limits);
        }
        #[cfg(target_os = "macos")]
        macos::restrict_child(&mut process).map_err(|_| {
            transport_error(
                redaction,
                "unable to enforce macOS stdio MCP resource limits",
            )
        })?;
        deadline.remaining()?;
        let spawned = ProcessGroupSupervisor::spawn(&mut process);
        #[cfg(target_os = "linux")]
        drop(credential_fd);
        let mut process_group = spawned.map_err(|err| {
            #[cfg(target_os = "linux")]
            let hint = "verify Bubblewrap user namespaces are permitted";
            #[cfg(target_os = "macos")]
            let hint = "verify system Seatbelt and process limits are available";
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let hint = "unsupported sandbox";
            transport_error(
                redaction,
                format!("failed to spawn sandboxed stdio MCP application; {hint}: {err}"),
            )
        })?;
        #[cfg(target_os = "macos")]
        tokio::time::timeout(
            deadline.remaining()?,
            macos::pass_app_environment(process_group.child_mut(), &injection.env),
        )
        .await
        .map_err(|_| timeout_error("timed out starting the macOS stdio MCP sandbox"))?
        .map_err(|_| {
            transport_error(
                redaction,
                "macOS Seatbelt bootstrap failed. Execution refused.",
            )
        })?;
        let stdin =
            process_group.child_mut().stdin.take().ok_or_else(|| {
                transport_error(redaction, "stdio child stdin pipe was unavailable")
            })?;
        let stdout =
            process_group.child_mut().stdout.take().ok_or_else(|| {
                transport_error(redaction, "stdio child stdout pipe was unavailable")
            })?;
        let mut stderr =
            process_group.child_mut().stderr.take().ok_or_else(|| {
                transport_error(redaction, "stdio child stderr pipe was unavailable")
            })?;
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_task = if cfg!(target_os = "macos") && !injection.env.is_empty() {
            // A tail cut mid-credential can defeat exact-value redaction.
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            })
        } else {
            tokio::spawn(read_stdio_stderr(stderr, Arc::clone(&stderr_tail)))
        };
        Ok(Self {
            process_group,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_tail,
            stderr_task,
            negotiated_protocol_version: None,
            ingress: IngressBudget::new(MAX_TRANSPORT_INGRESS_BYTES),
        })
    }

    fn stderr_tail(&self, redaction: &RedactionRegistry) -> String {
        let tail = self.stderr_tail.lock().expect("stdio stderr tail");
        bounded_redacted_text(redaction, tail.as_str())
    }

    async fn shutdown(&mut self, deadline: &Deadline) {
        if let Some(stdin) = self.stdin.take() {
            drop(stdin);
        }
        let remaining = deadline.remaining_duration();
        if remaining.is_zero() {
            self.process_group
                .terminate(Duration::ZERO, Duration::ZERO)
                .await;
        } else {
            let grace = remaining.min(Duration::from_millis(100));
            let reap = remaining.saturating_sub(grace).min(Duration::from_secs(2));
            let termination = self.process_group.terminate(grace, reap);
            if tokio::time::timeout(remaining, termination).await.is_err() {
                self.process_group
                    .terminate(Duration::ZERO, Duration::ZERO)
                    .await;
            }
        }
        self.stderr_task.abort();
    }
}

impl Drop for StdioMcpSession {
    fn drop(&mut self) {
        if let Some(stdin) = self.stdin.take() {
            drop(stdin);
        }
        self.stderr_task.abort();
    }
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

async fn read_stdio_line_bounded(
    session: &mut StdioMcpSession,
    deadline: &Deadline,
    redaction: &RedactionRegistry,
    method: &str,
) -> Result<Option<Vec<u8>>, McpAppError> {
    let mut bytes = Vec::new();
    loop {
        let remaining = deadline.remaining()?;
        let available = match tokio::time::timeout(remaining, session.stdout.fill_buf()).await {
            Err(_) => {
                return Err(timeout_error(format!(
                    "timed out waiting for stdio MCP response to {method}"
                )))
            }
            Ok(Ok(available)) => available,
            Ok(Err(err)) => {
                return Err(transport_error(
                    redaction,
                    format!("stdio framing read failed: {err}"),
                ))
            }
        };
        if available.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            return Ok(Some(bytes));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let chunk_len = newline.map(|index| index + 1).unwrap_or(available.len());
        if bytes.len().saturating_add(chunk_len) > MAX_STDIO_LINE_BYTES {
            return Err(transport_error(
                redaction,
                format!("stdio framing line exceeded {MAX_STDIO_LINE_BYTES} bytes"),
            ));
        }
        consume_ingress(&mut session.ingress, chunk_len, redaction)?;
        bytes
            .try_reserve_exact(chunk_len)
            .map_err(|_| transport_error(redaction, "stdio framing allocation failed"))?;
        bytes.extend_from_slice(&available[..chunk_len]);
        session.stdout.consume(chunk_len);
        if newline.is_some() {
            return Ok(Some(bytes));
        }
    }
}

async fn handle_stdio_jsonrpc_envelope(
    session: &mut StdioMcpSession,
    envelope: JsonRpcEnvelope,
    expected_id: u64,
    deadline: &Deadline,
    redaction: &RedactionRegistry,
) -> Result<Option<Value>, McpAppError> {
    let mut control_responses = Vec::new();
    let mut matched = None;
    for message in &envelope.messages {
        match classify_jsonrpc_message(message)
            .map_err(|message| protocol_error(redaction, message))?
        {
            JsonRpcMessageKind::Request { id, method } => {
                control_responses.push(server_initiated_control_response(method, id));
            }
            JsonRpcMessageKind::Notification => {}
            JsonRpcMessageKind::Response => {
                if message.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    if matched.is_some() {
                        return Err(protocol_error(
                            redaction,
                            "MCP response contained duplicate matching JSON-RPC response ids",
                        ));
                    }
                    matched = Some(extract_jsonrpc_result(message, expected_id, redaction)?);
                }
            }
        }
    }
    if let Some(payload) = grouped_control_responses(control_responses, envelope.batched) {
        write_stdio_message(session, &payload, deadline, redaction).await?;
    }
    Ok(matched)
}

struct StdioRpcOutcome {
    result: Value,
}

async fn stdio_rpc(
    session: &mut StdioMcpSession,
    id: u64,
    method: &str,
    params: Value,
    deadline: &Deadline,
    redaction: &RedactionRegistry,
) -> Result<StdioRpcOutcome, McpAppError> {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    write_stdio_message(session, &payload, deadline, redaction).await?;
    loop {
        let Some(bytes) = read_stdio_line_bounded(session, deadline, redaction, method).await?
        else {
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
        };
        if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        let value = serde_json::from_slice::<Value>(&bytes).map_err(|err| {
            protocol_error(
                redaction,
                format!("stdio MCP server emitted invalid JSON-RPC: {err}"),
            )
        })?;
        let envelope = parse_jsonrpc_envelope(
            value,
            jsonrpc_batches_allowed(session.negotiated_protocol_version.as_deref()),
        )
        .map_err(|message| protocol_error(redaction, message))?;
        if let Some(result) =
            handle_stdio_jsonrpc_envelope(session, envelope, id, deadline, redaction).await?
        {
            return Ok(StdioRpcOutcome { result });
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
    let deadline = Deadline::new(timeout);
    let mut session = StdioMcpSession::spawn(app, &injection, &redaction, &deadline).await?;
    let result = async {
        let initialize = stdio_rpc(
            &mut session,
            1,
            "initialize",
            initialize_params(),
            &deadline,
            &redaction,
        )
        .await?
        .result;
        let negotiated = validate_negotiated_protocol_version(&initialize, &redaction)?;
        session.negotiated_protocol_version = Some(negotiated);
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
    session.shutdown(&deadline).await;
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
    let deadline = Deadline::new(timeout);
    let mut session = StdioMcpSession::spawn(app, &injection, &redaction, &deadline).await?;
    let result = async {
        let initialize = stdio_rpc(
            &mut session,
            1,
            "initialize",
            initialize_params(),
            &deadline,
            &redaction,
        )
        .await?
        .result;
        let negotiated = validate_negotiated_protocol_version(&initialize, &redaction)?;
        session.negotiated_protocol_version = Some(negotiated);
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
        .await?
        .result;
        let result = redaction.redact_json(&result);
        Ok::<_, McpAppError>(bounded_tool_call_result(result))
    }
    .await;
    session.shutdown(&deadline).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "LD_DEBUG",
            "XDG_CONFIG_HOME",
            "TMPDIR",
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
    fn tool_metadata_is_persisted_but_invalid_or_oversized_metadata_fails_closed() {
        let redaction = RedactionRegistry::new();
        let valid = json!({"tools":[{
            "name":"read",
            "inputSchema":{"type":"object"},
            "outputSchema":{"type":"object"},
            "annotations":{"readOnlyHint":true,"title":"Read"}
        }]});
        let (tools, _) = parse_tool_summaries(&valid, &redaction, 10).unwrap();
        assert_eq!(
            tools[0].annotations.as_ref().unwrap()["readOnlyHint"],
            json!(true)
        );
        assert!(tools[0].output_schema.is_some());

        for bad in [
            json!({"tools":[{"name":"x","annotations":[]}]}),
            json!({"tools":[{"name":"x","annotations":{"readOnlyHint":"yes"}}]}),
            json!({"tools":[{"name":"x","outputSchema":[]}]}),
            json!({"tools":[{"name":"x","inputSchema":{"type":"object","padding":"p".repeat(33_000)}}]}),
        ] {
            assert!(parse_tool_summaries(&bad, &redaction, 10).is_err());
        }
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

    #[test]
    fn jsonrpc_batches_are_version_gated_bounded_and_must_not_mix_calls_with_responses() {
        let calls = json!([
            {"jsonrpc":"2.0","id":"ping","method":"ping"},
            {"jsonrpc":"2.0","method":"notifications/progress","params":{}}
        ]);
        assert!(parse_jsonrpc_envelope(calls.clone(), true).unwrap().batched);
        assert!(parse_jsonrpc_envelope(calls, false).is_err());
        assert!(parse_jsonrpc_envelope(json!([]), true).is_err());
        assert!(parse_jsonrpc_envelope(
            json!([
                {"jsonrpc":"2.0","id":"ping","method":"ping"},
                {"jsonrpc":"2.0","id":2,"result":{}}
            ]),
            true,
        )
        .is_err());
        let oversized = Value::Array(
            (0..=MAX_JSONRPC_BATCH_MESSAGES)
                .map(|index| json!({"jsonrpc":"2.0","method":"notifications/test","params":index}))
                .collect(),
        );
        assert!(parse_jsonrpc_envelope(oversized, true).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn deadline_test_stdio_app(command: &str) -> InstalledApplication {
        let now = chrono::Utc::now();
        InstalledApplication {
            id: "deadline-test".into(),
            slug: Some("deadline-test".into()),
            name: "Deadline test".into(),
            tagline: "test".into(),
            category: "coding".into(),
            transport: ApplicationTransport::Stdio,
            allow_stdio_network: false,
            url: None,
            command: Some(command.into()),
            args: vec![],
            auth_kind: opensui_protocol::ApplicationAuthKind::None,
            credential_keys: vec![],
            header_prefixes: BTreeMap::new(),
            has_credentials: false,
            enabled: true,
            status: opensui_protocol::ApplicationStatus::NotTested,
            agent_access_mode: opensui_protocol::ApplicationAgentAccessMode::AllAgents,
            allowed_agent_ids: vec![],
            discovered_tools: vec![],
            last_probed_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn stdio_public_deadline_includes_response_wait_and_process_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("silent-mcp.sh");
        crate::test_support::write_executable_file(
            &script,
            "#!/bin/sh\nwhile IFS= read -r line; do :; done\n",
            0o700,
        )
        .unwrap();
        let app = deadline_test_stdio_app(&script.to_string_lossy());
        let injection = CredentialInjection {
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
        };
        let start = Instant::now();
        let err = probe_stdio_application(
            &app,
            injection,
            RedactionRegistry::new(),
            Duration::from_millis(150),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, McpAppError::Timeout(_)), "{err}");
        assert!(
            start.elapsed() < Duration::from_millis(900),
            "deadline cleanup blocked beyond the public operation budget: {:?}",
            start.elapsed()
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_stdio_reaps_a_running_server_on_shutdown_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("busy-mcp.sh");
        crate::test_support::write_executable_file(
            &script,
            "#!/bin/bash\nprintf '%s\\n' \"$$\"\nwhile :; do :; done\n",
            0o700,
        )
        .unwrap();
        let app = deadline_test_stdio_app(script.to_str().unwrap());
        let injection = partition_credentials(&app, &BTreeMap::new()).unwrap();
        for cancel in [false, true] {
            let deadline = Deadline::new(Duration::from_secs(5));
            let mut session =
                StdioMcpSession::spawn(&app, &injection, &RedactionRegistry::new(), &deadline)
                    .await
                    .unwrap();
            let mut line = String::new();
            tokio::time::timeout(
                deadline.remaining().unwrap(),
                session.stdout.read_line(&mut line),
            )
            .await
            .unwrap()
            .unwrap();
            let pid: i32 = line.trim().parse().unwrap();
            assert_eq!(Some(pid as u32), session.process_group.child_mut().id());
            if !cancel {
                session.shutdown(&deadline).await;
            }
            drop(session);
            tokio::time::timeout(Duration::from_secs(2), async {
                while unsafe { libc::kill(pid, 0) } == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::ESRCH)
                );
            })
            .await
            .expect("server still alive after session teardown");
        }
    }

    #[cfg(target_os = "linux")]
    fn unix_process_still_alive(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !stat.contains(") Z"),
            Err(_) => false,
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn process_group_supervisor_kills_grandchildren_before_reaping_the_leader() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("grandchild.pid");
        let script_path = dir.path().join("hang.sh");
        let script = format!(
            "#!/bin/sh
sleep 30 &
echo $! > '{}'
while :; do sleep 1; done
",
            pid_path.display()
        );
        crate::test_support::write_executable_file(&script_path, &script, 0o700).unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .arg(&script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut supervisor = ProcessGroupSupervisor::spawn(&mut command).unwrap();
        for _ in 0..20 {
            if pid_path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pid: i32 = std::fs::read_to_string(&pid_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        supervisor
            .terminate(Duration::ZERO, Duration::from_secs(2))
            .await;
        let mut reaped_or_dead = false;
        for _ in 0..40 {
            if !unix_process_still_alive(pid) {
                reaped_or_dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(reaped_or_dead, "grandchild process {pid} survived");
    }
}
