use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use opensui_protocol::{AccessPolicy, InteractionMode, RuntimeInstructionsProfile};
use uuid::Uuid;

/// Scoped identity bound to an injected MCP session token so the control plane always knows
/// which thread is calling, its role profile, and its immutable permission ceiling.
#[derive(Debug, Clone)]
pub struct SessionClaims {
    pub thread_id: String,
    pub agent_id: String,
    pub profile: RuntimeInstructionsProfile,
    pub permission_ceiling: AccessPolicy,
    /// User-selected interaction posture for the turn. Plan mode is enforced in Rust by
    /// rejecting control-plane mutation tools and narrowing provider execution permissions.
    pub interaction_mode: InteractionMode,
    /// Tool names pinned for the lifetime of this turn (prevents mid-turn catalog reloads).
    pub pinned_tools: Vec<String>,
}

#[derive(Clone, Default)]
pub struct McpSessionRegistry {
    tokens: Arc<RwLock<HashMap<String, SessionClaims>>>,
}

impl McpSessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issue_token(
        &self,
        thread_id: impl Into<String>,
        agent_id: impl Into<String>,
        profile: RuntimeInstructionsProfile,
        permission_ceiling: AccessPolicy,
    ) -> String {
        self.issue_token_with_mode(
            thread_id,
            agent_id,
            profile,
            permission_ceiling,
            InteractionMode::Default,
        )
    }

    pub fn issue_token_with_mode(
        &self,
        thread_id: impl Into<String>,
        agent_id: impl Into<String>,
        profile: RuntimeInstructionsProfile,
        permission_ceiling: AccessPolicy,
        interaction_mode: InteractionMode,
    ) -> String {
        let token = format!("mcp_tok_{}", Uuid::new_v4().simple());
        let pinned_tools = tools_for_profile(profile);
        let claims = SessionClaims {
            thread_id: thread_id.into(),
            agent_id: agent_id.into(),
            profile,
            permission_ceiling,
            interaction_mode,
            pinned_tools,
        };
        self.tokens
            .write()
            .expect("mcp token lock")
            .insert(token.clone(), claims);
        token
    }

    pub fn resolve(&self, token: &str) -> Option<SessionClaims> {
        self.tokens
            .read()
            .expect("mcp token lock")
            .get(token)
            .cloned()
    }

    pub fn revoke(&self, token: &str) {
        self.tokens.write().expect("mcp token lock").remove(token);
    }
}

pub fn tools_for_profile(profile: RuntimeInstructionsProfile) -> Vec<String> {
    match profile {
        RuntimeInstructionsProfile::Orchestrator => vec![
            "orchestrator_capabilities",
            "delegate_task",
            "task_status",
            "task_cancel",
            "thread_read",
            "thread_send",
            "thread_transfer",
            "thread_organize",
            "send_teammate_message",
            "channel_post",
            "request_secret",
            "ask_user",
            "mission_status",
            "mission_dag",
            "takeover_status",
            "wiki_list",
            "pull_request_watch",
            "quota_probe",
            "context_pack_get",
            "directive_search",
            "quota_status",
            "forge_pr_status",
            "forge_read_pr_guide",
            "sandbox_capabilities",
        ],
        // Least-privilege worker catalog: read-only mission/takeover/wiki/forge visibility
        // strictly scoped by object-lineage authorization to the worker's own thread,
        // mission chain, and workspace. `quota_probe` and `pull_request_watch` remain
        // orchestrator-only because they mutate telemetry or span unrelated workspaces.
        RuntimeInstructionsProfile::Worker => vec![
            "submit_output",
            "thread_read",
            "thread_organize",
            "send_teammate_message",
            "channel_post",
            "request_secret",
            "ask_user",
            "mission_status",
            "mission_dag",
            "takeover_status",
            "wiki_list",
            "context_pack_get",
            "directive_search",
            "quota_status",
            "forge_pr_status",
            "forge_read_pr_guide",
            "sandbox_capabilities",
        ],
        RuntimeInstructionsProfile::Routine => vec![
            "routine_no_update",
            "thread_read",
            "ask_user",
            "mission_status",
            "mission_dag",
            "wiki_list",
            "context_pack_get",
            "directive_search",
            "quota_status",
            "sandbox_capabilities",
        ],
    }
    .into_iter()
    .map(str::to_string)
    .collect()
}
