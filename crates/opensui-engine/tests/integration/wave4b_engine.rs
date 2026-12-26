use std::path::Path;
use std::sync::{Arc, Mutex};

use opensui_acp::{MockProviderAdapter, ProviderRegistry, ProviderTurnResponse, TokenUsage};
use opensui_db::Database;
use opensui_engine::{EngineError, OrchestratorEngine, ReviewHeadExpectation};
use opensui_forge::{
    ForgeRepository, Mergeability, PullRequestDetail, PullRequestState, ReviewDecision,
};
use opensui_protocol::*;
use opensui_quota::{ProbeEvidence, QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind};
use opensui_vault::RedactionRegistry;
use serde_json::json;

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

fn provider_pr_detail(head_sha: &str, review_decision: ReviewDecision) -> PullRequestDetail {
    PullRequestDetail {
        provider: "github".into(),
        host: "github.com".into(),
        repository: "opensui/mobile-parity".into(),
        number: 42,
        url: "https://github.com/opensui/mobile-parity/pull/42".into(),
        title: "Port LoginScreen.kt parity slice".into(),
        body: String::new(),
        author: None,
        head_branch: "parity/auth-login".into(),
        base_branch: "main".into(),
        head_sha: head_sha.into(),
        state: PullRequestState::Open,
        is_draft: false,
        mergeability: Mergeability::Unknown,
        rebase_required: None,
        review_decision,
        checks: Vec::new(),
        labels: Vec::new(),
        reviewers: Vec::new(),
        additions: 12,
        deletions: 2,
        changed_files: 1,
        files: Vec::new(),
        updated_at: chrono::Utc::now(),
        merged_at: None,
        closed_at: None,
        merge_commit_sha: None,
        merge_queue_removal_id: None,
        raw: json!({}),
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
    let captured_turn_deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let capture = Arc::clone(&captured_instructions);
    let capture_deltas = Arc::clone(&captured_turn_deltas);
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
            capture_deltas.lock().unwrap().push(
                req.turn_context_deltas
                    .iter()
                    .map(|delta| delta.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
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
    let turn_deltas = captured_turn_deltas.lock().unwrap().clone();
    assert_eq!(turn_deltas.len(), 1);
    assert!(
        turn_deltas[0].contains("Run the verification gate before review or merge"),
        "scoped SKILL.md directive missing from bounded turn-context delta:\n{}",
        turn_deltas[0]
    );
    assert!(
        !instructions[0].contains("Run the verification gate before review or merge"),
        "volatile cognition should not invalidate the cacheable system prompt"
    );
    assert!(
        turn_deltas[0].contains("Repository Context Pack"),
        "token-budgeted context pack missing from bounded turn-context delta:\n{}",
        turn_deltas[0]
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
        .contains("configured human quota reserve"));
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
async fn forge_pr_listing_exposes_stored_owner_review_decision() {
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
            "repo":"opensui/mobile-parity",
            "number":42,
            "title":"Port LoginScreen.kt parity slice",
            "branch":"parity/auth-login",
            "head_sha":"head-before-owner-review",
            "files":[{"path":"src/LoginScreen.kt","additions":12,"deletions":2}]
        }))
        .await
        .unwrap();
    let wire = serde_json::to_value(&pr).unwrap();
    assert_eq!(
        wire.get("head_sha").and_then(|v| v.as_str()),
        Some("head-before-owner-review")
    );
    assert!(
        wire.get("owner_review_decision")
            .is_some_and(|v| v.is_null())
            && wire
                .get("owner_reviewed_head_sha")
                .is_some_and(|v| v.is_null())
            && wire.get("owner_reviewed_at").is_some_and(|v| v.is_null()),
        "absent owner fields must be explicit nulls to match the TypeScript contract"
    );

    let review = engine
        .review_forge_pr(
            &pr.id,
            "request_changes",
            Some("Please cover the edge case."),
            ReviewHeadExpectation::Observed(Some("head-before-owner-review".into())),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        review
            .get("owner_reviewed_head_sha")
            .and_then(|v| v.as_str()),
        Some("head-before-owner-review")
    );
    let audit_payload: String = sqlx::query_scalar(
        "SELECT payload_json FROM audit_events WHERE action = 'forge.pr.review' AND target_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    let audit_payload: serde_json::Value = serde_json::from_str(&audit_payload).unwrap();
    assert_eq!(
        audit_payload.get("head_sha").and_then(|v| v.as_str()),
        Some("head-before-owner-review"),
        "the owner decision and its scoped audit evidence must be written together"
    );
    let listed = engine.list_forge_prs().await.unwrap();
    assert_eq!(listed[0].status, "open");
    assert_eq!(listed[0].review_decision.as_deref(), Some("unknown"));
    assert_eq!(
        listed[0].owner_review_decision.as_deref(),
        Some("changes_requested"),
        "the owner decision must survive in the PR summary contract"
    );
    assert_eq!(
        listed[0].owner_reviewed_head_sha.as_deref(),
        Some("head-before-owner-review")
    );

    engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Observed(Some("head-before-owner-review".into())),
            None,
            None,
        )
        .await
        .unwrap();
    let listed = engine.list_forge_prs().await.unwrap();
    assert_eq!(listed[0].status, "open");
    assert_eq!(listed[0].owner_review_decision.as_deref(), Some("approved"));
}

#[tokio::test]
async fn owner_review_survives_same_head_provider_resync_and_remain_scoped_to_that_head() {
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
            "repo":"opensui/mobile-parity",
            "number":42,
            "title":"Port LoginScreen.kt parity slice",
            "branch":"parity/auth-login",
            "head_sha":"head-a",
            "files":[{"path":"src/LoginScreen.kt","additions":12,"deletions":2}]
        }))
        .await
        .unwrap();
    engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Observed(Some("head-a".into())),
            None,
            None,
        )
        .await
        .unwrap();

    let forge = ForgeRepository::new(engine.db());
    forge
        .upsert_pull_request(&provider_pr_detail(
            "head-a",
            ReviewDecision::ReviewRequired,
        ))
        .await
        .unwrap();
    let listed = engine.list_forge_prs().await.unwrap();
    assert_eq!(
        listed[0].review_decision.as_deref(),
        Some("review_required")
    );
    assert_eq!(listed[0].owner_review_decision.as_deref(), Some("approved"));
    assert_eq!(listed[0].owner_reviewed_head_sha.as_deref(), Some("head-a"));
    assert_eq!(listed[0].head_sha.as_deref(), Some("head-a"));

    forge
        .upsert_pull_request(&provider_pr_detail("head-b", ReviewDecision::Unknown))
        .await
        .unwrap();
    let listed = engine.list_forge_prs().await.unwrap();
    assert_eq!(listed[0].head_sha.as_deref(), Some("head-b"));
    assert_eq!(listed[0].owner_review_decision.as_deref(), Some("approved"));
    assert_eq!(listed[0].owner_reviewed_head_sha.as_deref(), Some("head-a"));
}

#[tokio::test]
async fn review_conflicts_when_provider_moved_before_click_and_writes_nothing() {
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
            "repo":"opensui/mobile-parity",
            "number":42,
            "title":"Port LoginScreen.kt parity slice",
            "branch":"parity/auth-login",
            "head_sha":"head-a",
            "files":[{"path":"src/LoginScreen.kt","additions":12,"deletions":2}]
        }))
        .await
        .unwrap();
    ForgeRepository::new(engine.db())
        .upsert_pull_request(&provider_pr_detail("head-b", ReviewDecision::Unknown))
        .await
        .unwrap();

    let err = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Observed(Some("head-a".into())),
            None,
            None,
        )
        .await
        .unwrap_err();
    match err {
        EngineError::ForgePrHeadConflict {
            expected_head_sha,
            current_head_sha,
        } => {
            assert_eq!(expected_head_sha.as_deref(), Some("head-a"));
            assert_eq!(current_head_sha.as_deref(), Some("head-b"));
        }
        other => panic!("expected head conflict, got {other:?}"),
    }
    let owner_state: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT owner_review_decision, owner_reviewed_head_sha, owner_reviewed_at FROM pull_requests WHERE id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert_eq!(owner_state, (None, None, None));
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action = 'forge.pr.review' AND target_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert_eq!(audit_count, 0);
}

#[tokio::test]
async fn review_caller_without_observed_head_is_recorded_unscoped() {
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
            "repo":"opensui/mobile-parity",
            "number":42,
            "title":"Port LoginScreen.kt parity slice",
            "branch":"parity/auth-login",
            "head_sha":"head-a",
            "files":[{"path":"src/LoginScreen.kt","additions":12,"deletions":2}]
        }))
        .await
        .unwrap();

    let review = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        review.get("owner_review_decision").and_then(|v| v.as_str()),
        Some("approved")
    );
    assert!(review
        .get("owner_reviewed_head_sha")
        .is_some_and(|v| v.is_null()));
    let listed = engine.list_forge_prs().await.unwrap();
    assert_eq!(listed[0].owner_review_decision.as_deref(), Some("approved"));
    assert_eq!(listed[0].owner_reviewed_head_sha, None);
}

#[tokio::test]
async fn review_of_unknown_placeholder_head_is_recorded_unscoped() {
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
            "repo":"opensui/mobile-parity",
            "number":42,
            "title":"Port LoginScreen.kt parity slice",
            "branch":"parity/auth-login",
            "head_sha":"unknown",
            "files":[{"path":"src/LoginScreen.kt","additions":12,"deletions":2}]
        }))
        .await
        .unwrap();

    let review = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Observed(Some("unknown".into())),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(review
        .get("owner_reviewed_head_sha")
        .is_some_and(|v| v.is_null()));
    let listed = engine.list_forge_prs().await.unwrap();
    assert_eq!(listed[0].owner_reviewed_head_sha, None);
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
            pairing_session_id: None,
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
        handles.push(tokio::spawn(async move {
            db.pop_next_mailbox(&tid).await.unwrap()
        }));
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
    assert_eq!(
        drained,
        vec!["payload 0".to_string(), "payload 1".to_string()]
    );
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
    let requeued = db
        .requeue_stale_running_outbox(5 * 60 * 1000)
        .await
        .unwrap();
    assert_eq!(requeued, 1);
    let status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id = 'ob1'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "PENDING");
}

// ---------- R3b regression tests ----------

fn structured_response(
    _req: &opensui_acp::ProviderTurnRequest,
    valid: bool,
) -> ProviderTurnResponse {
    ProviderTurnResponse {
        provider_session_id: format!("sess_{}", uuid::Uuid::new_v4().simple()),
        assistant_text: "done".into(),
        usage: TokenUsage {
            uncached_input_tokens: 64,
            cached_input_tokens: 0,
            output_tokens: 32,
            reasoning_tokens: 8,
        },
        resumed_existing_session: false,
        structured_output: if valid {
            Some(json!({
                "summary": "implemented the slice",
                "files_changed": ["src/core/mod.rs"],
                "verification": {"passed": true},
                "risks": []
            }))
        } else {
            // Missing required keys: schema validation must fail terminally.
            Some(json!({"unexpected": true}))
        },
        metadata: json!({"mock": true}),
    }
}

/// P1-13: with Account A exhausted (90% used) and Account B fresh (20% used) on the same
/// provider, a turn whose concrete binding is Account A MUST defer — the freshness of
/// sibling Account B must never launder headroom across accounts.
#[tokio::test]
async fn multi_account_reserve_binds_to_the_concrete_execution_account() {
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

    let snap = |account: &str, used: f64| {
        json!({"provider":"mock", "snapshot": {
            "provider_account_id": account,
            "checked_at": chrono::Utc::now(),
            "windows": [{
                "id": "session", "kind": "session", "label": "session",
                "used_percent": used,
                "resets_at": chrono::Utc::now() + chrono::Duration::minutes(30),
                "window_duration_mins": 300,
                "model_ids": ["mock-model"], "provider_ids": null,
                "unit": "percent_only", "used_amount": null, "limit_amount": null
            }],
            "reset_credits": null, "zero_spend_cap": false,
            "evidence": "native_exact", "staleness_seconds": 0,
            "unavailable": null, "raw_hash": null
        }})
    };

    // Phase 1: only Account A exists (fresh) — a user turn executes and binds sticky to A.
    engine
        .ingest_quota_snapshot(snap("acct-a", 50.0))
        .await
        .unwrap();
    engine
        .execute_turn(&thread.id, "bind me", CreatedBy::User, false)
        .await
        .unwrap();
    let (attributed, reserve_hint): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT provider_account_id, json_extract(metadata_json, '$.reserve_evaluation_account_id') FROM usage_ledger WHERE thread_id = ? ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        attributed, None,
        "legacy host CLI account attribution must remain null without provider verification"
    );
    assert_eq!(
        reserve_hint.as_deref(),
        Some("acct-a"),
        "first turn must retain account A only as an internal reserve heuristic"
    );

    // Phase 2: A degrades to 90% used (10% remaining); fresh Account B appears at 20% used.
    engine
        .ingest_quota_snapshot(snap("acct-a", 90.0))
        .await
        .unwrap();
    engine
        .ingest_quota_snapshot(snap("acct-b", 20.0))
        .await
        .unwrap();

    // A background turn bound to A must defer DESPITE B having 80% headroom.
    let deferred = engine
        .execute_turn(&thread.id, "background work", CreatedBy::System, false)
        .await;
    assert!(
        deferred.is_err(),
        "turn bound to exhausted account A must not launder headroom through fresh account B"
    );
}

