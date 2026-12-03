use async_trait::async_trait;
use opensui_forge::{
    CapabilitySet, CreateIssueRequest, ForgeError, ForgeResult, IssueComment, IssueDetail,
    IssueStateCategory, IssueTracker, Page, RequestClass,
};
use serde_json::json;

use crate::parse::{
    actor, parse_datetime, parse_required_datetime, str_field, string_field, u64_field,
};
use crate::rest::GitHubRestClient;

#[derive(Clone)]
pub struct GitHubIssueTracker {
    rest: GitHubRestClient,
    host: String,
}

impl GitHubIssueTracker {
    pub fn new(rest: GitHubRestClient, host: impl Into<String>) -> Self {
        Self {
            rest,
            host: host.into(),
        }
    }

    async fn canonical_issue(&self, scope: &str, issue_key: &str) -> ForgeResult<IssueDetail> {
        validate_scope(scope)?;
        validate_issue_key(issue_key)?;
        let value = self
            .rest
            .get_json(
                &format!("/repos/{scope}/issues/{issue_key}"),
                RequestClass::Critical,
            )
            .await?;
        let comments = self
            .rest
            .get_paginated(
                &format!("/repos/{scope}/issues/{issue_key}/comments"),
                &format!(
                    "github:{}:{}:issue:{}:comments",
                    self.host, scope, issue_key
                ),
                RequestClass::Critical,
                10,
            )
            .await
            .unwrap_or_default();
        parse_issue_json(&value, &self.host, scope, &comments)
    }
}

#[async_trait]
impl IssueTracker for GitHubIssueTracker {
    fn issue_tracker_capabilities(&self) -> CapabilitySet {
        CapabilitySet::github_full()
    }

    async fn get_issue(&self, scope: &str, issue_key: &str) -> ForgeResult<IssueDetail> {
        self.canonical_issue(scope, issue_key).await
    }

    async fn list_issues(
        &self,
        scope: &str,
        state: IssueStateCategory,
        cursor: Option<String>,
    ) -> ForgeResult<Page<IssueDetail>> {
        validate_scope(scope)?;
        let page = cursor
            .as_deref()
            .unwrap_or("1")
            .parse::<u32>()
            .map_err(|_| ForgeError::InvalidInput("invalid issue page cursor".into()))?;
        let state_param = match state {
            IssueStateCategory::Open => "open",
            IssueStateCategory::Closed => "closed",
            IssueStateCategory::Unknown => "all",
        };
        let values = self
            .rest
            .get_json(
                &format!("/repos/{scope}/issues?state={state_param}&per_page=100&page={page}"),
                RequestClass::Background,
            )
            .await?;
        let Some(array) = values.as_array() else {
            return Err(ForgeError::MalformedData(
                "github issue list was not an array".into(),
            ));
        };
        let mut items = Vec::new();
        for value in array {
            // GitHub's issues endpoint includes PRs; tracker contracts intentionally skip them.
            if value.get("pull_request").is_some() {
                continue;
            }
            items.push(parse_issue_json(value, &self.host, scope, &[])?);
        }
        Ok(Page {
            items,
            next_cursor: (array.len() == 100).then(|| (page + 1).to_string()),
        })
    }

    async fn create_issue(
        &self,
        scope: &str,
        request: &CreateIssueRequest,
    ) -> ForgeResult<IssueDetail> {
        validate_scope(scope)?;
        let response = self
            .rest
            .post_json(
                &format!("/repos/{scope}/issues"),
                &json!({
                    "title": request.title,
                    "body": request.body,
                    "labels": request.labels,
                    "assignees": request.assignees,
                }),
            )
            .await?;
        let number = u64_field(&response, "number").ok_or_else(|| {
            ForgeError::MalformedData("github create issue response missing number".into())
        })?;
        self.canonical_issue(scope, &number.to_string()).await
    }

