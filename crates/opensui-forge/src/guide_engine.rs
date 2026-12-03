use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::{ForgeError, ForgeResult};
use crate::merge_governor::SecretScanner;
use crate::review_guide::{
    validate_and_update_coverage, CiSummary, CoverageValidation, DecisionSummary, GuideAttention,
    GuideCoverage, GuideExcerpt, GuideFile, GuideNote, GuideStop, MechanicalGroup, ReviewGuide,
    RiskHeatmapEntry, VerificationCommand, VerificationProof, VisualEvidence,
};
use crate::types::{CheckRun, PullRequestDetail, PullRequestFile};

pub const DEFAULT_LARGE_DIFF_HIGH_RISK_LINES: u32 = 300;
pub const DEFAULT_MAX_EXCERPTS_PER_FILE: usize = 3;
pub const DEFAULT_MAX_EXCERPT_LINES: u32 = 25;
const MAX_KEY_LINES_PER_HUNK: usize = 3;
const MAX_EVIDENCE_CHARS: usize = 180;

/// Coarse risk ordering used by the deterministic guide generator. `Ord` is declared in
/// ascending severity so `max()` and reverse sorting naturally select the highest risk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideRisk {
    Low,
    Medium,
    High,
}

impl GuideRisk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Evidence-backed classification for one changed file. The reasons are factual signals
/// derived from the path, file kind, and measured diff size; they are not model-invented concerns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRiskClassification {
    pub path: String,
    pub risk: GuideRisk,
    pub area: String,
    pub reasons: Vec<String>,
    pub mechanical: bool,
}

/// Input accepted by the deterministic review-guide engine. A caller may supply provider
/// file metadata plus a real unified diff, or use `generate_from_git` to fill both from a
/// local scratch worktree. No raw diff is stored in the generated guide.
#[derive(Debug, Clone)]
pub struct ReviewGuideInput {
    pub head_sha: String,
    pub title: String,
    pub files: Vec<PullRequestFile>,
    pub unified_diff: Option<String>,
    pub checks: Vec<CheckRun>,
    pub verification_commands: Vec<VerificationCommand>,
    pub visual_evidence: Vec<VisualEvidence>,
    pub coverage_notes: Option<String>,
    pub guide_version: u32,
    pub generated_at: Option<DateTime<Utc>>,
}

impl ReviewGuideInput {
    pub fn from_detail(detail: &PullRequestDetail, unified_diff: Option<String>) -> Self {
        Self {
            head_sha: detail.head_sha.clone(),
            title: detail.title.clone(),
            files: detail.files.clone(),
            unified_diff,
            checks: detail.checks.clone(),
            verification_commands: Vec::new(),
            visual_evidence: Vec::new(),
            coverage_notes: None,
            guide_version: 1,
            generated_at: None,
        }
    }
}

