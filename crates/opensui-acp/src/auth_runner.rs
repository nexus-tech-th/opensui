use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use opensui_protocol::{
    ProviderAuthMethod, ProviderAuthSessionPublic, ProviderAuthSessionStatus, ProviderAuthState,
};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch, Mutex as AsyncMutex};
use uuid::Uuid;

const SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_ACTIVE_SESSIONS: usize = 8;
const MAX_TOTAL_SESSIONS: usize = 64;
const TERMINAL_SESSION_RETENTION: Duration = Duration::from_secs(60);
const MAX_OUTPUT_LINES: usize = 64;
const MAX_OUTPUT_LINE_BYTES: usize = 2_048;
const MAX_CAPTURED_LINE_BYTES: usize = 8 * 1024;
const MAX_COMMAND_STREAM_BYTES: usize = 64 * 1024;
const PARTIAL_LINE_FLUSH_DELAY: Duration = Duration::from_millis(200);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum ProviderAuthError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("provider '{provider}' does not support login method {method:?}")]
    UnsupportedLogin {
        provider: String,
        method: ProviderAuthMethod,
    },
    #[error("too many active provider login sessions")]
    TooManySessions,
    #[error("provider auth session '{0}' was not found")]
    NotFound(String),
    #[error("failed to start provider login: {0}")]
    StartFailed(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProbeOutcome {
    pub auth_state: ProviderAuthState,
    pub account_label: Option<String>,
    pub discovered_models: Vec<String>,
    pub binary_available: bool,
    pub summary: String,
    pub error: Option<String>,
}

impl ProviderProbeOutcome {
    fn new(binary_available: bool, summary: impl Into<String>) -> Self {
        Self {
            auth_state: ProviderAuthState::SignedOut,
            account_label: None,
            discovered_models: Vec::new(),
            binary_available,
            summary: summary.into(),
            error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCliLogoutOutcome {
    pub attempted: bool,
    pub binary_available: bool,
    pub success: bool,
    pub message: String,
}

#[derive(Clone)]
pub struct ProviderAuthManager {
    inner: Arc<ProviderAuthManagerInner>,
}

struct ProviderAuthManagerInner {
    sessions: StdMutex<HashMap<String, AuthSessionEntry>>,
    admission_lock: AsyncMutex<()>,
    command_overrides: StdRwLock<HashMap<String, String>>,
    ttl: Duration,
    max_active_sessions: usize,
}

struct AuthSessionEntry {
    state: Arc<AsyncMutex<AuthSessionState>>,
    cancel_tx: Arc<StdMutex<Option<oneshot::Sender<ProviderAuthSessionStatus>>>>,
    done_rx: watch::Receiver<bool>,
}

impl AuthSessionEntry {
    fn trigger_cancel(&self, status: ProviderAuthSessionStatus) {
        if let Ok(mut slot) = self.cancel_tx.lock() {
            if let Some(tx) = slot.take() {
                let _ = tx.send(status);
            }
        }
    }
}

struct AuthSessionState {
    public: ProviderAuthSessionPublic,
    stdin: Option<Arc<AsyncMutex<tokio::process::ChildStdin>>>,
    redaction: RedactionRegistry,
    stdin_secrets: Vec<String>,
    created_at: DateTime<Utc>,
    terminal_at: Option<DateTime<Utc>>,
    requested_terminal_status: Option<ProviderAuthSessionStatus>,
}

impl Drop for ProviderAuthManagerInner {
    fn drop(&mut self) {
        // Delegate process-group termination exclusively to each session's child-owning
        // monitor task via cancel_tx so a numeric PID can never be signaled after reap.
        if let Ok(sessions) = self.sessions.lock() {
            for entry in sessions.values() {
                entry.trigger_cancel(ProviderAuthSessionStatus::Cancelled);
            }
        }
    }
}

impl Default for ProviderAuthManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderAuthManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ProviderAuthManagerInner {
                sessions: StdMutex::new(HashMap::new()),
                admission_lock: AsyncMutex::new(()),
                command_overrides: StdRwLock::new(HashMap::new()),
                ttl: SESSION_TTL,
                max_active_sessions: MAX_ACTIVE_SESSIONS,
            }),
        }
    }

    /// Test/operator escape hatch that resolves a provider login/probe binary to
    /// an explicit executable path. This is especially useful for hermetic fake CLIs.
    pub fn with_command_override(self, provider_id: &str, program: impl Into<String>) -> Self {
        self.set_command_override(provider_id, program);
        self
    }

    pub fn set_command_override(&self, provider_id: &str, program: impl Into<String>) {
        self.inner
            .command_overrides
            .write()
            .expect("auth command override lock")
            .insert(
                canonical_provider_key(provider_id).to_string(),
                program.into(),
            );
    }

    fn command_for(&self, provider_id: &str, default: &str) -> String {
        self.inner
            .command_overrides
            .read()
            .expect("auth command override lock")
            .get(canonical_provider_key(provider_id))
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    pub async fn probe_provider(
        &self,
        provider_id: &str,
        has_vault_api_key: bool,
        base_url: Option<&str>,
    ) -> ProviderProbeOutcome {
        self.probe_provider_with_api_key(provider_id, has_vault_api_key, base_url, None)
            .await
    }

    /// Probe with an optional bearer key for local/OpenAI-compatible endpoints.
    /// The key is used only in memory for this request and is registered in a
    /// temporary redactor before any error text is produced.
    pub async fn probe_provider_with_api_key(
        &self,
        provider_id: &str,
        has_vault_api_key: bool,
        base_url: Option<&str>,
        api_key: Option<&str>,
    ) -> ProviderProbeOutcome {
        self.probe_provider_with_api_key_and_home(
            provider_id,
            has_vault_api_key,
            base_url,
            api_key,
            None,
        )
        .await
    }

    /// Probe using an optional managed credential root as the child process HOME.
    /// `None` deliberately preserves legacy host-HOME behavior for unpinned providers.
    pub async fn probe_provider_with_api_key_and_home(
        &self,
        provider_id: &str,
        has_vault_api_key: bool,
        base_url: Option<&str>,
        api_key: Option<&str>,
        credential_home: Option<&Path>,
    ) -> ProviderProbeOutcome {
        self.probe_provider_with_home_and_program(
            provider_id,
            has_vault_api_key,
            base_url,
            api_key,
            credential_home,
            None,
        )
        .await
    }

    /// Probe using an optional managed credential root and an optional explicit executable
    /// path (for installed ACP registry binaries such as `antigravity` or `opencode`).
    pub async fn probe_provider_with_home_and_program(
        &self,
        provider_id: &str,
        has_vault_api_key: bool,
        base_url: Option<&str>,
        api_key: Option<&str>,
        credential_home: Option<&Path>,
        program_override: Option<&Path>,
    ) -> ProviderProbeOutcome {
        let host_ctx = CliProbeContext {
            credential_home,
            program_override: None,
        };
        let acp_ctx = CliProbeContext {
            credential_home,
            program_override,
        };
        match canonical_provider_key(provider_id) {
            "claude-code" | "acp:claude-acp" => {
                self.probe_cli_json(
                    provider_id,
                    "claude",
                    &["auth", "status", "--json"],
                    has_vault_api_key,
                    parse_claude_probe,
                    host_ctx,
                )
                .await
            }
            "codex" | "acp:codex-acp" => {
                self.probe_cli_text(
                    provider_id,
                    "codex",
                    &["login", "status"],
                    has_vault_api_key,
                    home_file_exists_in(credential_home, ".codex/auth.json"),
                    host_ctx,
                )
                .await
            }
            "devin" => {
                self.probe_cli_text(
                    provider_id,
                    "devin",
                    &["auth", "status"],
                    has_vault_api_key,
                    devin_auth_file_exists_in(credential_home),
                    host_ctx,
                )
                .await
            }
            "opencode" | "acp:opencode" => {
                self.probe_cli_text(
                    provider_id,
                    "opencode",
                    &["auth", "list"],
                    has_vault_api_key,
                    home_file_exists_in(credential_home, ".local/share/opencode/auth.json"),
                    acp_ctx,
                )
                .await
            }
            "acp:antigravity-acp" | "antigravity" | "antigravity-acp" => {
                self.probe_antigravity(
                    provider_id,
                    has_vault_api_key,
                    credential_home,
                    program_override,
                )
                .await
            }
            "gemini" | "acp:gemini" => self.probe_gemini(has_vault_api_key, credential_home).await,
            "local" => self.probe_local(base_url, api_key).await,
            other => {
                self.probe_generic_acp(other, has_vault_api_key, program_override)
                    .await
            }
        }
    }

    pub async fn start_login_session(
        &self,
        instance_id: &str,
        provider_id: &str,
        method: ProviderAuthMethod,
        oauth_tunnel_session_id: Option<&str>,
    ) -> Result<ProviderAuthSessionPublic, ProviderAuthError> {
        self.start_login_session_with_home(
            instance_id,
            provider_id,
            method,
            oauth_tunnel_session_id,
            None,
        )
        .await
    }

    /// Start login with an optional managed per-instance credential HOME. This is what
    /// prevents two explicitly managed hosted identities from sharing CLI account state.
    pub async fn start_login_session_with_home(
        &self,
        instance_id: &str,
        provider_id: &str,
        method: ProviderAuthMethod,
        oauth_tunnel_session_id: Option<&str>,
        credential_home: Option<&Path>,
    ) -> Result<ProviderAuthSessionPublic, ProviderAuthError> {
        self.start_login_session_with_home_and_program(
            instance_id,
            provider_id,
            method,
            oauth_tunnel_session_id,
            credential_home,
            None,
        )
        .await
    }

    /// Start login with an optional managed credential HOME and an optional explicit
    /// executable path (for installed ACP registry binaries without mutating global state).
    pub async fn start_login_session_with_home_and_program(
        &self,
        instance_id: &str,
        provider_id: &str,
        method: ProviderAuthMethod,
        oauth_tunnel_session_id: Option<&str>,
        credential_home: Option<&Path>,
        program_override: Option<&Path>,
    ) -> Result<ProviderAuthSessionPublic, ProviderAuthError> {
        if instance_id.trim().is_empty() {
            return Err(ProviderAuthError::InvalidInput(
                "instance_id must not be empty".into(),
            ));
        }
        let spec = self.login_command_spec(provider_id, method)?;
        let _admission = self.inner.admission_lock.lock().await;
        self.sweep_expired_sessions().await;
        let active = self.active_session_count().await;
        if active >= self.inner.max_active_sessions {
            return Err(ProviderAuthError::TooManySessions);
        }

        let program = if let Some(explicit) = program_override {
            explicit.to_string_lossy().into_owned()
        } else {
            let candidate = self.command_for(provider_id, spec.program);
            resolve_command_program(&candidate)
        };
        let mut command = Command::new(&program);
        command
            .args(&spec.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(home) = credential_home {
            command.env_clear().envs(managed_auth_command_env(home));
        } else {
            // Legacy unmanaged login preserves the historical host environment so workstations
            // with unusual but intentional CLI setup continue to work exactly as before.
            command.env("BROWSER", "true").env("NO_BROWSER", "1");
        }
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        let (mut child, windows_job) = opensui_sandbox::spawn_in_windows_job(&mut command)
            .map_err(|err| {
                ProviderAuthError::StartFailed(format!("failed to spawn {program}: {err}"))
            })?;
        #[cfg(not(windows))]
        let mut child = command.spawn().map_err(|err| {
            ProviderAuthError::StartFailed(format!("failed to spawn {program}: {err}"))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ProviderAuthError::StartFailed("provider login stdout was not piped".into())
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            ProviderAuthError::StartFailed("provider login stderr was not piped".into())
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ProviderAuthError::StartFailed("provider login stdin was not piped".into())
        })?;
        let child_pgid = child.id().unwrap_or(0);

        let now = Utc::now();
        let expires_at = now
            + chrono::Duration::from_std(self.inner.ttl)
                .unwrap_or_else(|_| chrono::Duration::minutes(10));
        let session_id = format("pas");
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let cancel_tx = Arc::new(StdMutex::new(Some(cancel_tx)));
        let (done_tx, done_rx) = watch::channel(false);
        let public = ProviderAuthSessionPublic {
            session_id: session_id.clone(),
            instance_id: instance_id.to_string(),
            provider_id: provider_id.to_string(),
            method,
            status: ProviderAuthSessionStatus::Starting,
            authorization_url: None,
            device_code: None,
            callback_port: None,
            oauth_tunnel_session_id: oauth_tunnel_session_id.map(str::to_string),
            instructions: spec.instructions,
            output_tail: Vec::new(),
            account_label: None,
            expires_at,
            error: None,
        };
        let state = Arc::new(AsyncMutex::new(AuthSessionState {
            public: public.clone(),
            stdin: Some(Arc::new(AsyncMutex::new(stdin))),
            redaction: build_auth_file_redaction(provider_id, credential_home),
            stdin_secrets: Vec::new(),
            created_at: now,
            terminal_at: None,
            requested_terminal_status: None,
        }));
        self.inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .insert(
                session_id.clone(),
                AuthSessionEntry {
                    state: Arc::clone(&state),
                    cancel_tx: Arc::clone(&cancel_tx),
                    done_rx,
                },
            );
        self.sweep_expired_sessions().await;

        let stdout_task = tokio::spawn(read_output_lines(stdout, Arc::clone(&state)));
        let stderr_task = tokio::spawn(read_output_lines(stderr, Arc::clone(&state)));
        tokio::spawn(monitor_login_child(
            child,
            child_pgid,
            #[cfg(windows)]
            windows_job,
            cancel_rx,
            done_tx,
            expires_at,
            self.inner.ttl,
            state,
            stdout_task,
            stderr_task,
        ));
        Ok(public)
    }

    pub async fn get_session(&self, session_id: &str) -> Option<ProviderAuthSessionPublic> {
        self.sweep_expired_sessions().await;
        let entry = self.session_entry(session_id)?;
        let public = entry.state.lock().await.public.clone();
        Some(public)
    }

    pub async fn set_oauth_tunnel_session_id(
        &self,
        session_id: &str,
        tunnel_session_id: &str,
    ) -> Result<ProviderAuthSessionPublic, ProviderAuthError> {
        let entry = self
            .session_entry(session_id)
            .ok_or_else(|| ProviderAuthError::NotFound(session_id.into()))?;
        let mut state = entry.state.lock().await;
        state.public.oauth_tunnel_session_id = Some(tunnel_session_id.to_string());
        Ok(state.public.clone())
    }

    /// Submit a manual token/code to the child stdin. The input is registered in
    /// the session-local redactor before the write and exact-match scrubbed from
    /// all subsequently captured output; it is never included in errors or tails.
    pub async fn submit_stdin_secret(
        &self,
        session_id: &str,
        input: &str,
    ) -> Result<(), ProviderAuthError> {
        self.sweep_expired_sessions().await;
        if input.contains(['\r', '\n']) {
            return Err(ProviderAuthError::InvalidInput(
                "stdin secret must be a single non-empty line".into(),
            ));
        }
        let trimmed = input.trim_matches([' ', '\t']);
        if trimmed.is_empty() {
            return Err(ProviderAuthError::InvalidInput(
                "stdin secret must be a single non-empty line".into(),
            ));
        }
        let entry = self
            .session_entry(session_id)
            .ok_or_else(|| ProviderAuthError::NotFound(session_id.into()))?;
        let stdin = {
            let mut state = entry.state.lock().await;
            if state.public.status.is_terminal() || state.requested_terminal_status.is_some() {
                return Err(ProviderAuthError::InvalidInput(
                    "cannot submit stdin to a terminal auth session".into(),
                ));
            }
            state.redaction.register_secret(trimmed);
            state.stdin_secrets.push(trimmed.to_string());
            for secret_param in extract_callback_url_secrets(trimmed) {
                state.redaction.register_secret(&secret_param);
                state.stdin_secrets.push(secret_param);
            }
            state.stdin.clone().ok_or_else(|| {
                ProviderAuthError::InvalidInput("auth session stdin is closed".into())
            })?
        };
        let mut guard = stdin.lock().await;
        guard.write_all(trimmed.as_bytes()).await?;
        guard.write_all(b"\n").await?;
        guard.flush().await?;
        Ok(())
    }

    pub async fn cancel_session(&self, session_id: &str) -> Result<bool, ProviderAuthError> {
        self.sweep_expired_sessions().await;
        let mut entry = self
            .session_entry(session_id)
            .ok_or_else(|| ProviderAuthError::NotFound(session_id.into()))?;
        let mut state = entry.state.lock().await;
        if state.public.status.is_terminal() {
            return Ok(false);
        }
        if state.requested_terminal_status.is_none() {
            state.requested_terminal_status = Some(ProviderAuthSessionStatus::Cancelled);
        }
        drop(state);
        // Signal the child-owning monitor task exclusively so the process group is killed
        // strictly before child.wait() reaps the PID, preventing reused-PID SIGKILL races.
        entry.trigger_cancel(ProviderAuthSessionStatus::Cancelled);
        let _ = tokio::time::timeout(Duration::from_secs(3), entry.done_rx.wait_for(|done| *done))
            .await;
        Ok(true)
    }

    /// Sweep expired/retained terminal sessions and enforce the total retained-session
    /// ceiling. Expiry is requested through the child monitor (rather than finalized here)
    /// so stdout/stderr drains are finished before terminal secret material is zeroed.
    pub async fn sweep_expired_sessions(&self) -> usize {
        let now = Utc::now();
        let retention = chrono::Duration::from_std(TERMINAL_SESSION_RETENTION)
            .unwrap_or_else(|_| chrono::Duration::seconds(60));
        let entries = self
            .inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .iter()
            .map(|(id, entry)| {
                (
                    id.clone(),
                    Arc::clone(&entry.state),
                    Arc::clone(&entry.cancel_tx),
                )
            })
            .collect::<Vec<_>>();
        let total_sessions = entries.len();
        let mut remove = Vec::new();
        let mut terminal = Vec::new();
        for (id, state, cancel_tx) in entries {
            let mut guard = state.lock().await;
            if guard.public.status.is_terminal() {
                let terminal_at = guard.terminal_at.unwrap_or_else(|| {
                    guard.terminal_at = Some(now);
                    now
                });
                if terminal_at + retention <= now {
                    remove.push(id);
                } else {
                    terminal.push((id, terminal_at, guard.created_at));
                }
            } else if guard.public.expires_at <= now && guard.requested_terminal_status.is_none() {
                guard.requested_terminal_status = Some(ProviderAuthSessionStatus::Expired);
                if let Ok(mut slot) = cancel_tx.lock() {
                    if let Some(tx) = slot.take() {
                        let _ = tx.send(ProviderAuthSessionStatus::Expired);
                    }
                }
            }
        }

        if total_sessions > MAX_TOTAL_SESSIONS {
            let mut excess = total_sessions
                .saturating_sub(remove.len())
                .saturating_sub(MAX_TOTAL_SESSIONS);
            terminal.sort_by_key(|(_, terminal_at, created_at)| (*terminal_at, *created_at));
            for (id, _, _) in terminal {
                if excess == 0 {
                    break;
                }
                if !remove.contains(&id) {
                    remove.push(id);
                    excess -= 1;
                }
            }
        }

        if !remove.is_empty() {
            let mut sessions = self
                .inner
                .sessions
                .lock()
                .expect("provider auth sessions lock");
            for id in &remove {
                sessions.remove(id);
            }
        }
        remove.len()
    }

    pub async fn logout_provider_cli(
        &self,
        provider_id: &str,
    ) -> Result<String, ProviderAuthError> {
        Ok(self
            .logout_provider_cli_with_home(provider_id, None)
            .await?
            .message)
    }

    /// Logout using an optional managed per-instance credential HOME. Legacy callers pass
    /// `None` and continue to target the workstation host CLI account. The detailed outcome
    /// distinguishes vendor-remote revocation from local credential cleanup performed by the
    /// control plane; vendor failure is reported honestly rather than as a successful logout.
    pub async fn logout_provider_cli_with_home(
        &self,
        provider_id: &str,
        credential_home: Option<&Path>,
    ) -> Result<ProviderCliLogoutOutcome, ProviderAuthError> {
        self.logout_provider_cli_with_home_and_program(provider_id, credential_home, None)
            .await
    }

    pub async fn logout_provider_cli_with_home_and_program(
        &self,
        provider_id: &str,
        credential_home: Option<&Path>,
        program_override: Option<&Path>,
    ) -> Result<ProviderCliLogoutOutcome, ProviderAuthError> {
        let (binary, args) = match canonical_provider_key(provider_id) {
            "claude-code" | "acp:claude-acp" => ("claude", vec!["auth", "logout"]),
            "codex" | "acp:codex-acp" => ("codex", vec!["logout"]),
            "devin" => ("devin", vec!["auth", "logout"]),
            "opencode" | "acp:opencode" => ("opencode", vec!["auth", "logout"]),
            "acp:antigravity-acp" | "antigravity" | "antigravity-acp" => {
                ("antigravity", vec!["logout"])
            }
            other => {
                return Err(ProviderAuthError::UnsupportedLogin {
                    provider: other.to_string(),
                    method: ProviderAuthMethod::CliHosted,
                });
            }
        };
        let program = if let Some(explicit) = program_override {
            explicit.to_string_lossy().into_owned()
        } else {
            self.command_for(provider_id, binary)
        };
        if !program_contains_path_separator(&program) && !crate::providers::binary_exists(&program)
        {
            return Ok(ProviderCliLogoutOutcome {
                attempted: false,
                binary_available: false,
                success: false,
                message: format!("{binary} CLI is not installed; remote logout not attempted"),
            });
        }
        let output = run_bounded_command_with_home(
            &program,
            &args,
            Duration::from_secs(10),
            credential_home,
        )
        .await;
        let outcome = match output {
            Ok(out) => {
                let redactor = RedactionRegistry::new();
                let text = if out.stderr.trim().is_empty() {
                    out.stdout
                } else {
                    out.stderr
                };
                let redacted = redactor.redact_text(text.trim());
                if out.status.success() {
                    ProviderCliLogoutOutcome {
                        attempted: true,
                        binary_available: true,
                        success: true,
                        message: if redacted.is_empty() {
                            "logged out".into()
                        } else {
                            redacted
                        },
                    }
                } else {
                    ProviderCliLogoutOutcome {
                        attempted: true,
                        binary_available: true,
                        success: false,
                        message: format!(
                            "logout command exited with {:?}: {redacted}",
                            out.status.code()
                        ),
                    }
                }
            }
            Err(err) => ProviderCliLogoutOutcome {
                attempted: true,
                binary_available: true,
                success: false,
                message: format!("logout best-effort failed: {err}"),
            },
        };
        Ok(outcome)
    }

    fn session_entry(&self, session_id: &str) -> Option<AuthSessionEntryRef> {
        self.inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .get(session_id)
            .map(|entry| AuthSessionEntryRef {
                state: Arc::clone(&entry.state),
                cancel_tx: Arc::clone(&entry.cancel_tx),
                done_rx: entry.done_rx.clone(),
            })
    }

    async fn active_session_count(&self) -> usize {
        let states = self
            .inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .values()
            .map(|entry| Arc::clone(&entry.state))
            .collect::<Vec<_>>();
        let mut active = 0;
        for state in states {
            if !state.lock().await.public.status.is_terminal() {
                active += 1;
            }
        }
        active
    }

    fn login_command_spec(
        &self,
        provider_id: &str,
        method: ProviderAuthMethod,
    ) -> Result<LoginCommandSpec, ProviderAuthError> {
        let unsupported = || ProviderAuthError::UnsupportedLogin {
            provider: provider_id.to_string(),
            method,
        };
        match (canonical_provider_key(provider_id), method) {
            (
                "claude-code" | "acp:claude-acp",
                ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser,
            ) => Ok(LoginCommandSpec::new(
                "claude",
                ["auth", "login"],
                "Complete the Claude sign-in in your browser. If no browser opens, use the authorization URL shown below.",
            )),
            ("codex" | "acp:codex-acp", ProviderAuthMethod::DeviceCode) => Ok(LoginCommandSpec::new(
                "codex",
                ["login", "--device-auth"],
                "Open the verification URL and enter the device code shown below.",
            )),
            (
                "codex" | "acp:codex-acp",
                ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser,
            ) => Ok(LoginCommandSpec::new(
                "codex",
                ["login"],
                "Complete the Codex sign-in in your browser. If no browser opens, use the authorization URL shown below.",
            )),
            ("devin", ProviderAuthMethod::DeviceCode) => Ok(LoginCommandSpec::new(
                "devin",
                ["auth", "login", "--force-manual-token-flow"],
                "Open the Devin authentication page, create or copy a token, then paste it into the secure input prompt.",
            )),
            ("devin", ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser) => {
                Ok(LoginCommandSpec::new(
                    "devin",
                    ["auth", "login"],
                    "Complete the Devin sign-in in your browser. If no browser opens, use the authorization URL shown below.",
                ))
            }
            (
                "opencode" | "acp:opencode",
                ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser,
            ) => Ok(LoginCommandSpec::new(
                "opencode",
                ["auth", "login"],
                "Complete the OpenCode sign-in flow. If no browser opens, use the authorization URL shown below.",
            )),
            (
                "gemini" | "acp:gemini",
                ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser,
            ) => Ok(LoginCommandSpec::new(
                "gemini",
                [],
                "Open the Google sign-in link on any device, sign in, then paste the authorization code or callback URL if prompted.",
            )),
            (
                "acp:antigravity-acp" | "antigravity" | "antigravity-acp",
                ProviderAuthMethod::CliHosted
                | ProviderAuthMethod::OAuthBrowser
                | ProviderAuthMethod::DeviceCode,
            ) => Ok(LoginCommandSpec::new(
                "antigravity",
                ["login", "--no-browser"],
                "Open the Google sign-in link on any device, sign in, then paste the authorization code or callback URL below.",
            )),
            _ => Err(unsupported()),
        }
    }

    async fn probe_cli_json(
        &self,
        provider_id: &str,
        binary: &str,
        args: &[&str],
        has_vault_api_key: bool,
        parser: impl Fn(&str, &str) -> (bool, Option<String>),
        ctx: CliProbeContext<'_>,
    ) -> ProviderProbeOutcome {
        let program = if let Some(explicit) = ctx.program_override {
            explicit.to_string_lossy().into_owned()
        } else {
            self.command_for(provider_id, binary)
        };
        let binary_available =
            program_contains_path_separator(&program) || crate::providers::binary_exists(&program);
        let mut outcome =
            ProviderProbeOutcome::new(binary_available, format!("{provider_id} CLI probe"));
        if !binary_available {
            outcome.summary = format!("{binary} CLI is not installed");
            if has_vault_api_key {
                outcome.auth_state = ProviderAuthState::SignedIn;
                outcome.account_label = Some("Vault API Key".into());
            }
            return outcome;
        }
        match run_bounded_command_with_home(&program, args, PROBE_TIMEOUT, ctx.credential_home)
            .await
        {
            Ok(output) if output.status.success() => {
                let (logged_in, label) = parser(&output.stdout, &output.stderr);
                if logged_in {
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label = label.or_else(|| Some("CLI account".into()));
                } else if has_vault_api_key {
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label = Some("Vault API Key".into());
                }
                outcome.summary = if logged_in {
                    "signed in through CLI"
                } else {
                    "CLI credentials not detected"
                }
                .into();
            }
            Ok(output) => {
                let lower = format!("{} {}", output.stdout, output.stderr).to_ascii_lowercase();
                outcome.auth_state = if has_vault_api_key {
                    outcome.account_label = Some("Vault API Key".into());
                    ProviderAuthState::SignedIn
                } else if lower.contains("expired") || lower.contains("unauthorized") {
                    ProviderAuthState::Expired
                } else {
                    ProviderAuthState::SignedOut
                };
                outcome.summary = "CLI probe completed without active credentials".into();
                outcome.error = RedactionRegistry::new()
                    .redact_text(output.stderr.trim())
                    .chars()
                    .take(500)
                    .collect::<String>()
                    .into_option();
            }
            Err(err) => {
                outcome.auth_state = ProviderAuthState::Error;
                outcome.summary = "CLI probe failed".into();
                outcome.error = Some(err);
            }
        }
        outcome
    }

    async fn probe_cli_text(
        &self,
        provider_id: &str,
        binary: &str,
        args: &[&str],
        has_vault_api_key: bool,
        auth_file_present: bool,
        ctx: CliProbeContext<'_>,
    ) -> ProviderProbeOutcome {
        self.probe_cli_json(
            provider_id,
            binary,
            args,
            has_vault_api_key,
            move |stdout, stderr| {
                let text = format!("{stdout}\n{stderr}");
                let logged = cli_text_reports_login(&text, auth_file_present);
                (logged, extract_account_label(&text))
            },
            ctx,
        )
        .await
    }

    async fn probe_antigravity(
        &self,
        provider_id: &str,
        has_vault_api_key: bool,
        credential_home: Option<&Path>,
        program_override: Option<&Path>,
    ) -> ProviderProbeOutcome {
        let auth_file = home_file_exists_in(
            credential_home,
            ".gemini/antigravity-cli/antigravity-oauth-token",
        ) || home_file_exists_in(
            credential_home,
            ".gemini/antigravity-cli/antigravity-oauth-token-unified",
        ) || home_file_exists_in(
            credential_home,
            ".gemini/antigravity/antigravity-oauth-token",
        ) || home_file_exists_in(
            credential_home,
            ".gemini/antigravity/antigravity-oauth-token-unified",
        );
        let program = if let Some(explicit) = program_override {
            explicit.to_string_lossy().into_owned()
        } else {
            self.command_for(provider_id, "antigravity")
        };
        let binary_available =
            program_contains_path_separator(&program) || crate::providers::binary_exists(&program);
        let mut outcome =
            ProviderProbeOutcome::new(binary_available, format!("{provider_id} CLI probe"));
        if !binary_available {
            outcome.summary = "antigravity CLI is not installed".into();
            if auth_file {
                outcome.auth_state = ProviderAuthState::SignedIn;
                outcome.account_label = Some("Antigravity credentials".into());
                outcome.summary = "Antigravity credentials detected".into();
            } else if has_vault_api_key {
                outcome.auth_state = ProviderAuthState::SignedIn;
                outcome.account_label = Some("Vault API Key".into());
            }
            return outcome;
        }
        match run_bounded_command_with_home(
            &program,
            &["login", "--status"],
            PROBE_TIMEOUT,
            credential_home,
        )
        .await
        {
            Ok(output) if output.status.success() => {
                let text = format!("{}\n{}", output.stdout, output.stderr);
                if text_reports_signed_out(&text) {
                    if has_vault_api_key {
                        outcome.auth_state = ProviderAuthState::SignedIn;
                        outcome.account_label = Some("Vault API Key".into());
                    } else {
                        outcome.auth_state = ProviderAuthState::SignedOut;
                    }
                    outcome.summary = "CLI credentials not detected".into();
                } else {
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label =
                        extract_account_label(&text).or_else(|| Some("Antigravity account".into()));
                    outcome.summary = "signed in through CLI".into();
                }
            }
            Ok(output) => {
                let text = format!("{}\n{}", output.stdout, output.stderr);
                let lower = text.to_ascii_lowercase();
                let explicitly_signed_out = text_reports_signed_out(&text);
                let expired_or_unauthorized =
                    lower.contains("expired") || lower.contains("unauthorized");
                if auth_file && !explicitly_signed_out && !expired_or_unauthorized {
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label = extract_account_label(&text)
                        .or_else(|| Some("Antigravity credentials".into()));
                    outcome.summary = "Antigravity credentials detected".into();
                } else if has_vault_api_key {
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label = Some("Vault API Key".into());
                    outcome.summary = "CLI probe completed without active credentials".into();
                } else if expired_or_unauthorized {
                    outcome.auth_state = ProviderAuthState::Expired;
                    outcome.summary = "CLI probe completed without active credentials".into();
                } else {
                    outcome.auth_state = ProviderAuthState::SignedOut;
                    outcome.summary = "CLI probe completed without active credentials".into();
                }
                if outcome.auth_state != ProviderAuthState::SignedIn {
                    let redactor = build_auth_file_redaction(provider_id, credential_home);
                    outcome.error = redactor
                        .redact_text(output.stderr.trim())
                        .chars()
                        .take(500)
                        .collect::<String>()
                        .into_option();
                }
            }
            Err(err) => {
                if auth_file {
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label = Some("Antigravity credentials".into());
                    outcome.summary = "Antigravity credentials detected".into();
                } else {
                    let redactor = build_auth_file_redaction(provider_id, credential_home);
                    outcome.auth_state = ProviderAuthState::Error;
                    outcome.summary = "CLI probe failed".into();
                    outcome.error = Some(redactor.redact_text(&err));
                }
            }
        }
        outcome
    }

    async fn probe_gemini(
        &self,
        has_vault_api_key: bool,
        credential_home: Option<&Path>,
    ) -> ProviderProbeOutcome {
        let binary_available = crate::providers::binary_exists("gemini");
        let file_auth = home_file_exists_in(credential_home, ".gemini/oauth_creds.json")
            || home_file_exists_in(credential_home, ".gemini/google_accounts.json");
        let mut outcome =
            ProviderProbeOutcome::new(binary_available, "Gemini credential file probe");
        if file_auth {
            outcome.auth_state = ProviderAuthState::SignedIn;
            outcome.account_label = Some("Gemini CLI credentials".into());
        } else if has_vault_api_key {
            outcome.auth_state = ProviderAuthState::SignedIn;
            outcome.account_label = Some("Vault API Key".into());
        }
        outcome.summary = if outcome.auth_state == ProviderAuthState::SignedIn {
            "Gemini credentials detected".into()
        } else {
            "Gemini credentials not detected".into()
        };
        outcome
    }

    async fn probe_generic_acp(
        &self,
        provider_id: &str,
        has_vault_api_key: bool,
        program_override: Option<&Path>,
    ) -> ProviderProbeOutcome {
        let binary = provider_id.strip_prefix("acp:").unwrap_or(provider_id);
        let binary_available =
            program_override.is_some() || crate::providers::binary_exists(binary);
        let mut outcome = ProviderProbeOutcome::new(
            binary_available,
            format!("ACP provider {provider_id} probe"),
        );
        if has_vault_api_key {
            outcome.auth_state = ProviderAuthState::SignedIn;
            outcome.account_label = Some("Vault API Key".into());
        } else if binary_available {
            outcome.auth_state = ProviderAuthState::Pending;
            outcome.account_label = Some("CLI installed; authentication not verified".into());
        }
        outcome.summary = if binary_available {
            "ACP binary detected".into()
        } else {
            "ACP binary not detected".into()
        };
        outcome
    }

    async fn probe_local(
        &self,
        base_url: Option<&str>,
        api_key: Option<&str>,
    ) -> ProviderProbeOutcome {
        let raw = base_url.unwrap_or("http://127.0.0.1:11434/v1");
        let mut outcome = ProviderProbeOutcome::new(true, "local endpoint probe");
        let endpoint = match crate::providers::validate_endpoint_destination(raw).await {
            Ok(v) => v,
            Err(err) => {
                outcome.auth_state = ProviderAuthState::Error;
                outcome.summary = "invalid local endpoint".into();
                outcome.error = Some(err);
                return outcome;
            }
        };
        let endpoint_url = endpoint.normalized_url.clone();
        let client = match crate::providers::pinned_endpoint_client(&endpoint, PROBE_TIMEOUT) {
            Ok(client) => client,
            Err(err) => {
                outcome.auth_state = ProviderAuthState::Error;
                outcome.summary = "invalid local endpoint".into();
                outcome.error = Some(err);
                return outcome;
            }
        };
        let redaction = RedactionRegistry::new();
        if let Some(key) = api_key {
            redaction.register_secret(key);
        }
        let mut request = client.get(format!("{endpoint_url}/models"));
        if let Some(key) = api_key {
            match reqwest::header::HeaderValue::from_str(&format!("Bearer {key}")) {
                Ok(value) => request = request.header(reqwest::header::AUTHORIZATION, value),
                Err(_) => {
                    outcome.auth_state = ProviderAuthState::Error;
                    outcome.summary = "invalid local API key header".into();
                    outcome.error =
                        Some("local API key contains invalid HTTP header characters".into());
                    return outcome;
                }
            }
        }
        match request.send().await {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    match crate::providers::read_response_text_capped(
                        response,
                        crate::providers::MAX_MODELS_RESPONSE_BYTES,
                    )
                    .await
                    {
                        Ok(body) => {
                            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
                                if let Some(data) = json.get("data").and_then(|v| v.as_array()) {
                                    outcome.discovered_models = data
                                        .iter()
                                        .filter_map(|item| {
                                            item.get("id")
                                                .and_then(|v| v.as_str())
                                                .map(str::to_string)
                                        })
                                        .collect();
                                }
                            }
                            outcome.auth_state = ProviderAuthState::SignedIn;
                            outcome.account_label = Some(endpoint_url.clone());
                            outcome.summary = format!(
                                "local endpoint reachable; {} models discovered",
                                outcome.discovered_models.len()
                            );
                        }
                        Err(err) => {
                            outcome.auth_state = ProviderAuthState::Error;
                            outcome.summary = "local endpoint response exceeded safety cap".into();
                            outcome.error = Some(redaction.redact_text(&err));
                        }
                    }
                } else {
                    let body = crate::providers::read_response_text_capped(
                        response,
                        crate::providers::MAX_ERROR_RESPONSE_BYTES,
                    )
                    .await
                    .unwrap_or_else(|err| format!("<error body unavailable: {err}>"));
                    outcome.auth_state = if status.as_u16() == 401 || status.as_u16() == 403 {
                        if api_key.is_some() {
                            ProviderAuthState::Expired
                        } else {
                            ProviderAuthState::SignedOut
                        }
                    } else {
                        ProviderAuthState::Error
                    };
                    outcome.summary = format!("local endpoint returned HTTP {status}");
                    outcome.error = redaction
                        .redact_text(&body)
                        .chars()
                        .take(500)
                        .collect::<String>()
                        .into_option();
                }
            }
            Err(err) => {
                outcome.auth_state = ProviderAuthState::Error;
                outcome.summary = "local endpoint unreachable".into();
                outcome.error = Some(redaction.redact_text(&err.to_string()));
            }
        }
        outcome
    }
}

