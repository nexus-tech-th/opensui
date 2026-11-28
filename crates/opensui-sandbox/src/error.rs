use thiserror::Error;

use crate::trust::SandboxUnavailable;

pub type SandboxResult<T> = Result<T, SandboxError>;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("sandbox unavailable: {0}")]
    Unavailable(#[from] SandboxUnavailable),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("invalid sandbox specification: {0}")]
    InvalidSpec(String),
    #[error("invalid workspace path: {0}")]
    InvalidPath(String),
    #[error("capability unavailable: {0}")]
    CapabilityUnavailable(String),
    #[error("command denied by deterministic risk classifier: {0}")]
    CommandDenied(String),
    #[error("command requires explicit approval: {0}")]
    CommandRequiresApproval(String),
    #[error("command requires a stronger sandbox tier: {0}")]
    CommandRequiresTierUpgrade(String),
    #[error("environment blueprint contains a raw secret literal in field '{0}'")]
    RawSecretLiteral(String),
    #[error("artifact not found: {0}")]
    ArtifactNotFound(String),
}
