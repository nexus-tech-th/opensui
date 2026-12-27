use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::acp_protocol::{AcpCommandSpec, AcpModelCatalog};
use crate::adapter::ProviderModelInfo;

pub const DEFAULT_ACP_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
pub const REGISTRY_CACHE_FILE: &str = "registry.json";
pub const REGISTRY_STATE_FILE: &str = "state.json";
pub const REGISTRY_OVERRIDES_FILE: &str = "overrides.json";
pub const REGISTRY_INSTALLED_FILE: &str = "installed.json";
pub const REGISTRY_MODELS_CACHE_FILE: &str = "models-cache.json";
pub const MODELS_CACHE_TTL_SECS: i64 = 6 * 3600;
pub const MAX_MODELS_CACHE_BYTES: u64 = 4 * 1024 * 1024;
pub const DEFAULT_MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: usize = 1024 * 1024 * 1024;
const MAX_EXTRACTED_FILE_BYTES: usize = 768 * 1024 * 1024;
pub const MAX_ARCHIVE_FILES: usize = 4_096;
const MAX_REGISTRY_BYTES: usize = 16 * 1024 * 1024;
const REGISTRY_SYNC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const ARCHIVE_DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);
const ARCHIVE_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const ARCHIVE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Error)]
pub enum AcpRegistryError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("registry agent '{0}' was not found")]
    AgentNotFound(String),
    #[error("registry agent '{0}' is disabled by local override")]
    AgentDisabled(String),
    #[error("registry agent '{agent}' has no usable distribution for target '{target}'")]
    UnsupportedDistribution { agent: String, target: String },
    #[error("registry agent '{0}' is not installed")]
    NotInstalled(String),
    #[error("registry agent '{0}' has no previous version available for rollback")]
    RollbackUnavailable(String),
    #[error("download URL '{0}' is not allowed; HTTPS is required outside loopback test servers")]
    InsecureUrl(String),
    #[error("archive exceeded the configured size cap of {max_bytes} bytes")]
    ArchiveTooLarge { max_bytes: usize },
    #[error("unsafe archive entry: {0}")]
    UnsafeArchive(String),
    #[error("invalid archive: {0}")]
    InvalidArchive(String),
    #[error("archive sha256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("invalid registry document: {0}")]
    InvalidRegistry(String),
    #[error("invalid override for agent '{agent}': {reason}")]
    InvalidOverride { agent: String, reason: String },
    #[error("registry cache is unavailable and upstream sync failed: {reason}")]
    CacheUnavailable { reason: String },
}

pub type AcpRegistryResult<T> = Result<T, AcpRegistryError>;

