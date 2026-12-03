use async_trait::async_trait;

use crate::error::{ForgeError, ForgeResult};
use crate::types::{
    CapabilitySet, CheckRun, IssueDetail, IssueStateCategory, Page, PullRequestDetail,
    PullRequestRemark, PullRequestState, ReviewThread,
};

fn unsupported(operation: &str) -> ForgeError {
    ForgeError::UnsupportedCapability(operation.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewEvent {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReviewLineComment {
    pub path: String,
    pub line: u32,
    pub side: Option<String>,
    pub body: String,
}

/// Expected-head pinned review write. Providers must fail closed if canonical head drifted.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SubmitReviewRequest {
    pub expected_head_sha: String,
    pub event: ReviewEvent,
    pub body: String,
    #[serde(default)]
    pub line_comments: Vec<ReviewLineComment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SubmittedReview {
    pub id: String,
    pub html_url: Option<String>,
}

/// Raw state of one already-submitted pull-request review. Unknown host states are
/// deliberately explicit instead of being collapsed into a comment-like state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PullRequestReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    Pending,
    Unknown,
}

/// Neutral projection of one already-submitted pull-request review. Authorship, commit,
/// and raw state are security-critical for crash-idempotent adoption.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PullRequestReview {
    pub id: String,
    pub author_login: Option<String>,
    pub body: String,
    pub html_url: Option<String>,
    pub commit_id: Option<String>,
    pub state: PullRequestReviewState,
}

/// Review scan result. Adoption is forbidden unless the provider reports a complete scan.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PullRequestReviewListing {
    pub reviews: Vec<PullRequestReview>,
    pub complete: bool,
}

/// Expected-head pinned merge write. `use_host_auto_merge` asks the provider to arm
/// its native auto-merge/merge-queue mechanism rather than bypassing protection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MergePullRequestRequest {
    pub expected_head_sha: String,
    pub method: MergeMethod,
    pub commit_title: Option<String>,
    pub commit_message: Option<String>,
    #[serde(default)]
    pub use_host_auto_merge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MergePullRequestResult {
    pub merged: bool,
    pub auto_merge_armed: bool,
    pub sha: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CiLogTail {
    pub check_external_id: String,
    pub log_tail: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RerunFailedJobsResult {
    pub workflow_run_ids: Vec<String>,
    pub reran_check_names: Vec<String>,
}

/// Neutral pull-request surface. Implementations may override only the capabilities they support.
#[async_trait]
pub trait PullRequestProvider: Send + Sync {
    fn pull_request_capabilities(&self) -> CapabilitySet {
        CapabilitySet::none()
    }

    async fn get_pull_request(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        let _ = (repository, number);
        Err(unsupported("pull_request.get"))
    }

    async fn list_pull_requests(
        &self,
        repository: &str,
        state: PullRequestState,
        cursor: Option<String>,
    ) -> ForgeResult<Page<PullRequestDetail>> {
        let _ = (repository, state, cursor);
        Err(unsupported("pull_request.list"))
    }

    async fn list_review_threads(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<ReviewThread>> {
        let _ = (repository, number);
        Err(unsupported("pull_request.review_threads"))
    }

    async fn list_remarks(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<PullRequestRemark>> {
        let _ = (repository, number);
        Err(unsupported("pull_request.remarks"))
    }

    async fn create_pull_request_comment(
        &self,
        repository: &str,
        number: u64,
        body: &str,
    ) -> ForgeResult<String> {
        let _ = (repository, number, body);
        Err(unsupported("pull_request.comment"))
    }

    async fn reply_to_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        body: &str,
    ) -> ForgeResult<String> {
        let _ = (repository, number, thread, body);
        Err(unsupported("pull_request.reply_review_thread"))
    }

    async fn resolve_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        expected_head_sha: &str,
    ) -> ForgeResult<()> {
        let _ = (repository, number, thread, expected_head_sha);
        Err(unsupported("pull_request.resolve_review_thread"))
    }

    async fn submit_review(
        &self,
        repository: &str,
        number: u64,
        request: &SubmitReviewRequest,
    ) -> ForgeResult<SubmittedReview> {
        let _ = (repository, number, request);
        Err(unsupported("pull_request.submit_review"))
    }

    async fn list_reviews(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestReviewListing> {
        let _ = (repository, number);
        Err(unsupported("pull_request.list_reviews"))
    }

    /// Login of the account that would author new reviews. `None` means the provider
    /// cannot prove the identity; callers must not use unproven identity for adoption.
    async fn authenticated_review_login(&self) -> ForgeResult<Option<String>> {
        Ok(None)
    }

    async fn merge_pull_request(
        &self,
        repository: &str,
        number: u64,
        request: &MergePullRequestRequest,
    ) -> ForgeResult<MergePullRequestResult> {
        let _ = (repository, number, request);
        Err(unsupported("pull_request.merge"))
    }

    async fn list_check_runs(
        &self,
        repository: &str,
        head_sha: &str,
    ) -> ForgeResult<Vec<CheckRun>> {
        let _ = (repository, head_sha);
        Err(unsupported("pull_request.checks"))
    }

    async fn fetch_ci_log_tail(
        &self,
        repository: &str,
        check: &CheckRun,
        max_chars: usize,
    ) -> ForgeResult<CiLogTail> {
        let _ = (repository, check, max_chars);
        Err(unsupported("ci.log_tail"))
    }

    async fn rerun_failed_jobs(
        &self,
        repository: &str,
        failed_checks: &[CheckRun],
    ) -> ForgeResult<RerunFailedJobsResult> {
        let _ = (repository, failed_checks);
        Err(unsupported("ci.rerun_failed_jobs"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CreateIssueRequest {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
}

/// Neutral issue-tracker surface.
#[async_trait]
pub trait IssueTracker: Send + Sync {
    fn issue_tracker_capabilities(&self) -> CapabilitySet {
        CapabilitySet::none()
    }

    async fn get_issue(&self, scope: &str, issue_key: &str) -> ForgeResult<IssueDetail> {
        let _ = (scope, issue_key);
        Err(unsupported("issue.get"))
    }

    async fn list_issues(
        &self,
        scope: &str,
        state: IssueStateCategory,
        cursor: Option<String>,
    ) -> ForgeResult<Page<IssueDetail>> {
        let _ = (scope, state, cursor);
        Err(unsupported("issue.list"))
    }

    async fn create_issue(
        &self,
        scope: &str,
        request: &CreateIssueRequest,
    ) -> ForgeResult<IssueDetail> {
        let _ = (scope, request);
        Err(unsupported("issue.create"))
    }

    async fn comment_on_issue(
        &self,
        scope: &str,
        issue_key: &str,
        body: &str,
    ) -> ForgeResult<String> {
        let _ = (scope, issue_key, body);
        Err(unsupported("issue.comment"))
    }

    async fn set_issue_state(
        &self,
        scope: &str,
        issue_key: &str,
        state_name: &str,
    ) -> ForgeResult<IssueDetail> {
        let _ = (scope, issue_key, state_name);
        Err(unsupported("issue.set_state"))
    }
}

/// A full forge implements both source-control and tracker surfaces.
pub trait ForgeProvider: PullRequestProvider + IssueTracker {}
impl<T> ForgeProvider for T where T: PullRequestProvider + IssueTracker {}
