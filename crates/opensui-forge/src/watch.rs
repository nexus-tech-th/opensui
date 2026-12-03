use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::types::{
    CheckRun, Mergeability, PullRequestDetail, PullRequestRemark, PullRequestState,
};

pub const COMMENT_ONLY_WAKE_CAP: u32 = 10;
pub const MISSING_CHECKS_TIMEOUT_MINUTES: i64 = 10;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchUntil {
    #[default]
    Checks,
    Merged,
    Manual,
}

impl WatchUntil {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Checks => "checks",
            Self::Merged => "merged",
            Self::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchLifecycle {
    Watching,
    Stopped,
    Merged,
    Closed,
    Failed,
}

impl WatchLifecycle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::Stopped => "stopped",
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::Failed => "failed",
        }
    }
}

/// Durable baseline state for a root-thread-owned PR watch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrWatchState {
    pub until: WatchUntil,
    pub lifecycle: WatchLifecycle,
    pub baseline_head_sha: Option<String>,
    pub head_sha: Option<String>,
    #[serde(default)]
    pub failed_checks: BTreeSet<String>,
    #[serde(default)]
    pub passed_checks: BTreeSet<String>,
    #[serde(default)]
    pub owed_checks: BTreeSet<String>,
    #[serde(default)]
    pub awaiting_approval_checks: BTreeSet<String>,
    pub remarks_through: Option<DateTime<Utc>>,
    #[serde(default)]
    pub remark_ids: BTreeSet<String>,
    #[serde(default)]
    pub conflicting: bool,
    pub rebase_required: Option<bool>,
    pub merge_queue_removal_id: Option<String>,
    pub checks_awaited_since: Option<DateTime<Utc>>,
    pub checks_pending: Option<u32>,
    #[serde(default)]
    pub comment_only_wakes: u32,
    #[serde(default)]
    pub consecutive_read_failures: u32,
    pub last_read_at: Option<DateTime<Utc>>,
    pub next_poll_after: Option<DateTime<Utc>>,
}

