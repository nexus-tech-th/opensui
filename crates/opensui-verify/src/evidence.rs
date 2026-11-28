use chrono::{DateTime, Utc};
use opensui_sandbox::{ArtifactRef, ArtifactStore};
use serde::{Deserialize, Serialize};

use crate::error::{VerifyError, VerifyResult};

/// Verification independence level. Level 1 is useful for iteration but is not
/// trusted evidence; only control-plane (2) or external trusted evidence (3)
/// may mark mission work as verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationIndependenceLevel {
    WorkerSelfCheck = 1,
    ControlPlaneVerified = 2,
    ExternalCiVerified = 3,
}

impl VerificationIndependenceLevel {
    pub fn as_u8(&self) -> u8 {
        match self {
            Self::WorkerSelfCheck => 1,
            Self::ControlPlaneVerified => 2,
            Self::ExternalCiVerified => 3,
        }
    }

    pub fn can_mark_verified(&self) -> bool {
        matches!(
            self,
            Self::ControlPlaneVerified | Self::ExternalCiVerified
        )
    }

    pub fn trusted(&self) -> bool {
        self.can_mark_verified()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationExecutor {
    WorkerSelf,
    ControlPlane,
    ExternalCi,
    Human,
}

impl VerificationExecutor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WorkerSelf => "WORKER_SELF",
            Self::ControlPlane => "CONTROL_PLANE",
            Self::ExternalCi => "EXTERNAL_CI",
            Self::Human => "HUMAN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandEvidence {
    pub command_redacted: String,
    pub exit_code: i32,
    pub passed: bool,
    pub duration_ms: u64,
    pub log_tail: String,
    pub log_tail_hash: String,
    pub full_log_hash: String,
    pub log_artifact: Option<ArtifactRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionEvidence {
    pub assertion_key: String,
    pub status: String,
    pub observed_result: Option<String>,
    pub artifact_refs: Vec<ArtifactRef>,
}

#[derive(Debug, Clone)]
pub struct VerificationEvidenceParts {
    pub verification_run_id: String,
    pub independence_level: VerificationIndependenceLevel,
    pub executor: VerificationExecutor,
    pub repo_sha: Option<String>,
    pub worktree_path: String,
    pub environment_fingerprint: String,
    pub commands: Vec<CommandEvidence>,
    pub assertions: Vec<AssertionEvidence>,
    pub artifact_manifest_hash: String,
    pub passed: bool,
    pub summary: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
}

/// Immutable verification evidence object emitted after a run is complete.
/// Fields are private so callers cannot mutate evidence in place; serialize or
/// clone it if a projection is needed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerificationEvidence {
    verification_run_id: String,
    independence_level: VerificationIndependenceLevel,
    executor: VerificationExecutor,
    repo_sha: Option<String>,
    worktree_path: String,
    environment_fingerprint: String,
    commands: Vec<CommandEvidence>,
    assertions: Vec<AssertionEvidence>,
    artifact_manifest_hash: String,
    passed: bool,
    summary: String,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
}


impl<'de> Deserialize<'de> for VerificationEvidence {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            verification_run_id: String,
            independence_level: VerificationIndependenceLevel,
            executor: VerificationExecutor,
            repo_sha: Option<String>,
            worktree_path: String,
            environment_fingerprint: String,
            commands: Vec<CommandEvidence>,
            assertions: Vec<AssertionEvidence>,
            artifact_manifest_hash: String,
            passed: bool,
            summary: String,
            started_at: DateTime<Utc>,
            finished_at: DateTime<Utc>,
        }

        let wire = Wire::deserialize(deserializer)?;
        Self::new(VerificationEvidenceParts {
            verification_run_id: wire.verification_run_id,
            independence_level: wire.independence_level,
            executor: wire.executor,
            repo_sha: wire.repo_sha,
            worktree_path: wire.worktree_path,
            environment_fingerprint: wire.environment_fingerprint,
            commands: wire.commands,
            assertions: wire.assertions,
            artifact_manifest_hash: wire.artifact_manifest_hash,
            passed: wire.passed,
            summary: wire.summary,
            started_at: wire.started_at,
            finished_at: wire.finished_at,
        })
        .map_err(serde::de::Error::custom)
    }
}

impl VerificationEvidence {
    pub fn new(parts: VerificationEvidenceParts) -> VerifyResult<Self> {
        if parts.verification_run_id.trim().is_empty() {
            return Err(VerifyError::Validation(
                "verification_run_id must not be empty".to_string(),
            ));
        }
        if parts.environment_fingerprint.trim().is_empty() {
            return Err(VerifyError::Validation(
                "environment_fingerprint must not be empty".to_string(),
            ));
        }
        if parts.finished_at < parts.started_at {
            return Err(VerifyError::Validation(
                "verification evidence finished_at precedes started_at".to_string(),
            ));
        }
        let expected_manifest = Self::compute_manifest_hash(&parts.commands, &parts.assertions);
        if parts.artifact_manifest_hash != expected_manifest {
            return Err(VerifyError::Validation(format!(
                "artifact manifest hash mismatch: declared {}, computed {}",
                parts.artifact_manifest_hash, expected_manifest
            )));
        }

        Ok(Self {
            verification_run_id: parts.verification_run_id,
            independence_level: parts.independence_level,
            executor: parts.executor,
            repo_sha: parts.repo_sha,
            worktree_path: parts.worktree_path,
            environment_fingerprint: parts.environment_fingerprint,
            commands: parts.commands,
            assertions: parts.assertions,
            artifact_manifest_hash: parts.artifact_manifest_hash,
            passed: parts.passed,
            summary: parts.summary,
            started_at: parts.started_at,
            finished_at: parts.finished_at,
        })
    }

