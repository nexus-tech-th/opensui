use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ts_rs::TS;

use crate::agent::AccessPolicy;

/// How much human confirmation is required before project work starts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProjectStartConfirmationMode {
    #[default]
    AlwaysConfirm,
    ConfirmWhenUnsure,
    AutoStart,
}

impl ProjectStartConfirmationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AlwaysConfirm => "always_confirm",
            Self::ConfirmWhenUnsure => "confirm_when_unsure",
            Self::AutoStart => "auto_start",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "confirm_when_unsure" => Self::ConfirmWhenUnsure,
            "auto_start" => Self::AutoStart,
            _ => Self::AlwaysConfirm,
        }
    }
}

/// Whether one LINE bot serves a single agent or acts as a multi-agent group hub.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LineRoutingMode {
    #[default]
    Dedicated,
    GroupHub,
}

impl LineRoutingMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dedicated => "dedicated",
            Self::GroupHub => "group_hub",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "group_hub" => Self::GroupHub,
            _ => Self::Dedicated,
        }
    }
}

/// Who is allowed to resolve an approval card emitted through an external channel.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ApprovalActorPolicy {
    #[default]
    OwnerAndAllowedOnly,
    RequesterOrAllowed,
}

impl ApprovalActorPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OwnerAndAllowedOnly => "owner_and_allowed_only",
            Self::RequesterOrAllowed => "requester_or_allowed",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "requester_or_allowed" => Self::RequesterOrAllowed,
            _ => Self::OwnerAndAllowedOnly,
        }
    }
}

/// Durable lifecycle for a pending external-channel approval action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[ts(export)]
pub enum PendingChannelActionStatus {
    Pending,
    Approved,
    Rejected,
    Cancelled,
    Expired,
}

impl PendingChannelActionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Approved => "APPROVED",
            Self::Rejected => "REJECTED",
            Self::Cancelled => "CANCELLED",
            Self::Expired => "EXPIRED",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "PENDING" => Self::Pending,
            "APPROVED" => Self::Approved,
            "REJECTED" => Self::Rejected,
            "CANCELLED" => Self::Cancelled,
            "EXPIRED" => Self::Expired,
            // Unknown/corrupt states must fail closed and never look actionable.
            _ => Self::Expired,
        }
    }
}

/// Confidence of deterministic/project-memory routing before an agent starts work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProjectConfidenceLevel {
    High,
    Ambiguous,
    None,
}

/// Secret input whose Debug and serialized forms are redacted. It exists only as a
/// transient handoff to opensui-vault; SQLite repositories never persist it.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct RedactedSecret(String);

impl RedactedSecret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactedSecret([redacted])")
    }
}

