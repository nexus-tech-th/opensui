use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, patch, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use opensui_engine::orchestrator::EngineMcpBackend;
use opensui_engine::OrchestratorEngine;
use opensui_mcp::{JsonRpcRequest, McpServer};
use opensui_protocol::{
    AgentStatus, CreateAgentRequest, CreatedBy, DelegateTaskRequest, QueueMode, WorkState,
    WsServerEvent,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub engine: Arc<OrchestratorEngine>,
    pub mcp: McpServer,
}

pub async fn serve(
    bind: std::net::SocketAddr,
    engine: Arc<OrchestratorEngine>,
) -> Result<(), std::io::Error> {
    let router = build_router(engine);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!("OpenSUI (水) daemon listening on http://{bind}");
    axum::serve(listener, router).await
}

pub fn build_router(engine: Arc<OrchestratorEngine>) -> Router {
    build_router_with_web_dist(engine, web_dist_dir())
}

pub fn build_router_with_web_dist(
    engine: Arc<OrchestratorEngine>,
    web_dist: Option<PathBuf>,
) -> Router {
    let mcp = McpServer::new(
        engine.mcp_sessions().clone(),
        Arc::new(EngineMcpBackend(Arc::clone(&engine))),
    );
    let state = AppState { engine, mcp };

    let mut router = Router::new()
        .route("/health", get(health))
        .route("/api/providers", get(list_providers))
        .route("/api/agents", get(list_agents).post(create_agent))
        .route("/api/agents/pause-all", post(pause_all_agents))
        .route("/api/agents/{agent_id}", patch(update_agent))
        .route("/api/threads", get(list_threads).post(create_thread))
        .route(
            "/api/threads/{thread_id}/messages",
            get(list_messages).post(send_message),
        )
        .route("/api/threads/{thread_id}/fork", post(fork_thread))
        .route("/api/threads/{thread_id}/compact", post(compact_thread))
        .route("/api/threads/{thread_id}/delegate", post(delegate_task))
        .route(
            "/api/threads/{thread_id}/delegations",
            get(list_delegations),
        )
        .route(
            "/api/threads/{thread_id}/checkpoints",
            get(list_checkpoints),
        )
        .route("/api/attention", get(list_attention))
        .route(
            "/api/attention/{attention_id}/resolve",
            post(resolve_attention),
        )
        .route("/api/missions", get(list_missions).post(create_mission))
        .route("/api/missions/{mission_id}", get(get_mission))
        .route("/api/missions/{mission_id}/pause", post(pause_mission))
        .route("/api/missions/{mission_id}/resume", post(resume_mission))
        .route("/api/playbooks", get(list_playbooks).post(create_playbook))
        .route("/api/quota/limits", get(quota_limits))
        .route("/api/quota/snapshots", post(ingest_quota_snapshot))
        .route("/api/quota/costs", get(quota_costs))
        .route("/api/router/route", post(route_task))
        .route("/api/knowledge/directives", get(list_knowledge_directives))
        .route("/api/knowledge/scan", post(scan_knowledge_directives))
        .route("/api/index/context-pack", post(build_context_pack))
        .route("/api/forge/prs", get(list_forge_prs).post(track_forge_pr))
        .route("/api/forge/prs/{pr_id}/guide", get(read_pr_guide))
        .route("/api/forge/prs/{pr_id}/review", post(review_forge_pr))
        .route("/api/delegations/{task_id}/cancel", post(cancel_delegation))
        .route(
            "/api/forge/webhooks/{trigger_id}",
            post(ingest_forge_webhook),
        )
        .route("/api/sandbox/capabilities", get(sandbox_capabilities))
        .route("/api/connect/pair", post(start_connect_pairing))
        .route("/api/connect/pair/complete", post(complete_connect_pairing))
        .route("/api/secrets", post(create_secret))
        .route("/api/connect/devices", get(list_connect_devices))
        .route(
            "/api/connect/devices/{device_id}/revoke",
            post(revoke_connect_device),
        )
        .route("/api/oauth-tunnel/start", post(start_oauth_tunnel))
        .route("/api/oauth-tunnel/callback", post(oauth_tunnel_callback))
        .route("/api/{*rest}", any(api_not_found))
        .route("/routines/{filename}", get(routine_ics_feed))
        .route("/mcp", post(handle_mcp))
        .route("/ws", get(ws_upgrade));

    if let Some(dist) = web_dist {
        router = router.fallback_service(
            ServeDir::new(&dist).fallback(ServeFile::new(dist.join("index.html"))),
        );
    }

    router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            loopback_security_middleware,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn api_not_found() -> Response {
    json_error(StatusCode::NOT_FOUND, "not_found")
}

/// Loopback daemon security boundary. Host validation defeats DNS rebinding on every route;
/// Origin validation blocks cross-site browser requests even if they cannot read responses;
/// and bearer/cookie authentication makes the local control plane explicit rather than implicitly
/// trusting any process or website that can reach loopback.
async fn loopback_security_middleware(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let query = req.uri().query().unwrap_or("").to_string();
    let headers = req.headers().clone();

    if !valid_loopback_host(headers.get(header::HOST).and_then(|v| v.to_str().ok())) {
        return json_error(StatusCode::FORBIDDEN, "forbidden_host");
    }

    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let tauri_origin = origin.as_deref().filter(|o| is_tauri_origin(o));

    let origin_sensitive = path.starts_with("/api/")
        || path == "/ws"
        || path == "/mcp"
        || path.starts_with("/routines/")
        || path == "/health";
    if origin_sensitive {
        if let Some(orig) = origin.as_deref() {
            if !valid_loopback_origin(orig) {
                return json_error(StatusCode::FORBIDDEN, "forbidden_origin");
            }
        }
        if method == Method::OPTIONS {
            return match tauri_origin {
                Some(orig) => tauri_preflight_response(orig),
                None => json_error(StatusCode::FORBIDDEN, "forbidden_origin"),
            };
        }
    }

    let auth_required =
        path.starts_with("/api/") || path == "/ws" || path.starts_with("/routines/");
    if auth_required && !has_valid_daemon_auth(&headers, &query, state.engine.daemon_token()) {
        let mut resp = json_error(StatusCode::UNAUTHORIZED, "unauthorized");
        if let Some(orig) = tauri_origin {
            attach_tauri_cors_headers(&mut resp, orig);
        }
        return resp;
    }

    let mut response = next.run(req).await;

    // Unknown API paths must be machine-readable 404s, never the SPA shell with status 200.
    if path.starts_with("/api/") && response.status() == StatusCode::NOT_FOUND {
        response = json_error(StatusCode::NOT_FOUND, "not_found");
    }

    if origin_sensitive {
        if let Some(orig) = tauri_origin {
            attach_tauri_cors_headers(&mut response, orig);
        }
    }

    // The same-origin loopback PWA receives an HttpOnly SameSite cookie. This keeps browser UX
    // seamless without putting the bearer token in JavaScript-readable storage or letting a
    // foreign origin use ambient authority.
    if method == Method::GET
        && path == "/"
        && response.status().is_success()
        && !headers.contains_key(header::ORIGIN)
    {
        let cookie = format!(
            "opensui_session={}; HttpOnly; SameSite=Strict; Path=/",
            state.engine.daemon_token()
        );
        if let Ok(value) = cookie.parse() {
            response.headers_mut().insert(header::SET_COOKIE, value);
        }
    }
    response
}

fn json_error(status: StatusCode, code: &'static str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn valid_loopback_host(host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let host = host.trim();
    if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]" {
        return true;
    }
    if let Some((name, port)) = host.rsplit_once(':') {
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            return name.eq_ignore_ascii_case("localhost")
                || name == "127.0.0.1"
                || name == "[::1]";
        }
    }
    false
}

