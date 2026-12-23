use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_server::{build_router_with_access, remote_access::AccessHandle};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

struct Fixture {
    engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    access: AccessHandle,
    _tmp: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
        None,
        None,
        None,
        Some(TOKEN.to_string()),
    );
    let access = AccessHandle::detached();
    let router = build_router_with_access(
        engine.clone(),
        None,
        opensui_server::AllowedHosts::default(),
        access.clone(),
    );
    Fixture {
        engine,
        router,
        access,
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
    let produced = links["links"].as_array().unwrap();
    assert_eq!(produced.len(), 1);
    assert_eq!(produced[0]["kind"], "local");
    assert!(produced[0]["url"]
        .as_str()
        .unwrap()
        .starts_with("http://127.0.0.1:4310/#signin="));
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

#[tokio::test]
async fn adoption_proof_refuses_a_known_non_loopback_peer() {
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    let fixture = fixture().await;
    for (peer, expected) in [
        (
            "192.0.2.10:4444".parse::<SocketAddr>().unwrap(),
            StatusCode::FORBIDDEN,
        ),
        (
            "[::ffff:192.0.2.10]:4444".parse::<SocketAddr>().unwrap(),
            StatusCode::FORBIDDEN,
        ),
        (
            "127.0.0.1:4444".parse::<SocketAddr>().unwrap(),
            StatusCode::OK,
        ),
        (
            "[::ffff:127.0.0.1]:4444".parse::<SocketAddr>().unwrap(),
            StatusCode::OK,
        ),
    ] {
        let mut request = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/api/auth/adoption-proof")
            .header("host", "127.0.0.1:4310")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::to_vec(&json!({"nonce":"abcdefghijklmnop"})).unwrap(),
            ))
            .unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = fixture.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected, "peer {peer}");
    }
}

#[tokio::test]
async fn expired_sign_in_code_gets_same_single_use_error() {
    let fixture = fixture().await;
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in-links",
        &bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_str(&body).unwrap();
    let url = body["links"]
        .as_array()
        .unwrap()
        .iter()
        .find(|link| link["kind"] == "local")
        .unwrap()["url"]
        .as_str()
        .unwrap()
        .to_string();
    let code = url.rsplit("#signin=").next().unwrap();
    fixture.access.expire_sign_in_codes_for_test();
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &[("host", "127.0.0.1:4310".into())],
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["error"], "sign_in_link_invalid");
    assert_eq!(
        body["message"],
        "This sign-in link has expired or was already used. Run `opensui link` on the computer running OpenSUI to get a new one."
    );
}