impl Serialize for RedactedSecret {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str("[redacted]")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectRecord {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub repo_path: Option<String>,
    pub default_branch: String,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub default_access_policy: AccessPolicy,
    pub start_confirmation_mode: ProjectStartConfirmationMode,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateProjectRequest {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub repo_path: Option<String>,
    #[serde(default = "default_project_branch")]
    pub default_branch: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_project_access_policy")]
    pub default_access_policy: AccessPolicy,
    #[serde(default)]
    pub start_confirmation_mode: ProjectStartConfirmationMode,
}

fn default_project_branch() -> String {
    "main".to_string()
}

fn default_project_access_policy() -> AccessPolicy {
    AccessPolicy::AskFirst
}

/// Serde helper for nullable PATCH fields. Combined with `#[serde(default)]`, it preserves
/// the three required states: absent => outer `None` (leave unchanged), JSON `null` =>
/// `Some(None)` (write NULL), and a present value => `Some(Some(value))`.
pub fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

mod double_option_string {
    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        super::deserialize_double_option(deserializer)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateProjectRequest {
    pub slug: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub repo_path: Option<String>,
    pub default_branch: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub default_access_policy: Option<AccessPolicy>,
    pub start_confirmation_mode: Option<ProjectStartConfirmationMode>,
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectAgentAssignmentInput {
    pub agent_id: String,
    #[serde(default = "default_project_agent_role")]
    pub role_in_project: String,
    #[serde(default)]
    pub is_primary: bool,
}

fn default_project_agent_role() -> String {
    "member".to_string()
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpsertProjectAgentRequest {
    #[serde(default)]
    #[ts(optional)]
    pub role_in_project: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub is_primary: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub make_primary_if_none: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectAgentAssignment {
    pub project_id: String,
    pub agent_id: String,
    pub role_in_project: String,
    pub is_primary: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectSummary {
    pub project: ProjectRecord,
    pub agents: Vec<ProjectAgentAssignment>,
    pub thread_count: u64,
    pub external_group_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LineChannelRecord {
    pub id: String,
    pub name: String,
    pub routing_mode: LineRoutingMode,
    pub agent_id: Option<String>,
    pub bot_user_id: Option<String>,
    pub bot_display_name: Option<String>,
    pub mention_aliases: Vec<String>,
    pub owner_user_ids: Vec<String>,
    pub allowed_approver_user_ids: Vec<String>,
    pub allowed_group_ids: Vec<String>,
    pub approval_actor_policy: ApprovalActorPolicy,
    pub default_confirmation_mode: ProjectStartConfirmationMode,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateLineChannelRequest {
    pub name: String,
    #[serde(default)]
    pub routing_mode: LineRoutingMode,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub bot_user_id: Option<String>,
    #[serde(default)]
    pub bot_display_name: Option<String>,
    #[serde(default)]
    pub mention_aliases: Vec<String>,
    #[serde(default)]
    pub owner_user_ids: Vec<String>,
    #[serde(default)]
    pub allowed_approver_user_ids: Vec<String>,
    #[serde(default)]
    pub allowed_group_ids: Vec<String>,
    #[serde(default)]
    pub approval_actor_policy: ApprovalActorPolicy,
    #[serde(default)]
    pub default_confirmation_mode: ProjectStartConfirmationMode,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Transient input for the vault broker only. It is redacted in Debug/serialization
    /// and must never be written to SQLite, logs, transcripts, diffs, or error strings.
    #[serde(default)]
    #[ts(type = "string | null")]
    pub channel_secret: Option<RedactedSecret>,
    /// Transient input for the vault broker only. It is redacted in Debug/serialization
    /// and must never be written to SQLite, logs, transcripts, diffs, or error strings.
    #[serde(default)]
    #[ts(type = "string | null")]
    pub channel_access_token: Option<RedactedSecret>,
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export)]
pub struct UpdateLineChannelRequest {
    pub name: Option<String>,
    pub routing_mode: Option<LineRoutingMode>,
    #[serde(default, with = "double_option_string")]
    #[ts(type = "string | null")]
    #[ts(optional)]
    pub agent_id: Option<Option<String>>,
    #[serde(default, with = "double_option_string")]
    #[ts(type = "string | null")]
    #[ts(optional)]
    pub bot_user_id: Option<Option<String>>,
    #[serde(default, with = "double_option_string")]
    #[ts(type = "string | null")]
    #[ts(optional)]
    pub bot_display_name: Option<Option<String>>,
    pub mention_aliases: Option<Vec<String>>,
    pub owner_user_ids: Option<Vec<String>>,
    pub allowed_approver_user_ids: Option<Vec<String>>,
    pub allowed_group_ids: Option<Vec<String>>,
    pub approval_actor_policy: Option<ApprovalActorPolicy>,
    pub default_confirmation_mode: Option<ProjectStartConfirmationMode>,
    pub enabled: Option<bool>,
    /// Optional rotation input for the vault broker only; never persisted by opensui-db.
    #[serde(default)]
    #[ts(type = "string | null")]
    pub channel_secret: Option<RedactedSecret>,
    /// Optional rotation input for the vault broker only; never persisted by opensui-db.
    #[serde(default)]
    #[ts(type = "string | null")]
    pub channel_access_token: Option<RedactedSecret>,
}

impl Serialize for UpdateLineChannelRequest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;

        let mut len = 0usize;
        len += usize::from(self.name.is_some());
        len += usize::from(self.routing_mode.is_some());
        len += usize::from(self.agent_id.is_some());
        len += usize::from(self.bot_user_id.is_some());
        len += usize::from(self.bot_display_name.is_some());
        len += usize::from(self.mention_aliases.is_some());
        len += usize::from(self.owner_user_ids.is_some());
        len += usize::from(self.allowed_approver_user_ids.is_some());
        len += usize::from(self.allowed_group_ids.is_some());
        len += usize::from(self.approval_actor_policy.is_some());
        len += usize::from(self.default_confirmation_mode.is_some());
        len += usize::from(self.enabled.is_some());
        len += usize::from(self.channel_secret.is_some());
        len += usize::from(self.channel_access_token.is_some());
        let mut out = serializer.serialize_struct("UpdateLineChannelRequest", len)?;
        macro_rules! field {
            ($name:literal, $value:expr) => {
                if let Some(value) = $value {
                    out.serialize_field($name, value)?;
                }
            };
        }
        field!("name", &self.name);
        field!("routing_mode", &self.routing_mode);
        field!("agent_id", &self.agent_id);
        field!("bot_user_id", &self.bot_user_id);
        field!("bot_display_name", &self.bot_display_name);
        field!("mention_aliases", &self.mention_aliases);
        field!("owner_user_ids", &self.owner_user_ids);
        field!("allowed_approver_user_ids", &self.allowed_approver_user_ids);
        field!("allowed_group_ids", &self.allowed_group_ids);
        field!("approval_actor_policy", &self.approval_actor_policy);
        field!("default_confirmation_mode", &self.default_confirmation_mode);
        field!("enabled", &self.enabled);
        field!("channel_secret", &self.channel_secret);
        field!("channel_access_token", &self.channel_access_token);
        out.end()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalChatGroupRecord {
    pub id: String,
    pub platform: String,
    pub external_group_id: String,
    pub chat_type: String,
    pub title: Option<String>,
    pub default_project_id: Option<String>,
    pub multi_project: bool,
    pub retention_days: u32,
    pub last_message_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Operator-facing external group projection. The durable group row remains small, while
/// this view joins the current agent ACL and canonical-history cardinality for management UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalChatGroupView {
    pub id: String,
    pub platform: String,
    pub external_group_id: String,
    pub chat_type: String,
    pub title: Option<String>,
    pub default_project_id: Option<String>,
    pub multi_project: bool,
    pub retention_days: u32,
    pub last_message_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub allowed_agent_ids: Vec<String>,
    pub message_count: i64,
}

impl ExternalChatGroupView {
    pub fn from_record(
        record: ExternalChatGroupRecord,
        allowed_agent_ids: Vec<String>,
        message_count: i64,
    ) -> Self {
        Self {
            id: record.id,
            platform: record.platform,
            external_group_id: record.external_group_id,
            chat_type: record.chat_type,
            title: record.title,
            default_project_id: record.default_project_id,
            multi_project: record.multi_project,
            retention_days: record.retention_days,
            last_message_at: record.last_message_at,
            created_at: record.created_at,
            updated_at: record.updated_at,
            allowed_agent_ids,
            message_count,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalChatMessageRecord {
    pub id: String,
    pub group_id: String,
    pub external_message_id: String,
    pub sender_external_id: Option<String>,
    pub sender_display_name: Option<String>,
    pub sender_agent_id: Option<String>,
    pub message_type: String,
    pub content_text: Option<String>,
    pub quoted_message_id: Option<String>,
    pub quote_token: Option<String>,
    pub mentions: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PendingChannelActionRecord {
    pub id: String,
    pub platform: String,
    pub channel_id: Option<String>,
    pub group_id: Option<String>,
    pub external_chat_id: Option<String>,
    pub agent_id: Option<String>,
    pub requester_external_id: String,
    pub kind: String,
    pub task_prompt: String,
    pub candidate_project_ids: Vec<String>,
    pub selected_project_id: Option<String>,
    pub attention_item_id: Option<String>,
    pub quote_token: Option<String>,
    pub status: PendingChannelActionStatus,
    pub resolved_by: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectResolutionCandidate {
    pub project_id: String,
    pub project_name: String,
    pub slug: String,
    pub repo_path: Option<String>,
    /// Deterministic 0..=100 routing score. Integer scoring keeps equality/checkpoint
    /// comparisons exact and avoids floating-point drift in durable control-plane state.
    pub score: u32,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_channel_secret_input_is_deserialized_but_never_debugged_or_serialized_raw() {
        let mut req = CreateLineChannelRequest {
            name: "LINE".into(),
            routing_mode: LineRoutingMode::Dedicated,
            agent_id: None,
            bot_user_id: None,
            bot_display_name: None,
            mention_aliases: vec![],
            owner_user_ids: vec![],
            allowed_approver_user_ids: vec![],
            allowed_group_ids: vec![],
            approval_actor_policy: ApprovalActorPolicy::OwnerAndAllowedOnly,
            default_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
            enabled: true,
            channel_secret: Some(RedactedSecret::new("raw-channel-secret")),
            channel_access_token: Some(RedactedSecret::new("raw-access-token")),
        };
        assert!(!format!("{req:?}").contains("raw-channel-secret"));
        let serialized = serde_json::to_string(&req).unwrap();
        assert!(!serialized.contains("raw-channel-secret"));
        assert!(!serialized.contains("raw-access-token"));

        req = serde_json::from_str(
            r#"{
                "name":"LINE",
                "channel_secret":"raw-channel-secret",
                "channel_access_token":"raw-access-token"
            }"#,
        )
        .unwrap();
        assert_eq!(
            req.channel_secret
                .as_ref()
                .map(RedactedSecret::expose_secret),
            Some("raw-channel-secret")
        );
        assert_eq!(
            req.channel_access_token
                .as_ref()
                .map(RedactedSecret::expose_secret),
            Some("raw-access-token")
        );
    }

    #[test]
    fn nullable_line_channel_patch_fields_decode_absent_null_and_value_distinctly() {
        let absent: UpdateLineChannelRequest = serde_json::from_str(r#"{"name":"LINE"}"#).unwrap();
        assert_eq!(absent.agent_id, None);
        assert_eq!(absent.bot_user_id, None);
        assert_eq!(absent.bot_display_name, None);
        let serialized_absent = serde_json::to_value(&absent).unwrap();
        assert!(serialized_absent.get("agent_id").is_none());
        assert!(serialized_absent.get("bot_user_id").is_none());
        assert!(serialized_absent.get("bot_display_name").is_none());

        let cleared: UpdateLineChannelRequest =
            serde_json::from_str(r#"{"agent_id":null,"bot_user_id":null,"bot_display_name":null}"#)
                .unwrap();
        assert_eq!(cleared.agent_id, Some(None));
        assert_eq!(cleared.bot_user_id, Some(None));
        assert_eq!(cleared.bot_display_name, Some(None));
        let serialized_cleared = serde_json::to_value(&cleared).unwrap();
        assert!(serialized_cleared.get("agent_id").unwrap().is_null());

        let set: UpdateLineChannelRequest = serde_json::from_str(
            r#"{"agent_id":"agent-1","bot_user_id":"Ubot","bot_display_name":"Sui"}"#,
        )
        .unwrap();
        assert_eq!(set.agent_id, Some(Some("agent-1".to_string())));
        assert_eq!(set.bot_user_id, Some(Some("Ubot".to_string())));
        assert_eq!(set.bot_display_name, Some(Some("Sui".to_string())));
    }
}