fn is_tauri_origin(origin: &str) -> bool {
    matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    )
}

fn attach_tauri_cors_headers(resp: &mut Response, origin: &str) {
    if let Ok(val) = origin.parse() {
        resp.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
    }
    resp.headers_mut()
        .insert(header::VARY, header::HeaderValue::from_static("Origin"));
}

fn tauri_preflight_response(origin: &str) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    attach_tauri_cors_headers(&mut resp, origin);
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::HeaderValue::from_static("GET, POST, PATCH, DELETE, OPTIONS"),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::HeaderValue::from_static("authorization, content-type, x-opensui-token"),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_MAX_AGE,
        header::HeaderValue::from_static("600"),
    );
    resp
}

fn valid_loopback_origin(origin: &str) -> bool {
    if is_tauri_origin(origin) {
        return true;
    }
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let hostport = rest.split('/').next().unwrap_or("");
    valid_loopback_host(Some(hostport))
}

fn has_valid_daemon_auth(headers: &HeaderMap, query: &str, token: &str) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let x_token = headers.get("x-opensui-token").and_then(|v| v.to_str().ok());
    let cookie_token = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .map(str::trim)
                .find_map(|part| part.strip_prefix("opensui_session="))
        });
    let query_token = query.split('&').find_map(|part| {
        let (k, v) = part.split_once('=')?;
        (k == "token").then_some(v)
    });
    [bearer, x_token, cookie_token, query_token]
        .into_iter()
        .flatten()
        .any(|candidate| constant_time_eq(candidate.as_bytes(), token.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn web_dist_dir() -> Option<PathBuf> {
    let candidate = std::env::var("OPENSUI_WEB_DIST")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./apps/web-ui/dist"));
    candidate.join("index.html").is_file().then_some(candidate)
}

async fn update_agent(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(patch): Json<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agent = state
        .engine
        .db()
        .update_agent(&agent_id, &patch)
        .await
        .map_err(|e| api_err(&state, e))?;
    state
        .engine
        .broadcast_ws(WsServerEvent::AgentStatusChanged {
            agent_id: agent.id.clone(),
            status: agent.status,
            active_children: 0,
        });
    Ok(Json(agent))
}

async fn pause_all_agents(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agents = state
        .engine
        .db()
        .list_agents()
        .await
        .map_err(|e| api_err(&state, e))?;
    let mut paused_count = 0u32;
    for agent in agents {
        if !matches!(agent.status, AgentStatus::Paused) {
            state
                .engine
                .db()
                .update_agent_status(&agent.id, AgentStatus::Paused)
                .await
                .map_err(|e| api_err(&state, e))?;
            state
                .engine
                .broadcast_ws(WsServerEvent::AgentStatusChanged {
                    agent_id: agent.id,
                    status: AgentStatus::Paused,
                    active_children: 0,
                });
            paused_count += 1;
        }
    }
    Ok(Json(json!({ "paused_count": paused_count })))
}

async fn fork_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let title = body.get("title").and_then(Value::as_str);
    let value = state
        .engine
        .transfer_thread("fork", &thread_id, None, title)
        .await
        .map_err(|e| api_err(&state, e))?;
    let forked_id = value
        .get("forked_thread_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "fork missing thread id".to_string(),
            )
        })?;
    let thread = state
        .engine
        .db()
        .get_thread(forked_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(thread)))
}