/// Rich generation result. The stored `ReviewGuide` schema remains backwards-compatible;
/// `risk_level` is exposed here for engine DTOs while the heatmap is also ordered with the
/// highest-risk entry first for older consumers that infer overall risk from entry zero.
#[derive(Debug, Clone)]
pub struct GeneratedReviewGuide {
    pub guide: ReviewGuide,
    pub risk_level: GuideRisk,
    pub coverage_complete: bool,
    pub coverage_validation: CoverageValidation,
    pub file_classifications: Vec<FileRiskClassification>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiffEvidence {
    pub base_ref: String,
    pub head_ref: String,
    pub head_sha: String,
    pub files: Vec<PullRequestFile>,
    pub unified_diff: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedUnifiedDiff {
    pub files: BTreeMap<String, ParsedFileDiff>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedFileDiff {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    pub status: Option<String>,
    pub hunks: Vec<DiffHunkSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunkSummary {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub section: String,
    pub added_lines: u32,
    pub removed_lines: u32,
    pub key_lines: Vec<DiffKeyLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffKeyLine {
    pub line: u32,
    pub text: String,
}

/// Deterministic 60-second review-guide generator. It uses measured file metadata and real
/// unified-diff hunks, applies the central redaction registry to every output string, and
/// validates the strict coverage invariant before marking a guide complete.
pub struct ReviewGuideEngine {
    redaction: RedactionRegistry,
    secret_scanner: SecretScanner,
    large_diff_high_risk_lines: u32,
    max_excerpts_per_file: usize,
    max_excerpt_lines: u32,
}

impl std::fmt::Debug for ReviewGuideEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReviewGuideEngine")
            .field(
                "large_diff_high_risk_lines",
                &self.large_diff_high_risk_lines,
            )
            .field("max_excerpts_per_file", &self.max_excerpts_per_file)
            .field("max_excerpt_lines", &self.max_excerpt_lines)
            .finish_non_exhaustive()
    }
}

impl Default for ReviewGuideEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ReviewGuideEngine {
    pub fn new() -> Self {
        Self::with_redaction(RedactionRegistry::new())
    }

    pub fn with_redaction(redaction: RedactionRegistry) -> Self {
        Self {
            redaction,
            secret_scanner: SecretScanner::default(),
            large_diff_high_risk_lines: DEFAULT_LARGE_DIFF_HIGH_RISK_LINES,
            max_excerpts_per_file: DEFAULT_MAX_EXCERPTS_PER_FILE,
            max_excerpt_lines: DEFAULT_MAX_EXCERPT_LINES,
        }
    }

    pub fn new_with_redaction(redaction: RedactionRegistry) -> Self {
        Self::with_redaction(redaction)
    }

    pub fn with_large_diff_high_risk_lines(mut self, lines: u32) -> Self {
        self.large_diff_high_risk_lines = lines.max(1);
        self
    }

    pub fn with_excerpt_limits(
        mut self,
        max_excerpts_per_file: usize,
        max_excerpt_lines: u32,
    ) -> Self {
        self.max_excerpts_per_file = max_excerpts_per_file.max(1);
        self.max_excerpt_lines = max_excerpt_lines.max(1);
        self
    }

    /// Generate a guide from provider file metadata and an optional real unified diff.
    /// The returned coverage flag is true only when every changed path is owned exactly once
    /// by one semantic stop, mechanical group, or explicit generated exclusion.
    pub fn generate(&self, input: ReviewGuideInput) -> ForgeResult<GeneratedReviewGuide> {
        if input.head_sha.trim().is_empty() {
            return Err(ForgeError::InvalidInput(
                "review guide generation requires a non-empty head sha".into(),
            ));
        }

        let parsed = input
            .unified_diff
            .as_deref()
            .map(parse_unified_diff)
            .unwrap_or_default();
        let files = reconcile_files(&input.files, &parsed);
        let classifications: Vec<FileRiskClassification> = files
            .iter()
            .map(|file| self.classify_file(file, parsed.files.get(&file.path)))
            .collect();
        let overall_risk = classifications
            .iter()
            .map(|classification| classification.risk)
            .max()
            .unwrap_or(GuideRisk::Low);

        let mut mechanical_files = BTreeSet::new();
        let mut semantic: Vec<(&PullRequestFile, &FileRiskClassification)> = Vec::new();
        let file_by_path: BTreeMap<&str, &PullRequestFile> = files
            .iter()
            .map(|file| (file.path.as_str(), file))
            .collect();
        for classification in &classifications {
            let Some(file) = file_by_path.get(classification.path.as_str()).copied() else {
                continue;
            };
            if classification.mechanical {
                mechanical_files.insert(classification.path.clone());
            } else {
                semantic.push((file, classification));
            }
        }

        semantic.sort_by(|(left_file, left_class), (right_file, right_class)| {
            (
                Reverse(left_class.risk),
                walkthrough_category_rank(&left_class.path),
                architectural_entry_rank(&left_class.path),
                &left_file.path,
            )
                .cmp(&(
                    Reverse(right_class.risk),
                    walkthrough_category_rank(&right_class.path),
                    architectural_entry_rank(&right_class.path),
                    &right_file.path,
                ))
        });

        let mut stops = Vec::new();
        for (index, (file, classification)) in semantic.iter().enumerate() {
            stops.push(self.build_stop(
                index + 1,
                file,
                classification,
                parsed.files.get(&file.path),
            ));
        }
        if files.is_empty() {
            stops.push(GuideStop {
                id: "stop-1".into(),
                title: "Confirm the pull request has no file changes".into(),
                summary: format!(
                    "The provider reported zero changed files for head {}; verify that this empty diff is expected before merging.",
                    short_sha(&input.head_sha)
                ),
                attention: Some(GuideAttention {
                    kind: "empty_diff".into(),
                    note: "No file evidence was available to the guide generator.".into(),
                }),
                excerpts: Vec::new(),
                files: Vec::new(),
                notes: Vec::new(),
                questions: Vec::new(),
            });
        }

        let mechanical_groups = mechanical_groups(&mechanical_files, &classifications);
        let risk_heatmap = build_risk_heatmap(&classifications, &files);
        let ci_summary = ci_summary(&input.checks);
        let architecture_flow = architecture_flow(&classifications, &ci_summary);
        let additions: u32 = files.iter().map(|file| file.additions).sum();
        let deletions: u32 = files.iter().map(|file| file.deletions).sum();
        let highest_area = classifications
            .iter()
            .filter(|classification| classification.risk == overall_risk)
            .map(|classification| classification.area.clone())
            .next()
            .unwrap_or_else(|| "unchanged files".into());

        let mut guide = ReviewGuide {
            head_sha: input.head_sha.clone(),
            generated_at: input.generated_at.unwrap_or_else(Utc::now),
            guide_version: input.guide_version.max(1),
            decision_summary: DecisionSummary {
                one_liner: decision_one_liner(
                    &input.title,
                    files.len(),
                    additions,
                    deletions,
                    overall_risk,
                    &highest_area,
                ),
                merge_recommendation: merge_recommendation(overall_risk, &ci_summary).into(),
                confidence: if input.unified_diff.is_some() {
                    "high"
                } else {
                    "medium"
                }
                .into(),
                estimated_review_seconds: estimated_review_seconds(&classifications, &parsed),
            },
            risk_heatmap,
            architecture_flow,
            verification_proof: VerificationProof {
                commands: input.verification_commands.clone(),
                ci_summary: ci_summary.clone(),
                coverage_notes: input
                    .coverage_notes
                    .clone()
                    .unwrap_or_else(|| "Coverage validation has not been recorded yet.".into()),
                visual_evidence: input.visual_evidence.clone(),
            },
            stops,
            mechanical_groups,
            unresolved_questions: Vec::new(),
            coverage: GuideCoverage {
                changed_files: files.len() as u32,
                covered_files: 0,
                generated_excluded: mechanical_files.len() as u32,
                generated_excluded_files: Vec::new(),
            },
            stale: false,
        };

        let changed_files: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
        let validation = validate_and_update_coverage(&changed_files, &mut guide);
        guide.verification_proof.coverage_notes = coverage_notes(
            input.coverage_notes.as_deref(),
            &validation,
            files.len(),
            mechanical_files.len(),
        );
        if !validation.complete {
            guide.decision_summary.confidence = "low".into();
            guide.decision_summary.merge_recommendation =
                "coverage_incomplete_manual_file_review_required".into();
        }

        let redacted_guide = self.redact_guide(&guide)?;
        Ok(GeneratedReviewGuide {
            guide: redacted_guide,
            risk_level: overall_risk,
            coverage_complete: validation.complete,
            coverage_validation: validation,
            file_classifications: classifications,
        })
    }

    pub fn generate_for_detail(
        &self,
        detail: &PullRequestDetail,
        unified_diff: Option<String>,
    ) -> ForgeResult<GeneratedReviewGuide> {
        self.generate(ReviewGuideInput::from_detail(detail, unified_diff))
    }

    /// Collect real local Git evidence with `git diff --numstat` and unified hunks over
    /// `base_ref..head_ref`. The subprocess is invoked without a shell and rejects option-like
    /// refs, so ref values can never become unintended Git flags.
    pub async fn collect_git_diff(
        &self,
        repo_path: impl AsRef<Path>,
        base_ref: &str,
        head_ref: &str,
    ) -> ForgeResult<GitDiffEvidence> {
        validate_git_ref(base_ref, "base_ref")?;
        validate_git_ref(head_ref, "head_ref")?;
        let repo_path = repo_path.as_ref();
        if !repo_path.is_dir() {
            return Err(ForgeError::InvalidInput(format!(
                "git repository path `{}` does not exist or is not a directory",
                repo_path.display()
            )));
        }
        let range = format!("{base_ref}..{head_ref}");
        let numstat = run_git(
            repo_path,
            &["diff", "--numstat", &range, "--"],
            &self.redaction,
        )
        .await?;
        let unified_diff = run_git(
            repo_path,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--unified=80",
                &range,
                "--",
            ],
            &self.redaction,
        )
        .await?;
        let head_sha = run_git(repo_path, &["rev-parse", head_ref], &self.redaction)
            .await?
            .trim()
            .to_string();
        Ok(GitDiffEvidence {
            base_ref: base_ref.into(),
            head_ref: head_ref.into(),
            head_sha,
            files: parse_numstat(&numstat),
            unified_diff,
        })
    }

    /// Convenience end-to-end path for a scratch worktree. Provider-supplied file metadata
    /// wins when present; otherwise the real `git diff --numstat` output becomes the file list.
    pub async fn generate_from_git(
        &self,
        repo_path: impl AsRef<Path>,
        base_ref: &str,
        head_ref: &str,
        mut input: ReviewGuideInput,
    ) -> ForgeResult<GeneratedReviewGuide> {
        let evidence = self.collect_git_diff(repo_path, base_ref, head_ref).await?;
        if input.files.is_empty() {
            input.files = evidence.files;
        }
        if input.head_sha.trim().is_empty() || input.head_sha == head_ref {
            input.head_sha = evidence.head_sha;
        }
        input.unified_diff = Some(evidence.unified_diff);
        self.generate(input)
    }

    /// Classify one file using path ownership signals and measured diff size. High-risk
    /// boundaries deliberately win over low-risk test/docs classification even when their
    /// paths also look like tests or documentation.
    pub fn classify_file(
        &self,
        file: &PullRequestFile,
        diff: Option<&ParsedFileDiff>,
    ) -> FileRiskClassification {
        let path = normalize_path(&file.path);
        let lower = path.to_ascii_lowercase();
        let additions = diff.map(|diff| diff.additions).unwrap_or(file.additions);
        let deletions = diff.map(|diff| diff.deletions).unwrap_or(file.deletions);
        let total_lines = additions.saturating_add(deletions);
        let mechanical = is_mechanical_path(&lower);
        let mut reasons = Vec::new();

        let high_area = if is_migration_or_schema_path(&lower) {
            Some((
                "database migration/schema",
                "migration or schema ownership path",
            ))
        } else if contains_any(
            &lower,
            &[
                "vault",
                "secret",
                "credential",
                "token",
                "crypto",
                "private_key",
            ],
        ) {
            Some((
                "vault/secret handling",
                "secret or credential ownership path",
            ))
        } else if contains_any(
            &lower,
            &["sandbox", "seccomp", "bwrap", "jail", "isolation"],
        ) {
            Some((
                "sandbox/execution boundary",
                "sandbox or process-isolation path",
            ))
        } else if contains_any(
            &lower,
            &[
                "auth",
                "security",
                "rbac",
                "permission",
                "session",
                "webhook",
                "signature",
            ],
        ) {
            Some((
                "auth/security boundary",
                "authentication, authorization, or webhook trust-boundary path",
            ))
        } else if is_dependency_supply_chain_path(&lower) {
            Some((
                "dependency/supply chain",
                "dependency manifest or lockfile change",
            ))
        } else {
            None
        };

        let (mut risk, area, mut reason) = if let Some((area, reason)) = high_area {
            (GuideRisk::High, area, reason.to_string())
        } else if mechanical {
            (
                GuideRisk::Low,
                "generated/mechanical artifact",
                "generated, snapshot, lockfile, or minified artifact path".to_string(),
            )
        } else if is_test_path(&lower) {
            (
                GuideRisk::Low,
                "tests/fixtures",
                "test, fixture, or snapshot ownership path".to_string(),
            )
        } else if is_docs_or_formatting_path(&lower) {
            (
                GuideRisk::Low,
                "documentation/formatting",
                "documentation or formatting-only file extension/path".to_string(),
            )
        } else if is_source_or_api_path(&lower) {
            (
                GuideRisk::Medium,
                "core logic/API",
                "source, service, API, or control-plane implementation path".to_string(),
            )
        } else if is_config_or_infra_path(&lower) {
            (
                GuideRisk::Medium,
                "configuration/infrastructure",
                "configuration or infrastructure file path".to_string(),
            )
        } else {
            (
                GuideRisk::Low,
                "miscellaneous/low-risk",
                "no high-risk ownership or core implementation signal detected".to_string(),
            )
        };
        reasons.push(reason.clone());

        if total_lines >= self.large_diff_high_risk_lines {
            risk = GuideRisk::High;
            reason = format!(
                "large measured diff (+{additions}/-{deletions}) meets the {}-line high-risk threshold",
                self.large_diff_high_risk_lines
            );
            reasons.push(reason);
        }

        FileRiskClassification {
            path: file.path.clone(),
            risk,
            area: area.into(),
            reasons,
            mechanical,
        }
    }

    fn build_stop(
        &self,
        index: usize,
        file: &PullRequestFile,
        classification: &FileRiskClassification,
        diff: Option<&ParsedFileDiff>,
    ) -> GuideStop {
        let status = file
            .status
            .clone()
            .or_else(|| diff.and_then(|diff| diff.status.clone()))
            .unwrap_or_else(|| "modified".into());
        let additions = diff.map(|diff| diff.additions).unwrap_or(file.additions);
        let deletions = diff.map(|diff| diff.deletions).unwrap_or(file.deletions);
        let hunks = diff.map(|diff| diff.hunks.as_slice()).unwrap_or(&[]);
        let hunk_locations = hunks
            .iter()
            .map(hunk_range_label)
            .collect::<Vec<_>>()
            .join(", ");
        let key_evidence = hunks
            .iter()
            .flat_map(|hunk| hunk.key_lines.iter())
            .take(4)
            .map(|line| format!("`{}`", truncate_chars(&line.text, 90)))
            .collect::<Vec<_>>()
            .join(", ");
        let sections = hunks
            .iter()
            .map(|hunk| hunk.section.trim())
            .filter(|section| !section.is_empty())
            .take(3)
            .collect::<Vec<_>>()
            .join("; ");

        let mut summary = format!(
            "`{}` is {} with measured changes +{}/-{}.",
            file.path, status, additions, deletions
        );
        if hunks.is_empty() {
            summary.push_str(
                " No unified-diff hunk text was supplied for this file, so the exact lines must be inspected in the full diff; the file is still explicitly covered by this stop.",
            );
        } else {
            summary.push_str(&format!(
                " Real diff evidence spans {} hunk(s): {}.",
                hunks.len(),
                hunk_locations
            ));
            if !sections.is_empty() {
                summary.push_str(&format!(" Hunk context includes {}.", sections));
            }
            if !key_evidence.is_empty() {
                summary.push_str(&format!(
                    " Added/removed logic evidence includes {}.",
                    key_evidence
                ));
            }
        }

        let excerpts = hunks
            .iter()
            .take(self.max_excerpts_per_file)
            .map(|hunk| self.excerpt_for_hunk(&file.path, hunk))
            .collect();
        let notes = hunks
            .iter()
            .flat_map(|hunk| hunk.key_lines.iter())
            .take(2)
            .map(|line| GuideNote {
                path: file.path.clone(),
                line: line.line,
                title: "Diff evidence".into(),
                body: format!(
                    "Added or changed line: `{}`",
                    truncate_chars(&line.text, 140)
                ),
            })
            .collect();
        let attention = if classification.risk == GuideRisk::Low {
            None
        } else {
            Some(GuideAttention {
                kind: "risk".into(),
                note: format!(
                    "{} risk in {} because {}.",
                    classification.risk.as_str(),
                    classification.area,
                    classification.reasons.join("; ")
                ),
            })
        };

        let title = match classification.risk {
            GuideRisk::High => format!(
                "High-risk {} changes in {}",
                classification.area,
                display_path(&file.path)
            ),
            GuideRisk::Medium => format!(
                "Trace {} changes in {}",
                classification.area,
                display_path(&file.path)
            ),
            GuideRisk::Low => format!(
                "Confirm {} updates in {}",
                classification.area,
                display_path(&file.path)
            ),
        };

        GuideStop {
            id: format!("stop-{index}"),
            title,
            summary,
            attention,
            excerpts,
            files: vec![GuideFile {
                path: file.path.clone(),
                note: format!(
                    "{} risk {}; status {}; +{}/-{}",
                    classification.risk.as_str(),
                    classification.area,
                    status,
                    additions,
                    deletions
                ),
            }],
            notes,
            questions: Vec::new(),
        }
    }

    fn excerpt_for_hunk(&self, path: &str, hunk: &DiffHunkSummary) -> GuideExcerpt {
        let deleted_only = hunk.new_lines == 0 && hunk.removed_lines > 0;
        let start = if deleted_only {
            hunk.old_start
        } else {
            hunk.new_start
        }
        .max(1);
        let available_lines = if deleted_only {
            hunk.old_lines.max(1)
        } else {
            hunk.new_lines.max(1)
        };
        let shown_lines = available_lines.min(self.max_excerpt_lines);
        let end = start.saturating_add(shown_lines.saturating_sub(1));
        let mut caption = format!(
            "{} addition(s), {} removal(s)",
            hunk.added_lines, hunk.removed_lines
        );
        if !hunk.section.trim().is_empty() {
            caption.push_str(&format!("; context {}", hunk.section.trim()));
        }
        GuideExcerpt {
            path: path.into(),
            side: if deleted_only { "old" } else { "new" }.into(),
            start,
            end,
            caption: truncate_chars(&caption, MAX_EVIDENCE_CHARS),
        }
    }

    fn redact_text(&self, text: &str) -> String {
        let scanner_redacted = self.secret_scanner.redact_text(text);
        self.redaction.redact_text(&scanner_redacted)
    }

    fn redact_value(&self, value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::String(text) => serde_json::Value::String(self.redact_text(&text)),
            serde_json::Value::Array(items) => serde_json::Value::Array(
                items
                    .into_iter()
                    .map(|item| self.redact_value(item))
                    .collect(),
            ),
            serde_json::Value::Object(map) => serde_json::Value::Object(
                map.into_iter()
                    .map(|(key, value)| (key, self.redact_value(value)))
                    .collect(),
            ),
            other => other,
        }
    }

    fn redact_guide(&self, guide: &ReviewGuide) -> ForgeResult<ReviewGuide> {
        let value = serde_json::to_value(guide)?;
        serde_json::from_value(self.redact_value(value)).map_err(ForgeError::from)
    }
}

pub fn parse_numstat(numstat: &str) -> Vec<PullRequestFile> {
    let mut files = Vec::new();
    for line in numstat.lines().filter(|line| !line.trim().is_empty()) {
        let columns: Vec<&str> = line.split('\t').collect();
        if columns.len() < 3 {
            continue;
        }
        let additions = columns[0].parse::<u32>().unwrap_or(0);
        let deletions = columns[1].parse::<u32>().unwrap_or(0);
        let path = columns[2..].join("\t");
        let path = if let Some((_, renamed)) = path.split_once(" => ") {
            renamed.trim_matches(['{', '}']).to_string()
        } else {
            path
        };
        files.push(PullRequestFile {
            path,
            additions,
            deletions,
            status: None,
        });
    }
    files
}

/// Parse enough unified-diff structure to produce truthful hunks, line ranges, statuses,
/// and evidence snippets. Binary or oversized files may have no hunks; callers keep those
/// files covered through metadata rather than pretending line evidence exists.
/// Shared evidence test for review-guide readiness: `ready` requires REAL parsed diff
/// entries — at least one file with at least one parsed hunk — not merely a non-empty
/// `unified_diff` string. Binary-only or malformed diffs degrade honestly.
pub fn has_parsed_diff_evidence(unified_diff: Option<&str>) -> bool {
    let Some(diff) = unified_diff else {
        return false;
    };
    if diff.trim().is_empty() {
        return false;
    }
    let parsed = parse_unified_diff(diff);
    !parsed.files.is_empty() && parsed.files.values().any(|f| !f.hunks.is_empty())
}

pub fn parse_unified_diff(diff: &str) -> ParsedUnifiedDiff {
    let mut files: Vec<ParsedFileDiff> = Vec::new();
    let mut current_index: Option<usize> = None;
    let mut current_hunk: Option<DiffHunkSummary> = None;
    let mut old_line = 0u32;
    let mut new_line = 0u32;

    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            finish_hunk(&mut files, current_index, &mut current_hunk);
            files.push(ParsedFileDiff {
                path: parse_diff_git_path(line),
                ..Default::default()
            });
            current_index = Some(files.len() - 1);
            continue;
        }
        let Some(index) = current_index else {
            continue;
        };

