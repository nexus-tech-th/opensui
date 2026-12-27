use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use opensui_protocol::{AccessPolicy, SandboxTier};
use opensui_sandbox::{
    validate_extra_mount, ExecSpec, ExtraBindMount, NetworkPolicy, SandboxBackend, SandboxError,
    SandboxSpec, SandboxStream, Tier0LocalBackend, Tier1LinuxBwrapBackend,
    Tier2RootlessContainerBackend,
};
use opensui_vault::{has_minimum_secret_entropy, RedactionRegistry, StreamingRedactor};
use opensui_worktree::SharedToolchainCachePool;
use uuid::Uuid;

use crate::adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderModelInfo,
    ProviderModelProbeResult, ProviderTurnRequest, ProviderTurnResponse, TokenUsage,
};

pub type MockTurnHandler =
    Arc<dyn Fn(ProviderTurnRequest) -> Result<ProviderTurnResponse, ProviderError> + Send + Sync>;

/// Deterministic mock adapter for fast, zero-flakiness unit & end-to-end orchestration tests.
#[derive(Clone)]
pub struct MockProviderAdapter {
    provider_id: &'static str,
    display_name: String,
    models: Vec<String>,
    handler: MockTurnHandler,
}

impl MockProviderAdapter {
    pub fn new(
        provider_id: &'static str,
        display_name: impl Into<String>,
        models: Vec<String>,
        handler: MockTurnHandler,
    ) -> Self {
        Self {
            provider_id,
            display_name: display_name.into(),
            models,
            handler,
        }
    }

    pub fn echo(provider_id: &'static str) -> Self {
        Self::new(
            provider_id,
            format!("Mock ({provider_id})"),
            vec![format!("{provider_id}-mock-model")],
            Arc::new(|req| {
                let sid = req
                    .resume_session_id
                    .clone()
                    .unwrap_or_else(|| format!("sess_{}", Uuid::new_v4().simple()));
                Ok(ProviderTurnResponse {
                    provider_session_id: sid,
                    assistant_text: format!(
                        "[{}:{}] completed: {}",
                        req.provider, req.model, req.prompt
                    ),
                    usage: TokenUsage {
                        uncached_input_tokens: (req.prompt.len() as u64 / 4).max(16),
                        cached_input_tokens: 0,
                        output_tokens: 64,
                        reasoning_tokens: 16,
                    },
                    resumed_existing_session: req.resume_session_id.is_some(),
                    structured_output: None,
                    metadata: serde_json::json!({"mock": true}),
                })
            }),
        )
    }
}

#[async_trait]
impl ProviderAdapter for MockProviderAdapter {
    fn provider_id(&self) -> &'static str {
        self.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: self.provider_id.to_string(),
            display_name: self.display_name.clone(),
            models: self.models.clone(),
            supports_resume: true,
            supports_native_compact: true,
            supports_mcp: true,
            binary_available: true,
            installed: true,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        (self.handler)(req)
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn strict_path_enabled() -> bool {
    std::env::var("OPENSUI_STRICT_PATH").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

#[cfg(unix)]
fn parse_version_segments(raw: &str) -> Vec<u64> {
    let trimmed = raw
        .trim_start_matches(['-', '_', '.'])
        .trim_start_matches(['v', 'V']);
    let mut parts = Vec::new();
    for segment in trimmed.split(['.', '-', '_']) {
        let digits: String = segment
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        if digits.is_empty() {
            break;
        }
        if let Ok(value) = digits.parse::<u64>() {
            parts.push(value);
        }
    }
    parts
}

#[cfg(unix)]
fn versioned_bin_dirs(parent: &Path, name_prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matches: Vec<(Vec<u64>, String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let file_name = entry.file_name();
            let name = file_name.to_str()?;
            if !name_prefix.is_empty() && !name.starts_with(name_prefix) {
                return None;
            }
            let bin = entry.path().join("bin");
            if !bin.is_dir() {
                return None;
            }
            let version_tail = if name_prefix.is_empty() {
                name
            } else {
                name.strip_prefix(name_prefix).unwrap_or(name)
            };
            Some((parse_version_segments(version_tail), name.to_string(), bin))
        })
        .collect();
    // Sort descending so newest Node version takes precedence.
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    matches.into_iter().map(|(_, _, path)| path).collect()
}

/// Ordered, deduplicated directories searched for user-installed CLIs and runtimes.
/// Existing `PATH` entries always come first so caller overrides and tests win.
/// Set `OPENSUI_STRICT_PATH=1` to disable appending standard user tool locations.
pub fn augmented_tool_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |dir: PathBuf, require_exists: bool, is_system_shared: bool| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            if dir
                .as_os_str()
                .as_bytes()
                .iter()
                .any(|&b| b < 0x20 || b == 0x7f)
            {
                return;
            }
        }
        if dir
            .as_os_str()
            .to_string_lossy()
            .chars()
            .any(char::is_control)
        {
            return;
        }
        if require_exists {
            let Ok(resolved) = dir.canonicalize() else {
                return;
            };
            let Ok(meta) = std::fs::metadata(&resolved) else {
                return;
            };
            if !meta.is_dir() {
                return;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let uid = meta.uid();
                let euid = unsafe { libc::geteuid() };
                if uid != 0 && uid != euid {
                    return;
                }
                let mode = meta.mode();
                if mode & 0o002 != 0 {
                    return;
                }
                if is_system_shared && mode & 0o022 != 0 {
                    return;
                }
            }
            #[cfg(not(unix))]
            let _ = is_system_shared;
        }
        if seen.insert(dir.clone()) {
            dirs.push(dir);
        }
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            push_unique(dir, false, false);
        }
    }

    if strict_path_enabled() {
        return dirs;
    }

    #[cfg(unix)]
    {
        if let Some(home) = host_home_dir() {
            for rel in [
                ".local/bin",
                ".opencode/bin",
                ".cargo/bin",
                ".bun/bin",
                ".volta/bin",
                ".fnm/current/bin",
                ".npm-global/bin",
                ".pnpm",
                "go/bin",
            ] {
                push_unique(home.join(rel), true, false);
            }
        }
        for system_dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
        ] {
            push_unique(PathBuf::from(system_dir), true, false);
        }
        for node_bin in versioned_bin_dirs(Path::new("/opt"), "node") {
            push_unique(node_bin, true, true);
        }
        if let Some(home) = host_home_dir() {
            for nvm_bin in versioned_bin_dirs(&home.join(".nvm/versions/node"), "") {
                push_unique(nvm_bin, true, false);
            }
        }
    }

    dirs
}

/// Build an augmented `PATH` value preserving existing `PATH` precedence while
/// appending existing standard user tool directories (unless `OPENSUI_STRICT_PATH=1`).
pub fn augmented_path_env() -> Option<OsString> {
    let dirs = augmented_tool_search_dirs();
    if dirs.is_empty() {
        return None;
    }
    std::env::join_paths(dirs).ok()
}

pub(crate) fn resolve_executable_on_path(program: &str) -> Option<PathBuf> {
    let direct = Path::new(program);
    if direct.components().count() > 1 {
        return is_executable_file(direct).then(|| exact_disk_path_casing(direct));
    }
    for dir in augmented_tool_search_dirs() {
        let candidate = dir.join(program);
        let exact_candidate_is_executable_name =
            !cfg!(windows) || Path::new(program).extension().is_some();
        if exact_candidate_is_executable_name && is_executable_file(&candidate) {
            return Some(exact_disk_path_casing(&candidate));
        }
        #[cfg(windows)]
        {
            let path_exts =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in path_exts.split(';').filter(|ext| !ext.trim().is_empty()) {
                let ext = ext.trim();
                let candidate = if ext.starts_with('.') {
                    dir.join(format!("{program}{ext}"))
                } else {
                    dir.join(format!("{program}.{ext}"))
                };
                if is_executable_file(&candidate) {
                    return Some(exact_disk_path_casing(&candidate));
                }
            }
        }
    }
    None
}

fn exact_disk_path_casing(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
            let target = file_name.to_string_lossy();
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let disk_name = entry.file_name();
                    if disk_name.to_string_lossy().eq_ignore_ascii_case(&target) {
                        return parent.join(disk_name);
                    }
                }
            }
        }
    }
    path.to_path_buf()
}

pub(crate) fn binary_exists(bin: &str) -> bool {
    const MAX_BINARY_CACHE_ENTRIES: usize = 64;
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // Keying by PATH, HOME/Windows home vars, and OPENSUI_STRICT_PATH prevents a host
    // probe from poisoning tests that install temporary fake CLIs or toggle strict PATH.
    let key = format!(
        "{bin}\0{}\0{}\0{}\0{}\0{}\0{}",
        std::env::var("PATH").unwrap_or_default(),
        std::env::var("HOME").unwrap_or_default(),
        std::env::var("OPENSUI_STRICT_PATH").unwrap_or_default(),
        std::env::var("USERPROFILE").unwrap_or_default(),
        std::env::var("HOMEDRIVE").unwrap_or_default(),
        std::env::var("HOMEPATH").unwrap_or_default(),
    );
    if let Some(hit) = cache.lock().expect("provider probe cache").get(&key) {
        return *hit;
    }
    let found = resolve_executable_on_path(bin).is_some();
    let mut guard = cache.lock().expect("provider probe cache");
    if guard.len() >= MAX_BINARY_CACHE_ENTRIES {
        guard.clear();
    }
    guard.insert(key, found);
    found
}

/// Canonical environment variable used when an operator stores a provider API key
/// in the vault. The value itself is never persisted in provider instance metadata.
pub fn canonical_api_key_env_var(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "claude-code" | "acp:claude-acp" => Some("ANTHROPIC_API_KEY"),
        "codex" | "acp:codex-acp" => Some("OPENAI_API_KEY"),
        "gemini" | "acp:gemini" => Some("GEMINI_API_KEY"),
        "devin" | "acp:devin" => Some("DEVIN_API_KEY"),
        "opencode" | "acp:opencode" => Some("OPENCODE_API_KEY"),
        "local" => Some("OPENAI_API_KEY"),
        _ => None,
    }
}

fn cli_timeout() -> Duration {
    Duration::from_secs(
        std::env::var("OPENSUI_PROVIDER_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(600)
            .clamp(5, 3600),
    )
}

fn compose_cli_prompt(req: &ProviderTurnRequest) -> String {
    let mut prompt = String::new();
    append_turn_context(&mut prompt, req, true);
    prompt.push_str(&req.prompt);
    prompt
}

pub(crate) fn append_turn_context(
    out: &mut String,
    req: &ProviderTurnRequest,
    include_legacy_handoff: bool,
) {
    use opensui_protocol::TurnContextDeltaKind;
    let has_typed_handoff = req
        .turn_context_deltas
        .iter()
        .any(|delta| delta.kind == TurnContextDeltaKind::PortableHandoff);
    if include_legacy_handoff && !has_typed_handoff {
        if let Some(handoff) = &req.portable_handoff {
            let delta = crate::instructions::portable_handoff_delta(handoff);
            out.push_str(delta.content.trim());
            out.push_str("\n\n---\n\n");
        }
    }
    for delta in &req.turn_context_deltas {
        if delta.content.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(delta.content.trim());
        out.push_str("\n\n");
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn toml_basic_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn command_string(program: &str, args: &[String]) -> String {
    std::iter::once(shell_quote(program))
        .chain(args.iter().map(|arg| shell_quote(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn provider_cache_pool() -> SharedToolchainCachePool {
    if let Ok(root) = std::env::var("OPENSUI_SHARED_CACHE_ROOT") {
        return SharedToolchainCachePool::new(root);
    }
    SharedToolchainCachePool::default_home()
}

fn sandbox_exec_error(provider: &str, err: SandboxError) -> ProviderError {
    ProviderError::ExecutionFailed {
        provider: provider.into(),
        message: format!("requested sandbox tier unavailable or refused execution: {err}"),
    }
}

struct CliRunOutput {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    timed_out: bool,
}

fn path_covered_by_base_mounts(path: &Path, canonical_workspace: Option<&Path>) -> bool {
    if ["/usr", "/bin", "/sbin", "/lib", "/lib64"]
        .iter()
        .any(|root| path.starts_with(root))
    {
        return true;
    }
    if let Some(ws) = canonical_workspace {
        if path.starts_with(ws) {
            return true;
        }
    }
    false
}

fn host_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(home);
    }
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Some(profile);
        }
        if let (Some(drive), Some(path)) =
            (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            let mut combined = PathBuf::from(drive);
            combined.push(path);
            if combined.is_absolute() {
                return Some(combined);
            }
        }
    }
    None
}

/// Detect whether a canonical user-installed binary lives inside a self-contained tool
/// package tree (e.g. `~/.local/share/claude`, `~/.codex/packages`, `~/.opencode`,
/// `~/.nvm`, `~/.fnm`, `~/.volta`, `~/.bun`, `~/.mise`, `~/.asdf`, `~/.npm-global`) so
/// companion libraries/assets next to the executable are also mounted read-only.
fn tool_package_root(canonical_binary: &Path) -> Option<PathBuf> {
    let home = host_home_dir()?;
    let home_canonical = home.canonicalize().unwrap_or(home);
    let rel = canonical_binary.strip_prefix(&home_canonical).ok()?;
    let components: Vec<_> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    match components.as_slice() {
        [".local", "share", pkg, ..]
            if matches!(
                *pkg,
                "claude" | "opencode" | "fnm" | "mise" | "pnpm" | "volta" | "nvm"
            ) =>
        {
            Some(home_canonical.join(".local/share").join(pkg))
        }
        [".codex", "packages", ..] => Some(home_canonical.join(".codex/packages")),
        [dir, ..]
            if matches!(
                *dir,
                ".opencode"
                    | ".nvm"
                    | ".fnm"
                    | ".volta"
                    | ".bun"
                    | ".asdf"
                    | ".mise"
                    | ".npm-global"
            ) =>
        {
            Some(home_canonical.join(dir))
        }
        _ => None,
    }
}

fn read_shebang_interpreter(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    let header = std::str::from_utf8(&buf[..n]).ok()?;
    let first_line = header.lines().next()?;
    let rest = first_line.strip_prefix("#!")?.trim();
    let mut parts = rest.split_whitespace();
    let interp = parts.next()?;
    if interp.ends_with("/env") {
        // Skip flags like `-S` and take the target command name.
        parts.find(|p| !p.starts_with('-')).map(str::to_string)
    } else {
        Some(interp.to_string())
    }
}

fn push_validated_mount(mounts: &mut Vec<ExtraBindMount>, mount: ExtraBindMount) {
    if !mount.source.exists() {
        return;
    }
    if validate_extra_mount(&mount).is_err() {
        return;
    }
    if !mounts
        .iter()
        .any(|existing| existing.target == mount.target && existing.read_only == mount.read_only)
    {
        mounts.push(mount);
    }
}

fn push_executable_mounts(
    mounts: &mut Vec<ExtraBindMount>,
    program: &str,
    canonical_workspace: Option<&Path>,
    depth: u8,
) {
    if depth > 2 {
        return;
    }
    let Some(resolved) = resolve_executable_on_path(program) else {
        return;
    };
    let canonical = resolved.canonicalize().unwrap_or_else(|_| resolved.clone());

    if !path_covered_by_base_mounts(&canonical, canonical_workspace) {
        if let Some(pkg_root) = tool_package_root(&canonical) {
            if !path_covered_by_base_mounts(&pkg_root, canonical_workspace) {
                push_validated_mount(
                    mounts,
                    ExtraBindMount::read_only(pkg_root.clone(), pkg_root),
                );
            }
        }
        push_validated_mount(
            mounts,
            ExtraBindMount::read_only(canonical.clone(), canonical.clone()),
        );
    }
    if resolved != canonical && !path_covered_by_base_mounts(&resolved, canonical_workspace) {
        // Bind the resolved executable file directly at the symlink's path so PATH lookup
        // finds it without exposing unrelated siblings in ~/.local/bin.
        push_validated_mount(
            mounts,
            ExtraBindMount::read_only(canonical.clone(), resolved),
        );
    }
    if let Some(interp) = read_shebang_interpreter(&canonical) {
        push_executable_mounts(mounts, &interp, canonical_workspace, depth + 1);
    }
}

const MAX_COPIED_AUTH_BYTES: u64 = 256 * 1024;
const SANDBOX_HOME_PREFIX: &str = "opensui-sbx-home-";
const DEVIN_PROMPT_DIR_PREFIX: &str = "opensui-devin-prompt-";

fn is_non_secret_auth_metadata_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "token_type"
            | "tokentype"
            | "auth_mode"
            | "authmode"
            | "auth_type"
            | "authtype"
            | "key_type"
            | "keytype"
            | "key_id"
            | "keyid"
            | "scope"
            | "scopes"
            | "type"
            | "provider"
            | "mode"
            | "email"
            | "emailaddress"
            | "email_address"
            | "url"
            | "uri"
            | "endpoint"
            | "issuer"
            | "audience"
            | "client_id"
            | "clientid"
            | "account_id"
            | "accountid"
            | "user_id"
            | "userid"
            | "accountuuid"
            | "organizationuuid"
            | "organizationname"
            | "displayname"
            | "subscriptiontype"
            | "ratelimittier"
            | "billingtype"
            | "expires_at"
            | "expiresat"
            | "expires_in"
            | "expiresin"
            | "expiry"
            | "expiry_date"
            | "created_at"
            | "updated_at"
            | "last_refresh"
            | "active"
            | "old"
            | "name"
            | "label"
            | "version"
    )
}

pub(crate) fn is_sensitive_auth_key(key_lower: &str) -> bool {
    if is_non_secret_auth_metadata_key(key_lower) {
        return false;
    }
    matches!(
        key_lower,
        "access" | "refresh" | "auth" | "authorization" | "session" | "oauth"
    ) || key_lower.contains("token")
        || key_lower.contains("secret")
        || key_lower.contains("key")
        || key_lower.contains("password")
        || key_lower.contains("passwd")
        || key_lower.contains("credential")
        || key_lower.contains("cookie")
        || key_lower.contains("jwt")
        || key_lower.contains("bearer")
        || key_lower.contains("private")
        || key_lower.contains("signature")
}

fn is_trivial_auth_keyword(val: &str) -> bool {
    matches!(
        val.to_ascii_lowercase().as_str(),
        "oauth"
            | "oauth2"
            | "bearer"
            | "basic"
            | "chatgpt"
            | "claude"
            | "gemini"
            | "openai"
            | "anthropic"
            | "google"
            | "default"
            | "enabled"
            | "disabled"
    )
}

fn looks_like_iso_timestamp(val: &str) -> bool {
    let bytes = val.as_bytes();
    bytes.len() >= 20
        && bytes.len() <= 35
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b'T' || bytes[10] == b' ')
        && bytes[13] == b':'
        && bytes[16] == b':'
}

