use std::path::Path;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use opensui_acp::{MockProviderAdapter, ProviderRegistry, ProviderTurnResponse, TokenUsage};
use opensui_connect::{
    connect_prologue, derive_notification_key, open_notification, seal_notification,
    IdentityKeypair, NoiseHandshake, NotificationKind, SealedNotificationPayload,
};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_quota::{ProbeEvidence, QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind};
use opensui_vault::RedactionRegistry;
use serde_json::json;
use sqlx::Row;

fn file_contains_command(needle: &str, path: &str) -> String {
    if cfg!(windows) {
        let path = path.replace('/', "\\");
        format!(r#"findstr /C:"{needle}" "{path}" >NUL"#)
    } else {
        format!("grep -q {needle} {path}")
    }
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join(".agents/skills/verify-first")).unwrap();
    std::fs::create_dir_all(path.join("src/auth")).unwrap();
    std::fs::create_dir_all(path.join("src/home")).unwrap();
    std::fs::write(
        path.join("src/lib.rs"),
        "pub fn auth_gate() -> bool { true }\n",
    )
    .unwrap();
    std::fs::write(path.join("src/auth/mod.txt"), "initial auth\n").unwrap();
    std::fs::write(path.join("src/home/mod.txt"), "initial home\n").unwrap();
    std::fs::write(
        path.join(".agents/skills/verify-first/SKILL.md"),
        "---\nname: verify-first\ndescription: verification guidance\nopensui:\n  directive_kind: KNOWLEDGE\n  scope:\n    level: repository\n---\n\nRun the verification gate before review or merge.\n",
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

fn provider_response(
    req: &opensui_acp::ProviderTurnRequest,
    text: impl Into<String>,
) -> ProviderTurnResponse {
    ProviderTurnResponse {
        provider_session_id: req
            .resume_session_id
            .clone()
            .unwrap_or_else(|| format!("sess_{}", uuid::Uuid::new_v4().simple())),
        assistant_text: text.into(),
        usage: TokenUsage {
            uncached_input_tokens: 128,
            cached_input_tokens: 0,
            output_tokens: 48,
            reasoning_tokens: 12,
        },
        resumed_existing_session: req.resume_session_id.is_some(),
        structured_output: None,
        metadata: json!({"mock": true}),
    }
}

async fn sqlite_scan_for(pool: &sqlx::SqlitePool, needle: &str) -> Vec<String> {
    let mut leaks = Vec::new();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for table in tables {
        let rows = sqlx::query(&format!("SELECT * FROM \"{table}\""))
            .fetch_all(pool)
            .await
            .unwrap();
        'rows: for row in rows {
            for ix in 0..row.len() {
                if let Ok(Some(v)) = row.try_get::<Option<String>, _>(ix) {
                    if v.contains(needle) {
                        leaks.push(table.clone());
                        break 'rows;
                    }
                }
            }
        }
    }
    leaks
}

#[tokio::test]
async fn wave2_full_stack_flow_and_zero_secret_leakage_canary() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("repo");
    init_repo(&repo_dir);
    let repo_path = repo_dir.to_string_lossy().to_string();
    let canary = "sk-fullstack-wave2-canary-never-leak-6644";
    let redaction = RedactionRegistry::new();
    redaction.register_secret(canary);
    std::fs::write(
        repo_dir.join("src/lib.rs"),
        format!("pub fn auth_gate() -> bool {{ true }}\n// embedded test secret: {canary}\n"),
    )
    .unwrap();

    // Worker mock writes the requested disjoint module. The orchestrator path is a normal echo.
    let claude = Arc::new(MockProviderAdapter::new(
        "claude-code",
        "Claude Mock",
        vec!["claude-code-mock-model".into()],
        Arc::new(move |req| {
            if req.profile == RuntimeInstructionsProfile::Worker {
                if req.prompt.contains("auth module") {
                    std::fs::write(req.working_dir.join("src/auth/mod.txt"), "PASSING_AUTH\n")
                        .unwrap();
                }
                if req.prompt.contains("home module") {
                    std::fs::write(req.working_dir.join("src/home/mod.txt"), "PASSING_HOME\n")
                        .unwrap();
                }
                return Ok(provider_response(&req, "worker implementation complete"));
            }
            Ok(provider_response(&req, "orchestrator acknowledged"))
        }),
    ));
    let providers = ProviderRegistry::new();
    providers.register(claude);
    providers.register(Arc::new(MockProviderAdapter::echo("codex")));

    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        redaction,
        Some("http://127.0.0.1:4310/mcp".into()),
    );

    let agent = engine
        .create_agent(CreateAgentRequest {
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
        })
        .await
        .unwrap();

    // 1-2. Repository context pack plus scoped directive scan/retrieval.
    let pack = engine
        .build_context_pack(&repo_path, "auth_gate verification", Some(4_000))
        .await
        .unwrap();
    assert!(pack["total_tokens"].as_u64().unwrap() > 0);
    assert!(pack["summary_markdown"]
        .as_str()
        .unwrap()
        .contains("Mission Constraints"));
    let scan = engine.scan_knowledge_directives(&repo_path).await.unwrap();
    assert!(scan["directives"].as_u64().unwrap() >= 1);
    let directives = engine
        .search_directives(
            &json!({
                "query":"verification gate", "repo_id":repo_path, "target_paths":["src/**"]
            }),
            RuntimeInstructionsProfile::Orchestrator,
        )
        .await
        .unwrap();
    assert!(directives["directives"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["name"] == "verify-first"));

    // 3. Quota routing honors the 20% interactive human reserve.
    let snapshot = QuotaSnapshot {
        provider_account_id: "claude-code:e2e".into(),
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
    engine
        .ingest_quota_snapshot(json!({"provider":"claude-code","snapshot":snapshot}))
        .await
        .unwrap();
    let route = engine
        .route_task(&json!({"task_kind":"implementation","require_reasoning":true}))
        .await
        .unwrap();
    assert_eq!(route["provider_id"], "claude-code");
    assert_eq!(route["reserved_human_headroom_pct"].as_f64().unwrap(), 20.0);

    // 4. Mission creation remains durable and redacted.
    let mission = engine
        .create_mission(
            "Parallel auth/home mission",
            "greenfield_build",
            Some(&repo_path),
            Some(&format!(
                "Implement safely without exposing canary {canary}"
            )),
        )
        .await
        .unwrap();
    assert_eq!(mission.status, "ACTIVE");
    assert!(mission.progress_pct == 0);

    // 5-6. Parallel disjoint worktree delegation passes deterministic verification gates.
    let parent = engine
        .create_root_thread(&agent.id, "Parallel implementation", Some(&repo_path))
        .await
        .unwrap();
    engine
        .execute_turn(
            &parent.id,
            "Coordinate auth and home implementation.",
            CreatedBy::User,
            false,
        )
        .await
        .unwrap();
    let mut reqs = Vec::new();
    for (key, module, path) in [
        ("auth-task", "auth module", "src/auth/**"),
        ("home-task", "home module", "src/home/**"),
    ] {
        reqs.push(DelegateTaskRequest {
            client_request_id: Some(key.into()),
            title: format!("Implement {module}"),
            task: format!("Implement the {module} and make its verification pass."),
            role: DelegationRole::Implementation,
            target: Some(ModelTarget {
                provider: "claude-code".into(),
                model: "claude-code-mock-model".into(),
                reasoning_effort: "high".into(),
            }),
            isolation: IsolationMode::Worktree,
            base_ref: Some("HEAD".into()),
            target_paths: vec![path.into()],
            verify_command: Some(if module.starts_with("auth") {
                file_contains_command("PASSING_AUTH", "src/auth/mod.txt")
            } else {
                file_contains_command("PASSING_HOME", "src/home/mod.txt")
            }),
            max_retries: 1,
            requested_access_policy: None,
            output_schema: None,
            mode: DelegationMode::Async,
            target_environment_id: None,
            remote_repo_path: None,
        });
    }
    let t1 = engine
        .spawn_delegated_task(&parent.id, reqs.remove(0))
        .await
        .unwrap();
    let t2 = engine
        .spawn_delegated_task(&parent.id, reqs.remove(0))
        .await
        .unwrap();
    for _ in 0..120 {
        let a = db.get_delegated_task(&t1.id).await.unwrap();
        let b = db.get_delegated_task(&t2.id).await.unwrap();
        if a.work_state == WorkState::ResultAvailable && b.work_state == WorkState::ResultAvailable
        {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }
    for task_id in [&t1.id, &t2.id] {
        let task = db.get_delegated_task(task_id).await.unwrap();
        assert_eq!(
            task.work_state,
            WorkState::ResultAvailable,
            "task {task_id}: {:?}",
            task.summary
        );
        let checkpoints = db.list_checkpoints(&task.child_thread_id).await.unwrap();
        assert!(
            checkpoints.iter().any(|c| c.verify_passed == Some(true)),
            "verification gate did not pass for {task_id}"
        );
    }

    // Exact adapter-reported usage was attributed to the main thread and delegated workers.
    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger WHERE uncached_input_tokens > 0")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert!(
        usage_count >= 3,
        "expected exact usage ledger entries, got {usage_count}"
    );
    let delegated_usage: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger WHERE delegated_task_id IS NOT NULL")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert!(
        delegated_usage >= 2,
        "delegated worker usage was not exactly attributed"
    );

    // 7. Forge PR tracking generates a 60-second mobile review guide.
    let pr = engine.track_forge_pr(&json!({
        "repo":"nexus-tech-th/opensui", "number":77,
        "title":format!("Parallel implementation canary {canary}"), "branch":"wave2/full-stack",
        "head_sha":"abc123", "files":[{"path":"src/auth/mod.txt","additions":1,"deletions":1},{"path":"src/home/mod.txt","additions":1,"deletions":1}]
    })).await.unwrap();
    let guide = engine.read_pr_guide(&pr.id).await.unwrap();
    assert_eq!(guide["pr_id"], pr.id);
    assert!(guide["estimated_review_seconds"].as_u64().unwrap() <= 90);
    assert!(!guide["walkthrough_steps"].as_array().unwrap().is_empty());

    // 8. Connect pairing + Noise XXpsk3 E2EE + sealed opaque push.
    let pair = engine
        .start_connect_pairing(Some("E2E Phone"), Some("wss://relay.example/ws"))
        .await
        .unwrap();
    let scanned = opensui_connect::pairing::parse_pairing_qr_uri(&pair.qr_uri).unwrap();
    assert_eq!(scanned.session_id, pair.session_id);
    let client_identity = IdentityKeypair::generate();
    let prologue = connect_prologue(engine.environment_id(), "pairing");
    let mut initiator =
        NoiseHandshake::new_initiator(&client_identity, scanned.psk.as_bytes(), &prologue).unwrap();
    let mut responder =
        NoiseHandshake::new_responder(engine.connect_identity(), scanned.psk.as_bytes(), &prologue)
            .unwrap();
    let m1 = initiator.write_message(&[]).unwrap();
    responder.read_message(&m1).unwrap();
    let m2 = responder.write_message(&[]).unwrap();
    initiator.read_message(&m2).unwrap();
    let m3 = initiator.write_message(&[]).unwrap();
    responder.read_message(&m3).unwrap();
    let mut client_transport = initiator.into_transport().unwrap();
    let mut host_transport = responder.into_transport().unwrap();
    client_transport
        .verify_remote_fingerprint(&engine.connect_identity().noise_fingerprint(true))
        .unwrap();
    host_transport
        .verify_remote_fingerprint(&client_identity.noise_fingerprint(false))
        .unwrap();
    assert_eq!(client_transport.sas(), host_transport.sas());
    assert_eq!(client_transport.sas().len(), 9); // XXXX-XXXX: the 8-character SAS plus separator.
    let plaintext = format!("noise payload canary {canary}");
    let ciphertext = client_transport.encrypt(plaintext.as_bytes()).unwrap();
    assert!(!ciphertext
        .windows(canary.len())
        .any(|w| w == canary.as_bytes()));
    assert_eq!(
        host_transport.decrypt(&ciphertext).unwrap(),
        plaintext.as_bytes()
    );

    let device_id = "dev-e2e-phone";
    let push_key =
        derive_notification_key(scanned.psk.as_bytes(), engine.environment_id(), device_id)
            .unwrap();
    let notification = SealedNotificationPayload {
        v: 1,
        environment_id: engine.environment_id().into(),
        device_id: device_id.into(),
        thread_id: Some(parent.id.clone()),
        attention_id: None,
        kind: NotificationKind::NeedsYou,
        title: "Review ready".into(),
        body: format!("Sealed body canary {canary}"),
        deep_link: format!("opensui://threads/{}", parent.id),
        created_at: chrono::Utc::now(),
    };
    let sealed = seal_notification(&notification, &push_key, "push-e2e-1").unwrap();
    let outer = serde_json::to_string(&sealed.apns_outer_payload()).unwrap();
    assert!(!outer.contains(canary));
    assert!(!outer.contains("Review ready"));
    let opened = open_notification(&sealed, &push_key).unwrap();
    assert_eq!(opened.body, notification.body);

    // 9. Canary secret never reaches SQLite; raw pairing PSK is likewise absent.
    assert!(
        sqlite_scan_for(db.pool(), canary).await.is_empty(),
        "canary leaked: {:?}",
        sqlite_scan_for(db.pool(), canary).await
    );
    let psk_b64 = pair
        .qr_uri
        .split("psk=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    assert!(
        sqlite_scan_for(db.pool(), psk_b64).await.is_empty(),
        "raw pairing PSK persisted"
    );
    assert!(engine.audit().verify_chain().await.unwrap());
}