/// W7-4: an explicit provider-instance pin binds reserve evaluation only to the quota
/// account verified by provider identity evidence. A fresh sibling account must not
/// launder headroom for an exhausted pinned account.
#[tokio::test]
async fn provider_instance_reserve_uses_verified_identity_not_best_headroom() {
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
    let (agent, _unpinned_thread) = agent_and_thread(&engine, &repo_path).await;

    let now = chrono::Utc::now();
    db.create_provider_instance(&ProviderInstance {
        id: "pinst-verified-reserve".into(),
        provider_id: "mock".into(),
        display_name: "Verified exhausted identity".into(),
        auth_method: ProviderAuthMethod::CliHosted,
        auth_state: ProviderAuthState::SignedIn,
        account_label: Some("verified@example.com / Example Workspace".into()),
        base_url: None,
        default_model: None,
        default_reasoning_effort: None,
        enabled: true,
        is_default: false,
        has_api_key: false,
        api_key_env_var: None,
        last_checked_at: Some(now),
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    let thread = engine
        .create_thread_with_options(
            &agent.id,
            "pinned reserve thread",
            Some(&repo_path),
            opensui_engine::provider_control::CreateThreadExecutionOptions {
                provider_instance_id: Some(Some("pinst-verified-reserve".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let snap = |account: &str, used: f64, email: Option<&str>| {
        let mut body = json!({"provider":"mock", "snapshot": {
            "provider_account_id": account,
            "checked_at": chrono::Utc::now(),
            "windows": [{
                "id": "session", "kind": "session", "label": "session",
                "used_percent": used,
                "resets_at": chrono::Utc::now() + chrono::Duration::minutes(30),
                "window_duration_mins": 300,
                "model_ids": ["mock-model"], "provider_ids": null,
                "unit": "percent_only", "used_amount": null, "limit_amount": null
            }],
            "reset_credits": null, "zero_spend_cap": false,
            "evidence": "native_exact", "staleness_seconds": 0,
            "unavailable": null, "raw_hash": null
        }});
        if let Some(email) = email {
            body["account_email"] = json!(email);
        }
        body
    };
    engine
        .ingest_quota_snapshot(snap("acct-exhausted", 90.0, Some("verified@example.com")))
        .await
        .unwrap();
    engine
        .ingest_quota_snapshot(snap("acct-fresh-sibling", 20.0, Some("other@example.com")))
        .await
        .unwrap();

    let deferred = engine
        .execute_turn(&thread.id, "background work", CreatedBy::System, false)
        .await;
    let err =
        deferred.expect_err("exhausted verified pinned account must defer despite fresh sibling");
    assert!(
        err.to_string().contains("human quota reserve"),
        "unexpected error: {err}"
    );
    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger WHERE thread_id = ?")
            .bind(&thread.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        usage_count, 0,
        "reserve-deferred turn must not record usage"
    );

    // Missing/ambiguous provider identity must not skip the reserve for non-interactive
    // work: it defers with explicit verification evidence, while the human interactive
    // exemption remains intact.
    db.create_provider_instance(&ProviderInstance {
        id: "pinst-unverified-reserve".into(),
        provider_id: "mock".into(),
        display_name: "Unverified identity".into(),
        auth_method: ProviderAuthMethod::CliHosted,
        auth_state: ProviderAuthState::SignedIn,
        account_label: None,
        base_url: None,
        default_model: None,
        default_reasoning_effort: None,
        enabled: true,
        is_default: false,
        has_api_key: false,
        api_key_env_var: None,
        last_checked_at: Some(now),
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    let unverified_thread = engine
        .create_thread_with_options(
            &agent.id,
            "unverified reserve thread",
            Some(&repo_path),
            opensui_engine::provider_control::CreateThreadExecutionOptions {
                provider_instance_id: Some(Some("pinst-unverified-reserve".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let err = engine
        .execute_turn(
            &unverified_thread.id,
            "background requires exact account identity",
            CreatedBy::System,
            false,
        )
        .await
        .expect_err("unverified configured instance must fail closed for background work");
    assert!(
        err.to_string().contains("identity needs verification"),
        "unexpected error: {err}"
    );
    engine
        .execute_turn(
            &unverified_thread.id,
            "explicit interactive exemption",
            CreatedBy::User,
            false,
        )
        .await
        .expect("interactive user turn remains exempt from the reserve gate");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn human_takeover_preempts_turn_with_zero_post_takeover_commits() {
    finish_provider_poll_after_takeover(FinalPoll::Complete).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_provider_error_during_takeover_is_recorded_once() {
    finish_provider_poll_after_takeover(FinalPoll::Fail).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_expiry_during_takeover_does_not_dispatch_a_retry() {
    finish_provider_poll_after_takeover(FinalPoll::Expired).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_provider_poll_releases_the_thread_after_takeover() {
    finish_provider_poll_after_takeover(FinalPoll::Stall).await;
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum FinalPoll {
    Complete,
    Fail,
    Expired,
    Stall,
}

async fn finish_provider_poll_after_takeover(final_poll: FinalPoll) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    // Only the handoff needs Git. Keep repository indexing out of the
    // dispatch watchdog on hosts with slow process startup.
    std::fs::create_dir(&repo).unwrap();
    let repo_path = repo.to_string_lossy().to_string();
    let providers = ProviderRegistry::new();
    let (provider_started_tx, mut provider_started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let (delta_tx, mut delta_rx) = tokio::sync::mpsc::unbounded_channel();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            provider_started_tx
                .send(req.mcp_session_token.clone().unwrap())
                .unwrap();
            if final_poll == FinalPoll::Expired && req.resume_session_id.is_none() {
                return Ok(response(&req, "unexpected retry"));
            }
            // Hold the adapter's final poll open until the operator owns the thread.
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            if let Some(on_delta) = &req.on_delta {
                on_delta("late post-takeover provider output".into());
            }
            delta_tx.send(()).unwrap();
            if final_poll == FinalPoll::Fail {
                return Err(opensui_acp::ProviderError::ExecutionFailed {
                    provider: "mock".into(),
                    message: "private fixture failure".into(),
                });
            }
            if final_poll == FinalPoll::Expired {
                return Err(opensui_acp::ProviderError::SessionExpired {
                    provider: "mock".into(),
                    session_id: "expired-session".into(),
                });
            }
            Ok(response(&req, "slow completion"))
        }),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;

    if final_poll == FinalPoll::Expired {
        db.update_thread_session(
            &thread.id,
            "mock",
            "mock-model",
            Some("expired-session"),
            false,
            None,
        )
        .await
        .unwrap();
    }
    let mut ws = engine.subscribe_ws();
    // Drive the lease owner here. The engine still runs the adapter on a separate
    // task, so its synchronous final poll can remain in flight across the handoff.
    let mut turn =
        Box::pin(engine.execute_turn(&thread.id, "long running work", CreatedBy::User, false));
    let token = tokio::select! {
        _ = &mut turn => panic!("turn ended before provider dispatch"),
        started = tokio::time::timeout(std::time::Duration::from_secs(2), provider_started_rx.recv()) => {
            started.expect("provider dispatch did not start").expect("provider start signal closed")
        }
    };
    assert!(engine.mcp_sessions().resolve(&token).is_some());
    init_repo(&repo);
    let takeover = async {
        let handoff = engine
            .create_thread_takeover(&thread.id, &json!({"user_note": "stop"}))
            .await
            .unwrap();
        assert_eq!(handoff["takeover"]["status"], "HUMAN_CONTROL");
        assert!(handoff["takeover"]["before_checkpoint_ref"]
            .as_str()
            .unwrap()
            .starts_with(&format!("refs/opensui/checkpoints/{}/", thread.id)));
    };

    let outcome = if final_poll == FinalPoll::Stall {
        // Let cancellation race the actual checkpoint work. The turn must settle
        // without any help from the blocked adapter.
        let ((), outcome) = tokio::join!(
            takeover,
            tokio::time::timeout(std::time::Duration::from_secs(2), turn)
        );
        let outcome = outcome.expect("takeover held the thread while the provider was stuck");
        assert_eq!(
            db.get_thread(&thread.id).await.unwrap().work_state,
            WorkState::Idle
        );
        assert!(engine.mcp_sessions().resolve(&token).is_none());
        release_tx.send(()).unwrap();
        outcome
    } else {
        // Takeover signals cancellation *before* capturing its Git checkpoint.
        // Finish the handoff before polling the turn again, so Git latency cannot
        // consume the final-poll grace. Poll the cancellation branch first to
        // revoke the token and abort the task, then immediately unblock the poll.
        takeover.await;
        let (outcome, ()) = tokio::join!(biased; turn, async {
            assert!(engine.mcp_sessions().resolve(&token).is_none());
            release_tx.send(()).unwrap();
        });
        outcome
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), delta_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(outcome, Err(EngineError::PermissionDenied(_))),
        "preempted turn must not succeed after takeover"
    );
    assert!(
        provider_started_rx.try_recv().is_err(),
        "unexpected second dispatch"
    );
    assert!(db.list_checkpoints(&thread.id).await.unwrap().is_empty());
    while !ws.is_empty() {
        let event = ws.try_recv().unwrap();
        assert!(!matches!(
            event,
            WsServerEvent::TokenDelta { .. } | WsServerEvent::CheckpointRecorded { .. }
        ));
        if let WsServerEvent::MessageAppended { message } = event {
            assert_ne!(message.role, MessageRole::Assistant);
        }
    }

    let assistant_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND role = 'assistant'",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        assistant_count, 0,
        "post-takeover assistant message committed"
    );
    let usage_rows = sqlx::query(
        "SELECT provider, turn_seq, usage_status, uncached_input_tokens, output_tokens, metadata_json FROM usage_ledger WHERE thread_id = ?",
    )
    .bind(&thread.id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        usage_rows.len(),
        1,
        "cancelled turn must have exactly one usage row"
    );
    let usage_row = &usage_rows[0];
    assert_eq!(sqlx::Row::get::<String, _>(usage_row, "provider"), "mock");
    assert_eq!(
        sqlx::Row::get::<Option<i64>, _>(usage_row, "turn_seq"),
        None
    );
    let status = sqlx::Row::get::<String, _>(usage_row, "usage_status");
    let input = sqlx::Row::get::<i64, _>(usage_row, "uncached_input_tokens");
    let output = sqlx::Row::get::<i64, _>(usage_row, "output_tokens");
    let raw_metadata = sqlx::Row::get::<String, _>(usage_row, "metadata_json");
    let metadata: serde_json::Value = serde_json::from_str(&raw_metadata).unwrap();
    if matches!(final_poll, FinalPoll::Fail | FinalPoll::Expired) {
        assert_eq!((status.as_str(), input, output), ("UNAVAILABLE", 0, 0));
        assert_eq!(metadata["terminal_provider_error"], true);
        assert_eq!(metadata["actual_usage_unknown"], true);
        assert_eq!(
            metadata["failure_kind"],
            if final_poll == FinalPoll::Expired {
                "session_expired"
            } else {
                "execution_failed"
            }
        );
        assert!(!raw_metadata.contains("private fixture failure"));
        assert!(!raw_metadata.contains("expired-session"));
    } else if final_poll == FinalPoll::Stall {
        assert_eq!((status.as_str(), input, output), ("UNAVAILABLE", 0, 0));
        assert_eq!(metadata["cancelled_before_completion"], true);
        assert_eq!(metadata["actual_usage_unknown"], true);
    } else {
        assert_eq!((status.as_str(), input, output), ("COMPLETE", 128, 48));
        assert_eq!(metadata["discarded_by_takeover"], true);
    }
    let stream_chunk_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orchestration_events WHERE thread_id = ? AND event_type = 'stream.chunk'",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        stream_chunk_count, 0,
        "post-takeover provider delta persisted as a stream chunk"
    );
}

/// P1-3: invalid structured output escaping the closed loop routes to the terminal
/// finalizer — task Failed, in-memory locks released (a second overlapping delegation
/// succeeds), and the parent durably woken.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_error_finalizer_fails_task_releases_locks_and_wakes_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| Ok(structured_response(&req, false))),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;

    let req = DelegateTaskRequest {
        client_request_id: Some("finalizer-test".into()),
        title: "schema-invalid child".into(),
        task: "produce output".into(),
        role: DelegationRole::Implementation,
        target: None,
        isolation: IsolationMode::Shared,
        base_ref: None,
        target_paths: vec!["src/core/**".into()],
        verify_command: None,
        max_retries: 0,
        requested_access_policy: None,
        output_schema: Some(opensui_missions::default_worker_output_schema()),
        mode: DelegationMode::Async,
        target_environment_id: None,
        remote_repo_path: None,
    };
    let task = engine.spawn_delegated_task(&thread.id, req).await.unwrap();

    // Wait for terminal state.
    let mut terminal = None;
    for _ in 0..100 {
        let t = engine.db().get_delegated_task(&task.id).await.unwrap();
        if matches!(
            t.work_state,
            WorkState::Failed | WorkState::ResultAvailable | WorkState::Cancelled
        ) {
            terminal = Some(t);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let terminal = terminal.expect("task never reached terminal state");
    assert_eq!(
        terminal.work_state,
        WorkState::Failed,
        "invalid structured output must fail the task terminally"
    );

    // Locks released: a second delegation overlapping the same paths must succeed.
    let req2 = DelegateTaskRequest {
        client_request_id: Some("finalizer-test-2".into()),
        title: "overlap probe".into(),
        task: "probe".into(),
        role: DelegationRole::Implementation,
        target: None,
        isolation: IsolationMode::Shared,
        base_ref: None,
        target_paths: vec!["src/core/**".into()],
        verify_command: None,
        max_retries: 0,
        requested_access_policy: None,
        output_schema: None,
        mode: DelegationMode::Async,
        target_environment_id: None,
        remote_repo_path: None,
    };
    engine
        .spawn_delegated_task(&thread.id, req2)
        .await
        .expect("in-memory path locks were not released after terminal failure");

    // Parent woken: either the inline wake already appended the wakeup prompt or the
    // durable idempotent outbox effect guarantees it.
    let mut woken_messages = 0;
    let mut wake_effects = 0;
    for _ in 0..100 {
        woken_messages = sqlx::query_scalar(
            "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND content LIKE '%Delegated Subagent Completion Wakeup%'",
        )
        .bind(&thread.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        wake_effects = sqlx::query_scalar(
            "SELECT COUNT(*) FROM outbox_effects WHERE payload_json LIKE '%Delegated Subagent Completion Wakeup%'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        if woken_messages + wake_effects > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        woken_messages + wake_effects > 0,
        "parent was never woken after terminal failure"
    );
}

/// Helper: engine with a structured-output-valid mock for mission child loops.
async fn mission_engine(tmp: &tempfile::TempDir) -> (Arc<OrchestratorEngine>, Database, String) {
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| Ok(structured_response(&req, true))),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees-m"),
        RedactionRegistry::new(),
        None,
    );
    (engine, db, repo_path)
}

fn greenfield_config() -> serde_json::Value {
    json!({
        "greenfield": {"milestones": [{
            "key": "foundation",
            "title": "Foundation",
            "target_paths": ["src/**"],
            "acceptance_criteria": ["foundation exists"],
            "slices": [{
                "key": "core",
                "title": "Core slice",
                "target_paths": ["src/core/**"],
                "acceptance_criteria": ["core behavior verified"]
            }]
        }]}
    })
}

/// P1-2: mission tick -> fast child finishes -> attempt terminal, item out of Delegated,
/// durable + in-memory locks released, MissionUpdated semantics intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mission_reconcile_e2e_terminal_child_releases_locks_and_completes_item() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db, repo_path) = mission_engine(&tmp).await;
    let mission = engine
        .create_mission_with_config(
            "reconcile mission",
            "greenfield_build",
            Some(&repo_path),
            Some("build slices"),
            Some(&greenfield_config()),
        )
        .await
        .unwrap();

    // The first tick provisions the orchestrator thread and initializes the plan;
    // dispatch happens once items exist and are ready.
    let tick1 = engine.mission_tick(&mission.id).await.unwrap();
    let tick2 = engine.mission_tick(&mission.id).await.unwrap();
    let dbg_ticks = json!({"t1": tick1, "t2": tick2});

    // Wait until every attempt is terminal.
    let mut terminal_rows = 0i64;
    let mut total = 0i64;
    for _ in 0..160 {
        total = sqlx::query_scalar(
            "SELECT COUNT(*) FROM mission_attempts a JOIN mission_items i ON i.id = a.mission_item_id WHERE i.mission_id = ?",
        )
        .bind(&mission.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        terminal_rows = sqlx::query_scalar(
            "SELECT COUNT(*) FROM mission_attempts a JOIN mission_items i ON i.id = a.mission_item_id WHERE i.mission_id = ? AND a.status IN ('COMPLETED','FAILED','CANCELLED')",
        )
        .bind(&mission.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        if total > 0 && terminal_rows == total {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        total > 0,
        "tick never created mission attempts: {}",
        serde_json::to_string_pretty(&dbg_ticks).unwrap()
    );
    assert_eq!(
        terminal_rows, total,
        "not all attempts reconciled to terminal states ({terminal_rows}/{total})"
    );

    // Items must be out of DELEGATED — completed or retrying/failed, never stuck.
    let stuck: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mission_items WHERE mission_id = ? AND status IN ('DELEGATED','RUNNING')",
    )
    .bind(&mission.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(stuck, 0, "mission items stuck in Delegated/Running");

    // At least one item actually completed.
    let done: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mission_items WHERE mission_id = ? AND status IN ('DONE','COMPLETED')",
    )
    .bind(&mission.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(
        done >= 1,
        "no mission item completed; reconcile outcome wrong"
    );

    // Durable locks released.
    let active_locks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM target_path_locks WHERE status = 'ACTIVE'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(active_locks, 0, "durable target path locks never released");
}

/// P1-4: two concurrent ticks of the same mission never double-dispatch a single item —
/// exactly one attempt exists per item even under the race.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_mission_tick_never_double_dispatches_items() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, db, repo_path) = mission_engine(&tmp).await;
    let mission = engine
        .create_mission_with_config(
            "race mission",
            "greenfield_build",
            Some(&repo_path),
            Some("build slices"),
            Some(&greenfield_config()),
        )
        .await
        .unwrap();

    let (a, b) = {
        let e1 = Arc::clone(&engine);
        let e2 = Arc::clone(&engine);
        let m1 = mission.id.clone();
        let m2 = mission.id.clone();
        tokio::join!(async move { e1.mission_tick(&m1).await }, async move {
            e2.mission_tick(&m2).await
        },)
    };
    assert!(a.is_ok(), "first tick failed: {:?}", a.err());
    assert!(b.is_ok(), "second tick failed: {:?}", b.err());

    // No item may have more than one non-compensated attempt, and no duplicated rows.
    let duplicates: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM (SELECT mission_item_id, COUNT(*) c FROM mission_attempts a JOIN mission_items i ON i.id = a.mission_item_id WHERE i.mission_id = ? GROUP BY mission_item_id HAVING c > 1)",
    )
    .bind(&mission.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        duplicates, 0,
        "concurrent ticks double-dispatched mission items"
    );
}

/// P1-2/P1-3: cascading cancellation reconciles the mission and durably wakes the parent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_delegated_task_reconciles_and_wakes_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(structured_response(&req, true))
        }),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (_agent, thread) = agent_and_thread(&engine, &repo_path).await;

    let req = DelegateTaskRequest {
        client_request_id: Some("cancel-test".into()),
        title: "cancellable child".into(),
        task: "long work".into(),
        role: DelegationRole::Implementation,
        target: None,
        isolation: IsolationMode::Shared,
        base_ref: None,
        target_paths: vec!["src/**".into()],
        verify_command: None,
        max_retries: 0,
        requested_access_policy: None,
        output_schema: None,
        mode: DelegationMode::Async,
        target_environment_id: None,
        remote_repo_path: None,
    };
    let task = engine.spawn_delegated_task(&thread.id, req).await.unwrap();
    let cancelled = engine
        .cancel_delegated_task_cascade(&task.id, Some("test cancellation"))
        .await
        .unwrap();
    assert!(cancelled.contains(&task.id));

    // Durable parent wake guarantee exists.
    let wake_effects: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE payload_json LIKE '%Delegated Subagent Completion Wakeup%'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    let woken_inline: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND content LIKE '%Delegated Subagent Completion Wakeup%'",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(
        wake_effects + woken_inline > 0,
        "cancellation never woke the parent"
    );
}

/// P1-4: glob normalization — empty, `**`, and wildcarded paths collapse conservatively,
/// and overlapping normalized scopes conflict while disjoint ones do not.
#[test]
fn glob_lock_normalization_is_conservative_and_deterministic() {
    use opensui_missions::driver::normalize_target_lock_paths;
    // Empty -> repo-wide.
    assert_eq!(normalize_target_lock_paths(&[]), vec![".".to_string()]);
    // Bare wildcards -> repo-wide.
    assert_eq!(
        normalize_target_lock_paths(&["**".to_string()]),
        vec![".".to_string()]
    );
    assert_eq!(
        normalize_target_lock_paths(&["*".to_string()]),
        vec![".".to_string()]
    );
    // Directory-scoped globs truncate to their parent prefix.
    assert_eq!(
        normalize_target_lock_paths(&["src/*.rs".to_string()]),
        vec!["src".to_string()]
    );
    assert_eq!(
        normalize_target_lock_paths(&["crates/**".to_string()]),
        vec!["crates".to_string()]
    );
    // First-segment wildcard -> repo-wide.
    assert_eq!(
        normalize_target_lock_paths(&["*.rs".to_string()]),
        vec![".".to_string()]
    );
    // Overlap semantics through the shared detector.
    assert!(opensui_missions::driver::path_globs_overlap(
        &normalize_target_lock_paths(&["src/*.rs".to_string()])[0],
        "src/core"
    ));
    assert!(opensui_missions::driver::path_globs_overlap(
        &normalize_target_lock_paths(&[])[0],
        "anything/at/all"
    ));
    assert!(!opensui_missions::driver::path_globs_overlap("src", "docs"));
}

/// P1-5/6/7 R3b: MCP cross-agent negative authorization matrix. A Worker-scoped caller
/// must NEVER (a) read a victim's takeover by pairing their own thread_id with the
/// victim's takeover_id, (b) see operator account metadata in quota_status, or
/// (c) list wiki pages outside their own workspace containment root.
#[tokio::test]
async fn mcp_cross_agent_negative_matrix_denies_takeover_quota_and_wiki_confusion() {
    use opensui_mcp::{ControlPlaneBackend, McpError, SessionClaims};

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let outside = tmp.path().join("outside");
    init_repo(&outside);
    let outside_path = outside.to_string_lossy().to_string();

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
    let (_victim_agent, victim_thread) = agent_and_thread(&engine, &repo_path).await;
    let (attacker_agent, attacker_thread) = agent_and_thread(&engine, &repo_path).await;

    // Victim has an active human takeover.
    let takeover = engine
        .create_thread_takeover(&victim_thread.id, &json!({"user_note": "victim pause"}))
        .await
        .unwrap();
    let victim_takeover_id = takeover["takeover"]["id"].as_str().unwrap().to_string();

    let worker_claims = || SessionClaims {
        thread_id: attacker_thread.id.clone(),
        agent_id: attacker_agent.id.clone(),
        profile: RuntimeInstructionsProfile::Worker,
        permission_ceiling: AccessPolicy::AskFirst,
        interaction_mode: InteractionMode::Default,
        pinned_tools: vec![],
    };

    // (a) attacker thread_id + victim takeover_id — the classic confused-deputy pair.
    let denied = ControlPlaneBackend::takeover_status(
        engine.as_ref(),
        &worker_claims(),
        json!({"thread_id": attacker_thread.id, "takeover_id": victim_takeover_id}),
    )
    .await;
    assert!(
        matches!(denied, Err(McpError::PermissionDenied(_))),
        "cross-thread takeover pairing must be denied, got {denied:?}"
    );

    // Even WITHOUT the attacker thread_id, a victim takeover id alone must be denied
    // for a worker whose own thread does not own it.
    let denied = ControlPlaneBackend::takeover_status(
        engine.as_ref(),
        &worker_claims(),
        json!({"takeover_id": victim_takeover_id}),
    )
    .await;
    assert!(
        matches!(denied, Err(McpError::PermissionDenied(_))),
        "victim takeover id must be denied for unrelated worker, got {denied:?}"
    );

    // Bare listing must never enumerate the victim takeover for a worker.
    let denied =
        ControlPlaneBackend::takeover_status(engine.as_ref(), &worker_claims(), json!({})).await;
    assert!(
        matches!(denied, Err(McpError::PermissionDenied(_))),
        "unscoped takeover listing must be denied for workers, got {denied:?}"
    );

    // (b) quota_status minimization: ingest account-bearing snapshots, then confirm the
    // worker-facing projection contains no account ids, emails, or provider metadata.
    let snap = json!({"provider":"mock", "snapshot": {
        "provider_account_id": "acct-operator",
        "checked_at": chrono::Utc::now(),
        "windows": [{
            "id": "session", "kind": "session", "label": "session",
            "used_percent": 40.0,
            "resets_at": chrono::Utc::now() + chrono::Duration::minutes(30),
            "window_duration_mins": 300,
            "model_ids": ["mock-model"], "provider_ids": null,
            "unit": "percent_only", "used_amount": null, "limit_amount": null
        }],
        "reset_credits": null, "zero_spend_cap": false,
        "evidence": "native_exact", "staleness_seconds": 0,
        "unavailable": null, "raw_hash": null
    }});
    engine.ingest_quota_snapshot(snap).await.unwrap();
    if let Ok(quota) =
        ControlPlaneBackend::quota_status(engine.as_ref(), &worker_claims(), json!({})).await
    {
        let serialized = quota.to_string();
        assert!(
            !serialized.contains("acct-operator"),
            "worker quota view leaks operator account id: {serialized}"
        );
        assert!(
            !serialized.contains("email") && !serialized.contains("account_id"),
            "worker quota view leaks account metadata keys: {serialized}"
        );
    }

    // (c) cross-workspace wiki_list: the worker's containment root is `repo`, so the
    // sibling `outside` repo must be denied even though it exists on disk.
    let denied = ControlPlaneBackend::wiki_list(
        engine.as_ref(),
        &worker_claims(),
        json!({"repo_path": outside_path}),
    )
    .await;
    assert!(
        matches!(denied, Err(McpError::PermissionDenied(_))),
        "cross-workspace wiki_list must be denied, got {denied:?}"
    );

    // Positive control: the victim's own orchestrator-profile access is NOT broken —
    // an orchestrator on the victim's agent can read the takeover by id.
    let victim_claims = SessionClaims {
        thread_id: victim_thread.id.clone(),
        agent_id: victim_thread.agent_id.clone(),
        profile: RuntimeInstructionsProfile::Orchestrator,
        permission_ceiling: AccessPolicy::AskFirst,
        interaction_mode: InteractionMode::Default,
        pinned_tools: vec![],
    };
    let allowed = ControlPlaneBackend::takeover_status(
        engine.as_ref(),
        &victim_claims,
        json!({"takeover_id": victim_takeover_id}),
    )
    .await;
    assert!(
        allowed.is_ok(),
        "in-scope orchestrator must retain takeover visibility: {allowed:?}"
    );
}

/// P1-5/P2-1 R3c: runtime failover usage attribution must genuinely execute when the
/// primary provider fails over to a backup, while keeping unverified backup account
/// attribution null instead of laundering internal best-headroom routing into billing identity. Also proves the
/// account-configured interactive reserve (not a hardcoded 80%) drives deferral.
#[tokio::test]
async fn failover_usage_attributes_backup_account_and_configured_reserve_defers() {
    use opensui_acp::ProviderError;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let providers = ProviderRegistry::new();
    // Primary always hits a usage limit so failover to the backup chain triggers.
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |_req| {
            Err(ProviderError::UsageLimitExceeded {
                provider: "mock".into(),
                resets_at: None,
                message: "primary exhausted".into(),
            })
        }),
    )));
    providers.register(Arc::new(MockProviderAdapter::echo("mock-backup")));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );

    // Agent with a backup chain targeting the second provider.
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Failover Test".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![ModelTarget {
                provider: "mock-backup".into(),
                model: "mock-model".into(),
                reasoning_effort: "high".into(),
            }],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let thread = engine
        .create_root_thread(&agent.id, "failover thread", Some(&repo_path))
        .await
        .unwrap();

    // The backup provider has one metered account with fresh headroom.
    let snap = |provider: &str, account: &str, used: f64| {
        json!({"provider": provider, "snapshot": {
            "provider_account_id": account,
            "checked_at": chrono::Utc::now(),
            "windows": [{
                "id": "session", "kind": "session", "label": "session",
                "used_percent": used,
                "resets_at": chrono::Utc::now() + chrono::Duration::minutes(30),
                "window_duration_mins": 300,
                "model_ids": ["mock-model"], "provider_ids": null,
                "unit": "percent_only", "used_amount": null, "limit_amount": null
            }],
            "reset_credits": null, "zero_spend_cap": false,
            "evidence": "native_exact", "staleness_seconds": 0,
            "unavailable": null, "raw_hash": null
        }})
    };
    engine
        .ingest_quota_snapshot(snap("mock-backup", "backup-acct", 20.0))
        .await
        .unwrap();

    // User turn: primary usage-limits, failover executes on mock-backup.
    engine
        .execute_turn(&thread.id, "fail over please", CreatedBy::User, false)
        .await
        .expect("failover to backup provider must succeed");

    let (used_provider, attributed_account): (String, Option<String>) = sqlx::query_as(
        "SELECT provider, provider_account_id FROM usage_ledger WHERE thread_id = ? ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        used_provider, "mock-backup",
        "usage row must record the executing backup provider"
    );
    assert_eq!(
        attributed_account, None,
        "failover usage must not attribute a best-headroom account without provider identity evidence, got {attributed_account:?}"
    );

    // P2-1: tighten the backup account's interactive reserve to 30% (threshold: 70%
    // used). A snapshot at 75% used is beyond the configured reserve but below the old
    // hardcoded 80% — a background turn MUST defer if the configured value drives the
    // gate. Note: the primary binding path is what matters here, so test on a fresh
    // single-provider thread bound to the tightened account.
    sqlx::query(
        "UPDATE provider_accounts SET interactive_reserve_percent = 30.0 WHERE id = 'backup-acct'",
    )
    .execute(db.pool())
    .await
    .unwrap();
    engine
        .ingest_quota_snapshot(snap("mock-backup", "backup-acct", 75.0))
        .await
        .unwrap();

    let agent2 = engine
        .create_agent(CreateAgentRequest {
            name: "Reserve Test".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock-backup".into(),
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
        .unwrap();
    let thread2 = engine
        .create_root_thread(&agent2.id, "reserve thread", Some(&repo_path))
        .await
        .unwrap();
    // Bind the account first with a cheap user turn (user turns are never deferred).
    engine
        .execute_turn(&thread2.id, "bind", CreatedBy::User, false)
        .await
        .unwrap();
    let deferred = engine
        .execute_turn(&thread2.id, "background work", CreatedBy::System, false)
        .await;
    assert!(
        deferred.is_err(),
        "75% used with a 30% configured reserve (70% threshold) must defer — the hardcoded 80% gate would have let it through"
    );
}

fn reserve_test_snapshot(
    provider: &str,
    account: &str,
    used: f64,
    email: &str,
) -> serde_json::Value {
    json!({"provider": provider, "account_email": email, "snapshot": {
        "provider_account_id": account,
        "checked_at": chrono::Utc::now(),
        "windows": [{
            "id": "session", "kind": "session", "label": "session",
            "used_percent": used,
            "resets_at": chrono::Utc::now() + chrono::Duration::minutes(30),
            "window_duration_mins": 300,
            "model_ids": null, "provider_ids": null,
            "unit": "percent_only", "used_amount": null, "limit_amount": null
        }],
        "reset_credits": null, "zero_spend_cap": false,
        "evidence": "native_exact", "staleness_seconds": 0,
        "unavailable": null, "raw_hash": null
    }})
}

fn signed_in_hosted_instance(
    id: &str,
    provider: &str,
    email: &str,
    is_default: bool,
) -> ProviderInstance {
    let now = chrono::Utc::now();
    ProviderInstance {
        id: id.into(),
        provider_id: provider.into(),
        display_name: format!("{id} display"),
        auth_method: ProviderAuthMethod::CliHosted,
        auth_state: ProviderAuthState::SignedIn,
        account_label: Some(email.into()),
        base_url: None,
        default_model: None,
        default_reasoning_effort: None,
        enabled: true,
        is_default,
        has_api_key: false,
        api_key_env_var: None,
        last_checked_at: Some(now),
        last_error: None,
        created_at: now,
        updated_at: now,
    }
}

async fn backup_chain_agent(
    engine: &Arc<OrchestratorEngine>,
    repo_path: &str,
    backup: ModelTarget,
) -> opensui_protocol::Agent {
    engine
        .create_agent(CreateAgentRequest {
            name: format!("Backup chain {}", uuid::Uuid::new_v4().simple()),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.into(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![backup],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap()
}

fn assert_no_switching(events: &mut tokio::sync::broadcast::Receiver<WsServerEvent>) {
    while !events.is_empty() {
        assert!(!matches!(
            events.try_recv().unwrap(),
            WsServerEvent::AgentStatusChanged {
                status: AgentStatus::FailoverSwitching,
                ..
            }
        ));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metered_primary_and_backup_wait_for_their_own_current_quota() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let path = repo.to_str().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let expire = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let expire_next = expire.clone();
    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Exhausted",
        vec!["mock-model".into()],
        Arc::new(|_| {
            Err(opensui_acp::ProviderError::UsageLimitExceeded {
                provider: "mock".into(),
                resets_at: None,
                message: "fixture".into(),
            })
        }),
    )));
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock-backup",
        "Metered",
        vec!["backup-model".into()],
        Arc::new(move |req| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if expire_next.swap(false, std::sync::atomic::Ordering::SeqCst) {
                started_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                return Err(opensui_acp::ProviderError::SessionExpired {
                    provider: req.provider,
                    session_id: req.resume_session_id.unwrap_or_default(),
                });
            }
            Ok(response(&req, "completed"))
        }),
    )));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    db.create_provider_instance(&signed_in_hosted_instance(
        "pinst-metered",
        "mock-backup",
        "metered@example.test",
        true,
    ))
    .await
    .unwrap();
    let agent = backup_chain_agent(
        &engine,
        path,
        ModelTarget {
            provider: "mock-backup".into(),
            model: "backup-model".into(),
            reasoning_effort: "high".into(),
        },
    )
    .await;
    let primary = engine
        .create_thread_with_options(
            &agent.id,
            "pinned",
            Some(path),
            opensui_engine::provider_control::CreateThreadExecutionOptions {
                provider: Some("mock-backup".into()),
                model: Some("backup-model".into()),
                provider_instance_id: Some(Some("pinst-metered".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let backup = engine
        .create_root_thread(&agent.id, "failover", Some(path))
        .await
        .unwrap();
    let snapshot = || {
        reserve_test_snapshot(
            "mock-backup",
            "metered-account",
            10.0,
            "metered@example.test",
        )
    };
    engine.ingest_quota_snapshot(snapshot()).await.unwrap();
    sqlx::query("DELETE FROM quota_snapshots WHERE provider_account_id = 'metered-account'")
        .execute(db.pool())
        .await
        .unwrap();
    let mut events = engine.subscribe_ws();
    for scenario in [
        "no observations",
        "only a sibling observation",
        "stale own observation",
        "own observation without windows",
    ] {
        match scenario {
            "only a sibling observation" => {
                engine
                    .ingest_quota_snapshot(reserve_test_snapshot(
                        "mock-backup",
                        "sibling",
                        2.0,
                        "sibling@example.test",
                    ))
                    .await
                    .unwrap();
            }
            "stale own observation" => {
                let mut old = snapshot();
                old["snapshot"]["checked_at"] =
                    json!(chrono::Utc::now() - chrono::Duration::hours(1));
                engine.ingest_quota_snapshot(old).await.unwrap();
            }
            "own observation without windows" => {
                let mut empty = snapshot();
                empty["snapshot"]["windows"] = json!([]);
                engine.ingest_quota_snapshot(empty).await.unwrap();
            }
            _ => {}
        }
        for thread in [&primary, &backup] {
            let error = engine
                .execute_turn(&thread.id, scenario, CreatedBy::System, false)
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                opensui_engine::EngineError::QuotaDeferred(_)
            ));
            assert_eq!(
                db.get_thread(&thread.id).await.unwrap().work_state,
                WorkState::RateLimitWaiting
            );
            assert_eq!(
                db.get_agent(&agent.id).await.unwrap().status,
                AgentStatus::RateLimitWaiting
            );
            assert!(
                error.to_string().contains("current quota snapshot"),
                "{scenario}: {error}"
            );
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_no_switching(&mut events);
    }
    engine
        .execute_turn(&primary.id, "interactive", CreatedBy::User, false)
        .await
        .unwrap();
    engine.ingest_quota_snapshot(snapshot()).await.unwrap();
    for thread in [&primary, &backup] {
        engine
            .execute_turn(&thread.id, "fresh headroom", CreatedBy::Routine, false)
            .await
            .unwrap();
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);

    // Age the executing account's evidence while its first provider attempt is in flight.
    expire.store(true, std::sync::atomic::Ordering::SeqCst);
    let running = engine.clone();
    let primary_id = primary.id.clone();
    let turn = tokio::spawn(async move {
        running
            .execute_turn(&primary_id, "resume", CreatedBy::Routine, false)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), started_rx.recv())
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "UPDATE quota_snapshots SET checked_at = ? WHERE provider_account_id = 'metered-account'",
    )
    .bind((chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339())
    .execute(db.pool())
    .await
    .unwrap();
    release_tx.send(()).unwrap();
    let error = turn.await.unwrap().unwrap_err();
    assert!(
        error.to_string().contains("current quota snapshot"),
        "{error}"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
    let input = db
        .list_messages(&primary.id, 0, 100)
        .await
        .unwrap()
        .into_iter()
        .find(|msg| msg.content == "resume")
        .unwrap();
    assert_eq!(input.created_by, CreatedBy::Routine);
    let retry_id: String = sqlx::query_scalar("SELECT id FROM outbox_effects WHERE status='PENDING' AND json_extract(payload_json,'$.input_message_id') = ?")
        .bind(&input.id).fetch_one(db.pool()).await.unwrap();
    // Each delivery uses the production queue handler. Passing the ordinary failure
    // limit must leave this exact job pending while the account observation is stale.
    for _ in 0..6 {
        deliver_quota_retry(&engine, &db, &retry_id).await;
        assert_eq!(
            db.get_thread(&primary.id).await.unwrap().work_state,
            WorkState::RateLimitWaiting
        );
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
    engine.ingest_quota_snapshot(snapshot()).await.unwrap();
    deliver_quota_retry(&engine, &db, &retry_id).await;
    let final_thread = db.get_thread(&primary.id).await.unwrap();
    assert_eq!(final_thread.work_state, WorkState::Idle);
    assert!(final_thread.rate_limit_reset_at.is_none());
    let status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id = ?")
        .bind(&retry_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(status, "DONE");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 5);
    assert_eq!(
        db.list_messages(&primary.id, 0, 100)
            .await
            .unwrap()
            .iter()
            .filter(|msg| msg.content == "resume")
            .count(),
        1
    );
    let usage_key = format!("engine-turn:{}:{}", primary.id, input.seq);
    let receipts: Vec<(String,String)> = sqlx::query_as("SELECT usage_status, metadata_json FROM usage_ledger WHERE dedupe_key = ? OR dedupe_key LIKE ? ORDER BY occurred_at")
        .bind(&usage_key).bind(format!("{usage_key}:%")).fetch_all(db.pool()).await.unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].0, "UNAVAILABLE");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&receipts[0].1).unwrap()
            ["quota_deferred_after_dispatch"],
        true
    );
    assert_eq!(receipts[1].0, "COMPLETE");

    // Change evidence exactly between input persistence and credential injection.
    sqlx::query("CREATE TRIGGER age_quota_on_input AFTER INSERT ON thread_messages WHEN NEW.content = 'late gate' BEGIN UPDATE quota_snapshots SET checked_at='2001-01-01T00:00:00+00:00' WHERE provider_account_id='metered-account'; END")
        .execute(db.pool()).await.unwrap();
    let err = engine
        .execute_turn(&primary.id, "late gate", CreatedBy::Routine, false)
        .await
        .unwrap_err();
    assert!(matches!(err, opensui_engine::EngineError::QuotaDeferred(_)));
    let late = db
        .list_messages(&primary.id, 0, 100)
        .await
        .unwrap()
        .into_iter()
        .find(|msg| msg.content == "late gate")
        .unwrap();
    let job: String = sqlx::query_scalar(
        "SELECT id FROM outbox_effects WHERE json_extract(payload_json,'$.input_message_id') = ?",
    )
    .bind(&late.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    engine.ingest_quota_snapshot(snapshot()).await.unwrap();
    deliver_quota_retry(&engine, &db, &job).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 6);
    assert_eq!(
        db.list_messages(&primary.id, 0, 100)
            .await
            .unwrap()
            .iter()
            .filter(|msg| msg.content == "late gate")
            .count(),
        1
    );
    // Recover a text-only, pre-append job and redeliver its claim after the reply
    // was committed. Both deliveries must refer to the same durable input.
    let early_job: String = sqlx::query_scalar("SELECT id FROM outbox_effects WHERE json_extract(payload_json, '$.thread_id')=? AND json_extract(payload_json, '$.prompt')='no observations'")
        .bind(&primary.id).fetch_one(db.pool()).await.unwrap();
    deliver_quota_retry(&engine, &db, &early_job).await;
    sqlx::query("UPDATE outbox_effects SET status='PENDING' WHERE id=?")
        .bind(&early_job)
        .execute(db.pool())
        .await
        .unwrap();
    deliver_quota_retry(&engine, &db, &early_job).await;
    let messages = db.list_messages(&primary.id, 0, 100).await.unwrap();
    let early: Vec<_> = messages
        .iter()
        .filter(|msg| msg.content == "no observations")
        .collect();
    assert_eq!(early.len(), 1);
    assert_eq!(early[0].created_by, CreatedBy::System);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 7);
}

async fn deliver_quota_retry(engine: &Arc<OrchestratorEngine>, db: &Database, id: &str) {
    sqlx::query("UPDATE outbox_effects SET run_after = '2000-01-01T00:00:00Z' WHERE id = ?")
        .bind(id)
        .execute(db.pool())
        .await
        .unwrap();
    let claim = db
        .claim_due_outbox(1)
        .await
        .unwrap()
        .pop()
        .expect("quota retry must remain pending");
    assert_eq!(claim.id, id);
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
}

async fn enqueue_system_retry_turn(
    db: &Database,
    thread: &opensui_protocol::Thread,
    prompt: &str,
) -> (ThreadMessage, OutboxEffect) {
    let input = db
        .append_message(
            &thread.id,
            MessageRole::System,
            CreatedBy::System,
            prompt,
            json!({}),
        )
        .await
        .unwrap();
    let effect = db
        .enqueue_outbox_idempotent(
            OutboxKind::RetryRateLimit,
            json!({
                "thread_id": thread.id,
                "input_message_id": input.id,
                "created_by": input.created_by.as_str(),
            }),
            None,
            &format!("test-turn-retry:{}", input.id),
        )
        .await
        .unwrap();
    (input, effect)
}

#[tokio::test]
async fn rolled_back_turn_completion_leaves_no_visible_reply_and_preserves_measured_usage() {
    check_rolled_back_turn(
        "CREATE TRIGGER fail_assistant_insert BEFORE INSERT ON thread_messages
         WHEN NEW.role='assistant' BEGIN SELECT RAISE(ABORT,'injected assistant insert failure'); END;",
    ).await;
}

#[tokio::test]
async fn commit_time_constraint_failure_rolls_back_reply_and_compensates_measured_usage() {
    check_rolled_back_turn(
        "CREATE TABLE commit_constraint (absent_thread TEXT REFERENCES threads(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail_assistant_insert AFTER INSERT ON thread_messages WHEN NEW.role='assistant'
         BEGIN INSERT INTO commit_constraint VALUES('missing-fixture-thread'); END;",
    ).await;
}

async fn check_rolled_back_turn(fault: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Atomic Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut resp = response(&req, "atomic reply");
            resp.provider_session_id = "native-session-atomic".into();
            Ok(resp)
        }),
    )));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (agent, thread) = agent_and_thread(&engine, &repo_path).await;
    let (input, effect) = enqueue_system_retry_turn(&db, &thread, "atomic input").await;

    sqlx::raw_sql(fault).execute(db.pool()).await.unwrap();
    deliver_quota_retry(&engine, &db, &effect.id).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let visible_replies: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND role = 'assistant' AND json_extract(metadata_json, '$.in_reply_to') = ?",
    )
    .bind(&thread.id)
    .bind(&input.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        visible_replies, 0,
        "a failed dependent-state commit must not expose the assistant reply"
    );
    let rolled_back_thread = db.get_thread(&thread.id).await.unwrap();
    assert_eq!(rolled_back_thread.provider_session_id, None);
    assert_eq!(rolled_back_thread.session_epoch, 1);
    let compensated: Vec<(String, Option<i64>, i64, i64, String)> = sqlx::query_as(
        "SELECT usage_status, turn_seq, uncached_input_tokens, output_tokens, metadata_json FROM usage_ledger WHERE thread_id = ?",
    )
    .bind(&thread.id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(compensated.len(), 1);
    assert_eq!(compensated[0].0, "COMPLETE");
    assert_eq!(compensated[0].1, None);
    assert_eq!((compensated[0].2, compensated[0].3), (128, 48));
    let compensation_metadata: serde_json::Value = serde_json::from_str(&compensated[0].4).unwrap();
    assert_eq!(compensation_metadata["durable_commit_failure"], true);
    assert_eq!(compensation_metadata["actual_usage_unknown"], false);

    sqlx::query("DROP TRIGGER fail_assistant_insert")
        .execute(db.pool())
        .await
        .unwrap();
    deliver_quota_retry(&engine, &db, &effect.id).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let reply = db
        .reply_to_input(&input)
        .await
        .unwrap()
        .expect("retry after rollback must execute because no reply became visible");
    let final_thread = db.get_thread(&thread.id).await.unwrap();
    assert_eq!(
        final_thread.provider_session_id.as_deref(),
        Some("native-session-atomic")
    );
    assert_eq!(final_thread.session_epoch, 2);
    assert_eq!(reply.session_epoch, final_thread.session_epoch);
    assert_eq!(final_thread.work_state, WorkState::Idle);
    assert_eq!(
        db.get_agent(&agent.id).await.unwrap().status,
        AgentStatus::Idle
    );
    let committed_usage: Vec<(String, i64, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT usage_status, turn_seq, provider_session_id, native_session_id FROM usage_ledger WHERE thread_id = ? AND turn_seq = ?",
    )
    .bind(&thread.id)
    .bind(reply.seq)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(committed_usage.len(), 1);
    assert_eq!(committed_usage[0].0, "COMPLETE");
    assert_eq!(committed_usage[0].1, reply.seq);
    assert_eq!(
        committed_usage[0].2.as_deref(),
        Some("native-session-atomic")
    );
    assert_eq!(
        committed_usage[0].3.as_deref(),
        Some("native-session-atomic")
    );

    // A duplicate delivery after the durable reply exists is a replay, not a second dispatch.
    sqlx::query("UPDATE outbox_effects SET status = 'PENDING', run_after = '2000-01-01T00:00:00Z' WHERE id = ?")
        .bind(&effect.id)
        .execute(db.pool())
        .await
        .unwrap();
    deliver_quota_retry(&engine, &db, &effect.id).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let reply_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND role = 'assistant' AND json_extract(metadata_json, '$.in_reply_to') = ?",
    )
    .bind(&thread.id)
    .bind(&input.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(reply_count, 1);
    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger WHERE thread_id = ?")
            .bind(&thread.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(usage_count, 2);
}

#[tokio::test]
async fn restart_replay_of_legacy_visible_reply_marks_usage_unavailable_once_without_redispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let state = tmp.path().join("state.sqlite");
    let db = Database::connect_file(&state).await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let (agent, thread) = agent_and_thread(&engine, &repo_path).await;
    let (input, effect) = enqueue_system_retry_turn(&db, &thread, "legacy input").await;

    // Simulate the pre-atomic success ordering: native-session binding and the visible
    // reply committed, then the daemon died before exact usage and final settlement.
    let bound = db
        .update_thread_session(
            &thread.id,
            "mock",
            "mock-model",
            Some("legacy-native-session"),
            true,
            Some(256),
        )
        .await
        .unwrap();
    let legacy_reply = db
        .append_message(
            &thread.id,
            MessageRole::Assistant,
            CreatedBy::Agent,
            "legacy visible reply",
            json!({
                "in_reply_to": input.id,
                "provider": "mock",
                "model": "mock-model",
            }),
        )
        .await
        .unwrap();
    let historical_time = "2024-03-01T12:00:00+00:00";
    sqlx::query("UPDATE thread_messages SET created_at=? WHERE id=?")
        .bind(historical_time)
        .bind(&legacy_reply.id)
        .execute(db.pool())
        .await
        .unwrap();
    db.update_thread_state(&thread.id, WorkState::Working)
        .await
        .unwrap();
    db.update_agent_status(&agent.id, AgentStatus::Coding)
        .await
        .unwrap();
    sqlx::query("UPDATE threads SET provider_instance_id = 'later-operator-pin', reasoning_effort = 'high' WHERE id = ?")
        .bind(&thread.id)
        .execute(db.pool())
        .await
        .unwrap();
    drop(engine);
    drop(db);

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Restart Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(response(&req, "must not redispatch"))
        }),
    )));
    let db = Database::connect_file(&state).await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    deliver_quota_retry(&engine, &db, &effect.id).await;

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an already-visible legacy reply must never be re-dispatched"
    );
    type RecoveredUsageRow = (String, i64, i64, i64, f64, String, Option<String>);
    let recovered: Vec<RecoveredUsageRow> = sqlx::query_as(
        "SELECT usage_status, turn_seq, uncached_input_tokens, output_tokens, cost_usd, metadata_json, provider_account_id FROM usage_ledger WHERE thread_id = ?",
    )
    .bind(&thread.id)
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].0, "UNAVAILABLE");
    assert_eq!(recovered[0].1, legacy_reply.seq);
    assert_eq!((recovered[0].2, recovered[0].3), (0, 0));
    assert_eq!(recovered[0].4, 0.0);
    assert_eq!(recovered[0].6, None);
    let attribution: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT provider_instance_id, reasoning_effort FROM usage_ledger WHERE thread_id = ?",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(attribution, (None, None));
    let metadata: serde_json::Value = serde_json::from_str(&recovered[0].5).unwrap();
    assert_eq!(metadata["recovered_persisted_reply"], true);
    assert_eq!(metadata["actual_usage_unknown"], true);
    let occurred_at: String =
        sqlx::query_scalar("SELECT occurred_at FROM usage_ledger WHERE thread_id=?")
            .bind(&thread.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(occurred_at, historical_time);
    assert_eq!(metadata["occurred_at_source"], "persisted_reply_created_at");
    assert_eq!(metadata["no_redispatch"], true);

    let final_thread = db.get_thread(&thread.id).await.unwrap();
    assert_eq!(final_thread.work_state, WorkState::Idle);
    assert_eq!(
        final_thread.provider_session_id.as_deref(),
        Some("legacy-native-session")
    );
    assert_eq!(final_thread.session_epoch, bound.session_epoch);
    assert_eq!(
        db.get_agent(&agent.id).await.unwrap().status,
        AgentStatus::Idle
    );
    let outbox_status: String =
        sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id = ?")
            .bind(&effect.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(outbox_status, "DONE");

    // A late duplicate must preserve an operator pause and, independently, a later
    // unfinished turn on the same thread. The receipt still belongs to the old reply.
    for (state, status) in [
        (WorkState::Paused, AgentStatus::Paused),
        (WorkState::Working, AgentStatus::Coding),
    ] {
        if state == WorkState::Working {
            db.append_message(
                &thread.id,
                MessageRole::User,
                CreatedBy::User,
                "next task",
                json!({}),
            )
            .await
            .unwrap();
        }
        db.update_thread_state(&thread.id, state).await.unwrap();
        db.update_agent_status(&agent.id, status).await.unwrap();
        sqlx::query("UPDATE outbox_effects SET status = 'PENDING', run_after = '2000-01-01T00:00:00Z' WHERE id = ?")
            .bind(&effect.id)
            .execute(db.pool())
            .await
            .unwrap();
        deliver_quota_retry(&engine, &db, &effect.id).await;
        assert_eq!(db.get_thread(&thread.id).await.unwrap().work_state, state);
        assert_eq!(db.get_agent(&agent.id).await.unwrap().status, status);
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    let recovered_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger WHERE thread_id = ?")
            .bind(&thread.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(recovered_count, 1);
    let reply_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND role = 'assistant' AND json_extract(metadata_json, '$.in_reply_to') = ?",
    )
    .bind(&thread.id)
    .bind(&input.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(reply_count, 1);
}

#[tokio::test]
async fn legacy_reply_accounting_preserves_human_control_and_a_sibling_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo = repo.to_string_lossy().to_string();
    let state = tmp.path().join("state.sqlite");
    let boot = |db| {
        OrchestratorEngine::new(
            db,
            ProviderRegistry::new(),
            tmp.path().join("worktrees"),
            RedactionRegistry::new(),
            None,
        )
    };
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    let (agent, thread) = agent_and_thread(&engine, &repo).await;
    let sibling = engine
        .create_root_thread(&agent.id, "another task", Some(&repo))
        .await
        .unwrap();
    let (input, effect) = enqueue_system_retry_turn(&db, &thread, "old prompt").await;
    db.append_message(
        &thread.id,
        MessageRole::Assistant,
        CreatedBy::Agent,
        "old reply without provider metadata",
        json!({ "in_reply_to": input.id }),
    )
    .await
    .unwrap();
    db.update_thread_state(&thread.id, WorkState::Working)
        .await
        .unwrap();
    db.update_thread_state(&sibling.id, WorkState::Working)
        .await
        .unwrap();
    db.update_agent_status(&agent.id, AgentStatus::Coding)
        .await
        .unwrap();
    let takeover = engine
        .create_thread_takeover(&thread.id, &json!({}))
        .await
        .unwrap();

    // The restarted engine has no in-memory takeover intent.
    drop(engine);
    drop(db);
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    deliver_quota_retry(&engine, &db, &effect.id).await;
    let attribution: (String, Option<String>) = sqlx::query_as(
        "SELECT provider, executed_model FROM usage_ledger WHERE thread_id = ? AND usage_status = 'UNAVAILABLE'",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(attribution, ("unknown".to_owned(), None));
    assert_eq!(
        db.get_thread(&thread.id).await.unwrap().work_state,
        WorkState::Working
    );

    engine
        .resume_thread_takeover(takeover["takeover"]["id"].as_str().unwrap(), &json!({}))
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_effects SET status = 'PENDING' WHERE id = ?")
        .bind(&effect.id)
        .execute(db.pool())
        .await
        .unwrap();
    deliver_quota_retry(&engine, &db, &effect.id).await;
    assert_eq!(
        db.get_thread(&thread.id).await.unwrap().work_state,
        WorkState::Idle
    );
    assert_eq!(
        db.get_thread(&sibling.id).await.unwrap().work_state,
        WorkState::Working
    );
    assert_eq!(
        db.get_agent(&agent.id).await.unwrap().status,
        AgentStatus::Coding
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quota_deferred_delegation_resumes_verification_and_parent_delivery_after_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_str().unwrap();
    let state = tmp.path().join("state.sqlite");
    let (arrived, mut arrivals) = tokio::sync::mpsc::unbounded_channel();
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Arc::new(Mutex::new(wait));
    let repairs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let boot = |db| {
        let (arrived, wait, repairs, wakes) = (
            arrived.clone(),
            wait.clone(),
            repairs.clone(),
            wakes.clone(),
        );
        let registry = ProviderRegistry::new();
        registry.register(Arc::new(MockProviderAdapter::new(
            "mock",
            "Mock",
            vec!["mock-model".into()],
            Arc::new(move |req| {
                use std::sync::atomic::Ordering::SeqCst;
                if req.prompt.starts_with("Verification command") {
                    if repairs.fetch_add(1, SeqCst) == 0 {
                        arrived.send("repair").unwrap();
                        wait.lock()
                            .unwrap()
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .unwrap();
                    } else {
                        std::fs::write(req.working_dir.join("verification.txt"), "approved")
                            .unwrap();
                    }
                } else if req
                    .prompt
                    .starts_with("## Delegated Subagent Completion Wakeup")
                    && wakes.fetch_add(1, SeqCst) == 0
                {
                    arrived.send("wake").unwrap();
                    wait.lock()
                        .unwrap()
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .unwrap();
                }
                Ok(structured_response(&req, true))
            }),
        )));
        OrchestratorEngine::new(
            db,
            registry,
            tmp.path().join("worktrees"),
            RedactionRegistry::new(),
            None,
        )
    };
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    let (_, parent) = agent_and_thread(&engine, repo_path).await;
    let quota = |used| reserve_test_snapshot("mock", "child-meter", used, "child@example.test");
    engine.ingest_quota_snapshot(quota(95.0)).await.unwrap();
    let task = engine
        .spawn_delegated_task(
            &parent.id,
            DelegateTaskRequest {
                client_request_id: Some("child-quota-recovery".into()),
                title: "verify deferred child".into(),
                task: "return structured evidence".into(),
                role: DelegationRole::Implementation,
                target: None,
                isolation: IsolationMode::Shared,
                base_ref: None,
                target_paths: vec!["src/core".into()],
                verify_command: Some(file_contains_command("approved", "verification.txt")),
                max_retries: 1,
                requested_access_policy: None,
                output_schema: Some(opensui_missions::default_worker_output_schema()),
                mode: DelegationMode::Wait,
                target_environment_id: None,
                remote_repo_path: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(task.work_state, WorkState::Working);
    assert_eq!(
        db.get_thread(&task.child_thread_id)
            .await
            .unwrap()
            .work_state,
        WorkState::RateLimitWaiting
    );
    let job: String = sqlx::query_scalar("SELECT id FROM outbox_effects WHERE status='PENDING' AND json_extract(payload_json,'$.delegated_task_id')=?")
        .bind(&task.id).fetch_one(db.pool()).await.unwrap();
    drop(engine);
    drop(db);

    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    deliver_quota_retry(&engine, &db, &job).await;
    assert_eq!(
        db.get_delegated_task(&task.id).await.unwrap().work_state,
        WorkState::Working
    );
    engine.ingest_quota_snapshot(quota(10.0)).await.unwrap();
    let drive = {
        let (engine, db, job) = (engine.clone(), db.clone(), job.clone());
        tokio::spawn(async move { deliver_quota_retry(&engine, &db, &job).await })
    };
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), arrivals.recv())
            .await
            .unwrap(),
        Some("repair")
    );
    let retry: String = sqlx::query_scalar("SELECT id FROM outbox_effects WHERE status='RUNNING' AND json_extract(payload_json,'$.delegated_task_id')=? AND json_extract(payload_json,'$.verification_attempt')=1")
        .bind(&task.id).fetch_one(db.pool()).await.unwrap();
    assert_eq!(
        db.get_delegated_task(&task.id).await.unwrap().retry_count,
        1
    );
    // Stop the live driver during the corrective turn and recover the persisted claim.
    drive.abort();
    assert!(drive.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    drop(engine);
    drop(db);

    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    db.requeue_stale_running_outbox(0).await.unwrap();
    let resumed = {
        let (engine, db) = (engine.clone(), db.clone());
        tokio::spawn(async move { deliver_quota_retry(&engine, &db, &retry).await })
    };
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(6), arrivals.recv())
            .await
            .unwrap(),
        Some("wake")
    );
    let wake: String = sqlx::query_scalar("SELECT id FROM outbox_effects WHERE kind='WAKE_PARENT' AND status='RUNNING' AND json_extract(payload_json,'$.thread_id')=?")
        .bind(&parent.id).fetch_one(db.pool()).await.unwrap();
    assert!(db.claim_due_outbox_by_id(&wake).await.unwrap().is_none());
    // Even if the visibility timeout expires while the immediate delivery is active,
    // the next owner cannot execute a second paid parent turn.
    db.requeue_stale_running_outbox(0).await.unwrap();
    let claim = db.claim_due_outbox_by_id(&wake).await.unwrap().unwrap();
    let competing = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.run_claimed_outbox_effect(&claim).await.unwrap() })
    };
    release.send(()).unwrap();
    resumed.await.unwrap();
    competing.await.unwrap();
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(repairs.load(std::sync::atomic::Ordering::SeqCst), 2);
    let task = db.get_delegated_task(&task.id).await.unwrap();
    assert_eq!(task.work_state, WorkState::ResultAvailable);
    assert!(task.output_json.is_some());
    assert!(task
        .summary
        .as_deref()
        .unwrap()
        .contains("[Verification Passed]"));
    assert_eq!(task.retry_count, 1);
    assert!(task.delivered_at.is_some());
    let child_messages = db
        .list_messages(&task.child_thread_id, 0, 20)
        .await
        .unwrap();
    assert_eq!(
        child_messages
            .iter()
            .filter(|msg| msg.content == task.task_prompt && msg.created_by == CreatedBy::System)
            .count(),
        1
    );
    assert_eq!(
        child_messages
            .iter()
            .filter(|msg| msg.content.starts_with("Verification command"))
            .count(),
        1
    );
    let parent_messages = db.list_messages(&parent.id, 0, 20).await.unwrap();
    assert_eq!(
        parent_messages
            .iter()
            .filter(|msg| msg.created_by == CreatedBy::SubagentWakeup)
            .count(),
        1
    );
    assert_eq!(
        parent_messages
            .iter()
            .filter(|msg| msg.role == MessageRole::Assistant)
            .count(),
        1
    );
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM usage_ledger WHERE thread_id=?")
        .bind(&parent.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(receipts, 1);
}

