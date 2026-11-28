use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;

use crate::error::{RelayError, RelayResult};
use crate::metrics::{RelayMetrics, RelayMetricsSnapshot};
use crate::pairing_directory::{
    decode_offer_base64, encode_offer_base64, GetPairingOfferResponse, PairingDirectory,
    PutPairingOfferRequest, PutPairingOfferResponse,
};
use crate::push::{
    decode_push_payload, validate_push_fields, NoopOpaquePushForwarder, OpaquePushForwarder,
    PushForwardRequest, PushForwardResponse,
};
use crate::rate_limit::{TokenBucketConfig, TokenBucketRateLimiter};
use crate::router::RelayRouter;
use crate::ws::ws_upgrade_handler;

#[derive(Clone)]
pub struct RelayState {
    pub router: RelayRouter,
    pub pairing_directory: Arc<PairingDirectory>,
    pub rate_limiter: Arc<TokenBucketRateLimiter>,
    pub metrics: Arc<RelayMetrics>,
    pub push_forwarder: Arc<dyn OpaquePushForwarder>,
    pub relay_epoch: String,
}

impl RelayState {
    pub fn new(relay_epoch: impl Into<String>) -> Self {
        Self::with_push_forwarder(relay_epoch, Arc::new(NoopOpaquePushForwarder))
    }

    pub fn with_push_forwarder(
        relay_epoch: impl Into<String>,
        push_forwarder: Arc<dyn OpaquePushForwarder>,
    ) -> Self {
        let metrics = RelayMetrics::shared();
        Self {
            router: RelayRouter::new(Arc::clone(&metrics)),
            pairing_directory: Arc::new(PairingDirectory::new()),
            rate_limiter: Arc::new(TokenBucketRateLimiter::new(TokenBucketConfig::new(
                240, 120.0,
            ))),
            metrics,
            push_forwarder,
            relay_epoch: relay_epoch.into(),
        }
    }

    #[cfg(test)]
    pub fn with_rate_limiter(
        relay_epoch: impl Into<String>,
        rate_limiter: Arc<TokenBucketRateLimiter>,
    ) -> Self {
        let mut state = Self::new(relay_epoch);
        state.rate_limiter = rate_limiter;
        state
    }
}

#[derive(Clone, Debug)]
pub struct RelayServerConfig {
    pub listen_addr: SocketAddr,
    pub relay_epoch: String,
}

impl Default for RelayServerConfig {
    fn default() -> Self {
        Self {
            listen_addr: "127.0.0.1:9444".parse().expect("default relay addr"),
            relay_epoch: "opensui-relay-epoch-v1".to_string(),
        }
    }
}

pub fn build_app(state: RelayState) -> Router {
    Router::new()
        .route("/ws", get(ws_upgrade_handler))
        .route("/health", get(health_handler))
        .route("/metrics", get(metrics_handler))
        .route("/pairing/offers", post(put_pairing_offer_handler))
        .route(
            "/pairing/offers/{lookup_key_hash}",
            get(get_pairing_offer_handler),
        )
        .route("/push", post(push_forward_handler))
        .with_state(state)
}

pub async fn run_relay_server(config: RelayServerConfig) -> RelayResult<()> {
    let state = RelayState::new(config.relay_epoch);
    let listener = tokio::net::TcpListener::bind(config.listen_addr)
        .await
        .map_err(|err| RelayError::InvalidInput(format!("failed to bind relay listener: {err}")))?;
    tracing::info!(listen_addr = %config.listen_addr, "starting zero-knowledge opensui relay");
    axum::serve(
        listener,
        build_app(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|err| RelayError::InvalidInput(format!("relay server failed: {err}")))
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    zero_knowledge: bool,
    metrics: RelayMetricsSnapshot,
}

async fn health_handler(State(state): State<RelayState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        zero_knowledge: true,
        metrics: state.metrics.snapshot(),
    })
}

async fn metrics_handler(State(state): State<RelayState>) -> impl IntoResponse {
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        state.metrics.prometheus_text(),
    )
}

