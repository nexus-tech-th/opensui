use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::{
    routing::{get, post},
    Json, Router,
};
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
    review_hits: Arc<AtomicUsize>,
    reject_review_422: Arc<AtomicBool>,
    review_posts: Arc<Mutex<Vec<serde_json::Value>>>,
    listed_reviews: Arc<Mutex<Vec<serde_json::Value>>>,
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
        .route("/user", get(user_handler))
        .route("/conditional", get(conditional_handler))
        .route("/limited", get(limited_handler))
        .route(
            "/repos/org/repo/pulls/42/merge",
            axum::routing::put(merge_handler),
        )
        .route(
            "/repos/org/repo/pulls/42/reviews",
            post(submit_review_handler).get(list_reviews_handler),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

async fn user_handler() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"login":"octo-owner"}"#))
        .unwrap()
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

async fn submit_review_handler(
    State(state): State<TestState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    state.review_hits.fetch_add(1, Ordering::SeqCst);
    state.review_posts.lock().unwrap().push(body);
    if state.reject_review_422.load(Ordering::SeqCst) {
        return Response::builder()
            .status(StatusCode::UNPROCESSABLE_ENTITY)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"message":"Cannot approve your own pull request"}"#,
            ))
            .unwrap();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"id":12345,"html_url":"https://github.test/org/repo/pull/42#pullrequestreview-12345"}"#))
        .unwrap()
}

async fn list_reviews_handler(
    State(state): State<TestState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let reviews = state.listed_reviews.lock().unwrap().clone();
    let page = query
        .get("page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let start = (page - 1) * 100;
    let end = (start + 100).min(reviews.len());
    let chunk = if start >= reviews.len() {
        Vec::new()
    } else {
        reviews[start..end].to_vec()
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json");
    if end < reviews.len() {
        builder = builder.header(
            "link",
            format!(
                "</repos/org/repo/pulls/42/reviews?per_page=100&page={}>; rel=\"next\"",
                page + 1
            ),
        );
    }
    builder
        .body(Body::from(serde_json::to_string(&chunk).unwrap()))
        .unwrap()
}

async fn merge_handler(State(state): State<TestState>) -> Response {
    state.merge_hits.fetch_add(1, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"merged":true,"sha":"merge-sha","message":"merged"}"#,
        ))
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

    let first = client
        .get_json("/conditional", RequestClass::Background)
        .await
        .unwrap();
    assert_eq!(first["cached"], true);
    assert_eq!(state.etag_hits.load(Ordering::SeqCst), 1);

    let second = client
        .get_json("/conditional", RequestClass::Background)
        .await
        .unwrap();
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

    let err = client_a
        .get_json("/limited", RequestClass::Critical)
        .await
        .unwrap_err();
    assert!(matches!(err, ForgeError::RateLimited { .. }));
    assert_eq!(state.limited_hits.load(Ordering::SeqCst), 1);

    let err = client_a
        .get_json("/limited", RequestClass::Critical)
        .await
        .unwrap_err();
    assert!(matches!(err, ForgeError::RateLimited { .. }));
    assert_eq!(
        state.limited_hits.load(Ordering::SeqCst),
        1,
        "second request must be stopped locally by the credential-scoped cooldown"
    );

    let other = client_b
        .get_json("/limited", RequestClass::Critical)
        .await
        .unwrap();
    assert_eq!(other["ok"], true);
}

#[tokio::test]
async fn merge_refuses_expected_head_mismatch_before_http_mutation() {
    let (base, state) = spawn_server().await;
    let rest =
        GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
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

#[tokio::test]
async fn submit_review_posts_expected_commit_event_and_returns_review_link() {
    let (base, state) = spawn_server().await;
    let rest =
        GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
    let adapter = GitHubForgeAdapter::from_rest(rest, "github.test");
    let submitted = adapter
        .submit_review(
            "org/repo",
            42,
            &opensui_forge::SubmitReviewRequest {
                expected_head_sha: "canonical-head".into(),
                event: opensui_forge::ReviewEvent::Approve,
                body: "approved locally".into(),
                line_comments: vec![],
            },
        )
        .await
        .unwrap();
    assert_eq!(submitted.id, "12345");
    assert_eq!(
        submitted.html_url.as_deref(),
        Some("https://github.test/org/repo/pull/42#pullrequestreview-12345")
    );
    let posts = state.review_posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["commit_id"], "canonical-head");
    assert_eq!(posts[0]["event"], "APPROVE");
    assert_eq!(posts[0]["body"], "approved locally");
}

