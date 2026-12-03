use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{ForgeError, ForgeResult};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewGuide {
    pub head_sha: String,
    pub generated_at: DateTime<Utc>,
    pub guide_version: u32,
    pub decision_summary: DecisionSummary,
    #[serde(default)]
    pub risk_heatmap: Vec<RiskHeatmapEntry>,
    #[serde(default)]
    pub architecture_flow: Vec<String>,
    pub verification_proof: VerificationProof,
    #[serde(default)]
    pub stops: Vec<GuideStop>,
    #[serde(default)]
    pub mechanical_groups: Vec<MechanicalGroup>,
    #[serde(default)]
    pub unresolved_questions: Vec<String>,
    pub coverage: GuideCoverage,
    #[serde(default)]
    pub stale: bool,
}

impl ReviewGuide {
    pub fn mark_stale_if_head_moved(&mut self, current_head_sha: &str) -> bool {
        if self.head_sha != current_head_sha {
            self.stale = true;
        }
        self.stale
    }

    pub fn is_current_for_head(&self, current_head_sha: &str) -> bool {
        !self.stale && self.head_sha == current_head_sha
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionSummary {
    pub one_liner: String,
    pub merge_recommendation: String,
    pub confidence: String,
    pub estimated_review_seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskHeatmapEntry {
    pub area: String,
    pub risk: String,
    pub why: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationProof {
    #[serde(default)]
    pub commands: Vec<VerificationCommand>,
    pub ci_summary: CiSummary,
    #[serde(default)]
    pub coverage_notes: String,
    #[serde(default)]
    pub visual_evidence: Vec<VisualEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCommand {
    pub cmd: String,
    pub status: String,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiSummary {
    pub required_passing: u32,
    pub required_pending: u32,
    pub required_failed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualEvidence {
    pub kind: String,
    pub path: String,
    pub caption: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideStop {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub attention: Option<GuideAttention>,
    #[serde(default)]
    pub excerpts: Vec<GuideExcerpt>,
    #[serde(default)]
    pub files: Vec<GuideFile>,
    #[serde(default)]
    pub notes: Vec<GuideNote>,
    #[serde(default)]
    pub questions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideAttention {
    pub kind: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideExcerpt {
    pub path: String,
    pub side: String,
    pub start: u32,
    pub end: u32,
    pub caption: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideFile {
    pub path: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideNote {
    pub path: String,
    pub line: u32,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MechanicalGroup {
    pub title: String,
    pub pattern: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideCoverage {
    pub changed_files: u32,
    pub covered_files: u32,
    pub generated_excluded: u32,
    /// Explicit generated/lockfile exclusions. These count as coverage exactly once and
    /// keep mechanical files out of the semantic tour.
    #[serde(default)]
    pub generated_excluded_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageValidation {
    pub complete: bool,
    pub missing_files: Vec<String>,
    pub duplicate_files: Vec<String>,
    pub unexpected_files: Vec<String>,
    pub assignments: BTreeMap<String, String>,
}

/// Validate the strict mobile-review invariant: every changed file is assigned exactly once
/// to a semantic stop, mechanical group, or explicit generated exclusion. Risk heatmap and
/// verification sections are explanatory references and do not count as coverage ownership.
pub fn validate_coverage(
    changed_files: &[String],
    guide: &ReviewGuide,
) -> ForgeResult<CoverageValidation> {
    let changed: BTreeSet<&str> = changed_files.iter().map(String::as_str).collect();
    let mut assignments: BTreeMap<String, String> = BTreeMap::new();
    let mut duplicates = BTreeSet::new();

    let mut assign = |path: &str, owner: String| {
        if let Some(_prior) = assignments.insert(path.to_string(), owner) {
            duplicates.insert(path.to_string());
        }
    };

    for stop in &guide.stops {
        let mut stop_paths = BTreeSet::new();
        for file in &stop.files {
            stop_paths.insert(file.path.as_str());
        }
        for excerpt in &stop.excerpts {
            stop_paths.insert(excerpt.path.as_str());
        }
        for note in &stop.notes {
            stop_paths.insert(note.path.as_str());
        }
        for path in stop_paths {
            assign(path, format!("stop:{}", stop.id));
        }
    }

    for group in &guide.mechanical_groups {
        for path in &group.files {
            assign(path, format!("mechanical:{}", group.title));
        }
    }
    for path in &guide.coverage.generated_excluded_files {
        assign(path, "generated-exclusion".to_string());
    }

    let missing: Vec<String> = changed
        .iter()
        .filter(|path| !assignments.contains_key(**path))
        .map(|path| (*path).to_string())
        .collect();
    let unexpected: Vec<String> = assignments
        .keys()
        .filter(|path| !changed.contains(path.as_str()))
        .cloned()
        .collect();
    let duplicate_files: Vec<String> = duplicates.into_iter().collect();
    let complete = missing.is_empty() && unexpected.is_empty() && duplicate_files.is_empty();

    let validation = CoverageValidation {
        complete,
        missing_files: missing,
        duplicate_files,
        unexpected_files: unexpected,
        assignments,
    };

    if validation.complete {
        Ok(validation)
    } else {
        Err(ForgeError::ReviewGuideCoverage(format!(
            "missing={} duplicate={} unexpected={}",
            validation.missing_files.join(","),
            validation.duplicate_files.join(","),
            validation.unexpected_files.join(",")
        )))
    }
}

/// Validate and update the coverage counters in-place. Guides that fail coverage must not
/// be displayed as fully ready; callers can use `validation` details for repair feedback.
pub fn validate_and_update_coverage(
    changed_files: &[String],
    guide: &mut ReviewGuide,
) -> CoverageValidation {
    let result = validate_coverage(changed_files, guide);
    let validation = match result {
        Ok(validation) => validation,
        Err(_) => {
            // Re-run the accounting without returning early so the caller still receives details.
            coverage_accounting(changed_files, guide)
        }
    };
    guide.coverage.changed_files = changed_files.len() as u32;
    guide.coverage.covered_files = validation.assignments.len() as u32;
    validation
}

fn coverage_accounting(changed_files: &[String], guide: &ReviewGuide) -> CoverageValidation {
    // Deliberately duplicate the small accounting pass rather than weakening the error type;
    // validation errors carry only concise counts/paths, never generated file content.
    let changed: BTreeSet<&str> = changed_files.iter().map(String::as_str).collect();
    let mut assignments: BTreeMap<String, String> = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    let mut assign = |path: &str, owner: String| {
        if assignments.insert(path.to_string(), owner).is_some() {
            duplicates.insert(path.to_string());
        }
    };
    for stop in &guide.stops {
        let mut stop_paths = BTreeSet::new();
        stop_paths.extend(stop.files.iter().map(|file| file.path.as_str()));
        stop_paths.extend(stop.excerpts.iter().map(|excerpt| excerpt.path.as_str()));
        stop_paths.extend(stop.notes.iter().map(|note| note.path.as_str()));
        for path in stop_paths {
            assign(path, format!("stop:{}", stop.id));
        }
    }
    for group in &guide.mechanical_groups {
        for path in &group.files {
            assign(path, format!("mechanical:{}", group.title));
        }
    }
    for path in &guide.coverage.generated_excluded_files {
        assign(path, "generated-exclusion".to_string());
    }
    CoverageValidation {
        complete: false,
        missing_files: changed
            .iter()
            .filter(|path| !assignments.contains_key(**path))
            .map(|path| (*path).to_string())
            .collect(),
        duplicate_files: duplicates.into_iter().collect(),
        unexpected_files: assignments
            .keys()
            .filter(|path| !changed.contains(path.as_str()))
            .cloned()
            .collect(),
        assignments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guide() -> ReviewGuide {
        ReviewGuide {
            head_sha: "head-1".into(),
            generated_at: Utc::now(),
            guide_version: 1,
            decision_summary: DecisionSummary {
                one_liner: "test".into(),
                merge_recommendation: "approve_after_spot_check".into(),
                confidence: "high".into(),
                estimated_review_seconds: 55,
            },
            risk_heatmap: Vec::new(),
            architecture_flow: Vec::new(),
            verification_proof: VerificationProof {
                commands: Vec::new(),
                ci_summary: CiSummary {
                    required_passing: 1,
                    required_pending: 0,
                    required_failed: 0,
                },
                coverage_notes: String::new(),
                visual_evidence: Vec::new(),
            },
            stops: vec![GuideStop {
                id: "stop-1".into(),
                title: "core".into(),
                summary: "core".into(),
                attention: None,
                excerpts: vec![GuideExcerpt {
                    path: "src/lib.rs".into(),
                    side: "new".into(),
                    start: 1,
                    end: 20,
                    caption: "core".into(),
                }],
                files: vec![GuideFile {
                    path: "src/other.rs".into(),
                    note: "support".into(),
                }],
                notes: Vec::new(),
                questions: Vec::new(),
            }],
            mechanical_groups: vec![MechanicalGroup {
                title: "generated".into(),
                pattern: "lockfile".into(),
                files: vec!["Cargo.lock".into()],
            }],
            unresolved_questions: Vec::new(),
            coverage: GuideCoverage {
                changed_files: 3,
                covered_files: 3,
                generated_excluded: 0,
                generated_excluded_files: Vec::new(),
            },
            stale: false,
        }
    }

    #[test]
    fn strict_coverage_accepts_every_changed_file_exactly_once() {
        let guide = guide();
        let validation = validate_coverage(
            &[
                "src/lib.rs".into(),
                "src/other.rs".into(),
                "Cargo.lock".into(),
            ],
            &guide,
        )
        .unwrap();
        assert!(validation.complete);
    }

    #[test]
    fn strict_coverage_rejects_missing_duplicate_and_unexpected_files() {
        let mut guide = guide();
        guide.mechanical_groups[0].files.push("src/lib.rs".into());
        let err = validate_coverage(&["src/lib.rs".into()], &guide).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("src/other.rs") || message.contains("Cargo.lock"));
        assert!(message.contains("src/lib.rs"));
    }

    #[test]
    fn guide_marks_stale_when_head_moves() {
        let mut guide = guide();
        assert!(guide.is_current_for_head("head-1"));
        assert!(guide.mark_stale_if_head_moved("head-2"));
        assert!(!guide.is_current_for_head("head-1"));
    }
}
