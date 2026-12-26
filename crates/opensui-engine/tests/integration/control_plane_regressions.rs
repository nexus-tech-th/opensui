use std::sync::Arc;

use opensui_acp::{MockProviderAdapter, ProviderRegistry};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_missions::{PlaybookIr, PlaybookNodeKind, PlaybookNodeStatus, PlaybookRun};
use opensui_protocol::{
    AccessPolicy, AttentionKind, BusyMessageMode, CreateAgentRequest, ExecutionRole,
    RelationshipToParent, RuntimeInstructionsProfile, SuiDropletConfig,
};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};

fn cwd_equals_command(path: &str) -> String {
    if cfg!(windows) {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        format!(r#"if /I "%CD%"=="{path}" (exit 0) else (exit 1)"#)
    } else {
        format!("test \"$PWD\" = '{path}'")
    }
}

fn success_command() -> &'static str {
    "echo ok"
}

fn failure_command() -> &'static str {
    "exit 1"
}

fn sleep_command(seconds: u32) -> String {
    if cfg!(windows) {
        format!("ping -n {} 127.0.0.1 >NUL", seconds + 1)
    } else {
        format!("sleep {seconds}")
    }
}

fn retry_flip_command(marker: &str) -> String {
    if cfg!(windows) {
        format!("if exist {marker} (exit 0) else (echo.>{marker} & exit 1)")
    } else {
        format!("test -f {marker} || (touch {marker} && exit 1)")
    }
}

fn touch_command(path: &std::path::Path) -> String {
    if cfg!(windows) {
        format!(r#"type NUL >> "{}""#, path.display())
    } else {
        format!(r#"touch "{}""#, path.display())
    }
}

fn append_probe_command(path: &str) -> String {
    format!("echo x>>{path}")
}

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

async fn engine_file_fixture(tmp: &tempfile::TempDir) -> (Arc<OrchestratorEngine>, Database) {
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let db = Database::connect_file(tmp.path().join("control-plane.sqlite3"))
        .await
        .unwrap();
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
    repo_path: Option<&str>,
) {
    let checkpoint = run.checkpoint(now).unwrap();
    sqlx::query(
        "INSERT INTO playbook_runs (
            id, mission_id, thread_id, playbook_id, playbook_version, ir_json, inputs_json,
            status, checkpoint_json, outputs_json, error, started_at, finished_at, created_at, updated_at,
            invocation_context_json
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, ?)",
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
    .bind(repo_path.map(|path| serde_json::to_string(&json!({"repo_path": path})).unwrap()))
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
        .create_playbook(
            "secret-inline-ir",
            "Secret Inline IR",
            "# Secret Inline IR\n",
        )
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
    assert!(
        message.contains("vault secret references"),
        "unexpected error: {message}"
    );
    assert!(
        !message.contains(raw),
        "error echoed inline secret: {message}"
    );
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
    let valid_ir: PlaybookIr =
        serde_json::from_value(verify_ir(&playbook.id, json!([success_command()]))).unwrap();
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
        .run_playbook(&playbook.id, &json!({ "run_id": legacy_run.id }))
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
            json!([append_probe_command("probe-append.txt")]),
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
        persist_playbook_run(&db, &interrupted_run, now, None).await;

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
                "kind": { "type": "closed_loop_verify", "config": { "commands": [success_command()] } }
            },
            "zside": {
                "id": "zside",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [append_probe_command("parallel-probe.txt")] } }
            }
        },
        "edges": []
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let (mut interrupted_run, initial_steps) =
        PlaybookRun::start(ir, Default::default(), now).unwrap();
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
    persist_playbook_run(&db, &interrupted_run, now, None).await;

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
    assert_eq!(
        checkpoint["node_states"]["zside"]["last_error"],
        INTERRUPTED
    );
    assert_eq!(checkpoint["node_states"]["zside"]["attempts"], 1);
}

#[tokio::test]
async fn waiting_human_resume_binds_legacy_gate_without_duplicate() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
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
    let _agent = engine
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
            target_environment_id: None,
        })
        .await
        .unwrap();
    persist_playbook_run(&db, &waiting_run, now, None).await;
    let checkpoint_before =
        sqlx::query_scalar::<_, String>("SELECT checkpoint_json FROM playbook_runs WHERE id = ?")
            .bind(&waiting_run.id)
            .fetch_one(db.pool())
            .await
            .unwrap();

    let resume_a = engine.clone();
    let resume_b = engine.clone();
    let playbook_a = playbook.id.clone();
    let playbook_b = playbook.id.clone();
    let run_a = waiting_run.id.clone();
    let run_b = waiting_run.id.clone();
    let (first, second) = tokio::join!(
        async move {
            resume_a
                .run_playbook(&playbook_a, &json!({ "run_id": run_a }))
                .await
        },
        async move {
            resume_b
                .run_playbook(&playbook_b, &json!({ "run_id": run_b }))
                .await
        }
    );
    let resumed = first.unwrap();
    second.unwrap();
    assert_eq!(resumed["status"], "WAITING_HUMAN");
    assert_eq!(resumed["waiting_human_nodes"], json!(["gate"]));
    assert_eq!(resumed["executed_nodes"], json!([]));
    assert_eq!(
        resumed["note"],
        "WAITING_HUMAN gates are bound to exactly one durable attention item; resume reconciles an existing resolution at most once and leaves unresolved gates waiting."
    );
    let attention_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        attention_count, 1,
        "resume must bind the legacy gate to exactly one attention item"
    );
    let gate_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id = ?")
            .bind(&waiting_run.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        gate_count, 1,
        "concurrent binders must share exactly one gate row"
    );
    let checkpoint_after =
        sqlx::query_scalar::<_, String>("SELECT checkpoint_json FROM playbook_runs WHERE id = ?")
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
                "kind": { "type": "closed_loop_verify", "config": { "commands": [success_command()] } },
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            },
            "downstream": {
                "id": "downstream",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [success_command()] } },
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
    persist_playbook_run(
        &db,
        &interrupted_run,
        now,
        Some(&tmp.path().to_string_lossy()),
    )
    .await;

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
        .create_playbook(
            "malformed-inline-ir",
            "Malformed Inline IR",
            "# Malformed Inline IR\n",
        )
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
        route["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("mock:z-second"),
        "the lower-reserve second account must be the actual winner: {route}"
    );
    assert_eq!(
        route["reserved_human_headroom_pct"].as_f64().unwrap(),
        5.0,
        "preview must use the winning account rather than the first provider+model match: {route}"
    );
}

async fn create_gate_operator(
    engine: &OrchestratorEngine,
    tmp: &tempfile::TempDir,
    name: &str,
) -> String {
    engine
        .create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "Operator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: tmp.path().to_string_lossy().to_string(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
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
        .unwrap()
        .id
}

fn gate_then_finish_ir(id: &str, timeout_seconds: Option<u64>) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": timeout_seconds.map_or(json!({"card":"review"}), |seconds| json!({"card":"review","timeout_seconds":seconds})) },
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

async fn start_gate_run(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
    tmp: &tempfile::TempDir,
    slug: &str,
    timeout_seconds: Option<u64>,
) -> (String, String) {
    let agent_id = create_gate_operator(engine, tmp, &format!("{slug}-operator")).await;
    let playbook = engine
        .create_playbook(slug, slug, "# gate\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(&playbook.id, &json!({ "ir": gate_then_finish_ir(&playbook.id, timeout_seconds), "agent_id": agent_id }))
        .await
        .unwrap();
    assert_eq!(run["status"], "WAITING_HUMAN");
    assert_eq!(run["waiting_human_nodes"], json!(["gate"]));
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id = ?")
            .bind(run["run_id"].as_str().unwrap())
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(count, 1);
    (run["run_id"].as_str().unwrap().to_string(), agent_id)
}

async fn run_gate_continuation_outbox(engine: &Arc<OrchestratorEngine>, db: &Database) {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind = 'PLAYBOOK_ADVANCE' AND status = 'PENDING'",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        ids.len(),
        1,
        "exactly one advance driver effect must be pending"
    );
    for id in ids {
        sqlx::query("UPDATE outbox_effects SET run_after = '2000-01-01T00:00:00Z' WHERE id = ?")
            .bind(&id)
            .execute(db.pool())
            .await
            .unwrap();
        let claim = db.claim_due_outbox_by_id(&id).await.unwrap().unwrap();
        engine.run_claimed_outbox_effect(&claim).await.unwrap();
    }
}

#[tokio::test]
async fn playbook_gate_approve_continues_exactly_once_and_completes() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let (run_id, _) = start_gate_run(&engine, &db, &tmp, "gate-approve", None).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();

    let approve_payload = json!({"choice":"Approve"});
    let first_engine = engine.clone();
    let second_engine = engine.clone();
    let first_attention = attention_id.clone();
    let second_attention = attention_id.clone();
    let first = tokio::spawn(async move {
        first_engine
            .resolve_playbook_gate_attention(&first_attention, &approve_payload, "opensui-owner")
            .await
    });
    let second = tokio::spawn(async move {
        second_engine
            .resolve_playbook_gate_attention(
                &second_attention,
                &json!({"choice":"Approve"}),
                "opensui-owner",
            )
            .await
    });
    let (first, second) = tokio::join!(first, second);
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(
        usize::from(first.is_ok()) + usize::from(second.is_ok()),
        1,
        "exactly one concurrent resolver may win"
    );
    let outcome = first.or(second).unwrap();
    assert!(outcome.continuation_scheduled);

    run_gate_continuation_outbox(&engine, &db).await;
    let (status, gate_status, resolved_count): (String, String, i64) = sqlx::query_as(
        "SELECT r.status, g.status, (SELECT COUNT(*) FROM attention_items WHERE id = g.attention_item_id AND resolved_at IS NOT NULL) FROM playbook_runs r JOIN playbook_gate_instances g ON g.run_id = r.id WHERE r.id = ?",
    ).bind(&run_id).fetch_one(db.pool()).await.unwrap();
    assert_eq!(status, "COMPLETED");
    assert_eq!(gate_status, "APPLIED");
    assert_eq!(resolved_count, 1);
}

#[tokio::test]
async fn playbook_gate_reject_timeout_actor_and_late_resolution_are_honest() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;

    let (reject_run, _) = start_gate_run(&engine, &db, &tmp, "gate-reject", None).await;
    let reject_attention: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&reject_run)
    .fetch_one(db.pool())
    .await
    .unwrap();
    let denied = engine
        .clone()
        .resolve_playbook_gate_attention(&reject_attention, &json!({"choice":"Reject"}), "system")
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("human operator"));
    let outcome = engine
        .clone()
        .resolve_playbook_gate_attention(
            &reject_attention,
            &json!({"choice":"Reject"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    assert_eq!(
        outcome.decision,
        opensui_engine::playbook_gates::PlaybookGateDecision::Rejected
    );
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&reject_run)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "FAILED");

    let (timeout_run, _) = start_gate_run(&engine, &db, &tmp, "gate-timeout", Some(30)).await;
    sqlx::query(
        "UPDATE playbook_gate_instances SET timeout_at = '2000-01-01T00:00:00Z' WHERE run_id = ?",
    )
    .bind(&timeout_run)
    .execute(db.pool())
    .await
    .unwrap();
    let timeout_attention: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&timeout_run)
    .fetch_one(db.pool())
    .await
    .unwrap();
    let timeout = engine
        .clone()
        .resolve_playbook_gate_attention(
            &timeout_attention,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    assert!(timeout.timed_out);
    let timeout_status: String =
        sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
            .bind(&timeout_run)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(timeout_status, "FAILED");
    let timeout_error: String = sqlx::query_scalar("SELECT error FROM playbook_runs WHERE id = ?")
        .bind(&timeout_run)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(timeout_error.contains("timed out"));

    let late = engine
        .clone()
        .resolve_playbook_gate_attention(
            &reject_attention,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap_err();
    assert!(late.to_string().contains("already resolved") || late.to_string().contains("terminal"));
    let terminal: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&reject_run)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        terminal, "FAILED",
        "late resolution must never resurrect a terminal run"
    );
}

#[tokio::test]
async fn playbook_gate_survives_restart_before_resolution_and_before_continuation() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let (run_id, _) = start_gate_run(&engine, &db, &tmp, "gate-restart", None).await;
    drop(engine);

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let restarted = Arc::new(OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    ));
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    let outcome = restarted
        .clone()
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    assert!(outcome.continuation_scheduled);
    drop(restarted);

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let restarted_again = Arc::new(OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    ));
    run_gate_continuation_outbox(&restarted_again, &db).await;
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
    let applied: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id = ? AND status = 'APPLIED'",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(applied, 1);
}

#[tokio::test]
async fn playbook_gate_late_resolution_never_resurrects_cancelled_run() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let (run_id, _) = start_gate_run(&engine, &db, &tmp, "gate-cancelled", None).await;
    sqlx::query("UPDATE playbook_runs SET status = 'CANCELLED', error = 'cancelled by operator' WHERE id = ?")
        .bind(&run_id).execute(db.pool()).await.unwrap();
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    let error = engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("terminal"));
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "CANCELLED");
}

fn gate_then_verify_ir(id: &str, command: impl Into<String>) -> Value {
    let command = command.into();
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "verify": {
                "id": "verify",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [command] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [{ "from_node": "gate", "from_port": "decision", "to_node": "verify", "to_port": "decision" }]
    })
}

fn gate_then_verify_ir_with_retry(
    id: &str,
    command: impl Into<String>,
    max_attempts: u32,
    backoff_seconds: u64,
) -> Value {
    let command = command.into();
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "verify": {
                "id": "verify",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [command] } },
                "retry": { "max_attempts": max_attempts, "backoff_seconds": backoff_seconds },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [{ "from_node": "gate", "from_port": "decision", "to_node": "verify", "to_port": "decision" }]
    })
}

#[tokio::test]
async fn playbook_gate_restart_continuation_verifies_in_original_repo_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let agent_id = create_gate_operator(&engine, &tmp, "verify-context-operator").await;
    let repo = tmp.path().join("verify-repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        vec!["init"],
        vec![
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    ] {
        let output = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?} failed");
    }
    let repo_path = repo.canonicalize().unwrap().to_string_lossy().to_string();
    let playbook = engine
        .create_playbook("gate-verify-context", "Gate Verify Context", "# gate\n")
        .await
        .unwrap();
    let command = cwd_equals_command(&repo_path);
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_verify_ir(&playbook.id, &command),
                "agent_id": agent_id,
                "repo_path": &repo_path,
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let stored_context: String =
        sqlx::query_scalar("SELECT invocation_context_json FROM playbook_runs WHERE id = ?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let stored_context: Value = serde_json::from_str(&stored_context).unwrap();
    assert_eq!(stored_context["repo_path"], json!(repo_path));
    assert!(
        stored_context.get("inputs").is_none(),
        "invocation context must not persist inputs"
    );
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    drop(engine);

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let restarted = Arc::new(OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    ));
    run_gate_continuation_outbox(&restarted, &db).await;
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM playbook_runs WHERE id = ?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "COMPLETED", "verification error: {error:?}");
}

#[tokio::test]
async fn playbook_gate_legacy_missing_invocation_context_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let (run_id, _) = start_gate_run(&engine, &db, &tmp, "gate-legacy-context", None).await;
    sqlx::query("UPDATE playbook_runs SET invocation_context_json = NULL WHERE id = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();

    run_gate_continuation_outbox(&engine, &db).await;
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM playbook_runs WHERE id = ?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "FAILED");
    assert!(error.unwrap().contains("no durable invocation context"));
}

