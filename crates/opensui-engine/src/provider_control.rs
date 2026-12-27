use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use opensui_acp::{
    canonical_api_key_env_var, ProviderAuthManager, ProviderError, ProviderTurnRequest,
};
use opensui_db::DbError;
use opensui_protocol::*;
use opensui_quota::{ProbeEvidence, ProviderAccount, QuotaSnapshot};
use opensui_vault::{has_minimum_secret_entropy, RedactionRegistry, SecretScope};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const PROVIDER_KEY_TTL_DAYS: i64 = 365;
const LOGIN_START_WAIT: Duration = Duration::from_millis(800);
const LOGIN_SUBMIT_WAIT: Duration = Duration::from_millis(1500);
const LOGIN_POLL_INTERVAL: Duration = Duration::from_millis(25);

fn default_true() -> bool {
    true
}

fn deserialize_double_option_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

/// Non-secret provider-instance creation input. `api_key` is write-only: it is never
/// serialized, persisted in SQLite, logged, or returned by any control-plane API.
#[derive(Clone, Deserialize)]
pub struct CreateProviderInstanceInput {
    pub provider_id: String,
    pub display_name: String,
    #[serde(default)]
    pub auth_method: Option<ProviderAuthMethod>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env_var: Option<String>,
}

/// Provider-instance PATCH input with explicit double-option nullable fields.
#[derive(Default, Clone, Deserialize)]
pub struct UpdateProviderInstanceInput {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub auth_method: Option<ProviderAuthMethod>,
    #[serde(default, deserialize_with = "deserialize_double_option_string")]
    pub base_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option_string")]
    pub default_model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option_string")]
    pub default_reasoning_effort: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option_string")]
    pub api_key_env_var: Option<Option<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
}

#[derive(Default, Clone, Deserialize)]
pub struct ProviderLoginSubmitInput {
    #[serde(default)]
    pub callback_url: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub cancel: bool,
}

