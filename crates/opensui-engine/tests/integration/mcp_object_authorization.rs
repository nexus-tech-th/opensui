use std::sync::Arc;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_mcp::{ControlPlaneBackend, McpError};
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, ExecutionRole, RuntimeInstructionsProfile,
};
use opensui_vault::RedactionRegistry;

async fn engine() -> (Arc<OrchestratorEngine>, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    (engine, tmp)
}

async fn agent(engine: &OrchestratorEngine, name: &str, workspace: String) -> String {
    engine
        .create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "test".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: workspace,
            standing_instructions: String::new(),
            droplet_config: Default::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::WorkspaceOnly,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn worker_cannot_read_cross_agent_thread_and_orchestrator_is_scoped() {
    let (engine, tmp) = engine().await;
    let ws = tmp.path().join("repo");
    std::fs::create_dir_all(&ws).unwrap();
    let agent_a = agent(&engine, "A", ws.to_string_lossy().to_string()).await;
    let agent_b = agent(&engine, "B", ws.to_string_lossy().to_string()).await;
    let thread_a = engine
        .create_root_thread(&agent_a, "a", Some(&ws.to_string_lossy()))
        .await
        .unwrap();
    let thread_b = engine
        .create_root_thread(&agent_b, "b", Some(&ws.to_string_lossy()))
        .await
        .unwrap();

    let worker_token = engine.mcp_sessions().issue_token(
        &thread_b.id,
        &agent_b,
        RuntimeInstructionsProfile::Worker,
        AccessPolicy::WorkspaceOnly,
    );
    let worker = engine.mcp_sessions().resolve(&worker_token).unwrap();
    let denied =
        ControlPlaneBackend::thread_read(engine.as_ref(), &worker, &thread_a.id, 0, 10).await;
    assert!(matches!(denied, Err(McpError::PermissionDenied(_))));

    let orchestrator_token = engine.mcp_sessions().issue_token(
        &thread_a.id,
        &agent_a,
        RuntimeInstructionsProfile::Orchestrator,
        AccessPolicy::WorkspaceOnly,
    );
    let orchestrator = engine.mcp_sessions().resolve(&orchestrator_token).unwrap();
    assert!(
        ControlPlaneBackend::thread_read(engine.as_ref(), &orchestrator, &thread_a.id, 0, 10)
            .await
            .is_ok()
    );
    let denied =
        ControlPlaneBackend::thread_read(engine.as_ref(), &orchestrator, &thread_b.id, 0, 10).await;
    assert!(matches!(denied, Err(McpError::PermissionDenied(_))));
}
