use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Server-side browser session record. The session id is the opaque browser cookie value;
/// it is intentionally unrelated to the daemon bearer token so a browser credential never
/// carries the raw daemon token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSession {
    pub session_id: String,
    pub csrf_token: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl BrowserSession {
    pub fn is_active_at(&self, at: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at > at
    }
}

/// Notification webhook configuration. `url_secret_ref` is an opaque vault reference;
/// the webhook URL itself must never be persisted in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NotificationWebhook {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub url_secret_ref: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

/// Opaque private calendar feed token metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct IcsFeedToken {
    pub token: String,
    pub agent_id: String,
    pub label: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl IcsFeedToken {
    pub fn is_active_at(&self, at: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|expires_at| expires_at > at)
    }
}
