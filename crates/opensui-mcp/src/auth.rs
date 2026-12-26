use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use opensui_protocol::{AccessPolicy, InteractionMode, RuntimeInstructionsProfile};
use uuid::Uuid;

/// Default hard lifetime ceiling for a per-turn MCP session token so an orphaned token
/// can never outlive its turn even across abnormal cancellation paths.
pub const DEFAULT_MCP_TOKEN_TTL: Duration = Duration::from_secs(3_600);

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

#[derive(Debug, Clone)]
struct StoredToken {
    claims: SessionClaims,
    expires_at: Instant,
}

#[derive(Clone, Default)]
pub struct McpSessionRegistry {
    tokens: Arc<RwLock<HashMap<String, StoredToken>>>,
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
        self.issue_token_with_ttl(
            thread_id,
            agent_id,
            profile,
            permission_ceiling,
            interaction_mode,
            DEFAULT_MCP_TOKEN_TTL,
        )
    }

    pub fn issue_token_with_ttl(
        &self,
        thread_id: impl Into<String>,
        agent_id: impl Into<String>,
        profile: RuntimeInstructionsProfile,
        permission_ceiling: AccessPolicy,
        interaction_mode: InteractionMode,
        ttl: Duration,
    ) -> String {
        let now = Instant::now();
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
        let mut guard = self.tokens.write().expect("mcp token lock");
        guard.retain(|_, entry| entry.expires_at > now);
        guard.insert(
            token.clone(),
            StoredToken {
                claims,
                expires_at: now + ttl,
            },
        );
        token
    }

    pub fn resolve(&self, token: &str) -> Option<SessionClaims> {
        let now = Instant::now();
        let guard = self.tokens.read().expect("mcp token lock");
        let entry = guard.get(token)?;
        if entry.expires_at <= now {
            drop(guard);
            self.tokens.write().expect("mcp token lock").remove(token);
            return None;
        }
        Some(entry.claims.clone())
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
            "project_list",
            "project_request_confirmation",
            "channel_history_recent",
            "channel_history_search",
            "channel_history_around",
            "request_secret",
            "ask_user",
            "mission_status",
            "mission_dag",
            "takeover_status",
            "rsi_goal_status",
            "rsi_archive_list",
            "rsi_register_candidate",
            "rsi_evaluate_candidate",
            "wiki_list",
            "wiki_read",
            "wiki_search",
            "wiki_upsert",
            "wiki_lint",
            "pull_request_watch",
            "quota_probe",
            "context_pack_get",
            "directive_search",
            "quota_status",
            "forge_pr_status",
            "forge_read_pr_guide",
            "sandbox_capabilities",
            "environment_links",
            "app_list",
            "app_call_tool",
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
            "project_list",
            "project_request_confirmation",
            "channel_history_recent",
            "channel_history_search",
            "channel_history_around",
            "request_secret",
            "ask_user",
            "mission_status",
            "mission_dag",
            "takeover_status",
            "rsi_goal_status",
            "rsi_archive_list",
            "wiki_list",
            "wiki_read",
            "wiki_search",
            "wiki_upsert",
            "wiki_lint",
            "context_pack_get",
            "directive_search",
            "quota_status",
            "forge_pr_status",
            "forge_read_pr_guide",
            "sandbox_capabilities",
            "app_list",
            "app_call_tool",
        ],
        RuntimeInstructionsProfile::Routine => vec![
            "routine_no_update",
            "thread_read",
            "ask_user",
            "mission_status",
            "mission_dag",
            "rsi_goal_status",
            "rsi_archive_list",
            "wiki_list",
            "wiki_read",
            "wiki_search",
            "wiki_lint",
            "context_pack_get",
            "directive_search",
            "quota_status",
            "sandbox_capabilities",
            "app_list",
        ],
    }
    .into_iter()
    .map(str::to_string)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_tools_are_scoped_by_profile() {
        for profile in [
            RuntimeInstructionsProfile::Orchestrator,
            RuntimeInstructionsProfile::Worker,
        ] {
            let tools = tools_for_profile(profile);
            assert!(tools.iter().any(|tool| tool == "app_list"));
            assert!(tools.iter().any(|tool| tool == "app_call_tool"));
        }
        let routine = tools_for_profile(RuntimeInstructionsProfile::Routine);
        assert!(routine.iter().any(|tool| tool == "app_list"));
        assert!(!routine.iter().any(|tool| tool == "app_call_tool"));
    }

    #[test]
    fn wiki_tools_are_read_only_for_routine_profile() {
        for profile in [
            RuntimeInstructionsProfile::Orchestrator,
            RuntimeInstructionsProfile::Worker,
        ] {
            let tools = tools_for_profile(profile);
            for expected in [
                "wiki_list",
                "wiki_read",
                "wiki_search",
                "wiki_upsert",
                "wiki_lint",
            ] {
                assert!(
                    tools.iter().any(|tool| tool == expected),
                    "missing {expected}"
                );
            }
        }
        let routine = tools_for_profile(RuntimeInstructionsProfile::Routine);
        for expected in ["wiki_list", "wiki_read", "wiki_search", "wiki_lint"] {
            assert!(
                routine.iter().any(|tool| tool == expected),
                "missing {expected}"
            );
        }
        assert!(
            !routine.iter().any(|tool| tool == "wiki_upsert"),
            "Routine profile must not receive wiki_upsert"
        );
    }

    #[test]
    fn rsi_tools_are_orchestrator_only_for_mutations() {
        let orch = tools_for_profile(RuntimeInstructionsProfile::Orchestrator);
        for expected in [
            "rsi_goal_status",
            "rsi_archive_list",
            "rsi_register_candidate",
            "rsi_evaluate_candidate",
        ] {
            assert!(
                orch.iter().any(|tool| tool == expected),
                "missing {expected}"
            );
        }
        for profile in [
            RuntimeInstructionsProfile::Worker,
            RuntimeInstructionsProfile::Routine,
        ] {
            let tools = tools_for_profile(profile);
            for expected in ["rsi_goal_status", "rsi_archive_list"] {
                assert!(
                    tools.iter().any(|tool| tool == expected),
                    "missing {expected}"
                );
            }
            for forbidden in ["rsi_register_candidate", "rsi_evaluate_candidate"] {
                assert!(
                    !tools.iter().any(|tool| tool == forbidden),
                    "{profile:?} must not receive {forbidden}"
                );
            }
        }
    }

    #[test]
    fn expired_mcp_session_token_is_rejected() {
        let registry = McpSessionRegistry::new();
        let token = registry.issue_token_with_ttl(
            "thr_1",
            "agt_1",
            RuntimeInstructionsProfile::Worker,
            AccessPolicy::WorkspaceOnly,
            InteractionMode::Plan,
            Duration::from_millis(1),
        );
        std::thread::sleep(Duration::from_millis(10));
        assert!(
            registry.resolve(&token).is_none(),
            "expired MCP session token must fail resolution"
        );
    }
}
