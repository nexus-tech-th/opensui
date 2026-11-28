use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use opensui_engine::orchestrator::EngineMcpBackend;
use opensui_engine::OrchestratorEngine;
use opensui_mcp::{JsonRpcRequest, McpServer};
use opensui_protocol::{CreateAgentRequest, CreatedBy, DelegateTaskRequest};
use serde::Deserialize;
use serde_json::json;
use tower_http::cors::CorsLayer;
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

    Router::new()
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
        .route("/api/threads/{thread_id}/delegations", get(list_delegations))
        .route("/api/threads/{thread_id}/checkpoints", get(list_checkpoints))
        .route("/api/attention", get(list_attention))
        .route("/api/attention/{attention_id}/resolve", post(resolve_attention))
        .route("/mcp", post(handle_mcp))
        .route("/ws", get(ws_upgrade))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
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

async fn list_agents(State(state): State<AppState>) -> Result<impl IntoResponse, (StatusCode, String)> {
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

async fn list_threads(State(state): State<AppState>) -> Result<impl IntoResponse, (StatusCode, String)> {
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
        .execute_turn(&thread_id, &body.content, CreatedBy::User, body.fresh_context)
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

async fn list_attention(State(state): State<AppState>) -> Result<impl IntoResponse, (StatusCode, String)> {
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
    Ok(Json(json!({ "resolved": true, "attention_id": attention_id })))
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
