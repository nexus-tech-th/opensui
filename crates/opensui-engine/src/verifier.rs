use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use opensui_protocol::{CommandRiskDecision, RiskLevel, SandboxTier};
use opensui_sandbox::{
    build_bwrap_args, detect_os_roots, BwrapExecPlan, NetworkMode, NetworkPolicy,
};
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
    pub actual_tier: SandboxTier,
    pub risk: CommandRiskDecision,
}

/// Independent control-plane verification runner. It is intentionally outside the
/// model/provider trust boundary: risky commands are denied or approval-gated before spawning,
/// the child receives a scrubbed minimal environment, output is redacted, and Tier 1 bwrap is
/// used honestly whenever requested and available.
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
        let timeout = Duration::from_secs(
            std::env::var("OPENSUI_VERIFY_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(120)
                .clamp(1, 3600),
        );
        let mut safe_env = BTreeMap::new();
        for key in [
            "PATH",
            "HOME",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "LANG",
            "TERM",
            "TMPDIR",
        ] {
            if let Ok(value) = std::env::var(key) {
                safe_env.insert(key.to_string(), value);
            }
        }
        for (k, v) in extra_env {
            if k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                safe_env.insert(k.clone(), redaction.redact_text(v));
            }
        }

        let bwrap = which_binary("bwrap");
        let use_bwrap = requested_tier >= SandboxTier::Tier1OsSandbox && bwrap.is_some();
        let started = Instant::now();
        let output = if use_bwrap {
            let plan = BwrapExecPlan {
                workspace_root: cwd.clone(),
                cwd: cwd.clone(),
                command: command.to_string(),
                env: safe_env.clone(),
                network_policy: NetworkPolicy {
                    mode: NetworkMode::Unrestricted,
                    allowlist: vec![],
                    egress_proxy: None,
                },
                cache_dirs: vec![],
                os_roots: detect_os_roots(),
            };
            let mut cmd = Command::new(bwrap.expect("checked"));
            cmd.args(build_bwrap_args(&plan))
                .env_clear()
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            match tokio::time::timeout(timeout, cmd.output()).await {
                Ok(out) => out?,
                Err(_) => {
                    return Err(EngineError::InvalidState(format!(
                        "verify_command timed out after {}s",
                        timeout.as_secs()
                    )))
                }
            }
        } else {
            let mut cmd = Command::new("sh");
            cmd.arg("-c")
                .arg(command)
                .current_dir(&cwd)
                .env_clear()
                .envs(&safe_env)
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            match tokio::time::timeout(timeout, cmd.output()).await {
                Ok(out) => out?,
                Err(_) => {
                    return Err(EngineError::InvalidState(format!(
                        "verify_command timed out after {}s",
                        timeout.as_secs()
                    )))
                }
            }
        };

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
            actual_tier: if use_bwrap {
                SandboxTier::Tier1OsSandbox
            } else {
                SandboxTier::Tier0LocalTrusted
            },
            risk,
        })
    }
}

fn which_binary(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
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
