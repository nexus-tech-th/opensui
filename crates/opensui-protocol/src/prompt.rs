use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Stable, cacheable system-prompt section. The compiler keeps every section below the
/// provider-safe byte cap and puts per-turn state in `TurnContextDelta` instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PromptSection {
    pub key: String,
    pub title: String,
    pub content: String,
    pub cacheable: bool,
}

/// Dynamic context injected beside one turn rather than baked into the cacheable system prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TurnContextDelta {
    pub key: String,
    pub kind: TurnContextDeltaKind,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TurnContextDeltaKind {
    Cognition,
    MissionState,
    WorkspaceSummary,
    Steering,
    Wakeup,
    PortableHandoff,
    RepositoryContext,
    UntrustedWebhook,
    Other,
}

/// The seven independent OpenSUI prompt personalities compiled by the control plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PromptProfile {
    PersistentTeammateOrchestrator,
    DelegatedWorkerWorktree,
    DelegatedWorkerShared,
    IndependentCheckerAuditor,
    MissionPlanner,
    PrReviewGuide,
    ScheduledWebhookRoutine,
}

impl PromptProfile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PersistentTeammateOrchestrator => "persistent_teammate_orchestrator",
            Self::DelegatedWorkerWorktree => "delegated_worker_worktree",
            Self::DelegatedWorkerShared => "delegated_worker_shared",
            Self::IndependentCheckerAuditor => "independent_checker_auditor",
            Self::MissionPlanner => "mission_planner",
            Self::PrReviewGuide => "pr_review_guide",
            Self::ScheduledWebhookRoutine => "scheduled_webhook_routine",
        }
    }
}

/// User-facing interaction posture. This is deliberately independent from the immutable
/// access-policy ceiling: Plan mode narrows behavior to read-only planning without widening
/// or rewriting the underlying permission ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum InteractionMode {
    Default,
    Plan,
}

impl InteractionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "plan" => Self::Plan,
            _ => Self::Default,
        }
    }
}

/// Fully compiled prompt package: stable sections for provider prompt caching plus bounded
/// dynamic deltas for the current turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CompiledPromptPackage {
    pub sections: Vec<PromptSection>,
    pub turn_deltas: Vec<TurnContextDelta>,
    pub profile: PromptProfile,
}

impl CompiledPromptPackage {
    pub fn render_system_prompt(&self) -> String {
        let mut out = String::new();
        for section in &self.sections {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str("## ");
            out.push_str(&section.title);
            out.push_str("\n\n");
            out.push_str(section.content.trim());
        }
        out
    }
}
