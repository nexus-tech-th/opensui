use std::sync::Arc;

use opensui_acp::{MockProviderAdapter, ProviderRegistry};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_missions::{PlaybookIr, PlaybookNodeKind, PlaybookNodeStatus, PlaybookRun};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};

async fn engine_fixture(tmp: &tempfile::TempDir) -> (Arc<OrchestratorEngine>, Database) {
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    (engine, db)
}

fn delegated_ir(id: &str) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "work": {
                "id": "work",
                "kind": { "type": "delegated_agents", "config": {} }
            }
        },
        "edges": []
    })
}

fn verify_ir(id: &str, commands: Value) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "verify": {
                "id": "verify",
                "kind": {
                    "type": "closed_loop_verify",
                    "config": { "commands": commands, "max_rounds": 3 }
                },
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": []
    })
}

#[tokio::test]
async fn playbook_upsert_returns_persisted_id_and_run_accepts_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _db) = engine_fixture(&tmp).await;

    let first = engine
        .create_playbook("repeatable", "First", "# Repeatable\n")
        .await
        .unwrap();
    let second = engine
        .create_playbook("repeatable", "Second", "# Repeatable v2\n")
        .await
        .unwrap();

    assert_eq!(first.id, second.id);
    let run = engine
        .run_playbook(&second.id, &json!({ "ir": delegated_ir(&second.id) }))
        .await
        .unwrap();
    assert_eq!(run["status"], "COMPLETED");
}

#[tokio::test]
async fn playbook_run_rejects_raw_secret_inputs_without_echoing_values() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("secret-inputs", "Secret Inputs", "# Secret Inputs\n")
        .await
        .unwrap();

    let cases = [
        (
            json!({"nested": {"deploy": {"clientSecret": "plain-input-value-001"}}}),
            "plain-input-value-001",
        ),
        (
            json!({"deploy_api_key": "plain-input-value-002"}),
            "plain-input-value-002",
        ),
        (
            json!({"deploy/token": "synthetic-lowercase-credential"}),
            "synthetic-lowercase-credential",
        ),
        (
            json!({"outer": [{"sessionKey": "plain-input-value-003"}]}),
            "plain-input-value-003",
        ),
        (
            json!({"note": "Bearer authentication"}),
            "Bearer authentication",
        ),
        (
            json!({"ordinary": "Basic configuration"}),
            "Basic configuration",
        ),
        (
            json!({"pem": "-----BEGIN RSA PRIVATE KEY-----\nMIIBOcacarated\n-----END RSA PRIVATE KEY-----"}),
            "MIIBOcacarated",
        ),
        (
            json!({"note": "\x78oxb-123456789012-123456789012-abcdefghijklmn"}),
            "\x78oxb-123456789012-123456789012-abcdefghijklmn",
        ),
    ];

    for (inputs, raw) in cases {
        let err = engine
            .run_playbook(
                &playbook.id,
                &json!({ "ir": delegated_ir(&playbook.id), "inputs": inputs }),
            )
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("vault secret references"),
            "unexpected error: {message}"
        );
        assert!(
            !message.contains(raw),
            "error echoed raw input material: {message}"
        );
    }

    let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(run_count, 0);
}

#[tokio::test]
async fn playbook_run_accepts_vault_secret_references() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("vault-inputs", "Vault Inputs", "# Vault Inputs\n")
        .await
        .unwrap();

    for reference in ["opensui-secret://sec_deploy_1", "sec_ssh_key_01"] {
        let run = engine
            .run_playbook(
                &playbook.id,
                &json!({
                    "ir": delegated_ir(&playbook.id),
                    "inputs": { "deploy_token": reference, "branch": "main" }
                }),
            )
            .await
            .unwrap();
        assert_eq!(run["status"], "COMPLETED");
    }

    let benign = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": delegated_ir(&playbook.id),
                "inputs": {
                    "token_budget": 5000,
                    "max_tokens": 8000,
                    "secretary_name": "Ada",
                    "password_hint": "favorite trail",
                    "note": "deployment notes"
                }
            }),
        )
        .await
        .unwrap();
    assert_eq!(benign["status"], "COMPLETED");
}

