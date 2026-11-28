use thiserror::Error;

#[derive(Debug, Error)]
pub enum QuotaError {
    #[error("quota probe failed: {0}")]
    Probe(String),
    #[error("quota probe is unavailable: {0}")]
    Unavailable(String),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid quota input: {0}")]
    InvalidInput(String),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type QuotaResult<T> = Result<T, QuotaError>;
