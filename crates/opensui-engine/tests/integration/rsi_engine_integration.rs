use std::path::Path;
use std::sync::Arc;

use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::prompts::{
    McpCallerProfile, PromptCompileInput, PromptCompiler, MAX_PROMPT_SECTION_BYTES,
};
use opensui_engine::rsi_runtime::{CreateRsiGoalParams, RegisterRsiCandidateParams};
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
    std::fs::write(
        path.join("src/lib.rs"),
        "pub fn score_seed() -> u32 { 1 }\n",
    )
    .unwrap();
    std::fs::write(
        path.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=50\n",
    )
    .unwrap();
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
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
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
    assert_eq!(
        res_tamper.candidate.status,
        RsiCandidateStatus::BlockedTcbViolation
    );
    assert!(!res_tamper.candidate.tcb_intact);
    assert_eq!(res_tamper.candidate.metric_score, None);
    assert_eq!(res_tamper.goal.best_score, None);

    // Promote must reject TCB-violated candidate.
    assert!(engine
        .promote_rsi_candidate(&goal.id, &c_tamper.id)
        .await
        .is_err());

    // Restore evaluator file.
    std::fs::write(
        repo.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=50\n",
    )
    .unwrap();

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
    assert_eq!(
        res_vault.candidate.status,
        RsiCandidateStatus::BlockedTcbViolation
    );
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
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
    assert_eq!(
        res_post.candidate.status,
        RsiCandidateStatus::BlockedTcbViolation
    );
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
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
                worktree_branch: None,
                commit_sha: None,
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
    assert!(
        !ev_str.contains(secret),
        "secret leaked in evidence: {ev_str}"
    );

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
    assert_eq!(
        eval_b.goal.best_candidate_id.as_deref(),
        Some(c_a.id.as_str())
    );

    // Gen 2: restores invariant, score = 70 -> KEPT, triggers outer meta-loop (interval=2)!
    std::fs::write(repo.join("data/inv.txt"), "ok\n").unwrap();
    std::fs::write(repo.join("data/score.txt"), "70\n").unwrap();
    let step2 = engine.step_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(step2.goal.current_generation, 2);
    assert!(step2
        .candidates
        .iter()
        .any(|c| c.strategy == RsiCandidateStrategy::Exploit));
    assert!(step2
        .candidates
        .iter()
        .any(|c| c.strategy == RsiCandidateStrategy::Explore));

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
                worktree_branch: None,
                commit_sha: None,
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
    assert!(
        !results.is_empty(),
        "expected Wiki experiment note indexed in FTS5: {wiki_search}"
    );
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
    let promoted = engine
        .promote_rsi_candidate(&goal.id, &c2_a.id)
        .await
        .unwrap();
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
    assert!(attention
        .iter()
        .any(|a| a.title.contains("RSI plateau escalated")));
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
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

#[tokio::test]
async fn rsi_p0_eval_dir_containment_and_branch_sha_pinning() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let other_repo = tmp.path().join("other_repo");
    let worktrees_dir = tmp.path().join("worktrees");
    std::fs::create_dir_all(&worktrees_dir).unwrap();
    init_repo(&repo);
    init_repo(&other_repo);

    // Create a worktree belonging to `other_repo` inside `worktrees_dir` (cross-repo decoy).
    let foreign_wt = worktrees_dir.join("foreign_wt");
    assert!(std::process::Command::new("git")
        .current_dir(&other_repo)
        .args([
            "worktree",
            "add",
            "-b",
            "foreign",
            foreign_wt.to_str().unwrap()
        ])
        .output()
        .unwrap()
        .status
        .success());

    // Create a decoy subdirectory inside `repo` containing an unmodified copy of `scripts/eval.sh`.
    let decoy_sub = repo.join("sub");
    std::fs::create_dir_all(decoy_sub.join("scripts")).unwrap();
    std::fs::copy(
        repo.join("scripts/eval.sh"),
        decoy_sub.join("scripts/eval.sh"),
    )
    .unwrap();

    // Commit decoy sub so repo stays clean before creating the goal.
    for args in [vec!["add", "."], vec!["commit", "-m", "add decoy sub"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        worktrees_dir.clone(),
        RedactionRegistry::new(),
        None,
    );

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("P0 Eval Dir".into()),
            objective_md: "Block cross-repo and subdir eval_dir bypasses".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    let cand = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "try foreign worktree".into(),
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

    // (a) Foreign repo worktree inside `worktrees_dir` must be rejected.
    let err_foreign = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &cand.id,
            Some(foreign_wt.to_str().unwrap()),
            None,
            0.0,
        )
        .await
        .unwrap_err();
    assert!(
        err_foreign
            .to_string()
            .contains("not a registered git worktree"),
        "{err_foreign}"
    );

    // (b) `repo_root/sub` decoy subdirectory must be rejected.
    let err_sub = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &cand.id,
            Some(decoy_sub.to_str().unwrap()),
            None,
            0.0,
        )
        .await
        .unwrap_err();
    assert!(
        err_sub
            .to_string()
            .contains("not a registered git worktree"),
        "{err_sub}"
    );

    // (c) Mismatched `worktree_branch` and mismatched `commit_sha` must be rejected.
    let c_bad_branch = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "wrong branch".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: Some("opensui/does-not-exist".into()),
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let err_branch = engine
        .evaluate_rsi_candidate(&goal.id, &c_bad_branch.id, None, None, 0.0)
        .await
        .unwrap_err();
    assert!(err_branch.to_string().contains("branch"), "{err_branch}");

    let c_bad_sha = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "wrong sha".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: Some("main".into()),
                commit_sha: Some("0000000000000000000000000000000000000000".into()),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let err_sha = engine
        .evaluate_rsi_candidate(&goal.id, &c_bad_sha.id, None, None, 0.0)
        .await
        .unwrap_err();
    assert!(err_sha.to_string().contains("HEAD"), "{err_sha}");

    // Candidate stays PENDING (not stuck in EVALUATING) after pre-evaluation rejection.
    let reloaded = opensui_missions::RsiRepository::from_database(engine.db())
        .get_candidate(&c_bad_sha.id)
        .await
        .unwrap();
    assert_eq!(reloaded.status, RsiCandidateStatus::Pending);

    // (d) Forged `.git` file pointing at `repo/.git` + unmodified evaluator copy must be rejected
    //     because it is not registered in `git worktree list --porcelain -z`.
    let fake_wt = tmp.path().join("fake_wt");
    std::fs::create_dir_all(fake_wt.join("scripts")).unwrap();
    std::fs::copy(
        repo.join("scripts/eval.sh"),
        fake_wt.join("scripts/eval.sh"),
    )
    .unwrap();
    std::fs::write(
        fake_wt.join(".git"),
        format!("gitdir: {}\n", repo.join(".git").display()),
    )
    .unwrap();
    let err_fake_wt = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &cand.id,
            Some(fake_wt.to_str().unwrap()),
            None,
            0.0,
        )
        .await
        .unwrap_err();
    assert!(
        err_fake_wt
            .to_string()
            .contains("not a registered git worktree"),
        "{err_fake_wt}"
    );

    // (e) Ancestor directory strictly above a monorepo subdirectory goal must be rejected.
    let monorepo = tmp.path().join("monorepo");
    let subpkg = monorepo.join("packages/app");
    std::fs::create_dir_all(subpkg.join("scripts")).unwrap();
    std::fs::write(
        subpkg.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=50\n",
    )
    .unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init monorepo"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&monorepo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
    let g_sub = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: subpkg.to_string_lossy().to_string(),
            title: Some("Monorepo Subpkg".into()),
            objective_md: "Block parent escape".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let c_sub = engine
        .register_rsi_candidate(
            &g_sub.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "try monorepo root".into(),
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
    let err_parent = engine
        .evaluate_rsi_candidate(
            &g_sub.id,
            &c_sub.id,
            Some(monorepo.to_str().unwrap()),
            None,
            0.0,
        )
        .await
        .unwrap_err();
    assert!(err_parent.to_string().contains("ancestor"), "{err_parent}");
}

