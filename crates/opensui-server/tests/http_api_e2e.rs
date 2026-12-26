use std::path::Path;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Method, StatusCode};
use opensui_acp::{AcpRegistryManager, MockProviderAdapter, ProviderRegistry};
use opensui_connect::{ConnectRepository, IdentityKeypair, NewConnectDevice};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_quota::{ProbeEvidence, QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind};
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use sqlx::Row;
use tower::ServiceExt;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join(".agents/skills/review-safe")).unwrap();
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(
        path.join("src/lib.rs"),
        "pub fn safe_review() -> bool { true }\n",
    )
    .unwrap();
    std::fs::write(
        path.join(".agents/skills/review-safe/SKILL.md"),
        "---\nname: review-safe\ndescription: review safety guidance\nopensui:\n  directive_kind: KNOWLEDGE\n  scope:\n    level: repository\n    repos: [\"local\"]\n---\n\nReview verification evidence before merge.\n",
    ).unwrap();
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
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn write_acp_cache(root: &Path, version: &str) {
    let registry_dir = root.join("acp-registry");
    std::fs::create_dir_all(&registry_dir).unwrap();
    std::fs::write(
        registry_dir.join("registry.json"),
        serde_json::to_vec_pretty(&json!({
            "version": "1.0.0",
            "agents": [{
                "id": "demo-agent",
                "name": "Demo ACP Agent",
                "version": version,
                "description": "Hermetic package-only test agent",
                "authors": ["OpenSUI Test"],
                "license": "MIT",
                "license_url": "https://example.invalid/license",
                "distribution": {
                    "npx": {"package": format!("demo-agent@{version}"), "args": ["--acp"]}
                }
            }],
            "extensions": []
        }))
        .unwrap(),
    )
    .unwrap();
}

async fn fixture() -> (
    tempfile::TempDir,
    Arc<OrchestratorEngine>,
    axum::Router,
    &'static str,
) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let dist = tmp.path().join("web-dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>OpenSUI Test PWA</title><div id=root></div>",
    )
    .unwrap();
    std::fs::write(dist.join("assets/app.js"), "window.opensuiTestPwa=true;").unwrap();
    std::env::set_var(
        "OPENSUI_DAEMON_TOKEN",
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    );
    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("claude-code")));
    providers.register(Arc::new(MockProviderAdapter::echo("codex")));
    let canary: &'static str = "sk-http-wave2-canary-never-leak-9911";
    let redaction = RedactionRegistry::new();
    redaction.register_secret(canary);
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        redaction,
        Some("http://127.0.0.1:4310/mcp".into()),
    );
    write_acp_cache(tmp.path(), "1.0.0");
    let acp_manager = Arc::new(
        AcpRegistryManager::with_registry_url(tmp.path(), "http://127.0.0.1:9/registry.json")
            .allow_insecure_loopback_for_tests(),
    );
    engine.attach_acp_registry(acp_manager);
    // The dist path is passed explicitly: a process-global OPENSUI_WEB_DIST races when
    // parallel tests drop their TempDirs at different times.
    let router = build_router_with_web_dist(Arc::clone(&engine), Some(dist));
    (tmp, engine, router, canary)
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4310")
        .header(
            "authorization",
            "Bearer 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let req = builder
        .body(axum::body::Body::from(
            body.map(|v| serde_json::to_vec(&v).unwrap())
                .unwrap_or_default(),
        ))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, text, json)
}

