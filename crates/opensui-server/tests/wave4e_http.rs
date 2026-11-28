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
    std::env::set_var("OPENSUI_DAEMON_TOKEN", TOKEN);
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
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
            primary_model: "mock-mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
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
        Some(json!({"action": "pin", "interaction_mode": "plan"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let thread: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(thread["interaction_mode"], "plan");
    assert_eq!(thread["pinned"], true);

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
            primary_model: "mock-mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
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
    let mut parent: Value = serde_json::from_str(&body).unwrap();
    let mut causation = parent["id"].as_str().unwrap().to_string();
    for _ in 0..3 {
        let (status, body) = request(
            r,
            Method::POST,
            &format!("/api/agents/{}/mailbox", fx.agent_id),
            Some(json!({
                "body": "chain",
                "from_agent_id": beta.id,
                "causation_id": causation,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        parent = serde_json::from_str(&body).unwrap();
        causation = parent["id"].as_str().unwrap().to_string();
    }
    // The fifth hop in the chain hits hop_count = 4 and is halted with conflict.
    let (status, body) = request(
        r,
        Method::POST,
        &format!("/api/agents/{}/mailbox", beta.id),
        Some(json!({
            "body": "too many hops",
            "from_agent_id": fx.agent_id,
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
