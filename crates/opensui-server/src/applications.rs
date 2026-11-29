use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use opensui_engine::applications::{
    ApplicationToolGrantSnapshot, CreateApplicationInput, UpdateApplicationInput,
};
use opensui_engine::EngineError;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{api_err, ApiResult, AppState};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/applications", get(list).post(install))
        .route(
            "/api/applications/{id}",
            get(show).patch(update).delete(uninstall),
        )
        .route(
            "/api/applications/{id}/agent-tools",
            get(agent_tools).put(set_agent_tools),
        )
        .route("/api/applications/{id}/probe", post(probe))
        .route("/api/applications/{id}/call", post(call))
}

// Axum's default JSON diagnostic can quote the submitted field value. Only the
// HTTP status and a static message cross this boundary for application inputs.
fn input<T>(body: Result<Json<T>, JsonRejection>) -> ApiResult<T> {
    body.map(|Json(value)| value)
        .map_err(|err| (err.status(), "Invalid application request body".into()))
}

fn mutation_error(state: &AppState, error: EngineError) -> (StatusCode, String) {
    if let EngineError::Conflict(message) = error {
        return (
            StatusCode::CONFLICT,
            state.engine.redaction().redact_text(&message),
        );
    }
    api_err(state, error)
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let applications = state
        .engine
        .db()
        .list_applications()
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(
        json!({"applications": applications, "catalog": state.engine.application_catalog().await}),
    ))
}

async fn install(
    State(state): State<AppState>,
    body: Result<Json<CreateApplicationInput>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let application = state
        .engine
        .create_application(input(body)?)
        .await
        .map_err(|e| mutation_error(&state, e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"application": application})),
    ))
}

async fn show(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let application = state
        .engine
        .db()
        .get_application(&id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({"application": application})))
}

async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<UpdateApplicationInput>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let body = input(body)?;
    if body.base_revision.is_none() {
        return Err((
            StatusCode::PRECONDITION_REQUIRED,
            "Send the application's current updated_at as base_revision.".into(),
        ));
    }
    let application = state
        .engine
        .update_application(&id, body)
        .await
        .map_err(|e| mutation_error(&state, e))?;
    Ok(Json(json!({"application": application})))
}

async fn uninstall(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let deleted = state
        .engine
        .delete_application(&id)
        .await
        .map_err(|e| api_err(&state, e))?;
    if !deleted {
        return Err((StatusCode::NOT_FOUND, "Application not found".into()));
    }
    Ok(Json(json!({"deleted": true, "application_id": id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentToolGrants {
    tools: Vec<String>,
    if_current: Option<ApplicationToolGrantSnapshot>,
}

async fn agent_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let tools = state
        .engine
        .application_agent_tools(&id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(json!({ "tools": tools })))
}

async fn set_agent_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<AgentToolGrants>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let body = input(body)?;
    let tools = state
        .engine
        .set_application_agent_tools_if_unchanged(&id, body.tools, body.if_current.as_ref())
        .await
        .map_err(|e| mutation_error(&state, e))?;
    Ok(Json(json!({ "tools": tools })))
}

async fn probe(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (application, summary) = state
        .engine
        .probe_application(&id)
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(
        json!({"tools": application.discovered_tools, "application": application, "summary": summary}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolCall {
    tool_name: String,
    #[serde(default)]
    arguments: Map<String, Value>,
}

async fn call(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ToolCall>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let call = input(body)?;
    let outcome = state
        .engine
        .call_application_tool(&id, &call.tool_name, Value::Object(call.arguments))
        .await
        .map_err(|e| api_err(&state, e))?;
    Ok(Json(
        json!({"tool_name": call.tool_name, "result": outcome.result, "is_error": outcome.is_error}),
    ))
}