        if line.starts_with("new file mode") {
            files[index].status = Some("added".into());
            continue;
        }
        if line.starts_with("deleted file mode") {
            files[index].status = Some("deleted".into());
            continue;
        }
        if let Some(rest) = line.strip_prefix("rename to ") {
            files[index].path = strip_git_path_prefix(rest.trim());
            files[index].status = Some("renamed".into());
            continue;
        }
        if let Some(rest) = line.strip_prefix("--- ") {
            if files[index].path.is_empty() && rest.trim() != "/dev/null" {
                files[index].path = strip_git_path_prefix(rest.trim());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            if rest.trim() != "/dev/null" {
                files[index].path = strip_git_path_prefix(rest.trim());
            }
            continue;
        }
        if line.starts_with("@@") {
            finish_hunk(&mut files, current_index, &mut current_hunk);
            if let Some((old_start, old_lines, new_start, new_lines, section)) =
                parse_hunk_header(line)
            {
                old_line = old_start;
                new_line = new_start;
                current_hunk = Some(DiffHunkSummary {
                    old_start,
                    old_lines,
                    new_start,
                    new_lines,
                    section,
                    added_lines: 0,
                    removed_lines: 0,
                    key_lines: Vec::new(),
                });
            }
            continue;
        }

        let Some(hunk) = current_hunk.as_mut() else {
            continue;
        };
        if line.starts_with('\\') {
            continue;
        }
        if line.starts_with('+') && !line.starts_with("+++") {
            hunk.added_lines = hunk.added_lines.saturating_add(1);
            let content = &line[1..];
            if is_meaningful_diff_line(content) && hunk.key_lines.len() < MAX_KEY_LINES_PER_HUNK {
                hunk.key_lines.push(DiffKeyLine {
                    line: new_line.max(1),
                    text: truncate_chars(content.trim(), MAX_EVIDENCE_CHARS),
                });
            }
            new_line = new_line.saturating_add(1);
        } else if line.starts_with('-') && !line.starts_with("---") {
            hunk.removed_lines = hunk.removed_lines.saturating_add(1);
            old_line = old_line.saturating_add(1);
        } else if line.starts_with(' ') {
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
        }
    }
    finish_hunk(&mut files, current_index, &mut current_hunk);