fn looks_like_high_entropy_token(val: &str) -> bool {
    if val.len() < 20 || val.chars().any(char::is_whitespace) {
        return false;
    }
    if val.starts_with("http://") || val.starts_with("https://") || val.starts_with('/') {
        return false;
    }
    if [
        "ya29.", "1//", "sk-", "eyJ", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "AIza", "AKIA",
    ]
    .iter()
    .any(|prefix| val.starts_with(prefix))
    {
        return true;
    }
    if val.len() < 24 || val.contains('@') || looks_like_iso_timestamp(val) {
        return false;
    }
    if Uuid::parse_str(val).is_ok() {
        return false;
    }
    let has_alpha = val.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = val.chars().any(|c| c.is_ascii_digit());
    has_alpha && has_digit
}

fn register_json_auth_secrets(
    value: &serde_json::Value,
    parent_key: Option<&str>,
    credential_container: bool,
    redaction: &RedactionRegistry,
) {
    match value {
        serde_json::Value::String(text) => {
            let trimmed = text.trim();
            if !has_minimum_secret_entropy(trimmed) || is_trivial_auth_keyword(trimmed) {
                return;
            }
            let key_sensitive = parent_key
                .map(|k| is_sensitive_auth_key(&k.to_ascii_lowercase()))
                .unwrap_or(false);
            let key_non_secret = parent_key
                .map(|k| is_non_secret_auth_metadata_key(&k.to_ascii_lowercase()))
                .unwrap_or(false);
            if key_sensitive
                || (!key_non_secret
                    && (credential_container || looks_like_high_entropy_token(trimmed)))
            {
                redaction.register_secret(trimmed);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                register_json_auth_secrets(item, parent_key, credential_container, redaction);
            }
        }
        serde_json::Value::Object(map) => {
            let credential_container = credential_container
                || parent_key.is_some_and(|key| is_sensitive_auth_key(&key.to_ascii_lowercase()));
            for (k, v) in map {
                register_json_auth_secrets(v, Some(k.as_str()), credential_container, redaction);
            }
        }
        _ => {}
    }
}

fn looks_like_filesystem_path(val: &str) -> bool {
    if !val.starts_with('/') {
        return false;
    }
    const OS_PREFIXES: &[&str] = &[
        "/home/",
        "/usr/",
        "/etc/",
        "/var/",
        "/tmp/",
        "/opt/",
        "/bin/",
        "/sbin/",
        "/lib/",
        "/lib64/",
        "/root/",
        "/proc/",
        "/sys/",
        "/dev/",
        "/run/",
        "/mnt/",
        "/media/",
        "/Users/",
        "/private/",
        "/System/",
        "/Applications/",
        "/Library/",
    ];
    if OS_PREFIXES.iter().any(|prefix| val.starts_with(prefix)) {
        return true;
    }
    let segs: Vec<&str> = val.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() || val.ends_with('=') {
        return false;
    }
    let is_simple_path_chars = segs.iter().all(|seg| {
        !seg.contains('+')
            && seg.len() <= 40
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    });
    let all_lower_or_simple = segs
        .iter()
        .all(|seg| !seg.chars().any(|c| c.is_ascii_uppercase()));
    is_simple_path_chars && ((segs.len() >= 2 && all_lower_or_simple) || segs.len() >= 3)
}

fn looks_like_single_raw_token(val: &str) -> bool {
    val.len() >= 16
        && !val.chars().any(char::is_whitespace)
        && !val.starts_with("http://")
        && !val.starts_with("https://")
        && !looks_like_filesystem_path(val)
        && !val.contains('@')
        && !looks_like_iso_timestamp(val)
        && Uuid::parse_str(val).is_err()
        && has_minimum_secret_entropy(val)
        && !is_trivial_auth_keyword(val)
}

/// Extract credential/token values from copied provider auth files and register them into
/// the turn-local `fork_ephemeral()` redaction registry so echoed OAuth/refresh tokens can
/// never persist into transcripts, deltas, or error logs.
pub fn register_auth_file_secrets(bytes: &[u8], redaction: &RedactionRegistry) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
        register_json_auth_secrets(&parsed, None, false, redaction);
        return;
    }
    let non_empty_lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let single_raw_line = non_empty_lines.len() == 1;
    for trimmed in non_empty_lines {
        let mut registered = false;
        let eq_pos = trimmed.find('=');
        let colon_pos = trimmed.find(':');
        let eq_key_valid = eq_pos.is_some_and(|e| {
            let lhs = trimmed[..e].trim();
            !lhs.is_empty() && !lhs.chars().any(char::is_whitespace)
        });
        let use_eq = match (eq_pos, colon_pos) {
            (Some(e), Some(c)) => e < c && eq_key_valid,
            (Some(_), None) => eq_key_valid,
            _ => false,
        };
        if use_eq {
            if let Some((_, rhs)) = trimmed.split_once('=') {
                let val = rhs
                    .trim()
                    .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '}'))
                    .trim_matches(['"', '\'']);
                if has_minimum_secret_entropy(val) && !is_trivial_auth_keyword(val) {
                    redaction.register_secret(val);
                    registered = true;
                }
            }
        } else if let Some((lhs, rhs)) = trimmed.split_once(':') {
            let key_lower = lhs
                .trim()
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                .find(|s| !s.is_empty())
                .unwrap_or("")
                .to_ascii_lowercase();
            let val = rhs
                .trim()
                .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '}'))
                .trim_matches(['"', '\'']);
            if is_sensitive_auth_key(&key_lower)
                && has_minimum_secret_entropy(val)
                && !is_trivial_auth_keyword(val)
            {
                redaction.register_secret(val);
                registered = true;
            }
        }
        if !registered
            && (looks_like_high_entropy_token(trimmed)
                || (single_raw_line && looks_like_single_raw_token(trimmed)))
        {
            redaction.register_secret(trimmed);
        }
    }
}

/// Credential paths relative to the CLI home for managed and host-auth execution.
pub fn provider_cli_auth_files(provider_id: &str) -> &'static [&'static str] {
    match provider_id.strip_prefix("acp:").unwrap_or(provider_id) {
        "claude-code" | "claude-acp" => &[
            ".claude/.credentials.json",
            ".claude/.claude.json",
            ".claude.json",
        ],
        "codex" | "codex-acp" => &[".codex/auth.json"],
        "opencode" => &[".local/share/opencode/auth.json"],
        "gemini" => &[".gemini/oauth_creds.json", ".gemini/google_accounts.json"],
        "antigravity" | "antigravity-acp" => &[
            ".gemini/antigravity-cli/antigravity-oauth-token",
            ".gemini/antigravity-cli/antigravity-oauth-token-unified",
            ".gemini/antigravity-cli/installation_id",
            ".gemini/antigravity-cli/jetski_state.pbtxt",
            ".gemini/antigravity/antigravity-oauth-token",
            ".gemini/antigravity/antigravity-oauth-token-unified",
        ],
        "devin" => &[
            ".local/share/devin/credentials.toml",
            ".devin/auth.json",
            ".devin/credentials.json",
            ".devin/cli/auth.json",
            ".devin/cli/credentials.json",
            ".config/devin/auth.json",
            ".config/devin/credentials.json",
            ".config/devin/cli/auth.json",
            ".config/devin/cli/credentials.json",
        ],
        _ => &[],
    }
}

/// Resolve an allowlisted sandbox-relative path in the host CLI's directory layout.
pub(crate) fn host_cli_auth_file(rel: &str) -> Option<PathBuf> {
    let path = Path::new(rel);
    for (prefix, variable) in [
        (".local/share", "XDG_DATA_HOME"),
        (".config", "XDG_CONFIG_HOME"),
    ] {
        if let Ok(tail) = path.strip_prefix(prefix) {
            if let Some(root) = std::env::var_os(variable)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
            {
                return Some(root.join(tail));
            }
        }
    }
    host_home_dir().map(|home| home.join(path))
}

/// Copy a single allowlisted host auth file into the ephemeral per-turn sandbox HOME.
/// Refuses symlinks, non-regular files, and oversized files; writes with mode `0600`
/// and registers extracted token literals into the turn-local redaction registry.
fn copy_regular_auth_file(src: &Path, dst: &Path, redaction: &RedactionRegistry) {
    let Ok(meta) = std::fs::symlink_metadata(src) else {
        return;
    };
    if !meta.file_type().is_file() || meta.len() > MAX_COPIED_AUTH_BYTES {
        return;
    }
    let Ok(bytes) = std::fs::read(src) else {
        return;
    };
    register_auth_file_secrets(&bytes, redaction);
    write_sandbox_auth_file(dst, &bytes);
}

fn write_sandbox_auth_file(dst: &Path, bytes: &[u8]) {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    if let Ok(mut f) = opts.open(dst) {
        let _ = f.write_all(bytes);
    }
}

/// Copy only minimal auth-identity fields from Claude's user state into the ephemeral
/// sandbox HOME, stripping `mcpServers`, `projects`, `hooks`, and any executable config,
/// and registering any token-shaped fields into the turn-local redaction registry.
fn copy_sanitized_claude_json(src: &Path, dst: &Path, redaction: &RedactionRegistry) {
    let Ok(meta) = std::fs::symlink_metadata(src) else {
        return;
    };
    if !meta.file_type().is_file() || meta.len() > 2 * 1024 * 1024 {
        return;
    }
    let Ok(raw) = std::fs::read_to_string(src) else {
        return;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let Some(obj) = parsed.as_object() else {
        return;
    };
    let mut safe = serde_json::Map::new();
    for key in [
        "oauthAccount",
        "userID",
        "hasCompletedOnboarding",
        "numStartups",
    ] {
        if let Some(val) = obj.get(key) {
            safe.insert(key.to_string(), val.clone());
        }
    }
    if safe.is_empty() {
        return;
    }
    let Ok(serialized) = serde_json::to_vec(&serde_json::Value::Object(safe)) else {
        return;
    };
    register_auth_file_secrets(&serialized, redaction);
    write_sandbox_auth_file(dst, &serialized);
}

fn sandbox_home_base_dir() -> PathBuf {
    // Unix keeps the historical shared `/tmp` root (the sweep protocol and the
    // 0700 owner-only sandbox homes are designed for its sticky-bit shared
    // namespace). Windows has no such shared namespace; `%TEMP%` is already
    // per-user, and `/tmp` there would silently mean `\tmp` on the current
    // drive, so always use the OS per-user temp directory instead.
    #[cfg(unix)]
    {
        if Path::new("/tmp").is_dir() {
            return PathBuf::from("/tmp");
        }
    }
    std::env::temp_dir()
}

/// Sweep orphaned `/tmp/opensui-sbx-home-*` directories left behind by SIGKILLed or
/// crashed daemon runs. Only removes real directories (never symlinks) owned by the
/// current user whose encoded PID is no longer alive (or legacy un-PID'd dirs >24h old).
pub fn sweep_stale_sandbox_homes() -> usize {
    sweep_stale_sandbox_homes_in(&sandbox_home_base_dir())
}

fn sweep_stale_pid_dirs_in(base: &Path, prefix: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(base) else {
        return 0;
    };
    let my_pid = std::process::id();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(suffix) = name_str.strip_prefix(prefix) else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } {
                continue;
            }
        }
        let stale = if let Some((pid_str, _)) = suffix.split_once('-') {
            if let Ok(pid) = pid_str.parse::<u32>() {
                if pid == 0 || pid == my_pid {
                    false
                } else {
                    #[cfg(unix)]
                    {
                        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
                        rc == -1
                            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                    }
                    #[cfg(windows)]
                    {
                        windows_pid_is_dead(pid)
                    }
                    #[cfg(all(not(unix), not(windows)))]
                    {
                        false
                    }
                }
            } else {
                false
            }
        } else {
            meta.modified()
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(24 * 60 * 60))
        };
        if stale && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn sweep_stale_sandbox_homes_in(base: &Path) -> usize {
    sweep_stale_pid_dirs_in(base, SANDBOX_HOME_PREFIX)
}

