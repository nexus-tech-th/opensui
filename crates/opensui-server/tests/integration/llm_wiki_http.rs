use std::path::Path;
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

const TOKEN: &str = "1111111111111111111111111111111111111111111111111111111111111111";

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(
        path.join("src/lib.rs"),
        "pub fn hello() -> &'static str { \"hi\" }\n",
    )
    .unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
}

async fn request(
    router: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:4310")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json");
    let req = match body {
        Some(v) => builder.body(axum::body::Body::from(v.to_string())).unwrap(),
        None => builder.body(axum::body::Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn llm_wiki_http_endpoints_end_to_end_and_error_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let repo_path = repo.to_string_lossy().to_string();

    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    let redaction = RedactionRegistry::new();
    let secret = "http_wiki_secret_literal_12345";
    redaction.register_secret(secret);
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        redaction,
        None,
        None,
        None,
        None,
        Some(TOKEN.to_string()),
    );
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<!doctype html>").unwrap();
    let router = build_router_with_web_dist(Arc::clone(&engine), Some(dist));

    // Upsert LLM wiki note.
    let (status, body) = request(
        &router,
        Method::POST,
        "/api/wiki/upsert",
        Some(json!({
            "repo_path": repo_path,
            "page_key": "thai-guide",
            "title": "คู่มือระบบ",
            "category": "experiments",
            "purpose": "Lesson from SQLite tuning",
            "body_md": format!("ใช้ SQLite WAL และหลีกเลี่ยง {secret}. Link [[missing-target]]."),
            "tags": ["rsi", "sqlite"],
            "sources": ["src/lib.rs:1-1"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(secret));
    let upserted: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(upserted["wiki_layer"], "LLM_COMPILED");
    assert_eq!(upserted["category"], "experiments");

    // Search via FTS5 + Thai fallback + category filter.
    let encoded_repo = url_encode(&repo_path);
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/wiki/search?repo_path={encoded_repo}&q=SQLite&category=experiments&layer=LLM_COMPILED"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let search_val: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(search_val["results"].as_array().unwrap().len(), 1);
    assert_eq!(search_val["results"][0]["page_key"], "thai-guide");

    // List includes additive metadata.
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/wiki/pages?repo_path={encoded_repo}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list_val: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(list_val["pages"][0]["wiki_layer"], "LLM_COMPILED");
    assert_eq!(list_val["pages"][0]["category"], "experiments");

    // Lint detects broken link and orphan.
    let (status, body) = request(
        &router,
        Method::POST,
        "/api/wiki/lint",
        Some(json!({ "repo_path": repo_path })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lint_val: Value = serde_json::from_str(&body).unwrap();
    let issues = lint_val["issues"].as_array().unwrap();
    assert!(issues.iter().any(|i| i["kind"] == "broken_wikilink"));
    assert!(issues.iter().any(|i| i["kind"] == "orphan_page"));

    // Catalog returns index_md, log_md, category_counts, layer_counts, stale_count.
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/wiki/catalog?repo_path={encoded_repo}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cat_val: Value = serde_json::from_str(&body).unwrap();
    assert!(cat_val["index_md"]
        .as_str()
        .unwrap()
        .contains("[[thai-guide]]"));
    assert!(cat_val["log_md"].as_str().unwrap().contains("LINT"));
    assert_eq!(cat_val["category_counts"]["experiments"], 1);
    assert_eq!(cat_val["layer_counts"]["LLM_COMPILED"], 1);
    assert_eq!(cat_val["stale_count"], 0);

    // 400 on invalid slug / path traversal.
    let (status, _) = request(
        &router,
        Method::POST,
        "/api/wiki/upsert",
        Some(json!({
            "repo_path": repo_path,
            "page_key": "../escape",
            "title": "Bad",
            "category": "concepts",
            "purpose": "Bad",
            "body_md": "Bad"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 404 on missing page_id.
    let (status, _) = request(
        &router,
        Method::GET,
        "/api/index/wiki/wiki_does_not_exist",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

fn url_encode(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
