use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use opensui_index::{
    LlmWikiManager, LlmWikiUpsertInput, RepoIndexer, WikiCategory, WikiSourceInput,
};
use opensui_missions::{
    compute_meta_loop_proposals, compute_pinned_hashes, compute_provider_efficiency, new_id,
    parse_metric_score, rsi_short_id, select_next_generation_plan, validate_tcb_prefixes,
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

        if let Ok(mission) = self
            .mission_repo
            .get_mission(&updated_goal.mission_id)
            .await
        {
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
