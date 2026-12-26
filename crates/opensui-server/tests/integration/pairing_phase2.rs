use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_connect::{
    ConnectRepository, DeviceIdentityV1, DevicePairingAckV1, DevicePlatform, IdentityKeypair,
};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

async fn setup_test_router(
    db_path: &std::path::Path,
) -> (Arc<OrchestratorEngine>, axum::Router, String) {
    let db = Database::connect_file(db_path).await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        db_path.parent().unwrap().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let token = engine.daemon_token().to_string();
    let router = opensui_server::build_router(Arc::clone(&engine));
    (engine, router, token)
}

async fn json_req(
    router: &axum::Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4310")
        .header("authorization", format!("Bearer {token}"));
    let bytes = if let Some(val) = body {
        builder = builder.header("content-type", "application/json");
        serde_json::to_vec(&val).unwrap()
    } else {
        Vec::new()
    };
    let response = router
        .clone()
        .oneshot(builder.body(Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed: Value = serde_json::from_slice(&raw)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).to_string()));
    (status, parsed)
}

#[tokio::test]
async fn phase2_http_lifecycle_ack_reconnect_stale_cancel_and_restart_recovery() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("opensui-phase2.db");
    let (engine, router, token) = setup_test_router(&db_path).await;

    // 1. Start pairing session at generation 1.
    let (status, started) = json_req(
        &router,
        "POST",
        "/api/connect/pair",
        &token,
        Some(json!({"device_name": "Pixel 9"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = started["session_id"].as_str().unwrap().to_string();
    let short_code = started["short_code"].as_str().unwrap().to_string();
    assert_eq!(started["session_generation"], 1);

    // 2. Complete local-TOFU enrollment -> durable `enrollment_committed` floor (not yet acked/ready).
    let phone_identity = IdentityKeypair::generate();
    let device_identity = DeviceIdentityV1 {
        device_id: "dev_phase2_http".into(),
        label: "Pixel 9".into(),
        platform: DevicePlatform::Android,
        app_version: "2.0.0".into(),
        noise_public_key: phone_identity.noise_public_key_b64(),
        signing_public_key: phone_identity.signing_public_key_b64(),
    };
    let (status, completed) = json_req(
        &router,
        "POST",
        "/api/connect/pair/complete",
        &token,
        Some(json!({
            "session_id": session_id,
            "short_code": short_code,
            "mode": "local_tofu",
            "local_tofu": {
                "device": device_identity,
                "requested_scopes": ["read-only"],
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete body: {completed}");
    assert_eq!(completed["post_commit_stage"], "enrollment_committed");
    assert_eq!(completed["enrollment_committed"], true);
    assert_eq!(completed["device_acknowledged"], false);
    assert_eq!(completed["ready"], false);

    // Outcome polling reports `enrollment_committed` without leaking short codes or keys.
    let (status, outcome1) = json_req(
        &router,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(outcome1["status"], "enrolled");
    assert_eq!(outcome1["post_commit_stage"], "enrollment_committed");
    assert_eq!(outcome1["enrollment_committed"], true);
    assert_eq!(outcome1["device_acknowledged"], false);
    assert_eq!(outcome1["ready"], false);
    let raw1 = outcome1.to_string();
    assert!(!raw1.contains(&short_code));
    assert!(!raw1.contains(started["qr_uri"].as_str().unwrap()));

    // Late cancel (same or older generation) preserves `enrollment_committed` floor.
    let (status, cancel_res) = json_req(
        &router,
        "POST",
        &format!("/api/connect/pairing/{session_id}/cancel?session_generation=1"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cancel_res["enrollment_committed"], true);
    assert_eq!(cancel_res["post_commit_stage"], "enrollment_committed");

    // 3. Forged/wrong-signer/wrong-session /ack MUST fail closed and never advance stage.
    let imposter = IdentityKeypair::generate();
    let forged_ack = DevicePairingAckV1::sign(&imposter, "dev_phase2_http", &session_id, 1, "");
    let (status, _) = json_req(
        &router,
        "POST",
        &format!("/api/connect/pairing/{session_id}/ack"),
        &token,
        Some(serde_json::to_value(&forged_ack).unwrap()),
    )
    .await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::BAD_REQUEST,
        "forged ack must fail closed, got {status}"
    );
    let (_, still_committed) = json_req(
        &router,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token,
        None,
    )
    .await;
    assert_eq!(still_committed["post_commit_stage"], "enrollment_committed");
    assert_eq!(still_committed["device_acknowledged"], false);

    // 4. Valid signed ack promotes `enrollment_committed` -> `device_acknowledged`.
    let valid_ack =
        DevicePairingAckV1::sign(&phone_identity, "dev_phase2_http", &session_id, 1, "");
    let (status, acked) = json_req(
        &router,
        "POST",
        &format!("/api/connect/pairing/{session_id}/ack"),
        &token,
        Some(serde_json::to_value(&valid_ack).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ack failed: {acked}");
    assert_eq!(acked["post_commit_stage"], "device_acknowledged");
    assert_eq!(acked["device_acknowledged"], true);
    assert_eq!(acked["ready"], false);

    // Replay is idempotent.
    let (status, replayed) = json_req(
        &router,
        "POST",
        &format!("/api/connect/pairing/{session_id}/ack"),
        &token,
        Some(serde_json::to_value(&valid_ack).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replayed["idempotent_replay"], true);
    assert_eq!(replayed["post_commit_stage"], "device_acknowledged");

    // 5. Simulate daemon restart on the same SQLite DB: floor survives restart, and first
    // authenticated reconnect promotes `device_acknowledged` -> `ready`.
    engine
        .shutdown_background_workers(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    drop(router);
    drop(engine);

    let (engine2, router2, token2) = setup_test_router(&db_path).await;
    let (_, after_restart) = json_req(
        &router2,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token2,
        None,
    )
    .await;
    assert_eq!(after_restart["post_commit_stage"], "device_acknowledged");
    assert_eq!(after_restart["device_acknowledged"], true);
    assert_eq!(after_restart["ready"], false);

    let repo2 = ConnectRepository::new(engine2.db().clone());
    repo2
        .mark_pairing_ready_for_reconnect("dev_phase2_http", "csess_first_reconnect", Some(1))
        .await
        .unwrap()
        .unwrap();

    let (_, final_outcome) = json_req(
        &router2,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token2,
        None,
    )
    .await;
    assert_eq!(final_outcome["status"], "enrolled");
    assert_eq!(final_outcome["post_commit_stage"], "ready");
    assert_eq!(final_outcome["device_acknowledged"], true);
    assert_eq!(final_outcome["ready"], true);

    let (status, devices) = json_req(&router2, "GET", "/api/connect/devices", &token2, None).await;
    assert_eq!(status, StatusCode::OK);
    let dev = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device_id"] == "dev_phase2_http")
        .unwrap();
    assert_eq!(dev["pairing_generation"], 1);
    assert_eq!(dev["pairing_stage"], "ready");
    assert!(dev["acknowledged_at"].is_string());
    assert!(dev["ready_at"].is_string());

    engine2
        .shutdown_background_workers(std::time::Duration::from_secs(1))
        .await
        .unwrap();
}

#[tokio::test]
async fn phase2_stale_generation_cancel_cannot_invalidate_retried_session_over_http() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("opensui-phase2-gen.db");
    let (engine, router, token) = setup_test_router(&db_path).await;

    let (status, started) = json_req(
        &router,
        "POST",
        "/api/connect/pair",
        &token,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = started["session_id"].as_str().unwrap().to_string();

    // Advance session epoch from generation 1 to generation 2 through the per-session actor.
    let gen2 = engine
        .advance_connect_pairing_generation(&session_id, Some(1), Some("retry-2"))
        .await
        .unwrap();
    assert_eq!(gen2, 2);

    // Delayed generation-1 HTTP cancel is rejected as a deterministic stale-generation no-op.
    let (status, stale_cancel) = json_req(
        &router,
        "POST",
        &format!("/api/connect/pairing/{session_id}/cancel?session_generation=1"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stale_cancel["stale_generation"], true);
    assert_eq!(stale_cancel["session_generation"], 2);
    assert_eq!(stale_cancel["cancelled"], false);

    // Outcome remains pending (not cancelled!).
    let (_, outcome) = json_req(
        &router,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token,
        None,
    )
    .await;
    assert_eq!(outcome["status"], "pending");
    assert_eq!(outcome["session_generation"], 2);

    // Current generation-2 cancel succeeds cleanly.
    let (status, valid_cancel) = json_req(
        &router,
        "POST",
        &format!("/api/connect/pairing/{session_id}/cancel?session_generation=2"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(valid_cancel["stale_generation"], false);
    assert_eq!(valid_cancel["cancelled"], true);
    assert_eq!(valid_cancel["status"], "cancelled");

    engine
        .shutdown_background_workers(std::time::Duration::from_secs(1))
        .await
        .unwrap();
}

#[tokio::test]
async fn phase2_gen1_attention_expiry_cannot_invalidate_gen2_and_enrollment_succeeds() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("opensui-phase2-gen1-expiry.db");
    let (engine, router, token) = setup_test_router(&db_path).await;

    let agent = engine
        .db()
        .create_agent(opensui_protocol::CreateAgentRequest {
            name: "Phase2 Gen Expiry Agent".into(),
            role_title: "Orchestrator".into(),
            execution_role: opensui_protocol::ExecutionRole::Orchestrator,
            workspace_path: tmp.path().to_string_lossy().into_owned(),
            standing_instructions: String::new(),
            droplet_config: opensui_protocol::SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "medium".into(),
            backup_models: vec![],
            delegation_policy: opensui_protocol::DelegationPolicy::default(),
            access_policy: opensui_protocol::AccessPolicy::AskFirst,
            busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
            handoff_token_cap: 8_000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // 1. Start pairing at generation 1 and create an open gen-1 attention row.
    let (status, started) = json_req(
        &router,
        "POST",
        "/api/connect/pair",
        &token,
        Some(json!({"device_name": "Retry Phone"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = started["session_id"].as_str().unwrap().to_string();
    let short_code = started["short_code"].as_str().unwrap().to_string();
    assert_eq!(started["session_generation"], 1);

    let gen1_item = engine
        .db()
        .create_device_pairing_attention_if_session_live(
            &agent.id,
            None,
            None,
            "Approve remote device pairing",
            "Gen 1 scan approval",
            &["Approve pairing".into(), "Reject pairing".into()],
            json!({
                "type": "device_pairing",
                "pairing_session_id": session_id,
                "session_generation": 1,
                "device_id": "dev_gen1",
                "device_label": "Retry Phone",
                "platform": "ios",
                "requested_scopes": ["read-only"],
                "sas": "SAS-1",
                "expires_at": (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339(),
            }),
        )
        .await
        .unwrap()
        .expect("gen1 attention item created");

    // 2. Advance generation via the engine/actor production path -> gen-1 attention is superseded.
    let gen2 = engine
        .advance_connect_pairing_generation(&session_id, Some(1), Some("retry-2"))
        .await
        .unwrap();
    assert_eq!(gen2, 2);
    assert!(
        engine
            .db()
            .get_attention_item(&gen1_item.id)
            .await
            .unwrap()
            .resolved_at
            .is_some(),
        "advancing generation must atomically supersede open gen-1 pairing attention"
    );

    // 3. Simulate a delayed gen-1 attention expiry hitting `/api/attention/{id}/resolve`
    // (waiter-gone path calls `expire_pairing_attention`).
    let stale_gen1_item = engine
        .db()
        .create_attention_item_with_context(
            &agent.id,
            None,
            None,
            opensui_protocol::AttentionKind::DevicePairing,
            "Approve remote device pairing",
            "Late gen 1 approval",
            &["Approve pairing".into(), "Reject pairing".into()],
            Some(json!({
                "type": "device_pairing",
                "pairing_session_id": session_id,
                "session_generation": 1,
                "device_id": "dev_gen1_late",
                "device_label": "Retry Phone",
                "platform": "ios",
                "requested_scopes": ["read-only"],
                "sas": "SAS-1L",
                "expires_at": (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339(),
            })),
        )
        .await
        .unwrap();

    let (resolve_status, _) = json_req(
        &router,
        "POST",
        &format!("/api/attention/{}/resolve", stale_gen1_item.id),
        &token,
        Some(json!({"choice": "Approve pairing"})),
    )
    .await;
    assert_eq!(resolve_status, StatusCode::CONFLICT);
    let settled_gen1 = engine
        .db()
        .get_attention_item(&stale_gen1_item.id)
        .await
        .unwrap();
    assert!(settled_gen1.resolved_at.is_some());
    assert_eq!(settled_gen1.resolution_payload.unwrap()["superseded"], true);

    // 4. Generation 2 remains pending and usable in BOTH memory and SQLite, and completes cleanly.
    assert!(engine.pairing_session_is_usable_for_approval(&session_id));
    let (status, mid_outcome) = json_req(
        &router,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mid_outcome["status"], "pending");
    assert_eq!(mid_outcome["session_generation"], 2);

    let phone_identity = IdentityKeypair::generate();
    let device_identity = DeviceIdentityV1 {
        device_id: "dev_gen2_success".into(),
        label: "Retry Phone Gen 2".into(),
        platform: DevicePlatform::Ios,
        app_version: "2.0.0".into(),
        noise_public_key: phone_identity.noise_public_key_b64(),
        signing_public_key: phone_identity.signing_public_key_b64(),
    };
    let (status, completed) = json_req(
        &router,
        "POST",
        "/api/connect/pair/complete",
        &token,
        Some(json!({
            "session_id": session_id,
            "short_code": short_code,
            "mode": "local_tofu",
            "local_tofu": {
                "device": device_identity,
                "requested_scopes": ["read-only"],
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete body: {completed}");
    assert_eq!(completed["session_generation"], 2);
    assert_eq!(completed["post_commit_stage"], "enrollment_committed");

    let (status, final_outcome) = json_req(
        &router,
        "GET",
        &format!("/api/connect/pairing/{session_id}/outcome"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(final_outcome["status"], "enrolled");
    assert_eq!(final_outcome["session_generation"], 2);

    engine
        .shutdown_background_workers(std::time::Duration::from_secs(1))
        .await
        .unwrap();
}