async fn get_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .get_mission_summary(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn review_forge_pr(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let decision = body.get("decision").and_then(Value::as_str).unwrap_or("");
    let comment = body.get("comment").and_then(Value::as_str);
    state
        .engine
        .review_forge_pr(&id, decision, comment)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn cancel_delegation(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let reason = body.get("reason").and_then(Value::as_str);
    let cancelled = state
        .engine
        .cancel_delegated_task_cascade(&task_id, reason)
        .await
        .map_err(|e| api_err(&state, e))?;
    let task = state
        .engine
        .db()
        .get_delegated_task(&task_id)
        .await
        .map_err(|e| api_err(&state, e))?;
    state
        .engine
        .broadcast_ws(WsServerEvent::DelegationUpdated { task });
    Ok(Json(
        json!({ "cancelled": true, "cancelled_task_ids": cancelled }),
    ))
}

async fn complete_connect_pairing(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .complete_connect_pairing(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_secret(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let name = body.get("name").and_then(Value::as_str).unwrap_or("");
    let value = body.get("value").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() || value.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "secret name and value are required".into(),
        ));
    }
    let thread_id = body
        .get("scope_thread_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let agent_id = if let Some(tid) = &thread_id {
        state
            .engine
            .db()
            .get_thread(tid)
            .await
            .map_err(|e| api_err(&state, e))?
            .agent_id
    } else {
        "system".to_string()
    };
    let scope = opensui_vault::SecretScope {
        thread_id: thread_id.clone().unwrap_or_else(|| "system".into()),
        agent_id,
        label: name.to_string(),
    };
    let secret_ref = state
        .engine
        .vault()
        .store_secret(scope, value, chrono::Duration::days(30), false)
        .map_err(|e| api_err(&state, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "secret_ref": secret_ref,
            "name": name,
        })),
    ))
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "service": "opensui-server",
        "version": env!("CARGO_PKG_VERSION"),
        "auth_required": true,
    }))
}

