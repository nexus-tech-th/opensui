use thiserror::Error;

#[derive(Debug, Error)]
pub enum NotifyError {
    #[error("invalid notification input: {0}")]
    InvalidInput(String),
    #[error("webhook URL must use HTTPS")]
    InsecureWebhookUrl,
    #[error("webhook dispatch failed")]
    WebhookDispatchFailed,
    #[error("webhook returned non-success status {0}")]
    WebhookStatus(u16),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
}

pub type NotifyResult<T> = Result<T, NotifyError>;
