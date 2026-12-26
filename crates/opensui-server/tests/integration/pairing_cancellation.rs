use std::path::Path;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::{AcpRegistryManager, MockProviderAdapter, ProviderRegistry};
use opensui_connect::{
    ConnectPairingCancellationStatus, ConnectRepository, IdentityKeypair, NewConnectDevice,
};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_server::build_router;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use sqlx::Row;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(path.join("src/lib.rs"), "pub fn test() {}\n").unwrap();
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
            "git failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

async fn fixture() -> (tempfile::TempDir, Arc<OrchestratorEngine>, axum::Router) {
    let tmp = tempfile::tempdir().unwrap();
    init_repo(&tmp.path().join("repo"));
    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("claude-code")));
    providers.register(Arc::new(MockProviderAdapter::echo("codex")));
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
    let registry_dir = tmp.path().join("acp-registry");
    std::fs::create_dir_all(&registry_dir).unwrap();
    std::fs::write(
        registry_dir.join("registry.json"),
        r#"{"version":"1.0.0","agents":[],"extensions":[]}"#,
    )
    .unwrap();
    let acp = Arc::new(
        AcpRegistryManager::with_registry_url(tmp.path(), "http://127.0.0.1:9/registry.json")
            .allow_insecure_loopback_for_tests(),
    );
    engine.attach_acp_registry(acp);
    let router = build_router(Arc::clone(&engine));
    (tmp, engine, router)
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    authenticated: bool,
) -> (StatusCode, Value) {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4310");
    if authenticated {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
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
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn start_pairing(router: &axum::Router) -> Value {
    let (status, body) = request(
        router,
        Method::POST,
        "/api/connect/pair",
        Some(json!({"device_name":"Pairing test"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

async fn create_pairing_agent(engine: &OrchestratorEngine, tmp: &tempfile::TempDir) -> String {
    engine
        .create_agent(CreateAgentRequest {
            name: "Pairing owner".into(),
            role_title: "Owner".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: tmp.path().join("repo").to_string_lossy().to_string(),
            standing_instructions: "".into(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "claude-code".into(),
            primary_provider_instance_id: None,
            primary_model: "claude-code-mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: DelegationPolicy::default(),
            access_policy: AccessPolicy::AutonomousPr,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8_000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap()
        .id
}

async fn create_pairing_attention(
    engine: &OrchestratorEngine,
    agent_id: &str,
    session_id: &str,
    device_id: &str,
) -> AttentionItem {
    engine
        .db()
        .create_attention_item_with_context(
            agent_id,
            None,
            None,
            AttentionKind::DevicePairing,
            "Approve pairing?",
            "Pixel test phone wants access",
            &["Approve pairing".into(), "Reject pairing".into()],
            Some(json!({
                "type":"device_pairing",
                "pairing_session_id":session_id,
                "device_id":device_id,
                "device_label":"Pixel test phone",
                "platform":"android",
                "requested_scopes":["read-only"]
            })),
        )
        .await
        .unwrap()
}

async fn cancel_once(router: &axum::Router, session_id: &str) -> Value {
    let (status, body) = request(
        router,
        Method::POST,
        &format!("/api/connect/pairing/{session_id}/cancel"),
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn outcome_once(router: &axum::Router, session_id: &str) -> Value {
    let (status, body) = request(
        router,
        Method::GET,
        &format!("/api/connect/pairing/{session_id}/outcome"),
        None,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn remote_enrollment_inputs(
    session_id: &str,
    device_id: &str,
) -> (NewConnectDevice, opensui_connect::repo::NewConnectSession) {
    let keys = IdentityKeypair::generate();
    (
        NewConnectDevice {
            environment_id: "env-test".into(),
            label: "Concurrent phone".into(),
            platform: "android".into(),
            app_version: Some("0.1-test".into()),
            noise_public_key: keys.noise_public_key_b64(),
            signing_public_key: keys.signing_public_key_b64(),
            key_fingerprint: keys.noise_fingerprint(true),
            signing_key_fingerprint: keys.signing_fingerprint(),
            scopes: vec!["read-only".into()],
            paired_via: "remote-noise-xxpsk3".into(),
            pairing_session_id: Some(session_id.into()),
            expires_at: None,
        },
        opensui_connect::repo::NewConnectSession {
            device_id: device_id.into(),
            environment_id: "env-test".into(),
            noise_session_id: format!("noise_{}", uuid::Uuid::new_v4().simple()),
            transcript_hash: "aa".repeat(32),
            route_kind: "relay-ws".into(),
            remote_addr_hash: None,
            protocol_version: 1,
            expires_at: None,
        },
    )
}

fn local_tofu_body(offer: &Value, engine: &OrchestratorEngine) -> Value {
    let keys = IdentityKeypair::generate();
    json!({
        "session_id": offer["session_id"],
        "short_code": offer["short_code"],
        "mode": "local_tofu",
        "local_tofu": {
            "environment_id": engine.environment_id(),
            "device": {
                "device_id": format!("dev_{}", uuid::Uuid::new_v4().simple()),
                "label": "Pixel test phone",
                "platform": "Android",
                "app_version": "0.1-test",
                "noise_public_key": keys.noise_public_key_b64(),
                "signing_public_key": keys.signing_public_key_b64(),
            },
            "requested_scopes": ["read-only"]
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_before_scan_fails_closed_and_outcome_is_cancelled() {
    let (_tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap();

    let (status, cancel) = request(
        &router,
        Method::POST,
        &format!("/api/connect/pairing/{session_id}/cancel"),
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancel}");
    assert_eq!(cancel["cancelled"], true);
    assert_eq!(cancel["status"], "cancelled");
    assert!(cancel["cancelled_at"].as_str().is_some());

    let row = sqlx::query(
        "SELECT cancelled_at, remaining_uses FROM connect_pairing_sessions WHERE id = ?",
    )
    .bind(session_id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert!(row.get::<Option<String>, _>("cancelled_at").is_some());
    assert_eq!(row.get::<i64, _>("remaining_uses"), 0);

    let (status, outcome) = request(
        &router,
        Method::GET,
        &format!("/api/connect/pairing/{session_id}/outcome"),
        None,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(outcome["status"], "cancelled");
    assert_eq!(outcome["cause"], "cancelled");
    assert!(outcome["resolved_at"].as_str().is_some());

    // A later local enrollment attempt using the still-known one-time code fails closed.
    let complete = local_tofu_body(&offer, &engine);
    let (status, body) = request(
        &router,
        Method::POST,
        "/api/connect/pair/complete",
        Some(complete),
        true,
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "cancelled enrollment unexpectedly succeeded: {body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_is_idempotent_unknown_is_404_and_auth_is_required() {
    let (_tmp, _engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap();
    let path = format!("/api/connect/pairing/{session_id}/cancel");

    let (status, _) = request(&router, Method::POST, &path, Some(json!({})), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, first) = request(&router, Method::POST, &path, Some(json!({})), true).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["already_cancelled"], false);
    let (status, second) = request(&router, Method::POST, &path, Some(json!({})), true).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["cancelled"], true);
    assert_eq!(second["already_cancelled"], true);
    assert_eq!(second["cancelled_at"], first["cancelled_at"]);

    let (status, unknown) = request(
        &router,
        Method::POST,
        "/api/connect/pairing/sess_missing/cancel",
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_after_expiry_reports_expired_instead_of_rewriting_history() {
    let (_tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap();
    sqlx::query("UPDATE connect_pairing_sessions SET expires_at = ? WHERE id = ?")
        .bind((chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339())
        .bind(session_id)
        .execute(engine.db().pool())
        .await
        .unwrap();
    let (status, cancel) = request(
        &router,
        Method::POST,
        &format!("/api/connect/pairing/{session_id}/cancel"),
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancel}");
    assert_eq!(cancel["status"], "expired");
    assert_eq!(cancel["cancelled"], false);
    let (_, outcome) = request(
        &router,
        Method::GET,
        &format!("/api/connect/pairing/{session_id}/outcome"),
        None,
        true,
    )
    .await;
    assert_eq!(outcome["status"], "expired");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_while_awaiting_approval_resolves_item_and_blocks_late_approval() {
    let (tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap().to_string();
    let repo_path = tmp.path().join("repo").to_string_lossy().to_string();
    let agent_req = CreateAgentRequest {
        name: "Pairing owner".into(),
        role_title: "Owner".into(),
        execution_role: ExecutionRole::Orchestrator,
        workspace_path: repo_path,
        standing_instructions: "".into(),
        droplet_config: SuiDropletConfig::default(),
        primary_provider: "claude-code".into(),
        primary_provider_instance_id: None,
        primary_model: "claude-code-mock-model".into(),
        reasoning_effort: "high".into(),
        backup_models: vec![],
        delegation_policy: DelegationPolicy::default(),
        access_policy: AccessPolicy::AutonomousPr,
        busy_message_mode: BusyMessageMode::Queue,
        handoff_token_cap: 8_000,
        auto_compact_threshold_pct: 75,
        target_environment_id: None,
    };
    let (status, agent) = request(
        &router,
        Method::POST,
        "/api/agents",
        Some(serde_json::to_value(agent_req).unwrap()),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap();

    let item = engine
        .db()
        .create_attention_item_with_context(
            agent_id,
            None,
            None,
            AttentionKind::DevicePairing,
            "Approve pairing?",
            "Pixel test phone wants access",
            &["Approve pairing".into(), "Reject pairing".into()],
            Some(json!({
                "type":"device_pairing",
                "pairing_session_id":session_id,
                "device_id":"dev_phone",
                "device_label":"Pixel test phone",
                "platform":"android",
                "requested_scopes":["read-only"]
            })),
        )
        .await
        .unwrap();
    let mut events = engine.subscribe_ws();
    let (status, cancel) = request(
        &router,
        Method::POST,
        &format!("/api/connect/pairing/{session_id}/cancel"),
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancel}");
    assert_eq!(
        cancel["resolved_attention_ids"].as_array().unwrap().len(),
        1
    );

    let resolved = engine.db().get_attention_item(&item.id).await.unwrap();
    assert!(resolved.resolved_at.is_some());
    let payload = resolved.resolution_payload.unwrap();
    assert_eq!(payload["cancelled"], true);
    assert_eq!(payload["cause"], "cancelled");
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(event, WsServerEvent::AttentionResolved { .. }));

    let (status, late) = request(
        &router,
        Method::POST,
        &format!("/api/attention/{}/resolve", item.id),
        Some(json!({"choice":"Approve pairing"})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{late}");

    let (_, outcome) = request(
        &router,
        Method::GET,
        &format!("/api/connect/pairing/{session_id}/outcome"),
        None,
        true,
    )
    .await;
    assert_eq!(outcome["status"], "cancelled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_after_committed_local_enrollment_is_honest_and_provenance_is_atomic() {
    let (_tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap().to_string();
    let complete = local_tofu_body(&offer, &engine);
    let (status, enrolled) = request(
        &router,
        Method::POST,
        "/api/connect/pair/complete",
        Some(complete),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{enrolled}");
    let device_id = enrolled["device_id"].as_str().unwrap().to_string();
    assert_eq!(enrolled["device"]["paired_via"], "local-tofu");
    assert_eq!(enrolled["device"]["pairing_session_id"], session_id);
    assert!(enrolled["device"]["enrolled_at"].as_str().is_some());

    let (status, cancel) = request(
        &router,
        Method::POST,
        &format!("/api/connect/pairing/{session_id}/cancel"),
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancel}");
    assert_eq!(cancel["cancelled"], false);
    assert_eq!(cancel["status"], "enrolled");
    assert_eq!(cancel["enrollment_committed"], true);
    assert_eq!(cancel["device_id"], device_id);
    assert!(cancel["message"]
        .as_str()
        .unwrap()
        .contains("revoke the device"));

    let (status, devices) = request(&router, Method::GET, "/api/connect/devices", None, true).await;
    assert_eq!(status, StatusCode::OK);
    let device = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device_id"] == device_id)
        .unwrap();
    assert_eq!(device["paired_via"], "local-tofu");
    assert_eq!(device["pairing_session_id"], session_id);
    assert!(device["enrolled_at"].as_str().is_some());

    let (_, outcome) = request(
        &router,
        Method::GET,
        &format!("/api/connect/pairing/{session_id}/outcome"),
        None,
        true,
    )
    .await;
    assert_eq!(outcome["status"], "enrolled");
    assert_eq!(outcome["device_id"], device_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_device_rows_expose_null_provenance_as_unknown_data() {
    let (_tmp, engine, router) = fixture().await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO connect_devices (
           id, environment_id, label, platform, noise_public_key, signing_public_key,
           key_fingerprint, signing_key_fingerprint, scopes_json, trust_state, paired_via,
           expires_at, created_at, updated_at
         ) VALUES ('dev_legacy','env-legacy','Legacy phone','android','noise','sign','fp','sig','[]','trusted','qr',NULL,?,?)"
    )
    .bind(&now)
    .bind(&now)
    .execute(engine.db().pool())
    .await
    .unwrap();
    let (status, devices) = request(&router, Method::GET, "/api/connect/devices", None, true).await;
    assert_eq!(status, StatusCode::OK);
    let legacy = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device_id"] == "dev_legacy")
        .unwrap();
    assert_eq!(legacy["paired_via"], "qr");
    assert!(legacy["enrolled_at"].is_null());
    assert!(legacy["pairing_session_id"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_session_cancel_resolves_open_attention_rows_and_emits_events() {
    let (tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap().to_string();
    let agent_id = create_pairing_agent(&engine, &tmp).await;
    let item = create_pairing_attention(&engine, &agent_id, &session_id, "dev_expired_open").await;
    sqlx::query("UPDATE connect_pairing_sessions SET expires_at = ? WHERE id = ?")
        .bind((chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339())
        .bind(&session_id)
        .execute(engine.db().pool())
        .await
        .unwrap();
    let mut events = engine.subscribe_ws();

    let cancel = cancel_once(&router, &session_id).await;
    assert_eq!(cancel["status"], "expired");
    assert_eq!(cancel["cancelled"], false);
    assert_eq!(cancel["preexisting_terminal"], true);
    assert!(cancel["resolved_attention_ids"]
        .as_array()
        .unwrap()
        .contains(&json!(item.id)));

    let row = engine.db().get_attention_item(&item.id).await.unwrap();
    assert!(row.resolved_at.is_some());
    let payload = row.resolution_payload.unwrap();
    assert_eq!(payload["expired"], true);
    assert_eq!(payload["cause"], "expired");
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(event, WsServerEvent::AttentionResolved { attention_id, .. } if attention_id == item.id)
    );
    assert_eq!(
        outcome_once(&router, &session_id).await["status"],
        "expired"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_expiry_rejection_and_failure_keep_precedence_over_cancel() {
    for (name, payload, expected) in [
        (
            "expired",
            json!({"expired":true,"approved":false}),
            "expired",
        ),
        ("rejected", json!({"choice":"Reject pairing"}), "rejected"),
        (
            "failed",
            json!({"choice":"Approve pairing","approved":true,"enrolled":false,"reason":"pairing could not be completed","cause":"enrollment_failed"}),
            "failed",
        ),
    ] {
        let (tmp, engine, router) = fixture().await;
        let offer = start_pairing(&router).await;
        let session_id = offer["session_id"].as_str().unwrap().to_string();
        let agent_id = create_pairing_agent(&engine, &tmp).await;
        let item =
            create_pairing_attention(&engine, &agent_id, &session_id, &format!("dev_{name}")).await;
        engine
            .db()
            .resolve_device_pairing_attention_item(&item.id, payload)
            .await
            .unwrap();

        let cancel = cancel_once(&router, &session_id).await;
        assert_eq!(cancel["status"], expected, "{name}: {cancel}");
        assert_eq!(cancel["cancelled"], false);
        assert_eq!(cancel["preexisting_terminal"], true);
        let session_row =
            sqlx::query("SELECT cancelled_at FROM connect_pairing_sessions WHERE id=?")
                .bind(&session_id)
                .fetch_one(engine.db().pool())
                .await
                .unwrap();
        assert!(
            session_row
                .get::<Option<String>, _>("cancelled_at")
                .is_none(),
            "{name} cancel rewrote terminal history"
        );
        assert_eq!(
            outcome_once(&router, &session_id).await["status"],
            expected,
            "{name}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_double_cancel_is_serialized_and_idempotent() {
    let (_tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap().to_string();
    let repo_a = ConnectRepository::new(engine.db().clone());
    let repo_b = ConnectRepository::new(engine.db().clone());
    let (first, second) = tokio::join!(
        repo_a.cancel_pairing_session(&session_id),
        repo_b.cancel_pairing_session(&session_id),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    let mut statuses = [first.status, second.status];
    statuses.sort_by_key(|status| status.as_str());
    assert!(statuses.contains(&ConnectPairingCancellationStatus::Cancelled));
    assert!(statuses.contains(&ConnectPairingCancellationStatus::AlreadyCancelled));
    assert_eq!(first.cancelled_at, second.cancelled_at);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_transaction_in_flight_vs_cancel_never_leaves_bare_approval() {
    let (tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap().to_string();
    let agent_id = create_pairing_agent(&engine, &tmp).await;
    let item = create_pairing_attention(&engine, &agent_id, &session_id, "dev_approval_race").await;
    let repo = ConnectRepository::new(engine.db().clone());
    let db = engine.db().clone();
    let attention_id = item.id.clone();
    let (approval, cancel) = tokio::join!(
        db.resolve_device_pairing_attention_item(
            &attention_id,
            json!({"choice":"Approve pairing"})
        ),
        repo.cancel_pairing_session(&session_id),
    );
    // Either the approval transaction briefly wins and cancellation terminally rewrites it, or
    // cancellation wins first and the late approval conflicts. Both orderings are acceptable;
    // neither may leave a bare approval that a later enrollment can claim.
    let _ = approval;
    let cancel = cancel.unwrap();
    assert_eq!(cancel.status, ConnectPairingCancellationStatus::Cancelled);
    let row = engine.db().get_attention_item(&item.id).await.unwrap();
    let payload = row.resolution_payload.unwrap();
    assert_eq!(payload["cause"], "cancelled");
    assert!(payload.get("enrolled").is_none() || payload["enrolled"] == false);
    assert_eq!(
        outcome_once(&router, &session_id).await["status"],
        "cancelled"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_vs_remote_enrollment_commit_is_transactionally_exclusive() {
    let (tmp, engine, router) = fixture().await;
    let offer = start_pairing(&router).await;
    let session_id = offer["session_id"].as_str().unwrap().to_string();
    let agent_id = create_pairing_agent(&engine, &tmp).await;
    let item = create_pairing_attention(&engine, &agent_id, &session_id, "dev_enroll_race").await;
    engine
        .db()
        .resolve_device_pairing_attention_item(&item.id, json!({"choice":"Approve pairing"}))
        .await
        .unwrap();
    let device_id = "dev_enroll_race";
    let (device_req, session_req) = remote_enrollment_inputs(&session_id, device_id);
    let cancel_repo = ConnectRepository::new(engine.db().clone());
    let enroll_repo = ConnectRepository::new(engine.db().clone());
    let attention_id = item.id.clone();
    let (cancel, enrollment) = tokio::join!(
        cancel_repo.cancel_pairing_session(&session_id),
        enroll_repo.persist_trusted_device_enrollment_with_outcome(
            device_id,
            device_req,
            session_req,
            Some(&attention_id),
        ),
    );
    let cancel = cancel.unwrap();
    match enrollment {
        Ok(persisted) => {
            assert_eq!(persisted.device.id, device_id);
            assert_eq!(
                cancel.status,
                ConnectPairingCancellationStatus::EnrollmentCommitted
            );
            assert!(cancel.enrollment_committed);
            assert_eq!(
                outcome_once(&router, &session_id).await["status"],
                "enrolled"
            );
        }
        Err(_) => {
            assert_eq!(cancel.status, ConnectPairingCancellationStatus::Cancelled);
            let device_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM connect_devices WHERE id=?")
                    .bind(device_id)
                    .fetch_one(engine.db().pool())
                    .await
                    .unwrap();
            assert_eq!(device_count, 0);
            let row = engine.db().get_attention_item(&item.id).await.unwrap();
            assert_eq!(row.resolution_payload.unwrap()["cause"], "cancelled");
            assert_eq!(
                outcome_once(&router, &session_id).await["status"],
                "cancelled"
            );
        }
    }
}
