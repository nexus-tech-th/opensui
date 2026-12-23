use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, AttentionKind, BusyMessageMode, CreateAgentRequest, ExecutionRole,
};
use opensui_server::{
    build_router, build_router_with_web_dist, build_router_with_web_dist_and_allowed_hosts,
    AllowedHosts,
};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

async fn fixture() -> (Arc<OrchestratorEngine>, axum::Router) {
    std::env::set_var("OPENSUI_DAEMON_TOKEN", TOKEN);
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tempfile::tempdir().unwrap().path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let router = build_router(Arc::clone(&engine));
    (engine, router)
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut b = axum::http::Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let bytes = body
        .map(|v| serde_json::to_vec(&v).unwrap())
        .unwrap_or_default();
    let resp = router
        .clone()
        .oneshot(b.body(axum::body::Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let text = String::from_utf8(
        to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, text)
}

fn loopback() -> [(&'static str, &'static str); 2] {
    [
        ("host", "127.0.0.1:4310"),
        (
            "authorization",
            concat!(
                "Bearer ",
                "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
            ),
        ),
    ]
}

#[tokio::test]
async fn daemon_host_origin_and_bearer_boundary_is_enforced() {
    let (_engine, router) = fixture().await;
    let auth = loopback();

    let (status, _) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[("host", "evil.example")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[("host", "127.0.0.1")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[
            ("host", "127.0.0.1"),
            ("authorization", auth[1].1),
            ("origin", "https://evil.example"),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = request(&router, Method::GET, "/api/not-a-route", &auth, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not_found"));
    let (status, body) = request(
        &router,
        Method::GET,
        "/health",
        &[("host", "localhost:4310")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("auth_required"));
}

#[tokio::test]
async fn explicit_allowed_hosts_enable_remote_access_without_weakening_dns_rebinding_boundary() {
    std::env::set_var("OPENSUI_DAEMON_TOKEN", TOKEN);
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let bearer = format!("Bearer {TOKEN}");

    let default_router = build_router_with_web_dist_and_allowed_hosts(
        Arc::clone(&engine),
        None,
        AllowedHosts::default(),
    );
    let (status, body) = request(
        &default_router,
        Method::GET,
        "/api/agents",
        &[("host", "my-vps.ts.net"), ("authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("forbidden_host"));

    let allowed_hosts = AllowedHosts::parse(["my-vps.ts.net"]).unwrap();
    let router =
        build_router_with_web_dist_and_allowed_hosts(Arc::clone(&engine), None, allowed_hosts);
    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[
            ("host", "my-vps.ts.net"),
            ("origin", "https://my-vps.ts.net"),
            ("authorization", &bearer),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "allowed remote host failed: {body}");

    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[("host", "evil.example"), ("authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("forbidden_host"));

    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[
            ("host", "my-vps.ts.net"),
            ("origin", "https://evil.example"),
            ("authorization", &bearer),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("forbidden_origin"));

    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agents",
        &[("host", "my-vps.ts.net:4310"), ("authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("forbidden_host"));

    let direct_hosts = AllowedHosts::parse(["my-vps.ts.net:4310"]).unwrap();
    let direct_router = build_router_with_web_dist_and_allowed_hosts(engine, None, direct_hosts);
    let (status, body) = request(
        &direct_router,
        Method::GET,
        "/api/agents",
        &[
            ("host", "my-vps.ts.net:4310"),
            ("origin", "http://my-vps.ts.net:4310"),
            ("authorization", &bearer),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "exact host:port failed: {body}");
}

#[tokio::test]
async fn secrets_attention_and_path_security_contracts_fail_closed() {
    let (engine, router) = fixture().await;
    let auth = loopback();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Security Test".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo.to_string_lossy().to_string(),
            standing_instructions: String::new(),
            droplet_config: Default::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock".into(),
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
        .create_root_thread(&agent.id, "security", Some(&repo.to_string_lossy()))
        .await
        .unwrap();

    let (status, body) = request(
        &router,
        Method::POST,
        "/api/secrets",
        &auth,
        Some(json!({
            "name":"deploy-key", "value":"sk-test-secret-value-123456", "scope_thread_id":thread.id
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(body.contains("secret_ref"));
    assert!(!body.contains("sk-test-secret-value-123456"));

    let item = engine
        .db()
        .create_attention_item(
            &agent.id,
            Some(&thread.id),
            None,
            AttentionKind::SecretRequest,
            "need secret",
            "summary",
            &[],
        )
        .await
        .unwrap();
    let (status, _) = request(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", item.id),
        &auth,
        Some(json!({"secret":"raw"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = request(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", item.id),
        &auth,
        Some(json!({"choice":"use vault ref"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", item.id),
        &auth,
        Some(json!({"choice":"again"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let escape = format!("{}/../{}", repo.display(), repo.display());
    let (status, _) = request(
        &router,
        Method::POST,
        "/api/index/context-pack",
        &auth,
        Some(json!({
            "repo_path": escape, "query":"security"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn spa_fallback_still_enforces_host_cookie_and_api_404() {
    let (engine, _) = fixture().await;
    let dist = tempfile::tempdir().unwrap();
    std::fs::write(
        dist.path().join("index.html"),
        "<!doctype html><div id=root></div>",
    )
    .unwrap();
    let router = build_router_with_web_dist(engine, Some(dist.path().to_path_buf()));
    let auth = loopback();

    // Foreign Host on / must be blocked even with SPA fallback mounted.
    let (status, _) = request(&router, Method::GET, "/", &[("host", "rebind.evil")], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Loopback GET / must succeed but must never hand out the daemon token or mint
    // an unauthenticated browser session cookie (Audit A7 P0-1).
    let root_resp = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::GET)
                .uri("/")
                .header("host", "127.0.0.1:4310")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(root_resp.status(), StatusCode::OK);
    let cookie = root_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cookie.is_empty(), "unexpected cookie: {cookie}");

    // Unknown /api/* must NEVER fall through to SPA 200 index.html.
    let (status, _) = request(
        &router,
        Method::GET,
        "/api/unknown",
        &[("host", "127.0.0.1:4310")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = request(&router, Method::GET, "/api/unknown", &auth, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not_found"));
}

#[tokio::test]
async fn tauri_origin_cors_preflight_allowed_while_foreign_origin_blocked() {
    let (_engine, router) = fixture().await;
    let auth = loopback();

    // Tauri bundled desktop preflight must return 204 with exact Origin echo (no auth required on OPTIONS).
    let preflight = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/agents")
                .header("host", "127.0.0.1:4310")
                .header("origin", "tauri://localhost")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("tauri://localhost")
    );

    // Authenticated GET from Tauri origin receives echoed Access-Control-Allow-Origin.
    let tauri_get = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::GET)
                .uri("/api/agents")
                .header("host", "127.0.0.1:4310")
                .header("origin", "tauri://localhost")
                .header("authorization", auth[1].1)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tauri_get.status(), StatusCode::OK);
    assert_eq!(
        tauri_get
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("tauri://localhost")
    );

    // Foreign preflight MUST be rejected 403 with zero CORS headers.
    let evil_preflight = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/agents")
                .header("host", "127.0.0.1:4310")
                .header("origin", "https://evil.example")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(evil_preflight.status(), StatusCode::FORBIDDEN);
    assert!(evil_preflight
        .headers()
        .get("access-control-allow-origin")
        .is_none());
}

#[tokio::test]
async fn wave6d_secret_entropy_and_upfront_playbook_thread_validation() {
    let (engine, router) = fixture().await;
    let auth = loopback();

    // 1. Interior-whitespace padded secret `"ab    cd"` (only 4 non-ws chars) must be rejected 400.
    let (status, _) = request(
        &router,
        Method::POST,
        "/api/secrets",
        &auth,
        Some(json!({"name": "PADDED", "value": "ab    cd"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Also test secret-request fulfillment rejects `"ab    cd"`.
    let repo = tempfile::tempdir().unwrap();
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "sec-agent".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo.path().to_string_lossy().to_string(),
            standing_instructions: String::new(),
            droplet_config: Default::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "medium".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::WorkspaceOnly,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
        })
        .await
        .unwrap();
    let thread = engine
        .create_root_thread(
            &agent.id,
            "sec-thread",
            Some(&repo.path().to_string_lossy()),
        )
        .await
        .unwrap();
    let secret_req = engine
        .create_secret_request(&thread.id, &agent.id, "DEPLOY_KEY", "need token", Some(300))
        .await
        .unwrap();
    let (status, _) = request(
        &router,
        Method::POST,
        &format!("/api/secrets/requests/{}/fulfill", secret_req.id),
        &auth,
        Some(json!({"value": "ab    cd"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 2. `run_playbook` MUST validate `thread_id` upfront BEFORE inserting a playbook run or
    // executing ANY node — even for a playbook with NO ClosedLoopVerify node (only HumanGate).
    let (status, pb_text) = request(
        &router,
        Method::POST,
        "/api/playbooks",
        &auth,
        Some(json!({
            "slug": "gate-only-upfront-thread-check",
            "title": "Gate Only Playbook",
            "markdown": "# Gate Only Playbook\n"
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create playbook failed: {pb_text}"
    );
    let pb: Value = serde_json::from_str(&pb_text).unwrap();
    let pb_id = pb["id"].as_str().unwrap();
    let gate_only_ir = json!({
        "id": pb_id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": {
                    "type": "human_gate",
                    "config": { "card": "review" }
                },
                "depends_on": [],
                "input_ports": [],
                "output_ports": []
            }
        },
        "edges": []
    });

    let runs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    let attention_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();

    for bad_tid in [
        json!("nonexistent-thread-id"),
        json!("system"),
        json!("   "),
        json!(123),
    ] {
        let (status, body) = request(
            &router,
            Method::POST,
            &format!("/api/playbooks/{pb_id}/run"),
            &auth,
            Some(json!({
                "ir": gate_only_ir,
                "thread_id": bad_tid,
            })),
        )
        .await;
        assert!(
            status.is_client_error(),
            "expected client error for bad thread_id={bad_tid:?}, got {status}: {body}"
        );
    }

    let runs_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    let attention_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    assert_eq!(
        runs_before, runs_after,
        "invalid thread_id must fail BEFORE insert_playbook_run"
    );
    assert_eq!(
        attention_before, attention_after,
        "invalid thread_id must fail BEFORE executing HumanGate node"
    );

    // Positive control: the exact same gate-only playbook succeeds with a real thread_id.
    let (status, ok_body) = request(
        &router,
        Method::POST,
        &format!("/api/playbooks/{pb_id}/run"),
        &auth,
        Some(json!({
            "ir": gate_only_ir,
            "thread_id": thread.id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "valid thread_id failed: {ok_body}");
    let runs_valid: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    let attention_valid: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    assert_eq!(runs_valid, runs_before + 1);
    assert_eq!(attention_valid, attention_before + 1);
}

#[tokio::test]
async fn baseline_security_headers_health_endpoints_capacitor_cors_and_rate_limit() {
    let (_engine, router) = fixture().await;

    // 1. /health/live and /health/ready return 200 OK with baseline security headers + x-request-id.
    for path in ["/health", "/health/live", "/health/ready"] {
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(Method::GET)
                    .uri(path)
                    .header("host", "127.0.0.1:4310")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "health route {path} failed");
        assert_eq!(
            resp.headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            resp.headers()
                .get("x-frame-options")
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            resp.headers()
                .get("referrer-policy")
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        assert!(
            resp.headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|id| !id.is_empty()),
            "missing x-request-id header on {path}"
        );
    }

    // 2. Official Capacitor iOS (`capacitor://localhost`) and Android (`https://localhost`)
    //    origins receive audited non-credentialed CORS preflight headers.
    for mobile_origin in ["capacitor://localhost", "https://localhost"] {
        let cap_preflight = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/api/agents")
                    .header("host", "127.0.0.1:4310")
                    .header("origin", mobile_origin)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            cap_preflight.status(),
            StatusCode::NO_CONTENT,
            "preflight failed for {mobile_origin}"
        );
        assert_eq!(
            cap_preflight
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(mobile_origin)
        );
        assert!(
            cap_preflight
                .headers()
                .get("access-control-allow-credentials")
                .is_none(),
            "mobile shell CORS must remain non-credentialed"
        );
    }

    // 3. Public auth ingress enforces sliding-window rate limiting with 429 + Retry-After.
    let mut hit_429 = false;
    for _ in 0..65 {
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(Method::POST)
                    .uri("/api/auth/sign-in")
                    .header("host", "127.0.0.1:4310")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"code":"invalid"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            assert!(resp.headers().get("retry-after").is_some());
            hit_429 = true;
            break;
        }
    }
    assert!(hit_429, "expected /api/auth/sign-in flood to trigger 429");
}