struct AuthSessionEntryRef {
    state: Arc<AsyncMutex<AuthSessionState>>,
    cancel_tx: Arc<StdMutex<Option<oneshot::Sender<ProviderAuthSessionStatus>>>>,
    done_rx: watch::Receiver<bool>,
}

impl AuthSessionEntryRef {
    fn trigger_cancel(&self, status: ProviderAuthSessionStatus) {
        if let Ok(mut slot) = self.cancel_tx.lock() {
            if let Some(tx) = slot.take() {
                let _ = tx.send(status);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct CliProbeContext<'a> {
    credential_home: Option<&'a Path>,
    program_override: Option<&'a Path>,
}

struct LoginCommandSpec {
    program: &'static str,
    args: Vec<String>,
    instructions: String,
}

impl LoginCommandSpec {
    fn new<const N: usize>(
        program: &'static str,
        args: [&'static str; N],
        instructions: &str,
    ) -> Self {
        Self {
            program,
            args: args.into_iter().map(str::to_string).collect(),
            instructions: instructions.to_string(),
        }
    }
}

struct ProbeCommandOutput {
    stdout: String,
    stderr: String,
    status: std::process::ExitStatus,
}

async fn read_stream_capped<R>(mut reader: R, buffer: Arc<AsyncMutex<Vec<u8>>>, max_bytes: usize)
where
    R: AsyncRead + Unpin,
{
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(len) => {
                let mut guard = buffer.lock().await;
                let remaining = max_bytes.saturating_sub(guard.len());
                if remaining > 0 {
                    let keep = remaining.min(len);
                    guard.extend_from_slice(&chunk[..keep]);
                }
            }
        }
    }
}

async fn finish_capped_reader(
    mut task: tokio::task::JoinHandle<()>,
    buffer: Arc<AsyncMutex<Vec<u8>>>,
) -> Vec<u8> {
    let _ = tokio::time::timeout(Duration::from_millis(500), &mut task).await;
    if !task.is_finished() {
        task.abort();
    }
    buffer.lock().await.clone()
}

/// Environment for managed per-instance login/probe/logout subprocesses. Managed
/// credential operations must not inherit ambient provider API keys, alternate CLI config
/// directories, proxies, loader hooks, or other runtime injection from the daemon process.
/// Only process essentials are copied; HOME and every XDG location are then pinned to the
/// exact instance credential home. Legacy unmanaged callers intentionally keep the old
/// inherited-environment behavior.
fn managed_auth_command_env(credential_home: &Path) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for key in ["USER", "LOGNAME", "LANG", "LC_ALL", "TERM", "SHELL"] {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                env.insert(key.to_string(), value);
            }
        }
    }
    if let Some(augmented) = crate::providers::augmented_path_env() {
        env.insert("PATH".into(), augmented.to_string_lossy().into_owned());
    } else if let Ok(path) = std::env::var("PATH") {
        if !path.is_empty() {
            env.insert("PATH".into(), path);
        }
    }
    if !env.contains_key("PATH") {
        env.insert(
            "PATH".into(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
        );
    }
    env.extend(crate::providers::provider_home_env(credential_home));
    env.insert("BROWSER".into(), "true".into());
    env.insert("NO_BROWSER".into(), "1".into());
    env
}

