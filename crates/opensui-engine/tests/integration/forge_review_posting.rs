use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::{
    ForgeReviewClientFactory, ForgeReviewTarget, GitHubEnvReviewClientFactory, OrchestratorEngine,
    ReviewHeadExpectation,
};
use opensui_forge::{
    FakeForgeProvider, ForgeError, ForgeRepository, ForgeResult, Mergeability, PullRequestDetail,
    PullRequestProvider, PullRequestReview, PullRequestReviewListing, PullRequestReviewState,
    PullRequestState, ReviewDecision, ReviewEvent,
};
use opensui_protocol::OutboxKind;
use opensui_vault::RedactionRegistry;
use serde_json::json;

fn detail(head_sha: &str) -> PullRequestDetail {
    PullRequestDetail {
        provider: "github".into(),
        host: "github.com".into(),
        repository: "opensui/mobile-parity".into(),
        number: 42,
        url: "https://github.com/opensui/mobile-parity/pull/42".into(),
        title: "Port LoginScreen.kt parity slice".into(),
        body: String::new(),
        author: None,
        head_branch: "parity/auth-login".into(),
        base_branch: "main".into(),
        head_sha: head_sha.into(),
        state: PullRequestState::Open,
        is_draft: false,
        mergeability: Mergeability::Unknown,
        rebase_required: None,
        review_decision: ReviewDecision::ReviewRequired,
        checks: Vec::new(),
        labels: Vec::new(),
        reviewers: Vec::new(),
        additions: 12,
        deletions: 2,
        changed_files: 1,
        files: Vec::new(),
        updated_at: Utc::now(),
        merged_at: None,
        closed_at: None,
        merge_commit_sha: None,
        merge_queue_removal_id: None,
        raw: json!({}),
    }
}

fn stored_review(
    id: &str,
    author_login: Option<&str>,
    body: String,
    commit_id: Option<&str>,
    state: PullRequestReviewState,
) -> PullRequestReview {
    PullRequestReview {
        id: id.into(),
        author_login: author_login.map(str::to_string),
        body,
        html_url: None,
        commit_id: commit_id.map(str::to_string),
        state,
    }
}

struct FakeFactory {
    provider: FakeForgeProvider,
}

#[async_trait]
impl ForgeReviewClientFactory for FakeFactory {
    async fn review_client(
        &self,
        _target: &ForgeReviewTarget,
    ) -> ForgeResult<Arc<dyn PullRequestProvider>> {
        Ok(Arc::new(self.provider.clone()))
    }
}

struct SharedFactory {
    provider: Arc<dyn PullRequestProvider>,
}

#[async_trait]
impl ForgeReviewClientFactory for SharedFactory {
    async fn review_client(
        &self,
        _target: &ForgeReviewTarget,
    ) -> ForgeResult<Arc<dyn PullRequestProvider>> {
        Ok(self.provider.clone())
    }
}

struct RecordingFactory {
    provider: FakeForgeProvider,
    calls: AtomicUsize,
    targets: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl ForgeReviewClientFactory for RecordingFactory {
    async fn review_client(
        &self,
        target: &ForgeReviewTarget,
    ) -> ForgeResult<Arc<dyn PullRequestProvider>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.targets
            .lock()
            .unwrap()
            .push((target.host.clone(), target.repository.clone()));
        Ok(Arc::new(self.provider.clone()))
    }
}

struct BlockingFirstSubmitProvider {
    inner: FakeForgeProvider,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    submit_calls: AtomicUsize,
}

#[async_trait]
impl PullRequestProvider for BlockingFirstSubmitProvider {
    async fn get_pull_request(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestDetail> {
        self.inner.get_pull_request(repository, number).await
    }

    async fn submit_review(
        &self,
        repository: &str,
        number: u64,
        request: &opensui_forge::SubmitReviewRequest,
    ) -> ForgeResult<opensui_forge::SubmittedReview> {
        if self.submit_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.started.notify_waiters();
            self.release.notified().await;
        }
        self.inner.submit_review(repository, number, request).await
    }

    async fn list_reviews(
        &self,
        repository: &str,
        number: u64,
    ) -> ForgeResult<PullRequestReviewListing> {
        self.inner.list_reviews(repository, number).await
    }
}

