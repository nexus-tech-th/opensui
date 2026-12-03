use chrono::{DateTime, Utc};
use opensui_forge::{
    ActorIdentity, AuthorAssociation, CheckAnnotation, CheckConclusion, CheckRun, CheckStatus,
    ForgeError, ForgeResult, Mergeability, PullRequestDetail, PullRequestFile, PullRequestState,
    ReviewDecision,
};

pub fn str_field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(|field| field.as_str())
}

pub fn string_field(value: &serde_json::Value, key: &str) -> Option<String> {
    str_field(value, key).map(str::to_string)
}

pub fn required_string(value: &serde_json::Value, key: &str, context: &str) -> ForgeResult<String> {
    string_field(value, key).ok_or_else(|| {
        ForgeError::MalformedData(format!(
            "github {context} response missing string field `{key}`"
        ))
    })
}

pub fn u64_field(value: &serde_json::Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|field| field.as_u64())
}

pub fn bool_field(value: &serde_json::Value, key: &str) -> Option<bool> {
    value.get(key).and_then(|field| field.as_bool())
}

pub fn parse_datetime(raw: Option<&str>) -> Option<DateTime<Utc>> {
    raw.and_then(|value| {
        DateTime::parse_from_rfc3339(value)
            .map(|dt| dt.with_timezone(&Utc))
            .ok()
    })
}

pub fn parse_required_datetime(raw: Option<&str>, context: &str) -> ForgeResult<DateTime<Utc>> {
    parse_datetime(raw).ok_or_else(|| {
        ForgeError::MalformedData(format!(
            "github {context} response missing/invalid timestamp"
        ))
    })
}

pub fn actor(
    value: Option<&serde_json::Value>,
    association: Option<&str>,
) -> Option<ActorIdentity> {
    let value = value?;
    let login = str_field(value, "login")?;
    let actor_type = str_field(value, "type").unwrap_or_default();
    Some(ActorIdentity {
        login: login.to_string(),
        is_bot: actor_type.eq_ignore_ascii_case("bot") || login.ends_with("[bot]"),
        association: association
            .map(AuthorAssociation::from_provider_str)
            .unwrap_or(AuthorAssociation::Unknown),
    })
}

pub fn parse_pr_state(value: &serde_json::Value) -> PullRequestState {
    if bool_field(value, "merged") == Some(true)
        || value.get("merged_at").is_some_and(|v| !v.is_null())
    {
        PullRequestState::Merged
    } else if str_field(value, "state").is_some_and(|state| state.eq_ignore_ascii_case("closed")) {
        PullRequestState::Closed
    } else {
        PullRequestState::Open
    }
}

pub fn parse_mergeability(value: &serde_json::Value) -> Mergeability {
    if str_field(value, "mergeable_state").is_some_and(|state| state.eq_ignore_ascii_case("dirty"))
    {
        return Mergeability::Conflicting;
    }
    match bool_field(value, "mergeable") {
        Some(true) => Mergeability::Mergeable,
        Some(false) => Mergeability::Conflicting,
        None => Mergeability::Unknown,
    }
}

pub fn parse_check_status(value: Option<&str>) -> CheckStatus {
    match value.unwrap_or_default().to_ascii_lowercase().as_str() {
        "queued" => CheckStatus::Queued,
        "in_progress" => CheckStatus::InProgress,
        "pending" => CheckStatus::Pending,
        "completed" => CheckStatus::Completed,
        _ => CheckStatus::Unknown,
    }
}

pub fn parse_check_conclusion(value: Option<&str>) -> Option<CheckConclusion> {
    match value?.to_ascii_lowercase().as_str() {
        "success" => Some(CheckConclusion::Success),
        "failure" => Some(CheckConclusion::Failure),
        "cancelled" => Some(CheckConclusion::Cancelled),
        "timed_out" => Some(CheckConclusion::TimedOut),
        "action_required" => Some(CheckConclusion::ActionRequired),
        "neutral" => Some(CheckConclusion::Neutral),
        "skipped" => Some(CheckConclusion::Skipped),
        _ => Some(CheckConclusion::Unknown),
    }
}

pub fn parse_check_run(
    value: &serde_json::Value,
    required_check_names: &[String],
) -> ForgeResult<CheckRun> {
    let name = required_string(value, "name", "check_run")?;
    let external_id = value
        .get("id")
        .and_then(|id| {
            id.as_u64()
                .map(|n| n.to_string())
                .or_else(|| id.as_str().map(str::to_string))
        })
        .or_else(|| string_field(value, "node_id"))
        .unwrap_or_else(|| name.clone());
    Ok(CheckRun {
        external_id,
        name: name.clone(),
        workflow_name: string_field(value, "workflow_name").or_else(|| {
            value
                .get("workflow")
                .and_then(|workflow| string_field(workflow, "name"))
        }),
        status: parse_check_status(str_field(value, "status")),
        conclusion: parse_check_conclusion(str_field(value, "conclusion")),
        required: required_check_names
            .iter()
            .any(|required| required == &name),
        url: string_field(value, "html_url").or_else(|| string_field(value, "url")),
        details_url: string_field(value, "details_url"),
        started_at: parse_datetime(str_field(value, "started_at")),
        completed_at: parse_datetime(str_field(value, "completed_at")),
        annotations: parse_annotations(value.get("output")),
    })
}

