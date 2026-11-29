use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};

pub const OAUTH_TUNNEL_TTL: Duration = Duration::from_secs(15 * 60);
pub const MAX_OAUTH_TUNNEL_SESSIONS: usize = 64;
pub const MAX_AUTH_URL_BYTES: usize = 4096;
const MAX_CALLBACK_URL_BYTES: usize = 8 * 1024;
const MAX_CALLBACK_QUERY_PARAMS: usize = 32;
const MIN_CALLBACK_PORT: u16 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthTunnelStatus {
    Registered,
    AwaitingCallback,
    CallbackValidated,
    Completed,
    Failed,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTunnelSessionPublic {
    pub session_id: String,
    pub provider: String,
    pub callback_port: u16,
    pub authorization_url: String,
    pub status: OAuthTunnelStatus,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug)]
struct OAuthTunnelSession {
    provider: String,
    callback_port: u16,
    authorization_url: String,
    expected_state: String,
    expected_nonce: Option<String>,
    status: OAuthTunnelStatus,
    expires_at: DateTime<Utc>,
    validated_callback: Option<ValidatedCallback>,
}

impl OAuthTunnelSession {
    fn public(&self, session_id: &str) -> OAuthTunnelSessionPublic {
        OAuthTunnelSessionPublic {
            session_id: session_id.to_string(),
            provider: self.provider.clone(),
            callback_port: self.callback_port,
            authorization_url: self.authorization_url.clone(),
            status: self.status,
            expires_at: self.expires_at,
        }
    }
}

/// In-memory validated callback. Query parameters can contain OAuth codes and are
/// never logged, persisted, or included in error messages.
struct ValidatedCallback {
    query: Vec<(String, String)>,
}

