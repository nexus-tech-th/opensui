use std::path::Path;
use std::sync::{Arc, Mutex};

use opensui_acp::{MockProviderAdapter, ProviderRegistry, ProviderTurnResponse, TokenUsage};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_quota::{ProbeEvidence, QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind};
use opensui_vault::RedactionRegistry;
use serde_json::json;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join(".agents/skills/verify-first")).unwrap();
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
    std::fs::write(
        path.join(".agents/skills/verify-first/SKILL.md"),
        "---\nname: verify-first\ndescription: verification guidance\nopensui:\n  directive_kind: KNOWLEDGE\n  scope:\n    level: repository\n---\n\nRun the verification gate before review or merge.\n",
    )
    .unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn response(
    _req: &opensui_acp::ProviderTurnRequest,
    text: impl Into<String>,
) -> ProviderTurnResponse {
    ProviderTurnResponse {
        provider_session_id: format!("sess_{}", uuid::Uuid::new_v4().simple()),
        assistant_text: text.into(),
        usage: TokenUsage {
            uncached_input_tokens: 128,
            cached_input_tokens: 8,
            output_tokens: 48,
            reasoning_tokens: 12,
        },
        resumed_existing_session: false,
        structured_output: None,
        metadata: json!({"mock": true}),
    }
}

async fn agent_and_thread(
    engine: &Arc<OrchestratorEngine>,
    repo_path: &str,
) -> (opensui_protocol::Agent, opensui_protocol::Thread) {
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Wave4B Engine Test".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.into(),
            standing_instructions: "Prefer verified implementation.".into(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_model: "mock-model".into(),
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
    let thread = engine
        .create_root_thread(&agent.id, "wave4b execution", Some(repo_path))
        .await
        .unwrap();
    (agent, thread)
}

#[tokio::test]
async fn execute_turn_injects_cognition_streams_batched_deltas_and_records_usage() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let canary = "sk-wave4b-stream-secret-never-leak";
    let redaction = RedactionRegistry::new();
    redaction.register_secret(canary);

    let captured_instructions = Arc::new(Mutex::new(Vec::<String>::new()));
    let capture = Arc::clone(&captured_instructions);
    let canary_for_provider = canary.to_string();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            capture
                .lock()
                .unwrap()
                .push(req.system_instructions.clone());
            if let Some(delta) = &req.on_delta {
                delta("hello ".into());
                delta(format!("redacted {canary_for_provider}"));
            }
            Ok(response(&req, "done"))
        }),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("daemon").join("worktrees"),
        redaction,
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;
    let mut ws = engine.subscribe_ws();

    engine
        .execute_turn(
            &thread.id,
            "implement the verified behavior",
            CreatedBy::User,
            false,
        )
        .await
        .unwrap();

    let instructions = captured_instructions.lock().unwrap().clone();
    assert_eq!(instructions.len(), 1);
    assert!(
        instructions[0].contains("Run the verification gate before review or merge"),
        "scoped SKILL.md directive missing from system instructions:\n{}",
        instructions[0]
    );
    assert!(
        instructions[0].contains("## Repository Context Pack"),
        "token-budgeted context pack missing from system instructions:\n{}",
        instructions[0]
    );
    let mut saw_delta = false;
    let mut saw_secret = false;
    for _ in 0..12 {
        let event = tokio::time::timeout(std::time::Duration::from_millis(500), ws.recv())
            .await
            .unwrap()
            .unwrap();
        if let WsServerEvent::TokenDelta { delta, .. } = event {
            saw_delta = true;
            saw_secret |= delta.contains(canary);
            if delta.contains("[REDACTED_SECRET]") {
                break;
            }
        }
    }
    assert!(saw_delta, "no live TokenDelta event observed");
    assert!(!saw_secret, "raw secret reached the live websocket stream");

    let chunk_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orchestration_events WHERE event_type = 'stream.chunk'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(
        chunk_count >= 1,
        "StreamBatcher did not persist a coalesced chunk"
    );
    let leaked_chunks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orchestration_events WHERE event_type = 'stream.chunk' AND payload_json LIKE '%sk-wave4b-stream-secret-never-leak%'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(leaked_chunks, 0);

    let usage_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_ledger WHERE thread_id = ? AND uncached_input_tokens = 128 AND cost_usd IS NOT NULL",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        usage_rows, 1,
        "exact provider usage and USD cost were not recorded"
    );
}

