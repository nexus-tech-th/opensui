use std::collections::{BTreeMap, HashMap};
use std::io::Write;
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
use opensui_vault::RedactionRegistry;
use opensui_worktree::SharedToolchainCachePool;
use uuid::Uuid;

use crate::adapter::{
    ProviderAdapter, ProviderCapabilities, ProviderError, ProviderTurnRequest,
    ProviderTurnResponse, TokenUsage,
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

fn resolve_executable_on_path(program: &str) -> Option<PathBuf> {
    let direct = Path::new(program);
    if direct.components().count() > 1 {
        return is_executable_file(direct).then(|| direct.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn binary_exists(bin: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // Keying by PATH as well as the binary name prevents a host probe from poisoning
    // tests that install temporary fake provider CLIs in a PATH override.
    let key = format!("{bin}\0{}", std::env::var("PATH").unwrap_or_default());
    if let Some(hit) = cache.lock().expect("provider probe cache").get(&key) {
        return *hit;
    }
    let found = resolve_executable_on_path(bin).is_some();
    cache
        .lock()
        .expect("provider probe cache")
        .insert(key, found);
    found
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

/// Detect whether a canonical user-installed binary lives inside a self-contained tool
/// package tree (e.g. `~/.local/share/claude`, `~/.codex/packages`, `~/.opencode`,
/// `~/.nvm`, `~/.fnm`, `~/.volta`, `~/.bun`, `~/.mise`, `~/.asdf`, `~/.npm-global`) so
/// companion libraries/assets next to the executable are also mounted read-only.
fn tool_package_root(canonical_binary: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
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
                ".opencode" | ".nvm" | ".fnm" | ".volta" | ".bun" | ".asdf" | ".mise" | ".npm-global"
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
        push_validated_mount(mounts, ExtraBindMount::read_only(canonical.clone(), resolved));
    }
    if let Some(interp) = read_shebang_interpreter(&canonical) {
        push_executable_mounts(mounts, &interp, canonical_workspace, depth + 1);
    }
}

const MAX_COPIED_AUTH_BYTES: u64 = 256 * 1024;

/// Copy a single allowlisted host auth file into the ephemeral per-turn sandbox HOME.
/// Refuses symlinks, non-regular files, and oversized files; writes with mode `0600`.
fn copy_regular_auth_file(src: &Path, dst: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(src) else {
        return;
    };
    if !meta.file_type().is_file() || meta.len() > MAX_COPIED_AUTH_BYTES {
        return;
    }
    let Ok(bytes) = std::fs::read(src) else {
        return;
    };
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
        let _ = f.write_all(&bytes);
    }
}

/// Copy ONLY minimal auth-identity fields from host `~/.claude.json` into the ephemeral
/// sandbox HOME, stripping `mcpServers`, `projects`, `hooks`, and any executable config.
fn copy_sanitized_claude_json(src: &Path, dst: &Path) {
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
    for key in ["oauthAccount", "userID", "hasCompletedOnboarding", "numStartups"] {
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
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    if let Ok(mut f) = opts.open(dst) {
        let _ = f.write_all(&serialized);
    }
}

/// Ephemeral per-turn sandbox HOME directory (`0700`, removed on drop).
/// Isolates Tier-1 provider CLIs completely from host `$HOME` so an agent can NEVER
/// write host hooks (`~/.claude/settings.json`, `~/.codex/hooks.json`, `~/.cache/opencode/packages`)
/// or read other projects' transcripts, while still copying only minimal auth files.
struct EphemeralSandboxHome {
    root: PathBuf,
}

impl Drop for EphemeralSandboxHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl EphemeralSandboxHome {
    fn create(provider: &str) -> Result<Self, ProviderError> {
        let base = if Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let raw_dir = base.join(format!("opensui-sbx-home-{}", Uuid::new_v4().simple()));
        let mut builder = std::fs::DirBuilder::new();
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
        if let Some(host_home) = std::env::var_os("HOME").map(PathBuf::from) {
            match provider {
                "claude-code" => {
                    copy_regular_auth_file(
                        &host_home.join(".claude/.credentials.json"),
                        &root.join(".claude/.credentials.json"),
                    );
                    copy_sanitized_claude_json(
                        &host_home.join(".claude.json"),
                        &root.join(".claude.json"),
                    );
                }
                "codex" => {
                    copy_regular_auth_file(
                        &host_home.join(".codex/auth.json"),
                        &root.join(".codex/auth.json"),
                    );
                }
                "opencode" => {
                    copy_regular_auth_file(
                        &host_home.join(".local/share/opencode/auth.json"),
                        &root.join(".local/share/opencode/auth.json"),
                    );
                }
                "gemini" => {
                    copy_regular_auth_file(
                        &host_home.join(".gemini/oauth_creds.json"),
                        &root.join(".gemini/oauth_creds.json"),
                    );
                    copy_regular_auth_file(
                        &host_home.join(".gemini/google_accounts.json"),
                        &root.join(".gemini/google_accounts.json"),
                    );
                }
                _ => {}
            }
        }
        Ok(Self { root })
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn env_overrides(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("HOME".into(), self.root.to_string_lossy().to_string());
        env.insert(
            "XDG_CONFIG_HOME".into(),
            self.root.join(".config").to_string_lossy().to_string(),
        );
        env.insert(
            "XDG_DATA_HOME".into(),
            self.root.join(".local/share").to_string_lossy().to_string(),
        );
        env.insert(
            "XDG_STATE_HOME".into(),
            self.root.join(".local/state").to_string_lossy().to_string(),
        );
        env.insert(
            "XDG_CACHE_HOME".into(),
            self.root.join(".cache").to_string_lossy().to_string(),
        );
        env.insert(
            "TMPDIR".into(),
            self.root.join(".tmp").to_string_lossy().to_string(),
        );
        env
    }
}

/// Build the minimal, fail-closed set of Tier-1 Bubblewrap extra mounts required so real
/// user-installed provider CLIs (`claude`, `codex`, `opencode`, `gemini`) and the
/// `opensui mcp-bridge` binary work inside the default Tier-1 sandbox with ZERO read-write
/// mounts into host `$HOME`. Only the ephemeral per-turn `sandbox_home` is writable.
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

/// Execute a provider CLI through the exact requested sandbox tier. Tier 1/2 are
/// fail-closed: this helper never silently falls back to Tier 0.
async fn execute_provider_cli<F>(
    req: &ProviderTurnRequest,
    provider: &'static str,
    program: &str,
    args: Vec<String>,
    stdin_text: Option<String>,
    extra_env: BTreeMap<String, String>,
    on_output: F,
) -> Result<CliRunOutput, ProviderError>
where
    F: Fn(SandboxStream, &[u8]) + Send + Sync + 'static,
{
    let cache_pool = provider_cache_pool();
    // Fork an ephemeral turn-local redaction snapshot so per-turn session tokens and
    // scoped secrets never accumulate unboundedly inside the shared daemon registry.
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
    let _sandbox_home_guard = if req.sandbox_tier == SandboxTier::Tier1OsSandbox {
        let home = EphemeralSandboxHome::create(provider)?;
        spec.extra_mounts = provider_sandbox_mounts(
            home.path(),
            program,
            req.mcp_endpoint_url.is_some() && req.mcp_session_token.is_some(),
            &req.working_dir,
        );
        sandbox_home_env = home.env_overrides();
        Some(home)
    } else {
        None
    };

    let mut exec = ExecSpec::new(command_string(program, &args));
    exec.timeout = cli_timeout();
    exec.stdin_text = stdin_text;
    // Inject ephemeral sandbox HOME + thread-scoped vault secrets into the scrubbed child
    // environment, then overlay control-plane variables (MCP, config paths) last.
    let mut merged_env = sandbox_home_env;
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
                .map_err(|err| sandbox_exec_error(provider, err))?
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
        SandboxTier::Tier3MicroVm => return Err(ProviderError::ExecutionFailed {
            provider: provider.into(),
            message:
                "Tier 3 microVM provider execution is not implemented; refusing silent downgrade"
                    .into(),
        }),
    };

    Ok(CliRunOutput {
        stdout: result.stdout,
        stderr: result.stderr,
        exit_code: Some(result.exit_code),
        timed_out: result.timed_out,
    })
}

fn check_cli_status(
    provider: &'static str,
    output: &CliRunOutput,
    resume_session_id: Option<&str>,
    redaction: &RedactionRegistry,
) -> Result<(), ProviderError> {
    let lower = format!("{} {}", output.stdout, output.stderr).to_lowercase();
    if lower.contains("rate limit")
        || lower.contains("usage limit")
        || lower.contains("429")
        || lower.contains("quota")
    {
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

/// Forward newline-delimited stdout events into truthful assistant-text deltas.
fn jsonl_delta_forwarder<P>(
    on_delta: Option<Arc<dyn Fn(String) + Send + Sync>>,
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
                        callback(delta);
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
}

impl Drop for SecureTempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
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
            binary_available: binary_exists("claude"),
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

        let forwarder = jsonl_delta_forwarder(req.on_delta.clone(), claude_delta_parser());
        let output = execute_provider_cli(
            &req,
            "claude-code",
            "claude",
            args,
            Some(prompt),
            env.clone(),
            forwarder,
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
            binary_available: binary_exists("codex"),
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
        let forwarder = jsonl_delta_forwarder(req.on_delta.clone(), codex_delta_parser());
        let output = execute_provider_cli(
            &req,
            "codex",
            "codex",
            args,
            Some(prompt),
            std::mem::take(&mut env),
            forwarder,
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
        ProviderCapabilities {
            provider_id: "opencode".into(),
            display_name: "OpenCode (ACP)".into(),
            models: vec!["default".into()],
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available: binary_exists("opencode"),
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
        let forwarder = jsonl_delta_forwarder(req.on_delta.clone(), opencode_delta_parser());
        let output =
            execute_provider_cli(&req, "opencode", "opencode", args, None, env, forwarder).await?;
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

fn ensure_no_untrusted_gemini_project_config(working_dir: &Path) -> Result<(), ProviderError> {
    let project_settings = working_dir.join(".gemini/settings.json");
    if !project_settings.exists() {
        return Ok(());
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
        ProviderCapabilities {
            provider_id: "gemini".into(),
            display_name: "Gemini CLI".into(),
            models: vec!["gemini-3-pro".into(), "gemini-3-flash".into()],
            supports_resume: true,
            supports_native_compact: false,
            supports_mcp: true,
            binary_available: binary_exists("gemini"),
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
        if matches!(
            req.permission_ceiling,
            AccessPolicy::WorkspaceOnly | AccessPolicy::AskFirst
        ) {
            // Fail closed if a workspace `.gemini/settings.json` attempts to auto-spawn
            // untrusted MCP servers, discovery/call commands, or hooks in Plan/WorkspaceOnly.
            ensure_no_untrusted_gemini_project_config(&req.working_dir)?;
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
        let forwarder = jsonl_delta_forwarder(req.on_delta.clone(), gemini_delta_parser());
        let output =
            execute_provider_cli(&req, "gemini", "gemini", args, None, env, forwarder).await?;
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

/// Local OpenAI-compatible HTTP adapter for Ollama (`http://127.0.0.1:11434/v1`) or vLLM.
#[derive(Debug, Clone)]
pub struct LocalOpenAiAdapter {
    base_url: String,
    client: reqwest::Client,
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
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(180))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }
}

#[async_trait]
impl ProviderAdapter for LocalOpenAiAdapter {
    fn provider_id(&self) -> &'static str {
        "local"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider_id: "local".into(),
            display_name: "Local LLM (Ollama / vLLM)".into(),
            models: vec!["qwen2.5-coder:32b".into(), "deepseek-r1:32b".into()],
            supports_resume: false,
            supports_native_compact: false,
            supports_mcp: false,
            binary_available: binary_exists("ollama")
                || std::env::var("OPENSUI_LOCAL_OPENAI_URL").is_ok(),
        }
    }

    async fn execute_turn(
        &self,
        req: ProviderTurnRequest,
    ) -> Result<ProviderTurnResponse, ProviderError> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let body = serde_json::json!({
            "model": req.model,
            "stream": true,
            "messages": [
                {"role":"system","content":req.system_instructions},
                {"role":"user","content":compose_cli_prompt(&req)}
            ]
        });
        let mut resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: e.to_string(),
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
            let text = resp.text().await.unwrap_or_default();
            return Err(ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: format!("HTTP {status}: {text}"),
            });
        }
        let mut assistant = String::new();
        let mut usage = TokenUsage::default();
        let mut buffered = String::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ProviderError::ExecutionFailed {
                provider: "local".into(),
                message: e.to_string(),
            })?
        {
            buffered.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(ix) = buffered.find('\n') {
                let line = buffered[..ix].trim().to_string();
                buffered.drain(..=ix);
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
                    continue;
                };
                if let Some(delta) = v
                    .pointer("/choices/0/delta/content")
                    .and_then(|v| v.as_str())
                {
                    assistant.push_str(delta);
                    if let Some(callback) = &req.on_delta {
                        callback(delta.to_string())
                    }
                }
                if let Some(u) = v.get("usage") {
                    usage = TokenUsage {
                        uncached_input_tokens: u
                            .get("prompt_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        cached_input_tokens: u
                            .pointer("/prompt_tokens_details/cached_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        output_tokens: u
                            .get("completion_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        reasoning_tokens: u
                            .pointer("/completion_tokens_details/reasoning_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                    };
                }
            }
        }
        Ok(ProviderTurnResponse {
            provider_session_id: format!("local_{}", Uuid::new_v4().simple()),
            assistant_text: assistant,
            usage,
            resumed_existing_session: false,
            structured_output: None,
            metadata: serde_json::json!({"base_url": self.base_url}),
        })
    }
}
