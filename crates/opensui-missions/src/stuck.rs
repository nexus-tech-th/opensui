use std::collections::HashMap;
use std::sync::OnceLock;

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::{normalize_path_glob, path_globs_overlap};
use crate::mission::new_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StuckSignalKind {
    RepeatedErrorFingerprint,
    ToolCycleSignature,
    NoDiffProgress,
    VerifyOscillation,
    ContextChurn,
    SessionSizeOvergrown,
    BrowserStateLoop,
    BudgetBurn,
    ExecutorSilence,
    ScopeDrift,
    DependencyDeadlock,
}

impl StuckSignalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RepeatedErrorFingerprint => "REPEATED_ERROR_FINGERPRINT",
            Self::ToolCycleSignature => "TOOL_CYCLE_SIGNATURE",
            Self::NoDiffProgress => "NO_DIFF_PROGRESS",
            Self::VerifyOscillation => "VERIFY_OSCILLATION",
            Self::ContextChurn => "CONTEXT_CHURN",
            Self::SessionSizeOvergrown => "SESSION_SIZE_OVERGROWN",
            Self::BrowserStateLoop => "BROWSER_STATE_LOOP",
            Self::BudgetBurn => "BUDGET_BURN",
            Self::ExecutorSilence => "EXECUTOR_SILENCE",
            Self::ScopeDrift => "SCOPE_DRIFT",
            Self::DependencyDeadlock => "DEPENDENCY_DEADLOCK",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignalSeverity {
    Info,
    Watch,
    Warning,
    Critical,
}