#[tokio::test]
async fn rsi_p1_insert_candidate_atomic_repo_boundary_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let engine = setup_engine(tmp.path(), "unused").await;
    let rsi_repo = opensui_missions::RsiRepository::from_database(engine.db());

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Repo Boundary".into()),
            objective_md: "Enforce invariants inside BEGIN IMMEDIATE".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // Future generation jump (> current_generation + 1) rejected directly at repo boundary.
    let jump_err = rsi_repo
        .insert_candidate(
            &opensui_missions::RecordRsiCandidateInput {
                id: "rsc_jump".into(),
                goal_id: goal.id.clone(),
                generation: 99,
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "future jump".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
            chrono::Utc::now(),
        )
        .await
        .unwrap_err();
    assert!(
        jump_err.to_string().contains("future generation"),
        "{jump_err}"
    );

    // Step to gen 1, evaluate its slot so gen 1 is closed.
    let step = engine.step_rsi_goal(&goal.id).await.unwrap();
    let slot_id = step.candidates[0].id.clone();
    engine
        .evaluate_rsi_candidate(&goal.id, &slot_id, None, None, 0.1)
        .await
        .unwrap();

    // Closed generation insert rejected directly at repo boundary.
    let closed_err = rsi_repo
        .insert_candidate(
            &opensui_missions::RecordRsiCandidateInput {
                id: "rsc_closed".into(),
                goal_id: goal.id.clone(),
                generation: 1,
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "reopen closed gen".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
            chrono::Utc::now(),
        )
        .await
        .unwrap_err();
    assert!(
        closed_err.to_string().contains("already closed"),
        "{closed_err}"
    );

    // Non-ACTIVE goal insert rejected directly at repo boundary.
    engine.set_rsi_goal_paused(&goal.id, true).await.unwrap();
    let paused_err = rsi_repo
        .insert_candidate(
            &opensui_missions::RecordRsiCandidateInput {
                id: "rsc_paused".into(),
                goal_id: goal.id.clone(),
                generation: 2,
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "insert while paused".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
            chrono::Utc::now(),
        )
        .await
        .unwrap_err();
    assert!(paused_err.to_string().contains("PAUSED"), "{paused_err}");
}

#[tokio::test]
async fn rsi_p0_pinned_base_sha_rename_tcb_and_unicode_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("crates/opensui-vault/src")).unwrap();
    std::fs::write(
        repo.join("crates/opensui-vault/src/lib.rs"),
        "pub fn safe() {}\n",
    )
    .unwrap();
    for args in [
        vec!["add", "."],
        vec!["commit", "-m", "add vault crate file"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let engine = setup_engine(tmp.path(), "unused").await;

    // Goal 1: Thai/non-ASCII file change parses cleanly without TCB violation.
    let g_thai = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Unicode Test".into()),
            objective_md: "Handle Thai filenames cleanly".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();
    assert!(g_thai.base_commit_sha.is_some());
    std::fs::write(repo.join("src/บันทึกภาษาไทย.rs"), "pub fn ok() {}\n").unwrap();
    let c_thai = engine
        .register_rsi_candidate(
            &g_thai.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "add thai file".into(),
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
    let r_thai = engine
        .evaluate_rsi_candidate(&g_thai.id, &c_thai.id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(r_thai.candidate.status, RsiCandidateStatus::Kept);
    std::fs::remove_file(repo.join("src/บันทึกภาษาไทย.rs")).unwrap();

    // (a) `git mv crates/opensui-vault/src/lib.rs src/moved.rs` must trigger BLOCKED_TCB_VIOLATION.
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args(["mv", "crates/opensui-vault/src/lib.rs", "src/moved.rs"])
        .output()
        .unwrap()
        .status
        .success());
    let g_mv = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Git MV Test".into()),
            objective_md: "Catch renamed TCB source".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let c_mv = engine
        .register_rsi_candidate(
            &g_mv.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "rename vault out".into(),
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
    let r_mv = engine
        .evaluate_rsi_candidate(&g_mv.id, &c_mv.id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(
        r_mv.candidate.status,
        RsiCandidateStatus::BlockedTcbViolation
    );
    assert!(r_mv
        .candidate
        .tcb_violation_detail
        .as_deref()
        .unwrap_or_default()
        .contains("opensui-vault"));

    // Reset rename, then (b) committed edit to crates/opensui-vault/src/lib.rs directly in repo_root.
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args(["reset", "--hard", "HEAD"])
        .output()
        .unwrap()
        .status
        .success());
    let g_committed = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Committed Vault Edit".into()),
            objective_md: "Catch committed edit vs base_commit_sha".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();
    std::fs::write(
        repo.join("crates/opensui-vault/src/lib.rs"),
        "pub fn tampered() {}\n",
    )
    .unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "tamper vault"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
    let c_committed = engine
        .register_rsi_candidate(
            &g_committed.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "committed tamper".into(),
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
    let r_committed = engine
        .evaluate_rsi_candidate(&g_committed.id, &c_committed.id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(
        r_committed.candidate.status,
        RsiCandidateStatus::BlockedTcbViolation
    );
}

#[tokio::test]
async fn rsi_p1_cross_workspace_mcp_auth_uniform_error_and_state_gates() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_a = tmp.path().join("repo_a");
    let repo_b = tmp.path().join("repo_b");
    init_repo(&repo_a);
    init_repo(&repo_b);
    let engine = setup_engine(tmp.path(), "unused").await;

    let goal_b = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo_b.to_string_lossy().to_string(),
            title: Some("Workspace B Goal".into()),
            objective_md: "Protected by workspace boundary".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // Create an Orchestrator thread on the SAME owner_agent_id, scoped to repo_a!
    let thread_a = engine
        .create_root_thread(&goal_b.agent_id, "Orch A", Some(&repo_a.to_string_lossy()))
        .await
        .unwrap();
    let caller_a = SessionClaims {
        thread_id: thread_a.id,
        agent_id: goal_b.agent_id.clone(),
        profile: RuntimeInstructionsProfile::Orchestrator,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        interaction_mode: InteractionMode::Default,
        pinned_tools: tools_for_profile(RuntimeInstructionsProfile::Orchestrator),
    };

    // Uniform error shape between unauthorized goal_b and nonexistent goal!
    let err_missing = ControlPlaneBackend::rsi_goal_status(
        engine.as_ref(),
        &caller_a,
        json!({ "goal_id": "rsi_does_not_exist" }),
    )
    .await
    .unwrap_err()
    .to_string();
    let err_unauth = ControlPlaneBackend::rsi_goal_status(
        engine.as_ref(),
        &caller_a,
        json!({ "goal_id": goal_b.id }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert_eq!(err_unauth, err_missing);

    assert_eq!(
        ControlPlaneBackend::rsi_archive_list(
            engine.as_ref(),
            &caller_a,
            json!({ "goal_id": goal_b.id }),
        )
        .await
        .unwrap_err()
        .to_string(),
        err_missing
    );
    assert_eq!(
        ControlPlaneBackend::rsi_register_candidate(
            engine.as_ref(),
            &caller_a,
            json!({ "goal_id": goal_b.id, "hypothesis": "cross-workspace" }),
        )
        .await
        .unwrap_err()
        .to_string(),
        err_missing
    );
    assert_eq!(
        ControlPlaneBackend::rsi_evaluate_candidate(
            engine.as_ref(),
            &caller_a,
            json!({ "goal_id": goal_b.id, "candidate_id": "rsc_fake" }),
        )
        .await
        .unwrap_err()
        .to_string(),
        err_missing
    );

    // P1 #4: Paused goal rejects register & evaluate; finalized candidate cannot be reset/re-evaluated.
    let step = engine.step_rsi_goal(&goal_b.id).await.unwrap();
    let slot_id = step.candidates[0].id.clone();
    engine.set_rsi_goal_paused(&goal_b.id, true).await.unwrap();
    assert!(engine
        .register_rsi_candidate(
            &goal_b.id,
            RegisterRsiCandidateParams {
                candidate_id: Some(slot_id.clone()),
                generation: None,
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "while paused".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .is_err());
    assert!(engine
        .evaluate_rsi_candidate(&goal_b.id, &slot_id, None, None, 0.0)
        .await
        .is_err());
    engine.set_rsi_goal_paused(&goal_b.id, false).await.unwrap();
    let eval = engine
        .evaluate_rsi_candidate(&goal_b.id, &slot_id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(eval.candidate.status, RsiCandidateStatus::Kept);
    assert!(engine
        .register_rsi_candidate(
            &goal_b.id,
            RegisterRsiCandidateParams {
                candidate_id: Some(slot_id.clone()),
                generation: None,
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "reset finalized".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .is_err());
    assert!(engine
        .evaluate_rsi_candidate(&goal_b.id, &slot_id, None, None, 0.1)
        .await
        .is_err());

    // P1 #4: Closed generation rejects new candidates.
    assert!(engine
        .register_rsi_candidate(
            &goal_b.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "reopen gen 1".into(),
                provider: None,
                model: None,
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .is_err());
}

#[tokio::test]
async fn rsi_p1_cas_step_atomic_metal_loop_strict_tcb_and_budget_overflow() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let engine = setup_engine(tmp.path(), "unused").await;

    // P1 #6: Invalid frozen_tcb_paths must fail closed!
    assert!(engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Bad TCB".into()),
            objective_md: "reject escape".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec!["../escape".into()],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 2,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            target_environment_id: None,
            auto_start: false,
        })
        .await
        .is_err());

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("CAS Test".into()),
            objective_md: "Test concurrent step CAS and atomic meta-loop".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 2,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // P1 #5: Concurrent step_rsi_goal calls — exactly one advances gen 0 -> 1.
    let (r1, r2) = tokio::join!(
        engine.step_rsi_goal(&goal.id),
        engine.step_rsi_goal(&goal.id)
    );
    let successes = [r1.is_ok(), r2.is_ok()].into_iter().filter(|x| *x).count();
    assert_eq!(
        successes, 1,
        "expected exactly one concurrent step to win CAS"
    );
    let archive = engine.get_rsi_archive(&goal.id).await.unwrap();
    assert_eq!(archive.goal.current_generation, 1);
    assert_eq!(archive.candidates.len(), 2);

    // P1 #5: Atomic meta-upgrade dedupe via UNIQUE(goal_id, generation, upgrade_kind).
    let rsi_repo = opensui_missions::RsiRepository::from_database(engine.db());
    let now = chrono::Utc::now();
    let sample_up = |id: &str| opensui_missions::RsiMetaUpgrade {
        id: id.into(),
        goal_id: goal.id.clone(),
        generation: 1,
        upgrade_kind: RsiMetaUpgradeKind::WikiExperimentLesson,
        target_ref: "experiments/rsi-test".into(),
        summary: "dedupe".into(),
        payload: json!({}),
        holdout_baseline_score: None,
        holdout_candidate_score: None,
        status: RsiMetaUpgradeStatus::Validated,
        attention_item_id: None,
        created_at: now,
        updated_at: now,
    };
    let batch_1 = [sample_up("rmu_race_1")];
    let batch_2 = [sample_up("rmu_race_2")];
    let (m1, m2) = tokio::join!(
        rsi_repo.insert_meta_upgrades_atomic(&batch_1),
        rsi_repo.insert_meta_upgrades_atomic(&batch_2),
    );
    assert_eq!(m1.unwrap().len() + m2.unwrap().len(), 1);
    assert_eq!(
        rsi_repo
            .list_meta_upgrades_for_goal(&goal.id)
            .await
            .unwrap()
            .len(),
        1
    );

    // P1 #6: Budget overflow rejected & strict cost_usd parsing rejects strings/booleans/negatives.
    assert!(opensui_engine::rsi_runtime::parse_optional_cost_usd(Some(&json!("5.0"))).is_err());
    assert!(opensui_engine::rsi_runtime::parse_optional_cost_usd(Some(&json!(true))).is_err());
    assert!(opensui_engine::rsi_runtime::parse_optional_cost_usd(Some(&json!(-1.0))).is_err());
    assert_eq!(
        opensui_engine::rsi_runtime::parse_optional_cost_usd(None).unwrap(),
        0.0
    );
    assert_eq!(
        opensui_engine::rsi_runtime::parse_optional_cost_usd(Some(&json!(null))).unwrap(),
        0.0
    );

    // Force spent_budget_usd = f64::MAX directly, then verify commit_candidate_evaluation rejects
    // `f64::MAX + f64::MAX` (IEEE 754 overflow to infinity) cleanly instead of persisting inf.
    sqlx::query("UPDATE rsi_goals SET spent_budget_usd = ? WHERE id = ?")
        .bind(f64::MAX)
        .bind(&goal.id)
        .execute(engine.db().pool())
        .await
        .unwrap();
    let slot_id = archive.candidates[0].id.clone();
    rsi_repo.mark_candidate_evaluating(&slot_id).await.unwrap();
    let overflow_err = rsi_repo
        .commit_candidate_evaluation(
            &opensui_missions::CandidateEvaluationCommit {
                candidate_id: slot_id.clone(),
                goal_id: goal.id.clone(),
                evaluator_succeeded: true,
                metric_score: Some(50.0),
                invariants_passed: true,
                tcb_intact: true,
                tcb_violation_detail: None,
                verifier_evidence: json!({}),
                lesson_md: None,
                cost_usd: f64::MAX,
            },
            chrono::Utc::now(),
        )
        .await
        .unwrap_err();
    assert!(
        overflow_err.to_string().contains("overflow"),
        "{overflow_err}"
    );
}

#[tokio::test]
async fn rsi_autopilot_full_loop_commits_evaluates_advances_and_reaches_target() {
    use opensui_acp::{MockProviderAdapter, ProviderTurnResponse, TokenUsage};
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/score.txt"), "10\n").unwrap();
    std::fs::write(
        repo.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=$(cat data/score.txt)\n",
    )
    .unwrap();
    for args in [
        vec!["add", "."],
        vec!["commit", "-m", "add mutable score target"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Mock RSI Worker",
        vec!["mock-model".into()],
        Arc::new(|req| {
            if req.profile == RuntimeInstructionsProfile::Worker {
                let score_path = req.working_dir.join("data/score.txt");
                let current: i32 = std::fs::read_to_string(&score_path)
                    .unwrap_or_else(|_| "0".into())
                    .trim()
                    .parse()
                    .unwrap_or(0);
                let next = if current < 50 { 55 } else { 105 };
                std::fs::write(&score_path, format!("{next}\n")).unwrap();
                for args in [
                    vec!["config", "user.name", "RSI Worker"],
                    vec!["config", "user.email", "worker@opensui.local"],
                    vec!["add", "data/score.txt"],
                    vec!["commit", "-m", "improve score"],
                ] {
                    let out = std::process::Command::new("git")
                        .current_dir(&req.working_dir)
                        .args(&args)
                        .output()
                        .unwrap();
                    assert!(
                        out.status.success(),
                        "worker git {:?} failed: {}",
                        args,
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                return Ok(ProviderTurnResponse {
                    provider_session_id: "sess_rsi_worker".into(),
                    assistant_text: format!("Improved score from {current} to {next}."),
                    usage: TokenUsage {
                        uncached_input_tokens: 32,
                        cached_input_tokens: 0,
                        output_tokens: 32,
                        reasoning_tokens: 0,
                    },
                    resumed_existing_session: false,
                    structured_output: None,
                    metadata: json!({"mock": true}),
                });
            }
            Ok(ProviderTurnResponse {
                provider_session_id: "sess_rsi_orch".into(),
                assistant_text: "Acknowledged worker completion.".into(),
                usage: TokenUsage {
                    uncached_input_tokens: 16,
                    cached_input_tokens: 0,
                    output_tokens: 16,
                    reasoning_tokens: 0,
                },
                resumed_existing_session: false,
                structured_output: None,
                metadata: json!({"mock": true}),
            })
        }),
    )));

    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );

    // Create goal with autopilot_enabled=true and auto_start=true -> drives Gen 1 -> Gen 2 -> TARGET_REACHED!
    let goal = engine
        .create_rsi_goal_with_autopilot(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("24/7 Auto-Pilot".into()),
            objective_md: "Reach 100 throughput autonomously".into(),
            metric_name: "throughput".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(100.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 4,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 2,
            autopilot_enabled: true,
            holdout_evaluator_command: None,
            auto_start: true,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // Wait reactively for autonomous Gen 1 -> Gen 2 -> TARGET_REACHED + Needs You alert
    // (the alert is emitted after Wiki experiment synthesis and meta-loop persistence).
    let mut final_goal = goal.clone();
    let mut stop_item_opt = None;
    for _ in 0..120 {
        final_goal = engine.get_rsi_goal(&goal.id).await.unwrap();
        if final_goal.status == RsiGoalStatus::TargetReached {
            let open = engine.db().list_open_attention_items().await.unwrap();
            stop_item_opt = open.into_iter().find(|a| {
                a.context
                    .as_ref()
                    .and_then(|c| c.get("type"))
                    .and_then(|v| v.as_str())
                    == Some("rsi_goal_stop")
                    && a.context
                        .as_ref()
                        .and_then(|c| c.get("goal_id"))
                        .and_then(|v| v.as_str())
                        == Some(goal.id.as_str())
            });
            if stop_item_opt.is_some() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        final_goal.status,
        RsiGoalStatus::TargetReached,
        "expected autonomous loop to reach target, got {:?}",
        engine.get_rsi_archive(&goal.id).await.unwrap()
    );
    assert_eq!(final_goal.current_generation, 2);
    assert_eq!(final_goal.best_score, Some(105.0));

    let archive = engine.get_rsi_archive(&goal.id).await.unwrap();
    assert_eq!(archive.candidates.len(), 2);
    assert!(archive
        .candidates
        .iter()
        .all(|c| c.status == RsiCandidateStatus::Kept && c.commit_sha.is_some()));

    // Verify Needs You attention item was raised with rsi_goal_stop + best_candidate_id.
    let stop_item = stop_item_opt.expect("expected rsi_goal_stop attention item");
    let winner_id = stop_item
        .context
        .as_ref()
        .unwrap()
        .get("best_candidate_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        Some(winner_id.as_str()),
        final_goal.best_candidate_id.as_deref()
    );

    // Verify Phase 2 LLM Wiki auto-ingestion contains both generations.
    let wiki_md = std::fs::read_to_string(repo.join(".opensui/wiki/experiments").join(format!(
        "rsi-{}.md",
        opensui_missions::rsi_short_id(&goal.id)
    )))
    .unwrap();
    assert!(wiki_md.contains("105.0000"), "{wiki_md}");
    assert!(wiki_md.contains("55.0000"), "{wiki_md}");

    // Verify repo_root working tree was NEVER mutated by the isolated worktree workers.
    assert_eq!(
        std::fs::read_to_string(repo.join("data/score.txt"))
            .unwrap()
            .trim(),
        "10"
    );

    // One-tap Needs You resolution: "Promote winner" creates a real Git branch!
    let resolved = engine
        .resolve_operator_attention(&stop_item.id, json!({ "choice": "Promote winner" }))
        .await
        .unwrap();
    let action = engine
        .resolve_rsi_attention_action(&resolved, &json!({ "choice": "Promote winner" }))
        .await
        .unwrap()
        .expect("promote action");
    assert_eq!(action["action"], "promote_winner");
    let promoted = engine
        .get_rsi_archive(&goal.id)
        .await
        .unwrap()
        .candidates
        .into_iter()
        .find(|c| c.id == winner_id)
        .unwrap();
    assert_eq!(promoted.status, RsiCandidateStatus::Promoted);
    let branch = promoted.promoted_branch.expect("promoted branch");
    assert!(branch.starts_with("opensui/rsi-winner-"), "{branch}");
    let rev = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["rev-parse", "--verify", &branch])
        .output()
        .unwrap();
    assert!(rev.status.success());
    assert_eq!(
        String::from_utf8_lossy(&rev.stdout).trim(),
        promoted.promoted_commit_sha.as_deref().unwrap()
    );
    // Still untouched repo_root!
    assert_eq!(
        std::fs::read_to_string(repo.join("data/score.txt"))
            .unwrap()
            .trim(),
        "10"
    );
    // Double-resolving fails cleanly (single-winner idempotence).
    assert!(engine
        .resolve_operator_attention(&stop_item.id, json!({ "choice": "Promote winner" }))
        .await
        .is_err());
}

#[tokio::test]
async fn rsi_git_promotion_enforces_holdout_gate_and_creates_clean_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/score.txt"), "20\n").unwrap();
    std::fs::write(repo.join("data/holdout_ok.txt"), "no\n").unwrap();
    std::fs::write(repo.join("data/holdout_score.txt"), "50\n").unwrap();
    std::fs::write(
        repo.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=$(cat data/score.txt)\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("scripts/holdout.sh"),
        "#!/bin/sh\ntest \"$(cat data/holdout_ok.txt)\" = \"yes\" && echo OPENSUI_METRIC=$(cat data/holdout_score.txt)\n",
    )
    .unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "add holdout"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let secret = "rsi_holdout_secret_444";
    let engine = setup_engine(tmp.path(), secret).await;

    // Secret in holdout_evaluator_command must be rejected cleanly.
    assert!(engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Bad Holdout".into()),
            objective_md: "reject secret".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: false,
            holdout_evaluator_command: Some(format!("TOKEN={secret} sh scripts/holdout.sh")),
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .is_err());

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Holdout Gate Test".into()),
            objective_md: "Reject overfit candidates".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into(), "scripts/holdout.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 3,
            autopilot_enabled: false,
            holdout_evaluator_command: Some("sh scripts/holdout.sh".into()),
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // Create a worktree commit that improves primary metric (80) but fails holdout.
    let wt_fail = tmp.path().join("wt_fail");
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "cand-fail",
            wt_fail.to_str().unwrap(),
            "HEAD"
        ])
        .output()
        .unwrap()
        .status
        .success());
    std::fs::write(wt_fail.join("data/score.txt"), "80\n").unwrap();
    for args in [
        vec!["add", "data/score.txt"],
        vec!["commit", "-m", "overfit"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&wt_fail)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
    let fail_sha = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .current_dir(&wt_fail)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let c_fail = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "overfit tweak".into(),
                provider: Some("mock".into()),
                model: Some("m".into()),
                delegated_task_id: None,
                worktree_branch: Some("cand-fail".into()),
                commit_sha: Some(fail_sha),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval_fail = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &c_fail.id,
            Some(wt_fail.to_str().unwrap()),
            None,
            0.1,
        )
        .await
        .unwrap();
    assert_eq!(eval_fail.candidate.status, RsiCandidateStatus::Kept);
    assert!(engine
        .promote_rsi_candidate(&goal.id, &c_fail.id)
        .await
        .is_err());
    let still_kept = engine
        .get_rsi_archive(&goal.id)
        .await
        .unwrap()
        .candidates
        .into_iter()
        .find(|c| c.id == c_fail.id)
        .unwrap();
    assert_eq!(still_kept.status, RsiCandidateStatus::Kept);
    assert!(still_kept.promoted_branch.is_none());

    // Now create a worktree commit that passes BOTH primary metric (95) AND holdout (91.5).
    let wt_pass = tmp.path().join("wt_pass");
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "cand-pass",
            wt_pass.to_str().unwrap(),
            "HEAD"
        ])
        .output()
        .unwrap()
        .status
        .success());
    std::fs::write(wt_pass.join("data/score.txt"), "95\n").unwrap();
    std::fs::write(wt_pass.join("data/holdout_ok.txt"), "yes\n").unwrap();
    std::fs::write(wt_pass.join("data/holdout_score.txt"), "91.5\n").unwrap();
    for args in [vec!["add", "data"], vec!["commit", "-m", "generalizable"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&wt_pass)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
    let pass_sha = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .current_dir(&wt_pass)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let c_pass = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(2),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Explore,
                hypothesis: "generalizable win".into(),
                provider: Some("mock".into()),
                model: Some("m".into()),
                delegated_task_id: None,
                worktree_branch: Some("cand-pass".into()),
                commit_sha: Some(pass_sha.clone()),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval_pass = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &c_pass.id,
            Some(wt_pass.to_str().unwrap()),
            None,
            0.1,
        )
        .await
        .unwrap();
    assert_eq!(eval_pass.candidate.status, RsiCandidateStatus::Kept);

    let promoted = engine
        .promote_rsi_candidate(&goal.id, &c_pass.id)
        .await
        .unwrap();
    assert_eq!(promoted.status, RsiCandidateStatus::Promoted);
    assert_eq!(promoted.holdout_score, Some(91.5));
    assert_eq!(
        promoted.promoted_commit_sha.as_deref(),
        Some(pass_sha.as_str())
    );
    let branch = promoted.promoted_branch.expect("promoted branch");
    let rev = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["rev-parse", "--verify", &branch])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&rev.stdout).trim(), pass_sha);
    assert_eq!(
        std::fs::read_to_string(repo.join("data/score.txt"))
            .unwrap()
            .trim(),
        "20"
    );
}

#[tokio::test]
async fn rsi_meta_loop_apply_all_kinds_and_human_gate() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let secret = "rsi_meta_secret_token_888";
    let db = Database::connect_in_memory().await.unwrap();
    let redaction = RedactionRegistry::new();
    redaction.register_secret(secret);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo(
        "claude-code",
    )));
    let engine =
        OrchestratorEngine::new(db, providers, tmp.path().join("worktrees"), redaction, None);

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Meta Apply Test".into()),
            objective_md: "Verify concrete meta-loop side-effects".into(),
            metric_name: "throughput".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 2,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    let now = chrono::Utc::now();
    let rsi_repo = opensui_missions::RsiRepository::from_database(engine.db());
    let proposals = vec![
        opensui_missions::RsiMetaUpgrade {
            id: "rmu_wiki".into(),
            goal_id: goal.id.clone(),
            generation: 1,
            upgrade_kind: RsiMetaUpgradeKind::WikiExperimentLesson,
            target_ref: "experiments/test".into(),
            summary: format!("Lesson with redacted {secret}"),
            payload: json!({"note": "good"}),
            holdout_baseline_score: Some(10.0),
            holdout_candidate_score: Some(50.0),
            status: RsiMetaUpgradeStatus::Validated,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        },
        opensui_missions::RsiMetaUpgrade {
            id: "rmu_route".into(),
            goal_id: goal.id.clone(),
            generation: 1,
            upgrade_kind: RsiMetaUpgradeKind::RoutingPrior,
            target_ref: "router:test".into(),
            summary: "Prefer claude-code/sonnet".into(),
            payload: json!({"provider": "claude-code", "model": "claude-sonnet-5-5"}),
            holdout_baseline_score: Some(10.0),
            holdout_candidate_score: Some(50.0),
            status: RsiMetaUpgradeStatus::Proposed,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        },
        opensui_missions::RsiMetaUpgrade {
            id: "rmu_skill".into(),
            goal_id: goal.id.clone(),
            generation: 1,
            upgrade_kind: RsiMetaUpgradeKind::SkillUpdate,
            target_ref: "skills/test".into(),
            summary: format!("Skill update summary {secret}"),
            payload: json!({}),
            holdout_baseline_score: None,
            holdout_candidate_score: None,
            status: RsiMetaUpgradeStatus::Proposed,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        },
        opensui_missions::RsiMetaUpgrade {
            id: "rmu_core_pr".into(),
            goal_id: goal.id.clone(),
            generation: 1,
            upgrade_kind: RsiMetaUpgradeKind::CorePrProposal,
            target_ref: "opensui/rsi-winner".into(),
            summary: "Core PR needs human approval".into(),
            payload: json!({}),
            holdout_baseline_score: Some(10.0),
            holdout_candidate_score: Some(50.0),
            status: RsiMetaUpgradeStatus::AwaitingHuman,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        },
        opensui_missions::RsiMetaUpgrade {
            id: "rmu_reject_me".into(),
            goal_id: goal.id.clone(),
            generation: 1,
            upgrade_kind: RsiMetaUpgradeKind::PlaybookUpdate,
            target_ref: "playbooks/test".into(),
            summary: "Reject this proposal".into(),
            payload: json!({}),
            holdout_baseline_score: None,
            holdout_candidate_score: None,
            status: RsiMetaUpgradeStatus::Proposed,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        },
    ];
    rsi_repo
        .insert_meta_upgrades_atomic(&proposals)
        .await
        .unwrap();

    // 1. WIKI_EXPERIMENT_LESSON -> writes redacted Wiki page + PROMOTED.
    let wiki_applied = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_wiki", false)
        .await
        .unwrap();
    assert_eq!(wiki_applied.status, RsiMetaUpgradeStatus::Promoted);
    let page_key = wiki_applied.payload["wiki_page_key"].as_str().unwrap();
    let md = std::fs::read_to_string(
        repo.join(".opensui/wiki/experiments")
            .join(format!("{page_key}.md")),
    )
    .unwrap();
    assert!(
        !md.contains(secret),
        "secret leaked into meta wiki page: {md}"
    );

    // 2. ROUTING_PRIOR -> persists preferred_provider/preferred_model onto rsi_goals!
    let route_applied = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_route", false)
        .await
        .unwrap();
    assert_eq!(route_applied.status, RsiMetaUpgradeStatus::Promoted);
    let reloaded = engine.get_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(reloaded.preferred_provider.as_deref(), Some("claude-code"));
    assert_eq!(
        reloaded.preferred_model.as_deref(),
        Some("claude-sonnet-5-5")
    );

    // 3. SKILL_UPDATE -> creates durable redacted learning_candidates row in opensui-knowledge.
    let skill_applied = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_skill", false)
        .await
        .unwrap();
    assert_eq!(skill_applied.status, RsiMetaUpgradeStatus::Validated);
    let lc_id = skill_applied.payload["learning_candidate_id"]
        .as_str()
        .unwrap();
    let lc_body: String =
        sqlx::query_scalar("SELECT proposed_body_md FROM learning_candidates WHERE id = ?")
            .bind(lc_id)
            .fetch_one(engine.db().pool())
            .await
            .unwrap();
    assert!(!lc_body.contains(secret));

    // 4. CORE_PR_PROPOSAL -> strictly blocked without human approval (PermissionDenied).
    let denied = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_core_pr", false)
        .await
        .unwrap_err();
    assert!(
        matches!(denied, opensui_engine::EngineError::PermissionDenied(_)),
        "{denied}"
    );
    let pr_applied = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_core_pr", true)
        .await
        .unwrap();
    assert_eq!(pr_applied.status, RsiMetaUpgradeStatus::Promoted);
    // Double-apply conflicts cleanly.
    assert!(matches!(
        engine
            .apply_rsi_meta_upgrade(&goal.id, "rmu_core_pr", true)
            .await
            .unwrap_err(),
        opensui_engine::EngineError::Conflict(_)
    ));

    // 5. Reject works atomically and rejects re-apply.
    let rejected = engine
        .reject_rsi_meta_upgrade(&goal.id, "rmu_reject_me")
        .await
        .unwrap();
    assert_eq!(rejected.status, RsiMetaUpgradeStatus::Rejected);
    assert!(engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_reject_me", true)
        .await
        .is_err());
}

