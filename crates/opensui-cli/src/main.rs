mod applications;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use opensui_acp::{AcpRegistryManager, ProviderRegistry};
use opensui_cli::access::{
    desktop_browser_session, render_qr_half_blocks, render_sign_in_block, update_restart_decision,
    SignInEnvironment, UpdateRestartDecision,
};
use opensui_cli::bootstrap::{
    ai_cli_probes, git_available, initialize_data_dir, inspect_migration_count,
    load_or_create_daemon_token, resolve_data_dir,
};
use opensui_cli::client::{
    encode_uri_component, probe_health, redact_secret_text, DaemonClient, DaemonErrorKind,
    DEFAULT_DAEMON_URL,
};
use opensui_cli::env_detect::{
    detect_environment, detect_environment_from, EnvironmentProbe, EnvironmentProfile,
    EnvironmentReport,
};
use opensui_cli::render::{
    array_field, bool_field, f64_field, inline_text, render_pairing_offer, str_field, u64_field,
};
use opensui_cli::self_update::{
    perform_self_update, prepare_binary_removal, purge_data_dir, validate_data_purge,
    SelfUpdateOptions, DEFAULT_RELEASE_REPOSITORY,
};
use opensui_cli::service::{self, background_service_status, install_service};
use opensui_connect::IdentityKeypair;
use opensui_db::Database;
use opensui_engine::{GitHubEnvReviewClientFactory, OrchestratorEngine};
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, DelegationPolicy, ExecutionRole,
    SuiDropletConfig,
};
use opensui_relay::{run_relay_server, RelayServerConfig};
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zeroize::Zeroize;

#[derive(Parser)]
#[command(
    name = "opensui",
    version,
    about = "OpenSUI (水) — Autonomous Multi-Agent Coding Control Plane"
)]
struct Cli {
    /// Local data directory (defaults to ~/.opensui)
    #[arg(long, env = "OPENSUI_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize the local data directory, SQLite database, daemon token, and first-run checks
    Init {
        /// Install and build the web UI PWA before printing next steps
        #[arg(long, default_value_t = false)]
        build_ui: bool,
        /// Override installation guidance for this host profile
        #[arg(long, value_enum, default_value_t = InstallProfile::Auto)]
        profile: InstallProfile,
        /// Suppress the copy-and-paste next-steps block (used by installers)
        #[arg(long, default_value_t = false)]
        no_next_steps: bool,
    },
    /// Start the headless OpenSUI Rust daemon (HTTP + WebSocket + Control-Plane MCP)
    Serve {
        #[cfg(windows)]
        #[arg(long, hide = true)]
        windows_logon_task: bool,
        #[arg(long, default_value = "127.0.0.1:4310")]
        bind: SocketAddr,
        /// Explicitly opt into exposing the authenticated control plane off-loopback
        #[arg(long, default_value_t = false)]
        allow_remote: bool,
        /// Zero-knowledge relay WebSocket URL used by the daemon's outbound relay client
        #[arg(long)]
        relay_url: Option<String>,
        /// Explicit hostname or host:port allowed for remote/Tailscale/reverse-proxy access
        #[arg(
            long = "allowed-host",
            env = "OPENSUI_ALLOWED_HOSTS",
            value_delimiter = ','
        )]
        allowed_hosts: Vec<String>,
        /// Automatic Tailscale listener access (auto discovers tailscale when running)
        #[arg(long, value_enum, env = "OPENSUI_TAILSCALE", default_value_t = TailscaleCliMode::Auto)]
        tailscale: TailscaleCliMode,
    },
    /// Install, start, inspect, and remove the OpenSUI background service
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Check for or install a verified OpenSUI release binary update
    #[command(alias = "upgrade")]
    Update {
        /// Only check the latest release; never download or replace the binary
        #[arg(long, default_value_t = false)]
        check: bool,
        /// Install a specific v<semver> release tag instead of the latest release
        #[arg(long)]
        version: Option<String>,
        /// GitHub release repository in owner/name form
        #[arg(long, default_value = DEFAULT_RELEASE_REPOSITORY)]
        repo: String,
        /// Do not restart an active user service after replacing the binary
        #[arg(long, default_value_t = false)]
        no_restart: bool,
    },
    /// Safely remove the service and current binary while preserving user data by default
    Uninstall {
        /// Confirm without an interactive prompt
        #[arg(long, default_value_t = false)]
        yes: bool,
        /// Also delete the OpenSUI data directory, vault, and SQLite state
        #[arg(long, default_value_t = false)]
        purge_data: bool,
        /// Remove the system-level service instead of the user service
        #[arg(long, default_value_t = false)]
        system: bool,
        /// Override development-binary safety checks after explicit confirmation
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Manage the official Zed ACP agent registry through the live daemon
    Acp {
        #[command(subcommand)]
        action: AcpAction,
    },
    /// Install MCP applications and manage Droplet access through the daemon
    #[command(visible_alias = "app")]
    Apps {
        #[command(subcommand)]
        action: applications::ApplicationAction,
    },
    /// Inspect daemon reachability, local toolchains, sandbox tiers, migrations, and AI CLIs
    Doctor,
    /// Print a concise live daemon control-plane dashboard
    Status,
    /// Print one-click browser sign-in links for this daemon
    Link {
        /// Print the raw sign-in-links JSON response
        #[arg(long, default_value_t = false)]
        json: bool,
        /// Also render the preferred sign-in link as a terminal QR code
        #[arg(long, default_value_t = false)]
        qr: bool,
        /// Retry while the daemon starts, up to this many seconds
        #[arg(long, default_value_t = 0)]
        wait: u64,
    },
    /// Print one-click sign-in links and open the local link on desktop sessions
    Open {
        /// Retry while the daemon starts, up to this many seconds
        #[arg(long, default_value_t = 0)]
        wait: u64,
    },
    /// Sign out browser sessions on this daemon
    Signout {
        /// Revoke every browser session, including the caller
        #[arg(long, required = true, default_value_t = false)]
        all: bool,
    },
    /// Manage provider instances, credentials, and interactive provider login
    Provider {
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Manage persistent Sui Droplet agents through the live daemon
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// List or create durable conversation threads through the live daemon
    Thread {
        #[command(subcommand)]
        action: ThreadAction,
    },
    /// Send a message to a durable thread through the live daemon
    Chat {
        thread_id: String,
        message: String,
        #[arg(long, value_enum, default_value_t = ChatMode::Steer)]
        mode: ChatMode,
        /// Restart the provider with a fresh portable handoff context
        #[arg(long, default_value_t = false)]
        fresh: bool,
    },
    /// Manage team projects and repository routing through the live daemon
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Inspect LINE OA channels, groups, and pending approvals through the live daemon
    Line {
        #[command(subcommand)]
        action: LineAction,
    },
    /// Manage long-running mission control planes through the live daemon
    Mission {
        #[command(subcommand)]
        action: MissionAction,
    },
    /// Inspect or refresh exact LLM quota telemetry through the live daemon
    Quota {
        #[command(subcommand)]
        action: QuotaAction,
    },
    /// Scan repositories and build immutable context packs through the live daemon
    Index {
        #[command(subcommand)]
        action: IndexAction,
    },
    /// List or refresh deterministic living repository wiki pages through the live daemon
    Wiki {
        #[command(subcommand)]
        action: WikiAction,
    },
    /// Inspect and review tracked pull requests through the live daemon
    Pr {
        #[command(subcommand)]
        action: PrAction,
    },
    /// Pair a trusted mobile/device surface using accountless Noise E2EE
    Pair {
        #[command(subcommand)]
        action: PairAction,
    },
    /// Manage paired OpenSUI Connect devices through the live daemon
    Connect {
        #[command(subcommand)]
        action: ConnectAction,
    },
    /// Start the zero-knowledge OpenSUI relay (opaque ciphertext only)
    Relay {
        #[arg(long, default_value = "127.0.0.1:4320")]
        bind: SocketAddr,
    },
    /// Stdio-to-HTTP bridge for injecting `opensui-mcp` into CLI harnesses
    McpBridge {
        #[arg(
            long,
            env = "OPENSUI_MCP_URL",
            default_value = "http://127.0.0.1:4310/mcp"
        )]
        url: String,
        #[arg(long, env = "OPENSUI_MCP_TOKEN")]
        token: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum TailscaleCliMode {
    Auto,
    Off,
}

impl TailscaleCliMode {
    fn server_mode(self) -> opensui_server::remote_access::TailscaleMode {
        match self {
            Self::Auto => opensui_server::remote_access::TailscaleMode::Auto,
            Self::Off => opensui_server::remote_access::TailscaleMode::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum InstallProfile {
    Auto,
    Server,
    Desktop,
}

impl InstallProfile {
    fn override_value(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Server => Some("server"),
            Self::Desktop => Some("desktop"),
        }
    }
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Install a systemd unit, launchd agent or Windows per-user logon task
    Install {
        #[arg(long, default_value = "127.0.0.1:4310")]
        bind: SocketAddr,
        /// Explicitly opt into exposing the authenticated control plane off-loopback
        #[arg(long, default_value_t = false)]
        allow_remote: bool,
        /// Zero-knowledge relay WebSocket URL used by the daemon's outbound relay client
        #[arg(long)]
        relay_url: Option<String>,
        /// Explicit hostname or host:port allowed for remote/Tailscale/reverse-proxy access
        #[arg(
            long = "allowed-host",
            env = "OPENSUI_ALLOWED_HOSTS",
            value_delimiter = ','
        )]
        allowed_hosts: Vec<String>,
        /// Unprivileged account used by a Linux --system systemd service
        #[arg(long)]
        service_user: Option<String>,
        /// Optional group used by a Linux --system systemd service (defaults to service user)
        #[arg(long)]
        service_group: Option<String>,
        /// Install as a system service instead of a user service (Linux systemd only)
        #[arg(long, default_value_t = false)]
        system: bool,
        /// Start the service immediately after installation
        #[arg(long, default_value_t = false)]
        start: bool,
        /// Print the unit, plist or Windows task XML without installing or starting it
        #[arg(long, visible_alias = "dry-run", default_value_t = false)]
        print_unit: bool,
        /// Automatic Tailscale listener access written into the service invocation
        #[arg(long, value_enum, env = "OPENSUI_TAILSCALE", default_value_t = TailscaleCliMode::Auto)]
        tailscale: TailscaleCliMode,
    },
    Start {
        #[arg(long, default_value_t = false)]
        system: bool,
    },
    Stop {
        #[arg(long, default_value_t = false)]
        system: bool,
    },
    Restart {
        #[arg(long, default_value_t = false)]
        system: bool,
    },
    Status {
        #[arg(long, default_value_t = false)]
        system: bool,
    },
    Logs {
        #[arg(long, default_value_t = 50)]
        lines: u32,
        #[arg(long, default_value_t = false)]
        system: bool,
    },
    Uninstall {
        #[arg(long, default_value_t = false)]
        system: bool,
    },
}

#[derive(Subcommand)]
enum AcpAction {
    /// List catalog agents from the daemon's cached official registry
    List {
        #[arg(long, default_value_t = false)]
        installed: bool,
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Synchronize catalog metadata immediately using ETag revalidation
    Sync,
    /// Install or upgrade one registry agent
    Install {
        agent_id: String,
        /// Explicitly trust an official hashless binary while pinning its observed SHA-256
        #[arg(long, default_value_t = false)]
        allow_unverified_hashless: bool,
    },
    /// Upgrade one agent, or sweep all installed unpinned agents when omitted
    Update { agent_id: Option<String> },
    /// Roll back one agent to its retained verified previous version
    Rollback { agent_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ProjectConfirmMode {
    Always,
    Unsure,
    Auto,
}

impl ProjectConfirmMode {
    fn as_protocol(self) -> &'static str {
        match self {
            Self::Always => "always_confirm",
            Self::Unsure => "confirm_when_unsure",
            Self::Auto => "auto_start",
        }
    }
}

#[derive(Subcommand)]
enum ProjectAction {
    /// List projects with assigned agents and usage counts
    List,
    /// Create a team project
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, value_delimiter = ',')]
        aliases: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        #[arg(long, value_enum, default_value_t = ProjectConfirmMode::Always)]
        confirm: ProjectConfirmMode,
    },
    /// Assign an agent to a project roster without dropping existing assignments
    Assign {
        project_id: String,
        #[arg(long)]
        agent: String,
        #[arg(long, default_value = "member")]
        role: String,
        #[arg(long, default_value_t = false)]
        primary: bool,
    },
}

