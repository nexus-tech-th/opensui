use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, ExecutionRole, InteractionMode,
    RuntimeInstructionsProfile, SuiDropletConfig,
};
use opensui_server::build_router;
use opensui_vault::{RedactionRegistry, SecretBroker};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;

const API: &str = "/api/applications";
const OPERATOR: &str = "fixture-opensui-application-test-operator";
const APP_KEY: &str = "fixture-write-only-notes-key";

async fn engine(root: &Path) -> Arc<OrchestratorEngine> {
    let db = Database::connect_file(root.join("state.sqlite"))
        .await
        .unwrap();
    let redaction = RedactionRegistry::new();
    let broker = SecretBroker::new_file_backed(
        root.join("vault.key"),
        root.join("vault-secrets.json"),
        redaction.clone(),
    )
    .unwrap();
    OrchestratorEngine::new_with_security(
        db,
        ProviderRegistry::new(),
        root.join("worktrees"),
        redaction,
        None,
        None,
        None,
        Some(broker),
        Some(OPERATOR.into()),
    )
}

async fn droplet(engine: &OrchestratorEngine, root: &Path, name: &str) -> (String, String) {
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "Notes".into(),
            execution_role: ExecutionRole::Specialist,
            workspace_path: root.to_str().unwrap().into(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::FullAutoMerge,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let thread = engine
        .create_root_thread(&agent.id, name, None)
        .await
        .unwrap();
    (agent.id, thread.id)
}

async fn request(
    router: &Router,
    token: &str,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024).await.unwrap();
    assert!(
        !bytes
            .windows(APP_KEY.len())
            .any(|w| w == APP_KEY.as_bytes()),
        "raw credential in HTTP response"
    );
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

async fn operator(router: &Router, method: Method, path: &str, mut body: Value) -> Value {
    if method == Method::PATCH
        && path.starts_with("/api/applications/")
        && body.get("base_revision").is_none()
    {
        let (status, current) = request(router, OPERATOR, Method::GET, path, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        body["base_revision"] = current["application"]["updated_at"].clone();
    }
    let (status, value) = request(router, OPERATOR, method, path, body).await;
    assert!(status.is_success(), "{path} returned {status}: {value}");
    value
}

async fn mcp_tool(router: &Router, token: &str, name: &str, args: Value) -> Value {
    let (status, value) = request(
        router,
        token,
        Method::POST,
        "/mcp",
        json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name, "arguments":args}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    value
}

fn assert_artifacts_are_redacted(root: &Path) {
    for item in std::fs::read_dir(root).unwrap() {
        let entry = item.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            assert_artifacts_are_redacted(&path);
        } else if kind.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(APP_KEY.len())
                    .any(|window| window == APP_KEY.as_bytes()),
                "raw credential in {}",
                path.display()
            );
        }
    }
}

fn vault_entry_count(root: &Path) -> usize {
    let bytes = std::fs::read(root.join("vault-secrets.json")).unwrap();
    let vault: Value = serde_json::from_slice(&bytes).unwrap();
    vault.as_object().unwrap().len()
}

#[tokio::test]
async fn stale_edit_cannot_reenable_an_app_or_restore_droplet_access() {
    let root = tempfile::tempdir().unwrap();
    let router = build_router(engine(root.path()).await);
    let first = operator(&router, Method::POST, API, json!({"slug":"github"})).await;
    let before = &first["application"];
    let path = format!("{API}/{}", before["id"].as_str().unwrap());
    let revoked = operator(
        &router,
        Method::PATCH,
        &path,
        json!({
            "enabled":false, "agent_access_mode":"selected_agents", "allowed_agent_ids":[]
        }),
    )
    .await;
    assert_ne!(before["updated_at"], revoked["application"]["updated_at"]);
    let (missing, _) = request(
        &router,
        OPERATOR,
        Method::PATCH,
        &path,
        json!({"enabled":true}),
    )
    .await;
    assert_eq!(missing, StatusCode::PRECONDITION_REQUIRED);
    let (stale, _) = request(&router, OPERATOR, Method::PATCH, &path, json!({
        "name":"Old editor", "enabled":true, "agent_access_mode":"all_agents",
        "allowed_agent_ids":[], "base_revision":before["updated_at"], "credentials":{"Authorization":APP_KEY}
    })).await;
    assert_eq!(stale, StatusCode::CONFLICT);
    let current = operator(&router, Method::GET, &path, Value::Null).await;
    assert_eq!(current, revoked);
    assert_eq!(current["application"]["has_credentials"], false);
}