    async fn comment_on_issue(
        &self,
        scope: &str,
        issue_key: &str,
        body: &str,
    ) -> ForgeResult<String> {
        validate_scope(scope)?;
        validate_issue_key(issue_key)?;
        let response = self
            .rest
            .post_json(
                &format!("/repos/{scope}/issues/{issue_key}/comments"),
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
            .ok_or_else(|| {
                ForgeError::MalformedData("github issue comment response missing id".into())
            })
    }

    async fn set_issue_state(
        &self,
        scope: &str,
        issue_key: &str,
        state_name: &str,
    ) -> ForgeResult<IssueDetail> {
        validate_scope(scope)?;
        validate_issue_key(issue_key)?;
        let state = match state_name.to_ascii_lowercase().as_str() {
            "open" | "reopened" => "open",
            "closed" | "done" | "completed" => "closed",
            other => {
                return Err(ForgeError::InvalidInput(format!(
                    "github issue state `{other}` is not one of open/closed"
                )))
            }
        };
        self.rest
            .patch_json(
                &format!("/repos/{scope}/issues/{issue_key}"),
                &json!({"state": state}),
            )
            .await?;
        self.canonical_issue(scope, issue_key).await
    }
}

pub fn parse_issue_json(
    value: &serde_json::Value,
    host: &str,
    scope: &str,
    comment_values: &[serde_json::Value],
) -> ForgeResult<IssueDetail> {
    let number = u64_field(value, "number")
        .ok_or_else(|| ForgeError::MalformedData("github issue missing number".into()))?;
    let state_name = string_field(value, "state");
    let state_category = match state_name.as_deref().unwrap_or_default() {
        "open" => IssueStateCategory::Open,
        "closed" => IssueStateCategory::Closed,
        _ => IssueStateCategory::Unknown,
    };
    let labels = value
        .get("labels")
        .and_then(|labels| labels.as_array())
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| {
                    label
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| string_field(label, "name"))
                })
                .collect()
        })
        .unwrap_or_default();
    let assignees = value
        .get("assignees")
        .and_then(|assignees| assignees.as_array())
        .map(|assignees| {
            assignees
                .iter()
                .filter_map(|assignee| string_field(assignee, "login"))
                .collect()
        })
        .unwrap_or_default();
    let comments = comment_values
        .iter()
        .filter_map(|comment| {
            Some(IssueComment {
                external_id: comment.get("id").and_then(|id| {
                    id.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| id.as_str().map(str::to_string))
                })?,
                author: actor(
                    comment.get("user"),
                    str_field(comment, "author_association"),
                )
                .unwrap_or_else(|| opensui_forge::ActorIdentity::new("unknown")),
                body: string_field(comment, "body").unwrap_or_default(),
                created_at: parse_datetime(str_field(comment, "created_at"))?,
                updated_at: parse_datetime(str_field(comment, "updated_at")),
            })
        })
        .collect();
    Ok(IssueDetail {
        provider: "github".into(),
        host: host.into(),
        scope: scope.into(),
        issue_key: number.to_string(),
        display_key: format!("#{number}"),
        url: string_field(value, "html_url").unwrap_or_default(),
        title: string_field(value, "title").unwrap_or_default(),
        body: string_field(value, "body").unwrap_or_default(),
        author: actor(value.get("user"), str_field(value, "author_association")),
        state_category,
        state_name,
        labels,
        assignees,
        comments,
        linked_pull_requests: Vec::new(),
        updated_at: parse_required_datetime(str_field(value, "updated_at"), "issue")?,
        raw: value.clone(),
    })
}

fn validate_scope(scope: &str) -> ForgeResult<()> {
    crate::graphql::split_repository(scope).map(|_| ())
}

fn validate_issue_key(issue_key: &str) -> ForgeResult<()> {
    if !issue_key.is_empty() && issue_key.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err(ForgeError::InvalidInput(
            "github issue key must be a numeric issue number".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_issue_and_comments_without_pr_confusion() {
        let issue = json!({
            "number": 7,
            "html_url": "https://github.com/org/repo/issues/7",
            "title": "Bug",
            "body": "body",
            "state": "open",
            "updated_at": "2024-01-01T00:00:00Z",
            "labels": [{"name":"bug"}],
            "assignees": [{"login":"octocat"}],
            "user": {"login":"author", "type":"User"}
        });
        let comments = vec![json!({
            "id": 99,
            "body": "comment",
            "created_at": "2024-01-01T00:01:00Z",
            "updated_at": null,
            "user": {"login":"commenter", "type":"User"}
        })];
        let parsed = parse_issue_json(&issue, "github.com", "org/repo", &comments).unwrap();
        assert_eq!(parsed.issue_key, "7");
        assert_eq!(parsed.display_key, "#7");
        assert_eq!(parsed.comments.len(), 1);
        assert_eq!(parsed.labels, vec!["bug"]);
    }
}
