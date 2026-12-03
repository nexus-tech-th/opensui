use std::collections::BTreeMap;

use async_trait::async_trait;
use opensui_forge::{
    assert_expected_head, CapabilitySet, CheckRun, ForgeError, ForgeResult, IssueComment,
    MergeMethod, MergePullRequestRequest, MergePullRequestResult, Mergeability, Page,
    PullRequestDetail, PullRequestProvider, PullRequestRemark, PullRequestReview,
    PullRequestReviewListing, PullRequestReviewState, PullRequestState, RemarkKind, RequestClass,
    ReviewDecision, ReviewThread, SubmitReviewRequest, SubmittedReview,
};
use serde_json::json;

use crate::graphql::{
    build_enable_auto_merge_mutation, build_pull_request_batch_query,
    build_resolve_review_thread_mutation, build_review_threads_query, split_repository,
    PullRequestBatchRequest,
};
use crate::parse::{
    actor, parse_check_run, parse_datetime, parse_pull_request_files, parse_pull_request_json,
    str_field, string_field, u64_field,
};
use crate::rest::GitHubRestClient;

#[derive(Clone)]
pub struct GitHubPullRequestProvider {
    rest: GitHubRestClient,
    host: String,
    authenticated_login: std::sync::Arc<tokio::sync::OnceCell<Option<String>>>,
}

