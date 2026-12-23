use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use opensui_index::{
    LlmWikiManager, LlmWikiUpsertInput, RepoIndexer, WikiCategory, WikiSourceInput,
};
use opensui_missions::{
    compute_meta_loop_proposals, compute_pinned_hashes, compute_provider_efficiency, new_id,
    normalize_tcb_prefixes, parse_metric_score, rsi_short_id, select_next_generation_plan,
    verify_tcb_integrity, CandidateEvaluationCommit, CreateRsiGoalInput, EvaluationCommitResult,
    MetricDirection, MissionError, RecordRsiCandidateInput, RsiArchiveSnapshot, RsiCandidate,
    RsiCandidateStrategy, RsiGoal, RsiGoalStatus, RsiMetaUpgrade, RsiMetaUpgradeStatus,
    RsiRepository,
};
use opensui_protocol::{AttentionItem, AttentionKind, WsServerEvent};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::Command;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const MAX_CAPTURED_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_EVAL_TIMEOUT_SECS: u64 = 120;
const FORGED_EVAL_FIELDS: &[&str] = &[
    "metric_score",
    "invariants_passed",
    "tcb_intact",
    "tcb_violation_detail",
    "verifier_evidence",
    "status",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRsiGoalParams {
    pub repo_path: String,
    #[serde(default)]
    pub title: Option<String>,
    pub objective_md: String,
    pub metric_name: String,
    pub metric_direction: MetricDirection,
    #[serde(default)]
    pub target_score: Option<f64>,
    pub evaluator_command: String,
    pub evaluator_paths: Vec<String>,
    #[serde(default)]
    pub frozen_tcb_paths: Vec<String>,
    #[serde(default)]
    pub hard_invariants: Vec<String>,
    #[serde(default = "default_max_generations")]
    pub max_generations: u32,
    #[serde(default = "default_parallel_candidates")]
    pub parallel_candidates: u32,
    #[serde(default = "default_plateau_patience")]
    pub plateau_patience: u32,
    #[serde(default = "default_max_budget_usd")]
    pub max_budget_usd: f64,
    #[serde(default = "default_meta_loop_interval")]
    pub meta_loop_interval: u32,
}

fn default_max_generations() -> u32 {
    10
}
fn default_parallel_candidates() -> u32 {
    2
}
fn default_plateau_patience() -> u32 {
    3
}
fn default_max_budget_usd() -> f64 {
    10.0
}
fn default_meta_loop_interval() -> u32 {
    3
}

/// Caller-supplied metadata for registering an RSI candidate. Score/invariant/TCB fields
/// are strictly excluded so LLMs can never self-report verified results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRsiCandidateParams {
    #[serde(default)]
    pub candidate_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u32>,
    #[serde(default)]
    pub parent_candidate_id: Option<String>,
    #[serde(default = "default_strategy")]
    pub strategy: RsiCandidateStrategy,
    pub hypothesis: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub delegated_task_id: Option<String>,
    #[serde(default)]
    pub worktree_branch: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub diff_checkpoint_ref: Option<String>,
}

fn default_strategy() -> RsiCandidateStrategy {
    RsiCandidateStrategy::Exploit
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiStepResponse {
    pub goal: RsiGoal,
    pub plan: opensui_missions::ParentSelectionPlan,
    pub candidates: Vec<RsiCandidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention_item: Option<AttentionItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiEvaluateResponse {
    pub goal: RsiGoal,
    pub candidate: RsiCandidate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transitioned_goal_status: Option<RsiGoalStatus>,
    #[serde(default)]
    pub meta_upgrades_created: Vec<RsiMetaUpgrade>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention_item: Option<AttentionItem>,
    pub wiki_page_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wiki_sync_warning: Option<String>,
}

#[derive(Debug, Clone)]
struct SubprocessRun {
    command: String,
    passed: bool,
    exit_code: Option<i32>,
    timed_out: bool,
    raw_stdout: String,
    redacted_stdout: String,
    redacted_stderr: String,
}

/// Rejects any attempt by an LLM or untrusted API payload to self-report or forge evaluation truth.
pub fn reject_forged_evaluation_fields(body: &Value) -> EngineResult<()> {
    let Some(obj) = body.as_object() else {
        return Ok(());
    };
    for field in FORGED_EVAL_FIELDS {
        if obj.contains_key(*field) {
            return Err(EngineError::InvalidState(format!(
                "field '{field}' is control-plane-owned and cannot be supplied when registering a candidate"
            )));
        }
    }
    Ok(())
}

fn canonical_existing_repo(raw: &str) -> EngineResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Err(EngineError::InvalidState(
            "repo_path must point to an existing workspace directory".into(),
        ));
    }
    let path = Path::new(trimmed);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(EngineError::PermissionDenied(
            "repo_path may not contain parent-directory traversal".into(),
        ));
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| {
        EngineError::InvalidState("repo_path does not exist or cannot be canonicalized".into())
    })?;
    if !canonical.is_dir() || canonical.as_os_str() == "/" {
        return Err(EngineError::PermissionDenied(
            "repo_path must be a non-root directory".into(),
        ));
    }
    Ok(canonical)
}

