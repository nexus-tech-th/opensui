use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::error::VerifyResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewSeverity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl ReviewSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
            Self::Critical => "CRITICAL",
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Info => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::Critical => 4,
        }
    }

    pub fn blocks_merge(&self) -> bool {
        matches!(self, Self::High | Self::Critical)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewFindingStatus {
    Open,
    Fixed,
    Dismissed,
    NeedsHuman,
}

impl ReviewFindingStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Fixed => "FIXED",
            Self::Dismissed => "DISMISSED",
            Self::NeedsHuman => "NEEDS_HUMAN",
        }
    }

    pub fn unresolved(&self) -> bool {
        matches!(self, Self::Open | Self::NeedsHuman)
    }
}

/// Cross-model review finding. `fingerprint` is the normalized identity used to
/// deduplicate the same finding across reviewer rounds and autofix iterations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub id: String,
    pub severity: ReviewSeverity,
    pub kind: String,
    pub file_path: Option<String>,
    pub line_start: Option<u32>,
    pub line_end: Option<u32>,
    pub title: String,
    pub body: String,
    pub fingerprint: String,
    pub confidence: f32,
    pub status: ReviewFindingStatus,
    pub reviewer_provider: Option<String>,
    pub reviewer_model: Option<String>,
    pub implementer_provider: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReviewGateInput {
    pub implementer_provider: String,
    pub reviewer_provider: String,
    pub cross_provider_review_enabled: bool,
    pub findings: Vec<ReviewFinding>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewGateDecision {
    pub allowed: bool,
    pub blocking_findings: Vec<ReviewFinding>,
    pub deduplicated_findings: Vec<ReviewFinding>,
    pub duplicate_fingerprint_count: usize,
    pub provider_violation: Option<String>,
    pub requires_human: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Default)]
pub struct ReviewLineage {
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub attempt_id: Option<String>,
    pub verification_run_id: Option<String>,
    pub reviewer_attempt_id: Option<String>,
}

/// Deterministic adversarial review merge gate.
pub struct ReviewGate;

impl ReviewGate {
    pub fn evaluate(input: &ReviewGateInput) -> ReviewGateDecision {
        let mut by_fingerprint: BTreeMap<String, ReviewFinding> = BTreeMap::new();
        let mut duplicate_fingerprint_count = 0_usize;

        for finding in &input.findings {
            let fingerprint = if finding.fingerprint.trim().is_empty() {
                format!("id:{}", finding.id)
            } else {
                finding.fingerprint.clone()
            };
            match by_fingerprint.get(&fingerprint) {
                Some(existing) => {
                    duplicate_fingerprint_count += 1;
                    if prefer_finding(finding, existing) {
                        by_fingerprint.insert(fingerprint, finding.clone());
                    }
                }
                None => {
                    by_fingerprint.insert(fingerprint, finding.clone());
                }
            }
        }

        let deduplicated_findings: Vec<ReviewFinding> = by_fingerprint.into_values().collect();
        let blocking_findings: Vec<ReviewFinding> = deduplicated_findings
            .iter()
            .filter(|finding| finding.status.unresolved() && finding.severity.blocks_merge())
            .cloned()
            .collect();
        let requires_human = deduplicated_findings
            .iter()
            .any(|finding| finding.status == ReviewFindingStatus::NeedsHuman);

        let implementer_provider = input.implementer_provider.trim().to_ascii_lowercase();
        let reviewer_provider = input.reviewer_provider.trim().to_ascii_lowercase();
        let provider_violation = if input.cross_provider_review_enabled
            && (implementer_provider.is_empty() || reviewer_provider.is_empty())
        {
            Some(
                "cross-provider review is enabled but implementer or reviewer provider is empty"
                    .to_string(),
            )
        } else if input.cross_provider_review_enabled && implementer_provider == reviewer_provider {
            Some(format!(
                "cross-provider review is enabled but reviewer provider '{}' equals implementer provider",
                input.reviewer_provider
            ))
        } else if input.cross_provider_review_enabled
            && deduplicated_findings.iter().any(|finding| {
                match (&finding.implementer_provider, &finding.reviewer_provider) {
                    (Some(implementer), Some(reviewer)) => {
                        !implementer.trim().is_empty()
                            && implementer.trim().eq_ignore_ascii_case(reviewer.trim())
                    }
                    _ => false,
                }
            })
        {
            Some(
                "cross-provider review is enabled but at least one finding has identical reviewer and implementer providers"
                    .to_string(),
            )
        } else {
            None
        };

        let allowed = blocking_findings.is_empty() && provider_violation.is_none();
        let summary = if allowed {
            format!(
                "review gate passed: {} deduplicated findings, {} duplicates suppressed",
                deduplicated_findings.len(),
                duplicate_fingerprint_count
            )
        } else {
            format!(
                "review gate blocked: {} critical/high unresolved findings, provider_violation={}",
                blocking_findings.len(),
                provider_violation.is_some()
            )
        };

        ReviewGateDecision {
            allowed,
            blocking_findings,
            deduplicated_findings,
            duplicate_fingerprint_count,
            provider_violation,
            requires_human,
            summary,
        }
    }