#[derive(Subcommand)]
enum LineAction {
    /// List configured LINE OA channels without exposing secret material
    List,
    /// List known external LINE groups/chats
    Groups,
    /// List pending LINE approval/project-picker actions
    Pending,
    /// Approve a pending action, optionally selecting a project
    Approve {
        action_id: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Reject a pending action
    Reject { action_id: String },
}

#[derive(Subcommand)]
enum ProviderAction {
    /// List configured provider instances and the provider catalog
    List,
    /// Add a provider instance; API keys are write-only and stored only in the daemon vault
    Add {
        provider_id: String,
        #[arg(long)]
        display_name: String,
        #[arg(long)]
        auth_method: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        default_model: Option<String>,
        #[arg(long)]
        default_reasoning_effort: Option<String>,
        #[arg(long)]
        api_key_env_var: Option<String>,
        /// Environment variable on THIS CLI process containing the API key
        #[arg(long)]
        api_key_env: Option<String>,
        #[arg(long, default_value_t = false)]
        set_default: bool,
        #[arg(long, default_value_t = false)]
        disabled: bool,
    },
    /// Probe binary/auth state for a provider instance
    Probe { instance_id: String },
    /// Start interactive login; optionally submit a manual code or loopback callback URL
    Login {
        instance_id: String,
        #[arg(long)]
        method: Option<String>,
        /// Environment variable on THIS CLI process containing the loopback callback URL
        #[arg(long)]
        callback_url_env: Option<String>,
        /// Prompt for the loopback callback URL without terminal echo
        #[arg(long, default_value_t = false)]
        manual_callback: bool,
        /// Environment variable on THIS CLI process containing the manual login code/token
        #[arg(long)]
        code_env: Option<String>,
        /// Prompt for the manual login code/token without terminal echo
        #[arg(long, default_value_t = false)]
        manual_code: bool,
        #[arg(long, default_value_t = false)]
        cancel: bool,
    },
    /// Log out and clear the instance's vault-backed API key
    Logout { instance_id: String },
    /// Remove a provider instance and clear thread/agent references
    Remove { instance_id: String },
}

#[derive(Subcommand)]
enum AgentAction {
    /// List agents from the live daemon; use --offline only for direct SQLite inspection
    List {
        #[arg(long, default_value_t = false)]
        offline: bool,
        #[arg(long, default_value_t = false)]
        include_archived: bool,
    },
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "Principal Orchestrator")]
        role: String,
        #[arg(long, default_value = "claude-code")]
        provider: String,
        #[arg(long, default_value = "claude-opus-5-5")]
        model: String,
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Archive an idle agent; use --force to checkpoint and archive active work
    Archive {
        agent_id: String,
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Restore an archived agent
    Restore { agent_id: String },
}

#[derive(Subcommand)]
enum ThreadAction {
    List,
    Create {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        repo: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ChatMode {
    Queue,
    Steer,
    Restart,
}

impl ChatMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Steer => "steer",
            Self::Restart => "restart",
        }
    }
}

#[derive(Subcommand)]
enum MissionAction {
    List,
    Create {
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "greenfield_build")]
        mode: String,
        #[arg(long)]
        repo_path: Option<PathBuf>,
        #[arg(long)]
        goal: Option<String>,
    },
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    Dag {
        id: String,
    },
}

#[derive(Subcommand)]
enum QuotaAction {
    Status,
    /// Ask the daemon to run zero-burn provider quota probes and persist fresh snapshots
    Probe,
}

#[derive(Subcommand)]
enum IndexAction {
    Scan {
        repo_path: PathBuf,
    },
    Pack {
        repo_path: PathBuf,
        query: String,
        #[arg(long, default_value_t = 8_000)]
        budget: u32,
    },
}

#[derive(Subcommand)]
enum WikiAction {
    List { repo_path: PathBuf },
    Refresh { repo_path: PathBuf },
}

#[derive(Subcommand)]
enum PrAction {
    List,
    Guide {
        id: String,
    },
    Review {
        id: String,
        #[arg(long, value_enum)]
        decision: ReviewDecision,
        #[arg(long)]
        comment: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ReviewDecision {
    Approve,
    RequestChanges,
}

impl ReviewDecision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request_changes",
        }
    }
}

#[derive(Subcommand)]
enum PairAction {
    Start {
        #[arg(long)]
        device_name: Option<String>,
        #[arg(long)]
        relay_url: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConnectAction {
    Devices,
    Revoke {
        device_id: String,
    },
    Complete {
        session_id: String,
        #[arg(long)]
        code: String,
        #[arg(long)]
        device_name: String,
        #[arg(long)]
        platform: Option<String>,
    },
}

async fn build_engine(
    data_dir: &Path,
    mcp_url: Option<String>,
) -> Result<std::sync::Arc<OrchestratorEngine>> {
    let db = Database::connect_file(data_dir.join("state.sqlite")).await?;
    let identity = load_or_create_connect_identity(data_dir)?;
    let redaction = RedactionRegistry::new();
    let vault = opensui_vault::SecretBroker::new_file_backed(
        data_dir.join("vault.key"),
        data_dir.join("vault-secrets.json"),
        redaction.clone(),
    )?;
    let daemon_token = load_or_create_daemon_token(data_dir)?;
    let acp_manager = std::sync::Arc::new(AcpRegistryManager::new(data_dir));
    let providers = ProviderRegistry::with_acp_registry(&acp_manager);
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        data_dir.join("worktrees"),
        redaction,
        mcp_url,
        Some(identity.0),
        Some(identity.1),
        Some(vault),
        Some(daemon_token.token().to_string()),
    );
    // This is the daemon's sole production engine-construction call site. Installing the
    // factory object performs no credential lookup or GitHub I/O; the posting worker resolves
    // credentials lazily outside every control-plane transaction. Non-daemon engine helpers
    // and tests intentionally leave the factory absent.
    engine.set_opensui_data_dir(data_dir.to_path_buf());
    engine.install_forge_review_client_factory(std::sync::Arc::new(GitHubEnvReviewClientFactory));
    engine.attach_acp_registry(acp_manager);
    Ok(engine)
}

fn load_or_create_connect_identity(data_dir: &Path) -> Result<(IdentityKeypair, String)> {
    let identity = IdentityKeypair::load_or_generate(data_dir.join("connect-identity.json"))?;
    let fp = identity.noise_fingerprint(true);
    let body = fp.split(':').nth(1).unwrap_or("local");
    let env = format!("env-{}", &body[..body.len().min(16)]);
    Ok((identity, env))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "opensui=info,tower_http=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let data_dir_explicit = std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--data-dir" || arg.to_string_lossy().starts_with("--data-dir="));
    let data_dir = resolve_data_dir(cli.data_dir);
    let db_path = data_dir.join("state.sqlite");

    match cli.command {
        Commands::Init {
            build_ui,
            profile,
            no_next_steps,
        } => cmd_init(&data_dir, build_ui, profile, no_next_steps).await?,
        Commands::Acp { action } => cmd_acp(&data_dir, action).await?,
        Commands::Apps { action } => applications::run(&daemon_client(&data_dir)?, action).await?,
        Commands::Doctor => cmd_doctor(&data_dir).await?,
        Commands::Serve {
            #[cfg(windows)]
            windows_logon_task,
            bind,
            allow_remote,
            relay_url,
            allowed_hosts,
            tailscale,
        } => {
            cmd_serve(
                #[cfg(windows)]
                windows_logon_task,
                &data_dir,
                bind,
                allow_remote,
                relay_url,
                allowed_hosts,
                tailscale,
            )
            .await?
        }
        Commands::Service { action } => cmd_service(&data_dir, data_dir_explicit, action).await?,
        Commands::Update {
            check,
            version,
            repo,
            no_restart,
        } => cmd_update(&data_dir, check, version, repo, no_restart).await?,
        Commands::Uninstall {
            yes,
            purge_data,
            system,
            force,
        } => cmd_uninstall(&data_dir, yes, purge_data, system, force).await?,
        Commands::Status => cmd_status(&daemon_client(&data_dir)?).await?,
        Commands::Link { json, qr, wait } => cmd_link(&data_dir, wait, json, qr, false).await?,
        Commands::Open { wait } => cmd_link(&data_dir, wait, false, false, true).await?,
        Commands::Signout { all } => cmd_signout_all(&daemon_client(&data_dir)?, all).await?,
        Commands::Provider { action } => cmd_provider(&data_dir, action).await?,
        Commands::Agent { action } => match action {
            AgentAction::List {
                offline,
                include_archived,
            } => {
                if offline {
                    cmd_agent_list_offline(&db_path).await?;
                } else {
                    let suffix = if include_archived {
                        "/api/agents?include_archived=true"
                    } else {
                        "/api/agents"
                    };
                    let value = daemon_client(&data_dir)?.get(suffix).await?;
                    print_agents_json(&value);
                }
            }
            AgentAction::Create {
                name,
                role,
                provider,
                model,
                workspace,
            } => {
                cmd_agent_create(&data_dir, name, role, provider, model, workspace).await?;
            }
            AgentAction::Archive { agent_id, force } => {
                let client = daemon_client(&data_dir)?;
                let suffix = if force { "?force=true" } else { "" };
                let value = client
                    .delete(&format!(
                        "/api/agents/{}{}",
                        encode_uri_component(&agent_id),
                        suffix
                    ))
                    .await?;
                println!(
                    "Archived droplet {} ({})",
                    str_field(
                        value.get("agent").unwrap_or(&Value::Null),
                        "name",
                        "unknown"
                    ),
                    str_field(value.get("agent").unwrap_or(&Value::Null), "id", "unknown")
                );
            }
            AgentAction::Restore { agent_id } => {
                let client = daemon_client(&data_dir)?;
                let agent = client
                    .post_empty(&format!(
                        "/api/agents/{}/restore",
                        encode_uri_component(&agent_id)
                    ))
                    .await?;
                println!(
                    "Restored droplet {} ({})",
                    str_field(&agent, "name", "unknown"),
                    str_field(&agent, "id", "unknown")
                );
            }
        },
        Commands::Thread { action } => {
            let client = daemon_client(&data_dir)?;
            match action {
                ThreadAction::List => {
                    let value = client.get("/api/threads").await?;
                    print_threads_json(&value);
                }
                ThreadAction::Create { agent, title, repo } => {
                    let body = json!({
                        "agent_id": agent,
                        "title": title,
                        "repo_path": repo.map(|p| p.to_string_lossy().to_string()),
                    });
                    let thread = client.post("/api/threads", &body).await?;
                    println!(
                        "Created thread {} — {} [{}]",
                        str_field(&thread, "id", "unknown"),
                        str_field(&thread, "title", "untitled"),
                        str_field(&thread, "work_state", "idle")
                    );
                }
            }
        }
        Commands::Chat {
            thread_id,
            message,
            mode,
            fresh,
        } => {
            let client = daemon_client(&data_dir)?;
            let path = format!("/api/threads/{}/messages", encode_uri_component(&thread_id));
            let reply = client
                .post(
                    &path,
                    &json!({
                        "content": message,
                        "mode": mode.as_str(),
                        "fresh_context": fresh || matches!(mode, ChatMode::Restart),
                    }),
                )
                .await?;
            print_chat_reply(&reply);
        }
        Commands::Project { action } => cmd_project(&data_dir, action).await?,
        Commands::Line { action } => cmd_line(&data_dir, action).await?,
        Commands::Mission { action } => cmd_mission(&data_dir, action).await?,
        Commands::Quota { action } => {
            let client = daemon_client(&data_dir)?;
            match action {
                QuotaAction::Status => {
                    let value = client.get("/api/quota/limits").await?;
                    print_quota_status(&value);
                }
                QuotaAction::Probe => {
                    let value = client.post_empty("/api/quota/probe").await?;
                    print_quota_probe(&value);
                }
            }
        }
        Commands::Index { action } => cmd_index(&data_dir, action).await?,
        Commands::Wiki { action } => cmd_wiki(&data_dir, action).await?,
        Commands::Pr { action } => cmd_pr(&data_dir, action).await?,
        Commands::Pair { action } => match action {
            PairAction::Start {
                device_name,
                relay_url,
            } => {
                let client = daemon_client(&data_dir)?;
                let pair = client
                    .post(
                        "/api/connect/pair",
                        &json!({
                            "device_name": device_name,
                            "relay_url": relay_url,
                        }),
                    )
                    .await?;
                println!("{}", render_pairing_offer(&pair));
            }
        },
        Commands::Connect { action } => cmd_connect(&data_dir, action).await?,
        Commands::Relay { bind } => {
            println!("Starting zero-knowledge OpenSUI relay on {bind}");
            run_relay_server(RelayServerConfig {
                listen_addr: bind,
                ..RelayServerConfig::default()
            })
            .await?;
        }
        Commands::McpBridge { url, token } => {
            let client = reqwest::Client::new();
            let stdin = BufReader::new(tokio::io::stdin());
            let mut stdout = tokio::io::stdout();
            let mut lines = stdin.lines();
            while let Some(line) = lines.next_line().await? {
                if line.trim().is_empty() {
                    continue;
                }
                let body: Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(err) => {
                        let err_body = json!({
                            "jsonrpc":"2.0",
                            "id":null,
                            "error":{"code":-32700,"message":format!("parse error: {err}")}
                        });
                        stdout.write_all(err_body.to_string().as_bytes()).await?;
                        stdout.write_all(b"\n").await?;
                        stdout.flush().await?;
                        continue;
                    }
                };
                let resp = client
                    .post(&url)
                    .bearer_auth(&token)
                    .json(&body)
                    .send()
                    .await?
                    .text()
                    .await?;
                let safe = redact_secret_text(&resp, &[token.as_str()]);
                stdout.write_all(safe.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
        }
    }

    Ok(())
}

fn daemon_client(data_dir: &Path) -> Result<DaemonClient> {
    Ok(DaemonClient::from_env(data_dir)?)
}

fn environment_report_for_profile(profile: InstallProfile) -> EnvironmentReport {
    let mut probe = EnvironmentProbe::capture();
    if let Some(value) = profile.override_value() {
        probe
            .env
            .insert("OPENSUI_INSTALL_PROFILE".to_string(), value.to_string());
    }
    detect_environment_from(probe)
}

enum WebUiMode {
    Disk(PathBuf),
    Embedded,
    NotBuilt,
}

impl WebUiMode {
    fn label(&self) -> &'static str {
        match self {
            Self::Disk(_) => "READY (disk)",
            Self::Embedded => "READY (embedded)",
            Self::NotBuilt => "NOT BUILT",
        }
    }

