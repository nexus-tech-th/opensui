use thiserror::Error;

#[derive(Debug, Error)]
pub enum ForgeError {
    #[error("provider capability unsupported: {0}")]
    UnsupportedCapability(String),
    #[error("forge object not found: {0}")]
    NotFound(String),
    #[error("credential rejected or insufficient for {scope}")]
    Unauthorized { scope: String },
    #[error("rate limited for credential scope; retry after {retry_after_seconds} seconds")]
    RateLimited { retry_after_seconds: u64 },
    #[error("expected head SHA {expected} but canonical head is {actual}")]
    HeadMismatch { expected: String, actual: String },
    #[error("merge blocked: {reason}")]
    MergeBlocked { reason: String },
    #[error("webhook rejected: {reason}")]
    WebhookRejected { reason: String },
    #[error("automation loop guard rejected intake: {reason}")]
    LoopGuard { reason: String },
    #[error("anti-runaway budget exhausted: {reason}")]
    BudgetExhausted { reason: String },
    #[error("pre-push secret scan failed closed: {0}")]
    SecretScanFailed(String),
    #[error("review guide coverage invalid: {0}")]
    ReviewGuideCoverage(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("forge rejected the request as unprocessable: {message}")]
    UnprocessableEntity { message: String },
    #[error("paginated provider listing for {operation} exceeded safety cap of {pages} pages")]
    PaginationIncomplete { operation: String, pages: u32 },
    #[error("provider transport error: {0}")]
    Transport(String),
    #[error("provider returned malformed data: {0}")]
    MalformedData(String),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("database error: {0}")]
    Database(#[from] opensui_db::DbError),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub type ForgeResult<T> = Result<T, ForgeError>;
