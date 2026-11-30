use std::sync::Arc;

use opensui_acp::{MockProviderAdapter, ProviderRegistry};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_missions::{PlaybookIr, PlaybookNodeKind, PlaybookNodeStatus, PlaybookRun};
use opensui_protocol::{
    AccessPolicy, AttentionKind, BusyMessageMode, CreateAgentRequest, ExecutionRole,
    SuiDropletConfig,
};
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

async fn persist_playbook_run(
    db: &Database,
    run: &PlaybookRun,
    now: chrono::DateTime<chrono::Utc>,
) {
    let checkpoint = run.checkpoint(now).unwrap();
    sqlx::query(
        "INSERT INTO playbook_runs (
            id, mission_id, thread_id, playbook_id, playbook_version, ir_json, inputs_json,
            status, checkpoint_json, outputs_json, error, started_at, finished_at, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?)",
    )
    .bind(&run.id)
    .bind(None::<&str>)
    .bind(None::<&str>)
    .bind(&run.ir.id)
    .bind(&run.ir.version)
    .bind(serde_json::to_string(&run.ir).unwrap())
    .bind(serde_json::to_string(&run.inputs).unwrap())
    .bind(run.status.as_str())
    .bind(serde_json::to_string(&checkpoint).unwrap())
    .bind(serde_json::to_string(&run.outputs).unwrap())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .bind(now.to_rfc3339())
    .execute(db.pool())
    .await
    .unwrap();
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
async fn interrupted_ready_or_running_verify_fails_without_reexecution() {
    const INTERRUPTED: &str = "interrupted before completion; it may have partially run — check its effects and start a new run";

    for initial_status in [PlaybookNodeStatus::Ready, PlaybookNodeStatus::Running] {
        let tmp = tempfile::tempdir().unwrap();
        let (engine, db) = engine_fixture(&tmp).await;
        let playbook = engine
            .create_playbook(
                "interrupted-side-effect-verify",
                "Interrupted Side-Effect Verify",
                "# Interrupted Side-Effect Verify
",
            )
            .await
            .unwrap();
        let now = chrono::Utc::now();
        let ir: PlaybookIr = serde_json::from_value(verify_ir(
            &playbook.id,
            json!(["printf x >> probe-append.txt"]),
        ))
        .unwrap();
        let (mut interrupted_run, initial_steps) =
            PlaybookRun::start(ir, Default::default(), now).unwrap();
        assert_eq!(initial_steps.len(), 1);
        assert!(interrupted_run
            .emitted_step_keys
            .contains(&initial_steps[0].step_key));
        let expected_attempts = if initial_status == PlaybookNodeStatus::Running {
            1
        } else {
            0
        };
        let state = interrupted_run.node_states.get_mut("verify").unwrap();
        state.status = initial_status;
        state.attempts = expected_attempts;
        std::fs::write(tmp.path().join("probe-append.txt"), "x").unwrap();
        persist_playbook_run(&db, &interrupted_run, now).await;

        let err = engine
            .run_playbook(
                &playbook.id,
                &json!({ "run_id": interrupted_run.id, "repo_path": tmp.path() }),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains(INTERRUPTED),
            "unexpected error: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("probe-append.txt")).unwrap(),
            "x",
            "resume must never re-execute the side-effecting command"
        );
        let row: (String, Option<String>, String) =
            sqlx::query_as("SELECT status, error, checkpoint_json FROM playbook_runs WHERE id = ?")
                .bind(&interrupted_run.id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(row.0, "FAILED");
        assert_eq!(row.1.as_deref(), Some(INTERRUPTED));
        let checkpoint: Value = serde_json::from_str(&row.2).unwrap();
        assert_eq!(checkpoint["node_states"]["verify"]["status"], "FAILED");
        assert_eq!(
            checkpoint["node_states"]["verify"]["attempts"], expected_attempts,
            "resume must not increment attempts"
        );
    }
}

#[tokio::test]
async fn parallel_uncertain_nodes_are_all_failed_before_resume_returns() {
    const INTERRUPTED: &str = "interrupted before completion; it may have partially run — check its effects and start a new run";
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook(
            "parallel-uncertain",
            "Parallel Uncertain",
            "# Parallel Uncertain\n",
        )
        .await
        .unwrap();
    let ir: PlaybookIr = serde_json::from_value(json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "alegacy": {
                "id": "alegacy",
                "kind": { "type": "closed_loop_verify", "config": { "commands": ["true"] } }
            },
            "zside": {
                "id": "zside",
                "kind": { "type": "closed_loop_verify", "config": { "commands": ["printf x >> parallel-probe.txt"] } }
            }
        },
        "edges": []
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let (mut interrupted_run, initial_steps) = PlaybookRun::start(ir, Default::default(), now).unwrap();
    assert_eq!(initial_steps.len(), 2);
    if let Some(node) = interrupted_run.ir.nodes.get_mut("alegacy") {
        if let PlaybookNodeKind::ClosedLoopVerify(config) = &mut node.kind {
            config.commands.clear();
        }
    }
    {
        let zside = interrupted_run.node_states.get_mut("zside").unwrap();
        zside.status = PlaybookNodeStatus::Running;
        zside.attempts = 1;
    }
    persist_playbook_run(&db, &interrupted_run, now).await;

    let err = engine
        .run_playbook(
            &playbook.id,
            &json!({ "run_id": interrupted_run.id, "repo_path": tmp.path() }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("verification not configured"));
    assert!(!tmp.path().join("parallel-probe.txt").exists());
    let checkpoint: Value = serde_json::from_str(
        &sqlx::query_scalar::<_, String>("SELECT checkpoint_json FROM playbook_runs WHERE id = ?")
            .bind(&interrupted_run.id)
            .fetch_one(db.pool())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(checkpoint["status"], "FAILED");
    assert_eq!(checkpoint["node_states"]["alegacy"]["status"], "FAILED");
    assert_eq!(
        checkpoint["node_states"]["alegacy"]["last_error"],
        "verification not configured"
    );
    assert_eq!(checkpoint["node_states"]["zside"]["status"], "FAILED");
    assert_eq!(checkpoint["node_states"]["zside"]["last_error"], INTERRUPTED);
    assert_eq!(checkpoint["node_states"]["zside"]["attempts"], 1);
}

#[tokio::test]
async fn waiting_human_resume_reuses_existing_attention_without_another_attempt() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook(
            "waiting-human",
            "Waiting Human",
            "# Waiting Human
",
        )
        .await
        .unwrap();
    let ir: PlaybookIr = serde_json::from_value(json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "diff_review" } }
            }
        },
        "edges": []
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let (mut waiting_run, initial_steps) = PlaybookRun::start(ir, Default::default(), now).unwrap();
    assert_eq!(initial_steps.len(), 1);
    assert_eq!(
        waiting_run.node_states["gate"].status,
        PlaybookNodeStatus::WaitingHuman
    );
    waiting_run.status = opensui_missions::PlaybookRunStatus::WaitingHuman;
    waiting_run.node_states.get_mut("gate").unwrap().attempts = 1;
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Waiting Human Test".into(),
            role_title: "Operator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: tmp.path().to_string_lossy().to_string(),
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
        })
        .await
        .unwrap();
    db.create_attention_item(
        &agent.id,
        None,
        None,
        AttentionKind::DiffApproval,
        "Playbook gate: gate",
        "existing unresolved gate",
        &["Approve".into(), "Reject".into()],
    )
    .await
    .unwrap();
    persist_playbook_run(&db, &waiting_run, now).await;
    let checkpoint_before = sqlx::query_scalar::<_, String>(
        "SELECT checkpoint_json FROM playbook_runs WHERE id = ?",
    )
    .bind(&waiting_run.id)
    .fetch_one(db.pool())
    .await
    .unwrap();

    let resumed = engine
        .run_playbook(&playbook.id, &json!({ "run_id": waiting_run.id }))
        .await
        .unwrap();
    assert_eq!(resumed["status"], "WAITING_HUMAN");
    assert_eq!(resumed["waiting_human_nodes"], json!(["gate"]));
    assert_eq!(resumed["executed_nodes"], json!([]));
    assert_eq!(
        resumed["note"],
        "WAITING_HUMAN nodes keep waiting; resume does not create another attention item or attempt. Applying a gate's resolution to the run is not implemented yet (pre-existing gap); resume returns such a run unchanged."
    );
    let attention_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        attention_count, 1,
        "resume must not duplicate the existing attention item"
    );
    let checkpoint_after = sqlx::query_scalar::<_, String>(
        "SELECT checkpoint_json FROM playbook_runs WHERE id = ?",
    )
    .bind(&waiting_run.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        checkpoint_after, checkpoint_before,
        "a pure waiting-human resume must leave the persisted run unchanged"
    );
    let checkpoint: Value = serde_json::from_str(&checkpoint_after).unwrap();
    assert_eq!(checkpoint["node_states"]["gate"]["attempts"], 1);
    assert_eq!(checkpoint["node_states"]["gate"]["status"], "WAITING_HUMAN");
}