    fn detail(&self) -> String {
        match self {
            Self::Disk(path) => path.display().to_string(),
            Self::Embedded => "embedded in this opensui binary".to_string(),
            Self::NotBuilt => "no disk dist or embedded assets found".to_string(),
        }
    }
}

fn detect_web_ui_mode(data_dir: &Path) -> WebUiMode {
    if let Some(dist) = opensui_server::embedded_ui::resolve_web_dist_dir(Some(data_dir)) {
        WebUiMode::Disk(dist)
    } else if opensui_server::embedded_ui::embedded_web_ui_available() {
        WebUiMode::Embedded
    } else {
        WebUiMode::NotBuilt
    }
}

fn print_environment_profile(report: &EnvironmentReport) {
    println!(
        "  Environment profile:  {} ({} {}; recommended {} install)",
        report.profile.as_str(),
        report.os,
        report.arch,
        report.recommended_install_mode
    );
}

fn print_profile_next_steps(report: &EnvironmentReport) {
    println!("Next steps — copy and paste:");
    if report.profile == EnvironmentProfile::Desktop {
        println!("  opensui serve");
    } else {
        println!("  opensui service install --start");
    }
    println!("  opensui link");
}

async fn cmd_init(
    data_dir: &Path,
    build_ui: bool,
    profile: InstallProfile,
    no_next_steps: bool,
) -> Result<()> {
    if build_ui {
        println!("Building OpenSUI web UI with pnpm...");
    }
    let report = initialize_data_dir(data_dir, build_ui).await?;
    let environment = environment_report_for_profile(profile);
    let web_ui = detect_web_ui_mode(data_dir);
    println!("OpenSUI (水) init complete");
    println!("  Data Dir:            {}", report.data_dir.display());
    println!(
        "  SQLite WAL:          [READY] {} ({} migrations)",
        report.db_path.display(),
        report.migration_count
    );
    println!(
        "  Daemon token file:   [READY] {}{}",
        report.token_path.display(),
        if report.token_repaired {
            " (created/repaired)"
        } else {
            ""
        }
    );
    print_environment_profile(&environment);
    println!(
        "  Web UI PWA:          [{}] {}",
        web_ui.label(),
        web_ui.detail()
    );
    if matches!(web_ui, WebUiMode::NotBuilt) {
        println!(
            "  Build web UI:        pnpm --dir apps/web-ui install && pnpm --dir apps/web-ui build"
        );
    }
    print_environment_readiness().await;
    if !no_next_steps {
        println!();
        print_profile_next_steps(&environment);
    }
    Ok(())
}

async fn print_environment_readiness() {
    println!(
        "  Git CLI:             [{}]",
        if git_available() { "READY" } else { "MISSING" }
    );
    let probes = opensui_sandbox::probe_host_capabilities().await;
    println!("  Sandbox Tier 0:      [READY] trusted local process");
    println!(
        "  Sandbox Tier 1:      [{}] Linux bubblewrap",
        if probes.bwrap.available {
            "READY"
        } else {
            "MISSING"
        }
    );
    let runtime = if probes.podman.available {
        Some("podman")
    } else if probes.docker.available {
        Some("docker")
    } else {
        None
    };
    println!(
        "  Sandbox Tier 2:      [{}]{}",
        if runtime.is_some() {
            "READY"
        } else {
            "MISSING"
        },
        runtime.map(|r| format!(" ({r})")).unwrap_or_default()
    );
    for (name, available) in ai_cli_probes() {
        println!(
            "  AI CLI {:<11}: [{}]",
            name,
            if available { "READY" } else { "MISSING" }
        );
    }
}

async fn cmd_acp(data_dir: &Path, action: AcpAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        AcpAction::List { installed, json } => {
            let catalog = client.get("/api/acp/registry").await?;
            let mut agents = catalog
                .get("agents")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if installed {
                agents.retain(|agent| bool_field(agent, "installed").unwrap_or(false));
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&agents)?);
            } else if agents.is_empty() {
                println!("No ACP registry agents found. Run `opensui acp sync` first.");
            } else {
                for agent in agents {
                    println!(
                        "{:<24} {:<10} {:<11} {:<9} {}",
                        str_field(&agent, "id", "unknown"),
                        str_field(&agent, "version", "unknown"),
                        if bool_field(&agent, "installed").unwrap_or(false) {
                            "installed"
                        } else {
                            "available"
                        },
                        str_field(&agent, "distribution_kind", "unknown"),
                        inline_text(str_field(&agent, "name", "unnamed"), 48)
                    );
                }
            }
        }
        AcpAction::Sync => {
            let value = client.post_empty("/api/acp/registry/sync").await?;
            println!(
                "ACP registry synced: {} agents ({})",
                u64_field(&value, "agent_count").unwrap_or(0),
                if bool_field(&value, "not_modified").unwrap_or(false) {
                    "not modified"
                } else {
                    "updated"
                }
            );
        }
        AcpAction::Install {
            agent_id,
            allow_unverified_hashless,
        } => {
            let path = format!(
                "/api/acp/registry/{}/install",
                encode_uri_component(&agent_id)
            );
            let value = client
                .post(
                    &path,
                    &json!({"allow_unverified_hashless": allow_unverified_hashless}),
                )
                .await?;
            println!(
                "Installed acp:{} version {}",
                agent_id,
                str_field(&value, "version", "unknown")
            );
        }
        AcpAction::Update { agent_id } => {
            if let Some(agent_id) = agent_id {
                let path = format!(
                    "/api/acp/registry/{}/install",
                    encode_uri_component(&agent_id)
                );
                let value = client.post(&path, &json!({})).await?;
                println!(
                    "Updated acp:{} to version {}",
                    agent_id,
                    str_field(&value, "version", "unknown")
                );
            } else {
                let value = client.post_empty("/api/acp/registry/auto-update").await?;
                println!(
                    "ACP auto-update sweep: checked {} · updated {} · skipped {} · failed {}",
                    u64_field(&value, "checked").unwrap_or(0),
                    u64_field(&value, "updated").unwrap_or(0),
                    u64_field(&value, "skipped").unwrap_or(0),
                    u64_field(&value, "failed").unwrap_or(0)
                );
            }
        }
        AcpAction::Rollback { agent_id } => {
            let path = format!(
                "/api/acp/registry/{}/rollback",
                encode_uri_component(&agent_id)
            );
            let value = client.post_empty(&path).await?;
            println!(
                "Rolled back acp:{} to version {}",
                agent_id,
                str_field(&value, "active_version", "unknown")
            );
        }
    }
    Ok(())
}

fn print_service_lines(lines: Vec<String>) {
    for line in lines {
        println!("{line}");
    }
}

async fn cmd_service(
    data_dir: &Path,
    data_dir_explicit: bool,
    action: ServiceAction,
) -> Result<()> {
    match action {
        ServiceAction::Install {
            bind,
            allow_remote,
            relay_url,
            allowed_hosts,
            service_user,
            service_group,
            system,
            start,
            print_unit,
            tailscale,
        } => {
            let options = service::ServiceInstallExtraOptions {
                allowed_hosts,
                service_user,
                service_group,
                use_system_data_dir_default: system && !data_dir_explicit,
                tailscale_off: tailscale == TailscaleCliMode::Off,
            };
            let config = service::install_config_from_host_with_options(
                data_dir,
                bind,
                allow_remote,
                relay_url,
                system,
                options,
            )?;
            print_service_lines(install_service(&config, start, print_unit).await?);
        }
        ServiceAction::Start { system } => {
            print_service_lines(service::start_service(system).await?)
        }
        ServiceAction::Stop { system } => print_service_lines(service::stop_service(system).await?),
        ServiceAction::Restart { system } => {
            print_service_lines(service::restart_service(system).await?)
        }
        ServiceAction::Status { system } => {
            println!("{}", service::service_status(system).await?);
        }
        ServiceAction::Logs { lines, system } => {
            println!("{}", service::service_logs(system, lines).await?);
        }
        ServiceAction::Uninstall { system } => {
            print_service_lines(service::uninstall_service(system).await?)
        }
    }
    Ok(())
}