#[tokio::test]
async fn revoke_all_also_invalidates_unused_sign_in_links() {
    let fixture = fixture().await;
    let before = mint_links(&fixture.router).await;
    let unused = sign_in_code(&before).to_string();

    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sessions/revoke-all",
        &bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A browser that still holds a link minted before "sign out of all browsers" must not be
    // able to sign back in with it.
    let (status, body, headers) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &[("host", "127.0.0.1:4310".into())],
        Some(json!({"code": unused})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "sign_in_link_invalid"
    );
    assert!(headers.get("set-cookie").is_none());

    // Links minted after the revocation work normally.
    let after = mint_links(&fixture.router).await;
    let (status, body, _) = request(
        &fixture.router,
        Method::POST,
        "/api/auth/sign-in",
        &[("host", "127.0.0.1:4310".into())],
        Some(json!({"code": sign_in_code(&after)})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_redemption_waits_for_an_in_progress_revoke_all_and_then_fails() {
    let fixture = fixture().await;
    let links = mint_links(&fixture.router).await;
    let code = sign_in_code(&links).to_string();

    // Model revoke-all being in progress: it owns the write side of the credential gate.
    let gate = fixture.access.credential_gate().write().await;
    let router = fixture.router.clone();
    let redemption = tokio::spawn(async move {
        request(
            &router,
            Method::POST,
            "/api/auth/sign-in",
            &[("host", "127.0.0.1:4310".into())],
            Some(json!({"code": code})),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !redemption.is_finished(),
        "redemption must wait for the revocation"
    );
    fixture.access.sign_in_codes().revoke_all();
    drop(gate);

    let (status, body, headers) = redemption.await.unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(headers.get("set-cookie").is_none());
}

#[tokio::test]
async fn revoke_all_waits_for_an_in_flight_redemption_and_revokes_its_session() {
    let fixture = fixture().await;
    // Model a redemption that has consumed its code but not yet inserted its session row.
    let in_flight = fixture.access.credential_gate().read().await;
    let router = fixture.router.clone();
    let revoke = tokio::spawn(async move {
        request(
            &router,
            Method::POST,
            "/api/auth/sessions/revoke-all",
            &bearer(),
            None,
        )
        .await
        .0
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !revoke.is_finished(),
        "revoke-all must wait for the in-flight redemption"
    );
    let late = fixture
        .engine
        .db()
        .create_browser_session(chrono::Utc::now() + chrono::Duration::days(30))
        .await
        .unwrap();
    drop(in_flight);

    assert_eq!(revoke.await.unwrap(), StatusCode::OK);
    assert!(
        fixture
            .engine
            .db()
            .validate_browser_session(&late.session_id)
            .await
            .unwrap()
            .is_none(),
        "the session the in-flight redemption created must be revoked too"
    );
}

#[tokio::test]
async fn a_cookie_session_mint_revoked_while_waiting_gets_no_links() {
    let fixture = fixture().await;
    let session = fixture
        .engine
        .db()
        .create_browser_session(chrono::Utc::now() + chrono::Duration::days(30))
        .await
        .unwrap();
    let headers = vec![
        ("host", "127.0.0.1:4310".to_string()),
        (
            "cookie",
            format!("opensui_browser_session={}", session.session_id),
        ),
        ("x-opensui-csrf", session.csrf_token.clone()),
    ];

    // The middleware accepts the live session, then the mint waits behind a revoke-all that
    // revokes that session before releasing the gate.
    let gate = fixture.access.credential_gate().write().await;
    let router = fixture.router.clone();
    let mint = tokio::spawn(async move {
        request(
            &router,
            Method::POST,
            "/api/auth/sign-in-links",
            &headers,
            None,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(!mint.is_finished(), "mint must wait for the revocation");
    fixture
        .engine
        .db()
        .revoke_all_browser_sessions()
        .await
        .unwrap();
    drop(gate);

    let (status, body, headers) = mint.await.unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(!body.contains("#signin="), "{body}");
    let error: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(error["error"], "unauthorized");
    assert!(
        error["message"].as_str().is_some_and(|m| !m.is_empty()),
        "contract error bodies carry a message: {body}"
    );
    assert_eq!(
        headers.get("cache-control").unwrap().to_str().unwrap(),
        "no-store, private"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_concurrent_redemption_survives_revoke_all() {
    // Regression for a race found in review: a redemption that consumed its code before
    // revoke-all cleared the store could INSERT its session after the revocation UPDATE.
    for round in 0..12 {
        let fixture = fixture().await;
        let mut codes = Vec::new();
        for _ in 0..32 {
            codes.push(sign_in_code(&mint_links(&fixture.router).await).to_string());
        }
        let barrier = Arc::new(tokio::sync::Barrier::new(codes.len() + 1));
        let mut redemptions = Vec::new();
        for code in codes {
            let router = fixture.router.clone();
            let barrier = barrier.clone();
            redemptions.push(tokio::spawn(async move {
                barrier.wait().await;
                request(
                    &router,
                    Method::POST,
                    "/api/auth/sign-in",
                    &[("host", "127.0.0.1:4310".into())],
                    Some(json!({"code": code})),
                )
                .await
                .0
            }));
        }
        let router = fixture.router.clone();
        let revoke = tokio::spawn(async move {
            barrier.wait().await;
            request(
                &router,
                Method::POST,
                "/api/auth/sessions/revoke-all",
                &bearer(),
                None,
            )
            .await
            .0
        });
        for redemption in redemptions {
            let status = redemption.await.unwrap();
            assert!(
                status == StatusCode::OK || status == StatusCode::UNAUTHORIZED,
                "round {round}: unexpected status {status}"
            );
        }
        assert_eq!(revoke.await.unwrap(), StatusCode::OK);
        let survivors: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM browser_sessions WHERE revoked_at IS NULL")
                .fetch_one(fixture.engine.db().pool())
                .await
                .unwrap();
        assert_eq!(
            survivors, 0,
            "round {round}: a session issued during revoke-all survived it"
        );
    }
}

#[tokio::test]
async fn malformed_sign_in_bodies_get_invalid_request_json() {
    let fixture = fixture().await;
    for body in [json!(null), json!([]), json!({}), json!({"code": 42})] {
        let (status, text, headers) = request(
            &fixture.router,
            Method::POST,
            "/api/auth/sign-in",
            &[("host", "127.0.0.1:4310".into())],
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(headers["cache-control"], "no-store, private");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["error"], "invalid_request");
        assert!(body["message"].is_string());
    }
}

#[tokio::test]
async fn ready_links_are_tailscale_first_with_distinct_codes_and_exact_bases() {
    let fixture = fixture().await;
    fixture
        .access
        .set_tailscale(opensui_protocol::TailscaleAccess {
            state: opensui_protocol::TailscaleState::Ready,
            url: Some("http://100.80.42.103:4310".to_string()),
            ipv4: Some("100.80.42.103".to_string()),
            ipv6: None,
            dns_name: Some("quasarws.tailc0687c.ts.net".to_string()),
            detail: None,
        });
    let links = mint_links(&fixture.router).await;
    let produced = links["links"].as_array().unwrap();
    assert_eq!(produced.len(), 2);
    assert_eq!(produced[0]["kind"], "tailscale");
    assert_eq!(produced[1]["kind"], "local");
    let extract_code = |url: &str, base: &str| -> String {
        let prefix = format!("{base}#signin=");
        let code = url
            .strip_prefix(&prefix)
            .unwrap_or_else(|| panic!("url {url} must start exactly with {prefix}"))
            .to_string();
        assert_eq!(code.len(), 43, "code must be 43 base64url characters");
        assert!(
            code.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "code must be base64url without padding or trailing characters"
        );
        code
    };
    let tailscale_code = extract_code(
        produced[0]["url"].as_str().unwrap(),
        "http://100.80.42.103:4310/",
    );
    let local_code = extract_code(
        produced[1]["url"].as_str().unwrap(),
        "http://127.0.0.1:4310/",
    );
    assert_ne!(
        tailscale_code, local_code,
        "tailscale and local links must carry distinct single-use codes"
    );
}

#[tokio::test]
async fn forbidden_host_or_origin_rejection_does_not_consume_a_sign_in_code() {
    let fixture = fixture().await;
    for forbidden in [
        vec![("host", "evil.example:4310".to_string())],
        vec![
            ("host", "127.0.0.1:4310".to_string()),
            ("origin", "http://evil.example:4310".to_string()),
        ],
    ] {
        let links = mint_links(&fixture.router).await;
        let code = sign_in_code(&links).to_string();
        let (status, body, _) = request(
            &fixture.router,
            Method::POST,
            "/api/auth/sign-in",
            &forbidden,
            Some(json!({"code": code})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let host = [("host", "127.0.0.1:4310".to_string())];
        let (status, body, _) = request(
            &fixture.router,
            Method::POST,
            "/api/auth/sign-in",
            &host,
            Some(json!({"code": code})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

#[tokio::test]
async fn options_serve_starts_even_when_the_injected_initial_probe_hangs() {
    use opensui_server::remote_access::{TailscaleProbeResult, TailscaleRuntimeConfig};
    use opensui_server::{serve_with_options_ready_callback, ServeOptions};
    use tokio::sync::oneshot;

    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
        None,
        None,
        None,
        Some(TOKEN.to_string()),
    );
    let mut options = ServeOptions::new("127.0.0.1:0".parse().unwrap(), engine);
    options.tailscale_config = TailscaleRuntimeConfig {
        probe: Arc::new(|| Box::pin(std::future::pending::<TailscaleProbeResult>())),
        peer_predicate: Arc::new(|_| false),
        reprobe_interval: std::time::Duration::from_secs(3600),
    };
    let (tx, rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let _ = serve_with_options_ready_callback(options, move |ready| {
            let _ = tx.send(ready.local_addr);
        })
        .await;
    });
    let started = std::time::Instant::now();
    let addr = tokio::time::timeout(std::time::Duration::from_secs(11), rx)
        .await
        .expect("serving never started")
        .expect("ready channel dropped");
    assert!(started.elapsed() >= std::time::Duration::from_secs(7));
    let health = reqwest::get(format!("http://{addr}/health"))
        .await
        .expect("health request");
    assert!(health.status().is_success());
    server.abort();
}
