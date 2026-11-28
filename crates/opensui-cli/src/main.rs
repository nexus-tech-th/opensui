use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Parser, Subcommand};
use opensui_acp::ProviderRegistry;
use opensui_connect::IdentityKeypair;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, DelegationPolicy, ExecutionRole,
    SuiDropletConfig,
};
use opensui_relay::{run_relay_server, RelayServerConfig};
use opensui_vault::RedactionRegistry;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Parser)]
#[command(
    name = "opensui",
    about = "OpenSUI (水) — Autonomous Multi-Agent Coding Control Plane"
)]
struct Cli {
    /// Local data directory (defaults to ~/.opensui)
    #[arg(long, env = "OPENSUI_DATA_DIR")]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the headless OpenSUI Rust daemon (HTTP + WebSocket + Control-Plane MCP)
    Serve {
        #[arg(long, default_value = "127.0.0.1:4310")]
        bind: SocketAddr,
        /// Explicitly opt into exposing the authenticated control plane off-loopback.
        #[arg(long, default_value_t = false)]
        allow_remote: bool,
    },
    /// Inspect local toolchains, Git, and available AI coding providers
    Doctor,
    /// Manage persistent Sui Droplet agents in local SQLite
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// List or create mission control planes
    Mission {
        #[command(subcommand)]
        action: MissionAction,
    },
    /// Inspect exact LLM usage costs, quota windows, and the 20% interactive human reserve
    Quota {
        #[command(subcommand)]
        action: QuotaAction,
    },
    /// Pair a trusted mobile/device surface using accountless Noise E2EE
    Pair {
        #[command(subcommand)]
        action: PairAction,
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

#[derive(Subcommand)]
enum AgentAction {
    List,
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
}

#[derive(Subcommand)]
enum QuotaAction {
    Status,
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

async fn build_engine(
    data_dir: &PathBuf,
    mcp_url: Option<String>,
) -> Result<std::sync::Arc<OrchestratorEngine>> {
    tokio::fs::create_dir_all(data_dir).await?;
    let db = Database::connect_file(data_dir.join("state.sqlite")).await?;
    let identity = load_or_create_connect_identity(data_dir)?;
    let redaction = RedactionRegistry::new();
    let vault = opensui_vault::SecretBroker::new_file_backed(
        data_dir.join("vault.key"),
        data_dir.join("vault-secrets.json"),
        redaction.clone(),
    )?;
    let daemon_token = load_or_create_daemon_token(data_dir)?;
    Ok(OrchestratorEngine::new_with_security(
        db,
        ProviderRegistry::with_default_local_providers(),
        data_dir.join("worktrees"),
        redaction,
        mcp_url,
        Some(identity.0),
        Some(identity.1),
        Some(vault),
        Some(daemon_token),
    ))
}

fn load_or_create_daemon_token(data_dir: &Path) -> Result<String> {
    use rand::RngCore;
    std::fs::create_dir_all(data_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = data_dir.join("daemon.token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(trimmed.to_string());
        }
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    std::fs::write(&path, format!("{token}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(token)
}

fn load_or_create_connect_identity(data_dir: &Path) -> Result<(IdentityKeypair, String)> {
    let identity = IdentityKeypair::load_or_generate(data_dir.join("connect-identity.json"))?;
    let fp = identity.noise_fingerprint(true);
    let body = fp.split(':').nth(1).unwrap_or("local");
    let env = format!("env-{}", &body[..body.len().min(16)]);
    Ok((identity, env))
}

fn resolve_data_dir(override_dir: Option<PathBuf>) -> PathBuf {
    if let Some(d) = override_dir {
        return d;
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".opensui")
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
    let data_dir = resolve_data_dir(cli.data_dir);
    let db_path = data_dir.join("state.sqlite");

    match cli.command {
        Commands::Doctor => {
            println!("OpenSUI (水) Doctor — Environment Readiness");
            println!("  Data Dir: {}", data_dir.display());
            let registry = ProviderRegistry::with_default_local_providers();
            for cap in registry.list_capabilities() {
                let status = if cap.binary_available {
                    "READY"
                } else {
                    "MISSING"
                };
                println!(
                    "  Provider {:<12} [{}]  models={:?}",
                    cap.provider_id, status, cap.models
                );
            }
            let git_ok = std::process::Command::new("git")
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            println!(
                "  Git CLI              [{}]",
                if git_ok { "READY" } else { "MISSING" }
            );
            let probes = opensui_sandbox::probe_host_capabilities().await;
            println!("  Sandbox Tier 0       [READY] trusted local process");
            println!(
                "  Sandbox Tier 1       [{}] Linux bubblewrap",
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
                "  Sandbox Tier 2       [{}]{}",
                if runtime.is_some() {
                    "READY"
                } else {
                    "MISSING"
                },
                runtime.map(|r| format!(" ({r})")).unwrap_or_default()
            );
            let dist = std::env::var("OPENSUI_WEB_DIST")
                .ok()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("./apps/web-ui/dist"));
            println!(
                "  Web UI PWA dist      [{}] {}",
                if dist.join("index.html").is_file() {
                    "READY"
                } else {
                    "NOT BUILT"
                },
                dist.display()
            );
        }
        Commands::Serve { bind, allow_remote } => {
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
            let mcp_url = format!("http://{bind}/mcp");
            let engine = build_engine(&data_dir, Some(mcp_url)).await?;
            engine.start_background_workers();
            println!(
                "Daemon authentication enabled; token file: {}",
                data_dir.join("daemon.token").display()
            );
            opensui_server::serve(bind, engine).await?;
        }
        Commands::Agent { action } => {
            let db = Database::connect_file(&db_path).await?;
            match action {
                AgentAction::List => {
                    let agents = db.list_agents().await?;
                    if agents.is_empty() {
                        println!(
                            "No droplets yet. Create one with `opensui agent create --name Mizu`."
                        );
                    } else {
                        for a in agents {
                            println!(
                                "{}  {:<14} [{:<20}]  {}/{}",
                                a.id,
                                a.name,
                                a.status.as_str(),
                                a.primary_provider,
                                a.primary_model
                            );
                        }
                    }
                }
                AgentAction::Create {
                    name,
                    role,
                    provider,
                    model,
                    workspace,
                } => {
                    let ws = workspace
                        .unwrap_or_else(|| data_dir.join("agents").join(name.to_lowercase()));
                    tokio::fs::create_dir_all(&ws).await?;
                    let agent = db
                        .create_agent(CreateAgentRequest {
                            name,
                            role_title: role,
                            execution_role: ExecutionRole::Orchestrator,
                            workspace_path: ws.to_string_lossy().to_string(),
                            standing_instructions: String::new(),
                            droplet_config: SuiDropletConfig::default(),
                            primary_provider: provider,
                            primary_model: model,
                            reasoning_effort: "high".into(),
                            backup_models: vec![],
                            delegation_policy: DelegationPolicy::default(),
                            access_policy: AccessPolicy::AskFirst,
                            busy_message_mode: BusyMessageMode::Queue,
                            handoff_token_cap: 16_000,
                            auto_compact_threshold_pct: 75,
                        })
                        .await?;
                    println!(
                        "Summoned droplet {} ({}) using {}/{}",
                        agent.name, agent.id, agent.primary_provider, agent.primary_model
                    );
                }
            }
        }
        Commands::Mission { action } => {
            let engine = build_engine(&data_dir, None).await?;
            match action {
                MissionAction::List => {
                    let missions = engine.list_mission_summaries().await?;
                    if missions.is_empty() {
                        println!("No missions yet. Create one with `opensui mission create --title ...`.");
                    } else {
                        for m in missions {
                            println!(
                                "{}  {:<28} {:<22} {:<10} {:>3}%  active={} done={} blocked={}",
                                m.id,
                                m.title,
                                m.mode,
                                m.status,
                                m.progress_pct,
                                m.active_items,
                                m.completed_items,
                                m.blocked_items
                            );
                        }
                    }
                }
                MissionAction::Create {
                    title,
                    mode,
                    repo_path,
                    goal,
                } => {
                    let repo = repo_path.map(|p| p.to_string_lossy().to_string());
                    let mission = engine
                        .create_mission(&title, &mode, repo.as_deref(), goal.as_deref())
                        .await?;
                    println!(
                        "Created mission {} [{}] progress={}%",
                        mission.id, mission.status, mission.progress_pct
                    );
                }
            }
        }
        Commands::Quota { action } => {
            let engine = build_engine(&data_dir, None).await?;
            match action {
                QuotaAction::Status => {
                    let status = engine.quota_limits().await?;
                    let providers = status
                        .get("providers")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    println!(
                        "OpenSUI Quota — global interactive human reserve {}%",
                        status
                            .get("global_human_reserve_pct")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(20.0)
                    );
                    if providers.is_empty() {
                        println!("  No provider quota telemetry yet.");
                    }
                    for p in providers {
                        println!(
                            "  {:<14} {:<10} used={:>5.1}% remaining={:>5.1}% reserve={:>4.1}% burn={:>5.2}%/h model={}",
                            p.get("provider_id").and_then(|v| v.as_str()).unwrap_or("unknown"),
                            p.get("status").and_then(|v| v.as_str()).unwrap_or("unknown"),
                            p.get("used_pct").and_then(|v| v.as_f64()).unwrap_or(0.0),
                            p.get("remaining_pct").and_then(|v| v.as_f64()).unwrap_or(0.0),
                            p.get("human_reserve_pct").and_then(|v| v.as_f64()).unwrap_or(20.0),
                            p.get("burn_rate_pct_per_hour").and_then(|v| v.as_f64()).unwrap_or(0.0),
                            p.get("active_model").and_then(|v| v.as_str()).unwrap_or("unknown"),
                        );
                    }
                }
            }
        }
        Commands::Pair { action } => {
            let engine = build_engine(&data_dir, None).await?;
            match action {
                PairAction::Start {
                    device_name,
                    relay_url,
                } => {
                    let pair = engine
                        .start_connect_pairing(device_name.as_deref(), relay_url.as_deref())
                        .await?;
                    println!("OpenSUI Connect Pairing — scan or transfer this one-time offer immediately");
                    println!("  Session ID:      {}", pair.session_id);
                    println!("  QR URI:          {}", pair.qr_uri);
                    println!("  Pairing code:    {}", pair.short_code);
                    println!("  SAS fingerprint: {}", pair.sas_fingerprint);
                    println!("  Expires:         {}", pair.expires_at.to_rfc3339());
                    println!("Security note: the pairing code is a one-time secret. SQLite stores only hashes/metadata, never the raw PSK.");
                }
            }
        }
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
                let body: serde_json::Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(err) => {
                        let err_body = serde_json::json!({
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
                stdout.write_all(resp.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
        }
    }

    Ok(())
}