struct UnauthorizedFactory;

#[async_trait]
impl ForgeReviewClientFactory for UnauthorizedFactory {
    async fn review_client(
        &self,
        _target: &ForgeReviewTarget,
    ) -> ForgeResult<Arc<dyn PullRequestProvider>> {
        Err(ForgeError::Unauthorized {
            scope: "test credential missing".into(),
        })
    }
}

async fn setup(head_sha: &str) -> (tempfile::TempDir, Database, Arc<OrchestratorEngine>, String) {
    setup_with_redaction(head_sha, RedactionRegistry::new()).await
}

async fn setup_with_redaction(
    head_sha: &str,
    redaction: RedactionRegistry,
) -> (tempfile::TempDir, Database, Arc<OrchestratorEngine>, String) {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        redaction,
        None,
    );
    let pr_id = ForgeRepository::new(&db)
        .upsert_pull_request(&detail(head_sha))
        .await
        .unwrap();
    (tmp, db, engine, pr_id)
}

async fn decide(
    engine: &OrchestratorEngine,
    pr_id: &str,
    decision: &str,
    comment: Option<&str>,
    post_to_forge: bool,
    head: Option<&str>,
) -> serde_json::Value {
    engine
        .review_forge_pr_with_posting(
            pr_id,
            decision,
            comment,
            post_to_forge,
            ReviewHeadExpectation::Observed(head.map(str::to_string)),
            None,
            None,
        )
        .await
        .unwrap()
}

async fn claim_review_effect(db: &Database, generation: i64) -> opensui_protocol::OutboxEffect {
    db.claim_due_outbox(20)
        .await
        .unwrap()
        .into_iter()
        .find(|effect| {
            effect.kind == OutboxKind::ForgeSubmitReview
                && effect.payload.get("generation").and_then(|v| v.as_i64()) == Some(generation)
        })
        .expect("review posting outbox effect")
}

async fn posting_row(
    db: &Database,
    pr_id: &str,
) -> (
    i64,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
) {
    sqlx::query_as(
        "SELECT generation, status, reason, posted_event, error_detail, attempt_count FROM pull_request_review_postings WHERE pull_request_id = ?",
    )
    .bind(pr_id)
    .fetch_one(db.pool())
    .await
    .unwrap()
}

async fn initial_posting_audit(db: &Database) -> (String, String, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT actor_type, json_extract(payload_json, '$.outcome'), json_extract(payload_json, '$.status'), json_extract(payload_json, '$.reason') FROM audit_events WHERE action = 'forge.pr.review_post' ORDER BY rowid DESC LIMIT 1",
    )
    .fetch_one(db.pool())
    .await
    .unwrap()
}