impl std::fmt::Debug for CreateProviderInstanceInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateProviderInstanceInput")
            .field("provider_id", &self.provider_id)
            .field("display_name", &self.display_name)
            .field("has_api_key", &self.api_key.is_some())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for UpdateProviderInstanceInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateProviderInstanceInput")
            .field("display_name", &self.display_name)
            .field("api_key_present", &self.api_key.is_some())
            .field("clear_api_key", &self.clear_api_key)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ProviderLoginSubmitInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderLoginSubmitInput")
            .field("has_callback_url", &self.callback_url.is_some())
            .field("has_code", &self.code.is_some())
            .field("cancel", &self.cancel)
            .finish()
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct ProviderCredentialCleanupReport {
    pub vendor_logout_attempted: bool,
    pub vendor_logout_succeeded: bool,
    pub vendor_logout_message: Option<String>,
    pub local_credentials_removed: bool,
    pub local_cleanup_error: Option<String>,
    pub vault_or_index_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderLogoutResult {
    pub instance: ProviderInstance,
    pub credential_cleanup: ProviderCredentialCleanupReport,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderDeleteResult {
    pub deleted: bool,
    pub credential_cleanup: ProviderCredentialCleanupReport,
}

#[derive(Debug, Default, Clone)]
pub struct CreateThreadExecutionOptions {
    pub project_id: Option<String>,
    pub provider: Option<String>,
    /// Outer `None` means the JSON field was omitted and legacy agent-primary inheritance
    /// applies; `Some(None)` is explicit JSON null and means no provider-instance pin.
    pub provider_instance_id: Option<Option<String>>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

/// Execution-time billing identity evidence for one concrete provider dispatch. The
/// account id is populated only from provider identity evidence verified while that
/// dispatch was being prepared; it must remain stable even if the mutable instance row
/// is re-authenticated or deleted before the provider process exits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderExecutionEvidence {
    pub provider: String,
    pub model: String,
    pub provider_instance_id: Option<String>,
    pub provider_account_id: Option<String>,
    /// Account whose reserve was evaluated for this attempt. A legacy routing
    /// choice can populate this field without establishing billing attribution.
    pub reserve_evaluation_account_id: Option<String>,
    /// Fingerprint of the exact non-secret instance row and opaque credential handle
    /// used while preparing this dispatch. It is internal execution evidence only and
    /// is never written to the usage ledger or exposed through control-plane APIs.
    pub instance_auth_generation: Option<String>,
}

/// Per-dispatch private snapshot of exact allowlisted managed credential bytes.
/// It is removed when the dispatch attempt that owns it finishes; the persistent
/// managed login root remains the deliberate write/refresh boundary.
#[derive(Debug)]
pub(crate) struct ManagedCredentialSnapshot {
    root: PathBuf,
    material_generation: String,
}

impl ManagedCredentialSnapshot {
    fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for ManagedCredentialSnapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Empty `0700` ephemeral HOME used for unauthenticated isolated probes (e.g. inbound
/// multi-machine model probes) so neither host credentials nor managed instances leak.
struct IsolatedProbeHome(PathBuf);

impl IsolatedProbeHome {
    fn create() -> EngineResult<Self> {
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let path = base.join(format!(
                "opensui-isolated-home-{}",
                uuid::Uuid::new_v4().simple()
            ));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => {
                    let canonical = path.canonicalize().unwrap_or(path);
                    return Ok(Self(canonical));
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(EngineError::Io(err)),
            }
        }
        Err(invalid("failed to allocate isolated probe HOME directory"))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for IsolatedProbeHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProviderInstanceInjection {
    pub instance: ProviderInstance,
    pub verified_account_id: Option<String>,
    pub auth_generation: String,
    pub credential_snapshot: Option<Arc<ManagedCredentialSnapshot>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReserveBlock {
    IdentityUnverified,
    MissingEvidence,
    InsideHumanReserve,
}

impl ReserveBlock {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::IdentityUnverified => "provider account identity needs verification before human reserve accounting can be applied",
            Self::MissingEvidence => "a current quota snapshot is required to protect the human quota reserve",
            Self::InsideHumanReserve => "provider account is inside the configured human quota reserve",
        }
    }
}

pub(crate) enum ReserveAccount<'a> {
    /// Configured instances and backup attempts need proven account identity.
    Exact(Option<&'a str>),
    /// Legacy primary turns retain their sticky routing candidate when it is still enabled.
    LegacyPrimary(Option<&'a str>),
}

#[derive(Default)]
pub(crate) struct ReserveAssessment {
    pub account_id: Option<String>,
    pub block: Option<ReserveBlock>,
}

impl ReserveAssessment {
    fn for_account(account: &ProviderAccount, remaining: Option<f64>) -> Self {
        let block = match remaining {
            None => Some(ReserveBlock::MissingEvidence),
            Some(pct) if pct < account.interactive_reserve_percent => {
                Some(ReserveBlock::InsideHumanReserve)
            }
            Some(_) => None,
        };
        Self {
            account_id: Some(account.id.clone()),
            block,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ProviderExecutionOutcome {
    pub provider: String,
    pub model: String,
    pub response: opensui_acp::ProviderTurnResponse,
    pub failed_over: bool,
    pub evidence: ProviderExecutionEvidence,
}

pub(crate) type ProviderExecutionEvidenceSink =
    Arc<std::sync::Mutex<Option<ProviderExecutionEvidence>>>;

pub(crate) fn load_provider_api_key_id_index(path: Option<&Path>) -> HashMap<String, String> {
    let Some(path) = path else {
        return HashMap::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str::<HashMap<String, String>>(&text).unwrap_or_default()
}

fn validate_provider_id(provider_id: &str) -> EngineResult<()> {
    let valid = !provider_id.trim().is_empty()
        && provider_id.len() <= 128
        && provider_id.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'-' | b'_' | b':' | b'.')
        })
        && provider_id
            .bytes()
            .next()
            .map(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            .unwrap_or(false);
    if valid {
        Ok(())
    } else {
        Err(EngineError::InvalidState(
            "provider_id must be 1..=128 chars of lowercase ascii letters, digits, '-', '_', ':' or '.' and start alphanumeric".into(),
        ))
    }
}

fn validate_display_name(display_name: &str) -> EngineResult<()> {
    if display_name.trim().is_empty()
        || display_name.len() > 200
        || display_name.chars().any(char::is_control)
    {
        return Err(EngineError::InvalidState(
            "provider instance display_name must be 1..=200 chars without control characters"
                .into(),
        ));
    }
    Ok(())
}

fn validate_base_url(base_url: &str) -> EngineResult<String> {
    if base_url.trim() != base_url
        || base_url.is_empty()
        || base_url.len() > 2048
        || base_url.chars().any(char::is_control)
    {
        return Err(EngineError::InvalidState(
            "provider base_url must be a compact http:// or https:// URL without control characters".into(),
        ));
    }
    let parsed = url::Url::parse(base_url).map_err(|_| {
        EngineError::InvalidState(
            "provider base_url must be a valid http:// or https:// URL".into(),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(EngineError::InvalidState(
            "provider base_url must use http:// or https:// and include a host".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::InvalidState(
            "provider base_url must not contain embedded credentials".into(),
        ));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn validate_api_key_env_var(name: &str) -> EngineResult<()> {
    let mut bytes = name.bytes();
    let valid_start = bytes
        .next()
        .map(|b| b.is_ascii_uppercase())
        .unwrap_or(false);
    let valid_rest = bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if !valid_start || !valid_rest || name.len() > 128 {
        return Err(EngineError::InvalidState(
            "provider api_key_env_var must match [A-Z][A-Z0-9_]*".into(),
        ));
    }
    if is_dangerous_env_var(name) {
        return Err(EngineError::InvalidState(format!(
            "provider api_key_env_var '{name}' is denied because it can alter process or loader behavior"
        )));
    }
    Ok(())
}

fn is_dangerous_env_var(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "PATH",
        "HOME",
        "SHELL",
        "USER",
        "RUSTFLAGS",
        "NODE_OPTIONS",
        "PYTHONPATH",
        "IFS",
        "BASH_ENV",
        "ENV",
        "CDPATH",
        "GCONV_PATH",
        "HOSTALIASES",
        "LOCALDOMAIN",
        "NLSPATH",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "LD_AUDIT",
        "LD_DEBUG",
        "LD_ORIGIN_PATH",
        "LD_PROFILE",
        "LD_USE_LOAD_BIAS",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
    ];
    EXACT.contains(&name)
        || name.starts_with("LD_")
        || name.starts_with("DYLD_")
        || name.starts_with("OPENSSL_")
}

fn binary_available(program: &str) -> bool {
    if program.contains('/') || program.contains('\\') {
        return Path::new(program).is_file();
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let executable_file = |candidate: &Path| {
            if !candidate.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                candidate
                    .metadata()
                    .map(|meta| meta.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                true
            }
        };
        let candidate = dir.join(program);
        let exact_candidate_is_executable_name =
            !cfg!(windows) || Path::new(program).extension().is_some();
        if exact_candidate_is_executable_name && executable_file(&candidate) {
            return true;
        }
        #[cfg(windows)]
        {
            let path_exts =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in path_exts.split(';').filter(|ext| !ext.trim().is_empty()) {
                let ext = ext.trim_start_matches('.');
                if executable_file(&dir.join(format!("{program}.{ext}"))) {
                    return true;
                }
            }
        }
        false
    })
}

fn provider_key_scope(instance_id: &str) -> SecretScope {
    SecretScope {
        thread_id: format!("provider_instance:{instance_id}"),
        agent_id: "system".to_string(),
        label: "api_key".to_string(),
    }
}

const MAX_SNAPSHOT_AUTH_BYTES: u64 = 256 * 1024;
const DISPATCH_HOME_PREFIX: &str = ".opensui-dispatch-";

fn sanitized_claude_json_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let parsed = serde_json::from_slice::<serde_json::Value>(raw).ok()?;
    let obj = parsed.as_object()?;
    let mut safe = serde_json::Map::new();
    for key in [
        "oauthAccount",
        "userID",
        "hasCompletedOnboarding",
        "numStartups",
    ] {
        if let Some(value) = obj.get(key) {
            safe.insert(key.to_string(), value.clone());
        }
    }
    if safe.is_empty() {
        None
    } else {
        serde_json::to_vec(&serde_json::Value::Object(safe)).ok()
    }
}

#[cfg(unix)]
fn open_managed_auth_file(root: &Path, rel: &str) -> std::io::Result<Option<std::fs::File>> {
    use rustix::fs::{open, openat, Mode, OFlags};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut fd = open(root, flags | OFlags::DIRECTORY, Mode::empty())?;
    let mut parts = Path::new(rel).iter().peekable();
    while let Some(part) = parts.next() {
        let flags = if parts.peek().is_some() {
            flags | OFlags::DIRECTORY
        } else {
            flags
        };
        fd = match openat(&fd, part, flags, Mode::empty()) {
            Ok(next) => next,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
    }
    Ok(Some(std::fs::File::from(fd)))
}

#[cfg(not(unix))]
fn open_managed_auth_file(root: &Path, rel: &str) -> std::io::Result<Option<std::fs::File>> {
    let mut path = root.to_path_buf();
    for part in Path::new(rel).iter() {
        path.push(part);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if metadata.file_type().is_symlink() {
            return Ok(None);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                // FILE_ATTRIBUTE_REPARSE_POINT
                return Ok(None);
            }
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    options.open(path).map(Some)
}

fn read_snapshot_auth_file(
    file: std::fs::File,
    sanitize_claude_json: bool,
) -> EngineResult<Option<Vec<u8>>> {
    let meta = file.metadata()?;
    if !meta.file_type().is_file() || meta.len() > MAX_SNAPSHOT_AUTH_BYTES {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Ok(None);
        }
    }
    use std::io::Read;
    let mut raw = Vec::new();
    file.take(MAX_SNAPSHOT_AUTH_BYTES + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_SNAPSHOT_AUTH_BYTES {
        return Ok(None);
    }
    Ok(if sanitize_claude_json {
        sanitized_claude_json_bytes(&raw)
    } else {
        Some(raw)
    })
}

/// Snapshot creation and retry validation fingerprint the same selected, sanitized bytes.
/// The visitor receives only the bounded contents of one accepted file at a time.
fn managed_auth_material(
    live_root: &Path,
    provider: &str,
    mut visit: impl FnMut(&str, &[u8]) -> EngineResult<()>,
) -> EngineResult<String> {
    let mut generation = blake3::Hasher::new();
    for rel in opensui_acp::providers::provider_cli_auth_files(provider) {
        let Some(file) = open_managed_auth_file(live_root, rel)? else {
            continue;
        };
        if let Some(bytes) =
            read_snapshot_auth_file(file, Path::new(rel).ends_with(".claude.json"))?
        {
            generation.update(rel.as_bytes());
            generation.update(&[0]);
            generation.update(blake3::hash(&bytes).as_bytes());
            visit(rel, &bytes)?;
        }
    }
    Ok(generation.finalize().to_hex().to_string())
}

fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::InvalidState(message.into())
}

fn validate_remote_callback_url(raw: &str) -> EngineResult<()> {
    let err = || invalid("invalid callback_url: expected a single-line http:// or https:// URL");
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(err());
    }
    let parsed = reqwest::Url::parse(raw).map_err(|_| err())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(err());
    }
    Ok(())
}

impl OrchestratorEngine {
    pub fn provider_auth_manager(&self) -> ProviderAuthManager {
        self.provider_auth.clone()
    }

    pub fn provider_catalog(&self) -> Vec<ProviderCatalogEntry> {
        let capabilities = self
            .providers()
            .list_capabilities()
            .into_iter()
            .map(|cap| (cap.provider_id.clone(), cap))
            .collect::<HashMap<_, _>>();
        let mut entries = Vec::new();
        let builtins = [
            (
                "claude-code",
                "Claude Code",
                "Anthropic Claude Code CLI with hosted OAuth or vault API-key execution",
                "claude",
                vec![
                    ProviderAuthMethod::CliHosted,
                    ProviderAuthMethod::OAuthBrowser,
                    ProviderAuthMethod::ApiKey,
                ],
                ProviderAuthMethod::CliHosted,
                Some("ANTHROPIC_API_KEY"),
                false,
                None,
                vec!["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
            ),
            (
                "codex",
                "Codex",
                "OpenAI Codex CLI with browser, device-code, or vault API-key execution",
                "codex",
                vec![
                    ProviderAuthMethod::CliHosted,
                    ProviderAuthMethod::OAuthBrowser,
                    ProviderAuthMethod::DeviceCode,
                    ProviderAuthMethod::ApiKey,
                ],
                ProviderAuthMethod::CliHosted,
                Some("OPENAI_API_KEY"),
                false,
                None,
                vec!["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra"],
            ),
            (
                "devin",
                "Devin CLI",
                "Devin CLI with browser, manual-token device flow, or vault API-key execution",
                "devin",
                vec![
                    ProviderAuthMethod::CliHosted,
                    ProviderAuthMethod::OAuthBrowser,
                    ProviderAuthMethod::DeviceCode,
                    ProviderAuthMethod::ApiKey,
                ],
                ProviderAuthMethod::CliHosted,
                Some("DEVIN_API_KEY"),
                false,
                None,
                vec!["swe-2-1-medium", "default"],
            ),
            (
                "gemini",
                "Gemini CLI",
                "Gemini CLI using host credentials or a vault API key",
                "gemini",
                vec![ProviderAuthMethod::ApiKey],
                ProviderAuthMethod::ApiKey,
                Some("GEMINI_API_KEY"),
                false,
                None,
                vec!["gemini-3-pro", "gemini-3-flash"],
            ),
            (
                "opencode",
                "OpenCode (ACP)",
                "OpenCode ACP CLI with hosted sign-in or vault API-key execution",
                "opencode",
                vec![
                    ProviderAuthMethod::CliHosted,
                    ProviderAuthMethod::OAuthBrowser,
                    ProviderAuthMethod::ApiKey,
                ],
                ProviderAuthMethod::CliHosted,
                Some("OPENCODE_API_KEY"),
                false,
                None,
                vec!["default"],
            ),
        ];

        for (
            id,
            display,
            description,
            binary,
            methods,
            default_method,
            env,
            supports_base,
            default_base,
            models,
        ) in builtins
        {
            let caps = capabilities.get(id);
            entries.push(ProviderCatalogEntry {
                provider_id: id.to_string(),
                display_name: caps
                    .map(|c| c.display_name.clone())
                    .unwrap_or_else(|| display.to_string()),
                description: description.to_string(),
                category: "built_in".to_string(),
                supported_auth_methods: methods,
                default_auth_method: default_method,
                api_key_env_var: env.map(str::to_string),
                supports_base_url: supports_base,
                default_base_url: default_base.map(str::to_string),
                models: caps
                    .map(|c| c.models.clone())
                    .unwrap_or_else(|| models.iter().map(|m| (*m).to_string()).collect()),
                binary_available: caps
                    .map(|c| c.binary_available)
                    .unwrap_or_else(|| binary_available(binary)),
                supports_resume: caps.map(|c| c.supports_resume).unwrap_or(true),
                supports_mcp: caps.map(|c| c.supports_mcp).unwrap_or(true),
            });
        }

        let local_caps = capabilities.get("local");
        entries.push(ProviderCatalogEntry {
            provider_id: "local".to_string(),
            display_name: local_caps
                .map(|c| c.display_name.clone())
                .unwrap_or_else(|| "Local LLM (Ollama / vLLM)".to_string()),
            description: "OpenAI-compatible local endpoint with optional bearer key".to_string(),
            category: "local".to_string(),
            supported_auth_methods: vec![
                ProviderAuthMethod::LocalEndpoint,
                ProviderAuthMethod::ApiKey,
            ],
            default_auth_method: ProviderAuthMethod::LocalEndpoint,
            api_key_env_var: Some("OPENAI_API_KEY".to_string()),
            supports_base_url: true,
            default_base_url: Some("http://127.0.0.1:11434/v1".to_string()),
            models: local_caps
                .map(|c| c.models.clone())
                .unwrap_or_else(|| vec!["qwen2.5-coder:32b".into(), "deepseek-r1:32b".into()]),
            binary_available: local_caps.map(|c| c.binary_available).unwrap_or_else(|| {
                binary_available("ollama") || std::env::var("OPENSUI_LOCAL_OPENAI_URL").is_ok()
            }),
            supports_resume: local_caps.map(|c| c.supports_resume).unwrap_or(false),
            supports_mcp: local_caps.map(|c| c.supports_mcp).unwrap_or(false),
        });

        for metadata in self.providers().acp_registry_metadata() {
            let caps = capabilities.get(&metadata.provider_id);
            let canonical_env =
                canonical_api_key_env_var(&metadata.provider_id).map(str::to_string);
            let (supported_auth_methods, default_auth_method) = match metadata.provider_id.as_str()
            {
                "acp:antigravity-acp" => (
                    vec![
                        ProviderAuthMethod::CliHosted,
                        ProviderAuthMethod::OAuthBrowser,
                    ],
                    ProviderAuthMethod::CliHosted,
                ),
                "acp:claude-acp" | "acp:opencode" | "acp:gemini" => (
                    vec![
                        ProviderAuthMethod::CliHosted,
                        ProviderAuthMethod::OAuthBrowser,
                        ProviderAuthMethod::ApiKey,
                    ],
                    ProviderAuthMethod::CliHosted,
                ),
                "acp:codex-acp" => (
                    vec![
                        ProviderAuthMethod::CliHosted,
                        ProviderAuthMethod::OAuthBrowser,
                        ProviderAuthMethod::DeviceCode,
                        ProviderAuthMethod::ApiKey,
                    ],
                    ProviderAuthMethod::CliHosted,
                ),
                _ => {
                    let mut methods = vec![ProviderAuthMethod::CliHosted];
                    if canonical_env.is_some() {
                        methods.push(ProviderAuthMethod::ApiKey);
                    }
                    (methods, ProviderAuthMethod::CliHosted)
                }
            };
            entries.push(ProviderCatalogEntry {
                provider_id: metadata.provider_id.clone(),
                display_name: metadata.display_name.clone(),
                description: metadata.description.clone(),
                category: "acp_registry".to_string(),
                supported_auth_methods,
                default_auth_method,
                api_key_env_var: canonical_env,
                supports_base_url: false,
                default_base_url: None,
                models: caps
                    .map(|c| c.models.clone())
                    .unwrap_or_else(|| vec!["default".to_string()]),
                binary_available: caps
                    .map(|c| c.binary_available)
                    .unwrap_or(metadata.installed),
                supports_resume: caps.map(|c| c.supports_resume).unwrap_or(true),
                supports_mcp: caps.map(|c| c.supports_mcp).unwrap_or(true),
            });
        }
        entries.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
        entries.dedup_by(|a, b| a.provider_id == b.provider_id);
        entries
    }

    pub async fn list_provider_instances(
        &self,
    ) -> EngineResult<(Vec<ProviderInstance>, Vec<ProviderCatalogEntry>)> {
        Ok((
            self.db().list_provider_instances().await?,
            self.provider_catalog(),
        ))
    }

    fn catalog_entry(&self, provider_id: &str) -> Option<ProviderCatalogEntry> {
        self.provider_catalog()
            .into_iter()
            .find(|entry| entry.provider_id == provider_id)
    }

    fn managed_hosted_auth_method(method: ProviderAuthMethod) -> bool {
        matches!(
            method,
            ProviderAuthMethod::CliHosted
                | ProviderAuthMethod::OAuthBrowser
                | ProviderAuthMethod::DeviceCode
        )
    }

    fn auth_method_uses_api_key(method: ProviderAuthMethod) -> bool {
        matches!(
            method,
            ProviderAuthMethod::ApiKey | ProviderAuthMethod::LocalEndpoint
        )
    }

    fn validate_auth_method_for_provider(
        &self,
        provider_id: &str,
        method: ProviderAuthMethod,
    ) -> EngineResult<()> {
        let Some(entry) = self.catalog_entry(provider_id) else {
            return Err(invalid(format!(
                "provider '{provider_id}' is not present in the provider catalog"
            )));
        };
        if !entry.supported_auth_methods.contains(&method) {
            return Err(invalid(format!(
                "auth method '{}' is not supported by provider '{}'; supported methods: {}",
                method.as_str(),
                provider_id,
                entry
                    .supported_auth_methods
                    .iter()
                    .map(ProviderAuthMethod::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        Ok(())
    }

    fn validate_instance_id_for_credential_root(instance_id: &str) -> EngineResult<()> {
        let valid = !instance_id.is_empty()
            && instance_id.len() <= 96
            && instance_id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'));
        if valid {
            Ok(())
        } else {
            Err(invalid(
                "provider instance id is not safe for an isolated credential root",
            ))
        }
    }

    /// Return the exact private persistent HOME for an explicitly managed hosted identity.
    /// The root is outside git worktrees, mode 0700, and is never the workstation HOME.
    fn ensure_managed_credential_home(&self, instance_id: &str) -> EngineResult<PathBuf> {
        Self::validate_instance_id_for_credential_root(instance_id)?;
        let root = self.ensure_provider_credential_base()?.join(instance_id);
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&root)?;
        if let Ok(meta) = std::fs::symlink_metadata(&root) {
            if !meta.file_type().is_dir() {
                return Err(invalid(
                    "managed provider credential root is not a real directory",
                ));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        }
        for sub in [".config", ".local/share", ".local/state", ".cache", ".tmp"] {
            std::fs::create_dir_all(root.join(sub))?;
        }
        root.canonicalize().map_err(EngineError::Io)
    }

    fn provider_credential_lock(&self, instance_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .provider_credential_locks
            .lock()
            .expect("provider credential locks");
        if let Some(lock) = locks.get(instance_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(instance_id.to_owned(), Arc::downgrade(&lock));
        lock
    }

    async fn lock_provider_credentials(
        &self,
        instance_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.provider_credential_lock(instance_id)
            .lock_owned()
            .await
    }

    fn ensure_provider_credential_base(&self) -> EngineResult<PathBuf> {
        let base = &self.provider_credential_root;
        std::fs::create_dir_all(base)?;
        let meta = std::fs::symlink_metadata(base)?;
        if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
            return Err(invalid(
                "managed provider credential base is not a real directory",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(base, std::fs::Permissions::from_mode(0o700))?;
        }
        base.canonicalize().map_err(EngineError::Io)
    }

    /// Called by the daemon after acquiring its exclusive data-directory lock and
    /// before accepting any turns. Only dispatch copies can have this reserved name.
    pub fn remove_abandoned_provider_dispatch_homes(&self) -> EngineResult<()> {
        let base = &self.provider_credential_root;
        match std::fs::symlink_metadata(base) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
            Ok(meta) if !meta.is_dir() => {
                return Err(invalid("invalid provider credential directory"))
            }
            Ok(_) => {}
        }
        for entry in std::fs::read_dir(base)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((instance_id, suffix)) = name
                .to_str()
                .and_then(|name| name.strip_prefix(DISPATCH_HOME_PREFIX))
                .and_then(|rest| rest.rsplit_once('-'))
            else {
                continue;
            };
            if Self::validate_instance_id_for_credential_root(instance_id).is_ok()
                && suffix.len() == 32
                && uuid::Uuid::parse_str(suffix).is_ok()
                && entry.file_type()?.is_dir()
            {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// Remove the exact per-instance child after first moving it to a unique sibling
    /// quarantine name. The rename makes cleanup robust against concurrent path replacement:
    /// even if a new root appears immediately, deletion continues to target the original
    /// directory object rather than a re-created or attacker-substituted path. Symlink roots
    /// are unlinked as links and are never followed.
    fn remove_managed_credential_home_locked(&self, instance_id: &str) -> EngineResult<bool> {
        Self::validate_instance_id_for_credential_root(instance_id)?;
        let base = self.ensure_provider_credential_base()?;
        let root = base.join(instance_id);
        let meta = match std::fs::symlink_metadata(&root) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(EngineError::Io(err)),
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            std::fs::remove_file(&root)?;
            return Ok(true);
        }
        let quarantine = base.join(format!(
            ".opensui-removing-{}-{}",
            instance_id,
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::rename(&root, &quarantine)?;
        std::fs::remove_dir_all(&quarantine)?;
        Ok(true)
    }

    async fn instance_has_active_auth_session(&self, instance_id: &str) -> bool {
        let sessions = self
            .provider_auth_sessions
            .lock()
            .expect("provider auth session index lock")
            .get(instance_id)
            .map(|sessions| sessions.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        for session_id in sessions {
            if let Some(session) = self.provider_auth.get_session(&session_id).await {
                if !session.status.is_terminal() {
                    return true;
                }
            }
        }
        false
    }

    /// Stage exact allowlisted credential bytes for one dispatch attempt. The caller
    /// must hold the instance credential lock; that lock is the read lease which keeps
    /// a new managed login from starting during copying. An already-running async login
    /// is a conflicting writer, so copying refuses instead of assembling a mixed home.
    async fn stage_managed_credential_snapshot_locked(
        &self,
        instance: &ProviderInstance,
        redaction: &RedactionRegistry,
    ) -> EngineResult<Option<Arc<ManagedCredentialSnapshot>>> {
        if !Self::managed_hosted_auth_method(instance.auth_method) {
            return Ok(None);
        }
        if self.instance_has_active_auth_session(&instance.id).await {
            return Err(EngineError::Conflict(
                "provider login is still updating managed credentials; retry after the login finishes".into(),
            ));
        }
        let live_root = self.ensure_managed_credential_home(&instance.id)?;
        let base = self.ensure_provider_credential_base()?;
        let root = base.join(format!(
            "{DISPATCH_HOME_PREFIX}{}-{}",
            instance.id,
            uuid::Uuid::new_v4().simple()
        ));
        #[cfg(unix)]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&root)?;
        let mut snapshot = ManagedCredentialSnapshot {
            root,
            material_generation: String::new(),
        };
        let root = snapshot.root();
        if root.canonicalize()? != root {
            return Err(invalid("managed credential snapshot path changed"));
        }
        for sub in [".config", ".local/share", ".local/state", ".cache", ".tmp"] {
            std::fs::create_dir_all(root.join(sub))?;
        }
        snapshot.material_generation =
            managed_auth_material(&live_root, &instance.provider_id, |rel, bytes| {
                use std::io::Write;
                let destination = root.join(rel);
                if let Some(parent) = destination.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                opensui_acp::providers::register_auth_file_secrets(bytes, redaction);
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                options.open(destination)?.write_all(bytes)?;
                Ok(())
            })?;
        Ok(Some(Arc::new(snapshot)))
    }

    fn persist_provider_api_key_ids(&self) -> EngineResult<()> {
        let Some(path) = &self.provider_api_key_index_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let guard = self
            .provider_api_key_ids
            .read()
            .expect("provider api key id lock");
        let body = serde_json::to_string(&*guard)?;
        drop(guard);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn set_provider_api_key_id(&self, instance_id: &str, secret_id: &str) -> EngineResult<()> {
        let previous = self
            .provider_api_key_ids
            .write()
            .expect("provider api key id lock")
            .insert(instance_id.to_string(), secret_id.to_string());
        if let Err(err) = self.persist_provider_api_key_ids() {
            // The replacement ciphertext is dropped by the caller on this error path.
            // Restore the prior in-memory handle so a failed rotation cannot strand the
            // still-valid old vault entry behind an opaque ID that only exists on disk.
            let mut guard = self
                .provider_api_key_ids
                .write()
                .expect("provider api key id lock");
            if guard.get(instance_id).map(String::as_str) == Some(secret_id) {
                if let Some(previous) = previous {
                    guard.insert(instance_id.to_string(), previous);
                } else {
                    guard.remove(instance_id);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    fn clear_provider_api_key_id(&self, instance_id: &str) -> EngineResult<Option<String>> {
        let removed = self
            .provider_api_key_ids
            .write()
            .expect("provider api key id lock")
            .remove(instance_id);
        self.persist_provider_api_key_ids()?;
        Ok(removed)
    }

    fn provider_api_key_id(&self, instance_id: &str) -> Option<String> {
        self.provider_api_key_ids
            .read()
            .expect("provider api key id lock")
            .get(instance_id)
            .cloned()
    }

    /// Fingerprint the exact auth/execution-relevant instance state and the opaque
    /// vault handle (never the key plaintext). Volatile probe timestamps and display
    /// metadata are deliberately excluded; rotating a key, changing the account label,
    /// endpoint, auth method/state, enablement, or default binding must produce a
    /// different generation even if wall-clock row timestamps collide.
    fn provider_instance_auth_generation(
        &self,
        instance: &ProviderInstance,
        files: Option<&str>,
    ) -> String {
        let key_handle = instance
            .has_api_key
            .then(|| self.provider_api_key_id(&instance.id))
            .flatten();
        let material = json!([
            "opensui-provider-instance-auth-v1",
            instance.id.as_str(),
            instance.provider_id.as_str(),
            instance.auth_method.as_str(),
            instance.auth_state.as_str(),
            instance.account_label.as_deref(),
            instance.base_url.as_deref(),
            instance.enabled,
            instance.is_default,
            instance.has_api_key,
            instance.api_key_env_var.as_deref(),
            instance.created_at.to_rfc3339(),
            key_handle.as_deref(),
            files,
        ]);
        blake3::hash(material.to_string().as_bytes())
            .to_hex()
            .to_string()
    }

    /// Re-check an exact credential generation immediately before reusing injected
    /// material for a native session-expiry retry. The per-instance lock is held only
    /// while reading instance metadata and its bounded allowlisted credential files.
    pub(crate) async fn provider_instance_auth_generation_matches(
        &self,
        instance_id: &str,
        expected_generation: &str,
    ) -> EngineResult<bool> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let instance = match self.db().get_provider_instance(instance_id).await {
            Ok(instance) => instance,
            Err(DbError::NotFound(_)) => return Ok(false),
            Err(err) => return Err(EngineError::Db(err)),
        };
        let files = if Self::managed_hosted_auth_method(instance.auth_method) {
            if self.instance_has_active_auth_session(instance_id).await {
                return Ok(false);
            }
            Self::validate_instance_id_for_credential_root(instance_id)?;
            let root = self.provider_credential_root.join(instance_id);
            match std::fs::symlink_metadata(&root) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Ok(false),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(err) => return Err(err.into()),
            }
            Some(managed_auth_material(
                &root,
                &instance.provider_id,
                |_, _| Ok(()),
            )?)
        } else {
            None
        };
        Ok(
            self.provider_instance_auth_generation(&instance, files.as_deref())
                == expected_generation,
        )
    }

    async fn store_provider_api_key(
        &self,
        instance_id: &str,
        api_key: &str,
    ) -> EngineResult<String> {
        if !has_minimum_secret_entropy(api_key) {
            return Err(invalid(
                "provider API key must contain at least 6 non-whitespace characters and at most 16 KiB",
            ));
        }
        let secret_ref = self
            .store_secret_recoverable(
                provider_key_scope(instance_id),
                api_key,
                chrono::Duration::days(PROVIDER_KEY_TTL_DAYS),
                false,
            )
            .await?;
        if let Err(err) = self.set_provider_api_key_id(instance_id, &secret_ref.id) {
            let _ = self.vault().drop_secret(&secret_ref.id);
            return Err(err);
        }
        Ok(secret_ref.id)
    }

    fn redeem_provider_api_key(&self, instance: &ProviderInstance) -> EngineResult<String> {
        let Some(secret_id) = self.provider_api_key_id(&instance.id) else {
            return Err(invalid(format!(
                "provider instance '{}' is marked has_api_key but its vault handle is missing",
                instance.id
            )));
        };
        let scope = provider_key_scope(&instance.id);
        self.vault()
            .resolve_secret_by_id_for_scope(&secret_id, &scope.thread_id, &scope.agent_id)
            .map_err(|err| {
                invalid(format!(
                    "provider instance '{}' API key could not be redeemed from the vault: {err}",
                    instance.id
                ))
            })
    }

    fn drop_provider_api_key(&self, instance_id: &str) -> EngineResult<()> {
        // Durable non-secret state has already been committed by the caller. Drop the
        // ciphertext even if the non-secret opaque-ID index cannot be rewritten; failing
        // closed with an orphan handle is safer than retaining redeemable key material.
        if let Some(id) = self.provider_api_key_id(instance_id) {
            let _ = self.vault().drop_secret(&id);
        }
        self.clear_provider_api_key_id(instance_id)?;
        Ok(())
    }

    async fn audit_provider_instance(
        &self,
        action: &str,
        instance_id: &str,
        payload: serde_json::Value,
    ) {
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                action,
                Some("provider_instance"),
                Some(instance_id),
                None,
                None,
                payload,
            )
            .await;
    }

    pub async fn create_provider_instance(
        &self,
        input: CreateProviderInstanceInput,
    ) -> EngineResult<ProviderInstance> {
        validate_provider_id(&input.provider_id)?;
        validate_display_name(&input.display_name)?;
        if self.catalog_entry(&input.provider_id).is_none() {
            return Err(invalid(format!(
                "provider '{}' is not present in the provider catalog",
                input.provider_id
            )));
        }
        let base_url = input
            .base_url
            .as_deref()
            .map(validate_base_url)
            .transpose()?;
        let catalog_for_validation = self
            .catalog_entry(&input.provider_id)
            .expect("catalog checked above");
        if base_url.is_some() && !catalog_for_validation.supports_base_url {
            return Err(invalid(format!(
                "provider '{}' does not support custom base_url",
                input.provider_id
            )));
        }
        if let Some(name) = input.api_key_env_var.as_deref() {
            validate_api_key_env_var(name)?;
        }
        if let Some(key) = input.api_key.as_deref() {
            if !has_minimum_secret_entropy(key) {
                return Err(invalid(
                    "provider API key must contain at least 6 non-whitespace characters and at most 16 KiB",
                ));
            }
        }
        let catalog = self
            .catalog_entry(&input.provider_id)
            .expect("catalog checked above");
        let auth_method = if input.auth_method.is_none() && input.api_key.is_some() {
            // A supplied key is authoritative user intent. Infer api_key instead of the
            // historical CLI-hosted default, which previously stored the key but never used it.
            ProviderAuthMethod::ApiKey
        } else {
            input.auth_method.unwrap_or(catalog.default_auth_method)
        };
        self.validate_auth_method_for_provider(&input.provider_id, auth_method)?;
        if input.api_key.is_some() && !Self::auth_method_uses_api_key(auth_method) {
            return Err(invalid(
                "api_key was supplied for an auth method that cannot use it; choose api_key/local_endpoint or omit the key",
            ));
        }
        let now = Utc::now();
        let instance = ProviderInstance {
            id: format!("pinst_{}", uuid::Uuid::new_v4().simple()),
            provider_id: input.provider_id.clone(),
            display_name: input.display_name.trim().to_string(),
            auth_method,
            auth_state: ProviderAuthState::SignedOut,
            account_label: None,
            base_url,
            default_model: input.default_model.filter(|v| !v.trim().is_empty()),
            default_reasoning_effort: input
                .default_reasoning_effort
                .filter(|v| !v.trim().is_empty()),
            enabled: input.enabled,
            is_default: input.is_default,
            has_api_key: input.api_key.is_some(),
            api_key_env_var: input.api_key_env_var,
            last_checked_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        let created = self.db().create_provider_instance(&instance).await?;
        if let Some(api_key) = input.api_key.as_deref() {
            if let Err(err) = self.store_provider_api_key(&created.id, api_key).await {
                let _ = self.db().delete_provider_instance(&created.id).await;
                return Err(err);
            }
        }
        self.audit_provider_instance(
            "provider_instance.create",
            &created.id,
            json!({
                "provider_id": created.provider_id,
                "display_name": created.display_name,
                "auth_method": created.auth_method.as_str(),
                "enabled": created.enabled,
                "is_default": created.is_default,
                "has_api_key": created.has_api_key,
                "base_url_configured": created.base_url.is_some(),
            }),
        )
        .await;
        Ok(created)
    }

    pub async fn update_provider_instance(
        &self,
        instance_id: &str,
        input: UpdateProviderInstanceInput,
    ) -> EngineResult<ProviderInstance> {
        if input.api_key.is_some() && input.clear_api_key {
            return Err(invalid("api_key and clear_api_key cannot be used together"));
        }
        let _guard = self.lock_provider_credentials(instance_id).await;
        let current = self.db().get_provider_instance(instance_id).await?;
        let mut next = current.clone();
        if let Some(display_name) = input.display_name {
            validate_display_name(&display_name)?;
            next.display_name = display_name.trim().to_string();
        }
        if let Some(method) = input.auth_method {
            self.validate_auth_method_for_provider(&next.provider_id, method)?;
            next.auth_method = method;
        }
        if input.api_key.is_some() && !Self::auth_method_uses_api_key(next.auth_method) {
            return Err(invalid(
                "api_key was supplied for an auth method that cannot use it; choose api_key/local_endpoint or omit the key",
            ));
        }
        if input.auth_method.is_some()
            && !Self::auth_method_uses_api_key(next.auth_method)
            && next.has_api_key
            && input.api_key.is_none()
            && !input.clear_api_key
        {
            return Err(invalid(
                "changing to a non-key auth method would retain unused vault key material; pass clear_api_key=true explicitly",
            ));
        }
        if let Some(value) = input.base_url {
            next.base_url = value.as_deref().map(validate_base_url).transpose()?;
            if next.base_url.is_some()
                && !self
                    .catalog_entry(&next.provider_id)
                    .map(|entry| entry.supports_base_url)
                    .unwrap_or(false)
            {
                return Err(invalid(format!(
                    "provider '{}' does not support custom base_url",
                    next.provider_id
                )));
            }
        }
        if let Some(value) = input.default_model {
            next.default_model = value.filter(|v| !v.trim().is_empty());
        }
        if let Some(value) = input.default_reasoning_effort {
            next.default_reasoning_effort = value.filter(|v| !v.trim().is_empty());
        }
        if let Some(value) = input.api_key_env_var {
            if let Some(name) = value.as_deref() {
                validate_api_key_env_var(name)?;
            }
            next.api_key_env_var = value;
        }
        if let Some(enabled) = input.enabled {
            next.enabled = enabled;
        }
        if let Some(is_default) = input.is_default {
            next.is_default = is_default;
        }
        if let Some(key) = input.api_key.as_deref() {
            if !has_minimum_secret_entropy(key) {
                return Err(invalid(
                    "provider API key must contain at least 6 non-whitespace characters and at most 16 KiB",
                ));
            }
            next.has_api_key = true;
        }
        if input.clear_api_key {
            next.has_api_key = false;
        }
        next.updated_at = Utc::now();

        // DB state is committed before any vault deletion/rotation. If storing the
        // replacement key fails, the full prior row is restored before returning.
        let updated = self.db().update_provider_instance(&next).await?;
        if let Some(api_key) = input.api_key.as_deref() {
            // Capture the prior ciphertext handle before storing: successful storage
            // immediately replaces the write-only index entry with the new handle.
            let previous_secret_id = self.provider_api_key_id(instance_id);
            match self.store_provider_api_key(instance_id, api_key).await {
                Ok(new_id) => {
                    if let Some(old_id) = previous_secret_id {
                        if old_id != new_id {
                            let _ = self.vault().drop_secret(&old_id);
                        }
                    }
                }
                Err(err) => {
                    let _ = self.db().update_provider_instance(&current).await;
                    return Err(err);
                }
            }
        } else if input.clear_api_key {
            self.drop_provider_api_key(instance_id)?;
        }
        self.audit_provider_instance(
            "provider_instance.update",
            instance_id,
            json!({
                "provider_id": updated.provider_id,
                "enabled": updated.enabled,
                "is_default": updated.is_default,
                "has_api_key": updated.has_api_key,
                "api_key_rotated": input.api_key.is_some(),
                "api_key_cleared": input.clear_api_key,
                "base_url_configured": updated.base_url.is_some(),
            }),
        )
        .await;
        Ok(updated)
    }

    fn track_provider_auth_session(&self, instance_id: &str, session_id: &str) {
        self.provider_auth_sessions
            .lock()
            .expect("provider auth session index lock")
            .entry(instance_id.to_string())
            .or_default()
            .insert(session_id.to_string());
    }

    async fn cancel_provider_auth_sessions(&self, instance_id: &str) {
        let sessions = self
            .provider_auth_sessions
            .lock()
            .expect("provider auth session index lock")
            .remove(instance_id)
            .unwrap_or_default();
        for session_id in sessions {
            let _ = self.provider_auth.cancel_session(&session_id).await;
        }
    }

    /// Best-effort vendor revocation followed by mandatory exact-instance local cleanup.
    /// The vendor result is only evidence about the remote side; local credential material
    /// is removed even when the vendor CLI is missing, exits nonzero, or cannot be spawned.
    async fn revoke_and_remove_managed_credentials_locked(
        &self,
        instance: &ProviderInstance,
    ) -> ProviderCredentialCleanupReport {
        let mut report = ProviderCredentialCleanupReport::default();
        // Validation failure (for example a symlink substituted for the exact instance root)
        // must not prevent unlinking that exact child. Vendor revocation runs only when a
        // real managed home can be established; local cleanup is attempted unconditionally.
        if let Ok(credential_home) = self.ensure_managed_credential_home(&instance.id) {
            if Self::managed_hosted_auth_method(instance.auth_method) {
                let program_override = self
                    .resolve_installed_acp_auth_program(&instance.provider_id, false)
                    .await
                    .ok()
                    .flatten();
                match self
                    .provider_auth
                    .logout_provider_cli_with_home_and_program(
                        &instance.provider_id,
                        Some(credential_home.as_path()),
                        program_override.as_deref(),
                    )
                    .await
                {
                    Ok(outcome) => {
                        report.vendor_logout_attempted = outcome.attempted;
                        report.vendor_logout_succeeded = outcome.success;
                        report.vendor_logout_message = Some(outcome.message);
                    }
                    Err(err) => {
                        report.vendor_logout_attempted = true;
                        report.vendor_logout_succeeded = false;
                        report.vendor_logout_message = Some(err.to_string());
                    }
                }
            }
        }
        match self.remove_managed_credential_home_locked(&instance.id) {
            Ok(removed) => report.local_credentials_removed = removed,
            Err(err) => report.local_cleanup_error = Some(err.to_string()),
        }
        report
    }

    pub async fn delete_provider_instance_with_report(
        &self,
        instance_id: &str,
    ) -> EngineResult<ProviderDeleteResult> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let instance = self.db().get_provider_instance(instance_id).await?;
        self.cancel_provider_auth_sessions(instance_id).await;
        let deleted = self.db().delete_provider_instance(instance_id).await?;
        let mut credential_cleanup = ProviderCredentialCleanupReport::default();
        if deleted {
            // Local revocation is intentionally performed before vault/index mutation. A
            // vault write failure can therefore never strand reusable CLI credential files.
            credential_cleanup = self
                .revoke_and_remove_managed_credentials_locked(&instance)
                .await;
            if let Err(err) = self.drop_provider_api_key(instance_id) {
                credential_cleanup.vault_or_index_error = Some(err.to_string());
            }
            self.audit_provider_instance(
                "provider_instance.delete",
                instance_id,
                json!({
                    "deleted": true,
                    "vendor_logout_succeeded": credential_cleanup.vendor_logout_succeeded,
                    "local_credentials_removed": credential_cleanup.local_credentials_removed,
                }),
            )
            .await;
        }
        Ok(ProviderDeleteResult {
            deleted,
            credential_cleanup,
        })
    }

    pub async fn delete_provider_instance(&self, instance_id: &str) -> EngineResult<bool> {
        Ok(self
            .delete_provider_instance_with_report(instance_id)
            .await?
            .deleted)
    }

    async fn resolve_installed_acp_auth_program(
        &self,
        provider_id: &str,
        fail_if_missing: bool,
    ) -> EngineResult<Option<PathBuf>> {
        let agent_id = match provider_id {
            "acp:antigravity-acp" => "antigravity-acp",
            "acp:opencode" => "opencode",
            _ => return Ok(None),
        };
        let Some(manager) = self.acp_registry() else {
            return Ok(None);
        };
        let display_name = self
            .catalog_entry(provider_id)
            .map(|entry| entry.display_name)
            .unwrap_or_else(|| agent_id.to_string());
        let agent_id_owned = agent_id.to_string();
        let launch_result = tokio::task::spawn_blocking(move || {
            let launch = manager.installed_launch(&agent_id_owned)?;
            if matches!(
                launch.distribution_kind,
                opensui_acp::AcpDistributionKind::Binary
                    | opensui_acp::AcpDistributionKind::Override
            ) {
                if let Err(reason) = opensui_acp::verify_launch_integrity(&launch) {
                    return Ok(Err(reason));
                }
                Ok(Ok(Some(PathBuf::from(launch.program))))
            } else {
                Ok(Ok(None))
            }
        })
        .await
        .map_err(|err| invalid(format!("ACP binary lookup task failed: {err}")))?;
        match launch_result {
            Ok(Ok(program)) => Ok(program),
            Ok(Err(reason)) => Err(invalid(format!(
                "Installed ACP binary for '{display_name}' failed integrity validation: {reason}"
            ))),
            Err(opensui_acp::AcpRegistryError::NotInstalled(_)) => {
                if fail_if_missing && provider_id == "acp:antigravity-acp" {
                    Err(invalid(format!(
                        "Install {display_name} first before signing in"
                    )))
                } else {
                    Ok(None)
                }
            }
            Err(err) => Err(invalid(format!(
                "Installed ACP binary for '{display_name}' failed integrity validation: {err}"
            ))),
        }
    }

    pub async fn probe_provider_models_with_credentials(
        &self,
        provider_id: &str,
        provider_instance_id: Option<&str>,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        allow_credential_fallback: bool,
    ) -> EngineResult<opensui_acp::ProviderModelProbeResult> {
        let adapter = self
            .providers()
            .get(provider_id)
            .map_err(EngineError::Provider)?;
        let requested_instance_id = provider_instance_id
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if !allow_credential_fallback && requested_instance_id.is_some() {
            return Err(invalid(
                "provider_instance_id is not permitted when credential fallback is disabled",
            ));
        }

        let ephemeral_redaction = self.redaction().fork_ephemeral();
        let mut result = if !allow_credential_fallback {
            // Inbound multi-machine probes must never inherit managed instances, host HOME
            // credentials, global model caches, or trigger binary installation.
            let isolated_home = IsolatedProbeHome::create()?;
            adapter
                .probe_models_isolated(cwd, refresh, isolated_home.path(), &ephemeral_redaction)
                .await
                .map_err(EngineError::Provider)?
        } else {
            let target_instance = if let Some(instance_id) = requested_instance_id {
                let instance = self.db().get_provider_instance(instance_id).await?;
                if instance.provider_id != provider_id {
                    return Err(invalid(format!(
                        "invalid provider_instance_id '{instance_id}': belongs to provider '{}', expected '{provider_id}'",
                        instance.provider_id
                    )));
                }
                if !instance.enabled {
                    return Err(invalid(format!(
                        "invalid provider_instance_id '{instance_id}': provider instance '{}' is disabled",
                        instance.display_name
                    )));
                }
                Some(instance)
            } else {
                let default = self
                    .db()
                    .find_default_provider_instance(provider_id)
                    .await?
                    .filter(|instance| {
                        instance.enabled && instance.auth_state == ProviderAuthState::SignedIn
                    });
                if default.is_some() {
                    default
                } else {
                    self.db()
                        .list_provider_instances()
                        .await?
                        .into_iter()
                        .find(|instance| {
                            instance.provider_id == provider_id
                                && instance.enabled
                                && instance.auth_state == ProviderAuthState::SignedIn
                        })
                }
            };

            let snapshot = if let Some(instance) = target_instance.as_ref() {
                if Self::managed_hosted_auth_method(instance.auth_method) {
                    let _guard = self.lock_provider_credentials(&instance.id).await;
                    match self
                        .stage_managed_credential_snapshot_locked(instance, &ephemeral_redaction)
                        .await
                    {
                        Ok(snap) => snap,
                        Err(EngineError::Conflict(_)) if requested_instance_id.is_none() => None,
                        Err(err) => return Err(err),
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let out = adapter
                .probe_models_with_home(
                    cwd,
                    refresh,
                    install_if_missing,
                    snapshot.as_ref().map(|snap| snap.root()),
                    &ephemeral_redaction,
                )
                .await
                .map_err(EngineError::Provider)?;
            drop(snapshot);
            out
        };

        if let Some(warning) = result.warning.take() {
            result.warning = Some(ephemeral_redaction.redact_text(&warning));
        }
        let mut seen_models = std::collections::HashSet::new();
        result.models = result
            .models
            .into_iter()
            .filter_map(|id| {
                let trimmed = id.trim();
                if trimmed.is_empty()
                    || trimmed.chars().count() > 128
                    || trimmed.chars().any(char::is_control)
                    || ephemeral_redaction.redact_text(trimmed) != trimmed
                {
                    return None;
                }
                let safe = trimmed.to_string();
                seen_models.insert(safe.clone()).then_some(safe)
            })
            .collect();
        let mut seen_details = std::collections::HashSet::new();
        result.model_details = result
            .model_details
            .into_iter()
            .filter_map(|mut detail| {
                let trimmed = detail.id.trim();
                if trimmed.is_empty()
                    || trimmed.chars().count() > 128
                    || trimmed.chars().any(char::is_control)
                    || ephemeral_redaction.redact_text(trimmed) != trimmed
                {
                    return None;
                }
                let safe_id = trimmed.to_string();
                if !seen_details.insert(safe_id.clone()) {
                    return None;
                }
                detail.id = safe_id;
                detail.name = detail
                    .name
                    .take()
                    .map(|s| ephemeral_redaction.redact_text(&s))
                    .filter(|s| !s.trim().is_empty());
                detail.description = detail
                    .description
                    .take()
                    .map(|s| ephemeral_redaction.redact_text(&s))
                    .filter(|s| !s.trim().is_empty());
                Some(detail)
            })
            .collect();
        Ok(result)
    }

    pub async fn probe_provider_instance(
        &self,
        instance_id: &str,
    ) -> EngineResult<(ProviderInstance, Vec<String>, bool, String)> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let instance = self.db().get_provider_instance(instance_id).await?;
        self.probe_provider_instance_locked(instance).await
    }

    async fn probe_provider_instance_locked(
        &self,
        instance: ProviderInstance,
    ) -> EngineResult<(ProviderInstance, Vec<String>, bool, String)> {
        let instance_id = instance.id.as_str();
        let method_uses_api_key = matches!(
            instance.auth_method,
            ProviderAuthMethod::ApiKey | ProviderAuthMethod::LocalEndpoint
        );
        let vault_key_usable = method_uses_api_key
            && instance.has_api_key
            && self.redeem_provider_api_key(&instance).is_ok();
        let api_key = if instance.provider_id == "local" && vault_key_usable {
            Some(self.redeem_provider_api_key(&instance)?)
        } else {
            None
        };
        let credential_home = if Self::managed_hosted_auth_method(instance.auth_method) {
            Some(self.ensure_managed_credential_home(instance_id)?)
        } else {
            None
        };
        let program_override = self
            .resolve_installed_acp_auth_program(&instance.provider_id, false)
            .await?;
        let mut outcome = self
            .provider_auth
            .probe_provider_with_home_and_program(
                &instance.provider_id,
                vault_key_usable,
                instance.base_url.as_deref(),
                api_key.as_deref(),
                credential_home.as_deref(),
                program_override.as_deref(),
            )
            .await;
        if instance.auth_method == ProviderAuthMethod::ApiKey {
            // API-key execution never falls back to host CLI credentials, so the probe
            // must describe only the vault-backed credential even when a host CLI is
            // independently signed in on the operator machine.
            if vault_key_usable {
                outcome.auth_state = ProviderAuthState::SignedIn;
                outcome.account_label = Some("Vault API Key".into());
                outcome.summary = "vault API key is configured".into();
            } else {
                outcome.auth_state = ProviderAuthState::SignedOut;
                outcome.account_label = None;
                outcome.summary = "no usable vault API key is configured".into();
            }
        }
        let updated = self
            .db()
            .update_provider_instance_auth_probe(
                instance_id,
                outcome.auth_state,
                outcome.account_label.as_deref(),
                Utc::now(),
                outcome.error.as_deref(),
            )
            .await?;
        self.audit_provider_instance(
            "provider_instance.probe",
            instance_id,
            json!({
                "provider_id": updated.provider_id,
                "auth_state": updated.auth_state.as_str(),
                "binary_available": outcome.binary_available,
                "discovered_model_count": outcome.discovered_models.len(),
                "summary": outcome.summary,
            }),
        )
        .await;
        Ok((
            updated,
            outcome.discovered_models,
            outcome.binary_available,
            outcome.summary,
        ))
    }

    async fn wait_for_login_material(
        &self,
        session_id: &str,
        budget: Duration,
    ) -> EngineResult<ProviderAuthSessionPublic> {
        let started = tokio::time::Instant::now();
        loop {
            let session = self
                .provider_auth
                .get_session(session_id)
                .await
                .ok_or_else(|| {
                    EngineError::NotFound(format!("provider auth session {session_id}"))
                })?;
            if session.authorization_url.is_some()
                || session.device_code.is_some()
                || session.status.is_terminal()
                || started.elapsed() >= budget
            {
                return Ok(session);
            }
            tokio::time::sleep(LOGIN_POLL_INTERVAL).await;
        }
    }

    async fn wait_for_login_terminal(
        &self,
        session_id: &str,
        budget: Duration,
    ) -> EngineResult<ProviderAuthSessionPublic> {
        let started = tokio::time::Instant::now();
        loop {
            let session = self
                .provider_auth
                .get_session(session_id)
                .await
                .ok_or_else(|| {
                    EngineError::NotFound(format!("provider auth session {session_id}"))
                })?;
            if session.status.is_terminal() || started.elapsed() >= budget {
                return Ok(session);
            }
            tokio::time::sleep(LOGIN_POLL_INTERVAL).await;
        }
    }

    async fn ensure_oauth_tunnel_for_session(
        &self,
        session: ProviderAuthSessionPublic,
    ) -> EngineResult<ProviderAuthSessionPublic> {
        if session.oauth_tunnel_session_id.is_some() {
            return Ok(session);
        }
        let (Some(url), Some(port)) = (session.authorization_url.as_deref(), session.callback_port)
        else {
            return Ok(session);
        };
        let tunnel = self
            .oauth_tunnels
            .register_session(&session.provider_id, port, url)?;
        self.provider_auth
            .set_oauth_tunnel_session_id(&session.session_id, &tunnel.session_id)
            .await
            .map_err(EngineError::ProviderAuth)
    }

    pub async fn start_provider_login(
        &self,
        instance_id: &str,
        method: Option<ProviderAuthMethod>,
    ) -> EngineResult<ProviderAuthSessionPublic> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let instance = self.db().get_provider_instance(instance_id).await?;
        if !instance.enabled {
            return Err(invalid(format!(
                "provider instance '{}' is disabled",
                instance.display_name
            )));
        }
        let method = method.unwrap_or(instance.auth_method);
        self.validate_auth_method_for_provider(&instance.provider_id, method)?;
        if !Self::managed_hosted_auth_method(method) {
            return Err(invalid(
                "interactive provider login is only supported for hosted/browser/device auth methods",
            ));
        }
        let credential_home = self.ensure_managed_credential_home(instance_id)?;
        let program_override = self
            .resolve_installed_acp_auth_program(&instance.provider_id, true)
            .await?;
        let initial = self
            .provider_auth
            .start_login_session_with_home_and_program(
                instance_id,
                &instance.provider_id,
                method,
                None,
                Some(credential_home.as_path()),
                program_override.as_deref(),
            )
            .await?;
        self.track_provider_auth_session(instance_id, &initial.session_id);
        let session = self
            .wait_for_login_material(&initial.session_id, LOGIN_START_WAIT)
            .await?;
        let session = self.ensure_oauth_tunnel_for_session(session).await?;
        let _ = self
            .db()
            .update_provider_instance_auth_probe(
                instance_id,
                ProviderAuthState::Pending,
                instance.account_label.as_deref(),
                Utc::now(),
                None,
            )
            .await?;
        self.audit_provider_instance(
            "provider_instance.login_start",
            instance_id,
            json!({
                "provider_id": instance.provider_id,
                "method": method.as_str(),
                "session_id": session.session_id,
                "has_authorization_url": session.authorization_url.is_some(),
                "has_device_code": session.device_code.is_some(),
                "tunnel_registered": session.oauth_tunnel_session_id.is_some(),
            }),
        )
        .await;
        Ok(session)
    }

    async fn probe_completed_login_instance(
        &self,
        instance_id: &str,
        method: ProviderAuthMethod,
    ) -> EngineResult<ProviderInstance> {
        let mut instance = self.db().get_provider_instance(instance_id).await?;
        let mut clear_unused_key = false;
        if instance.auth_method != method {
            instance.auth_method = method;
            instance.updated_at = Utc::now();
        }
        if !Self::auth_method_uses_api_key(instance.auth_method) && instance.has_api_key {
            // Completing an interactive hosted login replaces any prior key credential.
            // Retaining it would be unused write-only secret material, so remove it as an
            // explicit Rust policy rather than silently keeping a misleading credential.
            instance.has_api_key = false;
            clear_unused_key = true;
        }
        if clear_unused_key || instance.auth_method == method {
            instance.updated_at = Utc::now();
            self.db().update_provider_instance(&instance).await?;
        }
        if clear_unused_key {
            self.drop_provider_api_key(instance_id)?;
        }
        self.probe_provider_instance_locked(instance)
            .await
            .map(|v| v.0)
    }

    async fn tracked_provider_login(
        &self,
        instance_id: &str,
        session_id: &str,
    ) -> EngineResult<ProviderAuthSessionPublic> {
        let missing = || {
            EngineError::NotFound(format!(
                "provider auth session {session_id} for instance {instance_id}"
            ))
        };
        let tracked = self
            .provider_auth_sessions
            .lock()
            .expect("provider auth session index lock")
            .get(instance_id)
            .is_some_and(|sessions| sessions.contains(session_id));
        if !tracked {
            return Err(missing());
        }
        self.provider_auth
            .get_session(session_id)
            .await
            .filter(|session| session.instance_id == instance_id)
            .ok_or_else(missing)
    }

    pub async fn poll_provider_login(
        &self,
        instance_id: &str,
        session_id: &str,
    ) -> EngineResult<(ProviderAuthSessionPublic, ProviderInstance)> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let session = self.tracked_provider_login(instance_id, session_id).await?;
        let session = self.ensure_oauth_tunnel_for_session(session).await?;
        let instance = if session.status == ProviderAuthSessionStatus::Completed {
            self.probe_completed_login_instance(instance_id, session.method)
                .await?
        } else {
            self.db().get_provider_instance(instance_id).await?
        };
        Ok((session, instance))
    }

    pub async fn submit_provider_login(
        &self,
        instance_id: &str,
        session_id: &str,
        input: ProviderLoginSubmitInput,
    ) -> EngineResult<(ProviderAuthSessionPublic, ProviderInstance)> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let mut session = self.tracked_provider_login(instance_id, session_id).await?;

        if input.cancel {
            let _ = self.provider_auth.cancel_session(session_id).await?;
            let instance = self.db().get_provider_instance(instance_id).await?;
            if instance.auth_state == ProviderAuthState::Pending {
                let _ = self
                    .db()
                    .update_provider_instance_auth_probe(
                        instance_id,
                        ProviderAuthState::SignedOut,
                        instance.account_label.as_deref(),
                        Utc::now(),
                        None,
                    )
                    .await?;
            }
            let session = self
                .provider_auth
                .get_session(session_id)
                .await
                .ok_or_else(|| {
                    EngineError::NotFound(format!("provider auth session {session_id}"))
                })?;
            let instance = self.db().get_provider_instance(instance_id).await?;
            self.audit_provider_instance(
                "provider_instance.login_cancel",
                instance_id,
                json!({"session_id": session_id}),
            )
            .await;
            return Ok((session, instance));
        }

        if input.callback_url.is_some() && input.code.is_some() {
            return Err(invalid(
                "callback_url and code cannot be submitted together",
            ));
        }
        if let Some(callback_url) = input.callback_url.as_deref() {
            session = self.ensure_oauth_tunnel_for_session(session).await?;
            if let Some(tunnel_id) = session.oauth_tunnel_session_id.clone() {
                self.oauth_tunnels
                    .submit_callback(&tunnel_id, callback_url)?;
                let replay = self.oauth_tunnels.replay_callback(&tunnel_id).await?;
                if !replay.success {
                    return Err(invalid(format!(
                        "loopback OAuth callback replay returned HTTP {}",
                        replay.status
                    )));
                }
            } else {
                // Remote redirect URI flow (e.g. `antigravity login --no-browser` with
                // `https://antigravity.google/oauth-callback`): validate single-line
                // http(s) URL without echoing secret query params, then pipe to stdin
                // where ProviderAuthManager registers and scrubs it immediately.
                let trimmed = callback_url.trim();
                validate_remote_callback_url(trimmed)?;
                self.provider_auth
                    .submit_stdin_secret(session_id, trimmed)
                    .await?;
            }
        } else if let Some(code) = input.code.as_deref() {
            self.provider_auth
                .submit_stdin_secret(session_id, code)
                .await?;
        } else {
            return Err(invalid("callback_url, code, or cancel=true is required"));
        }

        session = self
            .wait_for_login_terminal(session_id, LOGIN_SUBMIT_WAIT)
            .await?;
        let instance = if session.status == ProviderAuthSessionStatus::Completed {
            self.probe_completed_login_instance(instance_id, session.method)
                .await?
        } else {
            self.db().get_provider_instance(instance_id).await?
        };
        self.audit_provider_instance(
            "provider_instance.login_submit",
            instance_id,
            json!({
                "session_id": session_id,
                "used_callback_url": input.callback_url.is_some(),
                "used_manual_code": input.code.is_some(),
                "status": session.status.as_str(),
            }),
        )
        .await;
        Ok((session, instance))
    }

    pub async fn logout_provider_instance_with_report(
        &self,
        instance_id: &str,
    ) -> EngineResult<ProviderLogoutResult> {
        let _guard = self.lock_provider_credentials(instance_id).await;
        let mut instance = self.db().get_provider_instance(instance_id).await?;
        self.cancel_provider_auth_sessions(instance_id).await;
        let mut credential_cleanup = self
            .revoke_and_remove_managed_credentials_locked(&instance)
            .await;
        instance.has_api_key = false;
        instance.auth_state = ProviderAuthState::SignedOut;
        instance.account_label = None;
        instance.last_error = None;
        instance.updated_at = Utc::now();
        // Durable non-secret state is committed before vault ciphertext deletion. Credential
        // files have already been removed, so an index/vault failure cannot strand them.
        let updated = self.db().update_provider_instance(&instance).await?;
        if let Err(err) = self.drop_provider_api_key(instance_id) {
            credential_cleanup.vault_or_index_error = Some(err.to_string());
        }
        self.audit_provider_instance(
            "provider_instance.logout",
            instance_id,
            json!({
                "provider_id": updated.provider_id,
                "vendor_logout_attempted": credential_cleanup.vendor_logout_attempted,
                "vendor_logout_succeeded": credential_cleanup.vendor_logout_succeeded,
                "local_credentials_removed": credential_cleanup.local_credentials_removed,
            }),
        )
        .await;
        Ok(ProviderLogoutResult {
            instance: updated,
            credential_cleanup,
        })
    }

    pub async fn logout_provider_instance(
        &self,
        instance_id: &str,
    ) -> EngineResult<ProviderInstance> {
        Ok(self
            .logout_provider_instance_with_report(instance_id)
            .await?
            .instance)
    }

    pub(crate) async fn resolve_execution_provider_instance(
        &self,
        target_provider: &str,
        pinned_instance_id: Option<&str>,
    ) -> EngineResult<Option<ProviderInstance>> {
        if let Some(instance_id) = pinned_instance_id {
            let instance = self
                .db()
                .get_provider_instance(instance_id)
                .await
                .map_err(|_| {
                    invalid(format!(
                        "provider instance '{instance_id}' configured for this thread was not found"
                    ))
                })?;
            if instance.provider_id != target_provider {
                return Err(invalid(format!(
                    "provider instance '{instance_id}' belongs to provider '{}' but this thread targets '{target_provider}'",
                    instance.provider_id
                )));
            }
            if !instance.enabled {
                return Err(invalid(format!(
                    "provider instance '{}' is disabled",
                    instance.display_name
                )));
            }
            return Ok(Some(instance));
        }

        let instances = self
            .db()
            .list_provider_instances()
            .await?
            .into_iter()
            .filter(|instance| instance.provider_id == target_provider)
            .collect::<Vec<_>>();
        if instances.is_empty() {
            // Legacy host-CLI fallback keeps pre-provider-instance deployments compatible.
            return Ok(None);
        }
        if instances.iter().all(|instance| !instance.enabled) {
            return Err(invalid(format!(
                "all configured instances for provider '{target_provider}' are disabled"
            )));
        }
        let default = self
            .db()
            .find_default_provider_instance(target_provider)
            .await?
            .filter(|instance| instance.enabled);
        if default.is_none() {
            return Err(invalid(format!(
                "provider '{target_provider}' has configured instances but no enabled default instance; pin an instance explicitly or mark one enabled instance as default"
            )));
        }
        Ok(default)
    }

    /// Link a provider instance to a quota account only when provider-supplied identity
    /// evidence can identify exactly one account. Probe-derived hosted account labels are
    /// evidence; synthetic labels such as "Vault API Key" and best-headroom guesses are not.
    pub(crate) async fn verified_quota_account_id_for_instance(
        &self,
        instance: &ProviderInstance,
    ) -> EngineResult<Option<String>> {
        if !Self::managed_hosted_auth_method(instance.auth_method)
            || instance.auth_state != ProviderAuthState::SignedIn
        {
            return Ok(None);
        }
        let Some(label) = instance.account_label.as_deref() else {
            return Ok(None);
        };
        let evidence = label
            .split('/')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_ascii_lowercase)
            .collect::<std::collections::HashSet<_>>();
        if evidence.is_empty() {
            return Ok(None);
        }
        let accounts = self
            .quota_repo
            .list_provider_accounts(Some(&instance.provider_id), true)
            .await?;
        let mut matches = accounts.into_iter().filter(|account| {
            let email = account.email.as_deref().map(str::to_ascii_lowercase);
            let workspace = account.workspace_id.as_deref().map(str::to_ascii_lowercase);
            let account_label = account.label.as_deref().map(str::to_ascii_lowercase);
            evidence.iter().any(|part| {
                Some(part) == email.as_ref()
                    || Some(part) == workspace.as_ref()
                    || Some(part) == account_label.as_ref()
            })
        });
        let first = matches.next();
        if first.is_some() && matches.next().is_none() {
            Ok(first.map(|account| account.id))
        } else {
            Ok(None)
        }
    }

    pub(crate) async fn inject_provider_instance_credentials(
        &self,
        req: &mut ProviderTurnRequest,
        pinned_instance_id: Option<&str>,
        credential_key: &str,
    ) -> EngineResult<Option<ProviderInstanceInjection>> {
        let mut reselections = 0usize;
        loop {
            let Some(candidate) = self
                .resolve_execution_provider_instance(&req.provider, pinned_instance_id)
                .await?
            else {
                return Ok(None);
            };
            let credential_lock = self.provider_credential_lock(&candidate.id);
            let _guard = credential_lock.lock().await;
            let instance = match self.db().get_provider_instance(&candidate.id).await {
                Ok(instance) => instance,
                Err(DbError::NotFound(_)) if pinned_instance_id.is_none() => {
                    reselections += 1;
                    if reselections >= 4 {
                        return Err(EngineError::Conflict(
                            "provider default instance changed repeatedly while preparing credentials".into(),
                        ));
                    }
                    continue;
                }
                Err(err) => return Err(EngineError::Db(err)),
            };
            if instance.provider_id != req.provider {
                return Err(invalid(format!(
                    "provider instance '{}' belongs to provider '{}' but this thread targets '{}'",
                    instance.id, instance.provider_id, req.provider
                )));
            }
            if !instance.enabled {
                return Err(invalid(format!(
                    "provider instance '{}' is disabled",
                    instance.display_name
                )));
            }
            let selected = self
                .resolve_execution_provider_instance(&req.provider, pinned_instance_id)
                .await?;
            if selected.as_ref().map(|selected| selected.id.as_str()) != Some(instance.id.as_str())
            {
                reselections += 1;
                if reselections >= 4 {
                    return Err(EngineError::Conflict(
                        "provider default instance changed repeatedly while preparing credentials"
                            .into(),
                    ));
                }
                continue;
            }

            // While this instance lock is held, managed login/update/delete operations
            // cannot mutate the row, key handle, or live credential root. Snapshot only
            // exact allowlisted files so the provider never reads a live HOME that an
            // async login can keep rewriting after row validation.
            let credential_snapshot = self
                .stage_managed_credential_snapshot_locked(&instance, &req.redaction)
                .await?;
            let method_uses_api_key = Self::auth_method_uses_api_key(instance.auth_method);
            req.allow_host_auth_files = !method_uses_api_key;
            req.managed_credential_root = credential_snapshot
                .as_ref()
                .map(|snapshot| snapshot.root().to_path_buf());
            if instance.auth_method == ProviderAuthMethod::ApiKey && !instance.has_api_key {
                return Err(invalid(format!(
                    "provider instance '{}' uses api_key authentication but has no vault-backed API key",
                    instance.id
                )));
            }
            if method_uses_api_key && instance.has_api_key {
                let secret = self.redeem_provider_api_key(&instance)?;
                req.redaction.register_secret(&secret);
                let env_var = instance
                    .api_key_env_var
                    .clone()
                    .or_else(|| canonical_api_key_env_var(&instance.provider_id).map(str::to_string))
                    .ok_or_else(|| {
                        invalid(format!(
                            "provider '{}' has no canonical API-key environment variable; set api_key_env_var explicitly",
                            instance.provider_id
                        ))
                    })?;
                validate_api_key_env_var(&env_var)?;
                self.turn_provider_credential_names
                    .lock()
                    .expect("turn provider credential lock")
                    .entry(credential_key.to_string())
                    .or_default()
                    .insert(env_var.clone());
                // The built-in HTTP adapter reads the OpenAI bearer slot. Keep the
                // operator's custom name too for alternative local adapters.
                if instance.provider_id == "local" && env_var != "OPENAI_API_KEY" {
                    req.secret_env
                        .insert("OPENAI_API_KEY".into(), secret.clone());
                }
                req.secret_env.insert(env_var, secret);
            }
            if let Some(base_url) = &instance.base_url {
                req.endpoint_url = Some(base_url.clone());
            }
            // Capture account evidence from the same locked row whose credential material
            // was staged. Quota/account lookups happen before dispatch and no SQLite or
            // state lock is retained while the provider subprocess/network call runs.
            let verified_account_id = self
                .verified_quota_account_id_for_instance(&instance)
                .await?;
            let selected_after = self
                .resolve_execution_provider_instance(&req.provider, pinned_instance_id)
                .await?;
            if selected_after.as_ref().map(|selected| selected.id.as_str())
                != Some(instance.id.as_str())
            {
                return Err(EngineError::Conflict(
                    "provider default instance changed while preparing credentials".into(),
                ));
            }
            let auth_generation = self.provider_instance_auth_generation(
                &instance,
                credential_snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.material_generation.as_str()),
            );
            return Ok(Some(ProviderInstanceInjection {
                instance,
                verified_account_id,
                auth_generation,
                credential_snapshot,
            }));
        }
    }

    async fn strip_provider_instance_credentials(
        &self,
        req: &mut ProviderTurnRequest,
        credential_key: &str,
    ) -> EngineResult<()> {
        req.endpoint_url = None;
        req.managed_credential_root = None;
        // A backup without an explicit instance uses its own CLI login, just as
        // it would on a fresh turn. Injection below applies any backup override.
        req.allow_host_auth_files = true;
        let mut names = canonical_env_names();
        for instance in self.db().list_provider_instances().await? {
            if let Some(custom) = instance.api_key_env_var {
                names.insert(custom);
            }
        }
        if let Some(injected) = self
            .turn_provider_credential_names
            .lock()
            .expect("turn provider credential lock")
            .get(credential_key)
        {
            names.extend(injected.iter().cloned());
        }
        req.secret_env.retain(|key, _| !names.contains(key));
        Ok(())
    }

    async fn current_quota_remaining(
        &self,
        account: &ProviderAccount,
    ) -> EngineResult<Option<f64>> {
        let remaining = self
            .quota_repo
            .latest_snapshot(&account.id)
            .await?
            .map(|stored| stored.snapshot)
            .filter(|snap| {
                !snap.is_stale()
                    && snap.unavailable.is_none()
                    && snap.evidence != ProbeEvidence::Unavailable
            })
            .as_ref()
            .and_then(QuotaSnapshot::worst_remaining_percent);
        Ok(remaining)
    }

    /// Empty account configuration is unmetered. A configured account with missing
    /// or stale observations has unknown headroom, even if a sibling account is fresh.
    pub(crate) async fn evaluate_provider_reserve(
        &self,
        provider: &str,
        binding: ReserveAccount<'_>,
    ) -> EngineResult<ReserveAssessment> {
        let accounts = self
            .quota_repo
            .list_provider_accounts(Some(provider), true)
            .await?;
        if accounts.is_empty() {
            return Ok(ReserveAssessment::default());
        }
        let bound_id = match binding {
            ReserveAccount::Exact(id) | ReserveAccount::LegacyPrimary(id) => id,
        };
        if let Some(account) = accounts
            .iter()
            .find(|account| Some(account.id.as_str()) == bound_id)
        {
            return Ok(ReserveAssessment::for_account(
                account,
                self.current_quota_remaining(account).await?,
            ));
        }
        if matches!(binding, ReserveAccount::Exact(_)) {
            return Ok(ReserveAssessment {
                account_id: None,
                block: Some(ReserveBlock::IdentityUnverified),
            });
        }
        let mut best = None;
        for account in accounts {
            if let Some(remaining) = self.current_quota_remaining(&account).await? {
                if best
                    .as_ref()
                    .is_none_or(|(_, previous)| remaining > *previous)
                {
                    best = Some((account, remaining));
                }
            }
        }
        Ok(match best {
            Some((account, remaining)) => ReserveAssessment::for_account(&account, Some(remaining)),
            None => ReserveAssessment {
                account_id: None,
                block: Some(ReserveBlock::MissingEvidence),
            },
        })
    }

    /// Mirror ProviderRegistry's resume/failover semantics while re-resolving credentials
    /// for every backup provider. Provider instance API keys therefore never leak across
    /// a cross-provider failover boundary through cloned `secret_env`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_with_instance_failover<F>(
        &self,
        mut req: ProviderTurnRequest,
        backup_chain: &[ModelTarget],
        credential_key: &str,
        pinned_instance_id: Option<&str>,
        primary_evidence: ProviderExecutionEvidence,
        evidence_sink: ProviderExecutionEvidenceSink,
        interactive_reserve_exempt: bool,
        backup_dispatch: tokio::sync::mpsc::UnboundedSender<
            tokio::sync::oneshot::Sender<EngineResult<()>>,
        >,
        interrupted: impl Fn() -> bool,
        handoff_builder: F,
    ) -> EngineResult<ProviderExecutionOutcome>
    where
        F: Fn() -> String,
    {
        // Abort cannot stop a poll already running on another worker. Check at
        // each dispatch boundary, including a same-poll session-expiry retry.
        let record_dispatch = |evidence: &ProviderExecutionEvidence| {
            let mut current = evidence_sink
                .lock()
                .expect("provider execution evidence lock");
            if interrupted() {
                return false;
            }
            *current = Some(evidence.clone());
            true
        };

        let primary_adapter = self.providers().get(&req.provider)?;
        let primary_req = req.clone();
        if !record_dispatch(&primary_evidence) {
            return Err(EngineError::PermissionDenied(
                "turn ended before provider dispatch".into(),
            ));
        }
        match primary_adapter.execute_turn(primary_req).await {
            Ok(resp) => Ok(ProviderExecutionOutcome {
                provider: req.provider.clone(),
                model: req.model.clone(),
                response: resp,
                failed_over: false,
                evidence: primary_evidence,
            }),
            // Preserve the actual final error before any async retry preparation
            // can yield and let task cancellation discard it.
            Err(err) if interrupted() => Err(err.into()),
            Err(expired @ ProviderError::SessionExpired { .. }) => {
                if let (Some(instance_id), Some(generation)) = (
                    primary_evidence.provider_instance_id.as_deref(),
                    primary_evidence.instance_auth_generation.as_deref(),
                ) {
                    let unchanged = self
                        .provider_instance_auth_generation_matches(instance_id, generation)
                        .await
                        .map_err(|err| provider_control_execution_error(&req.provider, err))?;
                    if !unchanged {
                        return Err(ProviderError::ExecutionFailed {
                            provider: req.provider.clone(),
                            message: "provider instance credentials changed while handling an expired session; refusing to mix stale execution state with fresh credential material".into(),
                        }.into());
                    }
                }
                if !interactive_reserve_exempt {
                    let binding = ReserveAccount::Exact(
                        primary_evidence.reserve_evaluation_account_id.as_deref(),
                    );
                    let reserve = self
                        .evaluate_provider_reserve(&req.provider, binding)
                        .await
                        .map_err(|err| provider_control_execution_error(&req.provider, err))?;
                    if let Some(block) = reserve.block {
                        return Err(EngineError::QuotaDeferred(block));
                    }
                }
                req.resume_session_id = None;
                let handoff = handoff_builder();
                opensui_acp::upsert_portable_handoff_delta(&mut req.turn_context_deltas, &handoff);
                req.portable_handoff = Some(handoff);
                let retry_req = req.clone();
                if !record_dispatch(&primary_evidence) {
                    return Err(expired.into());
                }
                let resp = primary_adapter.execute_turn(retry_req).await?;
                Ok(ProviderExecutionOutcome {
                    provider: req.provider.clone(),
                    model: req.model.clone(),
                    response: resp,
                    failed_over: false,
                    evidence: primary_evidence,
                })
            }
            Err(ProviderError::UsageLimitExceeded {
                provider,
                resets_at,
                message,
            }) => {
                if backup_chain.is_empty() {
                    return Err(ProviderError::UsageLimitExceeded {
                        provider,
                        resets_at,
                        message,
                    }
                    .into());
                }
                let handoff = handoff_builder();
                let mut deferred_backup = None;
                let mut last_err = ProviderError::UsageLimitExceeded {
                    provider,
                    resets_at,
                    message,
                };
                for backup in backup_chain {
                    if pinned_instance_id.is_some() && backup.provider != req.provider {
                        // A pinned instance is an explicit account binding. Cross-provider
                        // failover cannot persist that provider while retaining the pin,
                        // so it is refused rather than silently rebinding the thread.
                        continue;
                    }
                    let Ok(adapter) = self.providers().get(&backup.provider) else {
                        continue;
                    };
                    let mut backup_req = req.clone();
                    backup_req.provider = backup.provider.clone();
                    backup_req.model = backup.model.clone();
                    backup_req.reasoning_effort = backup.reasoning_effort.clone();
                    backup_req.resume_session_id = None;
                    opensui_acp::upsert_portable_handoff_delta(
                        &mut backup_req.turn_context_deltas,
                        &handoff,
                    );
                    backup_req.portable_handoff = Some(handoff.clone());
                    if let Err(err) = self
                        .strip_provider_instance_credentials(&mut backup_req, credential_key)
                        .await
                    {
                        last_err = provider_control_execution_error(&backup.provider, err);
                        continue;
                    }
                    let backup_injection = match self
                        .inject_provider_instance_credentials(
                            &mut backup_req,
                            if backup.provider == req.provider {
                                pinned_instance_id
                            } else {
                                None
                            },
                            credential_key,
                        )
                        .await
                    {
                        Ok(instance) => instance,
                        Err(err) => {
                            last_err = provider_control_execution_error(&backup.provider, err);
                            continue;
                        }
                    };
                    let verified = backup_injection
                        .as_ref()
                        .and_then(|injected| injected.verified_account_id.clone());
                    let backup_evidence = ProviderExecutionEvidence {
                        provider: backup.provider.clone(),
                        model: backup.model.clone(),
                        provider_instance_id: backup_injection
                            .as_ref()
                            .map(|injected| injected.instance.id.clone()),
                        provider_account_id: verified.clone(),
                        reserve_evaluation_account_id: verified,
                        instance_auth_generation: backup_injection
                            .as_ref()
                            .map(|injected| injected.auth_generation.clone()),
                    };
                    if !interactive_reserve_exempt {
                        let binding =
                            ReserveAccount::Exact(backup_evidence.provider_account_id.as_deref());
                        match self
                            .evaluate_provider_reserve(&backup.provider, binding)
                            .await
                        {
                            Ok(reserve) => {
                                if let Some(block) = reserve.block {
                                    deferred_backup = Some(block);
                                    continue;
                                }
                            }
                            Err(err) => {
                                last_err = provider_control_execution_error(&backup.provider, err);
                                continue;
                            }
                        }
                    }
                    // Only an eligible backup reaches the turn owner's live status gate.
                    // A detached adapter must never publish status or start another attempt.
                    let (ready, permit) = tokio::sync::oneshot::channel();
                    let cancelled = || {
                        EngineError::PermissionDenied("turn ended before backup dispatch".into())
                    };
                    backup_dispatch.send(ready).map_err(|_| cancelled())?;
                    permit.await.map_err(|_| cancelled())??;
                    if !record_dispatch(&backup_evidence) {
                        return Err(last_err.into());
                    }
                    match adapter.execute_turn(backup_req).await {
                        Ok(resp) => {
                            return Ok(ProviderExecutionOutcome {
                                provider: backup.provider.clone(),
                                model: backup.model.clone(),
                                response: resp,
                                failed_over: true,
                                evidence: backup_evidence,
                            });
                        }
                        Err(err) if interrupted() => return Err(err.into()),
                        Err(err) => last_err = err,
                    }
                }
                match deferred_backup {
                    Some(block) => Err(EngineError::QuotaDeferred(block)),
                    None => Err(last_err.into()),
                }
            }
            Err(other) => Err(other.into()),
        }
    }

    pub async fn create_thread_with_options(
        &self,
        agent_id: &str,
        title: &str,
        repo_path: Option<&str>,
        options: CreateThreadExecutionOptions,
    ) -> EngineResult<Thread> {
        let agent = self.db().get_agent(agent_id).await?;
        let project = if let Some(project_id) = options.project_id.as_deref() {
            Some(self.db().get_project(project_id).await?)
        } else {
            None
        };
        let effective_repo = repo_path
            .map(str::to_string)
            .or_else(|| project.as_ref().and_then(|p| p.repo_path.clone()));
        let instance_id = match options.provider_instance_id.clone() {
            Some(explicit) => explicit,
            None => {
                // Omitted preserves legacy agent-primary inheritance only for the agent's
                // primary provider. Selecting a different provider must not silently inherit
                // a stale pin belonging to the old provider.
                if options
                    .provider
                    .as_deref()
                    .is_some_and(|provider| provider != agent.primary_provider)
                {
                    None
                } else {
                    agent.primary_provider_instance_id.clone()
                }
            }
        };
        let instance = if let Some(id) = instance_id.as_deref() {
            let instance = self.db().get_provider_instance(id).await?;
            if !instance.enabled {
                return Err(invalid(format!(
                    "provider instance '{}' is disabled",
                    instance.display_name
                )));
            }
            Some(instance)
        } else {
            None
        };
        let provider = options
            .provider
            .clone()
            .or_else(|| instance.as_ref().map(|i| i.provider_id.clone()))
            .unwrap_or_else(|| agent.primary_provider.clone());
        if provider.trim().is_empty() {
            return Err(invalid("thread provider must not be empty"));
        }
        if let Some(instance) = &instance {
            if instance.provider_id != provider {
                return Err(invalid(format!(
                    "provider instance '{}' belongs to provider '{}' but thread provider is '{}'",
                    instance.id, instance.provider_id, provider
                )));
            }
        }
        let model = options
            .model
            .clone()
            .or_else(|| instance.as_ref().and_then(|i| i.default_model.clone()))
            .unwrap_or_else(|| agent.primary_model.clone());
        let effort = options
            .reasoning_effort
            .clone()
            .or_else(|| {
                instance
                    .as_ref()
                    .and_then(|i| i.default_reasoning_effort.clone())
            })
            .unwrap_or_else(|| agent.reasoning_effort.clone());
        let profile = match agent.execution_role {
            ExecutionRole::Orchestrator => RuntimeInstructionsProfile::Orchestrator,
            ExecutionRole::Specialist => RuntimeInstructionsProfile::Worker,
        };

        let created = if let Some(project) = &project {
            self.db()
                .create_project_bound_thread_tx(opensui_db::NewProjectBoundThreadTx {
                    agent_id: agent.id.clone(),
                    project_id: project.id.clone(),
                    title: title.to_string(),
                    runtime_instructions_profile: profile,
                    permission_ceiling: agent.access_policy,
                    provider: provider.clone(),
                    model: model.clone(),
                    reasoning_effort: effort.clone(),
                    repo_path: effective_repo.clone(),
                    lineage_event_type: "project.thread_created".to_string(),
                    lineage_event_payload: json!({
                        "project_id": project.id,
                        "source": "thread_create_options",
                    }),
                })
                .await?
        } else {
            let thread = self
                .db()
                .create_thread(
                    &agent.id,
                    None,
                    RelationshipToParent::Root,
                    title,
                    profile,
                    agent.access_policy,
                    &provider,
                    &model,
                    &effort,
                    effective_repo.as_deref(),
                    effective_repo.as_deref(),
                    None,
                )
                .await?;
            self.db()
                .append_event(
                    Some(&thread.id),
                    "thread.created",
                    json!({"agent_id": agent.id, "title": title}),
                )
                .await?;
            thread
        };
        let thread = self
            .db()
            .update_thread_execution(
                &created.id,
                &provider,
                instance.as_ref().map(|i| i.id.as_str()),
                &model,
                &effort,
                false,
                Utc::now(),
            )
            .await?;
        Ok(thread)
    }

    pub async fn update_thread_execution(
        &self,
        thread_id: &str,
        req: UpdateThreadExecutionRequest,
    ) -> EngineResult<Thread> {
        // Execution-target patches must linearize with turn execution. A plain
        // read-check-write race can otherwise pass while idle, land after a turn
        // starts, and then be partially overwritten by that turn's final session
        // commit. `try_lock_owned` preserves the required 409-while-working API:
        // an active (or still-finalizing) turn owns the lease, so the patch fails
        // fast instead of blocking the control plane.
        let slot = self.turn_slot(thread_id);
        let _execution_patch_lease = slot.lease.clone().try_lock_owned().map_err(|_| {
            EngineError::Conflict(format!(
                "thread '{thread_id}' is actively working and its execution target cannot be changed"
            ))
        })?;
        let thread = self.db().get_thread(thread_id).await?;
        if matches!(
            thread.work_state,
            WorkState::Working | WorkState::WaitingForChildren | WorkState::Compacting
        ) {
            return Err(EngineError::Conflict(format!(
                "thread '{thread_id}' is actively working and its execution target cannot be changed"
            )));
        }
        let provider = req.provider.unwrap_or_else(|| thread.provider.clone());
        if provider.trim().is_empty() {
            return Err(invalid("thread provider must not be empty"));
        }
        let provider_instance_id = match req.provider_instance_id {
            Some(value) => value,
            None => thread.provider_instance_id.clone(),
        };
        if let Some(instance_id) = provider_instance_id.as_deref() {
            let instance = self.db().get_provider_instance(instance_id).await?;
            if !instance.enabled {
                return Err(invalid(format!(
                    "provider instance '{}' is disabled",
                    instance.display_name
                )));
            }
            if instance.provider_id != provider {
                return Err(invalid(format!(
                    "provider instance '{instance_id}' belongs to provider '{}' but thread provider is '{provider}'",
                    instance.provider_id
                )));
            }
        }
        let provider_changed = provider != thread.provider;
        let instance_changed = provider_instance_id != thread.provider_instance_id;
        let reset_session = req.reset_session || provider_changed || instance_changed;
        let model = req.model.unwrap_or_else(|| thread.model.clone());
        let effort = req
            .reasoning_effort
            .unwrap_or_else(|| thread.reasoning_effort.clone());
        if model.trim().is_empty() || effort.trim().is_empty() {
            return Err(invalid(
                "thread model and reasoning_effort must not be empty",
            ));
        }
        let updated = self
            .db()
            .update_thread_execution(
                thread_id,
                &provider,
                provider_instance_id.as_deref(),
                &model,
                &effort,
                reset_session,
                Utc::now(),
            )
            .await?;
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                "thread.execution_update",
                Some("thread"),
                Some(thread_id),
                Some(thread_id),
                Some(&updated.agent_id),
                json!({
                    "provider": updated.provider,
                    "provider_instance_id": updated.provider_instance_id,
                    "model": updated.model,
                    "reasoning_effort": updated.reasoning_effort,
                    "reset_session": reset_session,
                    "session_epoch": updated.session_epoch,
                }),
            )
            .await;
        self.emit_ws(WsServerEvent::ThreadUpdated {
            thread: updated.clone(),
        });
        Ok(updated)
    }

    pub async fn update_agent(
        &self,
        agent_id: &str,
        patch: UpdateAgentRequest,
    ) -> EngineResult<Agent> {
        let current = self.db().get_agent(agent_id).await?;
        let result_provider = patch
            .primary_provider
            .clone()
            .unwrap_or_else(|| current.primary_provider.clone());
        let result_instance = match &patch.primary_provider_instance_id {
            Some(value) => value.clone(),
            None => current.primary_provider_instance_id.clone(),
        };
        if let Some(instance_id) = result_instance.as_deref() {
            let instance = self.db().get_provider_instance(instance_id).await?;
            if !instance.enabled {
                return Err(invalid(format!(
                    "provider instance '{}' is disabled",
                    instance.display_name
                )));
            }
            if instance.provider_id != result_provider {
                return Err(invalid(format!(
                    "provider instance '{instance_id}' belongs to provider '{}' but agent provider is '{result_provider}'",
                    instance.provider_id
                )));
            }
        }
        let agent = self.db().update_agent_full(agent_id, patch).await?;
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                "agent.update",
                Some("agent"),
                Some(agent_id),
                None,
                Some(agent_id),
                json!({
                    "name": agent.name,
                    "provider": agent.primary_provider,
                    "provider_instance_id": agent.primary_provider_instance_id,
                    "model": agent.primary_model,
                    "reasoning_effort": agent.reasoning_effort,
                }),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AgentStatusChanged {
            agent_id: agent.id.clone(),
            status: agent.status,
            active_children: 0,
        });
        Ok(agent)
    }

    pub async fn list_agents_filtered(&self, include_archived: bool) -> EngineResult<Vec<Agent>> {
        Ok(self.db().list_agents_filtered(include_archived).await?)
    }

    pub async fn archive_agent(&self, agent_id: &str, force: bool) -> EngineResult<Agent> {
        let threads = self.db().list_threads(Some(agent_id)).await?;
        let active = threads
            .iter()
            .filter(|thread| {
                matches!(
                    thread.work_state,
                    WorkState::Working | WorkState::WaitingForChildren | WorkState::Compacting
                )
            })
            .map(|thread| thread.id.clone())
            .collect::<Vec<_>>();
        if !active.is_empty() && !force {
            return Err(EngineError::Conflict(format!(
                "agent '{agent_id}' has active threads and cannot be archived without force: {}",
                active.join(", ")
            )));
        }
        if force {
            let _ = self
                .db()
                .update_agent_status(agent_id, AgentStatus::Paused)
                .await;
            for thread in &threads {
                if let Some(worktree) = thread.worktree_path.as_deref() {
                    if Path::new(worktree).is_dir() {
                        let _ = opensui_worktree::CheckpointManager::capture(
                            worktree,
                            &thread.id,
                            Utc::now().timestamp_micros(),
                        )
                        .await;
                    }
                }
            }
        }
        let agent = self.db().archive_agent(agent_id, Utc::now()).await?;
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                "agent.archive",
                Some("agent"),
                Some(agent_id),
                None,
                Some(agent_id),
                json!({"force": force, "active_thread_count": active.len()}),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AgentStatusChanged {
            agent_id: agent.id.clone(),
            status: agent.status,
            active_children: 0,
        });
        Ok(agent)
    }

    pub async fn restore_agent(&self, agent_id: &str) -> EngineResult<Agent> {
        let agent = self.db().restore_agent(agent_id, Utc::now()).await?;
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                "agent.restore",
                Some("agent"),
                Some(agent_id),
                None,
                Some(agent_id),
                json!({"restored": true}),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AgentStatusChanged {
            agent_id: agent.id.clone(),
            status: agent.status,
            active_children: 0,
        });
        Ok(agent)
    }

    pub async fn uninstall_acp_agent(
        &self,
        agent_id: &str,
    ) -> EngineResult<(bool, opensui_acp::AcpRegistryCatalogSnapshot)> {
        let manager = self
            .acp_registry()
            .ok_or_else(|| invalid("ACP registry manager is not attached to this engine"))?;
        let uninstalled = manager.uninstall_agent(agent_id)?;
        self.refresh_acp_registry_providers();
        let catalog = manager.catalog_snapshot();
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                "acp_registry.agent_uninstall",
                Some("acp_agent"),
                Some(agent_id),
                None,
                None,
                json!({"uninstalled": uninstalled}),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AcpRegistryUpdated {
            action: "agent_uninstalled".into(),
            agent_id: Some(agent_id.into()),
            version: None,
            details: json!({"uninstalled": uninstalled}),
        });
        Ok((uninstalled, catalog))
    }

    pub async fn update_acp_agent_config(
        &self,
        agent_id: &str,
        req: AcpAgentConfigUpdateRequest,
    ) -> EngineResult<(
        Option<opensui_acp::AcpAgentOverride>,
        opensui_acp::AcpRegistryCatalogSnapshot,
    )> {
        let manager = self
            .acp_registry()
            .ok_or_else(|| invalid("ACP registry manager is not attached to this engine"))?;
        let reset_override = req.reset_override;
        let mut override_entry = manager.update_agent_override(
            agent_id,
            req.disabled,
            req.pinned_version,
            req.reset_override,
        )?;
        if reset_override {
            override_entry = None;
        }
        self.refresh_acp_registry_providers();
        let catalog = manager.catalog_snapshot();
        let _ = self
            .audit()
            .record(
                "user",
                "owner",
                "acp_registry.agent_config_update",
                Some("acp_agent"),
                Some(agent_id),
                None,
                None,
                json!({
                    "disabled": override_entry.as_ref().map(|entry| entry.disabled),
                    "pinned_version_present": override_entry.as_ref().and_then(|entry| entry.pinned_or_version().map(|_| true)).unwrap_or(false),
                    "reset_override": req.reset_override,
                }),
            )
            .await;
        self.broadcast_ws(WsServerEvent::AcpRegistryUpdated {
            action: "agent_config_updated".into(),
            agent_id: Some(agent_id.into()),
            version: None,
            details: json!({"configured": override_entry.is_some()}),
        });
        Ok((override_entry, catalog))
    }

    pub async fn validate_directory(&self, path: &str) -> EngineResult<ValidateDirResponse> {
        if path.trim().is_empty() || path.contains('\0') {
            return Err(invalid(
                "directory path must be non-empty and must not contain NUL",
            ));
        }
        let raw = PathBuf::from(path);
        if !raw.is_absolute() {
            return Ok(ValidateDirResponse {
                valid: false,
                exists: false,
                is_dir: false,
                is_git_repo: false,
                canonical_path: None,
                git_branch: None,
                message: "path must be absolute".to_string(),
            });
        }
        let (mut response, head_is_special) = crate::fs::run_gated_fs(
            self.fs_io_gate.clone(),
            Duration::from_secs(5),
            "OpenSUI couldn't validate that folder in time.",
            move || {
                let response = validate_directory_blocking(&raw);
                let head_is_special = response
                    .canonical_path
                    .as_deref()
                    .and_then(|path| crate::fs::nearest_git_worktree_info(Path::new(path)))
                    .is_some_and(|info| crate::fs::git_head_may_block(&info.git_dir));
                Ok((response, head_is_special))
            },
        )
        .await?;
        // Git's own answer is exact for every repository layout (bare repos, core.bare values,
        // gitfiles, core.worktree, reftable). The structural answer above stays when git is
        // missing, the filesystem gate is busy, git hangs, or HEAD is a FIFO or device.
        if response.valid && !head_is_special {
            if let Some(canonical) = response.canonical_path.clone() {
                let structural_branch = response.git_branch.clone();
                if let Some((inside, branch)) = self
                    .git_cli_worktree_answer(Path::new(&canonical), structural_branch)
                    .await
                {
                    response.is_git_repo = inside;
                    response.git_branch = if inside { branch } else { None };
                    response.message = if inside {
                        "valid git repository directory".to_string()
                    } else {
                        "valid directory (not a git repository)".to_string()
                    };
                }
            }
        }
        Ok(response)
    }

    /// Ask `git` whether `dir` is inside a work tree, and for its branch. Bounded by the shared
    /// filesystem gate and a short timeout; a git that hangs is killed when its future drops.
    /// `None` means git could not give an answer, so the caller keeps its structural one.
    async fn git_cli_worktree_answer(
        &self,
        dir: &Path,
        structural_branch: Option<String>,
    ) -> Option<(bool, Option<String>)> {
        let _permit = crate::fs::acquire_fs_io_permit(&self.fs_io_gate)
            .await
            .ok()?;
        match run_git_probe(dir, &["rev-parse", "--is-inside-work-tree"]).await? {
            GitProbe::Output(text) => match text.trim() {
                "true" => {
                    let probe =
                        run_git_probe(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await;
                    Some((true, branch_from_probe(probe, structural_branch)))
                }
                "false" => Some((false, None)),
                _ => None,
            },
            GitProbe::NotARepository => Some((false, None)),
            GitProbe::Failed => None,
        }
    }
}

/// The branch to report once git has said "inside a work tree". A clean `symbolic-ref` answer
/// wins; a failure means HEAD is detached (no branch); no answer at all (git hung or vanished)
/// keeps the branch the structural walk read from HEAD.
fn branch_from_probe(probe: Option<GitProbe>, structural_branch: Option<String>) -> Option<String> {
    match probe {
        Some(GitProbe::Output(name)) => {
            Some(name.trim().to_string()).filter(|name| !name.is_empty())
        }
        Some(GitProbe::NotARepository | GitProbe::Failed) => None,
        None => structural_branch,
    }
}

const GIT_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

enum GitProbe {
    Output(String),
    NotARepository,
    Failed,
}

/// The command for one read-only git query in `dir`. It starts from an empty environment: only
/// `PATH` (plus what Windows needs to start a process) is inherited, so nothing in the daemon's
/// environment can redirect discovery (`GIT_DIR`, `GIT_CEILING_DIRECTORIES`, ...), inject or
/// trust configuration (`GIT_CONFIG_*`, `HOME`, `XDG_CONFIG_HOME`), or write traces (`GIT_TRACE*`).
/// System and global config are off, prompts and optional locks are off, and fsmonitor is off.
fn git_probe_command(dir: &Path, args: &[&str]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    for name in ["SystemRoot", "WINDIR", "PATHEXT", "TEMP", "TMP", "ComSpec"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    command
}

/// Run one read-only git query in `dir`. `None` means git is missing or timed out (the child is
/// killed when the dropped future releases it).
async fn run_git_probe(dir: &Path, args: &[&str]) -> Option<GitProbe> {
    let mut command = git_probe_command(dir, args);
    let output = match tokio::time::timeout(GIT_PROBE_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        _ => return None,
    };
    if output.status.success() {
        return Some(GitProbe::Output(
            String::from_utf8_lossy(&output.stdout).into_owned(),
        ));
    }
    if String::from_utf8_lossy(&output.stderr).contains("not a git repository") {
        Some(GitProbe::NotARepository)
    } else {
        Some(GitProbe::Failed)
    }
}

fn validate_directory_blocking(raw: &Path) -> ValidateDirResponse {
    let missing = |message: &str| ValidateDirResponse {
        valid: false,
        exists: false,
        is_dir: false,
        is_git_repo: false,
        canonical_path: None,
        git_branch: None,
        message: message.to_string(),
    };
    let metadata = match std::fs::metadata(raw) {
        Ok(metadata) => metadata,
        Err(_) => return missing("path does not exist"),
    };
    if !metadata.is_dir() {
        return ValidateDirResponse {
            valid: false,
            exists: true,
            is_dir: false,
            is_git_repo: false,
            canonical_path: None,
            git_branch: None,
            message: "path exists but is not a directory".to_string(),
        };
    }
    let canonical = match std::fs::canonicalize(raw).map(crate::fs::strip_verbatim_prefix) {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return missing("path does not exist");
        }
        Err(_) => {
            return ValidateDirResponse {
                valid: false,
                exists: true,
                is_dir: true,
                is_git_repo: false,
                canonical_path: None,
                git_branch: None,
                message: "path could not be validated".to_string(),
            };
        }
    };
    let Some(canonical_string) = canonical.to_str().map(str::to_string) else {
        return ValidateDirResponse {
            valid: false,
            exists: true,
            is_dir: true,
            is_git_repo: false,
            canonical_path: None,
            git_branch: None,
            message: "OpenSUI can't use this folder because its path isn't valid text.".to_string(),
        };
    };
    let git = crate::fs::nearest_git_worktree_info(&canonical);
    let is_git_repo = git.is_some();
    let git_branch = git.and_then(|info| info.branch);
    ValidateDirResponse {
        valid: true,
        exists: true,
        is_dir: true,
        is_git_repo,
        canonical_path: Some(canonical_string),
        git_branch,
        message: if is_git_repo {
            "valid git repository directory".to_string()
        } else {
            "valid directory (not a git repository)".to_string()
        },
    }
}

fn canonical_env_names() -> std::collections::HashSet<String> {
    [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "DEVIN_API_KEY",
        "OPENCODE_API_KEY",
        "LOCAL_API_KEY",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn provider_control_execution_error(provider: &str, err: EngineError) -> ProviderError {
    ProviderError::ExecutionFailed {
        provider: provider.to_string(),
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn git_probe_starts_from_an_empty_environment() {
        let command = git_probe_command(Path::new("/tmp"), &["rev-parse", "--is-inside-work-tree"]);
        let mut names: Vec<String> = command
            .as_std()
            .get_envs()
            .filter(|(_, value)| value.is_some())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut expected = vec![
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_OPTIONAL_LOCKS",
            "GIT_TERMINAL_PROMPT",
            "LC_ALL",
        ];
        if std::env::var_os("PATH").is_some() {
            expected.push("PATH");
        }
        expected.sort();
        #[cfg(not(windows))]
        assert_eq!(names, expected);
        // Nothing else from the daemon's environment can reach git.
        assert!(!names
            .iter()
            .any(|name| name == "HOME" || name.starts_with("GIT_DIR")));
    }

    #[test]
    fn branch_probe_falls_back_only_when_git_gave_no_answer() {
        let structural = Some("main".to_string());
        assert_eq!(
            branch_from_probe(
                Some(GitProbe::Output("feature/x\n".into())),
                structural.clone()
            ),
            Some("feature/x".to_string())
        );
        // A failed symbolic-ref means a detached HEAD: there is no branch to show.
        assert_eq!(
            branch_from_probe(Some(GitProbe::Failed), structural.clone()),
            None
        );
        // Git hung or vanished: keep what the structural walk read from HEAD.
        assert_eq!(branch_from_probe(None, structural.clone()), structural);
    }

    #[test]
    fn managed_claude_snapshot_sanitizes_current_and_legacy_user_state() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        let paths = [".claude/.claude.json", ".claude.json"];
        for path in paths {
            let state = json!({
                "oauthAccount": {"accountUuid": path},
                "hasCompletedOnboarding": true,
                "projects": {"example": {}},
                "hooks": {"fixture": []}
            });
            std::fs::write(home.path().join(path), state.to_string()).unwrap();
        }
        let mut copied = Vec::new();
        managed_auth_material(home.path(), "claude-code", |path, bytes| {
            let contents: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(
                contents,
                json!({
                    "oauthAccount": {"accountUuid": path}, "hasCompletedOnboarding": true
                })
            );
            copied.push(path.to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(copied, paths);
    }

    #[test]
    fn managed_devin_snapshot_includes_native_toml_and_redacts_its_token() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join(".local/share/devin");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("credentials.toml"),
            "access_token = \"fixture-native-access\"\n",
        )
        .unwrap();
        let registry = RedactionRegistry::new();
        let mut copied = Vec::new();
        managed_auth_material(home.path(), "devin", |rel, bytes| {
            copied.push(rel.to_string());
            opensui_acp::providers::register_auth_file_secrets(bytes, &registry);
            Ok(())
        })
        .unwrap();
        assert_eq!(copied, [".local/share/devin/credentials.toml"]);
        assert!(!registry
            .redact_text("fixture-native-access")
            .contains("fixture-native-access"));
    }

    #[cfg(unix)]
    #[test]
    fn managed_snapshot_ignores_links_at_allowlisted_paths() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("instance");
        let sibling = temp.path().join("sibling");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let marker = sibling.join("auth.json");
        std::fs::write(&marker, "fixture").unwrap();
        let directory = home.join(".codex");
        let check_empty = || {
            managed_auth_material(&home, "codex", |_, _| panic!("linked file was included"))
                .unwrap()
        };
        let empty = check_empty();
        symlink(&sibling, &directory).unwrap();
        assert_eq!(check_empty(), empty);
        std::fs::remove_file(&directory).unwrap();
        std::fs::create_dir(&directory).unwrap();
        let leaf = directory.join("auth.json");
        symlink(&marker, &leaf).unwrap();
        assert_eq!(check_empty(), empty);
        std::fs::remove_file(&leaf).unwrap();
        std::fs::hard_link(&marker, &leaf).unwrap();
        assert_eq!(check_empty(), empty);
    }
}
