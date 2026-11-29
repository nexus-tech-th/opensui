use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use opensui_protocol::{CommandRiskDecision, RiskLevel, SandboxTier};
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use opensui_verify::{
    verify_command_with_sandbox, CommandEvidence, VerificationEvidence, VerificationEvidenceParts,
    VerificationExecutor, VerificationIndependenceLevel, VerifyCommandSandboxRequest,
};
use opensui_worktree::SharedToolchainCachePool;
use sqlx::SqlitePool;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone)]
pub struct VerifyOutcome {
    pub command: String,
    pub exit_code: i32,
    pub passed: bool,
    pub duration_ms: u64,
    pub output_tail: String,
    pub actual_tier: SandboxTier,
    pub risk: CommandRiskDecision,
    pub evidence: Option<VerificationEvidence>,
}

/// Independent control-plane verification runner. Execution is delegated to
/// `opensui-verify`'s strict sandbox API: Tier 1/2/3 requests either run in exactly
/// that tier or fail closed. This wrapper only converts evidence into the engine's
/// legacy outcome shape and persists bounded, redacted proof metadata.
pub struct ClosedLoopVerifier;

impl ClosedLoopVerifier {
    pub async fn run(
        working_dir: impl AsRef<Path>,
        command: &str,
        sandbox_tier: SandboxTier,
        redaction: &RedactionRegistry,
        max_tail_chars: usize,
    ) -> EngineResult<VerifyOutcome> {
        Self::run_with_env(
            working_dir,
            command,
            sandbox_tier,
            redaction,
            max_tail_chars,
            &BTreeMap::new(),
        )
        .await
    }

    pub async fn risk_decision(
        command: &str,
        sandbox_tier: SandboxTier,
        redaction: &RedactionRegistry,
    ) -> CommandRiskDecision {
        CommandRiskClassifier::classify(command, sandbox_tier, redaction)
    }