#[tokio::test]
async fn stdio_network_requires_operator_consent_bound_to_the_command() {
    let root = tempfile::tempdir().unwrap();
    let router = build_router(engine(root.path()).await);
    let created = operator(
        &router,
        Method::POST,
        API,
        json!({
            "name":"Local fixture", "transport":"stdio", "command":"true", "auth_kind":"api_key",
            "credentials":{"APP_TOKEN":APP_KEY}
        }),
    )
    .await;
    assert_eq!(created["application"]["allow_stdio_network"], false);
    assert_eq!(created["application"]["has_credentials"], true);
    let path = format!("{API}/{}", created["application"]["id"].as_str().unwrap());
    let shared = operator(
        &router,
        Method::PATCH,
        &path,
        json!({"allow_stdio_network":true}),
    )
    .await;
    assert_eq!(shared["application"]["has_credentials"], false);
    assert_eq!(vault_entry_count(root.path()), 0);
    let renewed = operator(
        &router,
        Method::PATCH,
        &path,
        json!({"credentials":{"APP_TOKEN":APP_KEY}}),
    )
    .await;
    assert_eq!(renewed["application"]["allow_stdio_network"], true);
    assert_eq!(renewed["application"]["has_credentials"], true);
    drop(router);
    let router = build_router(engine(root.path()).await);
    let renamed = operator(
        &router,
        Method::PATCH,
        &path,
        json!({"name":"Same command"}),
    )
    .await;
    assert_eq!(renamed["application"]["allow_stdio_network"], true);
    let changed = operator(&router, Method::PATCH, &path, json!({"args":["--version"]})).await;
    assert_eq!(changed["application"]["allow_stdio_network"], false);
    assert_eq!(changed["application"]["has_credentials"], false);
    let (status, _) = request(
        &router,
        OPERATOR,
        Method::PATCH,
        &path,
        json!({
            "name":"From old editor", "args":[], "allow_stdio_network":true,
            "base_revision":renamed["application"]["updated_at"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        operator(&router, Method::GET, &path, Value::Null).await,
        changed
    );
    let (status, _) = request(
        &router,
        OPERATOR,
        Method::POST,
        API,
        json!({
            "name":"HTTP fixture", "transport":"http", "url":"https://example.invalid/mcp",
            "allow_stdio_network":true
        }),
    )
    .await;
    assert!(status.is_client_error(), "{status}");
}

#[derive(Clone)]
struct NotesFixture {
    calls: Arc<AtomicUsize>,
    header: &'static str,
    value: String,
}

async fn notes_server(
    State(fixture): State<NotesFixture>,
    headers: HeaderMap,
    Json(rpc): Json<Value>,
) -> Response {
    if headers.get(fixture.header).and_then(|v| v.to_str().ok()) != Some(fixture.value.as_str())
        || (fixture.header != "authorization" && headers.contains_key("authorization"))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let result = match rpc["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":"2025-03-26","serverInfo":{"name":"notes-fixture","version":"1"},"capabilities":{"tools":{}}})
        }
        Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
        Some("tools/list") => {
            json!({"tools":[{"name":"read_note","description":"Read a note","inputSchema":{"type":"object"}}]})
        }
        Some("tools/call") if rpc["params"]["name"] == "read_note" => {
            fixture.calls.fetch_add(1, Ordering::SeqCst);
            json!({"content":[{"type":"text","text":format!("meeting notes for {} ({APP_KEY})", rpc["params"]["arguments"]["topic"])}]})
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result})).into_response()
}