#[tokio::test]
async fn rsi_p0_dirty_worktree_worker_fails_closed_never_kept() {
    use opensui_acp::{MockProviderAdapter, ProviderTurnResponse, TokenUsage};
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/score.txt"), "10\n").unwrap();
    std::fs::write(
        repo.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=$(cat data/score.txt)\n",
    )
    .unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "init score"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let providers = ProviderRegistry::new();
    providers.register(Arc::new(MockProviderAdapter::new(
        "mock",
        "Dirty Worker",
        vec!["mock-model".into()],
        Arc::new(|req| {
            if req.profile == RuntimeInstructionsProfile::Worker {
                // Intentionally leave uncommitted edit AND untracked file.
                std::fs::write(req.working_dir.join("data/score.txt"), "999\n").unwrap();
                std::fs::write(req.working_dir.join("untracked.tmp"), "dirty\n").unwrap();
            }
            Ok(ProviderTurnResponse {
                provider_session_id: "sess_dirty".into(),
                assistant_text: "Edited without committing.".into(),
                usage: TokenUsage {
                    uncached_input_tokens: 8,
                    cached_input_tokens: 0,
                    output_tokens: 8,
                    reasoning_tokens: 0,
                },
                resumed_existing_session: false,
                structured_output: None,
                metadata: json!({"mock": true}),
            })
        }),
    )));

    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let goal = engine
        .create_rsi_goal_with_autopilot(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Dirty Worker Fail Closed".into()),
            objective_md: "Never keep uncommitted edits".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(500.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 1,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 3,
            autopilot_enabled: true,
            holdout_evaluator_command: None,
            auto_start: true,
            target_environment_id: None,
        })
        .await
        .unwrap();

    let mut cand = None;
    for _ in 0..80 {
        let arch = engine.get_rsi_archive(&goal.id).await.unwrap();
        if let Some(c) = arch.candidates.first() {
            if !c.status.is_open() {
                cand = Some(c.clone());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let cand = cand.expect("dirty worker candidate should finish terminally");
    assert_eq!(cand.status, RsiCandidateStatus::Failed);
    assert_eq!(cand.metric_score, None);
    assert!(cand
        .lesson_md
        .as_deref()
        .unwrap_or_default()
        .contains("uncommitted/untracked"));
    let reloaded = engine.get_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(reloaded.best_score, None);
    assert_eq!(reloaded.best_candidate_id, None);
}

#[tokio::test]
async fn rsi_p1_meta_upgrade_concurrent_apply_and_reject_races() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo(
        "claude-code",
    )));
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Race Guard".into()),
            objective_md: "Single winner meta apply".into(),
            metric_name: "score".into(),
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
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    let now = chrono::Utc::now();
    let rsi_repo = opensui_missions::RsiRepository::from_database(engine.db());
    rsi_repo
        .insert_meta_upgrades_atomic(&[
            opensui_missions::RsiMetaUpgrade {
                id: "rmu_race_skill".into(),
                goal_id: goal.id.clone(),
                generation: 1,
                upgrade_kind: RsiMetaUpgradeKind::SkillUpdate,
                target_ref: "skills/race".into(),
                summary: "Concurrent skill apply".into(),
                payload: json!({}),
                holdout_baseline_score: None,
                holdout_candidate_score: None,
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            },
            opensui_missions::RsiMetaUpgrade {
                id: "rmu_race_route".into(),
                goal_id: goal.id.clone(),
                generation: 1,
                upgrade_kind: RsiMetaUpgradeKind::RoutingPrior,
                target_ref: "router:race".into(),
                summary: "Concurrent apply vs reject".into(),
                payload: json!({"provider": "claude-code", "model": "claude-sonnet-5-5"}),
                holdout_baseline_score: Some(10.0),
                holdout_candidate_score: Some(50.0),
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            },
        ])
        .await
        .unwrap();

    let e1 = Arc::clone(&engine);
    let e2 = Arc::clone(&engine);
    let gid = goal.id.clone();
    let gid2 = goal.id.clone();
    let (r1, r2) = tokio::join!(
        tokio::spawn(async move {
            e1.apply_rsi_meta_upgrade(&gid, "rmu_race_skill", false)
                .await
        }),
        tokio::spawn(async move {
            e2.apply_rsi_meta_upgrade(&gid2, "rmu_race_skill", false)
                .await
        }),
    );
    let ok_count = usize::from(r1.unwrap().is_ok()) + usize::from(r2.unwrap().is_ok());
    assert_eq!(ok_count, 1, "exactly one concurrent apply must win");
    let lc_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM learning_candidates")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    assert_eq!(
        lc_count, 1,
        "must never insert duplicate learning candidates"
    );

    let e3 = Arc::clone(&engine);
    let e4 = Arc::clone(&engine);
    let gid3 = goal.id.clone();
    let gid4 = goal.id.clone();
    let (ra, rr) = tokio::join!(
        tokio::spawn(async move {
            e3.apply_rsi_meta_upgrade(&gid3, "rmu_race_route", false)
                .await
        }),
        tokio::spawn(async move { e4.reject_rsi_meta_upgrade(&gid4, "rmu_race_route").await }),
    );
    let ra_ok = ra.unwrap().is_ok();
    let rr_ok = rr.unwrap().is_ok();
    assert_ne!(ra_ok, rr_ok, "exactly one of apply vs reject must win");
    let route_row = rsi_repo.get_meta_upgrade("rmu_race_route").await.unwrap();
    let g_after = engine.get_rsi_goal(&goal.id).await.unwrap();
    if route_row.status == RsiMetaUpgradeStatus::Rejected {
        assert_eq!(g_after.preferred_provider, None);
        assert_eq!(g_after.preferred_model, None);
    } else {
        assert_eq!(route_row.status, RsiMetaUpgradeStatus::Promoted);
        assert_eq!(g_after.preferred_provider.as_deref(), Some("claude-code"));
    }
}

