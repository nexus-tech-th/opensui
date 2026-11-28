use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::mission::new_id;

pub const GREEN_THRESHOLD: f64 = 0.78;
pub const YELLOW_THRESHOLD: f64 = 0.45;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConfidenceLevel {
    Green,
    Yellow,
    Red,
}

impl ConfidenceLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Green => "GREEN",
            Self::Yellow => "YELLOW",
            Self::Red => "RED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConfidenceDecision {
    Proceed,
    AskClarifying,
    RequireApproval,
    Replan,
    Abort,
}

impl ConfidenceDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proceed => "PROCEED",
            Self::AskClarifying => "ASK_CLARIFYING",
            Self::RequireApproval => "REQUIRE_APPROVAL",
            Self::Replan => "REPLAN",
            Self::Abort => "ABORT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConfidenceRedFlag {
    DestructiveProductionAction,
    MissingSecretOrPermission,
    IrreversibleMigrationWithoutRollback,
    UnknownTargetPaths,
    NoRollbackForHighBlastRadius,
    NoVerificationPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceComponents {
    pub scope_clarity: f64,
    pub repo_grounding: f64,
    pub environment_readiness: f64,
    pub verification_path: f64,
    pub dependency_risk_inverse: f64,
    pub prior_success: f64,
}

impl ConfidenceComponents {
    pub fn clamped(self) -> Self {
        Self {
            scope_clarity: clamp_unit(self.scope_clarity),
            repo_grounding: clamp_unit(self.repo_grounding),
            environment_readiness: clamp_unit(self.environment_readiness),
            verification_path: clamp_unit(self.verification_path),
            dependency_risk_inverse: clamp_unit(self.dependency_risk_inverse),
            prior_success: clamp_unit(self.prior_success),
        }
    }

    pub fn weighted_score(self) -> f64 {
        let c = self.clamped();
        0.25 * c.scope_clarity
            + 0.20 * c.repo_grounding
            + 0.15 * c.environment_readiness
            + 0.20 * c.verification_path
            + 0.10 * c.dependency_risk_inverse
            + 0.10 * c.prior_success
    }
}

