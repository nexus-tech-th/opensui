use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::error::{ForgeError, ForgeResult};
use crate::provider::{
    CiLogTail, CreateIssueRequest, IssueTracker, MergePullRequestRequest, MergePullRequestResult,
    PullRequestProvider, PullRequestReview, PullRequestReviewListing, PullRequestReviewState,
    RerunFailedJobsResult, SubmitReviewRequest, SubmittedReview,
};
use crate::review::assert_expected_head;
use crate::types::{
    CapabilitySet, CheckRun, IssueDetail, IssueStateCategory, Page, PullRequestDetail,
    PullRequestRemark, PullRequestState, ReviewDecision, ReviewThread,
};

/// Deterministic in-memory provider for contract tests and future engine integration tests.
/// It enforces the same expected-head write boundaries as production adapters.
#[derive(Clone)]
pub struct FakeForgeProvider {
    state: Arc<Mutex<FakeState>>,
    capabilities: CapabilitySet,
}

impl std::fmt::Debug for FakeForgeProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeForgeProvider").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct FakeState {
    pull_requests: HashMap<(String, u64), PullRequestDetail>,
    review_threads: HashMap<(String, u64), Vec<ReviewThread>>,
    remarks: HashMap<(String, u64), Vec<PullRequestRemark>>,
    check_runs: HashMap<String, Vec<CheckRun>>,
    ci_logs: HashMap<String, String>,
    issues: HashMap<(String, String), IssueDetail>,
    comments: Vec<String>,
    review_submissions: Vec<String>,
    review_requests: Vec<SubmitReviewRequest>,
    reviews: HashMap<(String, u64), Vec<PullRequestReview>>,
    get_pull_request_errors: VecDeque<ForgeError>,
    list_reviews_errors: VecDeque<ForgeError>,
    submit_review_errors: VecDeque<ForgeError>,
    merge_requests: Vec<String>,
    rerun_requests: Vec<Vec<String>>,
    authenticated_login: Option<String>,
}

impl FakeForgeProvider {
    pub fn new() -> Self {
        let provider = Self {
            state: Arc::new(Mutex::new(FakeState::default())),
            capabilities: CapabilitySet::github_full(),
        };
        provider.set_authenticated_login(Some("fake-owner"));
        provider
    }

    pub fn with_capabilities(capabilities: CapabilitySet) -> Self {
        let provider = Self {
            state: Arc::new(Mutex::new(FakeState::default())),
            capabilities,
        };
        provider.set_authenticated_login(Some("fake-owner"));
        provider
    }

    pub fn insert_pull_request(&self, detail: PullRequestDetail) {
        self.state
            .lock()
            .expect("fake provider lock")
            .pull_requests
            .insert((detail.repository.clone(), detail.number), detail);
    }

    pub fn update_pull_request(&self, detail: PullRequestDetail) {
        self.insert_pull_request(detail);
    }

    pub fn set_review_threads(&self, repository: &str, number: u64, threads: Vec<ReviewThread>) {
        self.state
            .lock()
            .expect("fake provider lock")
            .review_threads
            .insert((repository.to_string(), number), threads);
    }

    pub fn set_remarks(&self, repository: &str, number: u64, remarks: Vec<PullRequestRemark>) {
        self.state
            .lock()
            .expect("fake provider lock")
            .remarks
            .insert((repository.to_string(), number), remarks);
    }

    pub fn set_check_runs(&self, head_sha: &str, checks: Vec<CheckRun>) {
        self.state
            .lock()
            .expect("fake provider lock")
            .check_runs
            .insert(head_sha.to_string(), checks);
    }

    pub fn set_ci_log(&self, check_external_id: &str, log: &str) {
        self.state
            .lock()
            .expect("fake provider lock")
            .ci_logs
            .insert(check_external_id.to_string(), log.to_string());
    }

    pub fn insert_issue(&self, issue: IssueDetail) {
        self.state
            .lock()
            .expect("fake provider lock")
            .issues
            .insert((issue.scope.clone(), issue.issue_key.clone()), issue);
    }