async fn list_providers(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.engine.providers().list_capabilities())
}

async fn list_agents(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agents = state
        .engine
        .db()
        .list_agents()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(agents))
}

async fn create_agent(
    State(state): State<AppState>,
    Json(req): Json<CreateAgentRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let agent = state
        .engine
        .create_agent(req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok((StatusCode::CREATED, Json(agent)))
}

#[derive(Deserialize)]
struct CreateThreadBody {
    agent_id: String,
    title: String,
    repo_path: Option<String>,
    parent_thread_id: Option<String>,
}

async fn list_threads(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let threads = state
        .engine
        .db()
        .list_threads(None)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(threads))
}

async fn create_thread(
    State(state): State<AppState>,
    Json(body): Json<CreateThreadBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    if let Some(parent) = body.parent_thread_id.as_deref() {
        let value = state
            .engine
            .transfer_thread("fork", parent, None, Some(&body.title))
            .await
            .map_err(|e| api_err(&state, e))?;
        let forked_id = value
            .get("forked_thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "fork missing thread id".to_string(),
                )
            })?;
        let thread = state
            .engine
            .db()
            .get_thread(forked_id)
            .await
            .map_err(|e| api_err(&state, e))?;
        return Ok((StatusCode::CREATED, Json(thread)).into_response());
    }
    let thread = state
        .engine
        .create_root_thread(&body.agent_id, &body.title, body.repo_path.as_deref())
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(thread)).into_response())
}

#[derive(Deserialize)]
struct MessageWindowQuery {
    after_seq: Option<i64>,
    before_seq: Option<i64>,
    limit: Option<i64>,
}

async fn list_messages(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Query(query): Query<MessageWindowQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let msgs = state
        .engine
        .db()
        .list_messages_window(
            &thread_id,
            query.after_seq,
            query.before_seq,
            query.limit.unwrap_or(200),
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(msgs))
}

#[derive(Deserialize)]
struct SendMessageBody {
    content: String,
    #[serde(default)]
    fresh_context: bool,
    mode: Option<String>,
}

async fn send_message(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let mode = body.mode.as_deref().unwrap_or("steer");
    if mode == "queue" {
        let item = state
            .engine
            .db()
            .enqueue_mailbox(
                &thread_id,
                None,
                QueueMode::Queue,
                body.fresh_context,
                CreatedBy::User,
                &state.engine.redaction().redact_text(&body.content),
                json!({}),
            )
            .await
            .map_err(|e| api_err(&state, e))?;
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({"queued": true, "mailbox_id": item.id})),
        )
            .into_response());
    }
    let fresh = body.fresh_context || mode == "restart";
    let reply = state
        .engine
        .execute_turn(&thread_id, &body.content, CreatedBy::User, fresh)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(reply).into_response())
}