impl GitHubPullRequestProvider {
    pub fn new(rest: GitHubRestClient, host: impl Into<String>) -> Self {
        Self {
            rest,
            host: host.into(),
            authenticated_login: std::sync::Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    pub fn rest(&self) -> &GitHubRestClient {
        &self.rest
    }

    async fn canonical_detail(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        validate_repository(repository)?;
        let path = format!("/repos/{repository}/pulls/{number}");
        let pr_json = self.rest.get_json(&path, RequestClass::Critical).await?;
        let base_branch = pr_json
            .get("base")
            .and_then(|base| string_field(base, "ref"))
            .unwrap_or_else(|| "main".into());
        let required_checks = self
            .fetch_required_check_names(repository, &base_branch)
            .await
            .unwrap_or_default();
        let head_sha = pr_json
            .get("head")
            .and_then(|head| string_field(head, "sha"))
            .unwrap_or_default();
        let checks = self
            .list_check_runs_with_required(repository, &head_sha, &required_checks)
            .await?;
        let files = self
            .rest
            .get_paginated(
                &format!("/repos/{repository}/pulls/{number}/files"),
                &format!("github:{}:{}:pr:{}:files", self.host, repository, number),
                RequestClass::Critical,
                20,
            )
            .await
            .map(|values| parse_pull_request_files(&values))?;
        let mut detail = parse_pull_request_json(&pr_json, &self.host, checks, files)?;
        self.augment_detail_from_graphql(&mut detail).await;
        Ok(detail)
    }

    async fn augment_detail_from_graphql(&self, detail: &mut PullRequestDetail) {
        let Ok((owner, repo)) = split_repository(&detail.repository) else {
            return;
        };
        let Ok(query) = build_pull_request_batch_query(&[PullRequestBatchRequest {
            owner,
            repository: repo,
            number: detail.number,
        }]) else {
            return;
        };
        let Ok(data) = self.rest.graphql(&query, json!({})).await else {
            return;
        };
        let Some(pr) = data
            .get("repo0")
            .and_then(|repo| repo.get("pr"))
            .filter(|pr| !pr.is_null())
        else {
            return;
        };
        detail.review_decision = match str_field(pr, "reviewDecision").unwrap_or_default() {
            "APPROVED" => ReviewDecision::Approved,
            "CHANGES_REQUESTED" => ReviewDecision::ChangesRequested,
            "REVIEW_REQUIRED" => ReviewDecision::ReviewRequired,
            _ => detail.review_decision,
        };
        detail.mergeability = match str_field(pr, "mergeable").unwrap_or_default() {
            "MERGEABLE" => Mergeability::Mergeable,
            "CONFLICTING" => Mergeability::Conflicting,
            _ => detail.mergeability,
        };
        if let Some(additions) = u64_field(pr, "additions") {
            detail.additions = additions as u32;
        }
        if let Some(deletions) = u64_field(pr, "deletions") {
            detail.deletions = deletions as u32;
        }
        if let Some(changed_files) = u64_field(pr, "changedFiles") {
            detail.changed_files = changed_files as u32;
        }
    }

    async fn fetch_required_check_names(
        &self,
        repository: &str,
        base_branch: &str,
    ) -> ForgeResult<Vec<String>> {
        let encoded_branch = url_path_segment(base_branch);
        let value = self
            .rest
            .get_json(
                &format!("/repos/{repository}/branches/{encoded_branch}/protection/required_status_checks"),
                RequestClass::Critical,
            )
            .await?;
        let contexts = value
            .get("contexts")
            .and_then(|contexts| contexts.as_array())
            .map(|contexts| {
                contexts
                    .iter()
                    .filter_map(|context| context.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Ok(contexts)
    }

    async fn list_check_runs_with_required(
        &self,
        repository: &str,
        head_sha: &str,
        required_check_names: &[String],
    ) -> ForgeResult<Vec<CheckRun>> {
        validate_repository(repository)?;
        if head_sha.is_empty() {
            return Err(ForgeError::InvalidInput("head sha is empty".into()));
        }
        let value = self
            .rest
            .get_json(
                &format!("/repos/{repository}/commits/{head_sha}/check-runs?per_page=100"),
                RequestClass::Critical,
            )
            .await?;
        let runs = value
            .get("check_runs")
            .and_then(|runs| runs.as_array())
            .ok_or_else(|| {
                ForgeError::MalformedData("github check-runs response missing check_runs".into())
            })?;
        runs.iter()
            .map(|run| parse_check_run(run, required_check_names))
            .collect()
    }
}

#[async_trait]
impl PullRequestProvider for GitHubPullRequestProvider {
    fn pull_request_capabilities(&self) -> CapabilitySet {
        CapabilitySet::github_full()
    }

    async fn get_pull_request(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        self.canonical_detail(repository, number).await
    }

    async fn list_pull_requests(
        &self,
        repository: &str,
        state: PullRequestState,
        cursor: Option<String>,
    ) -> ForgeResult<Page<PullRequestDetail>> {
        validate_repository(repository)?;
        let page = cursor
            .as_deref()
            .unwrap_or("1")
            .parse::<u32>()
            .map_err(|_| ForgeError::InvalidInput("invalid pull request page cursor".into()))?;
        let state_param = match state {
            PullRequestState::Open => "open",
            PullRequestState::Closed | PullRequestState::Merged => "closed",
        };
        let values = self
            .rest
            .get_json(
                &format!("/repos/{repository}/pulls?state={state_param}&per_page=100&page={page}"),
                RequestClass::Background,
            )
            .await?;
        let Some(array) = values.as_array() else {
            return Err(ForgeError::MalformedData(
                "github pull request list was not an array".into(),
            ));
        };
        let mut items = Vec::new();
        for value in array {
            let number = u64_field(value, "number").unwrap_or_default();
            if number == 0 {
                continue;
            }
            let detail = self.canonical_detail(repository, number).await?;
            if state != PullRequestState::Merged || detail.state == PullRequestState::Merged {
                items.push(detail);
            }
        }
        Ok(Page {
            items,
            next_cursor: (array.len() == 100).then(|| (page + 1).to_string()),
        })
    }

    async fn list_review_threads(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<ReviewThread>> {
        let (owner, repo) = split_repository(repository)?;
        let data = self
            .rest
            .graphql(
                build_review_threads_query(),
                json!({"owner": owner, "name": repo, "number": number}),
            )
            .await?;
        parse_review_threads_graphql(&data)
    }

    async fn list_remarks(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<Vec<PullRequestRemark>> {
        validate_repository(repository)?;
        let issue_comments = self
            .rest
            .get_paginated(
                &format!("/repos/{repository}/issues/{number}/comments"),
                &format!(
                    "github:{}:{}:pr:{}:issue-comments",
                    self.host, repository, number
                ),
                RequestClass::Critical,
                10,
            )
            .await?;
        let reviews = self
            .rest
            .get_paginated(
                &format!("/repos/{repository}/pulls/{number}/reviews"),
                &format!("github:{}:{}:pr:{}:reviews", self.host, repository, number),
                RequestClass::Critical,
                10,
            )
            .await?;
        let review_comments = self
            .rest
            .get_paginated(
                &format!("/repos/{repository}/pulls/{number}/comments"),
                &format!(
                    "github:{}:{}:pr:{}:review-comments",
                    self.host, repository, number
                ),
                RequestClass::Critical,
                10,
            )
            .await?;
        let mut remarks = Vec::new();
        remarks.extend(
            issue_comments
                .iter()
                .filter_map(|v| parse_remark(v, RemarkKind::IssueComment)),
        );
        remarks.extend(
            reviews
                .iter()
                .filter_map(|v| parse_remark(v, RemarkKind::Review)),
        );
        remarks.extend(
            review_comments
                .iter()
                .filter_map(|v| parse_remark(v, RemarkKind::ReviewComment)),
        );
        remarks.sort_by_key(|remark| remark.created_at);
        Ok(remarks)
    }

    async fn create_pull_request_comment(
        &self,
        repository: &str,
        number: u64,
        body: &str,
    ) -> ForgeResult<String> {
        validate_repository(repository)?;
        let response = self
            .rest
            .post_json(
                &format!("/repos/{repository}/issues/{number}/comments"),
                &json!({"body": body}),
            )
            .await?;
        response
            .get("id")
            .and_then(|id| {
                id.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| id.as_str().map(str::to_string))
            })
            .ok_or_else(|| ForgeError::MalformedData("github comment response missing id".into()))
    }

    async fn reply_to_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        body: &str,
    ) -> ForgeResult<String> {
        validate_repository(repository)?;
        let comment_id = thread
            .latest_comment()
            .or_else(|| thread.first_comment())
            .and_then(|comment| comment.external_id.parse::<u64>().ok())
            .ok_or_else(|| {
                ForgeError::MalformedData(
                    "review thread does not contain a numeric GitHub comment id for in_reply_to"
                        .into(),
                )
            })?;
        let response = self
            .rest
            .post_json(
                &format!("/repos/{repository}/pulls/{number}/comments"),
                &json!({"body": body, "in_reply_to": comment_id}),
            )
            .await?;
        response
            .get("id")
            .and_then(|id| {
                id.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| id.as_str().map(str::to_string))
            })
            .ok_or_else(|| {
                ForgeError::MalformedData("github review reply response missing id".into())
            })
    }

    async fn resolve_review_thread(
        &self,
        repository: &str,
        number: u64,
        thread: &ReviewThread,
        expected_head_sha: &str,
    ) -> ForgeResult<()> {
        // Canonical-read-always before mutation; resolution is expected-head pinned.
        let detail = self.canonical_detail(repository, number).await?;
        assert_expected_head(&detail.head_sha, expected_head_sha)?;
        let data = self
            .rest
            .graphql(
                build_resolve_review_thread_mutation(),
                json!({"threadId": thread.external_id}),
            )
            .await?;
        let resolved = data
            .get("resolveReviewThread")
            .and_then(|mutation| mutation.get("thread"))
            .and_then(|thread| thread.get("isResolved"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if resolved {
            Ok(())
        } else {
            Err(ForgeError::Transport(
                "github did not confirm review thread resolution".into(),
            ))
        }
    }

    async fn submit_review(
        &self,
        repository: &str,
        number: u64,
        request: &SubmitReviewRequest,
    ) -> ForgeResult<SubmittedReview> {
        let detail = self.canonical_detail(repository, number).await?;
        assert_expected_head(&detail.head_sha, &request.expected_head_sha)?;
        let event = match request.event {
            opensui_forge::ReviewEvent::Comment => "COMMENT",
            opensui_forge::ReviewEvent::Approve => "APPROVE",
            opensui_forge::ReviewEvent::RequestChanges => "REQUEST_CHANGES",
        };
        let comments: Vec<_> = request
            .line_comments
            .iter()
            .map(|comment| {
                json!({
                    "path": comment.path,
                    "line": comment.line,
                    "side": comment.side.clone().unwrap_or_else(|| "RIGHT".into()),
                    "body": comment.body,
                })
            })
            .collect();
        let response = self
            .rest
            .post_json(
                &format!("/repos/{repository}/pulls/{number}/reviews"),
                &json!({
                    "commit_id": request.expected_head_sha,
                    "body": request.body,
                    "event": event,
                    "comments": comments,
                }),
            )
            .await?;
        let id = response
            .get("id")
            .and_then(|id| {
                id.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| id.as_str().map(str::to_string))
            })
            .ok_or_else(|| ForgeError::MalformedData("github review response missing id".into()))?;
        Ok(SubmittedReview {
            id,
            html_url: str_field(&response, "html_url").map(str::to_string),
        })
    }

    async fn list_reviews(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestReviewListing> {
        validate_repository(repository)?;
        const MAX_REVIEW_PAGES: u32 = 100;
        let mut reviews = Vec::new();
        let mut page = 1u32;
        loop {
            let separator = if repository.contains('?') { '&' } else { '?' };
            let _ = separator;
            let path =
                format!("/repos/{repository}/pulls/{number}/reviews?per_page=100&page={page}");
            let (body, headers) = self
                .rest
                .get_json_uncached_with_headers(&path, RequestClass::Critical)
                .await?;
            let Some(array) = body.as_array() else {
                return Err(ForgeError::MalformedData(
                    "github review listing page was not a json array".into(),
                ));
            };
            let count = array.len();
            for value in array {
                let id = str_field(value, "id")
                    .map(str::to_string)
                    .or_else(|| u64_field(value, "id").map(|id| id.to_string()))
                    .ok_or_else(|| {
                        ForgeError::MalformedData("github review listing entry missing id".into())
                    })?;
                let state = match str_field(value, "state").unwrap_or_default() {
                    "APPROVED" => PullRequestReviewState::Approved,
                    "CHANGES_REQUESTED" => PullRequestReviewState::ChangesRequested,
                    "COMMENTED" => PullRequestReviewState::Commented,
                    "DISMISSED" => PullRequestReviewState::Dismissed,
                    "PENDING" => PullRequestReviewState::Pending,
                    _ => PullRequestReviewState::Unknown,
                };
                reviews.push(PullRequestReview {
                    id,
                    author_login: value
                        .get("user")
                        .and_then(|user| str_field(user, "login"))
                        .map(str::to_string),
                    body: str_field(value, "body").unwrap_or_default().to_string(),
                    html_url: str_field(value, "html_url").map(str::to_string),
                    commit_id: str_field(value, "commit_id").map(str::to_string),
                    state,
                });
            }
            let has_next = headers
                .get(reqwest::header::LINK)
                .and_then(|value| value.to_str().ok())
                .map(|link| link.contains("rel=\"next\"") || link.contains("rel=next"))
                .unwrap_or(false);
            if count < 100 || !has_next {
                break;
            }
            page += 1;
            if page > MAX_REVIEW_PAGES {
                return Err(ForgeError::PaginationIncomplete {
                    operation: format!("github pull request reviews {repository}#{number}"),
                    pages: MAX_REVIEW_PAGES,
                });
            }
        }
        Ok(PullRequestReviewListing {
            reviews,
            complete: true,
        })
    }

    async fn authenticated_review_login(&self) -> ForgeResult<Option<String>> {
        let login = self
            .authenticated_login
            .get_or_init(|| async {
                match self
                    .rest
                    .get_json_uncached("/user", RequestClass::Critical)
                    .await
                {
                    Ok(value) => str_field(&value, "login").map(str::to_string),
                    Err(_) => None,
                }
            })
            .await;
        Ok(login.clone())
    }

    async fn merge_pull_request(
        &self,
        repository: &str,
        number: u64,
        request: &MergePullRequestRequest,
    ) -> ForgeResult<MergePullRequestResult> {
        let detail = self.canonical_detail(repository, number).await?;
        assert_expected_head(&detail.head_sha, &request.expected_head_sha)?;

        if request.use_host_auto_merge {
            let node_id = string_field(&detail.raw, "node_id").ok_or_else(|| {
                ForgeError::MalformedData(
                    "github pull request projection missing node_id for auto-merge".into(),
                )
            })?;
            let merge_method = match request.method {
                MergeMethod::Merge => "MERGE",
                MergeMethod::Squash => "SQUASH",
                MergeMethod::Rebase => "REBASE",
            };
            self.rest
                .graphql(
                    build_enable_auto_merge_mutation(),
                    json!({
                        "pullRequestId": node_id,
                        "mergeMethod": merge_method,
                        "expectedHeadOid": request.expected_head_sha,
                    }),
                )
                .await?;
            return Ok(MergePullRequestResult {
                merged: false,
                auto_merge_armed: true,
                sha: None,
                message: "github native auto-merge enabled at expected head".into(),
            });
        }

        let response = self
            .rest
            .put_json(
                &format!("/repos/{repository}/pulls/{number}/merge"),
                &json!({
                    "commit_title": request.commit_title,
                    "commit_message": request.commit_message,
                    "sha": request.expected_head_sha,
                    "merge_method": request.method.as_str(),
                }),
            )
            .await?;
        Ok(MergePullRequestResult {
            merged: response
                .get("merged")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            auto_merge_armed: false,
            sha: string_field(&response, "sha"),
            message: string_field(&response, "message").unwrap_or_else(|| "merge completed".into()),
        })
    }

    async fn list_check_runs(
        &self,
        repository: &str,
        head_sha: &str,
    ) -> ForgeResult<Vec<CheckRun>> {
        self.list_check_runs_with_required(repository, head_sha, &[])
            .await
    }

    async fn fetch_ci_log_tail(
        &self,
        repository: &str,
        check: &CheckRun,
        max_chars: usize,
    ) -> ForgeResult<opensui_forge::CiLogTail> {
        validate_repository(repository)?;
        let ids = extract_actions_ids(check);
        if let Some((_run_id, job_id)) = ids {
            let log = self
                .rest
                .get_text(
                    &format!("/repos/{repository}/actions/jobs/{job_id}/logs"),
                    RequestClass::Critical,
                )
                .await?;
            let truncated = log.chars().count() > max_chars;
            let log_tail = tail_chars(&log, max_chars);
            return Ok(opensui_forge::CiLogTail {
                check_external_id: check.external_id.clone(),
                log_tail,
                truncated,
            });
        }

        if !check.annotations.is_empty() {
            let fallback = check
                .annotations
                .iter()
                .map(|annotation| annotation.message.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(opensui_forge::CiLogTail {
                check_external_id: check.external_id.clone(),
                log_tail: tail_chars(&fallback, max_chars),
                truncated: fallback.len() > max_chars,
            });
        }

        Err(ForgeError::NotFound(format!(
            "actions job id for check `{}`",
            check.name
        )))
    }

    async fn rerun_failed_jobs(
        &self,
        repository: &str,
        failed_checks: &[CheckRun],
    ) -> ForgeResult<opensui_forge::RerunFailedJobsResult> {
        validate_repository(repository)?;
        let groups = group_failed_checks_by_workflow_run(failed_checks);
        if groups.is_empty() {
            return Err(ForgeError::MalformedData(
                "no GitHub Actions workflow run ids could be derived from failed checks".into(),
            ));
        }
        let mut run_ids = Vec::new();
        let mut check_names = Vec::new();
        for (run_id, checks) in groups {
            self.rest
                .post_empty(&format!(
                    "/repos/{repository}/actions/runs/{run_id}/rerun-failed-jobs"
                ))
                .await?;
            run_ids.push(run_id);
            check_names.extend(checks.iter().map(|check| check.name.clone()));
        }
        Ok(opensui_forge::RerunFailedJobsResult {
            workflow_run_ids: run_ids,
            reran_check_names: check_names,
        })
    }
}

pub fn parse_review_threads_graphql(data: &serde_json::Value) -> ForgeResult<Vec<ReviewThread>> {
    let nodes = data
        .get("repository")
        .and_then(|repo| repo.get("pullRequest"))
        .and_then(|pr| pr.get("reviewThreads"))
        .and_then(|threads| threads.get("nodes"))
        .and_then(|nodes| nodes.as_array())
        .ok_or_else(|| {
            ForgeError::MalformedData("github graphql review threads missing nodes".into())
        })?;
    let mut out = Vec::new();
    for node in nodes {
        let comments = node
            .get("comments")
            .and_then(|comments| comments.get("nodes"))
            .and_then(|nodes| nodes.as_array())
            .map(|nodes| {
                nodes
                    .iter()
                    .filter_map(|comment| {
                        let database_id = comment.get("databaseId").and_then(|id| {
                            id.as_u64()
                                .map(|n| n.to_string())
                                .or_else(|| id.as_str().map(str::to_string))
                        })?;
                        let created_at = parse_datetime(str_field(comment, "createdAt"))?;
                        Some(opensui_forge::ReviewComment {
                            external_id: database_id,
                            author: actor(
                                comment.get("author"),
                                str_field(comment, "authorAssociation"),
                            )
                            .unwrap_or_else(|| opensui_forge::ActorIdentity::new("unknown")),
                            body: string_field(comment, "body").unwrap_or_default(),
                            created_at,
                            updated_at: parse_datetime(str_field(comment, "updatedAt")),
                            in_reply_to_id: None,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(ReviewThread {
            external_id: string_field(node, "id").unwrap_or_default(),
            path: string_field(node, "path"),
            line: node
                .get("line")
                .and_then(|line| line.as_u64())
                .map(|v| v as u32),
            side: string_field(node, "side"),
            is_resolved: node
                .get("isResolved")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            is_outdated: node
                .get("isOutdated")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            comments,
        });
    }
    Ok(out)
}

fn parse_remark(value: &serde_json::Value, kind: RemarkKind) -> Option<PullRequestRemark> {
    let id = value.get("id").and_then(|id| {
        id.as_u64()
            .map(|n| n.to_string())
            .or_else(|| id.as_str().map(str::to_string))
    })?;
    let created_at =
        parse_datetime(str_field(value, "created_at").or_else(|| str_field(value, "createdAt")))?;
    Some(PullRequestRemark {
        external_id: id,
        kind,
        author: actor(
            value.get("user").or_else(|| value.get("author")),
            str_field(value, "author_association"),
        )
        .unwrap_or_else(|| opensui_forge::ActorIdentity::new("unknown")),
        body: string_field(value, "body").unwrap_or_default(),
        created_at,
        updated_at: parse_datetime(
            str_field(value, "updated_at").or_else(|| str_field(value, "updatedAt")),
        ),
        thread_id: string_field(value, "pull_request_review_thread_id"),
        in_reply_to_id: value.get("in_reply_to_id").and_then(|id| {
            id.as_u64()
                .map(|n| n.to_string())
                .or_else(|| id.as_str().map(str::to_string))
        }),
    })
}

/// Extract `(workflow_run_id, job_id)` from a GitHub Actions details URL.
/// Supported forms include `/actions/runs/<run>/job/<job>` and `/actions/runs/<run>/jobs/<job>`.
pub fn extract_actions_ids(check: &CheckRun) -> Option<(String, String)> {
    let url = check.details_url.as_ref().or(check.url.as_ref())?;
    let parts: Vec<&str> = url.split('/').filter(|part| !part.is_empty()).collect();
    let run_index = parts.iter().position(|part| *part == "runs")?;
    let run_id = parts.get(run_index + 1)?.to_string();
    let job_index = parts
        .iter()
        .position(|part| *part == "job" || *part == "jobs")?;
    let job_id = parts
        .get(job_index + 1)
        .map(|part| part.split('?').next().unwrap_or(part).to_string())?;
    if run_id.bytes().all(|b| b.is_ascii_digit()) && job_id.bytes().all(|b| b.is_ascii_digit()) {
        Some((run_id, job_id))
    } else {
        None
    }
}

/// Group failed checks by workflow run so `rerun-failed-jobs` is called once per run.
pub fn group_failed_checks_by_workflow_run(checks: &[CheckRun]) -> BTreeMap<String, Vec<CheckRun>> {
    let mut groups: BTreeMap<String, Vec<CheckRun>> = BTreeMap::new();
    for check in checks.iter().filter(|check| check.is_failure()) {
        if let Some((run_id, _job_id)) = extract_actions_ids(check) {
            groups.entry(run_id).or_default().push(check.clone());
        }
    }
    groups
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars()
        .skip(text.chars().count().saturating_sub(max_chars))
        .collect()
}

fn validate_repository(repository: &str) -> ForgeResult<()> {
    split_repository(repository).map(|_| ())
}

fn url_path_segment(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[allow(dead_code)]
fn _issue_comment_type_inference(_: IssueComment) {}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_forge::{CheckConclusion, CheckStatus};

    #[test]
    fn extracts_actions_run_and_job_ids() {
        let check = CheckRun {
            external_id: "1".into(),
            name: "unit".into(),
            workflow_name: Some("CI".into()),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Failure),
            required: true,
            url: None,
            details_url: Some("https://github.com/org/repo/actions/runs/123456/job/789012".into()),
            started_at: None,
            completed_at: None,
            annotations: Vec::new(),
        };
        assert_eq!(
            extract_actions_ids(&check),
            Some(("123456".to_string(), "789012".to_string()))
        );
    }

    #[test]
    fn rerun_failed_jobs_groups_once_per_workflow_run() {
        let mut a = CheckRun {
            external_id: "a".into(),
            name: "unit".into(),
            workflow_name: None,
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Failure),
            required: true,
            url: None,
            details_url: Some("https://github.com/org/repo/actions/runs/111/job/1".into()),
            started_at: None,
            completed_at: None,
            annotations: Vec::new(),
        };
        let mut b = a.clone();
        b.external_id = "b".into();
        b.name = "integration".into();
        b.details_url = Some("https://github.com/org/repo/actions/runs/111/job/2".into());
        let mut c = a.clone();
        c.external_id = "c".into();
        c.name = "lint".into();
        c.details_url = Some("https://github.com/org/repo/actions/runs/222/job/3".into());
        a.details_url = Some("https://github.com/org/repo/actions/runs/111/job/1".into());

        let groups = group_failed_checks_by_workflow_run(&[a, b, c]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups.get("111").unwrap().len(), 2);
        assert_eq!(groups.get("222").unwrap().len(), 1);
    }

    #[test]
    fn parses_graphql_review_threads() {
        let data = json!({
            "repository": {
                "pullRequest": {
                    "reviewThreads": {
                        "nodes": [{
                            "id": "thread-node",
                            "isResolved": false,
                            "isOutdated": false,
                            "path": "src/lib.rs",
                            "line": 42,
                            "side": "RIGHT",
                            "comments": {"nodes": [{
                                "databaseId": 123,
                                "body": "please fix",
                                "createdAt": "2024-01-01T00:00:00Z",
                                "updatedAt": null,
                                "authorAssociation": "MEMBER",
                                "author": {"login": "reviewer"}
                            }]}
                        }]
                    }
                }
            }
        });
        let threads = parse_review_threads_graphql(&data).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].external_id, "thread-node");
        assert_eq!(threads[0].comments[0].external_id, "123");
        assert!(!threads[0].comments[0].author.is_bot);
    }
}
