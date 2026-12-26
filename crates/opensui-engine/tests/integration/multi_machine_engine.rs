use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::orchestrator::EngineMcpBackend;
use opensui_engine::OrchestratorEngine;
use opensui_mcp::auth::tools_for_profile;
use opensui_mcp::{ControlPlaneBackend, McpError, SessionClaims};
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, DelegateTaskRequest, DelegationMode,
    DelegationRole, ExecutionRole, InteractionMode, IsolationMode, RuntimeInstructionsProfile,
    SuiDropletConfig,
};
use opensui_vault::RedactionRegistry;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(path.join("src/main.rs"), "fn main() {}\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        assert!(Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
}

#[tokio::test]
async fn mcp_environment_links_and_non_chaining_enforcement() {
    // 1. Profile least-privilege check: orchestrator only
    let orch_tools = tools_for_profile(RuntimeInstructionsProfile::Orchestrator);
    let worker_tools = tools_for_profile(RuntimeInstructionsProfile::Worker);
    let routine_tools = tools_for_profile(RuntimeInstructionsProfile::Routine);
    assert!(orch_tools.iter().any(|t| t == "environment_links"));
    assert!(!worker_tools.iter().any(|t| t == "environment_links"));
    assert!(!routine_tools.iter().any(|t| t == "environment_links"));

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let backend = EngineMcpBackend(Arc::clone(&engine));

    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Multi-Machine Lead".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_path.clone(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            target_environment_id: None,
            primary_model: "mock-mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::WorkspaceOnly,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8_000,
            auto_compact_threshold_pct: 75,
        })
        .await
        .unwrap();

    let local_thread = engine
        .create_root_thread(&agent.id, "Local Root", Some(&repo_path))
        .await
        .unwrap();

    // 2. Local orchestrator can call environment_links
    let orch_claims = SessionClaims {
        agent_id: agent.id.clone(),
        thread_id: local_thread.id.clone(),
        profile: RuntimeInstructionsProfile::Orchestrator,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        interaction_mode: InteractionMode::Default,
        pinned_tools: orch_tools.clone(),
    };
    let info = backend.environment_links(&orch_claims).await.unwrap();
    assert_eq!(
        info["self_environment"]["environment_id"].as_str(),
        Some(engine.environment_id())
    );
    assert!(info["linked_environments"].is_array());

    // 3. Worker profile denied
    let worker_claims = SessionClaims {
        profile: RuntimeInstructionsProfile::Worker,
        ..orch_claims.clone()
    };
    assert!(matches!(
        backend.environment_links(&worker_claims).await,
        Err(McpError::PermissionDenied(_))
    ));

    // 4. Spawn a local task and stamp remote origin provenance to simulate an inbound task
    let child_thread = engine
        .db()
        .create_thread(
            &agent.id,
            Some(&local_thread.id),
            opensui_protocol::RelationshipToParent::Subagent,
            "Inbound Task",
            RuntimeInstructionsProfile::Orchestrator,
            AccessPolicy::WorkspaceOnly,
            "mock",
            "mock-mock-model",
            "high",
            Some(&repo_path),
            None,
            None,
        )
        .await
        .unwrap();
    let mut tx = engine
        .db()
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .unwrap();
    let task = engine
        .db()
        .create_delegated_task_in_transaction(
            &mut tx,
            Some("origin-req-1"),
            &local_thread.id,
            &child_thread.id,
            DelegationRole::General,
            "Inbound",
            "Prompt",
            IsolationMode::Shared,
            &[],
            None,
            0,
            None,
            "mock",
            "mock-mock-model",
        )
        .await
        .unwrap();
    engine
        .db()
        .set_delegated_task_origin_in_transaction(
            &mut tx,
            &task.id,
            "env-remote-origin-a",
            "link:env-remote-origin-a:local",
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let remote_origin_claims = SessionClaims {
        thread_id: child_thread.id.clone(),
        ..orch_claims.clone()
    };

    // Remote-originated orchestrator cannot enumerate linked environments
    assert!(matches!(
        backend.environment_links(&remote_origin_claims).await,
        Err(McpError::PermissionDenied(_))
    ));

    // Remote-originated orchestrator cannot chain delegate_task to another environment
    let chain_res = backend
        .delegate_task(
            &remote_origin_claims,
            DelegateTaskRequest {
                client_request_id: Some("chain-attempt-1".into()),
                title: "Chain C".into(),
                task: "Should fail".into(),
                role: DelegationRole::General,
                target: None,
                isolation: IsolationMode::Shared,
                base_ref: None,
                target_paths: vec![],
                verify_command: None,
                max_retries: 0,
                requested_access_policy: None,
                output_schema: None,
                mode: DelegationMode::Async,
                target_environment_id: Some("link_nonexistent_c".into()),
                remote_repo_path: Some(repo_path),
            },
        )
        .await;
    assert!(
        matches!(chain_res, Err(McpError::PermissionDenied(ref msg)) if msg.contains("chained")),
        "expected PermissionDenied chaining error, got {chain_res:?}"
    );

    // 5. P0 #2: Remote RSI goal creation with target_environment_id fails closed honestly
    std::fs::write(repo.join("eval.sh"), "#!/bin/sh\necho OPENSUI_METRIC=1\n").unwrap();
    let rsi_err = engine
        .create_rsi_goal(opensui_engine::rsi_runtime::CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Remote RSI Rejected".into()),
            objective_md: "Should fail closed".into(),
            metric_name: "score".into(),
            metric_direction: opensui_missions::MetricDirection::Maximize,
            target_score: Some(10.0),
            evaluator_command: "sh eval.sh".into(),
            evaluator_paths: vec!["eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 3,
            parallel_candidates: 1,
            plateau_patience: 2,
            max_budget_usd: 5.0,
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            target_environment_id: Some("link_remote_mac".into()),
            auto_start: false,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            rsi_err,
            opensui_engine::EngineError::InvalidState(ref msg)
                if msg.contains("target_environment_id")
        ),
        "expected InvalidState for remote RSI goal, got {rsi_err:?}"
    );

    // 6. P1 #3: Deep ancestor chain (>64 hops) fails closed in find_origin_fence_for_thread
    let mut parent_id = local_thread.id.clone();
    for i in 0..66 {
        let next = engine
            .db()
            .create_thread(
                &agent.id,
                Some(&parent_id),
                opensui_protocol::RelationshipToParent::Subagent,
                &format!("Hop {i}"),
                RuntimeInstructionsProfile::Orchestrator,
                AccessPolicy::WorkspaceOnly,
                "mock",
                "mock-mock-model",
                "high",
                Some(&repo.to_string_lossy()),
                None,
                None,
            )
            .await
            .unwrap();
        parent_id = next.id;
    }
    let fence = engine
        .db()
        .find_origin_fence_for_thread(&parent_id)
        .await
        .unwrap();
    assert!(
        fence.is_some(),
        "expected >64-hop chain to fail closed with synthetic fence"
    );
    assert!(engine
        .assert_not_remote_originated(&parent_id)
        .await
        .is_err());
}
