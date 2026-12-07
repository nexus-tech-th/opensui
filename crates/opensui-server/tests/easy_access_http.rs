use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

struct Fixture {
    engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    _tmp: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    std::env::set_var("OPENSUI_DAEMON_TOKEN", TOKEN);
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let router = build_router_with_web_dist(Arc::clone(&engine), None);
    Fixture {
        engine,
        router,
        _tmp: tmp,
    }
}

fn bearer() -> [(&'static str, String); 2] {
    [
        ("host", "127.0.0.1:4310".into()),
        ("authorization", format!("Bearer {TOKEN}")),
    ]
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    headers: &[(&str, String)],
    body: Option<Value>,
) -> (StatusCode, String, axum::http::HeaderMap) {
    let mut builder = axum::http::Request::builder().method(method).uri(path);
    for (key, value) in headers {
        builder = builder.header(*key, value);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let bytes = body
        .map(|value| serde_json::to_vec(&value).unwrap())
        .unwrap_or_default();
    let response = router
        .clone()
        .oneshot(builder.body(axum::body::Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let text = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, text, headers)
}

fn cookie_header(set_cookie: &str) -> String {
    set_cookie.split(';').next().unwrap().to_string()
}

async fn mint_links(router: &axum::Router) -> Value {
    let (status, body, headers) = request(
        router,
        Method::POST,
        "/api/auth/sign-in-links",
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers.get("cache-control").unwrap().to_str().unwrap(),
        "no-store, private"
    );
    serde_json::from_str(&body).unwrap()
}

fn sign_in_code(links: &Value) -> &str {
    links["links"][0]["url"]
        .as_str()
        .unwrap()
        .split("#signin=")
        .nth(1)
        .unwrap()
}

#[tokio::test]
async fn sign_in_links_redeem_once_create_thirty_day_cookie_and_cannot_be_reused() {
    let fixture = fixture().await;
    let links = mint_links(&fixture.router).await;
    assert_eq!(links["ttl_seconds"], 900);
    assert_eq!(links["remote_access"]["tailscale"]["state"], "off");
    assert!(links["links"].as_array().unwrap().iter().all(|link| {
        link["url"]
            .as_str()
            .unwrap()
            .contains("://127.0.0.1:4310/#signin=")
            || link["url"].as_str().unwrap().starts_with("http://")
    }));
    let code = sign_in_code(&links).to_string();
    assert_eq!(code.len(), 43);

    let host = [("host", "127.0.0.1:4310".to_string())];
    let (status, body, headers) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &host,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session: Value = serde_json::from_str(&body).unwrap();
    assert!(session["session_id"].as_str().unwrap().starts_with("bss_"));
    let expires = session["expires_at"].as_str().unwrap().to_string();
    let parsed = chrono::DateTime::parse_from_rfc3339(&expires).unwrap();
    let days = (parsed.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_days();
    assert!((29..=30).contains(&days));
    let set_cookie = headers
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(set_cookie.contains("Path=/"));
    assert!(set_cookie.contains("Max-Age=34560000"));
    assert!(!set_cookie.contains("Secure"));
    assert_eq!(
        headers.get("cache-control").unwrap().to_str().unwrap(),
        "no-store, private"
    );

    let cookie_headers = [
        ("host", "127.0.0.1:4310".to_string()),
        ("cookie", cookie_header(&set_cookie)),
    ];
    let (status, body, _) = request(
        &fixture.router,
        Method::GET,
        "/api/auth/session",
        &cookie_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["mode"],
        "session"
    );

    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &host,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "sign_in_link_invalid"
    );

    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &host,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "invalid_request"
    );
}

#[tokio::test]
async fn boot_mismatch_does_not_consume_a_sign_in_code() {
    let fixture = fixture().await;
    let links = mint_links(&fixture.router).await;
    let code = sign_in_code(&links).to_string();
    let headers = [
        ("host", "127.0.0.1:4310".to_string()),
        ("x-opensui-expected-boot-id", "not-the-boot-id".to_string()),
    ];
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &headers,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "auth_world_mismatch"
    );

    let host = [("host", "127.0.0.1:4310".to_string())];
    let (status, _, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &host,
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn active_sessions_slide_to_thirty_days_and_revoke_all_revokes_every_session() {
    let fixture = fixture().await;
    let first = fixture
        .engine
        .db()
        .create_browser_session(chrono::Utc::now() + chrono::Duration::days(30))
        .await
        .unwrap();
    let second = fixture
        .engine
        .db()
        .create_browser_session(chrono::Utc::now() + chrono::Duration::days(30))
        .await
        .unwrap();
    sqlx::query("UPDATE browser_sessions SET expires_at = ? WHERE session_id = ?")
        .bind((chrono::Utc::now() + chrono::Duration::days(28)).to_rfc3339())
        .bind(&first.session_id)
        .execute(fixture.engine.db().pool())
        .await
        .unwrap();

    let headers = [
        ("host", "127.0.0.1:4310".to_string()),
        (
            "cookie",
            format!("opensui_browser_session={}", first.session_id),
        ),
    ];
    let (status, body, _) = request(
        &fixture.router,
        Method::GET,
        "/api/auth/session",
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expires = serde_json::from_str::<Value>(&body).unwrap()["expires_at"]
        .as_str()
        .unwrap()
        .to_string();
    let parsed = chrono::DateTime::parse_from_rfc3339(&expires).unwrap();
    assert!((parsed.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_days() >= 29);

    let (status, body, headers) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sessions/revoke-all",
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        serde_json::from_str::<Value>(&body).unwrap()["revoked"]
            .as_u64()
            .unwrap()
            >= 2
    );
    assert!(headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    for session in [&first, &second] {
        assert!(fixture
            .engine
            .db()
            .validate_browser_session(&session.session_id)
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn remote_access_shape_is_present_in_legacy_router_without_tailscale_probe() {
    let fixture = fixture().await;
    let (status, body, _) = request(
        &fixture.router,
        Method::GET,
        "/api/remote-access",
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let value: Value = serde_json::from_str(&body).unwrap();
    assert!(value["local_url"].is_string());
    assert_eq!(value["tailscale"]["state"], "off");
    assert!(value["tailscale"]["url"].is_null());
}
