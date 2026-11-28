use std::sync::Arc;

use opensui_protocol::SandboxTier;
use opensui_sandbox::{ArtifactStore, SandboxBackend, SandboxSpec, Tier0LocalBackend};
use opensui_vault::RedactionRegistry;
use opensui_verify::{
    AssertionExecutionInput, CommandSuiteRequest, ReviewFinding, ReviewFindingStatus, ReviewGate,
    ReviewLineage, ReviewSeverity, VerificationAssertionStatus, VerificationIndependenceLevel,
    VerificationRunner,
};
use opensui_worktree::SharedToolchainCachePool;

#[tokio::test]
async fn control_plane_verification_end_to_end_with_real_process_sqlite_and_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    let redaction = RedactionRegistry::new();
    let backend = Arc::new(Tier0LocalBackend::new(
        SharedToolchainCachePool::new(tmp.path().join("caches")),
        redaction.clone(),
    ));
    let lease = backend
        .prepare({
            let mut spec = SandboxSpec::new(
                "verify-public-integration",
                &workspace,
                SandboxTier::Tier0LocalTrusted,
            );
            spec.network_policy = opensui_sandbox::NetworkPolicy::unrestricted();
            spec
        })
        .await
        .unwrap();
    let db = opensui_db::Database::connect_in_memory().await.unwrap();
    let artifact_store = ArtifactStore::new(tmp.path().join("artifacts"), redaction);
    let dyn_backend: Arc<dyn SandboxBackend> = backend;
    let runner = VerificationRunner::new(dyn_backend, artifact_store, db.pool().clone());

    let mut request = CommandSuiteRequest::new(lease, vec!["printf 'integration-ok'".to_string()]);
    request.environment_fingerprint = Some(format!("blake3:{}", "f".repeat(64)));
    request.mission_id = Some("mis_integration".to_string());
    request.mission_item_id = Some("mi_integration".to_string());
    request.attempt_id = Some("att_integration".to_string());
    request.assertions.push(AssertionExecutionInput::new(
        "command-suite",
        "run canonical command suite",
        "canonical command exits successfully",
        VerificationAssertionStatus::Passed,
    ));

    let evidence = runner.run_command_suite(request).await.unwrap();
    assert!(evidence.passed());
    assert!(evidence.can_mark_verified());
    assert_eq!(
        evidence.independence_level(),
        VerificationIndependenceLevel::ControlPlaneVerified
    );
    let artifact = evidence.commands()[0]
        .log_artifact
        .as_ref()
        .expect("command log artifact");
    assert!(artifact.storage_path.exists());
    assert!(evidence.artifact_manifest_hash().starts_with("blake3:"));

    let run_row: (String, String, String) = sqlx::query_as(
        "SELECT status, mission_item_id, artifact_manifest_hash FROM verification_runs WHERE id = ?",
    )
    .bind(evidence.verification_run_id())
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(run_row.0, "PASSED");
    assert_eq!(run_row.1, "mi_integration");
    assert_eq!(run_row.2, evidence.artifact_manifest_hash());

    let assertion_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM verification_assertions WHERE verification_run_id = ?",
    )
    .bind(evidence.verification_run_id())
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(assertion_count, 1);
}

#[tokio::test]
async fn review_gate_findings_persist_with_indexed_mission_text_lineage() {
    let db = opensui_db::Database::connect_in_memory().await.unwrap();
    let finding = ReviewFinding {
        id: "rf_integration".to_string(),
        severity: ReviewSeverity::High,
        kind: "SECURITY".to_string(),
        file_path: Some("src/lib.rs".to_string()),
        line_start: Some(1),
        line_end: Some(3),
        title: "integration finding".to_string(),
        body: "body".to_string(),
        fingerprint: "fp-integration".to_string(),
        confidence: 0.9,
        status: ReviewFindingStatus::Open,
        reviewer_provider: Some("claude".to_string()),
        reviewer_model: Some("opus".to_string()),
        implementer_provider: Some("codex".to_string()),
    };
    ReviewGate::persist_findings(
        db.pool(),
        &[finding],
        ReviewLineage {
            mission_id: Some("mis_review".to_string()),
            mission_item_id: Some("mi_review".to_string()),
            attempt_id: Some("att_review".to_string()),
            ..ReviewLineage::default()
        },
    )
    .await
    .unwrap();

    let row: (String, String, String) = sqlx::query_as(
        "SELECT severity, status, mission_item_id FROM review_findings WHERE id = 'rf_integration'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "HIGH".to_string(),
            "OPEN".to_string(),
            "mi_review".to_string()
        )
    );
}