async fn force_due(db: &Database) {
    let past = (Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
    sqlx::query("UPDATE outbox_effects SET run_after = ? WHERE kind = 'FORGE_SUBMIT_REVIEW'")
        .bind(&past)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE pull_request_review_postings SET next_attempt_at = ?")
        .bind(&past)
        .execute(db.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn rejected_decision_leaves_no_posting_state_or_outbox_row() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    let err = engine
        .review_forge_pr_with_posting(
            &pr_id,
            "approve",
            Some("must not persist"),
            true,
            ReviewHeadExpectation::Observed(Some("stale-head".into())),
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        opensui_engine::EngineError::ForgePrHeadConflict { .. }
    ));
    let posting_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pull_request_review_postings WHERE pull_request_id = ?",
    )
    .bind(&pr_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    let owner_decision: Option<String> =
        sqlx::query_scalar("SELECT owner_review_decision FROM pull_requests WHERE id = ?")
            .bind(&pr_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!((posting_count, outbox_count, owner_decision), (0, 0, None));
}

#[tokio::test]
async fn decision_records_posting_and_outbox_in_one_durable_generation() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    let reply = decide(
        &engine,
        &pr_id,
        "approve",
        Some("looks good"),
        true,
        Some("head-a"),
    )
    .await;
    assert_eq!(reply["posting"]["generation"], 1);
    assert_eq!(reply["posting"]["status"], "pending");

    let (generation, status, reason, _, _, attempts) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (generation, status.as_str(), reason, attempts),
        (1, "pending", None, 0)
    );
    let (kind, key): (String, String) = sqlx::query_as(
        "SELECT kind, idempotency_key FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(kind, "FORGE_SUBMIT_REVIEW");
    assert_eq!(key, format!("forge-submit-review:{pr_id}:1:1"));

    let listed = engine.list_forge_prs().await.unwrap();
    let posting = listed[0].owner_review_posting.as_ref().unwrap();
    assert_eq!(posting.generation, 1);
    assert_eq!(posting.status, "pending");
    assert_eq!(listed[0].provider, "github");
}

#[tokio::test]
async fn local_only_decision_has_no_outbox_and_post_later_requeues_same_generation() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "request_changes",
        Some("cover edge"),
        false,
        Some("head-a"),
    )
    .await;
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!((status.as_str(), reason), ("local_only", None));
    assert_eq!(
        initial_posting_audit(&db).await,
        (
            "system".into(),
            "local_only".into(),
            Some("local_only".into()),
            None
        )
    );
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(outbox_count, 0);

    let stale = engine
        .queue_forge_pr_review_post(&pr_id, 99)
        .await
        .unwrap_err();
    assert!(matches!(
        stale,
        opensui_engine::EngineError::ForgePrReviewPostConflict {
            reason: "stale_generation",
            ..
        }
    ));
    let reply = engine.queue_forge_pr_review_post(&pr_id, 1).await.unwrap();
    assert_eq!(reply["posting"]["status"], "pending");
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(outbox_count, 1);
    let conflict = engine
        .queue_forge_pr_review_post(&pr_id, 1)
        .await
        .unwrap_err();
    assert!(matches!(
        conflict,
        opensui_engine::EngineError::ForgePrReviewPostConflict {
            reason: "not_postable",
            ..
        }
    ));
}

#[tokio::test]
async fn worker_posts_latest_decision_pinned_to_reviewed_head_with_marker() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "approve",
        Some("ship it"),
        true,
        Some("head-a"),
    )
    .await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    let (_, status, reason, event, _, attempts) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason, event.as_deref(), attempts),
        ("posted", None, Some("APPROVE"), 1)
    );
    let requests = provider.recorded_review_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].expected_head_sha, "head-a");
    assert_eq!(requests[0].event, ReviewEvent::Approve);
    assert!(requests[0]
        .body
        .contains("<!-- opensui-owner-review:pr_id="));
    assert!(requests[0].body.contains("generation=1"));
    let (actor_type, outcome): (String, String) = sqlx::query_as(
        "SELECT actor_type, json_extract(payload_json, '$.outcome') FROM audit_events WHERE action = 'forge.pr.review_post' ORDER BY rowid DESC LIMIT 1",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(actor_type, "system");
    assert_eq!(outcome, "posted");
    let outbox_status: String =
        sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id = ?")
            .bind(&claim.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(outbox_status, "DONE");
}

#[tokio::test]
async fn own_pr_422_falls_back_to_exactly_one_comment_review() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "approve",
        Some("owner note"),
        true,
        Some("head-a"),
    )
    .await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    provider.push_submit_review_error(ForgeError::UnprocessableEntity {
        message: "Cannot approve your own pull request".into(),
    });
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    let requests = provider.recorded_review_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].event, ReviewEvent::Approve);
    assert_eq!(requests[1].event, ReviewEvent::Comment);
    assert!(requests[1]
        .body
        .starts_with("Approved in OpenSUI for reviewed head `head-a`."));
    let (_, status, reason, event, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref(), event.as_deref()),
        (
            "posted_as_comment",
            Some("own_pull_request"),
            Some("COMMENT")
        )
    );
}

#[tokio::test]
async fn moved_canonical_head_is_terminal_before_any_submit() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-b"));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    assert!(provider.recorded_review_requests().is_empty());
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("failed", Some("head_moved"))
    );
}

