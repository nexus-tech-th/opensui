use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::rngs::OsRng;
use rand::Rng;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::{ConnectError, ConnectResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteKind {
    Localhost,
    Lan,
    Tailnet,
    Wireguard,
    WebRtcDirect,
    PublicHttps,
    RelayWs,
}

impl RouteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Localhost => "localhost",
            Self::Lan => "lan",
            Self::Tailnet => "tailnet",
            Self::Wireguard => "wireguard",
            Self::WebRtcDirect => "webrtc-direct",
            Self::PublicHttps => "public-https",
            Self::RelayWs => "relay-ws",
        }
    }

    /// Lower values are preferred. This implements the five-tier cascade while
    /// retaining the optional operator-configured public HTTPS tier from the spec.
    pub fn priority(self) -> u8 {
        match self {
            Self::Localhost => 0,
            Self::Lan => 1,
            Self::Tailnet | Self::Wireguard => 2,
            Self::WebRtcDirect => 3,
            Self::PublicHttps => 4,
            Self::RelayWs => 5,
        }
    }

    pub fn from_str_strict(value: &str) -> ConnectResult<Self> {
        match value {
            "localhost" => Ok(Self::Localhost),
            "lan" => Ok(Self::Lan),
            "tailnet" => Ok(Self::Tailnet),
            "wireguard" => Ok(Self::Wireguard),
            "webrtc-direct" => Ok(Self::WebRtcDirect),
            "public-https" => Ok(Self::PublicHttps),
            "relay-ws" => Ok(Self::RelayWs),
            _ => Err(ConnectError::InvalidInput(format!(
                "unknown route kind {value}"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCandidate {
    pub id: String,
    pub environment_id: String,
    pub kind: RouteKind,
    pub base_url: String,
    pub priority: u8,
    pub learned: bool,
    pub trusted: bool,
}

impl RouteCandidate {
    pub fn new(
        environment_id: impl Into<String>,
        kind: RouteKind,
        base_url: impl Into<String>,
    ) -> ConnectResult<Self> {
        let base_url = base_url.into();
        validate_route_url(kind, &base_url)?;
        Ok(Self {
            id: format!("route_{}", Uuid::new_v4().simple()),
            environment_id: environment_id.into(),
            kind,
            base_url,
            priority: kind.priority(),
            learned: false,
            trusted: false,
        })
    }
}

#[derive(Clone, Debug)]
struct FailureState {
    attempts: u32,
    retry_at: DateTime<Utc>,
}

/// Single-owner route selection/failover policy. Transient failures receive capped
/// exponential backoff with jitter; authentication failures must be surfaced rather
/// than retried forever by callers.
#[derive(Clone, Debug)]
pub struct RouteSelector {
    candidates: Vec<RouteCandidate>,
    failures: HashMap<String, FailureState>,
}

impl RouteSelector {
    pub fn new(mut candidates: Vec<RouteCandidate>) -> ConnectResult<Self> {
        if candidates.is_empty() {
            return Err(ConnectError::InvalidInput(
                "route selector requires at least one candidate".to_string(),
            ));
        }
        for candidate in &candidates {
            validate_route_url(candidate.kind, &candidate.base_url)?;
        }
        candidates.sort_by_key(|c| (c.priority, c.kind.as_str().to_string(), c.base_url.clone()));
        detect_silent_downgrades(&candidates)?;
        Ok(Self {
            candidates,
            failures: HashMap::new(),
        })
    }

    pub fn candidates(&self) -> &[RouteCandidate] {
        &self.candidates
    }

    pub fn select_next(&self, now: DateTime<Utc>) -> Option<&RouteCandidate> {
        self.candidates.iter().find(|candidate| {
            self.failures
                .get(&candidate.id)
                .map(|failure| failure.retry_at <= now)
                .unwrap_or(true)
        })
    }

    pub fn select_failover(
        &self,
        failed_route_id: &str,
        now: DateTime<Utc>,
    ) -> Option<&RouteCandidate> {
        self.candidates
            .iter()
            .filter(|candidate| candidate.id != failed_route_id)
            .find(|candidate| {
                self.failures
                    .get(&candidate.id)
                    .map(|failure| failure.retry_at <= now)
                    .unwrap_or(true)
            })
    }

    pub fn mark_success(&mut self, route_id: &str) {
        self.failures.remove(route_id);
    }

    pub fn mark_failure(&mut self, route_id: &str, now: DateTime<Utc>) -> ConnectResult<Duration> {
        if !self.candidates.iter().any(|c| c.id == route_id) {
            return Err(ConnectError::InvalidInput(
                "unknown route id for failure".to_string(),
            ));
        }
        let attempts = self
            .failures
            .get(route_id)
            .map(|f| f.attempts.saturating_add(1))
            .unwrap_or(1);
        let shift = attempts.saturating_sub(1).min(6);
        let base_ms = 500u64.saturating_mul(1u64 << shift).min(30_000);
        let jitter_ms = OsRng.gen_range(0..=250u64);
        let backoff = Duration::from_millis(base_ms + jitter_ms);
        let retry_at = now
            + chrono::Duration::from_std(backoff)
                .map_err(|_| ConnectError::InvalidInput("invalid backoff".to_string()))?;
        self.failures
            .insert(route_id.to_string(), FailureState { attempts, retry_at });
        Ok(backoff)
    }
}

pub fn validate_route_url(kind: RouteKind, base_url: &str) -> ConnectResult<()> {
    let url = Url::parse(base_url)?;
    if url.username() != "" || url.password().is_some() {
        return Err(ConnectError::InvalidInput(
            "route URLs must not embed credentials".to_string(),
        ));
    }
    let host = url.host_str().unwrap_or_default();
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "::1");
    match kind {
        RouteKind::PublicHttps if url.scheme() != "https" => {
            return Err(ConnectError::RouteDowngrade);
        }
        RouteKind::RelayWs if url.scheme() != "wss" && !(url.scheme() == "ws" && loopback) => {
            return Err(ConnectError::RouteDowngrade);
        }
        RouteKind::Localhost if !loopback => {
            return Err(ConnectError::InvalidInput(
                "localhost route must use a loopback host".to_string(),
            ));
        }
        _ => {}
    }
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return Err(ConnectError::InvalidInput(format!(
            "unsupported route URL scheme {}",
            url.scheme()
        )));
    }
    Ok(())
}

/// Detect the silent HTTPS/WSS to HTTP/WS downgrade for the same endpoint. Distinct
/// explicitly configured LAN endpoints may use plain ws/http because Noise still
/// protects application traffic end-to-end; they are not treated as downgrades.
pub fn detect_silent_downgrades(candidates: &[RouteCandidate]) -> ConnectResult<()> {
    for secure in candidates {
        let Ok(secure_url) = Url::parse(&secure.base_url) else {
            continue;
        };
        if !matches!(secure_url.scheme(), "https" | "wss") {
            continue;
        }
        for insecure in candidates {
            if secure.id == insecure.id {
                continue;
            }
            let Ok(insecure_url) = Url::parse(&insecure.base_url) else {
                continue;
            };
            if !matches!(insecure_url.scheme(), "http" | "ws") {
                continue;
            }
            let secure_default =
                matches!(secure_url.scheme(), "https" | "wss") && secure_url.port().is_none();
            let insecure_default =
                matches!(insecure_url.scheme(), "http" | "ws") && insecure_url.port().is_none();
            let same_port = secure_url.port_or_known_default()
                == insecure_url.port_or_known_default()
                || (secure_default && insecure_default);
            let same_endpoint = secure_url.host_str() == insecure_url.host_str()
                && same_port
                && secure_url.path() == insecure_url.path();
            if same_endpoint {
                return Err(ConnectError::RouteDowngrade);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportHealth {
    Connected,
    Connecting,
    Offline,
    AuthRequired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteHealthSnapshot {
    pub route_id: Option<String>,
    pub health: TransportHealth,
    pub last_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidates() -> Vec<RouteCandidate> {
        vec![
            RouteCandidate::new("env", RouteKind::RelayWs, "wss://relay.example/ws").unwrap(),
            RouteCandidate::new("env", RouteKind::Lan, "ws://192.168.1.20:7443/ws").unwrap(),
            RouteCandidate::new("env", RouteKind::Localhost, "ws://127.0.0.1:7443/ws").unwrap(),
        ]
    }

    #[test]
    fn selector_orders_route_cascade_by_priority() {
        let selector = RouteSelector::new(candidates()).unwrap();
        let selected = selector.select_next(Utc::now()).unwrap();
        assert_eq!(selected.kind, RouteKind::Localhost);
    }

    #[test]
    fn failover_skips_failed_route_until_backoff_expires() {
        let mut selector = RouteSelector::new(candidates()).unwrap();
        let now = Utc::now();
        let first = selector.select_next(now).unwrap().clone();
        selector.mark_failure(&first.id, now).unwrap();
        let second = selector.select_next(now).unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(second.kind, RouteKind::Lan);
    }

    #[test]
    fn relay_requires_wss_except_loopback_tests() {
        assert!(RouteCandidate::new("env", RouteKind::RelayWs, "ws://relay.example/ws").is_err());
        assert!(RouteCandidate::new("env", RouteKind::RelayWs, "ws://127.0.0.1:9000/ws").is_ok());
    }

    #[test]
    fn silent_https_to_http_same_endpoint_is_rejected() {
        let https =
            RouteCandidate::new("env", RouteKind::PublicHttps, "https://host.example/ui").unwrap();
        let mut http =
            RouteCandidate::new("env", RouteKind::Lan, "http://host.example/ui").unwrap();
        http.priority = 4;
        assert!(RouteSelector::new(vec![https, http]).is_err());
    }

    #[test]
    fn route_urls_never_embed_credentials() {
        assert!(RouteCandidate::new(
            "env",
            RouteKind::RelayWs,
            "wss://user:pass@relay.example/ws"
        )
        .is_err());
    }
}