fn authorize_eval_dir(
    repo_root: &Path,
    worktrees_dir: &Path,
    override_dir: Option<&str>,
) -> EngineResult<PathBuf> {
    let Some(raw) = override_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(repo_root.to_path_buf());
    };
    let path = Path::new(raw);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(EngineError::PermissionDenied(
            "worktree_path may not contain parent-directory traversal".into(),
        ));
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| {
        EngineError::InvalidState("worktree_path does not exist or cannot be canonicalized".into())
    })?;
    if !canonical.is_dir() {
        return Err(EngineError::InvalidState(
            "worktree_path must be a directory".into(),
        ));
    }
    let in_repo = canonical.starts_with(repo_root);
    let in_worktrees = std::fs::canonicalize(worktrees_dir)
        .ok()
        .is_some_and(|wt| canonical.starts_with(wt));
    if !in_repo && !in_worktrees {
        return Err(EngineError::PermissionDenied(
            "worktree_path escapes authorized repository and worktree roots".into(),
        ));
    }
    Ok(canonical)
}

fn truncate_utf8(bytes: &[u8], limit: usize) -> String {
    if bytes.len() <= limit {
        return String::from_utf8_lossy(bytes).to_string();
    }
    let slice = &bytes[..limit];
    format!("{}...[truncated]", String::from_utf8_lossy(slice))
}

async fn run_bounded_shell(
    cwd: &Path,
    cmd_str: &str,
    timeout: Duration,
    redaction: &opensui_vault::RedactionRegistry,
) -> SubprocessRun {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(cmd_str);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd_str);
        c
    };
    cmd.current_dir(cwd).kill_on_drop(true);
    let safe_cmd = redaction.redact_text(cmd_str);

    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(output)) => {
            let raw_stdout = truncate_utf8(&output.stdout, MAX_CAPTURED_OUTPUT_BYTES);
            let raw_stderr = truncate_utf8(&output.stderr, MAX_CAPTURED_OUTPUT_BYTES);
            SubprocessRun {
                command: safe_cmd,
                passed: output.status.success(),
                exit_code: output.status.code(),
                timed_out: false,
                redacted_stdout: redaction.redact_text(&raw_stdout),
                redacted_stderr: redaction.redact_text(&raw_stderr),
                raw_stdout,
            }
        }
        Ok(Err(err)) => SubprocessRun {
            command: safe_cmd,
            passed: false,
            exit_code: None,
            timed_out: false,
            raw_stdout: String::new(),
            redacted_stdout: String::new(),
            redacted_stderr: redaction.redact_text(&format!("spawn error: {err}")),
        },
        Err(_) => SubprocessRun {
            command: safe_cmd,
            passed: false,
            exit_code: None,
            timed_out: true,
            raw_stdout: String::new(),
            redacted_stdout: String::new(),
            redacted_stderr: format!("command timed out after {}s", timeout.as_secs()),
        },
    }
}

async fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(15),
        Command::new("git").current_dir(dir).args(args).output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

async fn collect_git_changed_files(repo_root: &Path, eval_dir: &Path) -> Vec<String> {
    let mut files = BTreeSet::new();
    // 1. Uncommitted, staged, and untracked files in eval_dir.
    if let Some(status) = git_output(eval_dir, &["status", "--porcelain", "-uall"]).await {
        for line in status.lines() {
            if line.len() < 4 {
                continue;
            }
            let path_part = line[3..].trim();
            // Handle rename lines `old -> new`.
            if let Some((_, rhs)) = path_part.split_once(" -> ") {
                files.insert(rhs.trim_matches('"').to_string());
            } else {
                files.insert(path_part.trim_matches('"').to_string());
            }
        }
    }
    // 2. When evaluating an isolated worktree, also diff committed changes against repo_root HEAD.
    if eval_dir != repo_root {
        if let Some(base_sha) = git_output(repo_root, &["rev-parse", "HEAD"]).await {
            let base_sha = base_sha.trim();
            if !base_sha.is_empty() {
                if let Some(diff) =
                    git_output(eval_dir, &["diff", "--name-only", &format!("{base_sha}...HEAD")])
                        .await
                {
                    for line in diff.lines() {
                        let p = line.trim();
                        if !p.is_empty() {
                            files.insert(p.to_string());
                        }
                    }
                }
            }
        }
    }
    files.into_iter().collect()
}

