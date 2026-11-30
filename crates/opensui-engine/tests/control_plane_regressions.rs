use std::sync::Arc;

use opensui_acp::{MockProviderAdapter, ProviderRegistry};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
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

fn empty_verify_ir(id: &str) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "verify": {
                "id": "verify",
                "kind": {
                    "type": "closed_loop_verify",
                    "config": { "commands": [], "max_rounds": 3 }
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
            json!({"outer": [{"sessionKey": "plain-input-value-003"}]}),
            "plain-input-value-003",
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
async fn empty_verify_commands_do_not_count_as_passed_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("empty-verify", "Empty Verify", "# Empty Verify\n")
        .await
        .unwrap();

    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({ "ir": empty_verify_ir(&playbook.id) }),
        )
        .await
        .unwrap();

    let evidence = &run["outputs"]["verify"]["evidence"]["value"];
    assert_eq!(evidence["passed"], false);
    assert!(evidence["summary"]
        .as_str()
        .unwrap()
        .contains("no verification commands were configured"));
}