fn resolve_command_program(program: &str) -> String {
    if program_contains_path_separator(program) {
        return program.to_string();
    }
    crate::providers::resolve_executable_on_path(program)
        .map(|resolved| resolved.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_string())
}

async fn run_bounded_command_with_home(
    program: &str,
    args: &[&str],
    timeout: Duration,
    credential_home: Option<&Path>,
) -> Result<ProbeCommandOutput, String> {
    let resolved = resolve_command_program(program);
    let mut command = Command::new(&resolved);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(home) = credential_home {
        command.env_clear().envs(managed_auth_command_env(home));
    } else {
        command.env("BROWSER", "true").env("NO_BROWSER", "1");
    }
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    let (mut child, windows_job) = opensui_sandbox::spawn_in_windows_job(&mut command)
        .map_err(|err| format!("spawn failed: {err}"))?;
    #[cfg(not(windows))]
    let mut child = command
        .spawn()
        .map_err(|err| format!("spawn failed: {err}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "probe stdout was not piped".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "probe stderr was not piped".to_string())?;
    let stdout_buffer = Arc::new(AsyncMutex::new(Vec::new()));
    let stderr_buffer = Arc::new(AsyncMutex::new(Vec::new()));
    let stdout_task = tokio::spawn(read_stream_capped(
        stdout,
        Arc::clone(&stdout_buffer),
        MAX_COMMAND_STREAM_BYTES,
    ));
    let stderr_task = tokio::spawn(read_stream_capped(
        stderr,
        Arc::clone(&stderr_buffer),
        MAX_COMMAND_STREAM_BYTES,
    ));

    let waited = tokio::time::timeout(timeout, child.wait()).await;
    let status = match waited {
        Ok(Ok(status)) => status,
        Ok(Err(err)) => {
            let _ = finish_capped_reader(stdout_task, stdout_buffer).await;
            let _ = finish_capped_reader(stderr_task, stderr_buffer).await;
            return Err(format!("command wait failed: {err}"));
        }
        Err(_) => {
            #[cfg(windows)]
            {
                let _ =
                    opensui_sandbox::terminate_windows_child_tree(Some(&windows_job), child.id());
            }
            #[cfg(not(windows))]
            {
                kill_process_group(child.id().unwrap_or(0));
            }
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            let _ = finish_capped_reader(stdout_task, stdout_buffer).await;
            let _ = finish_capped_reader(stderr_task, stderr_buffer).await;
            return Err(format!(
                "command timed out after {} seconds",
                timeout.as_secs()
            ));
        }
    };
    let stdout = finish_capped_reader(stdout_task, stdout_buffer).await;
    let stderr = finish_capped_reader(stderr_task, stderr_buffer).await;
    Ok(ProbeCommandOutput {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        status,
    })
}

async fn emit_captured_output_line(state: &Arc<AsyncMutex<AuthSessionState>>, line: &[u8]) {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let line = String::from_utf8_lossy(line);
    append_output_line(state, &line).await;
}

async fn maybe_mark_awaiting_user_on_prompt(
    state: &Arc<AsyncMutex<AuthSessionState>>,
    line: &[u8],
) {
    let text = String::from_utf8_lossy(line);
    let text = text.strip_suffix('\r').unwrap_or(&text);
    if text.trim().is_empty() {
        return;
    }
    // Never latch or transition while a URL is still being streamed on this logical line.
    if text.contains("http://") || text.contains("https://") {
        return;
    }
    let has_prompt_terminator =
        text.ends_with(": ") || text.ends_with(':') || text.ends_with("? ") || text.ends_with("> ");
    if !has_prompt_terminator {
        return;
    }
    let lower = text.to_ascii_lowercase();
    let looks_like_prompt = [
        "paste",
        "enter",
        "code",
        "callback",
        "token",
        "authorization",
        "verification",
        "press enter",
        "url",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if !looks_like_prompt {
        return;
    }
    let mut guard = state.lock().await;
    if guard.public.status == ProviderAuthSessionStatus::Starting {
        guard.public.status = ProviderAuthSessionStatus::AwaitingUser;
    }
}

async fn read_output_lines<R>(mut reader: R, state: Arc<AsyncMutex<AuthSessionState>>)
where
    R: AsyncRead + Unpin,
{
    let mut chunk = [0u8; 4 * 1024];
    let mut line = Vec::with_capacity(1024);
    let mut discarding_oversized_line = false;
    loop {
        let len = if !discarding_oversized_line && !line.is_empty() {
            match tokio::time::timeout(PARTIAL_LINE_FLUSH_DELAY, reader.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                Ok(Ok(len)) => len,
                Err(_) => {
                    // Keep accumulating the complete logical line so slow chunks never split
                    // secrets, truncate URLs, or tear multi-byte UTF-8 sequences. Only signal
                    // `AwaitingUser` when the buffered bytes already end at an interactive prompt.
                    maybe_mark_awaiting_user_on_prompt(&state, &line).await;
                    continue;
                }
            }
        } else {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(len) => len,
            }
        };
        for byte in chunk[..len].iter().copied() {
            if byte == b'\n' {
                if !discarding_oversized_line {
                    emit_captured_output_line(&state, &line).await;
                }
                line.clear();
                discarding_oversized_line = false;
            } else if discarding_oversized_line {
                continue;
            } else if line.len() < MAX_CAPTURED_LINE_BYTES {
                line.push(byte);
            } else {
                line.clear();
                discarding_oversized_line = true;
            }
        }
    }
    if !discarding_oversized_line && !line.is_empty() {
        emit_captured_output_line(&state, &line).await;
    }
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_string()
}

fn zeroize_string(value: &mut String) {
    unsafe {
        for byte in value.as_mut_vec().iter_mut() {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    value.clear();
}

fn clear_terminal_session_material(state: &mut AuthSessionState) {
    for secret in &mut state.stdin_secrets {
        zeroize_string(secret);
    }
    state.stdin_secrets.clear();
    state.redaction = RedactionRegistry::new();
    state.stdin = None;
    if state.terminal_at.is_none() {
        state.terminal_at = Some(Utc::now());
    }
}

async fn append_output_line(state: &Arc<AsyncMutex<AuthSessionState>>, line: &str) {
    let mut guard = state.lock().await;
    let mut redacted = guard.redaction.redact_text(line);
    for secret in &guard.stdin_secrets {
        if !secret.is_empty() {
            redacted = redacted.replace(secret, "[REDACTED_SECRET]");
        }
    }
    if redacted.len() > MAX_OUTPUT_LINE_BYTES {
        redacted = truncate_utf8_bytes(&redacted, MAX_OUTPUT_LINE_BYTES);
    }
    if redacted.trim().is_empty() {
        return;
    }
    if guard.public.authorization_url.is_none() {
        if let Some(url) = extract_authorization_url(&redacted) {
            guard.public.callback_port = extract_callback_port(&url);
            guard.public.authorization_url = Some(url);
        }
    }
    if guard.public.device_code.is_none() {
        guard.public.device_code = extract_device_code(&redacted);
    }
    if guard.public.account_label.is_none() {
        guard.public.account_label = extract_account_label(&redacted);
    }
    guard.public.output_tail.push(redacted);
    if guard.public.output_tail.len() > MAX_OUTPUT_LINES {
        let excess = guard.public.output_tail.len() - MAX_OUTPUT_LINES;
        guard.public.output_tail.drain(0..excess);
    }
    if guard.public.status == ProviderAuthSessionStatus::Starting {
        guard.public.status = ProviderAuthSessionStatus::AwaitingUser;
    }
}

#[allow(clippy::too_many_arguments)]
async fn monitor_login_child(
    mut child: Child,
    child_pgid: u32,
    #[cfg(windows)] windows_job: opensui_sandbox::WindowsJobGuard,
    cancel_rx: oneshot::Receiver<ProviderAuthSessionStatus>,
    done_tx: watch::Sender<bool>,
    expires_at: DateTime<Utc>,
    ttl: Duration,
    state: Arc<AsyncMutex<AuthSessionState>>,
    mut stdout_task: tokio::task::JoinHandle<()>,
    mut stderr_task: tokio::task::JoinHandle<()>,
) {
    enum Ended {
        Natural(Result<std::process::ExitStatus, std::io::Error>),
        Forced(ProviderAuthSessionStatus),
    }
    let timeout = tokio::time::sleep(ttl);
    tokio::pin!(timeout);
    let ended = tokio::select! {
        result = child.wait() => Ended::Natural(result),
        reason = cancel_rx => Ended::Forced(reason.unwrap_or(ProviderAuthSessionStatus::Cancelled)),
        _ = &mut timeout => Ended::Forced(ProviderAuthSessionStatus::Expired),
    };
    let (final_status, exit_result) = match ended {
        Ended::Natural(result) => {
            // Natural exit: wait() already reaped the OS PID; never signal child_pgid.
            (None, Some(result))
        }
        Ended::Forced(status) => {
            // Forced termination: child.wait() has NOT returned yet, so the child's PID
            // cannot be reused by the OS until wait() completes below.
            #[cfg(windows)]
            {
                let _ = opensui_sandbox::terminate_windows_child_tree(
                    Some(&windows_job),
                    child.id().or((child_pgid != 0).then_some(child_pgid)),
                );
            }
            #[cfg(not(windows))]
            {
                kill_process_group(child_pgid);
            }
            let _ = child.start_kill();
            let result = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            (Some(status), result.ok())
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(300), &mut stdout_task).await;
    if !stdout_task.is_finished() {
        stdout_task.abort();
    }
    let _ = tokio::time::timeout(Duration::from_millis(300), &mut stderr_task).await;
    if !stderr_task.is_finished() {
        stderr_task.abort();
    }
    let mut guard = state.lock().await;
    if !guard.public.status.is_terminal() {
        guard.public.status = guard
            .requested_terminal_status
            .or(final_status)
            .unwrap_or_else(|| match &exit_result {
                Some(Ok(status)) if status.success() => ProviderAuthSessionStatus::Completed,
                _ => ProviderAuthSessionStatus::Failed,
            });
    }
    if guard.public.status == ProviderAuthSessionStatus::Failed && guard.public.error.is_none() {
        let detail = extract_failure_detail(&guard.public.output_tail);
        guard.public.error = match exit_result {
            Some(Ok(status)) => {
                let exit_desc = status
                    .code()
                    .map(|code| format!("exit code {code}"))
                    .unwrap_or_else(|| status.to_string());
                Some(match detail {
                    Some(msg) => format!("{msg} ({exit_desc})"),
                    None => format!("login command failed ({exit_desc})"),
                })
            }
            Some(Err(err)) => Some(format!("login command wait failed: {err}")),
            None => Some(detail.unwrap_or_else(|| "login command did not exit cleanly".into())),
        };
    }
    if guard.public.status == ProviderAuthSessionStatus::Expired {
        guard.public.error = Some(format!(
            "login session expired after {}",
            expires_at.to_rfc3339()
        ));
    }
    guard.public.expires_at = expires_at;
    if guard.public.status.is_terminal() {
        clear_terminal_session_material(&mut guard);
    }
    drop(guard);
    let _ = done_tx.send(true);
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    if pid > 0 && pid <= i32::MAX as u32 {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(all(not(unix), not(windows)))]
fn kill_process_group(_pid: u32) {}

fn extract_failure_detail(output_tail: &[String]) -> Option<String> {
    let is_ignorable = |line: &str| -> bool {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        trimmed.is_empty()
            || lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.contains("falling back to file")
            || lower.starts_with("open this url")
            || lower.starts_with("paste the ")
    };
    let error_line = output_tail
        .iter()
        .rev()
        .find(|line| {
            let trimmed = line.trim();
            if is_ignorable(trimmed) {
                return false;
            }
            let lower = trimmed.to_ascii_lowercase();
            lower.starts_with("error:")
                || lower.starts_with("fatal:")
                || lower.contains("token exchange failed")
                || lower.contains("invalid_grant")
                || lower.contains("state mismatch")
                || lower.contains("unauthorized")
                || lower.contains("failed:")
                || lower.contains("login cancelled")
                || lower.contains("access denied")
        })
        .or_else(|| {
            output_tail.iter().rev().find(|line| {
                let trimmed = line.trim();
                !is_ignorable(trimmed) && !trimmed.ends_with(':')
            })
        })?;
    let trimmed = error_line.trim();
    let mut truncated = truncate_utf8_bytes(trimmed, 300);
    if truncated.len() < trimmed.len() {
        if let Some(open_bracket) = truncated.rfind("[REDACTED") {
            if !truncated[open_bracket..].contains(']') {
                truncated.truncate(open_bracket);
                truncated.push_str("[REDACTED_SECRET]");
            }
        }
    }
    Some(truncated)
}

fn canonical_provider_key(provider_id: &str) -> &str {
    if provider_id == "acp:devin" {
        "devin"
    } else {
        provider_id
    }
}

fn program_contains_path_separator(program: &str) -> bool {
    program.contains('/') || program.contains('\\')
}

fn format(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

fn home_file_exists_in(credential_home: Option<&Path>, rel: &str) -> bool {
    let source = match credential_home {
        Some(home) => Some(home.join(rel)),
        None => crate::providers::host_cli_auth_file(rel),
    };
    source
        .and_then(|path| std::fs::symlink_metadata(path).ok())
        .is_some_and(|meta| meta.is_file())
}

fn devin_auth_file_exists_in(credential_home: Option<&Path>) -> bool {
    crate::providers::provider_cli_auth_files("devin")
        .iter()
        .any(|rel| home_file_exists_in(credential_home, rel))
}

fn is_sensitive_callback_param(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "code"
            | "auth_code"
            | "authorization_code"
            | "token"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "session_token"
            | "state"
            | "code_verifier"
    )
}

fn push_sensitive_kv_secrets(
    segment: &str,
    seen: &mut std::collections::HashSet<String>,
    out: &mut Vec<String>,
) {
    // Capture raw undecoded slices first (e.g. `code=a%2Fb%3Dc`).
    for pair in segment.split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key_lower = raw_key.trim().to_ascii_lowercase();
        let val = raw_value.trim();
        if is_sensitive_callback_param(&key_lower)
            && opensui_vault::has_minimum_secret_entropy(val)
            && seen.insert(val.to_string())
        {
            out.push(val.to_string());
        }
    }
    // Capture percent-decoded values via `Url::query_pairs()` parser.
    if let Ok(parsed) = reqwest::Url::parse(&format!("https://placeholder.invalid/?{segment}")) {
        for (key, value) in parsed.query_pairs() {
            let key_lower = key.to_ascii_lowercase();
            let val = value.trim();
            if is_sensitive_callback_param(&key_lower)
                && opensui_vault::has_minimum_secret_entropy(val)
                && seen.insert(val.to_string())
            {
                out.push(val.to_string());
            }
        }
    }
}

fn extract_callback_url_secrets(input: &str) -> Vec<String> {
    let Ok(url) = reqwest::Url::parse(input) else {
        return Vec::new();
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    if let Some(query) = url.query() {
        push_sensitive_kv_secrets(query, &mut seen, &mut out);
    }
    if let Some(fragment) = url.fragment() {
        let frag_pairs = fragment.split_once('?').map(|(_, q)| q).unwrap_or(fragment);
        push_sensitive_kv_secrets(frag_pairs, &mut seen, &mut out);
    }
    out
}

fn build_auth_file_redaction(
    provider_id: &str,
    credential_home: Option<&Path>,
) -> RedactionRegistry {
    const MAX_AUTH_FILE_BYTES: u64 = 256 * 1024;
    let redactor = RedactionRegistry::new();
    for rel in crate::providers::provider_cli_auth_files(provider_id) {
        let path = match credential_home {
            Some(home) => Some(home.join(rel)),
            None => crate::providers::host_cli_auth_file(rel),
        };
        let Some(path) = path else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() > MAX_AUTH_FILE_BYTES {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            crate::providers::register_auth_file_secrets(&bytes, &redactor);
        }
    }
    redactor
}

fn text_reports_signed_out(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "not signed in",
        "not authenticated",
        "signed out",
        "unauthenticated",
        "no credentials",
        "no active",
        "not active",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

fn cli_text_reports_login(text: &str, auth_file_present: bool) -> bool {
    let lower = text.to_ascii_lowercase();
    !text_reports_signed_out(text)
        && (auth_file_present
            || lower.contains("logged in")
            || lower.contains("signed in")
            || lower
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|word| matches!(word, "active" | "authenticated")))
}

fn parse_claude_probe(stdout: &str, _stderr: &str) -> (bool, Option<String>) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return (false, extract_account_label(stdout));
    };
    let logged = value
        .get("loggedIn")
        .or_else(|| value.get("logged_in"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let email = value.get("email").and_then(|v| v.as_str());
    let org = value
        .get("orgName")
        .or_else(|| value.get("org_name"))
        .and_then(|v| v.as_str());
    let method = value
        .get("authMethod")
        .or_else(|| value.get("auth_method"))
        .and_then(|v| v.as_str());
    let label = [email, org, method]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" / ");
    (
        logged,
        if label.is_empty() {
            extract_account_label(stdout)
        } else {
            Some(label)
        },
    )
}

fn extract_authorization_url(text: &str) -> Option<String> {
    let mut start = 0;
    while let Some(relative) = text[start..].find("https://") {
        let idx = start + relative;
        let tail = &text[idx..];
        let end = tail
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace() || ch.is_control() || matches!(ch, '<' | '['))
            .map(|(i, _)| i)
            .unwrap_or(tail.len());
        let candidate = tail[..end].trim_end_matches(|ch: char| {
            matches!(
                ch,
                '.' | ',' | ';' | ':' | ')' | ']' | '}' | '\'' | '"' | '>' | '!'
            )
        });
        if let Ok(url) = reqwest::Url::parse(candidate) {
            if url.scheme() == "https" && url.host_str().is_some() {
                return Some(candidate.to_string());
            }
        }
        start = idx + "https://".len();
    }
    None
}

fn extract_callback_port(authorization_url: &str) -> Option<u16> {
    let auth = reqwest::Url::parse(authorization_url).ok()?;
    for (key, value) in auth.query_pairs() {
        if key == "redirect_uri" {
            if let Ok(redirect) = reqwest::Url::parse(&value) {
                let host = redirect.host_str()?;
                if host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") {
                    return redirect.port();
                }
            }
        }
    }
    None
}

fn extract_device_code(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        if token.contains("http") || token.contains('/') || token.contains('@') {
            continue;
        }
        let token = token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-');
        let mut parts = token.split('-');
        let (Some(left), Some(right), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let valid = left.len() == 4
            && (right.len() == 4 || right.len() == 5)
            && left
                .chars()
                .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
            && right
                .chars()
                .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit());
        if valid {
            return Some(token.to_string());
        }
    }
    None
}

fn extract_account_label(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|token| token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '@' | '.' | '_' | '-' | '+')))
        .find(|token| {
            let mut parts = token.split('@');
            matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if !a.is_empty() && b.contains('.'))
        })
        .map(str::to_string)
}