fn parallel_gate_race_ir(id: &str) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate_a": {
                "id": "gate_a",
                "kind": { "type": "human_gate", "config": { "card": "a" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "gate_b": {
                "id": "gate_b",
                "kind": { "type": "human_gate", "config": { "card": "b" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "verify": {
                "id": "verify",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [sleep_command(1)] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [{
            "from_node": "gate_a",
            "from_port": "decision",
            "to_node": "verify",
            "to_port": "decision"
        }]
    })
}

async fn start_parallel_gate_race(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
    tmp: &tempfile::TempDir,
    slug: &str,
) -> (String, String, String) {
    let agent_id = create_gate_operator(engine, tmp, &format!("{slug}-operator")).await;
    let playbook = engine
        .create_playbook(slug, slug, "# parallel gates\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": parallel_gate_race_ir(&playbook.id),
                "agent_id": agent_id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(run["status"], "WAITING_HUMAN");
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT node_id, attention_item_id FROM playbook_gate_instances WHERE run_id = ? ORDER BY node_id",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    let gate_a = rows
        .iter()
        .find(|(node, _)| node == "gate_a")
        .unwrap()
        .1
        .clone();
    let gate_b = rows
        .iter()
        .find(|(node, _)| node == "gate_b")
        .unwrap()
        .1
        .clone();
    (run_id, gate_a, gate_b)
}

async fn spawn_slow_gate_continuation(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
) -> tokio::task::JoinHandle<Result<(), opensui_engine::EngineError>> {
    engine
        .resolve_playbook_gate_attention(
            &db_attention_id(db, "gate_a").await,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    let continuation_engine = engine.clone();
    tokio::spawn(async move { continuation_engine.run_claimed_outbox_effect(&claim).await })
}

async fn db_attention_id(db: &Database, node_id: &str) -> String {
    sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE node_id = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(node_id)
    .fetch_one(db.pool())
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_gate_rejection_is_not_overwritten_by_in_flight_continuation() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _gate_a, gate_b) =
        start_parallel_gate_race(&engine, &db, &tmp, "gate-reject-race").await;
    let continuation = spawn_slow_gate_continuation(&engine, &db).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    engine
        .resolve_playbook_gate_attention(&gate_b, &json!({"choice":"Reject"}), "opensui-owner")
        .await
        .unwrap();
    let rejected_status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(rejected_status, "FAILED");
    continuation.await.unwrap().unwrap();
    let final_status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        final_status, "FAILED",
        "a fenced continuation must not overwrite the parallel rejection"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_gate_approval_is_merged_into_in_flight_continuation() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _gate_a, gate_b) =
        start_parallel_gate_race(&engine, &db, &tmp, "gate-approve-race").await;
    let continuation = spawn_slow_gate_continuation(&engine, &db).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    engine
        .resolve_playbook_gate_attention(&gate_b, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    continuation.await.unwrap().unwrap();
    let row: (String, String, i64) = sqlx::query_as(
        "SELECT status, checkpoint_json, checkpoint_version FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(row.0, "COMPLETED");
    assert!(
        row.2 >= 4,
        "each fenced transition must advance the checkpoint version"
    );
    let checkpoint: Value = serde_json::from_str(&row.1).unwrap();
    assert_eq!(checkpoint["node_states"]["gate_b"]["status"], "COMPLETED");
    assert_eq!(checkpoint["node_states"]["verify"]["status"], "COMPLETED");
    let applied: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id=? AND status='APPLIED'",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(applied, 2);
}

#[tokio::test]
async fn approving_gate_binds_downstream_waiting_gate_atomically_before_continuation() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent_id = create_gate_operator(&engine, &tmp, "chained-gate-operator").await;
    let playbook = engine
        .create_playbook("chained-gates", "chained gates", "# chained gates\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "first": {
                "id": "first",
                "kind": { "type": "human_gate", "config": { "card": "first" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "second": {
                "id": "second",
                "kind": { "type": "human_gate", "config": { "card": "second" } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            }
        },
        "edges": [{
            "from_node": "first",
            "from_port": "decision",
            "to_node": "second",
            "to_port": "decision"
        }]
    });
    let run = engine
        .run_playbook(&playbook.id, &json!({"ir": ir, "agent_id": agent_id}))
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap();
    let first_attention: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=? AND node_id='first'",
    )
    .bind(run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &first_attention,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();

    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT attention_item_id, status FROM playbook_gate_instances WHERE run_id=? AND node_id='second'",
    )
    .bind(run_id)
    .fetch_optional(db.pool())
    .await
    .unwrap();
    let (second_attention, gate_status) = row.expect(
        "the downstream WAITING_HUMAN transition and its gate correlation must commit atomically",
    );
    assert_eq!(gate_status, "PENDING");
    let item_kind: String = sqlx::query_scalar("SELECT kind FROM attention_items WHERE id=?")
        .bind(&second_attention)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(item_kind, "PLAYBOOK_GATE");
}

async fn insert_legacy_waiting_gate_run(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
    tmp: &tempfile::TempDir,
    slug: &str,
    run_status: opensui_missions::PlaybookRunStatus,
) -> (PlaybookRun, String) {
    let agent_id = create_gate_operator(engine, tmp, &format!("{slug}-operator")).await;
    let playbook = engine
        .create_playbook(slug, slug, "# legacy gate\n")
        .await
        .unwrap();
    let ir: PlaybookIr = serde_json::from_value(json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } }
            }
        },
        "edges": []
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let (mut run, _) = PlaybookRun::start(ir, Default::default(), now).unwrap();
    run.status = run_status;
    let state = run.node_states.get_mut("gate").unwrap();
    state.status = PlaybookNodeStatus::WaitingHuman;
    state.attempts = 1;
    state.started_at = Some(now);
    persist_playbook_run(db, &run, now, None).await;
    (run, agent_id)
}

#[tokio::test]
async fn running_run_with_waiting_gate_is_reconciled() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run, _) = insert_legacy_waiting_gate_run(
        &engine,
        &db,
        &tmp,
        "running-gate-reconcile",
        opensui_missions::PlaybookRunStatus::Running,
    )
    .await;

    engine.reconcile_playbook_human_gates().await.unwrap();

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id = ?")
            .bind(&run.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(count, 1, "reconciler must scan non-terminal RUNNING runs");
}

#[tokio::test]
async fn playbook_invocation_rejects_uncanaonicalizable_repo_path() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let missing = tmp.path().join("missing-repository");
    let playbook = engine
        .create_playbook("missing-repo", "Missing repo", "# Missing repo\n")
        .await
        .unwrap();

    let error = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": delegated_ir("missing-repo"),
                "repo_path": missing.to_string_lossy(),
            }),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("cannot be canonicalized"),
        "unexpected error: {error}"
    );
    let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        runs, 0,
        "a rejected invocation must not create a durable run"
    );
}

#[tokio::test]
async fn legacy_gate_rows_are_untouched_and_repaired_with_fresh_item() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run, agent_id) = insert_legacy_waiting_gate_run(
        &engine,
        &db,
        &tmp,
        "legacy-uncorrelated",
        opensui_missions::PlaybookRunStatus::WaitingHuman,
    )
    .await;
    let foreign_agent_id =
        create_gate_operator(&engine, &tmp, "uncorrelated-foreign-operator").await;
    let foreign = db
        .create_attention_item(
            &foreign_agent_id,
            None,
            None,
            AttentionKind::DiffApproval,
            "Playbook gate: gate",
            "foreign approval",
            &["Approve".into(), "Reject".into()],
        )
        .await
        .unwrap();

    engine
        .run_playbook(
            &run.ir.id,
            &json!({ "run_id": run.id, "agent_id": agent_id }),
        )
        .await
        .unwrap();

    let bound: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_ne!(
        bound, foreign.id,
        "an uncorrelated legacy row must never be adopted"
    );
    let foreign_untouched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE id=? AND resolved_at IS NULL",
    )
    .bind(&foreign.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        foreign_untouched, 1,
        "the uncorrelated legacy row must be left untouched"
    );
    let replacement: (String, String) = sqlx::query_as(
        "SELECT kind, agent_id FROM attention_items WHERE id=? AND resolved_at IS NULL",
    )
    .bind(&bound)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(replacement.0, "PLAYBOOK_GATE");
    assert_eq!(replacement.1, agent_id);
    let repair_note: Option<String> = sqlx::query_scalar(
        "SELECT json_extract(context_json, '$.repair_note') FROM attention_items WHERE id=?",
    )
    .bind(&bound)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(repair_note.unwrap().contains("cannot be safely attributed"));
    let summary: String = sqlx::query_scalar("SELECT summary FROM attention_items WHERE id=?")
        .bind(&bound)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(summary.contains("has no effect; decide here"));
}

#[tokio::test]
async fn legacy_waiting_gate_attempt_zero_is_normalized_and_resolvable() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run, agent_id) = insert_legacy_waiting_gate_run(
        &engine,
        &db,
        &tmp,
        "legacy-attempt-zero",
        opensui_missions::PlaybookRunStatus::WaitingHuman,
    )
    .await;
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json = json_set(checkpoint_json, '$.node_states.gate.attempts', 0) WHERE id = ?",
    )
    .bind(&run.id)
    .execute(db.pool())
    .await
    .unwrap();

    engine
        .run_playbook(
            &run.ir.id,
            &json!({ "run_id": run.id, "agent_id": agent_id }),
        )
        .await
        .unwrap();
    let attention: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=? AND node_id='gate' AND attempt=1",
    )
    .bind(&run.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn converged_gate_continuations_claim_verification_exactly_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent_id = create_gate_operator(&engine, &tmp, "converged-claim-operator").await;
    let playbook = engine
        .create_playbook("converged-claim", "converged claim", "# converged claim\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate_a": {
                "id": "gate_a",
                "kind": { "type": "human_gate", "config": { "card": "a" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "gate_b": {
                "id": "gate_b",
                "kind": { "type": "human_gate", "config": { "card": "b" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "work_a": {
                "id": "work_a",
                "kind": { "type": "delegated_agents", "config": {} },
                "input_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "work_b": {
                "id": "work_b",
                "kind": { "type": "delegated_agents", "config": {} },
                "input_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "verify": {
                "id": "verify",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [sleep_command(1)] } },
                "input_ports": [
                    { "name": "decision_a", "port_type": "json" },
                    { "name": "decision_b", "port_type": "json" }
                ],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [
            { "from_node": "gate_a", "from_port": "decision", "to_node": "work_a", "to_port": "decision" },
            { "from_node": "gate_b", "from_port": "decision", "to_node": "work_b", "to_port": "decision" },
            { "from_node": "gate_a", "from_port": "decision", "to_node": "verify", "to_port": "decision_a" },
            { "from_node": "gate_b", "from_port": "decision", "to_node": "verify", "to_port": "decision_b" }
        ]
    });
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({"ir": ir, "agent_id": agent_id, "repo_path": tmp.path()}),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap();
    for node_id in ["gate_a", "gate_b"] {
        let attention: String = sqlx::query_scalar(
            "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=? AND node_id=?",
        )
        .bind(run_id)
        .bind(node_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        engine
            .resolve_playbook_gate_attention(
                &attention,
                &json!({"choice":"Approve"}),
                "opensui-owner",
            )
            .await
            .unwrap();
    }
    let effect_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    // The single-driver design coalesces both gate approvals into exactly one active
    // PLAYBOOK_ADVANCE row per run; exactly-once is structural rather than raced.
    assert_eq!(
        effect_ids.len(),
        1,
        "gate approvals must coalesce into one driver"
    );
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_ids[0])
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_ids[0])
        .await
        .unwrap()
        .unwrap();
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    let verification_runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verification_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        verification_runs, 1,
        "the converged verifier must execute exactly once"
    );
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
}

async fn approve_and_get_continuation(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
    run_id: &str,
) -> opensui_protocol::OutboxEffect {
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    db.claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn post_claim_verification_setup_error_is_committed_as_terminal_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent_id = create_gate_operator(&engine, &tmp, "post-claim-error-operator").await;
    let not_a_directory = tmp.path().join("not-a-directory");
    std::fs::write(&not_a_directory, "not a directory").unwrap();
    let playbook = engine
        .create_playbook("post-claim-error", "post claim error", "# gate\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_verify_ir(&playbook.id, success_command()),
                "agent_id": agent_id,
                "repo_path": not_a_directory,
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let claim = approve_and_get_continuation(&engine, &db, &run_id).await;
    let _ = engine.run_claimed_outbox_effect(&claim).await;

    let (status, node_status, error): (String, String, Option<String>) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status'), error FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(status, "FAILED");
    assert_eq!(node_status, "FAILED");
    assert!(error.unwrap().contains("invalid workspace path"));
}

#[tokio::test]
async fn continuation_redelivery_fails_claimed_running_node_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent_id = create_gate_operator(&engine, &tmp, "redelivery-operator").await;
    let playbook = engine
        .create_playbook("redelivery-claim", "redelivery claim", "# gate\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_verify_ir(&playbook.id, sleep_command(1)),
                "agent_id": agent_id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    // Simulate a crash after the first delivery claimed and started verification but before settlement.
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','crashed-claim') WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE outbox_effects SET attempts=1, run_after='2000-01-01T00:00:00Z' WHERE id=?",
    )
    .bind(&effect_id)
    .execute(db.pool())
    .await
    .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    assert!(claim.attempts > 1);
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    let (status, node_status, error): (String, String, Option<String>) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status'), error FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(status, "FAILED");
    assert_eq!(node_status, "FAILED");
    assert!(error.unwrap().contains("interrupted before completion"));
}

#[tokio::test]
async fn verification_invocation_rejects_blank_repo_path() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let playbook = engine
        .create_playbook("blank-verify-path", "blank verify path", "# verify\n")
        .await
        .unwrap();
    let error = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": verify_ir(&playbook.id, json!([success_command()])),
                "repo_path": "   ",
            }),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("explicit repo_path"));
    let runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playbook_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(runs, 0);
}

#[tokio::test]
async fn explicit_repo_path_equal_to_daemon_cwd_is_honored() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent_id = create_gate_operator(&engine, &tmp, "cwd-explicit-operator").await;
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let playbook = engine
        .create_playbook("cwd-explicit", "cwd explicit", "# gate\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_verify_ir(&playbook.id, success_command()),
                "agent_id": agent_id,
                "repo_path": cwd,
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let claim = approve_and_get_continuation(&engine, &db, &run_id).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
}

async fn start_gate_verify_run(
    engine: &Arc<OrchestratorEngine>,
    tmp: &tempfile::TempDir,
    slug: &str,
    command: impl Into<String>,
    max_attempts: u32,
) -> String {
    start_gate_verify_run_with_backoff(engine, tmp, slug, command, max_attempts, 0).await
}

