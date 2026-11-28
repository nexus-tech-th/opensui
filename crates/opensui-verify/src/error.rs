use thiserror::Error;

pub type VerifyResult<T> = Result<T, VerifyError>;

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("sandbox error: {0}")]
    Sandbox(#[from] opensui_sandbox::SandboxError),
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("verification validation failed: {0}")]
    Validation(String),
    #[error("visual test plan validation failed: {0}")]
    InvalidVisualTestPlan(String),
}