async fn cmd_update(
    data_dir: &Path,
    check: bool,
    version: Option<String>,
    repo: String,
    no_restart: bool,
) -> Result<()> {
    let options = SelfUpdateOptions::for_current_executable(version, repo, check)?;
    let outcome = perform_self_update(&options).await?;
    let latest = &outcome.check.target_version;
    if outcome.checked_only {
        if outcome.check.update_available {
            println!(
                "OpenSUI update available: {} → {} ({})",
                outcome.check.current_version, latest, outcome.check.target_triple
            );
            println!("Run `opensui update` to verify and install {latest}.");
        } else {
            println!(
                "OpenSUI {} is up to date ({latest}).",
                outcome.check.current_version
            );
        }
        return Ok(());
    }
    if outcome.updated {
        println!(
            "OpenSUI updated: {} → {} ({} verified bytes)",
            outcome.check.current_version, latest, outcome.installed_bytes
        );
    } else {
        println!(
            "OpenSUI {} is already at {}; no replacement was needed.",
            outcome.check.current_version, latest
        );
    }

    #[cfg(not(windows))]
    let (user_installed, user_active, system_active) = {
        let installed = service::user_service_installed();
        (
            installed,
            installed && systemd_service_active(false).await,
            systemd_service_active(true).await,
        )
    };
    #[cfg(windows)]
    let (user_installed, user_active, system_active) = if outcome.updated && !no_restart {
        let (installed, active) = service::windows_user_service_state()
            .await
            .context("update installed but the Windows logon task could not be verified")?;
        (installed, active, false)
    } else {
        (false, false, false)
    };
    match update_restart_decision(
        outcome.updated,
        no_restart,
        user_installed,
        user_active,
        system_active,
    ) {
        UpdateRestartDecision::RestartUserService => {
            print_service_lines(service::restart_service(false).await?);
            if wait_for_daemon_health(30).await && stdout_is_terminal() {
                if let Ok(links) = fetch_sign_in_links(data_dir, 0).await {
                    print!(
                        "{}",
                        render_sign_in_block(&links, &SignInEnvironment::from_env())
                    );
                }
            }
        }
        UpdateRestartDecision::PrintSystemRestartHint => {
            println!("Run: sudo opensui service restart --system");
        }
        UpdateRestartDecision::KeepGenericRestartHint => {
            println!("Restart any running OpenSUI service to use the new binary.");
        }
    }
    Ok(())
}

#[cfg(not(windows))]
async fn systemd_service_active(system: bool) -> bool {
    if !cfg!(target_os = "linux") {
        return !system && service::nonlinux_user_service_active();
    }
    let mut command = tokio::process::Command::new("systemctl");
    if !system {
        command.arg("--user");
    }
    command
        .args(["is-active", "--quiet", service::SYSTEMD_UNIT_FILE])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false)
}

fn daemon_url_from_env() -> String {
    std::env::var("OPENSUI_DAEMON_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_DAEMON_URL.to_string())
}

async fn wait_for_daemon_health(seconds: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        if probe_health(&daemon_url_from_env())
            .await
            .map(|health| str_field(&health, "status", "") == "ok")
            .unwrap_or(false)
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

fn stdout_is_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdout().is_terminal()
}

async fn cmd_uninstall(
    data_dir: &Path,
    yes: bool,
    purge_data: bool,
    system: bool,
    force: bool,
) -> Result<()> {
    if !yes {
        println!("OpenSUI uninstall will stop the service and remove the current binary.");
        println!(
            "Data directory preserved by default: {}",
            data_dir.display()
        );
        if purge_data {
            println!("WARNING: --purge-data will permanently delete that data directory.");
        }
        print!("Type 'uninstall' to continue: ");
        use std::io::Write;
        std::io::stdout().flush()?;
        let mut confirmation = String::new();
        std::io::stdin().read_line(&mut confirmation)?;
        if confirmation.trim() != "uninstall" {
            anyhow::bail!("uninstall aborted; no files were removed");
        }
    }

    let current_exe = std::env::current_exe().context("locate current opensui executable")?;
    let remove_binary = prepare_binary_removal(&current_exe, force)?;
    if purge_data {
        validate_data_purge(data_dir)?;
    }
    match service::uninstall_service(system).await {
        Ok(lines) => print_service_lines(lines),
        #[cfg(windows)]
        Err(err) => {
            return Err(err).context("Windows task cleanup failed. Binary and data retained")
        }
        #[cfg(not(windows))]
        Err(err) => eprintln!("Warning: service cleanup incomplete: {err}"),
    }

    if remove_binary()? {
        println!("Removed opensui binary: {}", current_exe.display());
    } else {
        println!(
            "opensui binary was already absent: {}",
            current_exe.display()
        );
    }

    if purge_data {
        if purge_data_dir(data_dir)? {
            println!("Purged OpenSUI data directory: {}", data_dir.display());
        } else {
            println!(
                "OpenSUI data directory was already absent: {}",
                data_dir.display()
            );
        }
    } else {
        println!(
            "Preserved OpenSUI data, vault, and SQLite state: {}",
            data_dir.display()
        );
    }
    Ok(())
}

async fn cmd_doctor(data_dir: &Path) -> Result<()> {
    println!("OpenSUI (水) Doctor — Environment Readiness");
    println!("───────────────────────────────────────────");
    println!("  Version:              {}", env!("CARGO_PKG_VERSION"));
    match std::env::current_exe() {
        Ok(binary) => println!("  Binary:               {}", binary.display()),
        Err(_) => println!("  Binary:               [unknown]"),
    }
    let environment = detect_environment();
    print_environment_profile(&environment);
    println!(
        "  Background service:   {}",
        background_service_status().await
    );
    let data_ready = data_dir.is_dir();
    println!(
        "  Data Dir:            [{}] {}",
        if data_ready { "READY" } else { "MISSING" },
        data_dir.display()
    );
    let token_path = data_dir.join("daemon.token");
    println!(
        "  Daemon token file:   [{}] {}",
        if token_path.is_file() {
            "READY"
        } else {
            "MISSING"
        },
        token_path.display()
    );

    let base_url = std::env::var("OPENSUI_DAEMON_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_DAEMON_URL.to_string());
    match probe_health(&base_url).await {
        Ok(health) if str_field(&health, "status", "") == "ok" => {
            println!(
                "  Daemon Reachability: [RUNNING] {} v{}",
                base_url,
                str_field(&health, "version", "unknown")
            );
        }
        Ok(_) => {
            println!("  Daemon Reachability: [STOPPED] unexpected health response at {base_url}")
        }
        Err(err) => println!(
            "  Daemon Reachability: [STOPPED] {}",
            inline_text(&err.to_string(), 120)
        ),
    }

    let db_path = data_dir.join("state.sqlite");
    match inspect_migration_count(&db_path).await {
        Ok(Some(count)) => println!(
            "  SQLite migrations:   [READY] {} applied ({})",
            count,
            db_path.display()
        ),
        Ok(None) => println!("  SQLite migrations:   [NOT INITIALIZED] run `opensui init`"),
        Err(err) => println!(
            "  SQLite migrations:   [ERROR] {}",
            inline_text(&err.to_string(), 120)
        ),
    }

    let acp_manager = AcpRegistryManager::new(data_dir);
    let acp_snapshot = acp_manager.catalog_snapshot();
    let acp_installed = acp_manager
        .installed_agents()
        .map(|items| items.len())
        .unwrap_or(0);
    println!(
        "  ACP Registry:        [{}] {} catalog agents · {} installed · auto-update {}",
        if acp_snapshot.agents.is_empty() {
            "NOT SYNCED"
        } else {
            "READY"
        },
        acp_snapshot.agents.len(),
        acp_installed,
        acp_snapshot.auto_update_mode
    );

    print_environment_readiness().await;
    match opensui_server::remote_access::probe_tailscale_cli().await {
        opensui_server::remote_access::TailscaleProbeResult::Running(node) => println!(
            "  Tailscale:            [READY] {}",
            node.ipv4
                .or(node.ipv6)
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "connected".to_string())
        ),
        opensui_server::remote_access::TailscaleProbeResult::NotInstalled => {
            println!("  Tailscale:            [NOT INSTALLED]")
        }
        opensui_server::remote_access::TailscaleProbeResult::NotConnected { detail } => println!(
            "  Tailscale:            [NOT CONNECTED] {}",
            inline_text(&detail, 100)
        ),
    }
    let web_ui = detect_web_ui_mode(data_dir);
    println!(
        "  Web UI PWA:          [{}] {}",
        web_ui.label(),
        web_ui.detail()
    );
    if matches!(web_ui, WebUiMode::NotBuilt) {
        println!(
            "  Web UI build:        pnpm --dir apps/web-ui install && pnpm --dir apps/web-ui build"
        );
    }
    Ok(())
}

async fn cmd_serve(
    #[cfg(windows)] windows_logon_task: bool,
    data_dir: &Path,
    bind: SocketAddr,
    allow_remote: bool,
    relay_url: Option<String>,
    allowed_hosts: Vec<String>,
    tailscale: TailscaleCliMode,
) -> Result<()> {
    if !bind.ip().is_loopback() && !allow_remote {
        anyhow::bail!(
            "refusing non-loopback bind {bind}; pass --allow-remote only if you understand the exposure risk"
        );
    }
    if !bind.ip().is_loopback() {
        eprintln!(
            "SECURITY WARNING: exposing OpenSUI on {bind}; all API/WS access still requires the daemon bearer token"
        );
    }
    if let Some(relay) = relay_url {
        opensui_cli::service::validate_relay_url(&relay)
            .map_err(|err| anyhow::anyhow!("invalid --relay-url: {err}"))?;
        std::env::set_var("OPENSUI_RELAY_URL", &relay);
        println!("Relay client: OPENSUI_RELAY_URL is configured for this daemon process");
    }
    let allowed_hosts = opensui_server::AllowedHosts::parse(allowed_hosts)
        .map_err(|err| anyhow::anyhow!("invalid --allowed-host: {err}"))?;
    if !allowed_hosts.is_empty() {
        println!(
            "Remote host allowlist: {}",
            allowed_hosts.canonical_entries().join(", ")
        );
    }

    #[cfg(windows)]
    let session = windows_logon_task
        .then(service::LogonSession::begin)
        .transpose()?
        .map(std::sync::Arc::new);
    let environment = detect_environment();
    print_environment_profile(&environment);
    let web_dist = opensui_server::embedded_ui::resolve_web_dist_dir(Some(data_dir));
    if let Some(dist) = &web_dist {
        println!(
            "Web UI PWA: serving disk dist {} at http://{bind}/",
            dist.display()
        );
    } else if opensui_server::embedded_ui::embedded_web_ui_available() {
        println!("Web UI PWA: serving embedded assets at http://{bind}/");
    } else {
        println!("Web UI PWA: dist not found; daemon will serve API/WebSocket only");
        println!("Build it with: pnpm --dir apps/web-ui install && pnpm --dir apps/web-ui build");
    }

    let mcp_url = format!("http://{bind}/mcp");
    let _data_dir_lock = opensui_cli::bootstrap::lock_daemon_data_dir(data_dir)?;
    let engine = build_engine(data_dir, Some(mcp_url)).await?;
    engine.remove_abandoned_provider_dispatch_homes()?;
    engine.start_background_workers();
    println!(
        "Daemon authentication enabled; token file: {}",
        data_dir.join("daemon.token").display()
    );
    let mut options = opensui_server::ServeOptions::new(bind, engine);
    options.web_dist = web_dist;
    options.allowed_hosts = allowed_hosts;
    options.tailscale_mode = tailscale.server_mode();
    #[cfg(windows)]
    let ready_session = {
        options.shutdown_rx = session.as_ref().map(|s| s.shutdown.clone());
        session.clone()
    };
    opensui_server::serve_with_options_ready_callback(options, move |ready| {
        #[cfg(windows)]
        if let Some(session) = ready_session {
            if let Err(err) = session.signal_ready() {
                tracing::error!("failed to signal Windows logon task readiness: {err}");
            }
            return;
        }
        if stdout_is_terminal() {
            let links = serde_json::to_value(ready.mint_sign_in_links()).unwrap_or(Value::Null);
            print!(
                "{}",
                render_sign_in_block(&links, &SignInEnvironment::from_env())
            );
        } else {
            println!("Sign in: run `opensui link`");
        }
    })
    .await?;
    Ok(())
}

fn access_daemon_client(data_dir: &Path) -> Result<DaemonClient> {
    match DaemonClient::from_env(data_dir) {
        Ok(client) => Ok(client),
        Err(err) => {
            let mut message = err.to_string();
            if err.kind() == DaemonErrorKind::MissingToken
                && Path::new("/var/lib/opensui/daemon.token").exists()
            {
                message.push_str(
                    "
Hint: sudo opensui --data-dir /var/lib/opensui link",
                );
            }
            Err(anyhow::anyhow!(message))
        }
    }
}

async fn fetch_sign_in_links(data_dir: &Path, wait_seconds: u64) -> Result<Value> {
    let client = access_daemon_client(data_dir)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait_seconds);
    loop {
        match client.post_empty("/api/auth/sign-in-links").await {
            Ok(value) => return Ok(value),
            Err(err) => {
                let retry = err.kind() == DaemonErrorKind::Unreachable
                    && std::time::Instant::now() < deadline;
                if retry {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    continue;
                }
                if err.kind() == DaemonErrorKind::Unreachable {
                    anyhow::bail!(
                        "OpenSUI isn't running here. Start it with `opensui service start` (or `opensui serve`), then run `opensui link` again."
                    );
                }
                return Err(err.into());
            }
        }
    }
}