async fn start_gate_verify_run_with_backoff(
    engine: &Arc<OrchestratorEngine>,
    tmp: &tempfile::TempDir,
    slug: &str,
    command: impl Into<String>,
    max_attempts: u32,
    backoff_seconds: u64,
) -> String {
    let command = command.into();
    let agent_id = create_gate_operator(engine, tmp, &format!("{slug}-operator")).await;
    let playbook = engine
        .create_playbook(slug, slug, "# gate\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(&playbook.id, &json!({
            "ir": gate_then_verify_ir_with_retry(&playbook.id, command, max_attempts, backoff_seconds),
            "agent_id": agent_id,
            "repo_path": tmp.path(),
        }))
        .await
        .unwrap();
    run["run_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn redelivery_before_any_claim_executes_unstarted_ready_work() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id =
        start_gate_verify_run(&engine, &tmp, "redeliver-unclaimed", success_command(), 1).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    // Simulate a crash after the first outbox claim but before any node claim:
    // the verify node is still READY with no claim token, so it provably never started.
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE outbox_effects SET attempts=1, run_after='2000-01-01T00:00:00Z' WHERE id=?",
    )
    .bind(&effect_id)
    .execute(db.pool())
    .await
    .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    assert!(claim.attempts > 1);
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    let (status, node_status): (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        node_status, "COMPLETED",
        "unclaimed READY work must execute on redelivery, not fail closed"
    );
    assert_eq!(status, "COMPLETED");
}

async fn deliver_advance_now(engine: &Arc<OrchestratorEngine>, db: &Database) {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind = 'PLAYBOOK_ADVANCE' AND status = 'PENDING'",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        ids.len(),
        1,
        "exactly one advance driver effect must be pending"
    );
    sqlx::query("UPDATE outbox_effects SET run_after = '2000-01-01T00:00:00Z' WHERE id = ?")
        .bind(&ids[0])
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db.claim_due_outbox_by_id(&ids[0]).await.unwrap().unwrap();
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
}

async fn fast_forward_retry_not_before(db: &Database, run_id: &str, node_id: &str) {
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json = json_set(checkpoint_json, '$.' || ? || '.not_before', '2000-01-01T00:00:00Z') WHERE id = ?",
    )
    .bind(format!("node_states.{node_id}"))
    .bind(run_id)
    .execute(db.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn verification_failure_retries_once_then_success_completes() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let command = retry_flip_command("retry_flip_marker");
    let run_id =
        start_gate_verify_run_with_backoff(&engine, &tmp, "verify-retry-success", command, 2, 3600)
            .await;
    let claim = approve_and_get_continuation(&engine, &db, &run_id).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    // First attempt failed durably: the run is honestly still running, the node is a
    // re-armed unstarted READY step with a future not_before, and the same single
    // driver row is rescheduled rather than duplicated.
    let (status, node_status): (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(status, "RUNNING");
    assert_eq!(node_status, "READY");
    let driver_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING')",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(driver_rows, 1, "exactly one active driver row must exist");
    let verification_runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verification_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(verification_runs, 1);

    // Early triggers are harmless: delivering the driver before not_before must not
    // execute the retry (the backoff-bypass and stale-attempt probes).
    deliver_advance_now(&engine, &db).await;
    let verification_runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verification_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        verification_runs, 1,
        "retry must not execute before its durable not_before"
    );

    // A crash between the failed-attempt commit and the retry delivery is exactly this
    // state. Once the durable not_before passes, the retried attempt executes exactly
    // once and the driver continues downstream in the same loop.
    fast_forward_retry_not_before(&db, &run_id, "verify").await;
    deliver_advance_now(&engine, &db).await;
    let (status, node_status): (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(node_status, "COMPLETED");
    assert_eq!(status, "COMPLETED");
    let verification_runs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verification_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        verification_runs, 2,
        "the failed attempt plus exactly one retried attempt"
    );
}

#[tokio::test]
async fn retry_redelivery_after_completion_commit_continues_downstream_work() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    // gate -> verify(fail once then succeed) -> finish, so a successful retry has
    // downstream work the same driver loop must continue.
    let agent_id = create_gate_operator(&engine, &tmp, "retry-downstream-operator").await;
    let playbook = engine
        .create_playbook(
            "retry-downstream",
            "retry downstream",
            "# gate
",
        )
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "verify": {
                "id": "verify",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [retry_flip_command("downstream_flip")] } },
                "retry": { "max_attempts": 2, "backoff_seconds": 0 },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            },
            "finish": {
                "id": "finish",
                "kind": { "type": "delegated_agents", "config": {} },
                "input_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [
            { "from_node": "gate", "from_port": "decision", "to_node": "verify", "to_port": "decision" },
            { "from_node": "verify", "from_port": "evidence", "to_node": "finish", "to_port": "evidence" }
        ]
    });
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({"ir": ir, "agent_id": agent_id, "repo_path": tmp.path()}),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let claim = approve_and_get_continuation(&engine, &db, &run_id).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    // backoff 0 means the retry is due immediately: one driver delivery must carry the
    // run through the failed attempt, the retry, and the downstream node.
    let (status, finish_status): (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.finish.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        finish_status, "COMPLETED",
        "a successful retry must continue downstream in the same driver loop"
    );
    assert_eq!(status, "COMPLETED");
}

#[tokio::test]
async fn verification_failures_exhausted_fail_run_honestly() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id =
        start_gate_verify_run(&engine, &tmp, "verify-retry-exhaust", failure_command(), 2).await;
    let claim = approve_and_get_continuation(&engine, &db, &run_id).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    // backoff 0 makes the retry due immediately, so the single delivery exhausts both
    // attempts and the run fails terminally with the honest reason.
    let (status, node_status, error): (String, String, Option<String>) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status'), error FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(node_status, "FAILED");
    assert_eq!(status, "FAILED");
    let error = error.unwrap();
    assert!(
        error.contains(failure_command()),
        "honest failure reason expected, got: {error}"
    );
    let pending_drivers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        pending_drivers, 0,
        "exhaustion must not schedule further work"
    );
}

#[tokio::test]
async fn legacy_repair_warning_covers_resolved_legacy_cards() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run, agent_id) = insert_legacy_waiting_gate_run(
        &engine,
        &db,
        &tmp,
        "legacy-resolved-warning",
        opensui_missions::PlaybookRunStatus::WaitingHuman,
    )
    .await;
    // A legacy card that was already resolved before the upgrade must still trigger the
    // honest "cannot be safely attributed" warning on the fresh correlated item.
    let legacy = db
        .create_attention_item(
            &agent_id,
            None,
            None,
            AttentionKind::DiffApproval,
            "Playbook gate: gate",
            "resolved legacy approval",
            &["Approve".into(), "Reject".into()],
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE attention_items SET resolved_at = ?, resolution_payload = '{}' WHERE id = ?",
    )
    .bind("2026-01-01T00:00:00Z")
    .bind(&legacy.id)
    .execute(db.pool())
    .await
    .unwrap();

    engine
        .run_playbook(
            &run.ir.id,
            &json!({ "run_id": run.id, "agent_id": agent_id }),
        )
        .await
        .unwrap();

    let bound: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_ne!(bound, legacy.id);
    let summary: String = sqlx::query_scalar("SELECT summary FROM attention_items WHERE id=?")
        .bind(&bound)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(
        summary.contains("has no effect; decide here"),
        "resolved legacy cards must still produce the honest repair warning, got: {summary}"
    );
    let legacy_untouched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE id=? AND kind='DIFF_APPROVAL'",
    )
    .bind(&legacy.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(legacy_untouched, 1);
}

#[tokio::test]
async fn same_boot_running_claim_is_never_failed_closed_by_redelivery() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id = start_gate_verify_run(&engine, &tmp, "same-boot-live", sleep_command(30), 1).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    // Simulate a live overlapping delivery of the same boot: the claim token carries
    // this process's boot id, so the driver must never fail it closed. With the
    // heartbeat keeping the owner's lease fresh, this state means genuinely live work.
    let token = format!("pbc:{}:delivery_live:abc", engine.boot_id());
    engine.register_live_claim_token_for_test(&token);
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token',?) WHERE id=?",
    )
    .bind(&token)
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    deliver_advance_now(&engine, &db).await;

    let (status, node_status): (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        node_status, "RUNNING",
        "a live same-boot claim must be left to its owner"
    );
    assert_eq!(status, "RUNNING");
    // The driver reschedules itself briefly instead of settling or killing the work.
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        pending, 1,
        "the driver must reschedule while the owner is live"
    );
}

#[tokio::test]
async fn startup_reconciliation_fails_dead_boot_claims_and_alerts_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id =
        start_gate_verify_run(&engine, &tmp, "dead-boot-recovery", sleep_command(30), 1).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    // Simulate a crash during execution under a previous boot: the claim token's boot
    // id is not this process's boot, so startup reconciliation must fail it closed.
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_deadbeef:invoke:abc') WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();

    let recovered = engine.reconcile_playbook_crash_recovery().await.unwrap();
    assert_eq!(recovered, 1);
    let (status, node_status, error): (String, String, Option<String>) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status'), error FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(node_status, "FAILED");
    assert_eq!(status, "FAILED");
    assert!(error.unwrap().contains("interrupted before completion"));
    let alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(alerts, 1, "the owner must learn about the crashed run");
}

#[tokio::test]
async fn startup_reconciliation_resumes_crash_interrupted_runnable_work() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    // A run whose driver died before any delivery: READY unstarted work and no active
    // driver row. Startup reconciliation must enqueue the advance automatically.
    let run_id =
        start_gate_verify_run(&engine, &tmp, "crash-resume-work", success_command(), 1).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    let recovered = engine.reconcile_playbook_crash_recovery().await.unwrap();
    assert_eq!(recovered, 0, "no dead claims exist in this scenario");
    let drivers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(drivers, 1, "crash recovery must re-trigger the driver");
    deliver_advance_now(&engine, &db).await;
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "COMPLETED");
}

#[tokio::test]
async fn same_boot_dead_owner_is_failed_closed_with_alert_not_stranded() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id = start_gate_verify_run(&engine, &tmp, "same-boot-dead", sleep_command(30), 1).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    // A same-boot token whose executor vanished (cancelled/panicked/dropped delivery)
    // is absent from the live registry: provably dead, never a live owner. The driver
    // must fail it closed with an owner-visible alert instead of rescheduling forever.
    let token = format!("pbc:{}:delivery_dead:abc", engine.boot_id());
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token',?) WHERE id=?",
    )
    .bind(&token)
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    deliver_advance_now(&engine, &db).await;

    let (status, node_status): (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        node_status, "FAILED",
        "a dead same-boot claim must fail closed, not strand"
    );
    assert_eq!(status, "FAILED");
    let alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts, 1,
        "the driver fail-closed path must raise the crash alert"
    );
    // Delivering again must not duplicate the alert (deduplicated per run+node+attempt).
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();
    let _ = engine.reconcile_playbook_crash_recovery().await;
    let alerts_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(
        alerts_after <= 1,
        "alerts must be deduplicated, got {alerts_after}"
    );
}

#[tokio::test]
async fn periodic_crash_reconciler_never_pulls_retry_backoff_earlier() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let command = failure_command();
    let run_id =
        start_gate_verify_run_with_backoff(&engine, &tmp, "reconciler-backoff", command, 2, 3600)
            .await;
    let claim = approve_and_get_continuation(&engine, &db, &run_id).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    // The driver rescheduled itself at the retry's durable not_before (one hour out).
    let run_after_before: String = sqlx::query_scalar(
        "SELECT run_after FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();

    // Boot-time crash recovery is speculative: it must neither pull the active row
    // earlier nor insert a duplicate. Run it twice to prove idempotence.
    engine.reconcile_playbook_crash_recovery().await.unwrap();
    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let (count, run_after_after): (i64, String) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE((SELECT run_after FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING') LIMIT 1), '') FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING')",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(count, 1, "no duplicate driver rows");
    assert_eq!(
        run_after_after, run_after_before,
        "speculative recovery must not pull the row earlier"
    );

    // Idle WAITING_HUMAN runs produce no outbox writes at all.
    let (waiting_run, _) = start_gate_run(&engine, &db, &tmp, "idle-waiting-gate", None).await;
    let _ = waiting_run;
    let writes_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let writes_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        writes_after, writes_before,
        "idle waiting runs must not churn the outbox"
    );
}

#[tokio::test]
async fn redelivery_never_executes_parallel_work_while_first_owner_live() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    // Gate fans out to two independent verification nodes: a_slow sleeps, b_fast returns.
    let agent_id = create_gate_operator(&engine, &tmp, "fanout-operator").await;
    let playbook = engine
        .create_playbook("parallel-fanout", "parallel-fanout", "# fanout\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "a_slow": {
                "id": "a_slow",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [sleep_command(2)] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            },
            "b_fast": {
                "id": "b_fast",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [success_command()] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [
            { "from_node": "gate", "from_port": "decision", "to_node": "a_slow", "to_port": "decision" },
            { "from_node": "gate", "from_port": "decision", "to_node": "b_fast", "to_port": "decision" }
        ]
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": agent_id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    // Simulate: delivery 1 claimed a_slow and is still executing it (live registry),
    // while its outbox row was reaped and redelivered. Delivery 2 must not execute
    // b_fast in parallel — it must leave everything and reschedule.
    let live_token = format!("pbc:{}:delivery_one:abc", engine.boot_id());
    engine.register_live_claim_token_for_test(&live_token);
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.a_slow.status','RUNNING', '$.node_states.a_slow.attempts',1, '$.node_states.a_slow.claim_token',?) WHERE id=?",
    )
    .bind(&live_token)
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    deliver_advance_now(&engine, &db).await;

    let b_status: String = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.b_fast.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        b_status, "READY",
        "a redelivery must not execute parallel ready work while the first owner is live"
    );
    let a_token_after: String = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.a_slow.claim_token') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        a_token_after, live_token,
        "the live owner's claim is untouched"
    );
    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        rows, 1,
        "the driver must reschedule rather than settle or execute"
    );
}

#[tokio::test]
async fn unscoped_dead_claim_alert_anchors_on_oldest_visible_agent_without_corrupting_agents() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    // One real visible agent owns the installation; the verify-only run itself is unscoped.
    let owner_agent = create_gate_operator(&engine, &tmp, "sole-owner").await;
    let agents_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agents")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let playbook = engine
        .create_playbook("verify-only-crash", "verify-only-crash", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let alerts: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT agent_id, resolved_at FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts.len(),
        1,
        "exactly one owner alert even without any scope, got {alerts:?}"
    );
    assert_eq!(
        alerts[0].0, owner_agent,
        "the alert is anchored on the oldest visible agent"
    );

    // The agent surface is uncorrupted: no synthetic row, count unchanged, list works.
    let agents_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agents")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        agents_after, agents_before,
        "no synthetic agents row may be inserted"
    );
    let system_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE id='system'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(system_rows, 0);
    let agents = db.list_agents().await.unwrap();
    assert_eq!(
        agents.len() as i64,
        agents_before,
        "list_agents succeeds with unchanged count"
    );

    // The alert appears in the open attention listing the Needs You inbox uses.
    let open_items = db.list_open_attention_items().await.unwrap();
    assert!(
        open_items.iter().any(|item| item.agent_id == owner_agent
            && item.kind == opensui_protocol::AttentionKind::BuildBlocker),
        "the owner alert must appear in the Needs You inbox listing"
    );

    // Sole-agent scope inference still works: a human-gated playbook without an
    // explicit agent_id starts and waits on its gate.
    let gated = engine
        .create_playbook("sole-agent-gated", "sole-agent-gated", "# gated\n")
        .await
        .unwrap();
    let gated_ir = json!({
        "id": gated.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            }
        },
        "edges": []
    });
    let response = engine
        .run_playbook(
            &gated.id,
            &json!({
                "ir": gated_ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        response["status"], "WAITING_HUMAN",
        "sole-agent inference must survive the crash alert"
    );
}

#[tokio::test]
async fn zero_agent_dead_claim_fails_closed_without_alert_or_agents_row() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let playbook = engine
        .create_playbook(
            "verify-only-zero-agent",
            "verify-only-zero-agent",
            "# verify\n",
        )
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    sqlx::query("DELETE FROM agents")
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    // The run still fails closed honestly.
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        status, "FAILED",
        "the dead claim is failed closed even with no agents"
    );
    // No alert can be addressed, and no synthetic agents row is inserted.
    let alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(alerts, 0);
    let agents: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agents")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        agents, 0,
        "no agents row may be inserted in the zero-agent case"
    );
}