/// Exact strongly typed representation of the published ACP registry index.
/// Unknown forward-compatible fields are ignored deliberately while every
/// distribution field needed for safe installation is preserved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpRegistryDocument {
    pub version: String,
    #[serde(default)]
    pub agents: Vec<AcpRegistryAgent>,
    #[serde(default)]
    pub extensions: Vec<AcpRegistryAgent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpRegistryAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub website: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub license_url: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub distribution: AcpDistribution,
    #[serde(default)]
    pub preview: Option<AcpPreviewChannel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpPreviewChannel {
    pub version: String,
    pub distribution: AcpDistribution,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AcpDistribution {
    #[serde(default)]
    pub binary: Option<BTreeMap<String, AcpBinaryTarget>>,
    #[serde(default)]
    pub npx: Option<AcpNpxDistribution>,
    #[serde(default)]
    pub uvx: Option<AcpUvxDistribution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpBinaryTarget {
    pub archive: String,
    #[serde(default)]
    pub sha256: Option<String>,
    pub cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpNpxDistribution {
    pub package: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpUvxDistribution {
    pub package: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// User-owned local override file (`overrides.json`). It intentionally supports
/// both repair-oriented command replacement and version pinning without editing
/// the upstream cache.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AcpRegistryOverrides {
    #[serde(default)]
    pub agents: BTreeMap<String, AcpAgentOverride>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AcpAgentOverride {
    #[serde(default)]
    pub disabled: bool,
    /// Explicit version marker/pin. `version` is also accepted for convenience.
    #[serde(default, alias = "pinned_version")]
    pub pinned_version: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    /// Replacement executable. This is a user-managed escape hatch and is not
    /// auto-updated until the override is removed.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub distribution: Option<AcpDistribution>,
}

impl AcpAgentOverride {
    pub fn pinned_or_version(&self) -> Option<&str> {
        self.pinned_version.as_deref().or(self.version.as_deref())
    }

    pub fn is_user_managed(&self) -> bool {
        self.disabled
            || self.pinned_or_version().is_some()
            || self.command.is_some()
            || self.distribution.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpRegistryState {
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub fetched_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub registry_url: Option<String>,
    #[serde(default)]
    pub last_status: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpRegistrySource {
    Network,
    NotModified,
    CacheFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcpRegistrySyncResult {
    pub document: AcpRegistryDocument,
    pub source: AcpRegistrySource,
    pub etag: Option<String>,
    pub used_cache_fallback: bool,
    pub overridden_agents: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpDistributionKind {
    Binary,
    Npx,
    Uvx,
    Override,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpAgentLaunch {
    pub version: String,
    pub distribution_kind: AcpDistributionKind,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub install_dir: Option<PathBuf>,
    #[serde(default)]
    pub checksum_verified: bool,
    #[serde(default)]
    pub observed_sha256: Option<String>,
}

impl AcpAgentLaunch {
    pub fn command_spec(&self) -> AcpCommandSpec {
        AcpCommandSpec {
            program: self.program.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            install_dir: self.install_dir.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledAcpAgent {
    pub agent_id: String,
    pub active: AcpAgentLaunch,
    #[serde(default)]
    pub previous: Option<AcpAgentLaunch>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSyncFailure {
    pub agent_id: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSyncReport {
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
    pub failed: Vec<AcpSyncFailure>,
    pub total_catalog_agents: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpAutoUpdateMode {
    Enabled,
    Disabled,
    SyncOnly,
}

impl AcpAutoUpdateMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::SyncOnly => "sync_only",
        }
    }
}

/// Background-update posture. Manual sync/install/update operations remain available in
/// every mode; `Disabled` only suppresses the daemon's background loop.
pub fn auto_update_mode_from_env() -> AcpAutoUpdateMode {
    match std::env::var("OPENSUI_ACP_AUTO_UPDATE")
        .unwrap_or_else(|_| "true".into())
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "false" | "0" | "off" | "no" | "disabled" => AcpAutoUpdateMode::Disabled,
        "sync_only" | "sync-only" | "synconly" => AcpAutoUpdateMode::SyncOnly,
        _ => AcpAutoUpdateMode::Enabled,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpRegistryCatalogAgent {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub distribution_kind: String,
    pub installed: bool,
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub previous_version: Option<String>,
    pub checksum_verified: bool,
    pub update_available: bool,
    pub disabled: bool,
    #[serde(default)]
    pub pinned_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpRegistryCatalogSnapshot {
    pub version: String,
    #[serde(default)]
    pub last_synced_at: Option<DateTime<Utc>>,
    pub auto_update_enabled: bool,
    pub auto_update_mode: String,
    #[serde(default)]
    pub auto_install_on_use: bool,
    pub agents: Vec<AcpRegistryCatalogAgent>,
}

impl AcpRegistryCatalogSnapshot {
    pub fn auto_install_on_use(&self) -> bool {
        self.auto_install_on_use
    }

    pub fn set_auto_install_on_use(&mut self, enabled: bool) {
        self.auto_install_on_use = enabled;
    }
}

fn auto_install_on_use_from_env() -> bool {
    matches!(
        std::env::var("OPENSUI_ACP_AUTO_INSTALL_ON_USE")
            .unwrap_or_else(|_| "false".into())
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on" | "enabled"
    )
}

#[derive(Debug, Clone)]
pub struct EffectiveAcpRegistry {
    pub document: AcpRegistryDocument,
    pub overrides: BTreeMap<String, AcpAgentOverride>,
}

/// Registry cache, secure binary installer, override merger, updater, and rollback manager.
#[derive(Debug)]
struct RegistryFileLock {
    file: std::fs::File,
}

impl RegistryFileLock {
    fn acquire(path: &Path) -> AcpRegistryResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if result != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        #[cfg(windows)]
        file.lock()?;
        Ok(Self { file })
    }
}

impl Drop for RegistryFileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
        #[cfg(windows)]
        let _ = self.file.unlock();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedAgentModels {
    pub models: Vec<ProviderModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_config_option_id: Option<String>,
    pub cached_at: DateTime<Utc>,
}

impl CachedAgentModels {
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        let age = now.signed_duration_since(self.cached_at).num_seconds();
        (-60..MODELS_CACHE_TTL_SECS).contains(&age)
    }
}

#[derive(Debug, Clone)]
pub struct AcpRegistryManager {
    data_dir: PathBuf,
    registry_url: String,
    client: reqwest::Client,
    max_archive_bytes: usize,
    allow_insecure_loopback_for_tests: bool,
    allow_unverified_hashless_binaries: bool,
    auto_install_on_use: Arc<AtomicBool>,
    models_cache: Arc<RwLock<Option<HashMap<String, CachedAgentModels>>>>,
}

impl AcpRegistryManager {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let url = std::env::var("OPENSUI_ACP_REGISTRY_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_ACP_REGISTRY_URL.to_string());
        Self::with_registry_url(data_dir, url)
    }

    pub fn with_registry_url(
        data_dir: impl Into<PathBuf>,
        registry_url: impl Into<String>,
    ) -> Self {
        let max_archive_bytes = std::env::var("OPENSUI_ACP_MAX_ARCHIVE_BYTES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_ARCHIVE_BYTES)
            .clamp(1024 * 1024, 1024 * 1024 * 1024);
        let client = reqwest::Client::builder()
            .user_agent(concat!("opensui-acp/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(ARCHIVE_CONNECT_TIMEOUT)
            .read_timeout(ARCHIVE_READ_TIMEOUT)
            .timeout(REGISTRY_SYNC_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("ACP registry HTTP client");
        Self {
            data_dir: data_dir.into(),
            registry_url: registry_url.into(),
            client,
            max_archive_bytes,
            allow_insecure_loopback_for_tests: false,
            allow_unverified_hashless_binaries: false,
            auto_install_on_use: Arc::new(AtomicBool::new(auto_install_on_use_from_env())),
            models_cache: Arc::new(RwLock::new(None)),
        }
    }

    /// Explicitly permit plaintext loopback HTTP solely for hermetic offline
    /// tests. Production constructors leave this disabled.
    pub fn allow_insecure_loopback_for_tests(mut self) -> Self {
        self.allow_insecure_loopback_for_tests = true;
        self
    }

    /// Explicitly trust upstream binary entries that omit sha256. Installed
    /// records still pin the observed digest and subsequent verification can
    /// detect corruption or replacement.
    pub fn allow_unverified_hashless_binaries(mut self) -> Self {
        self.allow_unverified_hashless_binaries = true;
        self
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn auto_install_on_use(&self) -> bool {
        self.auto_install_on_use.load(AtomicOrdering::SeqCst)
    }

    pub fn set_auto_install_on_use(&self, enabled: bool) {
        self.auto_install_on_use
            .store(enabled, AtomicOrdering::SeqCst);
    }

    pub fn registry_dir(&self) -> PathBuf {
        self.data_dir.join("acp-registry")
    }

    pub fn registry_url(&self) -> &str {
        &self.registry_url
    }

    fn registry_file(&self) -> PathBuf {
        self.registry_dir().join(REGISTRY_CACHE_FILE)
    }

    fn state_file(&self) -> PathBuf {
        self.registry_dir().join(REGISTRY_STATE_FILE)
    }

    fn overrides_file(&self) -> PathBuf {
        self.registry_dir().join(REGISTRY_OVERRIDES_FILE)
    }

    fn installed_file(&self) -> PathBuf {
        self.registry_dir().join(REGISTRY_INSTALLED_FILE)
    }

    fn models_cache_file(&self) -> PathBuf {
        self.registry_dir().join(REGISTRY_MODELS_CACHE_FILE)
    }

    /// Return cached discovered models for an ACP registry agent (hydrating lazily
    /// from `models-cache.json` once per manager instance).
    pub fn cached_models(&self, agent_id: &str) -> Option<CachedAgentModels> {
        {
            let guard = self
                .models_cache
                .read()
                .expect("ACP models cache read lock");
            if let Some(map) = guard.as_ref() {
                return map.get(agent_id).cloned();
            }
        }
        let disk = self.read_models_cache_from_disk();
        let mut guard = self
            .models_cache
            .write()
            .expect("ACP models cache write lock");
        let map = guard.get_or_insert(disk);
        map.get(agent_id).cloned()
    }

    /// Persist a non-empty discovered model catalog atomically to `models-cache.json`
    /// and update the in-memory cache.
    pub fn store_cached_models(
        &self,
        agent_id: &str,
        catalog: &AcpModelCatalog,
    ) -> AcpRegistryResult<CachedAgentModels> {
        validate_agent_id(agent_id)?;
        if catalog.models.is_empty() {
            return Err(AcpRegistryError::InvalidRegistry(
                "refusing to cache empty ACP model catalog".into(),
            ));
        }
        let entry = CachedAgentModels {
            models: catalog.models.clone(),
            current_model_id: catalog.current_model_id.clone(),
            model_config_option_id: catalog.model_config_option_id.clone(),
            cached_at: Utc::now(),
        };
        let _registry_lock = self.lock_registry()?;
        let mut disk = self.read_models_cache_from_disk();
        disk.insert(agent_id.to_string(), entry.clone());
        write_file_atomic(
            &self.models_cache_file(),
            serde_json::to_string_pretty(&disk)?.as_bytes(),
        )?;
        let mut guard = self
            .models_cache
            .write()
            .expect("ACP models cache write lock");
        *guard = Some(disk);
        Ok(entry)
    }

    /// Refresh the cached model list while preserving existing `current_model_id`
    /// and `model_config_option_id` metadata (used when refreshing opportunistically
    /// from normal turn responses).
    pub fn update_cached_models_preserving_meta(
        &self,
        agent_id: &str,
        models: Vec<ProviderModelInfo>,
    ) -> AcpRegistryResult<CachedAgentModels> {
        validate_agent_id(agent_id)?;
        if models.is_empty() {
            return Err(AcpRegistryError::InvalidRegistry(
                "refusing to cache empty ACP model catalog".into(),
            ));
        }
        let _registry_lock = self.lock_registry()?;
        let mut disk = self.read_models_cache_from_disk();
        let existing = disk.get(agent_id);
        let entry = CachedAgentModels {
            models,
            current_model_id: existing.and_then(|e| e.current_model_id.clone()),
            model_config_option_id: existing.and_then(|e| e.model_config_option_id.clone()),
            cached_at: Utc::now(),
        };
        disk.insert(agent_id.to_string(), entry.clone());
        write_file_atomic(
            &self.models_cache_file(),
            serde_json::to_string_pretty(&disk)?.as_bytes(),
        )?;
        let mut guard = self
            .models_cache
            .write()
            .expect("ACP models cache write lock");
        *guard = Some(disk);
        Ok(entry)
    }

    fn read_models_cache_from_disk(&self) -> HashMap<String, CachedAgentModels> {
        let path = self.models_cache_file();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return HashMap::new();
        };
        if !meta.file_type().is_file() || meta.len() > MAX_MODELS_CACHE_BYTES {
            return HashMap::new();
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        let Ok(file) = opts.open(&path) else {
            return HashMap::new();
        };
        let mut bytes = Vec::new();
        if file
            .take(MAX_MODELS_CACHE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_MODELS_CACHE_BYTES
        {
            return HashMap::new();
        }
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    fn agents_dir(&self) -> PathBuf {
        self.registry_dir().join("agents")
    }

    /// Synchronize the upstream registry with ETag revalidation, offline cache
    /// fallback, and local override merging. Network bytes are capped and the
    /// cache is replaced only after a complete valid document has been parsed.
    pub async fn sync_registry(&self) -> AcpRegistryResult<AcpRegistrySyncResult> {
        std::fs::create_dir_all(self.registry_dir())?;
        let prior_state = self.read_state().unwrap_or_default();
        let mut request = self.client.get(&self.registry_url);
        if let Some(etag) = prior_state.etag.as_ref().filter(|v| !v.trim().is_empty()) {
            request = request.header(IF_NONE_MATCH, etag);
        }

        let response = match send_validated_request(
            request,
            self.allow_insecure_loopback_for_tests,
            REGISTRY_SYNC_TIMEOUT,
        )
        .await
        {
            Ok(response) => response,
            Err(err) => {
                if let Ok(document) = self.read_cached_registry() {
                    let (document, overridden_agents) = self.apply_overrides(document)?;
                    return Ok(AcpRegistrySyncResult {
                        document,
                        source: AcpRegistrySource::CacheFallback,
                        etag: prior_state.etag,
                        used_cache_fallback: true,
                        overridden_agents,
                    });
                }
                return Err(AcpRegistryError::CacheUnavailable {
                    reason: err.to_string(),
                });
            }
        };

        if response.status() == StatusCode::NOT_MODIFIED {
            let document =
                self.read_cached_registry()
                    .map_err(|err| AcpRegistryError::CacheUnavailable {
                        reason: format!(
                            "upstream returned 304 but local cache is unreadable: {err}"
                        ),
                    })?;
            let etag = prior_state.etag.clone();
            self.write_state(&AcpRegistryState {
                etag: etag.clone(),
                fetched_at: Some(Utc::now()),
                registry_url: Some(self.registry_url.clone()),
                last_status: Some("not_modified".into()),
            })?;
            let (document, overridden_agents) = self.apply_overrides(document)?;
            return Ok(AcpRegistrySyncResult {
                document,
                source: AcpRegistrySource::NotModified,
                etag,
                used_cache_fallback: false,
                overridden_agents,
            });
        }

        if !response.status().is_success() {
            let status = response.status();
            if let Ok(document) = self.read_cached_registry() {
                let (document, overridden_agents) = self.apply_overrides(document)?;
                return Ok(AcpRegistrySyncResult {
                    document,
                    source: AcpRegistrySource::CacheFallback,
                    etag: prior_state.etag,
                    used_cache_fallback: true,
                    overridden_agents,
                });
            }
            return Err(AcpRegistryError::CacheUnavailable {
                reason: format!("upstream returned HTTP {status} and no cache exists"),
            });
        }

        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = read_response_capped(response, MAX_REGISTRY_BYTES)
            .await
            .map_err(|err| match err {
                AcpRegistryError::ArchiveTooLarge { .. } => AcpRegistryError::InvalidRegistry(
                    format!("registry document exceeded {MAX_REGISTRY_BYTES} bytes"),
                ),
                other => other,
            })?;
        let upstream: AcpRegistryDocument = serde_json::from_slice(&bytes)?;
        validate_registry_document(&upstream)?;
        write_file_atomic(&self.registry_file(), &bytes)?;
        self.write_state(&AcpRegistryState {
            etag: etag.clone(),
            fetched_at: Some(Utc::now()),
            registry_url: Some(self.registry_url.clone()),
            last_status: Some("updated".into()),
        })?;
        let (document, overridden_agents) = self.apply_overrides(upstream)?;
        Ok(AcpRegistrySyncResult {
            document,
            source: AcpRegistrySource::Network,
            etag,
            used_cache_fallback: false,
            overridden_agents,
        })
    }

    pub fn read_cached_registry(&self) -> AcpRegistryResult<AcpRegistryDocument> {
        let bytes = std::fs::read(self.registry_file())?;
        let document: AcpRegistryDocument = serde_json::from_slice(&bytes)?;
        validate_registry_document(&document)?;
        Ok(document)
    }

    pub fn read_overrides(&self) -> AcpRegistryResult<AcpRegistryOverrides> {
        let path = self.overrides_file();
        if !path.exists() {
            return Ok(AcpRegistryOverrides::default());
        }
        let bytes = std::fs::read(path)?;
        let overrides: AcpRegistryOverrides = serde_json::from_slice(&bytes)?;
        for (agent, override_entry) in &overrides.agents {
            if let Some(command) = &override_entry.command {
                if command.trim().is_empty() || command.contains('\n') || command.contains('\r') {
                    return Err(AcpRegistryError::InvalidOverride {
                        agent: agent.clone(),
                        reason: "command must be a single executable path/name".into(),
                    });
                }
            }
        }
        Ok(overrides)
    }

    pub fn effective_registry(&self) -> AcpRegistryResult<EffectiveAcpRegistry> {
        let upstream = self.read_cached_registry()?;
        let overrides = self.read_overrides()?.agents;
        let mut document = upstream;
        for agent in document
            .agents
            .iter_mut()
            .chain(document.extensions.iter_mut())
        {
            if let Some(override_entry) = overrides.get(&agent.id) {
                if let Some(version) = override_entry.pinned_or_version() {
                    agent.version = version.to_string();
                }
                if let Some(distribution) = &override_entry.distribution {
                    agent.distribution = distribution.clone();
                }
            }
        }
        Ok(EffectiveAcpRegistry {
            document,
            overrides,
        })
    }

    fn apply_overrides(
        &self,
        mut document: AcpRegistryDocument,
    ) -> AcpRegistryResult<(AcpRegistryDocument, Vec<String>)> {
        let overrides = self.read_overrides()?.agents;
        let mut overridden = Vec::new();
        for agent in document
            .agents
            .iter_mut()
            .chain(document.extensions.iter_mut())
        {
            if let Some(override_entry) = overrides.get(&agent.id) {
                overridden.push(agent.id.clone());
                if let Some(version) = override_entry.pinned_or_version() {
                    agent.version = version.to_string();
                }
                if let Some(distribution) = &override_entry.distribution {
                    agent.distribution = distribution.clone();
                }
            }
        }
        Ok((document, overridden))
    }

    /// Catalog agents after overrides. Disabled entries remain in the cache but
    /// are hidden from install/adapter enumeration.
    pub fn list_agents(&self) -> AcpRegistryResult<Vec<AcpRegistryAgent>> {
        let effective = self.effective_registry()?;
        Ok(effective
            .document
            .agents
            .into_iter()
            .filter(|agent| {
                !effective
                    .overrides
                    .get(&agent.id)
                    .map(|entry| entry.disabled)
                    .unwrap_or(false)
            })
            .collect())
    }

    pub fn installed_agents(&self) -> AcpRegistryResult<Vec<InstalledAcpAgent>> {
        Ok(self.read_installed()?.into_values().collect::<Vec<_>>())
    }

    /// Offline-safe catalog projection for the authenticated HTTP control plane. A missing
    /// or unreadable cache never prevents daemon boot or the status endpoint; it simply
    /// produces an empty unsynced catalog while manual `sync` can retry upstream.
    pub fn catalog_snapshot(&self) -> AcpRegistryCatalogSnapshot {
        let state = self.read_state().unwrap_or_default();
        let overrides = self.read_overrides().unwrap_or_default().agents;
        let installed = self.read_installed().unwrap_or_default();
        let document = self
            .read_cached_registry()
            .unwrap_or_else(|_| AcpRegistryDocument {
                version: "unsynced".into(),
                agents: Vec::new(),
                extensions: Vec::new(),
            });
        let mode = auto_update_mode_from_env();
        let mut agents = document
            .agents
            .iter()
            .map(|agent| {
                let override_entry = overrides.get(&agent.id);
                let record = installed.get(&agent.id);
                let active = record.map(|r| &r.active);
                let distribution_kind = if override_entry
                    .and_then(|entry| entry.command.as_ref())
                    .is_some()
                {
                    "override".to_string()
                } else {
                    let distribution = override_entry
                        .and_then(|entry| entry.distribution.clone())
                        .unwrap_or_else(|| agent.distribution.clone());
                    if distribution
                        .binary
                        .as_ref()
                        .map(|binary| binary.contains_key(host_target_key()))
                        .unwrap_or(false)
                    {
                        "binary"
                    } else if distribution.npx.is_some() {
                        "npx"
                    } else if distribution.uvx.is_some() {
                        "uvx"
                    } else {
                        "unavailable"
                    }
                    .to_string()
                };
                AcpRegistryCatalogAgent {
                    id: agent.id.clone(),
                    provider_id: format!("acp:{}", agent.id),
                    name: agent.name.clone(),
                    version: agent.version.clone(),
                    description: agent.description.clone(),
                    icon: agent.icon.clone(),
                    distribution_kind,
                    installed: active.is_some(),
                    installed_version: active.map(|launch| launch.version.clone()),
                    previous_version: record
                        .and_then(|r| r.previous.as_ref())
                        .map(|launch| launch.version.clone()),
                    checksum_verified: active
                        .map(|launch| launch.checksum_verified)
                        .unwrap_or(false),
                    update_available: active
                        .map(|launch| {
                            compare_versions(&launch.version, &agent.version) == Ordering::Less
                        })
                        .unwrap_or(false),
                    disabled: override_entry.map(|entry| entry.disabled).unwrap_or(false),
                    pinned_version: override_entry
                        .and_then(|entry| entry.pinned_or_version().map(str::to_string)),
                }
            })
            .collect::<Vec<_>>();
        agents.sort_by(|a, b| a.id.cmp(&b.id));
        AcpRegistryCatalogSnapshot {
            version: document.version,
            last_synced_at: state.fetched_at,
            auto_update_enabled: mode != AcpAutoUpdateMode::Disabled,
            auto_update_mode: mode.as_str().to_string(),
            auto_install_on_use: self.auto_install_on_use(),
            agents,
        }
    }

    /// Install or resolve the newest catalog version of an agent. Binary payload
    /// downloads are HTTPS-only (loopback HTTP is allowed for offline tests),
    /// size-capped, checksum-validated when declared, extracted with traversal
    /// protection, and activated through one atomic `installed.json` replacement.
    pub async fn install_or_update_agent(
        &self,
        agent_id: &str,
    ) -> AcpRegistryResult<AcpAgentLaunch> {
        // Phase 1: short local read/validate under flock, released BEFORE any
        // async network download so Tokio worker threads never block on flock
        // across network I/O.
        let (agent, override_entry) = {
            let _registry_lock = self.lock_registry()?;
            let effective = self.effective_registry()?;
            let agent = effective
                .document
                .agents
                .iter()
                .find(|agent| agent.id == agent_id)
                .cloned()
                .ok_or_else(|| AcpRegistryError::AgentNotFound(agent_id.to_string()))?;
            let override_entry = effective.overrides.get(agent_id).cloned();
            if override_entry
                .as_ref()
                .map(|entry| entry.disabled)
                .unwrap_or(false)
            {
                return Err(AcpRegistryError::AgentDisabled(agent_id.to_string()));
            }
            if let Some(entry) = override_entry.as_ref() {
                if let Some(pinned) = entry.pinned_or_version() {
                    if entry.distribution.is_none() {
                        let upstream_version = self
                            .read_cached_registry()?
                            .agents
                            .iter()
                            .find(|candidate| candidate.id == agent_id)
                            .map(|candidate| candidate.version.clone())
                            .unwrap_or_else(|| agent.version.clone());
                        if pinned != upstream_version {
                            let already_installed = self
                                .read_installed()?
                                .get(agent_id)
                                .map(|record| {
                                    record.active.version == pinned
                                        && launch_is_usable(&record.active)
                                })
                                .unwrap_or(false);
                            if !already_installed {
                                return Err(AcpRegistryError::InvalidRegistry(format!(
                                    "pinned_version '{pinned}' has no matching registry distribution or local installation for '{agent_id}'; refusing to relabel upstream '{upstream_version}'"
                                )));
                            }
                        }
                    }
                }
            }

            let installed = self.read_installed()?;
            let override_controls_launch = override_entry
                .as_ref()
                .map(|entry| {
                    entry.command.is_some()
                        || entry.distribution.is_some()
                        || entry.args.is_some()
                        || entry.env.is_some()
                })
                .unwrap_or(false);
            if let Some(existing) = installed.get(agent_id) {
                if !override_controls_launch
                    && existing.active.version == agent.version
                    && launch_is_usable(&existing.active)
                {
                    return Ok(existing.active.clone());
                }
            }
            (agent, override_entry)
        };

        // Phase 2: download/extract outside the synchronous flock.
        let mut launch = if let Some(command) = override_entry
            .as_ref()
            .and_then(|entry| entry.command.clone())
        {
            AcpAgentLaunch {
                version: agent.version.clone(),
                distribution_kind: AcpDistributionKind::Override,
                program: command,
                args: override_entry
                    .as_ref()
                    .and_then(|entry| entry.args.clone())
                    .unwrap_or_default(),
                env: override_entry
                    .as_ref()
                    .and_then(|entry| entry.env.clone())
                    .unwrap_or_default(),
                install_dir: None,
                checksum_verified: false,
                observed_sha256: None,
            }
        } else {
            let distribution = override_entry
                .as_ref()
                .and_then(|entry| entry.distribution.clone())
                .unwrap_or_else(|| agent.distribution.clone());
            match select_distribution(agent_id, &distribution)? {
                SelectedDistribution::Binary(target) => {
                    self.install_binary_distribution(agent_id, &agent.version, target)
                        .await?
                }
                SelectedDistribution::Npx(package, program) => AcpAgentLaunch {
                    version: agent.version.clone(),
                    distribution_kind: AcpDistributionKind::Npx,
                    program: program.to_string_lossy().into_owned(),
                    args: std::iter::once(package.package.clone())
                        .chain(package.args.iter().cloned())
                        .collect(),
                    env: merge_env(
                        &package.env,
                        override_entry.as_ref().and_then(|entry| entry.env.clone()),
                    ),
                    install_dir: None,
                    checksum_verified: false,
                    observed_sha256: None,
                },
                SelectedDistribution::Uvx(package, program) => AcpAgentLaunch {
                    version: agent.version.clone(),
                    distribution_kind: AcpDistributionKind::Uvx,
                    program: program.to_string_lossy().into_owned(),
                    args: std::iter::once(package.package.clone())
                        .chain(package.args.iter().cloned())
                        .collect(),
                    env: merge_env(
                        &package.env,
                        override_entry.as_ref().and_then(|entry| entry.env.clone()),
                    ),
                    install_dir: None,
                    checksum_verified: false,
                    observed_sha256: None,
                },
            }
        };

        if let Some(entry) = override_entry.as_ref() {
            if let Some(args) = &entry.args {
                launch.args = args.clone();
            }
            if let Some(env) = &entry.env {
                launch.env.extend(env.clone());
            }
        }

        // Phase 3: re-acquire flock strictly around atomic `installed.json`
        // read-modify-write and final launch integrity verification.
        let _registry_lock = self.lock_registry()?;
        let mut installed = self.read_installed()?;
        let previous = installed.get(agent_id).map(|record| record.active.clone());
        installed.insert(
            agent_id.to_string(),
            InstalledAcpAgent {
                agent_id: agent_id.to_string(),
                active: launch.clone(),
                previous,
                updated_at: Utc::now(),
            },
        );
        self.write_installed(&installed)?;
        verify_launch_integrity(&launch).map_err(|reason| {
            AcpRegistryError::UnsafeArchive(format!(
                "installed launch for '{agent_id}' failed integrity validation: {reason}"
            ))
        })?;
        Ok(launch)
    }

    /// Install or update with an explicit one-shot hashless-binary trust decision. The
    /// default remains fail-closed; setting `allow_unverified_hashless` only affects this
    /// invocation and the installed launch still pins the observed executable digest.
    pub async fn install_or_update_agent_with_options(
        &self,
        agent_id: &str,
        allow_unverified_hashless: bool,
    ) -> AcpRegistryResult<AcpAgentLaunch> {
        if allow_unverified_hashless && !self.allow_unverified_hashless_binaries {
            let scoped = self.clone().allow_unverified_hashless_binaries();
            return scoped.install_or_update_agent(agent_id).await;
        }
        self.install_or_update_agent(agent_id).await
    }

    /// Return the currently active launch record without installing anything.
    pub fn installed_launch(&self, agent_id: &str) -> AcpRegistryResult<AcpAgentLaunch> {
        self.read_installed()?
            .get(agent_id)
            .map(|record| record.active.clone())
            .ok_or_else(|| AcpRegistryError::NotInstalled(agent_id.to_string()))
    }

    /// Remove an installed agent record and delete only install directories that
    /// canonicalize inside this registry root. Symlink escapes are rejected before
    /// any recursive deletion is attempted.
    pub fn uninstall_agent(&self, agent_id: &str) -> AcpRegistryResult<bool> {
        validate_agent_id(agent_id)?;
        let _registry_lock = self.lock_registry()?;
        let mut installed = self.read_installed()?;
        let Some(record) = installed.remove(agent_id) else {
            return Ok(false);
        };
        let registry_root = self.registry_dir();
        std::fs::create_dir_all(&registry_root)?;
        let canonical_root = registry_root.canonicalize()?;
        let mut dirs = Vec::new();
        for launch in [Some(record.active), record.previous].into_iter().flatten() {
            if let Some(dir) = launch.install_dir {
                if dir.exists() {
                    let canonical = dir.canonicalize()?;
                    if canonical == canonical_root || !canonical.starts_with(&canonical_root) {
                        return Err(AcpRegistryError::UnsafeArchive(format!(
                            "refusing uninstall: install directory for '{agent_id}' escapes registry root"
                        )));
                    }
                    dirs.push(canonical);
                }
            }
        }
        self.write_installed(&installed)?;
        for dir in dirs {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(true)
    }

    /// Persist local disable/pin overrides atomically. `pinned_version` uses the
    /// same double-option contract as the HTTP request: outer None leaves it
    /// unchanged, Some(None) clears it, and Some(Some(v)) pins v.
    pub fn update_agent_override(
        &self,
        agent_id: &str,
        disabled: Option<bool>,
        pinned_version: Option<Option<String>>,
        reset_override: bool,
    ) -> AcpRegistryResult<Option<AcpAgentOverride>> {
        validate_agent_id(agent_id)?;
        let _registry_lock = self.lock_registry()?;
        let mut overrides = self.read_overrides()?;
        if reset_override {
            let removed = overrides.agents.remove(agent_id);
            self.write_overrides(&overrides)?;
            return Ok(removed);
        }
        if disabled.is_none() && pinned_version.is_none() {
            return Ok(overrides.agents.get(agent_id).cloned());
        }
        let entry = overrides.agents.entry(agent_id.to_string()).or_default();
        if let Some(value) = disabled {
            entry.disabled = value;
        }
        if let Some(pin) = pinned_version {
            match pin {
                Some(version) => {
                    validate_version_component(&version)?;
                    entry.pinned_version = Some(version);
                    entry.version = None;
                }
                None => {
                    entry.pinned_version = None;
                    entry.version = None;
                }
            }
        }
        let result = if entry.is_user_managed()
            || entry.command.is_some()
            || entry.args.is_some()
            || entry.env.is_some()
        {
            Some(entry.clone())
        } else {
            overrides.agents.remove(agent_id);
            None
        };
        self.write_overrides(&overrides)?;
        Ok(result)
    }

    /// Atomically swap the active launch with the retained previous launch.
    /// The just-replaced active launch becomes the new rollback target, so a
    /// mistaken rollback itself is reversible.
    pub fn rollback_agent(&self, agent_id: &str) -> AcpRegistryResult<AcpAgentLaunch> {
        let _registry_lock = self.lock_registry()?;
        let mut installed = self.read_installed()?;
        let record = installed
            .get_mut(agent_id)
            .ok_or_else(|| AcpRegistryError::NotInstalled(agent_id.to_string()))?;
        let previous = record
            .previous
            .take()
            .ok_or_else(|| AcpRegistryError::RollbackUnavailable(agent_id.to_string()))?;
        verify_launch_integrity(&previous).map_err(|reason| {
            AcpRegistryError::UnsafeArchive(format!(
                "rollback target for '{agent_id}' failed integrity validation: {reason}"
            ))
        })?;
        let current = std::mem::replace(&mut record.active, previous);
        record.previous = Some(current);
        record.updated_at = Utc::now();
        let active = record.active.clone();
        self.write_installed(&installed)?;
        Ok(active)
    }

    /// Revalidate the registry and update all installed entries that are older
    /// than the newest catalog versions. Explicit user-managed pins/commands are
    /// never rewritten by the auto-updater.
    pub async fn auto_update_installed(&self) -> AcpRegistryResult<AcpSyncReport> {
        let sync = self.sync_registry().await?;
        let effective = self.effective_registry()?;
        let catalog: HashMap<String, AcpRegistryAgent> = sync
            .document
            .agents
            .iter()
            .map(|agent| (agent.id.clone(), agent.clone()))
            .collect();
        let installed = self.read_installed()?;
        let mut report = AcpSyncReport {
            total_catalog_agents: catalog.len(),
            ..AcpSyncReport::default()
        };

        for (agent_id, record) in installed {
            let Some(latest) = catalog.get(&agent_id) else {
                report.unchanged.push(agent_id);
                continue;
            };
            if effective
                .overrides
                .get(&agent_id)
                .map(AcpAgentOverride::is_user_managed)
                .unwrap_or(false)
            {
                report.unchanged.push(agent_id);
                continue;
            }
            if compare_versions(&record.active.version, &latest.version) != Ordering::Less {
                report.unchanged.push(agent_id);
                continue;
            }
            match self.install_or_update_agent(&agent_id).await {
                Ok(_) => report.updated.push(agent_id),
                Err(err) => report.failed.push(AcpSyncFailure {
                    agent_id,
                    error: err.to_string(),
                }),
            }
        }
        report.updated.sort();
        report.unchanged.sort();
        report.failed.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        Ok(report)
    }

    async fn install_binary_distribution(
        &self,
        agent_id: &str,
        version: &str,
        target: &AcpBinaryTarget,
    ) -> AcpRegistryResult<AcpAgentLaunch> {
        validate_agent_id(agent_id)?;
        validate_version_component(version)?;
        validate_url_shape(&target.archive, self.allow_insecure_loopback_for_tests)?;
        let bytes = download_capped(
            &self.client,
            &target.archive,
            self.max_archive_bytes,
            self.allow_insecure_loopback_for_tests,
        )
        .await?;
        if target.sha256.is_none() && !self.allow_unverified_hashless_binaries {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "binary artifact '{}' does not declare sha256; set allow_unverified_hashless_binaries explicitly to trust it",
                target.archive
            )));
        }

        let staging = self.registry_dir().join("staging").join(format!(
            "{}-{}",
            sanitize_path_component(agent_id),
            uuid::Uuid::new_v4().simple()
        ));
        let version_dir = self
            .agents_dir()
            .join(sanitize_path_component(agent_id))
            .join(sanitize_path_component(version));
        let relative_cmd = validate_archive_command(&target.cmd).map_err(|reason| {
            AcpRegistryError::UnsafeArchive(format!("invalid cmd '{}': {reason}", target.cmd))
        })?;
        struct StagingCleanupGuard<'a> {
            path: &'a Path,
            armed: bool,
        }
        impl Drop for StagingCleanupGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let _ = std::fs::remove_dir_all(self.path);
                }
            }
        }
        std::fs::create_dir_all(&staging)?;
        let mut staging_guard = StagingCleanupGuard {
            path: &staging,
            armed: true,
        };
        let executable_sha256 = tokio::task::spawn_blocking({
            let staging = staging.clone();
            let archive = target.archive.clone();
            let expected_archive_sha256 = target.sha256.clone();
            let relative_cmd = relative_cmd.clone();
            let declared_cmd = target.cmd.clone();
            move || -> AcpRegistryResult<String> {
                if let Some(expected) = expected_archive_sha256 {
                    let actual = sha256_hex(&bytes);
                    if !actual.eq_ignore_ascii_case(&expected) {
                        return Err(AcpRegistryError::ChecksumMismatch { expected, actual });
                    }
                }
                extract_archive_safely(&archive, &bytes, &staging, &relative_cmd)?;
                drop(bytes);
                let command_path = staging.join(&relative_cmd);
                if !command_path.is_file() {
                    return Err(AcpRegistryError::InvalidArchive(format!(
                        "archive did not contain command '{}' at the registry-declared path",
                        declared_cmd
                    )));
                }
                let executable_sha256 = sha256_file(&command_path)?;
                mark_executable(&command_path)?;
                Ok(executable_sha256)
            }
        })
        .await
        .map_err(|err| {
            AcpRegistryError::InvalidArchive(format!("extractor task failed: {err}"))
        })??;

        if let Some(parent) = version_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if version_dir.exists() {
            // Version directories are immutable. Never move an active version
            // aside to create a replacement window. A same-version install is
            // accepted only when the executable content is byte-identical;
            // otherwise the upstream artifact mutated under one version tag and
            // is rejected fail-closed.
            let existing = version_dir.join(&relative_cmd);
            let existing_sha256 = tokio::task::spawn_blocking(move || sha256_file(&existing))
                .await
                .map_err(|err| {
                    AcpRegistryError::InvalidArchive(format!("hasher task failed: {err}"))
                })?
                .map_err(AcpRegistryError::Io)?;
            if existing_sha256 != executable_sha256 {
                return Err(AcpRegistryError::UnsafeArchive(format!(
                    "version '{version}' is already installed with different executable content"
                )));
            }
        } else {
            std::fs::rename(&staging, &version_dir)?;
            staging_guard.armed = false;
        }

        Ok(AcpAgentLaunch {
            version: version.to_string(),
            distribution_kind: AcpDistributionKind::Binary,
            program: version_dir.join(relative_cmd).to_string_lossy().to_string(),
            args: target.args.clone(),
            env: target.env.clone(),
            install_dir: Some(version_dir),
            checksum_verified: target.sha256.is_some(),
            observed_sha256: Some(executable_sha256),
        })
    }

    fn lock_registry(&self) -> AcpRegistryResult<RegistryFileLock> {
        RegistryFileLock::acquire(&self.registry_dir().join("registry.lock"))
    }

    fn read_state(&self) -> AcpRegistryResult<AcpRegistryState> {
        let path = self.state_file();
        if !path.exists() {
            return Ok(AcpRegistryState::default());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    fn write_state(&self, state: &AcpRegistryState) -> AcpRegistryResult<()> {
        write_file_atomic(
            &self.state_file(),
            serde_json::to_string_pretty(state)?.as_bytes(),
        )
    }

    fn read_installed(&self) -> AcpRegistryResult<HashMap<String, InstalledAcpAgent>> {
        let path = self.installed_file();
        if !path.exists() {
            return Ok(HashMap::new());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    fn write_installed(
        &self,
        installed: &HashMap<String, InstalledAcpAgent>,
    ) -> AcpRegistryResult<()> {
        write_file_atomic(
            &self.installed_file(),
            serde_json::to_string_pretty(installed)?.as_bytes(),
        )
    }

    fn write_overrides(&self, overrides: &AcpRegistryOverrides) -> AcpRegistryResult<()> {
        write_file_atomic(
            &self.overrides_file(),
            serde_json::to_string_pretty(overrides)?.as_bytes(),
        )
    }
}

#[derive(Debug)]
enum SelectedDistribution<'a> {
    Binary(&'a AcpBinaryTarget),
    Npx(&'a AcpNpxDistribution, PathBuf),
    Uvx(&'a AcpUvxDistribution, PathBuf),
}

fn select_distribution<'a>(
    agent_id: &str,
    distribution: &'a AcpDistribution,
) -> AcpRegistryResult<SelectedDistribution<'a>> {
    let target = host_target_key();
    if let Some(binary) = &distribution.binary {
        if let Some(target_distribution) = binary.get(target) {
            return Ok(SelectedDistribution::Binary(target_distribution));
        }
    }
    if let Some(npx) = &distribution.npx {
        validate_package_spec(&npx.package)?;
        if let Some(resolved) = crate::providers::resolve_executable_on_path("npx") {
            return Ok(SelectedDistribution::Npx(npx, resolved));
        }
    }
    if let Some(uvx) = &distribution.uvx {
        validate_package_spec(&uvx.package)?;
        if let Some(resolved) = crate::providers::resolve_executable_on_path("uvx") {
            return Ok(SelectedDistribution::Uvx(uvx, resolved));
        }
    }
    Err(AcpRegistryError::UnsupportedDistribution {
        agent: agent_id.to_string(),
        target: target.to_string(),
    })
}

pub fn host_target_key() -> &'static str {
    if cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "musl"
    )) {
        "linux-x86_64-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(
        target_os = "linux",
        target_arch = "aarch64",
        target_env = "musl"
    )) {
        "linux-aarch64-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "darwin-x86_64"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "windows-aarch64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else {
        "unknown-unknown"
    }
}

fn validate_package_spec(spec: &str) -> AcpRegistryResult<()> {
    if spec.is_empty()
        || spec.len() > 256
        || spec.starts_with('-')
        || spec.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    ';' | '&' | '|' | '`' | '$' | '<' | '>' | '\\' | '\'' | '"' | ' ' | '\t'
                )
        })
    {
        return Err(AcpRegistryError::InvalidRegistry(format!(
            "unsafe package spec '{spec}'"
        )));
    }
    Ok(())
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub fn verify_launch_integrity(launch: &AcpAgentLaunch) -> Result<(), String> {
    if launch.distribution_kind != AcpDistributionKind::Binary {
        return Ok(());
    }
    let install_dir = launch
        .install_dir
        .as_ref()
        .ok_or_else(|| "binary launch has no install directory".to_string())?;
    let program = PathBuf::from(&launch.program);
    if !program.is_absolute() || !program.starts_with(install_dir) {
        return Err("binary executable escapes its immutable install directory".into());
    }
    if !program.is_file() {
        return Err("binary executable is missing".into());
    }
    let observed = launch
        .observed_sha256
        .as_ref()
        .ok_or_else(|| "binary launch has no pinned observed_sha256".to_string())?;
    let actual = sha256_file(&program).map_err(|err| format!("failed to read binary: {err}"))?;
    if !actual.eq_ignore_ascii_case(observed) {
        return Err(format!(
            "binary digest mismatch: expected {observed}, got {actual}"
        ));
    }
    Ok(())
}

fn launch_is_usable(launch: &AcpAgentLaunch) -> bool {
    match launch.distribution_kind {
        AcpDistributionKind::Binary => verify_launch_integrity(launch).is_ok(),
        AcpDistributionKind::Npx | AcpDistributionKind::Uvx | AcpDistributionKind::Override => {
            let path = Path::new(&launch.program);
            if path.is_absolute() {
                is_executable(path)
            } else {
                crate::providers::resolve_executable_on_path(&launch.program).is_some()
            }
        }
    }
}

fn merge_env(
    base: &BTreeMap<String, String>,
    override_env: Option<BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut out = base.clone();
    if let Some(values) = override_env {
        out.extend(values);
    }
    out
}

fn validate_registry_document(document: &AcpRegistryDocument) -> AcpRegistryResult<()> {
    if document.version.trim().is_empty() {
        return Err(AcpRegistryError::InvalidRegistry(
            "registry version must not be empty".into(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for agent in &document.agents {
        validate_agent_id(&agent.id)?;
        if agent.name.trim().is_empty() || agent.version.trim().is_empty() {
            return Err(AcpRegistryError::InvalidRegistry(format!(
                "agent '{}' has an empty name or version",
                agent.id
            )));
        }
        if !ids.insert(agent.id.clone()) {
            return Err(AcpRegistryError::InvalidRegistry(format!(
                "duplicate agent id '{}'",
                agent.id
            )));
        }
        if agent.distribution.binary.is_none()
            && agent.distribution.npx.is_none()
            && agent.distribution.uvx.is_none()
        {
            return Err(AcpRegistryError::InvalidRegistry(format!(
                "agent '{}' has no distribution",
                agent.id
            )));
        }
    }
    Ok(())
}

fn validate_agent_id(agent_id: &str) -> AcpRegistryResult<()> {
    if agent_id.len() > 128
        || agent_id.is_empty()
        || !agent_id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(AcpRegistryError::InvalidRegistry(format!(
            "invalid agent id '{agent_id}'"
        )));
    }
    Ok(())
}

fn validate_version_component(version: &str) -> AcpRegistryResult<()> {
    if version.is_empty()
        || version.len() > 128
        || matches!(version, "." | "..")
        || !version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-'))
    {
        return Err(AcpRegistryError::InvalidRegistry(format!(
            "unsafe version path component '{version}'"
        )));
    }
    Ok(())
}

fn sanitize_path_component(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn validate_url_shape(value: &str, allow_loopback_http: bool) -> AcpRegistryResult<reqwest::Url> {
    let url =
        reqwest::Url::parse(value).map_err(|_| AcpRegistryError::InsecureUrl(value.to_string()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AcpRegistryError::InsecureUrl(format!(
            "URL userinfo is forbidden: {value}"
        )));
    }
    let host = url
        .host_str()
        .ok_or_else(|| AcpRegistryError::InsecureUrl(value.to_string()))?;
    if url.scheme() == "https" {
        return Ok(url);
    }
    if allow_loopback_http && url.scheme() == "http" && is_loopback_host(host) {
        return Ok(url);
    }
    Err(AcpRegistryError::InsecureUrl(value.to_string()))
}

fn ip_is_forbidden(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let o = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || matches!(o, [100, b, _, _] if (64..=127).contains(&b))
                || matches!(o, [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _])
                || matches!(
                    o,
                    [0, _, _, _] | [192, 0, 0, _] | [198, 18 | 19, _, _] | [240..=255, _, _, _]
                )
        }
        std::net::IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return ip_is_forbidden(std::net::IpAddr::V4(mapped));
            }
            let segments = ip.segments();
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        }
    }
}

async fn resolve_validated_destination(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> AcpRegistryResult<Vec<std::net::SocketAddr>> {
    let Some(host) = url.host_str() else {
        return Err(AcpRegistryError::InsecureUrl(url.to_string()));
    };
    let port = url.port_or_known_default().unwrap_or(443);
    if allow_loopback && is_loopback_host(host) {
        return tokio::net::lookup_host((host, port))
            .await
            .map(|addresses| addresses.collect::<Vec<_>>())
            .map_err(|err| {
                AcpRegistryError::InvalidRegistry(format!(
                    "loopback DNS resolution failed for {host}: {err}"
                ))
            });
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if ip_is_forbidden(ip) {
            return Err(AcpRegistryError::InsecureUrl(format!(
                "private or non-public IP destination is forbidden: {url}"
            )));
        }
        return Ok(vec![std::net::SocketAddr::new(ip, port)]);
    }
    let addresses = tokio::net::lookup_host((host, port)).await.map_err(|err| {
        AcpRegistryError::InvalidRegistry(format!("DNS resolution failed for {host}: {err}"))
    })?;
    let validated = addresses.collect::<Vec<_>>();
    if validated.is_empty() {
        return Err(AcpRegistryError::InvalidRegistry(format!(
            "host '{host}' resolved to no addresses"
        )));
    }
    for address in &validated {
        if ip_is_forbidden(address.ip()) {
            return Err(AcpRegistryError::InsecureUrl(format!(
                "host '{host}' resolves to private or non-public IP {}",
                address.ip()
            )));
        }
    }
    Ok(validated)
}

async fn validate_network_destination(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> AcpRegistryResult<()> {
    resolve_validated_destination(url, allow_loopback)
        .await
        .map(|_| ())
}

#[cfg(test)]
async fn validate_url_security(
    value: &str,
    allow_loopback: bool,
) -> AcpRegistryResult<reqwest::Url> {
    let url = validate_url_shape(value, allow_loopback)?;
    validate_network_destination(&url, allow_loopback).await?;
    Ok(url)
}

async fn send_validated_request(
    request: reqwest::RequestBuilder,
    allow_loopback: bool,
    request_timeout: std::time::Duration,
) -> AcpRegistryResult<reqwest::Response> {
    let original = request
        .try_clone()
        .ok_or_else(|| AcpRegistryError::InvalidRegistry("request body cannot be cloned".into()))?
        .build()?;
    let deadline = tokio::time::Instant::now() + request_timeout;
    let mut current = original.url().to_string();
    let mut headers = original.headers().clone();
    for _hop in 0..=5 {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(AcpRegistryError::InvalidArchive(
                "request timed out across redirects".into(),
            ));
        }
        let url = validate_url_shape(&current, allow_loopback)?;
        let resolved = tokio::time::timeout(
            remaining,
            resolve_validated_destination(&url, allow_loopback),
        )
        .await
        .map_err(|_| AcpRegistryError::InvalidArchive("DNS resolution timed out".into()))??;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(AcpRegistryError::InvalidArchive(
                "request timed out after DNS resolution".into(),
            ));
        }
        let host = url
            .host_str()
            .ok_or_else(|| AcpRegistryError::InsecureUrl(url.to_string()))?;
        let client = reqwest::Client::builder()
            .user_agent(concat!("opensui-acp/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(ARCHIVE_CONNECT_TIMEOUT.min(remaining))
            .read_timeout(ARCHIVE_READ_TIMEOUT.min(remaining))
            .timeout(remaining)
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &resolved)
            .build()?;
        let response = client
            .get(url.clone())
            .headers(headers.clone())
            .send()
            .await?;
        if response.status().is_redirection()
            && response.status() != reqwest::StatusCode::NOT_MODIFIED
        {
            let Some(location) = response.headers().get(reqwest::header::LOCATION) else {
                return Err(AcpRegistryError::InsecureUrl(format!(
                    "redirect without Location from {url}"
                )));
            };
            let location = location
                .to_str()
                .map_err(|_| AcpRegistryError::InsecureUrl("non-UTF8 redirect location".into()))?;
            current = url
                .join(location)
                .map_err(|_| {
                    AcpRegistryError::InsecureUrl(format!("invalid redirect location '{location}'"))
                })?
                .to_string();
            headers.remove(reqwest::header::AUTHORIZATION);
            continue;
        }
        validate_network_destination(response.url(), allow_loopback).await?;
        return Ok(response);
    }
    Err(AcpRegistryError::InsecureUrl(
        "too many HTTP redirect hops".into(),
    ))
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

async fn download_capped(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
    allow_loopback: bool,
) -> AcpRegistryResult<Vec<u8>> {
    validate_url_shape(url, allow_loopback)?;
    let response =
        send_validated_request(client.get(url), allow_loopback, ARCHIVE_DOWNLOAD_TIMEOUT).await?;
    validate_network_destination(response.url(), allow_loopback).await?;
    read_response_capped(response, max_bytes).await
}

async fn read_response_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> AcpRegistryResult<Vec<u8>> {
    if response
        .content_length()
        .map(|len| len > max_bytes as u64)
        .unwrap_or(false)
    {
        return Err(AcpRegistryError::ArchiveTooLarge { max_bytes });
    }
    if !response.status().is_success() {
        return Err(AcpRegistryError::InvalidArchive(format!(
            "download returned HTTP {}",
            response.status()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AcpRegistryError::ArchiveTooLarge { max_bytes });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = match file.read(&mut buf) {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn extract_archive_safely(
    archive_url: &str,
    bytes: &[u8],
    destination: &Path,
    command_path: &Path,
) -> AcpRegistryResult<()> {
    let lower = archive_url
        .split('?')
        .next()
        .unwrap_or(archive_url)
        .to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz(bytes, destination)
    } else if lower.ends_with(".zip") {
        extract_zip(bytes, destination)
    } else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        extract_tar_bz2(bytes, destination)
    } else {
        extract_raw_binary(bytes, destination, command_path)
    }
}

fn extract_tar_gz(bytes: &[u8], destination: &Path) -> AcpRegistryResult<()> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
    extract_tar_reader(decoder, destination)
}

fn extract_tar_reader<R: Read>(reader: R, destination: &Path) -> AcpRegistryResult<()> {
    extract_tar_reader_with_limits(
        reader,
        destination,
        MAX_EXTRACTED_FILE_BYTES,
        MAX_EXTRACTED_BYTES,
    )
}

fn extract_tar_reader_with_limits<R: Read>(
    reader: R,
    destination: &Path,
    max_file_bytes: usize,
    max_total_bytes: usize,
) -> AcpRegistryResult<()> {
    let max_file_u64 = max_file_bytes as u64;
    let max_total_u64 = max_total_bytes as u64;
    let stream_cap = max_total_u64.saturating_add((MAX_ARCHIVE_FILES as u64).saturating_mul(4096));
    let mut archive = tar::Archive::new(reader.take(stream_cap));
    let entries = archive
        .entries()
        .map_err(|err| AcpRegistryError::InvalidArchive(format!("invalid tar archive: {err}")))?;
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    for entry in entries {
        let mut entry = entry
            .map_err(|err| AcpRegistryError::InvalidArchive(format!("invalid tar entry: {err}")))?;
        let entry_type = entry.header().entry_type();
        file_count += 1;
        if file_count > MAX_ARCHIVE_FILES {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive contains more than {MAX_ARCHIVE_FILES} entries"
            )));
        }
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(AcpRegistryError::UnsafeArchive(
                "tar links are rejected fail-closed".into(),
            ));
        }
        let size = entry.header().size().map_err(|err| {
            AcpRegistryError::InvalidArchive(format!("invalid tar entry size: {err}"))
        })?;
        if size > max_file_u64 {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive file exceeds {max_file_bytes} bytes"
            )));
        }
        let raw_path = entry
            .path()
            .map_err(|err| AcpRegistryError::InvalidArchive(format!("invalid tar path: {err}")))?
            .to_string_lossy()
            .to_string();
        let relative = safe_archive_path(&raw_path)?;
        let output = destination.join(&relative);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&output)?;
            continue;
        }
        if !(entry_type.is_file() || entry_type.is_contiguous()) {
            continue;
        }
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > max_total_u64 {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive expands beyond {max_total_bytes} bytes"
            )));
        }
        let mut output_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)?;
        let copied = std::io::copy(&mut entry, &mut output_file)?;
        output_file.sync_all()?;
        if copied != size {
            return Err(AcpRegistryError::InvalidArchive(format!(
                "tar entry '{}' truncated",
                raw_path
            )));
        }
        #[cfg(unix)]
        if let Ok(mode) = entry.header().mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                &output,
                std::fs::Permissions::from_mode(if mode & 0o111 != 0 {
                    mode & 0o755
                } else {
                    mode & 0o644
                }),
            )?;
        }
    }
    Ok(())
}

fn extract_tar_bz2(bytes: &[u8], destination: &Path) -> AcpRegistryResult<()> {
    let decoder = bzip2::read::BzDecoder::new(Cursor::new(bytes));
    extract_tar_reader(decoder, destination)
}

fn extract_zip(bytes: &[u8], destination: &Path) -> AcpRegistryResult<()> {
    extract_zip_with_limits(
        bytes,
        destination,
        MAX_EXTRACTED_FILE_BYTES,
        MAX_EXTRACTED_BYTES,
    )
}

fn extract_zip_with_limits(
    bytes: &[u8],
    destination: &Path,
    max_file_bytes: usize,
    max_total_bytes: usize,
) -> AcpRegistryResult<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| AcpRegistryError::InvalidArchive(format!("invalid zip archive: {err}")))?;
    if archive.len() > MAX_ARCHIVE_FILES {
        return Err(AcpRegistryError::UnsafeArchive(format!(
            "archive contains more than {MAX_ARCHIVE_FILES} files"
        )));
    }
    let max_file_u64 = max_file_bytes as u64;
    let max_total_u64 = max_total_bytes as u64;
    let mut total_bytes = 0u64;
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|err| AcpRegistryError::InvalidArchive(format!("invalid zip entry: {err}")))?;
        if file.is_symlink() {
            return Err(AcpRegistryError::UnsafeArchive(
                "zip symlinks are rejected fail-closed".into(),
            ));
        }
        let relative = safe_archive_path(file.name())?;
        let output = destination.join(&relative);
        if file.is_dir() {
            std::fs::create_dir_all(&output)?;
            continue;
        }
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let declared_size = file.size();
        if declared_size > max_file_u64 {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive file exceeds {max_file_bytes} bytes"
            )));
        }
        if total_bytes.saturating_add(declared_size) > max_total_u64 {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive expands beyond {max_total_bytes} bytes"
            )));
        }
        let remaining_budget = max_total_u64.saturating_sub(total_bytes);
        let file_limit = max_file_u64.min(remaining_budget);
        #[cfg(unix)]
        let unix_mode = file.unix_mode();
        let mut output_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)?;
        let copied = std::io::copy(
            &mut file.take(file_limit.saturating_add(1)),
            &mut output_file,
        )
        .map_err(|err| AcpRegistryError::InvalidArchive(format!("zip extraction failed: {err}")))?;
        if copied > max_file_u64 {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive file exceeds {max_file_bytes} bytes"
            )));
        }
        total_bytes = total_bytes.saturating_add(copied);
        if total_bytes > max_total_u64 {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "archive expands beyond {max_total_bytes} bytes"
            )));
        }
        output_file.sync_all()?;
        #[cfg(unix)]
        if let Some(mode) = unix_mode {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                &output,
                std::fs::Permissions::from_mode(if mode & 0o111 != 0 {
                    mode & 0o755
                } else {
                    mode & 0o644
                }),
            )?;
        }
    }
    Ok(())
}

