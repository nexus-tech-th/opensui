use std::sync::Arc;

use opensui_protocol::SandboxTier;
use opensui_sandbox::{
    ArtifactKind, ArtifactLinks, ArtifactStore, ExecSpec, RepoTrustState, SandboxBackend,
    SandboxSpec, SandboxUnavailable, Tier0LocalBackend, TierAvailability, TrustedRepositoryPolicy,
};
use opensui_vault::RedactionRegistry;
use opensui_worktree::SharedToolchainCachePool;

#[tokio::test]
async fn public_tier0_backend_artifact_store_and_sqlite_work_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();

    let redaction = RedactionRegistry::new();
    let backend = Tier0LocalBackend::new(
        SharedToolchainCachePool::new(tmp.path().join("caches")),
        redaction.clone(),
    );
    let backend = Arc::new(backend);
    let lease = backend
        .prepare({
            let mut spec = SandboxSpec::new(
                "public-api-integration",
                &workspace,
                SandboxTier::Tier0LocalTrusted,
            );
            spec.network_policy = opensui_sandbox::NetworkPolicy::unrestricted();
            spec
        })
        .await
        .unwrap();

    backend
        .write_file(&lease, std::path::Path::new("input.txt"), b"workspace-data")
        .await
        .unwrap();
    let read_command = if cfg!(windows) {
        "type input.txt"
    } else {
        "cat input.txt"
    };
    let result = backend
        .exec(&lease, ExecSpec::new(read_command))
        .await
        .unwrap();
    assert!(result.success);
    assert_eq!(result.stdout, "workspace-data");

    let db = opensui_db::Database::connect_in_memory().await.unwrap();
    let artifacts = ArtifactStore::new(tmp.path().join("artifacts"), redaction);
    let artifact = artifacts
        .put_text_and_persist(
            db.pool(),
            ArtifactKind::Log,
            &result.combined_output(),
            Some("text/plain"),
            serde_json::json!({"integration": true}),
            ArtifactLinks::default(),
        )
        .await
        .unwrap();
    assert!(artifact.storage_path.exists());
    let stored_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM artifacts")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(stored_count, 1);
}

#[test]
fn public_trust_policy_fails_closed_when_required_isolation_is_missing() {
    let err = TrustedRepositoryPolicy::resolve_execution_tier(
        RepoTrustState::UnverifiedPublic,
        SandboxTier::Tier0LocalTrusted,
        TierAvailability::local_only(),
    )
    .unwrap_err();

    match err {
        SandboxUnavailable::RequireApprovalOrBlock { required_tier, .. } => {
            assert_eq!(required_tier, SandboxTier::Tier2RootlessContainer)
        }
    }
}
