use crate::confidence::{
    CompositeConfidenceAssessor, ConfidenceAssessment, ConfidenceComponents, ConfidenceInput,
    ConfidenceLevel,
};
use crate::driver::{
    compute_ready_items, generic_attempt_transition, generic_completion_decision,
    stable_coalesce_key, validate_plan_dag, ExternalTicket, MissionCompletionDecision,
    MissionDiscovery, MissionDriver, MissionPlanDraft, MissionTransitionBatch,
    MissionWorldSnapshot, PlannedMissionItem, ProviderCapacitySnapshot, StructuredMissionPlan,
    StructuredPlannerOutput, TicketDraft,
};
use crate::error::MissionResult;
use crate::mission::{
    Mission, MissionAttempt, MissionItem, MissionItemKind, MissionItemStatus, MissionKind,
    ReadyMissionItem, VerificationEvidence,
};

#[derive(Debug, Default, Clone)]
pub struct BacklogDrainDriver;

impl BacklogDrainDriver {
    pub fn new() -> Self {
        Self
    }

    pub fn item_key_for(ticket: &ExternalTicket) -> String {
        format!(
            "issue:{}:{}",
            normalize_key_part(&ticket.external_system),
            normalize_key_part(&ticket.external_id)
        )
    }

    pub fn pre_scope_confidence(ticket: &ExternalTicket) -> ConfidenceAssessment {
        if let Some(assessment) = &ticket.confidence {
            return assessment.clone();
        }
        let has_target_paths = !ticket.target_paths.is_empty();
        let has_acceptance = !ticket.acceptance_criteria.is_empty();
        let detailed_body = ticket.body.split_whitespace().count() >= 20;
        let components = ConfidenceComponents {
            scope_clarity: if has_acceptance && detailed_body {
                0.9
            } else if detailed_body {
                0.65
            } else {
                0.35
            },
            repo_grounding: if has_target_paths { 0.85 } else { 0.35 },
            environment_readiness: 0.75,
            verification_path: if has_acceptance { 0.85 } else { 0.25 },
            dependency_risk_inverse: if ticket
                .labels
                .iter()
                .any(|label| label.contains("dependency"))
            {
                0.55
            } else {
                0.8
            },
            prior_success: 0.5,
        };
        CompositeConfidenceAssessor::assess_at(
            ConfidenceInput {
                stage: "INITIAL".to_string(),
                components,
                red_flags: Vec::new(),
                open_questions: if has_acceptance {
                    Vec::new()
                } else {
                    vec!["What acceptance criteria prove this issue is fixed?".to_string()]
                },
                model_reported_level: None,
            },
            ticket.updated_at,
        )
    }

    pub fn planned_item_for(ticket: &ExternalTicket) -> (PlannedMissionItem, TicketDraft) {
        let confidence = Self::pre_scope_confidence(ticket);
        let item_key = Self::item_key_for(ticket);
        let status = match confidence.level {
            ConfidenceLevel::Green => MissionItemStatus::Ready,
            ConfidenceLevel::Yellow | ConfidenceLevel::Red => MissionItemStatus::BlockedNeedsHuman,
        };
        let urgent_bonus = if ticket.labels.iter().any(|label| label == "urgent") {
            5
        } else {
            0
        };
        let priority = match confidence.level {
            ConfidenceLevel::Green => 90,
            ConfidenceLevel::Yellow => 40,
            ConfidenceLevel::Red => 10,
        } + urgent_bonus;
        let coalesce_key = stable_coalesce_key(&[
            "backlog-issue",
            &ticket.external_system,
            &ticket.external_id,
            &ticket.updated_at.to_rfc3339(),
        ]);
        let confidence_level = confidence.level;
        let confidence_score = confidence.score;
        let input = serde_json::json!({
            "external_system": ticket.external_system,
            "external_id": ticket.external_id,
            "body": ticket.body,
            "labels": ticket.labels,
            "confidence": confidence,
            "updated_at": ticket.updated_at,
        });
        (
            PlannedMissionItem {
                item_key: item_key.clone(),
                title: ticket.title.clone(),
                kind: MissionItemKind::Ticket,
                status,
                priority,
                layer_rank: 0,
                depends_on: Vec::new(),
                source_paths: Vec::new(),
                target_paths: ticket.target_paths.clone(),
                acceptance_criteria: ticket.acceptance_criteria.clone(),
                verification_requirements: vec!["targeted_regression_test".to_string()],
                estimated_complexity: None,
                implementation_hints_from_index: Vec::new(),
                input,
            },
            TicketDraft {
                kind: "ISSUE".to_string(),
                external_system: Some(ticket.external_system.clone()),
                external_id: Some(ticket.external_id.clone()),
                title: ticket.title.clone(),
                mission_item_key: Some(item_key),
                payload: serde_json::json!({
                    "labels": ticket.labels,
                    "updated_at": ticket.updated_at,
                    "confidence_level": confidence_level,
                    "confidence_score": confidence_score,
                }),
                unified_diff: None,
                coalesce_key,
            },
        )
    }
}

