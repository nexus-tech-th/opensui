use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MissionError, MissionResult};
use crate::mission::{
    Mission, MissionAttempt, MissionItem, MissionItemKind, MissionItemStatus, MissionKind,
    MissionWakeup, ReadyMissionItem, VerificationEvidence, VerificationStatus,
};

pub trait MissionDriver: Send + Sync {
    fn kind(&self) -> MissionKind;

    fn discover(
        &self,
        mission: &Mission,
        events: &[crate::mission::MissionEvent],
        snapshot: &MissionWorldSnapshot,
    ) -> MissionResult<MissionDiscovery>;

    fn plan(
        &self,
        mission: &Mission,
        current_items: &[MissionItem],
        planner_output: Option<&StructuredPlannerOutput>,
    ) -> MissionResult<MissionPlanDraft>;

    fn recompute_ready(
        &self,
        mission: &Mission,
        items: &[MissionItem],
        capacity: &ProviderCapacitySnapshot,
    ) -> MissionResult<Vec<ReadyMissionItem>>;

    fn on_attempt_finished(
        &self,
        mission: &Mission,
        item: &MissionItem,
        attempt: &MissionAttempt,
        evidence: &[VerificationEvidence],
    ) -> MissionResult<MissionTransitionBatch>;

    fn completion_decision(
        &self,
        mission: &Mission,
        items: &[MissionItem],
    ) -> MissionCompletionDecision;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionWorldSnapshot {
    pub now: DateTime<Utc>,
    #[serde(default)]
    pub facts: Value,
    #[serde(default)]
    pub repo_heads: BTreeMap<String, String>,
    #[serde(default)]
    pub external_tickets: Vec<ExternalTicket>,
    #[serde(default)]
    pub source_delta: Option<SourceGitDelta>,
}

impl Default for MissionWorldSnapshot {
    fn default() -> Self {
        Self {
            now: Utc::now(),
            facts: Value::Null,
            repo_heads: BTreeMap::new(),
            external_tickets: Vec::new(),
            source_delta: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalTicket {
    pub external_system: String,
    pub external_id: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub labels: Vec<String>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub confidence: Option<crate::confidence::ConfidenceAssessment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceGitDelta {
    pub repo_path: String,
    pub previous_sha: String,
    pub head_sha: String,
    pub changed_paths: Vec<String>,
    pub unified_diff: String,
    pub observed_at: DateTime<Utc>,
}

impl SourceGitDelta {
    pub fn coalesce_key(&self) -> String {
        stable_coalesce_key(&[
            "source-git-delta",
            &self.repo_path,
            &self.previous_sha,
            &self.head_sha,
        ])
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MissionDiscovery {
    #[serde(default)]
    pub new_items: Vec<PlannedMissionItem>,
    #[serde(default)]
    pub item_updates: Vec<MissionItemUpdate>,
    #[serde(default)]
    pub tickets: Vec<TicketDraft>,
    #[serde(default)]
    pub mission_status: Option<crate::mission::MissionStatus>,
    #[serde(default)]
    pub wakeups: Vec<MissionWakeup>,
}

impl MissionDiscovery {
    pub fn is_empty(&self) -> bool {
        self.new_items.is_empty()
            && self.item_updates.is_empty()
            && self.tickets.is_empty()
            && self.mission_status.is_none()
            && self.wakeups.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionItemUpdate {
    pub item_key: String,
    #[serde(default)]
    pub status: Option<MissionItemStatus>,
    #[serde(default)]
    pub input_patch: Option<Value>,
    #[serde(default)]
    pub verification_status: Option<VerificationStatus>,
    #[serde(default)]
    pub last_error_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketDraft {
    pub kind: String,
    pub external_system: Option<String>,
    pub external_id: Option<String>,
    pub title: String,
    pub mission_item_key: Option<String>,
    pub payload: Value,
    pub unified_diff: Option<String>,
    pub coalesce_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionPlanDraft {
    pub plan: StructuredMissionPlan,
    pub markdown: String,
    #[serde(default)]
    pub validation_warnings: Vec<String>,
}

pub type StructuredPlannerOutput = StructuredMissionPlan;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredMissionPlan {
    pub plan_version: u32,
    pub objective: String,
    #[serde(default)]
    pub non_goals: Vec<String>,
    #[serde(default)]
    pub assumptions: Vec<PlanAssumption>,
    #[serde(default)]
    pub open_questions: Vec<OpenQuestion>,
    #[serde(default)]
    pub milestones: Vec<MissionMilestone>,
    #[serde(default)]
    pub items: Vec<PlannedMissionItem>,
    #[serde(default)]
    pub dependencies: Vec<PlannedDependency>,
    #[serde(default)]
    pub global_verification: Option<String>,
    #[serde(default)]
    pub risks: Vec<MissionRisk>,
    #[serde(default)]
    pub rollback_strategy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanAssumption {
    pub statement: String,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenQuestion {
    pub question: String,
    pub owner: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionMilestone {
    pub key: String,
    pub title: String,
    pub acceptance_criteria: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedMissionItem {
    pub item_key: String,
    pub title: String,
    pub kind: MissionItemKind,
    #[serde(default = "default_planned_item_status")]
    pub status: MissionItemStatus,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub layer_rank: i32,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub source_paths: Vec<String>,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub verification_requirements: Vec<String>,
    #[serde(default)]
    pub estimated_complexity: Option<String>,
    #[serde(default)]
    pub implementation_hints_from_index: Vec<String>,
    #[serde(default)]
    pub input: Value,
}

impl Default for PlannedMissionItem {
    fn default() -> Self {
        Self {
            item_key: String::new(),
            title: String::new(),
            kind: MissionItemKind::Feature,
            status: MissionItemStatus::Discovered,
            priority: 0,
            layer_rank: 0,
            depends_on: Vec::new(),
            source_paths: Vec::new(),
            target_paths: Vec::new(),
            acceptance_criteria: Vec::new(),
            verification_requirements: Vec::new(),
            estimated_complexity: None,
            implementation_hints_from_index: Vec::new(),
            input: Value::Null,
        }
    }
}

fn default_planned_item_status() -> MissionItemStatus {
    MissionItemStatus::Discovered
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedDependency {
    pub item_key: String,
    pub depends_on_item_key: String,
    #[serde(default = "default_dependency_kind")]
    pub dependency_kind: String,
}

fn default_dependency_kind() -> String {
    "BLOCKS".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionRisk {
    pub description: String,
    pub severity: String,
    #[serde(default)]
    pub mitigation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCapacitySnapshot {
    #[serde(default = "default_max_parallel")]
    pub max_parallel_children: u32,
    #[serde(default)]
    pub active_attempts: u32,
    #[serde(default)]
    pub provider_slots: HashMap<String, u32>,
    #[serde(default)]
    pub preferred_provider: Option<String>,
}

impl Default for ProviderCapacitySnapshot {
    fn default() -> Self {
        Self {
            max_parallel_children: default_max_parallel(),
            active_attempts: 0,
            provider_slots: HashMap::new(),
            preferred_provider: None,
        }
    }
}

fn default_max_parallel() -> u32 {
    3
}

impl ProviderCapacitySnapshot {
    pub fn available_slots(&self) -> u32 {
        self.max_parallel_children
            .saturating_sub(self.active_attempts)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MissionTransitionBatch {
    #[serde(default)]
    pub item_transitions: Vec<ItemTransition>,
    #[serde(default)]
    pub followup_items: Vec<PlannedMissionItem>,
    #[serde(default)]
    pub tickets: Vec<TicketDraft>,
    #[serde(default)]
    pub wakeups: Vec<MissionWakeup>,
    #[serde(default)]
    pub mission_status: Option<crate::mission::MissionStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemTransition {
    pub item_key: String,
    pub to_status: MissionItemStatus,
    #[serde(default)]
    pub verification_status: Option<VerificationStatus>,
    #[serde(default)]
    pub review_status: Option<crate::mission::ReviewStatus>,
    #[serde(default)]
    pub result: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "decision",
    content = "reason",
    rename_all = "SCREAMING_SNAKE_CASE"
)]
pub enum MissionCompletionDecision {
    Complete(String),
    EnterWatching(String),
    ContinueActive(String),
    NeedsHuman(String),
    Fail(String),
}

pub fn stable_item_key(parts: &[&str]) -> String {
    let joined = parts.join("\u{1f}");
    let digest = blake3::hash(joined.as_bytes()).to_hex().to_string();
    format!("item_{}", &digest[..24])
}

pub fn stable_coalesce_key(parts: &[&str]) -> String {
    let joined = parts.join("\u{1f}");
    let digest = blake3::hash(joined.as_bytes()).to_hex().to_string();
    format!("coa_{}", &digest[..32])
}

pub fn validate_plan_dag(plan: &StructuredMissionPlan) -> MissionResult<Vec<String>> {
    let mut keys = HashSet::new();
    for item in &plan.items {
        if item.item_key.trim().is_empty() {
            return Err(MissionError::Validation(
                "planned mission item has an empty item_key".to_string(),
            ));
        }
        if !keys.insert(item.item_key.clone()) {
            return Err(MissionError::Validation(format!(
                "duplicate planned mission item key '{}'",
                item.item_key
            )));
        }
    }

    let mut graph: HashMap<&str, Vec<&str>> = HashMap::new();
    for dep in &plan.dependencies {
        if !keys.contains(&dep.item_key) {
            return Err(MissionError::Validation(format!(
                "dependency references unknown item '{}'",
                dep.item_key
            )));
        }
        if !keys.contains(&dep.depends_on_item_key) {
            return Err(MissionError::Validation(format!(
                "dependency references unknown prerequisite '{}'",
                dep.depends_on_item_key
            )));
        }
        graph
            .entry(dep.item_key.as_str())
            .or_default()
            .push(dep.depends_on_item_key.as_str());
    }

    topological_order(&plan.items, &plan.dependencies)
}

pub fn topological_order(
    items: &[PlannedMissionItem],
    dependencies: &[PlannedDependency],
) -> MissionResult<Vec<String>> {
    let keys: HashSet<String> = items.iter().map(|i| i.item_key.clone()).collect();
    let mut indegree: HashMap<String, usize> =
        items.iter().map(|i| (i.item_key.clone(), 0)).collect();
    let mut blockers: HashMap<String, Vec<String>> = HashMap::new();

    for dep in dependencies {
        if keys.contains(&dep.item_key) && keys.contains(&dep.depends_on_item_key) {
            *indegree.entry(dep.item_key.clone()).or_insert(0) += 1;
            blockers
                .entry(dep.depends_on_item_key.clone())
                .or_default()
                .push(dep.item_key.clone());
        }
    }

    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(key, _)| key.clone())
        .collect();
    let mut ordered = Vec::new();

    while let Some(key) = ready.pop_first() {
        ordered.push(key.clone());
        if let Some(children) = blockers.get(&key) {
            for child in children {
                if let Some(degree) = indegree.get_mut(child) {
                    *degree -= 1;
                    if *degree == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }

    if ordered.len() != items.len() {
        let cyclic: Vec<String> = indegree
            .iter()
            .filter(|(_, degree)| **degree > 0)
            .map(|(key, _)| key.clone())
            .collect();
        return Err(MissionError::Validation(format!(
            "mission plan dependency graph contains a cycle involving: {}",
            cyclic.join(", ")
        )));
    }

    Ok(ordered)
}

pub fn compute_ready_items(
    items: &[MissionItem],
    capacity: &ProviderCapacitySnapshot,
) -> Vec<ReadyMissionItem> {
    let slots = capacity.available_slots() as usize;
    if slots == 0 {
        return Vec::new();
    }

    let by_key: HashMap<&str, &MissionItem> = items
        .iter()
        .map(|item| (item.item_key.as_str(), item))
        .collect();
    let in_flight: Vec<&MissionItem> = items
        .iter()
        .filter(|item| {
            matches!(
                item.status,
                MissionItemStatus::Delegated
                    | MissionItemStatus::Implementing
                    | MissionItemStatus::SelfVerifying
                    | MissionItemStatus::ControlVerifying
                    | MissionItemStatus::SelfHealing
                    | MissionItemStatus::AdversarialReview
                    | MissionItemStatus::Rework
                    | MissionItemStatus::ReadyToDeliver
                    | MissionItemStatus::Delivering
            )
        })
        .collect();

    let mut candidates: Vec<&MissionItem> = items
        .iter()
        .filter(|item| item.status.is_dispatchable())
        .filter(|item| {
            item.depends_on.iter().all(|dep| {
                by_key
                    .get(dep.as_str())
                    .is_some_and(|dependency| dependency.status == MissionItemStatus::Done)
            })
        })
        .filter(|item| {
            !in_flight.iter().any(|running| {
                running.target_paths.iter().any(|running_path| {
                    item.target_paths
                        .iter()
                        .any(|candidate_path| path_globs_overlap(candidate_path, running_path))
                })
            })
        })
        .collect();

    candidates.sort_by(|a, b| {
        a.layer_rank
            .cmp(&b.layer_rank)
            .then_with(|| b.priority.cmp(&a.priority))
            .then_with(|| a.item_key.cmp(&b.item_key))
    });

    let mut selected: Vec<&MissionItem> = Vec::new();
    'outer: for candidate in candidates {
        for existing in &selected {
            if existing.target_paths.iter().any(|a| {
                candidate
                    .target_paths
                    .iter()
                    .any(|b| path_globs_overlap(a, b))
            }) {
                continue 'outer;
            }
        }
        selected.push(candidate);
        if selected.len() >= slots {
            break;
        }
    }

    selected
        .into_iter()
        .map(|item| ReadyMissionItem {
            mission_item_id: item.id.clone(),
            item_key: item.item_key.clone(),
            title: item.title.clone(),
            priority: item.priority,
            layer_rank: item.layer_rank,
            target_paths: item.target_paths.clone(),
            depends_on_completed: item.depends_on.clone(),
            context_pack_id: None,
            output_schema: default_worker_output_schema(),
        })
        .collect()
}

pub fn default_worker_output_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["summary", "files_changed", "verification", "risks"],
        "properties": {
            "summary": {"type": "string"},
            "files_changed": {"type": "array", "items": {"type": "string"}},
            "verification": {"type": "object"},
            "risks": {"type": "array", "items": {"type": "string"}}
        }
    })
}

pub fn path_globs_overlap(a: &str, b: &str) -> bool {
    let a = normalize_path_glob(a);
    let b = normalize_path_glob(b);
    if a == "." || b == "." || a == b {
        return true;
    }
    let a_prefix = format!("{a}/");
    let b_prefix = format!("{b}/");
    b.starts_with(&a_prefix) || a.starts_with(&b_prefix)
}

pub fn normalize_path_glob(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_end_matches("/**")
        .trim_end_matches("/*")
        .trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "*" || trimmed == "**" || trimmed == "." {
        return ".".to_string();
    }
    let mut parts = Vec::new();
    for component in std::path::Path::new(trimmed).components() {
        if let std::path::Component::Normal(os) = component {
            let part = os.to_string_lossy().to_string();
            // Conservative prefix rule: any glob metacharacter in a segment makes that
            // segment (and everything below it) opaque to conflict detection, so the
            // normalized path truncates at the segment BEFORE the first wildcard.
            // `src/*.rs` -> `src`, `crates/**` -> `crates`, `*.rs` -> `.`.
            if part.contains('*') || part.contains('?') || part.contains('[') {
                break;
            }
            parts.push(part);
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// Canonical lock-path normalization shared by durable SQLite `target_path_locks` and the
/// in-memory `TargetPathLockRegistry`. Empty path sets are repo-wide mutable scope and must
/// never bypass conflict detection: they normalize to `["."]`, which overlaps everything.
pub fn normalize_target_lock_paths(paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return vec![".".to_string()];
    }
    let mut out: Vec<String> = paths.iter().map(|p| normalize_path_glob(p)).collect();
    out.sort();
    out.dedup();
    if out.iter().any(|p| p == ".") {
        return vec![".".to_string()];
    }
    out
}

pub fn materialize_mission_item(
    mission_id: &str,
    planned: &PlannedMissionItem,
    now: DateTime<Utc>,
) -> MissionItem {
    MissionItem {
        id: crate::mission::new_id("mi"),
        mission_id: mission_id.to_string(),
        item_key: planned.item_key.clone(),
        parent_item_id: None,
        kind: planned.kind,
        title: planned.title.clone(),
        status: planned.status,
        priority: planned.priority,
        layer_rank: planned.layer_rank,
        depends_on: planned.depends_on.clone(),
        input: if planned.input.is_null() {
            serde_json::json!({
                "verification_requirements": planned.verification_requirements,
                "estimated_complexity": planned.estimated_complexity,
                "implementation_hints_from_index": planned.implementation_hints_from_index,
            })
        } else {
            planned.input.clone()
        },
        source_paths: planned.source_paths.clone(),
        target_paths: planned.target_paths.clone(),
        acceptance_criteria: planned.acceptance_criteria.clone(),
        assigned_thread_id: None,
        result: None,
        verification_status: VerificationStatus::NotRun,
        review_status: crate::mission::ReviewStatus::NotRequired,
        retry_count: 0,
        last_error_fingerprint: None,
        created_at: now,
        updated_at: now,
    }
}

pub fn generic_attempt_transition(
    mission: &Mission,
    item: &MissionItem,
    attempt: &MissionAttempt,
    evidence: &[VerificationEvidence],
) -> MissionTransitionBatch {
    let verification_passed = !evidence.is_empty() && evidence.iter().all(|entry| entry.passed);
    let attempt_succeeded = attempt.status == crate::mission::AttemptStatus::Completed;
    let (status, verification) = if attempt_succeeded && verification_passed {
        (
            MissionItemStatus::AdversarialReview,
            VerificationStatus::Passed,
        )
    } else if attempt_succeeded {
        (
            MissionItemStatus::ControlVerifying,
            VerificationStatus::Running,
        )
    } else if item.retry_count + 1
        < mission
            .policy
            .pointer("/budgets/max_retries_per_item")
            .and_then(Value::as_u64)
            .unwrap_or(5) as u32
    {
        (MissionItemStatus::SelfHealing, VerificationStatus::Failed)
    } else {
        (
            MissionItemStatus::BlockedNeedsHuman,
            VerificationStatus::Failed,
        )
    };

    MissionTransitionBatch {
        item_transitions: vec![ItemTransition {
            item_key: item.item_key.clone(),
            to_status: status,
            verification_status: Some(verification),
            review_status: None,
            result: attempt.output.clone(),
        }],
        followup_items: Vec::new(),
        tickets: Vec::new(),
        wakeups: Vec::new(),
        mission_status: None,
    }
}

pub fn generic_completion_decision(
    items: &[MissionItem],
    continuous: bool,
) -> MissionCompletionDecision {
    if items.is_empty() {
        return MissionCompletionDecision::ContinueActive(
            "no mission items have been discovered yet".to_string(),
        );
    }
    if items
        .iter()
        .any(|item| item.status == MissionItemStatus::Failed)
    {
        return MissionCompletionDecision::Fail("at least one mission item failed".to_string());
    }
    if items
        .iter()
        .any(|item| item.status == MissionItemStatus::BlockedNeedsHuman)
    {
        return MissionCompletionDecision::NeedsHuman(
            "at least one mission item is blocked on a human decision".to_string(),
        );
    }
    if items
        .iter()
        .all(|item| item.status == MissionItemStatus::Done)
    {
        if continuous {
            MissionCompletionDecision::EnterWatching(
                "all currently known work is done; continuous watcher remains armed".to_string(),
            )
        } else {
            MissionCompletionDecision::Complete(
                "all mission items are done with terminal evidence".to_string(),
            )
        }
    } else {
        MissionCompletionDecision::ContinueActive("mission still has unfinished items".to_string())
    }
}
