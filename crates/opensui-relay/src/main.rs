use clap::Parser;
use opensui_relay::config::RelayCli;
use opensui_relay::run_relay_server;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "opensui_relay=info,tower_http=warn".into()),
        )
        .init();
    let cli = RelayCli::parse();
    if let Err(err) = run_relay_server(cli.into()).await {
        // Do not include connection secrets or frame contents in startup/fatal errors.
        eprintln!("opensui-relay failed: {err}");
        std::process::exit(1);
    }
}
