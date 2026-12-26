use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use opensui_db::Database;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

use crate::error::{MissionError, MissionResult};
use crate::mission::new_id;

/// Lease duration before an interrupted `rsi_meta_upgrades` apply claim may be reclaimed.
pub const META_UPGRADE_CLAIM_TTL_SECS: i64 = 300;

fn meta_upgrade_claim_token(now: DateTime<Utc>) -> String {
    format!(
        "{}#{}",
        now.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        new_id("clm")
    )
}

fn meta_upgrade_stale_cutoff(now: DateTime<Utc>) -> String {
    (now - chrono::Duration::seconds(META_UPGRADE_CLAIM_TTL_SECS))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// Security-critical control-plane paths that candidate mutations may never touch.
pub const DEFAULT_FROZEN_TCB_PREFIXES: &[&str] =
    &["crates/opensui-vault/", "crates/opensui-sandbox/"];

macro_rules! rsi_string_enum {
    ($name:ident { $($variant:ident => $db:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $db),+
                }
            }

            pub fn parse(value: &str) -> MissionResult<Self> {
                match value {
                    $($db => Ok(Self::$variant),)+
                    _ => Err(MissionError::Validation(format!(
                        "unknown {} value '{value}'",
                        stringify!($name)
                    ))),
                }
            }
        }

        impl FromStr for $name {
            type Err = MissionError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::parse(value)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

rsi_string_enum!(MetricDirection {
    Maximize => "MAXIMIZE",
    Minimize => "MINIMIZE",
});

rsi_string_enum!(RsiGoalStatus {
    Active => "ACTIVE",
    Paused => "PAUSED",
    TargetReached => "TARGET_REACHED",
    PlateauEscalated => "PLATEAU_ESCALATED",
    BudgetExhausted => "BUDGET_EXHAUSTED",
    Completed => "COMPLETED",
    Failed => "FAILED",
});

impl RsiGoalStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::TargetReached | Self::BudgetExhausted | Self::Completed | Self::Failed
        )
    }
}

rsi_string_enum!(RsiCandidateStrategy {
    Exploit => "EXPLOIT",
    Explore => "EXPLORE",
    MetaUpgrade => "META_UPGRADE",
});

rsi_string_enum!(RsiCandidateStatus {
    Pending => "PENDING",
    Running => "RUNNING",
    Evaluating => "EVALUATING",
    Kept => "KEPT",
    Discarded => "DISCARDED",
    Failed => "FAILED",
    BlockedTcbViolation => "BLOCKED_TCB_VIOLATION",
    Promoted => "PROMOTED",
});

impl RsiCandidateStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Running | Self::Evaluating)
    }

    pub fn is_elite(self) -> bool {
        matches!(self, Self::Kept | Self::Promoted)
    }
}

rsi_string_enum!(RsiMetaUpgradeKind {
    WikiExperimentLesson => "WIKI_EXPERIMENT_LESSON",
    SkillUpdate => "SKILL_UPDATE",
    PlaybookUpdate => "PLAYBOOK_UPDATE",
    RoutingPrior => "ROUTING_PRIOR",
    CorePrProposal => "CORE_PR_PROPOSAL",
});

