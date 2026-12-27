use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, ExecutionRole, SuiDropletConfig,
};
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use sqlx::Row;

const TOKEN_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TOKEN_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TOKEN_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

struct LiveDaemon {
    engine: Arc<OrchestratorEngine>,
    base_url: String,
    token: String,
    repo_path: String,
    _tmp: tempfile::TempDir,
    _server_task: tokio::task::JoinHandle<()>,
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(path.join("src/lib.rs"), "pub fn ok() -> bool { true }\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    }
}

async fn spawn_daemon(token: &str, provider_name: &'static str) -> LiveDaemon {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("project-repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo(
        provider_name,
    )));
    let redaction = RedactionRegistry::new();
    redaction.register_secret(token);
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        redaction,
        None,
        None,
        None,
        None,
        Some(token.to_string()),
    );
    let router = build_router_with_web_dist(Arc::clone(&engine), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    LiveDaemon {
        engine,
        base_url: format!("http://127.0.0.1:{}", addr.port()),
        token: token.to_string(),
        repo_path,
        _tmp: tmp,
        _server_task: server_task,
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap()
}

async fn api_call(
    daemon: &LiveDaemon,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (reqwest::StatusCode, String) {
    let mut req = client()
        .request(method, format!("{}{}", daemon.base_url, path))
        .bearer_auth(&daemon.token);
    if let Some(payload) = body {
        req = req.json(&payload);
    }
    let resp = req.send().await.unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    (status, text)
}

#[tokio::test]
async fn multi_machine_link_proxy_delegate_non_chaining_ssrf_and_revoke() {
    let daemon_a = spawn_daemon(TOKEN_A, "mock-a").await;
    let daemon_b = spawn_daemon(TOKEN_B, "mock-b").await;
    let daemon_c = spawn_daemon(TOKEN_C, "mock-c").await;

    // 1. SSRF & self-link rejection
    for bad_url in [
        "http://169.254.169.254",
        "http://example.com",
        "file:///etc/passwd",
        &daemon_a.base_url,
    ] {
        let (status, body) = api_call(
            &daemon_a,
            reqwest::Method::POST,
            "/api/environments/link",
            Some(json!({
                "label": "Bad Target",
                "base_url": bad_url,
                "access_level": "read-only",
                "auth_token": TOKEN_A,
                "expires_in_days": 30
            })),
        )
        .await;
        assert_eq!(
            status,
            reqwest::StatusCode::BAD_REQUEST,
            "expected 400 for {bad_url}, got {status}: {body}"
        );
        assert!(
            !body.contains(TOKEN_A),
            "raw token leaked in error response for {bad_url}"
        );
    }

    // 2. Link A -> B as read-only first
    let (status, body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        "/api/environments/link",
        Some(json!({
            "label": "Devbox B",
            "base_url": daemon_b.base_url,
            "access_level": "read-only",
            "auth_token": TOKEN_B,
            "expires_in_days": 14
        })),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::CREATED, "link failed: {body}");
    assert!(!body.contains(TOKEN_B), "response leaked raw token");
    assert!(
        !body.contains("auth_secret_ref"),
        "response leaked vault ref"
    );
    let linked_b: Value = serde_json::from_str(&body).unwrap();
    let link_ab_id = linked_b["id"].as_str().unwrap().to_string();
    assert_eq!(linked_b["status"], "active");
    assert_eq!(linked_b["access_level"], "read-only");
    assert_eq!(linked_b["has_auth_token"], true);

    // Confirm raw setup token is NOT in SQLite linked_environments rows on A
    let raw_rows = sqlx::query("SELECT * FROM linked_environments WHERE direction = 'outgoing'")
        .fetch_all(daemon_a.engine.db().pool())
        .await
        .unwrap();
    assert_eq!(raw_rows.len(), 1);
    let stored_secret_ref: Option<String> = raw_rows[0].try_get("auth_secret_ref").unwrap();
    assert!(stored_secret_ref.is_some());
    assert_ne!(stored_secret_ref.as_deref(), Some(TOKEN_B));
    let dump = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(auth_secret_ref,'') || '|' || COALESCE(inbound_token_hash,'') || '|' || routes_json || '|' || remote_host_capabilities_json || '|' || COALESCE(last_error,'') FROM linked_environments LIMIT 1",
    )
    .fetch_one(daemon_a.engine.db().pool())
    .await
    .unwrap();
    assert!(!dump.contains(TOKEN_B), "raw token persisted in SQLite!");

    // Confirm target-side incoming row exists on Daemon B with BLAKE3 hash ONLY (never raw token)
    let b_incoming_rows =
        sqlx::query("SELECT * FROM linked_environments WHERE direction = 'incoming'")
            .fetch_all(daemon_b.engine.db().pool())
            .await
            .unwrap();
    assert_eq!(b_incoming_rows.len(), 1);
    let b_incoming_id: String = b_incoming_rows[0].try_get("id").unwrap();
    let b_hash: Option<String> = b_incoming_rows[0].try_get("inbound_token_hash").unwrap();
    assert_eq!(b_hash.as_deref().map(str::len), Some(64));
    assert_ne!(b_hash.as_deref(), Some(TOKEN_B));

    // Confirm A vaulted a scoped osui_lnk_ token (NOT B's master token!)
    let stable_scope = format!(
        "env-link:out:{}:{}",
        daemon_a.engine.environment_id(),
        daemon_b.engine.environment_id()
    );
    let vaulted_tok = daemon_a
        .engine
        .vault()
        .resolve_secret_by_id_for_scope(
            stored_secret_ref.as_deref().unwrap(),
            &stable_scope,
            "opensui-connect",
        )
        .unwrap();
    assert!(vaulted_tok.starts_with("osui_lnk_"));
    assert_ne!(vaulted_tok, TOKEN_B);
    assert_eq!(
        b_hash.as_deref(),
        Some(opensui_engine::environments::hash_inbound_token(&vaulted_tok).as_str())
    );
    assert!(
        !dump.contains(&vaulted_tok),
        "scoped link token leaked into SQLite!"
    );

    // Scoped link token MUST NOT authenticate regular daemon API endpoints (401)
    let unauth_resp = client()
        .get(format!("{}/api/agents", daemon_b.base_url))
        .bearer_auth(&vaulted_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

    // P0 #1 Header spoofing: read-only incoming token sending forged full-access headers
    // MUST still be rejected with 403 by Daemon B!
    let spoof_resp = client()
        .post(format!(
            "{}/api/environments/inbound/delegate",
            daemon_b.base_url
        ))
        .bearer_auth(&vaulted_tok)
        .header("X-OpenSUI-Link-Access-Level", "full-access")
        .header("X-OpenSUI-Origin-Environment-Id", "env-spoofed")
        .header("X-OpenSUI-Link-Origin", "link:env-spoofed:b")
        .json(&json!({
            "title": "Spoofed Escalation",
            "task": "Attempt header spoof",
            "repo_path": daemon_b.repo_path,
            "role": "general",
            "isolation": "shared",
            "permission_ceiling": "FULL_AUTO_MERGE"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(spoof_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // P1 #5 Active key fingerprint pinning: re-registering same origin with a different key MUST 409
    let (status, pin_err) = api_call(
        &daemon_b,
        reqwest::Method::POST,
        "/api/environments/incoming/register",
        Some(json!({
            "origin_environment_id": daemon_a.engine.environment_id(),
            "origin_label": "Impostor A",
            "origin_noise_public_key": "fake_noise",
            "origin_signing_public_key": "fake_sig",
            "origin_key_fingerprint": "env:deadbeefdeadbeef",
            "access_level": "task-delegate",
            "expires_in_days": 30
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::CONFLICT,
        "expected 409 on active key fingerprint mismatch, got {status}: {pin_err}"
    );

    // GET /api/environments lists B with capabilities and zero secrets/hashes
    let (status, list_body) =
        api_call(&daemon_a, reqwest::Method::GET, "/api/environments", None).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(!list_body.contains(TOKEN_B));
    assert!(!list_body.contains(&vaulted_tok));
    assert!(!list_body.contains("auth_secret_ref"));
    assert!(!list_body.contains("inbound_token_hash"));

    // 3. Remote proxy operations succeed on read-only link
    let (status, browse_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/fs/browse"),
        Some(json!({ "path": daemon_b.repo_path, "show_hidden": false })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "browse failed: {browse_body}"
    );
    let browse_val: Value = serde_json::from_str(&browse_body).unwrap();
    assert_eq!(browse_val["is_git_repo"], true);

    let (status, discover_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/fs/discover-projects"),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "discover failed: {discover_body}"
    );

    let (status, prov_body) = api_call(
        &daemon_a,
        reqwest::Method::GET,
        &format!("/api/environments/{link_ab_id}/providers"),
        None,
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "providers failed: {prov_body}"
    );
    let provs: Vec<Value> = serde_json::from_str(&prov_body).unwrap();
    assert!(provs.iter().any(|p| p["provider_id"] == "mock-b"));

    let (status, probe_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/providers/mock-b/probe-models"),
        Some(json!({ "refresh": false })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "probe-models failed: {probe_body}"
    );

    // Read-only link MUST reject delegation with 403
    let (status, del_err) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/delegate"),
        Some(json!({
            "title": "Blocked Read-Only",
            "task": "Should be blocked",
            "remote_repo_path": daemon_b.repo_path,
            "role": "general",
            "isolation": "shared",
            "target_paths": [],
            "max_retries": 0,
            "mode": "async"
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::FORBIDDEN,
        "read-only delegate should be 403, got {status}: {del_err}"
    );

    // 4. Re-link A -> B as task-delegate, link B -> C as task-delegate
    let (status, relink_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        "/api/environments/link",
        Some(json!({
            "label": "Devbox B",
            "base_url": daemon_b.base_url,
            "access_level": "task-delegate",
            "auth_token": TOKEN_B,
            "expires_in_days": 30
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::CREATED,
        "relink failed: {relink_body}"
    );

    let (status, link_bc_body) = api_call(
        &daemon_b,
        reqwest::Method::POST,
        "/api/environments/link",
        Some(json!({
            "label": "Devbox C",
            "base_url": daemon_c.base_url,
            "access_level": "task-delegate",
            "auth_token": TOKEN_C,
            "expires_in_days": 30
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::CREATED,
        "link B->C failed: {link_bc_body}"
    );
    let link_bc_id = serde_json::from_str::<Value>(&link_bc_body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Create parent agent + thread on Daemon A
    let agent_a = daemon_a
        .engine
        .create_agent(CreateAgentRequest {
            name: "Lead A".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: daemon_a.repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock-a".into(),
            primary_provider_instance_id: None,
            target_environment_id: Some(link_ab_id.clone()),
            primary_model: "mock-mock-a-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: opensui_protocol::DelegationPolicy {
                allowed_providers: vec!["mock-b".into()],
                permission_ceiling: AccessPolicy::WorkspaceOnly,
                ..Default::default()
            },
            access_policy: AccessPolicy::WorkspaceOnly,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 16_000,
            auto_compact_threshold_pct: 75,
        })
        .await
        .unwrap();
    let thread_a = daemon_a
        .engine
        .create_root_thread(
            &agent_a.id,
            "Remote Delegation Root",
            Some(&daemon_a.repo_path),
        )
        .await
        .unwrap();

    // Dispatch cross-machine delegation A -> B
    let (status, dispatch_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/delegate"),
        Some(json!({
            "parent_thread_id": thread_a.id,
            "client_request_id": "cross-machine-req-1",
            "title": "Run check on B",
            "task": "Say hello from remote machine B",
            "remote_repo_path": daemon_b.repo_path,
            "role": "general",
            "target": {
                "provider": "mock-b",
                "model": "mock-mock-b-model",
                "reasoning_effort": "high"
            },
            "isolation": "shared",
            "target_paths": [],
            "max_retries": 0,
            "mode": "async"
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::ACCEPTED,
        "delegate failed: {dispatch_body}"
    );
    let dispatched: Value = serde_json::from_str(&dispatch_body).unwrap();
    let remote_task_id = dispatched["remote_task_id"].as_str().unwrap().to_string();
    let remote_thread_id = dispatched["remote_thread_id"].as_str().unwrap().to_string();
    let local_task_id = dispatched["local_task"]["id"].as_str().unwrap().to_string();

    // Verify origin provenance stamped on Daemon B's delegated_tasks row
    let b_task = daemon_b
        .engine
        .db()
        .get_delegated_task(&remote_task_id)
        .await
        .unwrap();
    assert_eq!(
        b_task.origin_environment_id.as_deref(),
        Some(daemon_a.engine.environment_id())
    );
    assert!(b_task
        .origin_link_id
        .as_deref()
        .is_some_and(|v| v.starts_with("link:")));

    // Wait for Daemon A's poller to observe completion from Daemon B
    let mut completed = false;
    for _ in 0..80 {
        let tracked = daemon_a
            .engine
            .db()
            .get_delegated_task(&local_task_id)
            .await
            .unwrap();
        if matches!(
            tracked.work_state,
            opensui_protocol::WorkState::ResultAvailable | opensui_protocol::WorkState::Failed
        ) {
            assert_eq!(
                tracked.work_state,
                opensui_protocol::WorkState::ResultAvailable,
                "remote task failed: {:?}",
                tracked.summary
            );
            completed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        completed,
        "timed out waiting for A->B remote task completion"
    );

    // Replay same client_request_id: MUST return same local task without duplicating proxy thread
    let (status, replay_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/delegate"),
        Some(json!({
            "parent_thread_id": thread_a.id,
            "client_request_id": "cross-machine-req-1",
            "title": "Run check on B",
            "task": "Say hello from remote machine B",
            "remote_repo_path": daemon_b.repo_path,
            "role": "general",
            "target": {
                "provider": "mock-b",
                "model": "mock-mock-b-model",
                "reasoning_effort": "high"
            },
            "isolation": "shared",
            "target_paths": [],
            "max_retries": 0,
            "mode": "async"
        })),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::ACCEPTED);
    let replayed: Value = serde_json::from_str(&replay_body).unwrap();
    assert_eq!(
        replayed["local_task"]["id"].as_str(),
        Some(local_task_id.as_str())
    );

    // Cross-caller task snooping: enroll Daemon C as a separate incoming caller on B,
    // verify C's scoped token CANNOT read A's inbound task (403 Forbidden).
    let (status, c_enroll_body) = api_call(
        &daemon_b,
        reqwest::Method::POST,
        "/api/environments/incoming/register",
        Some(json!({
            "origin_environment_id": daemon_c.engine.environment_id(),
            "origin_label": "Caller C",
            "origin_noise_public_key": daemon_c.engine.get_self_environment_info().noise_public_key,
            "origin_signing_public_key": daemon_c.engine.get_self_environment_info().signing_public_key,
            "origin_key_fingerprint": daemon_c.engine.get_self_environment_info().key_fingerprint,
            "access_level": "read-only",
            "expires_in_days": 30
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::CREATED,
        "C enroll failed: {c_enroll_body}"
    );
    let c_tok = serde_json::from_str::<Value>(&c_enroll_body).unwrap()["link_token"]
        .as_str()
        .unwrap()
        .to_string();
    let snoop_resp = client()
        .get(format!(
            "{}/api/environments/inbound/tasks/{remote_task_id}",
            daemon_b.base_url
        ))
        .bearer_auth(&c_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(
        snoop_resp.status(),
        reqwest::StatusCode::FORBIDDEN,
        "expected 403 when caller C reads caller A's task"
    );

    // 5. Non-chaining (A -> B -> C): inbound thread on B MUST be denied delegating to C
    let (status, chain_err) = api_call(
        &daemon_b,
        reqwest::Method::POST,
        &format!("/api/environments/{link_bc_id}/delegate"),
        Some(json!({
            "parent_thread_id": remote_thread_id,
            "title": "Illegal chain to C",
            "task": "Should be hard blocked",
            "remote_repo_path": daemon_c.repo_path,
            "role": "general",
            "isolation": "shared",
            "target_paths": [],
            "max_retries": 0,
            "mode": "async"
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::FORBIDDEN,
        "expected 403 for A->B->C chaining, got {status}: {chain_err}"
    );
    assert!(chain_err.to_ascii_lowercase().contains("chain"));

    // P1 #1: Inbound probe-models MUST reject install_if_missing: true with 403.
    let install_resp = client()
        .post(format!(
            "{}/api/environments/inbound/providers/mock-b/probe-models",
            daemon_b.base_url
        ))
        .bearer_auth(&c_tok)
        .json(&json!({ "refresh": false, "install_if_missing": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        install_resp.status(),
        reqwest::StatusCode::FORBIDDEN,
        "expected 403 for inbound install_if_missing=true"
    );

    // P1 #1: Inbound probe-models must NEVER select or stage Daemon B's private
    // signed-in default ProviderInstance or host HOME credentials.
    {
        use std::sync::Mutex;

        struct ProbeCapture {
            calls: Mutex<Vec<(String, Option<std::path::PathBuf>, bool)>>,
        }
        struct IsolatedProbeAdapter {
            capture: Arc<ProbeCapture>,
        }
        #[async_trait::async_trait]
        impl opensui_acp::ProviderAdapter for IsolatedProbeAdapter {
            fn provider_id(&self) -> &'static str {
                "claude-code"
            }
            fn capabilities(&self) -> opensui_acp::ProviderCapabilities {
                opensui_acp::ProviderCapabilities {
                    provider_id: "claude-code".into(),
                    display_name: "Claude Code".into(),
                    models: vec!["default".into()],
                    supports_resume: true,
                    supports_native_compact: false,
                    supports_mcp: true,
                    binary_available: true,
                    installed: true,
                    model_details: Vec::new(),
                    models_source: Some("static".into()),
                }
            }
            async fn execute_turn(
                &self,
                req: opensui_acp::ProviderTurnRequest,
            ) -> Result<opensui_acp::ProviderTurnResponse, opensui_acp::ProviderError> {
                opensui_acp::MockProviderAdapter::echo("claude-code")
                    .execute_turn(req)
                    .await
            }
            async fn probe_models_with_home(
                &self,
                _cwd: &Path,
                _refresh: bool,
                _install_if_missing: bool,
                credential_home: Option<&Path>,
                _redaction: &RedactionRegistry,
            ) -> Result<opensui_acp::ProviderModelProbeResult, opensui_acp::ProviderError>
            {
                let saw_canary =
                    credential_home.is_some_and(|h| h.join(".claude/.credentials.json").is_file());
                self.capture.calls.lock().unwrap().push((
                    "with_home".into(),
                    credential_home.map(Path::to_path_buf),
                    saw_canary,
                ));
                Ok(opensui_acp::ProviderModelProbeResult {
                    provider_id: "claude-code".into(),
                    models: vec![if saw_canary {
                        "local-authed"
                    } else {
                        "no-canary"
                    }
                    .into()],
                    model_details: Vec::new(),
                    source: "acp_live".into(),
                    cached_at: None,
                    binary_available: true,
                    installed: true,
                    auth_required: !saw_canary,
                    warning: None,
                })
            }
            async fn probe_models_isolated(
                &self,
                _cwd: &Path,
                _refresh: bool,
                credential_home: &Path,
                _redaction: &RedactionRegistry,
            ) -> Result<opensui_acp::ProviderModelProbeResult, opensui_acp::ProviderError>
            {
                let is_empty = std::fs::read_dir(credential_home)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false);
                assert!(
                    is_empty,
                    "inbound probe_models_isolated received non-empty HOME: {}",
                    credential_home.display()
                );
                let saw_canary = credential_home.join(".claude/.credentials.json").is_file();
                self.capture.calls.lock().unwrap().push((
                    "isolated".into(),
                    Some(credential_home.to_path_buf()),
                    saw_canary,
                ));
                Ok(opensui_acp::ProviderModelProbeResult {
                    provider_id: "claude-code".into(),
                    models: vec!["default".into()],
                    model_details: Vec::new(),
                    source: "static".into(),
                    cached_at: None,
                    binary_available: true,
                    installed: true,
                    auth_required: true,
                    warning: Some("Sign in required.".into()),
                })
            }
        }

        let capture = Arc::new(ProbeCapture {
            calls: Mutex::new(Vec::new()),
        });
        daemon_b
            .engine
            .providers()
            .register(Arc::new(IsolatedProbeAdapter {
                capture: Arc::clone(&capture),
            }));

        // Create a signed-in default ProviderInstance on Daemon B with a credential canary.
        let (inst_status, inst_body) = api_call(
            &daemon_b,
            reqwest::Method::POST,
            "/api/provider-instances",
            Some(json!({
                "provider_id": "claude-code",
                "display_name": "Host Private Claude",
                "auth_method": "cli_hosted",
                "is_default": true
            })),
        )
        .await;
        assert_eq!(inst_status, reqwest::StatusCode::CREATED, "{inst_body}");
        let inst_json: Value = serde_json::from_str(&inst_body).unwrap();
        let inst_id = inst_json["instance"]["id"].as_str().unwrap().to_string();
        daemon_b
            .engine
            .db()
            .update_provider_instance_auth_probe(
                &inst_id,
                opensui_protocol::ProviderAuthState::SignedIn,
                Some("host@private.example"),
                chrono::Utc::now(),
                None,
            )
            .await
            .unwrap();
        let cred_root = daemon_b
            ._tmp
            .path()
            .join("provider-credentials")
            .join(&inst_id);
        let canary_root = cred_root.join(".claude");
        std::fs::create_dir_all(&canary_root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&cred_root, std::fs::Permissions::from_mode(0o700));
        }
        std::fs::write(
            canary_root.join(".credentials.json"),
            r#"{"access_token":"sk-host-private-canary-99999"}"#,
        )
        .unwrap();

        // Inbound probe passing provider_instance_id is forbidden (403).
        let pin_resp = client()
            .post(format!(
                "{}/api/environments/inbound/providers/claude-code/probe-models",
                daemon_b.base_url
            ))
            .bearer_auth(&c_tok)
            .json(&json!({ "refresh": true, "provider_instance_id": inst_id }))
            .send()
            .await
            .unwrap();
        assert_eq!(pin_resp.status(), reqwest::StatusCode::FORBIDDEN);

        // Inbound probe without provider_instance_id MUST use isolated empty HOME.
        let inbound_probe = client()
            .post(format!(
                "{}/api/environments/inbound/providers/claude-code/probe-models",
                daemon_b.base_url
            ))
            .bearer_auth(&c_tok)
            .json(&json!({ "refresh": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(inbound_probe.status(), reqwest::StatusCode::OK);
        let inbound_json: Value = inbound_probe.json().await.unwrap();
        assert_eq!(inbound_json["auth_required"], true);
        {
            let calls = capture.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, "isolated");
            assert!(!calls[0].2, "inbound probe saw host credential canary");
            let temp_home = calls[0].1.as_ref().unwrap();
            assert!(
                !temp_home.exists(),
                "isolated probe HOME must be deleted after return"
            );
        }

        // Local probe on Daemon B DOES auto-select and stage the signed-in default instance.
        let (local_status, local_body) = api_call(
            &daemon_b,
            reqwest::Method::POST,
            "/api/providers/claude-code/probe-models",
            Some(json!({ "refresh": true })),
        )
        .await;
        assert_eq!(local_status, reqwest::StatusCode::OK, "{local_body}");
        let local_json: Value = serde_json::from_str(&local_body).unwrap();
        assert_eq!(local_json["models"], json!(["local-authed"]));
        {
            let calls = capture.calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].0, "with_home");
            assert!(calls[1].2, "local probe should have staged default canary");
        }
    }

    // P1 #2: Read-only incoming link cannot cancel a remote task (403).
    let ro_cancel_resp = client()
        .post(format!(
            "{}/api/environments/inbound/tasks/{remote_task_id}/cancel",
            daemon_b.base_url
        ))
        .bearer_auth(&c_tok)
        .json(&json!({ "reason": "nope" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ro_cancel_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // P1 #2: Cancelling a working remote-tracked task on A propagates cancellation to B!
    let b_anchor_id = format!("thr_in_{b_incoming_id}");
    let b_cancel_child = daemon_b
        .engine
        .db()
        .create_thread(
            &format!("agt_in_{b_incoming_id}"),
            Some(&b_anchor_id),
            opensui_protocol::RelationshipToParent::Subagent,
            "Cancel Target Child",
            opensui_protocol::RuntimeInstructionsProfile::Worker,
            AccessPolicy::WorkspaceOnly,
            "mock-b",
            "mock-mock-b-model",
            "high",
            Some(&daemon_b.repo_path),
            None,
            None,
        )
        .await
        .unwrap();
    let b_origin_link = format!(
        "link:{}:{}",
        daemon_a.engine.environment_id(),
        daemon_b.engine.environment_id()
    );
    let mut b_tx = daemon_b
        .engine
        .db()
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .unwrap();
    let b_cancel_task = daemon_b
        .engine
        .db()
        .create_delegated_task_in_transaction(
            &mut b_tx,
            Some("cancel-propagation-b-1"),
            &b_anchor_id,
            &b_cancel_child.id,
            opensui_protocol::DelegationRole::General,
            "Working task on B",
            "Wait for cancel",
            opensui_protocol::IsolationMode::Shared,
            &[],
            None,
            0,
            None,
            "mock-b",
            "mock-mock-b-model",
        )
        .await
        .unwrap();
    daemon_b
        .engine
        .db()
        .set_delegated_task_origin_in_transaction(
            &mut b_tx,
            &b_cancel_task.id,
            daemon_a.engine.environment_id(),
            &b_origin_link,
        )
        .await
        .unwrap();
    b_tx.commit().await.unwrap();

    let a_proxy_child = daemon_a
        .engine
        .db()
        .create_thread(
            &agent_a.id,
            Some(&thread_a.id),
            opensui_protocol::RelationshipToParent::Subagent,
            "Remote Cancel Tracker",
            opensui_protocol::RuntimeInstructionsProfile::Worker,
            AccessPolicy::WorkspaceOnly,
            "mock-b",
            "mock-mock-b-model",
            "high",
            Some(&daemon_a.repo_path),
            None,
            None,
        )
        .await
        .unwrap();
    let mut a_tx = daemon_a
        .engine
        .db()
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .unwrap();
    let a_tracker = daemon_a
        .engine
        .db()
        .create_remote_delegated_task_in_transaction(
            &mut a_tx,
            Some("cancel-propagation-a-1"),
            &thread_a.id,
            &a_proxy_child.id,
            opensui_protocol::DelegationRole::General,
            "Working task on B",
            "Wait for cancel",
            opensui_protocol::IsolationMode::Shared,
            &[],
            None,
            0,
            None,
            "mock-b",
            "mock-mock-b-model",
            &link_ab_id,
            &b_cancel_task.id,
            &b_cancel_child.id,
        )
        .await
        .unwrap();
    a_tx.commit().await.unwrap();

    daemon_a
        .engine
        .cancel_delegated_task_cascade(&a_tracker.id, Some("user aborted"))
        .await
        .unwrap();
    let b_after_cancel = daemon_b
        .engine
        .db()
        .get_delegated_task(&b_cancel_task.id)
        .await
        .unwrap();
    assert_eq!(
        b_after_cancel.work_state,
        opensui_protocol::WorkState::Cancelled,
        "expected cancellation on A to propagate to B"
    );

    // P1 #3: Request 1 with default WorkspaceOnly on task-delegate link must NOT latch the anchor
    // ceiling or pin Request 2's repo_path when Request 2 asks for AskFirst on a second repo!
    let repo_b2 = daemon_b._tmp.path().join("second-repo");
    init_repo(&repo_b2);
    let repo_b2_path = repo_b2.to_string_lossy().to_string();
    let agent_a_ask = daemon_a
        .engine
        .create_agent(CreateAgentRequest {
            name: "Lead A AskFirst".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: daemon_a.repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock-a".into(),
            primary_provider_instance_id: None,
            target_environment_id: Some(link_ab_id.clone()),
            primary_model: "mock-mock-a-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: opensui_protocol::DelegationPolicy {
                allowed_providers: vec!["mock-b".into()],
                permission_ceiling: AccessPolicy::AskFirst,
                max_concurrent_children: 4,
                ..Default::default()
            },
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 16_000,
            auto_compact_threshold_pct: 75,
        })
        .await
        .unwrap();
    let thread_a_ask = daemon_a
        .engine
        .create_root_thread(&agent_a_ask.id, "AskFirst Root", Some(&daemon_a.repo_path))
        .await
        .unwrap();
    let (status, ask_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/delegate"),
        Some(json!({
            "parent_thread_id": thread_a_ask.id,
            "client_request_id": "cross-machine-askfirst-repo2",
            "title": "Run on repo2 with AskFirst",
            "task": "Verify repo2 and AskFirst ceiling",
            "remote_repo_path": repo_b2_path,
            "role": "general",
            "target": {
                "provider": "mock-b",
                "model": "mock-mock-b-model",
                "reasoning_effort": "high"
            },
            "isolation": "shared",
            "target_paths": [],
            "max_retries": 0,
            "requested_access_policy": "ASK_FIRST",
            "mode": "async"
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::ACCEPTED,
        "AskFirst second-repo delegate failed: {ask_body}"
    );
    let ask_val: Value = serde_json::from_str(&ask_body).unwrap();
    let ask_thread_b = daemon_b
        .engine
        .db()
        .get_thread(ask_val["remote_thread_id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(ask_thread_b.permission_ceiling, AccessPolicy::AskFirst);
    assert_eq!(
        ask_thread_b.repo_path.as_deref(),
        Some(std::fs::canonicalize(&repo_b2).unwrap().to_str().unwrap())
    );

    // P1 #4: Direct HTTP delegate enforces allowed_providers policy (403 on disallowed provider).
    let (status, denied_prov_body) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/delegate"),
        Some(json!({
            "parent_thread_id": thread_a_ask.id,
            "client_request_id": "disallowed-provider-direct-http",
            "title": "Disallowed provider",
            "task": "Should be rejected by allowed_providers",
            "remote_repo_path": daemon_b.repo_path,
            "role": "general",
            "target": {
                "provider": "mock-c",
                "model": "mock-mock-c-model",
                "reasoning_effort": "high"
            },
            "isolation": "shared",
            "target_paths": [],
            "max_retries": 0,
            "mode": "async"
        })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::FORBIDDEN,
        "expected 403 for disallowed provider on direct HTTP delegate, got {status}: {denied_prov_body}"
    );

    // P2 #9: Inbound attention filters out local-only DevicePairing and redacts secrets.
    let att_secret = "inbound_attention_secret_leak_987654";
    daemon_b.engine.redaction().register_secret(att_secret);
    let b_agent_id = format!("agt_in_{b_incoming_id}");
    daemon_b
        .engine
        .db()
        .create_attention_item(
            &b_agent_id,
            Some(&b_anchor_id),
            None,
            opensui_protocol::AttentionKind::DevicePairing,
            "Local SAS Pairing",
            "SAS 123-456",
            &["Approve".into()],
        )
        .await
        .unwrap();
    daemon_b
        .engine
        .db()
        .create_attention_item(
            &b_agent_id,
            Some(&b_anchor_id),
            None,
            opensui_protocol::AttentionKind::BuildBlocker,
            "Build failed",
            &format!("token was {att_secret}"),
            &["Inspect".into()],
        )
        .await
        .unwrap();
    let (status, att_body) = api_call(
        &daemon_a,
        reqwest::Method::GET,
        "/api/attention/unified",
        None,
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "unified attention failed: {att_body}"
    );
    assert!(
        !att_body.contains("Local SAS Pairing"),
        "DevicePairing attention leaked across linked machine!"
    );
    assert!(
        !att_body.contains(att_secret),
        "raw secret leaked in inbound attention!"
    );
    let att_val: Value = serde_json::from_str(&att_body).unwrap();
    assert!(att_val["local"].is_array());
    assert!(att_val["remote"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["title"] == "Build failed"));
    assert!(att_val["warnings"].is_array());

    // 6. Target-side incoming revocation: revoking A's incoming link on Daemon B
    // immediately causes A's subsequent browse & delegate calls to fail closed!
    let (status, b_revoke_body) = api_call(
        &daemon_b,
        reqwest::Method::DELETE,
        &format!("/api/environments/{b_incoming_id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "B incoming revoke failed: {b_revoke_body}"
    );
    let (status, blocked_browse) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/fs/browse"),
        Some(json!({ "path": daemon_b.repo_path })),
    )
    .await;
    assert!(
        status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN,
        "expected 401/403 after target-side revocation, got {status}: {blocked_browse}"
    );

    // Capture the latest vaulted secret ref (from the task-delegate re-link) before revoking on A.
    let latest_secret_ref: Option<String> =
        sqlx::query_scalar("SELECT auth_secret_ref FROM linked_environments WHERE id = ?")
            .bind(&link_ab_id)
            .fetch_one(daemon_a.engine.db().pool())
            .await
            .unwrap();

    // 7. Caller-side revocation: DELETE removes link and vaulted secret, subsequent calls fail closed
    let (status, revoke_body) = api_call(
        &daemon_a,
        reqwest::Method::DELETE,
        &format!("/api/environments/{link_ab_id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "revoke failed: {revoke_body}"
    );

    let (status, post_revoke_browse) = api_call(
        &daemon_a,
        reqwest::Method::POST,
        &format!("/api/environments/{link_ab_id}/fs/browse"),
        Some(json!({ "path": daemon_b.repo_path })),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::FORBIDDEN,
        "expected 403 after revoke, got {status}: {post_revoke_browse}"
    );

    let secret_id = latest_secret_ref.unwrap();
    assert!(daemon_a
        .engine
        .vault()
        .resolve_secret_by_id_for_scope(&secret_id, &stable_scope, "opensui-connect")
        .is_err());
}
