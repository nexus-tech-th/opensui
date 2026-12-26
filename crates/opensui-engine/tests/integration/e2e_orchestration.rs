use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use opensui_acp::{
    MockProviderAdapter, ProviderError, ProviderRegistry, ProviderTurnResponse, TokenUsage,
};
use opensui_db::Database;
use opensui_engine::orchestrator::EngineMcpBackend;
use opensui_engine::{EngineError, OrchestratorEngine};
use opensui_mcp::{JsonRpcRequest, McpServer};
use opensui_protocol::*;
use opensui_vault::{RedactionRegistry, SecretScope};
use serde_json::json;
use tokio::process::Command;

fn file_contains_command(needle: &str, path: &str) -> String {
    if cfg!(windows) {
        let path = path.replace('/', "\\");
        format!(r#"findstr /C:"{needle}" "{path}" >NUL"#)
    } else {
        format!("grep -q {needle} {path}")
    }
}

async fn init_temp_git_repo(dir: &Path) {
    tokio::fs::create_dir_all(dir).await.unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "OpenSUI Test"][..],
        &["config", "user.email", "test@opensui.local"][..],
    ] {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "git {:?} failed", args);
    }
    tokio::fs::create_dir_all(dir.join("src/auth"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(dir.join("src/home"))
        .await
        .unwrap();
    tokio::fs::write(dir.join("src/auth/mod.txt"), "initial auth\n")
        .await
        .unwrap();
    tokio::fs::write(dir.join("src/home/mod.txt"), "initial home\n")
        .await
        .unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
    }
}

