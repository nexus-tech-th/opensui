use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::{Router, routing::get};
use opensui_forge::{
    CredentialReference, ForgeError, MergeMethod, MergePullRequestRequest, PullRequestProvider,
    RequestClass,
};
use opensui_github::{GitHubCredential, GitHubForgeAdapter, GitHubRestClient};

#[derive(Clone, Default)]
struct TestState {
    etag_hits: Arc<AtomicUsize>,
    limited_hits: Arc<AtomicUsize>,
    merge_hits: Arc<AtomicUsize>,
}

async fn spawn_server() -> (String, TestState) {
    let state = TestState::default();
    let app = Router::new()
        .route("/repos/org/repo/pulls/42", get(pull_request_handler))
        .route(
            "/repos/org/repo/branches/main/protection/required_status_checks",
            get(required_checks_handler),
        )
        .route(
            "/repos/org/repo/commits/canonical-head/check-runs",
            get(check_runs_handler),
        )
        .route("/repos/org/repo/pulls/42/files", get(files_handler))
        .route("/conditional", get(conditional_handler))
        .route("/limited", get(limited_handler))
        .route("/repos/org/repo/pulls/42/merge", axum::routing::put(merge_handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

async fn conditional_handler(State(state): State<TestState>, headers: HeaderMap) -> Response {
    state.etag_hits.fetch_add(1, Ordering::SeqCst);
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok());
    if if_none_match == Some("W/\"pr-v1\"") {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header("etag", "W/\"pr-v1\"")
            .header("x-ratelimit-limit", "5000")
            .header("x-ratelimit-remaining", "4999")
            .body(Body::empty())
            .unwrap();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .header("etag", "W/\"pr-v1\"")
        .header("x-ratelimit-limit", "5000")
        .header("x-ratelimit-remaining", "4999")
        .body(Body::from(r#"{"head":{"sha":"abc"},"cached":true}"#))
        .unwrap()
}

async fn limited_handler(State(state): State<TestState>, headers: HeaderMap) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if auth == "Bearer token-a" {
        state.limited_hits.fetch_add(1, Ordering::SeqCst);
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header("retry-after", "60")
            .header("x-ratelimit-limit", "5000")
            .header("x-ratelimit-remaining", "0")
            .body(Body::from("rate limited"))
            .unwrap();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"ok":true}"#))
        .unwrap()
}

async fn required_checks_handler() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"contexts":[]}"#))
        .unwrap()
}

async fn check_runs_handler() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"check_runs":[]}"#))
        .unwrap()
}

async fn files_handler() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"[]"#))
        .unwrap()
}

async fn pull_request_handler() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{
              "number": 42,
              "html_url": "https://github.test/org/repo/pull/42",
              "title": "Adapter test",
              "body": "",
              "state": "open",
              "draft": false,
              "merged": false,
              "mergeable": true,
              "updated_at": "2024-01-01T00:00:00Z",
              "created_at": "2024-01-01T00:00:00Z",
              "node_id": "PR_node",
              "user": {"login":"author", "type":"User"},
              "head": {"ref":"feature", "sha":"canonical-head", "repo":{"full_name":"org/repo"}},
              "base": {"ref":"main", "repo":{"full_name":"org/repo"}},
              "labels": [],
              "requested_reviewers": []
            }"#,
        ))
        .unwrap()
}

async fn merge_handler(State(state): State<TestState>) -> Response {
    state.merge_hits.fetch_add(1, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"merged":true,"sha":"merge-sha","message":"merged"}"#))
        .unwrap()
}

fn credential(token: &str, fingerprint: &str) -> GitHubCredential {
    GitHubCredential::new(
        token,
        CredentialReference {
            secret_ref: "test-secret-ref".into(),
            fingerprint: fingerprint.into(),
            account_kind: "token".into(),
            actor_login: "tester".into(),
            scopes: vec![],
        },
    )
}

#[tokio::test]
async fn etag_conditional_read_reuses_body_on_304() {
    let (base, state) = spawn_server().await;
    let client = GitHubRestClient::new(base, "github.test", None).unwrap();

    let first = client.get_json("/conditional", RequestClass::Background).await.unwrap();
    assert_eq!(first["cached"], true);
    assert_eq!(state.etag_hits.load(Ordering::SeqCst), 1);

    let second = client.get_json("/conditional", RequestClass::Background).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(state.etag_hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn retry_after_cooldown_is_scoped_to_exact_credential() {
    let (base, state) = spawn_server().await;
    let client_a = GitHubRestClient::new(
        base.clone(),
        "github.test",
        Some(credential("token-a", "fingerprint-a")),
    )
    .unwrap();
    let client_b = GitHubRestClient::new(
        base,
        "github.test",
        Some(credential("token-b", "fingerprint-b")),
    )
    .unwrap();

    let err = client_a.get_json("/limited", RequestClass::Critical).await.unwrap_err();
    assert!(matches!(err, ForgeError::RateLimited { .. }));
    assert_eq!(state.limited_hits.load(Ordering::SeqCst), 1);

    let err = client_a.get_json("/limited", RequestClass::Critical).await.unwrap_err();
    assert!(matches!(err, ForgeError::RateLimited { .. }));
    assert_eq!(
        state.limited_hits.load(Ordering::SeqCst),
        1,
        "second request must be stopped locally by the credential-scoped cooldown"
    );

    let other = client_b.get_json("/limited", RequestClass::Critical).await.unwrap();
    assert_eq!(other["ok"], true);
}

#[tokio::test]
async fn merge_refuses_expected_head_mismatch_before_http_mutation() {
    let (base, state) = spawn_server().await;
    let rest = GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
    let adapter = GitHubForgeAdapter::from_rest(rest, "github.test");
    let err = adapter
        .merge_pull_request(
            "org/repo",
            42,
            &MergePullRequestRequest {
                expected_head_sha: "stale-head".into(),
                method: MergeMethod::Squash,
                commit_title: None,
                commit_message: None,
                use_host_auto_merge: false,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ForgeError::HeadMismatch { .. }));
    assert_eq!(state.merge_hits.load(Ordering::SeqCst), 0);
}
