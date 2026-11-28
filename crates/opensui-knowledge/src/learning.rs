use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};

use crate::directive::ScopeLevel;
use crate::error::{KnowledgeError, KnowledgeResult};
use crate::memory::MemoryDrive;
use crate::redaction::{redact_and_classify, RedactionStatus};
use crate::store::{KnowledgeRepository, LearningCandidateInsert};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LearningEventKind {
    UserCorrection,
    PrReviewFeedback,
    Rollback,
    HumanTakeover,
    NeedsYouAnswer,
    VerificationRecovery,
    SessionInsight,
}

impl LearningEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserCorrection => "USER_CORRECTION",
            Self::PrReviewFeedback => "PR_REVIEW_FEEDBACK",
            Self::Rollback => "ROLLBACK",
            Self::HumanTakeover => "HUMAN_TAKEOVER",
            Self::NeedsYouAnswer => "NEEDS_YOU_ANSWER",
            Self::VerificationRecovery => "VERIFICATION_RECOVERY",
            Self::SessionInsight => "SESSION_INSIGHT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LearningCandidateKind {
    MemoryEntry,
    Knowledge,
    PlaybookUpdate,
    RuleUpdate,
    SkillScript,
}

impl LearningCandidateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MemoryEntry => "MEMORY_ENTRY",
            Self::Knowledge => "KNOWLEDGE",
            Self::PlaybookUpdate => "PLAYBOOK_UPDATE",
            Self::RuleUpdate => "RULE_UPDATE",
            Self::SkillScript => "SKILL_SCRIPT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

impl RiskLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningPolicyDecision {
    AutoSave,
    ProposalPullRequest,
    ExplicitApproval,
    Blocked,
}