#[tokio::test]
async fn quota_limits_expose_effective_reserve_without_replacing_existing_field() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO provider_accounts (
            id, provider, environment_id, label, auth_kind, pool_strategy,
            interactive_reserve_percent, enabled, health_state, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("acct-zero-reserve")
    .bind("mock")
    .bind("local")
    .bind("Zero reserve")
    .bind("SUBSCRIPTION_OAUTH")
    .bind("LEAST_LOADED")
    .bind(0.0)
    .bind(1)
    .bind("UNKNOWN")
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();

    let limits = engine.quota_limits().await.unwrap();
    let provider = limits["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account_id"] == "acct-zero-reserve")
        .unwrap();
    assert_eq!(provider["human_reserve_pct"], 0.0);
    assert_eq!(provider["effective_human_reserve_pct"], 20.0);
}

#[tokio::test]
async fn inline_playbook_ir_rejects_secret_shapes_before_persistence() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("secret-inline-ir", "Secret Inline IR", "# Secret Inline IR\n")
        .await
        .unwrap();
    let raw = "sk-1234567890abcdef";

    let err = engine
        .run_playbook(
            &playbook.id,
            &json!({ "ir": verify_ir(&playbook.id, json!([format!("true # {raw}")])) }),
        )
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(message.contains("vault secret references"), "unexpected error: {message}");
    assert!(!message.contains(raw), "error echoed inline secret: {message}");
    let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(run_count, 0);
}

#[tokio::test]
async fn empty_verify_ir_is_invalid_and_cannot_start() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("empty-verify", "Empty Verify", "# Empty Verify\n")
        .await
        .unwrap();

    let err = engine
        .run_playbook(
            &playbook.id,
            &json!({ "ir": verify_ir(&playbook.id, json!([])) }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("verification not configured"));
    let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(run_count, 0);
}

#[tokio::test]
async fn legacy_empty_verify_run_fails_closed_and_stops() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let empty_template = format!(
        "# Legacy Empty Verify\n\n```json opensui-pir\n{}\n```\n",
        serde_json::to_string_pretty(&verify_ir("legacy-empty-verify", json!([]))).unwrap()
    );
    let playbook = engine
        .create_playbook(
            "legacy-empty-verify",
            "Legacy Empty Verify",
            &empty_template,
        )
        .await
        .unwrap();
    assert!(!playbook.is_valid);
    assert!(playbook
        .validation_error
        .as_deref()
        .unwrap_or_default()
        .contains("verification not configured"));
    let now = chrono::Utc::now();
    let valid_ir: PlaybookIr = serde_json::from_value(verify_ir(&playbook.id, json!(["true"]))).unwrap();
    let (mut legacy_run, _) = PlaybookRun::start(valid_ir, Default::default(), now).unwrap();
    if let Some(node) = legacy_run.ir.nodes.get_mut("verify") {
        if let PlaybookNodeKind::ClosedLoopVerify(config) = &mut node.kind {
            config.commands.clear();
        }
    }
    let checkpoint = legacy_run.checkpoint(now).unwrap();
    sqlx::query(
        "INSERT INTO playbook_runs (
            id, mission_id, thread_id, playbook_id, playbook_version, ir_json, inputs_json,
            status, checkpoint_json, outputs_json, error, started_at, finished_at, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?)",
    )
    .bind(&legacy_run.id)
    .bind(None::<&str>)
    .bind(None::<&str>)
    .bind(&legacy_run.ir.id)
    .bind(&legacy_run.ir.version)
    .bind(serde_json::to_string(&legacy_run.ir).unwrap())
    .bind(serde_json::to_string(&legacy_run.inputs).unwrap())
    .bind(legacy_run.status.as_str())
    .bind(serde_json::to_string(&checkpoint).unwrap())
    .bind(serde_json::to_string(&legacy_run.outputs).unwrap())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(db.pool())
    .await
    .unwrap();

    let err = engine
        .run_playbook(
            &playbook.id,
            &json!({ "run_id": legacy_run.id }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("verification not configured"));
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&legacy_run.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let error: Option<String> = sqlx::query_scalar("SELECT error FROM playbook_runs WHERE id = ?")
        .bind(&legacy_run.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "FAILED");
    assert_eq!(error.as_deref(), Some("verification not configured"));
}


