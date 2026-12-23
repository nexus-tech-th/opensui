use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MissionError, MissionResult};

macro_rules! string_enum {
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

string_enum!(MissionKind {
    GreenfieldBuild => "GREENFIELD_BUILD",
    ParitySync => "PARITY_SYNC",
    BacklogSweep => "BACKLOG_SWEEP",
    PrWatch => "PR_WATCH",
    DependencyUpgrade => "DEPENDENCY_UPGRADE",
    RecursiveSelfImprovement => "RECURSIVE_SELF_IMPROVEMENT",
    Custom => "CUSTOM",
    // Legacy internal spellings retained so existing databases remain readable.
    CrossPlatformParitySync => "CROSS_PLATFORM_PARITY_SYNC",
    BacklogDrain => "BACKLOG_DRAIN",
    ContinuousMaintenance => "CONTINUOUS_MAINTENANCE",
    IncidentTriage => "INCIDENT_TRIAGE",
    CognitionMaintenance => "COGNITION_MAINTENANCE",
});

string_enum!(MissionStatus {
    Draft => "DRAFT",
    Scoping => "SCOPING",
    NeedsInput => "NEEDS_INPUT",
    PlanReady => "PLAN_READY",
    AwaitingApproval => "AWAITING_APPROVAL",
    Active => "ACTIVE",
    Executing => "EXECUTING",
    WaitingForWorkers => "WAITING_FOR_WORKERS",
    Verifying => "VERIFYING",
    Reviewing => "REVIEWING",
    Learning => "LEARNING",
    Watching => "WATCHING",
    BlockedNeedsHuman => "BLOCKED_NEEDS_HUMAN",
    Paused => "PAUSED",
    Replanning => "REPLANNING",
    Completing => "COMPLETING",
    Complete => "COMPLETE",
    Failed => "FAILED",
    Cancelled => "CANCELLED",
});

impl MissionStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Complete | Self::Failed | Self::Cancelled)
    }

    pub fn is_active_phase(self) -> bool {
        matches!(
            self,
            Self::Active
                | Self::Executing
                | Self::WaitingForWorkers
                | Self::Verifying
                | Self::Reviewing
                | Self::Learning
                | Self::Watching
        )
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }
        if self.is_terminal() {
            return false;
        }
        if next == Self::Cancelled {
            return true;
        }
        match self {
            Self::Draft => matches!(next, Self::Scoping),
            Self::Scoping => matches!(
                next,
                Self::NeedsInput | Self::PlanReady | Self::Replanning | Self::Failed
            ),
            Self::NeedsInput => matches!(next, Self::Scoping | Self::Replanning),
            Self::PlanReady => matches!(
                next,
                Self::AwaitingApproval | Self::Active | Self::Scoping | Self::Replanning
            ),
            Self::AwaitingApproval => matches!(next, Self::Active | Self::Replanning),
            Self::Active
            | Self::Executing
            | Self::WaitingForWorkers
            | Self::Verifying
            | Self::Reviewing
            | Self::Learning
            | Self::Watching => matches!(
                next,
                Self::Active
                    | Self::Executing
                    | Self::WaitingForWorkers
                    | Self::Verifying
                    | Self::Reviewing
                    | Self::Learning
                    | Self::Watching
                    | Self::BlockedNeedsHuman
                    | Self::Paused
                    | Self::Replanning
                    | Self::Completing
                    | Self::Failed
            ),
            Self::BlockedNeedsHuman => matches!(
                next,
                Self::Active | Self::Executing | Self::Replanning | Self::Paused | Self::Failed
            ),
            Self::Paused => matches!(next, Self::Active | Self::Replanning | Self::Failed),
            Self::Replanning => matches!(
                next,
                Self::Scoping
                    | Self::PlanReady
                    | Self::AwaitingApproval
                    | Self::Active
                    | Self::Failed
            ),
            Self::Completing => matches!(next, Self::Complete | Self::Failed | Self::Active),
            Self::Complete | Self::Failed | Self::Cancelled => false,
        }
    }
}