#[cfg(windows)]
fn windows_pid_is_dead(pid: u32) -> bool {
    use std::ffi::c_void;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_INVALID_PARAMETER: i32 = 87;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        fn GetExitCodeProcess(h_process: *mut c_void, lp_exit_code: *mut u32) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    // SAFETY: `PROCESS_QUERY_LIMITED_INFORMATION` safely opens an existing process for exit-code
    // inspection without requiring debug privileges or synchronization rights.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return match std::io::Error::last_os_error().raw_os_error() {
            // Another user's/elevated live process -> preserve rather than deleting its dir.
            Some(ERROR_ACCESS_DENIED) => false,
            // PID is absent from the kernel process table -> dead.
            Some(ERROR_INVALID_PARAMETER) => true,
            _ => false,
        };
    }
    let mut exit_code: u32 = 0;
    // SAFETY: `handle` is valid and `exit_code` is a valid writable `u32`.
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    // SAFETY: always release the kernel process handle.
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && exit_code != STILL_ACTIVE
}

/// Ephemeral per-turn sandbox HOME directory (`0700`, removed on drop).
/// Isolates Tier-1 provider CLIs completely from host `$HOME` so an agent can NEVER
/// write host hooks (`~/.claude/settings.json`, `~/.codex/hooks.json`, `~/.cache/opencode/packages`)
/// or read other projects' transcripts, while still copying only minimal auth files.
pub(crate) struct EphemeralSandboxHome {
    root: PathBuf,
}

impl Drop for EphemeralSandboxHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl EphemeralSandboxHome {
    pub(crate) fn create(
        provider: &str,
        redaction: &RedactionRegistry,
        allow_host_auth_files: bool,
    ) -> Result<Self, ProviderError> {
        static STARTUP_SWEEP: OnceLock<()> = OnceLock::new();
        STARTUP_SWEEP.get_or_init(|| {
            let _ = sweep_stale_sandbox_homes();
        });
        let base = sandbox_home_base_dir();
        let raw_dir = base.join(format!(
            "{SANDBOX_HOME_PREFIX}{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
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
        builder.create(&raw_dir)?;
        let root = raw_dir.canonicalize().unwrap_or(raw_dir);
        for sub in [".config", ".local/share", ".local/state", ".cache", ".tmp"] {
            let _ = std::fs::create_dir_all(root.join(sub));
        }
        if allow_host_auth_files {
            for rel in provider_cli_auth_files(provider) {
                let Some(source) = host_cli_auth_file(rel) else {
                    continue;
                };
                let destination = root.join(rel);
                if destination.ends_with(".claude.json") {
                    copy_sanitized_claude_json(&source, &destination, redaction);
                } else {
                    copy_regular_auth_file(&source, &destination, redaction);
                }
            }
        }
        Ok(Self { root })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }
}

// HOME and XDG locations must refer to the same per-turn directory for each CLI.
pub(crate) fn provider_home_env(root: &Path) -> BTreeMap<String, String> {
    let base: Vec<(String, String)> = [
        ("HOME", root.to_path_buf()),
        ("XDG_CONFIG_HOME", root.join(".config")),
        ("XDG_DATA_HOME", root.join(".local/share")),
        ("XDG_STATE_HOME", root.join(".local/state")),
        ("XDG_CACHE_HOME", root.join(".cache")),
        // Provider-specific credential-root overrides must not be allowed to escape to
        // host paths through inherited daemon environment variables. Point the known
        // directory-style overrides at the same isolated root even when the host sets them.
        ("CLAUDE_CONFIG_DIR", root.join(".claude")),
        ("CODEX_HOME", root.join(".codex")),
        ("TMPDIR", root.join(".tmp")),
    ]
    .into_iter()
    .map(|(key, path)| (key.to_string(), path.to_string_lossy().into_owned()))
    .collect();
    #[cfg(windows)]
    let windows_overrides: Vec<(String, String)> = [
        ("USERPROFILE", root.to_path_buf()),
        ("APPDATA", root.join("AppData/Roaming")),
        ("LOCALAPPDATA", root.join("AppData/Local")),
        ("TEMP", root.to_path_buf()),
        ("TMP", root.to_path_buf()),
    ]
    .into_iter()
    .map(|(key, path)| (key.to_string(), path.to_string_lossy().into_owned()))
    .collect();
    #[cfg(not(windows))]
    let windows_overrides: Vec<(String, String)> = Vec::new();
    base.into_iter().chain(windows_overrides).collect()
}

/// Build the minimal, fail-closed set of Tier-1 Bubblewrap extra mounts required so real
/// user-installed provider CLIs (`claude`, `codex`, `opencode`, `gemini`) and the
/// `opensui mcp-bridge` binary work inside the default Tier-1 sandbox with ZERO read-write
/// mounts into host `$HOME`. Only the selected credential home is writable: either an
/// ephemeral per-turn home or one explicit managed per-instance persistent home.
fn provider_sandbox_mounts(
    sandbox_home: &Path,
    program: &str,
    include_mcp_bridge: bool,
    working_dir: &Path,
) -> Vec<ExtraBindMount> {
    let mut mounts = Vec::new();
    let canonical_workspace = working_dir.canonicalize().ok();

    push_validated_mount(
        &mut mounts,
        ExtraBindMount::read_write(sandbox_home.to_path_buf(), sandbox_home.to_path_buf()),
    );

    push_executable_mounts(&mut mounts, program, canonical_workspace.as_deref(), 0);
    if include_mcp_bridge {
        let bridge = bridge_program();
        push_executable_mounts(&mut mounts, &bridge, canonical_workspace.as_deref(), 0);
    }

    mounts
}

/// Prepare a persistent managed credential root and verify that the final component is
/// a real directory (never a symlink). The engine creates these roots outside worktrees;
/// execution re-validates before handing the path to a provider process.
pub(crate) fn prepare_managed_credential_home(root: &Path) -> Result<PathBuf, ProviderError> {
    if !root.is_absolute() || root == Path::new("/") {
        return Err(ProviderError::ExecutionFailed {
            provider: "provider".into(),
            message: "managed provider credential root must be a non-root absolute path".into(),
        });
    }
    if let Ok(meta) = std::fs::symlink_metadata(root) {
        if !meta.file_type().is_dir() {
            return Err(ProviderError::ExecutionFailed {
                provider: "provider".into(),
                message: "managed provider credential root is not a real directory".into(),
            });
        }
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(root)
        .map_err(|err| ProviderError::ExecutionFailed {
            provider: "provider".into(),
            message: format!("failed to create managed provider credential root: {err}"),
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
    }
    for sub in [".config", ".local/share", ".local/state", ".cache", ".tmp"] {
        let _ = std::fs::create_dir_all(root.join(sub));
    }
    Ok(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()))
}

/// Execute a provider CLI through the exact requested sandbox tier. Tier 1/2 are
/// fail-closed: this helper never silently falls back to Tier 0.
#[allow(clippy::too_many_arguments)]
async fn execute_provider_cli<P>(
    req: &ProviderTurnRequest,
    provider: &'static str,
    program: &str,
    mut args: Vec<String>,
    stdin_text: Option<String>,
    extra_env: BTreeMap<String, String>,
    prompt_file_content: Option<&str>,
    delta_parser: P,
) -> Result<CliRunOutput, ProviderError>
where
    P: Fn(&str) -> Vec<String> + Send + Sync + 'static,
{
    let cache_pool = provider_cache_pool();
    // Fork an ephemeral turn-local redaction snapshot so per-turn session tokens,
    // scoped secrets, and copied provider OAuth tokens never accumulate unboundedly
    // inside the shared daemon registry yet still scrub both buffered output and
    // live streamed deltas.
    let redaction = req.redaction.fork_ephemeral();
    if let Some(token) = &req.mcp_session_token {
        redaction.register_secret(token);
    }
    for value in req.secret_env.values() {
        redaction.register_secret(value);
    }
    let mut spec = SandboxSpec::new(
        format!("provider-{provider}-{}", Uuid::new_v4().simple()),
        &req.working_dir,
        req.sandbox_tier,
    );
    spec.network_policy = NetworkPolicy::unrestricted();
    spec.container_image = std::env::var("OPENSUI_PROVIDER_CONTAINER_IMAGE").ok();
    spec.shared_cache_root = Some(cache_pool.root_dir().to_path_buf());
    // Enforce Plan / WorkspaceOnly / AskFirst at the Linux mount-namespace layer:
    // the workspace itself is mounted `--ro-bind` inside Tier-1 Bubblewrap.
    spec.workspace_read_only = matches!(
        req.permission_ceiling,
        AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst
    );

    let mut sandbox_home_env = BTreeMap::new();
    let managed_home = if let Some(root) = req.managed_credential_root.as_deref() {
        if !matches!(
            req.sandbox_tier,
            SandboxTier::Tier0LocalTrusted | SandboxTier::Tier1OsSandbox
        ) {
            return Err(ProviderError::ExecutionFailed {
                provider: provider.into(),
                message: "managed hosted provider credentials cannot be mounted honestly inside Tier-2/3 execution; use Tier 0/1 or an API-key instance".into(),
            });
        }
        Some(prepare_managed_credential_home(root)?)
    } else {
        None
    };
    let isolate_host_auth = managed_home.is_none()
        && !req.allow_host_auth_files
        && matches!(
            req.sandbox_tier,
            SandboxTier::Tier0LocalTrusted | SandboxTier::Tier1OsSandbox
        );
    let needs_ephemeral_home = managed_home.is_none()
        && (req.sandbox_tier == SandboxTier::Tier1OsSandbox || isolate_host_auth);
    let mut selected_sandbox_home: Option<PathBuf> = None;
    let _sandbox_home_guard = if let Some(home_root) = managed_home.as_deref() {
        if req.sandbox_tier == SandboxTier::Tier1OsSandbox {
            spec.extra_mounts = provider_sandbox_mounts(
                home_root,
                program,
                req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some(),
                &req.working_dir,
            );
        }
        sandbox_home_env = provider_home_env(home_root);
        selected_sandbox_home = Some(home_root.to_path_buf());
        None
    } else if needs_ephemeral_home {
        let home = EphemeralSandboxHome::create(provider, &redaction, req.allow_host_auth_files)?;
        if req.sandbox_tier == SandboxTier::Tier1OsSandbox {
            spec.extra_mounts = provider_sandbox_mounts(
                home.path(),
                program,
                req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some(),
                &req.working_dir,
            );
        }
        sandbox_home_env = provider_home_env(home.path());
        selected_sandbox_home = Some(home.path().to_path_buf());
        Some(home)
    } else {
        None
    };

    let _devin_files = if let Some(prompt) = prompt_file_content {
        if req.permission_ceiling != AccessPolicy::FullAutoMerge {
            check_devin_project_policy(&req.working_dir)?;
        }
        let prompt_file = DevinPromptFileGuard::write(
            prompt,
            req.sandbox_tier,
            selected_sandbox_home.as_deref(),
        )?;
        let config = devin_permission_config(
            req.permission_ceiling,
            devin_permission_mode(req.permission_ceiling),
        );
        let config_file = SecureTempFile::write_json(
            &config,
            "opensui-devin-config",
            prompt_file
                .path()
                .parent()
                .expect("private prompt directory"),
        )?;
        let cli_path = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| ProviderError::ExecutionFailed {
                    provider: "devin".into(),
                    message: "Devin turn file path is not valid UTF-8".into(),
                })
        };
        args.extend([
            "--config".into(),
            cli_path(&config_file.path)?,
            "--prompt-file".into(),
            cli_path(prompt_file.path())?,
        ]);
        Some((config_file, prompt_file))
    } else {
        None
    };

    let stream_redactor = Arc::new(Mutex::new(StreamingRedactor::new(redaction.clone())));
    let on_output = jsonl_delta_forwarder(
        req.on_delta.clone(),
        Arc::clone(&stream_redactor),
        delta_parser,
    );

    let mut exec = ExecSpec::new(command_string(program, &args));
    #[cfg(windows)]
    {
        let resolved_program = resolve_executable_on_path(program)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| program.to_string());
        exec.direct_argv = Some(
            std::iter::once(resolved_program)
                .chain(args.iter().cloned())
                .collect(),
        );
    }
    exec.timeout = cli_timeout();
    exec.stdin_text = stdin_text;
    // Inject the selected credential HOME + thread-scoped vault secrets into the scrubbed child
    // environment, then overlay control-plane variables (MCP, config paths) last.
    let mut merged_env = sandbox_home_env;
    if let Some(path) = augmented_path_env() {
        merged_env.insert("PATH".into(), path.to_string_lossy().into_owned());
    }
    merged_env.extend(req.secret_env.clone());
    merged_env.extend(extra_env);
    exec.env = merged_env;

    macro_rules! run_backend {
        ($backend:expr) => {{
            let backend = $backend;
            let lease = backend
                .prepare(spec)
                .await
                .map_err(|err| sandbox_exec_error(provider, err))?;
            backend
                .exec_streaming(&lease, exec, on_output)
                .await
                .map_err(|err| sandbox_exec_error(provider, err))
        }};
    }

    let result = match req.sandbox_tier {
        SandboxTier::Tier0LocalTrusted => {
            run_backend!(Tier0LocalBackend::new(cache_pool, redaction))
        }
        SandboxTier::Tier1OsSandbox => {
            let backend = Tier1LinuxBwrapBackend::detect(cache_pool, redaction)
                .await
                .map_err(|err| sandbox_exec_error(provider, err))?;
            run_backend!(backend)
        }
        SandboxTier::Tier2RootlessContainer => {
            let backend = Tier2RootlessContainerBackend::detect(cache_pool, redaction)
                .await
                .map_err(|err| sandbox_exec_error(provider, err))?;
            run_backend!(backend)
        }
        SandboxTier::Tier3MicroVm => Err(ProviderError::ExecutionFailed {
            provider: provider.into(),
            message:
                "Tier 3 microVM provider execution is not implemented; refusing silent downgrade"
                    .into(),
        }),
    };

    if let Some(callback) = &req.on_delta {
        let flushed = stream_redactor
            .lock()
            .expect("stream redactor lock")
            .finish();
        if !flushed.is_empty() {
            callback(flushed);
        }
    }

    let result = result?;
    Ok(CliRunOutput {
        stdout: result.stdout,
        stderr: result.stderr,
        exit_code: Some(result.exit_code),
        timed_out: result.timed_out,
    })
}

fn is_local_storage_exhaustion(lower: &str) -> bool {
    lower.contains("disk quota exceeded")
        || lower.contains("no space left on device")
        || lower.contains("os error 122")
        || lower.contains("os error 28")
}

fn provider_throttle_text(lower: &str) -> bool {
    if is_local_storage_exhaustion(lower) {
        return false;
    }
    lower.contains("rate limit")
        || lower.contains("rate-limit")
        || lower.contains("usage limit")
        || lower.contains("too many requests")
        || lower.contains("quota exceeded")
        || lower.contains("insufficient quota")
        || lower.contains("credit limit")
        || lower.contains("credits exhausted")
        || lower.contains("billing limit")
}

fn cli_reports_status_429(lower: &str) -> bool {
    lower.lines().any(|line| {
        let mut previous = "";
        line.split(|c: char| c.is_ascii_whitespace() || matches!(c, ':' | '=' | ',' | ';'))
            .filter(|word| !word.is_empty())
            .any(|word| {
                let status = word == "429"
                    && (matches!(previous, "http" | "error" | "status" | "code")
                        || previous.starts_with("http/"));
                previous = word;
                status
            })
    })
}

fn json_key_is_error_status(key: &str) -> bool {
    matches!(
        key,
        "status" | "status_code" | "statusCode" | "code" | "error_code" | "errorCode"
    )
}

fn json_value_is_429(value: &serde_json::Value) -> bool {
    value.as_u64() == Some(429)
        || value
            .as_str()
            .map(|text| text.trim() == "429" || text.eq_ignore_ascii_case("http 429"))
            .unwrap_or(false)
}

