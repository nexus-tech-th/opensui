use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};

use crate::error::{ForgeError, ForgeResult};
use crate::review::{assert_expected_head, classify_review_thread, ReviewThreadClassification};
use crate::types::{
    blake3_hex, BranchProtection, MergePolicy, Mergeability, PullRequestDetail, PullRequestState,
    ReviewDecision, ReviewThread,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeReadiness {
    ReadyForHumanApproval,
    ReadyForAutoMerge,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeEvaluation {
    pub readiness: MergeReadiness,
    pub blockers: Vec<String>,
    pub required_actions: Vec<String>,
}

impl MergeEvaluation {
    pub fn ready(&self) -> bool {
        !matches!(self.readiness, MergeReadiness::Blocked)
    }
}

#[derive(Debug, Clone)]
pub struct MergeGovernorInput<'a> {
    pub detail: &'a PullRequestDetail,
    pub review_threads: &'a [ReviewThread],
    pub protection: &'a BranchProtection,
    pub policy: MergePolicy,
    pub expected_head_sha: &'a str,
    pub human_comments_since_watermark: u32,
    pub review_guide_current: bool,
    pub auto_fix_budget_instability: bool,
    pub local_mergeability_check_passed: bool,
    pub viewer_can_merge: bool,
    pub full_auto_allowlisted: bool,
}

/// Evaluate merge readiness from canonical provider state. Any head drift is a hard
/// expected-head error rather than a downgraded warning because writes must fail closed.
pub fn evaluate_merge_readiness(input: &MergeGovernorInput<'_>) -> ForgeResult<MergeEvaluation> {
    assert_expected_head(&input.detail.head_sha, input.expected_head_sha)?;

    let mut blockers = Vec::new();
    let detail = input.detail;

    if detail.state != PullRequestState::Open {
        blockers.push("pull request is not open".into());
    }
    if detail.is_draft {
        blockers.push("pull request is still draft".into());
    }
    if matches!(input.policy, MergePolicy::DraftPr) {
        blockers.push("merge policy is draft_pr; autonomous merge is forbidden".into());
    }
    if !input.viewer_can_merge {
        blockers.push("viewer identity does not have merge permission".into());
    }

    let required_names: Vec<String> = if input.protection.required_checks.is_empty() {
        detail
            .checks
            .iter()
            .filter(|check| check.required)
            .map(|check| check.name.clone())
            .collect()
    } else {
        input.protection.required_checks.clone()
    };
    if required_names.is_empty() {
        blockers.push("no required checks are known for this protected branch".into());
    }
    for name in &required_names {
        let Some(check) = detail.checks.iter().find(|check| &check.name == name) else {
            blockers.push(format!("required check `{name}` is missing"));
            continue;
        };
        if !check.is_success() {
            blockers.push(format!("required check `{name}` is not passing"));
        }
    }

    let unresolved_blocking = unresolved_blocking_threads(input.review_threads);
    if !unresolved_blocking.is_empty() {
        blockers.push(format!(
            "{} unresolved blocking review thread(s): {}",
            unresolved_blocking.len(),
            unresolved_blocking.join(", ")
        ));
    }
    if input.protection.requires_conversation_resolution
        && input
            .review_threads
            .iter()
            .any(|thread| !thread.is_resolved && !thread.is_outdated)
    {
        blockers.push("branch protection requires all conversations to be resolved".into());
    }

    let approval_satisfied = match input.protection.required_approvals {
        0 => true,
        _ => matches!(detail.review_decision, ReviewDecision::Approved),
    };
    if !approval_satisfied {
        blockers.push("required review approval is missing".into());
    }

    match detail.mergeability {
        Mergeability::Mergeable => {}
        Mergeability::Unknown if input.local_mergeability_check_passed => {}
        Mergeability::Unknown => {
            blockers.push("mergeability is unknown and no local check passed".into())
        }
        Mergeability::Conflicting => blockers.push("pull request has merge conflicts".into()),
    }

    if !input.review_guide_current {
        blockers.push("current-head review guide is missing or stale".into());
    }

    if blockers.is_empty() {
        if auto_merge_allowed(input, approval_satisfied) {
            return Ok(MergeEvaluation {
                readiness: MergeReadiness::ReadyForAutoMerge,
                blockers,
                required_actions: Vec::new(),
            });
        }
        return Ok(MergeEvaluation {
            readiness: MergeReadiness::ReadyForHumanApproval,
            blockers,
            required_actions: vec!["human approval or explicit merge decision required".into()],
        });
    }

    Ok(MergeEvaluation {
        readiness: MergeReadiness::Blocked,
        required_actions: blockers.clone(),
        blockers,
    })
}

fn auto_merge_allowed(input: &MergeGovernorInput<'_>, approval_satisfied: bool) -> bool {
    if !input.policy.permits_auto_merge() || !input.protection.auto_merge_allowed {
        return false;
    }
    if input.human_comments_since_watermark > 0 || input.auto_fix_budget_instability {
        return false;
    }
    match input.policy {
        MergePolicy::AutoMergeAfterApproval => approval_satisfied,
        MergePolicy::FullAutoMergeOnGreen => input.full_auto_allowlisted,
        MergePolicy::DraftPr | MergePolicy::OpenPr => false,
    }
}

pub fn unresolved_blocking_threads(threads: &[ReviewThread]) -> Vec<String> {
    threads
        .iter()
        .filter(|thread| !thread.is_resolved && !thread.is_outdated)
        .filter(|thread| {
            matches!(
                classify_review_thread(thread),
                ReviewThreadClassification::BugOrChangeRequest
                    | ReviewThreadClassification::BotFinding
                    | ReviewThreadClassification::Question
            )
        })
        .map(|thread| thread.external_id.clone())
        .collect()
}

pub fn assert_can_write_at_head(
    current_head_sha: &str,
    expected_head_sha: &str,
) -> ForgeResult<()> {
    assert_expected_head(current_head_sha, expected_head_sha)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretScanFinding {
    pub rule_id: String,
    pub path: String,
    pub line: u32,
    /// Hash fingerprint only; never the secret value.
    pub fingerprint: String,
    pub redacted_excerpt: String,
}

#[derive(Debug, Clone, Copy)]
pub struct SecretScanner {
    pub generic_entropy_enabled: bool,
}

impl Default for SecretScanner {
    fn default() -> Self {
        Self {
            generic_entropy_enabled: true,
        }
    }
}

impl SecretScanner {
    /// Scan a unified diff before push/PR creation. Returned findings intentionally contain
    /// only locations, rule ids, redacted excerpts, and hash fingerprints.
    pub fn scan_diff(
        &self,
        diff: &str,
        redaction: Option<&RedactionRegistry>,
    ) -> Vec<SecretScanFinding> {
        self.scan_diff_internal(diff, redaction)
            .into_iter()
            .map(|(finding, _secret)| finding)
            .collect()
    }

    pub fn fail_closed_on_findings(
        &self,
        diff: &str,
        redaction: Option<&RedactionRegistry>,
    ) -> ForgeResult<()> {
        let findings = self.scan_diff(diff, redaction);
        if findings.is_empty() {
            Ok(())
        } else {
            Err(ForgeError::SecretScanFailed(format!(
                "{} potential secret(s) detected at {}",
                findings.len(),
                findings
                    .iter()
                    .map(|finding| format!("{}:{}", finding.path, finding.line))
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        }
    }

    /// Redact deterministic token-shaped secrets from arbitrary untrusted text before storage.
    /// This complements vault reference redaction; it never exposes secret values in output.
    pub fn redact_text(&self, text: &str) -> String {
        let mut output = text.to_string();
        for line in text.lines() {
            for (_rule, secret) in detect_secrets_in_line(line, self.generic_entropy_enabled) {
                output = output.replace(&secret, "[REDACTED_SECRET]");
            }
        }
        output
    }

    /// Redact secrets from a diff without exposing values to logs or downstream model context.
    pub fn redact_diff(&self, diff: &str) -> String {
        let mut output = diff.to_string();
        for (_finding, secret) in self.scan_diff_internal(diff, None) {
            output = output.replace(&secret, "[REDACTED_SECRET]");
        }
        output
    }

    fn scan_diff_internal(
        &self,
        diff: &str,
        redaction: Option<&RedactionRegistry>,
    ) -> Vec<(SecretScanFinding, String)> {
        let mut out = Vec::new();
        let mut path = "unknown".to_string();
        let mut new_line = 0u32;

        for raw_line in diff.lines() {
            if let Some(rest) = raw_line.strip_prefix("+++ b/") {
                path = rest.trim().to_string();
                continue;
            }
            if raw_line.starts_with("+++ ") {
                path = raw_line
                    .trim_start_matches("+++ ")
                    .trim_start_matches("b/")
                    .to_string();
                continue;
            }
            if raw_line.starts_with("@@") {
                new_line = parse_hunk_new_start(raw_line).unwrap_or(0);
                continue;
            }
            if raw_line.starts_with(' ') || raw_line.starts_with('-') {
                if !raw_line.starts_with('-') {
                    new_line = new_line.saturating_add(1);
                }
                continue;
            }
            if !raw_line.starts_with('+') || raw_line.starts_with("+++") {
                continue;
            }

            let content = &raw_line[1..];
            for (rule_id, secret) in detect_secrets_in_line(content, self.generic_entropy_enabled) {
                let fingerprint = blake3_hex(secret.as_bytes())[..16].to_string();
                let mut excerpt = content.replace(&secret, "[REDACTED_SECRET]");
                if let Some(registry) = redaction {
                    excerpt = registry.redact_text(&excerpt);
                }
                out.push((
                    SecretScanFinding {
                        rule_id,
                        path: path.clone(),
                        line: new_line.max(1),
                        fingerprint,
                        redacted_excerpt: excerpt.chars().take(160).collect(),
                    },
                    secret,
                ));
            }
            new_line = new_line.saturating_add(1);
        }
        out
    }
}

fn parse_hunk_new_start(header: &str) -> Option<u32> {
    let plus = header.split('+').nth(1)?;
    let start = plus.split([',', ' ']).next()?;
    start.parse().ok()
}

fn detect_secrets_in_line(line: &str, generic_entropy_enabled: bool) -> Vec<(String, String)> {
    let mut findings = Vec::new();
    for token in tokenize_candidates(line) {
        let rule = if token.contains("PRIVATE KEY-----") {
            Some("private-key-block")
        } else if is_github_token(&token) {
            Some("github-token")
        } else if is_slack_token(&token) {
            Some("slack-token")
        } else if is_aws_access_key(&token) {
            Some("aws-access-key")
        } else if generic_entropy_enabled && looks_like_secret_assignment(line, &token) {
            Some("generic-high-entropy-assignment")
        } else {
            None
        };
        if let Some(rule_id) = rule {
            findings.push((rule_id.to_string(), token));
        }
    }

    if line.contains("-----BEGIN") && line.contains("PRIVATE KEY-----") {
        findings.push(("private-key-block".to_string(), line.trim().to_string()));
    }
    dedup_findings(findings)
}

fn dedup_findings(findings: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for finding in findings {
        if !out
            .iter()
            .any(|existing| existing.0 == finding.0 && existing.1 == finding.1)
        {
            out.push(finding);
        }
    }
    out
}

fn tokenize_candidates(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in line.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '/' | '+') {
            current.push(ch);
        } else {
            push_candidate(&mut tokens, &current);
            current.clear();
        }
    }
    push_candidate(&mut tokens, &current);
    tokens
}

fn push_candidate(tokens: &mut Vec<String>, current: &str) {
    let trimmed = current.trim_matches(['"', '\'', '`', ',', ';']);
    if trimmed.len() >= 8 {
        tokens.push(trimmed.to_string());
    }
}

fn is_github_token(token: &str) -> bool {
    (token.starts_with("ghp_") && token.len() >= 30)
        || (token.starts_with("gho_") && token.len() >= 30)
        || (token.starts_with("ghu_") && token.len() >= 30)
        || (token.starts_with("ghs_") && token.len() >= 30)
        || (token.starts_with("ghr_") && token.len() >= 30)
        || (token.starts_with("github_pat_") && token.len() >= 40)
}

fn is_slack_token(token: &str) -> bool {
    ["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"]
        .iter()
        .any(|prefix| token.starts_with(prefix))
        && token.len() >= 20
}

fn is_aws_access_key(token: &str) -> bool {
    (token.starts_with("AKIA") || token.starts_with("ASIA"))
        && token.len() == 20
        && token
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
}

fn looks_like_secret_assignment(line: &str, token: &str) -> bool {
    if token.len() < 20 || token.len() > 256 || is_placeholder(token) {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    let assignment_key = [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "private_key",
        "client_secret",
    ]
    .iter()
    .any(|key| lower.contains(key));
    let assignment_shape = lower.contains('=') || lower.contains(':');
    assignment_key && assignment_shape && shannon_entropy(token) >= 4.0
}

fn is_placeholder(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.contains("example")
        || lower.contains("placeholder")
        || lower.contains("changeme")
        || lower.chars().all(|ch| ch == 'x')
        || lower.contains("redacted")
}

fn shannon_entropy(token: &str) -> f64 {
    let mut counts = [0usize; 256];
    for byte in token.as_bytes() {
        counts[*byte as usize] += 1;
    }
    let len = token.len() as f64;
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let p = *count as f64 / len;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        ActorIdentity, CheckConclusion, CheckRun, CheckStatus, PullRequestState, ReviewComment,
    };
    use chrono::Utc;

    fn passing_detail() -> PullRequestDetail {
        PullRequestDetail {
            provider: "github".into(),
            host: "github.com".into(),
            repository: "org/repo".into(),
            number: 42,
            url: "https://github.com/org/repo/pull/42".into(),
            title: "PR".into(),
            body: String::new(),
            author: None,
            head_branch: "feature".into(),
            base_branch: "main".into(),
            head_sha: "head-sha".into(),
            state: PullRequestState::Open,
            is_draft: false,
            mergeability: Mergeability::Mergeable,
            rebase_required: Some(false),
            review_decision: ReviewDecision::Approved,
            checks: vec![CheckRun {
                external_id: "1".into(),
                name: "test".into(),
                workflow_name: None,
                status: CheckStatus::Completed,
                conclusion: Some(CheckConclusion::Success),
                required: true,
                url: None,
                details_url: None,
                started_at: None,
                completed_at: None,
                annotations: Vec::new(),
            }],
            labels: Vec::new(),
            reviewers: Vec::new(),
            additions: 1,
            deletions: 1,
            changed_files: 1,
            files: Vec::new(),
            updated_at: Utc::now(),
            merged_at: None,
            closed_at: None,
            merge_commit_sha: None,
            merge_queue_removal_id: None,
            raw: serde_json::Value::Null,
        }
    }

    fn input<'a>(
        detail: &'a PullRequestDetail,
        threads: &'a [ReviewThread],
        protection: &'a BranchProtection,
    ) -> MergeGovernorInput<'a> {
        MergeGovernorInput {
            detail,
            review_threads: threads,
            protection,
            policy: MergePolicy::AutoMergeAfterApproval,
            expected_head_sha: "head-sha",
            human_comments_since_watermark: 0,
            review_guide_current: true,
            auto_fix_budget_instability: false,
            local_mergeability_check_passed: false,
            viewer_can_merge: true,
            full_auto_allowlisted: false,
        }
    }

    fn blocking_thread() -> ReviewThread {
        ReviewThread {
            external_id: "thread-1".into(),
            path: Some("src/lib.rs".into()),
            line: Some(1),
            side: None,
            is_resolved: false,
            is_outdated: false,
            comments: vec![ReviewComment {
                external_id: "c1".into(),
                author: ActorIdentity::new("reviewer"),
                body: "please fix this bug".into(),
                created_at: Utc::now(),
                updated_at: None,
                in_reply_to_id: None,
            }],
        }
    }

    #[test]
    fn green_checks_unresolved_thread_is_blocked() {
        let detail = passing_detail();
        let protection = BranchProtection {
            required_checks: vec!["test".into()],
            ..Default::default()
        };
        let threads = vec![blocking_thread()];
        let eval = evaluate_merge_readiness(&input(&detail, &threads, &protection)).unwrap();
        assert_eq!(eval.readiness, MergeReadiness::Blocked);
        assert!(eval
            .blockers
            .iter()
            .any(|line| line.contains("unresolved blocking")));
    }

    #[test]
    fn green_checks_resolved_threads_auto_merge_ready() {
        let detail = passing_detail();
        let protection = BranchProtection {
            required_checks: vec!["test".into()],
            required_approvals: 1,
            ..Default::default()
        };
        let eval = evaluate_merge_readiness(&input(&detail, &[], &protection)).unwrap();
        assert_eq!(eval.readiness, MergeReadiness::ReadyForAutoMerge);
    }

    #[test]
    fn open_pr_policy_never_auto_merges() {
        let detail = passing_detail();
        let protection = BranchProtection {
            required_checks: vec!["test".into()],
            ..Default::default()
        };
        let mut input = input(&detail, &[], &protection);
        input.policy = MergePolicy::OpenPr;
        let eval = evaluate_merge_readiness(&input).unwrap();
        assert_eq!(eval.readiness, MergeReadiness::ReadyForHumanApproval);
    }

    #[test]
    fn expected_head_mismatch_refuses_merge_evaluation() {
        let detail = passing_detail();
        let protection = BranchProtection {
            required_checks: vec!["test".into()],
            ..Default::default()
        };
        let mut input = input(&detail, &[], &protection);
        input.expected_head_sha = "old-head";
        assert!(matches!(
            evaluate_merge_readiness(&input),
            Err(ForgeError::HeadMismatch { .. })
        ));
    }

    #[test]
    fn scanner_detects_and_redacts_common_secret_shapes() {
        let diff = "diff --git a/.env b/.env\n\
                    --- a/.env\n\
                    +++ b/.env\n\
                    @@ -0,0 +1,4 @@\n\
                    +GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz123456\n\
                    +SLACK=xoxb-123456789012-abcdefghijkl\n\
                    +AWS=AKIAABCDEFGHIJKLMNOP\n\
                    +api_key = \"aB9xY7zQ1234567890mnopQRST\"\n";
        let scanner = SecretScanner::default();
        let findings = scanner.scan_diff(diff, None);
        assert!(findings
            .iter()
            .any(|finding| finding.rule_id == "github-token"));
        assert!(findings
            .iter()
            .any(|finding| finding.rule_id == "slack-token"));
        assert!(findings
            .iter()
            .any(|finding| finding.rule_id == "aws-access-key"));
        assert!(findings
            .iter()
            .any(|finding| finding.rule_id == "generic-high-entropy-assignment"));
        assert!(scanner.fail_closed_on_findings(diff, None).is_err());

        let redacted = scanner.redact_diff(diff);
        assert!(!redacted.contains("ghp_abcdefghijklmnopqrstuvwxyz123456"));
        assert!(redacted.contains("[REDACTED_SECRET]"));
    }
}