    /// Persist deduplicated findings for durable cross-round review state. Mission
    /// lineage remains plain TEXT because mission tables are owned by a later migration.
    pub async fn persist_findings(
        pool: &SqlitePool,
        findings: &[ReviewFinding],
        lineage: ReviewLineage,
    ) -> VerifyResult<()> {
        let now = chrono::Utc::now().to_rfc3339();
        for finding in findings {
            sqlx::query(
                r#"
                INSERT INTO review_findings (
                    id, mission_id, mission_item_id, attempt_id, verification_run_id,
                    reviewer_attempt_id, reviewer_provider, reviewer_model, implementer_provider,
                    severity, kind, file_path, line_start, line_end, title, body, fingerprint,
                    confidence, status, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&finding.id)
            .bind(&lineage.mission_id)
            .bind(&lineage.mission_item_id)
            .bind(&lineage.attempt_id)
            .bind(&lineage.verification_run_id)
            .bind(&lineage.reviewer_attempt_id)
            .bind(&finding.reviewer_provider)
            .bind(&finding.reviewer_model)
            .bind(&finding.implementer_provider)
            .bind(finding.severity.as_str())
            .bind(&finding.kind)
            .bind(&finding.file_path)
            .bind(finding.line_start.map(|line| line as i64))
            .bind(finding.line_end.map(|line| line as i64))
            .bind(&finding.title)
            .bind(&finding.body)
            .bind(&finding.fingerprint)
            .bind(finding.confidence)
            .bind(finding.status.as_str())
            .bind(&now)
            .execute(pool)
            .await?;
        }
        Ok(())
    }
}

fn prefer_finding(candidate: &ReviewFinding, existing: &ReviewFinding) -> bool {
    let candidate_unresolved = candidate.status.unresolved();
    let existing_unresolved = existing.status.unresolved();
    if candidate_unresolved != existing_unresolved {
        return candidate_unresolved;
    }
    if candidate.severity.rank() != existing.severity.rank() {
        return candidate.severity.rank() > existing.severity.rank();
    }
    candidate.confidence > existing.confidence
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(
        id: &str,
        severity: ReviewSeverity,
        status: ReviewFindingStatus,
        fingerprint: &str,
    ) -> ReviewFinding {
        ReviewFinding {
            id: id.to_string(),
            severity,
            kind: "BUG".to_string(),
            file_path: Some("src/lib.rs".to_string()),
            line_start: Some(10),
            line_end: Some(12),
            title: format!("title-{id}"),
            body: "body".to_string(),
            fingerprint: fingerprint.to_string(),
            confidence: 0.8,
            status,
            reviewer_provider: Some("claude".to_string()),
            reviewer_model: Some("opus".to_string()),
            implementer_provider: Some("codex".to_string()),
        }
    }

    fn input(findings: Vec<ReviewFinding>) -> ReviewGateInput {
        ReviewGateInput {
            implementer_provider: "codex".to_string(),
            reviewer_provider: "claude".to_string(),
            cross_provider_review_enabled: true,
            findings,
        }
    }

    #[test]
    fn unresolved_critical_and_high_findings_block_merge() {
        let decision = ReviewGate::evaluate(&input(vec![
            finding(
                "f1",
                ReviewSeverity::High,
                ReviewFindingStatus::Open,
                "fp-high",
            ),
            finding(
                "f2",
                ReviewSeverity::Medium,
                ReviewFindingStatus::Open,
                "fp-medium",
            ),
        ]));
        assert!(!decision.allowed);
        assert_eq!(decision.blocking_findings.len(), 1);
        assert_eq!(decision.blocking_findings[0].id, "f1");
    }

    #[test]
    fn fixed_or_dismissed_high_findings_do_not_block() {
        let decision = ReviewGate::evaluate(&input(vec![
            finding(
                "f1",
                ReviewSeverity::Critical,
                ReviewFindingStatus::Fixed,
                "fp-fixed",
            ),
            finding(
                "f2",
                ReviewSeverity::High,
                ReviewFindingStatus::Dismissed,
                "fp-dismissed",
            ),
            finding(
                "f3",
                ReviewSeverity::Medium,
                ReviewFindingStatus::Open,
                "fp-medium",
            ),
        ]));
        assert!(decision.allowed);
        assert!(decision.blocking_findings.is_empty());
    }

    #[test]
    fn duplicate_fingerprints_are_deduplicated_with_unresolved_preferred() {
        let decision = ReviewGate::evaluate(&input(vec![
            finding(
                "fixed-copy",
                ReviewSeverity::Critical,
                ReviewFindingStatus::Fixed,
                "same",
            ),
            finding(
                "open-copy",
                ReviewSeverity::Low,
                ReviewFindingStatus::Open,
                "same",
            ),
        ]));
        assert_eq!(decision.deduplicated_findings.len(), 1);
        assert_eq!(decision.duplicate_fingerprint_count, 1);
        assert_eq!(decision.deduplicated_findings[0].id, "open-copy");
    }

    #[test]
    fn same_reviewer_and_implementer_provider_is_rejected_when_cross_provider_enabled() {
        let mut request = input(vec![]);
        request.reviewer_provider = "codex".to_string();
        let decision = ReviewGate::evaluate(&request);
        assert!(!decision.allowed);
        assert!(decision.provider_violation.is_some());
    }

    #[test]
    fn provider_equality_is_allowed_only_when_cross_provider_review_is_disabled() {
        let mut request = input(vec![]);
        request.reviewer_provider = "codex".to_string();
        request.cross_provider_review_enabled = false;
        let decision = ReviewGate::evaluate(&request);
        assert!(decision.allowed);
    }

    #[test]
    fn provider_comparison_is_case_insensitive_and_empty_provider_is_invalid() {
        let mut request = input(vec![]);
        request.implementer_provider = "Codex".to_string();
        request.reviewer_provider = "codex".to_string();
        assert!(!ReviewGate::evaluate(&request).allowed);

        request.reviewer_provider = String::new();
        assert!(!ReviewGate::evaluate(&request).allowed);
    }

    #[test]
    fn finding_level_identical_providers_are_rejected_even_if_input_is_inconsistent() {
        let mut item = finding("f1", ReviewSeverity::Low, ReviewFindingStatus::Fixed, "fp");
        item.reviewer_provider = Some("codex".to_string());
        item.implementer_provider = Some("codex".to_string());
        let decision = ReviewGate::evaluate(&input(vec![item]));
        assert!(!decision.allowed);
        assert!(decision.provider_violation.is_some());
    }
}