#[tokio::test]
async fn autonomous_turn_defers_at_twenty_percent_human_reserve_idempotently() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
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
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;

    let snapshot = QuotaSnapshot {
        provider_account_id: "mock:test-account".into(),
        checked_at: chrono::Utc::now(),
        windows: vec![QuotaWindow {
            id: "session".into(),
            kind: QuotaWindowKind::Session,
            label: "session".into(),
            used_percent: 85.0,
            resets_at: Some(chrono::Utc::now() + chrono::Duration::minutes(30)),
            window_duration_mins: Some(300),
            model_ids: Some(vec!["mock-model".into()]),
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
        .ingest_quota_snapshot(json!({"provider":"mock", "snapshot": snapshot}))
        .await
        .unwrap();

    let first = engine
        .execute_turn(
            &thread.id,
            "background mission continuation",
            CreatedBy::System,
            false,
        )
        .await;
    assert!(
        first.is_err(),
        "background turn unexpectedly entered the human reserve"
    );
    assert!(first
        .unwrap_err()
        .to_string()
        .contains("20% human quota reserve"));
    let second = engine
        .execute_turn(
            &thread.id,
            "background mission continuation",
            CreatedBy::System,
            false,
        )
        .await;
    assert!(second.is_err());

    let retry_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'RETRY_RATE_LIMIT' AND status = 'PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        retry_rows, 1,
        "reserve deferral recovery was not idempotent"
    );

    // The reserve protects interactive humans: an actual user turn remains admissible.
    engine
        .execute_turn(&thread.id, "human priority request", CreatedBy::User, false)
        .await
        .unwrap();
}

#[tokio::test]
async fn review_guide_risk_matches_real_file_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let pr = engine
        .track_forge_pr(&json!({
            "repo":"nexus-tech-th/opensui",
            "number":88,
            "title":"Implement medium risk orchestrator control flow",
            "branch":"wave4b/control-plane",
            "head_sha":"medium-head-1",
            "files":[{"path":"crates/opensui-engine/src/orchestrator.rs","additions":42,"deletions":7}]
        }))
        .await
        .unwrap();
    let guide = engine.read_pr_guide(&pr.id).await.unwrap();
    assert_eq!(
        guide["risk_level"], "medium",
        "medium-risk core source PR was misclassified: {guide}"
    );
    assert!(guide["estimated_review_seconds"].as_u64().unwrap() <= 90);
    assert!(guide["walkthrough_steps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|step| {
            step["file_path"]
                .as_str()
                .unwrap_or("")
                .contains("orchestrator.rs")
        }));

    engine
        .track_forge_pr(&json!({
            "repo":"nexus-tech-th/opensui",
            "number":88,
            "title":"Implement medium risk orchestrator control flow",
            "branch":"wave4b/control-plane",
            "head_sha":"medium-head-2",
            "files":[{"path":"crates/opensui-engine/src/orchestrator.rs","additions":43,"deletions":7}]
        }))
        .await
        .unwrap();
    let stale_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pr_review_guides WHERE pull_request_id = ? AND status = 'stale' AND head_sha = 'medium-head-1'",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert_eq!(
        stale_count, 1,
        "moving the PR head did not invalidate the old review guide"
    );
}

#[tokio::test]
async fn takeover_locks_agent_writes_resume_injects_delta_and_checkpoint_restore_is_safe() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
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
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;

    let takeover = engine
        .create_thread_takeover(&thread.id, &json!({"user_note":"human inspection"}))
        .await
        .unwrap();
    let takeover_id = takeover["takeover"]["id"].as_str().unwrap().to_string();
    assert_eq!(takeover["takeover"]["status"], "HUMAN_CONTROL");
    let blocked = engine
        .execute_turn(&thread.id, "agent must not write", CreatedBy::User, false)
        .await;
    assert!(
        blocked.is_err(),
        "agent write was not blocked by the human takeover lease"
    );

    std::fs::write(
        repo.join("src/core/mod.rs"),
        "pub fn answer() -> usize { 43 }\n",
    )
    .unwrap();
    let resumed = engine
        .resume_thread_takeover(&takeover_id, &json!({"user_note":"adjusted answer"}))
        .await
        .unwrap();
    assert_eq!(resumed["takeover"]["status"], "COMPLETED");
    assert_eq!(resumed["lease"]["owner"], "AGENT");
    let mailbox_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mailbox_messages WHERE thread_id = ? AND payload_text LIKE '%Human Takeover Delta%'",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        mailbox_rows, 1,
        "redacted takeover delta was not injected into the thread mailbox"
    );

    engine
        .execute_turn(
            &thread.id,
            "continue after takeover",
            CreatedBy::User,
            false,
        )
        .await
        .unwrap();
    let checkpoint = db
        .list_checkpoints(&thread.id)
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    std::fs::write(
        repo.join("src/core/mod.rs"),
        "pub fn answer() -> usize { 99 }\n",
    )
    .unwrap();
    std::fs::write(repo.join("untracked-temp.txt"), "must be removed").unwrap();
    let restored = engine
        .restore_thread_checkpoint(&thread.id, &checkpoint.id)
        .await
        .unwrap();
    assert_eq!(restored["restored"], true);
    assert!(
        !repo.join("untracked-temp.txt").exists(),
        "checkpoint restore left untracked files behind"
    );
    let restored_source = std::fs::read_to_string(repo.join("src/core/mod.rs")).unwrap();
    assert!(
        restored_source.contains("43"),
        "checkpoint restore did not restore checkpoint contents: {restored_source}"
    );
}

