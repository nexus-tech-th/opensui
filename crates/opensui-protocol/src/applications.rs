use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApplicationTransport {
    Http,
    Stdio,
}

impl ApplicationTransport {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Stdio => "stdio",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "stdio" => Self::Stdio,
            _ => Self::Http,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApplicationAuthKind {
    None,
    ApiKey,
    OAuthLink,
    Local,
}

impl ApplicationAuthKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ApiKey => "api_key",
            Self::OAuthLink => "oauth_link",
            Self::Local => "local",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "api_key" => Self::ApiKey,
            "oauth_link" => Self::OAuthLink,
            "local" => Self::Local,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApplicationStatus {
    Connected,
    NeedsCredentials,
    Disabled,
    Error,
    NotTested,
}

impl ApplicationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::NeedsCredentials => "needs_credentials",
            Self::Disabled => "disabled",
            Self::Error => "error",
            Self::NotTested => "not_tested",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "connected" => Self::Connected,
            "needs_credentials" => Self::NeedsCredentials,
            "disabled" => Self::Disabled,
            "error" => Self::Error,
            _ => Self::NotTested,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApplicationAgentAccessMode {
    AllAgents,
    SelectedAgents,
}

impl ApplicationAgentAccessMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AllAgents => "all_agents",
            Self::SelectedAgents => "selected_agents",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "all_agents" => Self::AllAgents,
            _ => Self::SelectedAgents,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApplicationCredentialTarget {
    Header,
    Env,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplicationCredentialField {
    pub key: String,
    pub label: String,
    pub target: ApplicationCredentialTarget,
    pub header_prefix: Option<String>,
    pub placeholder: String,
    pub required: bool,
    pub help: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplicationPromptExample {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplicationStdioProvisioning {
    pub npm_package: String,
    pub npm_version: String,
    pub npm_bin_name: String,
    pub npm_bin_path: String,
    pub install_root: String,
    pub install_dir: String,
    pub executable_path: String,
    pub minimum_node_version: String,
    pub provision_command: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApplicationStdioAvailabilityStatus {
    Available,
    MissingProvisioning,
    MissingRuntime,
    UnsupportedPlatform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplicationStdioAvailability {
    pub status: ApplicationStdioAvailabilityStatus,
    pub executable_present: bool,
    pub node_version: Option<String>,
    pub node_meets_minimum: bool,
    pub bubblewrap_available: bool,
    pub prlimit_available: bool,
    pub user_namespaces_available: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplicationCatalogEntry {
    pub slug: String,
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub category: String,
    pub creator_name: String,
    pub icon_emoji: String,
    pub icon_color: String,
    pub transport: ApplicationTransport,
    pub default_url: Option<String>,
    pub default_command: Option<String>,
    pub default_args: Vec<String>,
    pub auth_kind: ApplicationAuthKind,
    pub credential_fields: Vec<ApplicationCredentialField>,
    pub prompts: Vec<ApplicationPromptExample>,
    pub website_url: Option<String>,
    pub docs_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stdio_provisioning: Option<ApplicationStdioProvisioning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stdio_availability: Option<ApplicationStdioAvailability>,
}

pub const MAX_APPLICATION_ERROR_BYTES: usize = 4 * 1024;
pub const MAX_APPLICATION_TOOL_SCHEMA_BYTES: usize = 32 * 1024;
pub const MAX_APPLICATION_TOOL_ANNOTATIONS_BYTES: usize = 8 * 1024;
pub const MAX_APPLICATION_DISCOVERED_TOOLS_JSON_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplicationToolSummary {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: Option<serde_json::Value>,
    /// Untrusted server-supplied descriptive annotations. They are metadata only:
    /// hints such as `readOnlyHint` must never authorize a tool by themselves.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub annotations: Option<serde_json::Value>,
    /// Untrusted server-supplied output schema retained for validation/display.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub output_schema: Option<serde_json::Value>,
}

/// Operator-visible installed application metadata. Credential values are
/// deliberately absent: they remain in opensui-vault and are injected only at
/// the point of use. `credential_keys` and `header_prefixes` are non-secret
/// wiring metadata only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InstalledApplication {
    pub id: String,
    pub slug: Option<String>,
    pub name: String,
    pub tagline: String,
    pub category: String,
    pub transport: ApplicationTransport,
    /// Operator consent for the stdio process to share the daemon host's network.
    #[serde(default)]
    pub allow_stdio_network: bool,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub auth_kind: ApplicationAuthKind,
    pub credential_keys: Vec<String>,
    pub header_prefixes: BTreeMap<String, String>,
    pub has_credentials: bool,
    pub enabled: bool,
    pub status: ApplicationStatus,
    pub agent_access_mode: ApplicationAgentAccessMode,
    pub allowed_agent_ids: Vec<String>,
    pub discovered_tools: Vec<ApplicationToolSummary>,
    pub last_probed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_summary_omits_missing_optional_metadata_and_reads_old_json() {
        let old_json = r#"{"name":"search","description":null,"input_schema":null}"#;
        let decoded: ApplicationToolSummary = serde_json::from_str(old_json).unwrap();
        assert_eq!(decoded.annotations, None);
        assert_eq!(decoded.output_schema, None);
        assert_eq!(serde_json::to_string(&decoded).unwrap(), old_json);

        let with_metadata = ApplicationToolSummary {
            name: "search".into(),
            description: None,
            input_schema: Some(serde_json::json!({"type":"object"})),
            annotations: Some(serde_json::json!({"readOnlyHint":true})),
            output_schema: Some(serde_json::json!({"type":"object"})),
        };
        let encoded = serde_json::to_string(&with_metadata).unwrap();
        assert!(encoded.contains("annotations"));
        assert!(encoded.contains("output_schema"));
        let round_trip: ApplicationToolSummary = serde_json::from_str(&encoded).unwrap();
        assert_eq!(round_trip, with_metadata);
    }

    #[test]
    fn db_spellings_round_trip_through_stable_wire_values() {
        assert_eq!(ApplicationTransport::Http.as_str(), "http");
        assert_eq!(
            ApplicationTransport::from_db("stdio"),
            ApplicationTransport::Stdio
        );
        assert_eq!(ApplicationAuthKind::OAuthLink.as_str(), "oauth_link");
        assert_eq!(
            ApplicationAuthKind::from_db("api_key"),
            ApplicationAuthKind::ApiKey
        );
        assert_eq!(
            ApplicationStatus::NeedsCredentials.as_str(),
            "needs_credentials"
        );
        assert_eq!(
            ApplicationStatus::from_db("error"),
            ApplicationStatus::Error
        );
        assert_eq!(
            ApplicationAgentAccessMode::SelectedAgents.as_str(),
            "selected_agents"
        );
        assert_eq!(
            ApplicationAgentAccessMode::from_db("all_agents"),
            ApplicationAgentAccessMode::AllAgents
        );
        assert_eq!(
            ApplicationAgentAccessMode::from_db("unknown_policy"),
            ApplicationAgentAccessMode::SelectedAgents,
            "only the explicit all_agents spelling may decode to broad access"
        );
    }

    #[test]
    fn installed_application_serializes_without_secret_value_fields() {
        let now = Utc::now();
        let app = InstalledApplication {
            id: "app_1".into(),
            slug: Some("github".into()),
            name: "GitHub".into(),
            tagline: "Repositories and issues".into(),
            category: "coding".into(),
            transport: ApplicationTransport::Http,
            allow_stdio_network: false,
            url: Some("https://api.githubcopilot.com/mcp/".into()),
            command: None,
            args: vec![],
            auth_kind: ApplicationAuthKind::ApiKey,
            credential_keys: vec!["Authorization".into()],
            header_prefixes: BTreeMap::from([("Authorization".into(), "Bearer ".into())]),
            has_credentials: true,
            enabled: true,
            status: ApplicationStatus::Connected,
            agent_access_mode: ApplicationAgentAccessMode::AllAgents,
            allowed_agent_ids: vec![],
            discovered_tools: vec![],
            last_probed_at: Some(now),
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        let value = serde_json::to_value(&app).unwrap();
        let text = value.to_string();
        for forbidden in [
            "api_key_value",
            "secret",
            "token",
            "password",
            "credential_values",
        ] {
            assert!(
                !text.contains(forbidden),
                "secret-shaped field leaked: {forbidden}"
            );
        }
        assert_eq!(value["transport"], "http");
        assert_eq!(value["auth_kind"], "api_key");
        assert_eq!(value["status"], "connected");
        assert_eq!(value["agent_access_mode"], "all_agents");
    }
}