#[tokio::test]
async fn deleted_invocation_agent_does_not_block_fail_closed_and_alert_falls_through() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let owner_agent = create_gate_operator(&engine, &tmp, "remaining-owner").await;
    let deleted_agent = create_gate_operator(&engine, &tmp, "deleted-invoker").await;
    let playbook = engine
        .create_playbook("deleted-agent-crash", "deleted-agent-crash", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": deleted_agent,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // The invocation-context agent row is gone: the FK must never roll back fail-closed.
    sqlx::query("DELETE FROM agents WHERE id = ?")
        .bind(&deleted_agent)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        status, "FAILED",
        "fail-closed must commit even when the context agent is deleted"
    );
    let alerts: Vec<(String,)> = sqlx::query_as(
        "SELECT agent_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(alerts.len(), 1, "exactly one alert must still be created");
    assert_eq!(
        alerts[0].0, owner_agent,
        "the chain falls through to the oldest visible agent"
    );
}

#[tokio::test]
async fn archiving_alert_anchor_agent_keeps_the_open_owner_alert() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let owner_agent = create_gate_operator(&engine, &tmp, "archived-anchor").await;
    let playbook = engine
        .create_playbook("archive-anchor-crash", "archive-anchor-crash", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();
    engine.reconcile_playbook_crash_recovery().await.unwrap();

    // Archive the anchor agent: archiving is the lifecycle invariant, and the open
    // owner alert must survive it unchanged.
    sqlx::query("UPDATE agents SET hidden_at = ? WHERE id = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(&owner_agent)
        .execute(db.pool())
        .await
        .unwrap();
    let open_items = db.list_open_attention_items().await.unwrap();
    assert!(
        open_items.iter().any(|item| item.agent_id == owner_agent
            && item.kind == opensui_protocol::AttentionKind::BuildBlocker),
        "archiving the anchor must keep the open owner alert"
    );
}

#[tokio::test]
async fn malformed_invocation_context_converges_to_fail_closed_with_one_alert() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let owner_agent = create_gate_operator(&engine, &tmp, "malformed-owner").await;
    let playbook = engine
        .create_playbook("malformed-context", "malformed-context", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Corrupt the stored context permanently: malformed JSON must not poison recovery.
    sqlx::query("UPDATE playbook_runs SET invocation_context_json = '{not json' WHERE id = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        status, "FAILED",
        "malformed context must converge to fail-closed, not wedge"
    );
    let alerts: Vec<(String,)> = sqlx::query_as(
        "SELECT agent_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(alerts.len(), 1, "exactly one owner alert");
    assert_eq!(
        alerts[0].0, owner_agent,
        "agents-table fallback is not poisoned"
    );
}

#[tokio::test]
async fn only_archived_agents_remain_still_raise_owner_alert() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let archived = create_gate_operator(&engine, &tmp, "archived-only").await;
    let playbook = engine
        .create_playbook("archived-only-crash", "archived-only-crash", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Archive every agent: no visible agents remain, but the alert must still be addressed.
    sqlx::query("UPDATE agents SET hidden_at = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let alerts: Vec<(String,)> = sqlx::query_as(
        "SELECT agent_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts.len(),
        1,
        "archived-only installations still get exactly one alert"
    );
    assert_eq!(
        alerts[0].0, archived,
        "the alert falls back to the existing archived agent"
    );
    let open_items = db.list_open_attention_items().await.unwrap();
    assert!(
        open_items
            .iter()
            .any(|item| item.kind == opensui_protocol::AttentionKind::BuildBlocker),
        "the alert is listed regardless of agent visibility"
    );
}

#[tokio::test]
async fn malformed_context_ready_work_converges_failed_one_alert_zero_replacement_drivers() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let owner_agent = create_gate_operator(&engine, &tmp, "malformed-ready-owner").await;
    let playbook = engine
        .create_playbook("malformed-ready", "malformed-ready", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Poison the context, reset the node to unstarted READY work, and revive a driver row.
    sqlx::query("UPDATE playbook_runs SET invocation_context_json = '{not json' WHERE id = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_remove(json_set(checkpoint_json, '$.node_states.verify.status','READY', '$.node_states.verify.attempts',0), '$.node_states.verify.started_at'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='PENDING', run_after=datetime('now') WHERE kind='PLAYBOOK_ADVANCE' AND json_extract(payload_json,'$.run_id') = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    deliver_advance_now(&engine, &db).await;

    // Permanent condition: first delivery converges to FAILED with exactly one alert.
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        status, "FAILED",
        "malformed context must fail closed on first delivery"
    );
    let alerts: Vec<(String,)> = sqlx::query_as(
        "SELECT agent_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts.len(),
        1,
        "exactly one owner alert, got {}",
        alerts.len()
    );
    assert_eq!(alerts[0].0, owner_agent);
    // Zero replacement drivers: no active rows, and no FAILED row beside a nonterminal run.
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING') AND json_extract(payload_json,'$.run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(active, 0, "no replacement driver may be enqueued");
    let invariant_violations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects o JOIN playbook_runs r ON json_extract(o.payload_json,'$.run_id') = r.id WHERE o.kind='PLAYBOOK_ADVANCE' AND o.status='FAILED' AND r.status NOT IN ('COMPLETED','FAILED','CANCELLED')",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        invariant_violations, 0,
        "invariant: never a FAILED driver row beside a live run"
    );
}

#[tokio::test]
async fn exhaustion_real_path_atomic_fenced_and_never_replaces_driver() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let owner_agent = create_gate_operator(&engine, &tmp, "exhaustion-real-owner").await;
    let playbook = engine
        .create_playbook("exhaustion-real", "exhaustion-real", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Undecodable checkpoint: every real delivery errors, driving genuine retry exhaustion.
    sqlx::query("UPDATE playbook_runs SET checkpoint_json='{corrupt', status='RUNNING' WHERE id=?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='PENDING', attempts=0, run_after=datetime('now') WHERE kind='PLAYBOOK_ADVANCE' AND json_extract(payload_json,'$.run_id') = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();

    // Drive the real outbox path repeatedly: claim -> driver error -> settle_outbox_result.
    for _ in 0..8 {
        let claimed: Option<(String, i64)> = sqlx::query_as(
            "SELECT id, attempts FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id') = ?",
        )
        .bind(&run_id)
        .fetch_optional(db.pool())
        .await
        .unwrap();
        if claimed.is_none() {
            break;
        }
        deliver_advance_now(&engine, &db).await;
        sqlx::query("UPDATE outbox_effects SET run_after=datetime('now') WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'")
            .execute(db.pool())
            .await
            .unwrap();
    }

    let (run_status, row_status): (String, String) = sqlx::query_as(
        "SELECT status, (SELECT status FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND json_extract(payload_json,'$.run_id') = ? ORDER BY updated_at DESC LIMIT 1) FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        run_status, "FAILED",
        "undecodable checkpoint converges to terminal failure"
    );
    assert_eq!(
        row_status, "FAILED",
        "the exhausted row is FAILED only alongside the terminal run"
    );
    let alerts: Vec<(String,)> = sqlx::query_as(
        "SELECT agent_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts.len(),
        1,
        "exactly one owner alert through the real path, got {}",
        alerts.len()
    );
    assert_eq!(alerts[0].0, owner_agent);
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status IN ('PENDING','RUNNING') AND json_extract(payload_json,'$.run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(active, 0, "no replacement driver is ever enqueued");
}

#[tokio::test]
async fn dangling_context_thread_does_not_block_owner_alert() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let owner_agent = create_gate_operator(&engine, &tmp, "dangling-thread-owner").await;
    let playbook = engine
        .create_playbook("dangling-thread", "dangling-thread", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": owner_agent,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Point the durable context at a thread that does not exist: the FK must never
    // roll back the settlement — the validated agent keeps the alert with thread NULL.
    sqlx::query(
        "UPDATE playbook_runs SET invocation_context_json = json_set(invocation_context_json, '$.thread_id', 'thread_dangling') WHERE id = ?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        status, "FAILED",
        "the settlement must not roll back forever"
    );
    let alerts: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT agent_id, thread_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts.len(),
        1,
        "exactly one alert despite the dangling thread"
    );
    assert_eq!(
        alerts[0].0, owner_agent,
        "the validated context agent keeps the alert"
    );
    assert_eq!(
        alerts[0].1, None,
        "the dangling thread is nulled, never blocking the FK"
    );
}

#[tokio::test]
async fn archived_context_agent_with_dangling_thread_still_gets_alert() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let archived = create_gate_operator(&engine, &tmp, "archived-dangling").await;
    let playbook = engine
        .create_playbook("arch-dangle", "arch-dangle", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": archived,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Archived context agent + dangling context thread + no visible recipient at all.
    sqlx::query(
        "UPDATE playbook_runs SET invocation_context_json = json_set(invocation_context_json, '$.thread_id', 'thread_dangling') WHERE id = ?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET hidden_at = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc'), status='RUNNING' WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE'")
        .execute(db.pool())
        .await
        .unwrap();

    engine.reconcile_playbook_crash_recovery().await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        status, "FAILED",
        "recovery must not repeat forever on the dangling FK"
    );
    let alerts: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT agent_id, thread_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(alerts.len(), 1, "exactly one alert");
    assert_eq!(
        alerts[0].0, archived,
        "archived context agent is the recipient"
    );
    assert_eq!(alerts[0].1, None, "dangling thread validated to NULL");
}

#[tokio::test]
async fn stale_reclaimed_driver_cannot_mutate_run_in_normal_settlement() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id = start_gate_verify_run(&engine, &tmp, "stale-fence", sleep_command(30), 1).await;
    let attention_id: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(
            &attention_id,
            &json!({"choice":"Approve"}),
            "opensui-owner",
        )
        .await
        .unwrap();
    // Simulate: attempt-2 delivery claimed the row, its lease was reaped and the row
    // reclaimed as attempt 3. The stale attempt-2 delivery must fail fenced before
    // mutating anything.
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.verify.status','RUNNING', '$.node_states.verify.attempts',1, '$.node_states.verify.claim_token','pbc:boot_dead:delivery:abc') WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='RUNNING', attempts=3 WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id') = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    let row_id: String = sqlx::query_scalar("SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='RUNNING' AND json_extract(payload_json,'$.run_id') = ?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let stale_effect = opensui_protocol::OutboxEffect {
        id: row_id,
        kind: opensui_protocol::OutboxKind::PlaybookAdvance,
        payload: json!({ "run_id": run_id }),
        status: "RUNNING".to_string(),
        attempts: 2,
        run_after: chrono::Utc::now(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        idempotency_key: None,
        last_error: None,
    };
    let result = engine.run_claimed_outbox_effect(&stale_effect).await;
    // The stale delivery must not fail the run closed: either it errors fenced or it
    // harmlessly reschedules — the RUNNING node state must survive unmolested.
    let _ = result;
    let node_status: String = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    // The dead foreign-boot claim may legitimately be failed closed by the CURRENT
    // owner — but never by the stale attempt. Since the stale delivery is fenced out
    // before scanning, the node must still be RUNNING here.
    assert_eq!(
        node_status, "RUNNING",
        "the stale attempt-2 delivery must not mutate the run"
    );
}

