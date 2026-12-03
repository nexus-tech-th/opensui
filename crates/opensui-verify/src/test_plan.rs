use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("visual test plan validation failed: {}", issues.join("; "))]
pub struct TestPlanValidationError {
    pub issues: Vec<String>,
}

impl TestPlanValidationError {
    pub fn new(issues: Vec<String>) -> Self {
        Self { issues }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualTestKind {
    /// Real user-flow browser/mobile verification. JavaScript injection or direct
    /// DOM mutation as a substitute for user action is forbidden.
    UserFlow,
    /// Explicitly declared DOM/script test kind. This is not accepted as a user-flow substitute.
    ScriptedDom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualEvidenceKind {
    Screenshot,
    Video,
    AccessibilityTree,
    ConsoleLog,
    Logcat,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundedContext {
    pub diff_hash: String,
    pub acceptance_criteria: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualAssertion {
    pub id: String,
    pub action: String,
    /// Required expectation recorded before the action executes. Empty or post-hoc
    /// expectations are rejected by validation.
    pub expected_before_action: String,
    pub evidence: Vec<VisualEvidenceKind>,
    pub fatal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualTestPlan {
    pub test_plan_id: String,
    pub grounded_in: GroundedContext,
    pub setup: Vec<String>,
    pub assertions: Vec<VisualAssertion>,
    pub declared_at: DateTime<Utc>,
    pub test_kind: VisualTestKind,
}

impl VisualTestPlan {
    /// Validate the plan before execution starts. `execution_started_at` must be
    /// at or after `declared_at`; otherwise the expectation was not pre-declared.
    pub fn validate_pre_execution(
        &self,
        execution_started_at: DateTime<Utc>,
    ) -> Result<(), TestPlanValidationError> {
        let mut issues = Vec::new();

        if self.test_plan_id.trim().is_empty() {
            issues.push("test_plan_id must not be empty".to_string());
        }
        if self.grounded_in.diff_hash.trim().is_empty() {
            issues.push("grounded_in.diff_hash must not be empty".to_string());
        }
        if self.grounded_in.acceptance_criteria.is_empty()
            || self
                .grounded_in
                .acceptance_criteria
                .iter()
                .any(|criterion| criterion.trim().is_empty())
        {
            issues.push("at least one non-empty acceptance criterion is required".to_string());
        }
        if self.declared_at > execution_started_at {
            issues.push(format!(
                "plan declared_at {} is after execution start {}",
                self.declared_at, execution_started_at
            ));
        }
        if self.assertions.is_empty() {
            issues.push("at least one visual assertion is required".to_string());
        }

        let mut seen_ids = std::collections::BTreeSet::new();
        for assertion in &self.assertions {
            if assertion.id.trim().is_empty() {
                issues.push("assertion id must not be empty".to_string());
            } else if !seen_ids.insert(assertion.id.clone()) {
                issues.push(format!("duplicate assertion id '{}'", assertion.id));
            }
            if assertion.action.trim().is_empty() {
                issues.push(format!(
                    "assertion '{}' action must not be empty",
                    assertion.id
                ));
            }
            if assertion.expected_before_action.trim().is_empty() {
                issues.push(format!(
                    "assertion '{}' must record expected_before_action before execution",
                    assertion.id
                ));
            }
            if assertion.evidence.is_empty() {
                issues.push(format!(
                    "assertion '{}' must declare at least one evidence kind",
                    assertion.id
                ));
            }
        }

        if self.test_kind == VisualTestKind::UserFlow {
            let mut action_text = self.setup.join("\n").to_lowercase();
            for assertion in &self.assertions {
                action_text.push('\n');
                action_text.push_str(&assertion.action.to_lowercase());
            }
            for pattern in js_cheating_patterns() {
                if action_text.contains(pattern) {
                    issues.push(format!(
                        "user-flow visual tests may not use JavaScript injection or direct DOM mutation ('{pattern}')"
                    ));
                }
            }
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(TestPlanValidationError::new(issues))
        }
    }
}

fn js_cheating_patterns() -> &'static [&'static str] {
    &[
        "page.evaluate",
        "execute_script",
        "executescript",
        "document.",
        "innerhtml",
        "outerhtml",
        "insertadjacenthtml",
        "direct dom mutation",
        "dom mutation",
        "eval(",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn valid_plan() -> VisualTestPlan {
        VisualTestPlan {
            test_plan_id: "vt_test".to_string(),
            grounded_in: GroundedContext {
                diff_hash: format!("blake3:{}", "a".repeat(64)),
                acceptance_criteria: vec!["user can save offline draft".to_string()],
            },
            setup: vec![
                "start backend".to_string(),
                "seed draft fixture".to_string(),
            ],
            assertions: vec![
                VisualAssertion {
                    id: "open-drafts-screen".to_string(),
                    action: "tap Drafts in bottom navigation".to_string(),
                    expected_before_action: "Drafts screen appears with saved draft row visible"
                        .to_string(),
                    evidence: vec![
                        VisualEvidenceKind::Screenshot,
                        VisualEvidenceKind::AccessibilityTree,
                    ],
                    fatal: true,
                },
                VisualAssertion {
                    id: "open-offline-draft".to_string(),
                    action: "tap first draft row".to_string(),
                    expected_before_action: "editor opens without crash and shows draft body"
                        .to_string(),
                    evidence: vec![VisualEvidenceKind::Video, VisualEvidenceKind::Logcat],
                    fatal: true,
                },
            ],
            declared_at: Utc::now() - Duration::seconds(5),
            test_kind: VisualTestKind::UserFlow,
        }
    }

    #[test]
    fn valid_plan_passes_pre_execution_validation() {
        let plan = valid_plan();
        plan.validate_pre_execution(Utc::now()).unwrap();
    }

    #[test]
    fn empty_expected_before_action_is_rejected() {
        let mut plan = valid_plan();
        plan.assertions[0].expected_before_action = "  ".to_string();
        let err = plan.validate_pre_execution(Utc::now()).unwrap_err();
        assert!(err
            .issues
            .iter()
            .any(|issue| issue.contains("expected_before_action")));
    }

    #[test]
    fn missing_grounded_diff_hash_is_rejected() {
        let mut plan = valid_plan();
        plan.grounded_in.diff_hash.clear();
        let err = plan.validate_pre_execution(Utc::now()).unwrap_err();
        assert!(err.issues.iter().any(|issue| issue.contains("diff_hash")));
    }

    #[test]
    fn javascript_injection_is_rejected_for_user_flow_tests() {
        let mut plan = valid_plan();
        plan.assertions[0].action =
            "call page.evaluate(() => document.querySelector('button').click())".to_string();
        let err = plan.validate_pre_execution(Utc::now()).unwrap_err();
        assert!(err
            .issues
            .iter()
            .any(|issue| issue.contains("JavaScript injection")));
    }

    #[test]
    fn explicitly_scripted_dom_tests_do_not_pretend_to_be_user_flows() {
        let mut plan = valid_plan();
        plan.test_kind = VisualTestKind::ScriptedDom;
        plan.assertions[0].action = "page.evaluate(() => window.__markReady())".to_string();
        plan.validate_pre_execution(Utc::now()).unwrap();
    }

    #[test]
    fn declaration_after_execution_is_rejected() {
        let now = Utc::now();
        let mut plan = valid_plan();
        plan.declared_at = now + Duration::seconds(5);
        let err = plan.validate_pre_execution(now).unwrap_err();
        assert!(err
            .issues
            .iter()
            .any(|issue| issue.contains("after execution start")));
    }
}
