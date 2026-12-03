pub mod adapter;
pub mod auth;
pub mod checks;
pub mod error;
pub mod gh_cli;
pub mod graphql;
pub mod issue;
pub mod parse;
pub mod pull_request;
pub mod rest;
pub mod stack;
pub mod webhooks;

pub use adapter::GitHubForgeAdapter;
pub use auth::GitHubCredential;
pub use checks::{extract_actions_ids, group_failed_checks_by_workflow_run};
pub use error::GitHubError;
pub use gh_cli::GhCli;
pub use graphql::{
    build_enable_auto_merge_mutation, build_pull_request_batch_query,
    build_resolve_review_thread_mutation, build_review_threads_query, split_repository,
    PullRequestBatchRequest,
};
pub use issue::{parse_issue_json, GitHubIssueTracker};
pub use pull_request::{parse_review_threads_graphql, GitHubPullRequestProvider};
pub use rest::{GitHubRestClient, GITHUB_API_BASE, USER_AGENT_VALUE};
pub use stack::{
    derive_stacked_prs, partial_stack_failure_report, validate_expected_stack_heads, DerivedStack,
    DerivedStackLayer, PartialStackFailureReport, PullRequestBranchLink, StackMutationPlan,
};
pub use webhooks::{
    normalize_github_webhook, verify_github_webhook,
    verify_github_webhook_allowing_missing_timestamp, verify_github_webhook_headers,
};