async fn captured_identity_survives_completion_mutation(delete_instance: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Blocking Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            let _ = started_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5));
            Ok(response(&req, "captured identity completion"))
        }),
    )));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    db.create_provider_instance(&signed_in_hosted_instance(
        "pinst-captured",
        "mock",
        "first@example.com",
        false,
    ))
    .await
    .unwrap();
    engine
        .ingest_quota_snapshot(reserve_test_snapshot(
            "mock",
            "acct-first",
            10.0,
            "first@example.com",
        ))
        .await
        .unwrap();
    engine
        .ingest_quota_snapshot(reserve_test_snapshot(
            "mock",
            "acct-second",
            10.0,
            "second@example.com",
        ))
        .await
        .unwrap();
    let (agent, _unpinned) = agent_and_thread(&engine, &repo_path).await;
    let thread = engine
        .create_thread_with_options(
            &agent.id,
            "captured identity thread",
            Some(&repo_path),
            opensui_engine::provider_control::CreateThreadExecutionOptions {
                provider_instance_id: Some(Some("pinst-captured".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let turn_engine = Arc::clone(&engine);
    let turn_thread = thread.id.clone();
    let turn = tokio::spawn(async move {
        turn_engine
            .execute_turn(
                &turn_thread,
                "capture dispatch identity",
                CreatedBy::User,
                false,
            )
            .await
    });
    tokio::task::spawn_blocking(move || started_rx.recv_timeout(std::time::Duration::from_secs(5)))
        .await
        .unwrap()
        .unwrap();
    if delete_instance {
        assert!(db.delete_provider_instance("pinst-captured").await.unwrap());
    } else {
        let mut mutated = db.get_provider_instance("pinst-captured").await.unwrap();
        mutated.account_label = Some("second@example.com".into());
        db.update_provider_instance(&mutated).await.unwrap();
    }
    release_tx.send(()).unwrap();
    turn.await
        .unwrap()
        .expect("provider turn completes after the controlled mutation");

    let (account, instance, confidence): (Option<String>, Option<String>, String) = sqlx::query_as(
        "SELECT provider_account_id, provider_instance_id, attribution_confidence FROM usage_ledger WHERE thread_id = ? ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(account.as_deref(), Some("acct-first"));
    assert_eq!(instance.as_deref(), Some("pinst-captured"));
    assert_eq!(confidence, "EXACT");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn captured_identity_survives_instance_reauthentication_before_completion() {
    captured_identity_survives_completion_mutation(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn captured_identity_survives_instance_delete_before_completion() {
    captured_identity_survives_completion_mutation(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_failover_uses_account_captured_at_backup_dispatch() {
    use opensui_acp::ProviderError;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Exhausted Primary",
        vec!["mock-model".into()],
        Arc::new(move |_req| {
            Err(ProviderError::UsageLimitExceeded {
                provider: "mock".into(),
                resets_at: None,
                message: "primary exhausted".into(),
            })
        }),
    )));
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock-backup",
        "Blocking Backup",
        vec!["backup-model".into()],
        Arc::new(move |req| {
            let _ = started_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5));
            Ok(response(&req, "backup completion"))
        }),
    )));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    db.create_provider_instance(&signed_in_hosted_instance(
        "pinst-backup",
        "mock-backup",
        "backup@example.com",
        true,
    ))
    .await
    .unwrap();
    engine
        .ingest_quota_snapshot(reserve_test_snapshot(
            "mock-backup",
            "acct-backup-correct",
            70.0,
            "backup@example.com",
        ))
        .await
        .unwrap();
    engine
        .ingest_quota_snapshot(reserve_test_snapshot(
            "mock-backup",
            "acct-backup-other",
            0.0,
            "other@example.com",
        ))
        .await
        .unwrap();
    let agent = backup_chain_agent(
        &engine,
        &repo_path,
        ModelTarget {
            provider: "mock-backup".into(),
            model: "backup-model".into(),
            reasoning_effort: "high".into(),
        },
    )
    .await;
    let thread = engine
        .create_root_thread(&agent.id, "backup capture", Some(&repo_path))
        .await
        .unwrap();

    let mut events = engine.subscribe_ws();
    let turn_engine = Arc::clone(&engine);
    let turn_thread = thread.id.clone();
    let turn = tokio::spawn(async move {
        turn_engine
            .execute_turn(&turn_thread, "background backup", CreatedBy::System, false)
            .await
    });
    tokio::task::spawn_blocking(move || started_rx.recv_timeout(std::time::Duration::from_secs(5)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        engine.list_agents_filtered(false).await.unwrap()[0].status,
        AgentStatus::FailoverSwitching,
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
            event,
            WsServerEvent::AgentStatusChanged {
                status: AgentStatus::FailoverSwitching,
                ..
            }
        ))
    );
    let mut mutated = db.get_provider_instance("pinst-backup").await.unwrap();
    mutated.account_label = Some("other@example.com".into());
    db.update_provider_instance(&mutated).await.unwrap();
    release_tx.send(()).unwrap();
    turn.await
        .unwrap()
        .expect("backup with reserve headroom completes");
    assert_no_switching(&mut events);
    assert_eq!(
        db.get_agent(&agent.id).await.unwrap().status,
        AgentStatus::Idle
    );

    let (account, instance, confidence): (Option<String>, Option<String>, String) = sqlx::query_as(
        "SELECT provider_account_id, provider_instance_id, attribution_confidence FROM usage_ledger WHERE thread_id = ? AND provider = 'mock-backup' ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(account.as_deref(), Some("acct-backup-correct"));
    assert_eq!(instance.as_deref(), Some("pinst-backup"));
    assert_eq!(confidence, "EXACT");

    // A pin on the original provider rules out this cross-provider backup.
    db.create_provider_instance(&signed_in_hosted_instance(
        "primary-pin",
        "mock",
        "primary@example.test",
        true,
    ))
    .await
    .unwrap();
    let pinned = engine
        .create_thread_with_options(
            &agent.id,
            "pinned primary",
            Some(&repo_path),
            opensui_engine::provider_control::CreateThreadExecutionOptions {
                provider_instance_id: Some(Some("primary-pin".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let error = engine
        .execute_turn(&pinned.id, "keep pin", CreatedBy::User, false)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        EngineError::Provider(ProviderError::UsageLimitExceeded { .. })
    ));
    assert_no_switching(&mut events);
    assert_eq!(
        db.get_agent(&agent.id).await.unwrap().status,
        AgentStatus::RateLimitWaiting
    );
}

#[tokio::test]
async fn background_legacy_backup_with_exhausted_metered_accounts_is_never_executed() {
    use opensui_acp::ProviderError;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let backup_executions = Arc::new(Mutex::new(0usize));
    let backup_counter = Arc::clone(&backup_executions);
    let unmetered_executions = Arc::new(Mutex::new(0usize));
    let unmetered_counter = Arc::clone(&unmetered_executions);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Exhausted Primary",
        vec!["mock-model".into()],
        Arc::new(move |_req| {
            Err(ProviderError::UsageLimitExceeded {
                provider: "mock".into(),
                resets_at: None,
                message: "primary exhausted".into(),
            })
        }),
    )));
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock-legacy-backup",
        "Legacy Backup",
        vec!["backup-model".into()],
        Arc::new(move |req| {
            *backup_counter.lock().unwrap() += 1;
            Ok(response(&req, "legacy backup completion"))
        }),
    )));
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock-unmetered-backup",
        "Unmetered Legacy Backup",
        vec!["backup-model".into()],
        Arc::new(move |req| {
            *unmetered_counter.lock().unwrap() += 1;
            Ok(response(&req, "unmetered backup completion"))
        }),
    )));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    engine
        .ingest_quota_snapshot(reserve_test_snapshot(
            "mock-legacy-backup",
            "acct-exhausted-legacy",
            95.0,
            "legacy@example.com",
        ))
        .await
        .unwrap();
    let agent = backup_chain_agent(
        &engine,
        &repo_path,
        ModelTarget {
            provider: "mock-legacy-backup".into(),
            model: "backup-model".into(),
            reasoning_effort: "high".into(),
        },
    )
    .await;
    let thread = engine
        .create_root_thread(&agent.id, "legacy reserve failover", Some(&repo_path))
        .await
        .unwrap();

    let mut events = engine.subscribe_ws();
    let err = engine
        .execute_turn(&thread.id, "background backup", CreatedBy::System, false)
        .await
        .expect_err("unknown legacy host identity must not consume exhausted metered reserve");
    assert!(
        err.to_string().contains("identity needs verification"),
        "unexpected error: {err}"
    );
    assert_eq!(*backup_executions.lock().unwrap(), 0);
    assert_no_switching(&mut events);
    let failed_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_ledger WHERE thread_id = ? AND provider = 'mock' AND usage_status = 'UNAVAILABLE'",
    )
    .bind(&thread.id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(failed_rows, 1);

    engine
        .execute_turn(&thread.id, "interactive backup", CreatedBy::User, false)
        .await
        .expect("interactive user turns retain the documented reserve exemption");
    assert_eq!(*backup_executions.lock().unwrap(), 1);

    let unmetered_agent = backup_chain_agent(
        &engine,
        &repo_path,
        ModelTarget {
            provider: "mock-unmetered-backup".into(),
            model: "backup-model".into(),
            reasoning_effort: "high".into(),
        },
    )
    .await;
    let unmetered_thread = engine
        .create_root_thread(
            &unmetered_agent.id,
            "unmetered legacy backup",
            Some(&repo_path),
        )
        .await
        .unwrap();
    engine
        .execute_turn(
            &unmetered_thread.id,
            "background unmetered backup",
            CreatedBy::System,
            false,
        )
        .await
        .expect("providers with no metered account configuration retain offline fallback behavior");
    assert_eq!(*unmetered_executions.lock().unwrap(), 1);
}

