use std::io::{self, IsTerminal, Read};

use anyhow::{ensure, Context, Result};
use clap::Subcommand;
use opensui_cli::client::{encode_uri_component, DaemonClient, DaemonErrorKind};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

const API: &str = "/api/applications";

#[derive(Subcommand)]
pub enum ApplicationAction {
    /// Show installed applications and their IDs, status, tools and Droplet access
    List,
    /// Show available applications and their install slugs
    Catalog,
    /// Install a catalog application using its defaults
    Install {
        slug: String,
        /// Reuse the UUID of a previous attempt to install this application
        #[arg(long)]
        request_id: Option<Uuid>,
    },
    /// Install a custom application using a JSON object piped on stdin
    Add {
        /// Reuse the UUID of a previous attempt to install this application
        #[arg(long)]
        request_id: Option<Uuid>,
    },
    /// Update configuration, write-only credentials or Droplet access using JSON on stdin
    Update { application_id: String },
    /// Connect to an installed application and discover its tools
    Probe { application_id: String },
    /// Show or replace the tools assigned Droplets may call
    Permissions {
        application_id: String,
        /// Replace the grant list with these discovered tool names (repeat for each tool)
        #[arg(long, value_name = "TOOL", conflicts_with = "clear")]
        allow: Vec<String>,
        /// Revoke all tool grants for this application
        #[arg(long)]
        clear: bool,
    },
    /// Invoke one of an installed application's tools as the operator
    Call {
        application_id: String,
        tool_name: String,
        /// Read tool arguments as a JSON object from stdin (defaults to {})
        #[arg(long)]
        arguments_stdin: bool,
    },
    /// Uninstall the application and revoke its credentials
    Remove { application_id: String },
}

fn read_object() -> Result<Value> {
    let stdin = io::stdin();
    ensure!(
        !stdin.is_terminal(),
        "Pipe a JSON object to this command on stdin."
    );
    let mut bytes = Zeroizing::new(Vec::new());
    const LIMIT: usize = 512 * 1024;
    stdin
        .lock()
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "Application input exceeds 512 KiB.");
    // The parser's diagnostic may contain input. Never forward it to the terminal.
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Application input must be valid JSON."))?;
    ensure!(body.is_object(), "Application input must be a JSON object.");
    Ok(body)
}

fn application_path(id: &str) -> Result<String> {
    ensure!(!matches!(id, "" | "." | ".."), "Invalid application ID.");
    Ok(format!("{API}/{}", encode_uri_component(id)))
}

fn check_receipt(response: &Value) -> Result<()> {
    ensure!(
        response
            .pointer("/application/id")
            .is_some_and(Value::is_string),
        "The daemon returned an invalid application receipt."
    );
    Ok(())
}

async fn install(
    client: &DaemonClient,
    mut body: Value,
    request_id: Option<Uuid>,
) -> Result<Value> {
    let body_id = body
        .get("client_request_id")
        .filter(|id| !id.is_null())
        .map(|id| {
            id.as_str()
                .and_then(|value| Uuid::parse_str(value).ok())
                .context("client_request_id must be a UUID.")
        })
        .transpose()?;
    ensure!(
        request_id.is_none() || body_id.is_none() || request_id == body_id,
        "--request-id and client_request_id must agree."
    );
    let id = request_id.or(body_id).unwrap_or_else(Uuid::new_v4);
    body["client_request_id"] = json!(id);
    let send = || client.write_private(Method::POST, API, &body);
    let mut reply = send().await;
    if reply.as_ref().is_err_and(|err| {
        matches!(
            err.kind(),
            DaemonErrorKind::Unreachable | DaemonErrorKind::InvalidResponse
        )
    }) {
        reply = send().await;
    }
    let retry = || format!("To retry this installation, reuse --request-id {id}.");
    let response = reply.with_context(retry)?;
    check_receipt(&response).with_context(retry)?;
    Ok(response)
}

pub async fn run(client: &DaemonClient, action: ApplicationAction) -> Result<()> {
    let result = match action {
        ApplicationAction::List | ApplicationAction::Catalog => {
            let field = if matches!(action, ApplicationAction::List) {
                "applications"
            } else {
                "catalog"
            };
            let mut response = client.get(API).await?;
            let entries = response
                .get_mut(field)
                .filter(|v| v.is_array())
                .context("The daemon returned an invalid application directory.")?;
            entries.take()
        }
        ApplicationAction::Install { slug, request_id } => {
            install(client, json!({ "slug": slug }), request_id).await?
        }
        ApplicationAction::Add { request_id } => {
            install(client, read_object()?, request_id).await?;
            println!("Application saved. Run `opensui apps list` to see its ID and status.");
            return Ok(());
        }
        ApplicationAction::Update { application_id } => {
            let path = application_path(&application_id)?;
            let mut patch = read_object()?;
            if patch.get("base_revision").is_none() {
                let current = client.get(&path).await?;
                patch["base_revision"] = json!(current
                    .pointer("/application/updated_at")
                    .and_then(Value::as_str)
                    .context("The daemon did not return the current application revision.")?);
            }
            let response = client.write_private(Method::PATCH, &path, &patch).await?;
            check_receipt(&response)?;
            println!("Application saved. Run `opensui apps list` to see its ID and status.");
            return Ok(());
        }
        ApplicationAction::Probe { application_id } => {
            client
                .post_empty(&format!("{}/probe", application_path(&application_id)?))
                .await?
        }
        ApplicationAction::Permissions {
            application_id,
            allow,
            clear,
        } => {
            let path = format!("{}/agent-tools", application_path(&application_id)?);
            if clear || !allow.is_empty() {
                client.put(&path, &json!({ "tools": allow })).await?
            } else {
                client.get(&path).await?
            }
        }
        ApplicationAction::Call {
            application_id,
            tool_name,
            arguments_stdin,
        } => {
            let arguments = if arguments_stdin {
                read_object()?
            } else {
                json!({})
            };
            client
                .post(
                    &format!("{}/call", application_path(&application_id)?),
                    &json!({ "tool_name": tool_name, "arguments": arguments }),
                )
                .await?
        }
        ApplicationAction::Remove { application_id } => {
            client.delete(&application_path(&application_id)?).await?
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