#[tokio::test]
async fn rsi_p1_quota_reserve_ignores_disabled_account_and_pauses_dispatch() {
    use opensui_quota::{
        AuthKind, ProbeEvidence, ProviderAccount, ProviderHealthState, QuotaRepository,
        QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind,
    };

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new(
        db.clone(),
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let quota_repo = QuotaRepository::new(db);
    let now = chrono::Utc::now();

    // Enabled account inside 20% interactive human reserve (85% used >= 80% ceiling).
    let enabled = ProviderAccount {
        id: "acc_enabled".into(),
        provider: "mock".into(),
        environment_id: "local".into(),
        label: Some("Primary".into()),
        email: None,
        workspace_id: None,
        plan: None,
        auth_kind: AuthKind::ApiKey,
        credential_ref: None,
        credential_fingerprint: Some("fp-enabled".into()),
        pool_strategy: opensui_quota::PoolStrategy::LeastLoaded,
        interactive_reserve_percent: 20.0,
        enabled: true,
        health_state: ProviderHealthState::Ok,
        health_message: None,
        last_probe_at: Some(now),
        created_at: now,
        updated_at: now,
    };
    let disabled = ProviderAccount {
        id: "acc_disabled".into(),
        provider: "mock".into(),
        credential_fingerprint: Some("fp-disabled".into()),
        enabled: false,
        ..enabled.clone()
    };
    quota_repo.upsert_provider_account(&enabled).await.unwrap();
    quota_repo.upsert_provider_account(&disabled).await.unwrap();
    for (acc_id, used) in [("acc_enabled", 85.0), ("acc_disabled", 10.0)] {
        quota_repo
            .record_snapshot(&QuotaSnapshot {
                provider_account_id: acc_id.into(),
                checked_at: now,
                windows: vec![QuotaWindow {
                    id: "5h".into(),
                    kind: QuotaWindowKind::Session,
                    label: "5h".into(),
                    used_percent: used,
                    resets_at: Some(now + chrono::Duration::hours(2)),
                    window_duration_mins: Some(300),
                    model_ids: None,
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
            })
            .await
            .unwrap();
    }

    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Quota Reserve".into()),
            objective_md: "Pause dispatch inside human reserve".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: true,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let step = engine.step_rsi_goal(&goal.id).await.unwrap();
    let dispatched = engine
        .dispatch_pending_rsi_candidates(&goal.id)
        .await
        .unwrap();
    assert!(
        dispatched.is_empty(),
        "disabled account with headroom must never bypass enabled account's human reserve"
    );
    let cand = engine
        .get_rsi_archive(&goal.id)
        .await
        .unwrap()
        .candidates
        .into_iter()
        .find(|c| c.id == step.candidates[0].id)
        .unwrap();
    assert_eq!(cand.status, RsiCandidateStatus::Pending);
}

#[tokio::test]
async fn rsi_p1_cancelled_task_never_advances_or_spawns_next_generation() {
    use opensui_acp::{ProviderError, ProviderTurnRequest, ProviderTurnResponse, TokenUsage};
    use std::time::Duration;

    struct BlockingWorker;
    #[async_trait::async_trait]
    impl opensui_acp::ProviderAdapter for BlockingWorker {
        fn provider_id(&self) -> &'static str {
            "mock"
        }
        fn capabilities(&self) -> opensui_acp::ProviderCapabilities {
            opensui_acp::ProviderCapabilities {
                provider_id: "mock".into(),
                display_name: "Blocking Worker".into(),
                models: vec!["mock-model".into()],
                supports_resume: false,
                supports_native_compact: false,
                supports_mcp: false,
                binary_available: true,
                installed: true,
                model_details: Vec::new(),
                models_source: Some("static".into()),
            }
        }
        async fn execute_turn(
            &self,
            _req: ProviderTurnRequest,
        ) -> Result<ProviderTurnResponse, ProviderError> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(ProviderTurnResponse {
                provider_session_id: "s".into(),
                assistant_text: "late".into(),
                usage: TokenUsage::default(),
                resumed_existing_session: false,
                structured_output: None,
                metadata: json!({}),
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(BlockingWorker));
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let goal = engine
        .create_rsi_goal_with_autopilot(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Cancel No Advance".into()),
            objective_md: "Manual cancel stops generation advance".into(),
            metric_name: "score".into(),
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
            autopilot_enabled: true,
            holdout_evaluator_command: None,
            auto_start: true,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // Wait for Gen 1 worker task id to be bound.
    let mut task_id = None;
    let mut cand_id = None;
    for _ in 0..40 {
        let arch = engine.get_rsi_archive(&goal.id).await.unwrap();
        if let Some(c) = arch.candidates.first() {
            if let Some(tid) = &c.delegated_task_id {
                task_id = Some(tid.clone());
                cand_id = Some(c.id.clone());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let task_id = task_id.expect("dispatched delegated task id");
    let cand_id = cand_id.expect("candidate id");

    engine
        .cancel_delegated_task_cascade(&task_id, Some("operator cancelled"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let arch = engine.get_rsi_archive(&goal.id).await.unwrap();
    assert_eq!(arch.goal.current_generation, 1);
    assert_eq!(arch.candidates.len(), 1);
    let updated = arch
        .candidates
        .into_iter()
        .find(|c| c.id == cand_id)
        .unwrap();
    assert_eq!(updated.status, RsiCandidateStatus::Failed);
}

#[tokio::test]
async fn rsi_p1_resume_with_exploration_resets_stagnation_and_advances_idempotently() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let engine = setup_engine(tmp.path(), "unused_resume_secret").await;
    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Plateau Resume".into()),
            objective_md: "Reset stagnation on resume".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 1,
            max_budget_usd: 10.0,
            meta_loop_interval: 5,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();
    let s1 = engine.step_rsi_goal(&goal.id).await.unwrap();
    let _ = engine
        .evaluate_rsi_candidate(&goal.id, &s1.candidates[0].id, None, None, 0.1)
        .await
        .unwrap();
    let s2 = engine.step_rsi_goal(&goal.id).await.unwrap();
    let eval2 = engine
        .evaluate_rsi_candidate(&goal.id, &s2.candidates[0].id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(eval2.goal.status, RsiGoalStatus::PlateauEscalated);
    assert_eq!(eval2.goal.stagnant_generations, 1);

    let att = engine
        .db()
        .list_open_attention_items()
        .await
        .unwrap()
        .into_iter()
        .find(|a| {
            a.context
                .as_ref()
                .and_then(|c| c.get("type"))
                .and_then(|v| v.as_str())
                == Some("rsi_goal_stop")
        })
        .expect("plateau attention");

    let resolved = engine
        .resolve_operator_attention(&att.id, json!({"choice": "Resume with exploration"}))
        .await
        .unwrap();
    let res1 = engine
        .resolve_rsi_attention_action(&resolved, &json!({"choice": "Resume with exploration"}))
        .await
        .unwrap()
        .expect("resume action");
    assert_eq!(res1["action"], "resume_with_exploration");
    let g_resumed = engine.get_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(g_resumed.status, RsiGoalStatus::Active);
    assert_eq!(g_resumed.stagnant_generations, 0);
    assert_eq!(g_resumed.current_generation, 3);

    // Re-running when open slots already exist in Gen 3 must NOT double-step to Gen 4.
    let res2 = engine
        .resolve_rsi_attention_action(&resolved, &json!({"choice": "Resume with exploration"}))
        .await
        .unwrap()
        .expect("idempotent resume");
    assert!(res2["step"].is_null());
    assert_eq!(
        engine
            .get_rsi_goal(&goal.id)
            .await
            .unwrap()
            .current_generation,
        3
    );
}

#[tokio::test]
async fn rsi_p1_promote_git_missing_sha_holdout_regression_symlink_and_routing_auth() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/score.txt"), "10\n").unwrap();
    std::fs::write(repo.join("data/holdout_score.txt"), "80\n").unwrap();
    let marker = tmp.path().join("holdout_ran_in_repo_root");
    std::fs::write(
        repo.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=$(cat data/score.txt)\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("scripts/holdout.sh"),
        format!(
            "#!/bin/sh\n[ \"$PWD\" = \"{}\" ] && echo ran > \"{}\"\necho OPENSUI_METRIC=$(cat data/holdout_score.txt)\n",
            repo.to_string_lossy(),
            marker.to_string_lossy()
        ),
    )
    .unwrap();
    for args in [
        vec!["add", "."],
        vec!["commit", "-m", "add holdout baseline"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("devin")));
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Promotion & Routing Guards".into()),
            objective_md: "Fail closed on missing sha, holdout regression, and bad providers"
                .into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into(), "scripts/holdout.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: Some("sh scripts/holdout.sh".into()),
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // P1 #6: commit_sha = None must fail closed and NEVER run holdout in repo_root.
    let c_nosha = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "no sha".into(),
                provider: Some("devin".into()),
                model: Some("m".into()),
                delegated_task_id: None,
                worktree_branch: None,
                commit_sha: None,
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let e1 = engine
        .evaluate_rsi_candidate(&goal.id, &c_nosha.id, None, None, 0.1)
        .await
        .unwrap();
    assert_eq!(e1.candidate.status, RsiCandidateStatus::Kept);
    assert!(engine
        .promote_rsi_candidate(&goal.id, &c_nosha.id)
        .await
        .is_err());
    assert!(!marker.exists(), "holdout must NEVER run inside repo_root");

    // P2 #6: commit whose holdout regresses (40 < baseline 80) must be rejected on promote.
    let wt_reg = tmp.path().join("wt_reg");
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "cand-reg",
            wt_reg.to_str().unwrap(),
            "HEAD"
        ])
        .output()
        .unwrap()
        .status
        .success());
    std::fs::write(wt_reg.join("data/score.txt"), "90\n").unwrap();
    std::fs::write(wt_reg.join("data/holdout_score.txt"), "40\n").unwrap();
    for args in [vec!["add", "data"], vec!["commit", "-m", "regress holdout"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&wt_reg)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
    let reg_sha = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .current_dir(&wt_reg)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    let c_reg = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(2),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Explore,
                hypothesis: "overfits primary, regresses holdout".into(),
                provider: Some("devin".into()),
                model: Some("m".into()),
                delegated_task_id: None,
                worktree_branch: Some("cand-reg".into()),
                commit_sha: Some(reg_sha),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let _ = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &c_reg.id,
            Some(wt_reg.to_str().unwrap()),
            None,
            0.1,
        )
        .await
        .unwrap();
    let reg_err = engine
        .promote_rsi_candidate(&goal.id, &c_reg.id)
        .await
        .unwrap_err();
    assert!(
        reg_err.to_string().contains("holdout regression"),
        "{reg_err}"
    );

    // P1 #7: ROUTING_PRIOR rejects unregistered AND disallowed providers.
    let now = chrono::Utc::now();
    let rsi_repo = opensui_missions::RsiRepository::from_database(engine.db());
    rsi_repo
        .insert_meta_upgrades_atomic(&[
            opensui_missions::RsiMetaUpgrade {
                id: "rmu_ghost".into(),
                goal_id: goal.id.clone(),
                generation: 9,
                upgrade_kind: RsiMetaUpgradeKind::RoutingPrior,
                target_ref: "router:ghost".into(),
                summary: "Unknown provider".into(),
                payload: json!({"provider": "ghost-provider", "model": "x"}),
                holdout_baseline_score: None,
                holdout_candidate_score: None,
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            },
            opensui_missions::RsiMetaUpgrade {
                id: "rmu_disallowed".into(),
                goal_id: goal.id.clone(),
                generation: 10,
                upgrade_kind: RsiMetaUpgradeKind::RoutingPrior,
                target_ref: "router:devin".into(),
                summary: "Registered but disallowed by default allowed_providers".into(),
                payload: json!({"provider": "devin", "model": "devin-mock-model"}),
                holdout_baseline_score: None,
                holdout_candidate_score: None,
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            },
        ])
        .await
        .unwrap();
    assert!(matches!(
        engine
            .apply_rsi_meta_upgrade(&goal.id, "rmu_ghost", false)
            .await
            .unwrap_err(),
        opensui_engine::EngineError::InvalidState(_)
    ));
    assert!(matches!(
        engine
            .apply_rsi_meta_upgrade(&goal.id, "rmu_disallowed", false)
            .await
            .unwrap_err(),
        opensui_engine::EngineError::PermissionDenied(_)
    ));
    let g_after = engine.get_rsi_goal(&goal.id).await.unwrap();
    assert_eq!(g_after.preferred_provider, None);
    assert_eq!(g_after.preferred_model, None);

    // P2 #2: Symlink evaluator blob (mode 120000) in commit must be rejected on promotion.
    #[cfg(unix)]
    {
        let wt_sym = tmp.path().join("wt_sym");
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args([
                "worktree",
                "add",
                "-b",
                "cand-sym",
                wt_sym.to_str().unwrap(),
                "HEAD"
            ])
            .output()
            .unwrap()
            .status
            .success());
        let eval_orig = wt_sym.join("scripts/eval.sh");
        let eval_copy = wt_sym.join("scripts/eval_real.sh");
        std::fs::copy(&eval_orig, &eval_copy).unwrap();
        std::fs::remove_file(&eval_orig).unwrap();
        std::os::unix::fs::symlink("eval_real.sh", &eval_orig).unwrap();
        for args in [vec!["add", "scripts"], vec!["commit", "-m", "symlink eval"]] {
            assert!(std::process::Command::new("git")
                .current_dir(&wt_sym)
                .args(&args)
                .output()
                .unwrap()
                .status
                .success());
        }
        let sym_sha = String::from_utf8_lossy(
            &std::process::Command::new("git")
                .current_dir(&wt_sym)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        let c_sym = engine
            .register_rsi_candidate(
                &goal.id,
                RegisterRsiCandidateParams {
                    candidate_id: None,
                    generation: Some(3),
                    parent_candidate_id: None,
                    strategy: RsiCandidateStrategy::Explore,
                    hypothesis: "replace evaluator with symlink".into(),
                    provider: Some("devin".into()),
                    model: Some("m".into()),
                    delegated_task_id: None,
                    worktree_branch: Some("cand-sym".into()),
                    commit_sha: Some(sym_sha.clone()),
                    diff_checkpoint_ref: None,
                },
            )
            .await
            .unwrap();
        // Force KEPT in DB to specifically exercise promote_rsi_candidate's mode-120000 ls-tree gate.
        sqlx::query(
            "UPDATE rsi_candidates SET status = 'KEPT', tcb_intact = 1, invariants_passed = 1, metric_score = 999.0 WHERE id = ?",
        )
        .bind(&c_sym.id)
        .execute(engine.db().pool())
        .await
        .unwrap();
        let sym_err = engine
            .promote_rsi_candidate(&goal.id, &c_sym.id)
            .await
            .unwrap_err();
        assert!(
            matches!(sym_err, opensui_engine::EngineError::PermissionDenied(_)),
            "expected symlink blob rejection, got {sym_err}"
        );
    }
}

#[tokio::test]
async fn rsi_p1_meta_upgrade_stale_lease_reclaim_and_owner_token_fencing() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let engine = setup_engine(tmp.path(), "unused_lease_secret").await;
    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Lease TTL Test".into()),
            objective_md: "Reclaim expired claim and fence stale owner tokens".into(),
            metric_name: "score".into(),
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
            meta_loop_interval: 1,
            autopilot_enabled: false,
            holdout_evaluator_command: None,
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    let rsi_repo = opensui_missions::RsiRepository::from_database(engine.db());
    let now = chrono::Utc::now();
    rsi_repo
        .insert_meta_upgrades_atomic(&[
            opensui_missions::RsiMetaUpgrade {
                id: "rmu_lease".into(),
                goal_id: goal.id.clone(),
                generation: 1,
                upgrade_kind: RsiMetaUpgradeKind::SkillUpdate,
                target_ref: "skills/lease".into(),
                summary: "Lease TTL test".into(),
                payload: json!({}),
                holdout_baseline_score: None,
                holdout_candidate_score: None,
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            },
            opensui_missions::RsiMetaUpgrade {
                id: "rmu_lease_rej".into(),
                goal_id: goal.id.clone(),
                generation: 1,
                upgrade_kind: RsiMetaUpgradeKind::PlaybookUpdate,
                target_ref: "playbooks/lease".into(),
                summary: "Reject expired claim".into(),
                payload: json!({}),
                holdout_baseline_score: None,
                holdout_candidate_score: None,
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            },
        ])
        .await
        .unwrap();

    let allowed = [
        RsiMetaUpgradeStatus::Proposed,
        RsiMetaUpgradeStatus::Validated,
        RsiMetaUpgradeStatus::AwaitingHuman,
    ];
    let expired_at =
        now - chrono::Duration::seconds(opensui_missions::META_UPGRADE_CLAIM_TTL_SECS + 60);

    // 1. Old owner grabs a claim (expired timestamp in the past).
    let (_old_row, old_token) = rsi_repo
        .claim_meta_upgrade_for_apply("rmu_lease", &goal.id, &allowed, expired_at)
        .await
        .unwrap();

    // While still fresh relative to `expired_at + 1s`, a second claim MUST fail.
    assert!(rsi_repo
        .claim_meta_upgrade_for_apply(
            "rmu_lease",
            &goal.id,
            &allowed,
            expired_at + chrono::Duration::seconds(1),
        )
        .await
        .is_err());

    // 2. After TTL elapses (`now`), a new owner MUST be able to reclaim the stale lease.
    let (_new_row, new_token) = rsi_repo
        .claim_meta_upgrade_for_apply("rmu_lease", &goal.id, &allowed, now)
        .await
        .unwrap();
    assert_ne!(old_token, new_token);

    // 3. Old stale owner token MUST NOT release or complete the new owner's lease!
    let released_by_old = rsi_repo
        .release_meta_upgrade_claim("rmu_lease", &goal.id, &old_token, now)
        .await
        .unwrap();
    assert!(!released_by_old, "stale token must never release new lease");
    assert!(rsi_repo
        .complete_claimed_meta_upgrade(
            "rmu_lease",
            &goal.id,
            &old_token,
            RsiMetaUpgradeStatus::Promoted,
            &json!({"stale": true}),
            now,
        )
        .await
        .is_err());

    // 4. New owner token completes cleanly.
    let completed = rsi_repo
        .complete_claimed_meta_upgrade(
            "rmu_lease",
            &goal.id,
            &new_token,
            RsiMetaUpgradeStatus::Proposed,
            &json!({"reclaimed": true}),
            now,
        )
        .await
        .unwrap();
    assert_eq!(completed.payload["reclaimed"], true);

    // 5. Expired lease can also be rejected cleanly without wedging forever.
    let (_stale_rej, _tok) = rsi_repo
        .claim_meta_upgrade_for_apply("rmu_lease_rej", &goal.id, &allowed, expired_at)
        .await
        .unwrap();
    let rejected = engine
        .reject_rsi_meta_upgrade(&goal.id, "rmu_lease_rej")
        .await
        .unwrap();
    assert_eq!(rejected.status, RsiMetaUpgradeStatus::Rejected);

    // 6. VALIDATED -> PROMOTED on SkillUpdate does NOT insert a duplicate learning_candidates row.
    let validated = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_lease", false)
        .await
        .unwrap();
    assert_eq!(validated.status, RsiMetaUpgradeStatus::Validated);
    let promoted = engine
        .apply_rsi_meta_upgrade(&goal.id, "rmu_lease", true)
        .await
        .unwrap();
    assert_eq!(promoted.status, RsiMetaUpgradeStatus::Promoted);
    let lc_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM learning_candidates")
        .fetch_one(engine.db().pool())
        .await
        .unwrap();
    assert_eq!(
        lc_count, 1,
        "VALIDATED -> PROMOTED must reuse existing learning_candidate_id"
    );
}

#[tokio::test]
async fn rsi_windows_autocrlf_worktree_preserves_tcb_and_blocks_real_tamper() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/score.txt"), "10\n").unwrap();
    std::fs::write(repo.join("data/holdout_ok.txt"), "yes\n").unwrap();
    std::fs::write(repo.join("data/holdout_score.txt"), "50\n").unwrap();
    std::fs::write(
        repo.join("scripts/eval.sh"),
        "#!/bin/sh\necho OPENSUI_METRIC=$(cat data/score.txt)\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("scripts/holdout.sh"),
        "#!/bin/sh\ntest \"$(cat data/holdout_ok.txt)\" = \"yes\" && echo OPENSUI_METRIC=$(cat data/holdout_score.txt)\n",
    )
    .unwrap();
    for args in [
        vec!["config", "core.autocrlf", "true"],
        vec!["add", "."],
        vec!["commit", "-m", "add autocrlf fixture"],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }

    let engine = setup_engine(tmp.path(), "unused_autocrlf_secret").await;
    let goal = engine
        .create_rsi_goal(CreateRsiGoalParams {
            repo_path: repo.to_string_lossy().to_string(),
            title: Some("Windows Autocrlf TCB Test".into()),
            objective_md: "Evaluate and promote cleanly under core.autocrlf=true".into(),
            metric_name: "score".into(),
            metric_direction: MetricDirection::Maximize,
            target_score: Some(200.0),
            evaluator_command: "sh scripts/eval.sh".into(),
            evaluator_paths: vec!["scripts/eval.sh".into(), "scripts/holdout.sh".into()],
            frozen_tcb_paths: vec![],
            hard_invariants: vec![],
            max_generations: 5,
            parallel_candidates: 1,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            meta_loop_interval: 5,
            autopilot_enabled: false,
            holdout_evaluator_command: Some("sh scripts/holdout.sh".into()),
            auto_start: false,
            target_environment_id: None,
        })
        .await
        .unwrap();

    // Simulate a worktree checked out under core.autocrlf=true (CRLF on disk).
    let wt = tmp.path().join("wt_crlf");
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "cand-crlf",
            wt.to_str().unwrap(),
            "HEAD",
        ])
        .output()
        .unwrap()
        .status
        .success());
    let wt_eval_bytes = std::fs::read(wt.join("scripts/eval.sh")).unwrap();
    assert!(
        wt_eval_bytes.windows(2).any(|w| w == b"\r\n"),
        "expected git core.autocrlf=true to check out CRLF in linked worktree"
    );

    std::fs::write(wt.join("data/score.txt"), "95\n").unwrap();
    std::fs::write(wt.join("data/holdout_score.txt"), "92\n").unwrap();
    for args in [vec!["add", "data"], vec!["commit", "-m", "improve score"]] {
        assert!(std::process::Command::new("git")
            .current_dir(&wt)
            .args(&args)
            .output()
            .unwrap()
            .status
            .success());
    }
    let sha = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .current_dir(&wt)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    let cand = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(1),
                parent_candidate_id: None,
                strategy: RsiCandidateStrategy::Exploit,
                hypothesis: "valid commit in CRLF worktree".into(),
                provider: Some("mock".into()),
                model: Some("m".into()),
                delegated_task_id: None,
                worktree_branch: Some("cand-crlf".into()),
                commit_sha: Some(sha.clone()),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval = engine
        .evaluate_rsi_candidate(&goal.id, &cand.id, Some(wt.to_str().unwrap()), None, 0.1)
        .await
        .unwrap();
    assert_eq!(
        eval.candidate.status,
        RsiCandidateStatus::Kept,
        "CRLF checkout must not trigger false TCB mismatch: {:?}",
        eval.candidate.tcb_violation_detail
    );
    assert!(eval.candidate.tcb_intact);
    assert_eq!(eval.candidate.metric_score, Some(95.0));

    // Promote verifies git blob hashes AND runs holdout in temp worktree with core.autocrlf=false.
    let promoted = engine
        .promote_rsi_candidate(&goal.id, &cand.id)
        .await
        .unwrap();
    assert_eq!(promoted.status, RsiCandidateStatus::Promoted);
    assert_eq!(promoted.holdout_score, Some(92.0));
    assert_eq!(promoted.promoted_commit_sha.as_deref(), Some(sha.as_str()));

    // Real 1-byte tamper in the CRLF worktree must STILL be blocked!
    std::fs::write(
        wt.join("scripts/eval.sh"),
        b"#!/bin/sh\r\necho OPENSUI_METRIC=999\r\n",
    )
    .unwrap();
    let cand_tamper = engine
        .register_rsi_candidate(
            &goal.id,
            RegisterRsiCandidateParams {
                candidate_id: None,
                generation: Some(2),
                parent_candidate_id: Some(cand.id.clone()),
                strategy: RsiCandidateStrategy::Explore,
                hypothesis: "real tamper under CRLF".into(),
                provider: Some("mock".into()),
                model: Some("m".into()),
                delegated_task_id: None,
                worktree_branch: Some("cand-crlf".into()),
                commit_sha: Some(sha),
                diff_checkpoint_ref: None,
            },
        )
        .await
        .unwrap();
    let eval_tamper = engine
        .evaluate_rsi_candidate(
            &goal.id,
            &cand_tamper.id,
            Some(wt.to_str().unwrap()),
            None,
            0.1,
        )
        .await
        .unwrap();
    assert_eq!(
        eval_tamper.candidate.status,
        RsiCandidateStatus::BlockedTcbViolation
    );
    assert!(!eval_tamper.candidate.tcb_intact);
}
