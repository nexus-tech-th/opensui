use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json as AxumJson;
use axum::routing::{get, post};
use axum::Router as AxumRouter;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as Base64Engine;
use hmac::{Hmac, Mac};
use opensui_acp::{MockProviderAdapter, ProviderRegistry};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_server::build_router;
use opensui_vault::{RedactionRegistry, SecretBroker};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::Row;
use tokio::net::TcpListener;

const DAEMON_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const CHANNEL_SECRET: &str = "line-channel-secret-e2e-001";
const ACCESS_TOKEN: &str = "line-access-token-e2e-001";
const DEDICATED_SECRET: &str = "line-dedicated-secret-e2e-002";
const DEDICATED_TOKEN: &str = "line-dedicated-token-e2e-002";

#[derive(Clone, Debug)]
struct CapturedLineRequest {
    path: String,
    authorization: Option<String>,
    body: Value,
}

#[derive(Clone)]
struct MockLineState {
    captured: Arc<Mutex<Vec<CapturedLineRequest>>>,
    next_id: Arc<AtomicUsize>,
}

fn capture(state: &MockLineState, path: &str, headers: &HeaderMap, body: Value) {
    state.captured.lock().unwrap().push(CapturedLineRequest {
        path: path.to_string(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string),
        body,
    });
}

async fn mock_reply(
    AxumState(state): AxumState<MockLineState>,
    headers: HeaderMap,
    AxumJson(body): AxumJson<Value>,
) -> (StatusCode, AxumJson<Value>) {
    capture(&state, "/v2/bot/message/reply", &headers, body);
    let n = state.next_id.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        AxumJson(
            json!({"sentMessages":[{"id":format!("line-reply-{n}"),"quoteToken":format!("qt-reply-{n}")}]}),
        ),
    )
}

async fn mock_push(
    AxumState(state): AxumState<MockLineState>,
    headers: HeaderMap,
    AxumJson(body): AxumJson<Value>,
) -> (StatusCode, AxumJson<Value>) {
    capture(&state, "/v2/bot/message/push", &headers, body);
    let n = state.next_id.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        AxumJson(
            json!({"sentMessages":[{"id":format!("line-push-{n}"),"quoteToken":format!("qt-push-{n}")}]}),
        ),
    )
}

async fn mock_profile(
    AxumState(state): AxumState<MockLineState>,
    AxumPath(user_id): AxumPath<String>,
    headers: HeaderMap,
) -> AxumJson<Value> {
    capture(
        &state,
        &format!("/v2/bot/profile/{user_id}"),
        &headers,
        Value::Null,
    );
    AxumJson(json!({"displayName":"LINE User","userId":user_id}))
}

async fn spawn_mock_line() -> (String, Arc<Mutex<Vec<CapturedLineRequest>>>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let state = MockLineState {
        captured: Arc::clone(&captured),
        next_id: Arc::new(AtomicUsize::new(0)),
    };
    let app = AxumRouter::new()
        .route("/v2/bot/message/reply", post(mock_reply))
        .route("/v2/bot/message/push", post(mock_push))
        .route("/v2/bot/profile/{user_id}", get(mock_profile))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), captured)
}

fn init_repo(path: &std::path::Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(path.join("src/lib.rs"), "pub fn e2e() -> bool { true }\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI E2E"],
        vec!["config", "user.email", "e2e@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    engine: Arc<OrchestratorEngine>,
    db: Database,
    base_url: String,
    http: reqwest::Client,
    captured_line: Arc<Mutex<Vec<CapturedLineRequest>>>,
    repo_path: String,
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let dist = tmp.path().join("web-dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>OpenSUI E2E</title>",
    )
    .unwrap();
    std::env::set_var("OPENSUI_WEB_DIST", &dist);
    std::env::set_var("OPENSUI_DAEMON_TOKEN", DAEMON_TOKEN);
    let (line_base, captured_line) = spawn_mock_line().await;
    std::env::set_var("OPENSUI_LINE_API_BASE_URL", &line_base);

    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let redaction = RedactionRegistry::new();
    let vault = SecretBroker::new_file_backed(
        tmp.path().join("vault-master.key"),
        tmp.path().join("vault-secrets.json"),
        redaction.clone(),
    )
    .unwrap();
    let engine = OrchestratorEngine::new_with_security(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        redaction,
        Some("http://127.0.0.1:4310/mcp".into()),
        None,
        None,
        Some(vault),
        Some(DAEMON_TOKEN.to_string()),
    );
    let router = build_router(Arc::clone(&engine));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Fixture {
        _tmp: tmp,
        engine,
        db,
        base_url: format!("http://{addr}"),
        http: reqwest::Client::new(),
        captured_line,
        repo_path: repo.to_string_lossy().to_string(),
    }
}

async fn api(
    fixture: &Fixture,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut request = fixture
        .http
        .request(method, format!("{}{path}", fixture.base_url))
        .bearer_auth(DAEMON_TOKEN);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, text, value)
}