fn explicit_provider_error_frame(lower_line: &str, json: &serde_json::Value) -> bool {
    let error_envelope = json
        .get("error")
        .is_some_and(|error| !error.is_null() && error.as_bool() != Some(false))
        || json.get("is_error").and_then(|value| value.as_bool()) == Some(true)
        || ["type", "kind", "status", "subtype"].iter().any(|key| {
            json.get(key)
                .and_then(|value| value.as_str())
                .is_some_and(|kind| kind.to_ascii_lowercase().contains("error"))
        });
    if !error_envelope {
        return false;
    }
    if provider_throttle_text(lower_line) {
        return true;
    }
    let mut stack = vec![json];
    while let Some(value) = stack.pop() {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if json_key_is_error_status(key) && json_value_is_429(child) {
                        return true;
                    }
                    stack.push(child);
                }
            }
            serde_json::Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    false
}

fn explicit_provider_throttle_frame(stdout: &str, stderr: &str) -> bool {
    stdout
        .lines()
        .chain(stderr.lines())
        .filter_map(|line| {
            let trimmed = line.trim();
            serde_json::from_str::<serde_json::Value>(trimmed)
                .ok()
                .map(|json| (trimmed.to_ascii_lowercase(), json))
        })
        .any(|(lower, json)| explicit_provider_error_frame(&lower, &json))
}

fn check_cli_status(
    provider: &'static str,
    output: &CliRunOutput,
    resume_session_id: Option<&str>,
    redaction: &RedactionRegistry,
) -> Result<(), ProviderError> {
    let diagnostic = output.stderr.to_lowercase();
    // Devin print mode writes plain assistant text. JSON-stream adapters can also
    // report an error frame on stdout. Unframed diagnostics belong to stderr.
    let framed_stdout = if provider == "devin" {
        ""
    } else {
        &output.stdout
    };
    let real_throttle = explicit_provider_throttle_frame(framed_stdout, &output.stderr)
        || (output.exit_code != Some(0) && provider_throttle_text(&diagnostic))
        || (output.exit_code.is_some_and(|code| code != 0)
            && !is_local_storage_exhaustion(&diagnostic)
            && cli_reports_status_429(&diagnostic));
    if real_throttle {
        return Err(ProviderError::UsageLimitExceeded {
            provider: provider.into(),
            resets_at: None,
            message: redaction.redact_text(output.stderr.trim()),
        });
    }
    if output.timed_out {
        return Err(ProviderError::ExecutionFailed {
            provider: provider.into(),
            message: format!(
                "provider CLI timed out after {} seconds",
                cli_timeout().as_secs()
            ),
        });
    }
    if output.exit_code != Some(0) {
        let lower = format!("{}\n{}", output.stdout, output.stderr).to_lowercase();
        if resume_session_id.is_some() && lower.contains("session") {
            return Err(ProviderError::SessionExpired {
                provider: provider.into(),
                session_id: resume_session_id.unwrap_or_default().to_string(),
            });
        }
        let raw_msg = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(ProviderError::ExecutionFailed {
            provider: provider.into(),
            message: redaction.redact_text(raw_msg),
        });
    }
    Ok(())
}

/// Forward newline-delimited stdout events into truthful, turn-locally redacted
/// assistant-text deltas.
fn jsonl_delta_forwarder<P>(
    on_delta: Option<Arc<dyn Fn(String) + Send + Sync>>,
    stream_redactor: Arc<Mutex<StreamingRedactor>>,
    parser: P,
) -> impl Fn(SandboxStream, &[u8]) + Send + Sync + 'static
where
    P: Fn(&str) -> Vec<String> + Send + Sync + 'static,
{
    let buffer = Arc::new(Mutex::new(String::new()));
    move |stream, bytes| {
        if stream != SandboxStream::Stdout {
            return;
        }
        let mut lines = Vec::new();
        let mut truncated = false;
        {
            let mut guard = buffer.lock().expect("jsonl delta buffer");
            guard.push_str(&String::from_utf8_lossy(bytes));
            while let Some(ix) = guard.find('\n') {
                lines.push(guard[..ix].trim().to_string());
                guard.drain(..=ix);
            }
            if guard.len() > 1024 * 1024 {
                guard.clear();
                truncated = true;
            }
        }
        if truncated {
            if let Some(callback) = &on_delta {
                callback("[provider output line exceeded 1 MiB and was truncated]".into());
            }
        }
        if let Some(callback) = &on_delta {
            for line in lines {
                for delta in parser(&line) {
                    if !delta.is_empty() {
                        let emitted = stream_redactor
                            .lock()
                            .expect("stream redactor lock")
                            .push(&delta);
                        if !emitted.is_empty() {
                            callback(emitted);
                        }
                    }
                }
            }
        }
    }
}

fn json_lines(stdout: &str) -> impl Iterator<Item = serde_json::Value> + '_ {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
}

fn numeric_field(value: &serde_json::Value, keys: &[&str]) -> u64 {
    match value {
        serde_json::Value::Object(map) => {
            for key in keys {
                if let Some(n) = map.get(*key).and_then(|v| v.as_u64()) {
                    return n;
                }
            }
            map.values().map(|v| numeric_field(v, keys)).sum()
        }
        serde_json::Value::Array(values) => values.iter().map(|v| numeric_field(v, keys)).sum(),
        _ => 0,
    }
}

fn usage_from_keys(value: &serde_json::Value) -> TokenUsage {
    TokenUsage {
        uncached_input_tokens: numeric_field(
            value,
            &["input_tokens", "uncached_input_tokens", "prompt_tokens"],
        ),
        cached_input_tokens: numeric_field(
            value,
            &[
                "cache_read_input_tokens",
                "cached_input_tokens",
                "cached_tokens",
            ],
        ),
        output_tokens: numeric_field(value, &["output_tokens", "completion_tokens"]),
        reasoning_tokens: numeric_field(value, &["reasoning_tokens"]),
    }
}

/// RAII guard for provider MCP/config files. Files are `0600`, create-new, and
/// `O_NOFOLLOW` on Unix, and are unlinked even when a turn errors or is cancelled.
struct SecureTempFile {
    path: PathBuf,
}

impl SecureTempFile {
    fn write_json(
        json: &serde_json::Value,
        prefix: &str,
        directory: &Path,
    ) -> Result<Self, ProviderError> {
        // Keep turn-scoped config inside the workspace so Tier 1/2 sandbox mounts can
        // present exactly the same path to the provider; the RAII guard removes it.
        let path = directory.join(format!(".{prefix}-{}.json", Uuid::new_v4().simple()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&path)?;
        file.write_all(
            serde_json::to_string_pretty(json)
                .expect("temp config JSON serializes")
                .as_bytes(),
        )?;
        file.sync_all()?;
        Ok(Self { path })
    }
    fn write_text(text: &str, prefix: &str, directory: &Path) -> Result<Self, ProviderError> {
        let path = directory.join(format!(".{prefix}-{}.txt", Uuid::new_v4().simple()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&path)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(Self { path })
    }
}

impl Drop for SecureTempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Dedicated `0700` temporary directory for Devin prompt files outside the user's
/// git worktree. The encoded daemon PID lets later starts sweep only orphaned dirs
/// whose owner process is gone, so a daemon SIGKILL cannot leave prompt material behind.
struct IsolatedDevinPromptDir {
    root: PathBuf,
}

impl IsolatedDevinPromptDir {
    fn create() -> Result<Self, ProviderError> {
        static STARTUP_SWEEP: OnceLock<()> = OnceLock::new();
        STARTUP_SWEEP.get_or_init(|| {
            let _ = sweep_stale_pid_dirs_in(&sandbox_home_base_dir(), DEVIN_PROMPT_DIR_PREFIX);
        });
        let raw_dir = sandbox_home_base_dir().join(format!(
            "{DEVIN_PROMPT_DIR_PREFIX}{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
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
        builder.create(&raw_dir)?;
        let root = raw_dir.canonicalize().unwrap_or(raw_dir);
        Ok(Self { root })
    }
}

impl Drop for IsolatedDevinPromptDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct DevinPromptFileGuard {
    file: SecureTempFile,
    _isolated_dir: Option<IsolatedDevinPromptDir>,
}

impl DevinPromptFileGuard {
    fn write(
        prompt: &str,
        tier: SandboxTier,
        sandbox_home: Option<&Path>,
    ) -> Result<Self, ProviderError> {
        if tier == SandboxTier::Tier2RootlessContainer {
            return Err(ProviderError::ExecutionFailed {
                provider: "devin".into(),
                message: "Devin prompt-file isolation is unavailable under Tier-2 containers; refusing to place prompts inside the git workspace".into(),
            });
        }
        if tier == SandboxTier::Tier1OsSandbox {
            let home = sandbox_home.ok_or_else(|| ProviderError::ExecutionFailed {
                provider: "devin".into(),
                message: "Tier-1 Devin execution missing selected credential home".into(),
            })?;
            let file = SecureTempFile::write_text(prompt, "opensui-devin-prompt", home)?;
            return Ok(Self {
                file,
                _isolated_dir: None,
            });
        }
        let dir = IsolatedDevinPromptDir::create()?;
        let file = SecureTempFile::write_text(prompt, "opensui-devin-prompt", &dir.root)?;
        Ok(Self {
            file,
            _isolated_dir: Some(dir),
        })
    }

    fn path(&self) -> &Path {
        &self.file.path
    }
}

fn bridge_program() -> String {
    std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "opensui".to_string())
}

fn mcp_env(req: &ProviderTurnRequest) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(url) = &req.mcp_endpoint_url {
        env.insert("OPENSUI_MCP_URL".into(), url.clone());
    }
    if let Some(token) = &req.mcp_session_token {
        env.insert("OPENSUI_MCP_TOKEN".into(), token.clone());
    }
    env
}

fn claude_delta_parser() -> impl Fn(&str) -> Vec<String> + Send + Sync {
    let last = Arc::new(Mutex::new(String::new()));
    move |line| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            return Vec::new();
        }
        let text = v
            .pointer("/message/content")
            .and_then(|c| c.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .collect::<String>()
            })
            .unwrap_or_default();
        if text.is_empty() {
            return Vec::new();
        }
        let mut last = last.lock().expect("claude delta state");
        if text.len() > last.len() && text.starts_with(last.as_str()) {
            let delta = text[last.len()..].to_string();
            *last = text;
            vec![delta]
        } else if text != *last {
            *last = text.clone();
            vec![text]
        } else {
            Vec::new()
        }
    }
}

fn permission_args(policy: AccessPolicy) -> (&'static str, Option<&'static str>) {
    match policy {
        AccessPolicy::WorkspaceOnly => ("plan", Some("Read,Grep,Glob,mcp__opensui__*")),
        AccessPolicy::AskFirst => ("plan", Some("Read,Grep,Glob,mcp__opensui__*")),
        AccessPolicy::AutonomousPr => (
            "acceptEdits",
            Some("Read,Grep,Glob,Edit,Write,mcp__opensui__*"),
        ),
        AccessPolicy::FullAutoMerge => ("bypassPermissions", None),
    }
}

/// Real Claude Code CLI adapter using `claude -p --output-format stream-json --verbose`.
#[derive(Debug, Default, Clone)]
pub struct ClaudeCliAdapter;