impl LearningPolicyDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoSave => "AUTO_SAVE",
            Self::ProposalPullRequest => "PROPOSAL_PR",
            Self::ExplicitApproval => "EXPLICIT_APPROVAL",
            Self::Blocked => "BLOCKED",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LearningEventInput {
    pub kind: LearningEventKind,
    pub thread_id: Option<String>,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub payload: serde_json::Value,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LearningCandidateInput {
    pub learning_event_id: Option<String>,
    pub candidate_kind: LearningCandidateKind,
    pub scope_kind: ScopeLevel,
    pub scope_id: String,
    pub title: String,
    pub proposed_body_md: String,
    pub rationale: String,
    pub confidence: f64,
    pub risk_level: RiskLevel,
    pub target_directive_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LearningCandidateOutcome {
    pub candidate_id: String,
    pub policy_decision: LearningPolicyDecision,
    pub status: String,
    pub memory_entry_id: Option<String>,
}

/// Safe autonomous learning pipeline. Raw evidence is redacted before SQLite persistence;
/// secret-shaped candidates are never stored. Scope determines whether a lesson auto-saves,
/// becomes a repository proposal, or requires explicit human approval.
pub struct LearningPipeline {
    repository: KnowledgeRepository,
    memory_drive: Option<MemoryDrive>,
    redaction: RedactionRegistry,
}

impl LearningPipeline {
    pub fn new(
        repository: KnowledgeRepository,
        memory_drive: Option<MemoryDrive>,
        redaction: RedactionRegistry,
    ) -> Self {
        Self {
            repository,
            memory_drive,
            redaction,
        }
    }

    pub async fn capture_event(&self, input: LearningEventInput) -> KnowledgeResult<String> {
        let redacted_payload = self.redaction.redact_json(&input.payload);
        let payload_string = serde_json::to_string(&redacted_payload)?;
        let outcome = redact_and_classify(&payload_string, &self.redaction);
        if outcome.status == RedactionStatus::Blocked {
            return Err(KnowledgeError::SecretDetected(
                outcome
                    .block_reason
                    .unwrap_or_else(|| "secret-like material".to_string()),
            ));
        }
        let evidence_json = serde_json::to_string(
            &input
                .evidence_refs
                .iter()
                .map(|evidence| self.redaction.redact_text(evidence))
                .collect::<Vec<_>>(),
        )?;
        self.repository
            .insert_learning_event(
                input.kind.as_str(),
                input.thread_id.as_deref(),
                input.mission_id.as_deref(),
                input.mission_item_id.as_deref(),
                &outcome.text,
                &evidence_json,
            )
            .await
    }

    pub fn policy_for(
        scope_kind: ScopeLevel,
        candidate_kind: LearningCandidateKind,
        risk_level: RiskLevel,
    ) -> LearningPolicyDecision {
        if matches!(
            candidate_kind,
            LearningCandidateKind::RuleUpdate | LearningCandidateKind::SkillScript
        ) || risk_level == RiskLevel::High
        {
            return LearningPolicyDecision::ExplicitApproval;
        }
        match scope_kind {
            ScopeLevel::Personal | ScopeLevel::Bot => LearningPolicyDecision::AutoSave,
            ScopeLevel::Repository => LearningPolicyDecision::ProposalPullRequest,
            ScopeLevel::Organization | ScopeLevel::Enterprise => {
                LearningPolicyDecision::ExplicitApproval
            }
        }
    }

    pub async fn propose_candidate(
        &self,
        input: LearningCandidateInput,
    ) -> KnowledgeResult<LearningCandidateOutcome> {
        let body_outcome = redact_and_classify(&input.proposed_body_md, &self.redaction);
        if body_outcome.status == RedactionStatus::Blocked {
            return Err(KnowledgeError::SecretDetected(
                body_outcome
                    .block_reason
                    .unwrap_or_else(|| "secret-like material".to_string()),
            ));
        }
        let title = self.redaction.redact_text(&input.title);
        let rationale = self.redaction.redact_text(&input.rationale);
        let decision = Self::policy_for(input.scope_kind, input.candidate_kind, input.risk_level);

        let mut memory_entry_id = None;
        let mut status = "PENDING".to_string();
        if decision == LearningPolicyDecision::AutoSave {
            if let Some(drive) = &self.memory_drive {
                let note_path = match input.scope_kind {
                    ScopeLevel::Personal | ScopeLevel::Bot => "preferences".to_string(),
                    ScopeLevel::Repository => {
                        format!("repos/{}", sanitize_scope_id(&input.scope_id))
                    }
                    ScopeLevel::Organization | ScopeLevel::Enterprise => {
                        format!("org/{}", sanitize_scope_id(&input.scope_id))
                    }
                };
                let source = input
                    .learning_event_id
                    .clone()
                    .unwrap_or_else(|| "learning_pipeline".to_string());
                let entry =
                    drive.add_entry(&note_path, &body_outcome.text, &source, &self.redaction)?;
                memory_entry_id = Some(entry.id);
                status = "APPLIED".to_string();
            }
        }

        let candidate_id = self
            .repository
            .insert_learning_candidate(&LearningCandidateInsert {
                learning_event_id: input.learning_event_id.as_deref(),
                candidate_kind: input.candidate_kind.as_str(),
                scope_kind: input.scope_kind.as_str(),
                scope_id: &input.scope_id,
                title: &title,
                proposed_body_md: &body_outcome.text,
                rationale: &rationale,
                confidence: input.confidence.clamp(0.0, 1.0),
                risk_level: input.risk_level.as_str(),
                status: &status,
                target_directive_id: input.target_directive_id.as_deref(),
            })
            .await?;

        if let Some(event_id) = input.learning_event_id.as_deref() {
            self.repository
                .mark_learning_event_processed(event_id)
                .await?;
        }

        Ok(LearningCandidateOutcome {
            candidate_id,
            policy_decision: decision,
            status,
            memory_entry_id,
        })
    }
}

fn sanitize_scope_id(scope_id: &str) -> String {
    let sanitized: String = scope_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "scope".to_string()
    } else {
        sanitized
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_policy_matches_scope_safety_matrix() {
        assert_eq!(
            LearningPipeline::policy_for(
                ScopeLevel::Personal,
                LearningCandidateKind::MemoryEntry,
                RiskLevel::Low
            ),
            LearningPolicyDecision::AutoSave
        );
        assert_eq!(
            LearningPipeline::policy_for(
                ScopeLevel::Repository,
                LearningCandidateKind::Knowledge,
                RiskLevel::Low
            ),
            LearningPolicyDecision::ProposalPullRequest
        );
        assert_eq!(
            LearningPipeline::policy_for(
                ScopeLevel::Organization,
                LearningCandidateKind::Knowledge,
                RiskLevel::Low
            ),
            LearningPolicyDecision::ExplicitApproval
        );
        assert_eq!(
            LearningPipeline::policy_for(
                ScopeLevel::Personal,
                LearningCandidateKind::RuleUpdate,
                RiskLevel::Low
            ),
            LearningPolicyDecision::ExplicitApproval
        );
    }
}