#[tokio::test]
async fn own_pr_422_is_dedicated_unprocessable_error_not_transport() {
    let (base, state) = spawn_server().await;
    state.reject_review_422.store(true, Ordering::SeqCst);
    let rest =
        GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
    let adapter = GitHubForgeAdapter::from_rest(rest, "github.test");
    let err = adapter
        .submit_review(
            "org/repo",
            42,
            &opensui_forge::SubmitReviewRequest {
                expected_head_sha: "canonical-head".into(),
                event: opensui_forge::ReviewEvent::Approve,
                body: "approved locally".into(),
                line_comments: vec![],
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, ForgeError::UnprocessableEntity { .. }),
        "{err:?}"
    );
    assert!(!matches!(err, ForgeError::Transport(_)));
    assert_eq!(state.review_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn review_listing_exposes_marker_body_state_commit_and_link() {
    let (base, state) = spawn_server().await;
    state
        .listed_reviews
        .lock()
        .unwrap()
        .push(serde_json::json!({
            "id": 991,
            "body": " Approved\n\n<!-- opensui-owner-review:pr_id=pr_test:generation=2 -->",
            "html_url": "https://github.test/review/991",
            "commit_id": "canonical-head",
            "state": "APPROVED"
        }));
    let rest =
        GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
    let adapter = GitHubForgeAdapter::from_rest(rest, "github.test");
    let listing = adapter.list_reviews("org/repo", 42).await.unwrap();
    assert!(listing.complete);
    assert_eq!(listing.reviews.len(), 1);
    assert_eq!(listing.reviews[0].id, "991");
    assert!(listing.reviews[0].body.contains("opensui-owner-review"));
    assert_eq!(
        listing.reviews[0].state,
        opensui_forge::PullRequestReviewState::Approved
    );
    assert_eq!(
        listing.reviews[0].commit_id.as_deref(),
        Some("canonical-head")
    );
    assert_eq!(
        listing.reviews[0].html_url.as_deref(),
        Some("https://github.test/review/991")
    );
}

#[tokio::test]
async fn review_listing_paginates_to_a_marker_on_a_later_page_and_resolves_user_login() {
    let (base, state) = spawn_server().await;
    {
        let mut reviews = state.listed_reviews.lock().unwrap();
        for index in 0..500 {
            reviews.push(serde_json::json!({
                "id": index + 1,
                "user": {"login":"someone-else"},
                "body": format!("ordinary review {index}"),
                "commit_id": "older-head",
                "state": "COMMENTED"
            }));
        }
        reviews.push(serde_json::json!({
            "id": 501,
            "user": {"login":"octo-owner"},
            "body": "Approved in OpenSUI.\n\n<!-- opensui-owner-review:pr_id=pr_test:generation=2 -->",
            "commit_id": "canonical-head",
            "state": "APPROVED"
        }));
    }
    let rest =
        GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
    let adapter = GitHubForgeAdapter::from_rest(rest, "github.test");
    let listing = adapter.list_reviews("org/repo", 42).await.unwrap();
    assert!(listing.complete);
    assert_eq!(listing.reviews.len(), 501);
    assert!(listing.reviews[500].body.contains("opensui-owner-review"));
    assert_eq!(
        listing.reviews[500].author_login.as_deref(),
        Some("octo-owner")
    );
    assert_eq!(
        adapter
            .authenticated_review_login()
            .await
            .unwrap()
            .as_deref(),
        Some("octo-owner")
    );
}

#[tokio::test]
async fn review_listing_over_one_hundred_next_linked_pages_is_explicitly_incomplete() {
    let (base, state) = spawn_server().await;
    {
        let mut reviews = state.listed_reviews.lock().unwrap();
        for index in 0..10_001 {
            reviews.push(serde_json::json!({
                "id": index + 1,
                "user": {"login":"octo-owner"},
                "body": format!("review {index}"),
                "commit_id": "canonical-head",
                "state": "COMMENTED"
            }));
        }
    }
    let rest =
        GitHubRestClient::new(base, "github.test", Some(credential("token-a", "fp-a"))).unwrap();
    let adapter = GitHubForgeAdapter::from_rest(rest, "github.test");
    let err = adapter.list_reviews("org/repo", 42).await.unwrap_err();
    match err {
        ForgeError::PaginationIncomplete { operation, pages } => {
            assert_eq!(pages, 100);
            assert!(operation.contains("pull request reviews"));
        }
        other => panic!("expected incomplete pagination error, got {other:?}"),
    }
}