/// Physical credential-byte binding regression: the live managed HOME marker changes
/// after dispatch preparation but before the fake provider reads it. The provider must
/// read the private exact allowlisted snapshot captured for account A, never live bytes
/// rewritten for account B.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_dispatch_reads_ephemeral_allowlisted_credential_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();
    let db = Database::connect_in_memory().await.unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let observed_root = Arc::new(Mutex::new(None));
    let observed_root_provider = Arc::clone(&observed_root);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "codex",
        "Codex marker fake",
        vec!["codex-model".into()],
        Arc::new(move |req| {
            let root = req
                .managed_credential_root
                .clone()
                .expect("managed hosted dispatch must use a credential root");
            *observed_root_provider.lock().unwrap() = Some(root.clone());
            let _ = started_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5));
            let marker = std::fs::read_to_string(root.join(".codex/auth.json"))
                .expect("snapshot must contain the exact allowlisted codex auth file");
            assert!(!root.join("arbitrary-host-notes.txt").exists());
            assert!(!root.join(".codex/auth-link.json").exists());
            Ok(response(&req, format!("provider-read:{marker}")))
        }),
    )));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    db.create_provider_instance(&signed_in_hosted_instance(
        "pinst-codex-a",
        "codex",
        "account-a@example.com",
        true,
    ))
    .await
    .unwrap();
    let live_root = tmp.path().join("provider-credentials/pinst-codex-a");
    std::fs::create_dir_all(live_root.join(".codex")).unwrap();
    std::fs::write(live_root.join(".codex/auth.json"), "account=A").unwrap();
    // A symlink and an arbitrary non-allowlisted file are live-host material and must
    // never be copied or followed into the dispatch snapshot.
    std::fs::write(live_root.join("arbitrary-host-notes.txt"), "do-not-copy").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        live_root.join("arbitrary-host-notes.txt"),
        live_root.join(".codex/auth-link.json"),
    )
    .unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(
        live_root.join("arbitrary-host-notes.txt"),
        live_root.join(".codex/auth-link.json"),
    )
    .unwrap();
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "credential snapshot test".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "codex".into(),
            primary_provider_instance_id: Some("pinst-codex-a".into()),
            primary_model: "codex-model".into(),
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
    let thread = engine
        .create_root_thread(&agent.id, "credential snapshot", Some(&repo_path))
        .await
        .unwrap();

    let turn_engine = Arc::clone(&engine);
    let turn_thread = thread.id.clone();
    let mut turn = tokio::spawn(async move {
        turn_engine
            .execute_turn(&turn_thread, "read credentials", CreatedBy::User, false)
            .await
    });
    tokio::select! {
        recv = tokio::task::spawn_blocking(move || started_rx.recv_timeout(std::time::Duration::from_secs(5))) => {
            recv.unwrap().unwrap();
        }
        finished = &mut turn => {
            panic!("provider turn finished before dispatch signal: {finished:?}");
        }
    }
    // This is the synchronized mutation: dispatch has started, so any vulnerable live-HOME
    // implementation would read account B here. The snapshot must remain account A.
    std::fs::write(live_root.join(".codex/auth.json"), "account=B").unwrap();
    release_tx.send(()).unwrap();
    let message = turn
        .await
        .unwrap()
        .expect("snapshot-backed provider turn completes");
    assert!(
        message.content.contains("account=A"),
        "provider read wrong bytes: {}",
        message.content
    );
    assert!(!message.content.contains("account=B"));
    let used_root = observed_root.lock().unwrap().clone().unwrap();
    assert_ne!(
        used_root, live_root,
        "provider must not receive the live shared HOME"
    );
    assert!(
        !used_root.exists(),
        "per-attempt credential snapshot must be ephemeral"
    );
}