    pub fn recorded_comments(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("fake provider lock")
            .comments
            .clone()
    }

    pub fn recorded_reviews(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("fake provider lock")
            .review_submissions
            .clone()
    }

    pub fn recorded_review_requests(&self) -> Vec<SubmitReviewRequest> {
        self.state
            .lock()
            .expect("fake provider lock")
            .review_requests
            .clone()
    }

    pub fn push_get_pull_request_error(&self, error: ForgeError) {
        self.state
            .lock()
            .expect("fake provider lock")
            .get_pull_request_errors
            .push_back(error);
    }

    pub fn push_list_reviews_error(&self, error: ForgeError) {
        self.state
            .lock()
            .expect("fake provider lock")
            .list_reviews_errors
            .push_back(error);
    }

    pub fn push_submit_review_error(&self, error: ForgeError) {
        self.state
            .lock()
            .expect("fake provider lock")
            .submit_review_errors
            .push_back(error);
    }


    pub fn set_authenticated_login(&self, login: Option<&str>) {
        self.state
            .lock()
            .expect("fake provider lock")
            .authenticated_login = login.map(str::to_string);
    }

    pub fn insert_review(&self, repository: &str, number: u64, review: PullRequestReview) {
        self.state
            .lock()
            .expect("fake provider lock")
            .reviews
            .entry((repository.to_string(), number))
            .or_default()
            .push(review);
    }

    pub fn recorded_merges(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("fake provider lock")
            .merge_requests
            .clone()
    }

    pub fn recorded_reruns(&self) -> Vec<Vec<String>> {
        self.state
            .lock()
            .expect("fake provider lock")
            .rerun_requests
            .clone()
    }

    fn get_pr(
        &self,
        state: &FakeState,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        state
            .pull_requests
            .get(&(repository.to_string(), number))
            .cloned()
            .ok_or_else(|| ForgeError::NotFound(format!("pull request {repository}#{number}")))
    }
}

impl Default for FakeForgeProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PullRequestProvider for FakeForgeProvider {
    fn pull_request_capabilities(&self) -> CapabilitySet {
        self.capabilities.clone()
    }

    async fn get_pull_request(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        let mut state = self.state.lock().expect("fake provider lock");
        if let Some(error) = state.get_pull_request_errors.pop_front() {
            return Err(error);
        }
        self.get_pr(&state, repository, number)
    }

    async fn list_pull_requests(
        &self,
        repository: &str,
        state_filter: PullRequestState,
        _cursor: Option<String>,
    ) -> ForgeResult<Page<PullRequestDetail>> {
        let state = self.state.lock().expect("fake provider lock");
        let items = state
            .pull_requests
            .values()
            .filter(|detail| detail.repository == repository && detail.state == state_filter)
            .cloned()
            .collect();
        Ok(Page {
            items,
            next_cursor: None,
        })
    }

    async fn list_review_threads(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<ReviewThread>> {
        let state = self.state.lock().expect("fake provider lock");
        Ok(state
            .review_threads
            .get(&(repository.to_string(), number))
            .cloned()
            .unwrap_or_default())
    }

    async fn list_remarks(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<PullRequestRemark>> {
        let state = self.state.lock().expect("fake provider lock");
        Ok(state
            .remarks
            .get(&(repository.to_string(), number))
            .cloned()
            .unwrap_or_default())
    }

    async fn create_pull_request_comment(
        &self,
        repository: &str,
        number: u64,
        body: &str,
    ) -> ForgeResult<String> {
        let mut state = self.state.lock().expect("fake provider lock");
        self.get_pr(&state, repository, number)?;
        let id = format!("fake-comment-{}", state.comments.len() + 1);
        state.comments.push(format!("{repository}#{number}:{body}"));
        Ok(id)
    }

    async fn reply_to_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        body: &str,
    ) -> ForgeResult<String> {
        self.create_pull_request_comment(
            repository,
            number,
            &format!("thread:{}:{}", thread.external_id, body),
        )
        .await
    }

    async fn resolve_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        expected_head_sha: &str,
    ) -> ForgeResult<()> {
        let mut state = self.state.lock().expect("fake provider lock");
        let detail = self.get_pr(&state, repository, number)?;
        assert_expected_head(&detail.head_sha, expected_head_sha)?;
        let threads = state
            .review_threads
            .get_mut(&(repository.to_string(), number))
            .ok_or_else(|| ForgeError::NotFound("review threads".into()))?;
        let stored = threads
            .iter_mut()
            .find(|stored| stored.external_id == thread.external_id)
            .ok_or_else(|| ForgeError::NotFound(format!("review thread {}", thread.external_id)))?;
        stored.is_resolved = true;
        Ok(())
    }

