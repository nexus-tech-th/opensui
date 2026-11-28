use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use opensui_engine::orchestrator::EngineMcpBackend;
use opensui_engine::OrchestratorEngine;
use opensui_mcp::{JsonRpcRequest, McpServer};
use opensui_protocol::{CreateAgentRequest, CreatedBy, DelegateTaskRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;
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
    let mcp = McpServer::new(
        engine.mcp_sessions().clone(),
        Arc::new(EngineMcpBackend(Arc::clone(&engine))),
    );
    let state = AppState { engine, mcp };

    let router = Router::new()
        .route("/health", get(health))
        .route("/api/providers", get(list_providers))
        .route("/api/agents", get(list_agents).post(create_agent))
        .route("/api/threads", get(list_threads).post(create_thread))
        .route(
            "/api/threads/{thread_id}/messages",
            get(list_messages).post(send_message),
        )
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
        .route(
            "/api/forge/webhooks/{trigger_id}",
            post(ingest_forge_webhook),
        )
        .route("/api/sandbox/capabilities", get(sandbox_capabilities))
        .route("/api/connect/pair", post(start_connect_pairing))
        .route("/api/connect/devices", get(list_connect_devices))
        .route(
            "/api/connect/devices/{device_id}/revoke",
            post(revoke_connect_device),
        )
        .route("/api/oauth-tunnel/start", post(start_oauth_tunnel))
        .route("/api/oauth-tunnel/callback", post(oauth_tunnel_callback))
        .route("/routines/{filename}", get(routine_ics_feed))
        .route("/mcp", post(handle_mcp))
        .route("/ws", get(ws_upgrade))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    if let Some(dist) = web_dist_dir() {
        router.fallback_service(
            ServeDir::new(&dist).fallback(ServeFile::new(dist.join("index.html"))),
        )
    } else {
        router
    }
}

fn web_dist_dir() -> Option<PathBuf> {
    let candidate = std::env::var("OPENSUI_WEB_DIST")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./apps/web-ui/dist"));
    candidate.join("index.html").is_file().then_some(candidate)
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "service": "opensui-server",
        "version": env!("CARGO_PKG_VERSION"),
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
    let thread = state
        .engine
        .create_root_thread(&body.agent_id, &body.title, body.repo_path.as_deref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok((StatusCode::CREATED, Json(thread)))
}

async fn list_messages(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let msgs = state
        .engine
        .db()
        .list_messages(&thread_id, 0, 200)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(msgs))
}

#[derive(Deserialize)]
struct SendMessageBody {
    content: String,
    #[serde(default)]
    fresh_context: bool,
}

async fn send_message(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let reply = state
        .engine
        .execute_turn(
            &thread_id,
            &body.content,
            CreatedBy::User,
            body.fresh_context,
        )
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(reply))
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
    state
        .engine
        .db()
        .resolve_attention_item(&attention_id, payload)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(
        json!({ "resolved": true, "attention_id": attention_id }),
    ))
}

type ApiResult<T> = Result<T, (StatusCode, String)>;

fn api_err(state: &AppState, err: impl std::fmt::Display) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        state.engine.redaction().redact_text(&err.to_string()),
    )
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
    let resp = state.mcp.handle_rpc(token, rpc).await;
    Json(resp)
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.engine.subscribe_ws();

    let send_task = tokio::spawn(async move {
        while let Ok(ev) = rx.recv().await {
            if let Ok(text) = serde_json::to_string(&ev) {
                if sender.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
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
