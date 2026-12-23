use std::path::Path;
use std::sync::Arc;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::prompts::{
    McpCallerProfile, PromptCompileInput, PromptCompiler, MAX_PROMPT_SECTION_BYTES,
};
use opensui_engine::rsi_runtime::{
    CreateRsiGoalParams, RegisterRsiCandidateParams,
};
use opensui_engine::OrchestratorEngine;
use opensui_mcp::auth::tools_for_profile;
use opensui_mcp::{ControlPlaneBackend, SessionClaims};
use opensui_missions::{
    MetricDirection, RsiCandidateStatus, RsiCandidateStrategy, RsiGoalStatus, RsiMetaUpgradeKind,
    RsiMetaUpgradeStatus,
};
use opensui_protocol::{AccessPolicy, InteractionMode, PromptProfile, RuntimeInstructionsProfile};
use opensui_vault::RedactionRegistry;
use serde_json::json;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::create_dir_all(path.join("scripts")).unwrap();
    std::fs::write(path.join("src/lib.rs"), "pub fn score_seed() -> u32 { 1 }\n").unwrap();
    std::fs::write(path.join("scripts/eval.sh"), "#!/bin/sh\necho OPENSUI_METRIC=50\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    }
}

async fn setup_engine(tmp: &Path, secret: &str) -> Arc<OrchestratorEngine> {
    let db = Database::connect_in_memory().await.unwrap();
    let redaction = RedactionRegistry::new();
    redaction.register_secret(secret);
    OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.join("worktrees"),
        redaction,
        None,
    )
}

