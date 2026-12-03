use chrono::{DateTime, Utc};
use opensui_forge::{
    ForgeEventFacts, ForgeObjectKind, ForgeResult, VerifiedWebhook, WebhookRequest, WebhookVerifier,
};

use crate::parse::{actor, parse_datetime, string_field, u64_field};

/// Verify a GitHub `X-Hub-Signature-256` webhook over the exact raw body.
/// The endpoint integration should pass the provider timestamp header when configured.
/// Use `verify_github_webhook_allowing_missing_timestamp` only behind durable replay dedupe.
pub fn verify_github_webhook(
    secret: &str,
    delivery_id: &str,
    signature: Option<&str>,
    timestamp: Option<&str>,
    body: &[u8],
    now: DateTime<Utc>,
) -> ForgeResult<VerifiedWebhook> {
    WebhookVerifier::github(secret)?.verify(
        &WebhookRequest::new(delivery_id, signature, timestamp, body),
        now,
    )
}

/// Header-oriented verification entrypoint. Missing `X-GitHub-Delivery` is rejected;
/// callers must not substitute random UUIDs because that would defeat replay dedupe.
pub fn verify_github_webhook_headers(
    secret: &str,
    delivery_id: Option<&str>,
    signature: Option<&str>,
    timestamp: Option<&str>,
    body: &[u8],
    now: DateTime<Utc>,
) -> ForgeResult<VerifiedWebhook> {
    WebhookVerifier::github(secret)?.verify(
        &WebhookRequest::from_headers(delivery_id, signature, timestamp, body)?,
        now,
    )
}

pub fn verify_github_webhook_allowing_missing_timestamp(
    secret: &str,
    delivery_id: &str,
    signature: Option<&str>,
    timestamp: Option<&str>,
    body: &[u8],
    now: DateTime<Utc>,
) -> ForgeResult<VerifiedWebhook> {
    WebhookVerifier::github(secret)?
        .allow_missing_timestamp()
        .verify(
            &WebhookRequest::new(delivery_id, signature, timestamp, body),
            now,
        )
}