    async fn submit_review(
        &self,
        repository: &str,
        number: u64,
        request: &SubmitReviewRequest,
    ) -> ForgeResult<SubmittedReview> {
        let mut state = self.state.lock().expect("fake provider lock");
        let mut detail = self.get_pr(&state, repository, number)?;
        assert_expected_head(&detail.head_sha, &request.expected_head_sha)?;
        state.review_requests.push(request.clone());
        if let Some(error) = state.submit_review_errors.pop_front() {
            return Err(error);
        }
        let id = format!("fake-review-{}", state.review_submissions.len() + 1);
        let author_login = state.authenticated_login.clone();
        state
            .review_submissions
            .push(format!("{repository}#{number}:{}", request.body));
        state
            .reviews
            .entry((repository.to_string(), number))
            .or_default()
            .push(PullRequestReview {
                id: id.clone(),
                author_login,
                body: request.body.clone(),
                html_url: None,
                commit_id: Some(request.expected_head_sha.clone()),
                state: match request.event {
                    crate::provider::ReviewEvent::Approve => PullRequestReviewState::Approved,
                    crate::provider::ReviewEvent::RequestChanges => {
                        PullRequestReviewState::ChangesRequested
                    }
                    crate::provider::ReviewEvent::Comment => PullRequestReviewState::Commented,
                },
            });
        detail.review_decision = match request.event {
            crate::provider::ReviewEvent::Approve => ReviewDecision::Approved,
            crate::provider::ReviewEvent::RequestChanges => ReviewDecision::ChangesRequested,
            crate::provider::ReviewEvent::Comment => detail.review_decision,
        };
        state
            .pull_requests
            .insert((repository.to_string(), number), detail);
        Ok(SubmittedReview { id, html_url: None })
    }