#[tokio::test]
async fn superseded_generation_never_posts_and_newer_generation_posts_once() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "approve",
        Some("first"),
        true,
        Some("head-a"),
    )
    .await;
    decide(
        &engine,
        &pr_id,
        "request_changes",
        Some("second"),
        true,
        Some("head-a"),
    )
    .await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let mut effects = db.claim_due_outbox(20).await.unwrap();
    effects.retain(|effect| effect.kind == OutboxKind::ForgeSubmitReview);
    assert_eq!(effects.len(), 2);
    effects.sort_by_key(|effect| effect.payload["generation"].as_i64().unwrap());
    for effect in effects {
        engine.run_claimed_outbox_effect(&effect).await.unwrap();
    }

    let requests = provider.recorded_review_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].body.contains("generation=2"));
    assert!(requests[0].body.contains("second"));
    let (generation, status, _, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!((generation, status.as_str()), (2, "posted"));
}

#[tokio::test]
async fn newer_decision_waits_for_in_flight_post_then_posts_latest_in_order() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "approve",
        Some("first"),
        true,
        Some("head-a"),
    )
    .await;
    let inner = FakeForgeProvider::new();
    inner.insert_pull_request(detail("head-a"));
    let blocking = Arc::new(BlockingFirstSubmitProvider {
        inner: inner.clone(),
        started: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        submit_calls: AtomicUsize::new(0),
    });
    engine.install_forge_review_client_factory(Arc::new(SharedFactory {
        provider: blocking.clone(),
    }));

    let first = claim_review_effect(&db, 1).await;
    let runner_engine = engine.clone();
    let runner = tokio::spawn(async move { runner_engine.run_claimed_outbox_effect(&first).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        blocking.started.notified(),
    )
    .await
    .expect("first submit should be in flight");

    decide(
        &engine,
        &pr_id,
        "request_changes",
        Some("second"),
        true,
        Some("head-a"),
    )
    .await;
    blocking.release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(2), runner)
        .await
        .expect("first posting task should finish")
        .unwrap()
        .unwrap();

    let second = claim_review_effect(&db, 2).await;
    engine.run_claimed_outbox_effect(&second).await.unwrap();
    let requests = inner.recorded_review_requests();
    assert_eq!(
        requests.len(),
        2,
        "the in-flight first post may land, then the newer generation must land"
    );
    assert!(requests[0].body.contains("generation=1"));
    assert!(requests[1].body.contains("generation=2"));
    assert_eq!(requests[1].event, ReviewEvent::RequestChanges);
    let (generation, status, _, event, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (generation, status.as_str(), event.as_deref()),
        (2, "posted", Some("REQUEST_CHANGES"))
    );
    let superseded: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action = 'forge.pr.review_post' AND json_extract(payload_json, '$.outcome') = 'superseded'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(superseded, 1);
}

#[tokio::test]
async fn foreign_wrong_commit_wrong_state_or_wrong_body_markers_are_never_adopted() {
    for (name, author, commit, state, wrong_body) in [
        (
            "foreign",
            Some("attacker"),
            Some("head-a"),
            PullRequestReviewState::Approved,
            false,
        ),
        (
            "wrong-commit",
            Some("fake-owner"),
            Some("other-head"),
            PullRequestReviewState::Approved,
            false,
        ),
        (
            "dismissed",
            Some("fake-owner"),
            Some("head-a"),
            PullRequestReviewState::Dismissed,
            false,
        ),
        (
            "wrong-body",
            Some("fake-owner"),
            Some("head-a"),
            PullRequestReviewState::Approved,
            true,
        ),
    ] {
        let (_tmp, db, engine, pr_id) = setup("head-a").await;
        decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
        let provider = FakeForgeProvider::new();
        provider.insert_pull_request(detail("head-a"));
        let marker = format!("<!-- opensui-owner-review:pr_id={pr_id}:generation=1 -->");
        let exact = format!("Approved in OpenSUI.\n\n{marker}");
        let body = if wrong_body {
            format!("attacker controlled prefix\n\n{marker}")
        } else {
            exact
        };
        provider.insert_review(
            "opensui/mobile-parity",
            42,
            stored_review(&format!("hostile-{name}"), author, body, commit, state),
        );
        engine.install_forge_review_client_factory(Arc::new(FakeFactory {
            provider: provider.clone(),
        }));
        let claim = claim_review_effect(&db, 1).await;
        engine.run_claimed_outbox_effect(&claim).await.unwrap();
        assert_eq!(
            provider.recorded_review_requests().len(),
            1,
            "{name} marker must not be adopted"
        );
    }
}