    ParsedUnifiedDiff {
        files: files
            .into_iter()
            .filter(|file| !file.path.is_empty())
            .map(|file| (file.path.clone(), file))
            .collect(),
    }
}

fn finish_hunk(
    files: &mut [ParsedFileDiff],
    current_index: Option<usize>,
    current_hunk: &mut Option<DiffHunkSummary>,
) {
    let (Some(index), Some(hunk)) = (current_index, current_hunk.take()) else {
        return;
    };
    files[index].additions = files[index].additions.saturating_add(hunk.added_lines);
    files[index].deletions = files[index].deletions.saturating_add(hunk.removed_lines);
    files[index].hunks.push(hunk);
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32, String)> {
    let inner = line.strip_prefix("@@")?;
    let mut parts = inner.splitn(2, "@@");
    let ranges = parts.next()?.trim();
    let section = parts.next().unwrap_or("").trim().to_string();
    let mut tokens = ranges.split_whitespace();
    let (old_start, old_lines) = parse_hunk_range(tokens.next()?, '-')?;
    let (new_start, new_lines) = parse_hunk_range(tokens.next()?, '+')?;
    Some((old_start, old_lines, new_start, new_lines, section))
}

fn parse_hunk_range(token: &str, prefix: char) -> Option<(u32, u32)> {
    let token = token.strip_prefix(prefix)?;
    let mut parts = token.split(',');
    let start = parts.next()?.parse().ok()?;
    let lines = parts
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    Some((start, lines))
}

