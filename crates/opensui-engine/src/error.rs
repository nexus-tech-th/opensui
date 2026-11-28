use opensui_acp::ProviderError;
use opensui_db::DbError;
use opensui_mcp::McpError;
use opensui_vault::VaultError;
use opensui_worktree::{LockConflict, WorktreeError};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("worktree error: {0}")]
    Worktree(#[from] WorktreeError),
    #[error("target-path lock conflict: {0}")]
    LockConflict(#[from] LockConflict),
    #[error("vault error: {0}")]
    Vault(#[from] VaultError),
    #[error("mcp error: {0}")]
    Mcp(#[from] McpError),
    #[error("permission ceiling exceeded: {0}")]
    PermissionDenied(String),
    #[error("concurrency limit reached: {0}")]
    ConcurrencyLimit(String),
    #[error("command denied by risk classifier: {0}")]
    CommandDenied(String),
    #[error("invalid state: {0}")]
    InvalidState(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type EngineResult<T> = Result<T, EngineError>;
