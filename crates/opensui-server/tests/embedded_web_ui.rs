use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, HeaderMap, Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_server::{build_router_with_web_dist, embedded_ui};
use opensui_vault::RedactionRegistry;
use tower::ServiceExt;

struct Fixture {
    _engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    _tmp: tempfile::TempDir,
}

async fn fixture(web_dist: Option<std::path::PathBuf>) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let router = build_router_with_web_dist(Arc::clone(&engine), web_dist);
    Fixture {
        _engine: engine,
        router,
        _tmp: tmp,
    }
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    bearer: Option<String>,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4310");
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, token);
    }
    let response = router
        .clone()
        .oneshot(builder.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, headers, body)
}

#[cfg(feature = "embed-web-ui")]
fn extract_first_asset_path(index_html: &str) -> String {
    let start = index_html
        .find("/assets/")
        .expect("embedded index references a hashed asset");
    let tail = &index_html[start..];
    let end = tail
        .find(|ch| ch == '"' || ch == '\'')
        .expect("asset path is quoted");
    tail[..end].to_string()
}

#[cfg(feature = "embed-web-ui")]
#[tokio::test]
async fn embedded_fallback_serves_pwa_assets_with_security_and_cache_headers() {
    assert!(embedded_ui::embedded_web_ui_available());
    let fixture = fixture(None).await;

    let (status, headers, index) = request(&fixture.router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-cache");
    assert!(index.contains("id=\"root\"") || index.contains("id=root"));

    let asset_path = extract_first_asset_path(&index);
    let (status, headers, asset) = request(&fixture.router, Method::GET, &asset_path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );
    assert!(!asset.is_empty());

    let (status, headers, head_body) =
        request(&fixture.router, Method::HEAD, &asset_path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(head_body.is_empty());
    assert!(
        headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0)
            > 0
    );

    let (status, headers, spa) =
        request(&fixture.router, Method::GET, "/missions/deep-link", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-cache");
    assert!(spa.contains("id=\"root\"") || spa.contains("id=root"));

    let (status, _, _) = request(&fixture.router, Method::GET, "/sw.js", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[cfg(feature = "embed-web-ui")]
#[tokio::test]
async fn embedded_fallback_never_serves_api_reserved_paths_or_unsafe_paths() {
    let fixture = fixture(None).await;
    let bearer = format!("Bearer {}", fixture._engine.daemon_token());

    let (status, _, body) = request(
        &fixture.router,
        Method::GET,
        "/api/definitely-not-a-route",
        Some(bearer),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("not_found"));

    for path in [
        "/assets/definitely-missing.js",
        "/ws/anything",
        "/mcp/anything",
        "/routines/nested/anything.ics",
        "/%2e%2e/secret",
        "/bad%5cpath",
    ] {
        let (status, _, _) = request(&fixture.router, Method::GET, path, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{path} must not hit SPA fallback"
        );
    }

    let (status, _, body) =
        request(&fixture.router, Method::GET, "/routines/anything.ics", None).await;
    assert_ne!(status, StatusCode::OK);
    assert!(!body.contains("id=\"root\"") && !body.contains("id=root"));

    let (status, _, _) = request(&fixture.router, Method::POST, "/missions/deep-link", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = request(&fixture.router, Method::GET, "/missing.txt", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[cfg(not(feature = "embed-web-ui"))]
#[tokio::test]
async fn embedded_assets_are_empty_and_disabled_without_the_feature() {
    assert!(!embedded_ui::embedded_web_ui_available());
    let fixture = fixture(None).await;
    let (status, _, _) = request(&fixture.router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disk_web_dist_takes_precedence_over_embedded_assets() {
    let tmp = tempfile::tempdir().unwrap();
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "disk-dist-precedence-marker").unwrap();
    let fixture = fixture(Some(dist)).await;
    let (status, _, body) = request(&fixture.router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("disk-dist-precedence-marker"));
}
