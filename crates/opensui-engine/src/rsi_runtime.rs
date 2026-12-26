use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use opensui_index::{
    LlmWikiManager, LlmWikiUpsertInput, RepoIndexer, WikiCategory, WikiSourceInput,
};
use opensui_knowledge::{
    LearningCandidateInput, LearningCandidateKind, LearningPipeline, RiskLevel, ScopeLevel,
};
use opensui_missions::{
    compute_meta_loop_proposals, compute_pinned_hashes, compute_provider_efficiency,
    is_strictly_better, new_id, parse_metric_score, rsi_short_id, select_next_generation_plan,
    validate_tcb_prefixes, verify_tcb_bytes_sha256, verify_tcb_integrity, AttemptStatus,
    CandidateEvaluationCommit, CreateRsiGoalInput, EvaluationCommitResult, MetricDirection,
    MissionError, RecordRsiCandidateInput, RsiArchiveSnapshot, RsiCandidate, RsiCandidateStatus,
    RsiCandidateStrategy, RsiGoal, RsiGoalStatus, RsiMetaUpgrade, RsiMetaUpgradeKind,
    RsiMetaUpgradeStatus, RsiRepository,
};
use opensui_protocol::{
    AttentionItem, AttentionKind, DelegateTaskRequest, DelegationMode, DelegationRole,
    IsolationMode, ModelTarget, WsServerEvent,
};
use opensui_quota::BudgetPolicy;
use opensui_router::{BudgetGuardEvaluator, PriorityClass};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::Command;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const MAX_CAPTURED_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_EVAL_TIMEOUT_SECS: u64 = 120;
const MAX_WIKI_PROMPT_EXCERPT_CHARS: usize = 2_400;
/// Git's well-known empty tree object SHA, used as the pinned base when a repo has 0 commits yet.
const EMPTY_TREE_SHA: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const FORGED_EVAL_FIELDS: &[&str] = &[
    "metric_score",
    "invariants_passed",
    "tcb_intact",
    "tcb_violation_detail",
    "verifier_evidence",
    "status",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    #[serde(default = "default_autopilot_enabled")]
    pub autopilot_enabled: bool,
    #[serde(default)]
    pub holdout_evaluator_command: Option<String>,
    #[serde(default)]
    pub target_environment_id: Option<String>,
    #[serde(default)]
    pub auto_start: bool,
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
fn default_autopilot_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsiAutopilotParams {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub kickoff: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiAutopilotResponse {
    pub goal: RsiGoal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stepped: Option<RsiStepResponse>,
    #[serde(default)]
    pub dispatched: Vec<RsiCandidate>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRsiMetaUpgradeParams {
    #[serde(default)]
    pub approved_by_human: bool,
}

/// Caller-supplied metadata for registering an RSI candidate. Score/invariant/TCB fields
/// are strictly excluded so LLMs can never self-report verified results.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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

/// Strictly parses an optional `cost_usd` JSON field. Absent or `null` defaults to `0.0`;
/// strings, booleans, negative numbers, `NaN`, and `Infinity` are rejected.
pub fn parse_optional_cost_usd(value: Option<&Value>) -> EngineResult<f64> {
    match value {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Number(num)) => {
            let parsed = num.as_f64().ok_or_else(|| {
                EngineError::InvalidState("cost_usd must be a finite non-negative number".into())
            })?;
            if !parsed.is_finite() || parsed < 0.0 {
                return Err(EngineError::InvalidState(
                    "cost_usd must be a finite non-negative number".into(),
                ));
            }
            Ok(parsed)
        }
        Some(_) => Err(EngineError::InvalidState(
            "cost_usd must be a finite non-negative number".into(),
        )),
    }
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

async fn git_common_dir(dir: &Path) -> Option<PathBuf> {
    let raw = git_output_strict(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
    .ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    };
    std::fs::canonicalize(abs).ok()
}

async fn git_show_toplevel(dir: &Path) -> Option<PathBuf> {
    let raw = git_output_strict(dir, &["rev-parse", "--show-toplevel"])
        .await
        .ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    std::fs::canonicalize(trimmed).ok()
}

async fn git_registered_worktrees(repo_root: &Path) -> Result<Vec<PathBuf>, String> {
    let bytes =
        git_output_bytes_strict(repo_root, &["worktree", "list", "--porcelain", "-z"]).await?;
    let mut worktrees = Vec::new();
    for entry in bytes.split(|b| *b == 0) {
        if let Some(raw_path) = entry.strip_prefix(b"worktree ") {
            if raw_path.is_empty() {
                continue;
            }
            #[cfg(unix)]
            let path = {
                use std::os::unix::ffi::OsStrExt;
                PathBuf::from(std::ffi::OsStr::from_bytes(raw_path))
            };
            #[cfg(not(unix))]
            let path = match std::str::from_utf8(raw_path) {
                Ok(s) => PathBuf::from(s),
                Err(_) => continue,
            };
            if let Ok(canon) = std::fs::canonicalize(&path) {
                worktrees.push(canon);
            }
        }
    }
    Ok(worktrees)
}

async fn authorize_eval_dir(
    repo_root: &Path,
    override_dir: Option<&str>,
    expected_branch: Option<&str>,
    expected_commit_sha: Option<&str>,
) -> EngineResult<PathBuf> {
    let repo_common = git_common_dir(repo_root).await;
    let eval_dir = match override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        None => repo_root.to_path_buf(),
        Some(raw) => {
            let path = Path::new(raw);
            if path.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(EngineError::PermissionDenied(
                    "worktree_path may not contain parent-directory traversal".into(),
                ));
            }
            let canonical = std::fs::canonicalize(path).map_err(|_| {
                EngineError::InvalidState(
                    "worktree_path does not exist or cannot be canonicalized".into(),
                )
            })?;
            if !canonical.is_dir() {
                return Err(EngineError::InvalidState(
                    "worktree_path must be a directory".into(),
                ));
            }
            if canonical == repo_root {
                canonical
            } else {
                // Disallow evaluating a parent directory strictly above repo_root (monorepo escape).
                if repo_root.starts_with(&canonical) {
                    return Err(EngineError::PermissionDenied(
                        "worktree_path may not be an ancestor directory of repo_path".into(),
                    ));
                }
                let Some(repo_common_dir) = repo_common.as_ref() else {
                    return Err(EngineError::PermissionDenied(
                        "non-git RSI goals only permit evaluating the canonical repo_path".into(),
                    ));
                };
                // Must be an exact registered worktree reported by `git worktree list --porcelain -z`
                // (blocks forged `.git` files containing `gitdir: <repo_root>/.git`!).
                let registered = git_registered_worktrees(repo_root).await.map_err(|e| {
                    EngineError::PermissionDenied(format!(
                        "failed to enumerate registered git worktrees: {e}"
                    ))
                })?;
                if !registered.contains(&canonical) {
                    return Err(EngineError::PermissionDenied(
                        "worktree_path is not a registered git worktree of repo_path".into(),
                    ));
                }
                // Defense in depth: also verify --show-toplevel and --git-common-dir.
                let Some(toplevel) = git_show_toplevel(&canonical).await else {
                    return Err(EngineError::PermissionDenied(
                        "worktree_path is not a valid git worktree".into(),
                    ));
                };
                if toplevel != canonical {
                    return Err(EngineError::PermissionDenied(
                        "worktree_path must point to the git worktree root, not a subdirectory"
                            .into(),
                    ));
                }
                let Some(eval_common_dir) = git_common_dir(&canonical).await else {
                    return Err(EngineError::PermissionDenied(
                        "cannot verify git common dir for worktree_path".into(),
                    ));
                };
                if &eval_common_dir != repo_common_dir {
                    return Err(EngineError::PermissionDenied(
                        "worktree_path belongs to a different git repository".into(),
                    ));
                }
                canonical
            }
        }
    };

    // Verify recorded candidate branch/commit match the actual checkout when specified.
    if let Some(branch) = expected_branch.map(str::trim).filter(|s| !s.is_empty()) {
        let actual = git_output_strict(&eval_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .map_err(|e| {
                EngineError::PermissionDenied(format!(
                    "failed to verify worktree branch against '{branch}': {e}"
                ))
            })?;
        if actual.trim() != branch {
            return Err(EngineError::PermissionDenied(format!(
                "worktree branch '{}' does not match registered candidate branch '{branch}'",
                actual.trim()
            )));
        }
    }
    if let Some(sha) = expected_commit_sha.map(str::trim).filter(|s| !s.is_empty()) {
        let actual = git_output_strict(&eval_dir, &["rev-parse", "HEAD"])
            .await
            .map_err(|e| {
                EngineError::PermissionDenied(format!(
                    "failed to verify HEAD commit against '{sha}': {e}"
                ))
            })?;
        let actual = actual.trim();
        let matches = actual.eq_ignore_ascii_case(sha)
            || (sha.len() >= 7
                && actual.len() >= sha.len()
                && actual[..sha.len()].eq_ignore_ascii_case(sha));
        if !matches {
            return Err(EngineError::PermissionDenied(format!(
                "worktree HEAD '{actual}' does not match registered candidate commit '{sha}'"
            )));
        }
    }

    Ok(eval_dir)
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

async fn git_output_bytes_strict(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = tokio::time::timeout(
        Duration::from_secs(15),
        Command::new("git").current_dir(dir).args(args).output(),
    )
    .await
    .map_err(|_| format!("git {} timed out", args.join(" ")))?
    .map_err(|e| format!("failed to spawn git {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "git {} exited with {:?}: {}",
            args.join(" "),
            out.status.code(),
            stderr.trim()
        ));
    }
    Ok(out.stdout)
}

async fn git_output_strict(dir: &Path, args: &[&str]) -> Result<String, String> {
    let bytes = git_output_bytes_strict(dir, args).await?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

fn parse_porcelain_z_paths(bytes: &[u8]) -> Vec<String> {
    let mut files = BTreeSet::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        // Porcelain v1 -z format: `XY <path>\0` (and for R/C: `XY <new>\0<old>\0`).
        let first = String::from_utf8_lossy(&entry[3..]).to_string();
        if !first.is_empty() {
            files.insert(first);
        }
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            if let Some(orig) = parts.next() {
                let second = String::from_utf8_lossy(orig).to_string();
                if !second.is_empty() {
                    files.insert(second);
                }
            }
        }
    }
    files.into_iter().collect()
}

fn parse_nul_paths(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect()
}

async fn collect_git_changed_files(
    eval_dir: &Path,
    base_commit_sha: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    let is_git = base_commit_sha.is_some() || git_common_dir(eval_dir).await.is_some();
    if !is_git {
        return Ok(Vec::new());
    }

    // 1. Uncommitted, staged, renamed/copied (both old & new paths), and untracked files.
    let status_bytes = git_output_bytes_strict(
        eval_dir,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-uall",
            "-z",
        ],
    )
    .await?;
    for p in parse_porcelain_z_paths(&status_bytes) {
        files.insert(p);
    }

    // 2. Compare HEAD against the immutable pinned base_commit_sha (catches committed TCB edits
    //    both inside isolated worktrees AND directly on repo_root!).
    if let Some(base_sha) = base_commit_sha.map(str::trim).filter(|s| !s.is_empty()) {
        // On an unborn repo (0 commits, base_sha == EMPTY_TREE_SHA), skip `diff base HEAD` only
        // while HEAD still does not exist; once an initial commit lands, diffing against
        // EMPTY_TREE_SHA catches every file introduced in that commit as well.
        let head_exists = base_sha != EMPTY_TREE_SHA
            || git_output_strict(eval_dir, &["rev-parse", "--verify", "HEAD"])
                .await
                .is_ok();
        if head_exists {
            let diff_bytes = git_output_bytes_strict(
                eval_dir,
                &[
                    "-c",
                    "core.quotePath=false",
                    "diff",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    base_sha,
                    "HEAD",
                ],
            )
            .await?;
            for p in parse_nul_paths(&diff_bytes) {
                files.insert(p);
            }
        }
    }
    Ok(files.into_iter().collect())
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
                .replace(['\r', '\n'], " ")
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
                u.summary.replace(['\r', '\n'], " "),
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

        let body_md = self.redaction().redact_text(&render_rsi_wiki_markdown(
            goal,
            candidates,
            meta_upgrades,
            latest_note,
        ));
        let title = self.redaction().redact_text(&format!(
            "RSI Experiment: {} ({})",
            goal.metric_name,
            rsi_short_id(&goal.id)
        ));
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

        // Fail closed: never persist raw registered secrets in evaluator_command or hard_invariants.
        if self.redaction().redact_text(evaluator_command) != evaluator_command {
            return Err(EngineError::InvalidState(
                "evaluator_command must not contain raw secrets; reference secrets via vault/environment instead".into(),
            ));
        }
        for inv in &params.hard_invariants {
            let trimmed_inv = inv.trim();
            if !trimmed_inv.is_empty() && self.redaction().redact_text(trimmed_inv) != trimmed_inv {
                return Err(EngineError::InvalidState(
                    "hard_invariants must not contain raw secrets; reference secrets via vault/environment instead".into(),
                ));
            }
        }
        let holdout_evaluator_command = params
            .holdout_evaluator_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(holdout_cmd) = holdout_evaluator_command.as_deref() {
            if self.redaction().redact_text(holdout_cmd) != holdout_cmd {
                return Err(EngineError::InvalidState(
                    "holdout_evaluator_command must not contain raw secrets; reference secrets via vault/environment instead".into(),
                ));
            }
        }

        // Fail closed if any evaluator path or frozen_tcb_paths entry is invalid or escaping.
        let evaluator_hashes = compute_pinned_hashes(&repo_root, &params.evaluator_paths)
            .map_err(EngineError::Mission)?;
        let evaluator_paths: Vec<String> = evaluator_hashes.keys().cloned().collect();
        let frozen_tcb_paths =
            validate_tcb_prefixes(&params.frozen_tcb_paths).map_err(EngineError::Mission)?;
        let base_commit_sha = if git_common_dir(&repo_root).await.is_some() {
            match git_output_strict(&repo_root, &["rev-parse", "HEAD"]).await {
                Ok(sha) if !sha.trim().is_empty() => Some(sha.trim().to_string()),
                _ => Some(EMPTY_TREE_SHA.to_string()),
            }
        } else {
            None
        };

        let max_generations = params.max_generations.clamp(1, 1000);
        let parallel_candidates = params.parallel_candidates.clamp(1, 16);
        let plateau_patience = params.plateau_patience.clamp(1, 100);
        let meta_loop_interval = params.meta_loop_interval.clamp(1, 100);

        let repo_path_str = repo_root.to_string_lossy().to_string();
        let safe_objective = self.redaction().redact_text(objective_md);
        let raw_title = params
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("RSI: {metric_name}"));
        let title = self.redaction().redact_text(&raw_title);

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
                    base_commit_sha,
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
                    autopilot_enabled: params.autopilot_enabled,
                    holdout_evaluator_command,
                    target_environment_id: params
                        .target_environment_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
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

    /// Creates an RSI goal and, when `autopilot_enabled && auto_start` is requested, immediately
    /// steps into Generation 1 and dispatches available worker slots (leaving them `PENDING`
    /// gracefully if no eligible provider or git HEAD is currently available).
    /// Returns any redacted kickoff warning alongside the created goal.
    pub async fn create_rsi_goal_with_autopilot_report(
        self: &Arc<Self>,
        params: CreateRsiGoalParams,
    ) -> EngineResult<(RsiGoal, Option<String>)> {
        let should_start = params.autopilot_enabled && params.auto_start;
        let goal = self.create_rsi_goal(params).await?;
        if should_start {
            let warning = match self.set_rsi_autopilot(&goal.id, true, true).await {
                Ok(_) => None,
                Err(err) => {
                    let safe = self.redaction().redact_text(&err.to_string());
                    tracing::warn!(
                        goal_id = %goal.id,
                        error = %safe,
                        "RSI auto-start kickoff failed after goal creation"
                    );
                    Some(safe)
                }
            };
            let refreshed = self.get_rsi_goal(&goal.id).await?;
            return Ok((refreshed, warning));
        }
        Ok((goal, None))
    }

    pub async fn create_rsi_goal_with_autopilot(
        self: &Arc<Self>,
        params: CreateRsiGoalParams,
    ) -> EngineResult<RsiGoal> {
        let (goal, _warning) = self.create_rsi_goal_with_autopilot_report(params).await?;
        Ok(goal)
    }

    /// Toggles 24/7 Auto-Pilot on a goal and optionally kicks off stepping + dispatching
    /// pending candidate slots into isolated Full-Session Child Workers.
    pub async fn set_rsi_autopilot(
        self: &Arc<Self>,
        goal_id: &str,
        enabled: bool,
        kickoff: bool,
    ) -> EngineResult<RsiAutopilotResponse> {
        let repo = self.rsi_repo();
        let goal = repo
            .set_goal_autopilot(goal_id, enabled, Utc::now())
            .await?;
        let mut stepped = None;
        let mut dispatched = Vec::new();
        if enabled && kickoff && goal.status == RsiGoalStatus::Active {
            let candidates = repo.list_candidates_for_goal(goal_id).await?;
            let open_in_current = candidates
                .iter()
                .any(|c| c.generation == goal.current_generation && c.status.is_open());
            if goal.current_generation == 0 || !open_in_current {
                let step = self.step_rsi_goal(goal_id).await?;
                let should_dispatch = !step.plan.should_stop && !step.candidates.is_empty();
                stepped = Some(step);
                if should_dispatch {
                    dispatched = self.dispatch_pending_rsi_candidates(goal_id).await?;
                }
            } else {
                dispatched = self.dispatch_pending_rsi_candidates(goal_id).await?;
            }
        }
        let refreshed = repo.get_goal(goal_id).await?;
        if let Ok(mission) = self.mission_repo.get_mission(&refreshed.mission_id).await {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }
        Ok(RsiAutopilotResponse {
            goal: refreshed,
            stepped,
            dispatched,
        })
    }

    async fn ensure_rsi_orchestrator_thread(&self, goal: &RsiGoal) -> EngineResult<String> {
        let mission = self.mission_repo.get_mission(&goal.mission_id).await?;
        if let Some(tid) = mission.orchestrator_thread_id {
            if let Ok(thread) = self.db().get_thread(&tid).await {
                if thread.repo_path.as_deref() == Some(goal.repo_path.as_str()) {
                    return Ok(tid);
                }
            }
        }
        let created = self
            .create_root_thread(
                &goal.agent_id,
                &format!("RSI orchestrator: {}", goal.metric_name),
                Some(&goal.repo_path),
            )
            .await?;
        let now_s = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE missions SET orchestrator_thread_id = ?, updated_at = ? WHERE id = ? AND orchestrator_thread_id IS NULL",
        )
        .bind(&created.id)
        .bind(&now_s)
        .bind(&goal.mission_id)
        .execute(self.db().pool())
        .await?;
        if res.rows_affected() == 1 {
            return Ok(created.id);
        }
        // Another caller raced to assign an orchestrator thread; return the winning thread.
        let reloaded = self.mission_repo.get_mission(&goal.mission_id).await?;
        Ok(reloaded.orchestrator_thread_id.unwrap_or(created.id))
    }

    async fn select_rsi_target(
        &self,
        goal: &RsiGoal,
        agent: &opensui_protocol::Agent,
        parent_thread: &opensui_protocol::Thread,
    ) -> Option<(String, String)> {
        let caps = self.providers().list_capabilities();
        if caps.is_empty() {
            return None;
        }
        let is_allowed = |provider: &str| {
            self.providers().get(provider).is_ok()
                && (agent.delegation_policy.allowed_providers.is_empty()
                    || agent
                        .delegation_policy
                        .allowed_providers
                        .iter()
                        .any(|p| p == provider))
        };

        if let (Some(pref_p), Some(pref_m)) = (
            goal.preferred_provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unspecified")),
            goal.preferred_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unspecified")),
        ) {
            if is_allowed(pref_p) {
                return Some((pref_p.to_string(), pref_m.to_string()));
            }
        }
        if is_allowed(&parent_thread.provider) {
            return Some((parent_thread.provider.clone(), parent_thread.model.clone()));
        }
        let fallback = caps.iter().find(|c| is_allowed(&c.provider_id))?;
        let model = fallback
            .models
            .first()
            .cloned()
            .unwrap_or_else(|| parent_thread.model.clone());
        Some((fallback.provider_id.clone(), model))
    }

    /// Returns `false` when quota DB errors occur or when enabled accounts exist for `provider`
    /// and none are admitted by `BudgetGuardEvaluator` for `PriorityClass::Background`.
    /// Providers with zero registered quota accounts (e.g. local/mock adapters) remain allowed.
    async fn rsi_provider_has_background_quota(&self, provider: &str, model: &str) -> bool {
        let accounts = match self
            .quota_repo
            .list_provider_accounts(Some(provider), true)
            .await
        {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(
                    provider = %provider,
                    error = %self.redaction().redact_text(&err.to_string()),
                    "RSI quota lookup failed; failing closed"
                );
                return false;
            }
        };
        if accounts.is_empty() {
            return true;
        }
        let policy = BudgetPolicy::default();
        let evaluator = BudgetGuardEvaluator;
        for account in &accounts {
            let latest = match self.quota_repo.latest_snapshot(&account.id).await {
                Ok(snap) => snap,
                Err(err) => {
                    tracing::warn!(
                        account_id = %account.id,
                        error = %self.redaction().redact_text(&err.to_string()),
                        "RSI quota snapshot lookup failed; skipping account"
                    );
                    continue;
                }
            };
            let decision = evaluator.evaluate(
                PriorityClass::BackgroundRoutine,
                &policy,
                account,
                latest.as_ref().map(|s| &s.snapshot),
                model,
                false,
            );
            if decision.admit {
                return true;
            }
        }
        false
    }

    async fn load_rsi_wiki_excerpt(&self, goal: &RsiGoal) -> String {
        let repo_root = PathBuf::from(&goal.repo_path);
        let short = rsi_short_id(&goal.id);
        let redaction = self.redaction().clone();
        tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let opensui_dir = repo_root.join(".opensui");
            let wiki_dir = opensui_dir.join("wiki");
            let exp_dir = wiki_dir.join("experiments");
            let file_path = exp_dir.join(format!("rsi-{short}.md"));
            // Reject symlinked wiki directories/files and special files (e.g. FIFOs).
            for (idx, p) in [&opensui_dir, &wiki_dir, &exp_dir, &file_path]
                .into_iter()
                .enumerate()
            {
                let Ok(meta) = std::fs::symlink_metadata(p) else {
                    return String::new();
                };
                if meta.file_type().is_symlink() {
                    return String::new();
                }
                if idx == 3 && !meta.is_file() {
                    return String::new();
                }
            }
            let Ok(canon_wiki) = std::fs::canonicalize(&wiki_dir) else {
                return String::new();
            };
            let Ok(canon_file) = std::fs::canonicalize(&file_path) else {
                return String::new();
            };
            if !canon_file.starts_with(&canon_wiki) {
                return String::new();
            }
            let Ok(file) = std::fs::File::open(&canon_file) else {
                return String::new();
            };
            let mut buf = Vec::new();
            if file
                .take(MAX_CAPTURED_OUTPUT_BYTES as u64)
                .read_to_end(&mut buf)
                .is_err()
            {
                return String::new();
            }
            let raw = String::from_utf8_lossy(&buf);
            let redacted = redaction.redact_text(&raw);
            let truncated: String = redacted
                .chars()
                .take(MAX_WIKI_PROMPT_EXCERPT_CHARS)
                .collect();
            if redacted.chars().count() > MAX_WIKI_PROMPT_EXCERPT_CHARS {
                format!("{truncated}\n...[truncated]")
            } else {
                truncated
            }
        })
        .await
        .unwrap_or_default()
    }

    fn build_rsi_worker_prompt(
        &self,
        goal: &RsiGoal,
        cand: &RsiCandidate,
        parent: Option<&RsiCandidate>,
        wiki_excerpt: &str,
    ) -> String {
        let mut sections = Vec::new();
        sections.push(format!(
            "RSI Candidate Worker — Goal `{}` (Generation {}, Candidate `{}`, Strategy `{}`).",
            goal.id,
            cand.generation,
            cand.id,
            cand.strategy.as_str()
        ));
        sections.push(format!("## Objective\n{}", goal.objective_md.trim()));
        sections.push(format!(
            "## Target Metric\n- Metric: `{}` ({})\n- Target: {}\n- Evaluator (read-only, run by control plane): `{}`",
            goal.metric_name,
            goal.metric_direction.as_str(),
            goal.target_score
                .map(|t| format!("{t:.4}"))
                .unwrap_or_else(|| "none".into()),
            goal.evaluator_command
        ));
        let strategy_guidance = match cand.strategy {
            RsiCandidateStrategy::Exploit => {
                "Refine and deepen the best verified ancestor cleanly; keep diffs small and measurable."
            }
            RsiCandidateStrategy::Explore => {
                "Explore a distinct, high-leverage alternative approach to escape local optima."
            }
            RsiCandidateStrategy::MetaUpgrade => {
                "Execute the scoped meta-upgrade hypothesis safely."
            }
        };
        sections.push(format!(
            "## Hypothesis & Guidance\n- Hypothesis: {}\n- Guidance: {strategy_guidance}",
            cand.hypothesis
        ));
        if let Some(p) = parent {
            sections.push(format!(
                "## Parent Ancestor\n- ID: `{}` (Gen {}, score: {})\n- Lesson: {}",
                p.id,
                p.generation,
                p.metric_score
                    .map(|s| format!("{s:.4}"))
                    .unwrap_or_else(|| "none".into()),
                p.lesson_md.as_deref().unwrap_or(&p.hypothesis)
            ));
        }
        let mut frozen = goal.frozen_tcb_paths.clone();
        for eval_p in &goal.evaluator_paths {
            frozen.push(eval_p.clone());
        }
        sections.push(format!(
            "## Immutable Frozen TCB Paths (DO NOT MODIFY)\n{}\n\nCommit your changes inside this isolated worktree branch before finishing. Do NOT touch evaluator scripts or frozen TCB directories.",
            frozen
                .iter()
                .map(|p| format!("- `{p}`"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
        if !wiki_excerpt.trim().is_empty() {
            sections.push(format!(
                "## Prior Experiment Lessons (LLM Wiki)\n{wiki_excerpt}"
            ));
        }
        self.redaction().redact_text(&sections.join("\n\n"))
    }

    /// Dispatches `PENDING` candidate slots in `goal.current_generation` into real isolated
    /// Full-Session Child Workers. Gracefully returns `Ok(vec![])` when auto-pilot is disabled,
    /// no provider is registered, quota is inside the interactive human reserve, or concurrency
    /// limits are reached.
    pub async fn dispatch_pending_rsi_candidates(
        self: &Arc<Self>,
        goal_id: &str,
    ) -> EngineResult<Vec<RsiCandidate>> {
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        if goal.status != RsiGoalStatus::Active || !goal.autopilot_enabled {
            return Ok(Vec::new());
        }
        let is_remote = goal
            .target_environment_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !is_remote && self.providers().list_capabilities().is_empty() {
            return Ok(Vec::new());
        }
        let repo_root_opt = if is_remote {
            None
        } else {
            let repo_root = canonical_existing_repo(&goal.repo_path)?;
            let has_git_head = git_output_strict(&repo_root, &["rev-parse", "--verify", "HEAD"])
                .await
                .is_ok();
            if !has_git_head {
                tracing::debug!(
                    goal_id = %goal.id,
                    "RSI auto-pilot skipping worktree dispatch because repository has no HEAD commit"
                );
                return Ok(Vec::new());
            }
            Some(repo_root)
        };

        let parent_thread_id = self.ensure_rsi_orchestrator_thread(&goal).await?;
        let parent_thread = self.db().get_thread(&parent_thread_id).await?;
        let agent = self.db().get_agent(&goal.agent_id).await?;

        let (provider, model) = if is_remote {
            let p = goal
                .preferred_provider
                .clone()
                .unwrap_or_else(|| parent_thread.provider.clone());
            let m = goal
                .preferred_model
                .clone()
                .unwrap_or_else(|| parent_thread.model.clone());
            (p, m)
        } else {
            let Some((provider, model)) =
                self.select_rsi_target(&goal, &agent, &parent_thread).await
            else {
                return Ok(Vec::new());
            };
            if !self
                .rsi_provider_has_background_quota(&provider, &model)
                .await
            {
                tracing::warn!(
                    goal_id = %goal.id,
                    provider = %provider,
                    model = %model,
                    "RSI auto-pilot paused dispatch: provider quota is within interactive human reserve"
                );
                return Ok(Vec::new());
            }
            (provider, model)
        };

        let active_children = self
            .db()
            .count_active_child_delegations(&parent_thread_id)
            .await?;
        let max_allowed = agent
            .delegation_policy
            .max_concurrent_children
            .min(goal.parallel_candidates);
        if active_children >= max_allowed {
            return Ok(Vec::new());
        }
        let slots_available = (max_allowed - active_children) as usize;

        let all_candidates = repo.list_candidates_for_goal(goal_id).await?;
        let mut pending: Vec<&RsiCandidate> = all_candidates
            .iter()
            .filter(|c| {
                c.generation == goal.current_generation && c.status == RsiCandidateStatus::Pending
            })
            .collect();
        pending.sort_by_key(|c| (c.created_at, c.id.clone()));
        pending.truncate(slots_available);
        if pending.is_empty() {
            return Ok(Vec::new());
        }

        let wiki_excerpt = self.load_rsi_wiki_excerpt(&goal).await;
        let mut dispatched = Vec::new();
        for cand in pending {
            let claimed = repo
                .claim_pending_candidate_for_dispatch(&cand.id, &goal.id)
                .await?;
            if !claimed {
                continue;
            }

            let parent_cand = cand
                .parent_candidate_id
                .as_deref()
                .and_then(|pid| all_candidates.iter().find(|c| c.id == pid));

            // Use parent's verified commit SHA when available and present in repo; else goal base SHA.
            let mut base_ref: Option<String> = None;
            if let Some(repo_root) = repo_root_opt.as_ref() {
                if let Some(p_sha) = parent_cand
                    .filter(|p| p.tcb_intact && p.invariants_passed)
                    .and_then(|p| p.commit_sha.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != EMPTY_TREE_SHA)
                {
                    if let Ok(verified) = git_output_strict(
                        repo_root,
                        &["rev-parse", "--verify", &format!("{p_sha}^{{commit}}")],
                    )
                    .await
                    {
                        let sha = verified.trim().to_string();
                        if !sha.is_empty() {
                            base_ref = Some(sha);
                        }
                    }
                }
            }
            if base_ref.is_none() {
                base_ref = goal
                    .base_commit_sha
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != EMPTY_TREE_SHA)
                    .map(str::to_string);
            }

            let task_prompt = self.build_rsi_worker_prompt(&goal, cand, parent_cand, &wiki_excerpt);
            let req = DelegateTaskRequest {
                client_request_id: Some(format!(
                    "rsi:{}:g{}:{}",
                    goal.id, cand.generation, cand.id
                )),
                title: self.redaction().redact_text(&format!(
                    "RSI g{} {}: {}",
                    cand.generation,
                    cand.strategy.as_str(),
                    goal.metric_name
                )),
                task: task_prompt,
                role: DelegationRole::Implementation,
                target: Some(ModelTarget {
                    provider: provider.clone(),
                    model: model.clone(),
                    reasoning_effort: agent.reasoning_effort.clone(),
                }),
                isolation: IsolationMode::Worktree,
                base_ref,
                // Candidate-scoped lock path lets parallel worktree workers execute concurrently
                // without contending on the repo-wide `.` exclusive lock.
                target_paths: vec![format!(".opensui/rsi-candidates/{}", cand.id)],
                verify_command: None,
                max_retries: 0,
                requested_access_policy: None,
                output_schema: None,
                mode: DelegationMode::Async,
                target_environment_id: goal.target_environment_id.clone(),
                remote_repo_path: goal
                    .target_environment_id
                    .as_ref()
                    .map(|_| goal.repo_path.clone()),
            };

            match self.spawn_delegated_task(&parent_thread_id, req).await {
                Ok(task) => {
                    let wt_branch = self
                        .db()
                        .get_thread(&task.child_thread_id)
                        .await
                        .ok()
                        .and_then(|t| t.worktree_branch);
                    let bound = repo
                        .bind_candidate_dispatch(
                            &cand.id,
                            &goal.id,
                            &task.id,
                            wt_branch.as_deref(),
                            Some(&provider),
                            Some(&model),
                        )
                        .await?;
                    dispatched.push(bound);
                }
                Err(err) => {
                    let _ = repo
                        .release_claimed_candidate_to_pending(&cand.id, &goal.id)
                        .await;
                    let safe_err = self.redaction().redact_text(&err.to_string());
                    tracing::warn!(
                        goal_id = %goal.id,
                        candidate_id = %cand.id,
                        error = %safe_err,
                        "RSI auto-pilot failed to spawn delegated worker; released slot to PENDING"
                    );
                }
            }
        }
        Ok(dispatched)
    }

    async fn read_thread_cost_usd(&self, thread_id: &str, delegated_task_id: &str) -> f64 {
        let sum: Option<f64> = sqlx::query_scalar(
            "SELECT COALESCE(SUM(cost_usd), 0.0) FROM usage_ledger WHERE thread_id = ? OR delegated_task_id = ?",
        )
        .bind(thread_id)
        .bind(delegated_task_id)
        .fetch_optional(self.db().pool())
        .await
        .ok()
        .flatten();
        sum.filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0)
    }

    /// Marks an open RSI candidate `FAILED` when its delegated task is manually cancelled
    /// without attempting to spawn a new generation.
    pub(crate) async fn fail_rsi_candidate_for_cancelled_task(
        &self,
        delegated_task_id: &str,
        reason: &str,
    ) {
        let repo = self.rsi_repo();
        let Ok(Some(cand)) = repo
            .find_candidate_by_delegated_task(delegated_task_id)
            .await
        else {
            return;
        };
        if !cand.status.is_open() {
            return;
        }
        let Ok(goal) = repo.get_goal(&cand.goal_id).await else {
            return;
        };
        if goal.status != RsiGoalStatus::Active {
            return;
        }
        let cost_usd = match self.db().get_delegated_task(delegated_task_id).await {
            Ok(task) => {
                self.read_thread_cost_usd(&task.child_thread_id, &task.id)
                    .await
            }
            Err(_) => 0.0,
        };
        if repo.mark_candidate_evaluating(&cand.id).await.is_err() {
            return;
        }
        let safe_reason = self.redaction().redact_text(reason);
        let commit_res = repo
            .commit_candidate_evaluation(
                &CandidateEvaluationCommit {
                    candidate_id: cand.id.clone(),
                    goal_id: goal.id.clone(),
                    evaluator_succeeded: false,
                    metric_score: None,
                    invariants_passed: false,
                    tcb_intact: true,
                    tcb_violation_detail: None,
                    verifier_evidence: json!({
                        "stage": "worker_cancelled",
                        "reason": safe_reason,
                    }),
                    lesson_md: Some(format!("FAILED (cancelled): {safe_reason}")),
                    cost_usd,
                },
                Utc::now(),
            )
            .await;
        if let Ok(committed) = commit_res {
            if let Some(new_status) = committed.transitioned_goal_status {
                let _ = self
                    .maybe_emit_goal_stop_attention(&committed.goal, new_status)
                    .await;
            }
            if let Ok(mut candidates) = repo.list_candidates_for_goal(&goal.id).await {
                candidates.sort_by_key(|c| (c.generation, c.created_at));
                let meta = repo
                    .list_meta_upgrades_for_goal(&goal.id)
                    .await
                    .unwrap_or_default();
                let _ = self
                    .sync_rsi_wiki_page(
                        &committed.goal,
                        &candidates,
                        &meta,
                        Some(&format!("Candidate `{}` cancelled: {safe_reason}", cand.id)),
                    )
                    .await;
            }
        }
    }

    async fn commit_rsi_worker_failure(
        &self,
        goal: &RsiGoal,
        candidate_id: &str,
        stage: &str,
        lesson_raw: &str,
        evidence: Value,
        cost_usd: f64,
    ) -> bool {
        let repo = self.rsi_repo();
        let safe_lesson = self.redaction().redact_text(lesson_raw);
        let safe_evidence = self.redaction().redact_json(&evidence);
        if repo.mark_candidate_evaluating(candidate_id).await.is_err() {
            return false;
        }
        match repo
            .commit_candidate_evaluation(
                &CandidateEvaluationCommit {
                    candidate_id: candidate_id.to_string(),
                    goal_id: goal.id.clone(),
                    evaluator_succeeded: false,
                    metric_score: None,
                    invariants_passed: false,
                    tcb_intact: true,
                    tcb_violation_detail: None,
                    verifier_evidence: json!({
                        "stage": stage,
                        "detail": safe_evidence,
                    }),
                    lesson_md: Some(safe_lesson.clone()),
                    cost_usd,
                },
                Utc::now(),
            )
            .await
        {
            Ok(committed) => {
                if let Ok(mut candidates) = repo.list_candidates_for_goal(&goal.id).await {
                    candidates.sort_by_key(|c| (c.generation, c.created_at));
                    let meta = repo
                        .list_meta_upgrades_for_goal(&goal.id)
                        .await
                        .unwrap_or_default();
                    let _ = self
                        .sync_rsi_wiki_page(
                            &committed.goal,
                            &candidates,
                            &meta,
                            Some(&format!("Candidate `{candidate_id}` {safe_lesson}")),
                        )
                        .await;
                }
                if let Some(new_status) = committed.transitioned_goal_status {
                    let _ = self
                        .maybe_emit_goal_stop_attention(&committed.goal, new_status)
                        .await;
                }
                true
            }
            Err(err) => {
                tracing::warn!(
                    goal_id = %goal.id,
                    candidate_id = %candidate_id,
                    error = %self.redaction().redact_text(&err.to_string()),
                    "failed to commit RSI negative lesson"
                );
                false
            }
        }
    }

    /// Reactive post-commit hook fired when a delegated child task reaches a terminal state.
    /// Runs completely outside SQLite transactions, is strictly idempotent, auto-evaluates
    /// clean committed completed workers (failing closed on dirty worktrees or unverifiable
    /// commits), and advances + dispatches the next generation when `autopilot_enabled` is true.
    /// Manually cancelled tasks are routed to `fail_rsi_candidate_for_cancelled_task` and NEVER
    /// advance or spawn the next generation.
    pub(crate) fn handle_rsi_delegated_task_terminal<'a>(
        self: &'a Arc<Self>,
        delegated_task_id: &'a str,
        outcome: AttemptStatus,
        summary: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // Defense-in-depth: never advance or spawn next generation on manual cancellation.
            if outcome == AttemptStatus::Cancelled {
                self.fail_rsi_candidate_for_cancelled_task(delegated_task_id, summary)
                    .await;
                return;
            }

            let repo = self.rsi_repo();
            let cand = match repo
                .find_candidate_by_delegated_task(delegated_task_id)
                .await
            {
                Ok(Some(c)) => c,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(
                        task_id = %delegated_task_id,
                        error = %self.redaction().redact_text(&err.to_string()),
                        "failed to lookup RSI candidate for terminal task"
                    );
                    return;
                }
            };
            if !cand.status.is_open() {
                return;
            }
            let Ok(goal) = repo.get_goal(&cand.goal_id).await else {
                return;
            };
            if goal.status != RsiGoalStatus::Active {
                return;
            }

            let (worktree_path, cost_usd) =
                match self.db().get_delegated_task(delegated_task_id).await {
                    Ok(task) => {
                        let wt = self
                            .db()
                            .get_thread(&task.child_thread_id)
                            .await
                            .ok()
                            .and_then(|t| t.worktree_path);
                        let cost = self
                            .read_thread_cost_usd(&task.child_thread_id, &task.id)
                            .await;
                        (wt, cost)
                    }
                    Err(_) => (None, 0.0),
                };

            let evaluated_ok = if outcome == AttemptStatus::Completed {
                match worktree_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    None => {
                        self.commit_rsi_worker_failure(
                            &goal,
                            &cand.id,
                            "missing_worktree",
                            "FAILED: worker completed without an isolated worktree path; commit cannot be verified",
                            json!({"error": "missing worktree_path"}),
                            cost_usd,
                        )
                        .await
                    }
                    Some(wt) if !Path::new(wt).is_dir() => {
                        self.commit_rsi_worker_failure(
                            &goal,
                            &cand.id,
                            "missing_worktree_dir",
                            "FAILED: isolated worktree directory does not exist on disk",
                            json!({"error": "worktree directory missing"}),
                            cost_usd,
                        )
                        .await
                    }
                    Some(wt) => {
                        let wt_path = Path::new(wt);
                        // P0 #1: Fail closed if worker left any uncommitted/untracked changes or if
                        // git status fails — metric_score must strictly correspond to commit_sha.
                        let status_res = git_output_bytes_strict(
                            wt_path,
                            &[
                                "-c",
                                "core.quotePath=false",
                                "status",
                                "--porcelain=v1",
                                "-uall",
                                "-z",
                            ],
                        )
                        .await;
                        let dirty_or_err = match status_res {
                            Ok(bytes) if bytes.is_empty() => None,
                            Ok(bytes) => {
                                let dirty_files = parse_porcelain_z_paths(&bytes);
                                Some((
                                    "dirty_worktree",
                                    "FAILED: worker left uncommitted/untracked changes in isolated worktree; commits are required so metric_score matches promoted commit_sha".to_string(),
                                    json!({"dirty_files": dirty_files}),
                                ))
                            }
                            Err(err) => Some((
                                "git_status_failed",
                                format!(
                                    "FAILED: unable to verify clean worktree via git status: {err}"
                                ),
                                json!({"error": err}),
                            )),
                        };
                        if let Some((stage, lesson, evidence)) = dirty_or_err {
                            self.commit_rsi_worker_failure(
                                &goal, &cand.id, stage, &lesson, evidence, cost_usd,
                            )
                            .await
                        } else {
                            match git_output_strict(wt_path, &["rev-parse", "HEAD"]).await {
                                Ok(head) if is_strict_hex_sha(head.trim()) => {
                                    let sha = head.trim();
                                    if let Err(err) =
                                        repo.set_candidate_commit_sha(&cand.id, &goal.id, sha).await
                                    {
                                        let safe_err =
                                            self.redaction().redact_text(&err.to_string());
                                        self.commit_rsi_worker_failure(
                                            &goal,
                                            &cand.id,
                                            "commit_sha_persist_failed",
                                            &format!(
                                                "FAILED: unable to persist verified commit_sha: {safe_err}"
                                            ),
                                            json!({"error": safe_err}),
                                            cost_usd,
                                        )
                                        .await
                                    } else {
                                        match self
                                            .evaluate_rsi_candidate(
                                                &goal.id,
                                                &cand.id,
                                                Some(wt),
                                                None,
                                                cost_usd,
                                            )
                                            .await
                                        {
                                            Ok(_) => true,
                                            Err(err) => {
                                                let safe_err =
                                                    self.redaction().redact_text(&err.to_string());
                                                tracing::warn!(
                                                    goal_id = %goal.id,
                                                    candidate_id = %cand.id,
                                                    error = %safe_err,
                                                    "RSI auto-evaluation failed"
                                                );
                                                // P2 #4: If evaluate_rsi_candidate failed BEFORE entering
                                                // EVALUATING, commit a FAILED negative lesson so the
                                                // generation does not stall forever in RUNNING.
                                                if let Ok(curr) = repo.get_candidate(&cand.id).await
                                                {
                                                    if matches!(
                                                        curr.status,
                                                        RsiCandidateStatus::Pending
                                                            | RsiCandidateStatus::Running
                                                    ) {
                                                        self.commit_rsi_worker_failure(
                                                            &goal,
                                                            &cand.id,
                                                            "pre_eval_error",
                                                            &format!(
                                                                "FAILED: auto-evaluation could not run: {safe_err}"
                                                            ),
                                                            json!({"error": safe_err}),
                                                            cost_usd,
                                                        )
                                                        .await
                                                    } else {
                                                        false
                                                    }
                                                } else {
                                                    false
                                                }
                                            }
                                        }
                                    }
                                }
                                Ok(head) => {
                                    self.commit_rsi_worker_failure(
                                        &goal,
                                        &cand.id,
                                        "invalid_commit_sha",
                                        "FAILED: worktree HEAD did not resolve to a valid hex commit SHA",
                                        json!({"head": head.trim()}),
                                        cost_usd,
                                    )
                                    .await
                                }
                                Err(err) => {
                                    self.commit_rsi_worker_failure(
                                        &goal,
                                        &cand.id,
                                        "rev_parse_head_failed",
                                        &format!("FAILED: unable to resolve worktree HEAD: {err}"),
                                        json!({"error": err}),
                                        cost_usd,
                                    )
                                    .await
                                }
                            }
                        }
                    }
                }
            } else {
                let safe_summary = self.redaction().redact_text(summary);
                let lesson = format!("FAILED ({}): {safe_summary}", outcome.as_str());
                self.commit_rsi_worker_failure(
                    &goal,
                    &cand.id,
                    "delegated_worker_failed",
                    &lesson,
                    json!({
                        "outcome": outcome.as_str(),
                        "summary": safe_summary,
                    }),
                    cost_usd,
                )
                .await
            };

            if !evaluated_ok {
                return;
            }

            // Advance & dispatch the next generation when the current generation is fully terminal.
            let Ok(reloaded_goal) = repo.get_goal(&goal.id).await else {
                return;
            };
            if !reloaded_goal.autopilot_enabled || reloaded_goal.status != RsiGoalStatus::Active {
                return;
            }
            if reloaded_goal.current_generation != cand.generation {
                return;
            }
            let Ok(candidates) = repo.list_candidates_for_goal(&goal.id).await else {
                return;
            };
            let open_in_gen = candidates
                .iter()
                .any(|c| c.generation == reloaded_goal.current_generation && c.status.is_open());
            if open_in_gen {
                return;
            }
            match self.step_rsi_goal(&goal.id).await {
                Ok(step) if !step.plan.should_stop && !step.candidates.is_empty() => {
                    if let Err(err) = self.dispatch_pending_rsi_candidates(&goal.id).await {
                        tracing::warn!(
                            goal_id = %goal.id,
                            error = %self.redaction().redact_text(&err.to_string()),
                            "RSI auto-pilot failed to dispatch next generation"
                        );
                    }
                }
                Ok(_) => {}
                Err(EngineError::Conflict(_)) => {
                    // Concurrent completion won the CAS advance to the next generation.
                }
                Err(err) => {
                    tracing::warn!(
                        goal_id = %goal.id,
                        error = %self.redaction().redact_text(&err.to_string()),
                        "RSI auto-pilot step failed"
                    );
                }
            }
        })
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
            if matches!(
                goal.status,
                RsiGoalStatus::Active | RsiGoalStatus::PlateauEscalated
            ) {
                RsiGoalStatus::Paused
            } else {
                return Err(EngineError::Conflict(format!(
                    "cannot pause RSI goal in status {}",
                    goal.status
                )));
            }
        } else if matches!(
            goal.status,
            RsiGoalStatus::Paused | RsiGoalStatus::PlateauEscalated
        ) {
            RsiGoalStatus::Active
        } else {
            return Err(EngineError::Conflict(format!(
                "cannot resume RSI goal in status {}",
                goal.status
            )));
        };
        let updated = repo.update_goal_status(goal_id, next, Utc::now()).await?;
        if let Ok(mission) = self.mission_repo.get_mission(&updated.mission_id).await {
            if let Ok(mission_val) = serde_json::to_value(&mission) {
                self.broadcast_ws(WsServerEvent::MissionUpdated {
                    mission: mission_val,
                });
            }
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
                    if let Some(transitioned_goal) = repo
                        .update_goal_status_if_active(goal_id, target_status, Utc::now())
                        .await?
                    {
                        updated_goal = transitioned_goal;
                        attention_item = self
                            .maybe_emit_goal_stop_attention(&updated_goal, target_status)
                            .await?;
                    } else {
                        // Another caller concurrently paused or transitioned this goal; never overwrite it.
                        updated_goal = repo.get_goal(goal_id).await?;
                    }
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
            .advance_generation_and_create_slots(
                goal_id,
                goal.current_generation,
                &plan,
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?;
        if let Ok(mission) = self
            .mission_repo
            .get_mission(&updated_goal.mission_id)
            .await
        {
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
                    "type": "rsi_goal_stop",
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
        if goal.status != RsiGoalStatus::Active {
            return Err(EngineError::Conflict(format!(
                "rsi goal {} is {} and cannot register candidates",
                goal.id, goal.status
            )));
        }
        let redact_opt = |v: Option<&str>| -> Option<String> {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| self.redaction().redact_text(s))
        };
        let safe_hypothesis = self.redaction().redact_text(hypothesis);
        let safe_provider = redact_opt(params.provider.as_deref());
        let safe_model = redact_opt(params.model.as_deref());
        let safe_task_id = redact_opt(params.delegated_task_id.as_deref());
        let safe_branch = redact_opt(params.worktree_branch.as_deref());
        let safe_sha = redact_opt(params.commit_sha.as_deref());
        let safe_checkpoint = redact_opt(params.diff_checkpoint_ref.as_deref());

        if let Some(parent_id) = params.parent_candidate_id.as_deref() {
            if params.candidate_id.as_deref() == Some(parent_id) {
                return Err(EngineError::InvalidState(
                    "candidate cannot be its own parent".into(),
                ));
            }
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
            if !matches!(
                existing.status,
                opensui_missions::RsiCandidateStatus::Pending
                    | opensui_missions::RsiCandidateStatus::Running
            ) {
                return Err(EngineError::Conflict(format!(
                    "candidate {existing_id} cannot be updated from status {}",
                    existing.status
                )));
            }
            let res = sqlx::query(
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
                   WHERE id = ? AND goal_id = ? AND status IN ('PENDING','RUNNING')
                     AND EXISTS (SELECT 1 FROM rsi_goals g WHERE g.id = ? AND g.status = 'ACTIVE')"#,
            )
            .bind(params.strategy.as_str())
            .bind(&safe_hypothesis)
            .bind(&params.parent_candidate_id)
            .bind(safe_provider.as_deref())
            .bind(safe_model.as_deref())
            .bind(safe_task_id.as_deref())
            .bind(safe_branch.as_deref())
            .bind(safe_sha.as_deref())
            .bind(safe_checkpoint.as_deref())
            .bind(existing_id)
            .bind(goal_id)
            .bind(goal_id)
            .execute(self.db().pool())
            .await?;
            if res.rows_affected() != 1 {
                return Err(EngineError::Conflict(format!(
                    "candidate {existing_id} could not be updated (goal not ACTIVE or candidate state changed)"
                )));
            }
            return Ok(repo.get_candidate(existing_id).await?);
        }

        let generation = params
            .generation
            .unwrap_or_else(|| goal.current_generation.max(1));
        if generation < goal.current_generation {
            return Err(EngineError::Conflict(format!(
                "cannot register a new candidate for older generation {generation} (current generation is {})",
                goal.current_generation
            )));
        }
        // Prevent re-opening an already-closed generation (which would distort stagnation tracking).
        let existing_in_gen = repo.list_candidates_for_goal(goal_id).await?;
        let gen_total = existing_in_gen
            .iter()
            .filter(|c| c.generation == generation)
            .count();
        let gen_open = existing_in_gen
            .iter()
            .filter(|c| c.generation == generation && c.status.is_open())
            .count();
        if gen_total > 0 && gen_open == 0 {
            return Err(EngineError::Conflict(format!(
                "generation {generation} is already closed; advance to generation {} first",
                generation + 1
            )));
        }

        let candidate = repo
            .insert_candidate(
                &RecordRsiCandidateInput {
                    id: new_id("rsc"),
                    goal_id: goal.id,
                    generation,
                    parent_candidate_id: params.parent_candidate_id,
                    strategy: params.strategy,
                    hypothesis: safe_hypothesis,
                    provider: safe_provider,
                    model: safe_model,
                    delegated_task_id: safe_task_id,
                    worktree_branch: safe_branch,
                    commit_sha: safe_sha,
                    diff_checkpoint_ref: safe_checkpoint,
                },
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?;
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
        if goal.status != RsiGoalStatus::Active {
            return Err(EngineError::Conflict(format!(
                "rsi goal {} is {} and cannot evaluate candidates",
                goal.id, goal.status
            )));
        }
        let candidate = repo.get_candidate(candidate_id).await?;
        if candidate.goal_id != goal.id {
            return Err(EngineError::NotFound(format!(
                "rsi candidate {candidate_id} not found in goal {goal_id}"
            )));
        }
        if !matches!(
            candidate.status,
            opensui_missions::RsiCandidateStatus::Pending
                | opensui_missions::RsiCandidateStatus::Running
        ) {
            return Err(EngineError::Conflict(format!(
                "rsi candidate {candidate_id} cannot be evaluated from status {}",
                candidate.status
            )));
        }

        let repo_root = canonical_existing_repo(&goal.repo_path)?;
        let eval_dir = authorize_eval_dir(
            &repo_root,
            eval_dir_override,
            candidate.worktree_branch.as_deref(),
            candidate.commit_sha.as_deref(),
        )
        .await?;

        // Enter EVALUATING before launching subprocesses so concurrent calls conflict cleanly.
        repo.mark_candidate_evaluating(candidate_id)
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?;

        let inner_res = self
            .execute_and_commit_rsi_evaluation(
                &goal,
                &candidate,
                &eval_dir,
                changed_files_override,
                cost_usd,
            )
            .await;
        match inner_res {
            Ok(resp) => Ok(resp),
            Err(err) => {
                // If the goal was paused or transitioned away from ACTIVE while the subprocess ran
                // (even if subsequently resumed before this recovery check), reset the candidate
                // back to RUNNING rather than permanently marking it FAILED.
                let goal_was_inactive = matches!(
                    &err,
                    EngineError::Mission(opensui_missions::MissionError::InvalidTransition(msg))
                        if msg.contains("cannot commit evaluations")
                );
                let still_active = !goal_was_inactive
                    && repo
                        .get_goal(goal_id)
                        .await
                        .is_ok_and(|g| g.status == RsiGoalStatus::Active);
                if !still_active {
                    let _ = repo
                        .reset_evaluating_candidate_to_running(candidate_id, goal_id)
                        .await;
                } else {
                    let safe_err = self.redaction().redact_text(&err.to_string());
                    let _ = repo
                        .fail_evaluating_candidate(candidate_id, goal_id, &safe_err, Utc::now())
                        .await;
                }
                Err(err)
            }
        }
    }

    async fn execute_and_commit_rsi_evaluation(
        &self,
        goal: &RsiGoal,
        candidate: &RsiCandidate,
        eval_dir: &Path,
        changed_files_override: Option<Vec<String>>,
        cost_usd: f64,
    ) -> EngineResult<RsiEvaluateResponse> {
        let goal_id = goal.id.as_str();
        let candidate_id = candidate.id.as_str();
        let repo = self.rsi_repo();

        // Always combine git-detected changed files with any caller-supplied list so an untrusted
        // caller cannot hide TCB mutations by passing `changed_files: []`. Fail closed on git errors!
        let mut git_failure_violations: Vec<String> = Vec::new();
        let mut combined_changed: BTreeSet<String> = BTreeSet::new();
        match collect_git_changed_files(eval_dir, goal.base_commit_sha.as_deref()).await {
            Ok(list) => {
                for f in list {
                    combined_changed.insert(f);
                }
            }
            Err(err) => {
                git_failure_violations
                    .push(format!("git diff/status verification failed closed: {err}"));
            }
        }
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
        let mut pre_tcb = verify_tcb_integrity(
            eval_dir,
            &goal.evaluator_hashes,
            &goal.frozen_tcb_paths,
            &changed_list,
        );
        if !git_failure_violations.is_empty() {
            pre_tcb.intact = false;
            pre_tcb.violations.extend(git_failure_violations.clone());
        }

        let mut invariant_results = Vec::new();
        let mut invariants_passed = false;
        let mut evaluator_succeeded = false;
        let mut metric_score: Option<f64> = None;
        let mut evaluator_evidence_obj = json!({});
        let mut final_tcb;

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
                let run = run_bounded_shell(eval_dir, inv_cmd, timeout, self.redaction()).await;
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
                run_bounded_shell(eval_dir, &goal.evaluator_command, timeout, self.redaction())
                    .await;
            evaluator_succeeded = eval_run.passed;
            if eval_run.passed {
                metric_score = parse_metric_score(&eval_run.raw_stdout);
            }

            // Re-verify TCB integrity AFTER running commands to catch self-modifying evaluators.
            let mut post_changed: BTreeSet<String> = changed_list.iter().cloned().collect();
            let mut post_git_errors = Vec::new();
            match collect_git_changed_files(eval_dir, goal.base_commit_sha.as_deref()).await {
                Ok(list) => {
                    for f in list {
                        post_changed.insert(f);
                    }
                }
                Err(err) => {
                    post_git_errors.push(format!("post-eval git diff/status failed closed: {err}"));
                }
            }
            let post_changed_list: Vec<String> = post_changed.into_iter().collect();
            final_tcb = verify_tcb_integrity(
                eval_dir,
                &goal.evaluator_hashes,
                &goal.frozen_tcb_paths,
                &post_changed_list,
            );
            if !post_git_errors.is_empty() {
                final_tcb.intact = false;
                final_tcb.violations.extend(post_git_errors);
            }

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
            Some(
                self.redaction()
                    .redact_text(&final_tcb.violations.join("; ")),
            )
        };

        let lesson_raw = if !final_tcb.intact {
            format!("BLOCKED_TCB_VIOLATION: {}", final_tcb.violations.join("; "))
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

        let mut attention_item: Option<AttentionItem> = None;

        // Outer Meta-Loop: run once when a scheduled generation finishes all its candidates.
        let mut candidates = repo.list_candidates_for_goal(goal_id).await?;
        let mut meta_upgrades_created = Vec::new();
        let gen_num = updated_candidate.generation;
        let open_in_gen = candidates
            .iter()
            .any(|c| c.generation == gen_num && c.status.is_open());
        if gen_num > 0 && !open_in_gen && gen_num % updated_goal.meta_loop_interval == 0 {
            let mut proposals = compute_meta_loop_proposals(&updated_goal, &candidates, gen_num);
            for proposal in &mut proposals {
                proposal.summary = self.redaction().redact_text(&proposal.summary);
                proposal.payload = self.redaction().redact_json(&proposal.payload);
            }
            let inserted = repo.insert_meta_upgrades_atomic(&proposals).await?;
            let thread_id = self
                .mission_repo
                .get_mission(&updated_goal.mission_id)
                .await
                .ok()
                .and_then(|m| m.orchestrator_thread_id);
            for mut proposal in inserted {
                if proposal.status == RsiMetaUpgradeStatus::AwaitingHuman {
                    let raised = self
                        .raise_rsi_attention(
                            &updated_goal.agent_id,
                            thread_id.as_deref(),
                            AttentionKind::DiffApproval,
                            &format!(
                                "RSI Meta-Loop Proposal (Gen {gen_num}): {}",
                                updated_goal.metric_name
                            ),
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
                } else if proposal.upgrade_kind == RsiMetaUpgradeKind::WikiExperimentLesson
                    || (proposal.upgrade_kind == RsiMetaUpgradeKind::RoutingPrior
                        && should_auto_apply_routing_prior(&proposal))
                {
                    if let Ok(applied) = self
                        .apply_rsi_meta_upgrade(&updated_goal.id, &proposal.id, false)
                        .await
                    {
                        proposal = applied;
                    }
                }
                meta_upgrades_created.push(proposal);
            }
        }

        let refreshed_goal = repo.get_goal(goal_id).await?;
        // Auto-ingest verified positive and negative experiment lessons into Phase 2 LLM Wiki.
        let all_meta = repo.list_meta_upgrades_for_goal(goal_id).await?;
        candidates.sort_by_key(|c| (c.generation, c.created_at));
        let (wiki_page_key, wiki_sync_warning) = self
            .sync_rsi_wiki_page(
                &refreshed_goal,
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

        // Emit goal-stop Needs You attention AFTER Wiki synthesis & meta-loop persistence
        // so any operator or automation waking on the alert sees complete durable artifacts.
        if let Some(new_status) = transitioned_goal_status {
            let stop_att = self
                .maybe_emit_goal_stop_attention(&refreshed_goal, new_status)
                .await?;
            if stop_att.is_some() {
                attention_item = stop_att;
            }
        }

        if let Ok(mission) = self
            .mission_repo
            .get_mission(&refreshed_goal.mission_id)
            .await
        {
            self.broadcast_ws(WsServerEvent::MissionUpdated {
                mission: serde_json::to_value(&mission)?,
            });
        }

        Ok(RsiEvaluateResponse {
            goal: refreshed_goal,
            candidate: updated_candidate,
            transitioned_goal_status,
            meta_upgrades_created,
            attention_item,
            wiki_page_key,
            wiki_sync_warning,
        })
    }

    async fn verify_commit_tcb_integrity(
        &self,
        repo_root: &Path,
        goal: &RsiGoal,
        commit_sha: &str,
    ) -> EngineResult<()> {
        if !is_strict_hex_sha(commit_sha) {
            return Err(EngineError::InvalidState(format!(
                "invalid commit SHA '{commit_sha}'"
            )));
        }
        // P1 #6 & P2 #5: If base_commit_sha is missing, diff against EMPTY_TREE_SHA;
        // if present, strictly validate hex SHA before passing to git.
        let base_sha = match goal
            .base_commit_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(sha) => {
                if !is_strict_hex_sha(sha) {
                    return Err(EngineError::InvalidState(format!(
                        "invalid base_commit_sha '{sha}'"
                    )));
                }
                sha
            }
            None => EMPTY_TREE_SHA,
        };
        let diff_bytes = git_output_bytes_strict(
            repo_root,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                base_sha,
                commit_sha,
            ],
        )
        .await
        .map_err(|e| EngineError::InvalidState(format!("promotion TCB diff failed: {e}")))?;
        let changed = parse_nul_paths(&diff_bytes);
        let effective_frozen = opensui_missions::normalize_tcb_prefixes(&goal.frozen_tcb_paths);
        for path in &changed {
            let lower = path.to_ascii_lowercase();
            if goal
                .evaluator_hashes
                .keys()
                .any(|p| p.eq_ignore_ascii_case(path))
            {
                return Err(EngineError::PermissionDenied(format!(
                    "promotion blocked: commit {commit_sha} modified pinned evaluator '{path}'"
                )));
            }
            for prefix in &effective_frozen {
                let rule = prefix.trim_end_matches('/').to_ascii_lowercase();
                if lower == rule
                    || lower
                        .strip_prefix(&rule)
                        .is_some_and(|rest| rest.starts_with('/'))
                {
                    return Err(EngineError::PermissionDenied(format!(
                        "promotion blocked: commit {commit_sha} modified frozen TCB path '{path}'"
                    )));
                }
            }
        }
        // P2 #2: Reject symlink blobs (mode 120000) and verify regular blob SHA-256 hashes.
        for (rel, expected_hash) in &goal.evaluator_hashes {
            let ls_bytes = git_output_bytes_strict(repo_root, &["ls-tree", "-z", commit_sha, "--", rel])
                .await
                .map_err(|e| {
                    EngineError::PermissionDenied(format!(
                        "promotion blocked: failed to inspect pinned evaluator '{rel}' at {commit_sha}: {e}"
                    ))
                })?;
            let entry = ls_bytes
                .split(|b| *b == 0)
                .find(|s| !s.is_empty())
                .ok_or_else(|| {
                    EngineError::PermissionDenied(format!(
                        "promotion blocked: pinned evaluator '{rel}' missing at {commit_sha}"
                    ))
                })?;
            if !(entry.starts_with(b"100644 blob ") || entry.starts_with(b"100755 blob ")) {
                return Err(EngineError::PermissionDenied(format!(
                    "promotion blocked: pinned evaluator '{rel}' at {commit_sha} is not a regular file blob (symlink/submodule rejected)"
                )));
            }
            let spec = format!("{commit_sha}:{rel}");
            let bytes = git_output_bytes_strict(repo_root, &["show", &spec])
                .await
                .map_err(|e| {
                    EngineError::PermissionDenied(format!(
                        "promotion blocked: pinned evaluator '{rel}' missing at {commit_sha}: {e}"
                    ))
                })?;
            if !verify_tcb_bytes_sha256(&bytes, expected_hash) {
                return Err(EngineError::PermissionDenied(format!(
                    "promotion blocked: pinned evaluator '{rel}' SHA-256 mismatch at {commit_sha}"
                )));
            }
        }
        Ok(())
    }

    async fn run_holdout_in_temp_worktree(
        &self,
        repo_root: &Path,
        goal: &RsiGoal,
        commit_sha: &str,
        holdout_cmd: &str,
    ) -> EngineResult<f64> {
        struct HoldoutDirGuard {
            repo_root: PathBuf,
            wt_root: PathBuf,
            cleaned: bool,
        }
        impl Drop for HoldoutDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.wt_root);
                if !self.cleaned {
                    let _ = std::process::Command::new("git")
                        .current_dir(&self.repo_root)
                        .args(["worktree", "prune"])
                        .output();
                }
            }
        }
        let wt_root = std::env::temp_dir().join(format!(
            "opensui-rsi-holdout-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&wt_root).map_err(|e| {
            EngineError::InvalidState(format!(
                "failed to allocate temporary holdout worktree: {e}"
            ))
        })?;
        let mut guard = HoldoutDirGuard {
            repo_root: repo_root.to_path_buf(),
            wt_root: wt_root.clone(),
            cleaned: false,
        };
        let wt_path = wt_root.join("checkout");
        let wt_str = wt_path.to_string_lossy().to_string();
        git_output_strict(
            repo_root,
            &[
                "-c",
                "core.autocrlf=false",
                "worktree",
                "add",
                "--detach",
                &wt_str,
                commit_sha,
            ],
        )
        .await
        .map_err(|e| {
            EngineError::InvalidState(format!(
                "failed to checkout commit '{commit_sha}' for holdout evaluation: {e}"
            ))
        })?;
        let check_res = self
            .run_holdout_check(goal, &wt_path, holdout_cmd, goal.base_commit_sha.as_deref())
            .await;
        let _ = git_output_strict(repo_root, &["worktree", "remove", "--force", &wt_str]).await;
        let _ = git_output_strict(repo_root, &["worktree", "prune"]).await;
        guard.cleaned = true;
        check_res
    }

    async fn run_holdout_check(
        &self,
        goal: &RsiGoal,
        eval_dir: &Path,
        holdout_cmd: &str,
        base_commit_sha: Option<&str>,
    ) -> EngineResult<f64> {
        let mut changed = BTreeSet::new();
        match collect_git_changed_files(eval_dir, base_commit_sha).await {
            Ok(list) => changed.extend(list),
            Err(err) => {
                return Err(EngineError::InvalidState(format!(
                    "holdout pre-check git verification failed closed: {err}"
                )));
            }
        }
        let changed_list: Vec<String> = changed.iter().cloned().collect();
        let pre_tcb = verify_tcb_integrity(
            eval_dir,
            &goal.evaluator_hashes,
            &goal.frozen_tcb_paths,
            &changed_list,
        );
        if !pre_tcb.intact {
            return Err(EngineError::PermissionDenied(format!(
                "holdout pre-eval TCB violation: {}",
                pre_tcb.violations.join("; ")
            )));
        }
        let run = run_bounded_shell(
            eval_dir,
            holdout_cmd,
            Duration::from_secs(DEFAULT_EVAL_TIMEOUT_SECS),
            self.redaction(),
        )
        .await;
        let mut post_changed = changed;
        match collect_git_changed_files(eval_dir, base_commit_sha).await {
            Ok(list) => post_changed.extend(list),
            Err(err) => {
                return Err(EngineError::InvalidState(format!(
                    "holdout post-check git verification failed closed: {err}"
                )));
            }
        }
        let post_list: Vec<String> = post_changed.into_iter().collect();
        let post_tcb = verify_tcb_integrity(
            eval_dir,
            &goal.evaluator_hashes,
            &goal.frozen_tcb_paths,
            &post_list,
        );
        if !post_tcb.intact {
            return Err(EngineError::PermissionDenied(format!(
                "holdout post-eval TCB violation: {}",
                post_tcb.violations.join("; ")
            )));
        }
        if !run.passed {
            return Err(EngineError::InvalidState(format!(
                "holdout evaluator failed (exit={:?}, timed_out={}): {}",
                run.exit_code, run.timed_out, run.redacted_stderr
            )));
        }
        parse_metric_score(&run.raw_stdout).ok_or_else(|| {
            EngineError::InvalidState(
                "holdout evaluator exited 0 but returned no finite metric score".into(),
            )
        })
    }

    pub async fn promote_rsi_candidate(
        &self,
        goal_id: &str,
        candidate_id: &str,
    ) -> EngineResult<RsiCandidate> {
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let candidate = repo.get_candidate(candidate_id).await?;
        if candidate.goal_id != goal.id {
            return Err(EngineError::NotFound(format!(
                "rsi candidate {candidate_id} not found in goal {goal_id}"
            )));
        }
        if candidate.status != RsiCandidateStatus::Kept
            || !candidate.tcb_intact
            || !candidate.invariants_passed
        {
            return Err(EngineError::Conflict(format!(
                "cannot promote candidate {candidate_id} (status={}, tcb_intact={}, invariants_passed={})",
                candidate.status, candidate.tcb_intact, candidate.invariants_passed
            )));
        }

        let repo_root = canonical_existing_repo(&goal.repo_path)?;
        let is_git = git_common_dir(&repo_root).await.is_some();
        let mut verified_commit_sha: Option<String> = None;
        if is_git {
            let raw_sha = candidate
                .commit_sha
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != EMPTY_TREE_SHA);
            if let Some(raw_sha) = raw_sha {
                if !is_strict_hex_sha(raw_sha) {
                    return Err(EngineError::InvalidState(format!(
                        "candidate commit_sha '{raw_sha}' is not a valid hex SHA"
                    )));
                }
                let verified = git_output_strict(
                    &repo_root,
                    &["rev-parse", "--verify", &format!("{raw_sha}^{{commit}}")],
                )
                .await
                .map_err(|e| {
                    EngineError::InvalidState(format!(
                        "candidate commit '{raw_sha}' could not be verified: {e}"
                    ))
                })?;
                let sha = verified.trim().to_string();
                self.verify_commit_tcb_integrity(&repo_root, &goal, &sha)
                    .await?;
                verified_commit_sha = Some(sha);
            } else if goal
                .holdout_evaluator_command
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                // P1 #6: Never execute holdout directly inside repo_root for git-backed goals.
                return Err(EngineError::InvalidState(
                    "cannot promote git-backed candidate without a verified commit_sha when holdout_evaluator_command is configured".into(),
                ));
            }
        }

        // Run optional holdout evaluator (anti-overfitting + baseline regression gate)
        // before modifying DB status or creating the promotion branch.
        let holdout_score = if let Some(holdout_cmd) = goal
            .holdout_evaluator_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(sha) = verified_commit_sha.as_deref() {
                let candidate_holdout = self
                    .run_holdout_in_temp_worktree(&repo_root, &goal, sha, holdout_cmd)
                    .await?;
                // P2 #6: Compare against isolated baseline holdout when base_commit_sha is valid.
                if let Some(base_sha) = goal
                    .base_commit_sha
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != EMPTY_TREE_SHA && is_strict_hex_sha(s))
                {
                    if base_sha != sha {
                        if let Ok(base_verified) = git_output_strict(
                            &repo_root,
                            &["rev-parse", "--verify", &format!("{base_sha}^{{commit}}")],
                        )
                        .await
                        {
                            let base_commit = base_verified.trim();
                            if is_strict_hex_sha(base_commit) && base_commit != sha {
                                match self
                                    .run_holdout_in_temp_worktree(
                                        &repo_root,
                                        &goal,
                                        base_commit,
                                        holdout_cmd,
                                    )
                                    .await
                                {
                                    Ok(baseline_holdout) => {
                                        if is_strictly_better(
                                            goal.metric_direction,
                                            baseline_holdout,
                                            Some(candidate_holdout),
                                        ) {
                                            return Err(EngineError::InvalidState(format!(
                                                "holdout regression: candidate scored {candidate_holdout:.4} vs baseline {baseline_holdout:.4} ({})",
                                                goal.metric_direction.as_str()
                                            )));
                                        }
                                    }
                                    Err(err @ EngineError::PermissionDenied(_)) => {
                                        return Err(err);
                                    }
                                    Err(err) => {
                                        // Baseline did not produce a comparable holdout score
                                        // (e.g. a newly added invariant fixed by this candidate);
                                        // candidate itself already passed holdout strictly above.
                                        tracing::warn!(
                                            goal_id = %goal.id,
                                            base_commit = %base_commit,
                                            error = %self.redaction().redact_text(&err.to_string()),
                                            "baseline holdout check unavailable; promoting candidate based on passing candidate holdout"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                Some(candidate_holdout)
            } else {
                // Non-git goals only.
                Some(
                    self.run_holdout_check(
                        &goal,
                        &repo_root,
                        holdout_cmd,
                        goal.base_commit_sha.as_deref(),
                    )
                    .await?,
                )
            }
        } else {
            None
        };

        // Compute dedicated winner branch name (never mutates repo_root's working tree).
        let promoted_branch = verified_commit_sha.as_deref().map(|_| {
            let short_cand: String = candidate
                .id
                .strip_prefix("rsc_")
                .unwrap_or(&candidate.id)
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .take(12)
                .collect();
            format!(
                "opensui/rsi-winner-{}-{}",
                rsi_short_id(&goal.id),
                if short_cand.is_empty() {
                    "cand".to_string()
                } else {
                    short_cand
                }
            )
        });

        // P1 #5: Atomically win DB promotion CAS BEFORE creating the git branch ref so
        // concurrent promotions never race and failures never strand partial winner branches.
        let promoted = repo
            .promote_candidate_with_details(
                goal_id,
                candidate_id,
                promoted_branch.as_deref(),
                verified_commit_sha.as_deref(),
                holdout_score,
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?;
        if let (Some(branch), Some(sha)) =
            (promoted_branch.as_deref(), verified_commit_sha.as_deref())
        {
            if let Err(err) = git_output_strict(&repo_root, &["branch", "-f", branch, sha]).await {
                let _ = repo
                    .revert_promoted_candidate_to_kept(goal_id, candidate_id)
                    .await;
                return Err(EngineError::InvalidState(format!(
                    "failed to create promotion branch '{branch}': {err}"
                )));
            }
        }
        // Post-commit Wiki sync and WS broadcast are strictly best-effort so a committed
        // promotion never returns Err (which could trigger attention reopen).
        if let Ok(refreshed_goal) = repo.get_goal(goal_id).await {
            let mut candidates = repo
                .list_candidates_for_goal(goal_id)
                .await
                .unwrap_or_default();
            candidates.sort_by_key(|c| (c.generation, c.created_at));
            let meta = repo
                .list_meta_upgrades_for_goal(goal_id)
                .await
                .unwrap_or_default();
            let branch_note = promoted
                .promoted_branch
                .as_deref()
                .map(|b| format!(" on branch `{b}`"))
                .unwrap_or_default();
            let sha_note = promoted
                .promoted_commit_sha
                .as_deref()
                .map(|s| format!(" (`{s}`)"))
                .unwrap_or_default();
            let holdout_note = promoted
                .holdout_score
                .map(|h| format!(", holdout={h:.4}"))
                .unwrap_or_default();
            let _ = self
                .sync_rsi_wiki_page(
                    &refreshed_goal,
                    &candidates,
                    &meta,
                    Some(&format!(
                        "Human promoted verified winner `{}`{} ({}={}{holdout_note}){branch_note}.",
                        promoted.id,
                        sha_note,
                        refreshed_goal.metric_name,
                        promoted
                            .metric_score
                            .map(|s| format!("{s:.4}"))
                            .unwrap_or_else(|| "none".into())
                    )),
                )
                .await;
            if let Ok(mission) = self
                .mission_repo
                .get_mission(&refreshed_goal.mission_id)
                .await
            {
                if let Ok(val) = serde_json::to_value(&mission) {
                    self.broadcast_ws(WsServerEvent::MissionUpdated { mission: val });
                }
            }
        }
        Ok(promoted)
    }

    async fn upsert_rsi_meta_wiki_page(
        &self,
        goal: &RsiGoal,
        page_key: &str,
        title: &str,
        body_md: &str,
    ) -> EngineResult<String> {
        let repo_root = Path::new(&goal.repo_path);
        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, repo_root, None, self.redaction())
            .await
            .map_err(|e| EngineError::InvalidState(self.redaction().redact_text(&e.to_string())))?;
        let thread_id = self
            .mission_repo
            .get_mission(&goal.mission_id)
            .await
            .ok()
            .and_then(|m| m.orchestrator_thread_id);
        LlmWikiManager::new()
            .upsert_llm_page(
                &self.index_repo,
                &indexed.report.repo_index_id,
                repo_root,
                &indexed.report.head_sha,
                LlmWikiUpsertInput {
                    page_key: page_key.to_string(),
                    title: self.redaction().redact_text(title),
                    category: WikiCategory::Experiments,
                    purpose: self.redaction().redact_text(&format!(
                        "RSI meta-loop artifact for goal {} ({}).",
                        goal.id, goal.metric_name
                    )),
                    body_md: self.redaction().redact_text(body_md),
                    tags: vec!["rsi".into(), "meta-loop".into()],
                    sources: Vec::new(),
                    diagram_mermaid: None,
                    updated_by_thread_id: thread_id,
                },
                self.redaction(),
            )
            .await
            .map_err(|e| EngineError::InvalidState(self.redaction().redact_text(&e.to_string())))?;
        Ok(page_key.to_string())
    }

    /// Applies an outer meta-loop proposal with real durable side-effects and strict
    /// mutual exclusion against concurrent `apply` / `reject`.
    /// `CORE_PR_PROPOSAL` strictly requires `approved_by_human == true`.
    pub async fn apply_rsi_meta_upgrade(
        &self,
        goal_id: &str,
        upgrade_id: &str,
        approved_by_human: bool,
    ) -> EngineResult<RsiMetaUpgrade> {
        let repo = self.rsi_repo();
        let goal = repo.get_goal(goal_id).await?;
        let upgrade = repo.get_meta_upgrade(upgrade_id).await?;
        if upgrade.goal_id != goal.id {
            return Err(EngineError::NotFound(format!(
                "rsi meta upgrade {upgrade_id} not found in goal {goal_id}"
            )));
        }
        let allowed_from = [
            RsiMetaUpgradeStatus::Proposed,
            RsiMetaUpgradeStatus::Validated,
            RsiMetaUpgradeStatus::AwaitingHuman,
        ];
        if !allowed_from.contains(&upgrade.status) {
            return Err(EngineError::Conflict(format!(
                "meta upgrade {upgrade_id} is already terminal ({})",
                upgrade.status
            )));
        }
        if upgrade.upgrade_kind == RsiMetaUpgradeKind::CorePrProposal && !approved_by_human {
            return Err(EngineError::PermissionDenied(
                "CORE_PR_PROPOSAL requires explicit human approval".into(),
            ));
        }

        let now = Utc::now();
        let mut updated_payload = upgrade.payload.clone();

        // P1 #1: RoutingPrior has zero external I/O, so validate first and commit BOTH
        // rsi_meta_upgrades.status='PROMOTED' and rsi_goals.preferred_* in ONE transaction.
        let transitioned = if upgrade.upgrade_kind == RsiMetaUpgradeKind::RoutingPrior {
            let (provider, model) = extract_routing_prior(&upgrade.payload).ok_or_else(|| {
                EngineError::InvalidState(
                    "ROUTING_PRIOR payload must specify valid non-unspecified provider and model"
                        .into(),
                )
            })?;
            // P1 #7: Enforce provider registration and agent allowed_providers ceiling.
            if self.providers().get(&provider).is_err() {
                return Err(EngineError::InvalidState(format!(
                    "ROUTING_PRIOR provider '{provider}' is not registered in this engine"
                )));
            }
            let agent = self.db().get_agent(&goal.agent_id).await?;
            if !agent.delegation_policy.allowed_providers.is_empty()
                && !agent
                    .delegation_policy
                    .allowed_providers
                    .iter()
                    .any(|p| p == &provider)
            {
                return Err(EngineError::PermissionDenied(format!(
                    "ROUTING_PRIOR provider '{provider}' is outside delegation policy allowed_providers"
                )));
            }
            if let (Some(base), Some(cand)) = (
                upgrade.holdout_baseline_score,
                upgrade.holdout_candidate_score,
            ) {
                if is_strictly_better(goal.metric_direction, base, Some(cand)) {
                    let _ = repo
                        .transition_meta_upgrade_status(
                            upgrade_id,
                            goal_id,
                            &allowed_from,
                            RsiMetaUpgradeStatus::Rejected,
                            Some(&self.redaction().redact_json(&json!({
                                "rejected_reason": "holdout regression detected",
                                "holdout_baseline_score": base,
                                "holdout_candidate_score": cand,
                            }))),
                            now,
                        )
                        .await;
                    return Err(EngineError::InvalidState(
                        "ROUTING_PRIOR rejected because holdout score regressed".into(),
                    ));
                }
            }
            let safe_provider = self.redaction().redact_text(&provider);
            let safe_model = self.redaction().redact_text(&model);
            if let Some(obj) = updated_payload.as_object_mut() {
                obj.insert("applied_provider".into(), json!(safe_provider));
                obj.insert("applied_model".into(), json!(safe_model));
                obj.insert("applied_at".into(), json!(now.to_rfc3339()));
            }
            let safe_payload = self.redaction().redact_json(&updated_payload);
            repo.apply_routing_prior_atomic(
                upgrade_id,
                goal_id,
                &allowed_from,
                &safe_provider,
                &safe_model,
                &safe_payload,
                now,
            )
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?
        } else {
            // P1 #1: Atomically acquire the TTL-bounded owner-fenced apply lease BEFORE running external side-effects.
            let (claimed, claim_token) = repo
                .claim_meta_upgrade_for_apply(upgrade_id, goal_id, &allowed_from, now)
                .await
                .map_err(|err| match err {
                    MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                    other => EngineError::Mission(other),
                })?;
            let side_effect: EngineResult<(RsiMetaUpgradeStatus, Value)> = async {
                let mut payload = claimed.payload.clone();
                match claimed.upgrade_kind {
                    RsiMetaUpgradeKind::WikiExperimentLesson => {
                        let page_key = format!(
                            "rsi-{}-meta-g{}",
                            rsi_short_id(&goal.id),
                            claimed.generation
                        );
                        let body = format!(
                            "## Meta-Loop Synthesis (Generation {})\n\n{}\n\n```json\n{}\n```",
                            claimed.generation,
                            claimed.summary,
                            serde_json::to_string_pretty(
                                &self.redaction().redact_json(&claimed.payload)
                            )
                            .unwrap_or_default()
                        );
                        let _ = self
                            .upsert_rsi_meta_wiki_page(
                                &goal,
                                &page_key,
                                &format!(
                                    "RSI Meta-Lesson Gen {}: {}",
                                    claimed.generation, goal.metric_name
                                ),
                                &body,
                            )
                            .await?;
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert("wiki_page_key".into(), json!(page_key));
                            obj.insert("applied_at".into(), json!(now.to_rfc3339()));
                        }
                        Ok((RsiMetaUpgradeStatus::Promoted, payload))
                    }
                    RsiMetaUpgradeKind::SkillUpdate | RsiMetaUpgradeKind::PlaybookUpdate => {
                        let already_proposed = payload
                            .get("learning_candidate_id")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty());
                        if !already_proposed {
                            let kind = if claimed.upgrade_kind == RsiMetaUpgradeKind::SkillUpdate {
                                LearningCandidateKind::SkillScript
                            } else {
                                LearningCandidateKind::PlaybookUpdate
                            };
                            let risk = if claimed.upgrade_kind == RsiMetaUpgradeKind::SkillUpdate {
                                RiskLevel::High
                            } else {
                                RiskLevel::Medium
                            };
                            let pipeline = LearningPipeline::new(
                                self.knowledge_repo.clone(),
                                None,
                                self.redaction().clone(),
                            );
                            let body_md = format!(
                                "### RSI Meta-Loop Proposal (Gen {})\n\n{}\n\nTarget: `{}`\nGoal: `{}` (`{}`)",
                                claimed.generation,
                                claimed.summary,
                                claimed.target_ref,
                                goal.id,
                                goal.metric_name
                            );
                            let outcome = pipeline
                                .propose_candidate(LearningCandidateInput {
                                    learning_event_id: None,
                                    candidate_kind: kind,
                                    scope_kind: ScopeLevel::Repository,
                                    scope_id: goal.repo_path.clone(),
                                    title: format!(
                                        "RSI {}: {}",
                                        claimed.upgrade_kind.as_str(),
                                        goal.metric_name
                                    ),
                                    proposed_body_md: body_md,
                                    rationale: format!(
                                        "Generated by RSI meta-loop for mission {} goal {} generation {}.",
                                        goal.mission_id, goal.id, claimed.generation
                                    ),
                                    confidence: 0.75,
                                    risk_level: risk,
                                    target_directive_id: None,
                                })
                                .await
                                .map_err(|e| {
                                    EngineError::InvalidState(
                                        self.redaction().redact_text(&e.to_string()),
                                    )
                                })?;
                            if let Some(obj) = payload.as_object_mut() {
                                obj.insert(
                                    "learning_candidate_id".into(),
                                    json!(outcome.candidate_id),
                                );
                                obj.insert(
                                    "learning_policy_decision".into(),
                                    json!(outcome.policy_decision.as_str()),
                                );
                                obj.insert("learning_status".into(), json!(outcome.status));
                            }
                        }
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert("approved_by_human".into(), json!(approved_by_human));
                        }
                        let next_status = if approved_by_human {
                            RsiMetaUpgradeStatus::Promoted
                        } else {
                            RsiMetaUpgradeStatus::Validated
                        };
                        Ok((next_status, payload))
                    }
                    RsiMetaUpgradeKind::CorePrProposal => {
                        let page_key = format!(
                            "rsi-{}-core-pr-g{}",
                            rsi_short_id(&goal.id),
                            claimed.generation
                        );
                        let body = format!(
                            "## Human-Approved Core PR Proposal (Generation {})\n\n- **Target Ref:** `{}`\n- **Approved By Human:** `true`\n- **Approved At:** `{}`\n\n{}\n\n```json\n{}\n```",
                            claimed.generation,
                            claimed.target_ref,
                            now.to_rfc3339(),
                            claimed.summary,
                            serde_json::to_string_pretty(
                                &self.redaction().redact_json(&claimed.payload)
                            )
                            .unwrap_or_default()
                        );
                        let _ = self
                            .upsert_rsi_meta_wiki_page(
                                &goal,
                                &page_key,
                                &format!(
                                    "RSI Core PR Proposal Gen {}: {}",
                                    claimed.generation, goal.metric_name
                                ),
                                &body,
                            )
                            .await?;
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert("wiki_page_key".into(), json!(page_key));
                            obj.insert("approved_by_human".into(), json!(true));
                            obj.insert("approved_at".into(), json!(now.to_rfc3339()));
                        }
                        Ok((RsiMetaUpgradeStatus::Promoted, payload))
                    }
                    RsiMetaUpgradeKind::RoutingPrior => unreachable!(),
                }
            }
            .await;

            match side_effect {
                Ok((next_status, payload)) => {
                    let safe_payload = self.redaction().redact_json(&payload);
                    repo.complete_claimed_meta_upgrade(
                        upgrade_id,
                        goal_id,
                        &claim_token,
                        next_status,
                        &safe_payload,
                        Utc::now(),
                    )
                    .await
                    .map_err(|err| match err {
                        MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                        other => EngineError::Mission(other),
                    })?
                }
                Err(err) => {
                    let _ = repo
                        .release_meta_upgrade_claim(upgrade_id, goal_id, &claim_token, Utc::now())
                        .await;
                    return Err(err);
                }
            }
        };
        // Post-commit reload & WS broadcast are best-effort so a committed upgrade never returns Err.
        if let Ok(refreshed_goal) = repo.get_goal(goal_id).await {
            if let Ok(mission) = self
                .mission_repo
                .get_mission(&refreshed_goal.mission_id)
                .await
            {
                if let Ok(val) = serde_json::to_value(&mission) {
                    self.broadcast_ws(WsServerEvent::MissionUpdated { mission: val });
                }
            }
        }
        Ok(transitioned)
    }

    /// Rejects a pending outer meta-loop proposal atomically.
    pub async fn reject_rsi_meta_upgrade(
        &self,
        goal_id: &str,
        upgrade_id: &str,
    ) -> EngineResult<RsiMetaUpgrade> {
        let repo = self.rsi_repo();
        let allowed_from = [
            RsiMetaUpgradeStatus::Proposed,
            RsiMetaUpgradeStatus::Validated,
            RsiMetaUpgradeStatus::AwaitingHuman,
        ];
        let rejected = repo
            .transition_meta_upgrade_status(
                upgrade_id,
                goal_id,
                &allowed_from,
                RsiMetaUpgradeStatus::Rejected,
                None,
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                other => EngineError::Mission(other),
            })?;
        if let Ok(refreshed_goal) = repo.get_goal(goal_id).await {
            if let Ok(mission) = self
                .mission_repo
                .get_mission(&refreshed_goal.mission_id)
                .await
            {
                if let Ok(mission_val) = serde_json::to_value(&mission) {
                    self.broadcast_ws(WsServerEvent::MissionUpdated {
                        mission: mission_val,
                    });
                }
            }
        }
        Ok(rejected)
    }

    /// Validates that a resolution payload for an RSI `Needs You` attention item is an object
    /// containing a single unambiguous canonical choice before atomically resolving the row.
    pub fn validate_rsi_attention_choice(
        item: &AttentionItem,
        resolution_payload: &Value,
    ) -> EngineResult<()> {
        let Some(ctx_type) = item
            .context
            .as_ref()
            .and_then(|c| c.get("type"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        if !matches!(
            ctx_type,
            "rsi_goal_stop" | "rsi_goal_status" | "rsi_meta_upgrade"
        ) {
            return Ok(());
        }
        let choice = extract_rsi_attention_choice(resolution_payload)?;
        match ctx_type {
            "rsi_goal_stop" | "rsi_goal_status"
                if !matches!(
                    choice,
                    "Promote winner"
                        | "Resume with exploration"
                        | "Pause goal"
                        | "Keep inspecting"
                        | "Acknowledge"
                        | "Inspect archive"
                ) =>
            {
                return Err(EngineError::InvalidState(format!(
                    "unknown RSI goal attention choice '{choice}'"
                )));
            }
            "rsi_meta_upgrade" if !matches!(choice, "Approve & promote" | "Reject proposal") => {
                return Err(EngineError::InvalidState(format!(
                    "unknown RSI meta-upgrade attention choice '{choice}'"
                )));
            }
            _ => {}
        }
        Ok(())
    }

    /// Reopens an attention item whose post-resolution RSI action failed with a non-conflict
    /// error (e.g. holdout regression) so the operator can inspect and retry cleanly.
    pub async fn reopen_rsi_attention_item(&self, attention_id: &str) -> EngineResult<()> {
        sqlx::query(
            "UPDATE attention_items SET resolved_at = NULL, resolution_payload = NULL WHERE id = ? AND resolved_at IS NOT NULL",
        )
        .bind(attention_id)
        .execute(self.db().pool())
        .await?;
        Ok(())
    }

    /// Executes the concrete RSI control-plane action bound to a resolved `Needs You` item.
    /// Callers MUST have already atomically won `resolve_operator_attention` so actions run once.
    pub async fn resolve_rsi_attention_action(
        self: &Arc<Self>,
        item: &AttentionItem,
        resolution_payload: &Value,
    ) -> EngineResult<Option<Value>> {
        let Some(ctx) = item.context.as_ref() else {
            return Ok(None);
        };
        let Some(ctx_type) = ctx.get("type").and_then(Value::as_str) else {
            return Ok(None);
        };
        if !matches!(
            ctx_type,
            "rsi_goal_stop" | "rsi_goal_status" | "rsi_meta_upgrade"
        ) {
            return Ok(None);
        }
        let choice = extract_rsi_attention_choice(resolution_payload)?;

        match ctx_type {
            "rsi_goal_stop" | "rsi_goal_status" => {
                let goal_id = ctx.get("goal_id").and_then(Value::as_str).ok_or_else(|| {
                    EngineError::InvalidState("RSI attention context missing goal_id".into())
                })?;
                match choice {
                    "Promote winner" => {
                        let candidate_id = ctx
                            .get("best_candidate_id")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let candidate_id = match candidate_id {
                            Some(id) => id,
                            None => self
                                .get_rsi_goal(goal_id)
                                .await?
                                .best_candidate_id
                                .ok_or_else(|| {
                                    EngineError::InvalidState(
                                        "RSI goal has no verified best_candidate_id to promote"
                                            .into(),
                                    )
                                })?,
                        };
                        let promoted = self.promote_rsi_candidate(goal_id, &candidate_id).await?;
                        Ok(Some(json!({
                            "action": "promote_winner",
                            "goal_id": goal_id,
                            "candidate": promoted,
                        })))
                    }
                    "Resume with exploration" => {
                        let repo = self.rsi_repo();
                        // P1 #4 & #5: Idempotently resume & reset stagnant_generations = 0 on PLATEAU_ESCALATED.
                        let goal = repo
                            .resume_goal_for_exploration(goal_id, Utc::now())
                            .await
                            .map_err(|err| match err {
                                MissionError::InvalidTransition(msg) => EngineError::Conflict(msg),
                                other => EngineError::Mission(other),
                            })?;
                        let mut step_warning: Option<String> = None;
                        let (open_in_current, list_failed) = match repo
                            .list_candidates_for_goal(&goal.id)
                            .await
                        {
                            Ok(existing) => (
                                existing.iter().any(|c| {
                                    c.generation == goal.current_generation && c.status.is_open()
                                }),
                                false,
                            ),
                            Err(err) => {
                                let safe = self.redaction().redact_text(&err.to_string());
                                tracing::warn!(
                                    goal_id = %goal.id,
                                    error = %safe,
                                    "resume_with_exploration committed but candidate inspection failed"
                                );
                                step_warning = Some(safe);
                                (false, true)
                            }
                        };
                        let step = if open_in_current || list_failed {
                            None
                        } else {
                            match self.step_rsi_goal(&goal.id).await {
                                Ok(s) => Some(s),
                                Err(err) => {
                                    let safe = self.redaction().redact_text(&err.to_string());
                                    tracing::warn!(
                                        goal_id = %goal.id,
                                        error = %safe,
                                        "resume_with_exploration committed but step failed"
                                    );
                                    step_warning = Some(safe);
                                    None
                                }
                            }
                        };
                        let should_dispatch = match &step {
                            Some(s) => !s.plan.should_stop && !s.candidates.is_empty(),
                            None => open_in_current,
                        };
                        let mut dispatch_warning: Option<String> = None;
                        let dispatched = if should_dispatch {
                            match self.dispatch_pending_rsi_candidates(&goal.id).await {
                                Ok(list) => list,
                                Err(err) => {
                                    let safe = self.redaction().redact_text(&err.to_string());
                                    tracing::warn!(
                                        goal_id = %goal.id,
                                        error = %safe,
                                        "resume_with_exploration succeeded but dispatch failed"
                                    );
                                    dispatch_warning = Some(safe);
                                    Vec::new()
                                }
                            }
                        } else {
                            Vec::new()
                        };
                        let refreshed = repo.get_goal(&goal.id).await.unwrap_or(goal);
                        if let Ok(mission) =
                            self.mission_repo.get_mission(&refreshed.mission_id).await
                        {
                            if let Ok(val) = serde_json::to_value(&mission) {
                                self.broadcast_ws(WsServerEvent::MissionUpdated { mission: val });
                            }
                        }
                        Ok(Some(json!({
                            "action": "resume_with_exploration",
                            "goal_id": goal_id,
                            "goal": refreshed,
                            "step": step,
                            "step_warning": step_warning,
                            "dispatched": dispatched,
                            "dispatch_warning": dispatch_warning,
                        })))
                    }
                    "Pause goal" => {
                        let goal = self.set_rsi_goal_paused(goal_id, true).await?;
                        Ok(Some(json!({
                            "action": "pause_goal",
                            "goal_id": goal_id,
                            "goal": goal,
                        })))
                    }
                    "Keep inspecting" | "Acknowledge" | "Inspect archive" => Ok(Some(json!({
                        "action": "acknowledged",
                        "goal_id": goal_id,
                    }))),
                    other => Err(EngineError::InvalidState(format!(
                        "unknown RSI goal attention choice '{other}'"
                    ))),
                }
            }
            "rsi_meta_upgrade" => {
                let goal_id = ctx.get("goal_id").and_then(Value::as_str).ok_or_else(|| {
                    EngineError::InvalidState("RSI meta-upgrade context missing goal_id".into())
                })?;
                let upgrade_id = ctx
                    .get("meta_upgrade_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        EngineError::InvalidState(
                            "RSI meta-upgrade context missing meta_upgrade_id".into(),
                        )
                    })?;
                match choice {
                    "Approve & promote" => {
                        let applied = self
                            .apply_rsi_meta_upgrade(goal_id, upgrade_id, true)
                            .await?;
                        Ok(Some(json!({
                            "action": "meta_upgrade_promoted",
                            "goal_id": goal_id,
                            "meta_upgrade": applied,
                        })))
                    }
                    "Reject proposal" => {
                        let rejected = self.reject_rsi_meta_upgrade(goal_id, upgrade_id).await?;
                        Ok(Some(json!({
                            "action": "meta_upgrade_rejected",
                            "goal_id": goal_id,
                            "meta_upgrade": rejected,
                        })))
                    }
                    other => Err(EngineError::InvalidState(format!(
                        "unknown RSI meta-upgrade attention choice '{other}'"
                    ))),
                }
            }
            _ => Ok(None),
        }
    }
}