fn render_rsi_wiki_markdown(
    goal: &RsiGoal,
    candidates: &[RsiCandidate],
    meta_upgrades: &[RsiMetaUpgrade],
    latest_note: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("## Objective\n\n{}", goal.objective_md.trim()));
    lines.push(format!(
        "\n## Evaluator Contract\n\n- **Metric:** `{}` (`{}`)\n- **Target:** `{}`\n- **Status:** `{}`\n- **Current Generation:** `{}` / `{}`\n- **Best Score:** `{}`{}\n- **Budget:** `${:.2}` / `${:.2}`\n- **Stagnant Generations:** `{}` / `{}`\n- **Frozen TCB Prefixes:** {}",
        goal.metric_name,
        goal.metric_direction.as_str(),
        goal.target_score
            .map(|t| format!("{t:.4}"))
            .unwrap_or_else(|| "none".into()),
        goal.status.as_str(),
        goal.current_generation,
        goal.max_generations,
        goal.best_score
            .map(|b| format!("{b:.4}"))
            .unwrap_or_else(|| "none".into()),
        goal.best_candidate_id
            .as_deref()
            .map(|id| format!(" (`{id}`)"))
            .unwrap_or_default(),
        goal.spent_budget_usd,
        goal.max_budget_usd,
        goal.stagnant_generations,
        goal.plateau_patience,
        goal.frozen_tcb_paths
            .iter()
            .map(|p| format!("`{p}`"))
            .collect::<Vec<_>>()
            .join(", "),
    ));

    if let Some(note) = latest_note.map(str::trim).filter(|n| !n.is_empty()) {
        lines.push(format!("\n## Latest Update\n\n{note}"));
    }

    lines.push("\n## Experiment Lineage\n".to_string());
    if candidates.is_empty() {
        lines.push("_No candidates evaluated yet._".to_string());
    } else {
        lines.push(
            "| Gen | Candidate | Strategy | Provider/Model | Score | Status | Lesson |".to_string(),
        );
        lines.push("| --- | --- | --- | --- | --- | --- | --- |".to_string());
        for c in candidates {
            let score_s = c
                .metric_score
                .map(|s| format!("{s:.4}"))
                .unwrap_or_else(|| "—".into());
            let pm = format!(
                "{}/{}",
                c.provider.as_deref().unwrap_or("—"),
                c.model.as_deref().unwrap_or("—")
            );
            let lesson = c
                .lesson_md
                .as_deref()
                .or(c.tcb_violation_detail.as_deref())
                .unwrap_or(&c.hypothesis)
                .replace('\n', " ")
                .replace('|', "\\|");
            let truncated: String = lesson.chars().take(180).collect();
            lines.push(format!(
                "| {} | `{}` | `{}` | `{}` | {} | `{}` | {} |",
                c.generation,
                c.id,
                c.strategy.as_str(),
                pm,
                score_s,
                c.status.as_str(),
                truncated
            ));
        }
    }

    if !meta_upgrades.is_empty() {
        lines.push("\n## Outer Meta-Loop Proposals\n".to_string());
        for u in meta_upgrades {
            lines.push(format!(
                "- **Gen {} · `{}` (`{}`):** {} (`{}`)",
                u.generation,
                u.upgrade_kind.as_str(),
                u.status.as_str(),
                u.summary.replace('\n', " "),
                u.target_ref
            ));
        }
    }

    lines.join("\n")
}

impl OrchestratorEngine {
    pub(crate) fn rsi_repo(&self) -> RsiRepository {
        RsiRepository::from_database(self.db())
    }

    #[allow(clippy::too_many_arguments)]
    async fn raise_rsi_attention(
        &self,
        agent_id: &str,
        thread_id: Option<&str>,
        kind: AttentionKind,
        title: &str,
        summary: &str,
        options: &[String],
        context: Value,
    ) -> EngineResult<AttentionItem> {
        let safe_title = self.redaction().redact_text(title);
        let safe_summary = self.redaction().redact_text(summary);
        let safe_context = self.redaction().redact_json(&context);
        let item = self
            .db()
            .create_attention_item_with_context(
                agent_id,
                thread_id,
                None,
                kind,
                &safe_title,
                &safe_summary,
                options,
                Some(safe_context),
            )
            .await?;
        self.broadcast_ws(WsServerEvent::AttentionRaised { item: item.clone() });
        self.queue_attention_notifications(&item).await;
        Ok(item)
    }

    async fn sync_rsi_wiki_page(
        &self,
        goal: &RsiGoal,
        candidates: &[RsiCandidate],
        meta_upgrades: &[RsiMetaUpgrade],
        latest_note: Option<&str>,
    ) -> (String, Option<String>) {
        let page_key = format!("rsi-{}", rsi_short_id(&goal.id));
        let repo_root = Path::new(&goal.repo_path);
        let indexed = match RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, repo_root, None, self.redaction())
            .await
        {
            Ok(idx) => idx,
            Err(err) => {
                let msg = self.redaction().redact_text(&err.to_string());
                tracing::warn!(goal_id = %goal.id, error = %msg, "RSI wiki index unavailable");
                return (page_key, Some(msg));
            }
        };

        let body_md = self
            .redaction()
            .redact_text(&render_rsi_wiki_markdown(goal, candidates, meta_upgrades, latest_note));
        let title = self
            .redaction()
            .redact_text(&format!("RSI Experiment: {} ({})", goal.metric_name, rsi_short_id(&goal.id)));
        let purpose = self.redaction().redact_text(&format!(
            "Durable experiment log and lessons for RSI goal {} optimizing {} ({}).",
            goal.id,
            goal.metric_name,
            goal.metric_direction.as_str()
        ));
        let sources: Vec<WikiSourceInput> = goal
            .evaluator_paths
            .iter()
            .map(|p| WikiSourceInput {
                file_path: p.clone(),
                symbol_id: None,
                start_line: 1,
                end_line: None,
                citation_note: Some("pinned RSI evaluator".into()),
            })
            .collect();