fn extract_raw_binary(
    bytes: &[u8],
    destination: &Path,
    command_path: &Path,
) -> AcpRegistryResult<()> {
    extract_raw_binary_with_limit(bytes, destination, command_path, MAX_EXTRACTED_FILE_BYTES)
}

fn extract_raw_binary_with_limit(
    bytes: &[u8],
    destination: &Path,
    command_path: &Path,
    max_file_bytes: usize,
) -> AcpRegistryResult<()> {
    if bytes.len() > max_file_bytes {
        return Err(AcpRegistryError::UnsafeArchive(format!(
            "archive file exceeds {max_file_bytes} bytes"
        )));
    }
    let output = destination.join(command_path);
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output, bytes)?;
    Ok(())
}

fn safe_archive_path(raw: &str) -> AcpRegistryResult<PathBuf> {
    if raw.is_empty() || raw.len() > 1024 || raw.contains('\0') {
        return Err(AcpRegistryError::UnsafeArchive(format!(
            "invalid archive path '{raw}'"
        )));
    }
    if raw.starts_with('/') || raw.starts_with('\\') || raw.starts_with("//") {
        return Err(AcpRegistryError::UnsafeArchive(format!(
            "absolute archive path '{raw}'"
        )));
    }
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "path traversal archive entry '{raw}'"
            )));
        }
        if part.len() >= 2 && part.as_bytes()[1] == b':' {
            return Err(AcpRegistryError::UnsafeArchive(format!(
                "drive-qualified archive entry '{raw}'"
            )));
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        return Err(AcpRegistryError::UnsafeArchive(
            "archive entry does not name a file".into(),
        ));
    }
    // Defense in depth: verify the platform path interpretation also has no
    // root/prefix/parent components after normalization.
    if out.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(AcpRegistryError::UnsafeArchive(format!(
            "unsafe normalized archive path '{raw}'"
        )));
    }
    Ok(out)
}