impl std::fmt::Debug for ValidatedCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValidatedCallback")
            .field("query_param_count", &self.query.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackReplayOutcome {
    pub status: u16,
    pub success: bool,
}

/// Zero-SSH OAuth callback tunnel state machine. It forwards an authorization URL
/// through an already-established Connect E2EE channel, then validates and replays
/// the returned callback strictly to `http://127.0.0.1:<registered_port>/callback`.
/// The user-supplied callback URL is never used as a network target, preventing SSRF.
pub struct OAuthTunnelManager {
    sessions: Mutex<HashMap<String, OAuthTunnelSession>>,
    http: reqwest::Client,
    ttl: Duration,
}

impl Default for OAuthTunnelManager {
    fn default() -> Self {
        Self::new()
    }
}

impl OAuthTunnelManager {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .expect("oauth tunnel http client");
        Self {
            sessions: Mutex::new(HashMap::new()),
            http,
            ttl: OAUTH_TUNNEL_TTL,
        }
    }

    #[cfg(test)]
    fn with_ttl(ttl: Duration) -> Self {
        let mut manager = Self::new();
        manager.ttl = ttl;
        manager
    }

    /// Register a headless CLI login flow after capturing its HTTPS authorization URL
    /// and loopback callback port. The provider URL must carry an OAuth `state` value.
    pub fn register_session(
        &self,
        provider: impl Into<String>,
        callback_port: u16,
        authorization_url: &str,
    ) -> ConnectResult<OAuthTunnelSessionPublic> {
        let provider = provider.into();
        if provider.trim().is_empty() || provider.len() > 64 {
            return Err(ConnectError::OAuthTunnel(
                "invalid provider label".to_string(),
            ));
        }
        if !(MIN_CALLBACK_PORT..=u16::MAX).contains(&callback_port) {
            return Err(ConnectError::OAuthTunnel(
                "callback port is outside the allowed loopback range".to_string(),
            ));
        }
        if authorization_url.len() > MAX_AUTH_URL_BYTES {
            return Err(ConnectError::OAuthTunnel(
                "authorization URL exceeds the 4096 byte safety cap".to_string(),
            ));
        }
        let url = Url::parse(authorization_url)?;
        validate_authorization_url(&url)?;
        let mut state = None;
        let mut nonce = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "state" => state = Some(value.into_owned()),
                "nonce" => nonce = Some(value.into_owned()),
                _ => {}
            }
        }
        let state = state.filter(|s| s.len() >= 8).ok_or_else(|| {
            ConnectError::OAuthTunnel("authorization URL is missing a strong state".to_string())
        })?;
        let expires_at = Utc::now()
            + chrono::Duration::from_std(self.ttl)
                .map_err(|_| ConnectError::OAuthTunnel("invalid tunnel ttl".to_string()))?;
        let session_id = format!("oauth_{}", Uuid::new_v4().simple());
        let session = OAuthTunnelSession {
            provider,
            callback_port,
            authorization_url: authorization_url.to_string(),
            expected_state: state,
            expected_nonce: nonce,
            status: OAuthTunnelStatus::AwaitingCallback,
            expires_at,
            validated_callback: None,
        };
        let public = session.public(&session_id);
        let mut guard = self.sessions.lock().expect("oauth tunnel sessions lock");
        sweep_expired_sessions(&mut guard, Utc::now());
        let active = guard
            .values()
            .filter(|existing| !oauth_status_is_terminal(existing.status))
            .count();
        if active >= MAX_OAUTH_TUNNEL_SESSIONS {
            return Err(ConnectError::OAuthTunnel(
                "too many active oauth tunnel sessions; wait for expiry or complete an existing flow".to_string(),
            ));
        }
        if guard.len() >= MAX_OAUTH_TUNNEL_SESSIONS {
            let mut terminal_ids = guard
                .iter()
                .filter(|(_, existing)| oauth_status_is_terminal(existing.status))
                .map(|(id, existing)| (id.clone(), existing.expires_at))
                .collect::<Vec<_>>();
            terminal_ids.sort_by_key(|(_, expires_at)| *expires_at);
            for (id, _) in terminal_ids {
                if guard.len() < MAX_OAUTH_TUNNEL_SESSIONS {
                    break;
                }
                guard.remove(&id);
            }
        }
        if guard.len() >= MAX_OAUTH_TUNNEL_SESSIONS {
            return Err(ConnectError::OAuthTunnel(
                "oauth tunnel session table is full with active flows".to_string(),
            ));
        }
        guard.insert(session_id, session);
        Ok(public)
    }

    pub fn session(&self, session_id: &str) -> ConnectResult<OAuthTunnelSessionPublic> {
        let guard = self.sessions.lock().expect("oauth tunnel sessions lock");
        let session = guard.get(session_id).ok_or_else(|| {
            ConnectError::OAuthTunnel("oauth tunnel session not found".to_string())
        })?;
        Ok(session.public(session_id))
    }

    /// Validate a browser-copied callback URL. The URL's host/scheme are checked as
    /// loopback-only, but the replay target is reconstructed later from the registered
    /// port rather than trusting this URL.
    pub fn submit_callback(
        &self,
        session_id: &str,
        callback_url: &str,
    ) -> ConnectResult<OAuthTunnelSessionPublic> {
        let mut guard = self.sessions.lock().expect("oauth tunnel sessions lock");
        sweep_expired_sessions(&mut guard, Utc::now());
        let session = guard.get_mut(session_id).ok_or_else(|| {
            ConnectError::OAuthTunnel("oauth tunnel session not found".to_string())
        })?;
        ensure_live(session, Utc::now())?;
        if !matches!(
            session.status,
            OAuthTunnelStatus::AwaitingCallback | OAuthTunnelStatus::Registered
        ) {
            return Err(ConnectError::OAuthTunnel(
                "oauth tunnel is not awaiting a callback".to_string(),
            ));
        }
        let validated = validate_callback_url(session, callback_url)?;
        session.validated_callback = Some(validated);
        session.status = OAuthTunnelStatus::CallbackValidated;
        Ok(session.public(session_id))
    }

    /// Replay a previously validated callback to the registered loopback port only.
    /// Redirects are disabled and response bodies are discarded because they can carry
    /// provider or CLI implementation details that are not needed by the control plane.
    pub async fn replay_callback(&self, session_id: &str) -> ConnectResult<CallbackReplayOutcome> {
        let (port, query) = {
            let guard = self.sessions.lock().expect("oauth tunnel sessions lock");
            let session = guard.get(session_id).ok_or_else(|| {
                ConnectError::OAuthTunnel("oauth tunnel session not found".to_string())
            })?;
            ensure_live(session, Utc::now())?;
            if session.status != OAuthTunnelStatus::CallbackValidated {
                return Err(ConnectError::OAuthTunnel(
                    "oauth callback has not been validated".to_string(),
                ));
            }
            let callback = session.validated_callback.as_ref().ok_or_else(|| {
                ConnectError::OAuthTunnel("oauth callback payload missing".to_string())
            })?;
            (session.callback_port, callback.query.clone())
        };

        let mut target = Url::parse("http://127.0.0.1/").map_err(|_| {
            ConnectError::OAuthTunnel("failed to construct loopback callback target".to_string())
        })?;
        target.set_port(Some(port)).map_err(|_| {
            ConnectError::OAuthTunnel("invalid registered callback port".to_string())
        })?;
        target.set_path("/callback");
        {
            let mut pairs = target.query_pairs_mut();
            for (key, value) in query {
                pairs.append_pair(&key, &value);
            }
        }

        let result = self.http.get(target).send().await;
        let mut guard = self.sessions.lock().expect("oauth tunnel sessions lock");
        let session = guard.get_mut(session_id).ok_or_else(|| {
            ConnectError::OAuthTunnel("oauth tunnel session not found".to_string())
        })?;
        match result {
            Ok(response) => {
                let status = response.status().as_u16();
                let success = response.status().is_success();
                session.status = if success {
                    OAuthTunnelStatus::Completed
                } else {
                    OAuthTunnelStatus::Failed
                };
                session.validated_callback = None;
                Ok(CallbackReplayOutcome { status, success })
            }
            Err(_) => {
                session.status = OAuthTunnelStatus::Failed;
                session.validated_callback = None;
                Err(ConnectError::OAuthTunnel(
                    "loopback OAuth callback replay failed".to_string(),
                ))
            }
        }
    }
}