fn parse_diff_git_path(line: &str) -> String {
    line.strip_prefix("diff --git ")
        .and_then(|rest| rest.rsplit_once(" b/").map(|(_, path)| path))
        .map(strip_git_path_prefix)
        .unwrap_or_default()
}

fn strip_git_path_prefix(path: &str) -> String {
    let path = path.trim().trim_matches('"');
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
        .to_string()
}

fn reconcile_files(
    metadata: &[PullRequestFile],
    parsed: &ParsedUnifiedDiff,
) -> Vec<PullRequestFile> {
    let mut by_path: BTreeMap<String, PullRequestFile> = BTreeMap::new();
    for file in metadata {
        by_path.insert(normalize_path(&file.path), file.clone());
    }
    for (path, diff) in &parsed.files {
        by_path
            .entry(path.clone())
            .or_insert_with(|| PullRequestFile {
                path: path.clone(),
                additions: diff.additions,
                deletions: diff.deletions,
                status: diff.status.clone(),
            });
    }
    for (path, file) in &mut by_path {
        if let Some(diff) = parsed.files.get(path) {
            if file.additions == 0 && file.deletions == 0 {
                file.additions = diff.additions;
                file.deletions = diff.deletions;
            }
            if file.status.is_none() {
                file.status = diff.status.clone();
            }
        }
    }
    by_path.into_values().collect()
}

