#[cfg(feature = "embed-web-ui")]
use std::ffi::OsString;
use std::sync::Arc;
#[cfg(feature = "embed-web-ui")]
use std::sync::Mutex;

use axum::body::to_bytes;
use axum::http::{header, HeaderMap, Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
#[cfg(feature = "embed-web-ui")]
use opensui_server::build_router;
use opensui_server::{build_router_with_web_dist, embedded_ui};
use opensui_vault::RedactionRegistry;
use tower::ServiceExt;

struct Fixture {
    _engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    _tmp: tempfile::TempDir,
}

async fn test_engine(tmp: &tempfile::TempDir) -> Arc<OrchestratorEngine> {
    let db = Database::connect_in_memory().await.unwrap();
    OrchestratorEngine::new(
        db,
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    )
}

async fn fixture(web_dist: Option<std::path::PathBuf>) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let engine = test_engine(&tmp).await;
    let router = build_router_with_web_dist(Arc::clone(&engine), web_dist);
    Fixture {
        _engine: engine,
        router,
        _tmp: tmp,
    }
}

#[cfg(feature = "embed-web-ui")]
static ENV_CWD_LOCK: Mutex<()> = Mutex::new(());

#[cfg(feature = "embed-web-ui")]
struct EnvCwdRestore {
    cwd: std::path::PathBuf,
    web_dist: Option<OsString>,
}

#[cfg(feature = "embed-web-ui")]
impl EnvCwdRestore {
    fn capture() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap(),
            web_dist: std::env::var_os("OPENSUI_WEB_DIST"),
        }
    }
}

#[cfg(feature = "embed-web-ui")]
impl Drop for EnvCwdRestore {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.cwd);
        if let Some(value) = &self.web_dist {
            std::env::set_var("OPENSUI_WEB_DIST", value);
        } else {
            std::env::remove_var("OPENSUI_WEB_DIST");
        }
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

#[cfg(feature = "embed-web-ui")]
#[tokio::test]
async fn passive_cwd_dist_never_overrides_embedded_but_explicit_env_dist_does() {
    let _guard = ENV_CWD_LOCK.lock().unwrap();
    let _restore = EnvCwdRestore::capture();
    assert!(embedded_ui::embedded_web_ui_available());

    let cwd_tmp = tempfile::tempdir().unwrap();
    let passive_dist = cwd_tmp.path().join("apps/web-ui/dist");
    std::fs::create_dir_all(&passive_dist).unwrap();
    std::fs::write(passive_dist.join("index.html"), "passive-cwd-dist-marker").unwrap();
    std::env::set_current_dir(cwd_tmp.path()).unwrap();
    std::env::remove_var("OPENSUI_WEB_DIST");

    assert_eq!(embedded_ui::resolve_web_dist_dir(None), None);
    let engine_tmp = tempfile::tempdir().unwrap();
    let passive_router = build_router(test_engine(&engine_tmp).await);
    let (status, _, body) = request(&passive_router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("passive-cwd-dist-marker"));

    let explicit_tmp = tempfile::tempdir().unwrap();
    let explicit_dist = explicit_tmp.path().join("dist");
    std::fs::create_dir_all(&explicit_dist).unwrap();
    std::fs::write(explicit_dist.join("index.html"), "explicit-env-dist-marker").unwrap();
    std::env::set_var("OPENSUI_WEB_DIST", &explicit_dist);
    assert_eq!(embedded_ui::resolve_web_dist_dir(None), Some(explicit_dist));
    let explicit_router = build_router(test_engine(&engine_tmp).await);
    let (status, _, body) = request(&explicit_router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("explicit-env-dist-marker"));
}

#[tokio::test]
async fn disk_web_dist_fallback_is_hardened_like_embedded_assets() {
    let tmp = tempfile::tempdir().unwrap();
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><div id=root></div>",
    )
    .unwrap();
    std::fs::write(dist.join("assets/app.js"), "console.log('disk')").unwrap();
    std::fs::write(dist.join("sw.js"), "self.addEventListener('fetch',()=>{})").unwrap();
    let outside = tmp.path().join("outside-secret.txt");
    std::fs::write(&outside, "outside-secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dist.join("escaped")).unwrap();

    let fixture = fixture(Some(dist)).await;
    let (status, headers, body) = request(&fixture.router, Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("id=root") || body.contains("id=\"root\""));
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-cache");

    let (status, headers, _) = request(&fixture.router, Method::GET, "/assets/app.js", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );
    assert_eq!(
        headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );

    let (status, headers, _) = request(&fixture.router, Method::GET, "/sw.js", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-cache");

    let (status, headers, body) =
        request(&fixture.router, Method::GET, "/missions/deep-link", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-cache");
    assert!(body.contains("id=root") || body.contains("id=\"root\""));

    for path in [
        "/ws/anything",
        "/mcp/anything",
        "/routines/nested/foo",
        "/%2e%2e/secret",
        "/bad%5cpath",
        "/missing.txt",
    ] {
        let (status, _, _) = request(&fixture.router, Method::GET, path, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{path} must not hit disk SPA fallback"
        );
    }

    #[cfg(unix)]
    {
        let (status, _, body) = request(&fixture.router, Method::GET, "/escaped", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!body.contains("outside-secret"));
    }
}
