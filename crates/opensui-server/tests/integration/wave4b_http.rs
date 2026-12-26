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
}

fn success_command() -> &'static str {
    "echo ok"
}

fn secret_length_echo_command(var_name: &str, len: usize) -> String {
    if cfg!(windows) {
        format!(
            "if defined {var_name} (if \"%{var_name}:~{len}%\"==\"\" (if not \"%{var_name}:~{}%\"==\"\" (echo seen=%{var_name}%) else (exit 1)) else (exit 1)) else (exit 1)",
            len.saturating_sub(1)
        )
    } else {
        format!("test -n \"${var_name}\" && test \"${{#var_name}}\" -eq {len} && echo \"seen=${var_name}\"")
    }
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src/core")).unwrap();
    std::fs::write(
        path.join("src/lib.rs"),
        "pub mod core;\npub fn entrypoint() -> bool { core::answer() == 42 }\n",
    )
    .unwrap();
    std::fs::write(
        path.join("src/core/mod.rs"),
        "pub fn answer() -> usize { 42 }\n",
    )
    .unwrap();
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
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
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
            name: "Wave4B Test".into(),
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
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><div id=root></div>",
    )
    .unwrap();
    let router = build_router_with_web_dist(Arc::clone(&engine), Some(dist));
    Fixture {
        engine,
        router,
        _tmp: tmp,
        repo_path,
        agent_id: agent.id,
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
    headers: &[(&str, String)],
    body: Option<Value>,
) -> (StatusCode, String, axum::http::HeaderMap) {
    let mut builder = axum::http::Request::builder().method(method).uri(path);
    for (key, value) in headers {
        builder = builder.header(*key, value);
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
    let headers = response.headers().clone();
    let text = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, text, headers)
}