fn validate_archive_command(cmd: &str) -> Result<PathBuf, String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err("command must be one non-empty path".into());
    }
    let without_dots = trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix(".\\"))
        .unwrap_or(trimmed);
    safe_archive_path(without_dots).map_err(|err| err.to_string())
}

#[cfg(unix)]
fn mark_executable(path: &Path) -> AcpRegistryResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn mark_executable(_path: &Path) -> AcpRegistryResult<()> {
    Ok(())
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> AcpRegistryResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!(
        "{}.{}.tmp",
        path.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("json"),
        uuid::Uuid::new_v4().simple()
    ));
    let result = (|| -> AcpRegistryResult<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Small semver precedence implementation for stable `X.Y.Z` versions and
/// prerelease suffixes. It intentionally does not download another dependency;
/// malformed versions compare lexically after numeric decomposition.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    fn split(version: &str) -> (Vec<u64>, Option<String>) {
        let (core, pre) = version
            .split_once('-')
            .map(|(a, b)| (a, Some(b.to_string())))
            .unwrap_or((version, None));
        let nums = core
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>();
        (nums, pre)
    }
    let (a, apre) = split(left);
    let (b, bpre) = split(right);
    for ix in 0..3 {
        let av = a.get(ix).copied().unwrap_or(0);
        let bv = b.get(ix).copied().unwrap_or(0);
        match av.cmp(&bv) {
            Ordering::Equal => {}
            ordering => return ordering,
        }
    }
    match (&apre, &bpre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => compare_prerelease(a, b),
    }
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let a: Vec<&str> = left.split('.').collect();
    let b: Vec<&str> = right.split('.').collect();
    for ix in 0..a.len().max(b.len()) {
        let Some(av) = a.get(ix) else {
            return Ordering::Less;
        };
        let Some(bv) = b.get(ix) else {
            return Ordering::Greater;
        };
        let an = av.parse::<u64>();
        let bn = bv.parse::<u64>();
        let ordering = match (an, bn) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => av.cmp(bv),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_reject_traversal_and_allow_normal_paths() {
        assert!(safe_archive_path("bin/agent").is_ok());
        assert!(safe_archive_path("./agent").is_ok());
        assert!(safe_archive_path("../evil").is_err());
        assert!(safe_archive_path("a/../../evil").is_err());
        assert!(safe_archive_path("/tmp/evil").is_err());
        assert!(safe_archive_path("C:/evil").is_err());
    }

    #[test]
    fn unsafe_version_components_are_rejected() {
        for version in ["", ".", "..", "a/b", "a\\b", "bad\0version"] {
            assert!(validate_version_component(version).is_err(), "{version:?}");
        }
        assert!(validate_version_component("1.2.3-rc.1+build").is_ok());
    }

    #[tokio::test]
    async fn ipv4_mapped_ipv6_destinations_are_rejected() {
        for url in ["https://[::ffff:127.0.0.1]/", "https://[::ffff:10.1.2.3]/"] {
            assert!(
                validate_url_security(url, false).await.is_err(),
                "{url} unexpectedly passed"
            );
        }
    }

    #[test]
    fn semantic_versions_order_stable_and_prerelease() {
        assert_eq!(compare_versions("1.0.0", "1.1.0"), Ordering::Less);
        assert_eq!(compare_versions("1.1.0", "1.1.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.2.0", "1.10.0"), Ordering::Less);
        assert_eq!(compare_versions("1.9.0-preview.1", "1.9.0"), Ordering::Less);
        assert_eq!(
            compare_versions("1.9.0-preview.10", "1.9.0-preview.2"),
            Ordering::Greater
        );
    }

    #[test]
    fn sha256_file_matches_sha256_hex_across_multi_chunk_files() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("binary.bin");
        let payload: Vec<u8> = (0..(200 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file_path, &payload).unwrap();
        assert_eq!(sha256_file(&file_path).unwrap(), sha256_hex(&payload));
    }

    #[test]
    fn archive_limits_allow_large_self_contained_binaries_and_enforce_caps() {
        const _: () = {
            assert!(DEFAULT_MAX_ARCHIVE_BYTES >= 512 * 1024 * 1024);
            assert!(MAX_EXTRACTED_FILE_BYTES >= 512 * 1024 * 1024);
            assert!(MAX_EXTRACTED_BYTES >= MAX_EXTRACTED_FILE_BYTES);
        };

        // Tar single-file and total caps fail closed.
        let mut tar_buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_buf);
            let data = vec![b'a'; 2048];
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "agent", &data[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let tar_dest = tempfile::tempdir().unwrap();
        let err =
            extract_tar_reader_with_limits(Cursor::new(&tar_buf), tar_dest.path(), 1024, 4096)
                .unwrap_err();
        assert!(err.to_string().contains("archive file exceeds 1024 bytes"));
        let tar_dest2 = tempfile::tempdir().unwrap();
        let err =
            extract_tar_reader_with_limits(Cursor::new(&tar_buf), tar_dest2.path(), 4096, 1024)
                .unwrap_err();
        assert!(err
            .to_string()
            .contains("archive expands beyond 1024 bytes"));

        // Zip single-file and total caps fail closed.
        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("agent", opts).unwrap();
            writer.write_all(&vec![b'b'; 2048]).unwrap();
            writer.finish().unwrap();
        }
        let zip_bytes = zip_buf.into_inner();
        let zip_dest = tempfile::tempdir().unwrap();
        let err = extract_zip_with_limits(&zip_bytes, zip_dest.path(), 1024, 4096).unwrap_err();
        assert!(err.to_string().contains("archive file exceeds 1024 bytes"));
        let zip_dest2 = tempfile::tempdir().unwrap();
        let err = extract_zip_with_limits(&zip_bytes, zip_dest2.path(), 4096, 1024).unwrap_err();
        assert!(err
            .to_string()
            .contains("archive expands beyond 1024 bytes"));

        // Raw binary cap fails closed.
        let raw_dest = tempfile::tempdir().unwrap();
        let err = extract_raw_binary_with_limit(
            &vec![b'c'; 2048],
            raw_dest.path(),
            Path::new("agent"),
            1024,
        )
        .unwrap_err();
        assert!(err.to_string().contains("archive file exceeds 1024 bytes"));
    }
}