/// Normalize GitHub webhook JSON into provider-neutral facts. The payload is preserved as
/// untrusted data; no field in it is treated as authoritative state for writes.
pub fn normalize_github_webhook(
    event_type: &str,
    delivery_id: &str,
    payload: serde_json::Value,
    host: Option<&str>,
) -> ForgeResult<ForgeEventFacts> {
    let repository = payload
        .get("repository")
        .and_then(|repo| string_field(repo, "full_name"));
    let action = string_field(&payload, "action");
    let sender_association = first_string(
        &payload,
        &[
            "/comment/author_association",
            "/issue/author_association",
            "/pull_request/author_association",
            "/review/author_association",
        ],
    );
    let sender = actor(payload.get("sender"), sender_association.as_deref());
    let occurred_at = first_present_string(&[
        payload.get("updated_at"),
        payload.get("created_at"),
        payload.pointer("/comment/created_at"),
        payload.pointer("/review/submitted_at"),
        payload.pointer("/check_run/completed_at"),
        payload.pointer("/workflow_run/updated_at"),
    ])
    .and_then(|value| parse_datetime(Some(value.as_str())));

    let object_kind: ForgeObjectKind;
    let mut object_key = None;
    let mut caused_object_ids = Vec::new();
    let mut coalesce_key = None;

    match event_type {
        "issues" => {
            object_kind = ForgeObjectKind::Issue;
            if let Some(issue) = payload.get("issue") {
                object_key = issue_object_key(repository.as_deref(), issue);
                push_object_ids(&mut caused_object_ids, issue);
            }
        }
        "issue_comment" => {
            object_kind = ForgeObjectKind::Comment;
            if let Some(issue) = payload.get("issue") {
                object_key = issue_object_key(repository.as_deref(), issue);
                if let (Some(repo), Some(number)) =
                    (repository.as_deref(), u64_field(issue, "number"))
                {
                    let kind = if issue.get("pull_request").is_some() {
                        "pr"
                    } else {
                        "issue"
                    };
                    coalesce_key = Some(format!("github:{repo}:{kind}:{number}:comments"));
                }
            }
            if let Some(comment) = payload.get("comment") {
                push_object_ids(&mut caused_object_ids, comment);
            }
        }
        "pull_request" => {
            object_kind = ForgeObjectKind::PullRequest;
            if let Some(pr) = payload.get("pull_request") {
                object_key = pr_object_key(repository.as_deref(), pr);
                push_object_ids(&mut caused_object_ids, pr);
                if let (Some(repo), Some(number)) = (repository.as_deref(), u64_field(pr, "number"))
                {
                    coalesce_key = Some(format!("github:{repo}:pr:{number}:lifecycle"));
                }
            }
        }
        "pull_request_review" => {
            object_kind = ForgeObjectKind::Review;
            if let Some(pr) = payload.get("pull_request") {
                object_key = pr_object_key(repository.as_deref(), pr);
                if let (Some(repo), Some(number)) = (repository.as_deref(), u64_field(pr, "number"))
                {
                    coalesce_key = Some(format!("github:{repo}:pr:{number}:reviews"));
                }
            }
            if let Some(review) = payload.get("review") {
                push_object_ids(&mut caused_object_ids, review);
            }
        }
        "pull_request_review_comment" => {
            object_kind = ForgeObjectKind::ReviewThread;
            if let Some(pr) = payload.get("pull_request") {
                object_key = pr_object_key(repository.as_deref(), pr);
                if let (Some(repo), Some(number)) = (repository.as_deref(), u64_field(pr, "number"))
                {
                    coalesce_key = Some(format!("github:{repo}:pr:{number}:review-comments"));
                }
            }
            if let Some(comment) = payload.get("comment") {
                push_object_ids(&mut caused_object_ids, comment);
                if let Some(thread_id) = string_field(comment, "pull_request_review_thread_id") {
                    caused_object_ids.push(thread_id);
                }
            }
        }
        "check_run" => {
            object_kind = ForgeObjectKind::CheckRun;
            if let Some(check_run) = payload.get("check_run") {
                push_object_ids(&mut caused_object_ids, check_run);
                object_key = first_pr_key(repository.as_deref(), check_run.get("pull_requests"))
                    .or_else(|| string_field(check_run, "id"));
                if let (Some(repo), Some(number)) = (
                    repository.as_deref(),
                    check_run
                        .get("pull_requests")
                        .and_then(|prs| prs.as_array())
                        .and_then(|prs| prs.first())
                        .and_then(|pr| u64_field(pr, "number")),
                ) {
                    coalesce_key = Some(format!("github:{repo}:pr:{number}:ci"));
                }
            }
        }
        "check_suite" => {
            object_kind = ForgeObjectKind::CheckSuite;
            if let Some(suite) = payload.get("check_suite") {
                push_object_ids(&mut caused_object_ids, suite);
                object_key = first_pr_key(repository.as_deref(), suite.get("pull_requests"))
                    .or_else(|| string_field(suite, "id"));
            }
        }
        "workflow_run" => {
            object_kind = ForgeObjectKind::WorkflowRun;
            if let Some(run) = payload.get("workflow_run") {
                push_object_ids(&mut caused_object_ids, run);
                object_key = first_pr_key(repository.as_deref(), run.get("pull_requests"))
                    .or_else(|| string_field(run, "id"));
            }
        }
        "push" => {
            object_kind = ForgeObjectKind::Push;
            object_key = repository.as_ref().and_then(|repo| {
                string_field(&payload, "after").map(|sha| format!("{repo}@{sha}"))
            });
            if let Some(head) = payload.get("head_commit") {
                push_object_ids(&mut caused_object_ids, head);
            }
        }
        _ => {
            object_kind = ForgeObjectKind::External;
            object_key = repository.clone();
        }
    }

    let semantic_event_key = Some(format!(
        "github:{}:{}:{}:{}",
        event_type,
        action.clone().unwrap_or_else(|| "none".into()),
        repository.clone().unwrap_or_else(|| "unknown".into()),
        object_key.clone().unwrap_or_else(|| delivery_id.into())
    ));

    Ok(ForgeEventFacts {
        provider: "github".into(),
        event_type: event_type.into(),
        delivery_id: delivery_id.into(),
        action,
        host: host
            .map(str::to_string)
            .or_else(|| Some("github.com".into())),
        repository,
        object_kind,
        object_key,
        actor: sender,
        caused_object_ids,
        occurred_at,
        semantic_event_key,
        coalesce_key,
        payload,
    })
}

