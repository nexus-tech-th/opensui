use thiserror::Error;

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("invalid relay input: {0}")]
    InvalidInput(String),
    #[error("connect codec error: {0}")]
    Connect(#[from] opensui_connect::ConnectError),
    #[error("host registration proof verification failed")]
    InvalidHostProof,
    #[error("mailbox is already registered")]
    MailboxConflict,
    #[error("mailbox not found")]
    MailboxNotFound,
    #[error("stream not found")]
    StreamNotFound,
    #[error("stream already exists")]
    StreamConflict,
    #[error("flow-control violation")]
    FlowControlViolation,
    #[error("rate limit exceeded")]
    RateLimited,
    #[error("pairing offer not found")]
    PairingOfferNotFound,
    #[error("pairing offer expired or consumed")]
    PairingOfferUnavailable,
    #[error("push forwarding failed")]
    PushForwardingFailed,
}

pub type RelayResult<T> = Result<T, RelayError>;
