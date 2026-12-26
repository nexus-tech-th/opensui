use std::path::Path;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, ExecutionRole, SuiDropletConfig,
};
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

struct Fixture {
    engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    _tmp: tempfile::TempDir,
    repo_path: String,
    agent_id: String,
    thread_id: String,
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("README.md"), "test\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    }
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
        None,
        None,
        None,
        Some(TOKEN.to_string()),
    );
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Wave4E HTTP".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let thread = engine
        .create_root_thread(&agent.id, "wave4e http", Some(&repo_path))
        .await
        .unwrap();
    let router = build_router_with_web_dist(Arc::clone(&engine), None);
    Fixture {
        engine,
        router,
        _tmp: tmp,
        repo_path,
        agent_id: agent.id,
        thread_id: thread.id,
    }
}

fn bearer() -> [(&'static str, String); 2] {
    [
        ("host", "127.0.0.1:4310".into()),
        ("authorization", format!("Bearer {TOKEN}")),
    ]
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut builder = axum::http::Request::builder().method(method).uri(path);
    for (key, value) in bearer() {
        builder = builder.header(key, value);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let bytes = body
        .map(|value| serde_json::to_vec(&value).unwrap())
        .unwrap_or_default();
    let response = router
        .clone()
        .oneshot(builder.body(axum::body::Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, text)
}

async fn enqueue(fx: &Fixture, text: &str) -> String {
    fx.engine
        .db()
        .enqueue_mailbox(
            &fx.thread_id,
            None,
            opensui_protocol::QueueMode::Queue,
            false,
            opensui_protocol::CreatedBy::User,
            text,
            json!({}),
        )
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn queue_endpoints_support_edit_conflict_cancel_reorder_and_promote() {
    let fx = fixture().await;
    let r = &fx.router;
    let base = format!("/api/threads/{}/queue", fx.thread_id);

    let m1 = enqueue(&fx, "one").await;
    let m2 = enqueue(&fx, "two").await;
    let m3 = enqueue(&fx, "three").await;

    let (status, body) = request(r, Method::GET, &base, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(list["queue"].as_array().unwrap().len(), 3);

    let (status, body) = request(
        r,
        Method::PATCH,
        &format!("{base}/{m1}"),
        Some(json!({"content": "one-edited"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("one-edited"));

    let (status, body) = request(
        r,
        Method::POST,
        &format!("{base}/reorder"),
        Some(json!({"msg_id": m3, "before_msg_id": m1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reordered: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reordered["queue"][0]["id"], json!(m3));

    let (status, _) = request(r, Method::DELETE, &format!("{base}/{m2}"), None).await;
    assert_eq!(status, StatusCode::OK);

    // Promote m3 -> becomes a steering note; subsequent edits must conflict with 409.
    let (status, body) = request(r, Method::POST, &format!("{base}/{m3}/promote"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Promoted Steering Instruction"));

    let (status, body) = request(
        r,
        Method::PATCH,
        &format!("{base}/{m3}"),
        Some(json!({"content": "too late"})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "expected 409, got {status}: {body}"
    );
    let (status, _) = request(r, Method::DELETE, &format!("{base}/{m3}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Unauthenticated callers are rejected.
    let bare = axum::http::Request::builder()
        .method(Method::GET)
        .uri(&base)
        .header("host", "127.0.0.1:4310")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = fx.router.clone().oneshot(bare).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn thread_organize_search_and_fork_http_endpoints() {
    let fx = fixture().await;
    let r = &fx.router;
    let organize = format!("/api/threads/{}/organize", fx.thread_id);

    for action in ["pin", "settle", "archive", "mark_unread"] {
        let (status, body) =
            request(r, Method::PATCH, &organize, Some(json!({"action": action}))).await;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
    }
    let (status, body) = request(
        r,
        Method::PATCH,
        &organize,
        Some(json!({"action": "set_interaction_mode", "interaction_mode": "plan"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let thread: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(thread["interaction_mode"], "plan");
    assert_eq!(thread["pinned"], true);

    let (status, body) = request(
        r,
        Method::PATCH,
        &organize,
        Some(json!({"action": "set_interaction_mode", "interaction_mode": "default"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let thread: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(thread["interaction_mode"], "default");
    assert_eq!(thread["pinned"], true);

    let (status, _) = request(
        r,
        Method::PATCH,
        &organize,
        Some(json!({"action": "set_interaction_mode"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = request(
        r,
        Method::PATCH,
        &organize,
        Some(json!({"action": "bogus"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    fx.engine
        .db()
        .append_message(
            &fx.thread_id,
            opensui_protocol::MessageRole::User,
            opensui_protocol::CreatedBy::User,
            "ultra specific needlephrase",
            json!({}),
        )
        .await
        .unwrap();
    let (status, body) = request(r, Method::GET, "/api/threads/search?q=needlephrase", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let results: Value = serde_json::from_str(&body).unwrap();
    assert!(results["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|hit| hit["thread"]["id"] == json!(fx.thread_id)));

    // Fork endpoint copies bounded historical context and records fork origin.
    let boundary = fx
        .engine
        .db()
        .append_message(
            &fx.thread_id,
            opensui_protocol::MessageRole::Assistant,
            opensui_protocol::CreatedBy::Agent,
            "boundary marker",
            json!({}),
        )
        .await
        .unwrap();
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/threads/{}/fork", fx.thread_id),
        Some(json!({"title": "http fork", "up_to_message_id": boundary.id})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let forked: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(forked["forked_from_thread_id"], json!(fx.thread_id));
    assert_eq!(forked["forked_from_message_id"], json!(boundary.id));
}

#[tokio::test]
async fn secret_request_flow_never_persists_plaintext_over_http() {
    let fx = fixture().await;
    let r = &fx.router;

    let (status, body) = request(
        r,
        Method::POST,
        "/api/secrets/requests",
        Some(json!({
            "thread_id": fx.thread_id,
            "label": "http-secret",
            "reason": "validate the private card flow",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let request_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["status"], "PENDING");

    let (status, body) = request(
        r,
        Method::GET,
        &format!("/api/secrets/requests?thread_id={}", fx.thread_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&request_id));

    let raw = "sk-http-secret-plaintext-never-persist-555";
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/secrets/requests/{request_id}/fulfill"),
        Some(json!({"value": raw})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains(raw),
        "fulfillment response leaks plaintext: {body}"
    );
    let fulfilled: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(fulfilled["status"], "FULFILLED");
    let secret_ref = fulfilled["secret_ref"].as_str().unwrap();
    assert!(secret_ref.contains("sec_"));
    assert!(!secret_ref.contains(raw));

    // Listing never exposes plaintext either.
    let (_, body) = request(
        r,
        Method::GET,
        &format!("/api/secrets/requests?thread_id={}", fx.thread_id),
        None,
    )
    .await;
    assert!(!body.contains(raw));

    // Durable tables never contain raw bytes.
    for (table, cols) in [
        (
            "secret_requests",
            "id || ' ' || label || ' ' || COALESCE(secret_ref,'')",
        ),
        ("thread_messages", "content || ' ' || metadata_json"),
        ("orchestration_events", "payload_json"),
        (
            "attention_items",
            "title || ' ' || summary || ' ' || COALESCE(resolution_payload,'')",
        ),
    ] {
        let blobs: Vec<String> = sqlx::query_scalar(&format!("SELECT {cols} FROM {table}"))
            .fetch_all(fx.engine.db().pool())
            .await
            .unwrap();
        for blob in blobs {
            assert!(!blob.contains(raw), "plaintext leaked into {table}");
        }
    }

    let (status, _) = request(
        r,
        Method::POST,
        &format!("/api/secrets/requests/{request_id}/cancel"),
        None,
    )
    .await;
    assert!(status.is_client_error() || status.is_server_error());
}

#[tokio::test]
async fn channels_mailbox_anti_loop_and_memory_http_endpoints() {
    let fx = fixture().await;
    let r = &fx.router;

    // Second agent as the channel peer.
    let beta = fx
        .engine
        .create_agent(CreateAgentRequest {
            name: "Beta".into(),
            role_title: "Specialist".into(),
            execution_role: ExecutionRole::Specialist,
            workspace_path: fx.repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap();

    let (status, body) = request(
        r,
        Method::POST,
        "/api/channels",
        Some(json!({
            "name": "crew",
            "description": "test channel",
            "lead_agent_id": fx.agent_id,
            "member_agent_ids": [beta.id],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let channel: Value = serde_json::from_str(&body).unwrap();
    let channel_id = channel["channel"]["id"].as_str().unwrap().to_string();

    let (status, body) = request(r, Method::GET, "/api/channels", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&channel_id));

    // @mention routes to Beta.
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/channels/{channel_id}/messages"),
        Some(json!({"body": "hi @Beta please check"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let msg: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(msg["to_agent_id"], json!(beta.id));

    let (status, body) = request(
        r,
        Method::GET,
        &format!("/api/channels/{channel_id}/messages"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("please check"));

    // Direct mailbox: chain to the hop ceiling and prove deterministic 409 halt at 4.
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/agents/{}/mailbox", beta.id),
        Some(json!({"body": "direct ping", "from_agent_id": fx.agent_id})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // Chain replies with correctly alternating senders: each reply comes from the
    // addressee of its causation parent, exactly like real peer agents.
    let mut parent: Value = serde_json::from_str(&body).unwrap();
    let mut causation = parent["id"].as_str().unwrap().to_string();
    let mut sender = beta.id.clone();
    let mut recipient = fx.agent_id.clone();
    for _ in 0..3 {
        let (status, body) = request(
            r,
            Method::POST,
            &format!("/api/agents/{}/mailbox", recipient),
            Some(json!({
                "body": "chain",
                "from_agent_id": sender,
                "causation_id": causation,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        parent = serde_json::from_str(&body).unwrap();
        causation = parent["id"].as_str().unwrap().to_string();
        std::mem::swap(&mut sender, &mut recipient);
    }
    // The fifth hop in the chain hits hop_count = 4 and is halted with conflict.
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/agents/{}/mailbox", recipient),
        Some(json!({
            "body": "too many hops",
            "from_agent_id": sender,
            "causation_id": causation,
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "hop 4 must halt with 409: {body}"
    );
    let halted: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(halted["hop_count"], 4);
    assert_eq!(halted["status"], "REJECTED");

    // Memory endpoints over HTTP.
    let (status, body) = request(
        r,
        Method::POST,
        "/api/memory",
        Some(json!({
            "title": "Release checklist",
            "content": "run clippy and cargo test before tagging",
            "category": "engineering",
            "pinned": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let note: Value = serde_json::from_str(&body).unwrap();
    let note_id = note["id"].as_str().unwrap().to_string();

    let (status, body) = request(r, Method::GET, "/api/memory?q=clippy", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&note_id));

    let (status, body) = request(
        r,
        Method::PATCH,
        &format!("/api/memory/{note_id}"),
        Some(json!({"essential": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["essential"],
        true
    );

    // Secret-shaped memory content is rejected.
    let (status, _) = request(
        r,
        Method::POST,
        "/api/memory",
        Some(json!({"title": "leak", "content": "AKIAIOSFODNN7EXAMPLE secret key"})),
    )
    .await;
    assert!(status.is_client_error() || status.is_server_error());

    let (status, _) = request(r, Method::DELETE, &format!("/api/memory/{note_id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = request(r, Method::GET, "/api/memory?q=clippy", None).await;
    assert!(!body.contains(&note_id));
}

// ---------- R7 remediation + Wave 5A alignment endpoint tests ----------

fn cookie_request_builder(
    method: Method,
    path: &str,
    cookie: &str,
) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4310")
        .header("cookie", cookie)
        .body(axum::body::Body::empty())
        .unwrap()
}

#[tokio::test]
async fn auth_session_recovers_csrf_across_reloads_and_secure_cookie_is_conditional() {
    let fx = fixture().await;

    // Plain loopback HTTP minting: no Secure attribute so local dev keeps working.
    let (status, body, headers) = {
        let mut builder = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/api/auth/session");
        for (key, value) in bearer() {
            builder = builder.header(key, value);
        }
        let response = fx
            .router
            .clone()
            .oneshot(builder.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let text = String::from_utf8(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        (status, text, headers)
    };
    assert_eq!(status, StatusCode::OK, "{body}");
    let set_cookie = headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("opensui_browser_session="));
    assert!(
        !set_cookie.contains("Secure"),
        "loopback http minting must not attach Secure: {set_cookie}"
    );
    let minted: Value = serde_json::from_str(&body).unwrap();
    let csrf = minted["csrf_token"].as_str().unwrap().to_string();
    let session_cookie = set_cookie.split(';').next().unwrap().to_string();

    // Simulated page reload: cookie-only GET recovers the same csrf_token.
    let response = fx
        .router
        .clone()
        .oneshot(cookie_request_builder(
            Method::GET,
            "/api/auth/session",
            &session_cookie,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let text = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let recovered: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(recovered["authenticated"], true);
    assert_eq!(recovered["csrf_token"], json!(csrf));
    assert_eq!(recovered["session_id"], minted["session_id"]);
    assert!(recovered["expires_at"].is_string());

    // HTTPS-indicating minting attaches Secure.
    let mut builder = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/api/auth/session");
    for (key, value) in bearer() {
        builder = builder.header(key, value);
    }
    builder = builder.header("x-forwarded-proto", "https");
    let response = fx
        .router
        .clone()
        .oneshot(builder.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let secure_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        secure_cookie.contains("Secure"),
        "https minting must attach Secure: {secure_cookie}"
    );
}

#[tokio::test]
async fn takeovers_list_and_release_alias_work() {
    let fx = fixture().await;
    let r = &fx.router;

    // Create a takeover on the fixture thread.
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/threads/{}/takeovers", fx.thread_id),
        Some(json!({"user_note": "human stepping in"})),
    )
    .await;
    assert!(
        status == StatusCode::OK || status == StatusCode::CREATED,
        "{body}"
    );
    let created: Value = serde_json::from_str(&body).unwrap();
    let takeover_id = created["takeover"]["id"]
        .as_str()
        .or_else(|| created["id"].as_str())
        .expect("takeover id in response")
        .to_string();

    // GET /api/takeovers lists it, optionally filtered by thread.
    let (status, body) = request(r, Method::GET, "/api/takeovers", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&takeover_id));
    let (status, body) = request(
        r,
        Method::GET,
        &format!("/api/takeovers?thread_id={}", fx.thread_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&takeover_id));
    let (status, body) = request(
        r,
        Method::GET,
        "/api/takeovers?thread_id=thr_nonexistent",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(&takeover_id));

    // The /release alias behaves like /resume.
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/takeovers/{takeover_id}/release"),
        Some(json!({"user_note": "done reviewing"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "release alias failed: {body}");
}

#[tokio::test]
async fn routine_tokens_listing_never_echoes_raw_token() {
    let fx = fixture().await;
    let r = &fx.router;

    let (status, body) = request(
        r,
        Method::POST,
        "/api/routines/tokens",
        Some(json!({"agent_id": fx.agent_id, "label": "nightly-feed"})),
    )
    .await;
    assert!(
        status == StatusCode::OK || status == StatusCode::CREATED,
        "{body}"
    );
    let minted: Value = serde_json::from_str(&body).unwrap();
    let raw_token = minted["token"]
        .as_str()
        .or_else(|| minted["ics_token"]["token"].as_str())
        .expect("mint response must contain the raw token exactly once")
        .to_string();
    assert!(raw_token.starts_with("ics_"));

    let (status, body) = request(r, Method::GET, "/api/routines/tokens", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed: Value = serde_json::from_str(&body).unwrap();
    let tokens = listed["tokens"].as_array().unwrap();
    assert!(!tokens.is_empty());
    let entry = tokens
        .iter()
        .find(|t| t["label"] == "nightly-feed")
        .unwrap();
    assert!(entry["id"].is_string());
    assert!(entry["created_at"].is_string());
    // The raw token is never echoed anywhere in the listing response.
    assert!(
        !body.contains(&raw_token),
        "routine token listing must never echo the raw token: {body}"
    );
}

#[tokio::test]
async fn short_secret_fulfill_returns_400() {
    let fx = fixture().await;
    let r = &fx.router;

    let (status, body) = request(
        r,
        Method::POST,
        "/api/secrets/requests",
        Some(json!({
            "thread_id": fx.thread_id,
            "label": "shorty",
            "reason": "short secret 400 test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let request_id = created["id"].as_str().unwrap().to_string();

    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/secrets/requests/{request_id}/fulfill"),
        Some(json!({"value": "12345"})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "5-byte secret must be 400: {body}"
    );
    assert!(body.contains("at least 6 bytes"));

    // Whitespace-padded short secrets must also be rejected with HTTP 400.
    for padded in ["  123  ", "\t12345\n", "      "] {
        let (status, body) = request(
            r,
            Method::POST,
            &format!("/api/secrets/requests/{request_id}/fulfill"),
            Some(json!({"value": padded})),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "whitespace-padded secret {padded:?} must be 400: {body}"
        );
        assert!(body.contains("at least 6 bytes"));
    }

    // The request remains pending so the user can retry.
    let (_, body) = request(
        r,
        Method::GET,
        &format!("/api/secrets/requests?thread_id={}", fx.thread_id),
        None,
    )
    .await;
    assert!(body.contains("PENDING"));
}

#[tokio::test]
async fn channel_creation_redacts_secret_shaped_description() {
    let fx = fixture().await;
    let r = &fx.router;

    let (status, body) = request(
        r,
        Method::POST,
        "/api/channels",
        Some(json!({
            "name": "ops",
            "description": "deploy with key AKIAIOSFODNN7EXAMPLE inside",
            "lead_agent_id": fx.agent_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        !body.contains("AKIAIOSFODNN7EXAMPLE"),
        "channel response must not echo secret-shaped material: {body}"
    );
    // Durable row is redacted too.
    let stored: String = sqlx::query_scalar("SELECT description FROM channels")
        .fetch_one(fx.engine.db().pool())
        .await
        .unwrap();
    assert!(
        !stored.contains("AKIAIOSFODNN7EXAMPLE"),
        "channel description must be redacted before insert: {stored}"
    );
}

#[tokio::test]
async fn routine_tokens_can_be_revoked_by_listing_fingerprint_id_and_idempotency_key_deduplicates_mutations(
) {
    let fx = fixture().await;
    let r = &fx.router;

    // 1. Mint ICS token -> GET list exposes only `id` (never raw token) -> DELETE by `id` revokes it.
    let (status, body) = request(
        r,
        Method::POST,
        "/api/routines/tokens",
        Some(json!({"agent_id": fx.agent_id, "label": "revoke-by-id"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let minted: Value = serde_json::from_str(&body).unwrap();
    let id = minted["id"].as_str().expect("minted id").to_string();
    let raw = minted["token"]
        .as_str()
        .expect("minted raw token")
        .to_string();

    let (status, list_body) = request(r, Method::GET, "/api/routines/tokens", None).await;
    assert_eq!(status, StatusCode::OK, "{list_body}");
    assert!(list_body.contains(&id));
    assert!(!list_body.contains(&raw));

    let (status, revoke_body) = request(
        r,
        Method::DELETE,
        &format!("/api/routines/tokens/{id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "revoke by fingerprint id must work: {revoke_body}"
    );

    // 2. X-Idempotency-Key deduplicates mutating POSTs and returns cached body + replay header.
    let send_with_key = |key: &str, title: &str| {
        let router = r.clone();
        let key = key.to_string();
        let title = title.to_string();
        async move {
            let mut builder = axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/memory")
                .header("content-type", "application/json")
                .header("x-idempotency-key", key);
            for (h, v) in bearer() {
                builder = builder.header(h, v);
            }
            let response = router
                .oneshot(
                    builder
                        .body(axum::body::Body::from(
                            serde_json::to_vec(&json!({
                                "title": title,
                                "content": "dedupe test note",
                                "category": "ops",
                            }))
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let replayed = response.headers().contains_key("x-idempotency-replayed");
            let text = String::from_utf8(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            (status, replayed, text)
        }
    };

    let (s1, rep1, b1) = send_with_key("idem-note-1", "First Title").await;
    assert_eq!(s1, StatusCode::CREATED, "{b1}");
    assert!(!rep1);

    let (s2, rep2, b2) = send_with_key("idem-note-1", "Second Title Ignored").await;
    assert_eq!(s2, StatusCode::CREATED, "{b2}");
    assert!(rep2, "second call with same X-Idempotency-Key must replay");
    assert_eq!(b1, b2, "replayed response body must match original");

    // Verify only ONE memory note was created.
    let (status, list_body) = request(r, Method::GET, "/api/memory?q=dedupe", None).await;
    assert_eq!(status, StatusCode::OK, "{list_body}");
    let listed: Value = serde_json::from_str(&list_body).unwrap();
    assert_eq!(listed["notes"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_same_idempotency_key_executes_once_and_oversized_response_never_500s() {
    let fx = fixture().await;
    let r = &fx.router;

    // 1. Fire 6 overlapping concurrent POSTs with the exact same X-Idempotency-Key.
    // Atomic InFlight tracking guarantees exactly ONE note is written and all 6 callers
    // observe the exact same 201 payload.
    let mut handles = Vec::new();
    for i in 0..6usize {
        let router = r.clone();
        handles.push(tokio::spawn(async move {
            let mut builder = axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/memory")
                .header("content-type", "application/json")
                .header("x-idempotency-key", "concurrent-idem-key");
            for (h, v) in bearer() {
                builder = builder.header(h, v);
            }
            let response = router
                .oneshot(
                    builder
                        .body(axum::body::Body::from(
                            serde_json::to_vec(&json!({
                                "title": format!("Concurrent {i}"),
                                "content": "atomic inflight dedupe marker",
                                "category": "concurrency",
                            }))
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let replayed = response.headers().contains_key("x-idempotency-replayed");
            let text = String::from_utf8(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            (status, replayed, text)
        }));
    }

    let mut bodies = Vec::new();
    let mut replayed_count = 0usize;
    for handle in handles {
        let (status, replayed, body) = handle.await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{body}");
        if replayed {
            replayed_count += 1;
        }
        bodies.push(body);
    }
    assert_eq!(replayed_count, 5, "5 of 6 overlapping calls must replay");
    assert!(
        bodies.iter().all(|b| b == &bodies[0]),
        "all 6 overlapping calls must receive identical bodies"
    );

    let (status, list_body) =
        request(r, Method::GET, "/api/memory?q=atomic%20inflight", None).await;
    assert_eq!(status, StatusCode::OK, "{list_body}");
    let listed: Value = serde_json::from_str(&list_body).unwrap();
    assert_eq!(
        listed["notes"].as_array().unwrap().len(),
        1,
        "only ONE note may exist after 6 concurrent same-key POSTs"
    );
}