    pub fn compute_manifest_hash(
        commands: &[CommandEvidence],
        assertions: &[AssertionEvidence],
    ) -> String {
        let mut artifacts = Vec::new();
        for command in commands {
            if let Some(artifact) = &command.log_artifact {
                artifacts.push(artifact.clone());
            }
        }
        for assertion in assertions {
            artifacts.extend(assertion.artifact_refs.iter().cloned());
        }
        ArtifactStore::manifest_hash(&artifacts)
    }

    pub fn verification_run_id(&self) -> &str {
        &self.verification_run_id
    }

    pub fn independence_level(&self) -> VerificationIndependenceLevel {
        self.independence_level
    }

    pub fn executor(&self) -> VerificationExecutor {
        self.executor
    }

    pub fn repo_sha(&self) -> Option<&str> {
        self.repo_sha.as_deref()
    }

    pub fn worktree_path(&self) -> &str {
        &self.worktree_path
    }

    pub fn environment_fingerprint(&self) -> &str {
        &self.environment_fingerprint
    }

    pub fn commands(&self) -> &[CommandEvidence] {
        &self.commands
    }

    pub fn assertions(&self) -> &[AssertionEvidence] {
        &self.assertions
    }

    pub fn artifact_manifest_hash(&self) -> &str {
        &self.artifact_manifest_hash
    }

    pub fn passed(&self) -> bool {
        self.passed
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    pub fn finished_at(&self) -> DateTime<Utc> {
        self.finished_at
    }

    /// Strict verification gate: worker self-checks can never mark work verified,
    /// regardless of whether their commands exited successfully.
    pub fn can_mark_verified(&self) -> bool {
        self.passed && self.independence_level.can_mark_verified()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensui_sandbox::ArtifactKind;
    use std::path::PathBuf;

    fn artifact(id: &str) -> ArtifactRef {
        let hex = blake3::hash(id.as_bytes()).to_hex().to_string();
        ArtifactRef {
            id: id.to_string(),
            artifact_hash: format!("blake3:{hex}"),
            kind: ArtifactKind::Log,
            storage_uri: format!("file:///tmp/{id}"),
            storage_path: PathBuf::from(format!("/tmp/{id}")),
            mime_type: Some("text/plain".to_string()),
            byte_size: 1,
            metadata: serde_json::json!({}),
            created_at: Utc::now(),
        }
    }

    fn parts(level: VerificationIndependenceLevel) -> VerificationEvidenceParts {
        let artifact = artifact("art_test");
        let commands = vec![CommandEvidence {
            command_redacted: "echo ok".to_string(),
            exit_code: 0,
            passed: true,
            duration_ms: 1,
            log_tail: "ok".to_string(),
            log_tail_hash: "blake3:tail".to_string(),
            full_log_hash: "blake3:full".to_string(),
            log_artifact: Some(artifact),
        }];
        let assertions = Vec::new();
        let manifest = VerificationEvidence::compute_manifest_hash(&commands, &assertions);
        VerificationEvidenceParts {
            verification_run_id: "vr_test".to_string(),
            independence_level: level,
            executor: VerificationExecutor::ControlPlane,
            repo_sha: Some("abc123".to_string()),
            worktree_path: "/tmp/worktree".to_string(),
            environment_fingerprint: "blake3:env".to_string(),
            commands,
            assertions,
            artifact_manifest_hash: manifest,
            passed: true,
            summary: "ok".to_string(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
        }
    }

    #[test]
    fn only_control_plane_or_external_ci_levels_can_mark_verified() {
        assert!(!VerificationIndependenceLevel::WorkerSelfCheck.can_mark_verified());
        assert!(VerificationIndependenceLevel::ControlPlaneVerified.can_mark_verified());
        assert!(VerificationIndependenceLevel::ExternalCiVerified.can_mark_verified());
    }

    #[test]
    fn evidence_enforces_independence_level_at_object_boundary() {
        let worker = VerificationEvidence::new(parts(VerificationIndependenceLevel::WorkerSelfCheck))
            .unwrap();
        assert!(!worker.can_mark_verified());
        let control_plane =
            VerificationEvidence::new(parts(VerificationIndependenceLevel::ControlPlaneVerified))
                .unwrap();
        assert!(control_plane.can_mark_verified());
    }

    #[test]
    fn evidence_rejects_manifest_mismatch() {
        let mut invalid = parts(VerificationIndependenceLevel::ControlPlaneVerified);
        invalid.artifact_manifest_hash = format!("blake3:{}", "0".repeat(64));
        let err = VerificationEvidence::new(invalid).unwrap_err();
        assert!(err.to_string().contains("manifest hash mismatch"));
    }

    #[test]
    fn deserialization_revalidates_manifest_integrity() {
        let evidence =
            VerificationEvidence::new(parts(VerificationIndependenceLevel::ControlPlaneVerified))
                .unwrap();
        let mut json = serde_json::to_value(&evidence).unwrap();
        json["artifact_manifest_hash"] = serde_json::Value::String(format!("blake3:{}", "0".repeat(64)));
        let err = serde_json::from_value::<VerificationEvidence>(json).unwrap_err();
        assert!(err.to_string().contains("manifest hash mismatch"));
    }
}