#[tokio::test]
async fn expired_session_retries_only_with_unchanged_managed_credentials() {
    for rotate in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        let repo_path = repo.to_str().unwrap();
        let db = Database::connect_in_memory().await.unwrap();
        let instance = signed_in_hosted_instance("pinst-codex", "codex", "a@example.test", true);
        db.create_provider_instance(&instance).await.unwrap();
        let auth_dir = tmp.path().join("provider-credentials/pinst-codex/.codex");
        std::fs::create_dir_all(&auth_dir).unwrap();
        let auth_file = auth_dir.join("auth.json");
        std::fs::write(&auth_file, "account=A").unwrap();

        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let registry = ProviderRegistry::new();
        registry.register(Arc::new(MockProviderAdapter::new(
            "codex",
            "Offline retry fixture",
            vec!["fixture-model".into()],
            Arc::new(move |req| {
                let snapshot_file = req
                    .managed_credential_root
                    .as_ref()
                    .unwrap()
                    .join(".codex/auth.json");
                assert_eq!(std::fs::read_to_string(snapshot_file).unwrap(), "account=A");
                if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    if rotate {
                        std::fs::write(&auth_file, "account=B").unwrap();
                    }
                    return Err(opensui_acp::ProviderError::SessionExpired {
                        provider: "codex".into(),
                        session_id: "old-session".into(),
                    });
                }
                assert!(req.resume_session_id.is_none());
                Ok(response(&req, "resumed with portable context"))
            }),
        )));
        let engine = OrchestratorEngine::new(
            db,
            registry,
            tmp.path().join("worktrees"),
            RedactionRegistry::new(),
            None,
        );
        let (agent, _) = agent_and_thread(&engine, repo_path).await;
        let thread = engine
            .create_thread_with_options(
                &agent.id,
                "native session retry",
                Some(repo_path),
                opensui_engine::provider_control::CreateThreadExecutionOptions {
                    provider: Some("codex".into()),
                    provider_instance_id: Some(Some(instance.id)),
                    model: Some("fixture-model".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let result = engine
            .execute_turn(&thread.id, "continue", CreatedBy::User, false)
            .await;
        if rotate {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("credentials changed"));
            assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1);
        } else {
            assert_eq!(result.unwrap().content, "resumed with portable context");
            assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        }
    }
}

