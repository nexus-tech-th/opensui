use thiserror::Error;

pub type MissionResult<T> = Result<T, MissionError>;

#[derive(Debug, Error)]
pub enum MissionError {
    #[error("validation failed: {0}")]
    Validation(String),
    #[error("invalid state transition: {0}")]
    InvalidTransition(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("git watcher failed: {0}")]
    Git(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("playbook error: {0}")]
    Playbook(String),
}