async fn cmd_link(
    data_dir: &Path,
    wait_seconds: u64,
    json_output: bool,
    qr: bool,
    open_browser: bool,
) -> Result<()> {
    let response = fetch_sign_in_links(data_dir, wait_seconds).await?;
    if json_output {
        println!("{}", serde_json::to_string(&response)?);
        return Ok(());
    }
    print!(
        "{}",
        render_sign_in_block(&response, &SignInEnvironment::from_env())
    );
    let preferred = response
        .get("links")
        .and_then(Value::as_array)
        .and_then(|links| {
            links
                .iter()
                .find(|link| str_field(link, "kind", "") == "tailscale")
                .or_else(|| {
                    links
                        .iter()
                        .find(|link| str_field(link, "kind", "") == "local")
                })
        })
        .and_then(|link| link.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if qr {
        if let Some(url) = &preferred {
            println!();
            use std::io::IsTerminal;
            print!(
                "{}",
                render_qr_half_blocks(url, std::io::stdout().is_terminal())?
            );
        }
    }
    if open_browser && desktop_browser_session() {
        if let Some(local) = response
            .get("links")
            .and_then(Value::as_array)
            .and_then(|links| {
                links
                    .iter()
                    .find(|link| str_field(link, "kind", "") == "local")
            })
            .and_then(|link| link.get("url"))
            .and_then(Value::as_str)
        {
            open_in_browser(local);
        }
    }
    Ok(())
}

fn open_in_browser(url: &str) {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(windows) {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if let Err(err) = result {
        eprintln!("Could not open the browser automatically: {err}");
    }
}

async fn cmd_signout_all(client: &DaemonClient, all: bool) -> Result<()> {
    if !all {
        anyhow::bail!("pass --all to revoke every browser session");
    }
    let response = client.post_empty("/api/auth/sessions/revoke-all").await?;
    println!(
        "Signed out {} browser session(s).",
        response.get("revoked").and_then(Value::as_u64).unwrap_or(0)
    );
    Ok(())
}

async fn cmd_status(client: &DaemonClient) -> Result<()> {
    let (health, agents, missions, attention, sandbox, quota) = tokio::try_join!(
        client.get("/health"),
        client.get("/api/agents"),
        client.get("/api/missions"),
        client.get("/api/attention"),
        client.get("/api/sandbox/capabilities"),
        client.get("/api/quota/limits"),
    )?;
    // Older daemons do not expose /api/remote-access. Status must remain useful
    // against them; new daemons replace this fallback with the real state.
    let remote = client
        .get("/api/remote-access")
        .await
        .unwrap_or_else(|_| serde_json::json!({"tailscale":{"state":"unavailable","url":null}}));

    let agent_items = agents.as_array().cloned().unwrap_or_default();
    let active_agents = agent_items
        .iter()
        .filter(|agent| {
            !matches!(
                str_field(agent, "status", "IDLE"),
                "IDLE" | "PAUSED" | "idle" | "paused"
            )
        })
        .count();
    let mission_items = missions.as_array().cloned().unwrap_or_default();
    let active_missions = mission_items
        .iter()
        .filter(|mission| str_field(mission, "status", "").eq_ignore_ascii_case("active"))
        .count();
    let attention_count = attention.as_array().map(|items| items.len()).unwrap_or(0);

    println!("OpenSUI (水) — Live Daemon Dashboard");
    println!("────────────────────────────────────");
    println!(
        "  Daemon      RUNNING  v{}  {}",
        str_field(&health, "version", "unknown"),
        client.base_url()
    );
    let tailscale = remote.get("tailscale").cloned().unwrap_or(Value::Null);
    let remote_text = match str_field(&tailscale, "state", "unknown") {
        "ready" => format!("Tailscale {}", str_field(&tailscale, "url", "ready")),
        "not_installed" => "Tailscale not installed".to_string(),
        "not_connected" => "Tailscale not connected".to_string(),
        "off" => "Tailscale off".to_string(),
        "error" => "Tailscale error".to_string(),
        other => format!("Tailscale {other}"),
    };
    println!("  Remote      {remote_text}");
    println!(
        "  Agents      {} total · {} active",
        agent_items.len(),
        active_agents
    );
    println!(
        "  Missions    {} total · {} active",
        mission_items.len(),
        active_missions
    );
    println!(
        "  Needs You   {} open attention item{}",
        attention_count,
        if attention_count == 1 { "" } else { "s" }
    );
    println!(
        "  Sandbox     active={} · tier1={} · tier2={}",
        str_field(&sandbox, "active_tier", "unknown"),
        if bool_field(&sandbox, "bwrap_available").unwrap_or(false) {
            "ready"
        } else {
            "missing"
        },
        sandbox
            .get("container_runtime")
            .and_then(Value::as_str)
            .unwrap_or("missing")
    );
    println!(
        "  Quota       {:.0}% interactive human reserve",
        f64_field(&quota, "global_human_reserve_pct").unwrap_or(20.0)
    );
    let providers = array_field(&quota, "providers");
    if providers.is_empty() {
        println!("  Providers   no quota telemetry yet — run `opensui quota probe`");
    } else {
        println!("  Providers");
        for provider in providers {
            println!(
                "    {:<13} {:<10} used {:>5.1}% · left {:>5.1}% · reset {}",
                str_field(provider, "provider_id", "unknown"),
                str_field(provider, "status", "unknown"),
                f64_field(provider, "used_pct").unwrap_or(0.0),
                f64_field(provider, "remaining_pct").unwrap_or(0.0),
                str_field(provider, "reset_at", "unknown")
            );
        }
    }
    Ok(())
}

async fn cmd_agent_list_offline(db_path: &Path) -> Result<()> {
    if !db_path.exists() {
        println!("No local SQLite database yet. Run `opensui init`, or omit --offline to query the live daemon.");
        return Ok(());
    }
    let db = Database::connect_file(db_path).await?;
    let agents = db.list_agents().await?;
    if agents.is_empty() {
        println!("No droplets yet. Create one with `opensui agent create --name Mizu`.");
    } else {
        println!("Offline SQLite inspection (daemon not queried):");
        for agent in agents {
            println!(
                "{}  {:<18} [{:<20}]  {}/{}",
                agent.id,
                inline_text(&agent.name, 18),
                agent.status.as_str(),
                agent.primary_provider,
                agent.primary_model
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_stdin_line_without_echo() -> Result<String> {
    use std::io::Read;

    let fd = 0;
    let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
    let echo_disabled = unsafe {
        if libc::tcgetattr(fd, original.as_mut_ptr()) == 0 {
            let original = original.assume_init();
            let mut no_echo = original;
            no_echo.c_lflag &= !libc::ECHO;
            if libc::tcsetattr(fd, libc::TCSANOW, &no_echo) == 0 {
                Some(original)
            } else {
                None
            }
        } else {
            None
        }
    };
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    let mut stdin = std::io::stdin().lock();
    loop {
        match stdin.read(&mut byte) {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => bytes.push(byte[0]),
            Err(err) => {
                if let Some(termios) = echo_disabled {
                    unsafe {
                        libc::tcsetattr(fd, libc::TCSANOW, &termios);
                    }
                }
                return Err(err.into());
            }
        }
    }
    if let Some(termios) = echo_disabled {
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &termios);
        }
        eprintln!();
    }
    Ok(String::from_utf8(bytes)?)
}

#[cfg(not(unix))]
fn read_stdin_line_without_echo() -> Result<String> {
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    Ok(input)
}

fn read_provider_api_key(api_key_env: Option<&str>) -> Result<Option<String>> {
    if let Some(name) = api_key_env {
        let value = std::env::var(name).with_context(|| {
            format!("environment variable '{name}' selected by --api-key-env is not set")
        })?;
        if value.trim().is_empty() {
            anyhow::bail!("environment variable '{name}' is empty");
        }
        return Ok(Some(value));
    }
    eprint!("Paste provider API key (leave empty for none; it will not be printed back): ");
    let mut input = read_stdin_line_without_echo()?;
    let trimmed = input.trim().to_string();
    input.zeroize();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed))
    }
}

async fn cmd_provider(data_dir: &Path, action: ProviderAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        ProviderAction::List => {
            let value = client.get("/api/provider-instances").await?;
            print_provider_instances(&value);
        }
        ProviderAction::Add {
            provider_id,
            display_name,
            auth_method,
            base_url,
            default_model,
            default_reasoning_effort,
            api_key_env_var,
            api_key_env,
            set_default,
            disabled,
        } => {
            // Consult the daemon catalog before deciding whether a key prompt is relevant.
            // Hosted/browser/device defaults must not ask for a key that would be unused;
            // supplying --api-key-env remains explicit intent and lets the daemon infer api_key.
            let catalog_value = client.get("/api/provider-instances").await?;
            let catalog_default = array_field(&catalog_value, "catalog")
                .iter()
                .find(|entry| {
                    entry.get("provider_id").and_then(Value::as_str) == Some(provider_id.as_str())
                })
                .and_then(|entry| entry.get("default_auth_method"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let effective_method = auth_method.as_deref().or(catalog_default.as_deref());
            let key_is_relevant = api_key_env.is_some()
                || matches!(effective_method, Some("api_key" | "local_endpoint"));
            let mut api_key = if key_is_relevant {
                read_provider_api_key(api_key_env.as_deref())?
            } else {
                None
            };
            let mut body = json!({
                "provider_id": provider_id,
                "display_name": display_name,
                "enabled": !disabled,
                "is_default": set_default,
            });
            if let Some(value) = auth_method {
                body["auth_method"] = Value::String(value);
            }
            if let Some(value) = base_url {
                body["base_url"] = Value::String(value);
            }
            if let Some(value) = default_model {
                body["default_model"] = Value::String(value);
            }
            if let Some(value) = default_reasoning_effort {
                body["default_reasoning_effort"] = Value::String(value);
            }
            if let Some(value) = api_key_env_var {
                body["api_key_env_var"] = Value::String(value);
            }
            if let Some(value) = api_key.take() {
                body["api_key"] = Value::String(value);
            }
            let response = client
                .write_private(reqwest::Method::POST, "/api/provider-instances", &body)
                .await;
            if let Some(Value::String(key)) = body.get_mut("api_key") {
                key.zeroize();
            }
            let response = response?;
            let instance = response.get("instance").unwrap_or(&Value::Null);
            println!(
                "Added provider instance {} ({}) for {} — vault key: {}",
                str_field(instance, "display_name", "unknown"),
                str_field(instance, "id", "unknown"),
                str_field(instance, "provider_id", "unknown"),
                if bool_field(instance, "has_api_key").unwrap_or(false) {
                    "stored"
                } else {
                    "none"
                }
            );
        }
        ProviderAction::Probe { instance_id } => {
            let value = client
                .post_empty(&format!(
                    "/api/provider-instances/{}/probe",
                    encode_uri_component(&instance_id)
                ))
                .await?;
            println!(
                "{} — binary: {}, auth: {}, models: {}\n{}",
                str_field(
                    value.get("instance").unwrap_or(&Value::Null),
                    "display_name",
                    "unknown"
                ),
                bool_field(&value, "binary_available").unwrap_or(false),
                str_field(
                    value.get("instance").unwrap_or(&Value::Null),
                    "auth_state",
                    "unknown"
                ),
                array_field(&value, "discovered_models").len(),
                str_field(&value, "summary", "")
            );
        }
        ProviderAction::Login {
            instance_id,
            method,
            callback_url_env,
            manual_callback,
            code_env,
            manual_code,
            cancel,
        } => {
            let path_prefix = format!(
                "/api/provider-instances/{}",
                encode_uri_component(&instance_id)
            );
            let start = client
                .post(
                    &format!("{path_prefix}/login/start"),
                    &json!({ "method": method }),
                )
                .await?;
            let session = start.get("session").unwrap_or(&Value::Null).clone();
            print_login_session(&session);
            let session_id = str_field(&session, "session_id", "");
            if session_id.is_empty() {
                anyhow::bail!("daemon did not return a provider login session id");
            }
            if manual_code && code_env.is_some() {
                anyhow::bail!("use either --manual-code or --code-env, not both");
            }
            if manual_callback && callback_url_env.is_some() {
                anyhow::bail!("use either --manual-callback or --callback-url-env, not both");
            }
            let callback_url = if let Some(name) = callback_url_env.as_deref() {
                let value = std::env::var(name).with_context(|| {
                    format!(
                        "environment variable '{name}' selected by --callback-url-env is not set"
                    )
                })?;
                if value.trim().is_empty() {
                    anyhow::bail!("environment variable '{name}' is empty");
                }
                Some(value)
            } else if manual_callback {
                eprint!("Paste loopback callback URL (it will not be printed back): ");
                let mut input = read_stdin_line_without_echo()?;
                let trimmed = input.trim().to_string();
                input.zeroize();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            } else {
                None
            };
            let code = if let Some(name) = code_env.as_deref() {
                let value = std::env::var(name).with_context(|| {
                    format!("environment variable '{name}' selected by --code-env is not set")
                })?;
                if value.trim().is_empty() {
                    anyhow::bail!("environment variable '{name}' is empty");
                }
                Some(value)
            } else if manual_code {
                eprint!("Paste manual login code/token (it will not be printed back): ");
                let mut input = read_stdin_line_without_echo()?;
                let trimmed = input.trim().to_string();
                input.zeroize();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            } else {
                None
            };
            if cancel || callback_url.is_some() || code.is_some() {
                let mut submit_body = json!({
                    "callback_url": callback_url,
                    "code": code,
                    "cancel": cancel,
                });
                let submit = client
                    .write_private(
                        reqwest::Method::POST,
                        &format!("{path_prefix}/login/{session_id}/submit"),
                        &submit_body,
                    )
                    .await;
                for key in ["callback_url", "code"] {
                    if let Some(Value::String(secret)) = submit_body.get_mut(key) {
                        secret.zeroize();
                    }
                }
                let submit = submit?;
                println!(
                    "login status: {}",
                    str_field(
                        submit.get("session").unwrap_or(&Value::Null),
                        "status",
                        "unknown"
                    )
                );
            }
        }
        ProviderAction::Logout { instance_id } => {
            let value = client
                .post_empty(&format!(
                    "/api/provider-instances/{}/logout",
                    encode_uri_component(&instance_id)
                ))
                .await?;
            let instance = value.get("instance").unwrap_or(&Value::Null);
            println!(
                "Logged out {} — auth {}, vault key cleared",
                str_field(instance, "display_name", "unknown"),
                str_field(instance, "auth_state", "unknown")
            );
        }
        ProviderAction::Remove { instance_id } => {
            let value = client
                .delete(&format!(
                    "/api/provider-instances/{}",
                    encode_uri_component(&instance_id)
                ))
                .await?;
            println!(
                "Removed provider instance {}",
                str_field(&value, "instance_id", &instance_id)
            );
        }
    }
    Ok(())
}

fn print_provider_instances(value: &Value) {
    let instances = array_field(value, "instances");
    if instances.is_empty() {
        println!("No provider instances yet. Add one with `opensui provider add <provider> --display-name <name>`.");
    }
    for instance in instances {
        println!(
            "{}  {:<20} {:<14} auth={:<12} enabled={:<5} default={:<5} key={}",
            str_field(instance, "id", "unknown"),
            inline_text(str_field(instance, "display_name", "unknown"), 20),
            str_field(instance, "provider_id", "unknown"),
            str_field(instance, "auth_state", "unknown"),
            bool_field(instance, "enabled").unwrap_or(false),
            bool_field(instance, "is_default").unwrap_or(false),
            if bool_field(instance, "has_api_key").unwrap_or(false) {
                "vault"
            } else {
                "none"
            }
        );
    }
    let catalog = array_field(value, "catalog");
    if !catalog.is_empty() {
        println!("\nCatalog:");
        for entry in catalog {
            println!(
                "  {:<18} {:<28} binary={} models={}",
                str_field(entry, "provider_id", "unknown"),
                inline_text(str_field(entry, "display_name", "unknown"), 28),
                bool_field(entry, "binary_available").unwrap_or(false),
                array_field(entry, "models").len()
            );
        }
    }
}

fn print_login_session(session: &Value) {
    println!(
        "login session {}",
        str_field(session, "session_id", "unknown")
    );
    if let Some(url) = session.get("authorization_url").and_then(Value::as_str) {
        println!("open: {url}");
    }
    if let Some(code) = session.get("device_code").and_then(Value::as_str) {
        println!("device code: {code}");
    }
    if session
        .get("oauth_tunnel_session_id")
        .and_then(Value::as_str)
        .is_some()
    {
        println!("loopback callback tunnel registered");
    }
}

async fn cmd_agent_create(
    data_dir: &Path,
    name: String,
    role: String,
    provider: String,
    model: String,
    workspace: Option<PathBuf>,
) -> Result<()> {
    let ws = workspace.unwrap_or_else(|| data_dir.join("agents").join(name.to_lowercase()));
    tokio::fs::create_dir_all(&ws).await?;
    let request = CreateAgentRequest {
        name,
        role_title: role,
        execution_role: ExecutionRole::Orchestrator,
        workspace_path: ws.to_string_lossy().to_string(),
        standing_instructions: String::new(),
        droplet_config: SuiDropletConfig::default(),
        primary_provider: provider,
        primary_provider_instance_id: None,
        primary_model: model,
        reasoning_effort: "high".into(),
        backup_models: vec![],
        delegation_policy: DelegationPolicy::default(),
        access_policy: AccessPolicy::AskFirst,
        busy_message_mode: BusyMessageMode::Queue,
        handoff_token_cap: 16_000,
        auto_compact_threshold_pct: 75,
        target_environment_id: None,
    };
    let agent = daemon_client(data_dir)?
        .post("/api/agents", &serde_json::to_value(request)?)
        .await?;
    println!(
        "Summoned droplet {} ({}) using {}/{}",
        str_field(&agent, "name", "unknown"),
        str_field(&agent, "id", "unknown"),
        str_field(&agent, "primary_provider", "unknown"),
        str_field(&agent, "primary_model", "unknown")
    );
    Ok(())
}

fn print_agents_json(value: &Value) {
    let agents = value.as_array().cloned().unwrap_or_default();
    if agents.is_empty() {
        println!("No droplets yet. Create one with `opensui agent create --name Mizu`.");
        return;
    }
    for agent in agents {
        println!(
            "{}  {:<18} [{:<20}]  {}/{}",
            str_field(&agent, "id", "unknown"),
            inline_text(str_field(&agent, "name", "unknown"), 18),
            str_field(&agent, "status", "UNKNOWN"),
            str_field(&agent, "primary_provider", "unknown"),
            str_field(&agent, "primary_model", "unknown")
        );
    }
}

fn print_threads_json(value: &Value) {
    let threads = value.as_array().cloned().unwrap_or_default();
    if threads.is_empty() {
        println!(
            "No threads yet. Create one with `opensui thread create --agent <id> --title <title>`."
        );
        return;
    }
    for thread in threads {
        println!(
            "{}  {:<28} [{:<20}]  agent={}  {}/{}",
            str_field(&thread, "id", "unknown"),
            inline_text(str_field(&thread, "title", "untitled"), 28),
            str_field(&thread, "work_state", "unknown"),
            inline_text(str_field(&thread, "agent_id", "unknown"), 12),
            str_field(&thread, "provider", "unknown"),
            str_field(&thread, "model", "unknown")
        );
    }
}

fn print_chat_reply(reply: &Value) {
    if bool_field(reply, "queued").unwrap_or(false) {
        println!(
            "Queued message (mailbox {}) — the daemon will start it when the thread is ready.",
            str_field(reply, "mailbox_id", "unknown")
        );
        return;
    }
    let content = str_field(reply, "content", "");
    if content.is_empty() {
        println!(
            "{}",
            serde_json::to_string_pretty(reply).unwrap_or_default()
        );
    } else {
        println!("{content}");
    }
}

fn comma_items(items: &[String]) -> Vec<String> {
    items
        .iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

fn envelope_array<'a>(value: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    value.get(key).and_then(Value::as_array)
}

fn project_assignment_wire(agent_id: &str, role_in_project: &str, is_primary: bool) -> Value {
    json!({
        "agent_id": agent_id,
        "role_in_project": role_in_project,
        "is_primary": is_primary,
    })
}

async fn cmd_project(data_dir: &Path, action: ProjectAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        ProjectAction::List => {
            let value = client.get("/api/projects").await?;
            let Some(items) = envelope_array(&value, "projects") else {
                println!("No projects found.");
                return Ok(());
            };
            if items.is_empty() {
                println!("No projects found.");
            }
            for item in items {
                let project = item.get("project").unwrap_or(item);
                let agents = item
                    .get("agents")
                    .and_then(Value::as_array)
                    .map(|agents| {
                        agents
                            .iter()
                            .map(|agent| {
                                let primary = agent
                                    .get("is_primary")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                format!(
                                    "{}{}{}",
                                    str_field(agent, "agent_id", "unknown"),
                                    if primary { " (primary)" } else { "" },
                                    agent
                                        .get("role_in_project")
                                        .or_else(|| agent.get("role"))
                                        .and_then(Value::as_str)
                                        .map(|role| format!(" — {role}"))
                                        .unwrap_or_default()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "no agents".into());
                println!(
                    "{}  {}  repo:{}  agents:{}",
                    str_field(project, "id", "unknown"),
                    str_field(project, "name", "unnamed"),
                    str_field(project, "repo_path", "none"),
                    agents
                );
            }
        }
        ProjectAction::Create {
            name,
            repo,
            slug,
            description,
            aliases,
            tags,
            confirm,
        } => {
            let slug = slug.unwrap_or_else(|| {
                name.chars()
                    .map(|ch| {
                        if ch.is_ascii_alphanumeric() {
                            ch.to_ascii_lowercase()
                        } else {
                            '-'
                        }
                    })
                    .collect::<String>()
                    .split('-')
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("-")
            });
            let body = json!({
                "slug": slug,
                "name": name,
                "description": description,
                "repo_path": repo.to_string_lossy(),
                "aliases": comma_items(&aliases),
                "tags": comma_items(&tags),
                "start_confirmation_mode": confirm.as_protocol(),
            });
            let reply = client.post("/api/projects", &body).await?;
            let project = reply.get("project").unwrap_or(&reply);
            println!(
                "Created project {} — {} ({})",
                str_field(project, "id", "unknown"),
                str_field(project, "name", "unnamed"),
                str_field(project, "slug", "no-slug")
            );
        }
        ProjectAction::Assign {
            project_id,
            agent,
            role,
            primary,
        } => {
            let project_path = format!("/api/projects/{}", encode_uri_component(&project_id));
            let current = client.get(&project_path).await?;
            let mut assignments = current
                .get("agents")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|assignment| {
                    Some(project_assignment_wire(
                        assignment.get("agent_id")?.as_str()?,
                        assignment
                            .get("role_in_project")
                            .or_else(|| assignment.get("role"))
                            .and_then(Value::as_str)
                            .unwrap_or("member"),
                        assignment
                            .get("is_primary")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    ))
                })
                .collect::<Vec<_>>();
            assignments.retain(|assignment| {
                assignment.get("agent_id").and_then(Value::as_str) != Some(agent.as_str())
            });
            let make_primary = primary || assignments.is_empty();
            if make_primary {
                for assignment in &mut assignments {
                    if let Some(object) = assignment.as_object_mut() {
                        object.insert("is_primary".into(), Value::Bool(false));
                    }
                }
            }
            assignments.push(project_assignment_wire(&agent, &role, make_primary));
            let updated = client
                .put(
                    &format!("{project_path}/agents"),
                    &json!({"agents": assignments}),
                )
                .await?;
            let count = envelope_array(&updated, "agents")
                .map(Vec::len)
                .unwrap_or(0);
            println!(
                "Assigned agent to project {} ({} roster assignment{})",
                project_id,
                count,
                if count == 1 { "" } else { "s" }
            );
        }
    }
    Ok(())
}

async fn cmd_line(data_dir: &Path, action: LineAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        LineAction::List => {
            let value = client.get("/api/channels/line").await?;
            let items = envelope_array(&value, "channels")
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                println!("No LINE channels configured.");
            }
            for channel in items {
                println!(
                    "{}  {}  mode:{}  enabled:{}  secret:{}  token:{}",
                    str_field(&channel, "id", "unknown"),
                    str_field(&channel, "name", "unnamed"),
                    str_field(&channel, "routing_mode", "unknown"),
                    bool_field(&channel, "enabled").unwrap_or(false),
                    bool_field(&channel, "has_channel_secret").unwrap_or(false),
                    bool_field(&channel, "has_access_token").unwrap_or(false)
                );
            }
        }
        LineAction::Groups => {
            let value = client.get("/api/channels/groups").await?;
            let items = envelope_array(&value, "groups")
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                println!("No external LINE groups recorded.");
            }
            for group in items {
                println!(
                    "{}  {}  external:{}  default_project:{}  multi:{}",
                    str_field(&group, "id", "unknown"),
                    str_field(&group, "title", "untitled"),
                    str_field(&group, "external_group_id", "unknown"),
                    str_field(&group, "default_project_id", "none"),
                    bool_field(&group, "multi_project").unwrap_or(false)
                );
            }
        }
        LineAction::Pending => {
            let value = client.get("/api/channels/actions/pending").await?;
            let items = envelope_array(&value, "actions")
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                println!("No pending LINE actions.");
            }
            for action in items {
                println!(
                    "{}  {}  agent:{}  status:{}  {}",
                    str_field(&action, "id", "unknown"),
                    str_field(&action, "kind", "unknown"),
                    str_field(&action, "agent_id", "none"),
                    str_field(&action, "status", "unknown"),
                    inline_text(str_field(&action, "task_prompt", ""), 90)
                );
            }
        }
        LineAction::Approve { action_id, project } => {
            let path = format!(
                "/api/channels/actions/{}/resolve",
                encode_uri_component(&action_id)
            );
            let mut body = json!({"decision":"approve"});
            if let Some(project) = project {
                body["selected_project_id"] = json!(project);
            }
            let outcome = client.post(&path, &body).await?;
            let action = outcome.get("action").unwrap_or(&Value::Null);
            println!(
                "Approved action {} ({}){}",
                action_id,
                str_field(action, "status", "unknown"),
                outcome
                    .get("thread_id")
                    .and_then(Value::as_str)
                    .map(|id| format!("; thread {id}"))
                    .unwrap_or_default()
            );
        }
        LineAction::Reject { action_id } => {
            let path = format!(
                "/api/channels/actions/{}/resolve",
                encode_uri_component(&action_id)
            );
            let outcome = client.post(&path, &json!({"decision":"reject"})).await?;
            let action = outcome.get("action").unwrap_or(&Value::Null);
            println!(
                "Rejected action {} ({})",
                action_id,
                str_field(action, "status", "unknown")
            );
        }
    }
    Ok(())
}