fn is_strict_hex_sha(sha: &str) -> bool {
    (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn extract_rsi_attention_choice(resolution_payload: &Value) -> EngineResult<&str> {
    let Some(obj) = resolution_payload.as_object() else {
        return Err(EngineError::InvalidState(
            "RSI attention resolution payload must be a JSON object".into(),
        ));
    };
    let choice_field = match obj.get("choice") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(EngineError::InvalidState(
                "RSI attention 'choice' field must be a string".into(),
            ));
        }
    };
    let option_field = match obj.get("option") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(EngineError::InvalidState(
                "RSI attention 'option' field must be a string".into(),
            ));
        }
    };
    match (choice_field, option_field) {
        (Some(c), Some(o)) if c != o => Err(EngineError::InvalidState(format!(
            "conflicting RSI attention fields: choice='{c}' vs option='{o}'"
        ))),
        (Some(c), _) | (None, Some(c)) => Ok(c),
        (None, None) => Err(EngineError::InvalidState(
            "RSI attention resolution requires a 'choice' string".into(),
        )),
    }
}

fn extract_routing_prior(payload: &Value) -> Option<(String, String)> {
    let direct_p = payload
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unspecified"));
    let direct_m = payload
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unspecified"));
    if let (Some(p), Some(m)) = (direct_p, direct_m) {
        return Some((p.to_string(), m.to_string()));
    }
    let first = payload
        .get("provider_stats")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())?;
    let p = first
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unspecified"))?;
    let m = first
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unspecified"))?;
    Some((p.to_string(), m.to_string()))
}

fn should_auto_apply_routing_prior(proposal: &RsiMetaUpgrade) -> bool {
    let Some(stats) = proposal
        .payload
        .get("provider_stats")
        .and_then(Value::as_array)
    else {
        return false;
    };
    let Some(top) = stats.first() else {
        return false;
    };
    let kept_count = top.get("kept_count").and_then(Value::as_u64).unwrap_or(0);
    if kept_count < 2 {
        return false;
    }
    if extract_routing_prior(&proposal.payload).is_none() {
        return false;
    }
    let top_rate = top.get("kept_rate").and_then(Value::as_f64).unwrap_or(0.0);
    // Require strict dominance over runner-up if more than one provider/model exists.
    if let Some(second) = stats.get(1) {
        let second_rate = second
            .get("kept_rate")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        top_rate > second_rate
    } else {
        false
    }
}
