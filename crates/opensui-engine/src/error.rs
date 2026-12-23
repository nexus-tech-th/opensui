use opensui_acp::{AcpRegistryError, ProviderAuthError, ProviderError};
use opensui_connect::ConnectError;
use opensui_db::DbError;
use opensui_forge::ForgeError;
use opensui_index::IndexError;
use opensui_knowledge::KnowledgeError;
use opensui_mcp::McpError;
use opensui_missions::MissionError;
use opensui_notify::NotifyError;
use opensui_quota::QuotaError;
use opensui_router::RouterError;
use opensui_vault::VaultError;
use opensui_worktree::{LockConflict, LockRekeyError, WorktreeError};
use thiserror::Error;

/// Stable machine-readable control-plane error for HTTP edges that contractualize
/// an error code and human sentence instead of keyword-sniffing a plain-text error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodedEngineError {
    pub code: &'static str,
    pub message: String,
    pub project_id: Option<String>,
    pub slug: Option<String>,
}

impl CodedEngineError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            project_id: None,
            slug: None,
        }
    }

    pub fn with_slug(
        code: &'static str,
        message: impl Into<String>,
        slug: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            project_id: None,
            slug: Some(slug.into()),
        }
    }

    pub fn with_project_id(
        code: &'static str,
        message: impl Into<String>,
        project_id: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            project_id: Some(project_id.into()),
            slug: None,
        }
    }
}

impl std::fmt::Display for CodedEngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodedEngineError {}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("background turn deferred: {}", .0.reason())]
    QuotaDeferred(crate::provider_control::ReserveBlock),
    #[error("ACP registry error: {0}")]
    AcpRegistry(#[from] AcpRegistryError),
    #[error("worktree error: {0}")]
    Worktree(#[from] WorktreeError),
    #[error("target-path lock conflict: {0}")]
    LockConflict(#[from] LockConflict),
    #[error("target-path lock rekey failed: {0}")]
    LockRekey(#[from] LockRekeyError),
    #[error("vault error: {0}")]
    Vault(#[from] VaultError),
    #[error("vault storage recovery is required; the credential operation was not applied")]
    VaultRecoveryRequired,
    #[error("mcp error: {0}")]
    Mcp(#[from] McpError),
    #[error("mission error: {0}")]
    Mission(#[from] MissionError),
    #[error("quota error: {0}")]
    Quota(#[from] QuotaError),
    #[error("router error: {0}")]
    Router(#[from] RouterError),
    #[error("knowledge error: {0}")]
    Knowledge(#[from] KnowledgeError),
    #[error("index error: {0}")]
    Index(#[from] IndexError),
    #[error("forge error: {0}")]
    Forge(#[from] ForgeError),
    #[error("connect error: {0}")]
    Connect(#[from] ConnectError),
    #[error("notify error: {0}")]
    Notify(#[from] NotifyError),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("permission ceiling exceeded: {0}")]
    PermissionDenied(String),
    #[error("playbook driver lease lost to a newer owner")]
    DriverLeaseLost,
    #[error("concurrency limit reached: {0}")]
    ConcurrencyLimit(String),
    #[error("command denied by risk classifier: {0}")]
    CommandDenied(String),
    #[error("invalid state: {0}")]
    InvalidState(String),
    #[error("{0}")]
    Coded(#[from] CodedEngineError),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("pull request head moved while the review was being recorded; current head is {}", .current_head_sha.as_deref().unwrap_or("unknown"))]
    ForgePrHeadConflict {
        expected_head_sha: Option<String>,
        current_head_sha: Option<String>,
    },
    #[error("pull-request review posting conflict: {reason}")]
    ForgePrReviewPostConflict {
        /// `stale_generation` — the caller is not acting on the newest owner decision;
        /// `no_review_decision` — no posting-aware decision exists yet;
        /// `not_postable` — the current state cannot accept a manual post/retry.
        reason: &'static str,
        generation: Option<i64>,
        status: Option<String>,
        posting_reason: Option<String>,
    },
    #[error("forge review posting deferred until {retry_at}: {message}")]
    ForgeReviewPostRetry {
        message: String,
        retry_at: chrono::DateTime<chrono::Utc>,
    },
    #[error("review evidence conflict: {reason}")]
    ForgePrReviewEvidenceConflict {
        /// `guide_evidence_incomplete` — exactly one of seq/id supplied, or an empty id;
        /// `guide_id_mismatch` — no such guide row for this PR in this database at all;
        /// `guide_generation_mismatch` — the row exists but not at this generation/head.
        reason: &'static str,
    },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("provider auth error: {0}")]
    ProviderAuth(#[from] ProviderAuthError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl EngineError {
    pub fn is_invalid_input(&self) -> bool {
        matches!(
            self,
            Self::Index(IndexError::InvalidInput(_))
                | Self::InvalidState(_)
                | Self::Mission(MissionError::Validation(_))
        )
    }

    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::Index(IndexError::NotFound(_))
                | Self::NotFound(_)
                | Self::Mission(MissionError::NotFound(_))
        )
    }

    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::Conflict(_) | Self::Mission(MissionError::InvalidTransition(_))
        )
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