async fn cmd_mission(data_dir: &Path, action: MissionAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        MissionAction::List => {
            let missions = client.get("/api/missions").await?;
            print_mission_list(&missions);
        }
        MissionAction::Create {
            title,
            mode,
            repo_path,
            goal,
        } => {
            let mission = client
                .post(
                    "/api/missions",
                    &json!({
                        "title": title,
                        "mode": mode,
                        "repo_path": repo_path.map(|p| p.to_string_lossy().to_string()),
                        "goal": goal,
                    }),
                )
                .await?;
            print_mission_summary(&mission, "Created mission");
        }
        MissionAction::Pause { id } => {
            let path = format!("/api/missions/{}/pause", encode_uri_component(&id));
            print_mission_summary(&client.post_empty(&path).await?, "Paused mission");
        }
        MissionAction::Resume { id } => {
            let path = format!("/api/missions/{}/resume", encode_uri_component(&id));
            print_mission_summary(&client.post_empty(&path).await?, "Resumed mission");
        }
        MissionAction::Dag { id } => {
            let encoded = encode_uri_component(&id);
            let dag_path = format!("/api/missions/{encoded}/dag");
            let value = match client.get(&dag_path).await {
                Ok(value) => value,
                Err(err) if err.is_not_found() => {
                    client.get(&format!("/api/missions/{encoded}")).await?
                }
                Err(err) => return Err(err.into()),
            };
            print_mission_dag(&value);
        }
    }
    Ok(())
}

