use async_trait::async_trait;
use opensui_forge::{
    CapabilitySet, CheckRun, CiLogTail, CreateIssueRequest, ForgeResult, IssueDetail,
    IssueStateCategory, IssueTracker, MergePullRequestRequest, MergePullRequestResult, Page,
    PullRequestDetail, PullRequestProvider, PullRequestRemark, PullRequestState, ReviewThread,
    RerunFailedJobsResult, SubmitReviewRequest,
};

use crate::auth::GitHubCredential;
use crate::issue::GitHubIssueTracker;
use crate::pull_request::GitHubPullRequestProvider;
use crate::rest::GitHubRestClient;

/// Unified production GitHub adapter implementing both neutral traits over one shared
/// reqwest transport, ETag cache, and credential-scoped rate limiter.
#[derive(Clone)]
pub struct GitHubForgeAdapter {
    rest: GitHubRestClient,
    pull_requests: GitHubPullRequestProvider,
    issues: GitHubIssueTracker,
}

impl GitHubForgeAdapter {
    pub fn github_com(credential: Option<GitHubCredential>) -> ForgeResult<Self> {
        let rest = GitHubRestClient::github_com(credential)?;
        Ok(Self::from_rest(rest, "github.com"))
    }

    pub fn from_rest(rest: GitHubRestClient, host: impl Into<String>) -> Self {
        let host = host.into();
        Self {
            pull_requests: GitHubPullRequestProvider::new(rest.clone(), host.clone()),
            issues: GitHubIssueTracker::new(rest.clone(), host),
            rest,
        }
    }

    pub fn rest(&self) -> &GitHubRestClient {
        &self.rest
    }

    pub fn pull_request_provider(&self) -> &GitHubPullRequestProvider {
        &self.pull_requests
    }

    pub fn issue_tracker(&self) -> &GitHubIssueTracker {
        &self.issues
    }
}

#[async_trait]
impl PullRequestProvider for GitHubForgeAdapter {
    fn pull_request_capabilities(&self) -> CapabilitySet {
        self.pull_requests.pull_request_capabilities()
    }

    async fn get_pull_request(&self, repository: &str, number: u64) -> ForgeResult<PullRequestDetail> {
        self.pull_requests.get_pull_request(repository, number).await
    }

    async fn list_pull_requests(
        &self,
        repository: &str,
        state: PullRequestState,
        cursor: Option<String>,
    ) -> ForgeResult<Page<PullRequestDetail>> {
        self.pull_requests.list_pull_requests(repository, state, cursor).await
    }

    async fn list_review_threads(&self, repository: &str, number: u64) -> ForgeResult<Vec<ReviewThread>> {
        self.pull_requests.list_review_threads(repository, number).await
    }

    async fn list_remarks(&self, repository: &str, number: u64) -> ForgeResult<Vec<PullRequestRemark>> {
        self.pull_requests.list_remarks(repository, number).await
    }

    async fn create_pull_request_comment(&self, repository: &str, number: u64, body: &str) -> ForgeResult<String> {
        self.pull_requests.create_pull_request_comment(repository, number, body).await
    }

    async fn reply_to_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        body: &str,
    ) -> ForgeResult<String> {
        self.pull_requests.reply_to_review_thread(repository, number, thread, body).await
    }

    async fn resolve_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        expected_head_sha: &str,
    ) -> ForgeResult<()> {
        self.pull_requests
            .resolve_review_thread(repository, number, thread, expected_head_sha)
            .await
    }

    async fn submit_review(
        &self,
        repository: &str,
        number: u64,
        request: &SubmitReviewRequest,
    ) -> ForgeResult<String> {
        self.pull_requests.submit_review(repository, number, request).await
    }

    async fn merge_pull_request(
        &self,
        repository: &str,
        number: u64,
        request: &MergePullRequestRequest,
    ) -> ForgeResult<MergePullRequestResult> {
        self.pull_requests.merge_pull_request(repository, number, request).await
    }

    async fn list_check_runs(&self, repository: &str, head_sha: &str) -> ForgeResult<Vec<CheckRun>> {
        self.pull_requests.list_check_runs(repository, head_sha).await
    }

    async fn fetch_ci_log_tail(
        &self,
        repository: &str,
        check: &CheckRun,
        max_chars: usize,
    ) -> ForgeResult<CiLogTail> {
        self.pull_requests.fetch_ci_log_tail(repository, check, max_chars).await
    }

    async fn rerun_failed_jobs(
        &self,
        repository: &str,
        failed_checks: &[CheckRun],
    ) -> ForgeResult<RerunFailedJobsResult> {
        self.pull_requests.rerun_failed_jobs(repository, failed_checks).await
    }
}

#[async_trait]
impl IssueTracker for GitHubForgeAdapter {
    fn issue_tracker_capabilities(&self) -> CapabilitySet {
        self.issues.issue_tracker_capabilities()
    }

    async fn get_issue(&self, scope: &str, issue_key: &str) -> ForgeResult<IssueDetail> {
        self.issues.get_issue(scope, issue_key).await
    }

    async fn list_issues(
        &self,
        scope: &str,
        state: IssueStateCategory,
        cursor: Option<String>,
    ) -> ForgeResult<Page<IssueDetail>> {
        self.issues.list_issues(scope, state, cursor).await
    }

    async fn create_issue(&self, scope: &str, request: &CreateIssueRequest) -> ForgeResult<IssueDetail> {
        self.issues.create_issue(scope, request).await
    }

    async fn comment_on_issue(&self, scope: &str, issue_key: &str, body: &str) -> ForgeResult<String> {
        self.issues.comment_on_issue(scope, issue_key, body).await
    }

    async fn set_issue_state(&self, scope: &str, issue_key: &str, state_name: &str) -> ForgeResult<IssueDetail> {
        self.issues.set_issue_state(scope, issue_key, state_name).await
    }
}
