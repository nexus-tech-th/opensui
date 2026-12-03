pub mod application_credentials;
pub mod applications;
pub mod error;
mod legacy_quota_wakes;
pub mod pool;
pub mod projects_channels;
pub mod providers;
pub mod repos;
pub mod stream_batcher;
pub mod vault_recovery;

pub use application_credentials::{
    ApplicationAgentToolGrant, ApplicationCredentialBinding, NewApplicationCredentialBinding,
};
pub use error::{DbError, DbResult};
pub use pool::Database;
pub use projects_channels::{
    NewAttentionItemTx, NewExternalChatMessage, NewPendingChannelAction, NewProjectBoundThreadTx,
    PendingChannelActionWithAttention, ResolvePendingChannelActionTxOutcome,
    ResolvedPendingChannelActionTx, UpdateExternalChatGroupInput, UpsertExternalChatGroupInput,
};
pub use stream_batcher::{FlushedChunk, StreamBatcher};

#[cfg(feature = "pairing-fault-injection")]
pub use repos::DevicePairingCommitFault;
pub use repos::{
    attention_item_from_row, ClaimSettlement, DevicePairingClaimCommitState,
    DevicePairingClaimRecovery,
};
