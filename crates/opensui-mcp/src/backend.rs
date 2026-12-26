use async_trait::async_trait;
use opensui_protocol::{DelegateTaskRequest, QueueMode};

use crate::auth::SessionClaims;
use crate::server::McpError;

/// Abstract control-plane backend implemented by `opensui-engine`, keeping `opensui-mcp`
/// cleanly decoupled and acyclic.
#[async_trait]
pub trait ControlPlaneBackend: Send + Sync {
    async fn orchestrator_capabilities(
        &self,
        caller: &SessionClaims,
    ) -> Result<serde_json::Value, McpError>;

    async fn delegate_task(
        &self,
        caller: &SessionClaims,
        request: DelegateTaskRequest,
    ) -> Result<serde_json::Value, McpError>;

    async fn task_status(
        &self,
        caller: &SessionClaims,
        task_id: &str,
    ) -> Result<serde_json::Value, McpError>;

    async fn task_cancel(
        &self,
        caller: &SessionClaims,
        task_id: &str,
        reason: Option<&str>,
    ) -> Result<serde_json::Value, McpError>;

    async fn submit_output(
        &self,
        caller: &SessionClaims,
        output: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn thread_read(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
        after_seq: i64,
        limit: i64,
    ) -> Result<serde_json::Value, McpError>;

    async fn thread_send(
        &self,
        caller: &SessionClaims,
        thread_id: &str,
        message: &str,
        mode: QueueMode,
        fresh_context: bool,
    ) -> Result<serde_json::Value, McpError>;

    async fn thread_transfer(
        &self,
        caller: &SessionClaims,
        action: &str,
        source_thread_id: Option<&str>,
        target_thread_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<serde_json::Value, McpError>;

    async fn thread_organize(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn send_teammate_message(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn channel_post(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn request_secret(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn ask_user(
        &self,
        caller: &SessionClaims,
        title: &str,
        summary: &str,
        options: Vec<String>,
    ) -> Result<serde_json::Value, McpError>;

    async fn routine_no_update(
        &self,
        caller: &SessionClaims,
        note: Option<&str>,
    ) -> Result<serde_json::Value, McpError>;

    async fn mission_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn context_pack_get(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn directive_search(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn quota_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn forge_pr_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn forge_read_pr_guide(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn sandbox_capabilities(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn mission_dag(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn takeover_status(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn wiki_list(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn wiki_read(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn wiki_search(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn wiki_upsert(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn wiki_lint(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn rsi_goal_status(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn rsi_archive_list(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn rsi_register_candidate(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn rsi_evaluate_candidate(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn pull_request_watch(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn quota_probe(
        &self,
        caller: &SessionClaims,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError>;

    async fn project_list(&self, _caller: &SessionClaims) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn project_request_confirmation(
        &self,
        _caller: &SessionClaims,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn channel_history_recent(
        &self,
        _caller: &SessionClaims,
        _group_id: &str,
        _limit: i64,
        _before_message_id: Option<&str>,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn channel_history_search(
        &self,
        _caller: &SessionClaims,
        _group_id: &str,
        _query: &str,
        _sender: Option<&str>,
        _limit: i64,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn channel_history_around(
        &self,
        _caller: &SessionClaims,
        _group_id: &str,
        _message_id: &str,
        _before: i64,
        _after: i64,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal("not implemented by backend".into()))
    }

    async fn list_applications_for_session(
        &self,
        _claims: &SessionClaims,
    ) -> Result<Vec<serde_json::Value>, McpError> {
        Ok(Vec::new())
    }

    async fn call_application_tool_for_session(
        &self,
        _claims: &SessionClaims,
        _application_id: &str,
        _tool_name: &str,
        _arguments: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::Internal(
            "applications gateway not enabled".into(),
        ))
    }

    async fn environment_links(
        &self,
        _caller: &SessionClaims,
    ) -> Result<serde_json::Value, McpError> {
        Err(McpError::PermissionDenied(
            "environment_links not enabled on this backend".into(),
        ))
    }
}