fn clamp_unit(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfidenceAssessment {
    pub id: String,
    pub stage: String,
    pub score: f64,
    pub level: ConfidenceLevel,
    pub components: ConfidenceComponents,
    pub red_flags: Vec<ConfidenceRedFlag>,
    pub open_questions: Vec<String>,
    pub decision: ConfidenceDecision,
    pub model_reported_level: Option<ConfidenceLevel>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ConfidenceInput {
    pub stage: String,
    pub components: ConfidenceComponents,
    pub red_flags: Vec<ConfidenceRedFlag>,
    pub open_questions: Vec<String>,
    pub model_reported_level: Option<ConfidenceLevel>,
}

pub struct CompositeConfidenceAssessor;

impl CompositeConfidenceAssessor {
    pub fn assess(input: ConfidenceInput) -> ConfidenceAssessment {
        Self::assess_at(input, Utc::now())
    }

    pub fn assess_at(input: ConfidenceInput, now: DateTime<Utc>) -> ConfidenceAssessment {
        let components = input.components.clamped();
        let score = components.weighted_score();
        let mut red_flags = input.red_flags;
        red_flags.sort_by_key(|flag| red_flag_rank(*flag));
        red_flags.dedup();

        if components.verification_path == 0.0
            && !red_flags.contains(&ConfidenceRedFlag::NoVerificationPath)
        {
            red_flags.push(ConfidenceRedFlag::NoVerificationPath);
        }

        let level = if !red_flags.is_empty() || score < YELLOW_THRESHOLD {
            ConfidenceLevel::Red
        } else if score >= GREEN_THRESHOLD {
            ConfidenceLevel::Green
        } else {
            ConfidenceLevel::Yellow
        };

        let decision = decide(level, &red_flags, &input.open_questions, components);

        ConfidenceAssessment {
            id: new_id("cfa"),
            stage: input.stage,
            score,
            level,
            components,
            red_flags,
            open_questions: input.open_questions,
            decision,
            model_reported_level: input.model_reported_level,
            created_at: now,
        }
    }
}

fn red_flag_rank(flag: ConfidenceRedFlag) -> u8 {
    match flag {
        ConfidenceRedFlag::DestructiveProductionAction => 0,
        ConfidenceRedFlag::MissingSecretOrPermission => 1,
        ConfidenceRedFlag::IrreversibleMigrationWithoutRollback => 2,
        ConfidenceRedFlag::NoRollbackForHighBlastRadius => 3,
        ConfidenceRedFlag::UnknownTargetPaths => 4,
        ConfidenceRedFlag::NoVerificationPath => 5,
    }
}

fn decide(
    level: ConfidenceLevel,
    red_flags: &[ConfidenceRedFlag],
    open_questions: &[String],
    components: ConfidenceComponents,
) -> ConfidenceDecision {
    if red_flags.contains(&ConfidenceRedFlag::DestructiveProductionAction)
        || red_flags.contains(&ConfidenceRedFlag::MissingSecretOrPermission)
    {
        return ConfidenceDecision::RequireApproval;
    }
    if red_flags.contains(&ConfidenceRedFlag::IrreversibleMigrationWithoutRollback)
        || red_flags.contains(&ConfidenceRedFlag::NoRollbackForHighBlastRadius)
    {
        return ConfidenceDecision::Replan;
    }
    if red_flags.contains(&ConfidenceRedFlag::UnknownTargetPaths)
        || red_flags.contains(&ConfidenceRedFlag::NoVerificationPath)
    {
        return if open_questions.is_empty() {
            ConfidenceDecision::Replan
        } else {
            ConfidenceDecision::AskClarifying
        };
    }

    match level {
        ConfidenceLevel::Green => ConfidenceDecision::Proceed,
        ConfidenceLevel::Yellow => {
            if open_questions.is_empty() {
                ConfidenceDecision::RequireApproval
            } else {
                ConfidenceDecision::AskClarifying
            }
        }
        ConfidenceLevel::Red => {
            if components.scope_clarity < 0.15 && components.verification_path == 0.0 {
                ConfidenceDecision::Abort
            } else {
                ConfidenceDecision::Replan
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn high_components() -> ConfidenceComponents {
        ConfidenceComponents {
            scope_clarity: 0.95,
            repo_grounding: 0.9,
            environment_readiness: 0.9,
            verification_path: 0.95,
            dependency_risk_inverse: 0.9,
            prior_success: 0.8,
        }
    }

    #[test]
    fn weighted_formula_uses_specified_weights_and_thresholds() {
        let assessment = CompositeConfidenceAssessor::assess(ConfidenceInput {
            stage: "INITIAL".to_string(),
            components: high_components(),
            red_flags: Vec::new(),
            open_questions: Vec::new(),
            model_reported_level: None,
        });
        assert!(assessment.score >= GREEN_THRESHOLD);
        assert_eq!(assessment.level, ConfidenceLevel::Green);
        assert_eq!(assessment.decision, ConfidenceDecision::Proceed);

        let borderline = ConfidenceComponents {
            scope_clarity: 0.6,
            repo_grounding: 0.6,
            environment_readiness: 0.6,
            verification_path: 0.6,
            dependency_risk_inverse: 0.6,
            prior_success: 0.6,
        };
        let assessment = CompositeConfidenceAssessor::assess(ConfidenceInput {
            stage: "INITIAL".to_string(),
            components: borderline,
            red_flags: Vec::new(),
            open_questions: Vec::new(),
            model_reported_level: None,
        });
        assert!((assessment.score - 0.6).abs() < 0.000001);
        assert_eq!(assessment.level, ConfidenceLevel::Yellow);
    }

    #[test]
    fn red_flag_overrides_even_a_high_weighted_score() {
        let assessment = CompositeConfidenceAssessor::assess(ConfidenceInput {
            stage: "PRE_DISPATCH".to_string(),
            components: high_components(),
            red_flags: vec![ConfidenceRedFlag::MissingSecretOrPermission],
            open_questions: Vec::new(),
            model_reported_level: Some(ConfidenceLevel::Green),
        });
        assert_eq!(assessment.level, ConfidenceLevel::Red);
        assert_eq!(assessment.decision, ConfidenceDecision::RequireApproval);
    }
}