impl MissionDriver for BacklogDrainDriver {
    fn kind(&self) -> MissionKind {
        MissionKind::BacklogDrain
    }

    fn discover(
        &self,
        _mission: &Mission,
        _events: &[crate::mission::MissionEvent],
        snapshot: &MissionWorldSnapshot,
    ) -> MissionResult<MissionDiscovery> {
        let mut discovery = MissionDiscovery::default();
        for ticket in &snapshot.external_tickets {
            let (item, ticket_draft) = Self::planned_item_for(ticket);
            discovery.new_items.push(item);
            discovery.tickets.push(ticket_draft);
        }
        Ok(discovery)
    }

    fn plan(
        &self,
        mission: &Mission,
        current_items: &[MissionItem],
        planner_output: Option<&StructuredPlannerOutput>,
    ) -> MissionResult<MissionPlanDraft> {
        let plan = if let Some(plan) = planner_output {
            validate_plan_dag(plan)?;
            plan.clone()
        } else {
            StructuredMissionPlan {
                plan_version: mission.current_plan_version + 1,
                objective: mission.goal_prompt.clone(),
                non_goals: Vec::new(),
                assumptions: Vec::new(),
                open_questions: Vec::new(),
                milestones: Vec::new(),
                items: current_items
                    .iter()
                    .map(|item| PlannedMissionItem {
                        item_key: item.item_key.clone(),
                        title: item.title.clone(),
                        kind: item.kind,
                        status: item.status,
                        priority: item.priority,
                        layer_rank: item.layer_rank,
                        depends_on: item.depends_on.clone(),
                        source_paths: item.source_paths.clone(),
                        target_paths: item.target_paths.clone(),
                        acceptance_criteria: item.acceptance_criteria.clone(),
                        verification_requirements: Vec::new(),
                        estimated_complexity: None,
                        implementation_hints_from_index: Vec::new(),
                        input: item.input.clone(),
                    })
                    .collect(),
                dependencies: Vec::new(),
                global_verification: Some("default_strict".to_string()),
                risks: Vec::new(),
                rollback_strategy: None,
            }
        };
        Ok(MissionPlanDraft {
            markdown: format!("# Backlog Drain Plan v{}\n", plan.plan_version),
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
        generic_completion_decision(items, true)
    }
}

fn normalize_key_part(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn ticket(labels: Vec<&str>) -> ExternalTicket {
        ExternalTicket {
            external_system: "github".to_string(),
            external_id: "123".to_string(),
            title: "Fix offline draft crash".to_string(),
            body: "This is a detailed issue report with reproduction steps expected behavior actual behavior screenshots logs environment details and a clear regression scope for the offline draft crash.".to_string(),
            labels: labels.into_iter().map(str::to_string).collect(),
            updated_at: Utc::now(),
            target_paths: vec!["feature/drafts/**".to_string()],
            acceptance_criteria: vec!["opening an offline draft does not crash".to_string()],
            confidence: None,
        }
    }

    #[test]
    fn green_issues_are_dispatch_ready_and_stable_keys_are_idempotent() {
        let ticket = ticket(vec!["bug"]);
        let (first, first_ticket) = BacklogDrainDriver::planned_item_for(&ticket);
        let (second, second_ticket) = BacklogDrainDriver::planned_item_for(&ticket);
        assert_eq!(first.item_key, second.item_key);
        assert_eq!(first_ticket.coalesce_key, second_ticket.coalesce_key);
        assert_eq!(first.status, MissionItemStatus::Ready);
        assert!(first.priority >= 90);
    }

    #[test]
    fn yellow_or_red_issues_are_not_auto_dispatched() {
        let mut ticket = ticket(Vec::new());
        ticket.acceptance_criteria.clear();
        ticket.target_paths.clear();
        ticket.body = "crash".to_string();
        let (item, _) = BacklogDrainDriver::planned_item_for(&ticket);
        assert_eq!(item.status, MissionItemStatus::BlockedNeedsHuman);
    }
}