fn print_mission_list(value: &Value) {
    let missions = value.as_array().cloned().unwrap_or_default();
    if missions.is_empty() {
        println!("No missions yet. Create one with `opensui mission create --title ...`.");
        return;
    }
    for mission in missions {
        println!(
            "{}  {:<28} {:<20} {:<10} {:>3}%  active={} done={} blocked={}",
            str_field(&mission, "id", "unknown"),
            inline_text(str_field(&mission, "title", "untitled"), 28),
            str_field(&mission, "mode", "unknown"),
            str_field(&mission, "status", "unknown"),
            u64_field(&mission, "progress_pct").unwrap_or(0),
            u64_field(&mission, "active_items").unwrap_or(0),
            u64_field(&mission, "completed_items").unwrap_or(0),
            u64_field(&mission, "blocked_items").unwrap_or(0)
        );
    }
}

fn print_mission_summary(mission: &Value, verb: &str) {
    println!(
        "{} {} [{}] progress={}% active={} done={} blocked={}",
        verb,
        str_field(mission, "id", "unknown"),
        str_field(mission, "status", "unknown"),
        u64_field(mission, "progress_pct").unwrap_or(0),
        u64_field(mission, "active_items").unwrap_or(0),
        u64_field(mission, "completed_items").unwrap_or(0),
        u64_field(mission, "blocked_items").unwrap_or(0)
    );
}

fn print_mission_dag(value: &Value) {
    let mission = value.get("mission").unwrap_or(value);
    if mission.get("id").is_some() {
        print_mission_summary(mission, "Mission");
    }
    let items = value
        .get("items")
        .or_else(|| value.get("nodes"))
        .or_else(|| value.get("dag").and_then(|dag| dag.get("nodes")))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        println!("No mission DAG items are exposed by this daemon yet.");
        return;
    }
    println!(
        "Mission DAG ({} item{}):",
        items.len(),
        if items.len() == 1 { "" } else { "s" }
    );
    for item in items {
        let depends = item
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "-".into());
        println!(
            "  {:<18} [{:<18}] layer={:<2} deps={}  {}",
            inline_text(
                str_field(&item, "item_key", str_field(&item, "id", "item")),
                18
            ),
            str_field(&item, "status", "unknown"),
            u64_field(&item, "layer_rank").unwrap_or(0),
            depends,
            inline_text(str_field(&item, "title", "untitled"), 64)
        );
    }
}

fn print_quota_status(value: &Value) {
    println!(
        "OpenSUI Quota — global interactive human reserve {:.0}%",
        f64_field(value, "global_human_reserve_pct").unwrap_or(20.0)
    );
    let providers = array_field(value, "providers");
    if providers.is_empty() {
        println!("  No provider quota telemetry yet. Run `opensui quota probe` after providers are configured.");
        return;
    }
    for provider in providers {
        println!(
            "  {:<14} {:<10} used={:>5.1}% remaining={:>5.1}% reserve={:>4.1}% burn={:>5.2}%/h model={}",
            str_field(provider, "provider_id", "unknown"),
            str_field(provider, "status", "unknown"),
            f64_field(provider, "used_pct").unwrap_or(0.0),
            f64_field(provider, "remaining_pct").unwrap_or(0.0),
            f64_field(provider, "human_reserve_pct").unwrap_or(20.0),
            f64_field(provider, "burn_rate_pct_per_hour").unwrap_or(0.0),
            str_field(provider, "active_model", "unknown")
        );
    }
}

fn print_quota_probe(value: &Value) {
    let outcomes = value
        .get("outcomes")
        .or_else(|| value.get("accounts"))
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| value.as_array().cloned())
        .unwrap_or_default();
    if outcomes.is_empty() {
        println!("Quota probe completed; the daemon did not report per-account outcomes.");
        return;
    }
    let mut ok = 0usize;
    let mut failed = 0usize;
    println!("Quota probe results:");
    for outcome in outcomes {
        let error = outcome.get("error").and_then(Value::as_str).or_else(|| {
            outcome
                .get("output")
                .and_then(|o| o.get("snapshot"))
                .and_then(|s| s.get("unavailable"))
                .and_then(|u| u.get("message"))
                .and_then(Value::as_str)
        });
        if error.is_some() {
            failed += 1;
        } else {
            ok += 1;
        }
        let account = outcome.get("account").unwrap_or(&outcome);
        println!(
            "  {:<14} {:<24} {}",
            str_field(
                account,
                "provider",
                str_field(&outcome, "provider_id", "unknown")
            ),
            inline_text(
                str_field(account, "id", str_field(&outcome, "account_id", "account")),
                24
            ),
            error.unwrap_or("OK")
        );
    }
    println!("  summary: {ok} succeeded · {failed} unavailable/failed");
}

