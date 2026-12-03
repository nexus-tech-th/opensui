use async_trait::async_trait;
use opensui_vault::{SecretBroker, SecretRef, SecretScope};

use opensui_forge::{
    CapabilitySet, CheckRun, CiLogTail, CreateIssueRequest, ForgeResult, IssueDetail,
    IssueStateCategory, IssueTracker, MergePullRequestRequest, MergePullRequestResult, Page,
    PullRequestDetail, PullRequestProvider, PullRequestRemark, PullRequestReviewListing,
    PullRequestState, RerunFailedJobsResult, ReviewThread, SubmitReviewRequest, SubmittedReview,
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

    /// Clean token constructor for engine wiring. The token is stored only in memory inside
    /// a redacting credential wrapper; validation errors never echo any part of it.
    pub fn from_token(token: impl Into<String>) -> ForgeResult<Self> {
        Self::from_token_with_actor(token, "github-token-user")
    }

    pub fn from_token_with_actor(
        token: impl Into<String>,
        actor_login: impl Into<String>,
    ) -> ForgeResult<Self> {
        let token = token.into();
        if token.len() < 8
            || token
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(opensui_forge::ForgeError::InvalidInput(
                "github token is empty, malformed, or contains whitespace/control characters"
                    .into(),
            ));
        }
        let fingerprint = opensui_forge::blake3_hex(token.as_bytes());
        let credential = GitHubCredential::new(
            token,
            opensui_forge::CredentialReference {
                secret_ref: "github-token".into(),
                fingerprint,
                account_kind: "token".into(),
                actor_login: actor_login.into(),
                scopes: vec![],
            },
        );
        Self::github_com(Some(credential))
    }

    /// Resolve `GITHUB_TOKEN` (or `GH_TOKEN` as a compatibility fallback) without printing,
    /// logging, or embedding the secret value in errors.
    pub fn from_env() -> ForgeResult<Self> {
        let token = std::env::var("GITHUB_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("GH_TOKEN")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .ok_or_else(|| opensui_forge::ForgeError::Unauthorized {
                scope: "GITHUB_TOKEN or GH_TOKEN is not configured".into(),
            })?;
        Self::from_token(token)
    }

    /// Resolve a vault-brokered GitHub secret exactly once for engine adapter construction.
    /// Vault errors are scope-only and never include plaintext or MAC material.
    pub fn from_vault_secret(
        broker: &SecretBroker,
        secret_ref: &SecretRef,
        caller_scope: &SecretScope,
        actor_login: impl Into<String>,
    ) -> ForgeResult<Self> {
        let token = broker
            .resolve_secret(secret_ref, caller_scope)
            .map_err(|_| opensui_forge::ForgeError::Unauthorized {
                scope: "vault github token resolution rejected".into(),
            })?;
        Self::from_token_with_actor(token, actor_login)
    }

    /// Environment-first convenience constructor used by local development. If no token
    /// environment variable exists, it performs the existing read-only `gh auth token` lookup.
    pub async fn from_env_or_gh_cli() -> ForgeResult<Self> {
        for name in ["GITHUB_TOKEN", "GH_TOKEN"] {
            if let Ok(token) = std::env::var(name) {
                if !token.trim().is_empty() {
                    return Self::from_token(token);
                }
            }
        }
        let credential = crate::gh_cli::GhCli::new("github.com").read_token().await?;
        Self::github_com(Some(credential))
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

    async fn get_pull_request(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        self.pull_requests
            .get_pull_request(repository, number)
            .await
    }

    async fn list_pull_requests(
        &self,
        repository: &str,
        state: PullRequestState,
        cursor: Option<String>,
    ) -> ForgeResult<Page<PullRequestDetail>> {
        self.pull_requests
            .list_pull_requests(repository, state, cursor)
            .await
    }

    async fn list_review_threads(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<ReviewThread>> {
        self.pull_requests
            .list_review_threads(repository, number)
            .await
    }

    async fn list_remarks(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<PullRequestRemark>> {
        self.pull_requests.list_remarks(repository, number).await
    }

    async fn create_pull_request_comment(
        &self,
        repository: &str,
        number: u64,
        body: &str,
    ) -> ForgeResult<String> {
        self.pull_requests
            .create_pull_request_comment(repository, number, body)
            .await
    }

    async fn reply_to_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        body: &str,
    ) -> ForgeResult<String> {
        self.pull_requests
            .reply_to_review_thread(repository, number, thread, body)
            .await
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
    ) -> ForgeResult<SubmittedReview> {
        self.pull_requests
            .submit_review(repository, number, request)
            .await
    }

    async fn list_reviews(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestReviewListing> {
        self.pull_requests.list_reviews(repository, number).await
    }

    async fn authenticated_review_login(&self) -> ForgeResult<Option<String>> {
        self.pull_requests.authenticated_review_login().await
    }

    async fn merge_pull_request(
        &self,
        repository: &str,
        number: u64,
        request: &MergePullRequestRequest,
    ) -> ForgeResult<MergePullRequestResult> {
        self.pull_requests
            .merge_pull_request(repository, number, request)
            .await
    }

    async fn list_check_runs(
        &self,
        repository: &str,
        head_sha: &str,
    ) -> ForgeResult<Vec<CheckRun>> {
        self.pull_requests
            .list_check_runs(repository, head_sha)
            .await
    }

    async fn fetch_ci_log_tail(
        &self,
        repository: &str,
        check: &CheckRun,
        max_chars: usize,
    ) -> ForgeResult<CiLogTail> {
        self.pull_requests
            .fetch_ci_log_tail(repository, check, max_chars)
            .await
    }

    async fn rerun_failed_jobs(
        &self,
        repository: &str,
        failed_checks: &[CheckRun],
    ) -> ForgeResult<RerunFailedJobsResult> {
        self.pull_requests
            .rerun_failed_jobs(repository, failed_checks)
            .await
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

    async fn create_issue(
        &self,
        scope: &str,
        request: &CreateIssueRequest,
    ) -> ForgeResult<IssueDetail> {
        self.issues.create_issue(scope, request).await
    }

    async fn comment_on_issue(
        &self,
        scope: &str,
        issue_key: &str,
        body: &str,
    ) -> ForgeResult<String> {
        self.issues.comment_on_issue(scope, issue_key, body).await
    }

    async fn set_issue_state(
        &self,
        scope: &str,
        issue_key: &str,
        state_name: &str,
    ) -> ForgeResult<IssueDetail> {
        self.issues
            .set_issue_state(scope, issue_key, state_name)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::GitHubForgeAdapter;

    #[test]
    fn token_constructor_accepts_valid_token_and_redacts_validation_errors() {
        assert!(GitHubForgeAdapter::from_token("ghp_exampletoken123456").is_ok());
        let secret = "bad token with spaces secret";
        let error = match GitHubForgeAdapter::from_token(secret) {
            Ok(_) => panic!("malformed token unexpectedly accepted"),
            Err(error) => error.to_string(),
        };
        assert!(!error.contains(secret));
        assert!(error.contains("malformed"));
    }
}