#[tokio::test]
async fn finish_outbox_claim_reports_claim_loss_as_control_flow_not_error() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let _ = engine;
    // A row that is DONE cannot be settled again: zero rows affected is reported as
    // the explicit ClaimLost control-flow outcome — never an error, never a retry,
    // nothing marked failed.
    sqlx::query(
        "INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key) VALUES ('obx_claimloss', 'PLAYBOOK_ADVANCE', '{\"run_id\":\"r\"}', 'DONE', 1, datetime('now'), datetime('now'), datetime('now'), 'claimloss-test')",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let effect = opensui_protocol::OutboxEffect {
        id: "obx_claimloss".to_string(),
        kind: opensui_protocol::OutboxKind::PlaybookAdvance,
        payload: json!({ "run_id": "r" }),
        status: "RUNNING".to_string(),
        attempts: 1,
        run_after: chrono::Utc::now(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        idempotency_key: None,
        last_error: None,
    };
    let settlement = db.finish_outbox_claim(&effect, None, None).await;
    assert_eq!(
        settlement.unwrap(),
        opensui_db::ClaimSettlement::ClaimLost,
        "zero-row settlement must be the explicit ClaimLost outcome, not an error"
    );
    // A live exact claim still settles normally.
    sqlx::query(
        "INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key) VALUES ('obx_claimheld', 'PLAYBOOK_GATE_RECONCILE', '{}', 'RUNNING', 2, datetime('now'), datetime('now'), datetime('now'), 'claimheld-test')",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let held = opensui_protocol::OutboxEffect {
        id: "obx_claimheld".to_string(),
        kind: opensui_protocol::OutboxKind::PlaybookGateReconcile,
        payload: json!({}),
        status: "RUNNING".to_string(),
        attempts: 2,
        run_after: chrono::Utc::now(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        idempotency_key: None,
        last_error: None,
    };
    let settled = db.finish_outbox_claim(&held, None, None).await.unwrap();
    assert_eq!(settled, opensui_db::ClaimSettlement::Settled);
}

#[tokio::test]
async fn minimal_escalation_addresses_context_agent_and_sets_finished_at() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let older = create_gate_operator(&engine, &tmp, "minimal-older").await;
    let context_agent = create_gate_operator(&engine, &tmp, "minimal-context").await;
    let _ = older;
    let playbook = engine
        .create_playbook("minimal-escalation", "minimal-escalation", "# verify\n")
        .await
        .unwrap();
    let ir = json!({
        "id": playbook.id,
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
    });
    let response = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": context_agent,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = response["run_id"].as_str().unwrap().to_string();
    // Archive both agents so the minimal escalation must use the archived chain —
    // the context agent outranks even the oldest archived agent.
    sqlx::query("UPDATE agents SET hidden_at = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db.pool())
        .await
        .unwrap();
    // Undecodable checkpoint → minimal escalation through the real outbox path.
    sqlx::query("UPDATE playbook_runs SET checkpoint_json='{corrupt', status='RUNNING' WHERE id=?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='PENDING', attempts=0, run_after=datetime('now') WHERE kind='PLAYBOOK_ADVANCE' AND json_extract(payload_json,'$.run_id') = ?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    for _ in 0..8 {
        let claimed: Option<(String,)> = sqlx::query_as(
            "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id') = ?",
        )
        .bind(&run_id)
        .fetch_optional(db.pool())
        .await
        .unwrap();
        if claimed.is_none() {
            break;
        }
        deliver_advance_now(&engine, &db).await;
        sqlx::query("UPDATE outbox_effects SET run_after=datetime('now') WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING'")
            .execute(db.pool())
            .await
            .unwrap();
    }

    let (status, finished_at): (String, Option<String>) =
        sqlx::query_as("SELECT status, finished_at FROM playbook_runs WHERE id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "FAILED");
    assert!(
        finished_at.is_some(),
        "the terminal direct update must set finished_at"
    );
    let alerts: Vec<(String,)> = sqlx::query_as(
        "SELECT agent_id FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts.len(),
        1,
        "exactly one alert from minimal escalation, got {}",
        alerts.len()
    );
    assert_eq!(
        alerts[0].0, context_agent,
        "the context agent outranks the oldest archived agent"
    );
}

// ---------- round 15: lease loss is a driver-abort; claim loss is control flow ----------

/// Force-reap a RUNNING advance row to PENDING (the compressed visibility-timeout race).
async fn force_reap_advance_row(db: &Database, effect_id: &str) {
    sqlx::query("UPDATE outbox_effects SET status='PENDING', run_after='2000-01-01T00:00:00Z' WHERE id=? AND status='RUNNING'")
        .bind(effect_id)
        .execute(db.pool())
        .await
        .unwrap();
}

async fn advance_effect_id_for_run(db: &Database, run_id: &str) -> String {
    sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND json_extract(payload_json,'$.run_id') = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(run_id)
    .fetch_one(db.pool())
    .await
    .unwrap()
}

async fn approve_gate_and_claim(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
    run_id: &str,
) -> (String, opensui_protocol::OutboxEffect) {
    let attention: String = sqlx::query_scalar(
        "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    let effect_id = advance_effect_id_for_run(db, run_id).await;
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    (effect_id, claim)
}

async fn wait_for_node_claim_token(db: &Database, run_id: &str, node: &str) {
    let query = format!(
        "SELECT json_extract(checkpoint_json,'$.node_states.{node}.claim_token') FROM playbook_runs WHERE id=?"
    );
    let mut claimed = false;
    for _ in 0..240 {
        let token: Option<String> = sqlx::query_scalar(&query)
            .bind(run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
        if token.is_some() {
            claimed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(claimed, "first delivery never claimed {node}");
}

async fn node_status(db: &Database, run_id: &str, node: &str) -> String {
    let query = format!(
        "SELECT json_extract(checkpoint_json,'$.node_states.{node}.status') FROM playbook_runs WHERE id=?"
    );
    sqlx::query_scalar(&query)
        .bind(run_id)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visibility_redelivery_live_owner_converges_without_error() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id = start_gate_verify_run(&engine, &tmp, "vis-redeliver", sleep_command(1), 1).await;
    let (effect_id, first_claim) = approve_gate_and_claim(&engine, &db, &run_id).await;
    let first_engine = engine.clone();
    let first =
        tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&first_claim).await });
    wait_for_node_claim_token(&db, &run_id, "verify").await;

    // The compressed visibility race: the live first owner's row is reaped and reclaimed.
    force_reap_advance_row(&db, &effect_id).await;
    let second = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    // The blocked redelivery reschedules the row and returns without error.
    engine.run_claimed_outbox_effect(&second).await.unwrap();

    let first_result = tokio::time::timeout(std::time::Duration::from_secs(8), first)
        .await
        .expect("first owner must finish")
        .expect("first owner task must not panic");
    assert!(
        first_result.is_ok(),
        "the superseded live owner must converge with no error: {first_result:?}"
    );
    // The first owner's step commit was fenced on the exact outbox claim: its finished
    // command result was never committed, so the node is not COMPLETED.
    assert_ne!(
        node_status(&db, &run_id, "verify").await,
        "COMPLETED",
        "a superseded owner must never commit its step result"
    );

    // The rescheduled row is deliverable after the first owner releases ownership: the
    // newer generation classifies the interrupted node honestly and settles the row.
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let third = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    engine.run_claimed_outbox_effect(&third).await.unwrap();

    let (run_status, run_error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM playbook_runs WHERE id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        run_status, "FAILED",
        "the interrupted node must be classified honestly"
    );
    let error = run_error.unwrap_or_default();
    assert!(
        error.contains("interrupted before completion"),
        "honest interrupted classification, got: {error}"
    );
    assert_eq!(node_status(&db, &run_id, "verify").await, "FAILED");
    let alerts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER' AND json_extract(context_json,'$.playbook_run_id') = ?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        alerts, 1,
        "exactly one owner alert for the interrupted attempt"
    );
    let row_status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id=?")
        .bind(&effect_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        row_status, "DONE",
        "the driver row converges instead of starving"
    );
}

fn gate_then_parallel_verify_ir(id: &str) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "a_slow": {
                "id": "a_slow",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [sleep_command(1)] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            },
            "b_fast": {
                "id": "b_fast",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [success_command()] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [
            { "from_node": "gate", "from_port": "decision", "to_node": "a_slow", "to_port": "decision" },
            { "from_node": "gate", "from_port": "decision", "to_node": "b_fast", "to_port": "decision" }
        ]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_redelivery_not_starved_after_owner_finishes() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "r15-liveness-operator").await;
    let playbook = engine
        .create_playbook("r15-driver-liveness", "driver liveness", "# probe\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_parallel_verify_ir(&playbook.id),
                "agent_id": agent,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let (effect_id, first_claim) = approve_gate_and_claim(&engine, &db, &run_id).await;
    let first_engine = engine.clone();
    let first =
        tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&first_claim).await });
    wait_for_node_claim_token(&db, &run_id, "a_slow").await;

    // Force the visibility race while the first owner is live. The blocked redelivery
    // must only release the row to the future; it must not steal work or DONE it.
    force_reap_advance_row(&db, &effect_id).await;
    let second = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    engine.run_claimed_outbox_effect(&second).await.unwrap();
    let (status_after_second, attempts_after_second): (String, i64) =
        sqlx::query_as("SELECT status, attempts FROM outbox_effects WHERE id=?")
            .bind(&effect_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        status_after_second, "PENDING",
        "blocked redelivery must reschedule the same row"
    );
    assert_eq!(
        attempts_after_second, second.attempts as i64,
        "blocked redelivery keeps the claim generation"
    );
    assert_eq!(node_status(&db, &run_id, "a_slow").await, "RUNNING");
    assert_eq!(
        node_status(&db, &run_id, "b_fast").await,
        "READY",
        "blocked redelivery executed parallel work"
    );

    // The superseded owner finishes without error; its fenced commits write nothing.
    let first_result = tokio::time::timeout(std::time::Duration::from_secs(8), first)
        .await
        .expect("first owner must finish")
        .expect("first owner task must not panic");
    assert!(
        first_result.is_ok(),
        "first owner failed: {}",
        first_result
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    );
    assert_ne!(
        node_status(&db, &run_id, "a_slow").await,
        "COMPLETED",
        "the superseded owner's results are never committed"
    );

    // The row is deliverable after ownership is released: a later owner classifies the
    // interrupted node honestly and settles DONE instead of starvation-looping.
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let third = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    engine.run_claimed_outbox_effect(&third).await.unwrap();
    let row_status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id=?")
        .bind(&effect_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        row_status, "DONE",
        "the driver row settles instead of starving"
    );
    let run_status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        run_status, "FAILED",
        "interrupted work is classified honestly, never silently completed"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn passive_successful_effect_claim_loss_is_benign_without_warning() {
    // Capture tracing output on this thread: claim loss must log at debug level only.
    #[derive(Clone)]
    struct LogCapture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for LogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let capture = LogCapture(std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    // A genuinely successful no-op execution: reconciling a real pending unexpired gate
    // returns Ok with nothing to apply. The row is reaped before settlement, so the
    // exact-claim write matches zero rows — a designed benign outcome, not an error.
    let gate_run =
        start_gate_verify_run(&engine, &tmp, "passive-claim-loss", success_command(), 1).await;
    let gate_id: String =
        sqlx::query_scalar("SELECT id FROM playbook_gate_instances WHERE run_id = ?")
            .bind(&gate_run)
            .fetch_one(db.pool())
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at, idempotency_key) VALUES ('obx_passive_loss', 'PLAYBOOK_GATE_RECONCILE', ?, 'PENDING', 0, '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z', 'passive-loss-test')",
    )
    .bind(json!({ "gate_instance_id": gate_id }).to_string())
    .execute(db.pool())
    .await
    .unwrap();
    let claim = db
        .claim_due_outbox_by_id("obx_passive_loss")
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='PENDING', run_after='2000-01-01T00:00:00Z' WHERE id='obx_passive_loss' AND status='RUNNING'")
        .execute(db.pool())
        .await
        .unwrap();
    let result = engine.run_claimed_outbox_effect(&claim).await;
    assert!(
        result.is_ok(),
        "passive claim loss on the success path must not error: {result:?}"
    );
    let status: String =
        sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id='obx_passive_loss'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "PENDING", "the lost claim is never falsely settled");
    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).to_string();
    assert!(
        !logs.contains("WARN") && !logs.contains("ERROR"),
        "claim loss must not produce warning-level noise, got logs: {logs}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lease_loss_before_command_commits_no_step_outcome() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "lease-loss-pre-operator").await;
    let playbook = engine
        .create_playbook("r15-lease-loss-pre", "lease loss pre", "# probe\n")
        .await
        .unwrap();
    let marker = tmp.path().join("lease-loss-marker");
    let ir = json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "verify": {
                "id": "verify",
                "kind": { "type": "closed_loop_verify", "config": { "commands": [sleep_command(1), touch_command(&marker)] } },
                "input_ports": [{ "name": "decision", "port_type": "json" }],
                "output_ports": [{ "name": "evidence", "port_type": "report" }]
            }
        },
        "edges": [{ "from_node": "gate", "from_port": "decision", "to_node": "verify", "to_port": "decision" }]
    });
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": agent,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let (effect_id, first_claim) = approve_gate_and_claim(&engine, &db, &run_id).await;
    let first_engine = engine.clone();
    let first =
        tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&first_claim).await });
    wait_for_node_claim_token(&db, &run_id, "verify").await;
    // The lease is lost while the first command runs: the pre-command fence must abort
    // the driver before the second command starts — no side effect, no outcome.
    force_reap_advance_row(&db, &effect_id).await;

    let first_result = tokio::time::timeout(std::time::Duration::from_secs(8), first)
        .await
        .expect("first owner must finish")
        .expect("first owner task must not panic");
    assert!(
        first_result.is_ok(),
        "driver-abort is not an error: {first_result:?}"
    );
    assert!(
        !marker.exists(),
        "the second command never started after the lease was lost"
    );
    let status = node_status(&db, &run_id, "verify").await;
    assert_eq!(
        status, "RUNNING",
        "no step outcome is committed for a lease-lost driver, got {status}"
    );

    // The newer generation classifies the interrupted node honestly.
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert_eq!(node_status(&db, &run_id, "verify").await, "FAILED");
    let run_error: Option<String> =
        sqlx::query_scalar("SELECT error FROM playbook_runs WHERE id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert!(
        run_error
            .unwrap_or_default()
            .contains("interrupted before completion"),
        "the interrupted node is classified honestly"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_finishing_after_claim_loss_is_never_committed() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id = start_gate_verify_run(&engine, &tmp, "late-finish", sleep_command(1), 1).await;
    let (effect_id, first_claim) = approve_gate_and_claim(&engine, &db, &run_id).await;
    let first_engine = engine.clone();
    let first =
        tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&first_claim).await });
    wait_for_node_claim_token(&db, &run_id, "verify").await;
    // The only command already passed the pre-command fence; the lease is lost while it
    // runs. The command finishes legitimately, but the commit fence must refuse it.
    force_reap_advance_row(&db, &effect_id).await;

    let first_result = tokio::time::timeout(std::time::Duration::from_secs(8), first)
        .await
        .expect("first owner must finish")
        .expect("first owner task must not panic");
    assert!(
        first_result.is_ok(),
        "driver-abort is not an error: {first_result:?}"
    );
    let status = node_status(&db, &run_id, "verify").await;
    assert_eq!(
        status, "RUNNING",
        "a command that finishes after claim loss is never committed, got {status}"
    );

    // Recovery classifies the interrupted node honestly and converges the run.
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert_eq!(node_status(&db, &run_id, "verify").await, "FAILED");
    let run_status: String = sqlx::query_scalar("SELECT status FROM playbook_runs WHERE id=?")
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(run_status, "FAILED");
}

fn gate_then_delegated_ir(id: &str) -> Value {
    json!({
        "id": id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {
                "id": "gate",
                "kind": { "type": "human_gate", "config": { "card": "review" } },
                "output_ports": [{ "name": "decision", "port_type": "json" }]
            },
            "work": {
                "id": "work",
                "kind": { "type": "delegated_agents", "config": {} },
                "input_ports": [{ "name": "decision", "port_type": "json" }]
            }
        },
        "edges": [{ "from_node": "gate", "from_port": "decision", "to_node": "work", "to_port": "decision" }]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_side_effect_cannot_be_created_after_exact_lease_loss() {
    // The compressed visibility race at the delegated-spawn boundary: the exact lease is
    // reaped inside one write transaction that proves no delegated task exists yet. The
    // spawn's publish transaction verifies the same claim inside its own write
    // transaction, so the writes serialize: either the reap commits first (no child is
    // ever created) or the task publishes first (the reaper observes it and the
    // iteration is unattained). There is no window for an orphaned side effect.
    let mut attained = false;
    for iteration in 0..16 {
        let tmp = tempfile::tempdir().unwrap();
        let (engine, db) = engine_file_fixture(&tmp).await;
        let agent = create_gate_operator(&engine, &tmp, &format!("r16-fence-{iteration}")).await;
        let parent = db
            .create_thread(
                &agent,
                None,
                RelationshipToParent::Root,
                "playbook parent",
                RuntimeInstructionsProfile::Orchestrator,
                AccessPolicy::AskFirst,
                "mock",
                "mock-model",
                "high",
                Some(tmp.path().to_string_lossy().as_ref()),
                Some(tmp.path().to_string_lossy().as_ref()),
                None,
            )
            .await
            .unwrap();
        let playbook = engine
            .create_playbook(
                &format!("r16-fence-{iteration}"),
                "delegated fence probe",
                "# probe\n",
            )
            .await
            .unwrap();
        let run = engine
            .run_playbook(
                &playbook.id,
                &json!({
                    "ir": gate_then_delegated_ir(&playbook.id),
                    "agent_id": agent,
                    "thread_id": parent.id,
                    "repo_path": tmp.path(),
                }),
            )
            .await
            .unwrap();
        let run_id = run["run_id"].as_str().unwrap().to_string();
        let attention: String = sqlx::query_scalar(
            "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        engine
            .resolve_playbook_gate_attention(
                &attention,
                &json!({"choice":"Approve"}),
                "opensui-owner",
            )
            .await
            .unwrap();
        let effect_id: String = sqlx::query_scalar(
            "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
            .bind(&effect_id)
            .execute(db.pool())
            .await
            .unwrap();
        let first = db
            .claim_due_outbox_by_id(&effect_id)
            .await
            .unwrap()
            .unwrap();
        let first_attempts = first.attempts as i64;
        let first_engine = engine.clone();
        let driver =
            tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&first).await });
        let step_key = format!("{run_id}:work:1");
        let token_query = "SELECT json_extract(checkpoint_json,'$.node_states.work.claim_token') FROM playbook_runs WHERE id=?";
        let mut reaped_before_spawn = false;
        for _ in 0..2000 {
            let token: Option<String> = sqlx::query_scalar(token_query)
                .bind(&run_id)
                .fetch_one(db.pool())
                .await
                .unwrap();
            if token.is_some() {
                let mut tx = db.pool().begin_with("BEGIN IMMEDIATE").await.unwrap();
                let existing: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id=?",
                )
                .bind(&parent.id)
                .bind(&step_key)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                if existing != 0 {
                    drop(tx);
                    break;
                }
                let written = sqlx::query(
                    "UPDATE outbox_effects SET status='PENDING', run_after='2000-01-01T00:00:00Z' WHERE id=? AND status='RUNNING' AND attempts=?",
                )
                .bind(&effect_id)
                .bind(first_attempts)
                .execute(&mut *tx)
                .await
                .unwrap();
                if written.rows_affected() == 1 {
                    tx.commit().await.unwrap();
                    reaped_before_spawn = true;
                    break;
                }
                drop(tx);
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        if !reaped_before_spawn {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), driver).await;
            continue;
        }
        attained = true;
        let finished = tokio::time::timeout(std::time::Duration::from_secs(8), driver)
            .await
            .expect("first driver must finish")
            .expect("first driver must not panic");
        assert!(
            finished.is_ok(),
            "superseded driver converges without error: {finished:?}"
        );
        let created_after_loss: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id=?",
        )
        .bind(&parent.id)
        .bind(&step_key)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(
            created_after_loss,
            0,
            "the exact lease was reaped while no delegated task existed; the stale owner must never create the child side effect"
        );
        let orphan_threads: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM threads WHERE parent_thread_id=?")
                .bind(&parent.id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        let orphan_intents: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM outbox_effects WHERE kind='START_TURN' AND json_extract(payload_json,'$.delegated_task_id') IS NOT NULL",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(
            orphan_threads, 0,
            "no orphaned child thread may be committed either"
        );
        assert_eq!(
            orphan_intents, 0,
            "no runnable START_TURN intent may be committed either"
        );
        break;
    }
    assert!(
        attained,
        "probe never established the reaped-before-spawn precondition"
    );
}

