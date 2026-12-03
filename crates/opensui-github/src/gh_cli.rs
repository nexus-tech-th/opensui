use tokio::process::Command;

use crate::auth::GitHubCredential;
use crate::error::GitHubError;
use opensui_forge::CredentialReference;

/// Read-only `gh` CLI credential and API fallback helper.
///
/// This helper never edits git config, never sets author/committer identity, and never
/// invokes `gh auth` mutation commands. It only shells out for explicitly read-oriented
/// operations outside the pure engine state machine.
#[derive(Debug, Clone)]
pub struct GhCli {
    executable: String,
    host: String,
}

impl GhCli {
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            executable: "gh".into(),
            host: host.into(),
        }
    }

    pub fn with_executable(mut self, executable: impl Into<String>) -> Self {
        self.executable = executable.into();
        self
    }

    pub async fn read_token(&self) -> Result<GitHubCredential, GitHubError> {
        let output = Command::new(&self.executable)
            .args(["auth", "token", "--hostname", &self.host])
            .output()
            .await
            .map_err(|err| {
                GitHubError::CredentialUnavailable(format!("gh executable failed to start: {err}"))
            })?;
        if !output.status.success() {
            return Err(GitHubError::CredentialUnavailable(format!(
                "gh auth token exited with status {}",
                output.status
            )));
        }
        let token = String::from_utf8(output.stdout)
            .map_err(|_| GitHubError::MalformedData("gh auth token output was not utf-8".into()))?
            .trim()
            .to_string();
        if token.len() < 8 {
            return Err(GitHubError::CredentialUnavailable(
                "gh auth token returned an empty or malformed token".into(),
            ));
        }
        let fingerprint = opensui_forge::blake3_hex(token.as_bytes());
        Ok(GitHubCredential::new(
            token,
            CredentialReference {
                secret_ref: "gh-cli-auth-token".into(),
                fingerprint,
                account_kind: "cli".into(),
                actor_login: "gh-cli-user".into(),
                scopes: vec!["source-control:read".into()],
            },
        ))
    }

    /// Read-only GitHub API fallback through `gh api`. Write operations belong in the
    /// audited reqwest adapter so idempotency and forge action lineage are preserved.
    pub async fn api_get(&self, endpoint: &str) -> Result<serde_json::Value, GitHubError> {
        if endpoint.contains(' ') || endpoint.contains('\n') {
            return Err(GitHubError::MalformedData(
                "gh api endpoint contains whitespace/control characters".into(),
            ));
        }
        let output = Command::new(&self.executable)
            .args(["api", "--hostname", &self.host, endpoint])
            .output()
            .await
            .map_err(|err| {
                GitHubError::CredentialUnavailable(format!("gh executable failed to start: {err}"))
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(GitHubError::Api {
                status: output.status.code().unwrap_or(1) as u16,
                message: stderr.chars().take(300).collect(),
            });
        }
        serde_json::from_slice(&output.stdout).map_err(|err| {
            GitHubError::MalformedData(format!("gh api returned invalid json: {err}"))
        })
    }
}