async fn compact_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let bundle = state
        .engine
        .compact_thread(&thread_id)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({
        "estimated_tokens": bundle.estimated_tokens,
        "included_messages": bundle.included_messages,
        "omitted_messages": bundle.omitted_messages,
    })))
}

async fn delegate_task(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(req): Json<DelegateTaskRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let task = state
        .engine
        .spawn_delegated_task(&thread_id, req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok((StatusCode::CREATED, Json(task)))
}

async fn list_delegations(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let tasks = state
        .engine
        .db()
        .list_child_delegations(&thread_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(tasks))
}

async fn list_checkpoints(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let cps = state
        .engine
        .db()
        .list_checkpoints(&thread_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(cps))
}

async fn list_attention(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let items = state
        .engine
        .db()
        .list_open_attention_items()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(items))
}

async fn resolve_attention(
    State(state): State<AppState>,
    Path(attention_id): Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    if contains_raw_secret_field(&payload) {
        return Err((
            StatusCode::BAD_REQUEST,
            "raw secret fields are forbidden; use an opaque secret reference".into(),
        ));
    }
    let redacted = state.engine.redaction().redact_json(&payload);
    let item = state
        .engine
        .db()
        .resolve_attention_item(&attention_id, redacted.clone())
        .await
        .map_err(|e| api_err(&state, e))?;
    let _ = state
        .engine
        .audit()
        .record(
            "user",
            "owner",
            "attention.resolve",
            Some("attention_item"),
            Some(&attention_id),
            item.thread_id.as_deref(),
            Some(&item.agent_id),
            redacted,
        )
        .await;
    state.engine.broadcast_ws(WsServerEvent::AttentionResolved {
        attention_id: attention_id.clone(),
    });
    if let Some(thread_id) = &item.thread_id {
        if let Ok(thread) = state.engine.db().get_thread(thread_id).await {
            if matches!(
                thread.work_state,
                WorkState::Paused | WorkState::WaitingForChildren | WorkState::Failed
            ) {
                let _ = state
                    .engine
                    .db()
                    .update_thread_state(thread_id, WorkState::Idle)
                    .await;
            }
        }
    }
    Ok(Json(
        json!({ "resolved": true, "attention_id": attention_id, "item": item }),
    ))
}

type ApiResult<T> = Result<T, (StatusCode, String)>;

fn api_err(state: &AppState, err: impl std::fmt::Display) -> (StatusCode, String) {
    let redacted = state.engine.redaction().redact_text(&err.to_string());
    let lower = redacted.to_ascii_lowercase();
    let status = if lower.contains("unauthorized") || lower.contains("unauthenticated") {
        StatusCode::UNAUTHORIZED
    } else if lower.contains("permission")
        || lower.contains("forbidden")
        || lower.contains("outside caller scope")
        || lower.contains("traversal")
    {
        StatusCode::FORBIDDEN
    } else if lower.contains("not found") || lower.contains("notfound") {
        StatusCode::NOT_FOUND
    } else if lower.contains("already resolved")
        || lower.contains("conflict")
        || lower.contains("unique constraint")
    {
        StatusCode::CONFLICT
    } else if lower.contains("invalid")
        || lower.contains("cannot")
        || lower.contains("requires")
        || lower.contains("denied")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, redacted)
}

fn contains_raw_secret_field(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, val)| {
            let sensitive = matches!(key.as_str(), "secret" | "api_key" | "password" | "token");
            let exempt = val
                .as_str()
                .map(|s| s.starts_with("opensui-secret://") || s.starts_with("sec_"))
                .unwrap_or(false);
            (sensitive && !exempt) || contains_raw_secret_field(val)
        }),
        Value::Array(items) => items.iter().any(contains_raw_secret_field),
        _ => false,
    }
}