fn sign_line(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    BASE64.encode(mac.finalize().into_bytes())
}

fn message_webhook(
    event_id: &str,
    message_id: &str,
    user_id: &str,
    text: &str,
    mention_agent: bool,
) -> Vec<u8> {
    let mention = if mention_agent {
        json!({"mentionees":[{"index":0,"length":5,"userId":"UbotMizu","type":"user","isSelf":true}]})
    } else {
        Value::Null
    };
    serde_json::to_vec(&json!({
        "destination":"UbotMizu",
        "events":[{
            "type":"message",
            "webhookEventId":event_id,
            "deliveryContext":{"isRedelivery":false},
            "timestamp":1_700_000_000_000u64,
            "replyToken":format!("reply-{event_id}"),
            "source":{"type":"group","groupId":"Cgroup1","userId":user_id},
            "message":{
                "id":message_id,
                "type":"text",
                "text":text,
                "quoteToken":format!("quote-{message_id}"),
                "mention":mention,
            }
        }]
    }))
    .unwrap()
}

fn postback_webhook(event_id: &str, user_id: &str, data: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "destination":"UbotMizu",
        "events":[{
            "type":"postback",
            "webhookEventId":event_id,
            "deliveryContext":{"isRedelivery":false},
            "timestamp":1_700_000_001_000u64,
            "replyToken":format!("reply-{event_id}"),
            "source":{"type":"group","groupId":"Cgroup1","userId":user_id},
            "postback":{"data":data,"params":{}}
        }]
    }))
    .unwrap()
}

async fn send_webhook(
    fixture: &Fixture,
    channel_id: &str,
    secret: &str,
    body: &[u8],
    signature: Option<&str>,
    host: &str,
) -> (StatusCode, String) {
    let mut request = fixture
        .http
        .post(format!("{}/webhooks/line/{channel_id}", fixture.base_url))
        .header("host", host)
        .header("content-type", "application/json")
        .body(body.to_vec());
    if let Some(signature) = signature {
        request = request.header("x-line-signature", signature);
    } else {
        // Compute only to keep the helper honest when callers omit a signature intentionally.
        let _ = sign_line(secret, body);
    }
    let response = request.send().await.unwrap();
    (response.status(), response.text().await.unwrap())
}

async fn create_agent(engine: &OrchestratorEngine, name: &str, workspace: &str) -> Agent {
    engine
        .db()
        .create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "LINE Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: workspace.into(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_model: "mock-mock-model".into(),
            reasoning_effort: "medium".into(),
            backup_models: vec![],
            delegation_policy: DelegationPolicy::default(),
            access_policy: AccessPolicy::WorkspaceOnly,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8_000,
            auto_compact_threshold_pct: 80,
        })
        .await
        .unwrap()
}