#[tokio::test]
async fn exact_authenticated_request_changes_review_is_adopted() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "request_changes",
        Some("fix this"),
        true,
        Some("head-a"),
    )
    .await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    let marker = format!("<!-- opensui-owner-review:pr_id={pr_id}:generation=1 -->");
    provider.insert_review(
        "opensui/mobile-parity",
        42,
        stored_review(
            "existing-request-changes",
            Some("fake-owner"),
            format!("fix this\n\n{marker}"),
            Some("head-a"),
            PullRequestReviewState::ChangesRequested,
        ),
    );
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert!(provider.recorded_review_requests().is_empty());
    let (_, status, _, event, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), event.as_deref()),
        ("posted", Some("REQUEST_CHANGES"))
    );
}

#[tokio::test]
async fn exact_authenticated_fallback_comment_is_adopted_as_comment() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    let marker = format!("<!-- opensui-owner-review:pr_id={pr_id}:generation=1 -->");
    let fallback = format!("Approved in OpenSUI for reviewed head `head-a`.\n\n{marker}");
    provider.insert_review(
        "opensui/mobile-parity",
        42,
        stored_review(
            "existing-comment",
            Some("fake-owner"),
            fallback,
            Some("head-a"),
            PullRequestReviewState::Commented,
        ),
    );
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert!(provider.recorded_review_requests().is_empty());
    let (_, status, reason, event, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref(), event.as_deref()),
        (
            "posted_as_comment",
            Some("own_pull_request"),
            Some("COMMENT")
        )
    );
}

#[tokio::test]
async fn unresolvable_posting_identity_never_adopts_even_an_exact_marker() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    provider.set_authenticated_login(None);
    let marker = format!("<!-- opensui-owner-review:pr_id={pr_id}:generation=1 -->");
    provider.insert_review(
        "opensui/mobile-parity",
        42,
        stored_review(
            "exact-but-unproven",
            Some("fake-owner"),
            format!("Approved in OpenSUI.\n\n{marker}"),
            Some("head-a"),
            PullRequestReviewState::Approved,
        ),
    );
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert_eq!(provider.recorded_review_requests().len(), 1);
}

#[tokio::test]
async fn owner_retry_while_terminal_worker_is_unsettled_creates_runnable_dispatch() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let first = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&first).await.unwrap();
    // Recreate the settlement race exactly: terminal posting state is already committed,
    // but this same old outbox claim is still RUNNING and has not settled yet.
    sqlx::query("UPDATE outbox_effects SET status = 'RUNNING', attempts = ? WHERE id = ?")
        .bind(first.attempts)
        .bind(&first.id)
        .execute(db.pool())
        .await
        .unwrap();

    engine.queue_forge_pr_review_post(&pr_id, 1).await.unwrap();
    let settlement = db.finish_outbox_claim(&first, None, None).await.unwrap();
    assert_eq!(settlement, opensui_db::ClaimSettlement::Settled);
    let fresh_key: String = sqlx::query_scalar(
        "SELECT idempotency_key FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW' AND status = 'PENDING'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(fresh_key, format!("forge-submit-review:{pr_id}:1:2"));

    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));
    let retry = claim_review_effect(&db, 1).await;
    assert_eq!(retry.payload["dispatch_seq"], 2);
    engine.run_claimed_outbox_effect(&retry).await.unwrap();
    let (_, status, _, event, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), event.as_deref()),
        ("posted", Some("APPROVE"))
    );
}