string_enum!(MissionItemKind {
    Feature => "FEATURE",
    Module => "MODULE",
    Ticket => "TICKET",
    MigrationUnit => "MIGRATION_UNIT",
    IncidentHypothesis => "INCIDENT_HYPOTHESIS",
    MaintenanceUnit => "MAINTENANCE_UNIT",
    Milestone => "MILESTONE",
    VerificationGate => "VERIFICATION_GATE",
    DeltaSync => "DELTA_SYNC",
    Research => "RESEARCH",
});

string_enum!(MissionItemStatus {
    Discovered => "DISCOVERED",
    ContextPrepared => "CONTEXT_PREPARED",
    OutOfSync => "OUT_OF_SYNC",
    Ready => "READY",
    Delegated => "DELEGATED",
    Implementing => "IMPLEMENTING",
    SelfVerifying => "SELF_VERIFYING",
    ControlVerifying => "CONTROL_VERIFYING",
    SelfHealing => "SELF_HEALING",
    AdversarialReview => "ADVERSARIAL_REVIEW",
    Rework => "REWORK",
    ReadyToDeliver => "READY_TO_DELIVER",
    Delivering => "DELIVERING",
    Done => "DONE",
    Replanning => "REPLANNING",
    BlockedNeedsHuman => "BLOCKED_NEEDS_HUMAN",
    Failed => "FAILED",
    Cancelled => "CANCELLED",
});

impl MissionItemStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }

    pub fn is_dispatchable(self) -> bool {
        matches!(self, Self::Ready | Self::OutOfSync)
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next
            || matches!(
                next,
                Self::Replanning | Self::BlockedNeedsHuman | Self::Failed | Self::Cancelled
            )
        {
            return !self.is_terminal() || self == next;
        }
        match self {
            Self::Discovered => {
                matches!(next, Self::ContextPrepared | Self::Ready | Self::OutOfSync)
            }
            Self::ContextPrepared => matches!(next, Self::Ready | Self::OutOfSync),
            Self::OutOfSync => matches!(next, Self::Ready | Self::ContextPrepared),
            Self::Ready => matches!(next, Self::Delegated),
            Self::Delegated => matches!(next, Self::Implementing | Self::Ready),
            Self::Implementing => matches!(next, Self::SelfVerifying | Self::Rework),
            Self::SelfVerifying => matches!(next, Self::ControlVerifying | Self::SelfHealing),
            Self::ControlVerifying => matches!(next, Self::SelfHealing | Self::AdversarialReview),
            Self::SelfHealing => matches!(next, Self::ControlVerifying | Self::Rework),
            Self::AdversarialReview => matches!(next, Self::Rework | Self::ReadyToDeliver),
            Self::Rework => matches!(next, Self::Ready | Self::Implementing),
            Self::ReadyToDeliver => matches!(next, Self::Delivering),
            Self::Delivering => matches!(next, Self::Done | Self::Rework),
            Self::Replanning => {
                matches!(next, Self::Discovered | Self::ContextPrepared | Self::Ready)
            }
            Self::BlockedNeedsHuman => matches!(next, Self::Ready | Self::Replanning),
            Self::Done | Self::Failed | Self::Cancelled => false,
        }
    }
}

string_enum!(VerificationStatus {
    NotRun => "NOT_RUN",
    Running => "RUNNING",
    Passed => "PASSED",
    Failed => "FAILED",
    Waived => "WAIVED",
});

string_enum!(ReviewStatus {
    NotRequired => "NOT_REQUIRED",
    Pending => "PENDING",
    ChangesRequested => "CHANGES_REQUESTED",
    Approved => "APPROVED",
});

string_enum!(AttemptStatus {
    Working => "WORKING",
    Completed => "COMPLETED",
    Failed => "FAILED",
    Cancelled => "CANCELLED",
    ReconcileRequired => "RECONCILE_REQUIRED",
});

string_enum!(MissionPlanStatus {
    Draft => "DRAFT",
    Proposed => "PROPOSED",
    Approved => "APPROVED",
    Superseded => "SUPERSEDED",
    Rejected => "REJECTED",
});

string_enum!(InboxStatus {
    Pending => "PENDING",
    Dispatched => "DISPATCHED",
    Dropped => "DROPPED",
});

string_enum!(LockMode {
    Exclusive => "EXCLUSIVE",
    SharedRead => "SHARED_READ",
    Integration => "INTEGRATION",
});