#[tokio::test]
async fn preflight_policy_failure_never_invents_unavailable_usage() {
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
    let disabled =
        signed_in_hosted_instance("pinst-disabled", "mock", "disabled@example.com", false);
    db.create_provider_instance(&disabled).await.unwrap();
    let (agent, _) = agent_and_thread(&engine, &repo_path).await;
    let thread = engine
        .create_thread_with_options(
            &agent.id,
            "disabled preflight",
            Some(&repo_path),
            opensui_engine::provider_control::CreateThreadExecutionOptions {
                provider_instance_id: Some(Some("pinst-disabled".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut disabled = db.get_provider_instance("pinst-disabled").await.unwrap();
    disabled.enabled = false;
    db.update_provider_instance(&disabled).await.unwrap();
    let err = engine
        .execute_turn(
            &thread.id,
            "must fail before dispatch",
            CreatedBy::User,
            false,
        )
        .await
        .expect_err("disabled pinned instance is a pre-dispatch policy failure");
    assert!(
        err.to_string().contains("disabled"),
        "unexpected error: {err}"
    );
    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM usage_ledger WHERE thread_id = ?")
            .bind(&thread.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        usage_count, 0,
        "pre-dispatch failure must not invent usage evidence"
    );
}

fn waiting_delegation(key: &str, verify: Option<&str>) -> DelegateTaskRequest {
    serde_json::from_value(json!({
        "client_request_id": key, "title": key, "task": format!("Work on {key}"),
        "isolation": "shared", "mode": "wait", "verify_command": verify, "max_retries": 1
    }))
    .unwrap()
}

/// Build a version-22 database image using only this test's temporary database.
/// Version 23 added one table, one extra index and the recovery backfill.
async fn restore_v22_delegation_schema(db: &Database) {
    sqlx::raw_sql(
        "DROP TABLE legacy_quota_wakes;
                   DROP TABLE delegated_wake_members;
                   DROP INDEX idx_outbox_active_delegation;
                   DELETE FROM _sqlx_migrations WHERE version>=23 AND version<25;",
    )
    .execute(db.pool())
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wait_child_returns_to_a_leased_parent_and_wake_survives_a_long_takeover() {
    use std::time::Duration;
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    init_repo(&repo);
    let state = root.path().join("state.sqlite");
    let db = Database::connect_file(&state).await.unwrap();
    let providers = ProviderRegistry::new();
    let (entered, mut started) = tokio::sync::mpsc::unbounded_channel();
    let (release, hold) = std::sync::mpsc::channel();
    let hold = Mutex::new(hold);
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock",
        vec!["mock-model".into()],
        Arc::new(move |req| {
            if req.prompt == "Parent is waiting on delegate_task" {
                entered.send(()).unwrap();
                hold.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            Ok(response(&req, "done"))
        }),
    )));
    let boot = |db| {
        OrchestratorEngine::new(
            db,
            providers.clone(),
            root.path().join("trees"),
            RedactionRegistry::new(),
            None,
        )
    };
    let engine = boot(db.clone());
    let (_, parent) = agent_and_thread(&engine, repo.to_str().unwrap()).await;
    let busy = {
        let (engine, parent) = (engine.clone(), parent.id.clone());
        tokio::spawn(async move {
            engine
                .execute_turn(
                    &parent,
                    "Parent is waiting on delegate_task",
                    CreatedBy::User,
                    false,
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), started.recv())
        .await
        .unwrap()
        .unwrap();
    let task = tokio::time::timeout(
        Duration::from_secs(3),
        engine.spawn_delegated_task(&parent.id, waiting_delegation("leased-parent", None)),
    )
    .await
    .expect("wait-mode child must finish while its parent still owns the lease")
    .unwrap();
    assert_eq!(task.work_state, WorkState::ResultAvailable);
    assert!(task.delivered_at.is_none());
    let wake: String =
        sqlx::query_scalar("SELECT effect_id FROM delegated_wake_members WHERE task_id=?")
            .bind(&task.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    release.send(()).unwrap();
    busy.await.unwrap().unwrap();

    let takeover = engine
        .create_thread_takeover(&parent.id, &json!({}))
        .await
        .unwrap();
    // Simulate the previous sender marking an undelivered batch as exhausted.
    sqlx::query("UPDATE delegated_tasks SET delivered_at=updated_at WHERE id=?")
        .bind(&task.id)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='FAILED', attempts=7 WHERE id=?")
        .bind(&wake)
        .execute(db.pool())
        .await
        .unwrap();
    restore_v22_delegation_schema(&db).await;
    drop(engine);
    drop(db);
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    for _ in 0..3 {
        deliver_quota_retry(&engine, &db, &wake).await;
        let status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id=?")
            .bind(&wake)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(status, "PENDING");
        assert!(db
            .get_delegated_task(&task.id)
            .await
            .unwrap()
            .delivered_at
            .is_none());
    }
    assert!(db
        .list_messages(&parent.id, 0, 30)
        .await
        .unwrap()
        .iter()
        .all(|m| m.created_by != CreatedBy::SubagentWakeup));
    engine
        .resume_thread_takeover(takeover["takeover"]["id"].as_str().unwrap(), &json!({}))
        .await
        .unwrap();
    deliver_quota_retry(&engine, &db, &wake).await;
    assert!(db
        .get_delegated_task(&task.id)
        .await
        .unwrap()
        .delivered_at
        .is_some());
    let messages = db.list_messages(&parent.id, 0, 30).await.unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.created_by == CreatedBy::SubagentWakeup)
            .count(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM outbox_effects WHERE id=?")
            .bind(&wake)
            .fetch_one(db.pool())
            .await
            .unwrap(),
        "DONE"
    );
}

async fn interrupt_delegation_setup(
    engine: &Arc<OrchestratorEngine>,
    parent_id: &str,
    request: DelegateTaskRequest,
) -> DelegatedTask {
    let key = request.client_request_id.clone().unwrap();
    let db = engine.db();
    sqlx::query("CREATE TRIGGER interrupt_setup BEFORE UPDATE OF work_state ON threads
                 WHEN NEW.work_state='waiting_for_children' BEGIN SELECT RAISE(ABORT, 'setup interrupted'); END")
        .execute(db.pool()).await.unwrap();
    assert!(engine
        .spawn_delegated_task(parent_id, request)
        .await
        .is_err());
    sqlx::query("DROP TRIGGER interrupt_setup")
        .execute(db.pool())
        .await
        .unwrap();
    db.find_delegated_task_by_request_id(parent_id, &key)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn restart_drives_the_initial_child_after_interrupted_setup_and_client_replay() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    init_repo(&repo);
    let state = root.path().join("state.sqlite");
    let boot = |db| {
        let providers = ProviderRegistry::new();
        providers.register(Arc::new(MockProviderAdapter::echo("mock")));
        OrchestratorEngine::new(
            db,
            providers,
            root.path().join("trees"),
            RedactionRegistry::new(),
            None,
        )
    };
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    let (_, parent) = agent_and_thread(&engine, repo.to_str().unwrap()).await;
    let request = waiting_delegation("initial-restart", None);
    let task = interrupt_delegation_setup(&engine, &parent.id, request.clone()).await;
    assert!(db
        .list_messages(&task.child_thread_id, 0, 20)
        .await
        .unwrap()
        .is_empty());
    drop(engine);
    drop(db);
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    assert_eq!(
        engine
            .spawn_delegated_task(&parent.id, request)
            .await
            .unwrap()
            .id,
        task.id
    );
    let initial = db.claim_due_outbox(16).await.unwrap();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].payload["delegated_task_id"], task.id);
    engine.run_claimed_outbox_effect(&initial[0]).await.unwrap();
    assert_eq!(
        db.get_delegated_task(&task.id).await.unwrap().work_state,
        WorkState::ResultAvailable
    );
    let child = db
        .list_messages(&task.child_thread_id, 0, 20)
        .await
        .unwrap();
    assert_eq!(
        child
            .iter()
            .filter(|m| m.content == task.task_prompt && m.created_by == CreatedBy::System)
            .count(),
        1
    );
    assert_eq!(
        child
            .iter()
            .filter(|m| m.created_by == CreatedBy::Agent)
            .count(),
        1
    );
}

#[tokio::test]
async fn terminal_child_recovery_delivers_its_result_without_rerunning_the_child() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    init_repo(&repo);
    let state = root.path().join("state.sqlite");
    let boot = |db| {
        let providers = ProviderRegistry::new();
        providers.register(Arc::new(MockProviderAdapter::echo("mock")));
        OrchestratorEngine::new(
            db,
            providers,
            root.path().join("trees"),
            RedactionRegistry::new(),
            None,
        )
    };
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    let (_, parent) = agent_and_thread(&engine, repo.to_str().unwrap()).await;
    for legacy in [false, true] {
        let key = if legacy {
            "legacy-committed-result"
        } else {
            "committed-result"
        };
        let task =
            interrupt_delegation_setup(&engine, &parent.id, waiting_delegation(key, None)).await;
        db.update_delegated_task_result(
            &task.id,
            WorkState::ResultAvailable,
            Some(key),
            None,
            None,
        )
        .await
        .unwrap();
        if legacy {
            sqlx::query("DELETE FROM outbox_effects WHERE json_extract(payload_json,'$.delegated_task_id')=?")
                .bind(&task.id).execute(db.pool()).await.unwrap();
            restore_v22_delegation_schema(&db).await;
        }
        let restarted = boot(Database::connect_file(&state).await.unwrap());
        let jobs = restarted.db().claim_due_outbox(16).await.unwrap();
        assert_eq!(jobs.len(), 1);
        restarted.run_claimed_outbox_effect(&jobs[0]).await.unwrap();
        assert!(db
            .get_delegated_task(&task.id)
            .await
            .unwrap()
            .delivered_at
            .is_some());
        assert!(db
            .list_messages(&task.child_thread_id, 0, 10)
            .await
            .unwrap()
            .is_empty());
    }
    assert_eq!(
        db.list_messages(&parent.id, 0, 20)
            .await
            .unwrap()
            .iter()
            .filter(|m| m.created_by == CreatedBy::SubagentWakeup)
            .count(),
        2
    );
}

#[tokio::test]
async fn upgrade_links_legacy_corrective_turns_with_or_without_a_committed_reply() {
    for completed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        init_repo(&repo);
        std::fs::write(repo.join("verification.txt"), "approved").unwrap();
        let state = root.path().join("state.sqlite");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let boot = |db| {
            let counter = calls.clone();
            let providers = ProviderRegistry::new();
            providers.register(Arc::new(MockProviderAdapter::new(
                "mock",
                "Mock",
                vec!["mock-model".into()],
                Arc::new(move |req| {
                    if req.prompt.starts_with("Verification command") {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    Ok(response(&req, "verification fixed"))
                }),
            )));
            OrchestratorEngine::new(
                db,
                providers,
                root.path().join("trees"),
                RedactionRegistry::new(),
                None,
            )
        };
        let db = Database::connect_file(&state).await.unwrap();
        let engine = boot(db.clone());
        let (_, parent) = agent_and_thread(&engine, repo.to_str().unwrap()).await;
        let verifier = file_contains_command("approved", "verification.txt");
        let task = interrupt_delegation_setup(
            &engine,
            &parent.id,
            waiting_delegation("legacy", Some(verifier.as_str())),
        )
        .await;
        db.record_work_step(
            &task.child_thread_id,
            WorkStepKind::VerifyResult,
            "failed",
            json!({
                "passed":false,"exit_code":1,"tail":"fixture from previous verifier"
            }),
        )
        .await
        .unwrap();
        db.update_delegated_task_result(&task.id, WorkState::Working, None, None, Some(1))
            .await
            .unwrap();
        let correction = format!("Verification command `{verifier}` failed (exit 1, retry 1/1). Fix the root cause and verify:\n\nfixture from previous verifier");
        if completed {
            engine
                .execute_turn(&task.child_thread_id, &correction, CreatedBy::System, false)
                .await
                .unwrap();
            // Legacy direct receipts did not identify their input.
            sqlx::query("UPDATE thread_messages SET metadata_json=json_remove(metadata_json,'$.in_reply_to')
                         WHERE thread_id=? AND role='assistant'")
                .bind(&task.child_thread_id).execute(db.pool()).await.unwrap();
        } else {
            db.append_message(
                &task.child_thread_id,
                MessageRole::System,
                CreatedBy::System,
                &correction,
                json!({}),
            )
            .await
            .unwrap();
        }
        if completed {
            // An earlier quota receipt had attempt zero when the unclaimed repair finished.
            sqlx::query("UPDATE outbox_effects SET kind='RETRY_RATE_LIMIT' WHERE json_extract(payload_json,'$.delegated_task_id')=?")
                .bind(&task.id).execute(db.pool()).await.unwrap();
        } else {
            // Older initial runs had no durable job at all.
            sqlx::query("DELETE FROM outbox_effects WHERE json_extract(payload_json,'$.delegated_task_id')=?")
                .bind(&task.id).execute(db.pool()).await.unwrap();
        }
        restore_v22_delegation_schema(&db).await;
        drop(engine);
        drop(db);
        let db = Database::connect_file(&state).await.unwrap();
        let engine = boot(db.clone());
        let jobs = db.claim_due_outbox(16).await.unwrap();
        assert_eq!(jobs.len(), 1);
        engine.run_claimed_outbox_effect(&jobs[0]).await.unwrap();
        let task = db.get_delegated_task(&task.id).await.unwrap();
        assert_eq!(task.work_state, WorkState::ResultAvailable);
        assert_eq!(task.retry_count, 1);
        assert!(task.summary.unwrap().contains("[Verification Passed]"));
        let messages = db
            .list_messages(&task.child_thread_id, 0, 20)
            .await
            .unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].content, correction);
        assert_eq!(messages[1].metadata["in_reply_to"], messages[0].id);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM usage_ledger WHERE thread_id=?")
                .bind(&task.child_thread_id)
                .fetch_one(db.pool())
                .await
                .unwrap(),
            1
        );
    }
}

#[tokio::test]
async fn quota_deferred_legacy_wakes_recover_the_exact_batch_and_existing_receipt() {
    for (status, received) in [
        ("PENDING", false),
        ("RUNNING", false),
        ("FAILED", false),
        ("DONE", false),
        ("PENDING", true),
        ("DONE", true),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        let state = tmp.path().join("state.sqlite");
        let boot = |db| {
            let providers = ProviderRegistry::new();
            providers.register(Arc::new(MockProviderAdapter::echo("mock")));
            OrchestratorEngine::new(
                db,
                providers,
                tmp.path().join("worktrees"),
                RedactionRegistry::new(),
                None,
            )
        };
        let db = Database::connect_file(&state).await.unwrap();
        let engine = boot(db.clone());
        let (agent, parent) = agent_and_thread(&engine, repo.to_str().unwrap()).await;
        let mut children = Vec::new();
        for title in ["one", "two", "earlier manual read"] {
            let child = engine
                .create_root_thread(&agent.id, title, repo.to_str())
                .await
                .unwrap();
            let task = db
                .create_delegated_task(
                    None,
                    &parent.id,
                    &child.id,
                    DelegationRole::Implementation,
                    title,
                    title,
                    IsolationMode::Shared,
                    &[],
                    None,
                    0,
                    None,
                    "mock",
                    "mock-model",
                    None,
                )
                .await
                .unwrap();
            sqlx::query("UPDATE delegated_tasks SET work_state='result_available',delivered_at=? WHERE id=?")
                .bind(if title=="earlier manual read" { "2025-01-01T00:00:00Z" } else { "2025-02-01T00:00:00Z" })
                .bind(&task.id).execute(db.pool()).await.unwrap();
            children.push(task);
        }
        let ids: Vec<&str> = children[..2].iter().map(|c| c.id.as_str()).collect();
        let key = format!(
            "wake-parent:{}:{}",
            parent.id,
            blake3::hash(ids.join(",").as_bytes())
        );
        // The third task's identity also appears in free-form summary text. Only the
        // first two belong to the batch authenticated by its key.
        let mut prompt = "## Delegated Subagent Completion Wakeup\n".to_owned();
        for child in &children {
            prompt.push_str(&format!(
                "- Task ID: `{}` | Child Thread: `{}`\n",
                child.id, child.child_thread_id
            ));
        }
        let payload = if received {
            let msg = db
                .append_message(
                    &parent.id,
                    MessageRole::SubagentResult,
                    CreatedBy::SubagentWakeup,
                    &prompt,
                    json!({}),
                )
                .await
                .unwrap();
            db.append_message(
                &parent.id,
                MessageRole::Assistant,
                CreatedBy::Agent,
                "already answered",
                json!({"in_reply_to":msg.id}),
            )
            .await
            .unwrap();
            json!({"thread_id":parent.id,"created_by":"subagent_wakeup","input_message_id":msg.id})
        } else {
            json!({"thread_id":parent.id,"created_by":"subagent_wakeup","prompt":prompt,"fresh_context":false})
        };
        let wake = db
            .enqueue_outbox_idempotent(OutboxKind::RetryRateLimit, payload, None, &key)
            .await
            .unwrap();
        let nested = if status == "RUNNING" {
            let outer = engine
                .create_root_thread(&agent.id, "outer", repo.to_str())
                .await
                .unwrap();
            Some(
                db.create_delegated_task(
                    None,
                    &outer.id,
                    &parent.id,
                    DelegationRole::Implementation,
                    "nested parent",
                    "outer assignment",
                    IsolationMode::Shared,
                    &[],
                    None,
                    0,
                    None,
                    "mock",
                    "mock-model",
                    None,
                )
                .await
                .unwrap(),
            )
        } else {
            None
        };
        sqlx::query("DELETE FROM outbox_effects WHERE kind='START_TURN'")
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE outbox_effects SET status=?,attempts=9,run_after='2099-01-01T00:00:00Z' WHERE id=?")
            .bind(status).bind(&wake.id).execute(db.pool()).await.unwrap();
        restore_v22_delegation_schema(&db).await;
        drop(engine);
        drop(db);
        let db = Database::connect_file(&state).await.unwrap();
        let engine = boot(db.clone());
        let restored: (String, String, String, String) = sqlx::query_as(
            "SELECT kind,status,run_after,payload_json FROM outbox_effects WHERE id=?",
        )
        .bind(&wake.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(restored.0, "WAKE_PARENT");
        assert_eq!(
            restored.1,
            if received && status == "DONE" {
                "DONE"
            } else {
                "PENDING"
            }
        );
        assert_eq!(restored.2, "2099-01-01T00:00:00Z");
        let payload: serde_json::Value = serde_json::from_str(&restored.3).unwrap();
        assert_eq!(payload["delivered_tasks"], json!(ids));
        assert!(payload["delegated_task_id"].is_null());
        let members: i64 =
            sqlx::query_scalar("SELECT count(*) FROM delegated_wake_members WHERE effect_id=?")
                .bind(&wake.id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(members, 2);
        for c in &children[..2] {
            assert_eq!(
                db.get_delegated_task(&c.id)
                    .await
                    .unwrap()
                    .delivered_at
                    .is_some(),
                received
            );
        }
        let neighbor_date: String =
            sqlx::query_scalar("SELECT delivered_at FROM delegated_tasks WHERE id=?")
                .bind(&children[2].id)
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(neighbor_date, "2025-01-01T00:00:00Z");
        if let Some(nested) = nested {
            let drivers: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox_effects WHERE kind='START_TURN' AND json_extract(payload_json,'$.delegated_task_id')=?")
                .bind(&nested.id).fetch_one(db.pool()).await.unwrap();
            assert_eq!(drivers, 1);
            sqlx::query("UPDATE outbox_effects SET run_after='2099-01-01T00:00:00Z' WHERE kind='START_TURN'").execute(db.pool()).await.unwrap();
        }
        if !received {
            let takeover = engine
                .create_thread_takeover(&parent.id, &json!({}))
                .await
                .unwrap();
            deliver_quota_retry(&engine, &db, &wake.id).await;
            assert!(db
                .get_delegated_task(ids[0])
                .await
                .unwrap()
                .delivered_at
                .is_none());
            engine
                .resume_thread_takeover(takeover["takeover"]["id"].as_str().unwrap(), &json!({}))
                .await
                .unwrap();
        }
        if restored.1 != "DONE" {
            deliver_quota_retry(&engine, &db, &wake.id).await;
        }
        let messages = db.list_messages(&parent.id, 0, 100).await.unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|m| m.created_by == CreatedBy::SubagentWakeup)
                .count(),
            1
        );
        assert_eq!(
            messages
                .iter()
                .filter(|m| m.role == MessageRole::Assistant)
                .count(),
            1
        );
        if received {
            assert!(messages.iter().any(|m| m.content == "already answered"));
        }
        drop(engine);
        drop(db);
        let db = Database::connect_file(&state).await.unwrap();
        assert!(db
            .get_delegated_task(ids[0])
            .await
            .unwrap()
            .delivered_at
            .is_some());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM legacy_quota_wakes")
                .fetch_one(db.pool())
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM outbox_effects WHERE id=?")
                .bind(&wake.id)
                .fetch_one(db.pool())
                .await
                .unwrap(),
            "DONE"
        );
    }
}