fn build_risk_heatmap(
    classifications: &[FileRiskClassification],
    files: &[PullRequestFile],
) -> Vec<RiskHeatmapEntry> {
    let mut entries: Vec<RiskHeatmapEntry> = Vec::new();
    for classification in classifications {
        let index = entries.iter().position(|entry| {
            entry.risk == classification.risk.as_str() && entry.area == classification.area
        });
        let index = if let Some(index) = index {
            index
        } else {
            entries.push(RiskHeatmapEntry {
                area: classification.area.clone(),
                risk: classification.risk.as_str().into(),
                why: String::new(),
                files: Vec::new(),
            });
            entries.len() - 1
        };
        entries[index].files.push(classification.path.clone());
        for reason in &classification.reasons {
            if !entries[index].why.contains(reason) {
                if !entries[index].why.is_empty() {
                    entries[index].why.push_str("; ");
                }
                entries[index].why.push_str(reason);
            }
        }
    }
    let measured: BTreeMap<&str, (u32, u32)> = files
        .iter()
        .map(|file| (file.path.as_str(), (file.additions, file.deletions)))
        .collect();
    for entry in &mut entries {
        let (additions, deletions): (u32, u32) = entry
            .files
            .iter()
            .filter_map(|path| measured.get(path.as_str()).copied())
            .fold((0, 0), |(a, d), (fa, fd)| (a + fa, d + fd));
        entry.why = truncate_chars(
            &format!("{}; measured diff +{}/-{}", entry.why, additions, deletions),
            500,
        );
    }
    entries.sort_by(|left, right| {
        risk_rank(&right.risk)
            .cmp(&risk_rank(&left.risk))
            .then_with(|| left.area.cmp(&right.area))
    });
    entries
}

fn risk_rank(risk: &str) -> u8 {
    match risk {
        "low" => 1,
        "medium" => 2,
        "high" => 3,
        _ => 0,
    }
}

fn mechanical_groups(
    mechanical_files: &BTreeSet<String>,
    classifications: &[FileRiskClassification],
) -> Vec<MechanicalGroup> {
    if mechanical_files.is_empty() {
        return Vec::new();
    }
    let supply_chain = classifications.iter().any(|classification| {
        classification.mechanical && classification.area == "dependency/supply chain"
    });
    vec![MechanicalGroup {
        title: if supply_chain {
            "Dependency lockfiles and generated supply-chain artifacts"
        } else {
            "Generated and mechanical artifacts"
        }
        .into(),
        pattern: "collapsed after semantic stops because these files are mechanically regenerated or lockfile-shaped; they still count exactly once toward coverage".into(),
        files: mechanical_files.iter().cloned().collect(),
    }]
}

fn ci_summary(checks: &[CheckRun]) -> CiSummary {
    let mut summary = CiSummary {
        required_passing: 0,
        required_pending: 0,
        required_failed: 0,
    };
    for check in checks.iter().filter(|check| check.required) {
        if check.is_success() {
            summary.required_passing = summary.required_passing.saturating_add(1);
        } else if check.is_failure() {
            summary.required_failed = summary.required_failed.saturating_add(1);
        } else {
            summary.required_pending = summary.required_pending.saturating_add(1);
        }
    }
    summary
}