#[tokio::test]
async fn stale_duplicate_claim_honours_persistent_backoff_without_calling_github() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    provider.push_submit_review_error(ForgeError::RateLimited {
        retry_after_seconds: 3600,
    });
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));
    let first = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&first).await.unwrap();
    assert_eq!(provider.recorded_review_requests().len(), 1);
    let next_attempt: String = sqlx::query_scalar(
        "SELECT next_attempt_at FROM pull_request_review_postings WHERE pull_request_id = ?",
    )
    .bind(&pr_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(next_attempt > Utc::now().to_rfc3339());

    // A visibility-timeout duplicate can hold the same stale claim object. It must
    // reschedule itself from durable posting backoff before any provider call.
    engine.run_claimed_outbox_effect(&first).await.unwrap();
    assert_eq!(provider.recorded_review_requests().len(), 1);
    let (_, status, _, _, detail, attempts) = posting_row(&db, &pr_id).await;
    assert_eq!((status.as_str(), attempts), ("pending", 1));
    assert!(detail.unwrap().contains("rate limited"));
}

#[tokio::test]
async fn crash_after_post_adopts_existing_marked_review_without_duplicate_submit() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(
        &engine,
        &pr_id,
        "approve",
        Some("already posted?"),
        true,
        Some("head-a"),
    )
    .await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    let marker = format!("<!-- opensui-owner-review:pr_id={pr_id}:generation=1 -->");
    provider.insert_review(
        "opensui/mobile-parity",
        42,
        PullRequestReview {
            id: "existing-review-1".into(),
            body: format!("already posted?\n\n{marker}"),
            html_url: Some("https://example.invalid/review/1".into()),
            commit_id: Some("head-a".into()),
            author_login: Some("fake-owner".into()),
            state: PullRequestReviewState::Approved,
        },
    );
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    assert!(provider.recorded_review_requests().is_empty());
    let (_, status, _, event, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), event.as_deref()),
        ("posted", Some("APPROVE"))
    );
    let review_id: String = sqlx::query_scalar(
        "SELECT github_review_id FROM pull_request_review_postings WHERE pull_request_id = ?",
    )
    .bind(&pr_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(review_id, "existing-review-1");
}

#[tokio::test]
async fn transient_error_retries_with_backoff_then_succeeds() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    provider.push_submit_review_error(ForgeError::Transport("mock connection reset".into()));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let first = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&first).await.unwrap();
    let (_, status, _, _, detail, _) = posting_row(&db, &pr_id).await;
    assert_eq!(status, "pending");
    assert!(detail.unwrap().contains("mock connection reset"));
    let (outbox_status, run_after): (String, String) =
        sqlx::query_as("SELECT status, run_after FROM outbox_effects WHERE id = ?")
            .bind(&first.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(outbox_status, "PENDING");
    assert!(run_after > Utc::now().to_rfc3339());

    force_due(&db).await;
    let second = db.claim_due_outbox_by_id(&first.id).await.unwrap().unwrap();
    engine.run_claimed_outbox_effect(&second).await.unwrap();
    let (_, status, _, event, _, attempts) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), event.as_deref(), attempts),
        ("posted", Some("APPROVE"), 2)
    );
}

#[tokio::test]
async fn transient_error_exhaustion_records_terminal_reason() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    for _ in 0..5 {
        provider.push_submit_review_error(ForgeError::Transport("mock flaky transport".into()));
    }
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));

    let first = claim_review_effect(&db, 1).await;
    let mut effect_id = first.id.clone();
    engine.run_claimed_outbox_effect(&first).await.unwrap();
    for _ in 1..5 {
        force_due(&db).await;
        let claim = db
            .claim_due_outbox_by_id(&effect_id)
            .await
            .unwrap()
            .unwrap();
        effect_id = claim.id.clone();
        engine.run_claimed_outbox_effect(&claim).await.unwrap();
    }
    let (_, status, reason, _, _, attempts) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref(), attempts),
        ("failed", Some("retries_exhausted"), 5)
    );
}