// ---------------------------------------------------------------------------
// Round 17: crash-atomic delegated node side effects, evidence fencing,
// legacy fail-closed reconciliation.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_node_commits_side_effects_atomically_and_child_runs_via_outbox() {
    // Positive real-path proof: after the advance driver completes, the node is
    // COMPLETED and the child thread, delegated task, and START_TURN intent all
    // exist with consistent ids — they were inserted in the same fenced
    // transaction. The child then runs strictly via the outbox.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "r17-atomic-operator").await;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "playbook parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();
    let playbook = engine
        .create_playbook("r17-atomic", "atomic spawn", "# probe\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_delegated_ir(&playbook.id),
                "agent_id": agent,
                "thread_id": parent.id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let attention: String =
        sqlx::query_scalar("SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    deliver_advance_now(&engine, &db).await;

    let node_status: String = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.work.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        node_status, "COMPLETED",
        "the delegated node must complete through the real path"
    );

    let step_key = format!("{run_id}:work:1");
    let tasks: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, child_thread_id FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id=?",
    )
    .bind(&parent.id)
    .bind(&step_key)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(tasks.len(), 1, "exactly one delegated task must exist");
    let (task_id, child_thread_id) = &tasks[0];

    let thread_exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM threads WHERE id=? AND parent_thread_id=?")
            .bind(child_thread_id)
            .bind(&parent.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        thread_exists, 1,
        "the child thread must exist and be parented correctly"
    );

    let start_rows: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM outbox_effects WHERE kind='START_TURN' AND json_extract(payload_json,'$.delegated_task_id')=?",
    )
    .bind(task_id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        start_rows.len(),
        1,
        "exactly one START_TURN intent must exist for the child"
    );

    // The child runs strictly via the outbox: claim the START_TURN and the
    // delegation driver must pick the task up from durable state alone.
    let start_id = &start_rows[0].0;
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(start_id)
        .execute(db.pool())
        .await
        .unwrap();
    let start_claim = db.claim_due_outbox_by_id(start_id).await.unwrap().unwrap();
    let _ = engine.run_claimed_outbox_effect(&start_claim).await;
    let mut progressed = false;
    for _ in 0..60 {
        let messages: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM thread_messages WHERE thread_id=?")
                .bind(child_thread_id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        let work_state: String =
            sqlx::query_scalar("SELECT work_state FROM delegated_tasks WHERE id=?")
                .bind(task_id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        if messages > 0 || work_state != "working" {
            progressed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        progressed,
        "the delegated child must execute strictly via the outbox after the atomic commit"
    );

    // Canonical parity: the playbook child emits the same projections, event, and
    // audit record as a canonical spawn.
    // (The parent work_state projection itself is timing-sensitive — the echo child
    // can complete and wake the parent before we could read it — so parity is proven
    // through the durable event and audit rows instead.)
    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orchestration_events WHERE event_type='delegation.created' AND thread_id=?",
    )
    .bind(&parent.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        events, 1,
        "the delegation.created event must be emitted exactly once"
    );
    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action='delegate.create' AND target_id=?",
    )
    .bind(task_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        audits, 1,
        "the delegate.create audit record must exist exactly once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_parent_yields_workspace_only_playbook_child() {
    // Prompt Is Not Policy: a Plan-mode parent's playbook delegated child must inherit
    // the canonical effective ceiling — WORKSPACE_ONLY — never the parent's raw
    // ASK_FIRST ceiling.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "r18-plan-operator").await;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "plan parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE threads SET interaction_mode='plan' WHERE id=?")
        .bind(&parent.id)
        .execute(db.pool())
        .await
        .unwrap();
    let playbook = engine
        .create_playbook("r18-plan-ceiling", "plan ceiling", "# probe\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_delegated_ir(&playbook.id),
                "agent_id": agent,
                "thread_id": parent.id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let attention: String =
        sqlx::query_scalar("SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    deliver_advance_now(&engine, &db).await;
    let ceiling: String = sqlx::query_scalar(
        "SELECT t.permission_ceiling FROM threads t JOIN delegated_tasks d ON d.child_thread_id=t.id WHERE d.parent_thread_id=?",
    )
    .bind(&parent.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        ceiling, "WORKSPACE_ONLY",
        "a Plan-mode parent's child must never exceed WORKSPACE_ONLY, got {ceiling}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_children_never_exceed_max_concurrent_children() {
    // The concurrency ceiling is re-checked inside the write transaction: with one
    // active child already committed and a ceiling of 1, the playbook spawn must fail
    // honestly with no second child created.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let mut request = CreateAgentRequest {
        name: "r18-concurrency-operator".into(),
        role_title: "Operator".into(),
        execution_role: ExecutionRole::Orchestrator,
        workspace_path: tmp.path().to_string_lossy().to_string(),
        standing_instructions: String::new(),
        droplet_config: SuiDropletConfig::default(),
        primary_provider: "mock".into(),
        primary_provider_instance_id: None,
        primary_model: "mock-model".into(),
        reasoning_effort: "high".into(),
        backup_models: vec![],
        delegation_policy: Default::default(),
        access_policy: AccessPolicy::AskFirst,
        busy_message_mode: BusyMessageMode::Queue,
        handoff_token_cap: 8000,
        auto_compact_threshold_pct: 75,
        target_environment_id: None,
    };
    request.delegation_policy.max_concurrent_children = 1;
    let agent = engine.create_agent(request).await.unwrap().id;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "concurrency parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();
    // One already-active child occupies the single slot.
    let existing_child = db
        .create_thread(
            &agent,
            Some(&parent.id),
            RelationshipToParent::Subagent,
            "existing child",
            RuntimeInstructionsProfile::Worker,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
            None,
        )
        .await
        .unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO delegated_tasks (
            id, client_request_id, parent_thread_id, child_thread_id, role, title,
            task_prompt, provider, model, isolation, target_paths_json, verify_command, max_retries,
            retry_count, output_schema_json, work_state, created_at, updated_at
        ) VALUES ('tsk_existing', NULL, ?, ?, 'general', 'existing', 'work', 'mock', 'mock-model', 'shared', '[]', NULL, 0, 0, NULL, 'working', ?, ?)",
    )
    .bind(&parent.id)
    .bind(&existing_child.id)
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();

    let playbook = engine
        .create_playbook("r18-concurrency", "concurrency ceiling", "# probe\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_delegated_ir(&playbook.id),
                "agent_id": agent,
                "thread_id": parent.id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let attention: String =
        sqlx::query_scalar("SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    deliver_advance_now(&engine, &db).await;
    let children: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM delegated_tasks WHERE parent_thread_id=? AND work_state='working'",
    )
    .bind(&parent.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(children, 1, "the ceiling of 1 must never be exceeded");
    let node_status: String = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.work.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        node_status, "FAILED",
        "the over-ceiling spawn must fail the node honestly"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_evidence_never_committed_after_exact_lease_loss() {
    // Round-17 probe: a verify command that finishes after the exact lease was
    // reaped must commit neither its node result nor any verification evidence.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let run_id =
        start_gate_verify_run(&engine, &tmp, "r17-evidence-fence", sleep_command(1), 1).await;
    let attention: String =
        sqlx::query_scalar("SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    let attempts = claim.attempts as i64;
    let first_engine = engine.clone();
    let driver = tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&claim).await });
    let mut reaped = false;
    for _ in 0..2000 {
        let token: Option<String> = sqlx::query_scalar(
            "SELECT json_extract(checkpoint_json,'$.node_states.verify.claim_token') FROM playbook_runs WHERE id=?",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        if token.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let written = sqlx::query(
                "UPDATE outbox_effects SET status='PENDING', run_after='2000-01-01T00:00:00Z' WHERE id=? AND status='RUNNING' AND attempts=?",
            )
            .bind(&effect_id)
            .bind(attempts)
            .execute(db.pool())
            .await
            .unwrap();
            reaped = written.rows_affected() == 1;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert!(
        reaped,
        "must reap the exact claim while the command is in flight"
    );
    let finished = tokio::time::timeout(std::time::Duration::from_secs(8), driver)
        .await
        .expect("driver must finish")
        .expect("driver must not panic");
    assert!(
        finished.is_ok(),
        "lease loss is a quiet driver abort: {finished:?}"
    );
    let node_status: String = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.verify.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        node_status, "RUNNING",
        "the node result itself is fenced out"
    );
    let evidence_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM verification_runs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        evidence_rows, 0,
        "no verification evidence row may be committed without its node result"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_waiting_gate_without_inferable_scope_fails_closed() {
    // Round-17 probe: a pre-correlation WAITING_HUMAN run with no thread or
    // invocation context in a multi-agent install cannot be resumed safely.
    // The reconciler must terminal-fail it with an honest reason and exactly
    // one owner-visible alert — never skip it silently.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let _first = create_gate_operator(&engine, &tmp, "r17-legacy-first").await;
    let _second = create_gate_operator(&engine, &tmp, "r17-legacy-second").await;
    let playbook = engine
        .create_playbook("r17-legacy-no-scope", "legacy no scope", "# legacy\n")
        .await
        .unwrap();
    let ir: PlaybookIr = serde_json::from_value(json!({
        "id": playbook.id,
        "version": "1",
        "inputs": [],
        "nodes": {
            "gate": {"id":"gate","kind":{"type":"human_gate","config":{"card":"legacy"}},"output_ports":[{"name":"decision","port_type":"json"}]}
        },
        "edges": []
    }))
    .unwrap();
    let now = chrono::Utc::now();
    let (mut run, _) = PlaybookRun::start(ir, Default::default(), now).unwrap();
    run.status = opensui_missions::PlaybookRunStatus::WaitingHuman;
    let state = run.node_states.get_mut("gate").unwrap();
    state.status = PlaybookNodeStatus::WaitingHuman;
    state.attempts = 1;
    state.started_at = Some(now);
    let checkpoint = run.checkpoint(now).unwrap();
    sqlx::query(
        "INSERT INTO playbook_runs (
            id, mission_id, thread_id, playbook_id, playbook_version, ir_json, inputs_json,
            status, checkpoint_json, outputs_json, error, started_at, finished_at, created_at, updated_at,
            invocation_context_json
        ) VALUES (?, NULL, NULL, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?, ?, NULL)",
    )
    .bind(&run.id)
    .bind(&playbook.id)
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

    let changed = engine.reconcile_playbook_human_gates().await.unwrap();
    assert!(
        changed > 0,
        "the legacy run must be reconciled, not skipped: changed={changed}"
    );
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM playbook_runs WHERE id=?")
            .bind(&run.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "FAILED", "the legacy run must fail closed");
    let error = error.unwrap_or_default();
    assert!(
        error.contains("legacy run cannot be resumed"),
        "the failure reason must be honest about the legacy run: {error}"
    );
    let alerts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        alerts, 1,
        "exactly one deduplicated owner alert must be created"
    );
    let gates: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        gates, 0,
        "no gate instance is created for a run that can never be resumed"
    );
    // Idempotent: a second pass must not duplicate the alert.
    let _ = engine.reconcile_playbook_human_gates().await.unwrap();
    let alerts_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attention_items")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        alerts_after, 1,
        "the owner alert must be deduplicated across reconcile passes"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_node_crash_midflight_is_crash_consistent() {
    // Crash-consistency invariant across many crash points: abort the driver at
    // varying times during the delegated node execution. Afterwards the database
    // must always satisfy: a delegated task exists IF AND ONLY IF the node is
    // COMPLETED, and every task has its child thread and START_TURN intent.
    // Nothing partially created can ever exist.
    for iteration in 0..8 {
        let tmp = tempfile::tempdir().unwrap();
        let (engine, db) = engine_file_fixture(&tmp).await;
        let agent = create_gate_operator(&engine, &tmp, &format!("r17-crash-{iteration}")).await;
        let parent = db
            .create_thread(
                &agent,
                None,
                RelationshipToParent::Root,
                "playbook parent",
                RuntimeInstructionsProfile::Orchestrator,
                AccessPolicy::AskFirst,
                "mock",
                "mock-model",
                "high",
                Some(tmp.path().to_string_lossy().as_ref()),
                Some(tmp.path().to_string_lossy().as_ref()),
                None,
            )
            .await
            .unwrap();
        let playbook = engine
            .create_playbook(
                &format!("r17-crash-{iteration}"),
                "crash consistency",
                "# probe\n",
            )
            .await
            .unwrap();
        let run = engine
            .run_playbook(
                &playbook.id,
                &json!({
                    "ir": gate_then_delegated_ir(&playbook.id),
                    "agent_id": agent,
                    "thread_id": parent.id,
                    "repo_path": tmp.path(),
                }),
            )
            .await
            .unwrap();
        let run_id = run["run_id"].as_str().unwrap().to_string();
        let attention: String = sqlx::query_scalar(
            "SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        engine
            .resolve_playbook_gate_attention(
                &attention,
                &json!({"choice":"Approve"}),
                "opensui-owner",
            )
            .await
            .unwrap();
        let effect_id: String = sqlx::query_scalar(
            "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
            .bind(&effect_id)
            .execute(db.pool())
            .await
            .unwrap();
        let claim = db
            .claim_due_outbox_by_id(&effect_id)
            .await
            .unwrap()
            .unwrap();
        let first_engine = engine.clone();
        let driver =
            tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&claim).await });
        // Abort at a varying point: iteration 0 immediately, others after the
        // node claim token appears plus a small stagger — simulating a crash
        // between every pair of steps of the delegated node execution.
        if iteration > 0 {
            for _ in 0..500 {
                let token: Option<String> = sqlx::query_scalar(
                    "SELECT json_extract(checkpoint_json,'$.node_states.work.claim_token') FROM playbook_runs WHERE id=?",
                )
                .bind(&run_id)
                .fetch_one(db.pool())
                .await
                .unwrap();
                if token.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(iteration as u64)).await;
        }
        driver.abort();
        let _ = driver.await;

        // Inspect all crash-consistency tables from a single deferred WAL read transaction.
        // Aborting a tokio task mid-commit can leave sqlx's background SqliteWorker thread
        // finishing an already-submitted COMMIT or ROLLBACK; a deferred read transaction
        // takes no write lock (avoiding SQLITE_BUSY against the aborted task's rollback)
        // while guaranteeing every SELECT observes one atomic SQLite WAL snapshot rather
        // than straddling a commit boundary across two pool queries.
        let mut verify_tx = db.pool().begin().await.unwrap();
        let node_status: String = sqlx::query_scalar(
            "SELECT json_extract(checkpoint_json,'$.node_states.work.status') FROM playbook_runs WHERE id=?",
        )
        .bind(&run_id)
        .fetch_one(&mut *verify_tx)
        .await
        .unwrap();
        let step_key = format!("{run_id}:work:1");
        let tasks: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, child_thread_id FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id=?",
        )
        .bind(&parent.id)
        .bind(&step_key)
        .fetch_all(&mut *verify_tx)
        .await
        .unwrap();
        if tasks.is_empty() {
            assert_ne!(
                node_status, "COMPLETED",
                "crash-consistency violation: node committed without its side effects"
            );
        } else {
            assert_eq!(
                node_status, "COMPLETED",
                "crash-consistency violation: side effects exist but the node never committed"
            );
            for (task_id, child_thread_id) in &tasks {
                let thread_exists: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM threads WHERE id=?")
                        .bind(child_thread_id)
                        .fetch_one(&mut *verify_tx)
                        .await
                        .unwrap();
                let intent_exists: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM outbox_effects WHERE kind='START_TURN' AND json_extract(payload_json,'$.delegated_task_id')=?",
                )
                .bind(task_id)
                .fetch_one(&mut *verify_tx)
                .await
                .unwrap();
                assert_eq!(
                    thread_exists, 1,
                    "every committed task must have its child thread"
                );
                assert_eq!(
                    intent_exists, 1,
                    "every committed task must have its START_TURN intent"
                );
            }
        }
        verify_tx.rollback().await.unwrap();
    }
}