fn cookie_header(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn browser_sessions_are_revocable_csrf_bound_and_never_leak_daemon_token() {
    let fixture = fixture().await;
    let router = fixture.router;
    let host = [("host", "127.0.0.1:4310".to_string())];

    let (status, body, headers) = request(&router, Method::GET, "/", &host, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains(TOKEN));
    assert!(headers.get("set-cookie").is_none());

    let (status, body, _) = request(&router, Method::GET, "/api/auth/status", &host, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status_json["authenticated"], false);
    assert_eq!(status_json["mode"], "none");

    let (status, body, headers) =
        request(&router, Method::POST, "/api/auth/session", &bearer(), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session: Value = serde_json::from_str(&body).unwrap();
    assert!(!body.contains(TOKEN));
    let set_cookie = headers
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("opensui_browser_session="));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(!set_cookie.contains(TOKEN));
    let cookie = cookie_header(&set_cookie);
    let csrf = session["csrf_token"].as_str().unwrap().to_string();

    let cookie_headers = [
        ("host", "127.0.0.1:4310".to_string()),
        ("cookie", cookie.clone()),
    ];
    let (status, body, _) = request(
        &router,
        Method::GET,
        "/api/auth/status",
        &cookie_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status_json["authenticated"], true);
    assert_eq!(status_json["mode"], "session");

    // A browser cookie alone must not be able to mint more sessions; the direct daemon
    // bearer token remains the bootstrap credential.
    let cookie_csrf_headers = [
        ("host", "127.0.0.1:4310".to_string()),
        ("cookie", cookie.clone()),
        ("x-opensui-csrf", csrf.clone()),
    ];
    let (status, _, _) = request(
        &router,
        Method::POST,
        "/api/auth/session",
        &cookie_csrf_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body, _) = request(
        &router,
        Method::POST,
        "/api/auth/logout",
        &cookie_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("csrf"));

    let (status, _, _) = request(
        &router,
        Method::POST,
        "/api/auth/logout",
        &cookie_csrf_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = request(&router, Method::GET, "/api/agents", &cookie_headers, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ics_feed_uses_only_opaque_revocable_tokens() {
    let fixture = fixture().await;
    let router = fixture.router;
    sqlx::query("INSERT INTO routines (id, agent_id, name, trigger_kind, trigger_config_json, prompt_template, enabled, created_at) VALUES ('routine-wave4b', ?, 'Nightly verification', 'cron', '{\"duration_minutes\":30}', 'redacted prompt', 1, '2026-01-01T00:00:00.000Z')")
        .bind(&fixture.agent_id)
        .execute(fixture.engine.db().pool())
        .await
        .unwrap();

    let (status, body, _) = request(
        &router,
        Method::POST,
        "/api/routines/tokens",
        &bearer(),
        Some(json!({"agent_id": fixture.agent_id, "label": "calendar"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let minted: Value = serde_json::from_str(&body).unwrap();
    let token = minted["token"].as_str().unwrap().to_string();
    assert_ne!(token, TOKEN);

    let host = [("host", "127.0.0.1:4310".to_string())];
    let (status, ics, _) = request(
        &router,
        Method::GET,
        &format!("/routines/{token}.ics"),
        &host,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ics}");
    assert!(ics.contains("BEGIN:VCALENDAR"));
    assert!(ics.contains("Nightly verification"));

    let (status, _, _) = request(
        &router,
        Method::GET,
        "/routines/not-a-real-token.ics",
        &host,
        None,
    )
    .await;
    assert!(matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));

    let (status, body, _) = request(
        &router,
        Method::DELETE,
        &format!("/api/routines/tokens/{token}"),
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, _) = request(
        &router,
        Method::GET,
        &format!("/routines/{token}.ics"),
        &host,
        None,
    )
    .await;
    assert!(matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));
}

#[tokio::test]
async fn mission_http_flow_builds_links_ticks_and_exposes_real_dag() {
    let fixture = fixture().await;
    let router = fixture.router;
    let mission_body = json!({
        "title": "Build the first vertical slice",
        "mode": "greenfield_build",
        "repo_path": fixture.repo_path,
        "goal": "Implement a small vertical slice",
        "config": {
            "greenfield": {"milestones": [{
                "key": "foundation",
                "title": "Foundation",
                "target_paths": ["src/**"],
                "acceptance_criteria": ["foundation exists"],
                "slices": [{
                    "key": "core",
                    "title": "Core slice",
                    "target_paths": ["src/core/**"],
                    "acceptance_criteria": ["core behavior verified"]
                }]
            }]}
        }
    });
    let (status, body, _) = request(
        &router,
        Method::POST,
        "/api/missions",
        &bearer(),
        Some(mission_body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mission: Value = serde_json::from_str(&body).unwrap();
    let mission_id = mission["id"].as_str().unwrap().to_string();
    assert!(mission["active_items"].as_u64().unwrap() >= 2);

    let orchestrator_thread_id: Option<String> =
        sqlx::query_scalar("SELECT orchestrator_thread_id FROM missions WHERE id = ?")
            .bind(&mission_id)
            .fetch_one(fixture.engine.db().pool())
            .await
            .unwrap();
    assert!(
        orchestrator_thread_id.is_some(),
        "mission did not link a dedicated orchestrator thread"
    );

    let (status, body, _) = request(
        &router,
        Method::POST,
        &format!("/api/missions/{mission_id}/tick"),
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tick: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(tick["mission_id"], mission_id);
    assert!(!tick["watcher"]["burns_zero_tokens"].as_bool().unwrap());
    let (status, body, _) = request(
        &router,
        Method::POST,
        &format!("/api/missions/{mission_id}/tick"),
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second_tick: Value = serde_json::from_str(&body).unwrap();
    assert!(second_tick["watcher"]["burns_zero_tokens"]
        .as_bool()
        .unwrap());

    let (status, body, _) = request(
        &router,
        Method::GET,
        &format!("/api/missions/{mission_id}/dag"),
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let dag: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(dag["mission"]["id"], mission_id);
    assert!(dag["items"].as_array().unwrap().len() >= 2);
    assert!(!dag["dependencies"].as_array().unwrap().is_empty());
    assert!(dag["stuck_signals"].as_array().unwrap().is_empty());
    assert!(dag["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["title"] == "Core slice"));
}

#[tokio::test]
async fn living_wiki_generates_cited_markdown_and_mermaid() {
    let fixture = fixture().await;
    let router = fixture.router;
    let (status, body, _) = request(
        &router,
        Method::POST,
        "/api/index/wiki/regenerate",
        &bearer(),
        Some(json!({"repo_path": fixture.repo_path})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let report: Value = serde_json::from_str(&body).unwrap();
    assert!(report["page_count"].as_u64().unwrap() >= 1);

    let (status, body, _) = request(
        &router,
        Method::GET,
        &format!("/api/index/wiki?repo_path={}", fixture.repo_path),
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pages: Value = serde_json::from_str(&body).unwrap();
    let first = pages["pages"].as_array().unwrap().first().unwrap().clone();
    let page_id = first["id"].as_str().unwrap().to_string();

    let (status, body, _) = request(
        &router,
        Method::GET,
        &format!("/api/index/wiki/{page_id}"),
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let page: Value = serde_json::from_str(&body).unwrap();
    let markdown = page["markdown"].as_str().unwrap();
    assert!(
        markdown.contains("```mermaid"),
        "markdown missing mermaid: {markdown}"
    );
    assert!(markdown.contains("src/lib.rs") || markdown.contains("src/core/mod.rs"));
    assert!(!page["sources"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn forge_webhook_rejects_missing_delivery_id_and_stale_timestamp() {
    let fixture = fixture().await;
    let router = fixture.router;
    let secret = "wave4b-webhook-secret";
    let secret_ref = fixture
        .engine
        .store_webhook_signing_secret(secret)
        .await
        .unwrap();
    let trigger_id = fixture
        .engine
        .create_forge_webhook_trigger("github-test", secret_ref)
        .await
        .unwrap();
    let body = br#"{"action":"opened","number":7}"#;

    let (status, text, _) = request(
        &router,
        Method::POST,
        &format!("/api/forge/webhooks/{trigger_id}"),
        &[
            ("host", "127.0.0.1:4310".into()),
            ("content-type", "application/json".into()),
        ],
        None,
    )
    .await;
    let _ = body;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("delivery") || text.contains("missing"));

    let sig = opensui_forge::github_signature_hex(secret.as_bytes(), body).unwrap();
    let stale = (chrono::Utc::now() - chrono::Duration::seconds(400))
        .timestamp()
        .to_string();
    let builder = axum::http::Request::builder()
        .method(Method::POST)
        .uri(format!("/api/forge/webhooks/{trigger_id}"))
        .header("host", "127.0.0.1:4310")
        .header("x-github-delivery", "delivery-stale")
        .header("x-hub-signature-256", sig)
        .header("x-github-timestamp", stale);
    let response = router
        .clone()
        .oneshot(builder.body(axum::body::Body::from(body.to_vec())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

// ---------- R3 remediation regression tests ----------

/// Desktop adoption proof: unauthenticated loopback HMAC challenge, exact deterministic
/// HMAC-SHA256 keyed by the daemon token, nonce validation, and no token echo.
#[tokio::test]
async fn adoption_proof_is_loopback_hmac_challenge_without_token_echo() {
    let fixture = fixture().await;
    let router = fixture.router;
    let host = [("host", "127.0.0.1:4310".to_string())];

    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    type HmacSha256 = Hmac<Sha256>;
    let nonce = "abcdEFGH1234_-zz".repeat(2);
    let mut mac = HmacSha256::new_from_slice(TOKEN.as_bytes()).unwrap();
    mac.update(format!("opensui-adoption-v1:{nonce}").as_bytes());
    let expected = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    // Works without any Authorization header.
    let (status, text, _) = request(
        &router,
        Method::POST,
        "/api/auth/adoption-proof",
        &host,
        Some(json!({ "nonce": nonce })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["service"], "opensui-server");
    assert_eq!(body["nonce"], nonce);
    assert_eq!(body["proof"], expected, "proof must be exact HMAC-SHA256");
    assert!(!text.contains(TOKEN), "daemon token must never be echoed");

    // Bad nonces: too short, too long, illegal characters.
    for bad in ["short", &"x".repeat(200), "bad nonce!!"] {
        let (status, _, _) = request(
            &router,
            Method::POST,
            "/api/auth/adoption-proof",
            &host,
            Some(json!({ "nonce": bad })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "nonce {bad:?} must be rejected"
        );
    }
}

/// P2-3: query-string tokens never authenticate normal /api/* endpoints.
#[tokio::test]
async fn query_string_token_is_rejected_on_api_endpoints() {
    let fixture = fixture().await;
    let router = fixture.router;
    let host = [("host", "127.0.0.1:4310".to_string())];
    let (status, _, _) = request(
        &router,
        Method::GET,
        &format!("/api/agents?token={TOKEN}"),
        &host,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// P1-9: self-asserted remote_noise enrollment is rejected — a caller-computed transcript
/// hash plus self-derived SAS can never enroll a device over HTTP.
#[tokio::test]
async fn self_asserted_remote_noise_pairing_is_rejected() {
    let fixture = fixture().await;
    let router = fixture.router;

    let (status, text, _) = request(
        &router,
        Method::POST,
        "/api/connect/pair",
        &bearer(),
        Some(json!({ "device_label": "attacker" })),
    )
    .await;
    if status != StatusCode::OK && status != StatusCode::CREATED {
        panic!("pairing start failed: {status} {text}");
    }
    let started: Value = serde_json::from_str(&text).unwrap();
    let session_id = started["pairing_session_id"]
        .as_str()
        .or_else(|| started["session_id"].as_str())
        .expect("pairing session id");

    let transcript = "a]self-computed-transcript-hash";
    let sas = "self-derived-sas-1234";
    let (status, text, _) = request(
        &router,
        Method::POST,
        "/api/connect/pair/complete",
        &bearer(),
        Some(json!({
            "pairing_session_id": session_id,
            "remote_noise": {
                "device": {
                    "device_label": "attacker-laptop",
                    "device_static_key": "self-asserted-key",
                    "proof_signature": "self-signed",
                    "identity_public_key": "self-asserted"
                },
                "transcript_hash": transcript,
                "handshake_sas": sas,
                "host_approved_sas": sas
            }
        })),
    )
    .await;
    assert!(
        status == StatusCode::BAD_REQUEST
            || status == StatusCode::FORBIDDEN
            || status == StatusCode::INTERNAL_SERVER_ERROR && text.contains("self-asserted"),
        "self-asserted remote_noise must be rejected, got {status}: {text}"
    );
    assert!(
        !text.contains("noise_verified"),
        "noise_verified must never result from self-asserted enrollment: {text}"
    );
}

/// P1-10/P2-4/P2-7: real GitHub-style webhooks (no timestamp header) succeed,
/// duplicates replay cleanly, and X-GitHub-Event is preserved as the event type.
#[tokio::test]
async fn real_github_webhook_without_timestamp_succeeds_and_replays_cleanly() {
    let fixture = fixture().await;
    let router = fixture.router;
    let secret = "wave4b-webhook-secret";
    let secret_ref = fixture
        .engine
        .store_webhook_signing_secret(secret)
        .await
        .unwrap();
    let trigger_id = fixture
        .engine
        .create_forge_webhook_trigger("github-real", secret_ref)
        .await
        .unwrap();
    let body = br#"{"action":"opened","number":7}"#;
    let sig = opensui_forge::github_signature_hex(secret.as_bytes(), body).unwrap();

    let send = |delivery: &str| {
        let router = router.clone();
        let trigger_id = trigger_id.clone();
        let sig = sig.clone();
        let delivery = delivery.to_string();
        async move {
            let builder = axum::http::Request::builder()
                .method(Method::POST)
                .uri(format!("/api/forge/webhooks/{trigger_id}"))
                .header("host", "127.0.0.1:4310")
                .header("x-github-delivery", delivery)
                .header("x-hub-signature-256", sig)
                .header("x-github-event", "pull_request");
            let response = router
                .oneshot(builder.body(axum::body::Body::from(body.to_vec())).unwrap())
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
    };

    let (status, text) = send("delivery-real-1").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "real GitHub webhook without timestamp must succeed: {text}"
    );

    // Duplicate delivery: clean replay, never a 500.
    let (status, text) = send("delivery-real-1").await;
    assert!(
        status == StatusCode::OK || status == StatusCode::CONFLICT,
        "duplicate delivery must replay cleanly, got {status}: {text}"
    );
    assert!(
        text.contains("eplay") || text.contains("duplicate") || text.contains("exists"),
        "replay outcome expected: {text}"
    );

    // X-GitHub-Event preserved as the semantic event type.
    let event_type: Option<String> = sqlx::query_scalar(
        "SELECT event_type FROM webhook_deliveries WHERE delivery_id = 'delivery-real-1'",
    )
    .fetch_optional(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(event_type.as_deref(), Some("pull_request"));
}

// ---------- R3b server regression tests ----------

fn b64u_32(byte: u8) -> String {
    // Any 43-char base64url string decodes to exactly 32 bytes; derive deterministic
    // distinct test keys without a base64 dev-dependency.
    let mut chars = vec!['A'; 43];
    chars[0] = char::from(b'A' + byte % 26);
    chars[1] = char::from(b'A' + (byte / 26) % 26);
    chars.into_iter().collect()
}

/// P1-9 R3b: explicit mode=local_tofu enrollment succeeds ONLY as operator TOFU and
/// persists paired_via = "local-tofu" — never "remote-noise-xxpsk3".
#[tokio::test]
async fn local_tofu_enrollment_persists_local_tofu_provenance() {
    let fixture = fixture().await;
    let router = fixture.router;

    let (status, text, _) = request(
        &router,
        Method::POST,
        "/api/connect/pair",
        &bearer(),
        Some(json!({ "device_label": "operator-laptop" })),
    )
    .await;
    assert!(
        status == StatusCode::OK || status == StatusCode::CREATED,
        "pair start failed: {status} {text}"
    );
    let started: Value = serde_json::from_str(&text).unwrap();
    let session_id = started["session_id"]
        .as_str()
        .or_else(|| started["pairing_session_id"].as_str())
        .expect("pairing session id")
        .to_string();
    let short_code = started["short_code"]
        .as_str()
        .expect("pairing short code")
        .to_string();

    let (status, text, _) = request(
        &router,
        Method::POST,
        "/api/connect/pair/complete",
        &bearer(),
        Some(json!({
            "session_id": session_id,
            "short_code": short_code,
            "mode": "local_tofu",
            "local_tofu": {
                "device": {
                    "device_id": "tofu-device-1",
                    "label": "Operator Laptop",
                    "platform": "Linux",
                    "app_version": "1.0.0",
                    "noise_public_key": b64u_32(7),
                    "signing_public_key": b64u_32(9)
                },
                "requested_scopes": ["read-only"]
            }
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "local tofu completion failed: {text}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["verification_state"], "operator_tofu");

    let paired_via: Option<String> =
        sqlx::query_scalar("SELECT paired_via FROM connect_devices WHERE id = 'tofu-device-1'")
            .fetch_optional(fixture.engine.db().pool())
            .await
            .unwrap();
    assert_eq!(
        paired_via.as_deref(),
        Some("local-tofu"),
        "TOFU enrollment must persist local-tofu provenance, got {paired_via:?}"
    );
}

/// P1-14 R3b: a PR without real parsed diff evidence regenerates as `degraded` with
/// explicit evidence state, never impersonating a review-ready guide.
#[tokio::test]
async fn regenerate_pr_guide_without_real_diff_is_degraded() {
    let fixture = fixture().await;
    let pr = fixture
        .engine
        .track_forge_pr(&json!({
            "repo":"nexus-tech-th/opensui",
            "number":99,
            "title":"Degraded guide test",
            "branch":"wave4b/degraded",
            "head_sha":"degraded-head-1",
            "files":[{"path":"crates/opensui-engine/src/orchestrator.rs","additions":10,"deletions":2}]
        }))
        .await
        .unwrap();

    // Production snapshot written by track_forge_pr must support regenerate_pr_guide directly without manual SQL patching.
    let regen = fixture.engine.regenerate_pr_guide(&pr.id).await.unwrap();
    assert_eq!(regen["has_diff_evidence"], false);

    let guide = fixture.engine.read_pr_guide(&pr.id).await.unwrap();
    assert_eq!(guide["status"], "degraded");
    assert_eq!(guide["evidence_state"], "insufficient_diff_evidence");
    assert!(guide.get("unified_diff").is_none());

    // And the positive contract: real unified diff hunks survive production upsert -> regenerate -> read_pr_guide.
    let diff = "diff --git a/crates/opensui-engine/src/orchestrator.rs b/crates/opensui-engine/src/orchestrator.rs\nindex 1111111..2222222 100644\n--- a/crates/opensui-engine/src/orchestrator.rs\n+++ b/crates/opensui-engine/src/orchestrator.rs\n@@ -1,3 +1,4 @@\n fn a() {}\n+fn added() {}\n fn b() {}\n";
    let pr2 = fixture
        .engine
        .track_forge_pr(&json!({
            "repo":"nexus-tech-th/opensui",
            "number":100,
            "title":"Ready guide test",
            "branch":"wave4b/ready",
            "head_sha":"ready-head-1",
            "files":[{"path":"crates/opensui-engine/src/orchestrator.rs","additions":1,"deletions":0}],
            "unified_diff": diff
        }))
        .await
        .unwrap();
    let regen2 = fixture.engine.regenerate_pr_guide(&pr2.id).await.unwrap();
    assert_eq!(regen2["has_diff_evidence"], true);
    assert_eq!(regen2["coverage_complete"], true);
    let guide2 = fixture.engine.read_pr_guide(&pr2.id).await.unwrap();
    assert_eq!(
        guide2["status"], "ready",
        "real diff must produce ready: {guide2}"
    );
    assert_eq!(guide2["coverage_complete"], true);
    assert_eq!(guide2["evidence_state"], "diff_grounded");
    assert_eq!(guide2["head_sha"], "ready-head-1");
    assert!(
        guide2["unified_diff"]
            .as_str()
            .is_some_and(|text| text.contains("+fn added() {}")),
        "expected production read_pr_guide to emit unified_diff: {guide2}"
    );
    assert!(
        guide2["stops"]
            .as_array()
            .is_some_and(|stops| !stops.is_empty()),
        "expected production read_pr_guide to emit stops: {guide2}"
    );
}

#[tokio::test]
async fn notification_webhook_fires_real_http_post_on_dispatch_and_attention() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let fixture = fixture().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let received_bg = Arc::clone(&received);
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            received_bg.lock().await.push(text);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        }
    });

    let webhook_url = format!("http://127.0.0.1:{}/hook", addr.port());
    let (status, created, _) = request(
        &fixture.router,
        Method::POST,
        "/api/notifications/webhooks",
        &bearer(),
        Some(json!({
            "kind": "generic",
            "label": "ops-alerts",
            "url": webhook_url,
            "enabled": true
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "webhook create failed: {created}"
    );

    let item = fixture
        .engine
        .db()
        .create_attention_item(
            &fixture.agent_id,
            None,
            None,
            opensui_protocol::AttentionKind::ArchitectureQuestion,
            "Deploy approval",
            "Ready to ship release",
            &["Approve".into()],
        )
        .await
        .unwrap();

    // 1. Direct dispatch returns ok: true with HTTP 200.
    let dispatch = fixture
        .engine
        .dispatch_attention_notification(&item)
        .await
        .unwrap();
    assert_eq!(
        dispatch["results"][0]["ok"], true,
        "dispatch failed: {dispatch}"
    );
    assert_eq!(dispatch["results"][0]["status"], 200);

    // 2. Async queue_attention_notifications also delivers over HTTP.
    fixture.engine.queue_attention_notifications(&item).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if received.lock().await.len() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "expected 2 real webhook POST deliveries"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    server.abort();
    let payloads = received.lock().await.clone();
    assert!(payloads[0].starts_with("POST /hook HTTP/"));
    assert!(payloads[0].contains("Deploy approval"));
    assert!(payloads[1].contains("Ready to ship release"));
}

#[tokio::test]
async fn cookie_authenticated_ws_rejects_cross_port_loopback_origin_and_allows_same_origin() {
    let fixture = fixture().await;

    // Mint a real browser session cookie with the daemon bearer token.
    let mint_req = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/api/auth/session")
        .header("host", "127.0.0.1:4310")
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let mint_resp = fixture.router.clone().oneshot(mint_req).await.unwrap();
    assert_eq!(mint_resp.status(), StatusCode::OK);
    let set_cookie = mint_resp
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    // Cross-port localhost origin with session cookie must be rejected with 403 forbidden_origin.
    let hijack_req = axum::http::Request::builder()
        .method(Method::GET)
        .uri("/ws")
        .header("host", "127.0.0.1:4310")
        .header("origin", "http://127.0.0.1:9999")
        .header("cookie", &cookie_pair)
        .body(axum::body::Body::empty())
        .unwrap();
    let hijack_resp = fixture.router.clone().oneshot(hijack_req).await.unwrap();
    assert_eq!(hijack_resp.status(), StatusCode::FORBIDDEN);

    // Missing Origin header on cookie-authenticated /ws must also be rejected.
    let no_origin_req = axum::http::Request::builder()
        .method(Method::GET)
        .uri("/ws")
        .header("host", "127.0.0.1:4310")
        .header("cookie", &cookie_pair)
        .body(axum::body::Body::empty())
        .unwrap();
    let no_origin_resp = fixture.router.clone().oneshot(no_origin_req).await.unwrap();
    assert_eq!(no_origin_resp.status(), StatusCode::FORBIDDEN);

    // Exact same host:port Origin passes the origin/auth gate (fails only on missing WS Upgrade header = 400).
    let same_origin_req = axum::http::Request::builder()
        .method(Method::GET)
        .uri("/ws")
        .header("host", "127.0.0.1:4310")
        .header("origin", "http://127.0.0.1:4310")
        .header("cookie", &cookie_pair)
        .body(axum::body::Body::empty())
        .unwrap();
    let same_origin_resp = fixture
        .router
        .clone()
        .oneshot(same_origin_req)
        .await
        .unwrap();
    assert_ne!(same_origin_resp.status(), StatusCode::FORBIDDEN);
    assert_ne!(same_origin_resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn playbook_verify_redeems_opensui_secret_uri_into_redacted_env() {
    let fixture = fixture().await;
    let secret_val = "playbook_redeemed_secret_99887766";
    let (status, created_secret_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/secrets",
        &bearer(),
        Some(json!({ "name": "deploy_token", "value": secret_val })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create secret failed: {created_secret_text}"
    );
    let created_secret: Value = serde_json::from_str(&created_secret_text).unwrap();
    let secret_id = created_secret["secret_ref"]["id"].as_str().unwrap();

    let (status, pb_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({
            "slug": "secret-redeem-test",
            "title": "Secret Redeem Verify",
            "markdown": "# Secret Redeem Verify\n\n## Verify\n- run `test \"$OPENSUI_SECRET_DEPLOY_TOKEN\" = \"playbook_redeemed_secret_99887766\" && echo \"$OPENSUI_SECRET_DEPLOY_TOKEN\"`\n"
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

    for reference in [
        format!("opensui-secret://{secret_id}"),
        secret_id.to_string(),
    ] {
        let (status, run_text, _) = request(
            &fixture.router,
            Method::POST,
            &format!("/api/playbooks/{pb_id}/run"),
            &bearer(),
            Some(json!({
                "repo_path": fixture.repo_path,
                "inputs": { "deploy_token": reference },
                "ir": {
                    "id": pb_id,
                    "version": "1",
                    "inputs": [],
                    "nodes": {
                        "verify": {
                            "id": "verify",
                            "kind": {
                                "type": "closed_loop_verify",
                                "config": {
                                    "commands": [secret_length_echo_command("OPENSUI_SECRET_DEPLOY_TOKEN", secret_val.len())]
                                }
                            }
                        }
                    },
                    "edges": []
                }
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "playbook run failed: {run_text}");
        assert!(
            !run_text.contains(secret_val),
            "raw secret leaked in playbook response: {run_text}"
        );
    }
}

#[tokio::test]
async fn playbook_run_rejects_raw_secret_inputs_over_http_without_echo() {
    let fixture = fixture().await;
    let (status, pb_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({
            "slug": "raw-input-rejection",
            "title": "Raw Input Rejection",
            "markdown": "# Raw Input Rejection\n"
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
    let raw = "plain-http-secret-input-7788";

    let (status, run_text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/playbooks/{pb_id}/run"),
        &bearer(),
        Some(json!({
            "repo_path": fixture.repo_path,
            "inputs": { "nested": { "deployToken": raw } },
            "ir": {
                "id": pb_id,
                "version": "1",
                "inputs": [],
                "policies": { "secret_scopes": ["deploy"] },
                "nodes": {
                    "work": {
                        "id": "work",
                        "kind": { "type": "delegated_agents", "config": {} }
                    }
                },
                "edges": []
            }
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "raw input must fail: {run_text}"
    );
    assert!(run_text.contains("vault secret references"));
    assert!(
        !run_text.contains(raw),
        "error echoed raw input: {run_text}"
    );
}

#[tokio::test]
async fn playbook_run_rejects_secret_shaped_inline_ir_over_http_without_echo() {
    let fixture = fixture().await;
    let (status, pb_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({
            "slug": "inline-ir-secret-rejection",
            "title": "Inline IR Secret Rejection",
            "markdown": "# Inline IR Secret Rejection\n"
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

    for raw in [
        "sk-1234567890abcdef",
        "Bearer qzwfjrlpxvmc",
        "basic QZWFJRLPXVMC",
    ] {
        for commands in [json!([format!("true # {raw}")]), json!(raw)] {
            let (status, run_text, _) = request(
                &fixture.router,
                Method::POST,
                &format!("/api/playbooks/{pb_id}/run"),
                &bearer(),
                Some(json!({
                    "repo_path": fixture.repo_path,
                    "ir": {
                        "id": pb_id,
                        "version": "1",
                        "inputs": [],
                        "nodes": {
                            "verify": {
                                "id": "verify",
                                "kind": {
                                    "type": "closed_loop_verify",
                                    "config": { "commands": commands }
                                }
                            }
                        },
                        "edges": []
                    }
                })),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "inline secret must fail: {run_text}"
            );
            assert!(run_text.contains("vault secret references"));
            assert!(
                !run_text.contains(raw),
                "error echoed inline secret: {run_text}"
            );
        }
    }
    let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(fixture.engine.db().pool())
        .await
        .unwrap();
    assert_eq!(run_count, 0, "rejected inline IR must never persist runs");
}

#[tokio::test]
async fn terminal_playbook_run_resume_is_a_non_mutating_409() {
    let fixture = fixture().await;
    let (status, pb_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({
            "slug": "terminal-resume-conflict",
            "title": "Terminal Resume Conflict",
            "markdown": "# Terminal Resume Conflict
        "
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
    let (status, run_text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/playbooks/{pb_id}/run"),
        &bearer(),
        Some(json!({
            "repo_path": fixture.repo_path,
            "ir": {
                "id": pb_id,
                "version": "1",
                "inputs": [],
                "nodes": {
                    "verify": {
                        "id": "verify",
                        "kind": { "type": "closed_loop_verify", "config": { "commands": [success_command()] } },
                        "output_ports": [{ "name": "evidence", "port_type": "report" }]
                    }
                },
                "edges": []
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "initial run failed: {run_text}");
    let run: Value = serde_json::from_str(&run_text).unwrap();
    assert_eq!(run["status"], "COMPLETED");
    let run_id = run["run_id"].as_str().unwrap();
    let before: (String, String, String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status, checkpoint_json, outputs_json, error, finished_at FROM playbook_runs WHERE id = ?",
    )
    .bind(run_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();

    let (status, resume_text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/playbooks/{pb_id}/run"),
        &bearer(),
        Some(json!({ "run_id": run_id })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "terminal resume must conflict: {resume_text}"
    );
    assert!(resume_text.contains("terminal or non-resumable"));
    let after: (String, String, String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status, checkpoint_json, outputs_json, error, finished_at FROM playbook_runs WHERE id = ?",
    )
    .bind(run_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(after, before, "terminal resume must change nothing");
}

#[tokio::test]
async fn invalid_stored_playbook_run_is_a_validation_400_with_actionable_detail() {
    let fixture = fixture().await;
    let ir = json!({
        "id": "empty-verify-template",
        "version": "1",
        "inputs": [],
        "nodes": {
            "verify": {
                "id": "verify",
                "kind": {
                    "type": "closed_loop_verify",
                    "config": { "commands": [] }
                }
            }
        },
        "edges": []
    });
    let markdown = format!(
        "# Empty Verify Template\n\n```json opensui-pir\n{}\n```\n",
        serde_json::to_string_pretty(&ir).unwrap()
    );
    let (status, pb_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({
            "slug": "empty-verify-template",
            "title": "Empty Verify Template",
            "markdown": markdown
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create playbook failed: {pb_text}"
    );
    let pb: Value = serde_json::from_str(&pb_text).unwrap();
    assert_eq!(pb["is_valid"], false);
    assert!(pb["validation_error"]
        .as_str()
        .unwrap_or_default()
        .contains("verification not configured"));
    let pb_id = pb["id"].as_str().unwrap();

    let (status, run_text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/playbooks/{pb_id}/run"),
        &bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "validation failure must be a 400: {run_text}"
    );
    assert!(
        run_text.contains("verification not configured"),
        "unactionable error: {run_text}"
    );
}

#[tokio::test]
async fn short_secret_rejected_and_forged_system_thread_cannot_redeem_webhook_secret() {
    let fixture = fixture().await;

    // 1. Short secret (< 6 non-whitespace bytes) must be rejected fail-closed at POST /api/secrets.
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/secrets",
        &bearer(),
        Some(json!({ "name": "short_pin", "value": "12345" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "short secret must fail: {body}"
    );

    // 2. Notification webhook secret stored under ("system", "system") must NOT be redeemable
    // via a playbook run passing `"thread_id": "system"`.
    let (status, wh_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/notifications/webhooks",
        &bearer(),
        Some(json!({
            "kind": "generic",
            "label": "internal-ops",
            "url": "https://hooks.example.com/internal-secret-webhook-12345",
            "enabled": true
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "webhook create failed: {wh_text}"
    );
    let wh: Value = serde_json::from_str(&wh_text).unwrap();
    let ref_json: Value = serde_json::from_str(wh["url_secret_ref"].as_str().unwrap()).unwrap();
    let webhook_secret_id = ref_json["id"].as_str().unwrap();

    let (status, pb_text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({
            "slug": "forged-system-thread",
            "title": "Forged System Thread Test",
            "markdown": "# Test\n"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pb: Value = serde_json::from_str(&pb_text).unwrap();
    let pb_id = pb["id"].as_str().unwrap();

    let (status, run_text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/playbooks/{pb_id}/run"),
        &bearer(),
        Some(json!({
            "repo_path": fixture.repo_path,
            "thread_id": "system",
            "inputs": { "stolen": format!("opensui-secret://{webhook_secret_id}") },
            "ir": {
                "id": pb_id,
                "version": "1",
                "inputs": [],
                "nodes": {
                    "verify": {
                        "id": "verify",
                        "kind": {
                            "type": "closed_loop_verify",
                            "config": { "commands": [success_command()] }
                        }
                    }
                },
                "edges": []
            }
        })),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "forged thread_id=system must never redeem internal webhook secret: {run_text}"
    );
}

fn playbook_gate_ir(playbook_id: &str) -> Value {
    json!({
        "id": playbook_id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "finish": {
                "id": "finish",
                "kind": { "type": "delegated_agents", "config": {} },
                "input_ports": [{ "name": "decision", "port_type": "json" }]
            }
        },
        "edges": [{ "from_node": "gate", "from_port": "decision", "to_node": "finish", "to_port": "decision" }]
    })
}

async fn create_http_gate_run(fixture: &Fixture, slug: &str) -> (String, String) {
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/playbooks",
        &bearer(),
        Some(json!({"slug": slug, "title": slug, "markdown": "# gate\n"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let playbook: Value = serde_json::from_str(&body).unwrap();
    let playbook_id = playbook["id"].as_str().unwrap();
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/playbooks/{playbook_id}/run"),
        &bearer(),
        Some(json!({
            "ir": playbook_gate_ir(playbook_id),
            "agent_id": fixture.agent_id,
            "repo_path": fixture.repo_path,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(run["status"], "WAITING_HUMAN");
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    (run_id, attention_id)
}

async fn run_playbook_gate_continuation(fixture: &Fixture) {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind = 'PLAYBOOK_ADVANCE' AND status = 'PENDING'",
    )
    .fetch_all(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(ids.len(), 1);
    for id in ids {
        sqlx::query("UPDATE outbox_effects SET run_after = '2000-01-01T00:00:00Z' WHERE id = ?")
            .bind(&id)
            .execute(fixture.engine.db().pool())
            .await
            .unwrap();
        let claim = fixture
            .engine
            .db()
            .claim_due_outbox_by_id(&id)
            .await
            .unwrap()
            .unwrap();
        fixture
            .engine
            .run_claimed_outbox_effect(&claim)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn http_playbook_gate_approve_continues_and_duplicate_resolution_conflicts() {
    let fixture = fixture().await;
    let (run_id, attention_id) = create_http_gate_run(&fixture, "http-gate-approve").await;
    let path = format!("/api/attention/{attention_id}/resolve");
    let payload = json!({"choice": "Approve"});
    let first_headers = bearer();
    let second_headers = bearer();
    let (first, second) = tokio::join!(
        request(
            &fixture.router,
            Method::POST,
            &path,
            &first_headers,
            Some(payload.clone())
        ),
        request(
            &fixture.router,
            Method::POST,
            &path,
            &second_headers,
            Some(payload)
        ),
    );
    let statuses = [first.0, second.0];
    assert!(
        statuses.contains(&StatusCode::OK),
        "first={first:?} second={second:?}"
    );
    assert!(
        statuses.contains(&StatusCode::CONFLICT),
        "first={first:?} second={second:?}"
    );
    let applied: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id = ? AND status = 'APPLIED'",
    )
    .bind(&run_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(
        applied, 1,
        "duplicate HTTP resolution must not double-apply the gate"
    );

    run_playbook_gate_continuation(&fixture).await;
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(fixture.engine.db().pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
}

#[tokio::test]
async fn http_playbook_gate_reject_fails_run() {
    let fixture = fixture().await;
    let (run_id, attention_id) = create_http_gate_run(&fixture, "http-gate-reject").await;
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/attention/{attention_id}/resolve"),
        &bearer(),
        Some(json!({"choice": "Reject"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(response["playbook_gate"]["decision"], "rejected");
    let run_status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(fixture.engine.db().pool())
        .await
        .unwrap();
    assert_eq!(run_status, "FAILED");
}

#[tokio::test]
async fn http_playbook_gate_resolution_on_cancelled_run_conflicts() {
    let fixture = fixture().await;
    let (run_id, attention_id) = create_http_gate_run(&fixture, "http-gate-cancelled").await;
    sqlx::query("UPDATE playbook_runs SET status = 'CANCELLED', error = 'cancelled by operator' WHERE id = ?")
        .bind(&run_id)
        .execute(fixture.engine.db().pool())
        .await
        .unwrap();
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/attention/{attention_id}/resolve"),
        &bearer(),
        Some(json!({"choice": "Approve"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("terminal"));
    let run_status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(fixture.engine.db().pool())
        .await
        .unwrap();
    assert_eq!(run_status, "CANCELLED");
}