#[tokio::test]
async fn terminal_provider_reasons_are_honest() {
    for (error, expected) in [
        (
            ForgeError::Unauthorized {
                scope: "repo scope".into(),
            },
            "unauthorized",
        ),
        (
            ForgeError::UnprocessableEntity {
                message: "validation failed elsewhere".into(),
            },
            "rejected",
        ),
    ] {
        let (_tmp, db, engine, pr_id) = setup("head-a").await;
        decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
        let provider = FakeForgeProvider::new();
        provider.insert_pull_request(detail("head-a"));
        provider.push_submit_review_error(error);
        engine.install_forge_review_client_factory(Arc::new(FakeFactory { provider }));
        let claim = claim_review_effect(&db, 1).await;
        engine.run_claimed_outbox_effect(&claim).await.unwrap();
        let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
        assert_eq!(
            (status.as_str(), reason.as_deref()),
            ("failed", Some(expected))
        );
    }

    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    provider.push_get_pull_request_error(ForgeError::NotFound("pull request".into()));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory { provider }));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("failed", Some("not_found"))
    );

    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    provider.push_list_reviews_error(ForgeError::PaginationIncomplete {
        operation: "github pull request reviews".into(),
        pages: 100,
    });
    engine.install_forge_review_client_factory(Arc::new(FakeFactory { provider }));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("failed", Some("review_listing_incomplete"))
    );
}

#[tokio::test]
async fn missing_factory_and_missing_credentials_fail_closed_without_network() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("failed", Some("forge_unavailable"))
    );

    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    engine.install_forge_review_client_factory(Arc::new(UnauthorizedFactory));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("failed", Some("no_credentials"))
    );
}

#[tokio::test]
async fn manual_retry_after_terminal_failure_inserts_a_fresh_dispatch_intent() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let first = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&first).await.unwrap();
    let first_status: String = sqlx::query_scalar("SELECT status FROM outbox_effects WHERE id = ?")
        .bind(&first.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(first_status, "DONE");

    engine.queue_forge_pr_review_post(&pr_id, 1).await.unwrap();
    let rows: Vec<(String, String, i64, String)> = sqlx::query_as(
        "SELECT id, status, attempts, idempotency_key FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW' ORDER BY created_at, id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        rows.len(),
        2,
        "manual retry must create a new per-dispatch intent"
    );
    assert_eq!(rows[0].0, first.id);
    assert_eq!(rows[1].3, format!("forge-submit-review:{pr_id}:1:2"));
    assert_eq!((rows[1].1.as_str(), rows[1].2), ("PENDING", 0));
    let dispatch: i64 = sqlx::query_scalar(
        "SELECT dispatch_seq FROM pull_request_review_postings WHERE pull_request_id = ?",
    )
    .bind(&pr_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(dispatch, 2);
    let (_, status, reason, _, _, attempts) = posting_row(&db, &pr_id).await;
    assert_eq!((status.as_str(), reason, attempts), ("pending", None, 0));
}

#[tokio::test]
async fn github_enterprise_host_decision_is_not_posted_and_has_no_outbox() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let mut ghe = detail("head-a");
    ghe.host = "ghe.corp.example".into();
    ghe.url = "https://ghe.corp.example/opensui/mobile-parity/pull/42".into();
    let pr_id = ForgeRepository::new(&db)
        .upsert_pull_request(&ghe)
        .await
        .unwrap();
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("not_posted", Some("unsupported_forge"))
    );
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(outbox_count, 0);
}

#[tokio::test]
async fn github_enterprise_local_only_decision_cannot_be_posted_later() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let mut ghe = detail("head-a");
    ghe.host = "ghe.corp.example".into();
    let pr_id = ForgeRepository::new(&db)
        .upsert_pull_request(&ghe)
        .await
        .unwrap();
    decide(&engine, &pr_id, "approve", None, false, Some("head-a")).await;
    let err = engine
        .queue_forge_pr_review_post(&pr_id, 1)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        opensui_engine::EngineError::ForgePrReviewPostConflict {
            reason: "not_postable",
            ..
        }
    ));
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(outbox_count, 0);
}

#[tokio::test]
async fn worker_rechecks_changed_host_before_constructing_any_client() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    sqlx::query("UPDATE pull_requests SET host = 'ghe.corp.example' WHERE id = ?")
        .bind(&pr_id)
        .execute(db.pool())
        .await
        .unwrap();
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    let factory = Arc::new(RecordingFactory {
        provider: provider.clone(),
        calls: AtomicUsize::new(0),
        targets: Mutex::new(Vec::new()),
    });
    engine.install_forge_review_client_factory(factory.clone());
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert_eq!(factory.calls.load(Ordering::SeqCst), 0);
    assert!(provider.recorded_review_requests().is_empty());
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("not_posted", Some("unsupported_forge"))
    );
}

