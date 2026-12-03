//! Durable GitHub review-posting execution for owner PR decisions.
//!
//! The decision transaction only records intent. This module performs all provider I/O after
//! the outbox claim, behind a per-PR ordering lock and a generation fence.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use opensui_forge::{
    ForgeError, ForgeResult, PullRequestProvider, PullRequestReview, PullRequestReviewState,
    ReviewEvent, SubmitReviewRequest,
};
use opensui_protocol::OutboxEffect;
use serde_json::json;
use sqlx::Row;

use crate::{EngineError, EngineResult, OrchestratorEngine};

const MAX_POST_ATTEMPTS: i64 = 5;
const MAX_REVIEW_BODY_CHARS: usize = 6_000;
const MAX_ERROR_DETAIL_CHARS: usize = 240;
const POSTING_IO_TIMEOUT_SECONDS: u64 = 45;

/// Target identity for a durable review post. The factory receives this before resolving
/// credentials so it can fail closed instead of accidentally constructing a client for the
/// wrong GitHub host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeReviewTarget {
    pub host: String,
    pub repository: String,
}

pub fn is_github_dot_com_posting_target(provider: &str, host: &str) -> bool {
    provider.eq_ignore_ascii_case("github") && host.eq_ignore_ascii_case("github.com")
}

/// Injectable production/test factory. Constructing a client may resolve a credential or
/// invoke `gh`, so it is only called by the posting worker — never inside the decision write.
#[async_trait]
pub trait ForgeReviewClientFactory: Send + Sync {
    async fn review_client(
        &self,
        target: &ForgeReviewTarget,
    ) -> ForgeResult<Arc<dyn PullRequestProvider>>;
}

/// Production GitHub factory. Installation is separate from construction; tests and engine
/// helpers never install it implicitly, and credential resolution happens only when the
/// posting worker is already outside the SQLite transaction.
pub struct GitHubEnvReviewClientFactory;

#[async_trait]
impl ForgeReviewClientFactory for GitHubEnvReviewClientFactory {
    async fn review_client(
        &self,
        target: &ForgeReviewTarget,
    ) -> ForgeResult<Arc<dyn PullRequestProvider>> {
        if !target.host.eq_ignore_ascii_case("github.com") {
            return Err(ForgeError::UnsupportedCapability(format!(
                "review posting is supported only for github.com, not {}",
                target.host
            )));
        }
        let adapter = opensui_github::GitHubForgeAdapter::from_env_or_gh_cli().await?;
        Ok(Arc::new(adapter))
    }
}

#[derive(Debug, Clone)]
struct PostingWork {
    pr_id: String,
    generation: i64,
    decision: String,
    reviewed_head_sha: String,
    body: String,
    repository: String,
    number: u64,
    provider: String,
    host: String,
    next_attempt_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
enum PostingFailure {
    Retry {
        retry_at: DateTime<Utc>,
        detail: String,
    },
    Terminal {
        reason: &'static str,
        detail: String,
    },
}

struct PostingAuditRecord<'a> {
    outcome: &'a str,
    status: Option<&'a str>,
    reason: Option<&'a str>,
    posted_event: Option<&'a str>,
    review_id: Option<&'a str>,
    review_html_url: Option<&'a str>,
    error_detail: Option<&'a str>,
}


async fn posting_io<T>(
    operation: &str,
    future: impl std::future::Future<Output = ForgeResult<T>>,
) -> ForgeResult<T> {
    tokio::time::timeout(
        std::time::Duration::from_secs(POSTING_IO_TIMEOUT_SECONDS),
        future,
    )
    .await
    .map_err(|_| {
        ForgeError::Transport(format!(
            "github {operation} timed out after {POSTING_IO_TIMEOUT_SECONDS} seconds"
        ))
    })?
}

