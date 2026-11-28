use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use opensui_protocol::{RiskLevel, SandboxTier};
use opensui_vault::{CommandRiskClassifier, RedactionRegistry};
use tokio::process::Command;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone)]
pub struct VerifyOutcome {
    pub command: String,
    pub exit_code: i32,
    pub passed: bool,
    pub duration_ms: u64,
    pub output_tail: String,
}

/// Independent control-plane verification runner.
/// Runs canonical verification commands in the task's worktree after risk classification,
/// optionally injecting `SharedToolchainCachePool` environment variables, and redacts all output
/// before feeding failures back into the self-healing loop.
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

    pub async fn run_with_env(
        working_dir: impl AsRef<Path>,
        command: &str,
        sandbox_tier: SandboxTier,
        redaction: &RedactionRegistry,
        max_tail_chars: usize,
        extra_env: &BTreeMap<String, String>,
    ) -> EngineResult<VerifyOutcome> {
        let risk = CommandRiskClassifier::classify(command, sandbox_tier, redaction);
        if risk.risk_level == RiskLevel::Deny {
            return Err(EngineError::CommandDenied(risk.reasons.join("; ")));
        }

        let started = Instant::now();
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(command)
            .current_dir(working_dir.as_ref())
            .kill_on_drop(true);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let output = cmd.output().await?;

        let duration_ms = started.elapsed().as_millis() as u64;
        let exit_code = output.status.code().unwrap_or(-1);
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let redacted = redaction.redact_text(combined.trim());
        let output_tail = tail_chars(&redacted, max_tail_chars);

        Ok(VerifyOutcome {
            command: redaction.redact_text(command),
            exit_code,
            passed: output.status.success(),
            duration_ms,
            output_tail,
        })
    }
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
