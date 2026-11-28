use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, DelegationPolicy, ExecutionRole,
    SuiDropletConfig,
};
use opensui_vault::RedactionRegistry;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Parser)]
#[command(name = "opensui", about = "OpenSUI (水) — Autonomous Multi-Agent Coding Control Plane")]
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
    },
    /// Inspect local toolchains, Git, and available AI coding providers
    Doctor,
    /// Manage persistent Sui Droplet agents in local SQLite
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// Stdio-to-HTTP bridge for injecting `opensui-mcp` into CLI harnesses
    McpBridge {
        #[arg(long, env = "OPENSUI_MCP_URL", default_value = "http://127.0.0.1:4310/mcp")]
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
    let worktrees_dir = data_dir.join("worktrees");

    match cli.command {
        Commands::Doctor => {
            println!("OpenSUI (水) Doctor — Environment Readiness");
            println!("  Data Dir: {}", data_dir.display());
            let registry = ProviderRegistry::with_default_local_providers();
            for cap in registry.list_capabilities() {
                let status = if cap.binary_available { "READY" } else { "MISSING" };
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
            println!("  Git CLI              [{}]", if git_ok { "READY" } else { "MISSING" });
        }
        Commands::Serve { bind } => {
            let db = Database::connect_file(&db_path).await?;
            let providers = ProviderRegistry::with_default_local_providers();
            let redaction = RedactionRegistry::new();
            let mcp_url = format!("http://{bind}/mcp");
            let engine =
                OrchestratorEngine::new(db, providers, &worktrees_dir, redaction, Some(mcp_url));
            opensui_server::serve(bind, engine).await?;
        }
        Commands::Agent { action } => {
            let db = Database::connect_file(&db_path).await?;
            match action {
                AgentAction::List => {
                    let agents = db.list_agents().await?;
                    if agents.is_empty() {
                        println!("No droplets yet. Create one with `opensui agent create --name Mizu`.");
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
        Commands::McpBridge { url, token } => {
            let client = reqwest::Client::new();
            let stdin = BufReader::new(tokio::io::stdin());
            let mut stdout = tokio::io::stdout();
            let mut lines = stdin.lines();
            while let Some(line) = lines.next_line().await? {
                if line.trim().is_empty() {
                    continue;
                }
                let body: serde_json::Value = serde_json::from_str(&line)?;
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