fn oauth_status_is_terminal(status: OAuthTunnelStatus) -> bool {
    matches!(
        status,
        OAuthTunnelStatus::Completed | OAuthTunnelStatus::Failed | OAuthTunnelStatus::Expired
    )
}

fn sweep_expired_sessions(
    sessions: &mut HashMap<String, OAuthTunnelSession>,
    now: DateTime<Utc>,
) -> usize {
    let expired = sessions
        .iter()
        .filter(|(_, session)| {
            session.expires_at <= now || session.status == OAuthTunnelStatus::Expired
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for id in &expired {
        sessions.remove(id);
    }
    expired.len()
}

fn ensure_live(session: &OAuthTunnelSession, now: DateTime<Utc>) -> ConnectResult<()> {
    if session.expires_at <= now || session.status == OAuthTunnelStatus::Expired {
        return Err(ConnectError::OAuthTunnel(
            "oauth tunnel session expired".to_string(),
        ));
    }
    Ok(())
}

fn validate_authorization_url(url: &Url) -> ConnectResult<()> {
    if url.scheme() != "https" {
        return Err(ConnectError::OAuthTunnel(
            "authorization URL must use HTTPS".to_string(),
        ));
    }
    if url.username() != "" || url.password().is_some() || url.fragment().is_some() {
        return Err(ConnectError::OAuthTunnel(
            "authorization URL must not contain credentials or fragments".to_string(),
        ));
    }
    if url.host_str().unwrap_or_default().is_empty() {
        return Err(ConnectError::OAuthTunnel(
            "authorization URL is missing a host".to_string(),
        ));
    }
    Ok(())
}

fn validate_callback_url(
    session: &OAuthTunnelSession,
    callback_url: &str,
) -> ConnectResult<ValidatedCallback> {
    if callback_url.len() > MAX_CALLBACK_URL_BYTES {
        return Err(ConnectError::OAuthCallbackInvalid);
    }
    let url = Url::parse(callback_url).map_err(|_| ConnectError::OAuthCallbackInvalid)?;
    if url.scheme() != "http" || url.fragment().is_some() {
        return Err(ConnectError::OAuthCallbackInvalid);
    }
    let host = url.host_str().ok_or(ConnectError::OAuthCallbackInvalid)?;
    if !matches!(host, "127.0.0.1" | "localhost") {
        return Err(ConnectError::OAuthCallbackInvalid);
    }
    if url.port() != Some(session.callback_port) || url.path() != "/callback" {
        return Err(ConnectError::OAuthCallbackInvalid);
    }
    let query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if query.is_empty() || query.len() > MAX_CALLBACK_QUERY_PARAMS {
        return Err(ConnectError::OAuthCallbackInvalid);
    }
    let state = query
        .iter()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value);
    if state != Some(&session.expected_state) {
        return Err(ConnectError::OAuthCallbackInvalid);
    }
    if let Some(expected_nonce) = &session.expected_nonce {
        if let Some((_, nonce)) = query.iter().find(|(key, _)| key == "nonce") {
            if nonce != expected_nonce {
                return Err(ConnectError::OAuthCallbackInvalid);
            }
        }
    }
    for (key, value) in &query {
        if key.len() > 128 || value.len() > 4096 || key.trim().is_empty() {
            return Err(ConnectError::OAuthCallbackInvalid);
        }
    }
    Ok(ValidatedCallback { query })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn auth_url(state: &str) -> String {
        format!(
            "https://login.example/oauth/authorize?client_id=abc&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback&state={state}"
        )
    }

    async fn spawn_loopback_callback_server() -> (u16, tokio::sync::oneshot::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let len = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..len]).to_string();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await
                .unwrap();
            let _ = tx.send(request);
        });
        (port, rx)
    }

    #[tokio::test]
    async fn callback_replay_hits_loopback_with_validated_query() {
        let (port, rx) = spawn_loopback_callback_server().await;
        let manager = OAuthTunnelManager::new();
        let state = "state-0123456789";
        let session = manager
            .register_session("claude", port, &auth_url(state))
            .unwrap();
        let callback =
            format!("http://127.0.0.1:{port}/callback?code=secret-code&state={state}&scope=all");
        manager
            .submit_callback(&session.session_id, &callback)
            .unwrap();
        let outcome = manager.replay_callback(&session.session_id).await.unwrap();
        assert!(outcome.success);
        let request = rx.await.unwrap();
        assert!(request.starts_with("GET /callback?"));
        assert!(request.contains("code=secret-code"));
        assert!(request.contains(&format!("state={state}")));
        assert_eq!(
            manager.session(&session.session_id).unwrap().status,
            OAuthTunnelStatus::Completed
        );
    }

    #[test]
    fn callback_rejects_wrong_port_path_host_and_state() {
        let manager = OAuthTunnelManager::new();
        let state = "state-0123456789";
        let session = manager
            .register_session("claude", 45678, &auth_url(state))
            .unwrap();
        for bad in [
            format!("http://127.0.0.1:45679/callback?code=x&state={state}"),
            format!("http://127.0.0.1:45678/other?code=x&state={state}"),
            format!("http://169.254.169.254:45678/callback?code=x&state={state}"),
            "http://127.0.0.1:45678/callback?code=x&state=wrong-state".to_string(),
        ] {
            assert!(manager.submit_callback(&session.session_id, &bad).is_err());
        }
    }

    #[test]
    fn authorization_url_requires_https_and_strong_state() {
        let manager = OAuthTunnelManager::new();
        assert!(manager
            .register_session(
                "claude",
                45678,
                "http://login.example/auth?state=state-0123456789"
            )
            .is_err());
        assert!(manager
            .register_session("claude", 45678, "https://login.example/auth")
            .is_err());
    }

    #[test]
    fn expired_tunnel_fails_closed() {
        let manager = OAuthTunnelManager::with_ttl(Duration::from_millis(1));
        let state = "state-0123456789";
        let session = manager
            .register_session("claude", 45678, &auth_url(state))
            .unwrap();
        std::thread::sleep(Duration::from_millis(3));
        assert!(manager
            .submit_callback(
                &session.session_id,
                &format!("http://127.0.0.1:45678/callback?code=x&state={state}")
            )
            .is_err());
    }
    #[test]
    fn authorization_url_is_byte_capped() {
        let manager = OAuthTunnelManager::new();
        let long_url = format!(
            "{}&padding={}",
            auth_url("state-0123456789"),
            "x".repeat(5000)
        );
        let err = manager
            .register_session("claude", 45678, &long_url)
            .expect_err("oversized authorization URL must fail closed");
        assert!(err.to_string().contains("4096 byte"), "{err}");
    }

    #[test]
    fn active_tunnel_sessions_are_bounded() {
        let manager = OAuthTunnelManager::new();
        for _ in 0..MAX_OAUTH_TUNNEL_SESSIONS {
            manager
                .register_session("claude", 45678, &auth_url("state-0123456789"))
                .unwrap();
        }
        let err = manager
            .register_session("claude", 45678, &auth_url("state-0123456789"))
            .expect_err("65th active tunnel must be rejected");
        assert!(err.to_string().contains("too many active"), "{err}");
    }

    #[test]
    fn expired_tunnels_are_swept_on_registration() {
        let manager = OAuthTunnelManager::with_ttl(Duration::from_millis(1));
        manager
            .register_session("claude", 45678, &auth_url("state-0123456789"))
            .unwrap();
        std::thread::sleep(Duration::from_millis(3));
        manager
            .register_session("claude", 45678, &auth_url("state-0123456789"))
            .unwrap();
        assert_eq!(manager.sessions.lock().unwrap().len(), 1);
    }
}