async fn request_raw(
    router: &axum::Router,
    path: &str,
    body: &[u8],
    headers: &[(&str, String)],
) -> (StatusCode, String) {
    let mut builder = axum::http::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("host", "127.0.0.1:4310")
        .header(
            "authorization",
            "Bearer 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
    for (k, v) in headers {
        builder = builder.header(*k, v);
    }
    let resp = router
        .clone()
        .oneshot(builder.body(axum::body::Body::from(body.to_vec())).unwrap())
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

async fn assert_sqlite_has_no_canary(db: &Database, canary: &str) {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    for table in tables {
        let rows = sqlx::query(&format!("SELECT * FROM \"{table}\""))
            .fetch_all(db.pool())
            .await
            .unwrap();
        for row in rows {
            for ix in 0..row.len() {
                if let Ok(Some(value)) = row.try_get::<Option<String>, _>(ix) {
                    assert!(
                        !value.contains(canary),
                        "canary leaked in SQLite table {table}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn wave2_http_api_smoke_and_zero_secret_leakage_canary() {
    let (tmp, engine, router, canary) = fixture().await;
    let repo_path = tmp.path().join("repo").to_string_lossy().to_string();
    std::fs::write(
        tmp.path().join("repo/src/lib.rs"),
        format!("pub fn safe_review() -> bool {{ true }}\n// embedded test secret: {canary}\n"),
    )
    .unwrap();
    let mut api_texts = Vec::new();
    macro_rules! api {
        ($method:expr, $path:expr, $body:expr, $expect:expr) => {{
            let (status, text, value) = request(&router, $method, $path, $body).await;
            assert_eq!(
                status, $expect,
                "{} {} -> {}: {}",
                $method, $path, status, text
            );
            api_texts.push(text);
            value
        }};
    }

    api!(Method::GET, "/health", None, StatusCode::OK);
    let (status, index_html, _) = request(&router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(index_html.contains("OpenSUI Test PWA"));
    let (status, spa_html, _) = request(&router, Method::GET, "/missions/deep-link", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(spa_html.contains("OpenSUI Test PWA"));
    let (status, asset_js, _) = request(&router, Method::GET, "/assets/app.js", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(asset_js.contains("opensuiTestPwa"));

    // Create the owning droplet, then mission lifecycle endpoints.
    let agent_req = CreateAgentRequest {
        name: "Mizu".into(),
        role_title: "Principal Orchestrator".into(),
        execution_role: ExecutionRole::Orchestrator,
        workspace_path: repo_path.clone(),
        standing_instructions: "Verify everything.".into(),
        droplet_config: SuiDropletConfig::default(),
        primary_provider: "claude-code".into(),
        primary_provider_instance_id: None,
        primary_model: "claude-code-mock-model".into(),
        reasoning_effort: "high".into(),
        backup_models: vec![ModelTarget {
            provider: "codex".into(),
            model: "codex-mock-model".into(),
            reasoning_effort: "high".into(),
        }],
        delegation_policy: DelegationPolicy::default(),
        access_policy: AccessPolicy::AutonomousPr,
        busy_message_mode: BusyMessageMode::Queue,
        handoff_token_cap: 8_000,
        auto_compact_threshold_pct: 75,
        target_environment_id: None,
    };
    let agent = api!(
        Method::POST,
        "/api/agents",
        Some(serde_json::to_value(&agent_req).unwrap()),
        StatusCode::CREATED
    );
    let agent_id = agent["id"].as_str().unwrap().to_string();

    let mission = api!(
        Method::POST,
        "/api/missions",
        Some(json!({
            "title":"Wave 2 integration mission",
            "mode":"greenfield_build",
            "repo_path":repo_path,
            "goal":format!("Ship safely using canary {canary}")
        })),
        StatusCode::CREATED
    );
    assert!(mission["id"].as_str().unwrap().starts_with("mis_"));
    assert_eq!(mission["mode"], "GREENFIELD_BUILD");
    let mission_id = mission["id"].as_str().unwrap().to_string();
    let listed = api!(Method::GET, "/api/missions", None, StatusCode::OK);
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == mission_id));
    let paused = api!(
        Method::POST,
        &format!("/api/missions/{mission_id}/pause"),
        None,
        StatusCode::OK
    );
    assert_eq!(paused["status"], "PAUSED");
    let resumed = api!(
        Method::POST,
        &format!("/api/missions/{mission_id}/resume"),
        None,
        StatusCode::OK
    );
    assert_eq!(resumed["status"], "ACTIVE");

    // Knowledge scan/list and immutable repository context pack.
    let scan = api!(
        Method::POST,
        "/api/knowledge/scan",
        Some(json!({"repo_path":repo_path})),
        StatusCode::OK
    );
    assert!(scan["directives"].as_u64().unwrap() >= 1);
    let directives = api!(
        Method::GET,
        "/api/knowledge/directives",
        None,
        StatusCode::OK
    );
    assert!(directives
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["name"] == "review-safe"));
    let pack = api!(
        Method::POST,
        "/api/index/context-pack",
        Some(json!({
            "repo_path":repo_path,
            "query":"safe_review verification",
            "token_budget":2400
        })),
        StatusCode::OK
    );
    assert!(pack["total_tokens"].as_u64().unwrap() > 0);
    assert!(pack["summary_markdown"]
        .as_str()
        .unwrap()
        .contains("Mission Constraints"));

    // Playbook definition projection.
    let playbook_md = format!("---\nname: safe-rollout\ndescription: rollout\n---\n\n# Safe rollout\nDo not expose canary {canary}.\n");
    let playbook = api!(
        Method::POST,
        "/api/playbooks",
        Some(json!({"slug":"safe-rollout","title":"Safe rollout","markdown":playbook_md})),
        StatusCode::CREATED
    );
    assert_eq!(playbook["slug"], "safe-rollout");
    let playbooks = api!(Method::GET, "/api/playbooks", None, StatusCode::OK);
    assert!(playbooks
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["slug"] == "safe-rollout"));

    // Quota telemetry, exact cost projection, and route with human reserve metadata.
    let snapshot = QuotaSnapshot {
        provider_account_id: "claude-code:test".into(),
        checked_at: chrono::Utc::now(),
        windows: vec![QuotaWindow {
            id: "session".into(),
            kind: QuotaWindowKind::Session,
            label: "5h session".into(),
            used_percent: 50.0,
            resets_at: None,
            window_duration_mins: Some(300),
            model_ids: Some(vec!["claude-code-mock-model".into()]),
            provider_ids: None,
            unit: QuotaUnit::PercentOnly,
            used_amount: None,
            limit_amount: None,
        }],
        reset_credits: None,
        zero_spend_cap: false,
        evidence: ProbeEvidence::NativeExact,
        staleness_seconds: 0,
        unavailable: None,
        raw_hash: None,
    };
    api!(
        Method::POST,
        "/api/quota/snapshots",
        Some(json!({"provider":"claude-code","snapshot":snapshot})),
        StatusCode::CREATED
    );
    let limits = api!(Method::GET, "/api/quota/limits", None, StatusCode::OK);
    assert_eq!(limits["global_human_reserve_pct"], 20.0);
    assert_eq!(limits["providers"][0]["used_pct"], 50.0);
    assert_eq!(limits["providers"][0]["human_reserve_pct"], 20.0);
    let costs = api!(Method::GET, "/api/quota/costs", None, StatusCode::OK);
    assert!(costs["total_usd_today"].is_number());
    let route = api!(
        Method::POST,
        "/api/router/route",
        Some(json!({"task_kind":"implementation","prompt_tokens":1200,"require_reasoning":true})),
        StatusCode::OK
    );
    assert_eq!(route["provider_id"], "claude-code");
    assert!(route["reserved_human_headroom_pct"].as_f64().unwrap() <= 20.0);
    assert!(route["reason"].as_str().unwrap().len() > 10);

    // Forge tracking creates a 60-second mobile review guide.
    let pr = api!(
        Method::POST,
        "/api/forge/prs",
        Some(json!({
            "repo":"nexus-tech-th/opensui", "number":42,
            "title":format!("Wave 2 API canary {canary}"),
            "body":format!("Body must not persist canary {canary}"),
            "branch":"wave2/control-plane", "head_sha":"abc123",
            "files":[{"path":"crates/opensui-server/src/lib.rs","additions":80,"deletions":4}]
        })),
        StatusCode::CREATED
    );
    assert_eq!(pr["number"], 42);
    let pr_id = pr["id"].as_str().unwrap().to_string();
    let prs = api!(Method::GET, "/api/forge/prs", None, StatusCode::OK);
    assert!(prs.as_array().unwrap().iter().any(|p| p["id"] == pr_id));
    let guide = api!(
        Method::GET,
        &format!("/api/forge/prs/{pr_id}/guide"),
        None,
        StatusCode::OK
    );
    assert_eq!(guide["pr_id"], pr_id);
    assert!(guide["estimated_review_seconds"].as_u64().unwrap() <= 90);
    assert!(!guide["walkthrough_steps"].as_array().unwrap().is_empty());

    // Signed webhook ingestion verifies HMAC without persisting the signing secret.
    let webhook_secret = "wave2-webhook-test-secret";
    let secret_ref = engine
        .store_webhook_signing_secret(webhook_secret)
        .await
        .unwrap();
    let trigger_id = engine
        .create_forge_webhook_trigger("github-test", secret_ref)
        .await
        .unwrap();
    let webhook_body = br#"{"action":"opened","number":42,"repository":{"full_name":"nexus-tech-th/opensui"},"sender":{"login":"octocat","type":"User"}}"#;
    let sig = opensui_forge::github_signature_hex(webhook_secret.as_bytes(), webhook_body).unwrap();
    let (status, text) = request_raw(
        &router,
        &format!("/api/forge/webhooks/{trigger_id}"),
        webhook_body,
        &[
            ("x-github-delivery", "delivery-wave2".into()),
            ("x-hub-signature-256", sig),
            (
                "x-github-timestamp",
                chrono::Utc::now().timestamp().to_string(),
            ),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "webhook response: {text}");
    assert!(!text.contains(webhook_secret));

    // Honest sandbox capability inventory.
    let caps = api!(
        Method::GET,
        "/api/sandbox/capabilities",
        None,
        StatusCode::OK
    );
    assert!(caps["tiers"].as_array().unwrap().len() == 3);
    assert!(caps["active_tier"].as_str().unwrap().starts_with("tier"));

    // Connect pairing returns the one-time QR offer but persists only hashes/metadata.
    let pair = api!(
        Method::POST,
        "/api/connect/pair",
        Some(json!({"device_name":"Phone","relay_url":"wss://relay.example"})),
        StatusCode::CREATED
    );
    assert!(pair["qr_uri"]
        .as_str()
        .unwrap()
        .starts_with("opensui://pair?"));
    assert!(pair["sas_fingerprint"].as_str().unwrap().len() >= 9);
    assert!(pair["short_code"].as_str().unwrap().len() >= 12);

    // Insert a device identity, list it, then revoke through the control plane.
    let device_identity = IdentityKeypair::generate();
    let device_repo = ConnectRepository::new(engine.db().clone());
    let device = device_repo
        .insert_device(NewConnectDevice {
            environment_id: engine.environment_id().to_string(),
            label: "Pixel Phone".into(),
            platform: "android".into(),
            app_version: Some("0.1.0".into()),
            noise_public_key: device_identity.noise_public_key_b64(),
            signing_public_key: device_identity.signing_public_key_b64(),
            key_fingerprint: device_identity.noise_fingerprint(false),
            signing_key_fingerprint: device_identity.signing_fingerprint(),
            scopes: vec!["task-delegate".into()],
            paired_via: "test".into(),
            pairing_session_id: None,
            expires_at: None,
        })
        .await
        .unwrap();
    let devices = api!(Method::GET, "/api/connect/devices", None, StatusCode::OK);
    assert!(devices
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["device_id"] == device.id));
    let revoked = api!(
        Method::POST,
        &format!("/api/connect/devices/{}/revoke", device.id),
        None,
        StatusCode::OK
    );
    assert_eq!(revoked["revoked"], true);

    // OAuth tunnel validates a loopback callback without trusting it as a network target.
    let oauth = api!(
        Method::POST,
        "/api/oauth-tunnel/start",
        Some(json!({
            "provider":"github-cli", "callback_port":14585,
            "authorization_url":"https://github.com/login/oauth/authorize?client_id=test&state=0123456789abcdef"
        })),
        StatusCode::OK
    );
    let oauth_id = oauth["session_id"].as_str().unwrap().to_string();
    let callback = api!(
        Method::POST,
        "/api/oauth-tunnel/callback",
        Some(json!({
            "session_id":oauth_id,
            "callback_url":"http://127.0.0.1:14585/callback?state=0123456789abcdef&code=test-code"
        })),
        StatusCode::OK
    );
    assert_eq!(callback["session"]["status"], "callback_validated");

    // Private RFC 5545 feed.
    sqlx::query("INSERT INTO routines (id, agent_id, name, trigger_kind, trigger_config_json, prompt_template, enabled, created_at) VALUES ('routine-feed-test', ?, 'Nightly verification', 'cron', '{\"duration_minutes\":30}', 'redacted prompt', 1, '2026-01-01T00:00:00.000Z')")
        .bind(&agent_id).execute(engine.db().pool()).await.unwrap();
    sqlx::query("INSERT INTO ics_feed_tokens (token, agent_id, created_at) VALUES ('ics-test-opaque-token', ?, '2026-01-01T00:00:00.000Z')")
        .bind(&agent_id).execute(engine.db().pool()).await.unwrap();
    let (status, ics, _) = request(
        &router,
        Method::GET,
        "/routines/ics-test-opaque-token.ics",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ics: {ics}");
    assert!(ics.contains("BEGIN:VCALENDAR"));
    assert!(ics.contains("Nightly verification"));
    api_texts.push(ics);

    // Control-plane MCP exposes the Wave 2 pinned tools and can answer quota_status.
    let thread = engine
        .create_root_thread(&agent_id, "MCP control-plane smoke", Some(&repo_path))
        .await
        .unwrap();
    let token = engine.mcp_sessions().issue_token(
        &thread.id,
        &agent_id,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::AutonomousPr,
    );
    let req = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", "127.0.0.1:4310")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(axum::body::Body::from(
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
                .unwrap(),
        ))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let text = String::from_utf8(
        to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(text.contains("mission_status"));
    assert!(text.contains("quota_status"));
    assert!(text.contains("sandbox_capabilities"));
    api_texts.push(text);

    let req = axum::http::Request::builder().method(Method::POST).uri("/mcp")
        .header("host", "127.0.0.1:4310")
        .header("content-type","application/json").header("authorization",format!("Bearer {token}"))
        .body(axum::body::Body::from(serde_json::to_vec(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"quota_status","arguments":{}}})).unwrap())).unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let text = String::from_utf8(
        to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        text.contains("recommended_route"),
        "quota MCP response: {text}"
    );
    api_texts.push(text);

    for text in &api_texts {
        assert!(
            !text.contains(canary),
            "canary leaked in API/MCP/ICS response"
        );
    }
    assert_sqlite_has_no_canary(engine.db(), canary).await;

    // Pairing QR is intentionally secret-bearing for one-time display, but SQLite must
    // never contain that raw PSK nor a raw pairing route payload.
    let psk = pair["qr_uri"]
        .as_str()
        .unwrap()
        .split("psk=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    assert!(!psk.is_empty());
    assert_sqlite_has_no_canary(engine.db(), &psk).await;
}

#[tokio::test]
async fn acp_registry_control_plane_is_authenticated_and_wires_catalog_install_update_rollback() {
    let (_tmp, _engine, router, _canary) = fixture().await;

    let unauthenticated = axum::http::Request::builder()
        .method(Method::GET)
        .uri("/api/acp/registry")
        .header("host", "127.0.0.1:4310")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(unauthenticated).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let (status, _text, catalog) = request(&router, Method::GET, "/api/acp/registry", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog["agents"][0]["id"], "demo-agent");
    assert_eq!(catalog["agents"][0]["provider_id"], "acp:demo-agent");
    assert_eq!(catalog["agents"][0]["distribution_kind"], "npx");
    assert_eq!(catalog["agents"][0]["installed"], false);

    let (status, text, sync) = request(&router, Method::POST, "/api/acp/registry/sync", None).await;
    assert_eq!(status, StatusCode::OK, "sync failed: {text}");
    assert_eq!(sync["synced"], true);
    assert_eq!(sync["agent_count"], 1);
    assert_eq!(sync["used_cache_fallback"], true);

    let (status, text, install) = request(
        &router,
        Method::POST,
        "/api/acp/registry/demo-agent/install",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "install failed: {text}");
    assert_eq!(install["installed"], true);
    assert_eq!(install["version"], "1.0.0");
    assert_eq!(install["distribution_kind"], "npx");

    let (status, _text, catalog) = request(&router, Method::GET, "/api/acp/registry", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog["agents"][0]["installed"], true);
    assert_eq!(catalog["agents"][0]["installed_version"], "1.0.0");

    // Rewrite only the hermetic cached catalog version. The package distribution installer
    // records launch metadata without downloading or executing the package.
    write_acp_cache(_tmp.path(), "1.1.0");
    let (status, text, update) = request(
        &router,
        Method::POST,
        "/api/acp/registry/demo-agent/install",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "update failed: {text}");
    assert_eq!(update["version"], "1.1.0");
    assert_eq!(update["previous_version"], "1.0.0");

    let (status, text, rollback) = request(
        &router,
        Method::POST,
        "/api/acp/registry/demo-agent/rollback",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rollback failed: {text}");
    assert_eq!(rollback["rolled_back"], true);
    assert_eq!(rollback["active_version"], "1.0.0");

    let (status, text, sweep) =
        request(&router, Method::POST, "/api/acp/registry/auto-update", None).await;
    assert_eq!(status, StatusCode::OK, "auto-update failed: {text}");
    assert!(sweep["checked"].as_u64().unwrap() >= 1);
    assert!(sweep["updated"].is_u64());
    assert!(sweep["skipped"].is_u64());
    assert!(sweep["failed"].is_u64());
}

#[tokio::test]
async fn review_evidence_conflicts_are_structured_and_honest_at_http() {
    let (_tmp, _engine, router, _canary) = fixture().await;
    let pr = {
        let (status, text, value) = request(
            &router,
            Method::POST,
            "/api/forge/prs",
            Some(json!({
                "repo":"nexus-tech-th/opensui", "number":77,
                "title":"Evidence conflict honesty",
                "body":"body",
                "branch":"evidence/honesty", "head_sha":"abc123",
                "files":[{"path":"src/lib.rs","additions":3,"deletions":1}]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{text}");
        value
    };
    let pr_id = pr["id"].as_str().unwrap().to_string();
    // Generate a guide row so genuine evidence exists.
    let guide = {
        let (status, text, value) = request(
            &router,
            Method::GET,
            &format!("/api/forge/prs/{pr_id}/guide"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        value
    };
    let guide_id = guide["guide_id"]
        .as_str()
        .expect("the guide DTO exposes its row id")
        .to_string();
    let seq = guide["generation_seq"].as_i64().unwrap();

    // seq without guide_id is half-evidence: structured rejection, honest reason, no write.
    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review"),
        Some(json!({"decision":"approve","guide_generation_seq":seq})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(value["error"], "forge_pr_review_evidence_conflict");
    assert_eq!(value["reason"], "guide_evidence_incomplete");
    assert!(
        value["message"].as_str().unwrap().contains("evidence"),
        "honest copy, not head-movement: {text}"
    );
    assert!(
        value.get("expected_head_sha").is_none(),
        "no head-conflict dressing on evidence conflicts"
    );

    // guide_id without seq is likewise half-evidence.
    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review"),
        Some(json!({"decision":"approve","guide_id":guide_id})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(value["reason"], "guide_evidence_incomplete");

    // A foreign row id with an otherwise matching triple is a guide_id_mismatch.
    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review"),
        Some(json!({"decision":"approve","guide_generation_seq":seq,"guide_id":"prg-foreign"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(value["error"], "forge_pr_review_evidence_conflict");
    assert_eq!(value["reason"], "guide_id_mismatch");

    // The genuine pair is accepted, proving the rejection was exact rather than obstructive.
    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review"),
        Some(json!({"decision":"approve","guide_generation_seq":seq,"guide_id":guide_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(value["status"], "approved");
}

#[tokio::test]
async fn review_post_to_forge_validation_local_only_and_retry_endpoint_are_honest() {
    let (_tmp, engine, router, _canary) = fixture().await;
    let (status, text, pr) = request(
        &router,
        Method::POST,
        "/api/forge/prs",
        Some(json!({
            "repo":"nexus-tech-th/opensui", "number":78,
            "title":"Posting control",
            "branch":"posting/control", "head_sha":"abc123",
            "files":[{"path":"src/lib.rs","additions":3,"deletions":1}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let pr_id = pr["id"].as_str().unwrap();

    for invalid_flag in [json!("yes"), json!(null)] {
        let (status, text, _) = request(
            &router,
            Method::POST,
            &format!("/api/forge/prs/{pr_id}/review"),
            Some(json!({"decision":"approve","post_to_forge":invalid_flag})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
        assert!(text.contains("post_to_forge must be a boolean"), "{text}");
    }
    let posting_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pull_request_review_postings")
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert_eq!(posting_count, 0);

    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review"),
        Some(json!({"decision":"approve","post_to_forge":false,"expected_head_sha":"abc123"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(value["posting"]["status"], "local_only");
    assert_eq!(value["posting"]["generation"], 1);
    assert!(value["posting"]["reviewed_head_sha"].as_str() == Some("abc123"));
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert_eq!(outbox_count, 0);

    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review/post"),
        Some(json!({"expected_generation":99})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(value["error"], "forge_pr_review_post_conflict");
    assert_eq!(value["reason"], "stale_generation");
    assert_eq!(value["generation"], 1);

    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review/post"),
        Some(json!({"expected_generation":1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(value["posting"]["status"], "pending");
    let key: String = sqlx::query_scalar(
        "SELECT idempotency_key FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert_eq!(key, format!("forge-submit-review:{pr_id}:1:1"));

    let (status, text, value) = request(
        &router,
        Method::POST,
        &format!("/api/forge/prs/{pr_id}/review/post"),
        Some(json!({"expected_generation":1})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(value["error"], "forge_pr_review_post_conflict");
    assert_eq!(value["reason"], "not_postable");
    assert_eq!(value["posting_status"], "pending");
}

#[tokio::test]
async fn session_mint_enforces_the_expected_boot_id_before_creating_anything() {
    let (_tmp, _engine, router, _canary) = fixture().await;
    let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    // Learn the daemon's own boot id from any stamped response.
    let probe = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::GET)
                .uri("/health")
                .header("host", "127.0.0.1:4310")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let boot_id = probe
        .headers()
        .get("x-opensui-boot-id")
        .and_then(|v| v.to_str().ok())
        .expect("every response is stamped")
        .to_string();

    // A mismatched expected boot id: 409 auth_world_mismatch, no session, no Set-Cookie.
    let mismatched = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/auth/session")
                .header("host", "127.0.0.1:4310")
                .header("authorization", format!("Bearer {token}"))
                .header("x-opensui-expected-boot-id", "boot-from-a-dead-world")
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mismatched.status(), StatusCode::CONFLICT);
    assert!(
        mismatched.headers().get(header::SET_COOKIE).is_none(),
        "a world-mismatched mint must never set a cookie"
    );
    let body = to_bytes(mismatched.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"], "auth_world_mismatch");

    // No session exists for it — counted directly, not merely inferred from a probe.
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM browser_sessions")
        .fetch_one(_engine.db().pool())
        .await
        .unwrap();
    assert_eq!(
        rows, 0,
        "the mismatched mint created zero browser_sessions rows"
    );

    // A matching expected boot id mints exactly as today, cookie included.
    let matching = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/auth/session")
                .header("host", "127.0.0.1:4310")
                .header("authorization", format!("Bearer {token}"))
                .header("x-opensui-expected-boot-id", boot_id.as_str())
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(matching.status(), StatusCode::OK);
    assert!(matching.headers().get(header::SET_COOKIE).is_some());

    // And no header at all — first contact — is unchanged.
    let absent = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/api/auth/session")
                .header("host", "127.0.0.1:4310")
                .header("authorization", format!("Bearer {token}"))
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(absent.status(), StatusCode::OK);
}

#[tokio::test]
async fn tauri_preflight_allows_the_complete_mint_header_set() {
    let (_tmp, _engine, router, _canary) = fixture().await;
    // The desktop app's session mint carries every one of these once a world is accepted;
    // a single missing entry in allow-headers makes the browser block the preflighted POST
    // and desktop bootstrap/unlock break on a healthy daemon.
    let preflight = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/auth/session")
                .header("host", "127.0.0.1:4310")
                .header("origin", "http://tauri.localhost")
                .header("access-control-request-method", "POST")
                .header(
                    "access-control-request-headers",
                    "authorization, content-type, x-opensui-token, x-opensui-csrf, x-opensui-expected-boot-id, x-idempotency-key",
                )
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    let allowed = preflight
        .headers()
        .get("access-control-allow-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    // The complete inventory of custom client request headers; x-opensui-boot-id is
    // response-only and needs no entry.
    for required in [
        "authorization",
        "content-type",
        "x-opensui-token",
        "x-opensui-csrf",
        "x-opensui-expected-boot-id",
        "x-idempotency-key",
    ] {
        assert!(
            allowed.split(',').map(|h| h.trim()).any(|h| h == required),
            "preflight must allow {required}; got: {allowed}"
        );
    }
}
