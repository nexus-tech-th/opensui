use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Neutral capability advertisement for a forge or tracker implementation.
/// Orchestrators must branch on these flags instead of assuming provider-specific behavior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CapabilitySet {
    pub pull_requests: bool,
    pub issues: bool,
    pub checks: bool,
    pub check_annotations: bool,
    pub ci_log_tail: bool,
    pub ci_rerun_failed_jobs: bool,
    pub review_threads: bool,
    pub review_thread_resolution: bool,
    pub merge: bool,
    pub auto_merge: bool,
    pub merge_queue: bool,
    pub draft_pull_requests: bool,
    pub stacked_pull_requests: bool,
    pub webhooks: bool,
    pub graphql_batching: bool,
    pub etag_conditional_reads: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, bool>,
}

impl CapabilitySet {
    pub fn none() -> Self {
        Self {
            pull_requests: false,
            issues: false,
            checks: false,
            check_annotations: false,
            ci_log_tail: false,
            ci_rerun_failed_jobs: false,
            review_threads: false,
            review_thread_resolution: false,
            merge: false,
            auto_merge: false,
            merge_queue: false,
            draft_pull_requests: false,
            stacked_pull_requests: false,
            webhooks: false,
            graphql_batching: false,
            etag_conditional_reads: false,
            extensions: BTreeMap::new(),
        }
    }

    pub fn github_full() -> Self {
        Self {
            pull_requests: true,
            issues: true,
            checks: true,
            check_annotations: true,
            ci_log_tail: true,
            ci_rerun_failed_jobs: true,
            review_threads: true,
            review_thread_resolution: true,
            merge: true,
            auto_merge: true,
            merge_queue: true,
            draft_pull_requests: true,
            stacked_pull_requests: true,
            webhooks: true,
            graphql_batching: true,
            etag_conditional_reads: true,
            extensions: BTreeMap::new(),
        }
    }
}

