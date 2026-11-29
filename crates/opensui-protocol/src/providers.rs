use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub(crate) mod double_option_string {
    use serde::Serialize as _;

    pub(crate) fn serialize<S>(
        value: &Option<Option<String>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        crate::projects::deserialize_double_option(deserializer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProviderAuthState {
    SignedOut,
    Pending,
    SignedIn,
    Expired,
    Error,
}

impl ProviderAuthState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SignedOut => "signed_out",
            Self::Pending => "pending",
            Self::SignedIn => "signed_in",
            Self::Expired => "expired",
            Self::Error => "error",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "pending" => Self::Pending,
            "signed_in" => Self::SignedIn,
            "expired" => Self::Expired,
            "error" => Self::Error,
            _ => Self::SignedOut,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProviderAuthMethod {
    CliHosted,
    OAuthBrowser,
    DeviceCode,
    ApiKey,
    LocalEndpoint,
}

impl ProviderAuthMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CliHosted => "cli_hosted",
            Self::OAuthBrowser => "oauth_browser",
            Self::DeviceCode => "device_code",
            Self::ApiKey => "api_key",
            Self::LocalEndpoint => "local_endpoint",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "oauth_browser" => Self::OAuthBrowser,
            "device_code" => Self::DeviceCode,
            "api_key" => Self::ApiKey,
            "local_endpoint" => Self::LocalEndpoint,
            _ => Self::CliHosted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProviderAuthSessionStatus {
    Starting,
    AwaitingUser,
    Completed,
    Failed,
    Cancelled,
    Expired,
}

impl ProviderAuthSessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::AwaitingUser => "awaiting_user",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "awaiting_user" => Self::AwaitingUser,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "expired" => Self::Expired,
            _ => Self::Starting,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Expired
        )
    }
}

/// Operator-visible provider instance metadata. This type deliberately contains
/// no secret value fields; API keys and OAuth tokens remain inside opensui-vault
/// or the provider CLI's own credential store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderInstance {
    pub id: String,
    pub provider_id: String,
    pub display_name: String,
    pub auth_method: ProviderAuthMethod,
    pub auth_state: ProviderAuthState,
    pub account_label: Option<String>,
    pub base_url: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub enabled: bool,
    pub is_default: bool,
    pub has_api_key: bool,
    pub api_key_env_var: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderCatalogEntry {
    pub provider_id: String,
    pub display_name: String,
    pub description: String,
    /// `built_in`, `local`, or `acp_registry`.
    pub category: String,
    pub supported_auth_methods: Vec<ProviderAuthMethod>,
    pub default_auth_method: ProviderAuthMethod,
    pub api_key_env_var: Option<String>,
    pub supports_base_url: bool,
    pub default_base_url: Option<String>,
    pub models: Vec<String>,
    pub binary_available: bool,
    pub supports_resume: bool,
    pub supports_mcp: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderAuthSessionPublic {
    pub session_id: String,
    pub instance_id: String,
    pub provider_id: String,
    pub method: ProviderAuthMethod,
    pub status: ProviderAuthSessionStatus,
    pub authorization_url: Option<String>,
    pub device_code: Option<String>,
    pub callback_port: Option<u16>,
    pub oauth_tunnel_session_id: Option<String>,
    pub instructions: String,
    pub output_tail: Vec<String>,
    pub account_label: Option<String>,
    pub expires_at: DateTime<Utc>,
    pub error: Option<String>,
}

/// Execution target patch for a durable thread. `provider_instance_id` uses
/// explicit double-option semantics: absent leaves it unchanged, JSON `null`
/// clears the thread override, and a string pins that instance.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateThreadExecutionRequest {
    pub provider: Option<String>,
    #[serde(default, with = "crate::providers::double_option_string")]
    #[ts(type = "string | null")]
    #[ts(optional)]
    pub provider_instance_id: Option<Option<String>>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub reset_session: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AcpAgentConfigUpdateRequest {
    pub disabled: Option<bool>,
    #[serde(default, with = "crate::providers::double_option_string")]
    #[ts(type = "string | null")]
    #[ts(optional)]
    pub pinned_version: Option<Option<String>>,
    #[serde(default)]
    pub reset_override: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ValidateDirResponse {
    pub valid: bool,
    pub exists: bool,
    pub is_dir: bool,
    pub is_git_repo: bool,
    pub canonical_path: Option<String>,
    pub git_branch: Option<String>,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_option_thread_instance_patch_preserves_three_states() {
        let absent: UpdateThreadExecutionRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.provider_instance_id, None);

        let clear: UpdateThreadExecutionRequest =
            serde_json::from_str(r#"{"provider_instance_id":null}"#).unwrap();
        assert_eq!(clear.provider_instance_id, Some(None));

        let set: UpdateThreadExecutionRequest =
            serde_json::from_str(r#"{"provider_instance_id":"pinst_1"}"#).unwrap();
        assert_eq!(set.provider_instance_id, Some(Some("pinst_1".to_string())));
    }

    #[test]
    fn double_option_acp_pin_patch_preserves_three_states() {
        let absent: AcpAgentConfigUpdateRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.pinned_version, None);

        let clear: AcpAgentConfigUpdateRequest =
            serde_json::from_str(r#"{"pinned_version":null}"#).unwrap();
        assert_eq!(clear.pinned_version, Some(None));

        let set: AcpAgentConfigUpdateRequest =
            serde_json::from_str(r#"{"pinned_version":"1.2.3"}"#).unwrap();
        assert_eq!(set.pinned_version, Some(Some("1.2.3".to_string())));
    }
}