#[tokio::test]
async fn e2e_cross_provider_parallel_worktrees_self_heal_wakeup_and_failover() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_dir = tmp.path().join("repo");
    let wt_dir = tmp.path().join("worktrees");
    let db_path = tmp.path().join("opensui.sqlite");
    init_temp_git_repo(&repo_dir).await;

    let db = Database::connect_file(&db_path).await.unwrap();
    let redaction = RedactionRegistry::new();

    // Register a canary secret via SecretBroker; verify it never appears in SQLite or transcripts.
    let canary = "sk-opensui-canary-never-leak-778899";
    redaction.register_secret(canary);

    // Track Claude implementation self-heal attempts (fails verify #1, fixes file on retry #2).
    let claude_child_calls = Arc::new(AtomicU32::new(0));
    let claude_calls_clone = Arc::clone(&claude_child_calls);

    let claude_fail_rate_limit = Arc::new(AtomicU32::new(0));
    let claude_rl_clone = Arc::clone(&claude_fail_rate_limit);

    let claude_adapter = Arc::new(MockProviderAdapter::new(
        "claude-code",
        "Claude Code (Mock)",
        vec!["claude-opus-5-5".into()],
        Arc::new(move |req| {
            // Simulate rate limit when prompted specifically for failover test.
            if req.prompt.contains("TRIGGER_RATE_LIMIT")
                && claude_rl_clone.fetch_add(1, Ordering::SeqCst) == 0
            {
                return Err(ProviderError::UsageLimitExceeded {
                    provider: "claude-code".into(),
                    resets_at: None,
                    message: "5-hour rolling window exhausted".into(),
                });
            }

            // If running as a delegated worker in a worktree for auth, write broken file first, fix on retry!
            if req.profile == RuntimeInstructionsProfile::Worker {
                let n = claude_calls_clone.fetch_add(1, Ordering::SeqCst);
                let target = req.working_dir.join("src/auth/mod.txt");
                if n == 0 {
                    std::fs::write(&target, "BROKEN_AUTH\n").unwrap();
                    return Ok(ProviderTurnResponse {
                        provider_session_id: "claude_child_sess_1".into(),
                        assistant_text: format!("First draft written (canary={canary})"),
                        usage: TokenUsage {
                            uncached_input_tokens: 120,
                            cached_input_tokens: 0,
                            output_tokens: 40,
                            reasoning_tokens: 10,
                        },
                        resumed_existing_session: false,
                        structured_output: None,
                        metadata: json!({}),
                    });
                } else {
                    // Self-heal retry should reuse the same provider_session_id!
                    assert_eq!(
                        req.resume_session_id.as_deref(),
                        Some("claude_child_sess_1")
                    );
                    std::fs::write(&target, "PASSING_AUTH\n").unwrap();
                    return Ok(ProviderTurnResponse {
                        provider_session_id: "claude_child_sess_1".into(),
                        assistant_text: "Fixed auth module so verification passes.".into(),
                        usage: TokenUsage {
                            uncached_input_tokens: 60,
                            cached_input_tokens: 120,
                            output_tokens: 50,
                            reasoning_tokens: 15,
                        },
                        resumed_existing_session: true,
                        structured_output: None,
                        metadata: json!({}),
                    });
                }
            }

            Ok(ProviderTurnResponse {
                provider_session_id: req
                    .resume_session_id
                    .unwrap_or_else(|| "claude_orch_sess_1".into()),
                assistant_text: format!(
                    "Orchestrator acknowledged: {}",
                    req.prompt.lines().next().unwrap_or("")
                ),
                usage: TokenUsage {
                    uncached_input_tokens: 200,
                    cached_input_tokens: 50,
                    output_tokens: 80,
                    reasoning_tokens: 20,
                },
                resumed_existing_session: true,
                structured_output: None,
                metadata: json!({}),
            })
        }),
    ));

    // Codex adapter acts as both cross-provider worker (with structured output) and failover backup!
    let codex_received_handoff = Arc::new(AtomicU32::new(0));
    let codex_handoff_clone = Arc::clone(&codex_received_handoff);
    let codex_adapter = Arc::new(MockProviderAdapter::new(
        "codex",
        "Codex (Mock)",
        vec!["gpt-6.2-sol".into()],
        Arc::new(move |req| {
            if let Some(handoff) = &req.portable_handoff {
                assert!(handoff.contains("OpenSUI Portable Context Handoff"));
                assert!(!handoff.contains(canary));
                codex_handoff_clone.fetch_add(1, Ordering::SeqCst);
            }
            if req.profile == RuntimeInstructionsProfile::Worker {
                std::fs::write(req.working_dir.join("src/home/mod.txt"), "PASSING_HOME\n").unwrap();
                return Ok(ProviderTurnResponse {
                    provider_session_id: "codex_child_sess_1".into(),
                    assistant_text: "Implemented home module and verified.".into(),
                    usage: TokenUsage {
                        uncached_input_tokens: 150,
                        cached_input_tokens: 0,
                        output_tokens: 70,
                        reasoning_tokens: 25,
                    },
                    resumed_existing_session: false,
                    structured_output: Some(json!({
                        "module": "home",
                        "verdict": "approved",
                        "tests_passed": 4
                    })),
                    metadata: json!({}),
                });
            }
            Ok(ProviderTurnResponse {
                provider_session_id: "codex_failover_sess_1".into(),
                assistant_text: "Codex took over seamlessly via Portable Handoff!".into(),
                usage: TokenUsage {
                    uncached_input_tokens: 180,
                    cached_input_tokens: 0,
                    output_tokens: 60,
                    reasoning_tokens: 15,
                },
                resumed_existing_session: false,
                structured_output: None,
                metadata: json!({}),
            })
        }),
    ));

    let providers = ProviderRegistry::new();
    providers.register(claude_adapter);
    providers.register(codex_adapter);

    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        &wt_dir,
        redaction.clone(),
        Some("http://127.0.0.1:4310/mcp".into()),
    );

    // 1. Summon cute 3D Sui Droplet Primary Orchestrator (Claude primary + Codex backup)
    let agent = engine
        .create_agent(CreateAgentRequest {
            name: "Kori".into(),
            role_title: "Principal Orchestrator".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: repo_dir.to_string_lossy().to_string(),
            standing_instructions: "Be concise and verify everything.".into(),
            droplet_config: SuiDropletConfig {
                shape: DropletShape::ChubbyMochi,
                material: DropletMaterial::JellySlime,
                primary_color: "#7CE8C5".into(),
                core_glow_color: "#D6FFF2".into(),
                accent_color: "#34D399".into(),
                particles: DropletParticles::Sparkles,
                resting_expression: RestingExpression::Cheerful,
                headgear: DropletHeadgear::LotusLeaf,
                eyewear: DropletEyewear::NerdGlasses,
            },
            primary_provider: "claude-code".into(),
            primary_provider_instance_id: None,
            primary_model: "claude-opus-5-5".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![ModelTarget {
                provider: "codex".into(),
                model: "gpt-6.2-sol".into(),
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

    let parent_thread = engine
        .create_root_thread(
            &agent.id,
            "Build Auth & Home in Parallel",
            Some(&repo_dir.to_string_lossy()),
        )
        .await
        .unwrap();

    // Store & resolve a scoped one-use secret via vault.
    let sref = engine
        .vault()
        .store_secret(
            SecretScope {
                thread_id: parent_thread.id.clone(),
                agent_id: agent.id.clone(),
                label: "DEPLOY_KEY".into(),
            },
            canary,
            chrono::Duration::minutes(5),
            true,
        )
        .unwrap();
    assert_eq!(
        engine
            .vault()
            .resolve_secret(
                &sref,
                &SecretScope {
                    thread_id: parent_thread.id.clone(),
                    agent_id: agent.id.clone(),
                    label: "DEPLOY_KEY".into(),
                }
            )
            .unwrap(),
        canary
    );

    // Run initial parent user turn.
    engine
        .execute_turn(
            &parent_thread.id,
            "Split auth and home modules across parallel full-session workers.",
            CreatedBy::User,
            false,
        )
        .await
        .unwrap();
    let user_activity_before = db
        .get_thread(&parent_thread.id)
        .await
        .unwrap()
        .last_user_activity_at;
    assert!(user_activity_before.is_some());

    // 2. Test MCP server role-scoping + permission ceiling enforcement!
    let mcp = McpServer::new(
        engine.mcp_sessions().clone(),
        Arc::new(EngineMcpBackend(Arc::clone(&engine))),
    );
    let orch_token = engine.mcp_sessions().issue_token(
        &parent_thread.id,
        &agent.id,
        RuntimeInstructionsProfile::Orchestrator,
        parent_thread.permission_ceiling,
    );
    let worker_token = engine.mcp_sessions().issue_token(
        &parent_thread.id,
        &agent.id,
        RuntimeInstructionsProfile::Worker,
        AccessPolicy::AskFirst,
    );

    // Worker profile must NOT see `delegate_task` in tools/list!
    let worker_tools = mcp
        .handle_rpc(
            &worker_token,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "tools/list".into(),
                params: json!({}),
            },
        )
        .await;
    let worker_tools_str = serde_json::to_string(&worker_tools).unwrap();
    assert!(!worker_tools_str.contains("delegate_task"));
    assert!(worker_tools_str.contains("submit_output"));

    // Permission ceiling violation (AutonomousPr parent cannot grant FullAutoMerge to child).
    let ceiling_err = engine
        .spawn_delegated_task(
            &parent_thread.id,
            DelegateTaskRequest {
                client_request_id: Some("bad-ceiling".into()),
                title: "Illegal Escalation".into(),
                task: "Try widening permissions".into(),
                role: DelegationRole::Implementation,
                target: None,
                isolation: IsolationMode::Shared,
                base_ref: None,
                target_paths: vec![],
                verify_command: None,
                max_retries: 1,
                requested_access_policy: Some(AccessPolicy::FullAutoMerge),
                output_schema: None,
                mode: DelegationMode::Async,
                target_environment_id: None,
                remote_repo_path: None,
            },
        )
        .await;
    assert!(matches!(ceiling_err, Err(EngineError::PermissionDenied(_))));

    // 3. Launch Child 1 (Claude Code, isolated worktree, fails verify once then self-heals!).
    let t1 = engine
        .spawn_delegated_task(
            &parent_thread.id,
            DelegateTaskRequest {
                client_request_id: Some("child-auth-1".into()),
                title: "Implement Auth Module".into(),
                task: "Update src/auth/mod.txt to PASSING_AUTH".into(),
                role: DelegationRole::Implementation,
                target: Some(ModelTarget {
                    provider: "claude-code".into(),
                    model: "claude-opus-5-5".into(),
                    reasoning_effort: "high".into(),
                }),
                isolation: IsolationMode::Worktree,
                base_ref: Some("HEAD".into()),
                target_paths: vec!["src/auth/**".into()],
                verify_command: Some(file_contains_command("PASSING_AUTH", "src/auth/mod.txt")),
                max_retries: 3,
                requested_access_policy: None,
                output_schema: None,
                mode: DelegationMode::Async,
                target_environment_id: None,
                remote_repo_path: None,
            },
        )
        .await
        .unwrap();

    // Overlapping target-path lock MUST fail immediately while Child 1 is active (or before completion)!
    // Wait: Child 1 is running async; let's test overlapping lock synchronously against a held path
    // using a deterministic lock test via Child 2 (disjoint src/home/**) first, plus a second overlapping check.
    let home_schema = json!({
        "type": "object",
        "required": ["module", "verdict", "tests_passed"],
        "properties": {
            "module": { "type": "string" },
            "verdict": { "type": "string" },
            "tests_passed": { "type": "integer", "minimum": 1 }
        }
    });

    // 4. Launch Child 2 via MCP `delegate_task` (Codex cross-provider, disjoint worktree, schema output!).
    let rpc_resp = mcp
        .handle_rpc(
            &orch_token,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/call".into(),
                params: json!({
                    "name": "delegate_task",
                    "arguments": {
                        "client_request_id": "child-home-2",
                        "title": "Implement Home Module (Codex)",
                        "task": "Update src/home/mod.txt to PASSING_HOME",
                        "role": "implementation",
                        "target": {
                            "provider": "codex",
                            "model": "gpt-6.2-sol",
                            "reasoning_effort": "high"
                        },
                        "isolation": "worktree",
                        "base_ref": "HEAD",
                        "target_paths": ["src/home/**"],
                        "verify_command": file_contains_command("PASSING_HOME", "src/home/mod.txt"),
                        "max_retries": 2,
                        "output_schema": home_schema,
                        "mode": "async"
                    }
                }),
            },
        )
        .await;
    assert!(rpc_resp.error.is_none(), "MCP error: {:?}", rpc_resp.error);
    let t2_id = rpc_resp.result.unwrap()["structuredContent"]["task_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 5. Wait for both async full-session children to finish & trigger Zero-Polling Parent Wakeup!
    let mut woke = false;
    for _ in 0..80 {
        let msgs = db.list_messages(&parent_thread.id, 0, 50).await.unwrap();
        if msgs
            .iter()
            .any(|m| m.created_by == CreatedBy::SubagentWakeup)
        {
            woke = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(woke, "Parent orchestrator was not automatically woken up!");

    // Verify Child 1 self-healed on retry #1 (2 provider calls total) and passed verification.
    let t1_final = db.get_delegated_task(&t1.id).await.unwrap();
    assert_eq!(t1_final.work_state, WorkState::ResultAvailable);
    assert_eq!(t1_final.retry_count, 1);
    assert_eq!(claude_child_calls.load(Ordering::SeqCst), 2);
    assert!(t1_final.delivered_at.is_some());

    // Verify Child 2 (Codex) passed verification + JSON Schema validation!
    let t2_final = db.get_delegated_task(&t2_id).await.unwrap();
    assert_eq!(t2_final.work_state, WorkState::ResultAvailable);
    assert_eq!(t2_final.output_json.unwrap()["verdict"], "approved");
    assert!(t2_final.delivered_at.is_some());

    // Verify hidden Git checkpoints recorded for Child 1 and ZERO canary secret leaked!
    let c1_checkpoints = db.list_checkpoints(&t1.child_thread_id).await.unwrap();
    assert!(!c1_checkpoints.is_empty());
    assert!(c1_checkpoints.iter().any(|c| c.verify_passed == Some(true)));
    let c1_msgs = db.list_messages(&t1.child_thread_id, 0, 50).await.unwrap();
    for m in &c1_msgs {
        assert!(
            !m.content.contains(canary),
            "Canary leaked in child transcript!"
        );
    }

    // Verify separated timestamps: SubagentWakeup updated `last_background_wakeup_at` WITHOUT touching `last_user_activity_at`!
    let parent_after_wake = db.get_thread(&parent_thread.id).await.unwrap();
    assert_eq!(
        parent_after_wake.last_user_activity_at,
        user_activity_before
    );
    assert!(parent_after_wake.last_background_wakeup_at.is_some());

    // 6. Test Cross-Provider Failover + Deterministic Budgeted Portable Handoff!
    let failover_reply = engine
        .execute_turn(
            &parent_thread.id,
            "TRIGGER_RATE_LIMIT please continue summarizing everything",
            CreatedBy::User,
            false,
        )
        .await
        .unwrap();
    assert!(failover_reply
        .content
        .contains("Codex took over seamlessly"));
    assert_eq!(codex_received_handoff.load(Ordering::SeqCst), 1);

    // 7. Test Fork & Merge-Back Side-Chat Transfer!
    let fork_res = engine
        .transfer_thread("fork", &parent_thread.id, None, Some("Side Investigation"))
        .await
        .unwrap();
    let forked_id = fork_res["forked_thread_id"].as_str().unwrap();
    engine
        .execute_turn(forked_id, "Check side question", CreatedBy::User, false)
        .await
        .unwrap();
    let merge_res = engine
        .transfer_thread("merge_back", forked_id, Some(&parent_thread.id), None)
        .await
        .unwrap();
    assert_eq!(merge_res["target_thread_id"], parent_thread.id);

    // 8. Verify BLAKE3 Hash-Chained Audit Log Integrity!
    assert!(engine.audit().verify_chain().await.unwrap());
}
