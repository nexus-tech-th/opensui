use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use opensui_protocol::{
    ProviderAuthMethod, ProviderAuthSessionPublic, ProviderAuthSessionStatus, ProviderAuthState,
};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use uuid::Uuid;

const SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_ACTIVE_SESSIONS: usize = 8;
const MAX_OUTPUT_LINES: usize = 64;
const MAX_OUTPUT_LINE_BYTES: usize = 2_048;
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

#[derive(Clone)]
pub struct ProviderAuthManager {
    inner: Arc<ProviderAuthManagerInner>,
}

struct ProviderAuthManagerInner {
    sessions: StdMutex<HashMap<String, AuthSessionEntry>>,
    command_overrides: StdRwLock<HashMap<String, String>>,
    client: reqwest::Client,
    ttl: Duration,
    max_active_sessions: usize,
}

struct AuthSessionEntry {
    state: Arc<AsyncMutex<AuthSessionState>>,
    pid: Arc<AtomicU32>,
}

struct AuthSessionState {
    public: ProviderAuthSessionPublic,
    stdin: Option<Arc<AsyncMutex<tokio::process::ChildStdin>>>,
    cancel_tx: Option<oneshot::Sender<ProviderAuthSessionStatus>>,
    redaction: RedactionRegistry,
    stdin_secrets: Vec<String>,
}