impl Default for PrWatchState {
    fn default() -> Self {
        Self {
            until: WatchUntil::Checks,
            lifecycle: WatchLifecycle::Watching,
            baseline_head_sha: None,
            head_sha: None,
            failed_checks: BTreeSet::new(),
            passed_checks: BTreeSet::new(),
            owed_checks: BTreeSet::new(),
            awaiting_approval_checks: BTreeSet::new(),
            remarks_through: None,
            remark_ids: BTreeSet::new(),
            conflicting: false,
            rebase_required: None,
            merge_queue_removal_id: None,
            checks_awaited_since: None,
            checks_pending: None,
            comment_only_wakes: 0,
            consecutive_read_failures: 0,
            last_read_at: None,
            next_poll_after: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WatchChangeKind {
    HeadMoved,
    ChecksFailed,
    ChecksPassed,
    ChecksAwaitingApproval,
    ChecksMissing,
    Remarks,
    Conflicting,
    NeedsRebase,
    MergeQueueRemoved,
    TerminalState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchChange {
    pub kind: WatchChangeKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WakeReason {
    ChecksFailed,
    ChecksPassed,
    ChecksAwaitingApproval,
    ChecksMissing,
    Remarks,
    Conflicting,
    NeedsRebase,
    MergeQueueRemoved,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeIntent {
    pub reason: WakeReason,
    pub summary: String,
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchEnd {
    pub state: WatchLifecycle,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrWatchEvaluation {
    pub next_state: PrWatchState,
    pub changes: Vec<WatchChange>,
    pub wake_intent: Option<WakeIntent>,
    pub watch_end: Option<WatchEnd>,
}

/// Evaluate a canonical PR read against durable watch baseline. This pure function is the
/// only place wake/no-wake decisions are made; webhook payloads are never trusted directly.
pub fn evaluate_watch_transition(
    previous: &PrWatchState,
    detail: &PullRequestDetail,
    remarks: Option<&[PullRequestRemark]>,
    now: DateTime<Utc>,
) -> PrWatchEvaluation {
    let mut next = previous.clone();
    next.lifecycle = WatchLifecycle::Watching;
    next.last_read_at = Some(now);
    next.consecutive_read_failures = 0;

    let mut changes = Vec::new();
    let head_moved = previous
        .head_sha
        .as_deref()
        .is_some_and(|old| old != detail.head_sha);
    if head_moved {
        changes.push(WatchChange {
            kind: WatchChangeKind::HeadMoved,
            detail: format!("head moved to {}", short_sha(&detail.head_sha)),
        });
        next.failed_checks.clear();
        next.passed_checks.clear();
        next.owed_checks.clear();
        next.awaiting_approval_checks.clear();
        next.checks_awaited_since = Some(now);
    }
    if next.baseline_head_sha.is_none() {
        next.baseline_head_sha = Some(detail.head_sha.clone());
    }
    next.head_sha = Some(detail.head_sha.clone());

    let current_failed = check_names(&detail.checks, CheckRun::is_failure);
    let current_passed = check_names(&detail.checks, CheckRun::is_success);
    let current_awaiting = check_names(&detail.checks, CheckRun::is_awaiting_approval);
    let current_pending = check_names(&detail.checks, |check| !check.is_complete());
    next.checks_pending = Some(current_pending.len() as u32);

    let new_failed: Vec<String> = current_failed
        .difference(&next.failed_checks)
        .cloned()
        .collect();
    if !new_failed.is_empty() {
        changes.push(WatchChange {
            kind: WatchChangeKind::ChecksFailed,
            detail: format!("failed checks: {}", new_failed.join(", ")),
        });
    }

    let new_awaiting: Vec<String> = current_awaiting
        .difference(&next.awaiting_approval_checks)
        .cloned()
        .collect();
    if !new_awaiting.is_empty() {
        changes.push(WatchChange {
            kind: WatchChangeKind::ChecksAwaitingApproval,
            detail: format!("checks awaiting approval: {}", new_awaiting.join(", ")),
        });
    }

    let required: Vec<&CheckRun> = detail
        .checks
        .iter()
        .filter(|check| check.required)
        .collect();
    let required_passed = !required.is_empty() && required.iter().all(|check| check.is_success());
    let previously_required_passed = !next.passed_checks.is_empty()
        && required
            .iter()
            .all(|check| next.passed_checks.contains(&check.name));
    let owed_finished = !next.owed_checks.is_empty()
        && next
            .owed_checks
            .iter()
            .all(|name| current_passed.contains(name) || current_failed.contains(name));
    if required_passed && (!previously_required_passed || owed_finished) {
        changes.push(WatchChange {
            kind: WatchChangeKind::ChecksPassed,
            detail: "required checks passed on current head".into(),
        });
    }

    if detail.checks.is_empty() {
        let awaited_since = next.checks_awaited_since.unwrap_or(now);
        next.checks_awaited_since = Some(awaited_since);
        if now - awaited_since >= Duration::minutes(MISSING_CHECKS_TIMEOUT_MINUTES) {
            changes.push(WatchChange {
                kind: WatchChangeKind::ChecksMissing,
                detail: format!(
                    "no checks reported after {} minutes",
                    MISSING_CHECKS_TIMEOUT_MINUTES
                ),
            });
        }
    } else {
        next.checks_awaited_since = None;
    }

    let conflicting = matches!(detail.mergeability, Mergeability::Conflicting);
    if conflicting && !next.conflicting {
        changes.push(WatchChange {
            kind: WatchChangeKind::Conflicting,
            detail: "pull request has merge conflicts".into(),
        });
    }
    next.conflicting = conflicting;

    if detail.rebase_required == Some(true) && next.rebase_required != Some(true) {
        changes.push(WatchChange {
            kind: WatchChangeKind::NeedsRebase,
            detail: "host reports rebase required on current head".into(),
        });
    }
    next.rebase_required = detail.rebase_required;

    if detail.merge_queue_removal_id.is_some()
        && detail.merge_queue_removal_id != next.merge_queue_removal_id
        && detail.state != PullRequestState::Merged
    {
        changes.push(WatchChange {
            kind: WatchChangeKind::MergeQueueRemoved,
            detail: "pull request was removed from merge queue without merging".into(),
        });
    }
    next.merge_queue_removal_id = detail.merge_queue_removal_id.clone();

    let mut new_actionable_remarks = Vec::new();
    if let Some(remarks) = remarks {
        for remark in remarks {
            if !next.remark_ids.contains(&remark.external_id) && is_actionable_remark(remark) {
                new_actionable_remarks.push(remark.external_id.clone());
            }
            next.remark_ids.insert(remark.external_id.clone());
            next.remarks_through = Some(
                next.remarks_through
                    .map_or(remark.created_at, |prior| prior.max(remark.created_at)),
            );
        }
    }
    if !new_actionable_remarks.is_empty() {
        changes.push(WatchChange {
            kind: WatchChangeKind::Remarks,
            detail: format!("{} new actionable remark(s)", new_actionable_remarks.len()),
        });
    }

    let mut watch_end = None;
    match detail.state {
        PullRequestState::Merged => {
            changes.push(WatchChange {
                kind: WatchChangeKind::TerminalState,
                detail: "pull request merged".into(),
            });
            next.lifecycle = WatchLifecycle::Merged;
            watch_end = Some(WatchEnd {
                state: WatchLifecycle::Merged,
                reason: "pull request merged".into(),
            });
        }
        PullRequestState::Closed => {
            changes.push(WatchChange {
                kind: WatchChangeKind::TerminalState,
                detail: "pull request closed".into(),
            });
            next.lifecycle = WatchLifecycle::Closed;
            watch_end = Some(WatchEnd {
                state: WatchLifecycle::Closed,
                reason: "pull request closed without merging".into(),
            });
        }
        PullRequestState::Open => {}
    }

    // Update baselines after diffing so every new state wakes exactly once.
    next.failed_checks = current_failed;
    next.passed_checks = current_passed;
    next.awaiting_approval_checks = current_awaiting;
    next.owed_checks = current_pending;

    let has_non_comment_change = changes
        .iter()
        .any(|change| !matches!(change.kind, WatchChangeKind::Remarks));
    if has_non_comment_change {
        next.comment_only_wakes = 0;
    }

    let wake_intent = choose_wake_intent(&changes, &mut next);
    PrWatchEvaluation {
        next_state: next,
        changes,
        wake_intent,
        watch_end,
    }
}

/// Blueprint-compatible alias.
pub fn evaluate_pr_watch(
    previous: &PrWatchState,
    detail: &PullRequestDetail,
    remarks: Option<&[PullRequestRemark]>,
    now: DateTime<Utc>,
) -> PrWatchEvaluation {
    evaluate_watch_transition(previous, detail, remarks, now)
}

fn choose_wake_intent(changes: &[WatchChange], next: &mut PrWatchState) -> Option<WakeIntent> {
    use WatchChangeKind::*;
    let priority = [
        TerminalState,
        ChecksFailed,
        ChecksAwaitingApproval,
        ChecksPassed,
        ChecksMissing,
        Conflicting,
        NeedsRebase,
        MergeQueueRemoved,
        Remarks,
    ];
    let kind = priority
        .iter()
        .find(|kind| changes.iter().any(|change| change.kind == **kind))
        .copied()?;
    let change = changes.iter().find(|change| change.kind == kind)?.clone();

    if kind == Remarks {
        if next.comment_only_wakes >= COMMENT_ONLY_WAKE_CAP {
            return None;
        }
        next.comment_only_wakes += 1;
    }

    let reason = match kind {
        TerminalState => {
            if change.detail.contains("merged") {
                WakeReason::Merged
            } else {
                WakeReason::Closed
            }
        }
        ChecksFailed => WakeReason::ChecksFailed,
        ChecksPassed => WakeReason::ChecksPassed,
        ChecksAwaitingApproval => WakeReason::ChecksAwaitingApproval,
        ChecksMissing => WakeReason::ChecksMissing,
        Conflicting => WakeReason::Conflicting,
        NeedsRebase => WakeReason::NeedsRebase,
        MergeQueueRemoved => WakeReason::MergeQueueRemoved,
        Remarks => WakeReason::Remarks,
        HeadMoved => unreachable!("head movement alone never selects a wake"),
    };

    Some(WakeIntent {
        reason,
        summary: change.detail,
        created_by: "system".into(),
    })
}

fn check_names(checks: &[CheckRun], predicate: impl Fn(&CheckRun) -> bool) -> BTreeSet<String> {
    checks
        .iter()
        .filter(|check| predicate(check))
        .map(|check| check.name.clone())
        .collect()
}

/// Filter bot auto-acknowledgement noise such as CodeRabbit "review triggered" comments.
/// Bot findings with substantive file/line/security/test content remain actionable.
pub fn is_actionable_remark(remark: &PullRequestRemark) -> bool {
    let body = remark.body.trim();
    if body.is_empty() {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    let known_auto_ack = [
        "review triggered",
        "coderabbit.ai",
        "i will review this",
        "started reviewing",
        "looking at this pull request",
    ];
    if remark.author.is_bot && known_auto_ack.iter().any(|needle| lower.contains(needle)) {
        let substantive = [
            "error",
            "bug",
            "security",
            "vulnerability",
            "failing",
            "failure",
            "panic",
            "line ",
            "file ",
            "suggestion",
            "must fix",
            "potential",
        ]
        .iter()
        .any(|needle| lower.contains(needle));
        return substantive;
    }
    true
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Adaptive polling delay in seconds. Active pending PRs poll every two minutes, quiet PRs
/// decay toward fifteen minutes, and consecutive read failures use bounded exponential backoff.
pub fn next_poll_delay_seconds(
    has_pending_checks: bool,
    minutes_since_update: i64,
    consecutive_read_failures: u32,
) -> u64 {
    if consecutive_read_failures > 0 {
        let shift = consecutive_read_failures.saturating_sub(1).min(4);
        return 60u64 * 2u64.pow(shift);
    }
    if has_pending_checks {
        120
    } else if minutes_since_update < 30 {
        300
    } else {
        900
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        ActorIdentity, CheckConclusion, CheckStatus, PullRequestState, RemarkKind, ReviewDecision,
    };

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn check(name: &str, conclusion: Option<CheckConclusion>, required: bool) -> CheckRun {
        CheckRun {
            external_id: format!("id-{name}"),
            name: name.into(),
            workflow_name: Some("CI".into()),
            status: if conclusion.is_some() {
                CheckStatus::Completed
            } else {
                CheckStatus::InProgress
            },
            conclusion,
            required,
            url: None,
            details_url: None,
            started_at: None,
            completed_at: None,
            annotations: Vec::new(),
        }
    }

    fn detail(checks: Vec<CheckRun>) -> PullRequestDetail {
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
            head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            state: PullRequestState::Open,
            is_draft: false,
            mergeability: Mergeability::Mergeable,
            rebase_required: Some(false),
            review_decision: ReviewDecision::ReviewRequired,
            checks,
            labels: Vec::new(),
            reviewers: Vec::new(),
            additions: 1,
            deletions: 1,
            changed_files: 1,
            files: Vec::new(),
            updated_at: now(),
            merged_at: None,
            closed_at: None,
            merge_commit_sha: None,
            merge_queue_removal_id: None,
            raw: serde_json::Value::Null,
        }
    }

    fn remark(id: &str, body: &str, bot: bool) -> PullRequestRemark {
        PullRequestRemark {
            external_id: id.into(),
            kind: RemarkKind::IssueComment,
            author: ActorIdentity {
                login: if bot { "coderabbit[bot]" } else { "human" }.into(),
                is_bot: bot,
                association: crate::types::AuthorAssociation::Member,
            },
            body: body.into(),
            created_at: now(),
            updated_at: None,
            thread_id: None,
            in_reply_to_id: None,
        }
    }

    #[test]
    fn baseline_does_not_wake_for_old_failures_or_comments() {
        let detail = detail(vec![check("unit", Some(CheckConclusion::Failure), true)]);
        let first = evaluate_watch_transition(
            &PrWatchState::default(),
            &detail,
            Some(&[remark("r1", "please fix", false)]),
            now(),
        );
        assert!(first.wake_intent.is_some());

        let second = evaluate_watch_transition(
            &first.next_state,
            &detail,
            Some(&[remark("r1", "please fix", false)]),
            now() + Duration::minutes(1),
        );
        assert!(second.wake_intent.is_none());
    }

    #[test]
    fn new_failure_pass_comment_and_conflict_wake_exactly_once() {
        let base = detail(vec![check("unit", Some(CheckConclusion::Success), true)]);
        let mut state =
            evaluate_watch_transition(&PrWatchState::default(), &base, None, now()).next_state;

        let mut failed = detail(vec![check("unit", Some(CheckConclusion::Failure), true)]);
        failed.head_sha = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
        let eval = evaluate_watch_transition(&state, &failed, None, now());
        assert_eq!(eval.wake_intent.unwrap().reason, WakeReason::ChecksFailed);
        state = eval.next_state;
        let repeat = evaluate_watch_transition(&state, &failed, None, now());
        assert!(repeat.wake_intent.is_none());

        let mut green = detail(vec![check("unit", Some(CheckConclusion::Success), true)]);
        green.head_sha = "cccccccccccccccccccccccccccccccccccccccc".into();
        let eval = evaluate_watch_transition(&state, &green, None, now());
        assert_eq!(eval.wake_intent.unwrap().reason, WakeReason::ChecksPassed);
        state = eval.next_state;

        let eval = evaluate_watch_transition(
            &state,
            &green,
            Some(&[remark("r2", "question?", false)]),
            now(),
        );
        assert_eq!(eval.wake_intent.unwrap().reason, WakeReason::Remarks);
        state = eval.next_state;

        let mut conflict = green.clone();
        conflict.mergeability = Mergeability::Conflicting;
        let eval = evaluate_watch_transition(&state, &conflict, None, now());
        assert_eq!(eval.wake_intent.unwrap().reason, WakeReason::Conflicting);
    }

    #[test]
    fn bot_review_triggered_noise_is_not_actionable() {
        let noise = remark("noise", "CodeRabbit: review triggered", true);
        assert!(!is_actionable_remark(&noise));
        let finding = remark(
            "finding",
            "CodeRabbit review triggered. Potential security vulnerability in auth boundary",
            true,
        );
        assert!(is_actionable_remark(&finding));
    }

    #[test]
    fn comment_only_wake_cap_is_enforced() {
        let base = detail(vec![check("unit", Some(CheckConclusion::Success), true)]);
        let mut state =
            evaluate_watch_transition(&PrWatchState::default(), &base, None, now()).next_state;
        for idx in 0..COMMENT_ONLY_WAKE_CAP {
            let r = remark(&format!("r{idx}"), "new human comment", false);
            let eval = evaluate_watch_transition(&state, &base, Some(&[r]), now());
            assert_eq!(eval.wake_intent.unwrap().reason, WakeReason::Remarks);
            state = eval.next_state;
        }
        let r = remark("r-overflow", "new human comment", false);
        let eval = evaluate_watch_transition(&state, &base, Some(&[r]), now());
        assert!(eval.wake_intent.is_none());
        assert_eq!(eval.next_state.comment_only_wakes, COMMENT_ONLY_WAKE_CAP);
    }

    #[test]
    fn awaiting_approval_and_merge_queue_removal_wake() {
        let base = detail(vec![check("deploy", Some(CheckConclusion::Success), true)]);
        let state =
            evaluate_watch_transition(&PrWatchState::default(), &base, None, now()).next_state;
        let approval = detail(vec![check(
            "deploy",
            Some(CheckConclusion::ActionRequired),
            true,
        )]);
        let eval = evaluate_watch_transition(&state, &approval, None, now());
        assert_eq!(
            eval.wake_intent.unwrap().reason,
            WakeReason::ChecksAwaitingApproval
        );

        let mut removed = approval.clone();
        removed.merge_queue_removal_id = Some("mq-1".into());
        let eval = evaluate_watch_transition(&eval.next_state, &removed, None, now());
        assert_eq!(
            eval.wake_intent.unwrap().reason,
            WakeReason::MergeQueueRemoved
        );
    }
}