async fn put_pairing_offer_handler(
    State(state): State<RelayState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Json(request): Json<PutPairingOfferRequest>,
) -> Result<Json<PutPairingOfferResponse>, RelayHttpError> {
    rate_limit_ip(&state, remote)?;
    rate_limit_lookup_key(&state, &request.lookup_key_hash)?;
    let sealed = decode_offer_base64(&request.sealed_offer_b64).map_err(RelayHttpError::from)?;
    let metadata = state
        .pairing_directory
        .put(
            &request.lookup_key_hash,
            sealed,
            Duration::from_secs(request.ttl_seconds),
        )
        .map_err(RelayHttpError::from)?;
    RelayMetrics::inc(&state.metrics.pairing_offers_created_total);
    Ok(Json(PuttingOfferResponseAdapter::accepted(
        metadata.expires_at,
    )))
}

// Keep the response construction explicit so future transport fields cannot accidentally
// expose lookup keys or offer bytes.
struct PuttingOfferResponseAdapter;

impl PuttingOfferResponseAdapter {
    fn accepted(expires_at: chrono::DateTime<chrono::Utc>) -> PutPairingOfferResponse {
        PutPairingOfferResponse {
            accepted: true,
            expires_at,
        }
    }
}

async fn get_pairing_offer_handler(
    State(state): State<RelayState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Path(lookup_key_hash): Path<String>,
) -> Result<Json<GetPairingOfferResponse>, RelayHttpError> {
    rate_limit_ip(&state, remote)?;
    rate_limit_lookup_key(&state, &lookup_key_hash)?;
    RelayMetrics::inc(&state.metrics.pairing_offer_lookups_total);
    let sealed = state
        .pairing_directory
        .take(&lookup_key_hash)
        .map_err(RelayHttpError::from)?;
    Ok(Json(GetPairingOfferResponse {
        sealed_offer_b64: encode_offer_base64(&sealed),
    }))
}

async fn push_forward_handler(
    State(state): State<RelayState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Json(request): Json<PushForwardRequest>,
) -> Result<Json<PushForwardResponse>, RelayHttpError> {
    rate_limit_ip(&state, remote)?;
    let sealed = decode_push_payload(&request.sealed_payload_b64).map_err(RelayHttpError::from)?;
    validate_push_fields(&request.provider, &request.opaque_route_ref, &sealed)
        .map_err(RelayHttpError::from)?;
    state
        .push_forwarder
        .forward_opaque(&request.provider, &request.opaque_route_ref, &sealed)
        .await
        .map_err(RelayHttpError::from)?;
    RelayMetrics::inc(&state.metrics.opaque_push_forwarded_total);
    Ok(Json(PushForwardResponse { accepted: true }))
}

fn rate_limit_lookup_key(state: &RelayState, lookup_key_hash: &str) -> Result<(), RelayHttpError> {
    // This second bucket limits online guessing/overwrite abuse for a rendezvous key even
    // when requests are distributed across source addresses. It remains memory-only and
    // is never exported or logged.
    let key = format!("pairing-lookup:{lookup_key_hash}");
    if state.rate_limiter.check(&key) {
        Ok(())
    } else {
        Err(RelayHttpError::from(RelayError::RateLimited))
    }
}

fn rate_limit_ip(state: &RelayState, remote: SocketAddr) -> Result<(), RelayHttpError> {
    // The key is memory-only abuse control state. It is not included in logs, metrics,
    // pairing records, responses, or persistent storage.
    let key = format!("ip:{}", remote.ip());
    if state.rate_limiter.check(&key) {
        Ok(())
    } else {
        Err(RelayHttpError::from(RelayError::RateLimited))
    }
}

pub struct RelayHttpError {
    status: StatusCode,
    message: &'static str,
}

impl From<RelayError> for RelayHttpError {
    fn from(value: RelayError) -> Self {
        let (status, message) = match value {
            RelayError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "rate-limited"),
            RelayError::PairingOfferNotFound => (StatusCode::NOT_FOUND, "not-found"),
            RelayError::PairingOfferUnavailable => (StatusCode::GONE, "unavailable"),
            RelayError::PushForwardingFailed => (StatusCode::BAD_GATEWAY, "push-forwarding-failed"),
            _ => (StatusCode::BAD_REQUEST, "invalid-request"),
        };
        Self { status, message }
    }
}

impl IntoResponse for RelayHttpError {
    fn into_response(self) -> axum::response::Response {
        (
            self.status,
            Json(serde_json::json!({"ok": false, "error": self.message})),
        )
            .into_response()
    }
}