impl Drop for ProviderAuthManagerInner {
    fn drop(&mut self) {
        if let Ok(sessions) = self.sessions.lock() {
            for entry in sessions.values() {
                kill_process_group(entry.pid.load(AtomicOrdering::SeqCst));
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
        let client = reqwest::Client::builder()
            .timeout(PROBE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(ProviderAuthManagerInner {
                sessions: StdMutex::new(HashMap::new()),
                command_overrides: StdRwLock::new(HashMap::new()),
                client,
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
        match canonical_provider_key(provider_id) {
            "claude-code" => {
                self.probe_cli_json(
                    provider_id,
                    "claude",
                    &["auth", "status", "--json"],
                    has_vault_api_key,
                    parse_claude_probe,
                )
                .await
            }
            "codex" => {
                self.probe_cli_text(
                    provider_id,
                    "codex",
                    &["login", "status"],
                    has_vault_api_key,
                    home_file_exists(".codex/auth.json"),
                )
                .await
            }
            "devin" => {
                self.probe_cli_text(
                    provider_id,
                    "devin",
                    &["auth", "status"],
                    has_vault_api_key,
                    devin_auth_file_exists(),
                )
                .await
            }
            "opencode" => {
                self.probe_cli_text(
                    provider_id,
                    "opencode",
                    &["auth", "list"],
                    has_vault_api_key,
                    false,
                )
                .await
            }
            "gemini" => self.probe_gemini(has_vault_api_key).await,
            "local" => self.probe_local(base_url, api_key).await,
            other => self.probe_generic_acp(other, has_vault_api_key).await,
        }
    }

    pub async fn start_login_session(
        &self,
        instance_id: &str,
        provider_id: &str,
        method: ProviderAuthMethod,
        oauth_tunnel_session_id: Option<&str>,
    ) -> Result<ProviderAuthSessionPublic, ProviderAuthError> {
        if instance_id.trim().is_empty() {
            return Err(ProviderAuthError::InvalidInput(
                "instance_id must not be empty".into(),
            ));
        }
        self.sweep_expired_sessions().await;
        let spec = self.login_command_spec(provider_id, method)?;
        let active = self.active_session_count().await;
        if active >= self.inner.max_active_sessions {
            return Err(ProviderAuthError::TooManySessions);
        }

        let program = self.command_for(provider_id, spec.program);
        let mut command = Command::new(&program);
        command
            .args(&spec.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .env("BROWSER", "true")
            .env("NO_BROWSER", "1")
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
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
        let pid = Arc::new(AtomicU32::new(child.id().unwrap_or(0)));

        let now = Utc::now();
        let expires_at = now
            + chrono::Duration::from_std(self.inner.ttl)
                .unwrap_or_else(|_| chrono::Duration::minutes(10));
        let session_id = format("pas");
        let (cancel_tx, cancel_rx) = oneshot::channel();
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
            cancel_tx: Some(cancel_tx),
            redaction: RedactionRegistry::new(),
            stdin_secrets: Vec::new(),
        }));
        self.inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .insert(
                session_id.clone(),
                AuthSessionEntry {
                    state: Arc::clone(&state),
                    pid: Arc::clone(&pid),
                },
            );

        let stdout_task = tokio::spawn(read_output_lines(stdout, Arc::clone(&state)));
        let stderr_task = tokio::spawn(read_output_lines(stderr, Arc::clone(&state)));
        tokio::spawn(monitor_login_child(
            child,
            pid,
            cancel_rx,
            expires_at,
            self.inner.ttl,
            state,
            stdout_task,
            stderr_task,
        ));
        Ok(public)
    }

    pub async fn get_session(&self, session_id: &str) -> Option<ProviderAuthSessionPublic> {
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
        if input.is_empty() || input.contains(['\r', '\n']) {
            return Err(ProviderAuthError::InvalidInput(
                "stdin secret must be a single non-empty line".into(),
            ));
        }
        let entry = self
            .session_entry(session_id)
            .ok_or_else(|| ProviderAuthError::NotFound(session_id.into()))?;
        let stdin = {
            let mut state = entry.state.lock().await;
            if state.public.status.is_terminal() {
                return Err(ProviderAuthError::InvalidInput(
                    "cannot submit stdin to a terminal auth session".into(),
                ));
            }
            state.redaction.register_secret(input);
            state.stdin_secrets.push(input.to_string());
            state.stdin.clone().ok_or_else(|| {
                ProviderAuthError::InvalidInput("auth session stdin is closed".into())
            })?
        };
        let mut guard = stdin.lock().await;
        guard.write_all(input.as_bytes()).await?;
        guard.write_all(b"\n").await?;
        guard.flush().await?;
        Ok(())
    }

    pub async fn cancel_session(&self, session_id: &str) -> Result<bool, ProviderAuthError> {
        let entry = self
            .session_entry(session_id)
            .ok_or_else(|| ProviderAuthError::NotFound(session_id.into()))?;
        let mut state = entry.state.lock().await;
        if state.public.status.is_terminal() {
            return Ok(false);
        }
        state.public.status = ProviderAuthSessionStatus::Cancelled;
        if let Some(tx) = state.cancel_tx.take() {
            let _ = tx.send(ProviderAuthSessionStatus::Cancelled);
        }
        kill_process_group(entry.pid.load(AtomicOrdering::SeqCst));
        Ok(true)
    }

    pub async fn sweep_expired_sessions(&self) -> usize {
        let now = Utc::now();
        let entries = self
            .inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .iter()
            .map(|(id, entry)| (id.clone(), entry.state.clone()))
            .collect::<Vec<_>>();
        let mut expired = Vec::new();
        for (id, state) in entries {
            let mut guard = state.lock().await;
            if guard.public.expires_at <= now {
                if !guard.public.status.is_terminal() {
                    guard.public.status = ProviderAuthSessionStatus::Expired;
                    if let Some(tx) = guard.cancel_tx.take() {
                        let _ = tx.send(ProviderAuthSessionStatus::Expired);
                    }
                }
                expired.push(id);
            }
        }
        if !expired.is_empty() {
            let mut sessions = self
                .inner
                .sessions
                .lock()
                .expect("provider auth sessions lock");
            for id in &expired {
                sessions.remove(id);
            }
        }
        expired.len()
    }

    pub async fn logout_provider_cli(
        &self,
        provider_id: &str,
    ) -> Result<String, ProviderAuthError> {
        let (binary, args) = match canonical_provider_key(provider_id) {
            "claude-code" => ("claude", vec!["auth", "logout"]),
            "codex" => ("codex", vec!["logout"]),
            "devin" => ("devin", vec!["auth", "logout"]),
            "opencode" => ("opencode", vec!["auth", "logout"]),
            other => {
                return Err(ProviderAuthError::UnsupportedLogin {
                    provider: other.to_string(),
                    method: ProviderAuthMethod::CliHosted,
                })
            }
        };
        let program = self.command_for(provider_id, binary);
        if !program_contains_path_separator(&program) && !crate::providers::binary_exists(&program)
        {
            return Ok(format!("{binary} CLI is not installed; nothing to log out"));
        }
        let output = run_bounded_command(&program, &args, Duration::from_secs(10)).await;
        match output {
            Ok(out) => {
                let redactor = RedactionRegistry::new();
                let text = if out.stderr.trim().is_empty() {
                    out.stdout
                } else {
                    out.stderr
                };
                let redacted = redactor.redact_text(text.trim());
                if out.status.success() {
                    Ok(if redacted.is_empty() {
                        "logged out".into()
                    } else {
                        redacted
                    })
                } else {
                    Ok(format!(
                        "logout command exited with {:?}: {redacted}",
                        out.status.code()
                    ))
                }
            }
            Err(err) => Ok(format!("logout best-effort failed: {err}")),
        }
    }

    fn session_entry(&self, session_id: &str) -> Option<AuthSessionEntryRef> {
        self.inner
            .sessions
            .lock()
            .expect("provider auth sessions lock")
            .get(session_id)
            .map(|entry| AuthSessionEntryRef {
                state: Arc::clone(&entry.state),
                pid: Arc::clone(&entry.pid),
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
            ("claude-code", ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser) => {
                Ok(LoginCommandSpec::new("claude", ["auth", "login"], "Complete the Claude sign-in in your browser. If no browser opens, use the authorization URL shown below."))
            }
            ("codex", ProviderAuthMethod::DeviceCode) => Ok(LoginCommandSpec::new(
                "codex",
                ["login", "--device-auth"],
                "Open the verification URL and enter the device code shown below.",
            )),
            ("codex", ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser) => {
                Ok(LoginCommandSpec::new("codex", ["login"], "Complete the Codex sign-in in your browser. If no browser opens, use the authorization URL shown below."))
            }
            ("devin", ProviderAuthMethod::DeviceCode) => Ok(LoginCommandSpec::new(
                "devin",
                ["auth", "login", "--force-manual-token-flow"],
                "Open the Devin authentication page, create or copy a token, then paste it into the secure input prompt.",
            )),
            ("devin", ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser) => {
                Ok(LoginCommandSpec::new("devin", ["auth", "login"], "Complete the Devin sign-in in your browser. If no browser opens, use the authorization URL shown below."))
            }
            ("opencode", ProviderAuthMethod::CliHosted | ProviderAuthMethod::OAuthBrowser) => {
                Ok(LoginCommandSpec::new("opencode", ["auth", "login"], "Complete the OpenCode sign-in flow. If no browser opens, use the authorization URL shown below."))
            }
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
    ) -> ProviderProbeOutcome {
        let program = self.command_for(provider_id, binary);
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
        match run_bounded_command(&program, args, PROBE_TIMEOUT).await {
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
    ) -> ProviderProbeOutcome {
        self.probe_cli_json(
            provider_id,
            binary,
            args,
            has_vault_api_key,
            move |stdout, stderr| {
                let text = format!("{stdout}\n{stderr}");
                let lower = text.to_ascii_lowercase();
                let logged = (lower.contains("logged in")
                    || lower.contains("authenticated")
                    || lower.contains("active"))
                    && !lower.contains("not logged in")
                    && !lower.contains("no credentials")
                    || auth_file_present;
                (logged, extract_account_label(&text))
            },
        )
        .await
    }

    async fn probe_gemini(&self, has_vault_api_key: bool) -> ProviderProbeOutcome {
        let binary_available = crate::providers::binary_exists("gemini");
        let file_auth = home_file_exists(".gemini/oauth_creds.json")
            || home_file_exists(".gemini/google_accounts.json");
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
    ) -> ProviderProbeOutcome {
        let binary = provider_id.strip_prefix("acp:").unwrap_or(provider_id);
        let binary_available = crate::providers::binary_exists(binary);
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
        let endpoint = match crate::providers::validate_http_endpoint_url(raw) {
            Ok(v) => v,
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
        let mut request = self.inner.client.get(format!("{endpoint}/models"));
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
                    let body = response.text().await.unwrap_or_default();
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
                        if let Some(data) = json.get("data").and_then(|v| v.as_array()) {
                            outcome.discovered_models = data
                                .iter()
                                .filter_map(|item| {
                                    item.get("id").and_then(|v| v.as_str()).map(str::to_string)
                                })
                                .collect();
                        }
                    }
                    outcome.auth_state = ProviderAuthState::SignedIn;
                    outcome.account_label = Some(endpoint.clone());
                    outcome.summary = format!(
                        "local endpoint reachable; {} models discovered",
                        outcome.discovered_models.len()
                    );
                } else {
                    let body = response.text().await.unwrap_or_default();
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
    pid: Arc<AtomicU32>,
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

async fn run_bounded_command(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<ProbeCommandOutput, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("BROWSER", "true")
        .env("NO_BROWSER", "1")
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let result = tokio::time::timeout(timeout, command.output()).await;
    match result {
        Ok(Ok(output)) => Ok(ProbeCommandOutput {
            stdout: String::from_utf8_lossy(&output.stdout)
                .chars()
                .take(64_000)
                .collect(),
            stderr: String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(64_000)
                .collect(),
            status: output.status,
        }),
        Ok(Err(err)) => Err(format!("spawn failed: {err}")),
        Err(_) => Err(format!(
            "command timed out after {} seconds",
            timeout.as_secs()
        )),
    }
}

async fn read_output_lines<R>(reader: R, state: Arc<AsyncMutex<AuthSessionState>>)
where
    R: AsyncRead + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        append_output_line(&state, &line).await;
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
        redacted.truncate(MAX_OUTPUT_LINE_BYTES);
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
    pid: Arc<AtomicU32>,
    cancel_rx: oneshot::Receiver<ProviderAuthSessionStatus>,
    expires_at: DateTime<Utc>,
    ttl: Duration,
    state: Arc<AsyncMutex<AuthSessionState>>,
    stdout_task: tokio::task::JoinHandle<()>,
    stderr_task: tokio::task::JoinHandle<()>,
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
        Ended::Natural(result) => (None, Some(result)),
        Ended::Forced(status) => {
            kill_process_group(pid.load(AtomicOrdering::SeqCst));
            let _ = child.start_kill();
            let result = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            (Some(status), result.ok())
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(300), stdout_task).await;
    let _ = tokio::time::timeout(Duration::from_millis(300), stderr_task).await;
    let mut guard = state.lock().await;
    if !guard.public.status.is_terminal() {
        guard.public.status = final_status.unwrap_or_else(|| match &exit_result {
            Some(Ok(status)) if status.success() => ProviderAuthSessionStatus::Completed,
            _ => ProviderAuthSessionStatus::Failed,
        });
    }
    if guard.public.status == ProviderAuthSessionStatus::Failed && guard.public.error.is_none() {
        guard.public.error = match exit_result {
            Some(Ok(status)) => Some(format!("login command exited with status {status}")),
            Some(Err(err)) => Some(format!("login command wait failed: {err}")),
            None => Some("login command did not exit cleanly".into()),
        };
    }
    if guard.public.status == ProviderAuthSessionStatus::Expired {
        guard.public.error = Some(format!(
            "login session expired after {}",
            expires_at.to_rfc3339()
        ));
    }
    guard.public.expires_at = expires_at;
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    if pid > 0 && pid <= i32::MAX as u32 {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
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

fn home_file_exists(rel: &str) -> bool {
    std::env::var_os("HOME")
        .map(|home| std::path::Path::new(&home).join(rel).is_file())
        .unwrap_or(false)
}

fn devin_auth_file_exists() -> bool {
    [
        ".devin/auth.json",
        ".devin/credentials.json",
        ".devin/cli/auth.json",
        ".config/devin/auth.json",
        ".config/devin/credentials.json",
        ".config/devin/cli/auth.json",
    ]
    .iter()
    .any(|rel| home_file_exists(rel))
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
}