fn normalize_adoption_body(body: &str) -> String {
    body.replace("\r\n", "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}
fn adoptable_review_event(
    review: &PullRequestReview,
    posting_login: &str,
    work: &PostingWork,
    desired_body: &str,
    fallback_body: &str,
) -> Option<ReviewEvent> {
    if !review
        .author_login
        .as_deref()
        .is_some_and(|author| author.eq_ignore_ascii_case(posting_login))
    {
        return None;
    }
    if review.commit_id.as_deref() != Some(work.reviewed_head_sha.as_str()) {
        return None;
    }
    let body = normalize_adoption_body(&review.body);
    let desired_body = normalize_adoption_body(desired_body);
    let fallback_body = normalize_adoption_body(fallback_body);
    match review.state {
        PullRequestReviewState::Approved
            if work.decision == "approve" && body == desired_body =>
        {
            Some(ReviewEvent::Approve)
        }
        PullRequestReviewState::ChangesRequested
            if work.decision == "request_changes" && body == desired_body =>
        {
            Some(ReviewEvent::RequestChanges)
        }
        PullRequestReviewState::Commented if body == fallback_body => Some(ReviewEvent::Comment),
        _ => None,
    }
}

fn short_error_detail(
    redaction: &opensui_vault::RedactionRegistry,
    err: impl std::fmt::Display,
) -> String {
    let redacted = redaction.redact_text(&err.to_string());
    let one_line = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(MAX_ERROR_DETAIL_CHARS).collect()
}

fn is_own_pr_review_rejection(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("own pull request")
        || lower.contains("your own pr")
        || lower.contains("cannot approve your own")
        || lower.contains("can not approve your own")
        || lower.contains("cannot request changes on your own")
        || lower.contains("can not request changes on your own")
}

fn retry_at_for(error: &ForgeError, attempts: i64) -> DateTime<Utc> {
    let exponential = 15_i64 * (1_i64 << (attempts.saturating_sub(1).clamp(0, 4) as u32));
    let retry_after = match error {
        ForgeError::RateLimited {
            retry_after_seconds,
        } => *retry_after_seconds as i64,
        _ => 0,
    };
    Utc::now() + Duration::seconds(exponential.max(retry_after).min(3600))
}

fn classify_posting_error(
    error: &ForgeError,
    attempts: i64,
    redaction: &opensui_vault::RedactionRegistry,
) -> PostingFailure {
    let detail = short_error_detail(redaction, error);
    match error {
        ForgeError::Unauthorized { .. } => PostingFailure::Terminal {
            reason: "unauthorized",
            detail,
        },
        ForgeError::NotFound(_) => PostingFailure::Terminal {
            reason: "not_found",
            detail,
        },
        ForgeError::HeadMismatch { .. } => PostingFailure::Terminal {
            reason: "head_moved",
            detail,
        },
        ForgeError::PaginationIncomplete { .. } => PostingFailure::Terminal {
            reason: "review_listing_incomplete",
            detail,
        },
        ForgeError::UnprocessableEntity { .. } | ForgeError::InvalidInput(_) => {
            PostingFailure::Terminal {
                reason: "rejected",
                detail,
            }
        }
        ForgeError::UnsupportedCapability(_) => PostingFailure::Terminal {
            reason: "forge_unavailable",
            detail,
        },
        _ if attempts < MAX_POST_ATTEMPTS => PostingFailure::Retry {
            retry_at: retry_at_for(error, attempts),
            detail,
        },
        _ => PostingFailure::Terminal {
            reason: "retries_exhausted",
            detail,
        },
    }
}

fn marker_for(pr_id: &str, generation: i64) -> String {
    format!("<!-- opensui-owner-review:pr_id={pr_id}:generation={generation} -->")
}

fn cap_body(body: &str) -> String {
    body.chars().take(MAX_REVIEW_BODY_CHARS).collect()
}

fn review_body(decision: &str, owner_body: &str, marker: &str) -> String {
    let owner_body = cap_body(owner_body);
    let base = if owner_body.trim().is_empty() {
        if decision == "approve" {
            "Approved in OpenSUI.".to_string()
        } else {
            "Changes requested in OpenSUI.".to_string()
        }
    } else {
        owner_body
    };
    format!("{base}\n\n{marker}")
}

fn comment_fallback_body(decision: &str, head_sha: &str, owner_body: &str, marker: &str) -> String {
    let short_head: String = head_sha.chars().take(7).collect();
    let lead = if decision == "approve" {
        format!("Approved in OpenSUI for reviewed head `{short_head}`.")
    } else {
        format!("Changes requested in OpenSUI for reviewed head `{short_head}`.")
    };
    let owner_body = cap_body(owner_body);
    if owner_body.trim().is_empty() {
        format!("{lead}\n\n{marker}")
    } else {
        format!("{lead}\n\n{owner_body}\n\n{marker}")
    }
}

fn event_for_decision(decision: &str) -> ReviewEvent {
    if decision == "approve" {
        ReviewEvent::Approve
    } else {
        ReviewEvent::RequestChanges
    }
}

fn event_as_posted(event: ReviewEvent) -> &'static str {
    match event {
        ReviewEvent::Approve => "APPROVE",
        ReviewEvent::RequestChanges => "REQUEST_CHANGES",
        ReviewEvent::Comment => "COMMENT",
    }
}


impl OrchestratorEngine {
    pub fn install_forge_review_client_factory(&self, factory: Arc<dyn ForgeReviewClientFactory>) {
        *self
            .forge_review_client_factory
            .write()
            .expect("forge review factory lock") = Some(factory);
    }

    pub fn has_forge_review_client_factory(&self) -> bool {
        self.forge_review_client_factory
            .read()
            .expect("forge review factory lock")
            .is_some()
    }

    fn forge_review_lock(&self, pr_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .forge_review_posting_locks
            .lock()
            .expect("forge review posting locks");
        locks
            .entry(pr_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn load_posting_work(
        &self,
        pr_id: &str,
        generation: i64,
    ) -> EngineResult<Option<PostingWork>> {
        let row = sqlx::query(
            r#"SELECT posting.generation, posting.decision, posting.reviewed_head_sha, posting.body,
                      posting.status, posting.next_attempt_at, pr.repository, pr.number, pr.provider, pr.host
               FROM pull_request_review_postings posting
               JOIN pull_requests pr ON pr.id = posting.pull_request_id
               WHERE posting.pull_request_id = ?"#,
        )
        .bind(pr_id)
        .fetch_optional(self.db().pool())
        .await?;
        let Some(row) = row else { return Ok(None) };
        if row.get::<i64, _>("generation") != generation
            || !matches!(
                row.get::<String, _>("status").as_str(),
                "pending" | "posting"
            )
        {
            return Ok(None);
        }
        let Some(head) = row
            .get::<Option<String>, _>("reviewed_head_sha")
            .filter(|head| !head.trim().is_empty() && !head.eq_ignore_ascii_case("unknown"))
        else {
            return Ok(None);
        };
        let number = row.get::<i64, _>("number");
        if number <= 0 {
            return Ok(None);
        }
        Ok(Some(PostingWork {
            pr_id: pr_id.to_string(),
            generation,
            decision: row.get("decision"),
            reviewed_head_sha: head,
            body: row.get("body"),
            repository: row.get("repository"),
            number: number as u64,
            provider: row.get("provider"),
            host: row.get("host"),
            next_attempt_at: row
                .get::<Option<String>, _>("next_attempt_at")
                .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
                .map(|value| value.with_timezone(&Utc)),
        }))
    }

    async fn record_posting_audit(
        &self,
        conn: &mut sqlx::SqliteConnection,
        work: &PostingWork,
        record: PostingAuditRecord<'_>,
    ) -> EngineResult<()> {
        self.audit()
            .record_in_transaction(
                conn,
                "system",
                "opensui",
                "forge.pr.review_post",
                Some("pull_request"),
                Some(&work.pr_id),
                None,
                None,
                json!({
                    "outcome": record.outcome,
                    "generation": work.generation,
                    "decision": work.decision,
                    "reviewed_head_sha": work.reviewed_head_sha,
                    "status": record.status,
                    "reason": record.reason,
                    "posted_event": record.posted_event,
                    "github_review_id": record.review_id,
                    "github_review_html_url": record.review_html_url,
                    "error_detail": record.error_detail,
                }),
            )
            .await?;
        Ok(())
    }

    async fn audit_superseded(&self, work: &PostingWork, outcome_detail: &str) -> EngineResult<()> {
        self.audit()
            .record(
                "system",
                "opensui",
                "forge.pr.review_post",
                Some("pull_request"),
                Some(&work.pr_id),
                None,
                None,
                json!({
                    "outcome": "superseded",
                    "generation": work.generation,
                    "decision": work.decision,
                    "reviewed_head_sha": work.reviewed_head_sha,
                    "error_detail": outcome_detail,
                }),
            )
            .await?;
        Ok(())
    }

    async fn mark_posting_attempt(&self, work: &PostingWork) -> EngineResult<Option<i64>> {
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let now = Utc::now().to_rfc3339();
        let result = sqlx::query(
            r#"UPDATE pull_request_review_postings
               SET status = 'posting', reason = NULL,
                   attempt_count = attempt_count + 1,
                   next_attempt_at = NULL,
                   first_attempted_at = COALESCE(first_attempted_at, ?),
                   last_attempted_at = ?, updated_at = ?
               WHERE pull_request_id = ? AND generation = ? AND status IN ('pending', 'posting')
               RETURNING attempt_count"#,
        )
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .bind(&work.pr_id)
        .bind(work.generation)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(result) = result else {
            drop(tx);
            return Ok(None);
        };
        let attempt_count = result.get::<i64, _>("attempt_count");
        self.record_posting_audit(
            &mut tx,
            work,
            PostingAuditRecord {
                outcome: "attempt_started",
                status: Some("posting"),
                reason: None,
                posted_event: None,
                review_id: None,
                review_html_url: None,
                error_detail: None,
            },
        )
        .await?;
        tx.commit().await?;
        self.broadcast_forge_pr_update(&work.pr_id).await;
        Ok(Some(attempt_count))
    }

    async fn finish_posting_success(
        &self,
        work: &PostingWork,
        event: ReviewEvent,
        review_id: &str,
        review_html_url: Option<&str>,
        adopted: bool,
    ) -> EngineResult<()> {
        let status = if event == ReviewEvent::Comment {
            "posted_as_comment"
        } else {
            "posted"
        };
        let reason = (event == ReviewEvent::Comment).then_some("own_pull_request");
        let posted_event = event_as_posted(event);
        let now = Utc::now().to_rfc3339();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query(
            r#"UPDATE pull_request_review_postings
               SET status = ?, reason = ?, github_review_id = ?, github_review_html_url = ?,
                   posted_event = ?, error_detail = NULL, next_attempt_at = NULL, posted_at = ?, updated_at = ?
               WHERE pull_request_id = ? AND generation = ? AND status = 'posting'"#,
        )
        .bind(status)
        .bind(reason)
        .bind(review_id)
        .bind(review_html_url)
        .bind(posted_event)
        .bind(&now)
        .bind(&now)
        .bind(&work.pr_id)
        .bind(work.generation)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            drop(tx);
            self.audit_superseded(work, "posting generation changed before success settlement")
                .await?;
            return Ok(());
        }
        self.record_posting_audit(
            &mut tx,
            work,
            PostingAuditRecord {
                outcome: if adopted { "adopted_existing_review" } else { "posted" },
                status: Some(status),
                reason,
                posted_event: Some(posted_event),
                review_id: Some(review_id),
                review_html_url,
                error_detail: None,
            },
        )
        .await?;
        tx.commit().await?;
        self.broadcast_forge_pr_update(&work.pr_id).await;
        Ok(())
    }

    async fn finish_posting_terminal_failure(
        &self,
        work: &PostingWork,
        reason: &'static str,
        detail: &str,
    ) -> EngineResult<()> {
        let terminal_status = if reason == "unsupported_forge" {
            "not_posted"
        } else {
            "failed"
        };
        let now = Utc::now().to_rfc3339();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query(
            r#"UPDATE pull_request_review_postings
               SET status = ?, reason = ?, error_detail = ?, next_attempt_at = NULL, updated_at = ?
               WHERE pull_request_id = ? AND generation = ? AND status = 'posting'"#,
        )
        .bind(terminal_status)
        .bind(reason)
        .bind(detail)
        .bind(&now)
        .bind(&work.pr_id)
        .bind(work.generation)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            drop(tx);
            self.audit_superseded(work, "posting generation changed before failure settlement")
                .await?;
            return Ok(());
        }
        self.record_posting_audit(
            &mut tx,
            work,
            PostingAuditRecord {
                outcome: terminal_status,
                status: Some(terminal_status),
                reason: Some(reason),
                posted_event: None,
                review_id: None,
                review_html_url: None,
                error_detail: Some(detail),
            },
        )
        .await?;
        tx.commit().await?;
        self.broadcast_forge_pr_update(&work.pr_id).await;
        Ok(())
    }

    async fn finish_posting_retry_state(
        &self,
        work: &PostingWork,
        detail: &str,
        retry_at: DateTime<Utc>,
    ) -> EngineResult<bool> {
        let now = Utc::now().to_rfc3339();
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query(
            r#"UPDATE pull_request_review_postings
               SET status = 'pending', reason = NULL, error_detail = ?, next_attempt_at = ?, updated_at = ?
               WHERE pull_request_id = ? AND generation = ? AND status = 'posting'"#,
        )
        .bind(detail)
        .bind(retry_at.to_rfc3339())
        .bind(&now)
        .bind(&work.pr_id)
        .bind(work.generation)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            drop(tx);
            self.audit_superseded(work, "posting generation changed before retry settlement")
                .await?;
            return Ok(false);
        }
        self.record_posting_audit(
            &mut tx,
            work,
            PostingAuditRecord {
                outcome: "retry_scheduled",
                status: Some("pending"),
                reason: None,
                posted_event: None,
                review_id: None,
                review_html_url: None,
                error_detail: Some(detail),
            },
        )
        .await?;
        tx.commit().await?;
        self.broadcast_forge_pr_update(&work.pr_id).await;
        tracing::debug!(
            pr_id = %work.pr_id,
            generation = work.generation,
            retry_at = %retry_at,
            "GitHub review posting scheduled for retry"
        );
        Ok(true)
    }

    async fn execute_posting_attempt(
        &self,
        work: &PostingWork,
        posting_attempt: i64,
    ) -> EngineResult<()> {
        if !is_github_dot_com_posting_target(&work.provider, &work.host) {
            return self
                .finish_posting_terminal_failure(
                    work,
                    "unsupported_forge",
                    "review posting is supported only for github.com pull requests",
                )
                .await;
        }
        let target = ForgeReviewTarget {
            host: work.host.clone(),
            repository: work.repository.clone(),
        };
        let Some(factory) = self
            .forge_review_client_factory
            .read()
            .expect("forge review factory lock")
            .clone()
        else {
            return self
                .finish_posting_terminal_failure(
                    work,
                    "forge_unavailable",
                    "no GitHub review client factory is installed",
                )
                .await;
        };
        let client = match posting_io("review client setup", factory.review_client(&target)).await {
            Ok(client) => client,
            Err(ForgeError::Unauthorized { .. }) => {
                return self
                    .finish_posting_terminal_failure(
                        work,
                        "no_credentials",
                        "no GitHub credential is configured",
                    )
                    .await;
            }
            Err(err) => {
                return self
                    .finish_posting_terminal_failure(
                        work,
                        "forge_unavailable",
                        &short_error_detail(self.redaction(), err),
                    )
                    .await;
            }
        };

        let marker = marker_for(&work.pr_id, work.generation);
        let desired_event = event_for_decision(&work.decision);
        let result: ForgeResult<(ReviewEvent, String, Option<String>, bool)> = async {
            let canonical = posting_io(
                "pull request canonical read",
                client.get_pull_request(&work.repository, work.number),
            )
            .await?;
            if !canonical
                .head_sha
                .eq_ignore_ascii_case(&work.reviewed_head_sha)
            {
                return Err(ForgeError::HeadMismatch {
                    expected: work.reviewed_head_sha.clone(),
                    actual: canonical.head_sha,
                });
            }

            let body = review_body(&work.decision, &work.body, &marker);
            let fallback_body = comment_fallback_body(
                &work.decision,
                &work.reviewed_head_sha,
                &work.body,
                &marker,
            );
            // Crash-after-POST recovery happens before submission, but the predictable marker
            // is only corroborating evidence. Identity, reviewed commit, exact raw state,
            // exact deterministic body, and a complete scan are all mandatory.
            let posting_login = posting_io(
                "authenticated user read",
                client.authenticated_review_login(),
            )
            .await
            .ok()
            .flatten();
            let listing = posting_io(
                "pull request review listing",
                client.list_reviews(&work.repository, work.number),
            )
            .await?;
            if listing.complete {
                if let Some(posting_login) = posting_login.as_deref() {
                    if let Some((event, review)) = listing.reviews.iter().find_map(|review| {
                        adoptable_review_event(
                            review,
                            posting_login,
                            work,
                            &body,
                            &fallback_body,
                        )
                        .map(|event| (event, review))
                    }) {
                        return Ok((event, review.id.clone(), review.html_url.clone(), true));
                    }
                }
            }

            let request = SubmitReviewRequest {
                expected_head_sha: work.reviewed_head_sha.clone(),
                event: desired_event,
                body,
                line_comments: vec![],
            };
            match posting_io(
                "review submission",
                client.submit_review(&work.repository, work.number, &request),
            )
            .await
            {
                Ok(submitted) => Ok((desired_event, submitted.id, submitted.html_url, false)),
                Err(ForgeError::UnprocessableEntity { message })
                    if desired_event != ReviewEvent::Comment
                        && is_own_pr_review_rejection(&message) =>
                {
                    // Exactly one fallback. If GitHub rejects the COMMENT as well, that error
                    // is classified normally below rather than looping through more writes.
                    let fallback_request = SubmitReviewRequest {
                        expected_head_sha: work.reviewed_head_sha.clone(),
                        event: ReviewEvent::Comment,
                        body: fallback_body.clone(),
                        line_comments: vec![],
                    };
                    let submitted = posting_io(
                        "comment fallback review submission",
                        client.submit_review(&work.repository, work.number, &fallback_request),
                    )
                    .await?;
                    Ok((
                        ReviewEvent::Comment,
                        submitted.id,
                        submitted.html_url,
                        false,
                    ))
                }
                Err(err) => Err(err),
            }
        }
        .await;

        match result {
            Ok((event, review_id, review_url, adopted)) => {
                self.finish_posting_success(work, event, &review_id, review_url.as_deref(), adopted)
                    .await
            }
            Err(err) => {
                match classify_posting_error(&err, posting_attempt, self.redaction()) {
                    PostingFailure::Terminal { reason, detail } => {
                        self.finish_posting_terminal_failure(work, reason, &detail)
                            .await
                    }
                    PostingFailure::Retry { retry_at, detail } => {
                        if self
                            .finish_posting_retry_state(work, &detail, retry_at)
                            .await?
                        {
                            Err(EngineError::ForgeReviewPostRetry {
                                message: detail,
                                retry_at,
                            })
                        } else {
                            Ok(())
                        }
                    }
                }
            }
        }
    }

    pub(crate) async fn run_forge_submit_review_effect(
        self: &Arc<Self>,
        effect: &OutboxEffect,
    ) -> EngineResult<()> {
        let Some(pr_id) = effect.payload.get("pr_id").and_then(|v| v.as_str()) else {
            return Err(EngineError::InvalidState(
                "forge review posting outbox missing pr_id".into(),
            ));
        };
        let Some(generation) = effect.payload.get("generation").and_then(|v| v.as_i64()) else {
            return Err(EngineError::InvalidState(
                "forge review posting outbox missing generation".into(),
            ));
        };

        let lock = self.forge_review_lock(pr_id);
        let _guard = lock.lock().await;
        let Some(work) = self.load_posting_work(pr_id, generation).await? else {
            return Ok(());
        };
        if let Some(next_attempt_at) = work
            .next_attempt_at
            .filter(|retry_at| *retry_at > Utc::now())
        {
            return Err(EngineError::ForgeReviewPostRetry {
                message: "posting backoff has not elapsed".into(),
                retry_at: next_attempt_at,
            });
        }
        let Some(posting_attempt) = self.mark_posting_attempt(&work).await? else {
            return Ok(());
        };
        self.execute_posting_attempt(&work, posting_attempt).await
    }
}

#[allow(dead_code)]
fn _assert_hashmap_send_sync(_: HashMap<String, Arc<tokio::sync::Mutex<()>>>) {}