        let thread_id = self
            .mission_repo
            .get_mission(&goal.mission_id)
            .await
            .ok()
            .and_then(|m| m.orchestrator_thread_id);

        match LlmWikiManager::new()
            .upsert_llm_page(
                &self.index_repo,
                &indexed.report.repo_index_id,
                repo_root,
                &indexed.report.head_sha,
                LlmWikiUpsertInput {
                    page_key: page_key.clone(),
                    title,
                    category: WikiCategory::Experiments,
                    purpose,
                    body_md,
                    tags: vec![
                        "rsi".into(),
                        "experiments".into(),
                        goal.metric_name.to_ascii_lowercase(),
                    ],
                    sources,
                    diagram_mermaid: None,
                    updated_by_thread_id: thread_id,
                },
                self.redaction(),
            )
            .await
        {
            Ok(_) => (page_key, None),
            Err(err) => {
                let msg = self.redaction().redact_text(&err.to_string());
                tracing::warn!(goal_id = %goal.id, error = %msg, "RSI wiki upsert failed");
                (page_key, Some(msg))
            }
        }
    }

    pub async fn create_rsi_goal(&self, params: CreateRsiGoalParams) -> EngineResult<RsiGoal> {
        let repo_root = canonical_existing_repo(&params.repo_path)?;
        let objective_md = params.objective_md.trim();
        let metric_name = params.metric_name.trim();
        let evaluator_command = params.evaluator_command.trim();
        if objective_md.is_empty() {
            return Err(EngineError::InvalidState(
                "objective_md cannot be empty".into(),
            ));
        }
        if metric_name.is_empty() {
            return Err(EngineError::InvalidState(
                "metric_name cannot be empty".into(),
            ));
        }
        if evaluator_command.is_empty() {
            return Err(EngineError::InvalidState(
                "evaluator_command cannot be empty".into(),
            ));
        }
        if !params.max_budget_usd.is_finite() || params.max_budget_usd <= 0.0 {
            return Err(EngineError::InvalidState(
                "max_budget_usd must be a finite number greater than 0".into(),
            ));
        }
        if let Some(target) = params.target_score {
            if !target.is_finite() {
                return Err(EngineError::InvalidState(
                    "target_score must be finite".into(),
                ));
            }
        }
        if params.evaluator_paths.is_empty() {
            return Err(EngineError::InvalidState(
                "evaluator_paths must pin at least one evaluator file for TCB integrity".into(),
            ));
        }

        // Fail closed if any evaluator path is missing, traverses upward, or is a symlink.
        let evaluator_hashes =
            compute_pinned_hashes(&repo_root, &params.evaluator_paths).map_err(EngineError::Mission)?;
        let evaluator_paths: Vec<String> = evaluator_hashes.keys().cloned().collect();
        let frozen_tcb_paths = normalize_tcb_prefixes(&params.frozen_tcb_paths);

        let max_generations = params.max_generations.clamp(1, 1000);
        let parallel_candidates = params.parallel_candidates.clamp(1, 16);
        let plateau_patience = params.plateau_patience.clamp(1, 100);
        let meta_loop_interval = params.meta_loop_interval.clamp(1, 100);

        let repo_path_str = repo_root.to_string_lossy().to_string();
        let safe_objective = self.redaction().redact_text(objective_md);
        let title = params
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("RSI: {metric_name}"));

        let mission_summary = self
            .create_mission_with_config(
                &title,
                "RECURSIVE_SELF_IMPROVEMENT",
                Some(&repo_path_str),
                Some(&safe_objective),
                Some(&json!({
                    "rsi": {
                        "metric_name": metric_name,
                        "metric_direction": params.metric_direction.as_str(),
                        "target_score": params.target_score,
                        "max_generations": max_generations,
                        "parallel_candidates": parallel_candidates,
                        "max_budget_usd": params.max_budget_usd,
                    }
                })),
            )
            .await?;

        let mission = self.mission_repo.get_mission(&mission_summary.id).await?;
        let goal_id = new_id("rsi");
        let safe_invariants: Vec<String> = params
            .hard_invariants
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| self.redaction().redact_text(s))
            .collect();

        let goal = self
            .rsi_repo()
            .insert_goal(
                &CreateRsiGoalInput {
                    id: goal_id,
                    mission_id: mission.id.clone(),
                    agent_id: mission.owner_agent_id.clone(),
                    repo_path: repo_path_str,
                    objective_md: safe_objective,
                    metric_name: self.redaction().redact_text(metric_name),
                    metric_direction: params.metric_direction,
                    target_score: params.target_score,
                    evaluator_command: evaluator_command.to_string(),
                    evaluator_paths,
                    evaluator_hashes,
                    frozen_tcb_paths,
                    hard_invariants: safe_invariants,
                    max_generations,
                    parallel_candidates,
                    plateau_patience,
                    max_budget_usd: params.max_budget_usd,
                    meta_loop_interval,
                },
                Utc::now(),
            )
            .await?;

        let _ = self
            .sync_rsi_wiki_page(
                &goal,
                &[],
                &[],
                Some("Goal contract initialized with pinned SHA-256 evaluator hashes and frozen TCB rules."),
            )
            .await;

        self.broadcast_ws(WsServerEvent::MissionUpdated {
            mission: serde_json::to_value(&mission)?,
        });
        Ok(goal)
    }

    pub async fn list_rsi_goals(&self) -> EngineResult<Vec<RsiGoal>> {
        Ok(self.rsi_repo().list_goals().await?)
    }

    pub async fn get_rsi_goal(&self, goal_id: &str) -> EngineResult<RsiGoal> {
        Ok(self.rsi_repo().get_goal(goal_id).await?)
    }

    pub async fn get_rsi_archive(&self, goal_id: &str) -> EngineResult<RsiArchiveSnapshot> {
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let candidates = repo.list_candidates_for_goal(goal_id).await?;
        let meta_upgrades = repo.list_meta_upgrades_for_goal(goal_id).await?;
        let provider_stats = compute_provider_efficiency(&candidates);
        let next_plan = select_next_generation_plan(&goal, &candidates);
        Ok(RsiArchiveSnapshot {
            goal,
            candidates,
            meta_upgrades,
            provider_stats,
            next_plan,
        })
    }

    pub async fn set_rsi_goal_paused(&self, goal_id: &str, paused: bool) -> EngineResult<RsiGoal> {
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let next = if paused {
            if matches!(goal.status, RsiGoalStatus::Active | RsiGoalStatus::PlateauEscalated) {
                RsiGoalStatus::Paused
            } else {
                return Err(EngineError::Conflict(format!(
                    "cannot pause RSI goal in status {}",
                    goal.status
                )));
            }
        } else if matches!(goal.status, RsiGoalStatus::Paused | RsiGoalStatus::PlateauEscalated) {
            RsiGoalStatus::Active
        } else {
            return Err(EngineError::Conflict(format!(
                "cannot resume RSI goal in status {}",
                goal.status
            )));
        };
        let updated = repo.update_goal_status(goal_id, next, Utc::now()).await?;
        if let Ok(mission) = self.mission_repo.get_mission(&updated.mission_id).await {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }
        Ok(updated)
    }

    pub async fn step_rsi_goal(&self, goal_id: &str) -> EngineResult<RsiStepResponse> {
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let candidates = repo.list_candidates_for_goal(goal_id).await?;
        let plan = select_next_generation_plan(&goal, &candidates);

        if plan.should_stop {
            let mut updated_goal = goal.clone();
            let mut attention_item = None;
            let stop_status = plan
                .stop_reason
                .as_deref()
                .and_then(|s| RsiGoalStatus::parse(s).ok());
            if goal.status == RsiGoalStatus::Active {
                if let Some(target_status) = stop_status {
                    updated_goal = repo
                        .update_goal_status(goal_id, target_status, Utc::now())
                        .await?;
                    attention_item = self
                        .maybe_emit_goal_stop_attention(&updated_goal, target_status)
                        .await?;
                }
            }
            return Ok(RsiStepResponse {
                goal: updated_goal,
                plan,
                candidates: Vec::new(),
                attention_item,
            });
        }

        let (updated_goal, created) = repo
            .advance_generation_and_create_slots(goal_id, &plan, Utc::now())
            .await?;
        if let Ok(mission) = self.mission_repo.get_mission(&updated_goal.mission_id).await {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }
        Ok(RsiStepResponse {
            goal: updated_goal,
            plan,
            candidates: created,
            attention_item: None,
        })
    }

    async fn maybe_emit_goal_stop_attention(
        &self,
        goal: &RsiGoal,
        status: RsiGoalStatus,
    ) -> EngineResult<Option<AttentionItem>> {
        let thread_id = self
            .mission_repo
            .get_mission(&goal.mission_id)
            .await
            .ok()
            .and_then(|m| m.orchestrator_thread_id);
        let (kind, title, summary, options) = match status {
            RsiGoalStatus::TargetReached => (
                AttentionKind::DiffApproval,
                format!("RSI target reached: {}", goal.metric_name),
                format!(
                    "Goal {} reached target {} with best score {} (candidate {}). Review and promote winner.",
                    goal.id,
                    goal.target_score.map(|v| format!("{v:.4}")).unwrap_or_default(),
                    goal.best_score.map(|v| format!("{v:.4}")).unwrap_or_else(|| "none".into()),
                    goal.best_candidate_id.as_deref().unwrap_or("none")
                ),
                vec!["Promote winner".into(), "Keep inspecting".into()],
            ),
            RsiGoalStatus::PlateauEscalated => (
                AttentionKind::ArchitectureQuestion,
                format!("RSI plateau escalated: {}", goal.metric_name),
                format!(
                    "Goal {} stalled for {} generation(s) (best score: {}). Adjust hypotheses, relax target, or stop.",
                    goal.id,
                    goal.stagnant_generations,
                    goal.best_score.map(|v| format!("{v:.4}")).unwrap_or_else(|| "none".into()),
                ),
                vec!["Resume with exploration".into(), "Pause goal".into()],
            ),
            RsiGoalStatus::BudgetExhausted => (
                AttentionKind::BuildBlocker,
                format!("RSI budget exhausted: {}", goal.metric_name),
                format!(
                    "Goal {} spent ${:.2} / ${:.2} (best score: {}). Review archive before allocating more budget.",
                    goal.id,
                    goal.spent_budget_usd,
                    goal.max_budget_usd,
                    goal.best_score.map(|v| format!("{v:.4}")).unwrap_or_else(|| "none".into()),
                ),
                vec!["Inspect archive".into(), "Promote winner".into()],
            ),
            _ => return Ok(None),
        };
        let item = self
            .raise_rsi_attention(
                &goal.agent_id,
                thread_id.as_deref(),
                kind,
                &title,
                &summary,
                &options,
                json!({
                    "type": "rsi_goal_status",
                    "goal_id": goal.id,
                    "status": status.as_str(),
                    "best_candidate_id": goal.best_candidate_id,
                    "best_score": goal.best_score,
                }),
            )
            .await?;
        Ok(Some(item))
    }

    pub async fn register_rsi_candidate(
        &self,
        goal_id: &str,
        params: RegisterRsiCandidateParams,
    ) -> EngineResult<RsiCandidate> {
        let hypothesis = params.hypothesis.trim();
        if hypothesis.is_empty() {
            return Err(EngineError::InvalidState(
                "hypothesis cannot be empty".into(),
            ));
        }
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let safe_hypothesis = self.redaction().redact_text(hypothesis);

        if let Some(parent_id) = params.parent_candidate_id.as_deref() {
            let parent = repo.get_candidate(parent_id).await?;
            if parent.goal_id != goal.id {
                return Err(EngineError::InvalidState(
                    "parent_candidate_id does not belong to this RSI goal".into(),
                ));
            }
        }

        if let Some(existing_id) = params.candidate_id.as_deref() {
            let existing = repo.get_candidate(existing_id).await?;
            if existing.goal_id != goal.id {
                return Err(EngineError::NotFound(format!(
                    "rsi candidate {existing_id} not found in goal {goal_id}"
                )));
            }
            if !existing.status.is_open() {
                return Err(EngineError::Conflict(format!(
                    "candidate {existing_id} is already finalized ({})",
                    existing.status
                )));
            }
            sqlx::query(
                r#"UPDATE rsi_candidates
                   SET strategy = ?,
                       hypothesis = ?,
                       parent_candidate_id = COALESCE(?, parent_candidate_id),
                       provider = COALESCE(?, provider),
                       model = COALESCE(?, model),
                       delegated_task_id = COALESCE(?, delegated_task_id),
                       worktree_branch = COALESCE(?, worktree_branch),
                       commit_sha = COALESCE(?, commit_sha),
                       diff_checkpoint_ref = COALESCE(?, diff_checkpoint_ref),
                       status = 'RUNNING'
                   WHERE id = ? AND goal_id = ?"#,
            )
            .bind(params.strategy.as_str())
            .bind(&safe_hypothesis)
            .bind(&params.parent_candidate_id)
            .bind(params.provider.as_deref())
            .bind(params.model.as_deref())
            .bind(params.delegated_task_id.as_deref())
            .bind(params.worktree_branch.as_deref())
            .bind(params.commit_sha.as_deref())
            .bind(params.diff_checkpoint_ref.as_deref())
            .bind(existing_id)
            .bind(goal_id)
            .execute(self.db().pool())
            .await?;
            return Ok(repo.get_candidate(existing_id).await?);
        }

        let generation = params
            .generation
            .unwrap_or_else(|| goal.current_generation.max(1));
        let candidate = repo
            .insert_candidate(
                &RecordRsiCandidateInput {
                    id: new_id("rsc"),
                    goal_id: goal.id,
                    generation,
                    parent_candidate_id: params.parent_candidate_id,
                    strategy: params.strategy,
                    hypothesis: safe_hypothesis,
                    provider: params.provider,
                    model: params.model,
                    delegated_task_id: params.delegated_task_id,
                    worktree_branch: params.worktree_branch,
                    commit_sha: params.commit_sha,
                    diff_checkpoint_ref: params.diff_checkpoint_ref,
                },
                Utc::now(),
            )
            .await?;
        Ok(candidate)
    }

    pub async fn evaluate_rsi_candidate(
        &self,
        goal_id: &str,
        candidate_id: &str,
        eval_dir_override: Option<&str>,
        changed_files_override: Option<Vec<String>>,
        cost_usd: f64,
    ) -> EngineResult<RsiEvaluateResponse> {
        if !cost_usd.is_finite() || cost_usd < 0.0 {
            return Err(EngineError::InvalidState(
                "cost_usd must be a finite non-negative number".into(),
            ));
        }

        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let candidate = repo.get_candidate(candidate_id).await?;
        if candidate.goal_id != goal.id {
            return Err(EngineError::NotFound(format!(
                "rsi candidate {candidate_id} not found in goal {goal_id}"
            )));
        }
        if !candidate.status.is_open() {
            return Err(EngineError::Conflict(format!(
                "rsi candidate {candidate_id} is already finalized ({})",
                candidate.status
            )));
        }

        let repo_root = canonical_existing_repo(&goal.repo_path)?;
        let eval_dir = authorize_eval_dir(&repo_root, self.worktrees_base_dir(), eval_dir_override)?;

        // Enter EVALUATING before launching subprocesses so concurrent calls conflict cleanly.
        repo.mark_candidate_evaluating(candidate_id).await?;

        // Always combine git-detected changed files with any caller-supplied list so an untrusted
        // caller cannot hide TCB mutations by passing `changed_files: []`.
        let mut combined_changed: BTreeSet<String> =
            collect_git_changed_files(&repo_root, &eval_dir)
                .await
                .into_iter()
                .collect();
        if let Some(extra) = changed_files_override {
            for f in extra {
                let trimmed = f.trim();
                if !trimmed.is_empty() {
                    combined_changed.insert(trimmed.to_string());
                }
            }
        }
        let changed_list: Vec<String> = combined_changed.into_iter().collect();

        let timeout = Duration::from_secs(DEFAULT_EVAL_TIMEOUT_SECS);
        let pre_tcb = verify_tcb_integrity(
            &eval_dir,
            &goal.evaluator_hashes,
            &goal.frozen_tcb_paths,
            &changed_list,
        );

        let mut invariant_results = Vec::new();
        let mut invariants_passed = false;
        let mut evaluator_succeeded = false;
        let mut metric_score: Option<f64> = None;
        let mut evaluator_evidence_obj = json!({});
        let final_tcb;

        if !pre_tcb.intact {
            // Fail closed BEFORE executing any potentially tampered evaluator or invariant script.
            final_tcb = pre_tcb;
            evaluator_evidence_obj = json!({
                "stage": "pre_eval_tcb_check",
                "changed_files": changed_list,
                "tcb_violations": final_tcb.violations,
            });
        } else {
            // Run hard invariants outside any SQLite transaction.
            let mut all_inv_ok = true;
            for inv_cmd in &goal.hard_invariants {
                let run = run_bounded_shell(&eval_dir, inv_cmd, timeout, self.redaction()).await;
                if !run.passed {
                    all_inv_ok = false;
                }
                invariant_results.push(json!({
                    "command": run.command,
                    "passed": run.passed,
                    "exit_code": run.exit_code,
                    "timed_out": run.timed_out,
                    "stdout": run.redacted_stdout,
                    "stderr": run.redacted_stderr,
                }));
                if !run.passed {
                    break;
                }
            }
            invariants_passed = all_inv_ok;

            // Run pinned evaluator command outside any SQLite transaction.
            let eval_run =
                run_bounded_shell(&eval_dir, &goal.evaluator_command, timeout, self.redaction())
                    .await;
            evaluator_succeeded = eval_run.passed;
            if eval_run.passed {
                metric_score = parse_metric_score(&eval_run.raw_stdout);
            }

            // Re-verify TCB integrity AFTER running commands to catch self-modifying evaluators.
            let mut post_changed: BTreeSet<String> = changed_list.iter().cloned().collect();
            for f in collect_git_changed_files(&repo_root, &eval_dir).await {
                post_changed.insert(f);
            }
            let post_changed_list: Vec<String> = post_changed.into_iter().collect();
            final_tcb = verify_tcb_integrity(
                &eval_dir,
                &goal.evaluator_hashes,
                &goal.frozen_tcb_paths,
                &post_changed_list,
            );

            evaluator_evidence_obj = json!({
                "stage": if final_tcb.intact { "completed" } else { "post_eval_tcb_check" },
                "changed_files": post_changed_list,
                "invariants_passed": invariants_passed,
                "invariants": invariant_results,
                "evaluator": {
                    "passed": eval_run.passed,
                    "exit_code": eval_run.exit_code,
                    "timed_out": eval_run.timed_out,
                    "stdout": eval_run.redacted_stdout,
                    "stderr": eval_run.redacted_stderr,
                },
                "parsed_metric_score": if final_tcb.intact { metric_score } else { None },
                "tcb_intact": final_tcb.intact,
                "tcb_violations": final_tcb.violations,
            });
        }

        let tcb_violation_detail = if final_tcb.intact {
            None
        } else {
            Some(self.redaction().redact_text(&final_tcb.violations.join("; ")))
        };

        let lesson_raw = if !final_tcb.intact {
            format!(
                "BLOCKED_TCB_VIOLATION: {}",
                final_tcb.violations.join("; ")
            )
        } else if !evaluator_succeeded || metric_score.is_none() {
            format!(
                "FAILED evaluator for hypothesis '{}' (no finite metric score).",
                candidate.hypothesis
            )
        } else if !invariants_passed {
            format!(
                "DISCARDED: metric {}={:.4} rejected because hard invariants failed.",
                goal.metric_name,
                metric_score.unwrap_or(0.0)
            )
        } else {
            format!(
                "Evaluated '{}' -> {}={:.4} (prior best: {}).",
                candidate.hypothesis,
                goal.metric_name,
                metric_score.unwrap_or(0.0),
                goal.best_score
                    .map(|b| format!("{b:.4}"))
                    .unwrap_or_else(|| "none".into())
            )
        };
        let safe_lesson = self.redaction().redact_text(&lesson_raw);
        let safe_evidence = self.redaction().redact_json(&evaluator_evidence_obj);

        let EvaluationCommitResult {
            goal: updated_goal,
            candidate: updated_candidate,
            transitioned_goal_status,
        } = repo
            .commit_candidate_evaluation(
                &CandidateEvaluationCommit {
                    candidate_id: candidate_id.to_string(),
                    goal_id: goal_id.to_string(),
                    evaluator_succeeded,
                    metric_score,
                    invariants_passed,
                    tcb_intact: final_tcb.intact,
                    tcb_violation_detail,
                    verifier_evidence: safe_evidence,
                    lesson_md: Some(safe_lesson.clone()),
                    cost_usd,
                },
                Utc::now(),
            )
            .await?;

        let mut attention_item = if let Some(new_status) = transitioned_goal_status {
            self.maybe_emit_goal_stop_attention(&updated_goal, new_status)
                .await?
        } else {
            None
        };

        // Outer Meta-Loop: run once when a scheduled generation finishes all its candidates.
        let mut candidates = repo.list_candidates_for_goal(goal_id).await?;
        let mut meta_upgrades_created = Vec::new();
        let gen_num = updated_candidate.generation;
        let open_in_gen = candidates
            .iter()
            .any(|c| c.generation == gen_num && c.status.is_open());
        if gen_num > 0
            && !open_in_gen
            && gen_num % updated_goal.meta_loop_interval == 0
            && !repo.has_meta_upgrades_for_generation(goal_id, gen_num).await?
        {
            let proposals = compute_meta_loop_proposals(&updated_goal, &candidates, gen_num);
            let thread_id = self
                .mission_repo
                .get_mission(&updated_goal.mission_id)
                .await
                .ok()
                .and_then(|m| m.orchestrator_thread_id);
            for mut proposal in proposals {
                proposal.summary = self.redaction().redact_text(&proposal.summary);
                proposal.payload = self.redaction().redact_json(&proposal.payload);
                repo.insert_meta_upgrade(&proposal).await?;
                if proposal.status == RsiMetaUpgradeStatus::AwaitingHuman {
                    let raised = self
                        .raise_rsi_attention(
                            &updated_goal.agent_id,
                            thread_id.as_deref(),
                            AttentionKind::DiffApproval,
                            &format!("RSI Meta-Loop Proposal (Gen {gen_num}): {}", updated_goal.metric_name),
                            &proposal.summary,
                            &["Approve & promote".into(), "Reject proposal".into()],
                            json!({
                                "type": "rsi_meta_upgrade",
                                "goal_id": updated_goal.id,
                                "meta_upgrade_id": proposal.id,
                                "upgrade_kind": proposal.upgrade_kind.as_str(),
                                "target_ref": proposal.target_ref,
                            }),
                        )
                        .await?;
                    repo.update_meta_upgrade_attention(&proposal.id, &raised.id, Utc::now())
                        .await?;
                    proposal.attention_item_id = Some(raised.id.clone());
                    if attention_item.is_none() {
                        attention_item = Some(raised);
                    }
                }
                meta_upgrades_created.push(proposal);
            }
        }

        // Auto-ingest verified positive and negative experiment lessons into Phase 2 LLM Wiki.
        let all_meta = repo.list_meta_upgrades_for_goal(goal_id).await?;
        candidates.sort_by_key(|c| (c.generation, c.created_at));
        let (wiki_page_key, wiki_sync_warning) = self
            .sync_rsi_wiki_page(
                &updated_goal,
                &candidates,
                &all_meta,
                Some(&format!(
                    "Candidate `{}` (`{}`) finished: {}",
                    updated_candidate.id,
                    updated_candidate.status.as_str(),
                    safe_lesson
                )),
            )
            .await;

        if let Ok(mission) = self.mission_repo.get_mission(&updated_goal.mission_id).await {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }

        Ok(RsiEvaluateResponse {
            goal: updated_goal,
            candidate: updated_candidate,
            transitioned_goal_status,
            meta_upgrades_created,
            attention_item,
            wiki_page_key,
            wiki_sync_warning,
        })
    }

    pub async fn promote_rsi_candidate(
        &self,
        goal_id: &str,
        candidate_id: &str,
    ) -> EngineResult<RsiCandidate> {
        let repo = self.rsi_repo();
        let promoted = repo
            .promote_candidate(goal_id, candidate_id, Utc::now())
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?;
        let goal = repo.get_goal(goal_id).await?;
        let mut candidates = repo.list_candidates_for_goal(goal_id).await?;
        candidates.sort_by_key(|c| (c.generation, c.created_at));
        let meta = repo.list_meta_upgrades_for_goal(goal_id).await?;
        let _ = self
            .sync_rsi_wiki_page(
                &goal,
                &candidates,
                &meta,
                Some(&format!(
                    "Human promoted verified winner `{}` ({}={}).",
                    promoted.id,
                    goal.metric_name,
                    promoted
                        .metric_score
                        .map(|s| format!("{s:.4}"))
                        .unwrap_or_else(|| "none".into())
                )),
            )
            .await;
        if let Ok(mission) = self.mission_repo.get_mission(&goal.mission_id).await {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }
        Ok(promoted)
    }
}