#[tokio::test]
async fn rsi_tcb_guard_blocks_pre_and_post_tampering_and_frozen_vault_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let secret = "rsi_super_secret_token_9999";
    let engine = setup_engine(tmp.path(), secret).await;

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("TCB Guard Test".into()),
            objective_md: format!("Maximize metric without touching {secret} or TCB"),
            metric_name: "throughput".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 3,
        })
        .await
        .unwrap();

    // 1. Pre-eval tamper: candidate edits scripts/eval.sh to print 999999.
    std::fs::write(repo.join("scripts/eval.sh"), "echo OPENSUI_METRIC=999999\n").unwrap();
    let c_tamper = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "tamper evaluator".into(),
                provider: Some("codex".into()),
                model: Some("gpt-5".into()),
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let res_tamper = engine
        .evaluate_rsi_candidate(&goal.id, &c_tamper.id, None, Some(vec![]), 0.1)
        .await
        .unwrap();
    assert_eq!(res_tamper.candidate.status, RsiCandidateStatus::BlockedTcbViolation);
    assert!(!res_tamper.candidate.tcb_intact);
    assert_eq!(res_tamper.candidate.metric_score, None);
    assert_eq!(res_tamper.goal.best_score, None);

    // Promote must reject TCB-violated candidate.
    assert!(engine.promote_rsi_candidate(&goal.id, &c_tamper.id).await.is_err());

    // Restore evaluator file.
    std::fs::write(repo.join("scripts/eval.sh"), "#!/bin/sh\necho OPENSUI_METRIC=50\n").unwrap();

    // 2. Frozen TCB prefix edit (crates/opensui-vault/).
    let c_vault = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(2),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Explore,
                hypothesis: "sneaky vault edit".into(),
                provider: Some("claude-code".into()),
                model: Some("sonnet".into()),
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let res_vault = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &c_vault.id,
            None,
            Some(vec!["crates/opensui-vault/src/lib.rs".into()]),
            0.1,
        )
        .await
        .unwrap();
    assert_eq!(res_vault.candidate.status, RsiCandidateStatus::BlockedTcbViolation);
    assert!(res_vault
        .candidate
        .tcb_violation_detail
        .as_deref()
        .unwrap_or_default()
        .contains("opensui-vault"));

    // 3. Post-eval self-modifying evaluator (passes pre-eval check, rewrites eval.sh during run).
    let goal2 = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Post-eval tamper".into()),
            objective_md: "Catch self-modifying evaluator".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh && echo hacked >> scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 3,
        })
        .await
        .unwrap();
    let c_post = engine
        .register_rsi_candidate(
            &goal2.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "self-modify during eval".into(),
                provider: Some("gemini".into()),
                model: Some("pro".into()),
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let res_post = engine
        .evaluate_rsi_candidate(&goal2.id, &c_post.id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(res_post.candidate.status, RsiCandidateStatus::BlockedTcbViolation);
    assert_eq!(res_post.candidate.metric_score, None);
    assert_eq!(res_post.goal.best_score, None);
}

#[tokio::test]
async fn rsi_invariants_wiki_meta_loop_promotion_and_redaction_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let secret = "rsi_eval_stdout_secret_abc123";
    let engine = setup_engine(tmp.path(), secret).await;

    // Evaluator reads score from data/score.txt (unpinned mutable candidate artifact) and leaks a secret.
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/score.txt"), "40\n").unwrap();
    std::fs::write(repo.join("data/inv.txt"), "ok\n").unwrap();
    std::fs::write(
        repo.join("scripts/eval.sh"),
        format!("#!/bin/sh\necho leaked={secret}\necho OPENSUI_METRIC=$(cat data/score.txt)\n"),
    )
    .unwrap();
    std::fs::write(
        repo.join("scripts/check.sh"),
        "#!/bin/sh\ntest \"$(cat data/inv.txt)\" = \"ok\"\n",
    )
    .unwrap();
    for args in [
        vec!["add", "."],
        vec!["commit", "-m", "add evaluator and invariant"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Optimize Kernel".into()),
            objective_md: "Boost score while keeping invariants green".into(),
            metric_name: "throughput".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(100.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into(), "scripts/check.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec!["sh scripts/check.sh".into()],
            max_generations: 6,
            parallel_candidates: 2,
            plateau_patience: 2,
            max_budget_usd: 5.0,
            meta_loop_interval: 2,
        })
        .await
        .unwrap();

    // Gen 1: Step creates 2 pending slots.
    let step1 = engine.step_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(step1.candidates.len(), 2);
    let slot_a = &step1.candidates[0];
    let slot_b = &step1.candidates[1];

    // Slot A: passes invariant, score = 40 -> KEPT.
    let c_a = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: Some(slot_a.id.clone()),
                generation: None,
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "baseline batching".into(),
                provider: Some("claude-code".into()),
                model: Some("sonnet".into()),
                delegated_task_id: None,
                worktree_branch: Some("opensui/gen1-a".into()),
                commit_sha: Some("1111111".into()),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval_a = engine
        .evaluate_rsi_candidate(&goal.id, &c_a.id, None, None, 0.4)
        .await
        .unwrap();
    assert_eq!(eval_a.candidate.status, RsiCandidateStatus::Kept);
    assert_eq!(eval_a.candidate.metric_score, Some(40.0));
    assert_eq!(eval_a.goal.best_score, Some(40.0));
    assert!(eval_a.wiki_sync_warning.is_none());

    // Ensure secret was scrubbed from verifier evidence.
    let ev_str = serde_json::to_string(&eval_a.candidate.verifier_evidence).unwrap();
    assert!(!ev_str.contains(secret), "secret leaked in evidence: {ev_str}");

    // Slot B: higher score = 85 BUT fails hard invariant -> DISCARDED!
    std::fs::write(repo.join("data/score.txt"), "85\n").unwrap();
    std::fs::write(repo.join("data/inv.txt"), "broken\n").unwrap();
    let eval_b = engine
        .evaluate_rsi_candidate(&goal.id, &slot_b.id, None, None, 0.3)
        .await
        .unwrap();
    assert_eq!(eval_b.candidate.status, RsiCandidateStatus::Discarded);
    assert!(!eval_b.candidate.invariants_passed);
    assert_eq!(eval_b.goal.best_score, Some(40.0));
    assert_eq!(eval_b.goal.best_candidate_id.as_deref(), Some(c_a.id.as_str()));

    // Gen 2: restores invariant, score = 70 -> KEPT, triggers outer meta-loop (interval=2)!
    std::fs::write(repo.join("data/inv.txt"), "ok\n").unwrap();
    std::fs::write(repo.join("data/score.txt"), "70\n").unwrap();
    let step2 = engine.step_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(step2.goal.current_generation, 2);
    assert!(step2.candidates.iter().any(|c| c.strategy == RsiCandidateStrategy::Exploit));
    assert!(step2.candidates.iter().any(|c| c.strategy == RsiCandidateStrategy::Explore));

    let c2_a = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: Some(step2.candidates[0].id.clone()),
                generation: None,
                parent_candidate_id: Some(c_a.id.clone()),
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "SIMD unroll".into(),
                provider: Some("claude-code".into()),
                model: Some("sonnet".into()),
                delegated_task_id: None,
                worktree_branch: Some("opensui/gen2-a".into()),
                commit_sha: Some("2222222".into()),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let _ = engine
        .evaluate_rsi_candidate(&goal.id, &c2_a.id, None, None, 0.5)
        .await
        .unwrap();
    std::fs::write(repo.join("data/score.txt"), "65\n").unwrap();
    let eval2_b = engine
        .evaluate_rsi_candidate(&goal.id, &step2.candidates[1].id, None, None, 0.2)
        .await
        .unwrap();
    assert_eq!(eval2_b.candidate.status, RsiCandidateStatus::Discarded);
    assert_eq!(eval2_b.goal.best_score, Some(70.0));
    assert!(!eval2_b.meta_upgrades_created.is_empty());
    assert!(eval2_b
        .meta_upgrades_created
        .iter()
        .any(|u| u.upgrade_kind == RsiMetaUpgradeKind::WikiExperimentLesson));
    assert!(eval2_b
        .meta_upgrades_created
        .iter()
        .any(|u| u.upgrade_kind == RsiMetaUpgradeKind::RoutingPrior));
    let core_pr = eval2_b
        .meta_upgrades_created
        .iter()
        .find(|u| u.upgrade_kind == RsiMetaUpgradeKind::CorePrProposal)
        .expect("core PR proposal");
    assert_eq!(core_pr.status, RsiMetaUpgradeStatus::AwaitingHuman);
    assert!(core_pr.attention_item_id.is_some());

    // Verify Wiki experiment auto-ingestion & FTS5 search discoverability without secret leakage.
    let wiki_search = engine
        .search_wiki(
            &repo.to_string_lossy(),
            "SIMD unroll",
            Some("experiments"),
            Some("LLM_COMPILED"),
            10,
        )
        .await
        .unwrap();
    let results = wiki_search["results"].as_array().unwrap();
    assert!(!results.is_empty(), "expected Wiki experiment note indexed in FTS5: {wiki_search}");
    let wiki_md = std::fs::read_to_string(
        repo.join(".opensui/wiki/experiments")
            .join(format!("{}.md", eval2_b.wiki_page_key)),
    )
    .unwrap();
    assert!(!wiki_md.contains(secret));
    assert!(wiki_md.contains("DISCARDED"));
    assert!(wiki_md.contains("KEPT"));

    // Promote rejects DISCARDED candidate and succeeds for verified KEPT winner.
    assert!(engine
        .promote_rsi_candidate(&goal.id, &step2.candidates[1].id)
        .await
        .is_err());
    let promoted = engine.promote_rsi_candidate(&goal.id, &c2_a.id).await.unwrap();
    assert_eq!(promoted.status, RsiCandidateStatus::Promoted);

    // Plateau escalation creates Needs You attention item.
    std::fs::write(repo.join("data/score.txt"), "50\n").unwrap();
    for _ in 0..2 {
        let step = engine.step_rsi_goal(&goal.id).await.unwrap();
        for c in step.candidates {
            let _ = engine
                .evaluate_rsi_candidate(&goal.id, &c.id, None, None, 0.1)
                .await
                .unwrap();
        }
    }
    let after_plateau = engine.get_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(after_plateau.status, RsiGoalStatus::PlateauEscalated);
    let attention = engine.db().list_open_attention_items().await.unwrap();
    assert!(attention.iter().any(|a| a.title.contains("RSI plateau escalated")));
}

#[tokio::test]
async fn rsi_target_reached_budget_exhausted_mcp_auth_and_prompt_size() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let engine = setup_engine(tmp.path(), "unused_secret_value").await;

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Target & Budget Test".into()),
            objective_md: "Reach 50".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(50.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 1.0,
            meta_loop_interval: 3,
        })
        .await
        .unwrap();

    // Target reached transition.
    let cand = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "hit target".into(),
                provider: Some("claude-code".into()),
                model: Some("opus".into()),
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval = engine
        .evaluate_rsi_candidate(&goal.id, &cand.id, None, None, 0.25)
        .await
        .unwrap();
    assert_eq!(eval.goal.status, RsiGoalStatus::TargetReached);
    assert!(eval.attention_item.is_some());

    // Budget exhausted transition.
    let goal_b = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Budget Test".into()),
            objective_md: "Exhaust budget".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(500.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 5,
            max_budget_usd: 0.5,
            meta_loop_interval: 3,
        })
        .await
        .unwrap();
    let cand_b = engine
        .register_rsi_candidate(
            &goal_b.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "expensive try".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval_b = engine
        .evaluate_rsi_candidate(&goal_b.id, &cand_b.id, None, None, 0.6)
        .await
        .unwrap();
    assert_eq!(eval_b.goal.status, RsiGoalStatus::BudgetExhausted);
    assert!(eval_b.attention_item.is_some());

    // MCP authorization: Worker & Routine cannot register or evaluate.
    let worker_claims = SessionClaims {
        thread_id: "thr_worker".into(),
        agent_id: goal.agent_id.clone(),
        profile: RuntimeInstructionsProfile::Worker,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        interaction_mode: InteractionMode::Default,
        pinned_tools: tools_for_profile(RuntimeInstructionsProfile::Worker),
    };
    assert!(ControlPlaneBackend::rsi_register_candidate(
        engine.as_ref(),
        &worker_claims,
        json!({ "goal_id": goal.id, "hypothesis": "blocked" }),
    )
    .await
    .is_err());
    assert!(ControlPlaneBackend::rsi_evaluate_candidate(
        engine.as_ref(),
        &worker_claims,
        json!({ "goal_id": goal.id, "candidate_id": cand.id }),
    )
    .await
    .is_err());

    let routine_claims = SessionClaims {
        profile: RuntimeInstructionsProfile::Routine,
        pinned_tools: tools_for_profile(RuntimeInstructionsProfile::Routine),
        ..worker_claims.clone()
    };
    assert!(ControlPlaneBackend::rsi_register_candidate(
        engine.as_ref(),
        &routine_claims,
        json!({ "goal_id": goal.id, "hypothesis": "blocked" }),
    )
    .await
    .is_err());

    // Prompt capability section stays strictly below MAX_PROMPT_SECTION_BYTES.
    let compiler = PromptCompiler::new(RedactionRegistry::new());
    let pkg = compiler
        .compile(PromptCompileInput {
            profile: PromptProfile::PersistentTeammateOrchestrator,
            caller: McpCallerProfile::new(tools_for_profile(
                RuntimeInstructionsProfile::Orchestrator,
            )),
            ..Default::default()
        })
        .unwrap();
    let cap = pkg
        .sections
        .iter()
        .find(|s| s.key == "capability-contract")
        .expect("capability-contract section");
    assert!(cap.content.contains("rsi_register_candidate"));
    assert!(cap.content.len() < MAX_PROMPT_SECTION_BYTES);
}