#[tokio::test]
async fn interrupted_valid_verify_run_replays_ready_step_and_completes() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook(
            "interrupted-valid-verify",
            "Interrupted Valid Verify",
            "# Interrupted Valid Verify\n",
        )
        .await
        .unwrap();
    let now = chrono::Utc::now();
    let ir: PlaybookIr = serde_json::from_value(verify_ir(&playbook.id, json!(["true"]))).unwrap();
    let (interrupted_run, initial_steps) = PlaybookRun::start(ir, Default::default(), now).unwrap();
    assert_eq!(initial_steps.len(), 1);
    assert_eq!(
        interrupted_run.node_states["verify"].status,
        PlaybookNodeStatus::Ready
    );
    assert!(interrupted_run
        .emitted_step_keys
        .contains(&initial_steps[0].step_key));
    let checkpoint = interrupted_run.checkpoint(now).unwrap();
    sqlx::query(
        "INSERT INTO playbook_runs (
            id, mission_id, thread_id, playbook_id, playbook_version, ir_json, inputs_json,
            status, checkpoint_json, outputs_json, error, started_at, finished_at, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?)",
    )
    .bind(&interrupted_run.id)
    .bind(None::<&str>)
    .bind(None::<&str>)
    .bind(&interrupted_run.ir.id)
    .bind(&interrupted_run.ir.version)
    .bind(serde_json::to_string(&interrupted_run.ir).unwrap())
    .bind(serde_json::to_string(&interrupted_run.inputs).unwrap())
    .bind(interrupted_run.status.as_str())
    .bind(serde_json::to_string(&checkpoint).unwrap())
    .bind(serde_json::to_string(&interrupted_run.outputs).unwrap())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(db.pool())
    .await
    .unwrap();

    let resumed = engine
        .run_playbook(
            &playbook.id,
            &json!({ "run_id": interrupted_run.id, "repo_path": tmp.path() }),
        )
        .await
        .unwrap();
    assert_eq!(resumed["status"], "COMPLETED");
    assert_eq!(resumed["executed_nodes"], json!(["verify"]));
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&interrupted_run.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
}

#[tokio::test]
async fn malformed_inline_ir_error_is_pathed_and_does_not_echo_values() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("malformed-inline-ir", "Malformed Inline IR", "# Malformed Inline IR\n")
        .await
        .unwrap();
    let sensitive_text = "synthetic-lowercase-credential";

    let err = engine
        .run_playbook(
            &playbook.id,
            &json!({ "ir": verify_ir(&playbook.id, json!(sensitive_text)) }),
        )
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("invalid playbook IR at `ir.nodes.verify.kind`"),
        "unexpected error: {message}"
    );
    assert!(
        !message.contains(sensitive_text),
        "serde error echoed inline content: {message}"
    );
    let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(run_count, 0);
}

#[tokio::test]
async fn route_preview_uses_winning_account_reserve_when_provider_and_model_match() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let now = chrono::Utc::now().to_rfc3339();
    for (id, reserve, health) in [
        ("mock:a-first", 80.0, "UNKNOWN"),
        ("mock:z-second", 5.0, "OK"),
    ] {
        sqlx::query(
            "INSERT INTO provider_accounts (
                id, provider, environment_id, label, auth_kind, pool_strategy,
                interactive_reserve_percent, enabled, health_state, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind("mock")
        .bind("local")
        .bind(id)
        .bind("SUBSCRIPTION_OAUTH")
        .bind("LEAST_LOADED")
        .bind(reserve)
        .bind(1)
        .bind(health)
        .bind(&now)
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
    }

    for id in ["mock:a-first", "mock:z-second"] {
        engine
            .ingest_quota_snapshot(json!({
                "provider": "mock",
                "snapshot": {
                    "provider_account_id": id,
                    "checked_at": now,
                    "windows": [{
                        "id": "session",
                        "kind": "session",
                        "label": "5h session",
                        "used_percent": 10.0,
                        "window_duration_mins": 300,
                        "unit": "percent_only"
                    }],
                    "zero_spend_cap": false,
                    "evidence": "native_exact",
                    "staleness_seconds": 0
                }
            }))
            .await
            .unwrap();
    }

    let route = engine
        .route_task(&json!({"task_kind":"implementation","require_reasoning":true}))
        .await
        .unwrap();
    assert_eq!(route["provider_id"], "mock");
    assert_eq!(route["model_id"], "mock-mock-model");
    assert!(
        route["reason"].as_str().unwrap_or_default().contains("mock:z-second"),
        "the lower-reserve second account must be the actual winner: {route}"
    );
    assert_eq!(
        route["reserved_human_headroom_pct"].as_f64().unwrap(),
        5.0,
        "preview must use the winning account rather than the first provider+model match: {route}"
    );
}
