use opensui_forge::{ForgeError, ForgeResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestBatchRequest {
    pub owner: String,
    pub repository: String,
    pub number: u64,
}

/// Build a deterministic aliased GraphQL batch query for multiple PR summaries. Inputs are
/// validated and JSON string-escaped; aliases are generated locally (`pr0`, `pr1`, ...),
/// so owner/repo/number text can never alter query structure.
pub fn build_pull_request_batch_query(
    requests: &[PullRequestBatchRequest],
) -> ForgeResult<String> {
    if requests.is_empty() {
        return Err(ForgeError::InvalidInput(
            "pull request GraphQL batch must contain at least one request".into(),
        ));
    }
    if requests.len() > 50 {
        return Err(ForgeError::InvalidInput(
            "pull request GraphQL batch exceeds 50 aliases".into(),
        ));
    }

    let mut query = String::from("query OpenSuiPullRequestBatch {\n");
    for (index, request) in requests.iter().enumerate() {
        validate_github_name(&request.owner, "owner")?;
        validate_github_name(&request.repository, "repository")?;
        let owner = json_string(&request.owner);
        let repo = json_string(&request.repository);
        query.push_str(&format!(
            "  repo{index}: repository(owner: {owner}, name: {repo}) {{\n\
             \x20   pr: pullRequest(number: {}) {{\n\
             \x20     id number title url state isDraft merged mergeable reviewDecision headRefOid headRefName baseRefName\n\
             \x20     additions deletions changedFiles updatedAt mergedAt closedAt\n\
             \x20     author {{ login }}\n\
             \x20     labels(first: 50) {{ nodes {{ name }} }}\n\
             \x20   }}\n\
             \x20 }}\n",
            request.number
        ));
    }
    query.push_str("}\n");
    Ok(query)
}

pub fn build_review_threads_query() -> &'static str {
    r#"query OpenSuiReviewThreads($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      id
      reviewThreads(first: 100) {
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          side
          comments(first: 100) {
            nodes {
              databaseId
              body
              createdAt
              updatedAt
              authorAssociation
              author { login }
            }
          }
        }
      }
    }
  }
}"#
}

pub fn build_resolve_review_thread_mutation() -> &'static str {
    r#"mutation OpenSuiResolveReviewThread($threadId: ID!) {
  resolveReviewThread(input: {threadId: $threadId}) {
    thread { id isResolved }
  }
}"#
}

pub fn build_enable_auto_merge_mutation() -> &'static str {
    r#"mutation OpenSuiEnableAutoMerge($pullRequestId: ID!, $mergeMethod: PullRequestMergeMethod!, $expectedHeadOid: GitObjectID!) {
  enablePullRequestAutoMerge(input: {
    pullRequestId: $pullRequestId,
    mergeMethod: $mergeMethod,
    expectedHeadOid: $expectedHeadOid
  }) {
    pullRequest { id autoMergeRequest { enabledAt } }
  }
}"#
}

fn validate_github_name(value: &str, field: &str) -> ForgeResult<()> {
    let valid = !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if valid {
        Ok(())
    } else {
        Err(ForgeError::InvalidInput(format!(
            "github {field} contains invalid characters"
        )))
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

pub fn split_repository(repository: &str) -> ForgeResult<(String, String)> {
    let mut parts = repository.split('/');
    let owner = parts.next().unwrap_or_default();
    let repo = parts.next().unwrap_or_default();
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return Err(ForgeError::InvalidInput(format!(
            "repository must be owner/repo, got `{repository}`"
        )));
    }
    validate_github_name(owner, "owner")?;
    validate_github_name(repo, "repository")?;
    Ok((owner.to_string(), repo.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_query_aliases_multiple_prs_without_injection() {
        let query = build_pull_request_batch_query(&[
            PullRequestBatchRequest {
                owner: "org".into(),
                repository: "repo".into(),
                number: 42,
            },
            PullRequestBatchRequest {
                owner: "org".into(),
                repository: "repo".into(),
                number: 43,
            },
        ])
        .unwrap();
        assert!(query.contains("repo0: repository"));
        assert!(query.contains("repo1: repository"));
        assert!(query.contains("pullRequest(number: 42)"));
        assert!(query.contains("reviewDecision"));

        assert!(build_pull_request_batch_query(&[PullRequestBatchRequest {
            owner: "bad\"}".into(),
            repository: "repo".into(),
            number: 1,
        }])
        .is_err());
    }

    #[test]
    fn repository_split_validation() {
        assert_eq!(
            split_repository("org/repo").unwrap(),
            ("org".to_string(), "repo".to_string())
        );
        assert!(split_repository("org/repo/extra").is_err());
    }
}