fn first_string(payload: &serde_json::Value, pointers: &[&str]) -> Option<String> {
    pointers.iter().find_map(|pointer| {
        payload
            .pointer(pointer)
            .and_then(|value| value.as_str())
            .map(str::to_string)
    })
}

fn first_present_string(values: &[Option<&serde_json::Value>]) -> Option<String> {
    values
        .iter()
        .flatten()
        .find_map(|value| value.as_str().map(str::to_string))
}

fn issue_object_key(repository: Option<&str>, issue: &serde_json::Value) -> Option<String> {
    let number = u64_field(issue, "number")?;
    Some(format!("{}#{}", repository.unwrap_or("unknown"), number))
}

fn pr_object_key(repository: Option<&str>, pr: &serde_json::Value) -> Option<String> {
    let number = u64_field(pr, "number")?;
    Some(format!("{}#{}", repository.unwrap_or("unknown"), number))
}

fn first_pr_key(
    repository: Option<&str>,
    pull_requests: Option<&serde_json::Value>,
) -> Option<String> {
    pull_requests?
        .as_array()?
        .first()
        .and_then(|pr| pr_object_key(repository, pr))
}

fn push_object_ids(out: &mut Vec<String>, object: &serde_json::Value) {
    if let Some(id) = object.get("id").and_then(|id| {
        id.as_u64()
            .map(|n| n.to_string())
            .or_else(|| id.as_str().map(str::to_string))
    }) {
        out.push(id);
    }
    if let Some(node_id) = string_field(object, "node_id") {
        out.push(node_id);
    }
    if let Some(sha) = string_field(object, "id").filter(|id| id.len() >= 32) {
        out.push(sha);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_forge::github_signature_hex;
    use serde_json::json;

    #[test]
    fn normalizes_issue_comment_into_pr_comment_coalesce_facts() {
        let payload = json!({
            "action": "created",
            "repository": {"full_name": "org/repo"},
            "sender": {"login": "octocat", "type": "User"},
            "issue": {"number": 42, "id": 100, "node_id": "I_1", "pull_request": {}},
            "comment": {"id": 200, "node_id": "C_1", "created_at": "2024-01-01T00:00:00Z"}
        });
        let facts = normalize_github_webhook("issue_comment", "delivery-1", payload, None).unwrap();
        assert_eq!(facts.object_kind, ForgeObjectKind::Comment);
        assert_eq!(facts.object_key.as_deref(), Some("org/repo#42"));
        assert_eq!(
            facts.coalesce_key.as_deref(),
            Some("github:org/repo:pr:42:comments")
        );
        assert!(facts.caused_object_ids.contains(&"200".to_string()));
        assert!(facts.caused_object_ids.contains(&"C_1".to_string()));
        assert_eq!(facts.actor.unwrap().login, "octocat");
    }

    #[test]
    fn normalizes_check_run_to_pr_ci_coalesce_key() {
        let payload = json!({
            "action": "completed",
            "repository": {"full_name": "org/repo"},
            "sender": {"login": "github-actions[bot]", "type": "Bot"},
            "check_run": {"id": 300, "node_id": "CR_1", "pull_requests": [{"number": 42}]}
        });
        let facts = normalize_github_webhook("check_run", "delivery-2", payload, None).unwrap();
        assert_eq!(facts.object_kind, ForgeObjectKind::CheckRun);
        assert_eq!(facts.object_key.as_deref(), Some("org/repo#42"));
        assert_eq!(
            facts.coalesce_key.as_deref(),
            Some("github:org/repo:pr:42:ci")
        );
        assert!(facts.actor.unwrap().is_bot);
    }

    #[test]
    fn verifies_github_hmac_over_raw_body() {
        let secret = "webhook-secret-123";
        let body = br#"{"action":"opened"}"#;
        let signature = github_signature_hex(secret.as_bytes(), body).unwrap();
        let now = Utc::now();
        verify_github_webhook(
            secret,
            "delivery-1",
            Some(&signature),
            Some(&now.timestamp().to_string()),
            body,
            now,
        )
        .unwrap();
    }
}
