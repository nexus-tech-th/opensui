use opensui_db::Database;
use opensui_knowledge::{
    CognitionTurnInjector, CognitionTurnInput, ConsumerRole, DirectiveRetriever,
    DreamingConsolidator, LearningCandidateInput, LearningCandidateKind, LearningEventInput,
    LearningEventKind, LearningPipeline, MemoryDrive, RetrievalContext, RiskLevel, ScopeLevel,
    SkillScanner,
};
use opensui_vault::RedactionRegistry;
use std::fs;

fn skill(name: &str, body: &str, opensui_extra: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: {name} description\nopensui:\n  directive_kind: KNOWLEDGE\n{opensui_extra}\n---\n\n{body}\n"
    )
}

#[tokio::test]
async fn scan_conflicts_persist_and_retrieval_enforces_scope_sensitivity_and_budget() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let canonical_dir = root.join(".agents/skills/db-migration");
    let duplicate_dir = root.join(".claude/skills/db-migration");
    let conflict_dir = root.join(".codex/skills/db-migration");
    let orchestrator_dir = root.join(".agents/skills/org-secret-route");
    fs::create_dir_all(&canonical_dir).unwrap();
    fs::create_dir_all(&duplicate_dir).unwrap();
    fs::create_dir_all(&conflict_dir).unwrap();
    fs::create_dir_all(&orchestrator_dir).unwrap();

    let scoped = r#"  scope:
    level: repository
    repos: ["example/repo"]
    path_globs: ["crates/db/**"]
  triggers:
    mission_kinds: ["CONTINUOUS_MAINTENANCE"]
    keywords: ["migration"]
  retrieval:
    max_tokens: 240
"#;
    let canonical = skill(
        "db-migration",
        "Use additive migrations only. Never edit an applied migration in place.",
        scoped,
    );
    fs::write(canonical_dir.join("SKILL.md"), &canonical).unwrap();
    fs::write(duplicate_dir.join("SKILL.md"), &canonical).unwrap();
    fs::write(
        conflict_dir.join("SKILL.md"),
        skill(
            "db-migration",
            "A conflicting lower-priority instruction.",
            scoped,
        ),
    )
    .unwrap();
    fs::write(
        orchestrator_dir.join("SKILL.md"),
        skill(
            "org-secret-route",
            "Use only the brokered secret reference, never the value.",
            r#"  scope:
    level: repository
    repos: ["example/repo"]
  sensitivity: SECRET_ADJACENT
  provider_share_policy: ORCHESTRATOR_ONLY
"#,
        ),
    )
    .unwrap();

    let report = SkillScanner::new().scan(root).expect("scan");
    assert_eq!(report.duplicate_count, 1);
    assert_eq!(report.conflicts.len(), 1);

    let db = Database::connect_in_memory().await.expect("db");
    let repository = opensui_knowledge::KnowledgeRepository::new(db.clone());
    let ids = repository
        .sync_scan_report(&report, "example/repo", Some("example/repo"))
        .await
        .expect("sync scan");
    assert_eq!(ids.len(), 2);
    let conflict_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM directive_conflicts")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(conflict_count, 1);

    let retriever = DirectiveRetriever::new(repository, RedactionRegistry::new());
    let mut context = RetrievalContext::for_repo("example/repo", ConsumerRole::Worker);
    context.target_paths = vec!["crates/db/migrations/0004.sql".to_string()];
    context.mission_kind = Some("CONTINUOUS_MAINTENANCE".to_string());
    context.query = "migration safety".to_string();
    let worker_results = retriever.retrieve(&context).await.expect("retrieve");
    assert!(worker_results.iter().any(|d| d.name == "db-migration"));
    assert!(!worker_results.iter().any(|d| d.name == "org-secret-route"));
    assert!(
        worker_results.iter().map(|d| d.token_count).sum::<usize>()
            <= ConsumerRole::Worker.token_budget()
    );
    let top = worker_results
        .iter()
        .find(|d| d.name == "db-migration")
        .unwrap();
    assert!(top.score_breakdown.exact_repo_pin > 0.0);
    assert!(top.score_breakdown.path_glob_overlap > 0.0);
    assert!(top.score_breakdown.mission_kind_match > 0.0);

    let mut orchestrator_context = context.clone();
    orchestrator_context.role = ConsumerRole::Orchestrator;
    let orchestrator_results = retriever
        .retrieve(&orchestrator_context)
        .await
        .expect("retrieve");
    assert!(orchestrator_results
        .iter()
        .any(|d| d.name == "org-secret-route"));
}

