use opensui_db::Database;
use opensui_knowledge::{
    ConsumerRole, DirectiveRetriever, LearningCandidateInput, LearningCandidateKind,
    LearningEventInput, LearningEventKind, LearningPipeline, MemoryDrive, RetrievalContext,
    RiskLevel, ScopeLevel, SkillScanner,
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