#[tokio::test]
async fn target_aware_factory_receives_github_dot_com_host_and_repository() {
    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    let factory = Arc::new(RecordingFactory {
        provider,
        calls: AtomicUsize::new(0),
        targets: Mutex::new(Vec::new()),
    });
    engine.install_forge_review_client_factory(factory.clone());
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();
    assert_eq!(factory.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        factory.targets.lock().unwrap().as_slice(),
        &[(
            "github.com".to_string(),
            "opensui/mobile-parity".to_string()
        )]
    );
}

#[tokio::test]
async fn production_factory_refuses_non_github_dot_com_before_credential_resolution() {
    let err = GitHubEnvReviewClientFactory
        .review_client(&ForgeReviewTarget {
            host: "ghe.corp.example".into(),
            repository: "opensui/mobile-parity".into(),
        })
        .await;
    assert!(
        matches!(err, Err(ForgeError::UnsupportedCapability(_))),
        "expected target refusal"
    );
}

#[tokio::test]
async fn unsupported_forge_and_missing_reviewed_head_are_not_posted() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let engine = OrchestratorEngine::new(
        db.clone(),
        ProviderRegistry::new(),
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    let mut gitlab = detail("head-a");
    gitlab.provider = "gitlab".into();
    gitlab.host = "gitlab.example".into();
    let pr_id = ForgeRepository::new(&db)
        .upsert_pull_request(&gitlab)
        .await
        .unwrap();
    decide(&engine, &pr_id, "approve", None, true, Some("head-a")).await;
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("not_posted", Some("unsupported_forge"))
    );
    assert_eq!(
        initial_posting_audit(&db).await,
        (
            "system".into(),
            "not_posted".into(),
            Some("not_posted".into()),
            Some("unsupported_forge".into())
        )
    );

    let (_tmp, db, engine, pr_id) = setup("head-a").await;
    engine
        .review_forge_pr_with_posting(
            &pr_id,
            "approve",
            None,
            true,
            ReviewHeadExpectation::Unspecified,
            None,
            None,
        )
        .await
        .unwrap();
    let (_, status, reason, _, _, _) = posting_row(&db, &pr_id).await;
    assert_eq!(
        (status.as_str(), reason.as_deref()),
        ("not_posted", Some("no_reviewed_head"))
    );
    assert_eq!(
        initial_posting_audit(&db).await,
        (
            "system".into(),
            "not_posted".into(),
            Some("not_posted".into()),
            Some("no_reviewed_head".into())
        )
    );
    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects WHERE kind = 'FORGE_SUBMIT_REVIEW'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(outbox_count, 0);
}

#[tokio::test]
async fn secret_shaped_comment_is_redacted_from_body_post_and_audit() {
    let redaction = RedactionRegistry::new();
    let secret = format!("{}{}", "ghp_", "a".repeat(32));
    redaction.register_secret(&secret);
    let (_tmp, db, engine, pr_id) = setup_with_redaction("head-a", redaction).await;
    let comment = format!("token is {secret}");
    decide(
        &engine,
        &pr_id,
        "approve",
        Some(&comment),
        true,
        Some("head-a"),
    )
    .await;
    let provider = FakeForgeProvider::new();
    provider.insert_pull_request(detail("head-a"));
    engine.install_forge_review_client_factory(Arc::new(FakeFactory {
        provider: provider.clone(),
    }));
    let claim = claim_review_effect(&db, 1).await;
    engine.run_claimed_outbox_effect(&claim).await.unwrap();

    let requests = provider.recorded_review_requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].body.contains(&secret));
    let stored_body: String = sqlx::query_scalar(
        "SELECT body FROM pull_request_review_postings WHERE pull_request_id = ?",
    )
    .bind(&pr_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(!stored_body.contains(&secret));
    let audit_rows: Vec<String> =
        sqlx::query_scalar("SELECT payload_json FROM audit_events WHERE target_id = ?")
            .bind(&pr_id)
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert!(audit_rows.iter().all(|payload| !payload.contains(&secret)));
}