    pub async fn run_with_env(
        working_dir: impl AsRef<Path>,
        command: &str,
        requested_tier: SandboxTier,
        redaction: &RedactionRegistry,
        max_tail_chars: usize,
        extra_env: &BTreeMap<String, String>,
    ) -> EngineResult<VerifyOutcome> {
        let risk = CommandRiskClassifier::classify(command, requested_tier, redaction);
        if risk.risk_level == RiskLevel::Deny {
            return Err(EngineError::CommandDenied(risk.reasons.join("; ")));
        }
        if risk.risk_level == RiskLevel::RequireApproval
            || risk.risk_level == RiskLevel::RequireTierUpgrade
        {
            return Err(EngineError::InvalidState(format!(
                "verify_command requires approval before execution: {}",
                risk.reasons.join("; ")
            )));
        }

        let cwd = std::fs::canonicalize(working_dir.as_ref())
            .unwrap_or_else(|_| working_dir.as_ref().to_path_buf());
        let cache_pool = shared_cache_pool();
        let mut req = VerifyCommandSandboxRequest::new(
            &cwd,
            redaction.redact_text(command),
            requested_tier,
            cache_pool,
            redaction.clone(),
        );
        if requested_tier == SandboxTier::Tier0LocalTrusted {
            req.network_policy = opensui_sandbox::NetworkPolicy::unrestricted();
        }
        req.timeout = Duration::from_secs(
            std::env::var("OPENSUI_VERIFY_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(120)
                .clamp(1, 3600),
        );
        // Only export safe caller-provided env vars (such as vault-redeemed OPENSUI_SECRET_*),
        // refusing loader/hook/host-control variables that could escape or subvert the sandbox.
        for (key, value) in extra_env {
            let safe_key = !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                && key.starts_with("OPENSUI_SECRET_");
            if safe_key {
                redaction.register_secret(value);
                req.extra_env.insert(key.clone(), value.clone());
            }
        }

        let started_at = Utc::now();
        let result = verify_command_with_sandbox(req)
            .await
            .map_err(|e| EngineError::InvalidState(redaction.redact_text(&e.to_string())))?;
        let finished_at = Utc::now();
        let output = redaction.redact_text(&result.combined_output());
        let output_tail = tail_chars(&output, max_tail_chars);
        let command_evidence = CommandEvidence {
            command_redacted: result.command_redacted.clone(),
            exit_code: result.exit_code,
            passed: result.success,
            duration_ms: result.duration_ms,
            log_tail: output_tail.clone(),
            log_tail_hash: format!("blake3:{}", blake3::hash(output_tail.as_bytes()).to_hex()),
            full_log_hash: format!("blake3:{}", blake3::hash(output.as_bytes()).to_hex()),
            log_artifact: None,
        };
        let assertions = Vec::new();
        let environment_fingerprint = format!(
            "blake3:{}",
            blake3::hash(
                format!(
                    "{}|{}|{}",
                    cwd.display(),
                    requested_tier.as_str(),
                    result.command_redacted
                )
                .as_bytes(),
            )
            .to_hex()
        );
        let artifact_manifest_hash = VerificationEvidence::compute_manifest_hash(
            std::slice::from_ref(&command_evidence),
            &assertions,
        );
        let evidence = VerificationEvidence::new(VerificationEvidenceParts {
            verification_run_id: format!("vr_{}", uuid::Uuid::new_v4().simple()),
            independence_level: VerificationIndependenceLevel::ControlPlaneVerified,
            executor: VerificationExecutor::ControlPlane,
            repo_sha: git_head_sha(&cwd),
            worktree_path: cwd.to_string_lossy().to_string(),
            environment_fingerprint,
            commands: vec![command_evidence],
            assertions,
            artifact_manifest_hash,
            passed: result.success,
            summary: format!(
                "`{}` exit={} in {}ms",
                result.command_redacted, result.exit_code, result.duration_ms
            ),
            started_at,
            finished_at,
        })
        .map_err(|e| EngineError::InvalidState(e.to_string()))?;

        Ok(VerifyOutcome {
            command: result.command_redacted,
            exit_code: result.exit_code,
            passed: result.success,
            duration_ms: result.duration_ms,
            output_tail,
            actual_tier: requested_tier,
            risk,
            evidence: Some(evidence),
        })
    }

    /// Persist the immutable evidence projection in the 0006 schema. This method is
    /// intentionally independent from provider/model trust and stores bounded redacted metadata.
    pub async fn persist_evidence(
        pool: &SqlitePool,
        evidence: &VerificationEvidence,
        thread_id: Option<&str>,
    ) -> EngineResult<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"INSERT INTO verification_runs (
                id, thread_id, executor, independence_level, run_kind, status, head_sha,
                environment_fingerprint, summary, artifact_manifest_hash, started_at, finished_at, created_at
            ) VALUES (?, ?, ?, ?, 'command_suite', ?, ?, ?, ?, ?, ?, ?, ?)"#,
        )
        .bind(evidence.verification_run_id())
        .bind(thread_id)
        .bind(evidence.executor().as_str())
        .bind(evidence.independence_level().as_u8() as i64)
        .bind(if evidence.passed() { "PASSED" } else { "FAILED" })
        .bind(evidence.repo_sha())
        .bind(evidence.environment_fingerprint())
        .bind(evidence.summary())
        .bind(evidence.artifact_manifest_hash())
        .bind(evidence.started_at().to_rfc3339())
        .bind(evidence.finished_at().to_rfc3339())
        .bind(now)
        .execute(pool)
        .await?;
        Ok(())
    }
}

pub fn shared_cache_pool() -> SharedToolchainCachePool {
    if let Ok(root) = std::env::var("OPENSUI_SHARED_CACHE_ROOT") {
        SharedToolchainCachePool::new(root)
    } else {
        SharedToolchainCachePool::default_home()
    }
}

fn git_head_sha(cwd: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let skip = count - max_chars;
    format!(
        "... [truncated]\n{}",
        s.chars().skip(skip).collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approval_required_verify_command_never_executes() {
        let tmp = tempfile::tempdir().unwrap();
        let redaction = RedactionRegistry::new();
        let err = ClosedLoopVerifier::run(
            tmp.path(),
            "sudo touch verification-should-not-exist",
            SandboxTier::Tier1OsSandbox,
            &redaction,
            1000,
        )
        .await
        .expect_err("sudo must require approval before execution");
        assert!(err.to_string().contains("requires approval"));
        assert!(!tmp.path().join("verification-should-not-exist").exists());
    }
}
