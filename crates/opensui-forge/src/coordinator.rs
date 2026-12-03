use chrono::{DateTime, Duration, Utc};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};

use crate::ci_healer::{
    build_failure_packet, classify_failure, AutoHealAction, CiFailurePacket, HealingBudget,
    HealingBudgetInput, LogReducer,
};
use crate::error::{ForgeError, ForgeResult};
use crate::merge_governor::{assert_can_write_at_head, SecretScanner};
use crate::provider::{
    ForgeProvider, MergePullRequestRequest, MergePullRequestResult, SubmitReviewRequest,
};
use crate::repo::{ActiveWatchTarget, AutoFixAttemptInput, CiRunRecordInput, ForgeRepository};
use crate::types::{
    blake3_hex, CheckAnnotation, CheckConclusion, CheckRun, CheckStatus, PullRequestDetail,
    PullRequestState,
};
use crate::watch::{
    evaluate_watch_transition, next_poll_delay_seconds, WakeIntent, WatchLifecycle,
};

/// Structured autonomous-action intents emitted by one watch tick. They are deterministic,
/// carry idempotency keys, and are safe for `opensui-engine` to persist in its outbox in Wave 4B.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ForgeActionIntent {
    RerunFlakyCheck {
        watch_id: String,
        thread_id: String,
        pull_request_id: String,
        repository: String,
        pr_number: u64,
        head_sha: String,
        check_name: String,
        check_external_id: String,
        failure_signature: String,
        idempotency_key: String,
    },
    DelegateTargetedCiFix {
        watch_id: String,
        thread_id: String,
        pull_request_id: String,
        repository: String,
        pr_number: u64,
        head_sha: String,
        packet: Box<CiFailurePacket>,
        idempotency_key: String,
    },
    EscalateNeedsYou {
        watch_id: String,
        thread_id: String,
        pull_request_id: String,
        repository: String,
        pr_number: u64,
        head_sha: String,
        check_name: Option<String>,
        failure_signature: Option<String>,
        reason: String,
        idempotency_key: String,
    },
    RegenerateReviewGuide {
        watch_id: String,
        thread_id: String,
        pull_request_id: String,
        repository: String,
        pr_number: u64,
        head_sha: String,
        reason: String,
        idempotency_key: String,
    },
    MarkMerged {
        watch_id: String,
        thread_id: String,
        pull_request_id: String,
        repository: String,
        pr_number: u64,
        head_sha: String,
        merged_at: Option<DateTime<Utc>>,
        merge_commit_sha: Option<String>,
        idempotency_key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForgeWatchWake {
    pub watch_id: String,
    pub thread_id: String,
    pub pull_request_id: String,
    pub repository: String,
    pub pr_number: u64,
    pub intent: WakeIntent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeWatchSyncError {
    pub watch_id: String,
    pub repository: String,
    pub pr_number: u64,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ForgeWatchTickReport {
    pub watched: usize,
    pub synced: usize,
    pub wake_intents: Vec<ForgeWatchWake>,
    pub action_intents: Vec<ForgeActionIntent>,
    pub errors: Vec<ForgeWatchSyncError>,
}

/// Coordinates canonical PR synchronization, durable watch evaluation, CI failure
/// classification, and anti-runaway autonomous-action intent emission. The tick performs no
/// host mutations; review/merge writes are exposed only through the explicitly pinned methods.
pub struct ForgeWatchCoordinator<'db, P: ForgeProvider> {
    provider: P,
    repository: ForgeRepository<'db>,
    redaction: RedactionRegistry,
    secret_scanner: SecretScanner,
    healing_budget: HealingBudget,
}

impl<'db, P: ForgeProvider> ForgeWatchCoordinator<'db, P> {
    pub fn new(provider: P, repository: ForgeRepository<'db>) -> Self {
        Self {
            provider,
            repository,
            redaction: RedactionRegistry::new(),
            secret_scanner: SecretScanner::default(),
            healing_budget: HealingBudget::default(),
        }
    }

    pub fn with_redaction(mut self, redaction: RedactionRegistry) -> Self {
        self.redaction = redaction;
        self
    }

    pub fn with_healing_budget(mut self, healing_budget: HealingBudget) -> Self {
        self.healing_budget = healing_budget;
        self
    }

    pub fn provider(&self) -> &P {
        &self.provider
    }

    pub fn repository(&self) -> &ForgeRepository<'db> {
        &self.repository
    }

    /// Execute one sequential, crash-safe watch pass over every durable active watch.
    /// Providers such as the GitHub adapter apply ETag conditional reads inside their canonical
    /// fetch path; this coordinator never trusts webhook payload state. Initial baselines update
    /// durable fingerprints without waking or auto-healing pre-existing failures.
    pub async fn tick(&self, now: DateTime<Utc>) -> ForgeResult<ForgeWatchTickReport> {
        let targets = self.repository.list_active_watch_targets().await?;
        let mut report = ForgeWatchTickReport {
            watched: targets.len(),
            ..Default::default()
        };
        for target in targets {
            match self.sync_watch(&target, now).await {
                Ok(outcome) => {
                    report.synced += 1;
                    report.wake_intents.extend(outcome.wakes);
                    report.action_intents.extend(outcome.actions);
                }
                Err(error) => report.errors.push(ForgeWatchSyncError {
                    watch_id: target.watch_id.clone(),
                    repository: target.repository.clone(),
                    pr_number: target.number,
                    error: self.redacted_text(&error.to_string()),
                }),
            }
        }
        Ok(report)
    }

    /// Submit a review only after a fresh canonical read proves the expected head is still exact.
    pub async fn submit_review_pinned(
        &self,
        repository: &str,
        number: u64,
        request: &SubmitReviewRequest,
    ) -> ForgeResult<crate::provider::SubmittedReview> {
        let canonical = self.provider.get_pull_request(repository, number).await?;
        assert_can_write_at_head(&canonical.head_sha, &request.expected_head_sha)?;
        self.provider
            .submit_review(repository, number, request)
            .await
    }

    /// Merge or arm host auto-merge only after a fresh canonical read proves the expected head.
    pub async fn merge_pr_pinned(
        &self,
        repository: &str,
        number: u64,
        request: &MergePullRequestRequest,
    ) -> ForgeResult<MergePullRequestResult> {
        let canonical = self.provider.get_pull_request(repository, number).await?;
        assert_can_write_at_head(&canonical.head_sha, &request.expected_head_sha)?;
        self.provider
            .merge_pull_request(repository, number, request)
            .await
    }

    async fn sync_watch(
        &self,
        target: &ActiveWatchTarget,
        now: DateTime<Utc>,
    ) -> ForgeResult<WatchSyncOutcome> {
        let previous = target.state.clone();
        let detail = match self
            .provider
            .get_pull_request(&target.repository, target.number)
            .await
        {
            Ok(detail) => detail,
            Err(error) => {
                self.record_read_failure(target, now).await?;
                return Err(error);
            }
        };
        let remarks = match self
            .provider
            .list_remarks(&target.repository, target.number)
            .await
        {
            Ok(remarks) => remarks,
            Err(ForgeError::UnsupportedCapability(_)) => Vec::new(),
            Err(error) => {
                self.record_read_failure(target, now).await?;
                return Err(error);
            }
        };

        self.repository.upsert_pull_request(&detail).await?;
        let initial_baseline = previous.baseline_head_sha.is_none() && previous.head_sha.is_none();
        let head_moved = previous
            .head_sha
            .as_deref()
            .is_some_and(|old| old != detail.head_sha);
        let mut evaluation =
            evaluate_watch_transition(&previous, &detail, Some(remarks.as_slice()), now);
        if initial_baseline {
            evaluation.wake_intent = None;
        }

        let mut actions = Vec::new();
        if head_moved {
            self.repository
                .mark_review_guides_stale_for_new_head(&target.pull_request_id, &detail.head_sha)
                .await?;
            actions.push(ForgeActionIntent::RegenerateReviewGuide {
                watch_id: target.watch_id.clone(),
                thread_id: target.thread_id.clone(),
                pull_request_id: target.pull_request_id.clone(),
                repository: target.repository.clone(),
                pr_number: target.number,
                head_sha: detail.head_sha.clone(),
                reason: "head SHA moved; all prior-head review guides were marked stale".into(),
                idempotency_key: format!("watch:{}:guide:{}", target.watch_id, detail.head_sha),
            });
        }

        if matches!(detail.state, PullRequestState::Merged)
            && evaluation
                .watch_end
                .as_ref()
                .is_some_and(|end| matches!(end.state, WatchLifecycle::Merged))
        {
            actions.push(ForgeActionIntent::MarkMerged {
                watch_id: target.watch_id.clone(),
                thread_id: target.thread_id.clone(),
                pull_request_id: target.pull_request_id.clone(),
                repository: target.repository.clone(),
                pr_number: target.number,
                head_sha: detail.head_sha.clone(),
                merged_at: detail.merged_at,
                merge_commit_sha: detail.merge_commit_sha.clone(),
                idempotency_key: format!("watch:{}:merged:{}", target.watch_id, detail.head_sha),
            });
        }

        if !initial_baseline && matches!(detail.state, PullRequestState::Open) {
            self.classify_new_ci_failures(target, &previous, &detail, head_moved, &mut actions)
                .await?;
        }

        let minutes_since_update = (now - detail.updated_at).num_minutes().max(0);
        let delay = next_poll_delay_seconds(
            evaluation.next_state.checks_pending.unwrap_or(0) > 0,
            minutes_since_update,
            evaluation.next_state.consecutive_read_failures,
        );
        evaluation.next_state.next_poll_after = Some(now + Duration::seconds(delay as i64));
        self.repository
            .save_watch_state_by_id(&target.watch_id, &evaluation.next_state)
            .await?;

        let wakes = evaluation.wake_intent.map(|intent| ForgeWatchWake {
            watch_id: target.watch_id.clone(),
            thread_id: target.thread_id.clone(),
            pull_request_id: target.pull_request_id.clone(),
            repository: target.repository.clone(),
            pr_number: target.number,
            intent,
        });
        Ok(WatchSyncOutcome {
            wakes: wakes.into_iter().collect(),
            actions,
        })
    }

    async fn classify_new_ci_failures(
        &self,
        target: &ActiveWatchTarget,
        previous: &crate::watch::PrWatchState,
        detail: &PullRequestDetail,
        head_moved: bool,
        actions: &mut Vec<ForgeActionIntent>,
    ) -> ForgeResult<()> {
        for check in detail.checks.iter().filter(|check| check.is_failure()) {
            let is_new_failure = head_moved || !previous.failed_checks.contains(&check.name);
            if !is_new_failure {
                continue;
            }
            let action = self
                .classify_failure_and_build_intent(target, detail, check)
                .await?;
            actions.push(action);
        }
        Ok(())
    }

    async fn classify_failure_and_build_intent(
        &self,
        target: &ActiveWatchTarget,
        detail: &PullRequestDetail,
        check: &CheckRun,
    ) -> ForgeResult<ForgeActionIntent> {
        let annotations =
            redact_annotations(&check.annotations, &self.redaction, self.secret_scanner);
        let raw_log = if self.provider.pull_request_capabilities().ci_log_tail {
            match self
                .provider
                .fetch_ci_log_tail(
                    &target.repository,
                    check,
                    crate::ci_healer::DEFAULT_LOG_TAIL_CHARS,
                )
                .await
            {
                Ok(tail) => tail.log_tail,
                Err(_) if !annotations.is_empty() => annotations
                    .iter()
                    .map(|annotation| annotation.message.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(_) => String::new(),
            }
        } else {
            annotations
                .iter()
                .map(|annotation| annotation.message.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let reduced = LogReducer::default().reduce(&raw_log, &annotations, Some(&self.redaction));
        let classification = classify_failure(&reduced);
        let classification_json = serde_json::to_value(&classification)?;
        let ci_run_id = self
            .repository
            .record_ci_run(&CiRunRecordInput {
                pull_request_id: target.pull_request_id.clone(),
                provider: detail.provider.clone(),
                host: detail.host.clone(),
                repository: target.repository.clone(),
                pr_number: target.number,
                head_sha: detail.head_sha.clone(),
                check_name: check.name.clone(),
                workflow_name: check.workflow_name.clone(),
                external_id: Some(check.external_id.clone()),
                url: check.url.clone().or_else(|| check.details_url.clone()),
                status: check_status_str(check.status).into(),
                conclusion: check
                    .conclusion
                    .map(check_conclusion_str)
                    .map(str::to_string),
                required: check.required,
                started_at: check.started_at,
                completed_at: check.completed_at,
                log_tail: Some(reduced.text.clone()),
                log_truncated: reduced.truncated,
                annotations: annotations.clone(),
                failure_signature: Some(classification.failure_signature.clone()),
                classification: Some(classification.class.as_str().into()),
                classification_json,
                rerun_count: 0,
            })
            .await?;

        let reruns_for_check = self
            .repository
            .count_ci_rerun_requests(&target.pull_request_id, &check.name)
            .await?;
        let targeted_fixes = self
            .repository
            .count_auto_fix_attempts(&target.pull_request_id, Some("targeted_fix"))
            .await?;
        let prior_identical_targeted = self
            .repository
            .count_identical_targeted_fix_attempts(
                &target.pull_request_id,
                &classification.failure_signature,
            )
            .await?;
        let failed_cycles = self
            .repository
            .count_auto_fix_attempts(&target.pull_request_id, Some("failed_heal_cycle"))
            .await?;
        let budget_input = HealingBudgetInput {
            reruns_for_check,
            auto_fix_pushes_for_pr: targeted_fixes,
            // Include the current deterministic observation so the first repeat after one
            // recorded targeted fix escalates instead of looping forever.
            identical_failure_signature_attempts: prior_identical_targeted.saturating_add(1),
            failed_heal_cycles_for_pr: failed_cycles,
            auto_fix_runtime_minutes: 0,
            human_pushed_after_baseline: false,
        };
        let decision = crate::ci_healer::evaluate_auto_heal_action(
            classification.class,
            self.healing_budget,
            &budget_input,
        );
        let packet = build_failure_packet(
            &detail.provider,
            &target.repository,
            target.number,
            &detail.head_sha,
            &check.name,
            check.url.clone().or_else(|| check.details_url.clone()),
            check
                .conclusion
                .map(check_conclusion_str)
                .unwrap_or("unknown"),
            check.workflow_name.clone(),
            Some(check.external_id.clone()),
            reduced.text,
            annotations,
            vec![detail.head_sha.clone()],
            detail.files.iter().map(|file| file.path.clone()).collect(),
            Vec::new(),
            crate::ci_healer::CiFailureHistory {
                same_signature_count: prior_identical_targeted.saturating_add(1),
                rerun_count: reruns_for_check,
                fix_push_count: targeted_fixes,
            },
        );
        let prompt_digest = blake3_hex(serde_json::to_string(&packet)?.as_bytes());
        let key_base = format!(
            "watch:{}:{}:{}:{}",
            target.watch_id, detail.head_sha, check.name, classification.failure_signature
        );

        match decision.action {
            AutoHealAction::RerunCheck => {
                self.record_attempt(
                    target,
                    Some(&ci_run_id),
                    "ci_rerun",
                    &classification.failure_signature,
                    &prompt_digest,
                    &detail.head_sha,
                )
                .await?;
                Ok(ForgeActionIntent::RerunFlakyCheck {
                    watch_id: target.watch_id.clone(),
                    thread_id: target.thread_id.clone(),
                    pull_request_id: target.pull_request_id.clone(),
                    repository: target.repository.clone(),
                    pr_number: target.number,
                    head_sha: detail.head_sha.clone(),
                    check_name: check.name.clone(),
                    check_external_id: check.external_id.clone(),
                    failure_signature: classification.failure_signature.clone(),
                    idempotency_key: format!("{key_base}:rerun"),
                })
            }
            AutoHealAction::OpenTargetedFix => {
                self.record_attempt(
                    target,
                    Some(&ci_run_id),
                    "targeted_fix",
                    &classification.failure_signature,
                    &prompt_digest,
                    &detail.head_sha,
                )
                .await?;
                Ok(ForgeActionIntent::DelegateTargetedCiFix {
                    watch_id: target.watch_id.clone(),
                    thread_id: target.thread_id.clone(),
                    pull_request_id: target.pull_request_id.clone(),
                    repository: target.repository.clone(),
                    pr_number: target.number,
                    head_sha: detail.head_sha.clone(),
                    packet: Box::new(packet),
                    idempotency_key: format!("{key_base}:targeted-fix"),
                })
            }
            AutoHealAction::WaitForHuman
            | AutoHealAction::EscalateNeedsYou
            | AutoHealAction::HaltHumanBranchChanged => Ok(ForgeActionIntent::EscalateNeedsYou {
                watch_id: target.watch_id.clone(),
                thread_id: target.thread_id.clone(),
                pull_request_id: target.pull_request_id.clone(),
                repository: target.repository.clone(),
                pr_number: target.number,
                head_sha: detail.head_sha.clone(),
                check_name: Some(check.name.clone()),
                failure_signature: Some(classification.failure_signature.clone()),
                reason: decision.reasons.join("; "),
                idempotency_key: format!("{key_base}:needs-you"),
            }),
        }
    }

    async fn record_attempt(
        &self,
        target: &ActiveWatchTarget,
        ci_run_id: Option<&str>,
        kind: &str,
        failure_signature: &str,
        prompt_digest: &str,
        head_sha: &str,
    ) -> ForgeResult<String> {
        self.repository
            .record_auto_fix_attempt(&AutoFixAttemptInput {
                pull_request_id: target.pull_request_id.clone(),
                ci_run_id: ci_run_id.map(str::to_string),
                thread_id: Some(target.thread_id.clone()),
                delegated_task_id: None,
                kind: kind.into(),
                status: "requested".into(),
                failure_signature: Some(failure_signature.into()),
                prompt_digest: prompt_digest.into(),
                base_head_sha: Some(head_sha.into()),
                pushed_commit_sha: None,
                verify_passed: None,
                error_summary: None,
            })
            .await
    }

    async fn record_read_failure(
        &self,
        target: &ActiveWatchTarget,
        now: DateTime<Utc>,
    ) -> ForgeResult<()> {
        let mut state = target.state.clone();
        state.consecutive_read_failures = state.consecutive_read_failures.saturating_add(1);
        if state.consecutive_read_failures >= 8 {
            state.lifecycle = WatchLifecycle::Failed;
        } else {
            let delay = next_poll_delay_seconds(false, 0, state.consecutive_read_failures);
            state.next_poll_after = Some(now + Duration::seconds(delay as i64));
        }
        self.repository
            .save_watch_state_by_id(&target.watch_id, &state)
            .await
    }

    fn redacted_text(&self, text: &str) -> String {
        self.redaction
            .redact_text(&self.secret_scanner.redact_text(text))
    }
}

struct WatchSyncOutcome {
    wakes: Vec<ForgeWatchWake>,
    actions: Vec<ForgeActionIntent>,
}

fn redact_annotations(
    annotations: &[CheckAnnotation],
    redaction: &RedactionRegistry,
    scanner: SecretScanner,
) -> Vec<CheckAnnotation> {
    annotations
        .iter()
        .cloned()
        .map(|mut annotation| {
            annotation.message = redaction.redact_text(&scanner.redact_text(&annotation.message));
            annotation
        })
        .collect()
}

fn check_status_str(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Queued => "queued",
        CheckStatus::InProgress => "in_progress",
        CheckStatus::Pending => "pending",
        CheckStatus::Completed => "completed",
        CheckStatus::Unknown => "unknown",
    }
}

fn check_conclusion_str(conclusion: CheckConclusion) -> &'static str {
    match conclusion {
        CheckConclusion::Success => "success",
        CheckConclusion::Failure => "failure",
        CheckConclusion::Cancelled => "cancelled",
        CheckConclusion::TimedOut => "timed_out",
        CheckConclusion::ActionRequired => "action_required",
        CheckConclusion::Neutral => "neutral",
        CheckConclusion::Skipped => "skipped",
        CheckConclusion::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide_engine::{ReviewGuideEngine, ReviewGuideInput};
    use crate::provider::{MergeMethod, ReviewEvent};
    use crate::testing::FakeForgeProvider;
    use crate::types::{Mergeability, ReviewDecision};
    use opensui_db::Database;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    async fn seed_thread(db: &Database) {
        let ts = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO agents (id,name,role_title,workspace_path,droplet_config_json,primary_provider,primary_model,created_at,updated_at) VALUES ('agt','agent','role','/tmp','{}','mock','mock',?,?)")
            .bind(&ts).bind(&ts).execute(db.pool()).await.unwrap();
        sqlx::query("INSERT INTO threads (id,agent_id,title,provider,model,created_at,updated_at) VALUES ('thr','agt','thread','mock','mock',?,?)")
            .bind(&ts).bind(&ts).execute(db.pool()).await.unwrap();
    }

    fn check(name: &str, conclusion: Option<CheckConclusion>) -> CheckRun {
        CheckRun {
            external_id: format!("check-{name}"),
            name: name.into(),
            workflow_name: Some("CI".into()),
            status: if conclusion.is_some() {
                CheckStatus::Completed
            } else {
                CheckStatus::InProgress
            },
            conclusion,
            required: true,
            url: None,
            details_url: None,
            started_at: None,
            completed_at: None,
            annotations: Vec::new(),
        }
    }

    fn detail(head: &str, checks: Vec<CheckRun>) -> PullRequestDetail {
        PullRequestDetail {
            provider: "github".into(),
            host: "github.com".into(),
            repository: "org/repo".into(),
            number: 42,
            url: "https://github.com/org/repo/pull/42".into(),
            title: "PR".into(),
            body: String::new(),
            author: None,
            head_branch: "feature".into(),
            base_branch: "main".into(),
            head_sha: head.into(),
            state: PullRequestState::Open,
            is_draft: false,
            mergeability: Mergeability::Mergeable,
            rebase_required: Some(false),
            review_decision: ReviewDecision::ReviewRequired,
            checks,
            labels: Vec::new(),
            reviewers: Vec::new(),
            additions: 1,
            deletions: 1,
            changed_files: 1,
            files: Vec::new(),
            updated_at: now(),
            merged_at: None,
            closed_at: None,
            merge_commit_sha: None,
            merge_queue_removal_id: None,
            raw: serde_json::Value::Null,
        }
    }

    async fn fixture() -> (Database, FakeForgeProvider, String, String) {
        let db = Database::connect_in_memory().await.unwrap();
        seed_thread(&db).await;
        let provider = FakeForgeProvider::new();
        let first = detail(
            "head-0",
            vec![check("unit", Some(CheckConclusion::Success))],
        );
        provider.insert_pull_request(first.clone());
        let repo = ForgeRepository::new(&db);
        let pr_id = repo.upsert_pull_request(&first).await.unwrap();
        repo.link_thread_pull_request("thr", &pr_id, "test", "system")
            .await
            .unwrap();
        let watch_id = repo
            .upsert_watch(
                "thr",
                &pr_id,
                crate::watch::WatchUntil::Merged,
                &Default::default(),
            )
            .await
            .unwrap();
        (db, provider, pr_id, watch_id)
    }

    #[tokio::test]
    async fn tick_baseline_flaky_delegate_escalate_and_stale_guide() {
        let (db, provider, pr_id, _watch_id) = fixture().await;
        let guide = ReviewGuideEngine::default()
            .generate(ReviewGuideInput {
                head_sha: "head-0".into(),
                title: "initial".into(),
                files: Vec::new(),
                unified_diff: None,
                checks: Vec::new(),
                verification_commands: Vec::new(),
                visual_evidence: Vec::new(),
                coverage_notes: None,
                guide_version: 1,
                generated_at: None,
            })
            .unwrap()
            .guide;
        {
            let repo = ForgeRepository::new(&db);
            repo.insert_review_guide(&pr_id, &guide, true)
                .await
                .unwrap();
        }
        let coordinator = ForgeWatchCoordinator::new(provider.clone(), ForgeRepository::new(&db));
        let baseline = coordinator.tick(now()).await.unwrap();
        assert_eq!(baseline.wake_intents.len(), 0);
        assert_eq!(baseline.action_intents.len(), 0);
        assert!(baseline.errors.is_empty());

        let mut flaky = detail(
            "head-0",
            vec![check("unit", Some(CheckConclusion::Failure))],
        );
        flaky.updated_at = now();
        provider.update_pull_request(flaky);
        provider.set_ci_log("check-unit", "artifact upload timeout after ECONNRESET");
        let report = coordinator
            .tick(now() + Duration::minutes(1))
            .await
            .unwrap();
        assert_eq!(report.wake_intents.len(), 1);
        assert!(report
            .action_intents
            .iter()
            .any(|intent| matches!(intent, ForgeActionIntent::RerunFlakyCheck { .. })));

        provider.update_pull_request(detail(
            "head-real-1",
            vec![check("unit", Some(CheckConclusion::Failure))],
        ));
        provider.set_ci_log("check-unit", "error[E0308]: mismatched types");
        let report = coordinator
            .tick(now() + Duration::minutes(2))
            .await
            .unwrap();
        assert!(report
            .action_intents
            .iter()
            .any(|intent| matches!(intent, ForgeActionIntent::DelegateTargetedCiFix { .. })));
        assert!(report
            .action_intents
            .iter()
            .any(|intent| matches!(intent, ForgeActionIntent::RegenerateReviewGuide { .. })));
        let repo = ForgeRepository::new(&db);
        assert_eq!(
            repo.review_guide_status(&pr_id, "head-0")
                .await
                .unwrap()
                .unwrap()
                .0,
            "stale"
        );

        provider.update_pull_request(detail(
            "head-real-2",
            vec![check("unit", Some(CheckConclusion::Failure))],
        ));
        let report = coordinator
            .tick(now() + Duration::minutes(3))
            .await
            .unwrap();
        assert!(report
            .action_intents
            .iter()
            .any(|intent| matches!(intent, ForgeActionIntent::EscalateNeedsYou { .. })));

        let err = coordinator
            .merge_pr_pinned(
                "org/repo",
                42,
                &MergePullRequestRequest {
                    expected_head_sha: "head-0".into(),
                    method: MergeMethod::Squash,
                    commit_title: None,
                    commit_message: None,
                    use_host_auto_merge: false,
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ForgeError::HeadMismatch { .. }));
        assert!(provider.recorded_merges().is_empty());
        let review_err = coordinator
            .submit_review_pinned(
                "org/repo",
                42,
                &SubmitReviewRequest {
                    expected_head_sha: "head-0".into(),
                    event: ReviewEvent::Comment,
                    body: "pinned review".into(),
                    line_comments: Vec::new(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(review_err, ForgeError::HeadMismatch { .. }));
        assert!(provider.recorded_reviews().is_empty());
    }

    #[tokio::test]
    async fn merged_terminal_state_emits_mark_merged_once() {
        let (db, provider, _pr_id, _watch_id) = fixture().await;
        let mut merged = detail(
            "head-0",
            vec![check("unit", Some(CheckConclusion::Success))],
        );
        merged.state = PullRequestState::Merged;
        merged.merged_at = Some(now());
        merged.merge_commit_sha = Some("merge-sha".into());
        provider.update_pull_request(merged);
        let coordinator = ForgeWatchCoordinator::new(provider.clone(), ForgeRepository::new(&db));
        let report = coordinator.tick(now()).await.unwrap();
        assert!(report.action_intents.iter().any(|intent| matches!(
            intent,
            ForgeActionIntent::MarkMerged { merge_commit_sha: Some(sha), .. } if sha == "merge-sha"
        )));
    }
}
