use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::prompts::{
    McpCallerProfile, PromptCompileInput, PromptCompiler, MAX_PROMPT_SECTION_BYTES,
};
use opensui_engine::OrchestratorEngine;
use opensui_mcp::auth::tools_for_profile;
use opensui_mcp::{ControlPlaneBackend, McpError, SessionClaims};
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, ExecutionRole, InteractionMode,
    PromptProfile, RuntimeInstructionsProfile, SuiDropletConfig,
};
use opensui_vault::RedactionRegistry;
use serde_json::json;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(path.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
}

#[tokio::test]
async fn mcp_wiki_tools_enforce_workspace_plan_mode_and_routine_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let other_repo = tmp.path().join("other");
    init_repo(&repo);
    init_repo(&other_repo);

    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let redaction = RedactionRegistry::new();
    let secret = "engine_wiki_secret_tok_55555";
    redaction.register_secret(secret);
    let engine =
        OrchestratorEngine::new(db, providers, tmp.path().join("worktrees"), redaction, None);

    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Wiki Agent".into(),
            role_title: "Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo.to_string_lossy().to_string(),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-mock-model".into(),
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
        .unwrap();

    let thread = engine
        .create_root_thread(&agent.id, "Wiki Test", Some(&repo.to_string_lossy()))
        .await
        .unwrap();

    let orch = SessionClaims {
        thread_id: thread.id.clone(),
        agent_id: agent.id.clone(),
        profile: RuntimeInstructionsProfile::Orchestrator,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        interaction_mode: InteractionMode::Default,
        pinned_tools: tools_for_profile(RuntimeInstructionsProfile::Orchestrator),
    };
    let plan = SessionClaims {
        interaction_mode: InteractionMode::Plan,
        ..orch.clone()
    };
    let routine = SessionClaims {
        profile: RuntimeInstructionsProfile::Routine,
        pinned_tools: tools_for_profile(RuntimeInstructionsProfile::Routine),
        ..orch.clone()
    };

    // Denied in Plan mode and Routine profile even when invoked directly on backend.
    let plan_err = ControlPlaneBackend::wiki_upsert(
        engine.as_ref(),
        &plan,
        json!({
            "page_key": "blocked-plan",
            "title": "Blocked",
            "category": "concepts",
            "purpose": "Blocked",
            "body_md": "nope"
        }),
    )
    .await;
    assert!(matches!(plan_err, Err(McpError::PermissionDenied(_))));

    let routine_err = ControlPlaneBackend::wiki_upsert(
        engine.as_ref(),
        &routine,
        json!({
            "page_key": "blocked-routine",
            "title": "Blocked",
            "category": "concepts",
            "purpose": "Blocked",
            "body_md": "nope"
        }),
    )
    .await;
    assert!(matches!(routine_err, Err(McpError::PermissionDenied(_))));

    // Upsert succeeds in Default mode and redacts registered secrets.
    let upserted = ControlPlaneBackend::wiki_upsert(
        engine.as_ref(),
        &orch,
        json!({
            "page_key": "auth-notes",
            "title": "Auth Notes",
            "category": "concepts",
            "purpose": "Tracks authentication",
            "body_md": format!("Authentication invariant: secret {secret} must be redacted. Links [[missing-ref]]."),
            "tags": ["auth"],
            "sources": ["src/lib.rs:1-1"]
        }),
    )
    .await
    .unwrap();
    assert!(!upserted.to_string().contains(secret));
    let page_id = upserted["id"].as_str().unwrap().to_string();

    // Cross-workspace upsert & read denied.
    let other_page = engine
        .upsert_llm_wiki_page(
            &other_repo.to_string_lossy(),
            &json!({
                "page_key": "secret-other",
                "title": "Other",
                "category": "concepts",
                "purpose": "Other workspace",
                "body_md": "private"
            }),
            None,
        )
        .await
        .unwrap();
    let other_page_id = other_page["id"].as_str().unwrap().to_string();

    let denied_read =
        ControlPlaneBackend::wiki_read(engine.as_ref(), &orch, json!({ "page_id": other_page_id }))
            .await;
    let missing_read = ControlPlaneBackend::wiki_read(
        engine.as_ref(),
        &orch,
        json!({ "page_id": "wiki_nonexistent_id" }),
    )
    .await;
    assert!(
        matches!(denied_read, Err(McpError::InvalidParams(ref msg)) if msg.contains("not found")),
        "cross-workspace page_id must return uniform NotFound: {denied_read:?}"
    );
    assert!(
        matches!(missing_read, Err(McpError::InvalidParams(ref msg)) if msg.contains("not found")),
        "missing page_id must return NotFound: {missing_read:?}"
    );

    let denied_search = ControlPlaneBackend::wiki_search(
        engine.as_ref(),
        &orch,
        json!({ "repo_path": other_repo.to_string_lossy(), "query": "private" }),
    )
    .await;
    assert!(matches!(denied_search, Err(McpError::PermissionDenied(_))));

    // Allowed reads, search, and lint in caller workspace.
    let read_index =
        ControlPlaneBackend::wiki_read(engine.as_ref(), &routine, json!({ "special": "index" }))
            .await
            .unwrap();
    assert!(read_index["markdown"]
        .as_str()
        .unwrap()
        .contains("[[auth-notes]]"));

    let read_by_id =
        ControlPlaneBackend::wiki_read(engine.as_ref(), &routine, json!({ "page_id": page_id }))
            .await
            .unwrap();
    assert_eq!(read_by_id["page_key"], "auth-notes");

    let search = ControlPlaneBackend::wiki_search(
        engine.as_ref(),
        &routine,
        json!({ "query": "authentication" }),
    )
    .await
    .unwrap();
    assert_eq!(search["results"].as_array().unwrap().len(), 1);

    let lint = ControlPlaneBackend::wiki_lint(engine.as_ref(), &routine, json!({}))
        .await
        .unwrap();
    assert!(lint["issues"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["kind"] == "broken_wikilink"));

    // Prompt compiler capability contract stays under MAX_PROMPT_SECTION_BYTES and respects Routine profile.
    let compiler = PromptCompiler::new(RedactionRegistry::new());
    let routine_pkg = compiler
        .compile(PromptCompileInput {
            profile: PromptProfile::ScheduledWebhookRoutine,
            caller: McpCallerProfile::new(tools_for_profile(RuntimeInstructionsProfile::Routine)),
            ..Default::default()
        })
        .unwrap();
    let cap = routine_pkg
        .sections
        .iter()
        .find(|s| s.key == "capability-contract")
        .unwrap();
    assert!(cap.content.len() < MAX_PROMPT_SECTION_BYTES);
    assert!(!cap.content.contains("wiki_upsert"));
    assert!(cap.content.contains("wiki_read"));

    let orch_pkg = compiler
        .compile(PromptCompileInput {
            profile: PromptProfile::PersistentTeammateOrchestrator,
            caller: McpCallerProfile::new(tools_for_profile(
                RuntimeInstructionsProfile::Orchestrator,
            )),
            ..Default::default()
        })
        .unwrap();
    let orch_cap = orch_pkg
        .sections
        .iter()
        .find(|s| s.key == "capability-contract")
        .unwrap();
    assert!(orch_cap.content.len() < MAX_PROMPT_SECTION_BYTES);
    assert!(orch_cap.content.contains("wiki_upsert"));
}
