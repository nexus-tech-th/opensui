use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::{
    compute_ready_items, generic_attempt_transition, generic_completion_decision,
    validate_plan_dag, MissionCompletionDecision, MissionDiscovery, MissionDriver,
    MissionPlanDraft, MissionTransitionBatch, MissionWorldSnapshot, PlannedDependency,
    PlannedMissionItem, ProviderCapacitySnapshot, StructuredMissionPlan, StructuredPlannerOutput,
};
use crate::error::{MissionError, MissionResult};
use crate::mission::{
    Mission, MissionAttempt, MissionItem, MissionItemKind, MissionItemStatus, MissionKind,
    MissionStatus, ReadyMissionItem, VerificationEvidence,
};

pub const SCOPE_CHANGED_EVENT: &str = "SCOPE_CHANGED";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GreenfieldMilestoneSpec {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub slices: Vec<GreenfieldSliceSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GreenfieldSliceSpec {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct GreenfieldBuildDriver;

impl GreenfieldBuildDriver {
    pub fn new() -> Self {
        Self
    }

    pub fn build_milestone_plan(
        milestones: &[GreenfieldMilestoneSpec],
        objective: impl Into<String>,
        plan_version: u32,
    ) -> MissionResult<StructuredMissionPlan> {
        if milestones.is_empty() {
            return Err(MissionError::Validation(
                "greenfield mission requires at least one milestone".to_string(),
            ));
        }
        let mut items = Vec::new();
        let mut dependencies = Vec::new();
        let mut previous_milestone_key: Option<String> = None;

        for (milestone_index, milestone) in milestones.iter().enumerate() {
            if milestone.key.trim().is_empty() {
                return Err(MissionError::Validation(
                    "greenfield milestone key cannot be empty".to_string(),
                ));
            }
            let milestone_key = format!("milestone:{}", milestone.key);
            let milestone_depends = previous_milestone_key
                .clone()
                .into_iter()
                .collect::<Vec<_>>();
            for prerequisite in &milestone_depends {
                dependencies.push(PlannedDependency {
                    item_key: milestone_key.clone(),
                    depends_on_item_key: prerequisite.clone(),
                    dependency_kind: "BLOCKS".to_string(),
                });
            }
            items.push(PlannedMissionItem {
                item_key: milestone_key.clone(),
                title: milestone.title.clone(),
                kind: MissionItemKind::Milestone,
                status: MissionItemStatus::Ready,
                priority: 100 - milestone_index as i32,
                layer_rank: milestone_index as i32 * 2,
                depends_on: milestone_depends,
                source_paths: Vec::new(),
                target_paths: milestone.target_paths.clone(),
                acceptance_criteria: milestone.acceptance_criteria.clone(),
                verification_requirements: vec![
                    "walking_skeleton_or_vertical_slice_evidence".to_string()
                ],
                estimated_complexity: None,
                implementation_hints_from_index: Vec::new(),
                input: serde_json::json!({"milestone_key": milestone.key}),
            });

            for slice in &milestone.slices {
                let slice_key = format!("slice:{}:{}", milestone.key, slice.key);
                dependencies.push(PlannedDependency {
                    item_key: slice_key.clone(),
                    depends_on_item_key: milestone_key.clone(),
                    dependency_kind: "BLOCKS".to_string(),
                });
                items.push(PlannedMissionItem {
                    item_key: slice_key.clone(),
                    title: slice.title.clone(),
                    kind: MissionItemKind::Feature,
                    status: MissionItemStatus::Ready,
                    priority: 80 - milestone_index as i32,
                    layer_rank: milestone_index as i32 * 2 + 1,
                    depends_on: vec![milestone_key.clone()],
                    source_paths: Vec::new(),
                    target_paths: slice.target_paths.clone(),
                    acceptance_criteria: slice.acceptance_criteria.clone(),
                    verification_requirements: vec![
                        "control_plane_build".to_string(),
                        "acceptance_evidence".to_string(),
                    ],
                    estimated_complexity: None,
                    implementation_hints_from_index: Vec::new(),
                    input: serde_json::json!({"milestone_key": milestone.key, "slice_key": slice.key}),
                });
            }
            previous_milestone_key = Some(milestone_key);
        }

        let plan = StructuredMissionPlan {
            plan_version,
            objective: objective.into(),
            non_goals: Vec::new(),
            assumptions: Vec::new(),
            open_questions: Vec::new(),
            milestones: milestones
                .iter()
                .map(|milestone| crate::driver::MissionMilestone {
                    key: milestone.key.clone(),
                    title: milestone.title.clone(),
                    acceptance_criteria: milestone.acceptance_criteria.clone(),
                })
                .collect(),
            items,
            dependencies,
            global_verification: Some("default_strict".to_string()),
            risks: Vec::new(),
            rollback_strategy: Some(
                "checkpoint every vertical slice before integration".to_string(),
            ),
        };
        validate_plan_dag(&plan)?;
        Ok(plan)
    }

    fn config_milestones(mission: &Mission) -> MissionResult<Vec<GreenfieldMilestoneSpec>> {
        let value = mission
            .config
            .get("greenfield")
            .and_then(|greenfield| greenfield.get("milestones"))
            .cloned()
            .unwrap_or(Value::Null);
        if value.is_null() {
            return Ok(Vec::new());
        }
        serde_json::from_value(value).map_err(|error| {
            MissionError::Validation(format!(
                "invalid greenfield milestone configuration: {error}"
            ))
        })
    }
}

impl MissionDriver for GreenfieldBuildDriver {
    fn kind(&self) -> MissionKind {
        MissionKind::GreenfieldBuild
    }

    fn discover(
        &self,
        mission: &Mission,
        events: &[crate::mission::MissionEvent],
        snapshot: &MissionWorldSnapshot,
    ) -> MissionResult<MissionDiscovery> {
        let mut discovery = MissionDiscovery::default();
        let scope_changed = events
            .iter()
            .any(|event| event.event_type == SCOPE_CHANGED_EVENT)
            || snapshot
                .facts
                .get("scope_changed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        if scope_changed {
            discovery.mission_status = Some(MissionStatus::Replanning);
            return Ok(discovery);
        }
        let milestones = Self::config_milestones(mission)?;
        if !milestones.is_empty() {
            discovery.new_items = Self::build_milestone_plan(
                &milestones,
                mission.goal_prompt.clone(),
                mission.current_plan_version + 1,
            )?
            .items;
        }
        Ok(discovery)
    }

    fn plan(
        &self,
        mission: &Mission,
        _current_items: &[MissionItem],
        planner_output: Option<&StructuredPlannerOutput>,
    ) -> MissionResult<MissionPlanDraft> {
        let plan = if let Some(plan) = planner_output {
            validate_plan_dag(plan)?;
            plan.clone()
        } else {
            Self::build_milestone_plan(
                &Self::config_milestones(mission)?,
                mission.goal_prompt.clone(),
                mission.current_plan_version + 1,
            )?
        };
        for item in &plan.items {
            if !item.target_paths.is_empty() && item.verification_requirements.is_empty() {
                return Err(MissionError::Validation(format!(
                    "production-impacting greenfield item '{}' has no verification path",
                    item.item_key
                )));
            }
        }
        Ok(MissionPlanDraft {
            markdown: format!(
                "# Greenfield Build Plan v{}\n\n{}",
                plan.plan_version, plan.objective
            ),
            plan,
            validation_warnings: Vec::new(),
        })
    }

    fn recompute_ready(
        &self,
        _mission: &Mission,
        items: &[MissionItem],
        capacity: &ProviderCapacitySnapshot,
    ) -> MissionResult<Vec<ReadyMissionItem>> {
        Ok(compute_ready_items(items, capacity))
    }

    fn on_attempt_finished(
        &self,
        mission: &Mission,
        item: &MissionItem,
        attempt: &MissionAttempt,
        evidence: &[VerificationEvidence],
    ) -> MissionResult<MissionTransitionBatch> {
        Ok(generic_attempt_transition(mission, item, attempt, evidence))
    }

    fn completion_decision(
        &self,
        _mission: &Mission,
        items: &[MissionItem],
    ) -> MissionCompletionDecision {
        generic_completion_decision(items, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Vec<GreenfieldMilestoneSpec> {
        vec![
            GreenfieldMilestoneSpec {
                key: "skeleton".to_string(),
                title: "Walking skeleton".to_string(),
                target_paths: vec!["apps/**".to_string()],
                acceptance_criteria: vec!["empty app builds and boots".to_string()],
                slices: vec![GreenfieldSliceSpec {
                    key: "shell".to_string(),
                    title: "Application shell".to_string(),
                    target_paths: vec!["apps/web/**".to_string()],
                    acceptance_criteria: vec!["shell route renders".to_string()],
                }],
            },
            GreenfieldMilestoneSpec {
                key: "auth".to_string(),
                title: "Auth slice".to_string(),
                target_paths: vec!["feature/auth/**".to_string()],
                acceptance_criteria: vec!["user can sign in".to_string()],
                slices: Vec::new(),
            },
        ]
    }

    #[test]
    fn greenfield_plan_builds_sequential_milestones_and_vertical_slices() {
        let plan = GreenfieldBuildDriver::build_milestone_plan(&spec(), "build app", 1).unwrap();
        let skeleton = plan
            .items
            .iter()
            .find(|item| item.item_key == "milestone:skeleton")
            .unwrap();
        let auth = plan
            .items
            .iter()
            .find(|item| item.item_key == "milestone:auth")
            .unwrap();
        let shell = plan
            .items
            .iter()
            .find(|item| item.item_key == "slice:skeleton:shell")
            .unwrap();
        assert!(skeleton.depends_on.is_empty());
        assert_eq!(auth.depends_on, vec!["milestone:skeleton"]);
        assert_eq!(shell.depends_on, vec!["milestone:skeleton"]);
    }

    #[test]
    fn scope_change_event_explicitly_enters_replanning() {
        let now = chrono::Utc::now();
        let mission = Mission {
            id: "msn_greenfield".to_string(),
            kind: MissionKind::GreenfieldBuild,
            name: "greenfield".to_string(),
            goal_prompt: "build".to_string(),
            owner_agent_id: "agt".to_string(),
            orchestrator_thread_id: None,
            status: MissionStatus::Active,
            config: serde_json::json!({}),
            policy: serde_json::json!({}),
            target_repos: Vec::new(),
            confidence_score: None,
            confidence_level: None,
            current_plan_version: 1,
            last_progress_at: None,
            next_wake_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        };
        let event = crate::mission::MissionEvent::ephemeral(
            mission.id.clone(),
            None,
            SCOPE_CHANGED_EVENT,
            serde_json::json!({"reason": "user expanded scope"}),
            now,
        );
        let discovery = GreenfieldBuildDriver::new()
            .discover(&mission, &[event], &MissionWorldSnapshot::default())
            .unwrap();
        assert_eq!(discovery.mission_status, Some(MissionStatus::Replanning));
        assert!(discovery.new_items.is_empty());
    }
}
