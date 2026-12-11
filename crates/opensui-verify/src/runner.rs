use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use opensui_sandbox::{
    ArtifactKind, ArtifactLinks, ArtifactRef, ArtifactStore, ExecSpec, SandboxBackend, SandboxLease,
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::error::{VerifyError, VerifyResult};
use crate::evidence::{
    AssertionEvidence, CommandEvidence, VerificationEvidence, VerificationEvidenceParts,
    VerificationExecutor, VerificationIndependenceLevel,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationAssertionStatus {
    Passed,
    Failed,
    Untested,
    Skipped,
    Flaky,
}

impl VerificationAssertionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Passed => "PASSED",
            Self::Failed => "FAILED",
            Self::Untested => "UNTESTED",
            Self::Skipped => "SKIPPED",
            Self::Flaky => "FLAKY",
        }
    }

    pub fn counts_as_verified(&self) -> bool {
        matches!(self, Self::Passed)
    }
}

#[derive(Debug, Clone)]
pub struct AssertionExecutionInput {
    pub assertion_key: String,
    pub action_description: String,
    pub expected_declared_before: String,
    pub observed_result: Option<String>,
    pub status: VerificationAssertionStatus,
    pub evidence_json: serde_json::Value,
    pub artifact_refs: Vec<ArtifactRef>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl AssertionExecutionInput {
    pub fn new(
        assertion_key: impl Into<String>,
        action_description: impl Into<String>,
        expected_declared_before: impl Into<String>,
        status: VerificationAssertionStatus,
    ) -> Self {
        Self {
            assertion_key: assertion_key.into(),
            action_description: action_description.into(),
            expected_declared_before: expected_declared_before.into(),
            observed_result: None,
            status,
            evidence_json: serde_json::json!({}),
            artifact_refs: Vec::new(),
            started_at: None,
            finished_at: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CommandSuiteRequest {
    pub lease: SandboxLease,
    pub commands: Vec<String>,
    pub run_kind: String,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub attempt_id: Option<String>,
    pub thread_id: Option<String>,
    pub sandbox_session_id: Option<String>,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub environment_fingerprint: Option<String>,
    pub timeout_per_command: Option<Duration>,
    pub max_output_bytes: Option<usize>,
    pub assertions: Vec<AssertionExecutionInput>,
}

impl CommandSuiteRequest {
    pub fn new(lease: SandboxLease, commands: Vec<String>) -> Self {
        Self {
            lease,
            commands,
            run_kind: "COMMAND_SUITE".to_string(),
            mission_id: None,
            mission_item_id: None,
            attempt_id: None,
            thread_id: None,
            sandbox_session_id: None,
            base_sha: None,
            head_sha: None,
            environment_fingerprint: None,
            timeout_per_command: None,
            max_output_bytes: None,
            assertions: Vec::new(),
        }
    }
}

/// Independent control-plane verification runner. Worker self-check output is not
/// trusted here: canonical commands are re-executed inside a caller-supplied
/// sandbox lease, full redacted logs are written to the content-addressed artifact
/// store, and SQLite receives only bounded tails, hashes, metadata, and lineage.
pub struct VerificationRunner {
    backend: Arc<dyn SandboxBackend>,
    artifact_store: ArtifactStore,
    pool: SqlitePool,
    tail_chars: usize,
}

impl VerificationRunner {
    pub fn new(
        backend: Arc<dyn SandboxBackend>,
        artifact_store: ArtifactStore,
        pool: SqlitePool,
    ) -> Self {
        Self {
            backend,
            artifact_store,
            pool,
            tail_chars: 4000,
        }
    }

    pub fn with_tail_chars(mut self, tail_chars: usize) -> Self {
        self.tail_chars = tail_chars;
        self
    }

    pub async fn run_command_suite(
        &self,
        request: CommandSuiteRequest,
    ) -> VerifyResult<VerificationEvidence> {
        if request.commands.is_empty() {
            return Err(VerifyError::Validation(
                "at least one canonical verification command is required".to_string(),
            ));
        }
        validate_assertion_inputs(&request.assertions)?;
        let environment_fingerprint = request
            .environment_fingerprint
            .clone()
            .or_else(|| request.lease.environment_fingerprint.clone())
            .filter(|fingerprint| !fingerprint.trim().is_empty())
            .ok_or_else(|| {
                VerifyError::Validation(
                    "verification requires a non-empty environment fingerprint".to_string(),
                )
            })?;

        let run_id = format!("vr_{}", Uuid::new_v4().simple());
        let started_at = Utc::now();
        self.insert_running_row(&run_id, &request, &environment_fingerprint, started_at)
            .await?;

        let mut command_evidence = Vec::new();
        let mut first_failure_fingerprint = None;
        for (index, command) in request.commands.iter().enumerate() {
            let evidence = self
                .execute_command(&run_id, &request, index, command)
                .await?;
            if !evidence.passed && first_failure_fingerprint.is_none() {
                first_failure_fingerprint = Some(format!(
                    "blake3:{}",
                    blake3::hash(
                        format!("{}|{}", evidence.command_redacted, evidence.log_tail).as_bytes()
                    )
                    .to_hex()
                ));
            }
            command_evidence.push(evidence);
        }

        let redaction = self.artifact_store.redaction();
        let assertion_evidence: Vec<AssertionEvidence> = request
            .assertions
            .iter()
            .map(|assertion| AssertionEvidence {
                assertion_key: assertion.assertion_key.clone(),
                status: assertion.status.as_str().to_string(),
                observed_result: assertion
                    .observed_result
                    .as_ref()
                    .map(|observed| redaction.redact_text(observed)),
                artifact_refs: assertion.artifact_refs.clone(),
            })
            .collect();

        let commands_passed = command_evidence.iter().all(|command| command.passed);
        let assertions_passed = request
            .assertions
            .iter()
            .all(|assertion| assertion.status.counts_as_verified());
        let passed = commands_passed && assertions_passed;
        let failed_commands = command_evidence
            .iter()
            .filter(|command| !command.passed)
            .count();
        let summary = if passed {
            format!(
                "all {} verification commands passed; {} assertions satisfied",
                command_evidence.len(),
                assertion_evidence.len()
            )
        } else {
            format!(
                "{} of {} verification commands failed; assertions_verified={}",
                failed_commands,
                command_evidence.len(),
                assertions_passed
            )
        };
        let artifact_manifest_hash =
            VerificationEvidence::compute_manifest_hash(&command_evidence, &assertion_evidence);
        let finished_at = Utc::now();

        self.insert_assertion_rows(&run_id, &request).await?;
        self.finish_running_row(
            &run_id,
            if passed { "PASSED" } else { "FAILED" },
            first_failure_fingerprint.as_deref(),
            &summary,
            &artifact_manifest_hash,
            finished_at,
        )
        .await?;

        VerificationEvidence::new(VerificationEvidenceParts {
            verification_run_id: run_id,
            independence_level: VerificationIndependenceLevel::ControlPlaneVerified,
            executor: VerificationExecutor::ControlPlane,
            repo_sha: request
                .head_sha
                .clone()
                .or_else(|| request.base_sha.clone()),
            worktree_path: request.lease.workspace_root.to_string_lossy().to_string(),
            environment_fingerprint,
            commands: command_evidence,
            assertions: assertion_evidence,
            artifact_manifest_hash,
            passed,
            summary,
            started_at,
            finished_at,
        })
    }

    async fn insert_running_row(
        &self,
        run_id: &str,
        request: &CommandSuiteRequest,
        environment_fingerprint: &str,
        started_at: DateTime<Utc>,
    ) -> VerifyResult<()> {
        let now = started_at.to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO verification_runs (
                id, mission_id, mission_item_id, attempt_id, thread_id, sandbox_session_id,
                executor, independence_level, run_kind, status, base_sha, head_sha,
                environment_fingerprint, started_at, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'RUNNING', ?, ?, ?, ?, ?)
            "#,
        )
        .bind(run_id)
        .bind(&request.mission_id)
        .bind(&request.mission_item_id)
        .bind(&request.attempt_id)
        .bind(&request.thread_id)
        .bind(&request.sandbox_session_id)
        .bind(VerificationExecutor::ControlPlane.as_str())
        .bind(VerificationIndependenceLevel::ControlPlaneVerified.as_u8() as i64)
        .bind(&request.run_kind)
        .bind(&request.base_sha)
        .bind(&request.head_sha)
        .bind(environment_fingerprint)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn execute_command(
        &self,
        run_id: &str,
        request: &CommandSuiteRequest,
        index: usize,
        command: &str,
    ) -> VerifyResult<CommandEvidence> {
        let mut spec = ExecSpec::new(command);
        if let Some(timeout) = request.timeout_per_command {
            spec.timeout = timeout;
        }
        spec.max_output_bytes = request.max_output_bytes;

        let outcome = self.backend.exec(&request.lease, spec).await;
        let redaction = self.artifact_store.redaction();
        let (
            command_redacted,
            exit_code,
            passed,
            duration_ms,
            stdout,
            stderr,
            timed_out,
            output_truncated,
            backend_error,
        ) = match outcome {
            Ok(result) => (
                result.command_redacted,
                result.exit_code,
                result.success,
                result.duration_ms,
                result.stdout,
                result.stderr,
                result.timed_out,
                result.output_truncated,
                None,
            ),
            Err(err) => (
                redaction.redact_text(command),
                -1,
                false,
                0,
                String::new(),
                String::new(),
                false,
                false,
                Some(redaction.redact_text(&err.to_string())),
            ),
        };

        let mut log_text = format!(
            "command_index: {index}\ncommand: {command_redacted}\nexit_code: {exit_code}\npassed: {passed}\nduration_ms: {duration_ms}\ntimed_out: {timed_out}\noutput_truncated: {output_truncated}\n\n[stdout]\n{stdout}\n\n[stderr]\n{stderr}\n"
        );
        if let Some(error) = backend_error {
            log_text.push_str("\n[backend_error]\n");
            log_text.push_str(&error);
            log_text.push('\n');
        }
        let redacted_log = redaction.redact_text(&log_text);
        let artifact = self
            .artifact_store
            .put_text_and_persist(
                &self.pool,
                ArtifactKind::Log,
                &redacted_log,
                Some("text/plain"),
                serde_json::json!({
                    "command_index": index,
                    "command": command_redacted,
                    "exit_code": exit_code,
                    "passed": passed,
                }),
                ArtifactLinks {
                    verification_run_id: Some(run_id.to_string()),
                    thread_id: request.thread_id.clone(),
                    mission_id: request.mission_id.clone(),
                    mission_item_id: request.mission_item_id.clone(),
                    attempt_id: request.attempt_id.clone(),
                    ..ArtifactLinks::default()
                },
            )
            .await?;

        let log_tail = tail_chars(&redacted_log, self.tail_chars);
        let log_tail_hash = format!("blake3:{}", blake3::hash(log_tail.as_bytes()).to_hex());
        Ok(CommandEvidence {
            command_redacted,
            exit_code,
            passed,
            duration_ms,
            log_tail,
            log_tail_hash,
            full_log_hash: artifact.artifact_hash.clone(),
            log_artifact: Some(artifact),
        })
    }

    async fn insert_assertion_rows(
        &self,
        run_id: &str,
        request: &CommandSuiteRequest,
    ) -> VerifyResult<()> {
        let redaction = self.artifact_store.redaction();
        for assertion in &request.assertions {
            if assertion.assertion_key.trim().is_empty()
                || assertion.action_description.trim().is_empty()
                || assertion.expected_declared_before.trim().is_empty()
            {
                return Err(VerifyError::Validation(
                    "assertion key, action description, and expected_declared_before must be non-empty"
                        .to_string(),
                ));
            }
            let evidence_json =
                serde_json::to_string(&redaction.redact_json(&assertion.evidence_json))?;
            sqlx::query(
                r#"
                INSERT INTO verification_assertions (
                    id, verification_run_id, mission_id, mission_item_id, attempt_id,
                    assertion_key, action_description, expected_declared_before, observed_result,
                    status, evidence_json, started_at, finished_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(format!("va_{}", Uuid::new_v4().simple()))
            .bind(run_id)
            .bind(&request.mission_id)
            .bind(&request.mission_item_id)
            .bind(&request.attempt_id)
            .bind(&assertion.assertion_key)
            .bind(&assertion.action_description)
            .bind(&assertion.expected_declared_before)
            .bind(
                assertion
                    .observed_result
                    .as_ref()
                    .map(|observed| redaction.redact_text(observed)),
            )
            .bind(assertion.status.as_str())
            .bind(evidence_json)
            .bind(assertion.started_at.map(|dt| dt.to_rfc3339()))
            .bind(assertion.finished_at.map(|dt| dt.to_rfc3339()))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    async fn finish_running_row(
        &self,
        run_id: &str,
        status: &str,
        failure_fingerprint: Option<&str>,
        summary: &str,
        artifact_manifest_hash: &str,
        finished_at: DateTime<Utc>,
    ) -> VerifyResult<()> {
        sqlx::query(
            r#"
            UPDATE verification_runs
            SET status = ?, failure_fingerprint = ?, summary = ?, artifact_manifest_hash = ?, finished_at = ?
            WHERE id = ?
            "#,
        )
        .bind(status)
        .bind(failure_fingerprint)
        .bind(summary)
        .bind(artifact_manifest_hash)
        .bind(finished_at.to_rfc3339())
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn validate_assertion_inputs(assertions: &[AssertionExecutionInput]) -> VerifyResult<()> {
    for assertion in assertions {
        if assertion.assertion_key.trim().is_empty()
            || assertion.action_description.trim().is_empty()
            || assertion.expected_declared_before.trim().is_empty()
        {
            return Err(VerifyError::Validation(
                "assertion key, action description, and expected_declared_before must be non-empty"
                    .to_string(),
            ));
        }
    }
    Ok(())
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let skip = count - max_chars;
    format!(
        "... [truncated]\n{}",
        text.chars().skip(skip).collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_protocol::SandboxTier;
    use opensui_sandbox::{SandboxSpec, Tier0LocalBackend};
    use opensui_vault::RedactionRegistry;
    use opensui_worktree::SharedToolchainCachePool;

    async fn fixture() -> (
        tempfile::TempDir,
        VerificationRunner,
        SandboxLease,
        RedactionRegistry,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let redaction = RedactionRegistry::new();
        let backend = Arc::new(Tier0LocalBackend::new(
            SharedToolchainCachePool::new(tmp.path().join("caches")),
            redaction.clone(),
        ));
        let lease = backend
            .prepare({
                let mut spec =
                    SandboxSpec::new("verify-test", &workspace, SandboxTier::Tier0LocalTrusted);
                spec.network_policy = opensui_sandbox::NetworkPolicy::unrestricted();
                spec
            })
            .await
            .unwrap();
        let artifact_store = ArtifactStore::new(tmp.path().join("artifacts"), redaction.clone());
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let dyn_backend: Arc<dyn SandboxBackend> = backend;
        let runner = VerificationRunner::new(dyn_backend, artifact_store, db.pool().clone());
        (tmp, runner, lease, redaction)
    }

    fn fingerprint() -> String {
        format!("blake3:{}", "e".repeat(64))
    }

    #[tokio::test]
    async fn runs_canonical_commands_stores_full_logs_and_records_control_plane_evidence() {
        let (_tmp, runner, lease, _redaction) = fixture().await;
        let mut request = CommandSuiteRequest::new(
            lease,
            vec![
                "echo first-pass".to_string(),
                "echo second-pass".to_string(),
            ],
        );
        request.environment_fingerprint = Some(fingerprint());
        request.mission_id = Some("mis_test".to_string());
        request.mission_item_id = Some("mi_test".to_string());
        request.attempt_id = Some("att_test".to_string());
        request.assertions.push(AssertionExecutionInput::new(
            "unit-suite",
            "run unit suite",
            "all unit tests pass",
            VerificationAssertionStatus::Passed,
        ));

        let evidence = runner.run_command_suite(request).await.unwrap();
        assert!(evidence.passed());
        assert!(evidence.can_mark_verified());
        assert_eq!(
            evidence.independence_level(),
            VerificationIndependenceLevel::ControlPlaneVerified
        );
        assert_eq!(evidence.commands().len(), 2);
        assert!(evidence.commands()[0]
            .log_artifact
            .as_ref()
            .unwrap()
            .artifact_hash
            .starts_with("blake3:"));

        let row: (String, String, i64) = sqlx::query_as(
            "SELECT status, artifact_manifest_hash, independence_level FROM verification_runs WHERE id = ?",
        )
        .bind(evidence.verification_run_id())
        .fetch_one(&runner.pool)
        .await
        .unwrap();
        assert_eq!(row.0, "PASSED");
        assert_eq!(row.1, evidence.artifact_manifest_hash());
        assert_eq!(row.2, 2);

        let artifact_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM artifacts WHERE verification_run_id = ?")
                .bind(evidence.verification_run_id())
                .fetch_one(&runner.pool)
                .await
                .unwrap();
        assert_eq!(artifact_count, 2);
        let assertion_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM verification_assertions WHERE verification_run_id = ?",
        )
        .bind(evidence.verification_run_id())
        .fetch_one(&runner.pool)
        .await
        .unwrap();
        assert_eq!(assertion_count, 1);
    }

    #[tokio::test]
    async fn failed_commands_produce_failed_evidence_and_failure_fingerprint() {
        let (_tmp, runner, lease, _redaction) = fixture().await;
        let failing_command = if cfg!(windows) {
            "echo nope & exit 7"
        } else {
            "echo nope; exit 7"
        };
        let mut request = CommandSuiteRequest::new(lease, vec![failing_command.to_string()]);
        request.environment_fingerprint = Some(fingerprint());

        let evidence = runner.run_command_suite(request).await.unwrap();
        assert!(!evidence.passed());
        assert!(!evidence.can_mark_verified());
        let row: (String, Option<String>) = sqlx::query_as(
            "SELECT status, failure_fingerprint FROM verification_runs WHERE id = ?",
        )
        .bind(evidence.verification_run_id())
        .fetch_one(&runner.pool)
        .await
        .unwrap();
        assert_eq!(row.0, "FAILED");
        assert!(row.1.unwrap().starts_with("blake3:"));
    }

    #[tokio::test]
    async fn secrets_are_redacted_before_full_logs_reach_artifact_store_or_sqlite() {
        let (_tmp, runner, lease, redaction) = fixture().await;
        let canary = "sk-verifier-canary-123456789";
        redaction.register_secret(canary);
        let mut request = CommandSuiteRequest::new(lease, vec![format!("echo {canary}")]);
        request.environment_fingerprint = Some(fingerprint());

        let evidence = runner.run_command_suite(request).await.unwrap();
        let artifact = evidence.commands()[0]
            .log_artifact
            .as_ref()
            .unwrap()
            .clone();
        let stored = runner
            .artifact_store
            .read(&artifact.artifact_hash)
            .await
            .unwrap();
        let stored_text = String::from_utf8(stored).unwrap();
        assert!(!stored_text.contains(canary));
        assert!(stored_text.contains("[REDACTED_SECRET]"));

        let metadata: String =
            sqlx::query_scalar("SELECT metadata_json FROM artifacts WHERE verification_run_id = ?")
                .bind(evidence.verification_run_id())
                .fetch_one(&runner.pool)
                .await
                .unwrap();
        assert!(!metadata.contains(canary));
    }

    #[tokio::test]
    async fn untested_assertions_prevent_verified_pass_even_when_commands_pass() {
        let (_tmp, runner, lease, _redaction) = fixture().await;
        let mut request = CommandSuiteRequest::new(lease, vec!["echo ok".to_string()]);
        request.environment_fingerprint = Some(fingerprint());
        request.assertions.push(AssertionExecutionInput::new(
            "visual-open",
            "tap drafts",
            "drafts screen appears",
            VerificationAssertionStatus::Untested,
        ));

        let evidence = runner.run_command_suite(request).await.unwrap();
        assert!(!evidence.passed());
        assert!(!evidence.can_mark_verified());
    }

    #[test]
    fn only_passed_assertions_count_as_verified() {
        assert!(VerificationAssertionStatus::Passed.counts_as_verified());
        assert!(!VerificationAssertionStatus::Skipped.counts_as_verified());
        assert!(!VerificationAssertionStatus::Untested.counts_as_verified());
        assert!(!VerificationAssertionStatus::Flaky.counts_as_verified());
    }

    #[test]
    fn bounded_tail_is_character_safe() {
        let text = "abcdefghijklmnopqrstuvwxyz";
        let tail = tail_chars(text, 5);
        assert!(tail.ends_with("vwxyz"));
        assert!(tail.starts_with("... [truncated]"));
    }
}