trait IntoOption {
    fn into_option(self) -> Option<String>;
}

impl IntoOption for String {
    fn into_option(self) -> Option<String> {
        if self.trim().is_empty() {
            None
        } else {
            Some(self)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_probe_and_sandbox_copy_use_the_same_xdg_roots() {
        use std::path::PathBuf;

        const FIXTURE: &str = "OPENSUI_TEST_HOST_XDG_FIXTURE";
        if let Some(expected) = std::env::var_os(FIXTURE) {
            let host = PathBuf::from(std::env::var_os("HOME").unwrap());
            assert!(devin_auth_file_exists_in(None));
            assert!(!devin_auth_file_exists_in(Some(&host.join("managed"))));
            let sandbox = crate::providers::EphemeralSandboxHome::create(
                "devin",
                &RedactionRegistry::new(),
                true,
            )
            .unwrap();
            for file in [
                ".local/share/devin/credentials.toml",
                ".config/devin/auth.json",
            ] {
                let contents = std::fs::read_to_string(sandbox.path().join(file)).unwrap();
                assert_eq!(contents, expected.to_str().unwrap());
            }
            assert!(!sandbox.path().join(".local/share/devin/other.txt").exists());
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        let config = temp.path().join("config");
        for (data, config, marker) in [
            (
                home.join(".local/share"),
                home.join(".config"),
                "home fixture",
            ),
            (data.clone(), config.clone(), "xdg fixture"),
        ] {
            std::fs::create_dir_all(data.join("devin")).unwrap();
            std::fs::create_dir_all(config.join("devin")).unwrap();
            std::fs::write(data.join("devin/credentials.toml"), marker).unwrap();
            std::fs::write(data.join("devin/other.txt"), "exclude").unwrap();
            std::fs::write(config.join("devin/auth.json"), marker).unwrap();
        }
        for (data, config, expected) in [
            (data, config, "xdg fixture"),
            (
                PathBuf::from("relative"),
                PathBuf::from("relative"),
                "home fixture",
            ),
        ] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "auth_runner::tests::host_probe_and_sandbox_copy_use_the_same_xdg_roots",
                ])
                .env("HOME", &home)
                .env("XDG_DATA_HOME", data)
                .env("XDG_CONFIG_HOME", config)
                .env(FIXTURE, expected)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
        }
    }