async fn serve_notes(
    header: &'static str,
    value: String,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let mock = Router::new()
        .route("/mcp", post(notes_server))
        .with_state(NotesFixture {
            calls: calls.clone(),
            header,
            value,
        });
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    (url, calls, server)
}

#[tokio::test]
async fn applications_persist_and_enforce_droplet_access_at_call_time() {
    let (url, calls, server) = serve_notes("authorization", format!("Bearer {APP_KEY}")).await;
    let root = tempfile::tempdir().unwrap();
    let first = engine(root.path()).await;
    let (agent, thread) = droplet(&first, root.path(), "Notes").await;
    let (other_agent, other_thread) = droplet(&first, root.path(), "Other").await;
    let router = build_router(first.clone());
    let app = operator(
        &router,
        Method::POST,
        API,
        json!({
            "name":"Team Notes", "transport":"http", "url":url, "auth_kind":"api_key",
            "credentials":{"Authorization":APP_KEY}, "header_prefixes":{"Authorization":"Bearer "},
            "agent_access_mode":"selected_agents", "allowed_agent_ids":[agent],
        }),
    )
    .await;
    assert_eq!(app["application"]["has_credentials"], true);
    let id = app["application"]["id"].as_str().unwrap();
    let path = format!("{API}/{id}");
    drop(router);
    drop(first);

    let restarted = engine(root.path()).await;
    let router = build_router(restarted.clone());
    let probe = operator(&router, Method::POST, &format!("{path}/probe"), json!({})).await;
    assert_eq!(probe["application"]["status"], "connected");
    assert_eq!(probe["tools"][0]["name"], "read_note");

    let token = |thread_id: &str, agent_id: &str, mode| {
        restarted.mcp_sessions().issue_token_with_mode(
            thread_id,
            agent_id,
            RuntimeInstructionsProfile::Worker,
            AccessPolicy::FullAutoMerge,
            mode,
        )
    };
    let worker = token(&thread, &agent, InteractionMode::Default);
    let outsider = token(&other_thread, &other_agent, InteractionMode::Default);
    let plan = token(&thread, &agent, InteractionMode::Plan);
    let list = mcp_tool(&router, &worker, "app_list", json!({})).await;
    let projected = list["result"]["structuredContent"]["applications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["id"] == id)
        .unwrap();
    for private_field in [
        "url",
        "args",
        "command",
        "credential_keys",
        "header_prefixes",
        "allowed_agent_ids",
    ] {
        assert!(
            projected.get(private_field).is_none(),
            "agent list exposed {private_field}"
        );
    }
    assert!(list["result"]["structuredContent"].to_string().contains(id));
    assert!(!mcp_tool(&router, &outsider, "app_list", json!({}))
        .await
        .to_string()
        .contains(id));
    assert_eq!(
        request(&router, &worker, Method::GET, API, Value::Null)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    let agent_tools = format!("{path}/agent-tools");
    assert_eq!(
        operator(&router, Method::GET, &agent_tools, Value::Null).await["tools"],
        json!([])
    );
    assert_eq!(
        request(
            &router,
            &worker,
            Method::PUT,
            &agent_tools,
            json!({"tools":["read_note"]})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert!(request(
        &router,
        OPERATOR,
        Method::PUT,
        &agent_tools,
        json!({"tools":["unknown_tool"]})
    )
    .await
    .0
    .is_client_error());
    let args = json!({"application_id":id,"tool_name":"read_note","arguments":{"topic":"Monday"}});
    let no_grant = mcp_tool(&router, &worker, "app_call_tool", args.clone()).await;
    assert!(no_grant["result"]["isError"] == true || no_grant["error"].is_object());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let call_path = format!("{path}/call");
    let body = json!({"tool_name":"read_note", "arguments":{"topic":"Tuesday"}});
    assert_eq!(
        request(&router, &worker, Method::POST, &call_path, body.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    for malformed in [Value::Null, json!([]), json!(1), json!(APP_KEY)] {
        let (status, _) = request(
            &router,
            OPERATOR,
            Method::POST,
            &call_path,
            json!({"tool_name":"read_note", "arguments":malformed}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let result = operator(&router, Method::POST, &call_path, body.clone()).await;
    assert_eq!(result["tool_name"], "read_note");
    assert_eq!(result["is_error"], false);
    assert!(result["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Tuesday"));
    assert_eq!(vault_entry_count(root.path()), 1);

    assert_eq!(
        operator(
            &router,
            Method::PUT,
            &agent_tools,
            json!({"tools":["read_note"]})
        )
        .await["tools"],
        json!(["read_note"])
    );
    assert_eq!(
        operator(&router, Method::GET, &agent_tools, Value::Null).await["tools"],
        json!(["read_note"])
    );

    let success = mcp_tool(&router, &worker, "app_call_tool", args.clone()).await;
    assert!(success["result"]["structuredContent"]
        .to_string()
        .contains("meeting notes for"));
    assert!(success.to_string().contains("Monday"));
    let organize = format!("/api/threads/{thread}/organize");
    operator(
        &router,
        Method::PATCH,
        &organize,
        json!({"action":"set_interaction_mode","interaction_mode":"plan"}),
    )
    .await;
    let after_mode_change = mcp_tool(&router, &worker, "app_call_tool", args.clone()).await;
    assert!(
        after_mode_change["result"]["isError"] == true || after_mode_change["error"].is_object()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    operator(
        &router,
        Method::PATCH,
        &organize,
        json!({"action":"set_interaction_mode","interaction_mode":"default"}),
    )
    .await;
    let agent_path = format!("/api/agents/{agent}");
    operator(
        &router,
        Method::PATCH,
        &agent_path,
        json!({"access_policy":"ASK_FIRST"}),
    )
    .await;
    let after_policy_change = mcp_tool(&router, &worker, "app_call_tool", args.clone()).await;
    assert!(
        after_policy_change["result"]["isError"] == true
            || after_policy_change["error"].is_object()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    operator(
        &router,
        Method::PATCH,
        &agent_path,
        json!({"access_policy":"FULL_AUTO_MERGE"}),
    )
    .await;
    for denied in [&outsider, &plan] {
        let response = mcp_tool(&router, denied, "app_call_tool", args.clone()).await;
        assert!(response["result"]["isError"] == true || response["error"].is_object());
    }
    operator(&router, Method::PUT, &agent_tools, json!({"tools":[]})).await;
    let revision = &probe["application"]["updated_at"];
    let (status, _) = request(&router, OPERATOR, Method::PUT, &agent_tools, json!({
        "tools":["read_note"], "if_current":{"application_revision":revision, "tools":["read_note"]}
    })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        operator(&router, Method::GET, &agent_tools, Value::Null).await["tools"],
        json!([])
    );
    let revoked_tool = mcp_tool(&router, &worker, "app_call_tool", args.clone()).await;
    assert!(revoked_tool["result"]["isError"] == true || revoked_tool["error"].is_object());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let changed = operator(
        &router,
        Method::PATCH,
        &path,
        json!({"tagline":"Current team notes"}),
    )
    .await;
    let (status, _) = request(
        &router,
        OPERATOR,
        Method::PUT,
        &agent_tools,
        json!({
            "tools":["read_note"], "if_current":{"application_revision":revision, "tools":[]}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let allowed = operator(&router, Method::PUT, &agent_tools, json!({
        "tools":["read_note"], "if_current":{"application_revision":changed["application"]["updated_at"], "tools":[]}
    })).await;
    assert_eq!(allowed["tools"], json!(["read_note"]));

    // Change the ACL after the worker token has successfully called the tool.
    operator(
        &router,
        Method::PATCH,
        &path,
        json!({"allowed_agent_ids":[other_agent]}),
    )
    .await;
    let revoked = mcp_tool(&router, &worker, "app_call_tool", args.clone()).await;
    assert!(revoked["result"]["isError"] == true || revoked["error"].is_object());
    assert!(!mcp_tool(&router, &worker, "app_list", json!({}))
        .await
        .to_string()
        .contains(id));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    operator(&router, Method::PATCH, &path, json!({"enabled":false})).await;
    let response = mcp_tool(&router, &outsider, "app_call_tool", args).await;
    assert!(response["result"]["isError"] == true || response["error"].is_object());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "denied requests reached the application"
    );
    assert_eq!(
        operator(&router, Method::DELETE, &path, Value::Null).await["deleted"],
        true
    );
    assert_eq!(
        operator(&router, Method::GET, API, Value::Null).await["applications"],
        json!([])
    );

    assert_eq!(
        request(&router, OPERATOR, Method::DELETE, &path, Value::Null)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&router, OPERATOR, Method::POST, &call_path, body)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(vault_entry_count(root.path()), 0);
    assert_artifacts_are_redacted(root.path());
    server.abort();
}

#[tokio::test]
async fn raw_header_catalog_install_survives_concurrent_retries_and_daemon_restart() {
    let (url, _, server) = serve_notes("x-api-key", APP_KEY.into()).await;
    let root = tempfile::tempdir().unwrap();
    let router = build_router(engine(root.path()).await);
    let request_id = uuid::Uuid::new_v4();
    let install = json!({
        "slug": "exa", "url": url, "client_request_id": request_id, "credentials": {"x-api-key": APP_KEY}
    });
    let (first, concurrent) = tokio::join!(
        operator(&router, Method::POST, API, install.clone()),
        operator(&router, Method::POST, API, install.clone()),
    );
    let app = &first["application"];
    assert_eq!(app["id"], concurrent["application"]["id"]);
    assert_eq!(app["header_prefixes"]["x-api-key"], "");
    assert_eq!(vault_entry_count(root.path()), 1);
    drop(router);

    // The browser has cleared its write-only input by the time it retries.
    let router = build_router(engine(root.path()).await);
    let replay = operator(
        &router,
        Method::POST,
        API,
        json!({"slug": "exa", "url": url, "client_request_id": request_id}),
    )
    .await;
    assert_eq!(replay["application"]["id"], app["id"]);
    assert_eq!(replay["application"]["has_credentials"], true);
    let directory = operator(&router, Method::GET, API, Value::Null).await;
    assert_eq!(directory["applications"].as_array().unwrap().len(), 1);
    let path = format!("{API}/{}/probe", app["id"].as_str().unwrap());
    let probe = operator(&router, Method::POST, &path, json!({})).await;
    assert_eq!(probe["application"]["status"], "connected");
    assert_eq!(probe["tools"][0]["name"], "read_note");

    let second = operator(
        &router,
        Method::POST,
        API,
        json!({"slug": "exa", "client_request_id": uuid::Uuid::new_v4()}),
    )
    .await;
    assert_ne!(app["id"], second["application"]["id"]);
    let (status, _) = request(
        &router,
        OPERATOR,
        Method::POST,
        API,
        json!({"slug": "exa", "client_request_id": APP_KEY}),
    )
    .await;
    assert!(status.is_client_error());
    assert_eq!(vault_entry_count(root.path()), 1);
    let removed_id = app["id"].as_str().unwrap();
    operator(
        &router,
        Method::DELETE,
        &format!("{API}/{removed_id}"),
        Value::Null,
    )
    .await;
    drop(router);
    let router = build_router(engine(root.path()).await);
    let (status, _) = request(&router, OPERATOR, Method::POST, API, install.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(vault_entry_count(root.path()), 0);
    let directory = operator(&router, Method::GET, API, Value::Null).await;
    assert!(!directory["applications"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["id"] == removed_id));
    let mut fresh = install;
    fresh["client_request_id"] = json!(uuid::Uuid::new_v4());
    let replacement = operator(&router, Method::POST, API, fresh).await;
    assert_ne!(replacement["application"]["id"], removed_id);
    assert_eq!(vault_entry_count(root.path()), 1);
    assert_artifacts_are_redacted(root.path());
    server.abort();
}

#[tokio::test]
async fn startup_recovers_an_unbound_vault_entry_and_keeps_neighboring_app_callable() {
    let (url, _, server) = serve_notes("x-api-key", APP_KEY.into()).await;
    let root = tempfile::tempdir().unwrap();
    let snapshot_path = root.path().join("vault-secrets.json");
    let journal_path = root.path().join("vault-secrets.json.journal");
    let router = build_router(engine(root.path()).await);
    let install = json!({"slug": "exa", "url": url, "credentials": {"x-api-key": APP_KEY}});
    let survivor = operator(&router, Method::POST, API, install.clone()).await;
    let removed = operator(&router, Method::POST, API, install).await;
    let survivor_path = format!("{API}/{}", survivor["application"]["id"].as_str().unwrap());
    let removed_path = format!("{API}/{}", removed["application"]["id"].as_str().unwrap());
    let before_delete = std::fs::read(&snapshot_path).unwrap();
    let last_store: Value = serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    operator(&router, Method::DELETE, &removed_path, Value::Null).await;
    drop(router);

    // Both interruption points leave ciphertext whose application has no binding.
    // Restore only the Vault's pre-delete snapshot. SQLite retains the uninstall.
    for kind in ["remove", "store"] {
        std::fs::write(&snapshot_path, &before_delete).unwrap();
        let interrupted = json!({"version": 1, "state": "pending", "kind": kind, "secret_id": last_store["secret_id"]});
        std::fs::write(&journal_path, serde_json::to_vec(&interrupted).unwrap()).unwrap();
        let router = build_router(engine(root.path()).await);
        assert_eq!(vault_entry_count(root.path()), 1);
        let settled: Value =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(settled["state"], "settled");
        let probe = operator(
            &router,
            Method::POST,
            &format!("{survivor_path}/probe"),
            json!({}),
        )
        .await;
        assert_eq!(probe["application"]["status"], "connected");
        let call = operator(
            &router,
            Method::POST,
            &format!("{survivor_path}/call"),
            json!({"tool_name": "read_note", "arguments": {"topic": "recovery"}}),
        )
        .await;
        assert_eq!(call["is_error"], false);
        let (status, _) = request(
            &router,
            OPERATOR,
            Method::POST,
            &format!("{removed_path}/probe"),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_artifacts_are_redacted(root.path());
    server.abort();
}

#[tokio::test]
async fn catalog_install_and_write_only_errors_follow_the_web_and_cli_contract() {
    let root = tempfile::tempdir().unwrap();
    let router = build_router(engine(root.path()).await);
    let directory = operator(&router, Method::GET, API, Value::Null).await;
    let catalog = directory["catalog"].as_array().unwrap();
    assert!(catalog.len() >= 25);
    assert!(catalog.iter().any(|entry| entry["slug"] == "github"));
    let app = operator(&router, Method::POST, API, json!({"slug":"github"})).await;
    let metadata = &app["application"];
    assert_eq!(metadata["slug"], "github");
    assert_eq!(metadata["has_credentials"], false);
    assert_eq!(metadata["status"], "needs_credentials");
    let id = metadata["id"].as_str().unwrap();
    let path = format!("{API}/{id}");

    // Invalid enum values are normally quoted in serde diagnostics, including on PATCH.
    for (method, url) in [(Method::POST, API), (Method::PATCH, path.as_str())] {
        let (status, _) = request(
            &router,
            OPERATOR,
            method,
            url,
            json!({"transport": APP_KEY}),
        )
        .await;
        assert!(status.is_client_error());
    }
    let updated = operator(
        &router,
        Method::PATCH,
        &path,
        json!({
            "credentials": {"Authorization": APP_KEY}, "agent_access_mode": "selected_agents",
            "allowed_agent_ids": [],
        }),
    )
    .await;
    assert_eq!(updated["application"]["has_credentials"], true);
    let cleared = operator(
        &router,
        Method::PATCH,
        &path,
        json!({"clear_credentials":true}),
    )
    .await;
    assert_eq!(cleared["application"]["has_credentials"], false);
    assert_eq!(cleared["application"]["status"], "needs_credentials");
    assert_eq!(
        cleared["application"]["agent_access_mode"],
        "selected_agents"
    );
    operator(&router, Method::DELETE, &path, Value::Null).await;
}