impl Default for CapabilitySet {
    fn default() -> Self {
        Self::none()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorAssociation {
    Owner,
    Member,
    Collaborator,
    Contributor,
    FirstTimeContributor,
    FirstTimer,
    Mannequin,
    None,
    #[default]
    Unknown,
}

impl AuthorAssociation {
    pub fn has_write_authority(self) -> bool {
        matches!(self, Self::Owner | Self::Member | Self::Collaborator)
    }

    pub fn from_provider_str(value: &str) -> Self {
        match value.to_ascii_uppercase().as_str() {
            "OWNER" => Self::Owner,
            "MEMBER" => Self::Member,
            "COLLABORATOR" => Self::Collaborator,
            "CONTRIBUTOR" => Self::Contributor,
            "FIRST_TIME_CONTRIBUTOR" => Self::FirstTimeContributor,
            "FIRST_TIMER" => Self::FirstTimer,
            "MANNEQUIN" => Self::Mannequin,
            "NONE" => Self::None,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorIdentity {
    pub login: String,
    #[serde(default)]
    pub is_bot: bool,
    #[serde(default)]
    pub association: AuthorAssociation,
}

impl ActorIdentity {
    pub fn new(login: impl Into<String>) -> Self {
        Self {
            login: login.into(),
            is_bot: false,
            association: AuthorAssociation::Unknown,
        }
    }
}

/// Secret-reference metadata. This intentionally never carries a raw credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialReference {
    pub secret_ref: String,
    pub fingerprint: String,
    pub account_kind: String,
    pub actor_login: String,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

impl PullRequestState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Merged => "merged",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeability {
    Mergeable,
    Conflicting,
    #[default]
    Unknown,
}

impl Mergeability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mergeable => "mergeable",
            Self::Conflicting => "conflicting",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    #[default]
    Unknown,
}

impl ReviewDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
            Self::ReviewRequired => "review_required",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Queued,
    InProgress,
    Pending,
    Completed,
    Unknown,
}

impl CheckStatus {
    pub fn is_pending(self) -> bool {
        matches!(self, Self::Queued | Self::InProgress | Self::Pending)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckConclusion {
    Success,
    Failure,
    Cancelled,
    TimedOut,
    ActionRequired,
    Neutral,
    Skipped,
    Unknown,
}

impl CheckConclusion {
    pub fn is_failure(self) -> bool {
        matches!(self, Self::Failure | Self::Cancelled | Self::TimedOut)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckAnnotation {
    pub path: Option<String>,
    pub line: Option<u32>,
    pub end_line: Option<u32>,
    pub level: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub external_id: String,
    pub name: String,
    pub workflow_name: Option<String>,
    pub status: CheckStatus,
    pub conclusion: Option<CheckConclusion>,
    #[serde(default)]
    pub required: bool,
    pub url: Option<String>,
    pub details_url: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub annotations: Vec<CheckAnnotation>,
}

impl CheckRun {
    pub fn stable_key(&self) -> String {
        if self.external_id.is_empty() {
            self.name.clone()
        } else {
            format!("{}:{}", self.name, self.external_id)
        }
    }

    pub fn is_complete(&self) -> bool {
        matches!(self.status, CheckStatus::Completed) || self.conclusion.is_some()
    }

    pub fn is_failure(&self) -> bool {
        self.conclusion
            .map(CheckConclusion::is_failure)
            .unwrap_or(false)
    }

    pub fn is_success(&self) -> bool {
        matches!(
            self.conclusion,
            Some(CheckConclusion::Success | CheckConclusion::Neutral | CheckConclusion::Skipped)
        )
    }

    pub fn is_awaiting_approval(&self) -> bool {
        matches!(self.conclusion, Some(CheckConclusion::ActionRequired))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestFile {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequestDetail {
    pub provider: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub author: Option<ActorIdentity>,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
    pub state: PullRequestState,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub mergeability: Mergeability,
    pub rebase_required: Option<bool>,
    #[serde(default)]
    pub review_decision: ReviewDecision,
    #[serde(default)]
    pub checks: Vec<CheckRun>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub reviewers: Vec<String>,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub changed_files: u32,
    #[serde(default)]
    pub files: Vec<PullRequestFile>,
    pub updated_at: DateTime<Utc>,
    pub merged_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub merge_commit_sha: Option<String>,
    #[serde(default)]
    pub merge_queue_removal_id: Option<String>,
    #[serde(default)]
    pub raw: serde_json::Value,
}

impl PullRequestDetail {
    pub fn object_key(&self) -> String {
        format!("{}#{}", self.repository, self.number)
    }

    pub fn required_checks(&self) -> impl Iterator<Item = &CheckRun> {
        self.checks.iter().filter(|check| check.required)
    }

    pub fn failed_required_check_names(&self) -> Vec<String> {
        self.required_checks()
            .filter(|check| check.is_failure())
            .map(|check| check.name.clone())
            .collect()
    }

    pub fn all_required_checks_passed(&self) -> bool {
        let mut saw_required = false;
        for check in self.required_checks() {
            saw_required = true;
            if !check.is_success() {
                return false;
            }
        }
        saw_required
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub external_id: String,
    pub author: ActorIdentity,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    pub in_reply_to_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub external_id: String,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub side: Option<String>,
    #[serde(default)]
    pub is_resolved: bool,
    #[serde(default)]
    pub is_outdated: bool,
    #[serde(default)]
    pub comments: Vec<ReviewComment>,
}

impl ReviewThread {
    pub fn latest_comment(&self) -> Option<&ReviewComment> {
        self.comments
            .iter()
            .max_by_key(|comment| comment.created_at)
    }

    pub fn first_comment(&self) -> Option<&ReviewComment> {
        self.comments
            .iter()
            .min_by_key(|comment| comment.created_at)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemarkKind {
    IssueComment,
    Review,
    ReviewComment,
    ReviewThreadComment,
    CommitComment,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestRemark {
    pub external_id: String,
    #[serde(default)]
    pub kind: RemarkKind,
    pub author: ActorIdentity,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    pub thread_id: Option<String>,
    pub in_reply_to_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStateCategory {
    Open,
    Closed,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueComment {
    pub external_id: String,
    pub author: ActorIdentity,
    pub body: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueDetail {
    pub provider: String,
    pub host: String,
    pub scope: String,
    pub issue_key: String,
    pub display_key: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub author: Option<ActorIdentity>,
    #[serde(default)]
    pub state_category: IssueStateCategory,
    pub state_name: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub comments: Vec<IssueComment>,
    #[serde(default)]
    pub linked_pull_requests: Vec<String>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeObjectKind {
    Issue,
    PullRequest,
    Comment,
    Review,
    ReviewThread,
    CheckRun,
    CheckSuite,
    WorkflowRun,
    Push,
    External,
    #[default]
    Unknown,
}

/// Provider-normalized facts extracted from a webhook/event payload.
/// `payload` remains untrusted input and must only be used as data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForgeEventFacts {
    pub provider: String,
    pub event_type: String,
    pub delivery_id: String,
    pub action: Option<String>,
    pub host: Option<String>,
    pub repository: Option<String>,
    #[serde(default)]
    pub object_kind: ForgeObjectKind,
    pub object_key: Option<String>,
    pub actor: Option<ActorIdentity>,
    #[serde(default)]
    pub caused_object_ids: Vec<String>,
    pub occurred_at: Option<DateTime<Utc>>,
    pub semantic_event_key: Option<String>,
    pub coalesce_key: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl ForgeEventFacts {
    pub fn stable_object_key(&self) -> Option<String> {
        self.object_key
            .clone()
            .or_else(|| match (&self.repository, &self.object_kind) {
                (Some(repo), kind) if *kind != ForgeObjectKind::Unknown => {
                    Some(format!("{repo}:{}", self.delivery_id))
                }
                _ => None,
            })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    DraftPr,
    #[default]
    OpenPr,
    AutoMergeAfterApproval,
    FullAutoMergeOnGreen,
}

impl MergePolicy {
    pub fn permits_auto_merge(self) -> bool {
        matches!(
            self,
            Self::AutoMergeAfterApproval | Self::FullAutoMergeOnGreen
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DraftPr => "draft_pr",
            Self::OpenPr => "open_pr",
            Self::AutoMergeAfterApproval => "auto_merge_after_approval",
            Self::FullAutoMergeOnGreen => "full_auto_merge_on_green",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchProtection {
    #[serde(default)]
    pub required_checks: Vec<String>,
    #[serde(default)]
    pub required_approvals: u32,
    #[serde(default)]
    pub requires_conversation_resolution: bool,
    #[serde(default)]
    pub requires_linear_history: bool,
    #[serde(default)]
    pub requires_signed_commits: bool,
    #[serde(default)]
    pub enforce_admins: bool,
    #[serde(default)]
    pub auto_merge_allowed: bool,
    #[serde(default)]
    pub merge_queue_required: bool,
}

impl Default for BranchProtection {
    fn default() -> Self {
        Self {
            required_checks: Vec::new(),
            required_approvals: 0,
            requires_conversation_resolution: false,
            requires_linear_history: false,
            requires_signed_commits: false,
            enforce_admins: false,
            auto_merge_allowed: true,
            merge_queue_required: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

impl<T> Page<T> {
    pub fn empty() -> Self {
        Self {
            items: Vec::new(),
            next_cursor: None,
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = sha2::Sha256::digest(bytes);
    hex_encode(digest.as_slice())
}

pub fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

use sha2::Digest;