    #[test]
    fn signed_out_probe_overrides_a_stale_credential_file() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join(".local/share/devin");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("credentials.toml"), "# offline fixture").unwrap();
        let file_present = devin_auth_file_exists_in(Some(home.path()));
        assert!(file_present);
        for status in ["Not logged in.", "Not authenticated", "No active session"] {
            assert!(!cli_text_reports_login(status, file_present));
        }
        assert!(cli_text_reports_login("Signed in", false));
        assert!(!cli_text_reports_login("inactive", false));
    }

    #[test]
    fn extracts_url_device_code_and_callback_port_without_uuid_false_positive() {
        let url = "https://auth.example.com/oauth?client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A45891%2Fcallback.";
        let line = format!(
            "Open {url} and enter code ABCD-EFGH, not 123e4567-e89b-42d3-a456-426614174000"
        );
        let extracted = extract_authorization_url(&line).unwrap();
        assert_eq!(extracted, url.trim_end_matches('.'));
        assert_eq!(extract_callback_port(&extracted), Some(45891));
        assert_eq!(extract_device_code(&line).as_deref(), Some("ABCD-EFGH"));
        assert_eq!(
            extract_device_code("123e4567-e89b-42d3-a456-426614174000"),
            None
        );
    }

    #[test]
    fn claude_probe_parses_json_account_fields() {
        let (logged, label) = parse_claude_probe(
            r#"{"loggedIn":true,"email":"dev@example.com","orgName":"OpenSUI","authMethod":"oauth"}"#,
            "",
        );
        assert!(logged);
        assert_eq!(label.as_deref(), Some("dev@example.com / OpenSUI / oauth"));
    }
    fn test_session_state() -> Arc<AsyncMutex<AuthSessionState>> {
        let now = Utc::now();
        Arc::new(AsyncMutex::new(AuthSessionState {
            public: ProviderAuthSessionPublic {
                session_id: "pas_test".into(),
                instance_id: "pinst_test".into(),
                provider_id: "claude-code".into(),
                method: ProviderAuthMethod::CliHosted,
                status: ProviderAuthSessionStatus::Starting,
                authorization_url: None,
                device_code: None,
                callback_port: None,
                oauth_tunnel_session_id: None,
                instructions: String::new(),
                output_tail: Vec::new(),
                account_label: None,
                expires_at: now + chrono::Duration::minutes(10),
                error: None,
            },
            stdin: None,
            redaction: RedactionRegistry::new(),
            stdin_secrets: Vec::new(),
            created_at: now,
            terminal_at: None,
            requested_terminal_status: None,
        }))
    }

    #[test]
    fn utf8_truncation_never_splits_multibyte_characters() {
        let text = format!("{}🦀", "a".repeat(10));
        let truncated = truncate_utf8_bytes(&text, 12);
        assert_eq!(truncated.len(), 10);
        assert!(truncated.bytes().all(|byte| byte == b'a'));
        assert_eq!(truncate_utf8_bytes(&text, 14), text);
        assert_eq!(truncate_utf8_bytes("🦀", 2), "");
    }

    #[tokio::test]
    async fn newline_less_login_output_is_discarded_after_line_cap_without_oom() {
        let state = test_session_state();
        let (mut writer, reader) = tokio::io::duplex(1024);
        let writer_task = tokio::spawn(async move {
            writer.write_all(&vec![b'x'; 100 * 1024]).await.unwrap();
            writer.write_all(b"\nshort line\n").await.unwrap();
        });
        tokio::time::timeout(
            Duration::from_secs(2),
            read_output_lines(reader, Arc::clone(&state)),
        )
        .await
        .unwrap();
        writer_task.await.unwrap();
        let guard = state.lock().await;
        assert_eq!(guard.public.output_tail, vec!["short line".to_string()]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_completion_zeroes_stdin_secrets_and_clears_reused_pid_token() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("claude");
        crate::test_support::write_executable_file(
            &script,
            "#!/bin/sh\nprintf 'Open https://auth.example.com/login\\n'\nIFS= read -r token\nprintf 'echoed %s\\n' \"$token\"\n",
            0o755,
        )
        .unwrap();
        let manager = ProviderAuthManager::new()
            .with_command_override("claude-code", script.to_string_lossy().to_string());
        let session = manager
            .start_login_session(
                "pinst_test",
                "claude-code",
                ProviderAuthMethod::OAuthBrowser,
                None,
            )
            .await
            .unwrap();
        let secret = "manualtoken123456";
        manager
            .submit_stdin_secret(&session.session_id, secret)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let current = manager.get_session(&session.session_id).await.unwrap();
            if current.status == ProviderAuthSessionStatus::Completed {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "session did not complete"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let entry = manager.session_entry(&session.session_id).unwrap();
        assert!(*entry.done_rx.borrow());
        let guard = entry.state.lock().await;
        assert!(guard.stdin_secrets.is_empty());
        assert!(guard.terminal_at.is_some());
        assert_eq!(guard.redaction.redact_text(secret), secret);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_login_starts_never_exceed_active_session_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("claude");
        crate::test_support::write_executable_file(&script, "#!/bin/sh\nsleep 30\n", 0o755)
            .unwrap();
        let manager = ProviderAuthManager::new()
            .with_command_override("claude-code", script.to_string_lossy().to_string());
        let mut tasks = Vec::new();
        for idx in 0..(MAX_ACTIVE_SESSIONS * 2) {
            let mgr = manager.clone();
            tasks.push(tokio::spawn(async move {
                mgr.start_login_session(
                    &format!("pinst_{idx}"),
                    "claude-code",
                    ProviderAuthMethod::OAuthBrowser,
                    None,
                )
                .await
            }));
        }
        let mut started = Vec::new();
        let mut rejected = 0usize;
        for task in tasks {
            match task.await.unwrap() {
                Ok(session) => started.push(session.session_id),
                Err(ProviderAuthError::TooManySessions) => rejected += 1,
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        assert_eq!(started.len(), MAX_ACTIVE_SESSIONS);
        assert_eq!(rejected, MAX_ACTIVE_SESSIONS);
        for session_id in started {
            let _ = manager.cancel_session(&session_id).await;
        }
    }

    #[tokio::test]
    async fn terminal_sessions_are_bounded_and_removed_after_retention_grace() {
        let manager = ProviderAuthManager::new();
        let now = Utc::now();
        for index in 0..(MAX_TOTAL_SESSIONS + 1) {
            let state = test_session_state();
            {
                let mut guard = state.lock().await;
                guard.public.status = ProviderAuthSessionStatus::Completed;
                guard.created_at = now - chrono::Duration::milliseconds(index as i64);
                guard.terminal_at = Some(now - chrono::Duration::milliseconds(index as i64));
            }
            let (_done_tx, done_rx) = watch::channel(true);
            manager.inner.sessions.lock().unwrap().insert(
                format!("pas_bound_{index}"),
                AuthSessionEntry {
                    state,
                    cancel_tx: Arc::new(StdMutex::new(None)),
                    done_rx,
                },
            );
        }
        manager.sweep_expired_sessions().await;
        assert_eq!(
            manager.inner.sessions.lock().unwrap().len(),
            MAX_TOTAL_SESSIONS
        );

        let entries = manager
            .inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .map(|entry| Arc::clone(&entry.state))
            .collect::<Vec<_>>();
        for state in entries {
            state.lock().await.terminal_at = Some(Utc::now() - chrono::Duration::seconds(120));
        }
        manager.sweep_expired_sessions().await;
        assert_eq!(manager.inner.sessions.lock().unwrap().len(), 0);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn managed_login_probe_and_logout_use_scrubbed_instance_home_environment() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("instance-home");
        std::fs::create_dir_all(&home).unwrap();
        let script = tmp.path().join("claude");
        let login_log = tmp.path().join("login-env.txt");
        let probe_log = tmp.path().join("probe-env.txt");
        let logout_log = tmp.path().join("logout-env.txt");
        let script_contents = format!(
            r#"#!/bin/sh
case "$*" in
  "auth login")
    env > '{}'
    printf '%s
' 'Open https://auth.example.com/login'
    IFS= read -r line
    exit 0
    ;;
  "auth status --json")
    env > '{}'
    printf '%s
' '{{"loggedIn":false}}'
    exit 0
    ;;
  "auth logout")
    env > '{}'
    printf '%s
' 'logged out'
    exit 0
    ;;
esac
exit 64
"#,
            login_log.display(),
            probe_log.display(),
            logout_log.display()
        );
        crate::test_support::write_executable_file(&script, &script_contents, 0o755).unwrap();
        let canaries = [
            (
                "OPENSUI_TEST_AMBIENT_PROVIDER_KEY",
                "ambient-provider-canary-1",
            ),
            ("OPENSUI_TEST_RUNTIME_INJECTION", "ambient-runtime-canary-2"),
            ("ANTHROPIC_API_KEY", "ambient-anthropic-canary-3"),
            ("CLAUDE_CONFIG_DIR", "/tmp/ambient-claude-config-canary"),
        ];
        for (key, value) in canaries {
            std::env::set_var(key, value);
        }
        let manager = ProviderAuthManager::new()
            .with_command_override("claude-code", script.to_string_lossy().to_string());
        let session = manager
            .start_login_session_with_home(
                "pinst_env_test",
                "claude-code",
                ProviderAuthMethod::OAuthBrowser,
                None,
                Some(&home),
            )
            .await
            .unwrap();
        manager
            .submit_stdin_secret(&session.session_id, "manual-test-secret")
            .await
            .unwrap();
        for _ in 0..100 {
            if manager
                .get_session(&session.session_id)
                .await
                .map(|s| s.status.is_terminal())
                .unwrap_or(false)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        manager
            .probe_provider_with_api_key_and_home("claude-code", false, None, None, Some(&home))
            .await;
        let logout = manager
            .logout_provider_cli_with_home("claude-code", Some(&home))
            .await
            .unwrap();
        assert!(logout.success);
        for (key, value) in canaries {
            std::env::remove_var(key);
            for file in [&login_log, &probe_log, &logout_log] {
                let text = std::fs::read_to_string(file).unwrap();
                if key == "CLAUDE_CONFIG_DIR" {
                    assert!(
                        text.contains(&format!(
                            "CLAUDE_CONFIG_DIR={}",
                            home.canonicalize().unwrap().join(".claude").display()
                        )),
                        "pinned Claude config dir missing in {file:?}: {text}"
                    );
                } else {
                    assert!(!text.contains(key), "{key} leaked in {file:?}: {text}");
                }
                assert!(!text.contains(value), "ambient value leaked in {file:?}");
            }
        }
        let canonical_home = home.canonicalize().unwrap();
        for file in [&login_log, &probe_log, &logout_log] {
            let text = std::fs::read_to_string(file).unwrap();
            assert!(
                text.contains(&format!("HOME={}", canonical_home.display())),
                "{text}"
            );
            assert!(text.contains(&format!(
                "XDG_CONFIG_HOME={}",
                canonical_home.join(".config").display()
            )));
            assert!(text.contains("BROWSER=true"));
            assert!(text.contains("NO_BROWSER=1"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn managed_auth_command_env_includes_augmented_user_tool_dirs() {
        static ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct EnvRestoreGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvRestoreGuard {
            fn drop(&mut self) {
                for (key, value) in self.0.drain(..) {
                    if let Some(v) = value {
                        std::env::set_var(key, v);
                    } else {
                        std::env::remove_var(key);
                    }
                }
            }
        }
        let _lock = ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _restore = EnvRestoreGuard(vec![
            ("HOME", std::env::var_os("HOME")),
            ("PATH", std::env::var_os("PATH")),
            (
                "OPENSUI_STRICT_PATH",
                std::env::var_os("OPENSUI_STRICT_PATH"),
            ),
        ]);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("host-home");
        let managed = tmp.path().join("managed-home");
        let local_bin = home.join(".local/bin");
        std::fs::create_dir_all(&local_bin).unwrap();
        std::fs::create_dir_all(&managed).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("PATH", "/usr/bin:/bin");
        std::env::remove_var("OPENSUI_STRICT_PATH");
        let env = managed_auth_command_env(&managed);
        let path_val = env.get("PATH").expect("PATH present");
        let dirs: Vec<_> = std::env::split_paths(path_val).collect();
        assert!(
            dirs.contains(&local_bin),
            "expected ~/.local/bin in managed PATH: {dirs:?}"
        );
        assert_eq!(
            env.get("HOME").map(String::as_str),
            Some(managed.to_str().unwrap())
        );
    }

    #[test]
    fn extract_callback_url_secrets_covers_query_fragment_raw_and_pkce_keys() {
        let url = "https://antigravity.google/oauth-callback?auth_code=raw%2Fcode%3D123456&authorization_code=authz_abcdef1234&code_verifier=pkce_verifier_987654#access_token=frag_access_112233&session_token=frag_session_445566&code=frag_code_778899";
        let secrets = extract_callback_url_secrets(url);
        for expected in [
            "raw%2Fcode%3D123456",
            "raw/code=123456",
            "authz_abcdef1234",
            "pkce_verifier_987654",
            "frag_access_112233",
            "frag_session_445566",
            "frag_code_778899",
        ] {
            assert!(
                secrets.contains(&expected.to_string()),
                "missing expected secret {expected} in {secrets:?}"
            );
        }
    }
}