async fn wait_for<F: FnMut() -> bool>(mut predicate: F, description: &str) {
    for _ in 0..200 {
        if predicate() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {description}");
}

fn captured(fixture: &Fixture) -> Vec<CapturedLineRequest> {
    fixture.captured_line.lock().unwrap().clone()
}

async fn mcp_call(
    http: &reqwest::Client,
    base_url: &str,
    token: &str,
    name: &str,
    arguments: Value,
) -> Value {
    let response = http
        .post(format!("{base_url}/mcp"))
        .bearer_auth(token)
        .json(&json!({
            "jsonrpc":"2.0",
            "id":1,
            "method":"tools/call",
            "params":{"name":name,"arguments":arguments}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.json::<Value>().await.unwrap()["result"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_and_line_control_plane_end_to_end() {
    let fixture = fixture().await;
    let mut api_response_texts = Vec::new();
    let agent = create_agent(&fixture.engine, "Mizu", &fixture.repo_path).await;

    // 1. Project CRUD and roster assignment, including cookie-session CSRF enforcement on PUT.
    let (status, text, project1) = api(
        &fixture,
        reqwest::Method::POST,
        "/api/projects",
        Some(json!({
            "slug":"billing",
            "name":"Billing",
            "description":"invoice payment webhook operations",
            "repo_path":fixture.repo_path,
            "aliases":["pay"],
            "tags":["billing","invoice","payments"],
            "start_confirmation_mode":"auto_start"
        })),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let project1_id = project1["id"].as_str().unwrap().to_string();

    let (status, text, project2) = api(
        &fixture,
        reqwest::Method::POST,
        "/api/projects",
        Some(json!({
            "slug":"mobile",
            "name":"Mobile",
            "description":"mobile application client",
            "repo_path":fixture.repo_path,
            "aliases":["app"],
            "tags":["mobile","ios","android"],
            "start_confirmation_mode":"auto_start"
        })),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let project2_id = project2["id"].as_str().unwrap().to_string();

    let (status, text, patched) = api(
        &fixture,
        reqwest::Method::PATCH,
        &format!("/api/projects/{project1_id}"),
        Some(json!({"description":"invoice payment webhook operations and retries"})),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(patched["description"].as_str().unwrap().contains("retries"));

    let roster_body =
        json!({"assignments":[{"agent_id":agent.id,"role":"owner","is_primary":true}]});
    let (status, text, session) = api(
        &fixture,
        reqwest::Method::POST,
        "/api/auth/session",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let session_id = session["session_id"].as_str().unwrap();
    let csrf = session["csrf_token"].as_str().unwrap();
    let csrf_path = format!("{}/api/projects/{project1_id}/agents", fixture.base_url);
    let no_csrf = fixture
        .http
        .put(&csrf_path)
        .header("cookie", format!("opensui_browser_session={session_id}"))
        .json(&roster_body)
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    let with_csrf = fixture
        .http
        .put(&csrf_path)
        .header("cookie", format!("opensui_browser_session={session_id}"))
        .header("x-opensui-csrf", csrf)
        .json(&roster_body)
        .send()
        .await
        .unwrap();
    assert_eq!(with_csrf.status(), StatusCode::OK);
    let csrf_response_text = with_csrf.text().await.unwrap();
    api_response_texts.push(csrf_response_text.clone());
    let assignments1: Value = serde_json::from_str(&csrf_response_text).unwrap();
    assert_eq!(assignments1.as_array().unwrap().len(), 1);

    let (status, text, assignments2) = api(
        &fixture,
        reqwest::Method::PUT,
        &format!("/api/projects/{project2_id}/agents"),
        Some(roster_body.clone()),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(assignments2.as_array().unwrap().len(), 1);

    let (status, text, disposable) = api(
        &fixture,
        reqwest::Method::POST,
        "/api/projects",
        Some(json!({"slug":"disposable","name":"Disposable","repo_path":fixture.repo_path})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    api_response_texts.push(text);
    let disposable_id = disposable["id"].as_str().unwrap();
    let (status, text, _) = api(
        &fixture,
        reqwest::Method::DELETE,
        &format!("/api/projects/{disposable_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");

    // 2. Dedicated and GroupHub channel creation stores secrets only in vault. Responses expose booleans only.
    let dedicated_body = json!({
        "name":"Dedicated Mizu",
        "routing_mode":"dedicated",
        "agent_id":agent.id,
        "bot_user_id":"UbotMizu",
        "bot_display_name":"Mizu Bot",
        "mention_aliases":["@mizu"],
        "owner_user_ids":["Uowner"],
        "allowed_approver_user_ids":[],
        "allowed_group_ids":[],
        "approval_actor_policy":"owner_and_allowed_only",
        "default_confirmation_mode":"auto_start",
        "enabled":true,
        "channel_secret":DEDICATED_SECRET,
        "channel_access_token":DEDICATED_TOKEN
    });
    let (status, text, dedicated_channel) = api(
        &fixture,
        reqwest::Method::POST,
        "/api/channels/line",
        Some(dedicated_body),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert_eq!(dedicated_channel["has_channel_secret"], true);
    assert_eq!(dedicated_channel["has_access_token"], true);
    assert!(!text.contains(DEDICATED_SECRET));
    assert!(!text.contains(DEDICATED_TOKEN));

    let hub_body = json!({
        "name":"Mizu Group Hub",
        "routing_mode":"group_hub",
        "agent_id":agent.id,
        "bot_user_id":"UbotMizu",
        "bot_display_name":"Mizu Bot",
        "mention_aliases":["@mizu"],
        "owner_user_ids":["Uowner"],
        "allowed_approver_user_ids":["Uapprover"],
        "allowed_group_ids":["Cgroup1"],
        "approval_actor_policy":"owner_and_allowed_only",
        "default_confirmation_mode":"auto_start",
        "enabled":true,
        "channel_secret":CHANNEL_SECRET,
        "channel_access_token":ACCESS_TOKEN
    });
    let (status, text, hub_channel) = api(
        &fixture,
        reqwest::Method::POST,
        "/api/channels/line",
        Some(hub_body),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert_eq!(hub_channel["has_channel_secret"], true);
    assert_eq!(hub_channel["has_access_token"], true);
    assert!(!text.contains(CHANNEL_SECRET));
    assert!(!text.contains(ACCESS_TOKEN));
    let hub_channel_id = hub_channel["id"].as_str().unwrap().to_string();
    let dedicated_channel_id = dedicated_channel["id"].as_str().unwrap().to_string();

    // 3. Webhook signature verification is raw-HMAC fail-closed but reverse-proxy-host aware.
    let empty_body = br#"{"destination":"UbotMizu","events":[]}"#.to_vec();
    let (status, _) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &empty_body,
        None,
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &empty_body,
        Some("invalid-signature"),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let valid_sig = sign_line(CHANNEL_SECRET, &empty_body);
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &empty_body,
        Some(&valid_sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let unknown_sig = sign_line(CHANNEL_SECRET, &empty_body);
    let (status, _) = send_webhook(
        &fixture,
        "lch_unknown",
        CHANNEL_SECRET,
        &empty_body,
        Some(&unknown_sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let huge = vec![b'x'; 1024 * 1024 + 8];
    let huge_sig = sign_line(CHANNEL_SECRET, &huge);
    let (status, _) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &huge,
        Some(&huge_sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // 4. Unmentioned chatter is stored exactly once, redacted, deduped across redeliveries/channels,
    // and never starts a turn.
    let secretbearing = format!("ordinary chatter with token {ACCESS_TOKEN}");
    let chatter = message_webhook("evt-chatter", "m-chatter", "Uowner", &secretbearing, false);
    let sig = sign_line(CHANNEL_SECRET, &chatter);
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &chatter,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &chatter,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let dedicated_sig = sign_line(DEDICATED_SECRET, &chatter);
    let (status, _) = send_webhook(
        &fixture,
        &dedicated_channel_id,
        DEDICATED_SECRET,
        &chatter,
        Some(&dedicated_sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let incoming_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM external_chat_messages WHERE external_message_id = 'm-chatter' AND sender_external_id = 'Uowner'",
    )
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert_eq!(incoming_count, 1);
    let stored_text: String = sqlx::query_scalar(
        "SELECT content_text FROM external_chat_messages WHERE external_message_id = 'm-chatter'",
    )
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    assert!(!stored_text.contains(ACCESS_TOKEN));
    assert!(stored_text.contains("[REDACTED_SECRET]"));
    let thread_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM threads")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    assert_eq!(thread_count, 0);

    // Create a second agent only after group access was granted, so it is deliberately unauthorized.
    let rogue = create_agent(&fixture.engine, "Rogue", &fixture.repo_path).await;
    let group_id: String = sqlx::query_scalar(
        "SELECT id FROM external_chat_groups WHERE external_group_id = 'Cgroup1'",
    )
    .fetch_one(fixture.db.pool())
    .await
    .unwrap();
    let mcp_token = fixture.engine.mcp_sessions().issue_token(
        "history-test-thread",
        agent.id.clone(),
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    let recent = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &mcp_token,
        "channel_history_recent",
        json!({"group_id":group_id,"limit":10}),
    )
    .await;
    assert!(recent["structuredContent"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["external_message_id"] == "m-chatter"));
    assert!(!recent.to_string().contains(ACCESS_TOKEN));
    let search = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &mcp_token,
        "channel_history_search",
        json!({"group_id":group_id,"query":"ordinary chatter","limit":10}),
    )
    .await;
    assert!(!search["structuredContent"]["messages"]
        .as_array()
        .unwrap()
        .is_empty());
    let around = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &mcp_token,
        "channel_history_around",
        json!({"group_id":group_id,"message_id":search["structuredContent"]["messages"][0]["id"].as_str().unwrap(),"before":0,"after":0}),
    )
    .await;
    assert_eq!(
        around["structuredContent"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let rogue_token = fixture.engine.mcp_sessions().issue_token(
        "rogue-history-thread",
        rogue.id.clone(),
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    let denied = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &rogue_token,
        "channel_history_recent",
        json!({"group_id":group_id,"limit":10}),
    )
    .await;
    assert_eq!(denied["isError"], true);
    assert!(denied.to_string().contains("not authorized"));

    // 5. A mention with two possible projects creates a Flex picker and a synchronized Needs You item.
    let mention = message_webhook(
        "evt-mention",
        "m-mention",
        "Uowner",
        "@Mizu please investigate flaky deployment",
        true,
    );
    let sig = sign_line(CHANNEL_SECRET, &mention);
    let before_threads: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM threads")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &mention,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let actions = fixture
        .db
        .list_pending_channel_actions(Some(PendingChannelActionStatus::Pending))
        .await
        .unwrap();
    assert_eq!(
        actions.len(),
        1,
        "expected one pending picker action: {actions:?}"
    );
    let action = &actions[0];
    assert_eq!(action.kind, "pick_project");
    assert!(action.attention_item_id.is_some());
    let attention_id = action.attention_item_id.clone().unwrap();
    let attention = fixture.db.get_attention_item(&attention_id).await.unwrap();
    assert!(attention.resolved_at.is_none());
    let after_threads: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM threads")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    assert_eq!(
        after_threads, before_threads,
        "ambiguous mention must never start a repo mutation/turn"
    );
    let line_calls = captured(&fixture);
    assert!(
        line_calls.iter().any(|call| {
            call.path == "/v2/bot/message/reply"
                && call.authorization.as_deref() == Some(&format!("Bearer {ACCESS_TOKEN}"))
                && call.body["messages"][0]["type"] == "flex"
                && call.body["messages"][0]["altText"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("โปรเจกต์")
        }),
        "missing LINE Flex picker request: {line_calls:?}"
    );

    // Nonterminal postbacks re-send an updated picker without resolving the durable action.
    for (event_id, choice) in [
        ("evt-owner-switch", "switch_project"),
        ("evt-owner-more-history", "load_more_history"),
    ] {
        let data = format!("opensui:v1:{}:{choice}", action.id);
        let postback = postback_webhook(event_id, "Uowner", &data);
        let sig = sign_line(CHANNEL_SECRET, &postback);
        let calls_before = captured(&fixture).len();
        let (status, text) = send_webhook(
            &fixture,
            &hub_channel_id,
            CHANNEL_SECRET,
            &postback,
            Some(&sig),
            "bot.example.com",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(captured(&fixture).len() > calls_before);
        let still_pending = fixture
            .db
            .get_pending_channel_action(&action.id)
            .await
            .unwrap();
        assert_eq!(still_pending.status, PendingChannelActionStatus::Pending);
    }

    // 6. An unlisted LINE user cannot mutate the pending action.
    let pick_data = format!("opensui:v1:{}:pick:{project1_id}", action.id);
    let intruder_postback = postback_webhook("evt-intruder-pick", "Uintruder", &pick_data);
    let sig = sign_line(CHANNEL_SECRET, &intruder_postback);
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &intruder_postback,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let still_pending = fixture
        .db
        .get_pending_channel_action(&action.id)
        .await
        .unwrap();
    assert_eq!(still_pending.status, PendingChannelActionStatus::Pending);
    assert!(captured(&fixture)
        .iter()
        .any(|call| call.body.to_string().contains("เจ้าของหรือผู้ที่ได้รับอนุญาต")));

    // 7. Owner pick resolves atomically once, closes Needs You, binds project/repo, and confirms in LINE.
    let owner_postback = postback_webhook("evt-owner-pick", "Uowner", &pick_data);
    let sig = sign_line(CHANNEL_SECRET, &owner_postback);
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &owner_postback,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let approved = fixture
        .db
        .get_pending_channel_action(&action.id)
        .await
        .unwrap();
    assert_eq!(approved.status, PendingChannelActionStatus::Approved);
    assert_eq!(
        approved.selected_project_id.as_deref(),
        Some(project1_id.as_str())
    );
    let attention = fixture.db.get_attention_item(&attention_id).await.unwrap();
    assert!(attention.resolved_at.is_some());
    let thread_id: String = sqlx::query_scalar("SELECT thread_id FROM orchestration_events WHERE event_type = 'line.thread_bound' ORDER BY seq DESC LIMIT 1")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    let thread = fixture.db.get_thread(&thread_id).await.unwrap();
    assert_eq!(thread.project_id.as_deref(), Some(project1_id.as_str()));
    assert_eq!(
        thread.repo_path.as_deref(),
        Some(fixture.repo_path.as_str())
    );

    // A distinct second tap using the same opaque postback is an idempotent no-op.
    let second_tap = postback_webhook("evt-owner-pick-second", "Uowner", &pick_data);
    let sig = sign_line(CHANNEL_SECRET, &second_tap);
    let threads_before_second: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM threads")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &second_tap,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let threads_after_second: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM threads")
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
    assert_eq!(threads_after_second, threads_before_second);
    assert!(captured(&fixture)
        .iter()
        .any(|call| call.body.to_string().contains("รับงานแล้ว")));

    // LINE-originated completion is pushed back to the originating chat without failing the turn.
    wait_for(
        || {
            captured(&fixture).iter().any(|call| {
                call.path == "/v2/bot/message/push" && call.body.to_string().contains("completed:")
            })
        },
        "LINE thread completion push",
    )
    .await;

    // 8. Web/UI resolution is atomic, spawns the selected project thread, and notifies LINE.
    let mention2 = message_webhook(
        "evt-mention-2",
        "m-mention-2",
        "Uowner",
        "@Mizu please investigate another rollout",
        true,
    );
    let sig = sign_line(CHANNEL_SECRET, &mention2);
    let (status, text) = send_webhook(
        &fixture,
        &hub_channel_id,
        CHANNEL_SECRET,
        &mention2,
        Some(&sig),
        "bot.example.com",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let pending = fixture
        .db
        .list_pending_channel_actions(Some(PendingChannelActionStatus::Pending))
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    let web_action_id = pending[0].id.clone();
    let line_calls_before = captured(&fixture).len();
    let (status, text, outcome) = api(
        &fixture,
        reqwest::Method::POST,
        &format!("/api/channels/actions/{web_action_id}/resolve"),
        Some(json!({"decision":"approve","selected_project_id":project2_id})),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(outcome["action"]["status"], "APPROVED");
    assert!(outcome["thread_id"].as_str().is_some());
    wait_for(
        || captured(&fixture).len() > line_calls_before,
        "Web-UI resolution LINE notification",
    )
    .await;
    assert!(captured(&fixture)
        .iter()
        .skip(line_calls_before)
        .any(|call| call.body.to_string().contains("รับงานแล้ว")));

    // 9. MCP project list and project_request_confirmation work with real session claims.
    let project_list = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &mcp_token,
        "project_list",
        json!({}),
    )
    .await;
    let listed = project_list["structuredContent"]["projects"]
        .as_array()
        .unwrap();
    assert!(listed.iter().any(|project| project["id"] == project1_id));
    assert!(listed.iter().any(|project| project["id"] == project2_id));

    let line_mcp_token = fixture.engine.mcp_sessions().issue_token(
        thread_id.clone(),
        agent.id.clone(),
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    let confirm = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &line_mcp_token,
        "project_request_confirmation",
        json!({
            "project_id":project1_id,
            "task_summary":"Deploy the approved billing retry fix",
            "reason":"This write deployment needs owner approval",
        }),
    )
    .await;
    assert!(
        confirm.get("isError").is_none() || confirm["isError"] == false,
        "{confirm}"
    );
    assert!(confirm["structuredContent"]["action_id"].as_str().is_some());
    assert!(captured(&fixture).iter().any(|call| {
        call.path == "/v2/bot/message/push"
            && call.body["messages"][0]["type"] == "flex"
            && call.body.to_string().contains("ยืนยัน")
    }));

    // project_request_confirmation remains a durable control-plane primitive even when
    // the calling thread is not linked to a LINE chat; only LINE card delivery is skipped.
    let unlinked_thread = fixture
        .engine
        .create_root_thread(&agent.id, "Standalone control thread", None)
        .await
        .unwrap();
    let unlinked_token = fixture.engine.mcp_sessions().issue_token(
        unlinked_thread.id.clone(),
        agent.id.clone(),
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    let standalone = mcp_call(
        &fixture.http,
        &fixture.base_url,
        &unlinked_token,
        "project_request_confirmation",
        json!({
            "project_id":project1_id,
            "task_summary":"Prepare the migration rollback plan",
            "reason":"Owner approval is required before changing migration operations",
        }),
    )
    .await;
    assert!(
        standalone.get("isError").is_none() || standalone["isError"] == false,
        "{standalone}"
    );
    assert_eq!(
        standalone["structuredContent"]["line_delivery"],
        "not_linked"
    );
    let standalone_action = standalone["structuredContent"]["action_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, text, outcome) = api(
        &fixture,
        reqwest::Method::POST,
        &format!("/api/channels/actions/{standalone_action}/resolve"),
        Some(json!({"decision":"approve","selected_project_id":project1_id})),
    )
    .await;
    api_response_texts.push(text.clone());
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(outcome["action"]["status"], "APPROVED");
    let standalone_thread = outcome["thread_id"].as_str().unwrap().to_string();
    let standalone_project: Option<String> =
        sqlx::query_scalar("SELECT project_id FROM threads WHERE id = ?")
            .bind(&standalone_thread)
            .fetch_one(fixture.db.pool())
            .await
            .unwrap();
    assert_eq!(standalone_project.as_deref(), Some(project1_id.as_str()));

    // Zero raw LINE secret/token persistence across SQLite and every API response body.
    for table in [
        "line_channels",
        "external_chat_messages",
        "pending_channel_actions",
        "attention_items",
    ] {
        let rows = sqlx::query(&format!("SELECT * FROM {table}"))
            .fetch_all(fixture.db.pool())
            .await
            .unwrap();
        for row in rows {
            for ix in 0..row.len() {
                if let Ok(Some(value)) = row.try_get::<Option<String>, _>(ix) {
                    for secret in [
                        CHANNEL_SECRET,
                        ACCESS_TOKEN,
                        DEDICATED_SECRET,
                        DEDICATED_TOKEN,
                    ] {
                        assert!(!value.contains(secret), "raw LINE secret leaked in {table}");
                    }
                }
            }
        }
    }
    for text in api_response_texts {
        for secret in [
            CHANNEL_SECRET,
            ACCESS_TOKEN,
            DEDICATED_SECRET,
            DEDICATED_TOKEN,
        ] {
            assert!(
                !text.contains(secret),
                "raw LINE secret leaked in API response"
            );
        }
    }
    for call in captured(&fixture) {
        // Authorization headers necessarily carry the bearer credential to LINE; message bodies never may.
        let body = call.body.to_string();
        assert!(!body.contains(CHANNEL_SECRET));
        assert!(!body.contains(DEDICATED_SECRET));
    }
}