rsi_string_enum!(RsiMetaUpgradeStatus {
    Proposed => "PROPOSED",
    Validated => "VALIDATED",
    Promoted => "PROMOTED",
    Rejected => "REJECTED",
    AwaitingHuman => "AWAITING_HUMAN",
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiGoal {
    pub id: String,
    pub mission_id: String,
    pub agent_id: String,
    pub repo_path: String,
    pub base_commit_sha: Option<String>,
    pub objective_md: String,
    pub metric_name: String,
    pub metric_direction: MetricDirection,
    pub target_score: Option<f64>,
    pub evaluator_command: String,
    pub evaluator_paths: Vec<String>,
    pub evaluator_hashes: BTreeMap<String, String>,
    pub frozen_tcb_paths: Vec<String>,
    pub hard_invariants: Vec<String>,
    pub max_generations: u32,
    pub parallel_candidates: u32,
    pub plateau_patience: u32,
    pub max_budget_usd: f64,
    pub spent_budget_usd: f64,
    pub meta_loop_interval: u32,
    pub autopilot_enabled: bool,
    pub holdout_evaluator_command: Option<String>,
    pub preferred_provider: Option<String>,
    pub preferred_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
    pub status: RsiGoalStatus,
    pub best_candidate_id: Option<String>,
    pub best_score: Option<f64>,
    pub current_generation: u32,
    pub stagnant_generations: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiCandidate {
    pub id: String,
    pub goal_id: String,
    pub generation: u32,
    pub parent_candidate_id: Option<String>,
    pub strategy: RsiCandidateStrategy,
    pub hypothesis: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub delegated_task_id: Option<String>,
    pub worktree_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub diff_checkpoint_ref: Option<String>,
    pub promoted_branch: Option<String>,
    pub promoted_commit_sha: Option<String>,
    pub holdout_score: Option<f64>,
    pub metric_score: Option<f64>,
    pub invariants_passed: bool,
    pub tcb_intact: bool,
    pub tcb_violation_detail: Option<String>,
    pub verifier_evidence: Option<Value>,
    pub status: RsiCandidateStatus,
    pub lesson_md: Option<String>,
    pub cost_usd: f64,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiMetaUpgrade {
    pub id: String,
    pub goal_id: String,
    pub generation: u32,
    pub upgrade_kind: RsiMetaUpgradeKind,
    pub target_ref: String,
    pub summary: String,
    pub payload: Value,
    pub holdout_baseline_score: Option<f64>,
    pub holdout_candidate_score: Option<f64>,
    pub status: RsiMetaUpgradeStatus,
    pub attention_item_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRsiGoalInput {
    pub id: String,
    pub mission_id: String,
    pub agent_id: String,
    pub repo_path: String,
    pub base_commit_sha: Option<String>,
    pub objective_md: String,
    pub metric_name: String,
    pub metric_direction: MetricDirection,
    pub target_score: Option<f64>,
    pub evaluator_command: String,
    pub evaluator_paths: Vec<String>,
    pub evaluator_hashes: BTreeMap<String, String>,
    pub frozen_tcb_paths: Vec<String>,
    pub hard_invariants: Vec<String>,
    pub max_generations: u32,
    pub parallel_candidates: u32,
    pub plateau_patience: u32,
    pub max_budget_usd: f64,
    pub meta_loop_interval: u32,
    pub autopilot_enabled: bool,
    pub holdout_evaluator_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_environment_id: Option<String>,
}

/// Metadata a caller (orchestrator or API) may register for a candidate.
/// Authoritative scores (`metric_score`, `invariants_passed`, `tcb_intact`) are intentionally
/// absent so the LLM can never self-report or forge evaluation outcomes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordRsiCandidateInput {
    pub id: String,
    pub goal_id: String,
    pub generation: u32,
    pub parent_candidate_id: Option<String>,
    pub strategy: RsiCandidateStrategy,
    pub hypothesis: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub delegated_task_id: Option<String>,
    pub worktree_branch: Option<String>,
    pub commit_sha: Option<String>,
    pub diff_checkpoint_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateEvaluationCommit {
    pub candidate_id: String,
    pub goal_id: String,
    pub evaluator_succeeded: bool,
    pub metric_score: Option<f64>,
    pub invariants_passed: bool,
    pub tcb_intact: bool,
    pub tcb_violation_detail: Option<String>,
    pub verifier_evidence: Value,
    pub lesson_md: Option<String>,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TcbVerificationReport {
    pub intact: bool,
    pub violations: Vec<String>,
    pub verified_hashes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParentSelectionSlot {
    pub slot_index: u32,
    pub strategy: RsiCandidateStrategy,
    pub parent_candidate_id: Option<String>,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParentSelectionPlan {
    pub next_generation: u32,
    pub should_stop: bool,
    pub stop_reason: Option<String>,
    pub slots: Vec<ParentSelectionSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderEfficiencyStat {
    pub provider: String,
    pub model: String,
    pub total_candidates: u32,
    pub kept_count: u32,
    pub discarded_count: u32,
    pub failed_count: u32,
    pub blocked_tcb_count: u32,
    pub kept_rate: f64,
    pub mean_score_delta: Option<f64>,
    pub total_cost_usd: f64,
    pub mean_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiArchiveSnapshot {
    pub goal: RsiGoal,
    pub candidates: Vec<RsiCandidate>,
    pub meta_upgrades: Vec<RsiMetaUpgrade>,
    pub provider_stats: Vec<ProviderEfficiencyStat>,
    pub next_plan: ParentSelectionPlan,
}

#[derive(Debug, Clone)]
pub struct EvaluationCommitResult {
    pub goal: RsiGoal,
    pub candidate: RsiCandidate,
    pub transitioned_goal_status: Option<RsiGoalStatus>,
}

pub fn rsi_short_id(goal_id: &str) -> String {
    let trimmed = goal_id.strip_prefix("rsi_").unwrap_or(goal_id);
    let cleaned: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(12)
        .collect();
    if cleaned.is_empty() {
        "goal".to_string()
    } else {
        cleaned
    }
}

/// Validates caller-supplied frozen TCB path prefixes strictly, failing closed on any
/// invalid, absolute, backslash, drive-prefixed, or parent-traversal path, and always
/// includes `DEFAULT_FROZEN_TCB_PREFIXES`.
pub fn validate_tcb_prefixes(extra_prefixes: &[String]) -> MissionResult<Vec<String>> {
    let mut set = BTreeSet::new();
    for prefix in DEFAULT_FROZEN_TCB_PREFIXES {
        set.insert((*prefix).to_string());
    }
    for raw in extra_prefixes {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(MissionError::Validation(
                "frozen_tcb_paths entries cannot be empty".into(),
            ));
        }
        let trailing_slash = trimmed.ends_with('/');
        let without_trailing = trimmed.trim_end_matches('/');
        let norm = normalize_relative_path(without_trailing)?;
        let entry = if trailing_slash {
            format!("{norm}/")
        } else {
            norm
        };
        set.insert(entry);
    }
    Ok(set.into_iter().collect())
}

pub fn normalize_tcb_prefixes(extra_prefixes: &[String]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for prefix in DEFAULT_FROZEN_TCB_PREFIXES {
        set.insert((*prefix).to_string());
    }
    for raw in extra_prefixes {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let trailing_slash = trimmed.ends_with('/');
        if let Ok(norm) = normalize_relative_path(trimmed.trim_end_matches('/')) {
            let entry = if trailing_slash {
                format!("{norm}/")
            } else {
                norm
            };
            set.insert(entry);
        }
    }
    set.into_iter().collect()
}

/// Validates a repository-relative POSIX path, rejecting absolute paths, backslashes, NUL bytes,
/// `.` segments, and `..` traversal attempts.
pub fn normalize_relative_path(raw: &str) -> MissionResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MissionError::Validation("path cannot be empty".into()));
    }
    if trimmed.contains('\0') || trimmed.contains('\\') {
        return Err(MissionError::Validation(format!(
            "invalid path characters in '{trimmed}'"
        )));
    }
    if trimmed.starts_with('/') {
        return Err(MissionError::Validation(format!(
            "absolute path '{trimmed}' is not permitted"
        )));
    }
    // Reject Windows drive prefixes such as `C:/foo` or `C:foo`.
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(MissionError::Validation(format!(
            "drive-prefixed path '{trimmed}' is not permitted"
        )));
    }

    let path = Path::new(trimmed);
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| MissionError::Validation("non-UTF-8 path segment".into()))?;
                if s.is_empty() {
                    continue;
                }
                parts.push(s);
            }
            Component::ParentDir => {
                return Err(MissionError::Validation(format!(
                    "parent traversal '..' is not permitted in '{trimmed}'"
                )));
            }
            Component::CurDir => {
                // Skip benign leading `./` while preventing empty result.
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(MissionError::Validation(format!(
                    "absolute path '{trimmed}' is not permitted"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(MissionError::Validation(format!(
            "path '{trimmed}' resolves to repository root"
        )));
    }
    Ok(parts.join("/"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Normalizes CRLF (`\r\n`) line endings to LF (`\n`) for non-binary text files (no NUL byte)
/// so pinned evaluator SHA-256 verification is deterministic across Linux, macOS, and Windows
/// (`core.autocrlf=true`) worktrees and Git blobs while keeping binary files byte-for-byte exact.
fn canonical_tcb_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if bytes.contains(&0) || !bytes.windows(2).any(|w| w == b"\r\n") {
        return std::borrow::Cow::Borrowed(bytes);
    }
    let mut normalized = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'\r' && idx + 1 < bytes.len() && bytes[idx + 1] == b'\n' {
            normalized.push(b'\n');
            idx += 2;
        } else {
            normalized.push(bytes[idx]);
            idx += 1;
        }
    }
    std::borrow::Cow::Owned(normalized)
}

fn tcb_sha256_hex(bytes: &[u8]) -> String {
    sha256_hex(&canonical_tcb_bytes(bytes))
}

/// Verifies that raw `bytes` match an expected SHA-256 hex digest (case-insensitive).
pub fn verify_bytes_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    sha256_hex(bytes).eq_ignore_ascii_case(expected_hex)
}

/// Verifies TCB evaluator bytes against an expected SHA-256 hex digest (case-insensitive).
/// Uses canonical line-ending-normalized hashing for text files (`\r\n` -> `\n`, binary files
/// containing NUL bytes remain byte-for-byte exact), with exact raw-byte fallback for goals
/// pinned prior to line-ending canonicalization.
pub fn verify_tcb_bytes_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    tcb_sha256_hex(bytes).eq_ignore_ascii_case(expected_hex)
        || sha256_hex(bytes).eq_ignore_ascii_case(expected_hex)
}

fn resolve_no_symlink_file(canonical_root: &Path, rel: &str) -> MissionResult<PathBuf> {
    let mut current = canonical_root.to_path_buf();
    for segment in rel.split('/') {
        current.push(segment);
        let meta = fs::symlink_metadata(&current).map_err(|e| {
            MissionError::Validation(format!("pinned path '{rel}' is inaccessible: {e}"))
        })?;
        if meta.file_type().is_symlink() {
            return Err(MissionError::Validation(format!(
                "symlink component rejected for pinned path '{rel}'"
            )));
        }
    }
    let meta = fs::symlink_metadata(&current).map_err(|e| {
        MissionError::Validation(format!("pinned path '{rel}' is inaccessible: {e}"))
    })?;
    if !meta.is_file() {
        return Err(MissionError::Validation(format!(
            "pinned path '{rel}' must be a regular file"
        )));
    }
    let canonical = fs::canonicalize(&current).map_err(|e| {
        MissionError::Validation(format!("cannot canonicalize pinned path '{rel}': {e}"))
    })?;
    if !canonical.starts_with(canonical_root) {
        return Err(MissionError::Validation(format!(
            "pinned path '{rel}' escapes repository root"
        )));
    }
    Ok(canonical)
}

/// Computes SHA-256 hashes for all evaluator files relative to `repo_root`.
/// Fails closed if any path is invalid, traverses outside `repo_root`, traverses a symlink,
/// or is missing / not a regular file.
pub fn compute_pinned_hashes(
    repo_root: &Path,
    evaluator_paths: &[String],
) -> MissionResult<BTreeMap<String, String>> {
    let canonical_root = fs::canonicalize(repo_root).map_err(|e| {
        MissionError::Validation(format!(
            "cannot canonicalize repository root '{}': {e}",
            repo_root.display()
        ))
    })?;
    let mut hashes = BTreeMap::new();
    for raw in evaluator_paths {
        let rel = normalize_relative_path(raw)?;
        let resolved = resolve_no_symlink_file(&canonical_root, &rel)?;
        let bytes = fs::read(&resolved).map_err(|e| {
            MissionError::Validation(format!("failed to read evaluator file '{rel}': {e}"))
        })?;
        hashes.insert(rel, tcb_sha256_hex(&bytes));
    }
    Ok(hashes)
}

fn path_matches_prefix(changed_rel: &str, rule: &str) -> bool {
    let cleaned = rule.trim().replace('\\', "/");
    if cleaned.is_empty() {
        return false;
    }
    let changed_lower = changed_rel.to_ascii_lowercase();
    let rule_lower = cleaned.trim_end_matches('/').to_ascii_lowercase();
    changed_lower == rule_lower
        || changed_lower
            .strip_prefix(&rule_lower)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Verifies both candidate diff paths AND on-disk SHA-256 hashes against the pinned evaluator
/// contract and frozen TCB prefixes (`crates/opensui-vault/`, `crates/opensui-sandbox/`).
pub fn verify_tcb_integrity(
    repo_root: &Path,
    pinned_hashes: &BTreeMap<String, String>,
    frozen_tcb_paths: &[String],
    changed_files: &[String],
) -> TcbVerificationReport {
    let mut violations = Vec::new();
    let mut verified_hashes = BTreeMap::new();
    let effective_frozen = normalize_tcb_prefixes(frozen_tcb_paths);

    // 1. Check declared/detected diff paths against evaluator files and frozen TCB prefixes.
    for raw_changed in changed_files {
        let trimmed = raw_changed.trim();
        if trimmed.is_empty() {
            continue;
        }
        let norm = match normalize_relative_path(trimmed) {
            Ok(p) => p,
            Err(err) => {
                violations.push(format!("unsafe changed path '{trimmed}': {err}"));
                continue;
            }
        };
        if pinned_hashes.contains_key(&norm)
            || pinned_hashes
                .keys()
                .any(|pinned| path_matches_prefix(&norm, pinned))
        {
            violations.push(format!("candidate modified pinned evaluator path '{norm}'"));
        }
        for prefix in &effective_frozen {
            if path_matches_prefix(&norm, prefix) {
                violations.push(format!(
                    "candidate modified frozen TCB path '{norm}' (rule: '{prefix}')"
                ));
                break;
            }
        }
    }

    // 2. Re-hash every pinned evaluator file directly on disk (catches untracked/self-modifying tampering).
    let canonical_root = match fs::canonicalize(repo_root) {
        Ok(root) => root,
        Err(err) => {
            violations.push(format!("evaluation root cannot be canonicalized: {err}"));
            return TcbVerificationReport {
                intact: false,
                violations,
                verified_hashes,
            };
        }
    };

    for (rel, expected_hash) in pinned_hashes {
        let norm = match normalize_relative_path(rel) {
            Ok(p) => p,
            Err(err) => {
                violations.push(format!("invalid pinned evaluator path '{rel}': {err}"));
                continue;
            }
        };
        let resolved = match resolve_no_symlink_file(&canonical_root, &norm) {
            Ok(path) => path,
            Err(err) => {
                violations.push(format!("pinned evaluator file integrity error: {err}"));
                continue;
            }
        };
        let bytes = match fs::read(&resolved) {
            Ok(b) => b,
            Err(err) => {
                violations.push(format!("failed to read pinned evaluator '{norm}': {err}"));
                continue;
            }
        };
        let canonical_hash = tcb_sha256_hex(&bytes);
        let matched = canonical_hash.eq_ignore_ascii_case(expected_hash)
            || sha256_hex(&bytes).eq_ignore_ascii_case(expected_hash);
        verified_hashes.insert(norm.clone(), canonical_hash.clone());
        if !matched {
            violations.push(format!(
                "SHA-256 mismatch on pinned evaluator '{norm}': expected {expected_hash}, got {canonical_hash}"
            ));
        }
    }

    TcbVerificationReport {
        intact: violations.is_empty(),
        violations,
        verified_hashes,
    }
}

fn parse_finite_f64(token: &str) -> Option<f64> {
    let cleaned = token
        .trim()
        .trim_end_matches([',', ';', ')', ']'])
        .trim_start_matches(['(', '[']);
    if cleaned.is_empty() {
        return None;
    }
    let value = cleaned.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// Deterministically extracts a finite metric score from evaluator stdout:
/// 1. Last `OPENSUI_METRIC=<float>` marker (fails closed if the last marker is non-finite/invalid)
/// 2. Last JSON object line with numeric `"score"` or `"metric"` field
/// 3. Full stdout JSON object with numeric `"score"` or `"metric"` field
/// 4. Standalone final non-empty line that parses directly as a finite `f64`
pub fn parse_metric_score(stdout: &str) -> Option<f64> {
    // Pass 1: explicit OPENSUI_METRIC=<value> (scan every occurrence on every line).
    let mut saw_marker = false;
    let mut marker_score: Option<f64> = None;
    for line in stdout.lines() {
        for (idx, _) in line.match_indices("OPENSUI_METRIC=") {
            saw_marker = true;
            let tail = &line[idx + "OPENSUI_METRIC=".len()..];
            let token = tail.split_whitespace().next().unwrap_or("");
            marker_score = parse_finite_f64(token);
        }
    }
    if saw_marker {
        return marker_score;
    }

    // Pass 2: JSON object line with numeric `score` or `metric`
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
            continue;
        }
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            if let Some(v) = map.get("score").or_else(|| map.get("metric")) {
                return v.as_f64().filter(|n| n.is_finite());
            }
        }
    }

    // Pass 3: full stdout JSON object
    let trimmed = stdout.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            if let Some(v) = map.get("score").or_else(|| map.get("metric")) {
                return v.as_f64().filter(|n| n.is_finite());
            }
        }
    }

    // Pass 4: standalone final non-empty line that is strictly a finite numeric value.
    let last_line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    last_line.parse::<f64>().ok().filter(|n| n.is_finite())
}

pub fn is_strictly_better(direction: MetricDirection, score: f64, best: Option<f64>) -> bool {
    if !score.is_finite() {
        return false;
    }
    let Some(current_best) = best else {
        return true;
    };
    if !current_best.is_finite() {
        return true;
    }
    match direction {
        MetricDirection::Maximize => score > current_best,
        MetricDirection::Minimize => score < current_best,
    }
}

pub fn is_target_reached(
    direction: MetricDirection,
    score: Option<f64>,
    target: Option<f64>,
) -> bool {
    let (Some(score), Some(target)) = (score, target) else {
        return false;
    };
    if !score.is_finite() || !target.is_finite() {
        return false;
    }
    match direction {
        MetricDirection::Maximize => score >= target,
        MetricDirection::Minimize => score <= target,
    }
}

fn score_cmp(direction: MetricDirection, a: f64, b: f64) -> std::cmp::Ordering {
    match direction {
        MetricDirection::Maximize => b.total_cmp(&a),
        MetricDirection::Minimize => a.total_cmp(&b),
    }
}

/// Evaluates stopping guards and allocates the next generation's `EXPLOIT`/`EXPLORE` slots.
pub fn select_next_generation_plan(
    goal: &RsiGoal,
    candidates: &[RsiCandidate],
) -> ParentSelectionPlan {
    let next_generation = goal.current_generation.saturating_add(1);

    if goal.status != RsiGoalStatus::Active {
        return ParentSelectionPlan {
            next_generation,
            should_stop: true,
            stop_reason: Some(goal.status.as_str().to_string()),
            slots: Vec::new(),
        };
    }
    if is_target_reached(goal.metric_direction, goal.best_score, goal.target_score) {
        return ParentSelectionPlan {
            next_generation,
            should_stop: true,
            stop_reason: Some(RsiGoalStatus::TargetReached.as_str().to_string()),
            slots: Vec::new(),
        };
    }
    if goal.spent_budget_usd >= goal.max_budget_usd {
        return ParentSelectionPlan {
            next_generation,
            should_stop: true,
            stop_reason: Some(RsiGoalStatus::BudgetExhausted.as_str().to_string()),
            slots: Vec::new(),
        };
    }
    if goal.stagnant_generations >= goal.plateau_patience {
        return ParentSelectionPlan {
            next_generation,
            should_stop: true,
            stop_reason: Some(RsiGoalStatus::PlateauEscalated.as_str().to_string()),
            slots: Vec::new(),
        };
    }
    if goal.current_generation >= goal.max_generations {
        return ParentSelectionPlan {
            next_generation,
            should_stop: true,
            stop_reason: Some(RsiGoalStatus::Completed.as_str().to_string()),
            slots: Vec::new(),
        };
    }

    let parallel = goal.parallel_candidates.clamp(1, 16);
    let mut elites: Vec<&RsiCandidate> = candidates
        .iter()
        .filter(|c| {
            c.status.is_elite()
                && c.tcb_intact
                && c.invariants_passed
                && c.metric_score.is_some_and(f64::is_finite)
        })
        .collect();
    elites.sort_by(|a, b| {
        let sa = a.metric_score.unwrap_or(0.0);
        let sb = b.metric_score.unwrap_or(0.0);
        score_cmp(goal.metric_direction, sa, sb)
            .then_with(|| b.generation.cmp(&a.generation))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut child_counts: HashMap<Option<&str>, usize> = HashMap::new();
    for cand in candidates {
        *child_counts
            .entry(cand.parent_candidate_id.as_deref())
            .or_insert(0) += 1;
    }

    // Exploration allocation: at least 1 explore slot when parallel >= 2, and half+ when stagnant.
    let explore_slots = if parallel == 1 {
        u32::from(goal.stagnant_generations > 0 || elites.is_empty())
    } else if goal.stagnant_generations > 0 {
        parallel.div_ceil(2)
    } else {
        1
    };
    let exploit_slots = parallel.saturating_sub(explore_slots);

    let mut slots = Vec::with_capacity(parallel as usize);
    let mut explore_pool: Vec<&RsiCandidate> = elites.clone();
    explore_pool.sort_by(|a, b| {
        let ca = child_counts.get(&Some(a.id.as_str())).copied().unwrap_or(0);
        let cb = child_counts.get(&Some(b.id.as_str())).copied().unwrap_or(0);
        ca.cmp(&cb)
            .then_with(|| a.generation.cmp(&b.generation))
            .then_with(|| a.id.cmp(&b.id))
    });

    for idx in 0..exploit_slots {
        let parent = if elites.is_empty() {
            None
        } else {
            let pick = elites[(idx as usize) % elites.len().min(2)];
            Some(pick.id.clone())
        };
        let rationale = match &parent {
            Some(id) => format!("exploit elite ancestor {id}"),
            None => "establish baseline from repository HEAD".to_string(),
        };
        slots.push(ParentSelectionSlot {
            slot_index: idx,
            strategy: if elites.is_empty() {
                RsiCandidateStrategy::Explore
            } else {
                RsiCandidateStrategy::Exploit
            },
            parent_candidate_id: parent,
            rationale,
        });
    }

    for offset in 0..explore_slots {
        let slot_index = exploit_slots + offset;
        let root_children = child_counts.get(&None).copied().unwrap_or(0);
        let pick_root = explore_pool.is_empty()
            || (goal.stagnant_generations > 0 && offset == 0 && root_children <= 1);
        let (parent, rationale) = if pick_root {
            (
                None,
                "explore fresh branch from repository HEAD to escape local optima".to_string(),
            )
        } else {
            let ancestor = explore_pool[(offset as usize) % explore_pool.len()];
            (
                Some(ancestor.id.clone()),
                format!("explore under-expanded kept ancestor {}", ancestor.id),
            )
        };
        slots.push(ParentSelectionSlot {
            slot_index,
            strategy: RsiCandidateStrategy::Explore,
            parent_candidate_id: parent,
            rationale,
        });
    }

    ParentSelectionPlan {
        next_generation,
        should_stop: false,
        stop_reason: None,
        slots,
    }
}

pub fn compute_provider_efficiency(candidates: &[RsiCandidate]) -> Vec<ProviderEfficiencyStat> {
    let score_by_id: HashMap<&str, f64> = candidates
        .iter()
        .filter_map(|c| {
            c.metric_score
                .filter(|s| s.is_finite())
                .map(|s| (c.id.as_str(), s))
        })
        .collect();

    #[derive(Default)]
    struct Acc {
        total: u32,
        kept: u32,
        discarded: u32,
        failed: u32,
        blocked: u32,
        total_cost: f64,
        deltas: Vec<f64>,
    }

    let mut groups: BTreeMap<(String, String), Acc> = BTreeMap::new();
    for cand in candidates {
        if cand.status.is_open() {
            continue;
        }
        let provider = cand
            .provider
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("unspecified")
            .to_string();
        let model = cand
            .model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("unspecified")
            .to_string();
        let acc = groups.entry((provider, model)).or_default();
        acc.total += 1;
        acc.total_cost += if cand.cost_usd.is_finite() && cand.cost_usd > 0.0 {
            cand.cost_usd
        } else {
            0.0
        };
        match cand.status {
            RsiCandidateStatus::Kept | RsiCandidateStatus::Promoted => acc.kept += 1,
            RsiCandidateStatus::Discarded => acc.discarded += 1,
            RsiCandidateStatus::Failed => acc.failed += 1,
            RsiCandidateStatus::BlockedTcbViolation => acc.blocked += 1,
            RsiCandidateStatus::Pending
            | RsiCandidateStatus::Running
            | RsiCandidateStatus::Evaluating => {}
        }
        if let (Some(score), Some(parent_id)) = (
            cand.metric_score.filter(|s| s.is_finite()),
            cand.parent_candidate_id.as_deref(),
        ) {
            if let Some(parent_score) = score_by_id.get(parent_id) {
                acc.deltas.push(score - parent_score);
            }
        }
    }

    let mut stats: Vec<ProviderEfficiencyStat> = groups
        .into_iter()
        .map(|((provider, model), acc)| {
            let kept_rate = if acc.total == 0 {
                0.0
            } else {
                acc.kept as f64 / acc.total as f64
            };
            let mean_score_delta = if acc.deltas.is_empty() {
                None
            } else {
                Some(acc.deltas.iter().sum::<f64>() / acc.deltas.len() as f64)
            };
            let mean_cost_usd = if acc.total == 0 {
                0.0
            } else {
                acc.total_cost / acc.total as f64
            };
            ProviderEfficiencyStat {
                provider,
                model,
                total_candidates: acc.total,
                kept_count: acc.kept,
                discarded_count: acc.discarded,
                failed_count: acc.failed,
                blocked_tcb_count: acc.blocked,
                kept_rate,
                mean_score_delta,
                total_cost_usd: acc.total_cost,
                mean_cost_usd,
            }
        })
        .collect();

    stats.sort_by(|a, b| {
        b.kept_rate
            .total_cmp(&a.kept_rate)
            .then_with(|| a.total_cost_usd.total_cmp(&b.total_cost_usd))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model.cmp(&b.model))
    });
    stats
}

/// Computes bounded outer meta-loop upgrade proposals from verified experiment history.
pub fn compute_meta_loop_proposals(
    goal: &RsiGoal,
    candidates: &[RsiCandidate],
    generation: u32,
) -> Vec<RsiMetaUpgrade> {
    let now = Utc::now();
    let short = rsi_short_id(&goal.id);
    let evaluated: Vec<&RsiCandidate> = candidates.iter().filter(|c| !c.status.is_open()).collect();
    if evaluated.is_empty() {
        return Vec::new();
    }

    let kept_count = evaluated.iter().filter(|c| c.status.is_elite()).count();
    let discarded_count = evaluated
        .iter()
        .filter(|c| c.status == RsiCandidateStatus::Discarded)
        .count();
    let failed_count = evaluated
        .iter()
        .filter(|c| c.status == RsiCandidateStatus::Failed)
        .count();
    let blocked_count = evaluated
        .iter()
        .filter(|c| c.status == RsiCandidateStatus::BlockedTcbViolation)
        .count();

    let stats = compute_provider_efficiency(candidates);
    let baseline_score = candidates
        .iter()
        .filter(|c| {
            c.tcb_intact && c.invariants_passed && c.metric_score.is_some_and(f64::is_finite)
        })
        .min_by_key(|c| (c.generation, c.created_at))
        .and_then(|c| c.metric_score);
    let best_candidate = goal
        .best_candidate_id
        .as_deref()
        .and_then(|id| candidates.iter().find(|c| c.id == id));

    let mut proposals = Vec::new();

    // 1. Always distill a Wiki experiment lesson summary.
    proposals.push(RsiMetaUpgrade {
        id: new_id("rmu"),
        goal_id: goal.id.clone(),
        generation,
        upgrade_kind: RsiMetaUpgradeKind::WikiExperimentLesson,
        target_ref: format!("experiments/rsi-{short}"),
        summary: format!(
            "Gen {generation} synthesis: {kept_count} kept, {discarded_count} discarded, {failed_count} failed, {blocked_count} TCB-blocked (best {}: {}).",
            goal.metric_name,
            goal.best_score
                .map(|s| format!("{s:.4}"))
                .unwrap_or_else(|| "none".into())
        ),
        payload: json!({
            "kept_count": kept_count,
            "discarded_count": discarded_count,
            "failed_count": failed_count,
            "blocked_tcb_count": blocked_count,
            "best_score": goal.best_score,
            "best_candidate_id": goal.best_candidate_id,
        }),
        holdout_baseline_score: baseline_score,
        holdout_candidate_score: goal.best_score,
        status: RsiMetaUpgradeStatus::Validated,
        attention_item_id: None,
        created_at: now,
        updated_at: now,
    });

    // 2. Routing prior whenever at least 2 evaluated candidates exist.
    if let Some(top) = stats.first() {
        if evaluated.len() >= 2 {
            proposals.push(RsiMetaUpgrade {
                id: new_id("rmu"),
                goal_id: goal.id.clone(),
                generation,
                upgrade_kind: RsiMetaUpgradeKind::RoutingPrior,
                target_ref: format!("router:rsi-{short}"),
                summary: format!(
                    "Prefer {}/{} ({:.0}% kept rate, ${:.3} mean cost) for {} candidates.",
                    top.provider,
                    top.model,
                    top.kept_rate * 100.0,
                    top.mean_cost_usd,
                    goal.metric_name
                ),
                payload: json!({
                    "provider": top.provider,
                    "model": top.model,
                    "kept_rate": top.kept_rate,
                    "kept_count": top.kept_count,
                    "total_candidates": top.total_candidates,
                    "mean_cost_usd": top.mean_cost_usd,
                    "provider_stats": stats,
                }),
                holdout_baseline_score: baseline_score,
                holdout_candidate_score: goal.best_score,
                status: RsiMetaUpgradeStatus::Proposed,
                attention_item_id: None,
                created_at: now,
                updated_at: now,
            });
        }
    }

    // 3. Skill / Playbook refinement when stagnation or repeated failures appear.
    if goal.stagnant_generations >= 2 || failed_count + discarded_count >= 3 {
        let kind = if goal.stagnant_generations >= 2 {
            RsiMetaUpgradeKind::PlaybookUpdate
        } else {
            RsiMetaUpgradeKind::SkillUpdate
        };
        proposals.push(RsiMetaUpgrade {
            id: new_id("rmu"),
            goal_id: goal.id.clone(),
            generation,
            upgrade_kind: kind,
            target_ref: match kind {
                RsiMetaUpgradeKind::PlaybookUpdate => format!("playbooks/rsi-{short}"),
                _ => format!("skills/rsi-{short}"),
            },
            summary: format!(
                "Shift hypothesis playbook after {} stagnant generation(s) and {} non-kept trial(s): increase EXPLORE ratio and narrow edit scopes.",
                goal.stagnant_generations,
                failed_count + discarded_count
            ),
            payload: json!({
                "stagnant_generations": goal.stagnant_generations,
                "failed_count": failed_count,
                "discarded_count": discarded_count,
            }),
            holdout_baseline_score: baseline_score,
            holdout_candidate_score: goal.best_score,
            status: RsiMetaUpgradeStatus::Proposed,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        });
    }

    // 4. Human-gated core PR proposal for verified winner, plateau, or TCB violation incident.
    let has_improved = match (best_candidate.and_then(|c| c.metric_score), baseline_score) {
        (Some(best), Some(base)) => is_strictly_better(goal.metric_direction, best, Some(base)),
        (Some(_), None) => true,
        _ => false,
    };
    if has_improved || goal.stagnant_generations >= goal.plateau_patience || blocked_count > 0 {
        let summary = if blocked_count > 0 {
            format!(
                "Human review required: {blocked_count} TCB violation(s) blocked during gen {generation}; inspect evaluator boundaries before resuming."
            )
        } else if let Some(winner) = best_candidate {
            format!(
                "Core PR proposal: promote verified winner {} ({}={:.4}) after gen {generation}.",
                winner.id,
                goal.metric_name,
                winner.metric_score.unwrap_or(0.0)
            )
        } else {
            format!(
                "Human review required: evolution plateaued after {} stagnant generation(s).",
                goal.stagnant_generations
            )
        };
        proposals.push(RsiMetaUpgrade {
            id: new_id("rmu"),
            goal_id: goal.id.clone(),
            generation,
            upgrade_kind: RsiMetaUpgradeKind::CorePrProposal,
            target_ref: best_candidate
                .and_then(|c| c.worktree_branch.clone().or_else(|| c.commit_sha.clone()))
                .unwrap_or_else(|| format!("rsi-{short}-gen-{generation}")),
            summary,
            payload: json!({
                "best_candidate_id": best_candidate.map(|c| c.id.clone()),
                "best_commit_sha": best_candidate.and_then(|c| c.commit_sha.clone()),
                "best_branch": best_candidate.and_then(|c| c.worktree_branch.clone()),
                "blocked_tcb_count": blocked_count,
                "stagnant_generations": goal.stagnant_generations,
            }),
            holdout_baseline_score: baseline_score,
            holdout_candidate_score: goal.best_score,
            status: RsiMetaUpgradeStatus::AwaitingHuman,
            attention_item_id: None,
            created_at: now,
            updated_at: now,
        });
    }

    proposals
}

#[derive(Debug, Clone)]
pub struct RsiRepository {
    pool: SqlitePool,
}

impl RsiRepository {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn from_database(database: &Database) -> Self {
        Self {
            pool: database.pool().clone(),
        }
    }

    pub async fn insert_goal(
        &self,
        input: &CreateRsiGoalInput,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiGoal> {
        let now_s = now.to_rfc3339();
        let evaluator_paths_json = serde_json::to_string(&input.evaluator_paths)?;
        let evaluator_hashes_json = serde_json::to_string(&input.evaluator_hashes)?;
        let frozen_tcb_paths_json = serde_json::to_string(&input.frozen_tcb_paths)?;
        let hard_invariants_json = serde_json::to_string(&input.hard_invariants)?;

        sqlx::query(
            r#"INSERT INTO rsi_goals (
                id, mission_id, agent_id, repo_path, base_commit_sha, objective_md,
                metric_name, metric_direction, target_score,
                evaluator_command, evaluator_paths_json, evaluator_hashes_json,
                frozen_tcb_paths_json, hard_invariants_json,
                max_generations, parallel_candidates, plateau_patience,
                max_budget_usd, spent_budget_usd, meta_loop_interval,
                autopilot_enabled, holdout_evaluator_command, preferred_provider, preferred_model,
                target_environment_id,
                status, best_candidate_id, best_score,
                current_generation, stagnant_generations,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0.0, ?, ?, ?, NULL, NULL, ?, 'ACTIVE', NULL, NULL, 0, 0, ?, ?)"#,
        )
        .bind(&input.id)
        .bind(&input.mission_id)
        .bind(&input.agent_id)
        .bind(&input.repo_path)
        .bind(&input.base_commit_sha)
        .bind(&input.objective_md)
        .bind(&input.metric_name)
        .bind(input.metric_direction.as_str())
        .bind(input.target_score)
        .bind(&input.evaluator_command)
        .bind(&evaluator_paths_json)
        .bind(&evaluator_hashes_json)
        .bind(&frozen_tcb_paths_json)
        .bind(&hard_invariants_json)
        .bind(i64::from(input.max_generations))
        .bind(i64::from(input.parallel_candidates))
        .bind(i64::from(input.plateau_patience))
        .bind(input.max_budget_usd)
        .bind(i64::from(input.meta_loop_interval))
        .bind(i64::from(input.autopilot_enabled))
        .bind(&input.holdout_evaluator_command)
        .bind(
            input
                .target_environment_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
        .bind(&now_s)
        .bind(&now_s)
        .execute(&self.pool)
        .await?;

        self.get_goal(&input.id).await
    }

    pub async fn get_goal(&self, goal_id: &str) -> MissionResult<RsiGoal> {
        let row = sqlx::query("SELECT * FROM rsi_goals WHERE id = ?")
            .bind(goal_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("rsi goal {goal_id}")))?;
        decode_goal(&row)
    }

    pub async fn get_goal_by_mission(&self, mission_id: &str) -> MissionResult<Option<RsiGoal>> {
        let row = sqlx::query("SELECT * FROM rsi_goals WHERE mission_id = ?")
            .bind(mission_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(decode_goal).transpose()
    }

    pub async fn list_goals(&self) -> MissionResult<Vec<RsiGoal>> {
        let rows = sqlx::query("SELECT * FROM rsi_goals ORDER BY updated_at DESC, id ASC")
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(decode_goal).collect()
    }

    pub async fn update_goal_status(
        &self,
        goal_id: &str,
        next: RsiGoalStatus,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiGoal> {
        let res = sqlx::query("UPDATE rsi_goals SET status = ?, updated_at = ? WHERE id = ?")
            .bind(next.as_str())
            .bind(now.to_rfc3339())
            .bind(goal_id)
            .execute(&self.pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(MissionError::NotFound(format!("rsi goal {goal_id}")));
        }
        self.get_goal(goal_id).await
    }

    /// Compare-and-swap transition from `ACTIVE` to `next`. Returns `Ok(None)` when the goal
    /// was concurrently paused or transitioned so callers never overwrite a concurrent pause.
    pub async fn update_goal_status_if_active(
        &self,
        goal_id: &str,
        next: RsiGoalStatus,
        now: DateTime<Utc>,
    ) -> MissionResult<Option<RsiGoal>> {
        let res = sqlx::query(
            "UPDATE rsi_goals SET status = ?, updated_at = ? WHERE id = ? AND status = 'ACTIVE'",
        )
        .bind(next.as_str())
        .bind(now.to_rfc3339())
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Ok(None);
        }
        Ok(Some(self.get_goal(goal_id).await?))
    }

    /// Atomically resumes a `PLATEAU_ESCALATED` (resetting `stagnant_generations = 0`) or
    /// `PAUSED` goal into `ACTIVE`. Returns the goal unchanged if already `ACTIVE`.
    pub async fn resume_goal_for_exploration(
        &self,
        goal_id: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiGoal> {
        let now_s = now.to_rfc3339();
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_res: MissionResult<RsiGoal> = async {
            let row = sqlx::query("SELECT * FROM rsi_goals WHERE id = ?")
                .bind(goal_id)
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| MissionError::NotFound(format!("rsi goal {goal_id}")))?;
            let goal = decode_goal(&row)?;
            match goal.status {
                RsiGoalStatus::PlateauEscalated => {
                    sqlx::query(
                        "UPDATE rsi_goals SET status = 'ACTIVE', stagnant_generations = 0, updated_at = ? WHERE id = ? AND status = 'PLATEAU_ESCALATED'",
                    )
                    .bind(&now_s)
                    .bind(goal_id)
                    .execute(&mut *conn)
                    .await?;
                }
                RsiGoalStatus::Paused => {
                    sqlx::query(
                        "UPDATE rsi_goals SET status = 'ACTIVE', updated_at = ? WHERE id = ? AND status = 'PAUSED'",
                    )
                    .bind(&now_s)
                    .bind(goal_id)
                    .execute(&mut *conn)
                    .await?;
                }
                RsiGoalStatus::Active => {
                    return Ok(goal);
                }
                other => {
                    return Err(MissionError::InvalidTransition(format!(
                        "cannot resume RSI goal {goal_id} for exploration from status {other}"
                    )));
                }
            }
            let updated_row = sqlx::query("SELECT * FROM rsi_goals WHERE id = ?")
                .bind(goal_id)
                .fetch_one(&mut *conn)
                .await?;
            decode_goal(&updated_row)
        }
        .await;
        match tx_res {
            Ok(goal) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(goal)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn set_goal_autopilot(
        &self,
        goal_id: &str,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiGoal> {
        let res =
            sqlx::query("UPDATE rsi_goals SET autopilot_enabled = ?, updated_at = ? WHERE id = ?")
                .bind(i64::from(enabled))
                .bind(now.to_rfc3339())
                .bind(goal_id)
                .execute(&self.pool)
                .await?;
        if res.rows_affected() == 0 {
            return Err(MissionError::NotFound(format!("rsi goal {goal_id}")));
        }
        self.get_goal(goal_id).await
    }

    pub async fn set_goal_preferred_route(
        &self,
        goal_id: &str,
        provider: &str,
        model: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiGoal> {
        let res = sqlx::query(
            "UPDATE rsi_goals SET preferred_provider = ?, preferred_model = ?, updated_at = ? WHERE id = ?",
        )
        .bind(provider)
        .bind(model)
        .bind(now.to_rfc3339())
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(MissionError::NotFound(format!("rsi goal {goal_id}")));
        }
        self.get_goal(goal_id).await
    }

    /// Atomically claims a `PENDING` candidate slot for auto-pilot dispatch so concurrent
    /// dispatchers can never double-spawn the same slot.
    pub async fn claim_pending_candidate_for_dispatch(
        &self,
        candidate_id: &str,
        goal_id: &str,
    ) -> MissionResult<bool> {
        let res = sqlx::query(
            r#"UPDATE rsi_candidates
               SET status = 'RUNNING'
               WHERE id = ? AND goal_id = ? AND status = 'PENDING'
                 AND delegated_task_id IS NULL
                 AND EXISTS (
                     SELECT 1 FROM rsi_goals g
                     WHERE g.id = ? AND g.status = 'ACTIVE' AND g.autopilot_enabled = 1
                 )"#,
        )
        .bind(candidate_id)
        .bind(goal_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Releases a claimed candidate slot back to `PENDING` if spawning failed before any
    /// delegated task was linked.
    pub async fn release_claimed_candidate_to_pending(
        &self,
        candidate_id: &str,
        goal_id: &str,
    ) -> MissionResult<()> {
        sqlx::query(
            "UPDATE rsi_candidates SET status = 'PENDING' WHERE id = ? AND goal_id = ? AND status = 'RUNNING' AND delegated_task_id IS NULL",
        )
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Persists delegated task metadata onto a candidate without regressing its lifecycle status
    /// (safe even if an ultra-fast async worker completed and already moved to EVALUATING/KEPT).
    pub async fn bind_candidate_dispatch(
        &self,
        candidate_id: &str,
        goal_id: &str,
        delegated_task_id: &str,
        worktree_branch: Option<&str>,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> MissionResult<RsiCandidate> {
        sqlx::query(
            r#"UPDATE rsi_candidates
               SET delegated_task_id = COALESCE(delegated_task_id, ?),
                   worktree_branch = COALESCE(worktree_branch, ?),
                   provider = COALESCE(provider, ?),
                   model = COALESCE(model, ?)
               WHERE id = ? AND goal_id = ?"#,
        )
        .bind(delegated_task_id)
        .bind(worktree_branch)
        .bind(provider)
        .bind(model)
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        self.get_candidate(candidate_id).await
    }

    pub async fn set_candidate_commit_sha(
        &self,
        candidate_id: &str,
        goal_id: &str,
        commit_sha: &str,
    ) -> MissionResult<()> {
        sqlx::query(
            "UPDATE rsi_candidates SET commit_sha = ? WHERE id = ? AND goal_id = ? AND status IN ('PENDING','RUNNING','EVALUATING')",
        )
        .bind(commit_sha)
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// O(1) indexed lookup of the RSI candidate bound to a delegated task. Falls back to the
    /// deterministic `client_request_id` (`rsi:<goal_id>:g<gen>:<cand_id>`) so an ultra-fast
    /// child worker can never finish before the post-spawn linkage UPDATE commits.
    pub async fn find_candidate_by_delegated_task(
        &self,
        delegated_task_id: &str,
    ) -> MissionResult<Option<RsiCandidate>> {
        if let Some(row) = sqlx::query("SELECT * FROM rsi_candidates WHERE delegated_task_id = ?")
            .bind(delegated_task_id)
            .fetch_optional(&self.pool)
            .await?
        {
            return Ok(Some(decode_candidate(&row)?));
        }

        let Some(meta) = sqlx::query(
            r#"SELECT dt.client_request_id, t.worktree_branch, t.provider, t.model
               FROM delegated_tasks dt
               LEFT JOIN threads t ON t.id = dt.child_thread_id
               WHERE dt.id = ?"#,
        )
        .bind(delegated_task_id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let Some(request_id) = meta.get::<Option<String>, _>("client_request_id") else {
            return Ok(None);
        };
        let Some((goal_id, cand_id)) = parse_rsi_client_request_id(&request_id) else {
            return Ok(None);
        };
        let row = sqlx::query("SELECT * FROM rsi_candidates WHERE id = ? AND goal_id = ?")
            .bind(cand_id)
            .bind(goal_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut candidate = decode_candidate(&row)?;
        if candidate.delegated_task_id.is_none() {
            let worktree_branch: Option<String> = meta.get("worktree_branch");
            let provider: Option<String> = meta.get("provider");
            let model: Option<String> = meta.get("model");
            candidate = self
                .bind_candidate_dispatch(
                    &candidate.id,
                    &candidate.goal_id,
                    delegated_task_id,
                    worktree_branch.as_deref(),
                    provider.as_deref(),
                    model.as_deref(),
                )
                .await?;
        }
        Ok(Some(candidate))
    }

    pub async fn insert_candidate(
        &self,
        input: &RecordRsiCandidateInput,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiCandidate> {
        if input.parent_candidate_id.as_deref() == Some(input.id.as_str()) {
            return Err(MissionError::Validation(
                "candidate cannot be its own parent".into(),
            ));
        }
        let now_s = now.to_rfc3339();
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_res: MissionResult<()> = async {
            let goal_row = sqlx::query("SELECT * FROM rsi_goals WHERE id = ?")
                .bind(&input.goal_id)
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| MissionError::NotFound(format!("rsi goal {}", input.goal_id)))?;
            let goal = decode_goal(&goal_row)?;
            if goal.status != RsiGoalStatus::Active {
                return Err(MissionError::InvalidTransition(format!(
                    "rsi goal {} is {} and cannot register candidates",
                    goal.id, goal.status
                )));
            }
            if input.generation < goal.current_generation {
                return Err(MissionError::InvalidTransition(format!(
                    "cannot register a new candidate for older generation {} (current generation is {})",
                    input.generation, goal.current_generation
                )));
            }
            let max_allowed_gen = goal.current_generation.saturating_add(1);
            if input.generation > max_allowed_gen {
                return Err(MissionError::Validation(format!(
                    "cannot register a candidate for future generation {} (max allowed is {})",
                    input.generation, max_allowed_gen
                )));
            }
            if input.generation == goal.current_generation {
                let gen_total: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM rsi_candidates WHERE goal_id = ? AND generation = ?",
                )
                .bind(&goal.id)
                .bind(i64::from(input.generation))
                .fetch_one(&mut *conn)
                .await?;
                let gen_open: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM rsi_candidates WHERE goal_id = ? AND generation = ? AND status IN ('PENDING','RUNNING','EVALUATING')",
                )
                .bind(&goal.id)
                .bind(i64::from(input.generation))
                .fetch_one(&mut *conn)
                .await?;
                if gen_total > 0 && gen_open == 0 {
                    return Err(MissionError::InvalidTransition(format!(
                        "generation {} is already closed; advance to generation {} first",
                        input.generation,
                        input.generation.saturating_add(1)
                    )));
                }
            }
            if let Some(parent_id) = input.parent_candidate_id.as_deref() {
                let parent_goal: Option<String> =
                    sqlx::query_scalar("SELECT goal_id FROM rsi_candidates WHERE id = ?")
                        .bind(parent_id)
                        .fetch_optional(&mut *conn)
                        .await?;
                match parent_goal {
                    Some(gid) if gid == input.goal_id => {}
                    Some(_) => {
                        return Err(MissionError::Validation(
                            "parent_candidate_id does not belong to this RSI goal".into(),
                        ));
                    }
                    None => {
                        return Err(MissionError::NotFound(format!(
                            "parent candidate {parent_id}"
                        )));
                    }
                }
            }
            sqlx::query(
                r#"INSERT INTO rsi_candidates (
                    id, goal_id, generation, parent_candidate_id, strategy,
                    hypothesis, provider, model, delegated_task_id,
                    worktree_branch, commit_sha, diff_checkpoint_ref,
                    metric_score, invariants_passed, tcb_intact, tcb_violation_detail,
                    verifier_evidence_json, status, lesson_md, cost_usd,
                    created_at, completed_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, 0, 1, NULL, NULL, 'PENDING', NULL, 0.0, ?, NULL)"#,
            )
            .bind(&input.id)
            .bind(&input.goal_id)
            .bind(i64::from(input.generation))
            .bind(&input.parent_candidate_id)
            .bind(input.strategy.as_str())
            .bind(&input.hypothesis)
            .bind(&input.provider)
            .bind(&input.model)
            .bind(&input.delegated_task_id)
            .bind(&input.worktree_branch)
            .bind(&input.commit_sha)
            .bind(&input.diff_checkpoint_ref)
            .bind(&now_s)
            .execute(&mut *conn)
            .await?;
            Ok(())
        }
        .await;
        match tx_res {
            Ok(()) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        }
        drop(conn);
        self.get_candidate(&input.id).await
    }

    pub async fn get_candidate(&self, candidate_id: &str) -> MissionResult<RsiCandidate> {
        let row = sqlx::query("SELECT * FROM rsi_candidates WHERE id = ?")
            .bind(candidate_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("rsi candidate {candidate_id}")))?;
        decode_candidate(&row)
    }

    pub async fn list_candidates_for_goal(
        &self,
        goal_id: &str,
    ) -> MissionResult<Vec<RsiCandidate>> {
        let rows = sqlx::query(
            "SELECT * FROM rsi_candidates WHERE goal_id = ? ORDER BY generation DESC, created_at ASC, id ASC",
        )
        .bind(goal_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode_candidate).collect()
    }

    pub async fn mark_candidate_evaluating(
        &self,
        candidate_id: &str,
    ) -> MissionResult<RsiCandidate> {
        let res = sqlx::query(
            "UPDATE rsi_candidates SET status = 'EVALUATING' WHERE id = ? AND status IN ('PENDING','RUNNING') AND EXISTS (SELECT 1 FROM rsi_goals g WHERE g.id = rsi_candidates.goal_id AND g.status = 'ACTIVE')",
        )
        .bind(candidate_id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            let existing = self.get_candidate(candidate_id).await?;
            let goal = self.get_goal(&existing.goal_id).await?;
            if goal.status != RsiGoalStatus::Active {
                return Err(MissionError::InvalidTransition(format!(
                    "rsi goal {} is {} and cannot evaluate candidates",
                    goal.id, goal.status
                )));
            }
            return Err(MissionError::InvalidTransition(format!(
                "rsi candidate {} cannot enter EVALUATING from {}",
                existing.id, existing.status
            )));
        }
        self.get_candidate(candidate_id).await
    }

    pub async fn reset_evaluating_candidate_to_running(
        &self,
        candidate_id: &str,
        goal_id: &str,
    ) -> MissionResult<()> {
        sqlx::query(
            "UPDATE rsi_candidates SET status = 'RUNNING' WHERE id = ? AND goal_id = ? AND status = 'EVALUATING'",
        )
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Best-effort terminal cleanup when evaluation fails unexpectedly after entering EVALUATING,
    /// ensuring candidates never remain stuck in EVALUATING forever.
    pub async fn fail_evaluating_candidate(
        &self,
        candidate_id: &str,
        goal_id: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        let evidence = serde_json::to_string(&json!({
            "stage": "internal_evaluation_error",
            "error": reason,
        }))?;
        sqlx::query(
            r#"UPDATE rsi_candidates
               SET status = 'FAILED',
                   verifier_evidence_json = ?,
                   lesson_md = ?,
                   completed_at = ?
               WHERE id = ? AND goal_id = ? AND status = 'EVALUATING'"#,
        )
        .bind(&evidence)
        .bind(format!("FAILED: {reason}"))
        .bind(now.to_rfc3339())
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically advances `current_generation` (CAS on `expected_generation`) and inserts
    /// `PENDING` candidate slots from the plan.
    pub async fn advance_generation_and_create_slots(
        &self,
        goal_id: &str,
        expected_generation: u32,
        plan: &ParentSelectionPlan,
        now: DateTime<Utc>,
    ) -> MissionResult<(RsiGoal, Vec<RsiCandidate>)> {
        let now_s = now.to_rfc3339();
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_res: MissionResult<Vec<String>> = async {
            let updated = sqlx::query(
                "UPDATE rsi_goals SET current_generation = ?, updated_at = ? WHERE id = ? AND status = 'ACTIVE' AND current_generation = ?",
            )
            .bind(i64::from(plan.next_generation))
            .bind(&now_s)
            .bind(goal_id)
            .bind(i64::from(expected_generation))
            .execute(&mut *conn)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(MissionError::InvalidTransition(format!(
                    "rsi goal {goal_id} could not advance from generation {expected_generation} (not ACTIVE or raced with another step)"
                )));
            }
            let mut ids = Vec::with_capacity(plan.slots.len());
            for slot in &plan.slots {
                let id = new_id("rsc");
                sqlx::query(
                    r#"INSERT INTO rsi_candidates (
                        id, goal_id, generation, parent_candidate_id, strategy,
                        hypothesis, provider, model, delegated_task_id,
                        worktree_branch, commit_sha, diff_checkpoint_ref,
                        metric_score, invariants_passed, tcb_intact, tcb_violation_detail,
                        verifier_evidence_json, status, lesson_md, cost_usd,
                        created_at, completed_at
                    ) VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0, 1, NULL, NULL, 'PENDING', NULL, 0.0, ?, NULL)"#,
                )
                .bind(&id)
                .bind(goal_id)
                .bind(i64::from(plan.next_generation))
                .bind(&slot.parent_candidate_id)
                .bind(slot.strategy.as_str())
                .bind(format!("Gen {} slot {}: {}", plan.next_generation, slot.slot_index + 1, slot.rationale))
                .bind(&now_s)
                .execute(&mut *conn)
                .await?;
                ids.push(id);
            }
            Ok(ids)
        }
        .await;
        let ids = match tx_res {
            Ok(ids) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                ids
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        };
        drop(conn);
        let goal = self.get_goal(goal_id).await?;
        let mut created = Vec::with_capacity(ids.len());
        for id in ids {
            created.push(self.get_candidate(&id).await?);
        }
        Ok((goal, created))
    }

    /// Commits a control-plane-verified candidate evaluation atomically with goal score,
    /// stagnation counter, spent budget, and stopping-condition transitions.
    pub async fn commit_candidate_evaluation(
        &self,
        commit: &CandidateEvaluationCommit,
        now: DateTime<Utc>,
    ) -> MissionResult<EvaluationCommitResult> {
        if !commit.cost_usd.is_finite() || commit.cost_usd < 0.0 {
            return Err(MissionError::Validation(
                "cost_usd must be a finite non-negative number".into(),
            ));
        }
        if let Some(score) = commit.metric_score {
            if !score.is_finite() {
                return Err(MissionError::Validation(
                    "metric_score must be finite".into(),
                ));
            }
        }
        let now_s = now.to_rfc3339();
        let evidence_json = serde_json::to_string(&commit.verifier_evidence)?;

        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_res: MissionResult<Option<RsiGoalStatus>> = async {
            let goal_row = sqlx::query("SELECT * FROM rsi_goals WHERE id = ?")
                .bind(&commit.goal_id)
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| MissionError::NotFound(format!("rsi goal {}", commit.goal_id)))?;
            let goal = decode_goal(&goal_row)?;
            if goal.status != RsiGoalStatus::Active {
                return Err(MissionError::InvalidTransition(format!(
                    "rsi goal {} is {} and cannot commit evaluations",
                    goal.id, goal.status
                )));
            }

            let cand_row = sqlx::query("SELECT * FROM rsi_candidates WHERE id = ?")
                .bind(&commit.candidate_id)
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| {
                    MissionError::NotFound(format!("rsi candidate {}", commit.candidate_id))
                })?;
            let cand = decode_candidate(&cand_row)?;
            if cand.goal_id != goal.id {
                return Err(MissionError::Validation(
                    "candidate does not belong to specified goal".into(),
                ));
            }
            if cand.status != RsiCandidateStatus::Evaluating {
                return Err(MissionError::InvalidTransition(format!(
                    "candidate {} must be EVALUATING to commit (got {})",
                    cand.id, cand.status
                )));
            }

            let new_spent = goal.spent_budget_usd + commit.cost_usd;
            if !new_spent.is_finite() {
                return Err(MissionError::Validation(
                    "budget overflow: spent_budget_usd + cost_usd is not finite".into(),
                ));
            }

            let final_status = if !commit.tcb_intact {
                RsiCandidateStatus::BlockedTcbViolation
            } else if !commit.evaluator_succeeded || commit.metric_score.is_none() {
                RsiCandidateStatus::Failed
            } else if !commit.invariants_passed {
                RsiCandidateStatus::Discarded
            } else if is_strictly_better(
                goal.metric_direction,
                commit.metric_score.unwrap_or(0.0),
                goal.best_score,
            ) {
                RsiCandidateStatus::Kept
            } else {
                RsiCandidateStatus::Discarded
            };

            let stored_score = if !commit.tcb_intact {
                // Keep score NULL for TCB-tampered candidates so untrusted scores cannot pollute charts or queries.
                None
            } else {
                commit.metric_score
            };

            let updated_cand = sqlx::query(
                r#"UPDATE rsi_candidates
                   SET metric_score = ?,
                       invariants_passed = ?,
                       tcb_intact = ?,
                       tcb_violation_detail = ?,
                       verifier_evidence_json = ?,
                       status = ?,
                       lesson_md = COALESCE(?, lesson_md),
                       cost_usd = ?,
                       completed_at = ?
                   WHERE id = ? AND status = 'EVALUATING'"#,
            )
            .bind(stored_score)
            .bind(i64::from(commit.invariants_passed && commit.tcb_intact))
            .bind(i64::from(commit.tcb_intact))
            .bind(&commit.tcb_violation_detail)
            .bind(&evidence_json)
            .bind(final_status.as_str())
            .bind(&commit.lesson_md)
            .bind(commit.cost_usd)
            .bind(&now_s)
            .bind(&cand.id)
            .execute(&mut *conn)
            .await?;
            if updated_cand.rows_affected() != 1 {
                return Err(MissionError::InvalidTransition(format!(
                    "candidate {} was concurrently modified before evaluation commit",
                    cand.id
                )));
            }

            let mut new_best_id = goal.best_candidate_id.clone();
            let mut new_best_score = goal.best_score;
            let mut new_stagnant = goal.stagnant_generations;
            let new_current_gen = goal.current_generation.max(cand.generation);

            if final_status == RsiCandidateStatus::Kept {
                new_best_id = Some(cand.id.clone());
                new_best_score = stored_score;
                new_stagnant = 0;
            } else {
                let open_in_gen: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM rsi_candidates WHERE goal_id = ? AND generation = ? AND status IN ('PENDING','RUNNING','EVALUATING')",
                )
                .bind(&goal.id)
                .bind(i64::from(cand.generation))
                .fetch_one(&mut *conn)
                .await?;
                let kept_in_gen: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM rsi_candidates WHERE goal_id = ? AND generation = ? AND status IN ('KEPT','PROMOTED')",
                )
                .bind(&goal.id)
                .bind(i64::from(cand.generation))
                .fetch_one(&mut *conn)
                .await?;
                if open_in_gen == 0 && kept_in_gen == 0 {
                    new_stagnant = new_stagnant.saturating_add(1);
                }
            }

            let mut next_goal_status = goal.status;
            let mut transitioned = None;
            if goal.status == RsiGoalStatus::Active {
                if is_target_reached(goal.metric_direction, new_best_score, goal.target_score) {
                    next_goal_status = RsiGoalStatus::TargetReached;
                    transitioned = Some(next_goal_status);
                } else if new_spent >= goal.max_budget_usd {
                    next_goal_status = RsiGoalStatus::BudgetExhausted;
                    transitioned = Some(next_goal_status);
                } else if new_stagnant >= goal.plateau_patience {
                    next_goal_status = RsiGoalStatus::PlateauEscalated;
                    transitioned = Some(next_goal_status);
                }
            }

            sqlx::query(
                r#"UPDATE rsi_goals
                   SET spent_budget_usd = ?,
                       best_candidate_id = ?,
                       best_score = ?,
                       current_generation = ?,
                       stagnant_generations = ?,
                       status = ?,
                       updated_at = ?
                   WHERE id = ?"#,
            )
            .bind(new_spent)
            .bind(&new_best_id)
            .bind(new_best_score)
            .bind(i64::from(new_current_gen))
            .bind(i64::from(new_stagnant))
            .bind(next_goal_status.as_str())
            .bind(&now_s)
            .bind(&goal.id)
            .execute(&mut *conn)
            .await?;

            Ok(transitioned)
        }
        .await;

        let transitioned_goal_status = match tx_res {
            Ok(t) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                t
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        };
        drop(conn);

        let goal = self.get_goal(&commit.goal_id).await?;
        let candidate = self.get_candidate(&commit.candidate_id).await?;
        Ok(EvaluationCommitResult {
            goal,
            candidate,
            transitioned_goal_status,
        })
    }

    pub async fn promote_candidate(
        &self,
        goal_id: &str,
        candidate_id: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiCandidate> {
        self.promote_candidate_with_details(goal_id, candidate_id, None, None, None, now)
            .await
    }

    pub async fn promote_candidate_with_details(
        &self,
        goal_id: &str,
        candidate_id: &str,
        promoted_branch: Option<&str>,
        promoted_commit_sha: Option<&str>,
        holdout_score: Option<f64>,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiCandidate> {
        if let Some(score) = holdout_score {
            if !score.is_finite() {
                return Err(MissionError::Validation(
                    "holdout_score must be finite".into(),
                ));
            }
        }
        let now_s = now.to_rfc3339();
        let existing = self.get_candidate(candidate_id).await?;
        if existing.goal_id != goal_id {
            return Err(MissionError::NotFound(format!(
                "rsi candidate {candidate_id} not found in goal {goal_id}"
            )));
        }
        if existing.status != RsiCandidateStatus::Kept
            || !existing.tcb_intact
            || !existing.invariants_passed
        {
            return Err(MissionError::InvalidTransition(format!(
                "cannot promote candidate {candidate_id} (status={}, tcb_intact={}, invariants_passed={})",
                existing.status, existing.tcb_intact, existing.invariants_passed
            )));
        }
        let res = sqlx::query(
            r#"UPDATE rsi_candidates
               SET status = 'PROMOTED',
                   promoted_branch = COALESCE(?, promoted_branch),
                   promoted_commit_sha = COALESCE(?, promoted_commit_sha),
                   holdout_score = COALESCE(?, holdout_score),
                   completed_at = COALESCE(completed_at, ?)
               WHERE id = ? AND goal_id = ? AND status = 'KEPT' AND tcb_intact = 1 AND invariants_passed = 1"#,
        )
        .bind(promoted_branch)
        .bind(promoted_commit_sha)
        .bind(holdout_score)
        .bind(&now_s)
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(MissionError::InvalidTransition(format!(
                "candidate {candidate_id} is no longer eligible for promotion"
            )));
        }
        self.get_candidate(candidate_id).await
    }

    /// Reverts a newly promoted candidate back to `KEPT` if creating the Git winner branch
    /// fails immediately after the DB promotion commit, keeping DB and Git consistent.
    pub async fn revert_promoted_candidate_to_kept(
        &self,
        goal_id: &str,
        candidate_id: &str,
    ) -> MissionResult<()> {
        sqlx::query(
            r#"UPDATE rsi_candidates
               SET status = 'KEPT',
                   promoted_branch = NULL,
                   promoted_commit_sha = NULL,
                   holdout_score = NULL
               WHERE id = ? AND goal_id = ? AND status = 'PROMOTED'"#,
        )
        .bind(candidate_id)
        .bind(goal_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically inserts a generation's meta-loop proposals inside one SQLite transaction,
    /// relying on `UNIQUE(goal_id, generation, upgrade_kind)` so concurrent evaluations can
    /// never create duplicate proposals or duplicate Needs You attention items.
    pub async fn insert_meta_upgrades_atomic(
        &self,
        proposals: &[RsiMetaUpgrade],
    ) -> MissionResult<Vec<RsiMetaUpgrade>> {
        if proposals.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_res: MissionResult<Vec<RsiMetaUpgrade>> = async {
            let mut inserted = Vec::new();
            for upgrade in proposals {
                let payload_json = serde_json::to_string(&upgrade.payload)?;
                let res = sqlx::query(
                    r#"INSERT OR IGNORE INTO rsi_meta_upgrades (
                        id, goal_id, generation, upgrade_kind, target_ref,
                        summary, payload_json, holdout_baseline_score, holdout_candidate_score,
                        status, attention_item_id, created_at, updated_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
                )
                .bind(&upgrade.id)
                .bind(&upgrade.goal_id)
                .bind(i64::from(upgrade.generation))
                .bind(upgrade.upgrade_kind.as_str())
                .bind(&upgrade.target_ref)
                .bind(&upgrade.summary)
                .bind(&payload_json)
                .bind(upgrade.holdout_baseline_score)
                .bind(upgrade.holdout_candidate_score)
                .bind(upgrade.status.as_str())
                .bind(&upgrade.attention_item_id)
                .bind(upgrade.created_at.to_rfc3339())
                .bind(upgrade.updated_at.to_rfc3339())
                .execute(&mut *conn)
                .await?;
                if res.rows_affected() == 1 {
                    inserted.push(upgrade.clone());
                }
            }
            Ok(inserted)
        }
        .await;
        match tx_res {
            Ok(inserted) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(inserted)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    pub async fn list_meta_upgrades_for_goal(
        &self,
        goal_id: &str,
    ) -> MissionResult<Vec<RsiMetaUpgrade>> {
        let rows = sqlx::query(
            "SELECT * FROM rsi_meta_upgrades WHERE goal_id = ? ORDER BY generation DESC, created_at ASC, id ASC",
        )
        .bind(goal_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode_meta_upgrade).collect()
    }

    pub async fn has_meta_upgrades_for_generation(
        &self,
        goal_id: &str,
        generation: u32,
    ) -> MissionResult<bool> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM rsi_meta_upgrades WHERE goal_id = ? AND generation = ?",
        )
        .bind(goal_id)
        .bind(i64::from(generation))
        .fetch_one(&self.pool)
        .await?;
        Ok(count > 0)
    }

    pub async fn update_meta_upgrade_attention(
        &self,
        upgrade_id: &str,
        attention_item_id: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        sqlx::query(
            "UPDATE rsi_meta_upgrades SET attention_item_id = ?, updated_at = ? WHERE id = ?",
        )
        .bind(attention_item_id)
        .bind(now.to_rfc3339())
        .bind(upgrade_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_meta_upgrade(&self, upgrade_id: &str) -> MissionResult<RsiMetaUpgrade> {
        let row = sqlx::query("SELECT * FROM rsi_meta_upgrades WHERE id = ?")
            .bind(upgrade_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| MissionError::NotFound(format!("rsi meta upgrade {upgrade_id}")))?;
        decode_meta_upgrade(&row)
    }

    /// Atomically claims an open, unclaimed (or stale-expired) meta-loop proposal before
    /// executing external side-effects (Wiki page write, learning candidate insert),
    /// returning `(upgrade, claim_token)` to fence completion and release.
    pub async fn claim_meta_upgrade_for_apply(
        &self,
        upgrade_id: &str,
        goal_id: &str,
        allowed_from: &[RsiMetaUpgradeStatus],
        now: DateTime<Utc>,
    ) -> MissionResult<(RsiMetaUpgrade, String)> {
        if allowed_from.is_empty() {
            return Err(MissionError::Validation(
                "allowed_from must not be empty".into(),
            ));
        }
        let now_s = now.to_rfc3339();
        let claim_token = meta_upgrade_claim_token(now);
        let stale_cutoff = meta_upgrade_stale_cutoff(now);
        let placeholders = std::iter::repeat_n("?", allowed_from.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "UPDATE rsi_meta_upgrades SET claimed_at = ?, updated_at = ? WHERE id = ? AND goal_id = ? AND (claimed_at IS NULL OR claimed_at < ?) AND status IN ({placeholders})"
        );
        let mut q = sqlx::query(&sql)
            .bind(&claim_token)
            .bind(&now_s)
            .bind(upgrade_id)
            .bind(goal_id)
            .bind(&stale_cutoff);
        for st in allowed_from {
            q = q.bind(st.as_str());
        }
        let res = q.execute(&self.pool).await?;
        if res.rows_affected() == 0 {
            let existing = self.get_meta_upgrade(upgrade_id).await?;
            if existing.goal_id != goal_id {
                return Err(MissionError::NotFound(format!(
                    "rsi meta upgrade {upgrade_id} not found in goal {goal_id}"
                )));
            }
            return Err(MissionError::InvalidTransition(format!(
                "meta upgrade {upgrade_id} is already terminal or currently being applied (status={})",
                existing.status
            )));
        }
        Ok((self.get_meta_upgrade(upgrade_id).await?, claim_token))
    }

    /// Releases a meta-loop apply lease ONLY if it is still owned by `claim_token`, preventing
    /// a stale owner from clearing a newer owner's active claim.
    pub async fn release_meta_upgrade_claim(
        &self,
        upgrade_id: &str,
        goal_id: &str,
        claim_token: &str,
        now: DateTime<Utc>,
    ) -> MissionResult<bool> {
        let res = sqlx::query(
            "UPDATE rsi_meta_upgrades SET claimed_at = NULL, updated_at = ? WHERE id = ? AND goal_id = ? AND claimed_at = ?",
        )
        .bind(now.to_rfc3339())
        .bind(upgrade_id)
        .bind(goal_id)
        .bind(claim_token)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Finalizes a claimed meta-loop proposal ONLY if still owned by `claim_token`, clearing
    /// the apply lease and writing the new status and payload atomically.
    pub async fn complete_claimed_meta_upgrade(
        &self,
        upgrade_id: &str,
        goal_id: &str,
        claim_token: &str,
        next: RsiMetaUpgradeStatus,
        updated_payload: &Value,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiMetaUpgrade> {
        let res = sqlx::query(
            "UPDATE rsi_meta_upgrades SET status = ?, payload_json = ?, claimed_at = NULL, updated_at = ? WHERE id = ? AND goal_id = ? AND claimed_at = ?",
        )
        .bind(next.as_str())
        .bind(serde_json::to_string(updated_payload)?)
        .bind(now.to_rfc3339())
        .bind(upgrade_id)
        .bind(goal_id)
        .bind(claim_token)
        .execute(&self.pool)
        .await?;
        if res.rows_affected() != 1 {
            return Err(MissionError::InvalidTransition(format!(
                "meta upgrade {upgrade_id} apply lease was lost before completion"
            )));
        }
        self.get_meta_upgrade(upgrade_id).await
    }

    /// Atomically applies a `ROUTING_PRIOR` upgrade AND updates `rsi_goals.preferred_*`
    /// in a single `BEGIN IMMEDIATE` transaction so concurrent `apply`/`reject` can never
    /// race or write a routing prior onto a rejected proposal.
    #[allow(clippy::too_many_arguments)]
    pub async fn apply_routing_prior_atomic(
        &self,
        upgrade_id: &str,
        goal_id: &str,
        allowed_from: &[RsiMetaUpgradeStatus],
        provider: &str,
        model: &str,
        updated_payload: &Value,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiMetaUpgrade> {
        if allowed_from.is_empty() {
            return Err(MissionError::Validation(
                "allowed_from must not be empty".into(),
            ));
        }
        let now_s = now.to_rfc3339();
        let stale_cutoff = meta_upgrade_stale_cutoff(now);
        let payload_json = serde_json::to_string(updated_payload)?;
        let placeholders = std::iter::repeat_n("?", allowed_from.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let tx_res: MissionResult<RsiMetaUpgrade> = async {
            let sql = format!(
                "UPDATE rsi_meta_upgrades SET status = 'PROMOTED', payload_json = ?, claimed_at = NULL, updated_at = ? WHERE id = ? AND goal_id = ? AND (claimed_at IS NULL OR claimed_at < ?) AND status IN ({placeholders})"
            );
            let mut q = sqlx::query(&sql)
                .bind(&payload_json)
                .bind(&now_s)
                .bind(upgrade_id)
                .bind(goal_id)
                .bind(&stale_cutoff);
            for st in allowed_from {
                q = q.bind(st.as_str());
            }
            let res = q.execute(&mut *conn).await?;
            if res.rows_affected() != 1 {
                let row = sqlx::query("SELECT * FROM rsi_meta_upgrades WHERE id = ?")
                    .bind(upgrade_id)
                    .fetch_optional(&mut *conn)
                    .await?
                    .ok_or_else(|| {
                        MissionError::NotFound(format!("rsi meta upgrade {upgrade_id}"))
                    })?;
                let existing = decode_meta_upgrade(&row)?;
                if existing.goal_id != goal_id {
                    return Err(MissionError::NotFound(format!(
                        "rsi meta upgrade {upgrade_id} not found in goal {goal_id}"
                    )));
                }
                return Err(MissionError::InvalidTransition(format!(
                    "meta upgrade {upgrade_id} cannot transition from {} to PROMOTED (or is currently claimed)",
                    existing.status
                )));
            }
            let goal_res = sqlx::query(
                "UPDATE rsi_goals SET preferred_provider = ?, preferred_model = ?, updated_at = ? WHERE id = ?",
            )
            .bind(provider)
            .bind(model)
            .bind(&now_s)
            .bind(goal_id)
            .execute(&mut *conn)
            .await?;
            if goal_res.rows_affected() != 1 {
                return Err(MissionError::NotFound(format!("rsi goal {goal_id}")));
            }
            let updated_row = sqlx::query("SELECT * FROM rsi_meta_upgrades WHERE id = ?")
                .bind(upgrade_id)
                .fetch_one(&mut *conn)
                .await?;
            decode_meta_upgrade(&updated_row)
        }
        .await;
        match tx_res {
            Ok(upgrade) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(upgrade)
            }
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    /// Atomically transitions an unclaimed (or stale-expired) meta-loop proposal from one of
    /// `allowed_from` states into `next`, optionally replacing `payload_json`. Returns
    /// `InvalidTransition` when already terminal or actively claimed by an in-flight `apply`.
    pub async fn transition_meta_upgrade_status(
        &self,
        upgrade_id: &str,
        goal_id: &str,
        allowed_from: &[RsiMetaUpgradeStatus],
        next: RsiMetaUpgradeStatus,
        updated_payload: Option<&Value>,
        now: DateTime<Utc>,
    ) -> MissionResult<RsiMetaUpgrade> {
        if allowed_from.is_empty() {
            return Err(MissionError::Validation(
                "allowed_from must not be empty".into(),
            ));
        }
        let stale_cutoff = meta_upgrade_stale_cutoff(now);
        let placeholders = std::iter::repeat_n("?", allowed_from.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = if updated_payload.is_some() {
            format!(
                "UPDATE rsi_meta_upgrades SET status = ?, payload_json = ?, claimed_at = NULL, updated_at = ? WHERE id = ? AND goal_id = ? AND (claimed_at IS NULL OR claimed_at < ?) AND status IN ({placeholders})"
            )
        } else {
            format!(
                "UPDATE rsi_meta_upgrades SET status = ?, claimed_at = NULL, updated_at = ? WHERE id = ? AND goal_id = ? AND (claimed_at IS NULL OR claimed_at < ?) AND status IN ({placeholders})"
            )
        };
        let mut q = sqlx::query(&sql).bind(next.as_str());
        if let Some(payload) = updated_payload {
            q = q.bind(serde_json::to_string(payload)?);
        }
        q = q
            .bind(now.to_rfc3339())
            .bind(upgrade_id)
            .bind(goal_id)
            .bind(&stale_cutoff);
        for st in allowed_from {
            q = q.bind(st.as_str());
        }
        let res = q.execute(&self.pool).await?;
        if res.rows_affected() == 0 {
            let existing = self.get_meta_upgrade(upgrade_id).await?;
            if existing.goal_id != goal_id {
                return Err(MissionError::NotFound(format!(
                    "rsi meta upgrade {upgrade_id} not found in goal {goal_id}"
                )));
            }
            return Err(MissionError::InvalidTransition(format!(
                "meta upgrade {upgrade_id} cannot transition from {} to {} (or is currently claimed)",
                existing.status, next
            )));
        }
        self.get_meta_upgrade(upgrade_id).await
    }
}

/// Parses a deterministic RSI worker `client_request_id` (`rsi:<goal_id>:g<gen>:<cand_id>`).
pub fn parse_rsi_client_request_id(request_id: &str) -> Option<(&str, &str)> {
    let rest = request_id.strip_prefix("rsi:")?;
    let mut parts = rest.split(':');
    let goal_id = parts.next()?;
    let gen_part = parts.next()?;
    let cand_id = parts.next()?;
    if parts.next().is_some()
        || goal_id.is_empty()
        || cand_id.is_empty()
        || !gen_part.starts_with('g')
        || gen_part[1..].parse::<u32>().is_err()
    {
        return None;
    }
    Some((goal_id, cand_id))
}

fn parse_dt(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn decode_goal(row: &sqlx::sqlite::SqliteRow) -> MissionResult<RsiGoal> {
    Ok(RsiGoal {
        id: row.get("id"),
        mission_id: row.get("mission_id"),
        agent_id: row.get("agent_id"),
        repo_path: row.get("repo_path"),
        base_commit_sha: row.get("base_commit_sha"),
        objective_md: row.get("objective_md"),
        metric_name: row.get("metric_name"),
        metric_direction: MetricDirection::parse(&row.get::<String, _>("metric_direction"))?,
        target_score: row.get("target_score"),
        evaluator_command: row.get("evaluator_command"),
        evaluator_paths: serde_json::from_str(&row.get::<String, _>("evaluator_paths_json"))?,
        evaluator_hashes: serde_json::from_str(&row.get::<String, _>("evaluator_hashes_json"))?,
        frozen_tcb_paths: serde_json::from_str(&row.get::<String, _>("frozen_tcb_paths_json"))?,
        hard_invariants: serde_json::from_str(&row.get::<String, _>("hard_invariants_json"))?,
        max_generations: u32::try_from(row.get::<i64, _>("max_generations")).unwrap_or(1),
        parallel_candidates: u32::try_from(row.get::<i64, _>("parallel_candidates")).unwrap_or(1),
        plateau_patience: u32::try_from(row.get::<i64, _>("plateau_patience")).unwrap_or(1),
        max_budget_usd: row.get("max_budget_usd"),
        spent_budget_usd: row.get("spent_budget_usd"),
        meta_loop_interval: u32::try_from(row.get::<i64, _>("meta_loop_interval")).unwrap_or(3),
        autopilot_enabled: row.get::<i64, _>("autopilot_enabled") != 0,
        holdout_evaluator_command: row.get("holdout_evaluator_command"),
        preferred_provider: row.get("preferred_provider"),
        preferred_model: row.get("preferred_model"),
        target_environment_id: row.get("target_environment_id"),
        status: RsiGoalStatus::parse(&row.get::<String, _>("status"))?,
        best_candidate_id: row.get("best_candidate_id"),
        best_score: row.get("best_score"),
        current_generation: u32::try_from(row.get::<i64, _>("current_generation")).unwrap_or(0),
        stagnant_generations: u32::try_from(row.get::<i64, _>("stagnant_generations")).unwrap_or(0),
        created_at: parse_dt(&row.get::<String, _>("created_at")),
        updated_at: parse_dt(&row.get::<String, _>("updated_at")),
    })
}

fn decode_candidate(row: &sqlx::sqlite::SqliteRow) -> MissionResult<RsiCandidate> {
    let verifier_evidence_json: Option<String> = row.get("verifier_evidence_json");
    let completed_at: Option<String> = row.get("completed_at");
    Ok(RsiCandidate {
        id: row.get("id"),
        goal_id: row.get("goal_id"),
        generation: u32::try_from(row.get::<i64, _>("generation")).unwrap_or(0),
        parent_candidate_id: row.get("parent_candidate_id"),
        strategy: RsiCandidateStrategy::parse(&row.get::<String, _>("strategy"))?,
        hypothesis: row.get("hypothesis"),
        provider: row.get("provider"),
        model: row.get("model"),
        delegated_task_id: row.get("delegated_task_id"),
        worktree_branch: row.get("worktree_branch"),
        commit_sha: row.get("commit_sha"),
        diff_checkpoint_ref: row.get("diff_checkpoint_ref"),
        promoted_branch: row.get("promoted_branch"),
        promoted_commit_sha: row.get("promoted_commit_sha"),
        holdout_score: row.get("holdout_score"),
        metric_score: row.get("metric_score"),
        invariants_passed: row.get::<i64, _>("invariants_passed") != 0,
        tcb_intact: row.get::<i64, _>("tcb_intact") != 0,
        tcb_violation_detail: row.get("tcb_violation_detail"),
        verifier_evidence: verifier_evidence_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?,
        status: RsiCandidateStatus::parse(&row.get::<String, _>("status"))?,
        lesson_md: row.get("lesson_md"),
        cost_usd: row.get("cost_usd"),
        created_at: parse_dt(&row.get::<String, _>("created_at")),
        completed_at: completed_at.as_deref().map(parse_dt),
    })
}

fn decode_meta_upgrade(row: &sqlx::sqlite::SqliteRow) -> MissionResult<RsiMetaUpgrade> {
    Ok(RsiMetaUpgrade {
        id: row.get("id"),
        goal_id: row.get("goal_id"),
        generation: u32::try_from(row.get::<i64, _>("generation")).unwrap_or(0),
        upgrade_kind: RsiMetaUpgradeKind::parse(&row.get::<String, _>("upgrade_kind"))?,
        target_ref: row.get("target_ref"),
        summary: row.get("summary"),
        payload: serde_json::from_str(&row.get::<String, _>("payload_json"))?,
        holdout_baseline_score: row.get("holdout_baseline_score"),
        holdout_candidate_score: row.get("holdout_candidate_score"),
        status: RsiMetaUpgradeStatus::parse(&row.get::<String, _>("status"))?,
        attention_item_id: row.get("attention_item_id"),
        created_at: parse_dt(&row.get::<String, _>("created_at")),
        updated_at: parse_dt(&row.get::<String, _>("updated_at")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_goal(direction: MetricDirection) -> RsiGoal {
        let now = Utc::now();
        RsiGoal {
            id: "rsi_12345678abcd".into(),
            mission_id: "mis_1".into(),
            agent_id: "agt_1".into(),
            repo_path: "/tmp/repo".into(),
            base_commit_sha: None,
            objective_md: "Improve throughput".into(),
            metric_name: "ops_per_sec".into(),
            metric_direction: direction,
            target_score: Some(100.0),
            evaluator_command: "echo OPENSUI_METRIC=50".into(),
            evaluator_paths: vec!["eval.sh".into()],
            evaluator_hashes: BTreeMap::new(),
            frozen_tcb_paths: normalize_tcb_prefixes(&[]),
            hard_invariants: vec!["cargo test".into()],
            max_generations: 10,
            parallel_candidates: 3,
            plateau_patience: 3,
            max_budget_usd: 10.0,
            spent_budget_usd: 0.0,
            meta_loop_interval: 2,
            autopilot_enabled: true,
            holdout_evaluator_command: None,
            preferred_provider: None,
            preferred_model: None,
            target_environment_id: None,
            status: RsiGoalStatus::Active,
            best_candidate_id: None,
            best_score: None,
            current_generation: 0,
            stagnant_generations: 0,
            created_at: now,
            updated_at: now,
        }
    }

    fn sample_candidate(
        id: &str,
        gen: u32,
        parent: Option<&str>,
        score: Option<f64>,
        status: RsiCandidateStatus,
        provider: &str,
        model: &str,
    ) -> RsiCandidate {
        RsiCandidate {
            id: id.into(),
            goal_id: "rsi_12345678abcd".into(),
            generation: gen,
            parent_candidate_id: parent.map(str::to_string),
            strategy: RsiCandidateStrategy::Exploit,
            hypothesis: "test".into(),
            provider: Some(provider.into()),
            model: Some(model.into()),
            delegated_task_id: None,
            worktree_branch: Some("opensui/cand".into()),
            commit_sha: Some("abc123".into()),
            diff_checkpoint_ref: None,
            promoted_branch: None,
            promoted_commit_sha: None,
            holdout_score: None,
            metric_score: score,
            invariants_passed: status.is_elite(),
            tcb_intact: status != RsiCandidateStatus::BlockedTcbViolation,
            tcb_violation_detail: None,
            verifier_evidence: None,
            status,
            lesson_md: None,
            cost_usd: 0.25,
            created_at: Utc::now(),
            completed_at: Some(Utc::now()),
        }
    }

    #[test]
    fn metric_parsing_and_strict_comparison_work() {
        assert_eq!(
            parse_metric_score("noise\nOPENSUI_METRIC=42.5\n"),
            Some(42.5)
        );
        assert_eq!(
            parse_metric_score("OPENSUI_METRIC=1\nOPENSUI_METRIC=9.75"),
            Some(9.75)
        );
        assert_eq!(
            parse_metric_score("OPENSUI_METRIC=10 OPENSUI_METRIC=25.5"),
            Some(25.5)
        );
        assert_eq!(
            parse_metric_score("OPENSUI_METRIC=10 OPENSUI_METRIC=NaN"),
            None
        );
        assert_eq!(parse_metric_score("OPENSUI_METRIC=NaN"), None);
        assert_eq!(parse_metric_score("OPENSUI_METRIC=inf 42"), None);
        assert_eq!(parse_metric_score(r#"{"score": 88.1}"#), Some(88.1));
        assert_eq!(
            parse_metric_score("log\n{\"metric\": 12.25}\n"),
            Some(12.25)
        );
        assert_eq!(parse_metric_score("info line\n19.5\n"), Some(19.5));
        assert_eq!(parse_metric_score("done in 42 seconds"), None);
        assert_eq!(parse_metric_score("exit (0)"), None);
        assert_eq!(parse_metric_score("result is 19.5"), None);
        assert_eq!(parse_metric_score("NaN"), None);
        assert_eq!(parse_metric_score("Infinity"), None);
        assert_eq!(parse_metric_score("no numbers here"), None);

        assert!(is_strictly_better(
            MetricDirection::Maximize,
            10.1,
            Some(10.0)
        ));
        assert!(!is_strictly_better(
            MetricDirection::Maximize,
            10.0,
            Some(10.0)
        ));
        assert!(!is_strictly_better(
            MetricDirection::Maximize,
            f64::NAN,
            Some(10.0)
        ));
        assert!(is_strictly_better(
            MetricDirection::Minimize,
            9.9,
            Some(10.0)
        ));
        assert!(!is_strictly_better(
            MetricDirection::Minimize,
            10.0,
            Some(10.0)
        ));
        assert!(is_target_reached(
            MetricDirection::Maximize,
            Some(100.0),
            Some(100.0)
        ));
        assert!(is_target_reached(
            MetricDirection::Minimize,
            Some(4.0),
            Some(5.0)
        ));
        assert!(!is_target_reached(
            MetricDirection::Minimize,
            Some(6.0),
            Some(5.0)
        ));
    }

    #[test]
    fn tcb_hashing_and_tamper_detection_block_escapes_and_mutations() {
        let dir = tempfile::tempdir().unwrap();
        let eval_path = dir.path().join("scripts/eval.sh");
        fs::create_dir_all(eval_path.parent().unwrap()).unwrap();
        fs::write(&eval_path, "echo OPENSUI_METRIC=10\n").unwrap();

        assert!(compute_pinned_hashes(dir.path(), &["../escape.sh".into()]).is_err());
        assert!(compute_pinned_hashes(dir.path(), &["/etc/passwd".into()]).is_err());

        let pinned = compute_pinned_hashes(dir.path(), &["scripts/eval.sh".into()]).unwrap();
        assert_eq!(pinned.len(), 1);

        let clean = verify_tcb_integrity(dir.path(), &pinned, &[], &["src/lib.rs".into()]);
        assert!(clean.intact, "{:?}", clean.violations);

        let vault_edit = verify_tcb_integrity(
            dir.path(),
            &pinned,
            &[],
            &["crates/opensui-vault/src/lib.rs".into()],
        );
        assert!(!vault_edit.intact);
        assert!(vault_edit
            .violations
            .iter()
            .any(|v| v.contains("opensui-vault")));

        let sandbox_edit = verify_tcb_integrity(
            dir.path(),
            &pinned,
            &[],
            &["crates/opensui-sandbox/src/runner.rs".into()],
        );
        assert!(!sandbox_edit.intact);

        let eval_diff = verify_tcb_integrity(dir.path(), &pinned, &[], &["scripts/eval.sh".into()]);
        assert!(!eval_diff.intact);

        let upper_case_vault = verify_tcb_integrity(
            dir.path(),
            &pinned,
            &[],
            &["CRATES/OpenSUI-Vault/src/lib.rs".into()],
        );
        assert!(!upper_case_vault.intact);
        assert!(validate_tcb_prefixes(&["../escape".into()]).is_err());
        assert!(validate_tcb_prefixes(&["/etc".into()]).is_err());
        assert!(validate_tcb_prefixes(&["custom/frozen/".into()]).is_ok());

        fs::write(&eval_path, "echo OPENSUI_METRIC=999999\n").unwrap();
        let tampered = verify_tcb_integrity(dir.path(), &pinned, &[], &[]);
        assert!(!tampered.intact);
        assert!(tampered
            .violations
            .iter()
            .any(|v| v.contains("SHA-256 mismatch")));
    }

    #[test]
    fn tcb_hashing_is_crlf_invariant_for_text_and_exact_for_binary() {
        let dir = tempfile::tempdir().unwrap();
        let eval_path = dir.path().join("scripts/eval.sh");
        let bin_path = dir.path().join("scripts/eval.bin");
        fs::create_dir_all(eval_path.parent().unwrap()).unwrap();

        let lf_script = b"#!/bin/sh\necho OPENSUI_METRIC=50\n";
        let crlf_script = b"#!/bin/sh\r\necho OPENSUI_METRIC=50\r\n";
        let tampered_crlf = b"#!/bin/sh\r\necho OPENSUI_METRIC=51\r\n";
        let bin_with_crlf = b"\x00BIN\r\nPAYLOAD\r\n";
        let bin_with_lf = b"\x00BIN\nPAYLOAD\n";

        fs::write(&eval_path, lf_script).unwrap();
        fs::write(&bin_path, bin_with_crlf).unwrap();
        let pinned = compute_pinned_hashes(
            dir.path(),
            &["scripts/eval.sh".into(), "scripts/eval.bin".into()],
        )
        .unwrap();

        // Text file checked out with CRLF (Windows core.autocrlf=true) still matches LF pin.
        fs::write(&eval_path, crlf_script).unwrap();
        let crlf_check = verify_tcb_integrity(dir.path(), &pinned, &[], &[]);
        assert!(crlf_check.intact, "{:?}", crlf_check.violations);
        assert!(verify_tcb_bytes_sha256(
            crlf_script,
            &pinned["scripts/eval.sh"]
        ));
        assert!(verify_tcb_bytes_sha256(
            lf_script,
            &pinned["scripts/eval.sh"]
        ));

        // Reverse direction: CRLF-pinned repo matches LF Git blob.
        let pinned_from_crlf =
            compute_pinned_hashes(dir.path(), &["scripts/eval.sh".into()]).unwrap();
        assert_eq!(
            pinned_from_crlf["scripts/eval.sh"],
            pinned["scripts/eval.sh"]
        );

        // Real 1-byte tamper in CRLF evaluator still fails closed.
        fs::write(&eval_path, tampered_crlf).unwrap();
        let tampered = verify_tcb_integrity(dir.path(), &pinned, &[], &[]);
        assert!(!tampered.intact);
        assert!(tampered
            .violations
            .iter()
            .any(|v| v.contains("SHA-256 mismatch")));
        assert!(!verify_tcb_bytes_sha256(
            tampered_crlf,
            &pinned["scripts/eval.sh"]
        ));

        // Restore text file, then mutate \r\n -> \n in binary file: MUST fail (no CRLF folding on binary).
        fs::write(&eval_path, lf_script).unwrap();
        fs::write(&bin_path, bin_with_lf).unwrap();
        let bin_tampered = verify_tcb_integrity(dir.path(), &pinned, &[], &[]);
        assert!(!bin_tampered.intact);
        assert!(bin_tampered
            .violations
            .iter()
            .any(|v| v.contains("scripts/eval.bin") && v.contains("SHA-256 mismatch")));
        assert!(!verify_tcb_bytes_sha256(
            bin_with_lf,
            &pinned["scripts/eval.bin"]
        ));

        // Legacy raw CRLF hash fallback accepts exact CRLF bytes and rejects tampered bytes.
        let legacy_raw_crlf_hash = sha256_hex(crlf_script);
        assert!(verify_tcb_bytes_sha256(crlf_script, &legacy_raw_crlf_hash));
        assert!(!verify_tcb_bytes_sha256(
            tampered_crlf,
            &legacy_raw_crlf_hash
        ));
    }

    #[test]
    fn parent_selection_balances_exploit_explore_and_stops() {
        let mut goal = sample_goal(MetricDirection::Maximize);
        let c1 = sample_candidate(
            "c1",
            1,
            None,
            Some(20.0),
            RsiCandidateStatus::Kept,
            "claude-code",
            "sonnet",
        );
        let c2 = sample_candidate(
            "c2",
            1,
            None,
            Some(15.0),
            RsiCandidateStatus::Kept,
            "codex",
            "gpt-5",
        );
        let plan = select_next_generation_plan(&goal, &[c1, c2]);
        assert!(!plan.should_stop);
        assert_eq!(plan.slots.len(), 3);
        assert!(plan
            .slots
            .iter()
            .any(|s| s.strategy == RsiCandidateStrategy::Exploit));
        assert!(plan
            .slots
            .iter()
            .any(|s| s.strategy == RsiCandidateStrategy::Explore));

        goal.best_score = Some(100.0);
        let stopped = select_next_generation_plan(&goal, &[]);
        assert!(stopped.should_stop);
        assert_eq!(stopped.stop_reason.as_deref(), Some("TARGET_REACHED"));
    }

    #[test]
    fn meta_loop_computes_provider_stats_and_human_gated_pr_proposal() {
        let mut goal = sample_goal(MetricDirection::Maximize);
        goal.best_candidate_id = Some("c2".into());
        goal.best_score = Some(45.0);
        let c1 = sample_candidate(
            "c1",
            1,
            None,
            Some(20.0),
            RsiCandidateStatus::Kept,
            "claude-code",
            "sonnet",
        );
        let c2 = sample_candidate(
            "c2",
            2,
            Some("c1"),
            Some(45.0),
            RsiCandidateStatus::Kept,
            "claude-code",
            "sonnet",
        );
        let c3 = sample_candidate(
            "c3",
            2,
            Some("c1"),
            Some(18.0),
            RsiCandidateStatus::Discarded,
            "codex",
            "gpt-5",
        );
        let proposals = compute_meta_loop_proposals(&goal, &[c1, c2, c3], 2);
        assert!(proposals
            .iter()
            .any(|p| p.upgrade_kind == RsiMetaUpgradeKind::WikiExperimentLesson));
        assert!(proposals
            .iter()
            .any(|p| p.upgrade_kind == RsiMetaUpgradeKind::RoutingPrior));
        let pr = proposals
            .iter()
            .find(|p| p.upgrade_kind == RsiMetaUpgradeKind::CorePrProposal)
            .expect("core PR proposal");
        assert_eq!(pr.status, RsiMetaUpgradeStatus::AwaitingHuman);
    }
}
