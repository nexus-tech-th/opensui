use std::net::SocketAddr;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use opensui_relay::pairing_directory::{GetPairingOfferResponse, PutPairingOfferRequest};
use opensui_relay::{build_app, RelayState};
use tokio::net::TcpListener;

async fn start_relay() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let state = RelayState::new("epoch-http");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_app(state);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, server)
}

#[tokio::test]
async fn pairing_directory_is_opaque_single_use_and_metrics_are_privacy_minimized() {
    let (addr, server) = start_relay().await;
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    let lookup = URL_SAFE_NO_PAD.encode([9u8; 32]);
    let offer = b"sealed-offer-ciphertext";
    let put = client
        .post(format!("{base}/pairing/offers"))
        .json(&PutPairingOfferRequest {
            lookup_key_hash: lookup.clone(),
            sealed_offer_b64: URL_SAFE_NO_PAD.encode(offer),
            ttl_seconds: 60,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), 200);

    let get = client
        .get(format!("{base}/pairing/offers/{lookup}"))
        .send()
        .await
        .unwrap();
    assert_eq!(get.status(), 200);
    let body: GetPairingOfferResponse = get.json().await.unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(body.sealed_offer_b64.as_bytes())
            .unwrap(),
        offer
    );

    let second = client
        .get(format!("{base}/pairing/offers/{lookup}"))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 404);

    let health = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(health.contains("\"zero_knowledge\":true"));
    assert!(!health.contains(&lookup));

    let metrics = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics.contains("opensui_relay_pairing_offers_created_total 1"));
    assert!(metrics.contains("opensui_relay_pairing_offer_lookups_total 2"));
    assert!(!metrics.contains(&lookup));
    assert!(!metrics.contains("sealed-offer-ciphertext"));
    server.abort();
}

#[tokio::test]
async fn pairing_offer_ttl_is_capped_at_ten_minutes() {
    let (addr, server) = start_relay().await;
    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://{addr}/pairing/offers"))
        .json(&PutPairingOfferRequest {
            lookup_key_hash: URL_SAFE_NO_PAD.encode([8u8; 32]),
            sealed_offer_b64: URL_SAFE_NO_PAD.encode(b"opaque"),
            ttl_seconds: Duration::from_secs(601).as_secs(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    server.abort();
}