#[tokio::test]
async fn attention_push_is_sealed_durable_and_cancelled_when_answered_elsewhere() {
    use base64::Engine as _;
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let redaction = RedactionRegistry::new();
    let engine = OrchestratorEngine::new(
        db.clone(),
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        redaction,
        None,
    );
    let connect_repo = opensui_connect::ConnectRepository::new(db.clone());
    let identity = opensui_connect::IdentityKeypair::generate();
    let device = connect_repo
        .insert_device(opensui_connect::NewConnectDevice {
            environment_id: "env-test".into(),
            label: "Test phone".into(),
            platform: "ios".into(),
            app_version: Some("0.1".into()),
            noise_public_key: identity.noise_public_key_b64(),
            signing_public_key: identity.signing_public_key_b64(),
            key_fingerprint: identity.noise_fingerprint(false),
            signing_key_fingerprint: identity.signing_fingerprint(),
            scopes: vec!["read-only".into()],
            paired_via: "test".into(),
            expires_at: None,
        })
        .await
        .unwrap();
    connect_repo.mark_device_trusted(&device.id).await.unwrap();

    let key_material = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([9u8; 32]);
    let scope = opensui_vault::SecretScope {
        thread_id: "system".into(),
        agent_id: "system".into(),
        label: "push-notification-key".into(),
    };
    let secret_ref = engine
        .vault()
        .store_secret(scope, &key_material, chrono::Duration::days(1), false)
        .unwrap();
    let key_ref_json = serde_json::to_string(&secret_ref).unwrap();
    let push_device_id = connect_repo
        .insert_push_device(opensui_connect::NewPushDevice {
            connect_device_id: device.id.clone(),
            platform: "ios".into(),
            provider: "apns".into(),
            push_token_secret_ref: None,
            webpush_endpoint: None,
            webpush_p256dh: None,
            webpush_auth_secret_ref: None,
            notification_key_ref: key_ref_json,
            language: Some("en".into()),
            level: "active".into(),
            preview_mode: "when-unlocked".into(),
            sound: Some("default".into()),
        })
        .await
        .unwrap();

    let agent_row: String = sqlx::query_scalar(
        "INSERT INTO agents (id, name, role_title, execution_role, workspace_path, standing_instructions, droplet_config_json, primary_provider, primary_model, reasoning_effort, backup_models_json, delegation_policy_json, access_policy, busy_message_mode, handoff_token_cap, auto_compact_threshold_pct, created_at, updated_at) VALUES ('agt_push_test','Push','Orchestrator','orchestrator','.','','{}','mock','mock','high','[]','{}','ask_first','queue',8000,75,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z') RETURNING id"
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    let item = db
        .create_attention_item(
            &agent_row,
            None,
            None,
            AttentionKind::CommandApproval,
            "Approve deployment",
            "Review the production command",
            &["Approve".into()],
        )
        .await
        .unwrap();
    engine.queue_attention_notifications(&item).await;

    let row = sqlx::query("SELECT sealed_payload, payload_nonce, status, priority FROM push_outbox WHERE push_device_id = ?")
        .bind(&push_device_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    let ciphertext: Vec<u8> = sqlx::Row::get(&row, "sealed_payload");
    let nonce: Vec<u8> = sqlx::Row::get(&row, "payload_nonce");
    assert!(!ciphertext.is_empty());
    assert_eq!(nonce.len(), 12);
    assert!(!String::from_utf8_lossy(&ciphertext).contains("Approve deployment"));
    assert_eq!(sqlx::Row::get::<String, _>(&row, "status"), "pending");
    assert_eq!(sqlx::Row::get::<i64, _>(&row, "priority"), 10);

    engine.attention_answered_elsewhere(&item.id).await;
    let status: String =
        sqlx::query_scalar("SELECT status FROM push_outbox WHERE push_device_id = ?")
            .bind(&push_device_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(status, "cancelled");
}


// ---------- Wave 4B remediation regression tests (R3) ----------

/// P0-1: a secret split across multiple streaming deltas must never reach the websocket
/// token stream or the persisted assistant message in raw form.
#[tokio::test]
async fn streaming_redactor_never_leaks_secret_split_across_deltas() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let canary = "sk-splitsecret-abcdef1234567890";
    let redaction = RedactionRegistry::new();
    redaction.register_secret(canary);

    let providers = ProviderRegistry::new();
    let secret = canary.to_string();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            if let Some(delta) = &req.on_delta {
                // Split the secret across tiny deltas — no single chunk matches.
                let pieces: Vec<String> = secret
                    .chars()
                    .collect::<Vec<_>>()
                    .chunks(3)
                    .map(|c| c.iter().collect())
                    .collect();
                delta("prefix ".into());
                for piece in pieces {
                    delta(piece);
                }
                delta(" suffix".into());
            }
            Ok(response(&req, "done"))
        }),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("daemon").join("worktrees"),
        redaction,
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;
    let mut ws = engine.subscribe_ws();

    engine
        .execute_turn(&thread.id, "go", CreatedBy::User, false)
        .await
        .unwrap();

    let mut assembled = String::new();
    for _ in 0..200 {
        match tokio::time::timeout(std::time::Duration::from_millis(300), ws.recv()).await {
            Ok(Ok(WsServerEvent::TokenDelta { delta, .. })) => {
                assert!(
                    !delta.contains(canary),
                    "raw secret fragment sequence leaked in a single TokenDelta: {delta:?}"
                );
                assembled.push_str(&delta);
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    assert!(
        !assembled.contains(canary),
        "reassembled websocket stream contains the raw secret"
    );

    let stored: String = sqlx::query_scalar(
        "SELECT COALESCE((SELECT content FROM thread_messages WHERE thread_id = ? AND role = 'assistant' ORDER BY created_at DESC LIMIT 1), '')",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(
        !stored.contains(canary),
        "persisted assistant message contains raw secret"
    );
}

/// P1-1: concurrent pops of the same mailbox row resolve atomically — exactly one winner,
/// and two queued messages dispatch strictly one at a time.
#[tokio::test]
async fn pop_next_mailbox_is_atomic_under_concurrency() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("daemon").join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;

    let now = chrono::Utc::now().to_rfc3339();
    for ix in 0..2 {
        sqlx::query(
            "INSERT INTO mailbox_messages (id, thread_id, created_by, payload_text, status, created_at) VALUES (?, ?, 'user', ?, 'PENDING', ?)",
        )
        .bind(format!("mb{ix}"))
        .bind(&thread.id)
        .bind(format!("payload {ix}"))
        .bind(&now)
        .execute(db.pool())
        .await
        .unwrap();
    }

    // Race eight concurrent poppers for the same thread: exactly one wins each row.
    let mut handles = Vec::new();
    for _ in 0..8 {
        let db = db.clone();
        let tid = thread.id.clone();
        handles.push(tokio::spawn(async move { db.pop_next_mailbox(&tid).await.unwrap() }));
    }
    let mut payloads = Vec::new();
    for h in handles {
        if let Some(msg) = h.await.unwrap() {
            payloads.push(msg.payload_text);
        }
    }
    assert!(
        !payloads.is_empty() && payloads.len() <= 2,
        "winners must be bounded by row count, got {payloads:?}"
    );
    let unique: std::collections::HashSet<_> = payloads.iter().collect();
    assert_eq!(
        unique.len(),
        payloads.len(),
        "no row may be popped twice concurrently: {payloads:?}"
    );
    assert_eq!(payloads[0], "payload 0", "oldest message dispatches first");

    // Drain any remainder: strict FIFO order is preserved across the whole sequence.
    let mut drained = payloads.clone();
    while let Some(msg) = db.pop_next_mailbox(&thread.id).await.unwrap() {
        drained.push(msg.payload_text);
    }
    assert_eq!(drained, vec!["payload 0".to_string(), "payload 1".to_string()]);
    assert!(db.pop_next_mailbox(&thread.id).await.unwrap().is_none());
}

/// P1-12: stale RUNNING outbox rows are requeued by the crash-recovery reaper.
#[tokio::test]
async fn stale_running_outbox_rows_are_requeued() {
    let db = Database::connect_in_memory().await.unwrap();
    let stale = (chrono::Utc::now() - chrono::Duration::minutes(10)).to_rfc3339();
    sqlx::query(
        "INSERT INTO outbox_effects (id, kind, payload_json, status, attempts, run_after, created_at, updated_at) VALUES ('ob1', 'parent-thread-wakeup', '{}', 'RUNNING', 1, ?, ?, ?)",
    )
    .bind(&stale).bind(&stale).bind(&stale)
    .execute(db.pool()).await.unwrap();
    let requeued = db.requeue_stale_running_outbox(5 * 60 * 1000).await.unwrap();
    assert_eq!(requeued, 1);
    let status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id = 'ob1'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "PENDING");
}
