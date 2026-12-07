use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SignInLinkKind {
    Tailscale,
    Local,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SignInLink {
    pub kind: SignInLinkKind,
    pub url: String,
}

// `url` embeds the live single-use `#signin=` credential; never expose it
// through debug formatting.
impl std::fmt::Debug for SignInLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignInLink")
            .field("kind", &self.kind)
            .field("url", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SignInLinksResponse {
    pub expires_at: DateTime<Utc>,
    pub ttl_seconds: u32,
    pub links: Vec<SignInLink>,
    pub remote_access: RemoteAccessStatus,
}

impl std::fmt::Debug for SignInLinksResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignInLinksResponse")
            .field("expires_at", &self.expires_at)
            .field("ttl_seconds", &self.ttl_seconds)
            .field(
                "links",
                &format_args!("<{} redacted links>", self.links.len()),
            )
            .field("remote_access", &self.remote_access)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SignInRequest {
    pub code: String,
}

impl std::fmt::Debug for SignInRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignInRequest")
            .field("code", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TailscaleState {
    Ready,
    Off,
    NotInstalled,
    NotConnected,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TailscaleAccess {
    pub state: TailscaleState,
    pub url: Option<String>,
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    pub dns_name: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteAccessStatus {
    pub local_url: String,
    pub tailscale: TailscaleAccess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RevokeAllSessionsResponse {
    pub revoked: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_debug_never_exposes_the_credential() {
        let secret = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let url = format!("http://127.0.0.1:4310/#signin={secret}");
        let link = SignInLink {
            kind: SignInLinkKind::Local,
            url: url.clone(),
        };
        let dbg = format!("{link:?}");
        assert!(!dbg.contains(secret), "link debug leaked: {dbg}");
        assert!(!dbg.contains("signin="));

        let request = SignInRequest {
            code: secret.to_string(),
        };
        let dbg = format!("{request:?}");
        assert!(!dbg.contains(secret), "request debug leaked: {dbg}");

        let response = SignInLinksResponse {
            expires_at: Utc::now(),
            ttl_seconds: 900,
            links: vec![link],
            remote_access: RemoteAccessStatus {
                local_url: "http://127.0.0.1:4310".to_string(),
                tailscale: TailscaleAccess {
                    state: TailscaleState::Off,
                    url: None,
                    ipv4: None,
                    ipv6: None,
                    dns_name: None,
                    detail: None,
                },
            },
        };
        let dbg = format!("{response:?}");
        assert!(!dbg.contains(secret), "response debug leaked: {dbg}");
        assert!(dbg.contains("redacted"));
    }
}