impl SignalSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Watch => "WATCH",
            Self::Warning => "WARNING",
            Self::Critical => "CRITICAL",
        }
    }

    fn base_penalty(self) -> f64 {
        match self {
            Self::Info => 0.05,
            Self::Watch => 0.10,
            Self::Warning => 0.22,
            Self::Critical => 0.38,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExecutionHealth {
    Green,
    Yellow,
    Red,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EscalationAction {
    NoAction,
    SelfHealNudge,
    Replan,
    SplitItem,
    ProviderFailover,
    EscalateHuman,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorObservation {
    pub message: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallObservation {
    pub tool_name: String,
    pub normalized_args_digest: String,
    pub occurred_at: DateTime<Utc>,
    #[serde(default)]
    pub produced_state_delta: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyObservation {
    pub passed: bool,
    pub occurred_at: DateTime<Utc>,
    #[serde(default)]
    pub root_cause_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserStateObservation {
    pub state_hash: String,
    pub occurred_at: DateTime<Utc>,
    #[serde(default = "default_true")]
    pub action_performed: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyObservation {
    pub item_key: String,
    pub status: String,
    pub last_progress_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionTelemetry {
    pub now: DateTime<Utc>,
    #[serde(default)]
    pub errors: Vec<ErrorObservation>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallObservation>,
    #[serde(default)]
    pub command_or_edit_count: u32,
    #[serde(default)]
    pub diff_hash_changed: bool,
    #[serde(default)]
    pub new_test_evidence: bool,
    #[serde(default)]
    pub verification_results: Vec<VerifyObservation>,
    #[serde(default)]
    pub compaction_count: u32,
    #[serde(default = "default_compaction_window")]
    pub compaction_window_seconds: i64,
    #[serde(default = "default_progress")]
    pub progress_score: f64,
    #[serde(default)]
    pub context_utilization: f64,
    #[serde(default)]
    pub session_size_class: Option<String>,
    #[serde(default)]
    pub browser_states: Vec<BrowserStateObservation>,
    #[serde(default)]
    pub projected_budget_use: f64,
    #[serde(default = "default_progress")]
    pub completed_milestone_fraction: f64,
    #[serde(default)]
    pub last_executor_heartbeat_at: Option<DateTime<Utc>>,
    #[serde(default = "default_silence_threshold")]
    pub executor_silence_threshold_seconds: i64,
    #[serde(default)]
    pub expect_heartbeat: bool,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub attempted_write_paths: Vec<String>,
    #[serde(default)]
    pub forbidden_paths: Vec<String>,
    #[serde(default)]
    pub ready_items_waiting: u32,
    #[serde(default)]
    pub dependencies: Vec<DependencyObservation>,
    #[serde(default = "default_dependency_sla")]
    pub dependency_sla_seconds: i64,
    #[serde(default)]
    pub missing_secret_or_permission: bool,
    #[serde(default)]
    pub destructive_high_risk: bool,
}

impl ExecutionTelemetry {
    pub fn at(now: DateTime<Utc>) -> Self {
        Self {
            now,
            errors: Vec::new(),
            tool_calls: Vec::new(),
            command_or_edit_count: 0,
            diff_hash_changed: false,
            new_test_evidence: false,
            verification_results: Vec::new(),
            compaction_count: 0,
            compaction_window_seconds: default_compaction_window(),
            progress_score: 1.0,
            context_utilization: 0.0,
            session_size_class: None,
            browser_states: Vec::new(),
            projected_budget_use: 0.0,
            completed_milestone_fraction: 1.0,
            last_executor_heartbeat_at: None,
            executor_silence_threshold_seconds: default_silence_threshold(),
            expect_heartbeat: false,
            target_paths: Vec::new(),
            attempted_write_paths: Vec::new(),
            forbidden_paths: Vec::new(),
            ready_items_waiting: 0,
            dependencies: Vec::new(),
            dependency_sla_seconds: default_dependency_sla(),
            missing_secret_or_permission: false,
            destructive_high_risk: false,
        }
    }
}

fn default_compaction_window() -> i64 {
    15 * 60
}

fn default_progress() -> f64 {
    1.0
}

fn default_silence_threshold() -> i64 {
    10 * 60
}

fn default_dependency_sla() -> i64 {
    6 * 60 * 60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StuckSignal {
    pub id: String,
    pub kind: StuckSignalKind,
    pub severity: SignalSeverity,
    pub score_penalty: f64,
    pub fingerprint: Option<String>,
    pub evidence: Value,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StuckAssessment {
    pub execution_health: ExecutionHealth,
    pub score: f64,
    pub signals: Vec<StuckSignal>,
    pub recommended_action: EscalationAction,
}

pub struct StuckDetector;

impl StuckDetector {
    pub fn assess(telemetry: &ExecutionTelemetry) -> StuckAssessment {
        let mut signals = Vec::new();
        signals.extend(detect_repeated_errors(telemetry));
        signals.extend(detect_tool_cycle(telemetry));
        signals.extend(detect_no_diff_progress(telemetry));
        signals.extend(detect_verify_oscillation(telemetry));
        signals.extend(detect_context_churn(telemetry));
        signals.extend(detect_session_size(telemetry));
        signals.extend(detect_browser_loop(telemetry));
        signals.extend(detect_budget_burn(telemetry));
        signals.extend(detect_executor_silence(telemetry));
        signals.extend(detect_scope_drift(telemetry));
        signals.extend(detect_dependency_deadlock(telemetry));

        let score = (1.0
            - signals
                .iter()
                .map(|signal| signal.score_penalty)
                .sum::<f64>())
        .max(0.0);
        let execution_health = if score >= 0.75 {
            ExecutionHealth::Green
        } else if score >= 0.45 {
            ExecutionHealth::Yellow
        } else {
            ExecutionHealth::Red
        };
        let recommended_action = recommend_action(telemetry, execution_health, &signals);

        StuckAssessment {
            execution_health,
            score,
            signals,
            recommended_action,
        }
    }
}

fn make_signal(
    kind: StuckSignalKind,
    severity: SignalSeverity,
    fingerprint: Option<String>,
    evidence: Value,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
) -> Option<StuckSignal> {
    Some(StuckSignal {
        id: new_id("stk"),
        kind,
        severity,
        score_penalty: severity.base_penalty(),
        fingerprint,
        evidence,
        first_seen_at,
        last_seen_at,
    })
}

fn detect_repeated_errors(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    let cutoff = telemetry.now - Duration::minutes(20);
    let mut groups: HashMap<String, Vec<&ErrorObservation>> = HashMap::new();
    for error in telemetry
        .errors
        .iter()
        .filter(|error| error.occurred_at >= cutoff)
    {
        groups
            .entry(error_fingerprint(&error.message))
            .or_default()
            .push(error);
    }

    groups
        .into_iter()
        .filter_map(|(fingerprint, errors)| {
            if errors.len() < 3 {
                return None;
            }
            make_signal(
                StuckSignalKind::RepeatedErrorFingerprint,
                if errors.len() >= 5 {
                    SignalSeverity::Critical
                } else {
                    SignalSeverity::Warning
                },
                Some(fingerprint),
                serde_json::json!({
                    "occurrences": errors.len(),
                    "window_seconds": 20 * 60,
                    "normalized_error_tail": normalize_error_tail(&errors[0].message),
                }),
                errors
                    .first()
                    .map(|error| error.occurred_at)
                    .unwrap_or(telemetry.now),
                errors
                    .last()
                    .map(|error| error.occurred_at)
                    .unwrap_or(telemetry.now),
            )
        })
        .collect()
}

fn detect_tool_cycle(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    let calls = &telemetry.tool_calls;
    if calls.len() < 3 {
        return Vec::new();
    }
    let sequence: Vec<String> = calls
        .iter()
        .map(|call| format!("{}:{}", call.tool_name, call.normalized_args_digest))
        .collect();

    for period in 1..=(sequence.len() / 3).min(12) {
        let needed = period * 3;
        let tail = &sequence[sequence.len() - needed..];
        let first = &tail[..period];
        let repeats = tail.chunks(period).all(|chunk| chunk == first);
        let tail_calls = &calls[calls.len() - needed..];
        let no_state_delta = tail_calls.iter().all(|call| !call.produced_state_delta);
        if repeats && no_state_delta {
            let signature = blake3::hash(first.join("\u{1f}").as_bytes())
                .to_hex()
                .to_string();
            return make_signal(
                StuckSignalKind::ToolCycleSignature,
                SignalSeverity::Warning,
                Some(signature),
                serde_json::json!({
                    "period": period,
                    "cycles": 3,
                    "tool_count": needed,
                }),
                tail_calls
                    .first()
                    .map(|call| call.occurred_at)
                    .unwrap_or(telemetry.now),
                tail_calls
                    .last()
                    .map(|call| call.occurred_at)
                    .unwrap_or(telemetry.now),
            )
            .into_iter()
            .collect();
        }
    }
    Vec::new()
}

fn detect_no_diff_progress(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    if telemetry.command_or_edit_count >= 8
        && !telemetry.diff_hash_changed
        && !telemetry.new_test_evidence
    {
        return make_signal(
            StuckSignalKind::NoDiffProgress,
            SignalSeverity::Watch,
            None,
            serde_json::json!({
                "command_or_edit_count": telemetry.command_or_edit_count,
                "diff_hash_changed": telemetry.diff_hash_changed,
                "new_test_evidence": telemetry.new_test_evidence,
            }),
            telemetry.now,
            telemetry.now,
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_verify_oscillation(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    let results = &telemetry.verification_results;
    if results.len() < 4 {
        return Vec::new();
    }
    let mut flips = 0;
    let mut root_cause_changed = false;
    for pair in results.windows(2) {
        if pair[0].passed != pair[1].passed {
            flips += 1;
        }
        root_cause_changed |= pair[1].root_cause_changed;
    }
    if flips >= 3 && !root_cause_changed {
        let fingerprint = blake3::hash(
            results
                .iter()
                .map(|result| if result.passed { "pass" } else { "fail" })
                .collect::<Vec<_>>()
                .join(",")
                .as_bytes(),
        )
        .to_hex()
        .to_string();
        return make_signal(
            StuckSignalKind::VerifyOscillation,
            SignalSeverity::Warning,
            Some(fingerprint),
            serde_json::json!({ "flips": flips }),
            results
                .first()
                .map(|result| result.occurred_at)
                .unwrap_or(telemetry.now),
            results
                .last()
                .map(|result| result.occurred_at)
                .unwrap_or(telemetry.now),
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_context_churn(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    if telemetry.compaction_count >= 2
        && telemetry.compaction_window_seconds <= 15 * 60
        && telemetry.progress_score < 0.30
    {
        return make_signal(
            StuckSignalKind::ContextChurn,
            SignalSeverity::Warning,
            None,
            serde_json::json!({
                "compaction_count": telemetry.compaction_count,
                "window_seconds": telemetry.compaction_window_seconds,
                "progress_score": telemetry.progress_score,
            }),
            telemetry.now,
            telemetry.now,
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_session_size(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    let overgrown_class = telemetry
        .session_size_class
        .as_deref()
        .is_some_and(|class| matches!(class.to_ascii_uppercase().as_str(), "L" | "XL"));
    if telemetry.context_utilization > 0.70 || overgrown_class {
        return make_signal(
            StuckSignalKind::SessionSizeOvergrown,
            SignalSeverity::Watch,
            None,
            serde_json::json!({
                "context_utilization": telemetry.context_utilization,
                "session_size_class": telemetry.session_size_class,
            }),
            telemetry.now,
            telemetry.now,
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_browser_loop(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    let actionable: Vec<&BrowserStateObservation> = telemetry
        .browser_states
        .iter()
        .filter(|state| state.action_performed)
        .collect();
    if actionable.len() < 4 {
        return Vec::new();
    }
    let tail = &actionable[actionable.len() - 4..];
    if tail
        .iter()
        .all(|state| state.state_hash == tail[0].state_hash)
    {
        return make_signal(
            StuckSignalKind::BrowserStateLoop,
            SignalSeverity::Warning,
            Some(tail[0].state_hash.clone()),
            serde_json::json!({ "unchanged_after_actions": 4 }),
            tail.first()
                .map(|state| state.occurred_at)
                .unwrap_or(telemetry.now),
            tail.last()
                .map(|state| state.occurred_at)
                .unwrap_or(telemetry.now),
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_budget_burn(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    if telemetry.projected_budget_use > 0.70 && telemetry.completed_milestone_fraction < 0.30 {
        return make_signal(
            StuckSignalKind::BudgetBurn,
            SignalSeverity::Critical,
            None,
            serde_json::json!({
                "projected_budget_use": telemetry.projected_budget_use,
                "completed_milestone_fraction": telemetry.completed_milestone_fraction,
            }),
            telemetry.now,
            telemetry.now,
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_executor_silence(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    if !telemetry.expect_heartbeat {
        return Vec::new();
    }
    let Some(last_heartbeat_at) = telemetry.last_executor_heartbeat_at else {
        return Vec::new();
    };
    let silent_for = telemetry
        .now
        .signed_duration_since(last_heartbeat_at)
        .num_seconds();
    if silent_for > telemetry.executor_silence_threshold_seconds {
        return make_signal(
            StuckSignalKind::ExecutorSilence,
            SignalSeverity::Critical,
            None,
            serde_json::json!({
                "silent_for_seconds": silent_for,
                "threshold_seconds": telemetry.executor_silence_threshold_seconds,
            }),
            last_heartbeat_at,
            telemetry.now,
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_scope_drift(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    let mut violations = Vec::new();
    for path in &telemetry.attempted_write_paths {
        let forbidden = telemetry
            .forbidden_paths
            .iter()
            .any(|forbidden| path_globs_overlap(path, forbidden));
        let outside_target = !telemetry.target_paths.is_empty()
            && !telemetry
                .target_paths
                .iter()
                .any(|target| path_globs_overlap(path, target));
        if forbidden || outside_target {
            violations.push(serde_json::json!({
                "path": path,
                "forbidden": forbidden,
                "outside_target": outside_target,
            }));
        }
    }
    if violations.len() >= 2 {
        let fingerprint = blake3::hash(
            serde_json::to_string(&violations)
                .unwrap_or_default()
                .as_bytes(),
        )
        .to_hex()
        .to_string();
        return make_signal(
            StuckSignalKind::ScopeDrift,
            SignalSeverity::Critical,
            Some(fingerprint),
            serde_json::json!({ "violations": violations }),
            telemetry.now,
            telemetry.now,
        )
        .into_iter()
        .collect();
    }
    Vec::new()
}

fn detect_dependency_deadlock(telemetry: &ExecutionTelemetry) -> Vec<StuckSignal> {
    if telemetry.ready_items_waiting == 0 {
        return Vec::new();
    }
    let deadline = telemetry.now - Duration::seconds(telemetry.dependency_sla_seconds);
    let deadlocked: Vec<&DependencyObservation> = telemetry
        .dependencies
        .iter()
        .filter(|dependency| dependency.status != "DONE")
        .filter(|dependency| dependency.last_progress_at < deadline)
        .collect();
    if deadlocked.is_empty() {
        return Vec::new();
    }
    make_signal(
        StuckSignalKind::DependencyDeadlock,
        SignalSeverity::Critical,
        None,
        serde_json::json!({
            "ready_items_waiting": telemetry.ready_items_waiting,
            "deadlocked_dependencies": deadlocked.iter().map(|dependency| dependency.item_key.clone()).collect::<Vec<_>>(),
        }),
        deadlocked
            .iter()
            .map(|dependency| dependency.last_progress_at)
            .min()
            .unwrap_or(telemetry.now),
        telemetry.now,
    )
    .into_iter()
    .collect()
}

fn recommend_action(
    telemetry: &ExecutionTelemetry,
    health: ExecutionHealth,
    signals: &[StuckSignal],
) -> EscalationAction {
    if telemetry.missing_secret_or_permission || telemetry.destructive_high_risk {
        return EscalationAction::EscalateHuman;
    }
    let has = |kind| signals.iter().any(|signal| signal.kind == kind);
    if has(StuckSignalKind::BudgetBurn) || has(StuckSignalKind::SessionSizeOvergrown) {
        return EscalationAction::SplitItem;
    }
    if has(StuckSignalKind::DependencyDeadlock) || has(StuckSignalKind::NoDiffProgress) {
        return EscalationAction::Replan;
    }
    if has(StuckSignalKind::RepeatedErrorFingerprint)
        || has(StuckSignalKind::ToolCycleSignature)
        || has(StuckSignalKind::BrowserStateLoop)
        || has(StuckSignalKind::VerifyOscillation)
    {
        return if health == ExecutionHealth::Red {
            EscalationAction::ProviderFailover
        } else {
            EscalationAction::SelfHealNudge
        };
    }
    if health == ExecutionHealth::Green {
        EscalationAction::NoAction
    } else if health == ExecutionHealth::Red {
        EscalationAction::EscalateHuman
    } else {
        EscalationAction::SelfHealNudge
    }
}

pub fn error_fingerprint(error_tail: &str) -> String {
    blake3::hash(normalize_error_tail(error_tail).as_bytes())
        .to_hex()
        .to_string()
}

pub fn normalize_error_tail(error_tail: &str) -> String {
    let lower = error_tail.to_ascii_lowercase();
    let timestamp = replace(&lower, timestamp_re(), " <ts> ");
    let uuidish = replace(&timestamp, uuid_re(), " <id> ");
    let memory = replace(&uuidish, memory_re(), " <addr> ");
    let line_col = replace(&memory, line_col_re(), ":<line>:<col>");
    let temp = replace(&line_col, temp_name_re(), " <tmp> ");
    let paths = replace(&temp, absolute_path_re(), " <path> ");
    let whitespace = whitespace_re().replace_all(&paths, " ");
    whitespace.trim().to_string()
}

fn replace(input: &str, regex: &Regex, replacement: &str) -> String {
    regex.replace_all(input, replacement).into_owned()
}

fn timestamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b\d{4}-\d{2}-\d{2}[t ][0-9:.]+(?:z|[+-]\d{2}:?\d{2})?\b")
            .expect("timestamp regex")
    })
}

fn uuid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
            .expect("uuid regex")
    })
}

fn memory_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b0x[0-9a-f]+\b").expect("memory regex"))
}

fn line_col_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r":\d+:\d+").expect("line column regex"))
}

fn temp_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(?:tmp|temp)[._-]?[a-z0-9]{6,}\b").expect("temp regex"))
}

fn absolute_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:[a-z]:)?(?:/[a-z0-9._@+-]+)+").expect("absolute path regex"))
}

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("whitespace regex"))
}

#[allow(dead_code)]
fn normalized_scope_path(path: &str) -> String {
    normalize_path_glob(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_error_fingerprints_ignore_timestamps_paths_and_line_numbers() {
        let now = Utc::now();
        let telemetry = ExecutionTelemetry {
            errors: vec![
                ErrorObservation {
                    message: "2026-11-28T07:00:00Z error at /tmp/work/a/src/lib.rs:10:2 boom"
                        .into(),
                    occurred_at: now - Duration::minutes(3),
                },
                ErrorObservation {
                    message: "2026-11-28T07:01:00Z ERROR at /tmp/work/b/src/lib.rs:99:7 boom"
                        .into(),
                    occurred_at: now - Duration::minutes(2),
                },
                ErrorObservation {
                    message: "2026-11-28T07:02:00Z error at /tmp/work/c/src/lib.rs:1:1 boom".into(),
                    occurred_at: now - Duration::minutes(1),
                },
            ],
            ..ExecutionTelemetry::at(now)
        };
        let assessment = StuckDetector::assess(&telemetry);
        let signal = assessment
            .signals
            .iter()
            .find(|signal| signal.kind == StuckSignalKind::RepeatedErrorFingerprint)
            .expect("repeated error signal");
        assert_eq!(signal.severity, SignalSeverity::Warning);
        assert!(assessment.score < 1.0);
        assert_eq!(
            assessment.recommended_action,
            EscalationAction::SelfHealNudge
        );
    }

    #[test]
    fn detects_repeating_tool_cycle_without_state_delta() {
        let now = Utc::now();
        let telemetry = ExecutionTelemetry {
            tool_calls: (0..6)
                .map(|index| ToolCallObservation {
                    tool_name: if index % 2 == 0 { "read" } else { "write" }.to_string(),
                    normalized_args_digest: if index % 2 == 0 { "a" } else { "b" }.to_string(),
                    occurred_at: now + Duration::seconds(index),
                    produced_state_delta: false,
                })
                .collect(),
            ..ExecutionTelemetry::at(now)
        };
        let assessment = StuckDetector::assess(&telemetry);
        assert!(assessment
            .signals
            .iter()
            .any(|signal| signal.kind == StuckSignalKind::ToolCycleSignature));
    }

    #[test]
    fn detector_implements_all_eleven_signals_deterministically() {
        let now = Utc::now();
        let telemetry = ExecutionTelemetry {
            errors: (0..3)
                .map(|index| ErrorObservation {
                    message: format!(
                        "2026-11-28T07:0{index}:00Z error /tmp/work{index}/file.rs:10:2 invariant failure"
                    ),
                    occurred_at: now - Duration::minutes(index as i64),
                })
                .collect(),
            tool_calls: (0..6)
                .map(|index| ToolCallObservation {
                    tool_name: if index % 2 == 0 { "read" } else { "write" }.to_string(),
                    normalized_args_digest: if index % 2 == 0 { "a" } else { "b" }.to_string(),
                    occurred_at: now + Duration::seconds(index),
                    produced_state_delta: false,
                })
                .collect(),
            command_or_edit_count: 9,
            diff_hash_changed: false,
            new_test_evidence: false,
            verification_results: [true, false, true, false]
                .into_iter()
                .enumerate()
                .map(|(index, passed)| VerifyObservation {
                    passed,
                    occurred_at: now + Duration::seconds(index as i64),
                    root_cause_changed: false,
                })
                .collect(),
            compaction_count: 2,
            compaction_window_seconds: 15 * 60,
            progress_score: 0.1,
            context_utilization: 0.82,
            session_size_class: Some("XL".to_string()),
            browser_states: (0..4)
                .map(|index| BrowserStateObservation {
                    state_hash: "same-browser-hash".to_string(),
                    occurred_at: now + Duration::seconds(index),
                    action_performed: true,
                })
                .collect(),
            projected_budget_use: 0.8,
            completed_milestone_fraction: 0.2,
            last_executor_heartbeat_at: Some(now - Duration::minutes(20)),
            executor_silence_threshold_seconds: 600,
            expect_heartbeat: true,
            target_paths: vec!["allowed/**".to_string()],
            attempted_write_paths: vec!["outside/a.rs".to_string(), "forbidden/b.rs".to_string()],
            forbidden_paths: vec!["forbidden/**".to_string()],
            ready_items_waiting: 1,
            dependencies: vec![DependencyObservation {
                item_key: "blocked-dep".to_string(),
                status: "IMPLEMENTING".to_string(),
                last_progress_at: now - Duration::hours(7),
            }],
            dependency_sla_seconds: 3600,
            missing_secret_or_permission: false,
            destructive_high_risk: false,
            ..ExecutionTelemetry::at(now)
        };
        let assessment = StuckDetector::assess(&telemetry);
        let kinds: std::collections::HashSet<_> = assessment
            .signals
            .iter()
            .map(|signal| signal.kind)
            .collect();
        let expected = [
            StuckSignalKind::RepeatedErrorFingerprint,
            StuckSignalKind::ToolCycleSignature,
            StuckSignalKind::NoDiffProgress,
            StuckSignalKind::VerifyOscillation,
            StuckSignalKind::ContextChurn,
            StuckSignalKind::SessionSizeOvergrown,
            StuckSignalKind::BrowserStateLoop,
            StuckSignalKind::BudgetBurn,
            StuckSignalKind::ExecutorSilence,
            StuckSignalKind::ScopeDrift,
            StuckSignalKind::DependencyDeadlock,
        ]
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
        assert_eq!(kinds, expected);
        assert_eq!(assessment.execution_health, ExecutionHealth::Red);
        assert_eq!(assessment.score, 0.0);
    }

    #[test]
    fn missing_secret_or_destructive_risk_escalates_human_immediately() {
        let now = Utc::now();
        let mut telemetry = ExecutionTelemetry::at(now);
        telemetry.missing_secret_or_permission = true;
        assert_eq!(
            StuckDetector::assess(&telemetry).recommended_action,
            EscalationAction::EscalateHuman
        );
        telemetry.missing_secret_or_permission = false;
        telemetry.destructive_high_risk = true;
        assert_eq!(
            StuckDetector::assess(&telemetry).recommended_action,
            EscalationAction::EscalateHuman
        );
    }
}
