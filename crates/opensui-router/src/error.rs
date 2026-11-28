use thiserror::Error;

#[derive(Debug, Error)]
pub enum RouterError {
    #[error("no viable route: {0}")]
    NoViableRoute(String),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("invalid routing input: {0}")]
    InvalidInput(String),
}

pub type RouterResult<T> = Result<T, RouterError>;