#[tokio::test]
async fn terminal_handoff_survives_post_result_error_and_approval_cancellation_without_a_driver() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    init_repo(&repo);
    let state = root.path().join("state.sqlite");
    let boot = |db| {
        let providers = ProviderRegistry::new();
        providers.register(Arc::new(MockProviderAdapter::echo("mock")));
        OrchestratorEngine::new(
            db,
            providers,
            root.path().join("trees"),
            RedactionRegistry::new(),
            None,
        )
    };
    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    let (agent, parent) = agent_and_thread(&engine, repo.to_str().unwrap()).await;
    let completed =
        interrupt_delegation_setup(&engine, &parent.id, waiting_delegation("successful", None))
            .await;
    sqlx::query("CREATE TRIGGER fail_after_result BEFORE INSERT ON orchestration_events
                 WHEN NEW.event_type='subagent.result_available' BEGIN SELECT RAISE(ABORT,'event unavailable'); END")
        .execute(db.pool()).await.unwrap();
    let claim = db.claim_due_outbox(1).await.unwrap().pop().unwrap();
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert_eq!(
        db.get_delegated_task(&completed.id)
            .await
            .unwrap()
            .work_state,
        WorkState::ResultAvailable
    );
    assert_eq!(
        db.get_thread(&completed.child_thread_id)
            .await
            .unwrap()
            .work_state,
        WorkState::ResultAvailable
    );
    let completed_wake: String =
        sqlx::query_scalar("SELECT effect_id FROM delegated_wake_members WHERE task_id=?")
            .bind(&completed.id)
            .fetch_one(db.pool())
            .await
            .unwrap();

    let cancelled = interrupt_delegation_setup(
        &engine,
        &parent.id,
        waiting_delegation("awaiting-approval", None),
    )
    .await;
    db.create_attention_item(
        &agent.id,
        Some(&cancelled.child_thread_id),
        Some(&cancelled.id),
        AttentionKind::CommandApproval,
        "Approve verification",
        "Verification waits for local approval",
        &[],
    )
    .await
    .unwrap();
    sqlx::query("UPDATE outbox_effects SET status='DONE' WHERE json_extract(payload_json,'$.delegated_task_id')=?")
        .bind(&cancelled.id).execute(db.pool()).await.unwrap();
    let before = db
        .get_thread(&cancelled.child_thread_id)
        .await
        .unwrap()
        .work_state;
    sqlx::query("CREATE TRIGGER fail_wake BEFORE INSERT ON delegated_wake_members BEGIN SELECT RAISE(ABORT,'reservation unavailable'); END")
        .execute(db.pool()).await.unwrap();
    assert!(engine
        .cancel_delegated_task_cascade(&cancelled.id, Some("operator cancelled"))
        .await
        .is_err());
    assert_eq!(
        db.get_delegated_task(&cancelled.id)
            .await
            .unwrap()
            .work_state,
        WorkState::Working
    );
    assert_eq!(
        db.get_thread(&cancelled.child_thread_id)
            .await
            .unwrap()
            .work_state,
        before
    );
    sqlx::query("DROP TRIGGER fail_wake")
        .execute(db.pool())
        .await
        .unwrap();
    engine
        .cancel_delegated_task_cascade(&cancelled.id, Some("operator cancelled"))
        .await
        .unwrap();
    let cancelled_wake: String =
        sqlx::query_scalar("SELECT effect_id FROM delegated_wake_members WHERE task_id=?")
            .bind(&cancelled.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_ne!(completed_wake, cancelled_wake);
    assert!(db
        .update_delegated_task_result(
            &cancelled.id,
            WorkState::Working,
            None,
            Some(&json!({"late":true})),
            None
        )
        .await
        .is_err());
    assert_eq!(
        db.get_delegated_task(&cancelled.id)
            .await
            .unwrap()
            .work_state,
        WorkState::Cancelled
    );
    drop(engine);
    drop(db);

    let db = Database::connect_file(&state).await.unwrap();
    let engine = boot(db.clone());
    // Batch claiming is causally guarded: the later cancellation wake stays PENDING
    // behind the earlier completion wake and becomes claimable only once it finishes.
    let first = db.claim_due_outbox(10).await.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].kind, OutboxKind::WakeParent);
    assert_eq!(first[0].id, completed_wake);
    engine.run_claimed_outbox_effect(&first[0]).await.unwrap();
    let second = db.claim_due_outbox(10).await.unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].kind, OutboxKind::WakeParent);
    assert_eq!(second[0].id, cancelled_wake);
    engine.run_claimed_outbox_effect(&second[0]).await.unwrap();
    for task in [&completed, &cancelled] {
        assert!(db
            .get_delegated_task(&task.id)
            .await
            .unwrap()
            .delivered_at
            .is_some());
    }
    let messages = db.list_messages(&parent.id, 0, 40).await.unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.created_by == CreatedBy::SubagentWakeup)
            .count(),
        2
    );
    assert_eq!(
        db.list_messages(&completed.child_thread_id, 0, 10)
            .await
            .unwrap()
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        1
    );
    assert!(db
        .list_messages(&cancelled.child_thread_id, 0, 10)
        .await
        .unwrap()
        .is_empty());
}