#[tokio::test]
async fn memory_drive_learning_pipeline_and_sqlite_sync_reject_or_redact_secrets() {
    let temp = tempfile::tempdir().expect("tempdir");
    let drive = MemoryDrive::new(temp.path());
    drive.initialize().expect("init");
    let registry = RedactionRegistry::new();
    registry.register_secret("canary-secret-value");

    let entry = drive
        .add_entry(
            "repos/example",
            "WAL write amplification is reduced by batching stream deltas.",
            "thr_test",
            &registry,
        )
        .expect("memory entry");
    assert!(entry.raw_line.contains("[source: thr_test; added:"));
    assert!(drive
        .add_entry(
            "repos/example",
            "use canary-secret-value",
            "thr_bad",
            &registry
        )
        .is_err());

    let db = Database::connect_in_memory().await.expect("db");
    let repository = opensui_knowledge::KnowledgeRepository::new(db.clone());
    let drive_id = repository
        .upsert_memory_drive("USER", "user1", &temp.path().to_string_lossy(), None)
        .await
        .expect("drive row");
    let synced = repository
        .sync_memory_entries(drive_id.as_str(), &drive.load_entries().expect("load"))
        .await
        .expect("sync memory");
    assert!(synced >= 1);
    let memory_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory_entries")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(memory_count >= 1);

    let pipeline = LearningPipeline::new(repository, Some(drive.clone()), registry);
    let event_id = pipeline
        .capture_event(LearningEventInput {
            kind: LearningEventKind::UserCorrection,
            thread_id: None,
            mission_id: Some("mission1".into()),
            mission_item_id: Some("item1".into()),
            payload: serde_json::json!({"correction": "do not use canary-secret-value"}),
            evidence_refs: vec!["thr_test".into()],
        })
        .await
        .expect("capture redacted event");
    let stored_payload: String =
        sqlx::query_scalar("SELECT payload_json FROM learning_events WHERE id = ?")
            .bind(&event_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert!(!stored_payload.contains("canary-secret-value"));
    assert!(stored_payload.contains("[REDACTED_SECRET]"));

    let personal = pipeline
        .propose_candidate(LearningCandidateInput {
            learning_event_id: Some(event_id),
            candidate_kind: LearningCandidateKind::MemoryEntry,
            scope_kind: ScopeLevel::Personal,
            scope_id: "user1".into(),
            title: "Batch stream deltas".into(),
            proposed_body_md: "Batch stream deltas before SQLite commits.".into(),
            rationale: "User corrected repeated write amplification.".into(),
            confidence: 0.91,
            risk_level: RiskLevel::Low,
            target_directive_id: None,
        })
        .await
        .expect("personal candidate");
    assert_eq!(personal.status, "APPLIED");
    assert!(personal.memory_entry_id.is_some());

    let repo_candidate = pipeline
        .propose_candidate(LearningCandidateInput {
            learning_event_id: None,
            candidate_kind: LearningCandidateKind::Knowledge,
            scope_kind: ScopeLevel::Repository,
            scope_id: "example/repo".into(),
            title: "Repo lesson".into(),
            proposed_body_md: "Repository lessons require proposal review.".into(),
            rationale: "Repo scope is shared.".into(),
            confidence: 0.8,
            risk_level: RiskLevel::Low,
            target_directive_id: None,
        })
        .await
        .expect("repo candidate");
    assert_eq!(repo_candidate.status, "PENDING");
    assert_eq!(repo_candidate.policy_decision.as_str(), "PROPOSAL_PR");

    let secret_err = pipeline
        .propose_candidate(LearningCandidateInput {
            learning_event_id: None,
            candidate_kind: LearningCandidateKind::MemoryEntry,
            scope_kind: ScopeLevel::Personal,
            scope_id: "user1".into(),
            title: "bad".into(),
            proposed_body_md: "token sk-1234567890abcdefgh".into(),
            rationale: "bad".into(),
            confidence: 0.5,
            risk_level: RiskLevel::Low,
            target_directive_id: None,
        })
        .await
        .expect_err("token-shaped candidate must be rejected");
    assert!(!secret_err.to_string().contains("sk-1234567890abcdefgh"));
}

#[test]
fn memory_writes_and_dreaming_consolidation_create_secret_free_git_commits() {
    let temp = tempfile::tempdir().expect("tempdir");
    let drive = MemoryDrive::new(temp.path());
    drive.initialize().expect("init");
    let registry = RedactionRegistry::new();
    registry.register_secret("commit-canary-secret");

    let write = drive
        .add_entry_result(
            "repos/example",
            "Use bounded SQLite batches for streamed output.",
            "thr_memory_git",
            &registry,
        )
        .expect("write with commit");
    let first_sha = write.commit_sha.expect("first write commit");
    assert_eq!(first_sha.len(), 40);
    assert!(first_sha.chars().all(|c| c.is_ascii_hexdigit()));

    let duplicate = drive
        .add_entry_result(
            "repos/example",
            "Use bounded SQLite batches for streamed output.",
            "thr_memory_git",
            &registry,
        )
        .expect("duplicate write");
    assert_eq!(
        duplicate.commit_sha, None,
        "idempotent duplicate must not commit"
    );

    let log = std::process::Command::new("git")
        .arg("-C")
        .arg(temp.path())
        .args(["log", "-1", "--format=%an|%ae|%cn|%ce|%s"])
        .output()
        .expect("git log");
    assert!(log.status.success());
    let log = String::from_utf8(log.stdout).unwrap();
    assert!(log.starts_with("OpenSUI Cognition Bot|opensui-cognition@localhost|OpenSUI Cognition Bot|opensui-cognition@localhost|"));
    assert!(log.contains("memory: update cognition entries"));
    assert!(!log.contains("commit-canary-secret"));
    assert!(!log.contains("thr_memory_git"));
    assert!(!log.contains("bounded SQLite batches"));

    let rejected = drive.add_entry_result(
        "repos/example",
        "token is commit-canary-secret",
        "thr_bad",
        &registry,
    );
    assert!(rejected.is_err());
    assert!(drive.git_status_short().unwrap().trim().is_empty());

    fs::create_dir_all(temp.path().join("memory/repos")).unwrap();
    fs::write(
        temp.path().join("memory/repos/example.md"),
        "# Example\n\n- Use bounded SQLite batches for streamed output. [source: a; added: 2026-11-28]\n- Use bounded SQLite batches for streamed output. [source: b; added: 2026-11-28]\n",
    )
    .unwrap();
    let report = DreamingConsolidator::default()
        .consolidate_drive(&drive, &registry)
        .expect("dreaming consolidation");
    assert_eq!(report.removed_duplicate_count, 1);
    assert!(report.git_commit_sha.is_some());
    let message = std::process::Command::new("git")
        .arg("-C")
        .arg(temp.path())
        .args(["log", "-1", "--format=%s"])
        .output()
        .expect("git log message");
    let message = String::from_utf8(message.stdout).unwrap();
    assert!(message.contains("memory: consolidate cognition entries"));
    assert!(!message.contains("commit-canary-secret"));
}

#[tokio::test]
async fn cognition_turn_bundle_combines_sources_and_enforces_hard_budget() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("repo");
    let skill_dir = root.join(".agents/skills/sqlite-streams");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        skill(
            "sqlite-streams",
            "Batch streamed SQLite writes. Never commit per token delta. Preserve WAL discipline. Batch streamed SQLite writes with transaction boundaries. Never commit per token delta. Preserve WAL discipline under crash recovery. Batch streamed SQLite writes and checkpoint only at durable boundaries. Never commit per token delta.",
            r#"  scope:
    level: repository
    repos: ["example/repo"]
  sensitivity: PUBLIC
  retrieval:
    max_tokens: 260
"#,
        ),
    )
    .unwrap();
    let scan = SkillScanner::new().scan(&root).expect("scan");

    let db = Database::connect_in_memory().await.expect("db");
    let repository = opensui_knowledge::KnowledgeRepository::new(db.clone());
    repository
        .sync_scan_report(&scan, "example/repo", Some("example/repo"))
        .await
        .expect("sync");
    repository
        .insert_learning_event(
            "USER_CORRECTION",
            None,
            Some("mission_turn"),
            Some("item_turn"),
            r#"{"correction":"Never rerun the full repository scan when the cached index is fresh."}"#,
            r#"["crates/opensui-index/src/indexer.rs"]"#,
        )
        .await
        .expect("failure event");

    let drive_root = temp.path().join("memory-drive");
    let drive = MemoryDrive::new(drive_root);
    drive.initialize().unwrap();
    drive
        .add_entry(
            "repos/example",
            "SQLite WAL batching reduces write amplification for streamed output.",
            "thr_memory",
            &RedactionRegistry::new(),
        )
        .unwrap();

    let registry = RedactionRegistry::new();
    let injector = CognitionTurnInjector::new(repository.clone(), Some(drive), registry);
    let mut retrieval = RetrievalContext::for_repo("example/repo", ConsumerRole::Worker);
    retrieval.query = "SQLite WAL streamed output batching".to_string();
    let mut input = CognitionTurnInput::new(retrieval.clone());
    input.constraints = vec!["Do not expose secrets in prompts.".to_string()];
    input.mission_id = Some("mission_turn".to_string());
    input.mission_item_id = Some("item_turn".to_string());
    input.token_budget = Some(700);

    let bundle = injector.build(input).await.expect("build bundle");
    assert!(bundle.total_tokens <= 700);
    assert!(bundle.total_tokens <= ConsumerRole::Worker.token_budget());
    assert!(bundle.rendered_markdown.contains("Do not expose secrets"));
    assert!(bundle.directives.iter().any(|d| d.name == "sqlite-streams"));
    assert!(bundle
        .failure_learnings
        .iter()
        .any(|f| f.summary.contains("cached index")));
    assert!(bundle
        .memory_entries
        .iter()
        .any(|m| m.body.contains("write amplification")));
    assert!(bundle
        .rendered_markdown
        .contains("## 2. Scoped SKILL.md directives"));
    let usage_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM directive_usage")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(usage_count, 1);

    let mut tight_input = CognitionTurnInput::new(retrieval);
    tight_input.constraints =
        vec!["Keep all output inside the approved repository boundary.".to_string()];
    tight_input.mission_id = Some("mission_turn".to_string());
    tight_input.token_budget = Some(220);
    tight_input.record_usage = false;
    let tight = injector.build(tight_input).await.expect("tight bundle");
    assert!(
        tight.total_tokens <= 220,
        "rendered bundle exceeded hard budget: {}",
        tight.total_tokens
    );
    assert!(tight
        .rendered_markdown
        .contains("approved repository boundary"));
    assert!(tight.memory_entries.is_empty());
    assert!(tight.failure_learnings.is_empty());
    assert!(!tight.directives.is_empty());
    assert!(
        !tight.truncated_directive_ids.is_empty()
            || tight
                .directives
                .iter()
                .map(|d| d.token_count)
                .sum::<usize>()
                <= 100
    );
}