fn parse_annotations(output: Option<&serde_json::Value>) -> Vec<CheckAnnotation> {
    let mut annotations = Vec::new();
    let Some(output) = output else {
        return annotations;
    };
    if let Some(array) = output.get("annotations").and_then(|value| value.as_array()) {
        for item in array {
            annotations.push(CheckAnnotation {
                path: string_field(item, "path"),
                line: item
                    .get("start_line")
                    .and_then(|value| value.as_u64())
                    .map(|v| v as u32),
                end_line: item
                    .get("end_line")
                    .and_then(|value| value.as_u64())
                    .map(|v| v as u32),
                level: string_field(item, "annotation_level"),
                message: string_field(item, "message").unwrap_or_default(),
            });
        }
    }
    if annotations.is_empty() {
        if let Some(summary) = string_field(output, "summary") {
            if !summary.trim().is_empty() {
                annotations.push(CheckAnnotation {
                    path: None,
                    line: None,
                    end_line: None,
                    level: Some("summary".into()),
                    message: summary,
                });
            }
        }
    }
    annotations
}

pub fn parse_pull_request_files(values: &[serde_json::Value]) -> Vec<PullRequestFile> {
    values
        .iter()
        .filter_map(|value| {
            Some(PullRequestFile {
                path: string_field(value, "filename")?,
                additions: value.get("additions").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                deletions: value.get("deletions").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                status: string_field(value, "status"),
            })
        })
        .collect()
}

pub fn parse_pull_request_json(
    value: &serde_json::Value,
    host: &str,
    checks: Vec<CheckRun>,
    files: Vec<PullRequestFile>,
) -> ForgeResult<PullRequestDetail> {
    let repository = value
        .get("base")
        .and_then(|base| base.get("repo"))
        .and_then(|repo| string_field(repo, "full_name"))
        .or_else(|| {
            value
                .get("head")
                .and_then(|head| head.get("repo"))
                .and_then(|repo| string_field(repo, "full_name"))
        })
        .ok_or_else(|| {
            ForgeError::MalformedData("github pull request missing repository".into())
        })?;
    let number = u64_field(value, "number")
        .ok_or_else(|| ForgeError::MalformedData("github pull request missing number".into()))?;
    let head_sha = value
        .get("head")
        .and_then(|head| string_field(head, "sha"))
        .ok_or_else(|| ForgeError::MalformedData("github pull request missing head sha".into()))?;
    let labels = value
        .get("labels")
        .and_then(|labels| labels.as_array())
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| string_field(label, "name"))
                .collect()
        })
        .unwrap_or_default();
    let reviewers = value
        .get("requested_reviewers")
        .and_then(|items| items.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| string_field(item, "login"))
                .collect()
        })
        .unwrap_or_default();
    let review_decision = match str_field(value, "review_decision")
        .or_else(|| str_field(value, "reviewDecision"))
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "approved" => ReviewDecision::Approved,
        "changes_requested" => ReviewDecision::ChangesRequested,
        "review_required" => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::Unknown,
    };

    Ok(PullRequestDetail {
        provider: "github".into(),
        host: host.into(),
        repository,
        number,
        url: string_field(value, "html_url").unwrap_or_default(),
        title: string_field(value, "title").unwrap_or_default(),
        body: string_field(value, "body").unwrap_or_default(),
        author: actor(value.get("user"), str_field(value, "author_association")),
        head_branch: value
            .get("head")
            .and_then(|head| string_field(head, "ref"))
            .unwrap_or_default(),
        base_branch: value
            .get("base")
            .and_then(|base| string_field(base, "ref"))
            .unwrap_or_default(),
        head_sha,
        state: parse_pr_state(value),
        is_draft: bool_field(value, "draft").unwrap_or(false),
        mergeability: parse_mergeability(value),
        rebase_required: str_field(value, "mergeable_state")
            .map(|state| matches!(state, "behind" | "dirty")),
        review_decision,
        checks,
        labels,
        reviewers,
        additions: u64_field(value, "additions").unwrap_or(0) as u32,
        deletions: u64_field(value, "deletions").unwrap_or(0) as u32,
        changed_files: u64_field(value, "changed_files").unwrap_or(files.len() as u64) as u32,
        files,
        updated_at: parse_required_datetime(str_field(value, "updated_at"), "pull_request")?,
        merged_at: parse_datetime(str_field(value, "merged_at")),
        closed_at: parse_datetime(str_field(value, "closed_at")),
        merge_commit_sha: string_field(value, "merge_commit_sha"),
        merge_queue_removal_id: value
            .get("merge_queue_removal")
            .and_then(|removal| string_field(removal, "id")),
        raw: value.clone(),
    })
}