// ---------------------------------------------------------------------------
// Generation-ordered evidence and decision binding (server enforcement)
// ---------------------------------------------------------------------------

async fn track_seq_pr(
    engine: &Arc<OrchestratorEngine>,
    repo: &str,
    number: u64,
) -> opensui_engine::ForgePrDto {
    engine
        .track_forge_pr(&json!({
            "repo": repo,
            "number": number,
            "title": "Sequence binding probe",
            "branch": "probe/seq",
            "head_sha": format!("head-{number}"),
            "files":[{"path":"src/lib.rs","additions":10,"deletions":2}]
        }))
        .await
        .unwrap()
}

fn seq_engine(tmp: &tempfile::TempDir, db: Database) -> Arc<OrchestratorEngine> {
    OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    )
}

#[tokio::test]
async fn decision_bound_to_a_generation_of_the_wrong_head_is_rejected_without_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/seq-bind", 101).await;

    let seq = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(MAX(generation_seq), 0) FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert!(seq >= 1, "tracking generates a first generation");
    sqlx::query("UPDATE pull_requests SET head_sha = 'head-moved' WHERE id = ?")
        .bind(&pr.id)
        .execute(engine.db().pool())
        .await
        .unwrap();

    let guide_id = sqlx::query_scalar::<_, String>(
        "SELECT id FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    let err = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            Some(seq),
            Some(guide_id.as_str()),
        )
        .await
        .expect_err("a generation bound to the wrong head must be rejected");
    assert!(
        matches!(
            err,
            EngineError::ForgePrReviewEvidenceConflict {
                reason: "guide_generation_mismatch"
            }
        ),
        "the guide row's head no longer matches the stored current head: {err:?}"
    );
    let review: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr.id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert!(
        review.is_none(),
        "nothing is written when the binding is rejected"
    );
}

#[tokio::test]
async fn decision_with_a_foreign_guide_id_is_rejected_even_when_pr_seq_and_head_match() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/guide-id-bind", 102).await;

    // A perfectly matching (pr, generation_seq, head) triple — exactly what a same-shaped
    // foreign daemon database can coincidentally carry — but the rendered row identity
    // belongs to another world.
    let seq = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(MAX(generation_seq), 0) FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert!(seq >= 1, "tracking generates a first generation");
    let err = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            Some(seq),
            Some("prg-foreign-database-row"),
        )
        .await
        .expect_err("a matching triple with a foreign guide row id must be rejected");
    assert!(
        matches!(
            err,
            EngineError::ForgePrReviewEvidenceConflict {
                reason: "guide_id_mismatch"
            }
        ),
        "the row identity itself is foreign: {err:?}"
    );
    let review: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr.id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert!(
        review.is_none(),
        "nothing is written when the row identity is foreign"
    );

    // The genuine row id for the same triple is accepted: binding is exact, not obstructive.
    let real_id = sqlx::query_scalar::<_, String>(
        "SELECT id FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            Some(seq),
            Some(real_id.as_str()),
        )
        .await
        .expect("the exact rendered guide row must verify inside the decision transaction");
}

#[tokio::test]
async fn decision_with_seq_only_evidence_is_rejected_even_when_the_triple_matches() {
    // This test replaces `decision_bound_to_the_current_head_generation_is_accepted`, which
    // codified seq-only acceptance. Pull-request ids are deterministic across daemon
    // databases, so a bare generation sequence can coincide with content the owner never
    // saw; half-evidence is now rejected before any write.
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/seq-only", 102).await;
    let seq = sqlx::query_scalar::<_, i64>(
        "SELECT MAX(generation_seq) FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    let err = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            Some(seq),
            None,
        )
        .await
        .expect_err("seq without guide_id is half-evidence and must be rejected");
    assert!(
        matches!(
            err,
            EngineError::ForgePrReviewEvidenceConflict {
                reason: "guide_evidence_incomplete"
            }
        ),
        "{err:?}"
    );
    let review: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr.id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert!(review.is_none(), "zero rows changed on rejection");
}

#[tokio::test]
async fn decision_with_guide_id_only_evidence_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/id-only", 102).await;
    let guide_id = sqlx::query_scalar::<_, String>(
        "SELECT id FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    let err = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            None,
            Some(guide_id.as_str()),
        )
        .await
        .expect_err("guide_id without seq is half-evidence and must be rejected");
    assert!(
        matches!(
            err,
            EngineError::ForgePrReviewEvidenceConflict {
                reason: "guide_evidence_incomplete"
            }
        ),
        "{err:?}"
    );
    let review: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr.id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert!(review.is_none(), "zero rows changed on rejection");
}

#[tokio::test]
async fn decision_with_the_correct_id_but_a_stale_seq_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/stale-seq", 102).await;
    let (guide_id, stale_seq) = sqlx::query_as::<_, (String, i64)>(
        "SELECT id, generation_seq FROM pr_review_guides WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    engine
        .regenerate_pr_guide(&pr.id)
        .await
        .expect("regeneration advances the sequence");
    let err = engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            Some(stale_seq),
            Some(guide_id.as_str()),
        )
        .await
        .expect_err("the correct row id with a superseded generation must be rejected");
    assert!(
        matches!(
            err,
            EngineError::ForgePrReviewEvidenceConflict {
                reason: "guide_generation_mismatch"
            }
        ),
        "{err:?}"
    );
    let review: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr.id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert!(review.is_none(), "zero rows changed on rejection");
}

#[tokio::test]
async fn decision_without_any_evidence_is_accepted_unscoped() {
    // Evidence-less callers (the CLI posts only decision/comment) keep working: head
    // freshness is then enforced by the expected-head mechanism alone.
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/no-evidence", 102).await;
    engine
        .review_forge_pr(
            &pr.id,
            "approve",
            None,
            ReviewHeadExpectation::Unspecified,
            None,
            None,
        )
        .await
        .expect("a decision without guide evidence is still accepted");
    let review: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr.id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert_eq!(review.as_deref(), Some("approved"));
}

#[tokio::test]
async fn generation_sequences_are_monotonic_and_reads_serve_the_current_head() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/seq-mono", 103).await;
    // Two rapid regenerations — same wall-clock millisecond is fine — must still order.
    engine
        .regenerate_pr_guide(&pr.id)
        .await
        .expect("regeneration one");
    engine
        .regenerate_pr_guide(&pr.id)
        .await
        .expect("regeneration two");
    // Same head and version: regenerations upsert one row, so the monotonic signal is the
    // stored sequence moving forward — never backward — regardless of wall-clock ordering.
    let seqs: Vec<i64> =
        sqlx::query_scalar("SELECT generation_seq FROM pr_review_guides WHERE pull_request_id = ?")
            .bind(&pr.id)
            .fetch_all(engine.db().pool())
            .await
            .unwrap();
    assert_eq!(
        seqs.len(),
        1,
        "regenerations of the same head upsert a single row"
    );
    assert_eq!(
        seqs[0], 3,
        "the stored row carries the newest reserved sequence"
    );
    let next: i64 = sqlx::query_scalar(
        "SELECT next_seq FROM pr_guide_generation_counters WHERE pull_request_id = ?",
    )
    .bind(&pr.id)
    .fetch_one(engine.db().pool())
    .await
    .unwrap();
    assert_eq!(next, 4, "the per-PR counter never rewinds");

    let guide = engine.read_pr_guide(&pr.id).await.expect("guide read");
    assert_eq!(
        guide.get("head_sha").and_then(|v| v.as_str()),
        pr.head_sha.as_deref(),
        "the served guide describes the current head",
    );
    assert!(
        guide
            .get("generation_seq")
            .and_then(|v| v.as_i64())
            .is_some_and(|s| s >= 1),
        "the served guide exposes its generation sequence",
    );
}

#[tokio::test]
async fn latest_guide_seq_tracks_the_current_head_across_a_move() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = seq_engine(&tmp, db);
    let pr = track_seq_pr(&engine, "octo/seq-headmove", 104).await;
    // Assert the real DTO field the client consumes, never a copy of the production SQL.
    assert!(
        pr.latest_guide_seq >= 1,
        "the initial generation is advertised on the DTO, got {}",
        pr.latest_guide_seq,
    );
    let initial = pr.latest_guide_seq;

    // Head moves with no generation for the new head yet: the advertised sequence drops to zero.
    sqlx::query("UPDATE pull_requests SET head_sha = 'head-moved' WHERE id = ?")
        .bind(&pr.id)
        .execute(engine.db().pool())
        .await
        .unwrap();
    let listed = engine.list_forge_prs().await.expect("list PRs");
    let moved = listed
        .iter()
        .find(|item| item.id == pr.id)
        .expect("PR listed");
    assert_eq!(
        moved.latest_guide_seq, 0,
        "nothing is advertised for a head with no generation"
    );

    // Re-tracking with the moved head generates fresh evidence: a strictly newer sequence.
    let retracked = engine
        .track_forge_pr(&json!({
            "repo": "octo/seq-headmove",
            "number": 104,
            "title": "Sequence binding probe",
            "branch": "probe/seq",
            "head_sha": "head-moved",
            "files":[{"path":"src/lib.rs","additions":10,"deletions":2}]
        }))
        .await
        .unwrap();
    assert!(
        retracked.latest_guide_seq > initial,
        "the new head's generation ({}) is newer than the old head's ({})",
        retracked.latest_guide_seq,
        initial,
    );
}
