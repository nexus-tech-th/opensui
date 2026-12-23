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