// ---------------------------------------------------------------------------
// Round 19: setup-mutex ordering, in-transaction event/audit, RAII path hold.
// ---------------------------------------------------------------------------

async fn start_gate_delegated_run(
    engine: &Arc<OrchestratorEngine>,
    db: &Database,
    tmp: &tempfile::TempDir,
    slug: &str,
) -> (String, String, opensui_protocol::Thread) {
    let agent = create_gate_operator(engine, tmp, &format!("{slug}-operator")).await;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "playbook parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();
    let playbook = engine
        .create_playbook(slug, slug, "# probe\n")
        .await
        .unwrap();
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": gate_then_delegated_ir(&playbook.id),
                "agent_id": agent,
                "thread_id": parent.id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let attention: String =
        sqlx::query_scalar("SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();
    (run_id, agent, parent)
}

fn rekey_probe_request(key: &str) -> opensui_protocol::DelegateTaskRequest {
    opensui_protocol::DelegateTaskRequest {
        client_request_id: Some(key.into()),
        title: key.into(),
        task: "probe target-path lock ownership".into(),
        role: opensui_protocol::DelegationRole::General,
        target: None,
        isolation: opensui_protocol::IsolationMode::Shared,
        base_ref: None,
        target_paths: vec![],
        verify_command: None,
        max_retries: 0,
        requested_access_policy: None,
        output_schema: None,
        mode: opensui_protocol::DelegationMode::Async,
        target_environment_id: None,
        remote_repo_path: None,
    }
}

fn assert_target_lock_conflict<T>(result: Result<T, opensui_engine::EngineError>) {
    assert!(
        matches!(result, Err(opensui_engine::EngineError::LockConflict(_))),
        "probe must fail on the target-path lock, not validation or concurrency"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn canonical_delegated_spawn_rekey_cannot_be_stolen() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "rekey-canonical-operator").await;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "canonical rekey parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();

    let mut owner_request = rekey_probe_request("rekey-canonical-owner");
    owner_request.verify_command = Some("sudo echo rekey-owner".into());
    let hook = engine.install_delegated_spawn_rekey_test_hook("rekey-canonical-owner");
    let owner_engine = engine.clone();
    let parent_id = parent.id.clone();
    let owner = tokio::spawn(async move {
        owner_engine
            .spawn_delegated_task(&parent_id, owner_request)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), hook.entered.notified())
        .await
        .expect("canonical spawn never reached the rekey point");

    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-canonical-paused-thief"),
            )
            .await,
    );

    tokio::task::yield_now().await;
    hook.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), hook.finished.notified())
        .await
        .expect("spawn rekey did not finish");

    let owner_task = tokio::time::timeout(std::time::Duration::from_secs(5), owner)
        .await
        .expect("canonical owner spawn did not finish")
        .expect("canonical owner spawn panicked")
        .expect("canonical owner spawn failed");
    assert!(!owner_task.id.is_empty());
    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-canonical-final-thief"),
            )
            .await,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn canonical_duplicate_spawn_cannot_release_publisher_temp_hold() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "rekey-duplicate-operator").await;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "canonical duplicate rekey parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();

    let mut request = rekey_probe_request("rekey-duplicate-owner");
    request.verify_command = Some("sudo echo rekey-duplicate-owner".into());
    let hook = engine.install_delegated_spawn_rekey_test_hook("rekey-duplicate-owner");

    // Keep writers fenced until both same-key calls are in flight. This preserves the
    // original probe's pre-commit overlap without relying on a stochastic race.
    let write_fence = db
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .expect("BEGIN IMMEDIATE write fence");
    let first_engine = engine.clone();
    let first_parent = parent.id.clone();
    let first_request = request.clone();
    let first = tokio::spawn(async move {
        first_engine
            .spawn_delegated_task(&first_parent, first_request)
            .await
    });
    let second_engine = engine.clone();
    let second_parent = parent.id.clone();
    let second = tokio::spawn(async move {
        second_engine
            .spawn_delegated_task(&second_parent, request)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    write_fence.rollback().await.expect("release write fence");

    tokio::time::timeout(std::time::Duration::from_secs(5), hook.entered.notified())
        .await
        .expect("same-key publisher never reached the rekey point");
    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-duplicate-paused-thief"),
            )
            .await,
    );

    tokio::task::yield_now().await;
    hook.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), hook.finished.notified())
        .await
        .expect("same-key publisher rekey did not finish");

    let first_task = tokio::time::timeout(std::time::Duration::from_secs(5), first)
        .await
        .expect("first same-key spawn did not finish")
        .expect("first same-key spawn panicked")
        .expect("first same-key spawn failed");
    let second_task = tokio::time::timeout(std::time::Duration::from_secs(5), second)
        .await
        .expect("second same-key spawn did not finish")
        .expect("second same-key spawn panicked")
        .expect("second same-key spawn failed");
    assert_eq!(
        first_task.id, second_task.id,
        "same-key idempotent calls must deduplicate rather than race the temporary lock"
    );
    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-duplicate-final-thief"),
            )
            .await,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playbook_delegated_spawn_rekey_cannot_be_stolen() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _agent, parent) =
        start_gate_delegated_run(&engine, &db, &tmp, "r19-rekey-race").await;
    let step_key = format!("{run_id}:work:1");
    let hook = engine.install_delegated_spawn_rekey_test_hook(&step_key);
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    let driver_engine = engine.clone();
    let driver = tokio::spawn(async move { driver_engine.run_claimed_outbox_effect(&claim).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), hook.entered.notified())
        .await
        .expect("playbook spawn never reached the rekey point");

    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-playbook-paused-thief"),
            )
            .await,
    );

    tokio::task::yield_now().await;
    hook.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), hook.finished.notified())
        .await
        .expect("spawn rekey did not finish");

    let driver_result = tokio::time::timeout(std::time::Duration::from_secs(5), driver)
        .await
        .expect("playbook driver did not finish")
        .expect("playbook driver panicked");
    assert!(
        driver_result.is_ok(),
        "playbook driver failed: {driver_result:?}"
    );
    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-playbook-final-thief"),
            )
            .await,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playbook_redelivery_cannot_release_original_temp_hold() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _agent, parent) =
        start_gate_delegated_run(&engine, &db, &tmp, "r20-rekey-redelivery").await;
    let step_key = format!("{run_id}:work:1");
    let rekey_hook = engine.install_delegated_spawn_rekey_test_hook(&step_key);
    let commit_hook = engine.install_playbook_step_commit_test_hook(&run_id);
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();

    let first_engine = engine.clone();
    let first_claim = claim.clone();
    let first =
        tokio::spawn(async move { first_engine.run_claimed_outbox_effect(&first_claim).await });
    let mut first_entered = false;
    for _ in 0..240 {
        if commit_hook.entered_count() >= 1 {
            first_entered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(
        first_entered,
        "first delivery never reached the commit boundary"
    );
    let original_claim_token: Option<String> = sqlx::query_scalar(
        "SELECT json_extract(checkpoint_json,'$.node_states.work.claim_token') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    let original_claim_token = original_claim_token.expect("first delivery claimed the work node");

    // Rewind only the node checkpoint so the overlapping redelivery can be admitted,
    // then restore the original durable claim before either delivery may commit.
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_remove(json_set(checkpoint_json, '$.node_states.work.status','READY', '$.node_states.work.attempts',0), '$.node_states.work.started_at', '$.node_states.work.claim_token') WHERE id=?",
    )
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();
    // Model the overlapping owner shape (for example another control-plane process or
    // an ownership loss): the redelivery enters while the first owner is still paused.
    engine.clear_playbook_driver_ownership_for_test(&run_id);
    let second_engine = engine.clone();
    let second_claim = claim.clone();
    let second =
        tokio::spawn(async move { second_engine.run_claimed_outbox_effect(&second_claim).await });
    let mut second_entered = false;
    for _ in 0..240 {
        if commit_hook.entered_count() >= 2 {
            second_entered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    if !second_entered {
        let state: (Option<String>, Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT json_extract(checkpoint_json,'$.node_states.work.status'), json_extract(checkpoint_json,'$.node_states.work.attempts'), json_extract(checkpoint_json,'$.node_states.work.claim_token') FROM playbook_runs WHERE id=?",
        )
        .bind(&run_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        panic!("redelivery never reached the commit boundary; work state={state:?}");
    }
    sqlx::query(
        "UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json, '$.node_states.work.status','RUNNING', '$.node_states.work.attempts',1, '$.node_states.work.claim_token',?) WHERE id=?",
    )
    .bind(&original_claim_token)
    .bind(&run_id)
    .execute(db.pool())
    .await
    .unwrap();

    // Tickets make commit order deterministic: original first, redelivery second. The
    // original is then paused in its post-commit pre-rekey window while the redelivery
    // converges as already-applied.
    commit_hook.release_one();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        rekey_hook.entered.notified(),
    )
    .await
    .expect("original playbook spawn never reached the rekey point");
    commit_hook.release_one();
    let second_result = tokio::time::timeout(std::time::Duration::from_secs(8), second)
        .await
        .expect("redelivery did not finish")
        .expect("redelivery panicked");
    assert!(
        second_result.is_ok(),
        "already-applied redelivery must converge: {second_result:?}"
    );
    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(&parent.id, rekey_probe_request("rekey-redelivery-thief"))
            .await,
    );

    tokio::task::yield_now().await;
    rekey_hook.release.notify_one();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        rekey_hook.finished.notified(),
    )
    .await
    .expect("original playbook rekey did not finish");
    let first_result = tokio::time::timeout(std::time::Duration::from_secs(8), first)
        .await
        .expect("original playbook driver did not finish")
        .expect("original playbook driver panicked");
    assert!(
        first_result.is_ok(),
        "original playbook driver failed: {first_result:?}"
    );
    assert_target_lock_conflict(
        engine
            .spawn_delegated_task(
                &parent.id,
                rekey_probe_request("rekey-redelivery-final-thief"),
            )
            .await,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playbook_same_step_temp_lock_conflict_retries_to_one_child() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let agent = create_gate_operator(&engine, &tmp, "same-step-retry-operator").await;
    let parent = db
        .create_thread(
            &agent,
            None,
            RelationshipToParent::Root,
            "same-step retry parent",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();
    let playbook = engine
        .create_playbook(
            "same-step-retry",
            "same-step-retry",
            "# probe
",
        )
        .await
        .unwrap();
    let mut ir = gate_then_delegated_ir(&playbook.id);
    ir["nodes"]["work"]["retry"] = json!({"max_attempts": 2, "backoff_seconds": 1});
    let run = engine
        .run_playbook(
            &playbook.id,
            &json!({
                "ir": ir,
                "agent_id": agent,
                "thread_id": parent.id,
                "repo_path": tmp.path(),
            }),
        )
        .await
        .unwrap();
    let run_id = run["run_id"].as_str().unwrap().to_string();
    let attention: String =
        sqlx::query_scalar("SELECT attention_item_id FROM playbook_gate_instances WHERE run_id=?")
            .bind(&run_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    engine
        .resolve_playbook_gate_attention(&attention, &json!({"choice":"Approve"}), "opensui-owner")
        .await
        .unwrap();

    let step_key = format!("{run_id}:work:1");
    let predecessor_holder = format!("tmp:{step_key}:0123456789abcdef0123456789abcdef");
    let repo_key = tmp.path().to_string_lossy().to_string();
    engine
        .path_locks_for_test()
        .acquire(&repo_key, &predecessor_holder, &[".".to_string()])
        .unwrap();

    let first_effect: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&first_effect)
        .execute(db.pool())
        .await
        .unwrap();
    let first_claim = db
        .claim_due_outbox_by_id(&first_effect)
        .await
        .unwrap()
        .unwrap();
    engine
        .run_claimed_outbox_effect(&first_claim)
        .await
        .unwrap();

    let state_after_conflict: (String, i64, Option<String>) = sqlx::query_as(
        "SELECT json_extract(checkpoint_json,'$.node_states.work.status'), json_extract(checkpoint_json,'$.node_states.work.attempts'), json_extract(checkpoint_json,'$.node_states.work.last_error') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        state_after_conflict.0, "READY",
        "same-step unwinding conflict must re-arm rather than fail: {:?}",
        state_after_conflict.2
    );
    assert_eq!(
        state_after_conflict.1, 1,
        "the retry is bounded by the node's declared attempts: {:?}",
        state_after_conflict.2
    );
    let child_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id=?",
    )
    .bind(&parent.id)
    .bind(&step_key)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        child_count, 0,
        "the conflicting first attempt must not spawn a child"
    );

    engine
        .path_locks_for_test()
        .release(&repo_key, &predecessor_holder);
    let retry_effect = first_effect;
    let retry_status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id=?")
        .bind(&retry_effect)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(
        retry_status, "PENDING",
        "the retryable conflict must reschedule its driver row"
    );
    // Make the durable node retry due as well as the driver row. The backoff itself is
    // exercised by the rescheduled row above; this direct checkpoint adjustment keeps
    // the regression test deterministic instead of sleeping for wall-clock backoff.
    sqlx::query("UPDATE playbook_runs SET checkpoint_json=json_set(checkpoint_json,'$.node_states.work.not_before','2000-01-01T00:00:00Z') WHERE id=?")
        .bind(&run_id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&retry_effect)
        .execute(db.pool())
        .await
        .unwrap();
    let retry_claim = db
        .claim_due_outbox_by_id(&retry_effect)
        .await
        .unwrap()
        .unwrap();
    engine
        .run_claimed_outbox_effect(&retry_claim)
        .await
        .unwrap();

    let child_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id LIKE ?",
    )
    .bind(&parent.id)
    .bind(format!("{run_id}:work:%"))
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        child_count, 1,
        "the retried attempt converges to exactly one logical child"
    );
    let statuses: (String, String) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.work.status') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_ne!(
        statuses.0, "FAILED",
        "the transient same-step conflict must not fail the run"
    );
    assert_eq!(statuses.1, "COMPLETED");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playbook_prefixed_but_different_temp_lock_conflict_stays_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _agent, parent) =
        start_gate_delegated_run(&engine, &db, &tmp, "prefix-conflict").await;
    let step_key = format!("{run_id}:work:1");
    // Under the old starts_with classifier this holder looked like the same step because
    // it begins with `tmp:{step_key}:`. Exact parsing instead strips the UUID and leaves
    // the DIFFERENT step key `{step_key}:2`, so the conflict must remain terminal/honest.
    let different_holder = format!("tmp:{step_key}:2:0123456789abcdef0123456789abcdef");
    let repo_key = tmp.path().to_string_lossy().to_string();
    engine
        .path_locks_for_test()
        .acquire(&repo_key, &different_holder, &[".".to_string()])
        .unwrap();

    let effect: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db.claim_due_outbox_by_id(&effect).await.unwrap().unwrap();
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    let state: (String, String, Option<String>) = sqlx::query_as(
        "SELECT status, json_extract(checkpoint_json,'$.node_states.work.status'), json_extract(checkpoint_json,'$.node_states.work.last_error') FROM playbook_runs WHERE id=?",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(state.0, "FAILED");
    assert_eq!(state.1, "FAILED");
    assert!(
        state
            .2
            .as_deref()
            .unwrap_or_default()
            .contains("target path lock conflict"),
        "different holders must keep the honest lock-conflict failure: {:?}",
        state.2
    );
    let child_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM delegated_tasks WHERE parent_thread_id=? AND client_request_id LIKE ?",
    )
    .bind(&parent.id)
    .bind(format!("{run_id}:work:%"))
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(child_count, 0);
    engine
        .path_locks_for_test()
        .release(&repo_key, &different_holder);
}