fn architecture_flow(classifications: &[FileRiskClassification], ci: &CiSummary) -> Vec<String> {
    let mut flow = Vec::new();
    let high: Vec<String> = classifications
        .iter()
        .filter(|classification| classification.risk == GuideRisk::High)
        .map(|classification| format!("{} ({})", classification.area, classification.path))
        .collect();
    let medium: Vec<String> = classifications
        .iter()
        .filter(|classification| classification.risk == GuideRisk::Medium)
        .map(|classification| classification.path.clone())
        .take(4)
        .collect();
    let low_count = classifications
        .iter()
        .filter(|classification| classification.risk == GuideRisk::Low)
        .count();

    if !high.is_empty() {
        flow.push(format!(
            "Start at the highest-risk boundary evidence: {}",
            high.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if !medium.is_empty() {
        flow.push(format!(
            "Then trace core/API implementation behavior in {}",
            medium.join(", ")
        ));
    }
    if low_count > 0 {
        flow.push(format!(
            "Finish with {low_count} low-risk test, documentation, generated, or miscellaneous file(s)"
        ));
    }
    flow.push(format!(
        "Verification evidence is evaluated last: {} required check(s) passing, {} pending, {} failed",
        ci.required_passing, ci.required_pending, ci.required_failed
    ));
    flow
}

fn decision_one_liner(
    title: &str,
    file_count: usize,
    additions: u32,
    deletions: u32,
    risk: GuideRisk,
    highest_area: &str,
) -> String {
    let title = if title.trim().is_empty() {
        "Pull request"
    } else {
        title.trim()
    };
    let plural = if file_count == 1 { "" } else { "s" };
    if file_count == 0 {
        format!("{title}: no changed files reported; verify empty diff before merge")
    } else {
        format!(
            "{title}: {file_count} file{plural} changed (+{additions}/-{deletions}); highest risk is {} in {}",
            risk.as_str(),
            highest_area
        )
    }
}

fn merge_recommendation(risk: GuideRisk, ci: &CiSummary) -> &'static str {
    if ci.required_failed > 0 || ci.required_pending > 0 {
        "do_not_merge_until_required_checks_pass"
    } else {
        match risk {
            GuideRisk::High => "human_spot_check_required_before_merge",
            GuideRisk::Medium => "focused_review_before_merge",
            GuideRisk::Low => "standard_review_before_merge",
        }
    }
}

fn estimated_review_seconds(
    classifications: &[FileRiskClassification],
    parsed: &ParsedUnifiedDiff,
) -> u32 {
    let file_cost: u32 = classifications
        .iter()
        .map(|classification| match classification.risk {
            GuideRisk::High => 14,
            GuideRisk::Medium => 8,
            GuideRisk::Low => 3,
        })
        .sum();
    let hunk_cost = parsed
        .files
        .values()
        .map(|file| (file.hunks.len() as u32).min(3))
        .sum::<u32>()
        .saturating_mul(2);
    (18u32 + file_cost + hunk_cost).clamp(25, 60)
}

fn coverage_notes(
    supplied: Option<&str>,
    validation: &CoverageValidation,
    changed_count: usize,
    mechanical_count: usize,
) -> String {
    let validation_note = if validation.complete {
        format!(
            "Coverage validated: every one of {changed_count} changed file(s) is assigned exactly once; {mechanical_count} mechanical/generated file(s) are collapsed at the end."
        )
    } else {
        format!(
            "Coverage incomplete: missing [{}], duplicate [{}], unexpected [{}].",
            validation.missing_files.join(", "),
            validation.duplicate_files.join(", "),
            validation.unexpected_files.join(", ")
        )
    };
    match supplied.filter(|note| !note.trim().is_empty()) {
        Some(note) => format!("{validation_note} Supplied verification note: {note}"),
        None if validation.complete => validation_note,
        None => format!(
            "{validation_note} No local verification command evidence was supplied to the guide generator."
        ),
    }
}

fn walkthrough_category_rank(path: &str) -> u8 {
    let lower = path.to_ascii_lowercase();
    if is_test_path(&lower) {
        8
    } else if is_docs_or_formatting_path(&lower) {
        9
    } else {
        1
    }
}

fn architectural_entry_rank(path: &str) -> u8 {
    let lower = path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    if matches!(
        file_name,
        "lib.rs" | "main.rs" | "mod.rs" | "index.ts" | "index.tsx" | "index.js"
    ) {
        0
    } else if contains_any(
        &lower,
        &[
            "server",
            "engine",
            "provider",
            "adapter",
            "api",
            "webhook",
            "auth",
            "migration",
        ],
    ) {
        1
    } else {
        2
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_string()
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn is_migration_or_schema_path(lower: &str) -> bool {
    lower.contains("migration")
        || lower.contains("/migrations/")
        || lower.ends_with(".sql")
        || lower.contains("schema")
}

fn is_dependency_supply_chain_path(lower: &str) -> bool {
    let file_name = lower.rsplit('/').next().unwrap_or(lower);
    matches!(
        file_name,
        "cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "gemfile.lock"
            | "poetry.lock"
            | "composer.lock"
            | "cargo.toml"
            | "package.json"
    ) || lower.contains("/dependencies/")
}

fn is_mechanical_path(lower: &str) -> bool {
    let file_name = lower.rsplit('/').next().unwrap_or(lower);
    is_dependency_supply_chain_path(lower)
        || file_name.ends_with(".snap")
        || file_name.ends_with(".min.js")
        || file_name.ends_with(".min.css")
        || file_name.ends_with(".pb.go")
        || file_name.ends_with(".generated.ts")
        || file_name.ends_with(".generated.tsx")
        || file_name.ends_with(".gen.rs")
        || lower.contains("/generated/")
        || lower.contains("/bindings/")
}

fn is_test_path(lower: &str) -> bool {
    let file_name = lower.rsplit('/').next().unwrap_or(lower);
    lower.contains("/tests/")
        || lower.contains("/test/")
        || lower.contains("/fixtures/")
        || file_name.starts_with("test_")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_test.go")
        || file_name.ends_with(".test.ts")
        || file_name.ends_with(".test.tsx")
        || file_name.ends_with(".spec.ts")
        || file_name.ends_with(".spec.tsx")
}

fn is_docs_or_formatting_path(lower: &str) -> bool {
    lower.starts_with("docs/")
        || lower.ends_with(".md")
        || lower.ends_with(".mdx")
        || lower.ends_with(".rst")
        || lower.ends_with(".txt")
        || lower.ends_with(".css")
        || lower.ends_with(".scss")
}

fn is_source_or_api_path(lower: &str) -> bool {
    let source_extension = [
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".py", ".go", ".java", ".kt", ".swift", ".sql", ".sh",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension));
    source_extension
        || contains_any(
            lower,
            &[
                "/api/",
                "/server/",
                "/service/",
                "/engine/",
                "/provider/",
                "/adapter/",
            ],
        )
}

fn is_config_or_infra_path(lower: &str) -> bool {
    lower.ends_with(".toml")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".json")
        || lower.contains("/.github/")
        || lower.contains("/infra/")
        || lower.contains("/deploy/")
}

fn is_meaningful_diff_line(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.len() < 4
        || trimmed == "{"
        || trimmed == "}"
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("use ")
        || trimmed.starts_with("import ")
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    [
        "fn ",
        "function ",
        "struct ",
        "enum ",
        "impl ",
        "trait ",
        "pub ",
        "create ",
        "alter ",
        "drop ",
        "insert ",
        "update ",
        "delete ",
        "select ",
        "if ",
        "match ",
        "for ",
        "while ",
        "return",
        "await",
        "export ",
        "const ",
        "let ",
        "class ",
        "interface ",
        "type ",
        "async ",
    ]
    .iter()
    .any(|needle| lower.contains(needle) || lower.starts_with(needle.trim_end()))
}

fn hunk_range_label(hunk: &DiffHunkSummary) -> String {
    if hunk.new_lines == 0 && hunk.removed_lines > 0 {
        format!(
            "old lines {}-{}",
            hunk.old_start,
            hunk.old_start
                .saturating_add(hunk.old_lines.saturating_sub(1))
        )
    } else {
        format!(
            "new lines {}-{}",
            hunk.new_start,
            hunk.new_start
                .saturating_add(hunk.new_lines.saturating_sub(1))
        )
    }
}

fn display_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() <= 2 {
        path.to_string()
    } else {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn validate_git_ref(value: &str, name: &str) -> ForgeResult<()> {
    let valid = !value.trim().is_empty()
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace());
    if valid {
        Ok(())
    } else {
        Err(ForgeError::InvalidInput(format!(
            "{name} must be a non-empty git revision without whitespace, control characters, or a leading dash"
        )))
    }
}

async fn run_git(
    repo_path: &Path,
    args: &[&str],
    redaction: &RedactionRegistry,
) -> ForgeResult<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(args)
        .output()
        .await
        .map_err(|err| ForgeError::Transport(format!("failed to start git: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let redacted = redaction.redact_text(&stderr);
        return Err(ForgeError::Transport(format!(
            "git {} failed with status {}: {}",
            args.first().copied().unwrap_or("command"),
            output.status,
            redacted.chars().take(500).collect::<String>()
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|_| ForgeError::MalformedData("git diff output was not valid utf-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, additions: u32, deletions: u32) -> PullRequestFile {
        PullRequestFile {
            path: path.into(),
            additions,
            deletions,
            status: Some("modified".into()),
        }
    }

    #[test]
    fn parses_real_hunk_ranges_and_key_lines() {
        let diff = "diff --git a/src/auth.rs b/src/auth.rs\n\
                    index 111..222 100644\n\
                    --- a/src/auth.rs\n\
                    +++ b/src/auth.rs\n\
                    @@ -10,2 +10,6 @@ fn existing()\n\
                     context\n\
                    +pub fn validate_session(token: &str) -> bool {\n\
                    +    token.len() > 8\n\
                    +}\n\
                    -old();\n";
        let parsed = parse_unified_diff(diff);
        let file = parsed.files.get("src/auth.rs").unwrap();
        assert_eq!(file.additions, 3);
        assert_eq!(file.deletions, 1);
        assert_eq!(file.hunks[0].new_start, 10);
        assert!(file.hunks[0]
            .key_lines
            .iter()
            .any(|line| line.text.contains("validate_session")));
    }

    #[test]
    fn risk_classifier_prioritizes_auth_migration_and_tests() {
        let engine = ReviewGuideEngine::default();
        let auth = engine.classify_file(&file("crates/opensui-forge/src/auth.rs", 10, 2), None);
        assert_eq!(auth.risk, GuideRisk::High);
        let migration = engine.classify_file(
            &file("crates/opensui-db/migrations/0009_auth.sql", 20, 0),
            None,
        );
        assert_eq!(migration.risk, GuideRisk::High);
        let core = engine.classify_file(&file("crates/opensui-forge/src/logic.rs", 20, 2), None);
        assert_eq!(core.risk, GuideRisk::Medium);
        let test = engine.classify_file(
            &file("crates/opensui-forge/tests/logic_test.rs", 20, 2),
            None,
        );
        assert_eq!(test.risk, GuideRisk::Low);
    }

    #[test]
    fn generated_guide_has_nonempty_heatmap_and_exact_coverage() {
        let diff =
            "diff --git a/crates/opensui-forge/src/auth.rs b/crates/opensui-forge/src/auth.rs\n\
                    --- a/crates/opensui-forge/src/auth.rs\n\
                    +++ b/crates/opensui-forge/src/auth.rs\n\
                    @@ -1,1 +1,4 @@\n\
                     pub fn existing() {}\n\
                    +pub fn validate_session() -> bool {\n\
                    +    true\n\
                    +}\n";
        let input = ReviewGuideInput {
            head_sha: "head-1".into(),
            title: "Add session validation".into(),
            files: vec![file("crates/opensui-forge/src/auth.rs", 3, 0)],
            unified_diff: Some(diff.into()),
            checks: Vec::new(),
            verification_commands: Vec::new(),
            visual_evidence: Vec::new(),
            coverage_notes: None,
            guide_version: 1,
            generated_at: None,
        };
        let generated = ReviewGuideEngine::default().generate(input).unwrap();
        assert_eq!(generated.risk_level, GuideRisk::High);
        assert!(generated.coverage_complete);
        assert!(!generated.guide.risk_heatmap.is_empty());
        assert_eq!(generated.guide.risk_heatmap[0].risk, "high");
        assert!(generated.guide.stops[0]
            .summary
            .contains("validate_session"));
        assert_eq!(generated.guide.coverage.covered_files, 1);
    }

    #[test]
    fn redacts_registered_secret_from_all_guide_text() {
        let redaction = RedactionRegistry::new();
        redaction.register_secret("custom-secret-abc123456");
        let diff = "diff --git a/src/auth.rs b/src/auth.rs\n\
                    --- a/src/auth.rs\n\
                    +++ b/src/auth.rs\n\
                    @@ -0,0 +1,2 @@\n\
                    +pub fn validate_session() -> bool {\n\
                    +    custom-secret-abc123456.len() > 0\n";
        let engine = ReviewGuideEngine::with_redaction(redaction);
        let generated = engine
            .generate(ReviewGuideInput {
                head_sha: "head".into(),
                title: "auth custom-secret-abc123456".into(),
                files: vec![file("src/auth.rs", 2, 0)],
                unified_diff: Some(diff.into()),
                checks: Vec::new(),
                verification_commands: Vec::new(),
                visual_evidence: Vec::new(),
                coverage_notes: Some("test log custom-secret-abc123456".into()),
                guide_version: 1,
                generated_at: None,
            })
            .unwrap();
        let serialized = serde_json::to_string(&generated.guide).unwrap();
        assert!(!serialized.contains("custom-secret-abc123456"));
        assert!(serialized.contains("[REDACTED_SECRET]"));
    }
}