    async fn list_reviews(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestReviewListing> {
        let mut state = self.state.lock().expect("fake provider lock");
        self.get_pr(&state, repository, number)?;
        if let Some(error) = state.list_reviews_errors.pop_front() {
            return Err(error);
        }
        Ok(PullRequestReviewListing {
            reviews: state
                .reviews
                .get(&(repository.to_string(), number))
                .cloned()
                .unwrap_or_default(),
            complete: true,
        })
    }

    async fn authenticated_review_login(&self) -> ForgeResult<Option<String>> {
        Ok(self
            .state
            .lock()
            .expect("fake provider lock")
            .authenticated_login
            .clone())
    }

    async fn merge_pull_request(
        &self,
        repository: &str,
        number: u64,
        request: &MergePullRequestRequest,
    ) -> ForgeResult<MergePullRequestResult> {
        let mut state = self.state.lock().expect("fake provider lock");
        let mut detail = self.get_pr(&state, repository, number)?;
        assert_expected_head(&detail.head_sha, &request.expected_head_sha)?;
        state
            .merge_requests
            .push(format!("{repository}#{number}:{}", request.method.as_str()));
        detail.state = PullRequestState::Merged;
        detail.merged_at = Some(chrono::Utc::now());
        detail.merge_commit_sha = Some(format!("merge-{}", detail.head_sha));
        state
            .pull_requests
            .insert((repository.to_string(), number), detail);
        Ok(MergePullRequestResult {
            merged: !request.use_host_auto_merge,
            auto_merge_armed: request.use_host_auto_merge,
            sha: Some(format!("merge-{}", request.expected_head_sha)),
            message: "fake merge completed".into(),
        })
    }

    async fn list_check_runs(
        &self,
        _repository: &str,
        head_sha: &str,
    ) -> ForgeResult<Vec<CheckRun>> {
        let state = self.state.lock().expect("fake provider lock");
        Ok(state.check_runs.get(head_sha).cloned().unwrap_or_default())
    }

    async fn fetch_ci_log_tail(
        &self,
        _repository: &str,
        check: &CheckRun,
        max_chars: usize,
    ) -> ForgeResult<CiLogTail> {
        let state = self.state.lock().expect("fake provider lock");
        let log = state
            .ci_logs
            .get(&check.external_id)
            .cloned()
            .ok_or_else(|| ForgeError::NotFound(format!("CI log {}", check.external_id)))?;
        let truncated = log.len() > max_chars;
        let log_tail = log.chars().take(max_chars).collect();
        Ok(CiLogTail {
            check_external_id: check.external_id.clone(),
            log_tail,
            truncated,
        })
    }

    async fn rerun_failed_jobs(
        &self,
        _repository: &str,
        failed_checks: &[CheckRun],
    ) -> ForgeResult<RerunFailedJobsResult> {
        let ids = failed_checks
            .iter()
            .map(|check| check.external_id.clone())
            .collect::<Vec<_>>();
        let mut state = self.state.lock().expect("fake provider lock");
        state.rerun_requests.push(ids.clone());
        Ok(RerunFailedJobsResult {
            workflow_run_ids: ids.clone(),
            reran_check_names: failed_checks
                .iter()
                .map(|check| check.name.clone())
                .collect(),
        })
    }
}

#[async_trait]
impl IssueTracker for FakeForgeProvider {
    fn issue_tracker_capabilities(&self) -> CapabilitySet {
        self.capabilities.clone()
    }

    async fn get_issue(&self, scope: &str, issue_key: &str) -> ForgeResult<IssueDetail> {
        let state = self.state.lock().expect("fake provider lock");
        state
            .issues
            .get(&(scope.to_string(), issue_key.to_string()))
            .cloned()
            .ok_or_else(|| ForgeError::NotFound(format!("issue {scope}#{issue_key}")))
    }

    async fn list_issues(
        &self,
        scope: &str,
        state_filter: IssueStateCategory,
        _cursor: Option<String>,
    ) -> ForgeResult<Page<IssueDetail>> {
        let state = self.state.lock().expect("fake provider lock");
        let items = state
            .issues
            .values()
            .filter(|issue| issue.scope == scope && issue.state_category == state_filter)
            .cloned()
            .collect();
        Ok(Page {
            items,
            next_cursor: None,
        })
    }

    async fn create_issue(
        &self,
        scope: &str,
        request: &CreateIssueRequest,
    ) -> ForgeResult<IssueDetail> {
        let mut state = self.state.lock().expect("fake provider lock");
        let key = format!("{}", state.issues.len() + 1);
        let issue = IssueDetail {
            provider: "fake".into(),
            host: "fake.local".into(),
            scope: scope.into(),
            issue_key: key.clone(),
            display_key: format!("#{key}"),
            url: format!("fake://{scope}/issues/{key}"),
            title: request.title.clone(),
            body: request.body.clone(),
            author: None,
            state_category: IssueStateCategory::Open,
            state_name: Some("open".into()),
            labels: request.labels.clone(),
            assignees: request.assignees.clone(),
            comments: Vec::new(),
            linked_pull_requests: Vec::new(),
            updated_at: chrono::Utc::now(),
            raw: serde_json::Value::Null,
        };
        state.issues.insert((scope.to_string(), key), issue.clone());
        Ok(issue)
    }
}