#[tokio::test]
async fn pending_nodes_run_normally_on_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let playbook = engine
        .create_playbook(
            "pending-resume",
            "Pending Resume",
            "# Pending Resume
",
        )
        .await
        .unwrap();
    let ir: PlaybookIr = serde_json::from_value(json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "upstream": {
                "id": "upstream",
                "kind": { "type": "closed_loop_verify", "config": { "commands": ["true"] } },
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            },
            "downstream": {
                "id": "downstream",
                "kind": { "type": "closed_loop_verify", "config": { "commands": ["true"] } },
                "input_ports": [{ "name": "evidence_in", "port_type": "report" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [{
            "from_node": "upstream",
            "from_port": "evidence",
            "to_node": "downstream",
            "to_port": "evidence_in"
        }]
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let (mut interrupted_run, _) = PlaybookRun::start(ir, Default::default(), now).unwrap();
    {
        let upstream = interrupted_run.node_states.get_mut("upstream").unwrap();
        upstream.status = PlaybookNodeStatus::Completed;
        upstream.completed_at = Some(now);
    }
    interrupted_run
        .node_states
        .get_mut("downstream")
        .unwrap()
        .status = PlaybookNodeStatus::Pending;
    persist_playbook_run(&db, &interrupted_run, now).await;

    let resumed = engine
        .run_playbook(
            &playbook.id,
            &json!({ "run_id": interrupted_run.id, "repo_path": tmp.path() }),
        )
        .await
        .unwrap();
    assert_eq!(resumed["status"], "COMPLETED");
    assert_eq!(resumed["executed_nodes"], json!(["downstream"]));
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