#[tokio::test]
async fn forge_escalation_for_missing_thread_goes_to_oldest_visible_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let hidden_older = create_gate_operator(&engine, &tmp, "forge-hidden-older").await;
    let visible_oldest = create_gate_operator(&engine, &tmp, "forge-visible-oldest").await;
    let visible_newer = create_gate_operator(&engine, &tmp, "forge-visible-newer").await;
    sqlx::query("UPDATE agents SET created_at='2020-01-01T00:00:00Z', hidden_at='2020-01-02T00:00:00Z' WHERE id=?")
        .bind(&hidden_older)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET created_at='2020-01-03T00:00:00Z' WHERE id=?")
        .bind(&visible_oldest)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET created_at='2020-01-04T00:00:00Z' WHERE id=?")
        .bind(&visible_newer)
        .execute(db.pool())
        .await
        .unwrap();

    let item = engine
        .create_forge_escalation_attention(
            "thr_no_longer_exists",
            "the check runner is exhausted",
            Some("ci/test"),
        )
        .await
        .unwrap()
        .expect("agents exist, so the escalation must have a recipient");

    assert_eq!(item.agent_id, visible_oldest);
    assert_eq!(item.thread_id, None);
    assert_eq!(item.kind, AttentionKind::BuildBlocker);
    assert_eq!(item.summary, "ci/test: the check runner is exhausted");
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn forge_escalation_visible_agent_query_failure_is_not_misrouted() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let hidden_older = create_gate_operator(&engine, &tmp, "forge-query-hidden").await;
    let _visible_newer = create_gate_operator(&engine, &tmp, "forge-query-visible").await;
    sqlx::query("UPDATE agents SET created_at='2020-01-01T00:00:00Z', hidden_at='2020-01-02T00:00:00Z' WHERE id=?")
        .bind(&hidden_older)
        .execute(db.pool())
        .await
        .unwrap();

    // Drop only the visibility column: the visible-agent query fails while the
    // unfiltered oldest-agent fallback would still succeed. The error must surface
    // rather than being treated as "no visible agents" and misrouted.
    sqlx::query("ALTER TABLE agents DROP COLUMN hidden_at")
        .execute(db.pool())
        .await
        .unwrap();
    let result = engine
        .create_forge_escalation_attention(
            "thr_forge_query_missing",
            "query failure probe",
            Some("query-check"),
        )
        .await;
    assert!(
        result.is_err(),
        "visible-agent query failure must propagate instead of falling back: {result:?}"
    );
    let alerts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(alerts, 0, "query failure must not create a misrouted alert");
}

#[tokio::test]
async fn forge_escalation_for_existing_thread_goes_to_thread_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_fixture(&tmp).await;
    let fallback_oldest = create_gate_operator(&engine, &tmp, "forge-fallback-oldest").await;
    let thread_agent = create_gate_operator(&engine, &tmp, "forge-thread-agent").await;
    sqlx::query("UPDATE agents SET created_at='2020-01-01T00:00:00Z' WHERE id=?")
        .bind(&fallback_oldest)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE agents SET created_at='2020-01-02T00:00:00Z' WHERE id=?")
        .bind(&thread_agent)
        .execute(db.pool())
        .await
        .unwrap();
    let thread = db
        .create_thread(
            &thread_agent,
            None,
            RelationshipToParent::Root,
            "forge watched thread",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::AskFirst,
            "mock",
            "mock-model",
            "high",
            Some(tmp.path().to_string_lossy().as_ref()),
            Some(tmp.path().to_string_lossy().as_ref()),
            None,
        )
        .await
        .unwrap();

    let item = engine
        .create_forge_escalation_attention(&thread.id, "human review is required", None)
        .await
        .unwrap()
        .expect("the existing thread supplies a recipient");

    assert_eq!(item.agent_id, thread_agent);
    assert_eq!(item.thread_id.as_deref(), Some(thread.id.as_str()));
    assert_eq!(item.kind, AttentionKind::BuildBlocker);
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM attention_items WHERE kind='BUILD_BLOCKER'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delegated_child_cannot_run_before_playbook_setup_completes() {
    // Round-19 major: the committed child's runnable START_TURN must not execute
    // until the driver's post-commit setup finishes. The test pauses the driver in
    // the post-commit window through the deterministic Notify hook — no sleeps.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _agent, parent) =
        start_gate_delegated_run(&engine, &db, &tmp, "r19-setup-order").await;
    let hook = engine.install_playbook_setup_test_hook(&run_id);

    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    let driver_engine = engine.clone();
    let driver = tokio::spawn(async move { driver_engine.run_claimed_outbox_effect(&claim).await });

    // The driver commits the spawn atomically, then pauses inside the setup mutex.
    tokio::time::timeout(std::time::Duration::from_secs(5), hook.entered.notified())
        .await
        .expect("playbook driver never entered the setup window");
    let (task_id, child_thread_id): (String, String) =
        sqlx::query_as("SELECT id, child_thread_id FROM delegated_tasks WHERE parent_thread_id=?")
            .bind(&parent.id)
            .fetch_one(db.pool())
            .await
            .unwrap();

    // While the driver is paused, a worker claiming the committed START_TURN through
    // the real dispatcher path cannot run the child: drive_delegated_child blocks on
    // the same mutex the driver holds.
    let start_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='START_TURN' AND json_extract(payload_json,'$.delegated_task_id')=?",
    )
    .bind(&task_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&start_id)
        .execute(db.pool())
        .await
        .unwrap();
    let start_claim = db.claim_due_outbox_by_id(&start_id).await.unwrap().unwrap();
    let worker_engine = engine.clone();
    let mut worker =
        tokio::spawn(async move { worker_engine.run_claimed_outbox_effect(&start_claim).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        hook.child_driver_waiting.notified(),
    )
    .await
    .expect("worker never reached the child driver mutex");
    let blocked = tokio::time::timeout(std::time::Duration::from_millis(300), &mut worker).await;
    assert!(
        blocked.is_err(),
        "the child must not run while the driver holds the setup mutex"
    );
    let messages: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM thread_messages WHERE thread_id=?")
            .bind(&child_thread_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        messages, 0,
        "no child turn may start during the setup window"
    );

    // Release the driver: setup completes (projections, lineage — inside the guarded
    // region so strictly before the child can run — rekey, broadcast), then the
    // blocked worker proceeds.
    hook.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), hook.finished.notified())
        .await
        .expect("playbook driver never finished the setup window");
    let driver_result = tokio::time::timeout(std::time::Duration::from_secs(5), driver)
        .await
        .expect("playbook driver did not finish")
        .expect("playbook driver panicked");
    assert!(
        driver_result.is_ok(),
        "playbook driver failed: {driver_result:?}"
    );
    let worker_result = tokio::time::timeout(std::time::Duration::from_secs(5), &mut worker)
        .await
        .expect("child worker did not finish")
        .expect("child worker panicked");
    assert!(
        worker_result.is_ok(),
        "child worker failed: {worker_result:?}"
    );

    // Drive any remaining outbox work to convergence: the child runs, completes, and
    // the parent wake rewrites the waiting projection.
    for _ in 0..200 {
        let pending: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM outbox_effects WHERE status='PENDING' AND run_after < '2100-01-01T00:00:00Z'",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        let mut parent_state: String =
            sqlx::query_scalar("SELECT work_state FROM threads WHERE id=?")
                .bind(&parent.id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        let task_state: String =
            sqlx::query_scalar("SELECT work_state FROM delegated_tasks WHERE id=?")
                .bind(&task_id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        if parent_state != "waiting_for_children" && task_state != "working" {
            break;
        }
        if pending.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            continue;
        }
        for id in pending {
            sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
                .bind(&id)
                .execute(db.pool())
                .await
                .unwrap();
            if let Some(claim) = db.claim_due_outbox_by_id(&id).await.unwrap() {
                let _ = engine.run_claimed_outbox_effect(&claim).await;
            }
        }
        parent_state = sqlx::query_scalar("SELECT work_state FROM threads WHERE id=?")
            .bind(&parent.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
        if parent_state != "waiting_for_children" {
            let task_state2: String =
                sqlx::query_scalar("SELECT work_state FROM delegated_tasks WHERE id=?")
                    .bind(&task_id)
                    .fetch_one(db.pool())
                    .await
                    .unwrap();
            if task_state2 != "working" {
                break;
            }
        }
    }
    let parent_state: String = sqlx::query_scalar("SELECT work_state FROM threads WHERE id=?")
        .bind(&parent.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_ne!(
        parent_state, "waiting_for_children",
        "the parent must never be stuck waiting after the child finishes"
    );
    let agent_status: String = sqlx::query_scalar(
        "SELECT a.status FROM agents a JOIN threads t ON t.agent_id=a.id WHERE t.id=?",
    )
    .bind(&parent.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_ne!(
        agent_status, "waiting_for_children",
        "the agent must not be stuck waiting either"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delegated_spawn_event_and_audit_survive_interrupted_projection() {
    // Round-19 minor: the delegation.created event and delegate.create audit record
    // are written inside the fenced commit transaction, so interrupting the
    // post-commit waiting projection cannot lose them.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _agent, parent) =
        start_gate_delegated_run(&engine, &db, &tmp, "r19-event-atomic").await;
    sqlx::query("CREATE TRIGGER interrupt_projection BEFORE UPDATE OF work_state ON threads
                 WHEN NEW.work_state='waiting_for_children' BEGIN SELECT RAISE(ABORT, 'projection interrupted'); END")
        .execute(db.pool())
        .await
        .unwrap();
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    let _ = engine.run_claimed_outbox_effect(&claim).await;
    sqlx::query("DROP TRIGGER interrupt_projection")
        .execute(db.pool())
        .await
        .unwrap();

    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orchestration_events WHERE event_type='delegation.created' AND thread_id=?",
    )
    .bind(&parent.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(events, 1, "the delegation.created event commits with the node result even when the projection is interrupted");
    let audits: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action='delegate.create'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        audits, 1,
        "the delegate.create audit record commits with the node result exactly once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn aborted_driver_releases_temporary_path_hold() {
    // Round-19 minor: aborting the driver in the post-commit window must release the
    // temporary target-path hold through RAII — a fresh canonical delegation can
    // acquire the repo lock afterwards.
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db) = engine_file_fixture(&tmp).await;
    let (run_id, _agent, parent) =
        start_gate_delegated_run(&engine, &db, &tmp, "r19-hold-release").await;
    let hook = engine.install_playbook_setup_test_hook(&run_id);
    let effect_id: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE kind='PLAYBOOK_ADVANCE' AND status='PENDING' AND json_extract(payload_json,'$.run_id')=? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&run_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET run_after='2000-01-01T00:00:00Z' WHERE id=?")
        .bind(&effect_id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox_by_id(&effect_id)
        .await
        .unwrap()
        .unwrap();
    let driver_engine = engine.clone();
    let driver = tokio::spawn(async move { driver_engine.run_claimed_outbox_effect(&claim).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), hook.entered.notified())
        .await
        .expect("playbook driver never entered the setup window");
    // Abort inside the post-commit window: the RAII guard inside the dropped future
    // must release the temporary repo-wide hold.
    driver.abort();
    let aborted = tokio::time::timeout(std::time::Duration::from_secs(5), driver)
        .await
        .expect("aborted playbook driver did not finish");
    assert!(matches!(aborted, Err(error) if error.is_cancelled()));

    let req = opensui_protocol::DelegateTaskRequest {
        client_request_id: Some("r19-canonical-probe".into()),
        title: "canonical probe".into(),
        task: "prove the lock is free".into(),
        role: opensui_protocol::DelegationRole::General,
        target: None,
        isolation: opensui_protocol::IsolationMode::Shared,
        base_ref: None,
        target_paths: vec![],
        verify_command: None,
        max_retries: 0,
        requested_access_policy: None,
        output_schema: None,
        mode: opensui_protocol::DelegationMode::Async,
        target_environment_id: None,
        remote_repo_path: None,
    };
    let spawned = engine.spawn_delegated_task(&parent.id, req).await;
    assert!(
        spawned.is_ok(),
        "a fresh canonical delegation must acquire the repo lock after the abort: {:?}",
        spawned.err().map(|e| e.to_string())
    );
}
