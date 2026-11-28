use thiserror::Error;

#[derive(Debug, Error)]
pub enum KnowledgeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("database error: {0}")]
    Db(#[from] opensui_db::DbError),
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("directory walk error: {0}")]
    Walkdir(#[from] walkdir::Error),
    #[error("invalid directive: {0}")]
    Validation(String),
    #[error("secret-like material rejected: {0}")]
    SecretDetected(String),
    #[error("invalid memory path: {0}")]
    InvalidPath(String),
    #[error("git error: {0}")]
    Git(String),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type KnowledgeResult<T> = Result<T, KnowledgeError>;