async fn cmd_index(data_dir: &Path, action: IndexAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        IndexAction::Scan { repo_path } => {
            let value = client
                .post(
                    "/api/index/scan",
                    &json!({ "repo_path": repo_path.to_string_lossy().to_string() }),
                )
                .await?;
            print_index_scan(&value);
        }
        IndexAction::Pack {
            repo_path,
            query,
            budget,
        } => {
            let value = client
                .post(
                    "/api/index/context-pack",
                    &json!({
                        "repo_path": repo_path.to_string_lossy().to_string(),
                        "query": query,
                        "token_budget": budget,
                    }),
                )
                .await?;
            print_context_pack(&value);
        }
    }
    Ok(())
}

fn print_index_scan(value: &Value) {
    println!(
        "Repository index {} · files={} symbols={} edges={} chunks={} recipes={} cache_hit={}",
        str_field(value, "repo_index_id", "unknown"),
        u64_field(value, "file_count").unwrap_or(0),
        u64_field(value, "symbol_count").unwrap_or(0),
        u64_field(value, "edge_count").unwrap_or(0),
        u64_field(value, "chunk_count").unwrap_or(0),
        u64_field(value, "recipe_count").unwrap_or(0),
        bool_field(value, "cache_hit").unwrap_or(false)
    );
    println!(
        "  head={} indexing_version={}",
        inline_text(str_field(value, "head_sha", "unknown"), 16),
        u64_field(value, "indexing_version").unwrap_or(0)
    );
    let errors = array_field(value, "errors");
    if !errors.is_empty() {
        println!("  warnings/errors:");
        for error in errors.iter().take(5) {
            println!(
                "    - {}",
                inline_text(error.as_str().unwrap_or("unknown"), 100)
            );
        }
    }
}

fn print_context_pack(value: &Value) {
    println!(
        "Context pack built · {} estimated tokens · {} citations",
        u64_field(value, "total_tokens").unwrap_or(0),
        array_field(value, "citations").len()
    );
    for citation in array_field(value, "citations").into_iter().take(10) {
        println!(
            "  {:<56} {} ({:.2})",
            inline_text(str_field(citation, "path", "unknown"), 56),
            str_field(citation, "symbol", ""),
            f64_field(citation, "score").unwrap_or(0.0)
        );
    }
    let markdown = str_field(value, "summary_markdown", "");
    if !markdown.trim().is_empty() {
        println!();
        println!("{markdown}");
    }
}

async fn cmd_wiki(data_dir: &Path, action: WikiAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        WikiAction::List { repo_path } => {
            let encoded = encode_uri_component(&repo_path.to_string_lossy());
            let primary = format!("/api/index/wiki?repo_path={encoded}");
            let value = match client.get(&primary).await {
                Ok(value) => value,
                Err(err) if err.is_not_found() => {
                    client
                        .get(&format!("/api/wiki?repo_path={encoded}"))
                        .await?
                }
                Err(err) => return Err(err.into()),
            };
            print_wiki_list(&value);
        }
        WikiAction::Refresh { repo_path } => {
            let body = json!({ "repo_path": repo_path.to_string_lossy().to_string() });
            let value = match client.post("/api/index/wiki/refresh", &body).await {
                Ok(value) => value,
                Err(err) if err.is_not_found() => client.post("/api/wiki/refresh", &body).await?,
                Err(err) => return Err(err.into()),
            };
            print_wiki_refresh(&value);
        }
    }
    Ok(())
}

fn wiki_pages_array(value: &Value) -> Vec<Value> {
    value
        .get("pages")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| value.as_array().cloned())
        .unwrap_or_default()
}

fn print_wiki_list(value: &Value) {
    let pages = wiki_pages_array(value);
    if pages.is_empty() {
        println!("No wiki pages yet. Run `opensui wiki refresh <repo_path>` after indexing the repository.");
        return;
    }
    for page in pages {
        println!(
            "{:<32} [{:<6}] {:<44} head={}",
            str_field(&page, "page_key", "unknown"),
            if bool_field(&page, "stale").unwrap_or(false) {
                "stale"
            } else {
                "fresh"
            },
            inline_text(str_field(&page, "title", "untitled"), 44),
            inline_text(str_field(&page, "source_head_sha", "unknown"), 12)
        );
    }
}

fn print_wiki_refresh(value: &Value) {
    println!(
        "Wiki refresh complete · {} page{} generated/refreshed",
        u64_field(value, "page_count").unwrap_or_else(|| wiki_pages_array(value).len() as u64),
        if u64_field(value, "page_count").unwrap_or(1) == 1 {
            ""
        } else {
            "s"
        }
    );
    for page in wiki_pages_array(value).iter().take(12) {
        println!(
            "  {:<32} {} sources",
            str_field(page, "page_key", "unknown"),
            u64_field(page, "source_count").unwrap_or(0)
        );
    }
}

async fn cmd_pr(data_dir: &Path, action: PrAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        PrAction::List => {
            let prs = client.get("/api/forge/prs").await?;
            print_pr_list(&prs);
        }
        PrAction::Guide { id } => {
            let guide = client
                .get(&format!(
                    "/api/forge/prs/{}/guide",
                    encode_uri_component(&id)
                ))
                .await?;
            print_pr_guide(&guide);
        }
        PrAction::Review {
            id,
            decision,
            comment,
        } => {
            let value = client
                .post(
                    &format!("/api/forge/prs/{}/review", encode_uri_component(&id)),
                    &json!({ "decision": decision.as_str(), "comment": comment }),
                )
                .await?;
            println!(
                "Review recorded for {}: {} [{}]",
                str_field(&value, "pr_id", &id),
                str_field(&value, "decision", decision.as_str()),
                str_field(&value, "status", "recorded")
            );
            if let Some(posting) = value.get("posting") {
                let posting_status = str_field(posting, "status", "unknown");
                match posting_status {
                    "posted" | "posted_as_comment" => {
                        let url = posting
                            .get("github_review_html_url")
                            .and_then(Value::as_str)
                            .map(|url| format!(" — {url}"))
                            .unwrap_or_default();
                        println!("GitHub posting: {posting_status}{url}");
                    }
                    "not_posted" | "failed" => {
                        let reason = posting
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        println!("GitHub posting: {posting_status} ({reason})");
                    }
                    "local_only" => println!("GitHub posting: saved in OpenSUI only"),
                    _ => println!("GitHub posting: {posting_status}"),
                }
            }
        }
    }
    Ok(())
}

fn print_pr_list(value: &Value) {
    let prs = value.as_array().cloned().unwrap_or_default();
    if prs.is_empty() {
        println!("No pull requests are tracked by this daemon yet.");
        return;
    }
    for pr in prs {
        println!(
            "{}  #{:<5} {:<24} {:<22} {:<10} checks={:<8} risk={} review~{}s",
            str_field(&pr, "id", "unknown"),
            u64_field(&pr, "number").unwrap_or(0),
            inline_text(str_field(&pr, "repo", "unknown"), 24),
            inline_text(str_field(&pr, "title", "untitled"), 22),
            str_field(&pr, "status", "unknown"),
            str_field(&pr, "checks_state", "unknown"),
            str_field(&pr, "risk_level", "unknown"),
            u64_field(&pr, "estimated_review_seconds").unwrap_or(60)
        );
    }
}

fn print_pr_guide(value: &Value) {
    println!(
        "PR review guide {} · risk={} · about {}s",
        str_field(value, "pr_id", "unknown"),
        str_field(value, "risk_level", "unknown"),
        u64_field(value, "estimated_review_seconds").unwrap_or(60)
    );
    println!(
        "  {}",
        str_field(value, "summary", "Review the pull request carefully.")
    );
    for step in array_field(value, "walkthrough_steps") {
        println!(
            "  {}. {} — {}",
            u64_field(step, "order").unwrap_or(0),
            str_field(step, "title", "Review step"),
            inline_text(str_field(step, "explanation", ""), 96)
        );
        let file = str_field(step, "file_path", "");
        if !file.is_empty() {
            println!("     file: {file}");
        }
        let risk = str_field(step, "risk_note", "");
        if !risk.is_empty() {
            println!("     risk: {risk}");
        }
    }
}

async fn cmd_connect(data_dir: &Path, action: ConnectAction) -> Result<()> {
    let client = daemon_client(data_dir)?;
    match action {
        ConnectAction::Devices => {
            let devices = client.get("/api/connect/devices").await?;
            print_connect_devices(&devices);
        }
        ConnectAction::Revoke { device_id } => {
            let value = client
                .post_empty(&format!(
                    "/api/connect/devices/{}/revoke",
                    encode_uri_component(&device_id)
                ))
                .await?;
            println!(
                "Revoked device {} [{}]",
                str_field(&value, "device_id", &device_id),
                if bool_field(&value, "revoked").unwrap_or(false) {
                    "revoked"
                } else {
                    "updated"
                }
            );
        }
        ConnectAction::Complete {
            session_id,
            code,
            device_name,
            platform,
        } => {
            let value = client
                .post(
                    "/api/connect/pair/complete",
                    &json!({
                        "session_id": session_id,
                        "short_code": code,
                        "device_name": device_name,
                        "platform": platform,
                    }),
                )
                .await?;
            let device = value.get("device").cloned().unwrap_or_else(|| json!({}));
            println!(
                "Paired device {} ({}) · platform={} access={}",
                str_field(&device, "name", "unknown"),
                str_field(&device, "device_id", str_field(&device, "id", "unknown")),
                str_field(&device, "platform", "unknown"),
                str_field(&device, "access_level", "unknown")
            );
            println!(
                "Verified SAS fingerprint: {}",
                str_field(&value, "sas_fingerprint", "unavailable")
            );
        }
    }
    Ok(())
}

fn print_connect_devices(value: &Value) {
    let devices = value.as_array().cloned().unwrap_or_default();
    if devices.is_empty() {
        println!("No paired devices yet. Run `opensui pair start --device-name \"My Phone\"`.");
        return;
    }
    for device in devices {
        println!(
            "{}  {:<20} {:<12} {:<18} {:<8} fingerprint={} last_seen={}",
            str_field(&device, "device_id", "unknown"),
            inline_text(str_field(&device, "name", "unknown"), 20),
            str_field(&device, "platform", "unknown"),
            str_field(&device, "access_level", "unknown"),
            if bool_field(&device, "revoked").unwrap_or(false) {
                "revoked"
            } else {
                "active"
            },
            inline_text(str_field(&device, "fingerprint", "unknown"), 20),
            str_field(&device, "last_seen_at", "never")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_assignment_wire_uses_canonical_role_field() {
        let value = project_assignment_wire("agent_1", "Backend Lead", true);
        assert_eq!(value["agent_id"], "agent_1");
        assert_eq!(value["role_in_project"], "Backend Lead");
        assert_eq!(value["is_primary"], true);
        assert!(value.get("role").is_none());
    }

    #[test]
    fn envelope_array_reads_canonical_wrappers() {
        let value = json!({
            "projects": [{"id":"prj_1"}],
            "channels": [{"id":"lch_1"}],
            "groups": [{"id":"ecg_1"}],
            "actions": [{"id":"pca_1"}],
        });
        assert_eq!(
            envelope_array(&value, "projects").unwrap()[0]["id"],
            "prj_1"
        );
        assert_eq!(
            envelope_array(&value, "channels").unwrap()[0]["id"],
            "lch_1"
        );
        assert_eq!(envelope_array(&value, "groups").unwrap()[0]["id"], "ecg_1");
        assert_eq!(envelope_array(&value, "actions").unwrap()[0]["id"], "pca_1");
    }
}