async fn list_missions(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_mission_summaries()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_mission(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("greenfield_build");
    let repo_path = body.get("repo_path").and_then(Value::as_str);
    let goal = body.get("goal").and_then(Value::as_str);
    let dto = state
        .engine
        .create_mission(title, mode, repo_path, goal)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn pause_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .set_mission_paused(&id, true)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn resume_mission(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .set_mission_paused(&id, false)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_playbooks(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_playbooks()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn create_playbook(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let slug = body.get("slug").and_then(Value::as_str).unwrap_or("");
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let markdown = body.get("markdown").and_then(Value::as_str).unwrap_or("");
    let dto = state
        .engine
        .create_playbook(slug, title, markdown)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn quota_limits(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .quota_limits()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn ingest_quota_snapshot(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let v = state
        .engine
        .ingest_quota_snapshot(body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(v)))
}

async fn quota_costs(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .quota_costs()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn route_task(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .route_task(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_knowledge_directives(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_knowledge_directives()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn scan_knowledge_directives(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body.get("repo_path").and_then(Value::as_str).unwrap_or(".");
    state
        .engine
        .scan_knowledge_directives(repo_path)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn build_context_pack(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let repo_path = body.get("repo_path").and_then(Value::as_str).unwrap_or("");
    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    let budget = body
        .get("token_budget")
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    state
        .engine
        .build_context_pack(repo_path, query, budget)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn list_forge_prs(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_forge_prs()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn track_forge_pr(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let dto = state
        .engine
        .track_forge_pr(&body)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn read_pr_guide(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .read_pr_guide(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn ingest_forge_webhook(
    State(state): State<AppState>,
    Path(trigger_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<impl IntoResponse> {
    let header_str = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| headers.get(*name))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let delivery_id = header_str(&["x-github-delivery", "x-delivery-id"])
        .unwrap_or_else(|| format!("delivery-{}", uuid::Uuid::new_v4().simple()));
    let signature = header_str(&["x-hub-signature-256", "x-hub-signature"]);
    let timestamp = header_str(&["x-github-timestamp", "x-timestamp"]);
    state
        .engine
        .ingest_forge_webhook(
            &trigger_id,
            &delivery_id,
            signature.as_deref(),
            timestamp.as_deref(),
            &body,
        )
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn sandbox_capabilities(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .sandbox_capabilities()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn start_connect_pairing(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    let dto = state
        .engine
        .start_connect_pairing(
            body.get("device_name").and_then(Value::as_str),
            body.get("relay_url").and_then(Value::as_str),
        )
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((StatusCode::CREATED, Json(dto)))
}

async fn list_connect_devices(State(state): State<AppState>) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .list_connect_devices()
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn revoke_connect_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .revoke_connect_device(&id)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn start_oauth_tunnel(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .oauth_tunnel_start(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn oauth_tunnel_callback(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<impl IntoResponse> {
    state
        .engine
        .oauth_tunnel_callback(&body)
        .await
        .map(Json)
        .map_err(|e| api_err(&state, e))
}

async fn routine_ics_feed(
    State(state): State<AppState>,
    Path(filename): Path<String>,
) -> ApiResult<impl IntoResponse> {
    let text = state
        .engine
        .routine_ics_feed(&filename)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok((
        [(header::CONTENT_TYPE, "text/calendar; charset=utf-8")],
        text,
    ))
}

async fn handle_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(rpc): Json<JsonRpcRequest>,
) -> impl IntoResponse {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    match state.mcp.handle_rpc_optional(token, rpc).await {
        Some(resp) => Json(resp).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.engine.subscribe_ws();

    let send_task = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if let Ok(text) = serde_json::to_string(&ev) {
                        if sender.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "websocket consumer lagged; continuing live stream");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }
    send_task.abort();
}