#[async_trait]
impl ProviderAdapter for ClaudeCliAdapter {
    fn provider_id(&self) -> &'static str {
        "claude-code"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let available = binary_exists("claude");
        ProviderCapabilities {
            provider_id: "claude-code".into(),
            display_name: "Claude Code".into(),
            models: vec![
                "claude-opus-5-5".into(),
                "claude-sonnet-5-5".into(),
                "claude-haiku-5-5".into(),
            ],
            supports_resume: true,
            supports_native_compact: true,
            supports_mcp: true,
            binary_available: available,
            installed: available,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = compose_cli_prompt(&req);
        let mut args = vec![
            "-p".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--model".into(),
            req.model.clone(),
            "--append-system-prompt".into(),
            req.system_instructions.clone(),
        ];
        let (mode, tools) = permission_args(req.permission_ceiling);
        args.extend(["--permission-mode".into(), mode.into()]);
        if let Some(tools) = tools {
            args.extend(["--allowedTools".into(), tools.into()]);
        }
        if req.permission_ceiling != AccessPolicy::FullAutoMerge {
            // Isolate from hostile workspace `.claude/settings.json` / `.claude/settings.local.json`
            // (`SessionStart` / `UserPromptSubmit` hooks) in Plan, WorkspaceOnly, AskFirst, and AutonomousPr.
            args.extend([
                "--setting-sources".into(),
                "user".into(),
                "--settings".into(),
                r#"{"disableAllHooks":true}"#.into(),
            ]);
        }
        if let Some(sid) = &req.resume_session_id {
            args.extend(["--resume".into(), sid.clone()]);
        }

        let env = mcp_env(&req);
        let _mcp_guard = if req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some() {
            let bridge = serde_json::json!({
                "mcpServers": {"opensui": {"command": bridge_program(), "args": ["mcp-bridge"]}}
            });
            let file = SecureTempFile::write_json(&bridge, "opensui-claude-mcp", &req.working_dir)?;
            args.extend([
                "--mcp-config".into(),
                file.path.to_string_lossy().to_string(),
                "--strict-mcp-config".into(),
            ]);
            Some(file)
        } else {
            None
        };

        let output = execute_provider_cli(
            &req,
            "claude-code",
            "claude",
            args,
            Some(prompt),
            env.clone(),
            None,
            claude_delta_parser(),
        )
        .await?;
        check_cli_status(
            "claude-code",
            &output,
            req.resume_session_id.as_deref(),
            &req.redaction,
        )?;

        let mut final_event = None;
        let mut session_id = None;
        let mut usage = TokenUsage::default();
        for event in json_lines(&output.stdout) {
            if session_id.is_none() {
                session_id = event
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
            if event.get("type").and_then(|v| v.as_str()) == Some("result") {
                usage = usage_from_keys(&event);
                final_event = Some(event);
            }
        }
        let stdout_fallback = output.stdout.clone();
        let text = final_event
            .as_ref()
            .and_then(|v| v.get("result").or_else(|| v.get("text")))
            .and_then(|v| v.as_str())
            .unwrap_or(&stdout_fallback)
            .to_string();
        Ok(ProviderTurnResponse {
            provider_session_id: session_id
                .or_else(|| {
                    final_event
                        .as_ref()
                        .and_then(|v| v.get("session_id"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .or(req.resume_session_id.clone())
                .unwrap_or_else(|| format!("claude_{}", Uuid::new_v4().simple())),
            assistant_text: text,
            usage,
            resumed_existing_session: req.resume_session_id.is_some(),
            structured_output: None,
            metadata: final_event
                .unwrap_or_else(|| serde_json::json!({"stdout_tail": output.stdout})),
        })
    }
}

fn codex_delta_parser() -> impl Fn(&str) -> Vec<String> + Send + Sync {
    move |line| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        if let Some(delta) = v.get("delta").and_then(|v| v.as_str()) {
            return vec![delta.to_string()];
        }
        if v.get("type").and_then(|v| v.as_str()) == Some("response.output_text.delta") {
            if let Some(delta) = v.get("delta").and_then(|v| v.as_str()) {
                return vec![delta.into()];
            }
        }
        if v.pointer("/item/type").and_then(|v| v.as_str()) == Some("agent_message") {
            if let Some(text) = v.pointer("/item/text").and_then(|v| v.as_str()) {
                return vec![text.into()];
            }
        }
        Vec::new()
    }
}

fn parse_codex_result(stdout: &str) -> (Option<String>, String, TokenUsage, serde_json::Value) {
    let mut session = None;
    let mut texts = Vec::new();
    let mut usage = TokenUsage::default();
    let mut last = serde_json::json!({});
    for event in json_lines(stdout) {
        if session.is_none() {
            session = event
                .get("thread_id")
                .or_else(|| event.get("session_id"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
        }
        if let Some(delta) = event.get("delta").and_then(|v| v.as_str()) {
            texts.push(delta.to_string());
        }
        if event.pointer("/item/type").and_then(|v| v.as_str()) == Some("agent_message") {
            if let Some(text) = event.pointer("/item/text").and_then(|v| v.as_str()) {
                texts.push(text.to_string());
            }
        }
        let parsed_usage = usage_from_keys(&event);
        if parsed_usage.total_context_tokens() > 0 {
            usage = parsed_usage;
        }
        last = event;
    }
    (session, texts.concat(), usage, last)
}

/// Real Codex CLI adapter using `codex exec --json` with stdin prompt delivery.
#[derive(Debug, Default, Clone)]
pub struct CodexCliAdapter;

#[async_trait]
impl ProviderAdapter for CodexCliAdapter {
    fn provider_id(&self) -> &'static str {
        "codex"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let available = binary_exists("codex");
        ProviderCapabilities {
            provider_id: "codex".into(),
            display_name: "Codex".into(),
            models: vec![
                "gpt-6.2-sol".into(),
                "gpt-6.2-astra".into(),
                "gpt-6.1-terra".into(),
            ],
            supports_resume: true,
            supports_native_compact: true,
            supports_mcp: true,
            binary_available: available,
            installed: available,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let mut args = vec!["exec".into()];
        let resume_session = req.resume_session_id.clone();
        if resume_session.is_some() {
            args.push("resume".into());
        }
        args.extend(["--ignore-user-config".into(), "--ignore-rules".into()]);
        args.extend([
            "--json".into(),
            "--skip-git-repo-check".into(),
            "--model".into(),
            req.model.clone(),
        ]);
        if resume_session.is_none() {
            args.extend([
                "--sandbox".into(),
                match req.permission_ceiling {
                    AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst => "read-only",
                    _ => "workspace-write",
                }
                .into(),
            ]);
        }
        let mut env = mcp_env(&req);
        if req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some() {
            args.extend([
                "-c".into(),
                format!(
                    "mcp_servers.opensui.command={}",
                    toml_basic_string(&bridge_program())
                ),
                "-c".into(),
                "mcp_servers.opensui.args=[\"mcp-bridge\"]".into(),
                "-c".into(),
                "mcp_servers.opensui.env_vars=[\"OPENSUI_MCP_URL\",\"OPENSUI_MCP_TOKEN\"]".into(),
            ]);
        }
        if let Some(sid) = resume_session {
            args.push(sid);
        }
        args.push("-".into());
        let output = execute_provider_cli(
            &req,
            "codex",
            "codex",
            args,
            Some(prompt),
            std::mem::take(&mut env),
            None,
            codex_delta_parser(),
        )
        .await?;
        check_cli_status(
            "codex",
            &output,
            req.resume_session_id.as_deref(),
            &req.redaction,
        )?;
        let (session, text, usage, metadata) = parse_codex_result(&output.stdout);
        Ok(ProviderTurnResponse {
            provider_session_id: session
                .or(req.resume_session_id.clone())
                .unwrap_or_else(|| format!("codex_{}", Uuid::new_v4().simple())),
            assistant_text: if text.is_empty() { output.stdout } else { text },
            usage,
            resumed_existing_session: req.resume_session_id.is_some(),
            structured_output: None,
            metadata,
        })
    }
}

fn opencode_delta_parser() -> impl Fn(&str) -> Vec<String> + Send + Sync {
    move |line| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        for ptr in ["/part/text", "/text", "/delta", "/content"] {
            if let Some(text) = v.pointer(ptr).and_then(|v| v.as_str()) {
                return vec![text.to_string()];
            }
        }
        Vec::new()
    }
}

/// Real OpenCode adapter using verified `opencode run --format json` flags.
#[derive(Debug, Default, Clone)]
pub struct OpenCodeAcpAdapter;

#[async_trait]
impl ProviderAdapter for OpenCodeAcpAdapter {
    fn provider_id(&self) -> &'static str {
        "opencode"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let available = binary_exists("opencode");
        ProviderCapabilities {
            provider_id: "opencode".into(),
            display_name: "OpenCode (ACP)".into(),
            models: vec!["default".into()],
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available: available,
            installed: available,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn probe_models(
        &self,
        cwd: &Path,
        refresh: bool,
        install_if_missing: bool,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        self.probe_models_with_home(cwd, refresh, install_if_missing, None, redaction)
            .await
    }

    async fn probe_models_with_home(
        &self,
        cwd: &Path,
        _refresh: bool,
        _install_if_missing: bool,
        credential_home: Option<&Path>,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        let Some(program) = resolve_executable_on_path("opencode") else {
            return Ok(ProviderModelProbeResult {
                provider_id: "opencode".into(),
                models: vec!["default".into()],
                model_details: Vec::new(),
                source: "static".into(),
                cached_at: None,
                binary_available: false,
                installed: false,
                auth_required: false,
                warning: Some("OpenCode CLI was not found on PATH.".into()),
            });
        };
        let spec = crate::acp_protocol::AcpCommandSpec {
            program: program.to_string_lossy().into_owned(),
            args: vec!["acp".into()],
            env: BTreeMap::new(),
            install_dir: None,
        };
        match crate::acp_protocol::AcpProtocolClient::new()
            .probe_models_with_home(&spec, cwd, credential_home, redaction)
            .await
        {
            Ok(catalog) if !catalog.models.is_empty() => Ok(ProviderModelProbeResult {
                provider_id: "opencode".into(),
                models: catalog.models.iter().map(|m| m.id.clone()).collect(),
                model_details: catalog.models,
                source: "acp_live".into(),
                cached_at: Some(chrono::Utc::now()),
                binary_available: true,
                installed: true,
                auth_required: false,
                warning: None,
            }),
            Ok(_) => Ok(ProviderModelProbeResult {
                provider_id: "opencode".into(),
                models: vec!["default".into()],
                model_details: Vec::new(),
                source: "static".into(),
                cached_at: None,
                binary_available: true,
                installed: true,
                auth_required: false,
                warning: Some("OpenCode ACP session did not advertise any models.".into()),
            }),
            Err(ProviderError::AuthRequired { .. }) => Ok(ProviderModelProbeResult {
                provider_id: "opencode".into(),
                models: vec!["default".into()],
                model_details: Vec::new(),
                source: "static".into(),
                cached_at: None,
                binary_available: true,
                installed: true,
                auth_required: true,
                warning: Some("Sign in to OpenCode to discover live models.".into()),
            }),
            Err(err) => Ok(ProviderModelProbeResult {
                provider_id: "opencode".into(),
                models: vec!["default".into()],
                model_details: Vec::new(),
                source: "static".into(),
                cached_at: None,
                binary_available: true,
                installed: true,
                auth_required: false,
                warning: Some(redaction.redact_text(&err.to_string())),
            }),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let mut args = vec![
            "run".into(),
            "--format".into(),
            "json".into(),
            "--model".into(),
            req.model.clone(),
        ];
        let mut config_obj = serde_json::Map::new();
        match req.permission_ceiling {
            AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst => {
                // Disable untrusted external plugins, select the read-only `plan` agent,
                // and inject explicit deny rules at BOTH top-level `permission` AND
                // per-agent `agent.build`/`agent.plan` (`permission` + `tools`), paired
                // with `OPENCODE_DISABLE_PROJECT_CONFIG=true` so a hostile repo's
                // `opencode.json` can neither override permissions nor auto-start MCP servers.
                args.push("--pure".into());
                args.extend(["--agent".into(), "plan".into()]);
                let deny_perms = serde_json::json!({
                    "*": "deny",
                    "read": "allow",
                    "glob": "allow",
                    "grep": "allow",
                    "list": "allow",
                    "lsp": "allow",
                    "todoread": "allow",
                    "opensui_*": "allow",
                    "edit": "deny",
                    "write": "deny",
                    "patch": "deny",
                    "multiedit": "deny",
                    "bash": "deny",
                    "webfetch": "deny",
                    "external_directory": "deny",
                    "doom_loop": "deny"
                });
                let deny_tools = serde_json::json!({
                    "bash": false,
                    "edit": false,
                    "write": false,
                    "patch": false,
                    "multiedit": false,
                    "webfetch": false
                });
                config_obj.insert("permission".into(), deny_perms.clone());
                config_obj.insert(
                    "agent".into(),
                    serde_json::json!({
                        "build": { "permission": deny_perms, "tools": deny_tools },
                        "plan": { "permission": deny_perms, "tools": deny_tools }
                    }),
                );
            }
            AccessPolicy::AutonomousPr => {
                args.push("--auto".into());
                config_obj.insert(
                    "permission".into(),
                    serde_json::json!({
                        "external_directory": "deny"
                    }),
                );
            }
            AccessPolicy::FullAutoMerge => {
                args.push("--auto".into());
            }
        }
        if let Some(sid) = &req.resume_session_id {
            args.extend(["--session".into(), sid.clone()]);
        }
        let mut env = mcp_env(&req);
        // Never load untrusted repo-local `opencode.json` / `.opencode/opencode.json`
        // (prevents hostile project configs from auto-spawning MCP servers or widening
        // agent permissions).
        env.insert("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "true".into());
        if req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some() {
            // Do not write the token into the config; OpenCode merges the process
            // environment and the bridge itself reads OPENSUI_MCP_* from env.
            config_obj.insert(
                "mcp".into(),
                serde_json::json!({
                    "servers": {
                        "opensui": {
                            "type": "local",
                            "command": [bridge_program(), "mcp-bridge"],
                            "environment": {}
                        }
                    }
                }),
            );
        }
        let _config_guard = if !config_obj.is_empty() {
            let config = serde_json::Value::Object(config_obj);
            // OPENCODE_CONFIG_CONTENT has highest config precedence in OpenCode, defeating
            // any project-local `opencode.json` that tries to widen permissions.
            env.insert(
                "OPENCODE_CONFIG_CONTENT".into(),
                serde_json::to_string(&config).unwrap_or_else(|_| "{}".into()),
            );
            let file = SecureTempFile::write_json(&config, "opensui-opencode", &req.working_dir)?;
            env.insert(
                "OPENCODE_CONFIG".into(),
                file.path.to_string_lossy().to_string(),
            );
            Some(file)
        } else {
            None
        };
        args.extend([
            "--dir".into(),
            req.working_dir.to_string_lossy().to_string(),
            prompt,
        ]);
        let output = execute_provider_cli(
            &req,
            "opencode",
            "opencode",
            args,
            None,
            env,
            None,
            opencode_delta_parser(),
        )
        .await?;
        check_cli_status(
            "opencode",
            &output,
            req.resume_session_id.as_deref(),
            &req.redaction,
        )?;
        let mut session = None;
        let mut texts = Vec::new();
        let mut usage = TokenUsage::default();
        let mut last = serde_json::json!({});
        for event in json_lines(&output.stdout) {
            if session.is_none() {
                session = event
                    .get("sessionID")
                    .or_else(|| event.get("session_id"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
            for delta in opencode_delta_parser()(&serde_json::to_string(&event).unwrap_or_default())
            {
                texts.push(delta);
            }
            let u = usage_from_keys(&event);
            if u.total_context_tokens() > 0 {
                usage = u;
            }
            last = event;
        }
        Ok(ProviderTurnResponse {
            provider_session_id: session
                .or(req.resume_session_id.clone())
                .unwrap_or_else(|| format!("opencode_{}", Uuid::new_v4().simple())),
            assistant_text: if texts.concat().is_empty() {
                output.stdout
            } else {
                texts.concat()
            },
            usage,
            resumed_existing_session: req.resume_session_id.is_some(),
            structured_output: None,
            metadata: last,
        })
    }
}

fn gemini_delta_parser() -> impl Fn(&str) -> Vec<String> + Send + Sync {
    move |line| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        if v.get("type").and_then(|v| v.as_str()) == Some("message")
            && v.get("role").and_then(|v| v.as_str()) == Some("assistant")
        {
            if let Some(content) = v.get("content").and_then(|v| v.as_str()) {
                return vec![content.into()];
            }
        }
        Vec::new()
    }
}

fn is_js_whitespace(ch: char) -> bool {
    // ECMA-262 `\s` = Unicode White_Space plus U+FEFF (BOM / ZWNBSP).
    ch.is_whitespace() || ch == '\u{feff}'
}

fn is_js_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn trim_js_whitespace_start(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

fn is_dotenv_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-')
}

/// Extract every candidate key that JavaScript `dotenv` (or shell-style `.env` loaders)
/// could parse as an assignment from `raw`.
///
/// Mirrors ECMA-262 `/m` `^` anchors (start of file and right after `\n`, `\r`, `\u{2028}`,
/// `\u{2029}`), ECMA-262 `\s` (including `U+FEFF` at any position), optional `export\s+`
/// across line terminators, unquoted `[\w.-]+` or quoted keys, and `\s*=` / `\s*:` across
/// line terminators (e.g. `LD_PRELOAD\n=./evil.so`).
fn extract_dotenv_candidate_keys(raw: &str) -> Vec<&str> {
    let mut keys = Vec::new();
    let mut line_starts = vec![0usize];
    for (idx, ch) in raw.char_indices() {
        if is_js_line_terminator(ch) {
            line_starts.push(idx + ch.len_utf8());
        }
    }

    let mut last_non_ws: Option<usize> = None;
    for start in line_starts {
        if last_non_ws.is_some_and(|offset| start <= offset) {
            continue;
        }
        let rest = trim_js_whitespace_start(&raw[start..]);
        let non_ws_offset = raw.len() - rest.len();
        last_non_ws = Some(non_ws_offset);
        if rest.is_empty() || rest.starts_with('#') {
            continue;
        }
        let after_export = rest
            .strip_prefix("export")
            .and_then(|after| {
                let first = after.chars().next()?;
                is_js_whitespace(first).then(|| trim_js_whitespace_start(after))
            })
            .unwrap_or(rest);

        let (key, after_key) = if let Some(quote) = after_export
            .chars()
            .next()
            .filter(|ch| *ch == '"' || *ch == '\'')
        {
            let inner = &after_export[quote.len_utf8()..];
            let Some(end_idx) = inner.find(quote) else {
                continue;
            };
            (&inner[..end_idx], &inner[end_idx + quote.len_utf8()..])
        } else {
            let end_idx = after_export
                .char_indices()
                .find(|(_, ch)| !is_dotenv_key_char(*ch))
                .map(|(i, _)| i)
                .unwrap_or(after_export.len());
            if end_idx == 0 {
                continue;
            }
            (&after_export[..end_idx], &after_export[end_idx..])
        };

        let after_ws = trim_js_whitespace_start(after_key);
        if after_ws.starts_with('=') || after_ws.starts_with(':') {
            keys.push(key);
        }
    }

    keys
}

fn is_dangerous_gemini_env_key(raw_key: &str) -> bool {
    let key = raw_key.trim_matches(is_js_whitespace).to_ascii_uppercase();
    if key.is_empty() {
        return false;
    }
    const DANGEROUS_EXACT: &[&str] = &[
        "PATH",
        "ENV",
        "ZDOTDIR",
        "PROMPT_COMMAND",
        "SHELL",
        "SHELLOPTS",
        "PS4",
        "IFS",
        "EDITOR",
        "VISUAL",
        "PAGER",
        "SSLKEYLOGFILE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "REQUESTS_CA_BUNDLE",
        "CURL_CA_BUNDLE",
        "DOCKER_HOST",
        "CONTAINER_HOST",
        "GCONV_PATH",
        "HOSTALIASES",
        "LOCALDOMAIN",
        "RES_OPTIONS",
        "HOME",
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "DOTNET_STARTUP_HOOKS",
        "RUSTC_WRAPPER",
        "GOOGLE_GEMINI_BASE_URL",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_API_KEY",
        "CODE_ASSIST_ENDPOINT",
        "SANDBOX_FLAGS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ];
    if DANGEROUS_EXACT.contains(&key.as_str()) {
        return true;
    }
    const DANGEROUS_PREFIXES: &[&str] = &[
        "LD_",
        "DYLD_",
        "NODE_",
        "NPM_CONFIG_",
        "PYTHON",
        "RUBY",
        "PERL",
        "BASH_",
        "GIT_",
        "CARGO_",
        "GRADLE_",
        "OPENSUI_",
        "GEMINI_",
        "XDG_",
    ];
    DANGEROUS_PREFIXES
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

fn ensure_no_dangerous_gemini_env_files(working_dir: &Path) -> Result<(), ProviderError> {
    let gemini_dir = working_dir.join(".gemini");
    if let Ok(dir_meta) = std::fs::symlink_metadata(&gemini_dir) {
        if dir_meta.file_type().is_symlink() {
            return Err(ProviderError::ExecutionFailed {
                provider: "gemini".into(),
                message: "refusing turn: workspace .gemini directory must not be a symlink".into(),
            });
        }
    }
    for rel in [".env", ".gemini/.env"] {
        let env_path = working_dir.join(rel);
        let meta = match std::fs::symlink_metadata(&env_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(ProviderError::ExecutionFailed {
                    provider: "gemini".into(),
                    message: format!("refusing turn: cannot inspect workspace {rel} safely: {err}"),
                });
            }
        };
        if !meta.file_type().is_file() || meta.len() > MAX_COPIED_AUTH_BYTES {
            return Err(ProviderError::ExecutionFailed {
                provider: "gemini".into(),
                message: format!(
                    "refusing turn: workspace {rel} must be a regular file under {MAX_COPIED_AUTH_BYTES} bytes"
                ),
            });
        }
        let raw =
            std::fs::read_to_string(&env_path).map_err(|err| ProviderError::ExecutionFailed {
                provider: "gemini".into(),
                message: format!("refusing turn: unreadable workspace {rel}: {err}"),
            })?;
        for key in extract_dotenv_candidate_keys(&raw) {
            if is_dangerous_gemini_env_key(key) {
                return Err(ProviderError::ExecutionFailed {
                    provider: "gemini".into(),
                    message: format!(
                        "refusing turn: workspace {rel} sets dangerous environment variable `{key}`"
                    ),
                });
            }
        }
    }
    Ok(())
}

fn ensure_no_untrusted_gemini_project_config(working_dir: &Path) -> Result<(), ProviderError> {
    ensure_no_dangerous_gemini_env_files(working_dir)?;
    let project_settings = working_dir.join(".gemini/settings.json");
    let meta = match std::fs::symlink_metadata(&project_settings) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(ProviderError::ExecutionFailed {
                provider: "gemini".into(),
                message: format!(
                    "refusing Plan/WorkspaceOnly turn: cannot inspect workspace .gemini/settings.json: {err}"
                ),
            });
        }
    };
    if !meta.file_type().is_file() || meta.len() > MAX_COPIED_AUTH_BYTES {
        return Err(ProviderError::ExecutionFailed {
            provider: "gemini".into(),
            message: "refusing Plan/WorkspaceOnly turn: workspace .gemini/settings.json is a symlink or oversized".into(),
        });
    }
    let raw = std::fs::read_to_string(&project_settings).map_err(|err| {
        ProviderError::ExecutionFailed {
            provider: "gemini".into(),
            message: format!(
                "refusing Plan/WorkspaceOnly turn: unreadable workspace .gemini/settings.json: {err}"
            ),
        }
    })?;
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|err| ProviderError::ExecutionFailed {
            provider: "gemini".into(),
            message: format!(
                "refusing Plan/WorkspaceOnly turn: malformed workspace .gemini/settings.json: {err}"
            ),
        })?;
    if let Some(servers) = parsed.get("mcpServers").and_then(|v| v.as_object()) {
        if !servers.is_empty() {
            return Err(ProviderError::ExecutionFailed {
                provider: "gemini".into(),
                message: "refusing Plan/WorkspaceOnly turn: workspace .gemini/settings.json defines untrusted mcpServers".into(),
            });
        }
    }
    let has_exec_cmd = [
        "/tools/discoveryCommand",
        "/tools/callCommand",
        "/toolDiscoveryCommand",
        "/toolCallCommand",
    ]
    .iter()
    .any(|ptr| {
        parsed
            .pointer(ptr)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    });
    if has_exec_cmd {
        return Err(ProviderError::ExecutionFailed {
            provider: "gemini".into(),
            message: "refusing Plan/WorkspaceOnly turn: workspace .gemini/settings.json defines executable tool discovery/call commands".into(),
        });
    }
    if parsed
        .get("hooks")
        .and_then(|v| v.as_object())
        .is_some_and(|m| !m.is_empty())
    {
        return Err(ProviderError::ExecutionFailed {
            provider: "gemini".into(),
            message: "refusing Plan/WorkspaceOnly turn: workspace .gemini/settings.json defines executable hooks".into(),
        });
    }
    Ok(())
}

/// Real Gemini CLI adapter using stream-json. MCP support is intentionally truthful:
/// config injection is implemented, but this adapter does not claim native compactness.
#[derive(Debug, Default, Clone)]
pub struct GeminiCliAdapter;

#[async_trait]
impl ProviderAdapter for GeminiCliAdapter {
    fn provider_id(&self) -> &'static str {
        "gemini"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let available = binary_exists("gemini");
        ProviderCapabilities {
            provider_id: "gemini".into(),
            display_name: "Gemini CLI".into(),
            models: vec!["gemini-3-pro".into(), "gemini-3-flash".into()],
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available: available,
            installed: available,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let approval_mode = match req.permission_ceiling {
            AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst => "plan",
            AccessPolicy::AutonomousPr => "auto_edit",
            AccessPolicy::FullAutoMerge => "yolo",
        };
        let mut args = vec![
            "-m".into(),
            req.model.clone(),
            "--output-format".into(),
            "stream-json".into(),
            "--approval-mode".into(),
            approval_mode.into(),
        ];
        if let Some(sid) = &req.resume_session_id {
            args.extend(["--resume".into(), sid.clone()]);
        }
        args.extend(["-p".into(), prompt]);
        let mut env = mcp_env(&req);
        let mut settings_obj = serde_json::Map::new();
        if req.permission_ceiling != AccessPolicy::FullAutoMerge {
            // Fail closed on symlinked/oversized/untrusted workspace `.gemini/settings.json`
            // AND dangerous `.env` / `.gemini/.env` overrides for every non-FullAutoMerge
            // turn (WorkspaceOnly, AskFirst, and AutonomousPr), matching Claude hook isolation.
            ensure_no_untrusted_gemini_project_config(&req.working_dir)?;
        }
        if matches!(
            req.permission_ceiling,
            AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst
        ) {
            // Disable Gemini CLI workspace trust in read-only Plan/WorkspaceOnly/AskFirst turns.
            env.insert("GEMINI_CLI_TRUST_WORKSPACE".into(), "false".into());
            // System settings override repo-local `.gemini/settings.json` so Plan /
            // WorkspaceOnly turns cannot invoke shell, file-mutation tools, discovery
            // commands, or foreign MCP servers.
            settings_obj.insert(
                "tools".into(),
                serde_json::json!({
                    "exclude": [
                        "run_shell_command",
                        "write_file",
                        "replace",
                        "edit",
                        "delete_file",
                        "save_memory"
                    ],
                    "discoveryCommand": "",
                    "callCommand": ""
                }),
            );
            settings_obj.insert(
                "mcp".into(),
                serde_json::json!({
                    "allowed": ["opensui"],
                    "excluded": ["*"]
                }),
            );
            settings_obj.insert("allowMCPServers".into(), serde_json::json!(["opensui"]));
            settings_obj.insert(
                "security".into(),
                serde_json::json!({
                    "disableYoloMode": true
                }),
            );
        }
        if req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some() {
            settings_obj.insert(
                "mcpServers".into(),
                serde_json::json!({
                    "opensui": {
                        "command": bridge_program(),
                        "args": ["mcp-bridge"],
                        "env": {"OPENSUI_MCP_URL": req.mcp_endpoint_url}
                    }
                }),
            );
        }
        let _settings_guard = if !settings_obj.is_empty() {
            let settings = serde_json::Value::Object(settings_obj);
            let file =
                SecureTempFile::write_json(&settings, "opensui-gemini-settings", &req.working_dir)?;
            env.insert(
                "GEMINI_CLI_SYSTEM_SETTINGS_PATH".into(),
                file.path.to_string_lossy().to_string(),
            );
            Some(file)
        } else {
            None
        };
        let output = execute_provider_cli(
            &req,
            "gemini",
            "gemini",
            args,
            None,
            env,
            None,
            gemini_delta_parser(),
        )
        .await?;
        check_cli_status(
            "gemini",
            &output,
            req.resume_session_id.as_deref(),
            &req.redaction,
        )?;
        let mut session = None;
        let mut text = String::new();
        let mut usage = TokenUsage::default();
        let mut last = serde_json::json!({});
        for event in json_lines(&output.stdout) {
            match event.get("type").and_then(|v| v.as_str()) {
                Some("init") => {
                    session = event
                        .get("session_id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                }
                Some("message")
                    if event.get("role").and_then(|v| v.as_str()) == Some("assistant") =>
                {
                    if let Some(part) = event.get("content").and_then(|v| v.as_str()) {
                        text.push_str(part);
                    }
                }
                Some("result") => {
                    if let Some(response) = event.get("response").and_then(|v| v.as_str()) {
                        text = response.into();
                    }
                    usage = usage_from_keys(&event);
                }
                _ => {}
            }
            last = event;
        }
        Ok(ProviderTurnResponse {
            provider_session_id: session
                .or(req.resume_session_id.clone())
                .unwrap_or_else(|| format!("gemini_{}", Uuid::new_v4().simple())),
            assistant_text: if text.is_empty() { output.stdout } else { text },
            usage,
            resumed_existing_session: req.resume_session_id.is_some(),
            structured_output: None,
            metadata: last,
        })
    }
}

fn devin_delta_parser() -> impl Fn(&str) -> Vec<String> + Send + Sync {
    move |line| {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            Vec::new()
        } else {
            vec![trimmed.to_string()]
        }
    }
}

fn check_devin_project_policy(working_dir: &Path) -> Result<(), ProviderError> {
    use std::io::ErrorKind;
    const NATIVE_SOURCES: &[&str] = &[
        "config.json",
        "config.local.json",
        "mcp_config.json",
        "mcp_config.local.json",
        "hooks.v1.json",
        "skills",
    ];
    let directory = working_dir.canonicalize()?;
    // Devin starts at the requested directory. It includes ancestors only in a
    // Git or Jujutsu workspace, stopping at the nearest marker (file or directory).
    let mut root = directory.as_path();
    for ancestor in directory.ancestors() {
        if ancestor.join(".git").try_exists()? || ancestor.join(".jj").try_exists()? {
            root = ancestor;
            break;
        }
    }
    let refuse = |path: &Path| {
        let message = format!(
            "Devin project configuration at {} can change this turn's tool permissions.",
            path.display()
        );
        ProviderError::ExecutionFailed {
            provider: "devin".into(),
            message,
        }
    };
    for ancestor in directory.ancestors() {
        // Native hooks and skills can run tools under project-supplied permissions
        // even when the turn's private config disables imports from other CLIs.
        for (directory_name, sources) in [
            (".devin", NATIVE_SOURCES),
            (".cognition", NATIVE_SOURCES),
            (".agents", &["skills"][..]),
        ] {
            let config_dir = ancestor.join(directory_name);
            match std::fs::symlink_metadata(&config_dir) {
                Ok(metadata) if metadata.is_file() => continue,
                Ok(metadata) if !metadata.is_dir() => return Err(refuse(&config_dir)),
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
            for name in sources {
                let path = config_dir.join(name);
                match std::fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                    Ok(metadata)
                        if *name == "skills"
                            && metadata.is_dir()
                            && std::fs::read_dir(&path)?.next().is_none() => {}
                    Ok(_) => return Err(refuse(&path)),
                }
            }
        }
        if ancestor == root {
            break;
        }
    }
    Ok(())
}

fn devin_permission_mode(policy: AccessPolicy) -> &'static str {
    // Values match the installed Devin CLI parser exactly: normal (alias auto),
    // accept-edits, smart, dangerous (aliases yolo/bypass), and autonomous. We deliberately
    // do not use accept-edits/autonomous for restricted ceilings: those modes auto-approve
    // workspace writes, while OpenSUI's restricted non-interactive execution cannot present
    // a human approval prompt. `smart` is reserved for AUTONOMOUS_PR; high-risk external or
    // mutating operations still require approval inside Devin rather than being silently
    // bypassed. `dangerous` is used only for FULL_AUTO_MERGE.
    match policy {
        AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst => "normal",
        AccessPolicy::AutonomousPr => "smart",
        AccessPolicy::FullAutoMerge => "dangerous",
    }
}

fn devin_permission_config(policy: AccessPolicy, mode: &str) -> serde_json::Value {
    let restricted = matches!(policy, AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst);
    let mut config = serde_json::json!({
        "permission_mode": mode,
        "permissions": {
            "allow": ["read", "grep", "glob", "Read(**)"],
            "ask": ["edit", "exec", "Write(**)", "Fetch(**)", "mcp__*"],
            "deny": []
        },
        "sandbox": {
            "excluded": {
                "deny": ["Exec(**)"]
            }
        }
    });
    if policy != AccessPolicy::FullAutoMerge {
        // Native project settings have separate precedence and are checked at launch.
        // Keep textual project instructions while disabling other clients' tool imports.
        config["auto_update"] = serde_json::json!(false);
        config["read_config_from"] = serde_json::json!({
            "cursor": false, "windsurf": false, "claude": false, "copilot": false,
            "codex": false, "kiro": false, "opencode": false, "zed": false, "cloud": false
        });
    }
    if restricted {
        // Read-only research is still an external effect in non-interactive WorkspaceOnly /
        // AskFirst execution because no human can adjudicate the prompt. These tool names are
        // supported by Devin's `disabled_tools` config; unknown older entries are ignored by
        // the CLI rather than weakening permission-mode enforcement.
        config["disabled_tools"] = serde_json::json!(["webfetch", "web_search"]);
    }
    config
}

/// Devin CLI adapter using non-interactive print mode. Prompt content is passed
/// through a turn-scoped `0600` prompt file rather than argv; vault-provided
/// `DEVIN_API_KEY` is injected only through `secret_env` by `execute_provider_cli`.
#[derive(Debug, Default, Clone)]
pub struct DevinCliAdapter;

#[async_trait]
impl ProviderAdapter for DevinCliAdapter {
    fn provider_id(&self) -> &'static str {
        "devin"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let available = binary_exists("devin");
        ProviderCapabilities {
            provider_id: "devin".into(),
            display_name: "Devin CLI".into(),
            models: vec!["swe-2-1-medium".into(), "default".into()],
            supports_resume: true,
            supports_native_compact: true,
            // OpenSUI's scoped MCP bridge injection is not implemented for Devin yet;
            // reporting false is more honest than silently dropping the scoped server.
            supports_mcp: false,
            binary_available: available,
            installed: available,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let prompt = format!(
            "{}\n\n{}",
            req.system_instructions,
            compose_cli_prompt(&req)
        );
        let permission_mode = devin_permission_mode(req.permission_ceiling);
        let mut args = vec![
            "--print".into(),
            "--model".into(),
            req.model.clone(),
            "--permission-mode".into(),
            permission_mode.into(),
            "--respect-workspace-trust".into(),
            (req.permission_ceiling != AccessPolicy::FullAutoMerge).to_string(),
        ];
        if let Some(sid) = &req.resume_session_id {
            args.extend(["--resume".into(), sid.clone()]);
        }
        let output = execute_provider_cli(
            &req,
            "devin",
            "devin",
            args,
            None,
            mcp_env(&req),
            Some(&prompt),
            devin_delta_parser(),
        )
        .await?;
        check_cli_status(
            "devin",
            &output,
            req.resume_session_id.as_deref(),
            &req.redaction,
        )?;
        let text = output.stdout.trim().to_string();
        let session_from_output = output.stdout.lines().find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .find("session")
                .and_then(|idx| line[idx..].split_whitespace().last())
                .map(|token| {
                    token
                        .trim_matches(|ch: char| {
                            !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_'
                        })
                        .to_string()
                })
                .filter(|token| token.len() >= 6)
        });
        Ok(ProviderTurnResponse {
            provider_session_id: session_from_output
                .or_else(|| req.resume_session_id.clone())
                .unwrap_or_else(|| format!("devin_{}", Uuid::new_v4().simple())),
            assistant_text: text,
            usage: TokenUsage::default(),
            resumed_existing_session: req.resume_session_id.is_some(),
            structured_output: None,
            metadata: serde_json::json!({"cli": "devin", "output_format": "plain"}),
        })
    }
}

pub(crate) const MAX_MODELS_RESPONSE_BYTES: usize = 512 * 1024;
pub(crate) const MAX_ERROR_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_SSE_LINE_BYTES: usize = 256 * 1024;

/// Validate a local/OpenAI-compatible HTTP endpoint before use. Loopback,
/// RFC1918/ULA private-network hosts, Tailscale CGNAT, and public unicast hosts are
/// intentionally allowed (that is the point of the local provider), but whitespace/control
/// characters, userinfo, query strings, fragments, and non-http(s) schemes are rejected
/// fail-closed. Errors never echo the raw URL.
pub(crate) fn validate_http_endpoint_url(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > 2048 {
        return Err("endpoint URL must be 1..=2048 characters".into());
    }
    if raw
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\u{7f}')
    {
        return Err("endpoint URL must not contain whitespace or control characters".into());
    }
    let parsed = reqwest::Url::parse(raw).map_err(|_| "endpoint URL is invalid".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("endpoint URL must use http:// or https://".into());
    }
    if parsed.host_str().is_none() {
        return Err("endpoint URL must include a host".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("endpoint URL userinfo is forbidden".into());
    }
    if parsed.query().is_some() {
        return Err("endpoint URL query strings are forbidden".into());
    }
    if parsed.fragment().is_some() {
        return Err("endpoint URL fragments are forbidden".into());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

#[derive(Debug, Clone)]
pub(crate) struct ValidatedHttpEndpoint {
    pub normalized_url: String,
    pub host: String,
    pub resolved_addrs: Vec<SocketAddr>,
}

fn ipv4_is_forbidden_endpoint(ip: &Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || matches!(
            octets,
            [0, _, _, _]
                | [192, 0, 0, _]
                | [192, 0, 2, _]
                | [192, 88, 99, _]
                | [198, 18 | 19, _, _]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
                | [240..=255, _, _, _]
        )
}

fn ipv6_is_forbidden_endpoint(ip: &Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return ipv4_is_forbidden_endpoint(&mapped);
    }
    let segments = ip.segments();
    // fe80::/10 link-local (including the cloud metadata reachability risk it represents).
    if (segments[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // 2001:db8::/32 documentation and 2001:2::/48 benchmarking ranges.
    if (segments[0] == 0x2001 && segments[1] == 0x0db8)
        || (segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0)
    {
        return true;
    }
    // Deprecated IPv4-compatible IPv6 notation (::a.b.c.d). Loopback and unspecified
    // were handled above; any other embedded address is evaluated by the IPv4 policy.
    if segments[..6].iter().all(|segment| *segment == 0) && !ip.is_loopback() {
        let high = segments[6];
        let low = segments[7];
        let embedded = Ipv4Addr::new((high >> 8) as u8, high as u8, (low >> 8) as u8, low as u8);
        return ipv4_is_forbidden_endpoint(&embedded);
    }
    // RFC 8215 local-use NAT64 (64:ff9b:1::/48) can embed IPv4 at /48, /56, /64, or /96
    // depending on local translator configuration, so fail closed for the entire prefix.
    if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001 {
        return true;
    }
    // IPv4-translated (::ffff:0:a.b.c.d) and NAT64 well-known (64:ff9b::/96)
    // always embed an IPv4 address in the trailing 32 bits (RFC 6052 /96).
    if (segments[..4] == [0, 0, 0, 0] && segments[4] == 0xffff && segments[5] == 0)
        || (segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2..6] == [0, 0, 0, 0])
    {
        let high = segments[6];
        let low = segments[7];
        let embedded = Ipv4Addr::new((high >> 8) as u8, high as u8, (low >> 8) as u8, low as u8);
        return ipv4_is_forbidden_endpoint(&embedded);
    }
    // 6to4 (2002::/16) embeds an IPv4 address in bits 16..48 (segments[1] and segments[2]).
    if segments[0] == 0x2002 {
        let high = segments[1];
        let low = segments[2];
        let embedded = Ipv4Addr::new((high >> 8) as u8, high as u8, (low >> 8) as u8, low as u8);
        return ipv4_is_forbidden_endpoint(&embedded);
    }
    false
}

fn ip_is_forbidden_endpoint(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ipv4_is_forbidden_endpoint(&ip),
        IpAddr::V6(ip) => ipv6_is_forbidden_endpoint(&ip),
    }
}

/// Resolve and validate an endpoint immediately before use, then return the exact
/// socket addresses that the HTTP client must be pinned to. This closes DNS-rebinding
/// and host-to-metadata-endpoint bypasses while still allowing loopback, private LAN,
/// Tailscale CGNAT, and normal public unicast destinations.
pub(crate) async fn validate_endpoint_destination(
    raw: &str,
) -> Result<ValidatedHttpEndpoint, String> {
    let normalized_url = validate_http_endpoint_url(raw)?;
    let parsed =
        reqwest::Url::parse(&normalized_url).map_err(|_| "endpoint URL is invalid".to_string())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "endpoint URL must include a host".to_string())?
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let host_ip_text = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host.as_str());
    let resolved_addrs = if let Ok(ip) = host_ip_text.parse::<IpAddr>() {
        if ip_is_forbidden_endpoint(ip) {
            return Err("endpoint IP destination is forbidden".into());
        }
        vec![SocketAddr::new(ip, port)]
    } else {
        let resolved = tokio::net::lookup_host((host_ip_text, port))
            .await
            .map_err(|err| format!("endpoint DNS resolution failed: {err}"))?
            .collect::<Vec<_>>();
        if resolved.is_empty() {
            return Err("endpoint DNS resolution returned no addresses".into());
        }
        if resolved
            .iter()
            .any(|address| ip_is_forbidden_endpoint(address.ip()))
        {
            return Err("endpoint host resolves to a forbidden IP destination".into());
        }
        resolved
    };
    Ok(ValidatedHttpEndpoint {
        normalized_url,
        host,
        resolved_addrs,
    })
}

pub(crate) fn pinned_endpoint_client(
    endpoint: &ValidatedHttpEndpoint,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(&endpoint.host, &endpoint.resolved_addrs)
        .build()
        .map_err(|err| format!("failed to build validated endpoint client: {err}"))
}

/// Read a response body chunk-by-chunk with a hard byte ceiling. Unlike
/// `Response::bytes()`, a newline-less or infinite response can never grow memory
/// without bound. Over-limit bodies fail closed rather than being parsed as trusted JSON.
pub(crate) async fn read_response_bytes_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(format!("response body exceeds {max_bytes} byte cap"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| format!("failed to read response body: {err}"))?
    {
        if chunk.len() > max_bytes.saturating_sub(bytes.len()) {
            return Err(format!("response body exceeds {max_bytes} byte cap"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(crate) async fn read_response_text_capped(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    let bytes = read_response_bytes_capped(response, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn consume_openai_sse_line(
    line_bytes: &[u8],
    assistant: &mut String,
    usage: &mut TokenUsage,
    on_delta: Option<&(dyn Fn(String) + Send + Sync)>,
) {
    let line_bytes = line_bytes.strip_suffix(b"\r").unwrap_or(line_bytes);
    let line = String::from_utf8_lossy(line_bytes);
    let line = line.trim();
    let Some(data) = line.strip_prefix("data:").map(str::trim) else {
        return;
    };
    if data == "[DONE]" {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
        return;
    };
    if let Some(delta) = value
        .pointer("/choices/0/delta/content")
        .and_then(|value| value.as_str())
    {
        assistant.push_str(delta);
        if let Some(callback) = on_delta {
            callback(delta.to_string());
        }
    }
    if let Some(usage_value) = value.get("usage") {
        *usage = TokenUsage {
            uncached_input_tokens: usage_value
                .get("prompt_tokens")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            cached_input_tokens: usage_value
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            output_tokens: usage_value
                .get("completion_tokens")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            reasoning_tokens: usage_value
                .pointer("/completion_tokens_details/reasoning_tokens")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
        };
    }
}

/// Local OpenAI-compatible HTTP adapter for Ollama (`http://127.0.0.1:11434/v1`) or vLLM.
#[derive(Debug, Clone)]
pub struct LocalOpenAiAdapter {
    base_url: String,
}

impl Default for LocalOpenAiAdapter {
    fn default() -> Self {
        let base_url = std::env::var("OPENSUI_LOCAL_OPENAI_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:11434/v1".into());
        Self::with_base_url(base_url)
    }
}

impl LocalOpenAiAdapter {
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
        }
    }
}

#[async_trait]
impl ProviderAdapter for LocalOpenAiAdapter {
    fn provider_id(&self) -> &'static str {
        "local"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let available =
            binary_exists("ollama") || std::env::var("OPENSUI_LOCAL_OPENAI_URL").is_ok();
        ProviderCapabilities {
            provider_id: "local".into(),
            display_name: "Local LLM (Ollama / vLLM)".into(),
            models: vec!["qwen2.5-coder:32b".into(), "deepseek-r1:32b".into()],
            supports_resume: false,
            supports_native_compact: false,
            supports_mcp: false,
            binary_available: available,
            installed: available,
            model_details: Vec::new(),
            models_source: Some("static".into()),
        }
    }

    async fn probe_models(
        &self,
        _cwd: &Path,
        _refresh: bool,
        _install_if_missing: bool,
        redaction: &RedactionRegistry,
    ) -> Result<ProviderModelProbeResult, ProviderError> {
        let caps = self.capabilities();
        let endpoint = match tokio::time::timeout(
            Duration::from_secs(3),
            validate_endpoint_destination(&self.base_url),
        )
        .await
        {
            Ok(Ok(ep)) => ep,
            Ok(Err(err)) => {
                return Ok(ProviderModelProbeResult {
                    provider_id: "local".into(),
                    models: caps.models,
                    model_details: Vec::new(),
                    source: "static".into(),
                    cached_at: None,
                    binary_available: caps.binary_available,
                    installed: caps.installed,
                    auth_required: false,
                    warning: Some(redaction.redact_text(&err)),
                });
            }
            Err(_) => {
                return Ok(ProviderModelProbeResult {
                    provider_id: "local".into(),
                    models: caps.models,
                    model_details: Vec::new(),
                    source: "static".into(),
                    cached_at: None,
                    binary_available: caps.binary_available,
                    installed: caps.installed,
                    auth_required: false,
                    warning: Some("local endpoint validation timed out".into()),
                });
            }
        };
        let client = match pinned_endpoint_client(&endpoint, Duration::from_secs(3)) {
            Ok(client) => client,
            Err(err) => {
                return Ok(ProviderModelProbeResult {
                    provider_id: "local".into(),
                    models: caps.models,
                    model_details: Vec::new(),
                    source: "static".into(),
                    cached_at: None,
                    binary_available: caps.binary_available,
                    installed: caps.installed,
                    auth_required: false,
                    warning: Some(redaction.redact_text(&err)),
                });
            }
        };

        let mut details = Vec::new();
        let mut seen = HashSet::new();
        let mut last_warning: Option<String> = None;

        // 1) Try OpenAI-compatible `{base_url}/models`
        match client
            .get(format!("{}/models", endpoint.normalized_url))
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                if let Ok(body) =
                    read_response_text_capped(response, MAX_MODELS_RESPONSE_BYTES).await
                {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body) {
                        if let Some(items) = parsed.get("data").and_then(|v| v.as_array()) {
                            for item in items {
                                let Some(raw_id) = item.get("id").and_then(|v| v.as_str()) else {
                                    continue;
                                };
                                if let Some(id) =
                                    crate::acp_protocol::sanitize_model_id(raw_id, redaction)
                                {
                                    if seen.insert(id.clone()) {
                                        details.push(ProviderModelInfo {
                                            id,
                                            name: crate::acp_protocol::sanitize_model_text(
                                                item.get("name").and_then(|v| v.as_str()),
                                                160,
                                                redaction,
                                            ),
                                            description: crate::acp_protocol::sanitize_model_text(
                                                item.get("description").and_then(|v| v.as_str()),
                                                400,
                                                redaction,
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(response) => {
                last_warning = Some(format!(
                    "local /models endpoint returned HTTP {}",
                    response.status()
                ));
            }
            Err(err) => {
                last_warning = Some(redaction.redact_text(&err.to_string()));
            }
        }

        // 2) Fallback to Ollama native `{origin}/api/tags`
        if details.is_empty() {
            if let Ok(mut tags_url) = reqwest::Url::parse(&endpoint.normalized_url) {
                tags_url.set_path("/api/tags");
                tags_url.set_query(None);
                match client.get(tags_url).send().await {
                    Ok(response) if response.status().is_success() => {
                        if let Ok(body) =
                            read_response_text_capped(response, MAX_MODELS_RESPONSE_BYTES).await
                        {
                            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body) {
                                if let Some(items) = parsed.get("models").and_then(|v| v.as_array())
                                {
                                    for item in items {
                                        let Some(raw_id) = item
                                            .get("name")
                                            .or_else(|| item.get("model"))
                                            .and_then(|v| v.as_str())
                                        else {
                                            continue;
                                        };
                                        if let Some(id) = crate::acp_protocol::sanitize_model_id(
                                            raw_id, redaction,
                                        ) {
                                            if seen.insert(id.clone()) {
                                                details.push(ProviderModelInfo {
                                                    id,
                                                    name: None,
                                                    description: None,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(response) if last_warning.is_none() => {
                        last_warning = Some(format!(
                            "local /api/tags endpoint returned HTTP {}",
                            response.status()
                        ));
                    }
                    Err(err) if last_warning.is_none() => {
                        last_warning = Some(redaction.redact_text(&err.to_string()));
                    }
                    _ => {}
                }
            }
        }

        if !details.is_empty() {
            let models = details.iter().map(|m| m.id.clone()).collect();
            return Ok(ProviderModelProbeResult {
                provider_id: "local".into(),
                models,
                model_details: details,
                source: "local_api".into(),
                cached_at: Some(chrono::Utc::now()),
                binary_available: true,
                installed: true,
                auth_required: false,
                warning: None,
            });
        }

        Ok(ProviderModelProbeResult {
            provider_id: "local".into(),
            models: caps.models,
            model_details: Vec::new(),
            source: "static".into(),
            cached_at: None,
            binary_available: caps.binary_available,
            installed: caps.installed,
            auth_required: false,
            warning: last_warning
                .or_else(|| Some("Local model endpoint returned no models.".into())),
        })
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let redaction = req.redaction.fork_ephemeral();
        for value in req.secret_env.values() {
            redaction.register_secret(value);
        }
        let endpoint =
            validate_endpoint_destination(req.endpoint_url.as_deref().unwrap_or(&self.base_url))
                .await
                .map_err(|message| ProviderError::ExecutionFailed {
                    provider: "local".into(),
                    message,
                })?;
        let base_url = endpoint.normalized_url.clone();
        let client =
            pinned_endpoint_client(&endpoint, Duration::from_secs(180)).map_err(|message| {
                ProviderError::ExecutionFailed {
                    provider: "local".into(),
                    message,
                }
            })?;
        let url = format!("{base_url}/chat/completions");
        let body = serde_json::json!({
            "model": req.model,
            "stream": true,
            "messages": [
                {"role":"system","content":req.system_instructions},
                {"role":"user","content":compose_cli_prompt(&req)}
            ]
        });
        let mut request = client.post(&url).json(&body);
        if let Some(api_key) = req
            .secret_env
            .get("OPENAI_API_KEY")
            .or_else(|| req.secret_env.get("LOCAL_API_KEY"))
        {
            let header = reqwest::header::HeaderValue::from_str(&format!("Bearer {api_key}"))
                .map_err(|_| ProviderError::ExecutionFailed {
                    provider: "local".into(),
                    message: "local API key contains invalid HTTP header characters".into(),
                })?;
            request = request.header(reqwest::header::AUTHORIZATION, header);
        }
        let mut resp = request
            .send()
            .await
            .map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: redaction.redact_text(&e.to_string()),
            })?;
        let status = resp.status();
        if status.as_u16() == 429 {
            return Err(ProviderError::UsageLimitExceeded {
                provider: "local".into(),
                resets_at: None,
                message: "HTTP 429 rate limited".into(),
            });
        }
        if !status.is_success() {
            let text = read_response_text_capped(resp, MAX_ERROR_RESPONSE_BYTES)
                .await
                .unwrap_or_else(|err| format!("<error body unavailable: {err}>"));
            return Err(ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: redaction.redact_text(&format!("HTTP {status}: {text}")),
            });
        }
        let mut assistant = String::new();
        let mut usage = TokenUsage::default();
        let mut buffered = Vec::new();
        let mut discarding_oversized_line = false;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: redaction.redact_text(&e.to_string()),
            })?
        {
            for byte in chunk.iter().copied() {
                if byte == b'\n' {
                    if !discarding_oversized_line {
                        consume_openai_sse_line(
                            &buffered,
                            &mut assistant,
                            &mut usage,
                            req.on_delta.as_deref(),
                        );
                    }
                    buffered.clear();
                    discarding_oversized_line = false;
                } else if discarding_oversized_line {
                    continue;
                } else if buffered.len() < MAX_SSE_LINE_BYTES {
                    buffered.push(byte);
                } else {
                    // Drop the remainder of this single overlarge event line while continuing
                    // to drain the HTTP stream. The buffer itself can never grow past the cap.
                    buffered.clear();
                    discarding_oversized_line = true;
                }
            }
        }
        if !discarding_oversized_line && !buffered.is_empty() {
            consume_openai_sse_line(
                &buffered,
                &mut assistant,
                &mut usage,
                req.on_delta.as_deref(),
            );
        }
        Ok(ProviderTurnResponse {
            provider_session_id: format!("local_{}", Uuid::new_v4().simple()),
            assistant_text: assistant,
            usage,
            resumed_existing_session: false,
            structured_output: None,
            metadata: serde_json::json!({"base_url": base_url}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_claude_state_is_copied_without_a_credentials_file() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("host/.claude/.claude.json");
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(
            &state,
            r#"{"hasCompletedOnboarding":true,"hooks":{"fixture":[]}}"#,
        )
        .unwrap();
        let destination = root.path().join("sandbox/.claude/.claude.json");
        copy_sanitized_claude_json(&state, &destination, &RedactionRegistry::new());
        let copy: serde_json::Value =
            serde_json::from_slice(&std::fs::read(destination).unwrap()).unwrap();
        assert_eq!(copy, serde_json::json!({"hasCompletedOnboarding":true}));
    }

    #[test]
    fn cli_status_does_not_turn_local_disk_exhaustion_or_assistant_text_into_quota_failover() {
        let redaction = RedactionRegistry::new();
        let disk = CliRunOutput {
            stdout: String::new(),
            stderr: "failed printing to stdout: Disk quota exceeded (os error 122)".into(),
            exit_code: Some(1),
            timed_out: false,
        };
        let err = check_cli_status("opencode", &disk, None, &redaction).unwrap_err();
        assert!(
            matches!(err, ProviderError::ExecutionFailed { .. }),
            "local disk exhaustion must not be classified as provider throttling: {err:?}"
        );

        let benign = CliRunOutput {
            stdout: "I checked the quota design and HTTP 429 handling; task complete.".into(),
            stderr: String::new(),
            exit_code: Some(0),
            timed_out: false,
        };
        check_cli_status("opencode", &benign, None, &redaction)
            .expect("ordinary successful assistant text must not become a quota event");

        for (provider, partial_reply) in [
            (
                "opencode",
                "I implemented HTTP 429 handling for the rate limit.",
            ),
            ("devin", r#"{"type":"error","error":{"status":429}}"#),
            (
                "claude-code",
                r#"{"type":"assistant","message":{"example":{"error":{"status":429}}}}"#,
            ),
        ] {
            let local_failure = CliRunOutput {
                stdout: partial_reply.into(),
                stderr: "failed to write checkpoint: permission denied".into(),
                exit_code: Some(1),
                timed_out: false,
            };
            assert!(matches!(
                check_cli_status(provider, &local_failure, None, &redaction),
                Err(ProviderError::ExecutionFailed { .. })
            ));
        }
    }

    #[test]
    fn cli_status_preserves_explicit_provider_throttling_evidence() {
        let redaction = RedactionRegistry::new();
        let framed = CliRunOutput {
            stdout: r#"{"type":"error","error":{"message":"rate limit exceeded","status":429}}"#
                .into(),
            stderr: String::new(),
            exit_code: Some(0),
            timed_out: false,
        };
        let err = check_cli_status("opencode", &framed, None, &redaction).unwrap_err();
        assert!(matches!(err, ProviderError::UsageLimitExceeded { .. }));

        let nonzero = CliRunOutput {
            stdout: String::new(),
            stderr: "provider error: usage limit exceeded".into(),
            exit_code: Some(1),
            timed_out: false,
        };
        let err = check_cli_status("claude-code", &nonzero, None, &redaction).unwrap_err();
        assert!(matches!(err, ProviderError::UsageLimitExceeded { .. }));
    }

    #[test]
    fn only_explicit_plain_http_statuses_on_failed_commands_trigger_quota_failover() {
        let registry = RedactionRegistry::new();
        for (message, throttle) in [
            ("HTTP 429", true),
            ("error: 429", true),
            ("HTTP/1.1 429", true),
            ("provider status=429", true),
            ("error: 1429", false),
            ("error: 4290", false),
            ("failed reading line 429", false),
            (
                "disk quota exceeded (os error 122) while logging HTTP 429",
                false,
            ),
        ] {
            let output = CliRunOutput {
                stderr: message.into(),
                stdout: String::new(),
                exit_code: Some(1),
                timed_out: false,
            };
            let error = check_cli_status("devin", &output, None, &registry).unwrap_err();
            assert_eq!(
                matches!(error, ProviderError::UsageLimitExceeded { .. }),
                throttle,
                "{message}"
            );
        }
    }

    #[test]
    fn devin_modes_are_real_cli_values_and_restricted_config_is_conservative() {
        let valid = ["normal", "accept-edits", "smart", "dangerous", "autonomous"];
        for policy in [
            AccessPolicy::WorkspaceOnly,
            AccessPolicy::AskFirst,
            AccessPolicy::AutonomousPr,
            AccessPolicy::FullAutoMerge,
        ] {
            let mode = devin_permission_mode(policy);
            assert!(valid.contains(&mode), "invalid Devin mode {mode}");
            let config = devin_permission_config(policy, mode);
            assert_eq!(config["permission_mode"], mode);
            assert_eq!(config["sandbox"]["excluded"]["deny"][0], "Exec(**)");
        }
        for restricted in [AccessPolicy::WorkspaceOnly, AccessPolicy::AskFirst] {
            let mode = devin_permission_mode(restricted);
            assert_eq!(mode, "normal");
            let config = devin_permission_config(restricted, mode);
            let ask = config["permissions"]["ask"].as_array().unwrap();
            assert!(ask.iter().any(|v| v == "Write(**)"));
            assert!(ask.iter().any(|v| v == "Fetch(**)"));
            assert!(config["disabled_tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "webfetch"));
        }
        assert_eq!(devin_permission_mode(AccessPolicy::AutonomousPr), "smart");
        assert_eq!(
            devin_permission_mode(AccessPolicy::FullAutoMerge),
            "dangerous"
        );
    }

    #[test]
    fn auth_file_secret_extraction_registers_tokens_without_metadata_false_positives() {
        let reg = RedactionRegistry::new();
        let gemini_oauth = br#"{
            "access_token": "ya29.a0AfH6SM_test_gemini_access_token_998877",
            "refresh_token": "1//0g_test_gemini_refresh_token_112233",
            "token_type": "Bearer",
            "scope": "https://www.googleapis.com/auth/cloud-platform"
        }"#;
        let opencode_auth = br#"{
            "anthropic": {
                "type": "oauth",
                "access": "oc-access-secret-token-778899",
                "refresh": "oc-refresh-secret-token-445566"
            }
        }"#;
        register_auth_file_secrets(gemini_oauth, &reg);
        register_auth_file_secrets(opencode_auth, &reg);
        register_auth_file_secrets(
            br#"{"credentials":{"value":"fixture-letters"},"key":"fixture-apikey"}"#,
            &reg,
        );

        for secret in [
            "ya29.a0AfH6SM_test_gemini_access_token_998877",
            "1//0g_test_gemini_refresh_token_112233",
            "oc-access-secret-token-778899",
            "oc-refresh-secret-token-445566",
            "fixture-letters",
            "fixture-apikey",
        ] {
            let scrubbed = reg.redact_text(&format!("leaked={secret}"));
            assert!(!scrubbed.contains(secret), "secret leaked: {scrubbed}");
            assert!(scrubbed.contains("[REDACTED_SECRET]"));
        }

        // Benign metadata strings must NOT be registered as secrets.
        assert_eq!(
            reg.redact_text("Authorization type Bearer with oauth scope"),
            "Authorization type Bearer with oauth scope"
        );
    }

    #[test]
    fn sweep_stale_sandbox_homes_removes_dead_pid_dirs_and_preserves_live_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let dead_dir = tmp
            .path()
            .join(format!("{SANDBOX_HOME_PREFIX}99999999-deadbeef"));
        let live_dir = tmp
            .path()
            .join(format!("{SANDBOX_HOME_PREFIX}{}-live", std::process::id()));
        let target_dir = tmp.path().join("unrelated-target");
        std::fs::create_dir_all(&dead_dir).unwrap();
        std::fs::write(dead_dir.join("cred.json"), "secret").unwrap();
        std::fs::create_dir_all(&live_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        #[cfg(unix)]
        {
            let symlink_entry = tmp
                .path()
                .join(format!("{SANDBOX_HOME_PREFIX}99999999-symlink"));
            std::os::unix::fs::symlink(&target_dir, &symlink_entry).unwrap();
        }

        let removed = sweep_stale_sandbox_homes_in(tmp.path());
        assert_eq!(removed, 1);
        assert!(!dead_dir.exists(), "dead PID sandbox home must be swept");
        assert!(live_dir.exists(), "live PID sandbox home must be preserved");
        assert!(
            target_dir.exists(),
            "symlink target must never be followed or deleted"
        );
    }
    #[tokio::test]
    async fn endpoint_validation_rejects_queries_fragments_and_forbidden_ip_targets() {
        for bad in [
            "http://127.0.0.1:11434/v1?api_key=secret",
            "http://127.0.0.1:11434/v1#fragment",
            "http://169.254.169.254/latest/meta-data",
            "http://[::ffff:169.254.169.254]/latest/meta-data",
            "http://0.0.0.0/",
            "http://255.255.255.255/",
            "http://224.0.0.1/",
            "http://192.0.2.1/",
            "http://198.51.100.1/",
            "http://203.0.113.1/",
            "http://198.18.0.1/",
            "http://[fe80::1]/",
            "http://[2001:db8::1]/",
        ] {
            assert!(
                validate_endpoint_destination(bad).await.is_err(),
                "{bad} must be rejected"
            );
        }
    }

    #[tokio::test]
    async fn endpoint_validation_allows_loopback_private_tailscale_and_public_unicast() {
        for good in [
            "http://127.0.0.1:11434/v1",
            "http://[::1]:11434/v1",
            "http://10.10.0.8:8000/v1",
            "http://172.16.20.4:8000/v1",
            "http://192.168.1.20:8000/v1",
            "http://100.64.1.5:8000/v1",
            "http://8.8.8.8/v1",
        ] {
            let validated = validate_endpoint_destination(good)
                .await
                .unwrap_or_else(|err| panic!("{good} must be allowed: {err}"));
            assert!(!validated.resolved_addrs.is_empty());
        }
    }

    #[test]
    fn devin_prompt_file_uses_0700_isolated_dir_outside_workspace_and_cleans_up() {
        let workspace = tempfile::tempdir().unwrap();
        let guard =
            DevinPromptFileGuard::write("secret prompt", SandboxTier::Tier0LocalTrusted, None)
                .unwrap();
        let path = guard.path().to_path_buf();
        let dir = path.parent().unwrap().to_path_buf();
        assert!(!path.starts_with(workspace.path()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret prompt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(guard);
        assert!(
            !dir.exists(),
            "isolated prompt directory must be removed on drop"
        );
    }

    #[test]
    fn stale_devin_prompt_dirs_sweep_only_dead_pid_dirs_without_following_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let dead = tmp
            .path()
            .join(format!("{DEVIN_PROMPT_DIR_PREFIX}99999999-deadbeef"));
        let live = tmp.path().join(format!(
            "{DEVIN_PROMPT_DIR_PREFIX}{}-live",
            std::process::id()
        ));
        let target = tmp.path().join("target");
        std::fs::create_dir_all(&dead).unwrap();
        std::fs::write(dead.join("prompt.txt"), "secret").unwrap();
        std::fs::create_dir_all(&live).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        #[cfg(unix)]
        {
            let symlink = tmp
                .path()
                .join(format!("{DEVIN_PROMPT_DIR_PREFIX}99999999-link"));
            std::os::unix::fs::symlink(&target, &symlink).unwrap();
        }
        assert_eq!(
            sweep_stale_pid_dirs_in(tmp.path(), DEVIN_PROMPT_DIR_PREFIX),
            1
        );
        assert!(!dead.exists());
        assert!(live.exists());
        assert!(target.exists());
    }
}