string_enum!(LockStatus {
    Active => "ACTIVE",
    Released => "RELEASED",
    Broken => "BROKEN",
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mission {
    pub id: String,
    pub kind: MissionKind,
    pub name: String,
    pub goal_prompt: String,
    pub owner_agent_id: String,
    pub orchestrator_thread_id: Option<String>,
    pub status: MissionStatus,
    pub config: Value,
    pub policy: Value,
    pub target_repos: Vec<String>,
    pub confidence_score: Option<f64>,
    pub confidence_level: Option<String>,
    pub current_plan_version: u32,
    pub last_progress_at: Option<DateTime<Utc>>,
    pub next_wake_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Mission {
    pub fn transition_to(&mut self, next: MissionStatus, now: DateTime<Utc>) -> MissionResult<()> {
        if !self.status.can_transition_to(next) {
            return Err(MissionError::InvalidTransition(format!(
                "mission {} cannot transition {} -> {}",
                self.id, self.status, next
            )));
        }
        self.status = next;
        self.updated_at = now;
        if next.is_terminal() {
            self.completed_at = Some(now);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionItem {
    pub id: String,
    pub mission_id: String,
    pub item_key: String,
    pub parent_item_id: Option<String>,
    pub kind: MissionItemKind,
    pub title: String,
    pub status: MissionItemStatus,
    pub priority: i32,
    pub layer_rank: i32,
    pub depends_on: Vec<String>,
    pub input: Value,
    pub source_paths: Vec<String>,
    pub target_paths: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub assigned_thread_id: Option<String>,
    pub result: Option<Value>,
    pub verification_status: VerificationStatus,
    pub review_status: ReviewStatus,
    pub retry_count: u32,
    pub last_error_fingerprint: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl MissionItem {
    pub fn transition_to(
        &mut self,
        next: MissionItemStatus,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        if !self.status.can_transition_to(next) {
            return Err(MissionError::InvalidTransition(format!(
                "mission item {} cannot transition {} -> {}",
                self.id, self.status, next
            )));
        }
        self.status = next;
        self.updated_at = now;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionAttempt {
    pub id: String,
    pub mission_item_id: String,
    pub delegated_task_id: Option<String>,
    pub ticket_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub role: String,
    pub status: AttemptStatus,
    pub context_pack_id: Option<String>,
    pub output: Option<Value>,
    pub cost_usage: Value,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionPlan {
    pub id: String,
    pub mission_id: String,
    pub version: u32,
    pub status: MissionPlanStatus,
    pub planner_thread_id: Option<String>,
    pub plan_md: String,
    pub dag: Value,
    pub confidence_assessment_id: Option<String>,
    pub approved_by: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionInboxEntry {
    pub id: String,
    pub mission_id: String,
    pub mission_item_id: Option<String>,
    pub event_type: String,
    pub coalesce_key: Option<String>,
    pub payload: Value,
    pub occurrence_count: u32,
    pub status: InboxStatus,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub dispatched_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionEvent {
    pub seq: i64,
    pub mission_id: String,
    pub mission_item_id: Option<String>,
    pub event_type: String,
    pub inbox_entry_id: Option<String>,
    pub payload: Value,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

impl MissionEvent {
    pub fn ephemeral(
        mission_id: impl Into<String>,
        mission_item_id: Option<String>,
        event_type: impl Into<String>,
        payload: Value,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            seq: 0,
            mission_id: mission_id.into(),
            mission_item_id,
            event_type: event_type.into(),
            inbox_entry_id: None,
            payload,
            created_by: "system".to_string(),
            created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationEvidence {
    pub id: String,
    pub kind: String,
    pub passed: bool,
    pub summary: String,
    pub artifact_refs: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadyMissionItem {
    pub mission_item_id: String,
    pub item_key: String,
    pub title: String,
    pub priority: i32,
    pub layer_rank: i32,
    pub target_paths: Vec<String>,
    pub depends_on_completed: Vec<String>,
    pub context_pack_id: Option<String>,
    pub output_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissionWakeup {
    pub mission_id: String,
    pub mission_kind: MissionKind,
    pub objective: String,
    pub wakeup_kind: String,
    pub ready_items: Vec<ReadyMissionItem>,
    pub budget: Value,
    pub policy: Value,
}

impl MissionWakeup {
    pub fn scope(mission: &Mission, ready_items: Vec<ReadyMissionItem>) -> Self {
        Self::new(mission, "SCOPE", ready_items)
    }

    pub fn dispatch(mission: &Mission, ready_items: Vec<ReadyMissionItem>) -> Self {
        Self::new(mission, "DISPATCH", ready_items)
    }

    pub fn finalize(mission: &Mission) -> Self {
        Self::new(mission, "FINALIZE", Vec::new())
    }

    fn new(mission: &Mission, wakeup_kind: &str, ready_items: Vec<ReadyMissionItem>) -> Self {
        Self {
            mission_id: mission.id.clone(),
            mission_kind: mission.kind,
            objective: mission.goal_prompt.clone(),
            wakeup_kind: wakeup_kind.to_string(),
            ready_items,
            budget: mission
                .policy
                .get("budgets")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
            policy: mission.policy.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MissionPolicy {
    #[serde(default)]
    pub autonomy: AutonomyPolicy,
    #[serde(default)]
    pub triggers: Vec<Value>,
    #[serde(default)]
    pub budgets: BudgetPolicy,
    #[serde(default)]
    pub execution: ExecutionPolicy,
    #[serde(default)]
    pub verification: VerificationPolicy,
    #[serde(default)]
    pub review: ReviewPolicy,
    #[serde(default)]
    pub learning: LearningPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomyPolicy {
    pub level: String,
    #[serde(default)]
    pub require_plan_approval_when: Vec<String>,
    #[serde(default)]
    pub always_require_human_for: Vec<String>,
}

impl Default for AutonomyPolicy {
    fn default() -> Self {
        Self {
            level: "SUPERVISED_AUTONOMY".to_string(),
            require_plan_approval_when: Vec::new(),
            always_require_human_for: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetPolicy {
    #[serde(default = "default_parallel_children")]
    pub max_parallel_children: u32,
    #[serde(default = "default_retries")]
    pub max_retries_per_item: u32,
    #[serde(default = "default_autofix_rounds")]
    pub max_autofix_rounds: u32,
    #[serde(default)]
    pub mission_token_budget_hint: Option<u64>,
    #[serde(default)]
    pub item_token_budget_hint: Option<u64>,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        Self {
            max_parallel_children: default_parallel_children(),
            max_retries_per_item: default_retries(),
            max_autofix_rounds: default_autofix_rounds(),
            mission_token_budget_hint: None,
            item_token_budget_hint: None,
        }
    }
}

fn default_parallel_children() -> u32 {
    3
}

fn default_retries() -> u32 {
    5
}

fn default_autofix_rounds() -> u32 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionPolicy {
    #[serde(default = "default_isolation")]
    pub isolation: String,
    #[serde(default)]
    pub sandbox_backend: Option<String>,
    #[serde(default)]
    pub environment_profile: Option<String>,
    #[serde(default = "default_locking")]
    pub target_path_locking: String,
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            isolation: default_isolation(),
            sandbox_backend: None,
            environment_profile: None,
            target_path_locking: default_locking(),
        }
    }
}

fn default_isolation() -> String {
    "worktree".to_string()
}

fn default_locking() -> String {
    "strict".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VerificationPolicy {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub required_gates: Vec<String>,
    #[serde(default)]
    pub visual_evidence_required: bool,
    #[serde(default)]
    pub external_ci_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewPolicy {
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default = "default_true")]
    pub different_provider_required: bool,
    #[serde(default = "default_true")]
    pub auto_fix_review_findings: bool,
    #[serde(default)]
    pub human_merge_approval: bool,
}

impl Default for ReviewPolicy {
    fn default() -> Self {
        Self {
            required: true,
            different_provider_required: true,
            auto_fix_review_findings: true,
            human_merge_approval: false,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LearningPolicy {
    #[serde(default)]
    pub capture_pr_feedback: bool,
    #[serde(default)]
    pub capture_takeover_deltas: bool,
    #[serde(default)]
    pub auto_save_personal_memory: bool,
    #[serde(default)]
    pub propose_repo_skills: bool,
}

pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}
