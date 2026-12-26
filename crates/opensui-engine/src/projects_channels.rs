//! Team Projects + LINE OA external-channel control-plane wiring.
//!
//! This module keeps durable control-plane state in SQLite, secret material exclusively in
//! opensui-vault, and project routing deterministic/fail-closed. LINE webhook ingestion never
//! waits for an LLM turn; approved work is spawned asynchronously after the durable thread is bound.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use opensui_db::{
    DbError, NewAttentionItemTx, NewExternalChatMessage, NewPendingChannelAction,
    NewProjectBoundThreadTx, ResolvePendingChannelActionTxOutcome, UpdateExternalChatGroupInput,
    UpsertExternalChatGroupInput,
};
use opensui_notify::line::{
    build_project_confirm_flex, build_project_picker_flex, chunk_line_text, verify_line_signature,
    AgentAliasBinding, LineAccessToken, LineEventMessage, LineMessage, LineMessagingClient,
    LinePostbackAction, LinePostbackChoice, LineProjectCandidate, LineProjectConfirmFlexInput,
    LineProjectPickerFlexInput, LineRouteContext, LineRouteDecision, LineSenderOverride,
    LineSourceType, LineWebhookBody, LineWebhookEvent, LineWebhookEventType,
    LINE_API_DEFAULT_BASE_URL,
};
use opensui_protocol::*;
use opensui_vault::SecretScope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;
use uuid::Uuid;

use crate::error::{CodedEngineError, EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

pub const LINE_PLATFORM: &str = "line";
pub const PICK_PROJECT_ACTION: &str = "pick_project";
pub const CONFIRM_PROJECT_START_ACTION: &str = "confirm_project_start";
pub const LINE_THREAD_BOUND_EVENT: &str = "line.thread_bound";
pub const LINE_CHANNEL_SECRET_AGENT: &str = "line-channel";
const LINE_SECRET_CHANNEL_SECRET: &str = "channel_secret";
const LINE_SECRET_ACCESS_TOKEN: &str = "channel_access_token";
const LINE_SECRET_TTL_DAYS: i64 = 3650;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct LineChannelSecretIds {
    pub channel_secret_id: Option<String>,
    pub access_token_id: Option<String>,
}

#[derive(Debug, Clone)]
struct LineSecretRotation {
    key: &'static str,
    new_id: String,
    old_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LineChannelView {
    #[serde(flatten)]
    pub channel: LineChannelRecord,
    pub has_channel_secret: bool,
    pub has_access_token: bool,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct UpdateExternalChatGroupRequest {
    pub title: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_project_id: Option<Option<String>>,
    pub multi_project: Option<bool>,
    pub retention_days: Option<u32>,
    pub allowed_agent_ids: Option<Vec<String>>,
}

/// Typed webhook ingestion failure boundary. `Unauthorized` is reserved for authentication or
/// channel admissibility failures; every durable-state/processing failure is `Internal` so the
/// caller can let LINE retry instead of permanently acknowledging a lost event.
#[derive(Debug, Error)]
pub enum LineWebhookError {
    #[error("unauthorized LINE webhook: {0}")]
    Unauthorized(String),
    #[error("internal LINE webhook error: {0}")]
    Internal(String),
}

impl LineWebhookError {
    fn internal(err: impl std::fmt::Display) -> Self {
        Self::Internal(err.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectConfidenceResolution {
    pub level: ProjectConfidenceLevel,
    pub selected_project_id: Option<String>,
    pub candidates: Vec<ProjectResolutionCandidate>,
}

#[derive(Debug, Clone, Copy)]
pub struct ProjectConfidenceInput<'a> {
    pub prompt: &'a str,
    pub recent_messages: &'a [ExternalChatMessageRecord],
    pub projects: &'a [ProjectRecord],
    pub default_project_id: Option<&'a str>,
    pub multi_project: bool,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct LineWebhookIngestSummary {
    pub accepted_events: usize,
    pub duplicate_events: usize,
    pub stored_messages: usize,
    pub routed_messages: usize,
    pub actions_created: usize,
    pub threads_started: usize,
    pub postbacks_resolved: usize,
    pub ignored_events: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelActionResolutionOutcome {
    pub action: PendingChannelActionRecord,
    pub already_resolved: bool,
    pub thread_id: Option<String>,
    pub attention_item_id: Option<String>,
}

/// Deterministic project confidence resolver. Explicit project identity beats group defaults,
/// keyword evidence is additive and capped, and equal/low evidence never silently mutates a repo.
pub fn resolve_project_confidence(
    input: ProjectConfidenceInput<'_>,
) -> ProjectConfidenceResolution {
    if input.projects.is_empty() {
        return ProjectConfidenceResolution {
            level: ProjectConfidenceLevel::None,
            selected_project_id: None,
            candidates: Vec::new(),
        };
    }

    let prompt = input.prompt.to_lowercase();
    let prompt_tokens = significant_tokens(&prompt);
    let context_text = input
        .recent_messages
        .iter()
        .filter_map(|m| m.content_text.as_deref())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let context_tokens = significant_tokens(&context_text);

    let mut explicit_project_ids = Vec::new();
    let mut scored = Vec::new();
    for (ix, project) in input.projects.iter().enumerate() {
        let mut score = 0u32;
        let mut reasons = Vec::new();
        let mut explicit = false;

        if contains_term(&prompt, &project.slug) {
            score += 90;
            explicit = true;
            reasons.push(format!("explicit slug '{}'", project.slug));
        }
        if contains_term(&prompt, &project.name) {
            score += 85;
            explicit = true;
            reasons.push(format!("explicit name '{}'", project.name));
        }
        for alias in &project.aliases {
            if contains_term(&prompt, alias) {
                score += 88;
                explicit = true;
                reasons.push(format!("explicit alias '{alias}'"));
                break;
            }
        }
        if !explicit {
            // Older group context is useful evidence, but weaker than an explicit instruction in
            // the current prompt so stale chatter cannot overpower the immediate request.
            if contains_term(&context_text, &project.slug)
                || contains_term(&context_text, &project.name)
                || project
                    .aliases
                    .iter()
                    .any(|a| contains_term(&context_text, a))
            {
                score += 35;
                reasons.push("recent group context names this project".to_string());
            }
        }
        if explicit && !explicit_project_ids.iter().any(|id| id == &project.id) {
            explicit_project_ids.push(project.id.clone());
        }

        if input.default_project_id == Some(project.id.as_str()) {
            let default_score = if input.multi_project { 25 } else { 70 };
            score += default_score;
            reasons.push(if input.multi_project {
                "group default project (multi-project group)".to_string()
            } else {
                "group default project".to_string()
            });
        }

        let mut tag_hits = 0u32;
        for tag in &project.tags {
            let needle = tag.to_lowercase();
            if prompt_tokens.iter().any(|token| token == &needle) {
                tag_hits += 1;
            }
        }
        if tag_hits > 0 {
            score += (tag_hits * 12).min(24);
            reasons.push(format!("{tag_hits} tag keyword overlap"));
        }

        let project_words = significant_tokens(&format!(
            "{} {}",
            project.name.to_lowercase(),
            project.description.to_lowercase()
        ));
        let overlap = project_words
            .iter()
            .filter(|word| prompt_tokens.iter().any(|token| token == *word))
            .count() as u32;
        if overlap > 0 {
            score += (overlap * 5).min(20);
            reasons.push(format!("{overlap} name/description keyword overlap"));
        }
        // A small amount of context overlap can break ties without making old chatter decisive.
        let context_overlap = project_words
            .iter()
            .filter(|word| context_tokens.iter().any(|token| token == *word))
            .count() as u32;
        if context_overlap > 0 {
            score += (context_overlap * 2).min(10);
        }

        if input.projects.len() == 1 {
            score += 35;
            reasons.push("only project assigned to this agent".to_string());
        }

        scored.push((ix, project, score, reasons));
    }

    // Explicit project identity is not just another weighted evidence term. Keep explicit
    // matches at the front of the candidate ordering before score truncation so a stronger
    // group-default/keyword score can never bury the project the human actually named.
    scored.sort_by(|(a_ix, a, a_score, _), (b_ix, b, b_score, _)| {
        let a_explicit = explicit_project_ids
            .iter()
            .position(|id| id == &a.id)
            .unwrap_or(usize::MAX);
        let b_explicit = explicit_project_ids
            .iter()
            .position(|id| id == &b.id)
            .unwrap_or(usize::MAX);
        a_explicit
            .cmp(&b_explicit)
            .then_with(|| b_score.cmp(a_score))
            .then_with(|| a.slug.cmp(&b.slug))
            .then_with(|| a_ix.cmp(b_ix))
    });

    let mut candidates: Vec<ProjectResolutionCandidate> = scored
        .iter()
        .filter(|(_, _, score, _)| *score > 0)
        .take(8)
        .map(|(_, project, score, reasons)| ProjectResolutionCandidate {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            slug: project.slug.clone(),
            repo_path: project.repo_path.clone(),
            score: (*score).min(100),
            reason: if reasons.is_empty() {
                "deterministic routing evidence".to_string()
            } else {
                reasons.join("; ")
            },
        })
        .collect();

    if candidates.is_empty() {
        // The picker must remain actionable even when every score is zero. Candidates are shown
        // with zero confidence rather than guessing one silently.
        candidates = input
            .projects
            .iter()
            .take(8)
            .map(|project| ProjectResolutionCandidate {
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                slug: project.slug.clone(),
                repo_path: project.repo_path.clone(),
                score: 0,
                reason: "assigned project; no deterministic match evidence".to_string(),
            })
            .collect();
        return ProjectConfidenceResolution {
            level: if input.projects.len() == 1 {
                ProjectConfidenceLevel::High
            } else {
                ProjectConfidenceLevel::None
            },
            selected_project_id: (input.projects.len() == 1).then(|| input.projects[0].id.clone()),
            candidates,
        };
    }

    // Human selection must never be narrowed by stale or partial evidence: every project assigned
    // to the routed agent remains a valid zero/low-confidence picker candidate, sorted behind all
    // positive deterministic evidence. Confidence affects ordering, never availability.
    for project in input.projects {
        if candidates
            .iter()
            .any(|candidate| candidate.project_id == project.id)
            || candidates.len() >= 8
        {
            continue;
        }
        candidates.push(ProjectResolutionCandidate {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            slug: project.slug.clone(),
            repo_path: project.repo_path.clone(),
            score: 0,
            reason: "assigned project; no deterministic match evidence".to_string(),
        });
    }

    // An explicitly named project is a direct human routing instruction, not evidence to be
    // outweighed by defaults or tags. Multiple explicit identities are always ambiguous and
    // require the picker; exactly one wins unconditionally and is presented first.
    if explicit_project_ids.len() > 1 {
        return ProjectConfidenceResolution {
            level: ProjectConfidenceLevel::Ambiguous,
            selected_project_id: None,
            candidates,
        };
    }
    if let Some(explicit_project_id) = explicit_project_ids.first() {
        if let Some(position) = candidates
            .iter()
            .position(|candidate| &candidate.project_id == explicit_project_id)
        {
            let explicit = candidates.remove(position);
            candidates.insert(0, explicit);
        }
        return ProjectConfidenceResolution {
            level: ProjectConfidenceLevel::High,
            selected_project_id: Some(explicit_project_id.clone()),
            candidates,
        };
    }

    let best = candidates[0].score;
    let second = candidates.get(1).map(|c| c.score).unwrap_or(0);
    let explicit_count = explicit_project_ids.len();
    let high = (input.projects.len() == 1 && explicit_count <= 1)
        || (explicit_count == 1 && best >= 80)
        || (best >= 70 && best.saturating_sub(second) >= 15);

    if high {
        ProjectConfidenceResolution {
            level: ProjectConfidenceLevel::High,
            selected_project_id: Some(candidates[0].project_id.clone()),
            candidates,
        }
    } else {
        ProjectConfidenceResolution {
            level: ProjectConfidenceLevel::Ambiguous,
            selected_project_id: None,
            candidates,
        }
    }
}

fn significant_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in text.split(|ch: char| !(ch.is_alphanumeric() || ch == '-' || ch == '_')) {
        let token = token.trim_matches(|ch| ch == '-' || ch == '_');
        if token.chars().count() >= 3
            && !matches!(
                token,
                "the" | "and" | "for" | "with" | "please" | "งาน" | "ช่วย"
            )
        {
            out.push(token.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn contains_term(haystack_lower: &str, term: &str) -> bool {
    let needle = term.trim().to_lowercase();
    if needle.len() < 2 {
        return false;
    }
    if haystack_lower.contains(&needle) {
        // Substring matching is intentional for Thai project names, but guard very short ASCII
        // terms behind non-alphanumeric boundaries so `ui` does not match `build`.
        if needle.bytes().all(|b| b.is_ascii_alphanumeric()) && needle.len() <= 3 {
            return haystack_lower
                .split(|ch: char| ch.is_alphanumeric())
                .any(|part| part == needle);
        }
        return true;
    }
    false
}

fn stricter_confirmation_mode(
    a: ProjectStartConfirmationMode,
    b: ProjectStartConfirmationMode,
) -> ProjectStartConfirmationMode {
    fn rank(mode: ProjectStartConfirmationMode) -> u8 {
        match mode {
            ProjectStartConfirmationMode::AutoStart => 0,
            ProjectStartConfirmationMode::ConfirmWhenUnsure => 1,
            ProjectStartConfirmationMode::AlwaysConfirm => 2,
        }
    }
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

fn line_channel_scope(channel_id: &str, key: &str) -> SecretScope {
    SecretScope {
        thread_id: format!("line-channel:{channel_id}"),
        agent_id: LINE_CHANNEL_SECRET_AGENT.to_string(),
        label: key.to_string(),
    }
}

fn line_event_time(timestamp_ms: u64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(timestamp_ms as i64).unwrap_or_else(Utc::now)
}

fn line_external_chat_id(event: &LineWebhookEvent) -> Option<(String, &'static str)> {
    let source = event.source.as_ref()?;
    match source.source_type {
        LineSourceType::User => source.user_id.clone().map(|id| (id, "user")),
        LineSourceType::Group => source.group_id.clone().map(|id| (id, "group")),
        LineSourceType::Room => source.room_id.clone().map(|id| (id, "room")),
        LineSourceType::Unknown => None,
    }
}

fn sender_override_for(
    channel: &LineChannelRecord,
    agent: Option<&Agent>,
) -> Option<LineSenderOverride> {
    if channel.routing_mode != LineRoutingMode::GroupHub {
        return None;
    }
    agent.and_then(|agent| LineSenderOverride::new(&agent.name, None))
}

fn line_mode(mode: LineRoutingMode) -> opensui_notify::line::LineRoutingMode {
    match mode {
        LineRoutingMode::Dedicated => opensui_notify::line::LineRoutingMode::Dedicated,
        LineRoutingMode::GroupHub => opensui_notify::line::LineRoutingMode::GroupHub,
    }
}

fn redacted_message(
    redaction: &opensui_vault::RedactionRegistry,
    mut message: ExternalChatMessageRecord,
) -> ExternalChatMessageRecord {
    message.content_text = message
        .content_text
        .map(|text| redaction.redact_text(&text));
    message.sender_display_name = message
        .sender_display_name
        .map(|name| redaction.redact_text(&name));
    message.mentions = message
        .mentions
        .into_iter()
        .map(|mention| redaction.redact_text(&mention))
        .collect();
    message
}

fn action_status_from_decision(decision: &str) -> EngineResult<PendingChannelActionStatus> {
    match decision {
        "approve" | "approved" | "pick" => Ok(PendingChannelActionStatus::Approved),
        "reject" | "rejected" | "cancel" | "cancelled" => Ok(PendingChannelActionStatus::Rejected),
        other => Err(EngineError::InvalidState(format!(
            "channel action decision must be approve or reject, got {other}"
        ))),
    }
}

fn postback_choice_allowed(kind: &str, choice: LinePostbackChoice) -> bool {
    match kind {
        CONFIRM_PROJECT_START_ACTION => matches!(
            choice,
            LinePostbackChoice::Approve
                | LinePostbackChoice::Reject
                | LinePostbackChoice::SwitchProject
        ),
        PICK_PROJECT_ACTION => matches!(
            choice,
            LinePostbackChoice::Pick
                | LinePostbackChoice::Reject
                | LinePostbackChoice::LoadMoreHistory
        ),
        "attention_approval" => matches!(
            choice,
            LinePostbackChoice::Approve | LinePostbackChoice::Reject
        ),
        _ => false,
    }
}

fn project_slug_taken(slug: &str) -> EngineError {
    EngineError::Coded(CodedEngineError::with_slug(
        "slug_taken",
        format!(
            "Another project already uses the short name “{}”.",
            slug.trim()
        ),
        slug.trim(),
    ))
}

fn is_project_slug_unique_error(err: &opensui_db::DbError) -> bool {
    match err {
        opensui_db::DbError::Sqlx(sqlx::Error::Database(db)) => {
            db.is_unique_violation() && db.message().contains("projects.slug")
        }
        _ => false,
    }
}

fn map_project_slug_error(err: opensui_db::DbError, slug: &str) -> EngineError {
    if is_project_slug_unique_error(&err) {
        project_slug_taken(slug)
    } else {
        err.into()
    }
}

impl OrchestratorEngine {
    // ------------------------- Projects -------------------------

    async fn ensure_project_slug_available(
        &self,
        slug: &str,
        exclude_project_id: Option<&str>,
    ) -> EngineResult<()> {
        let slug = slug.trim();
        if slug.is_empty() {
            return Ok(());
        }
        if let Some(existing) = self.db().get_project_by_slug(slug).await? {
            if !exclude_project_id.is_some_and(|exclude| exclude == existing.id) {
                return Err(project_slug_taken(slug));
            }
        }
        Ok(())
    }

    async fn ensure_project_path_available(
        &self,
        canonical_path: &str,
        exclude_project_id: Option<&str>,
    ) -> EngineResult<()> {
        let projects = self
            .db()
            .list_projects()
            .await?
            .into_iter()
            .filter(|project| !exclude_project_id.is_some_and(|exclude| exclude == project.id))
            .filter_map(|project| {
                project
                    .repo_path
                    .filter(|path| !path.trim().is_empty())
                    .map(|path| (project.id, project.name, path))
            })
            .collect::<Vec<_>>();
        let candidate_path = canonical_path.to_string();
        crate::fs::run_gated_fs(
            self.fs_io_gate.clone(),
            std::time::Duration::from_secs(5),
            "OpenSUI couldn't validate that folder in time.",
            move || {
                let candidate =
                    crate::fs::canonical_or_lexical(std::path::Path::new(&candidate_path));
                for (project_id, project_name, raw_path) in projects {
                    let stored_canonical =
                        crate::fs::canonical_or_lexical(std::path::Path::new(&raw_path));
                    if crate::fs::paths_equal(&candidate, &stored_canonical) {
                        return Err(EngineError::Coded(CodedEngineError::with_project_id(
                            "project_path_taken",
                            format!("Project “{}” already uses this folder.", project_name),
                            project_id,
                        )));
                    }
                }
                Ok(())
            },
        )
        .await
    }

    pub async fn create_project(&self, req: CreateProjectRequest) -> EngineResult<ProjectRecord> {
        let mut req = req;
        let data_dir = self.opensui_data_dir();
        req.repo_path = crate::fs::normalize_project_repo_path(
            req.repo_path,
            data_dir,
            self.fs_io_gate.clone(),
            true,
        )
        .await?;
        let _write_guard = self.project_write_lock.lock().await;
        let slug = req.slug.trim().to_string();
        self.ensure_project_slug_available(&slug, None).await?;
        if let Some(repo_path) = req.repo_path.as_deref() {
            self.ensure_project_path_available(repo_path, None).await?;
        }
        let project = self
            .db()
            .create_project(req)
            .await
            .map_err(|err| map_project_slug_error(err, &slug))?;
        Ok(project)
    }

    pub async fn get_project(&self, project_id: &str) -> EngineResult<ProjectRecord> {
        Ok(self.db().get_project(project_id).await?)
    }

    pub async fn list_projects_with_summary(&self) -> EngineResult<Vec<ProjectSummary>> {
        Ok(self.db().list_project_summaries().await?)
    }

    pub async fn update_project(
        &self,
        project_id: &str,
        req: UpdateProjectRequest,
    ) -> EngineResult<ProjectRecord> {
        let mut req = req;
        let data_dir = self.opensui_data_dir();
        req.repo_path = crate::fs::normalize_project_repo_path(
            req.repo_path,
            data_dir,
            self.fs_io_gate.clone(),
            false,
        )
        .await?;
        let _write_guard = self.project_write_lock.lock().await;
        let current = self.db().get_project(project_id).await?;
        let effective_slug = req
            .slug
            .as_deref()
            .unwrap_or(current.slug.as_str())
            .trim()
            .to_string();
        self.ensure_project_slug_available(&effective_slug, Some(project_id))
            .await?;
        let effective_repo_path = req.repo_path.clone().or_else(|| current.repo_path.clone());
        let effective_archived = req.archived.unwrap_or(current.archived);
        if !effective_archived {
            if let Some(repo_path) = effective_repo_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
            {
                self.ensure_project_path_available(repo_path, Some(project_id))
                    .await?;
            }
        }
        self.db()
            .update_project(project_id, req)
            .await
            .map_err(|err| map_project_slug_error(err, &effective_slug))
    }

    pub async fn delete_project(&self, project_id: &str) -> EngineResult<bool> {
        Ok(self.db().delete_project(project_id).await?)
    }

    pub async fn set_project_agents(
        &self,
        project_id: &str,
        assignments: &[ProjectAgentAssignmentInput],
    ) -> EngineResult<Vec<ProjectAgentAssignment>> {
        Ok(self
            .db()
            .set_project_agents(project_id, assignments)
            .await?)
    }

    pub async fn upsert_project_agent(
        &self,
        project_id: &str,
        agent_id: &str,
        req: UpsertProjectAgentRequest,
    ) -> EngineResult<Vec<ProjectAgentAssignment>> {
        Ok(self
            .db()
            .upsert_project_agent(project_id, agent_id, req)
            .await?)
    }

    pub async fn remove_project_agent(
        &self,
        project_id: &str,
        agent_id: &str,
    ) -> EngineResult<bool> {
        Ok(self.db().remove_project_agent(project_id, agent_id).await?)
    }

    // ------------------------- LINE channel metadata + vault handles -------------------------

    pub(crate) fn cached_line_secret_ids(&self, channel_id: &str) -> LineChannelSecretIds {
        if let Some(ids) = self
            .line_channel_secret_ids
            .read()
            .expect("line secret id lock")
            .get(channel_id)
            .cloned()
        {
            return ids;
        }
        let loaded = self.load_line_secret_ids_from_vault_index(channel_id);
        if !loaded.channel_secret_id.is_none() || !loaded.access_token_id.is_none() {
            self.line_channel_secret_ids
                .write()
                .expect("line secret id lock")
                .insert(channel_id.to_string(), loaded.clone());
        }
        loaded
    }

    fn load_line_secret_ids_from_vault_index(&self, channel_id: &str) -> LineChannelSecretIds {
        let mut out = LineChannelSecretIds::default();
        let Some(path) = &self.line_channel_secret_index_path else {
            return out;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return out;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return out;
        };
        let Some(entries) = value.as_object() else {
            return out;
        };
        let expected_thread = format!("line-channel:{channel_id}");
        for (id, entry) in entries {
            let Some(scope) = entry.get("scope") else {
                continue;
            };
            if scope.get("thread_id").and_then(Value::as_str) != Some(expected_thread.as_str())
                || scope.get("agent_id").and_then(Value::as_str) != Some(LINE_CHANNEL_SECRET_AGENT)
            {
                continue;
            }
            match scope.get("label").and_then(Value::as_str) {
                Some(LINE_SECRET_CHANNEL_SECRET) => out.channel_secret_id = Some(id.clone()),
                Some(LINE_SECRET_ACCESS_TOKEN) => out.access_token_id = Some(id.clone()),
                _ => {}
            }
        }
        out
    }

    fn update_line_secret_id(&self, channel_id: &str, key: &str, id: Option<String>) {
        let mut guard = self
            .line_channel_secret_ids
            .write()
            .expect("line secret id lock");
        let entry = guard.entry(channel_id.to_string()).or_default();
        match key {
            LINE_SECRET_CHANNEL_SECRET => entry.channel_secret_id = id,
            LINE_SECRET_ACCESS_TOKEN => entry.access_token_id = id,
            _ => {}
        }
    }

    async fn store_line_secret_replacement(
        &self,
        channel_id: &str,
        key: &'static str,
        plaintext: &str,
    ) -> EngineResult<LineSecretRotation> {
        let prior = self.cached_line_secret_ids(channel_id);
        let old_id = match key {
            LINE_SECRET_CHANNEL_SECRET => prior.channel_secret_id,
            LINE_SECRET_ACCESS_TOKEN => prior.access_token_id,
            _ => None,
        };
        let scope = line_channel_scope(channel_id, key);
        let secret_ref = self
            .store_secret_recoverable(
                scope,
                plaintext,
                Duration::days(LINE_SECRET_TTL_DAYS),
                false,
            )
            .await?;
        Ok(LineSecretRotation {
            key,
            new_id: secret_ref.id,
            old_id,
        })
    }

    fn rollback_line_secret_rotation(&self, _channel_id: &str, rotation: &LineSecretRotation) {
        // The replacement id was never published to concurrent readers, so rollback only
        // destroys the unused vault handle; the old active id remains authoritative.
        let _ = self.vault().drop_secret(&rotation.new_id);
    }

    fn commit_line_secret_rotation(&self, channel_id: &str, rotation: &LineSecretRotation) {
        self.update_line_secret_id(channel_id, rotation.key, Some(rotation.new_id.clone()));
        if let Some(old) = rotation
            .old_id
            .as_deref()
            .filter(|old| *old != rotation.new_id)
        {
            let _ = self.vault().drop_secret(old);
        }
    }

    async fn store_line_secret(
        &self,
        channel_id: &str,
        key: &'static str,
        plaintext: &str,
    ) -> EngineResult<()> {
        let rotation = self
            .store_line_secret_replacement(channel_id, key, plaintext)
            .await?;
        self.commit_line_secret_rotation(channel_id, &rotation);
        Ok(())
    }

    fn resolve_line_secret(&self, channel_id: &str, key: &str) -> EngineResult<Option<String>> {
        let ids = self.cached_line_secret_ids(channel_id);
        let id = match key {
            LINE_SECRET_CHANNEL_SECRET => ids.channel_secret_id,
            LINE_SECRET_ACCESS_TOKEN => ids.access_token_id,
            _ => None,
        };
        let Some(id) = id else { return Ok(None) };
        let scope = line_channel_scope(channel_id, key);
        match self
            .vault()
            .resolve_secret_by_id_for_scope(&id, &scope.thread_id, &scope.agent_id)
        {
            Ok(secret) => Ok(Some(secret)),
            Err(opensui_vault::VaultError::NotFoundOrConsumed)
            | Err(opensui_vault::VaultError::Expired) => Ok(None),
            Err(err) => Err(EngineError::Vault(err)),
        }
    }

    pub async fn line_channel_view(&self, channel: LineChannelRecord) -> LineChannelView {
        let ids = self.cached_line_secret_ids(&channel.id);
        LineChannelView {
            has_channel_secret: ids.channel_secret_id.is_some(),
            has_access_token: ids.access_token_id.is_some(),
            channel,
        }
    }

    pub async fn create_line_channel(
        &self,
        mut req: CreateLineChannelRequest,
    ) -> EngineResult<LineChannelView> {
        let channel_secret = req.channel_secret.take();
        let access_token = req.channel_access_token.take();
        req.channel_secret = None;
        req.channel_access_token = None;
        let channel = self.db().create_line_channel(req).await?;
        let mut stored = Vec::new();
        let result = async {
            if let Some(secret) = channel_secret.as_ref() {
                self.store_line_secret(
                    &channel.id,
                    LINE_SECRET_CHANNEL_SECRET,
                    secret.expose_secret(),
                )
                .await?;
                stored.push(LINE_SECRET_CHANNEL_SECRET);
            }
            if let Some(token) = access_token.as_ref() {
                self.store_line_secret(
                    &channel.id,
                    LINE_SECRET_ACCESS_TOKEN,
                    token.expose_secret(),
                )
                .await?;
                stored.push(LINE_SECRET_ACCESS_TOKEN);
            }
            Ok::<(), EngineError>(())
        }
        .await;
        if let Err(err) = result {
            for key in stored {
                let ids = self.cached_line_secret_ids(&channel.id);
                let id = if key == LINE_SECRET_CHANNEL_SECRET {
                    ids.channel_secret_id
                } else {
                    ids.access_token_id
                };
                if let Some(id) = id {
                    let _ = self.vault().drop_secret(&id);
                }
            }
            let _ = self.db().delete_line_channel(&channel.id).await;
            return Err(err);
        }
        Ok(self.line_channel_view(channel).await)
    }

    pub async fn list_line_channels(&self) -> EngineResult<Vec<LineChannelView>> {
        let channels = self.db().list_line_channels().await?;
        let mut out = Vec::with_capacity(channels.len());
        for channel in channels {
            out.push(self.line_channel_view(channel).await);
        }
        Ok(out)
    }

    pub async fn get_line_channel_view(&self, channel_id: &str) -> EngineResult<LineChannelView> {
        let channel = self.db().get_line_channel(channel_id).await?;
        Ok(self.line_channel_view(channel).await)
    }

    pub async fn update_line_channel(
        &self,
        channel_id: &str,
        mut req: UpdateLineChannelRequest,
    ) -> EngineResult<LineChannelView> {
        self.db().get_line_channel(channel_id).await?;
        let channel_secret = req.channel_secret.take();
        let access_token = req.channel_access_token.take();
        for secret in [channel_secret.as_ref(), access_token.as_ref()]
            .into_iter()
            .flatten()
        {
            let value = secret.expose_secret();
            if value.split_whitespace().count() == 0
                || value.chars().filter(|ch| !ch.is_whitespace()).count() < 6
                || value.len() > 16 * 1024
            {
                return Err(EngineError::InvalidState(
                    "LINE secret values must contain at least 6 non-whitespace characters and at most 16 KiB".into(),
                ));
            }
        }
        if let Some(token) = access_token.as_ref() {
            LineAccessToken::new(token.expose_secret()).map_err(|err| {
                EngineError::InvalidState(format!("LINE access token is invalid: {err}"))
            })?;
        }
        req.channel_secret = None;
        req.channel_access_token = None;

        // Validate secrets upfront above, then commit SQLite metadata BEFORE minting any
        // replacement vault handles. Because SQLite carries no secret columns, failed or
        // in-flight metadata updates never persist unpublished secrets into the vault index,
        // so neither empty-cache scans nor crash restarts can ever observe an uncommitted key.
        let channel = self.db().update_line_channel(channel_id, req).await?;

        let mut rotations = Vec::new();
        for (key, secret) in [
            (LINE_SECRET_CHANNEL_SECRET, channel_secret.as_ref()),
            (LINE_SECRET_ACCESS_TOKEN, access_token.as_ref()),
        ] {
            if let Some(secret) = secret {
                match self
                    .store_line_secret_replacement(channel_id, key, secret.expose_secret())
                    .await
                {
                    Ok(rotation) => rotations.push(rotation),
                    Err(err) => {
                        for rotation in rotations.iter().rev() {
                            self.rollback_line_secret_rotation(channel_id, rotation);
                        }
                        return Err(err);
                    }
                }
            }
        }
        for rotation in &rotations {
            self.commit_line_secret_rotation(channel_id, rotation);
        }
        Ok(self.line_channel_view(channel).await)
    }

    pub async fn delete_line_channel(&self, channel_id: &str) -> EngineResult<bool> {
        let ids = self.cached_line_secret_ids(channel_id);
        let deleted = self.db().delete_line_channel(channel_id).await?;
        if deleted {
            if let Some(id) = ids.channel_secret_id {
                let _ = self.vault().drop_secret(&id);
            }
            if let Some(id) = ids.access_token_id {
                let _ = self.vault().drop_secret(&id);
            }
            self.line_channel_secret_ids
                .write()
                .expect("line secret id lock")
                .remove(channel_id);
        }
        Ok(deleted)
    }

    // ------------------------- External groups and redacted history -------------------------

    pub async fn list_external_chat_groups(&self) -> EngineResult<Vec<ExternalChatGroupRecord>> {
        Ok(self.db().list_external_chat_groups().await?)
    }

    async fn external_chat_group_view(
        &self,
        group: ExternalChatGroupRecord,
    ) -> EngineResult<ExternalChatGroupView> {
        let allowed_agent_ids = self.db().list_external_group_agent_ids(&group.id).await?;
        let message_count = self
            .db()
            .count_external_messages_for_group(&group.id)
            .await?;
        Ok(ExternalChatGroupView::from_record(
            group,
            allowed_agent_ids,
            message_count,
        ))
    }

    pub async fn list_external_chat_groups_with_details(
        &self,
    ) -> EngineResult<Vec<ExternalChatGroupView>> {
        let groups = self.db().list_external_chat_groups().await?;
        let mut out = Vec::with_capacity(groups.len());
        for group in groups {
            out.push(self.external_chat_group_view(group).await?);
        }
        Ok(out)
    }

    pub async fn get_external_chat_group_with_details(
        &self,
        group_id: &str,
    ) -> EngineResult<ExternalChatGroupView> {
        let group = self.db().get_external_chat_group(group_id).await?;
        self.external_chat_group_view(group).await
    }

    pub async fn list_groups_bound_to_project(
        &self,
        project_id: &str,
    ) -> EngineResult<Vec<ExternalChatGroupView>> {
        let groups = self
            .db()
            .list_external_chat_groups_for_project(project_id)
            .await?;
        let mut out = Vec::with_capacity(groups.len());
        for group in groups {
            out.push(self.external_chat_group_view(group).await?);
        }
        Ok(out)
    }

    pub async fn list_threads_for_project(&self, project_id: &str) -> EngineResult<Vec<Thread>> {
        Ok(self.db().list_threads_for_project(project_id).await?)
    }

    pub async fn update_external_chat_group(
        &self,
        group_id: &str,
        req: UpdateExternalChatGroupRequest,
    ) -> EngineResult<ExternalChatGroupRecord> {
        Ok(self
            .db()
            .update_external_chat_group(
                group_id,
                UpdateExternalChatGroupInput {
                    title: req.title,
                    default_project_id: req.default_project_id,
                    multi_project: req.multi_project,
                    retention_days: req.retention_days,
                    allowed_agent_ids: req.allowed_agent_ids,
                },
            )
            .await?)
    }

    pub fn redact_external_messages(
        &self,
        messages: Vec<ExternalChatMessageRecord>,
    ) -> Vec<ExternalChatMessageRecord> {
        let redaction = self.redaction().clone();
        messages
            .into_iter()
            .map(|message| redacted_message(&redaction, message))
            .collect()
    }

    pub async fn list_external_group_messages(
        &self,
        group_id: &str,
        limit: i64,
        before_message_id: Option<&str>,
    ) -> EngineResult<Vec<ExternalChatMessageRecord>> {
        let messages = self
            .db()
            .list_recent_external_messages(group_id, limit, before_message_id)
            .await?;
        Ok(self.redact_external_messages(messages))
    }

    pub async fn search_external_group_messages(
        &self,
        group_id: &str,
        query: &str,
        sender: Option<&str>,
        limit: i64,
    ) -> EngineResult<Vec<ExternalChatMessageRecord>> {
        let messages = self
            .db()
            .search_external_messages_fts(group_id, query, sender, limit)
            .await?;
        Ok(self.redact_external_messages(messages))
    }

    pub async fn get_external_group_messages_around(
        &self,
        group_id: &str,
        message_id: &str,
        before: i64,
        after: i64,
    ) -> EngineResult<Vec<ExternalChatMessageRecord>> {
        let messages = self
            .db()
            .get_external_messages_around(group_id, message_id, before, after)
            .await?;
        Ok(self.redact_external_messages(messages))
    }

    pub async fn list_external_group_messages_for_agent(
        &self,
        group_id: &str,
        agent_id: &str,
        limit: i64,
        before_message_id: Option<&str>,
    ) -> EngineResult<Vec<ExternalChatMessageRecord>> {
        if !self
            .db()
            .agent_can_read_external_group(group_id, agent_id)
            .await?
        {
            return Err(EngineError::PermissionDenied(
                "agent is not authorized to read this external chat group".into(),
            ));
        }
        self.list_external_group_messages(group_id, limit, before_message_id)
            .await
    }

    // ------------------------- LINE client/secrets -------------------------

    fn line_messaging_client(&self) -> EngineResult<LineMessagingClient> {
        let base = std::env::var("OPENSUI_LINE_API_BASE_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| LINE_API_DEFAULT_BASE_URL.to_string());
        LineMessagingClient::new(&base).map_err(|err| {
            EngineError::InvalidState(format!("LINE messaging client configuration error: {err}"))
        })
    }

    async fn line_access_token(&self, channel_id: &str) -> EngineResult<Option<LineAccessToken>> {
        let Some(secret) = self.resolve_line_secret(channel_id, LINE_SECRET_ACCESS_TOKEN)? else {
            return Ok(None);
        };
        LineAccessToken::new(secret).map(Some).map_err(|err| {
            EngineError::InvalidState(format!("stored LINE access token is invalid: {err}"))
        })
    }

    async fn send_line_messages(
        &self,
        channel: &LineChannelRecord,
        external_chat_id: &str,
        reply_token: Option<&str>,
        messages: &[LineMessage],
        sender_agent: Option<&Agent>,
        group_id: Option<&str>,
    ) -> EngineResult<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let token = match self.line_access_token(&channel.id).await {
            Ok(Some(token)) => token,
            Ok(None) => {
                tracing::warn!(channel_id = %channel.id, "LINE access token missing; outbound message skipped");
                return Ok(());
            }
            Err(err) => {
                tracing::warn!(channel_id = %channel.id, error = %err, "LINE access token could not be resolved; outbound message skipped");
                return Ok(());
            }
        };
        let client = match self.line_messaging_client() {
            Ok(client) => client,
            Err(err) => {
                tracing::warn!(channel_id = %channel.id, error = %err, "LINE messaging client unavailable; outbound message skipped");
                return Ok(());
            }
        };
        let result = if let Some(reply_token) = reply_token.filter(|token| !token.trim().is_empty())
        {
            client.reply_messages(&token, reply_token, messages).await
        } else {
            client
                .push_messages(&token, external_chat_id, messages)
                .await
        };
        match result {
            Ok(response) => {
                if let Some(group_id) = group_id {
                    self.record_outbound_line_messages(
                        group_id,
                        sender_agent,
                        messages,
                        &response.sent_messages,
                    )
                    .await;
                }
                Ok(())
            }
            Err(err) => {
                tracing::warn!(channel_id = %channel.id, error = %err, "LINE outbound dispatch failed");
                Ok(())
            }
        }
    }

    async fn record_outbound_line_messages(
        &self,
        group_id: &str,
        sender_agent: Option<&Agent>,
        messages: &[LineMessage],
        sent: &[opensui_notify::line::LineSentMessage],
    ) {
        for (ix, message) in messages.iter().enumerate() {
            let external_id = sent
                .get(ix)
                .and_then(|sent| sent.id.clone())
                .unwrap_or_else(|| format!("outbound-{}", Uuid::new_v4().simple()));
            let (message_type, text, quote_token) = match message {
                LineMessage::Text {
                    text, quote_token, ..
                } => ("text".to_string(), Some(text.clone()), quote_token.clone()),
                LineMessage::Flex { alt_text, .. } => (
                    "flex".to_string(),
                    Some(alt_text.clone()),
                    sent.get(ix).and_then(|s| s.quote_token.clone()),
                ),
            };
            let safe_text = text.map(|text| self.redaction().redact_text(&text));
            let _ = self
                .db()
                .insert_external_chat_message_dedup(NewExternalChatMessage {
                    group_id: group_id.to_string(),
                    external_message_id: external_id,
                    sender_external_id: None,
                    sender_display_name: sender_agent.map(|agent| agent.name.clone()),
                    sender_agent_id: sender_agent.map(|agent| agent.id.clone()),
                    message_type,
                    content_text: safe_text,
                    quoted_message_id: None,
                    quote_token,
                    mentions: vec![],
                    created_at: Utc::now(),
                })
                .await;
        }
    }

    // ------------------------- LINE webhook ingestion -------------------------

    pub async fn ingest_line_webhook(
        self: &Arc<Self>,
        channel_id: &str,
        raw_body: &[u8],
        signature: &str,
    ) -> Result<LineWebhookIngestSummary, LineWebhookError> {
        let channel = match self.db().get_line_channel(channel_id).await {
            Ok(channel) => channel,
            Err(DbError::NotFound(_)) => {
                return Err(LineWebhookError::Unauthorized(
                    "unknown LINE channel".to_string(),
                ));
            }
            Err(err) => return Err(LineWebhookError::internal(err)),
        };
        if !channel.enabled {
            return Err(LineWebhookError::Unauthorized(
                "LINE channel is disabled".to_string(),
            ));
        }
        let secret = self
            .resolve_line_secret(channel_id, LINE_SECRET_CHANNEL_SECRET)
            .map_err(LineWebhookError::internal)?
            .ok_or_else(|| {
                LineWebhookError::Unauthorized(
                    "LINE channel signing secret is unavailable".to_string(),
                )
            })?;
        if !verify_line_signature(&secret, raw_body, signature) {
            return Err(LineWebhookError::Unauthorized(
                "invalid LINE webhook signature".to_string(),
            ));
        }
        let body: LineWebhookBody =
            serde_json::from_slice(raw_body).map_err(LineWebhookError::internal)?;
        let mut summary = LineWebhookIngestSummary::default();
        for event in body.events {
            let event_key = if event.webhook_event_id.trim().is_empty() {
                let serialized = serde_json::to_vec(&event).unwrap_or_default();
                format!("hash-{}", blake3::hash(&serialized).to_hex())
            } else {
                event.webhook_event_id.clone()
            };
            let first = self
                .db()
                .record_webhook_event_once(LINE_PLATFORM, &event_key, Some(channel_id))
                .await
                .map_err(LineWebhookError::internal)?;
            if !first {
                summary.duplicate_events += 1;
                continue;
            }
            summary.accepted_events += 1;
            let processing_result: Result<(), (EngineError, bool)> = async {
                match event.event_type {
                    LineWebhookEventType::Message => {
                        let outcome = self
                            .process_line_message_event(&channel, &event, &event_key)
                            .await?;
                        summary.stored_messages += usize::from(outcome.stored_message);
                        summary.routed_messages += usize::from(outcome.routed);
                        summary.actions_created += usize::from(outcome.action_created);
                        summary.threads_started += usize::from(outcome.thread_started);
                        if !outcome.routed && !outcome.action_created && !outcome.thread_started {
                            summary.ignored_events += 1;
                        }
                    }
                    LineWebhookEventType::Postback => {
                        let resolved = self
                            .process_line_postback_event(&channel, &event)
                            .await
                            .map_err(|err| (err, false))?;
                        summary.postbacks_resolved += usize::from(resolved);
                    }
                    LineWebhookEventType::Join | LineWebhookEventType::Follow => {
                        if let Some((external_id, chat_type)) = line_external_chat_id(&event) {
                            if self.line_group_allowed(&channel, &external_id, chat_type) {
                                let existed = self
                                    .db()
                                    .get_external_chat_group_by_external_id(
                                        LINE_PLATFORM,
                                        &external_id,
                                    )
                                    .await
                                    .map_err(|err| (EngineError::Db(err), false))?
                                    .is_some();
                                let group = self
                                    .db()
                                    .upsert_external_chat_group(UpsertExternalChatGroupInput {
                                        platform: LINE_PLATFORM.to_string(),
                                        external_group_id: external_id,
                                        chat_type: chat_type.to_string(),
                                        title: None,
                                        default_project_id: None,
                                        multi_project: chat_type != "user",
                                        retention_days: 90,
                                    })
                                    .await
                                    .map_err(|err| (EngineError::Db(err), false))?;
                                if !existed {
                                    self.grant_channel_agents_group_access(&channel, &group.id)
                                        .await
                                        .map_err(|err| (err, false))?;
                                }
                            }
                        }
                        summary.ignored_events += 1;
                    }
                    _ => summary.ignored_events += 1,
                }
                Ok(())
            }
            .await;
            if let Err((err, atomic_rollback_attempted)) = processing_result {
                if !atomic_rollback_attempted {
                    if let Err(rollback_err) = self
                        .db()
                        .delete_webhook_event_record(LINE_PLATFORM, &event_key)
                        .await
                    {
                        tracing::warn!(error = %rollback_err, webhook_event_id = %event_key, "failed to reopen webhook event after processing error");
                    }
                }
                return Err(LineWebhookError::internal(err));
            }
        }
        Ok(summary)
    }

    fn line_group_allowed(
        &self,
        channel: &LineChannelRecord,
        external_id: &str,
        chat_type: &str,
    ) -> bool {
        chat_type == "user"
            || channel.allowed_group_ids.is_empty()
            || channel
                .allowed_group_ids
                .iter()
                .any(|allowed| allowed == external_id)
    }

    async fn channel_agent_bindings(
        &self,
        channel: &LineChannelRecord,
    ) -> EngineResult<Vec<AgentAliasBinding>> {
        let mut agents = Vec::new();
        match channel.routing_mode {
            LineRoutingMode::Dedicated => {
                if let Some(agent_id) = channel.agent_id.as_deref() {
                    agents.push(self.db().get_agent(agent_id).await?);
                } else {
                    agents = self.db().list_agents().await?;
                }
            }
            LineRoutingMode::GroupHub => {
                agents = self.db().list_agents().await?;
            }
        }
        let mut bindings = Vec::new();
        for agent in agents {
            let mut aliases = vec![agent.name.clone(), format!("@{}", agent.name)];
            if let Some(compact) = agent.name.split_whitespace().next() {
                aliases.push(compact.to_string());
                aliases.push(format!("@{compact}"));
            }
            if channel.routing_mode == LineRoutingMode::Dedicated
                && Some(agent.id.as_str()) == channel.agent_id.as_deref()
            {
                aliases.extend(channel.mention_aliases.clone());
            }
            aliases.sort();
            aliases.dedup();
            bindings.push(AgentAliasBinding {
                agent_id: agent.id,
                display_name: agent.name,
                aliases,
            });
        }
        Ok(bindings)
    }

    async fn grant_channel_agents_group_access(
        &self,
        channel: &LineChannelRecord,
        group_id: &str,
    ) -> EngineResult<()> {
        let agent_ids = match channel.routing_mode {
            LineRoutingMode::Dedicated => channel.agent_id.clone().into_iter().collect::<Vec<_>>(),
            LineRoutingMode::GroupHub => self
                .db()
                .list_agents()
                .await?
                .into_iter()
                .map(|agent| agent.id)
                .collect(),
        };
        if !agent_ids.is_empty() {
            self.db()
                .set_external_group_agent_access(group_id, &agent_ids)
                .await?;
        }
        Ok(())
    }

    async fn process_line_message_event(
        self: &Arc<Self>,
        channel: &LineChannelRecord,
        event: &LineWebhookEvent,
        event_key: &str,
    ) -> Result<LineMessageOutcome, (EngineError, bool)> {
        let mut outcome = LineMessageOutcome::default();
        let Some(message) = event.message.as_ref() else {
            return Ok(outcome);
        };
        let Some((external_chat_id, chat_type)) = line_external_chat_id(event) else {
            return Ok(outcome);
        };
        if !self.line_group_allowed(channel, &external_chat_id, chat_type) {
            return Ok(outcome);
        }
        let existed = self
            .db()
            .get_external_chat_group_by_external_id(LINE_PLATFORM, &external_chat_id)
            .await
            .map_err(|err| (EngineError::Db(err), false))?
            .is_some();
        let group = self
            .db()
            .upsert_external_chat_group(UpsertExternalChatGroupInput {
                platform: LINE_PLATFORM.to_string(),
                external_group_id: external_chat_id.clone(),
                chat_type: chat_type.to_string(),
                title: None,
                default_project_id: None,
                multi_project: chat_type != "user",
                retention_days: 90,
            })
            .await
            .map_err(|err| (EngineError::Db(err), false))?;
        if !existed {
            self.grant_channel_agents_group_access(channel, &group.id)
                .await
                .map_err(|err| (err, false))?;
        }

        let raw_text = message.text.clone().unwrap_or_default();
        let safe_text = self.redaction().redact_text(&raw_text);
        let mentions = message
            .mention
            .as_ref()
            .map(|mention| {
                mention
                    .mentionees
                    .iter()
                    .filter_map(|mentionee| mentionee.user_id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let sender_external_id = event
            .source
            .as_ref()
            .and_then(|source| source.user_id.clone());
        let inserted = self
            .db()
            .insert_external_chat_message_dedup(NewExternalChatMessage {
                group_id: group.id.clone(),
                external_message_id: message.id.clone(),
                sender_external_id: sender_external_id.clone(),
                sender_display_name: None,
                sender_agent_id: None,
                message_type: message.message_type.clone(),
                content_text: (!safe_text.trim().is_empty()).then_some(safe_text.clone()),
                quoted_message_id: message.quoted_message_id.clone(),
                quote_token: message.quote_token.clone(),
                mentions,
                created_at: line_event_time(event.timestamp),
            })
            .await
            .map_err(|err| (EngineError::Db(err), false))?;
        outcome.stored_message = inserted;
        if !inserted {
            // LINE redelivers webhooks and large deployments may connect more than one OA channel
            // to overlapping chats. Message identity is the execution fence: a duplicate delivery
            // may update bookkeeping above, but it must never route a second agent turn/action.
            return Ok(outcome);
        }
        let processing_result = self
            .process_inserted_line_message_event(
                channel,
                event,
                message,
                &group,
                &external_chat_id,
                sender_external_id,
                outcome,
            )
            .await;
        match processing_result {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                // Atomically compensate BOTH the newly inserted canonical message and the
                // webhook delivery claim in one BEGIN IMMEDIATE transaction. If that atomic
                // rollback fails, return `atomic_rollback_attempted = true` so the caller
                // never deletes the webhook claim without also removing the message row.
                if let Err(delete_err) = self
                    .db()
                    .delete_external_chat_message_and_webhook_event_tx(
                        LINE_PLATFORM,
                        event_key,
                        &group.id,
                        &message.id,
                    )
                    .await
                {
                    tracing::warn!(
                        group_id = %group.id,
                        external_message_id = %message.id,
                        webhook_event_id = %event_key,
                        error = %delete_err,
                        "failed to atomically compensate LINE message and webhook claim after routing failure"
                    );
                }
                Err((err, true))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_inserted_line_message_event(
        self: &Arc<Self>,
        channel: &LineChannelRecord,
        event: &LineWebhookEvent,
        message: &LineEventMessage,
        group: &ExternalChatGroupRecord,
        external_chat_id: &str,
        sender_external_id: Option<String>,
        mut outcome: LineMessageOutcome,
    ) -> EngineResult<LineMessageOutcome> {
        let Some(sender_external_id) = sender_external_id else {
            // A message may be archived without a user identity, but it must never create a
            // requester-linked approval. Fabricating a sentinel identity would let a later
            // identity-less postback satisfy RequesterOrAllowed authorization.
            return Ok(outcome);
        };

        let quoted_sender_agent_id =
            if let Some(quoted_external_id) = message.quoted_message_id.as_deref() {
                self.db()
                    .find_external_message_by_external_id(&group.id, quoted_external_id)
                    .await?
                    .and_then(|quoted| quoted.sender_agent_id)
            } else {
                None
            };
        let bindings = self.channel_agent_bindings(channel).await?;
        let decision = opensui_notify::line::resolve_line_message_route(LineRouteContext {
            mode: line_mode(channel.routing_mode),
            event,
            agent_aliases: &bindings,
            bot_user_id: channel.bot_user_id.as_deref(),
            dedicated_agent_id: channel.agent_id.as_deref(),
            default_agent_id: channel.agent_id.as_deref(),
            quoted_sender_agent_id: quoted_sender_agent_id.as_deref(),
        });
        let (agent_id, cleaned_prompt) = match decision {
            LineRouteDecision::Ignore => return Ok(outcome),
            LineRouteDecision::RouteToAgent {
                agent_id,
                cleaned_prompt,
                ..
            } => (agent_id, cleaned_prompt),
            LineRouteDecision::NeedsAgentSelection {
                candidates,
                cleaned_prompt,
            } => {
                if let Some(default_agent) = channel
                    .agent_id
                    .as_deref()
                    .filter(|default| candidates.iter().any(|candidate| candidate == default))
                {
                    (default_agent.to_string(), cleaned_prompt)
                } else {
                    let text = LineMessage::text(
                        "💧 น้องหยดน้ำยังไม่แน่ใจว่าต้องการ agent ตัวไหน กรุณาเมนชั่นชื่อ agent ให้ชัดเจนค่ะ",
                        None,
                    );
                    if let Err(err) = self
                        .send_line_messages(
                            channel,
                            external_chat_id,
                            event.reply_token.as_deref(),
                            &[text],
                            None,
                            Some(&group.id),
                        )
                        .await
                    {
                        tracing::warn!(channel_id = %channel.id, error = %err, "failed to send LINE agent-selection hint");
                    }
                    return Ok(outcome);
                }
            }
        };
        outcome.routed = true;
        let agent = self.db().get_agent(&agent_id).await?;
        let projects = self.db().list_projects_for_agent(&agent_id).await?;
        let recent = self
            .list_external_group_messages(&group.id, 10, None)
            .await
            .unwrap_or_default();
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: &cleaned_prompt,
            recent_messages: &recent,
            projects: &projects,
            default_project_id: group.default_project_id.as_deref(),
            multi_project: group.multi_project,
        });
        let effective_mode = match resolution
            .selected_project_id
            .as_deref()
            .and_then(|id| projects.iter().find(|project| project.id == id))
        {
            Some(project) => stricter_confirmation_mode(
                project.start_confirmation_mode,
                channel.default_confirmation_mode,
            ),
            None => channel.default_confirmation_mode,
        };
        match (
            resolution.level,
            effective_mode,
            resolution.selected_project_id.clone(),
        ) {
            (
                ProjectConfidenceLevel::High,
                ProjectStartConfirmationMode::AlwaysConfirm,
                Some(project_id),
            ) => {
                // Perform all fallible DB reads BEFORE committing the durable action+attention
                // transaction so no post-commit DB read can fail and trigger duplicate retries.
                let project = self.db().get_project(&project_id).await?;
                let action = self
                    .create_pending_project_action(
                        channel,
                        group,
                        &agent,
                        &sender_external_id,
                        CONFIRM_PROJECT_START_ACTION,
                        &cleaned_prompt,
                        vec![project.id.clone()],
                        message.quote_token.clone(),
                    )
                    .await?;
                outcome.action_created = true;
                match build_project_confirm_flex(&LineProjectConfirmFlexInput {
                    action_id: action.id.clone(),
                    agent_name: agent.name.clone(),
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    repo_path: project
                        .repo_path
                        .clone()
                        .unwrap_or_else(|| "(no repository)".to_string()),
                    task_summary: cleaned_prompt.clone(),
                    sender: sender_override_for(channel, Some(&agent)),
                }) {
                    Ok(card) => {
                        if let Err(err) = self
                            .send_line_messages(
                                channel,
                                external_chat_id,
                                event.reply_token.as_deref(),
                                &[card],
                                Some(&agent),
                                Some(&group.id),
                            )
                            .await
                        {
                            tracing::warn!(action_id = %action.id, error = %err, "failed to deliver LINE confirm card after durable action commit");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(action_id = %action.id, error = %err, "failed to build LINE confirm card after durable action commit");
                    }
                }
            }
            (ProjectConfidenceLevel::High, _, Some(project_id)) => {
                self.start_project_bound_thread(
                    channel,
                    group,
                    &agent,
                    &project_id,
                    &cleaned_prompt,
                    &sender_external_id,
                    None,
                    message.quote_token.as_deref(),
                )
                .await?;
                outcome.thread_started = true;
            }
            _ => {
                let candidate_ids = resolution
                    .candidates
                    .iter()
                    .map(|candidate| candidate.project_id.clone())
                    .collect::<Vec<_>>();
                if candidate_ids.is_empty() {
                    // Even with zero assigned projects, the operator needs a durable Needs You
                    // trail instead of a vanished chat message. It cannot be approved until the
                    // roster is fixed, but it can be reviewed/rejected centrally.
                    let action = self
                        .create_pending_project_action(
                            channel,
                            group,
                            &agent,
                            &sender_external_id,
                            PICK_PROJECT_ACTION,
                            &cleaned_prompt,
                            Vec::new(),
                            message.quote_token.clone(),
                        )
                        .await?;
                    outcome.action_created = true;
                    let text = LineMessage::text(
                        "💧 ยังไม่มีโปรเจกต์ที่ assign ให้ agent นี้ กรุณาสร้างและ assign โปรเจกต์ใน OpenSUI ก่อนค่ะ",
                        None,
                    );
                    if let Err(err) = self
                        .send_line_messages(
                            channel,
                            external_chat_id,
                            event.reply_token.as_deref(),
                            &[text],
                            Some(&agent),
                            Some(&group.id),
                        )
                        .await
                    {
                        tracing::warn!(action_id = %action.id, error = %err, "failed to deliver LINE empty-roster notice after durable action commit");
                    }
                    return Ok(outcome);
                }
                let action = self
                    .create_pending_project_action(
                        channel,
                        group,
                        &agent,
                        &sender_external_id,
                        PICK_PROJECT_ACTION,
                        &cleaned_prompt,
                        candidate_ids,
                        message.quote_token.clone(),
                    )
                    .await?;
                outcome.action_created = true;
                match self
                    .build_project_picker_card(
                        &action,
                        &agent,
                        &cleaned_prompt,
                        resolution.candidates,
                        channel,
                    )
                    .await
                {
                    Ok(card) => {
                        if let Err(err) = self
                            .send_line_messages(
                                channel,
                                external_chat_id,
                                event.reply_token.as_deref(),
                                &[card],
                                Some(&agent),
                                Some(&group.id),
                            )
                            .await
                        {
                            tracing::warn!(action_id = %action.id, error = %err, "failed to deliver LINE project picker card after durable action commit");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(action_id = %action.id, error = %err, "failed to build LINE project picker card after durable action commit");
                    }
                }
            }
        }
        Ok(outcome)
    }

    async fn build_project_picker_card(
        &self,
        action: &PendingChannelActionRecord,
        agent: &Agent,
        task_summary: &str,
        candidates: Vec<ProjectResolutionCandidate>,
        channel: &LineChannelRecord,
    ) -> EngineResult<LineMessage> {
        let mut line_candidates = Vec::new();
        for candidate in candidates.into_iter().take(10) {
            line_candidates.push(LineProjectCandidate {
                project_id: candidate.project_id,
                name: candidate.project_name,
                repo_path: candidate
                    .repo_path
                    .unwrap_or_else(|| "(no repository)".to_string()),
                confidence_percent: Some(candidate.score.min(100) as u8),
            });
        }
        build_project_picker_flex(&LineProjectPickerFlexInput {
            action_id: action.id.clone(),
            agent_name: agent.name.clone(),
            task_summary: task_summary.to_string(),
            candidates: line_candidates,
            sender: sender_override_for(channel, Some(agent)),
        })
        .map_err(|err| EngineError::InvalidState(format!("cannot build LINE picker card: {err}")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_pending_project_action(
        &self,
        channel: &LineChannelRecord,
        group: &ExternalChatGroupRecord,
        agent: &Agent,
        requester_external_id: &str,
        kind: &str,
        task_prompt: &str,
        candidate_project_ids: Vec<String>,
        quote_token: Option<String>,
    ) -> EngineResult<PendingChannelActionRecord> {
        let safe_prompt = self.redaction().redact_text(task_prompt);
        let mut candidate_names = Vec::new();
        for project_id in &candidate_project_ids {
            if let Ok(project) = self.db().get_project(project_id).await {
                candidate_names.push(format!("{} ({})", project.name, project.slug));
            }
        }
        let title = if kind == CONFIRM_PROJECT_START_ACTION {
            "Confirm LINE project start"
        } else {
            "Choose LINE project"
        };
        let summary = if candidate_names.is_empty() {
            safe_prompt.clone()
        } else {
            format!("{safe_prompt}\nCandidates: {}", candidate_names.join(", "))
        };
        let created = self
            .db()
            .create_pending_channel_action_with_attention_tx(
                NewPendingChannelAction {
                    platform: LINE_PLATFORM.to_string(),
                    channel_id: Some(channel.id.clone()),
                    group_id: Some(group.id.clone()),
                    external_chat_id: Some(group.external_group_id.clone()),
                    agent_id: Some(agent.id.clone()),
                    requester_external_id: requester_external_id.to_string(),
                    kind: kind.to_string(),
                    task_prompt: safe_prompt,
                    candidate_project_ids,
                    attention_item_id: None,
                    quote_token,
                    expires_at: Some(Utc::now() + Duration::hours(24)),
                },
                NewAttentionItemTx {
                    agent_id: agent.id.clone(),
                    thread_id: None,
                    delegated_task_id: None,
                    kind: AttentionKind::ArchitectureQuestion,
                    title: title.to_string(),
                    summary,
                    options: candidate_names,
                },
            )
            .await?;
        let attention = created.attention;
        let action = created.action;
        self.emit_ws(WsServerEvent::AttentionRaised {
            item: attention.clone(),
        });
        self.queue_attention_notifications(&attention).await;
        Ok(action)
    }

    fn new_project_bound_thread_input(
        &self,
        agent: &Agent,
        project: &ProjectRecord,
        title: String,
        lineage_event_type: &str,
        lineage_event_payload: Value,
    ) -> NewProjectBoundThreadTx {
        let profile = match agent.execution_role {
            ExecutionRole::Orchestrator => RuntimeInstructionsProfile::Orchestrator,
            ExecutionRole::Specialist => RuntimeInstructionsProfile::Worker,
        };
        NewProjectBoundThreadTx {
            agent_id: agent.id.clone(),
            project_id: project.id.clone(),
            title,
            runtime_instructions_profile: profile,
            permission_ceiling: agent.access_policy,
            provider: agent.primary_provider.clone(),
            model: agent.primary_model.clone(),
            reasoning_effort: agent.reasoning_effort.clone(),
            repo_path: project.repo_path.clone(),
            lineage_event_type: lineage_event_type.to_string(),
            lineage_event_payload,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_line_project_thread_plan(
        &self,
        channel: &LineChannelRecord,
        group: &ExternalChatGroupRecord,
        agent: &Agent,
        project: &ProjectRecord,
        task_prompt: &str,
        requester_external_id: &str,
        action_id: Option<&str>,
        quote_token: Option<&str>,
    ) -> EngineResult<(NewProjectBoundThreadTx, String)> {
        let title = format!("LINE: {}", compact_title(task_prompt));
        let recent = self
            .list_external_group_messages(&group.id, 10, None)
            .await
            .unwrap_or_default();
        let context_lines = recent
            .iter()
            .rev()
            .take(10)
            .rev()
            .map(|message| {
                format!(
                    "- [{}] {}: {}",
                    message.created_at.to_rfc3339(),
                    message
                        .sender_display_name
                        .clone()
                        .or(message.sender_external_id.clone())
                        .unwrap_or_else(|| "unknown".into()),
                    message
                        .content_text
                        .clone()
                        .unwrap_or_else(|| format!("<{}>", message.message_type))
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = format!(
            "[OpenSUI LINE control plane]\nProject '{}' ({}) is confirmed for this work. Repository: {}. Work only in this project/repository unless the human explicitly redirects you.\nExternal chat group_id: {}. You may use the channel_history_recent, channel_history_search, and channel_history_around MCP tools for this group when more context is needed.\nRecent redacted group context:\n{}\n\nTask from LINE:\n{}",
            project.name,
            project.slug,
            project.repo_path.clone().unwrap_or_else(|| "(not configured)".into()),
            group.id,
            if context_lines.is_empty() { "(no prior context)".to_string() } else { context_lines },
            self.redaction().redact_text(task_prompt),
        );
        let input = self.new_project_bound_thread_input(
            agent,
            project,
            title,
            LINE_THREAD_BOUND_EVENT,
            json!({
                "channel_id": channel.id,
                "group_id": group.id,
                "external_chat_id": group.external_group_id,
                "agent_id": agent.id,
                "project_id": project.id,
                "requester_external_id": requester_external_id,
                "action_id": action_id,
                "quote_token": quote_token,
            }),
        );
        Ok((input, prompt))
    }

    fn build_standalone_project_thread_plan(
        &self,
        agent: &Agent,
        project: &ProjectRecord,
        task_prompt: &str,
        requester_external_id: &str,
        action_id: Option<&str>,
    ) -> (NewProjectBoundThreadTx, String) {
        let title = format!("Project: {}", compact_title(task_prompt));
        let prompt = format!(
            "[OpenSUI project control plane]\nProject '{}' ({}) is confirmed for this work. Repository: {}. Work only in this project/repository unless the human explicitly redirects you.\n\nConfirmed task:\n{}",
            project.name,
            project.slug,
            project.repo_path.clone().unwrap_or_else(|| "(not configured)".into()),
            self.redaction().redact_text(task_prompt),
        );
        let input = self.new_project_bound_thread_input(
            agent,
            project,
            title,
            "project.confirmation_bound",
            json!({
                "agent_id": agent.id,
                "project_id": project.id,
                "requester_external_id": requester_external_id,
                "action_id": action_id,
            }),
        );
        (input, prompt)
    }

    fn spawn_project_bound_turn(self: &Arc<Self>, thread_id: &str, prompt: String) {
        let engine = Arc::clone(self);
        let thread_id = thread_id.to_string();
        tokio::spawn(async move {
            if let Err(err) = engine
                .execute_turn(&thread_id, &prompt, CreatedBy::System, false)
                .await
            {
                tracing::warn!(thread_id = %thread_id, error = %err, "project-bound agent turn failed");
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_project_bound_thread(
        self: &Arc<Self>,
        channel: &LineChannelRecord,
        group: &ExternalChatGroupRecord,
        agent: &Agent,
        project_id: &str,
        task_prompt: &str,
        requester_external_id: &str,
        action_id: Option<&str>,
        quote_token: Option<&str>,
    ) -> EngineResult<Thread> {
        let project = self.db().get_project(project_id).await?;
        let (input, prompt) = self
            .build_line_project_thread_plan(
                channel,
                group,
                agent,
                &project,
                task_prompt,
                requester_external_id,
                action_id,
                quote_token,
            )
            .await?;
        let thread = self.db().create_project_bound_thread_tx(input).await?;
        self.spawn_project_bound_turn(&thread.id, prompt);
        Ok(thread)
    }

    // ------------------------- Postbacks and shared resolution -------------------------

    async fn process_line_postback_event(
        self: &Arc<Self>,
        channel: &LineChannelRecord,
        event: &LineWebhookEvent,
    ) -> EngineResult<bool> {
        let Some(postback) = event.postback.as_ref() else {
            return Ok(false);
        };
        let Some((external_chat_id, chat_type)) = line_external_chat_id(event) else {
            return Ok(false);
        };
        if !self.line_group_allowed(channel, &external_chat_id, chat_type) {
            return Ok(false);
        }
        let actor_external_id = event
            .source
            .as_ref()
            .and_then(|source| source.user_id.clone());
        let Ok(postback_action) = LinePostbackAction::decode(&postback.data) else {
            let text = LineMessage::text("💧 ปุ่มนี้หมดอายุหรือข้อมูลไม่ถูกต้องแล้วค่ะ", None);
            self.send_line_messages(
                channel,
                &external_chat_id,
                event.reply_token.as_deref(),
                &[text],
                None,
                None,
            )
            .await?;
            return Ok(false);
        };
        let action = match self
            .db()
            .get_pending_channel_action(&postback_action.action_id)
            .await
        {
            Ok(action) => action,
            Err(_) => {
                let text = LineMessage::text("💧 ไม่พบคำขอนี้แล้วค่ะ อาจถูกจัดการไปก่อนหน้านี้", None);
                self.send_line_messages(
                    channel,
                    &external_chat_id,
                    event.reply_token.as_deref(),
                    &[text],
                    None,
                    None,
                )
                .await?;
                return Ok(false);
            }
        };
        if action.channel_id.as_deref() != Some(channel.id.as_str()) {
            return Ok(false);
        }
        if let Some(group_id) = action.group_id.as_deref() {
            let same_chat = self
                .db()
                .get_external_chat_group(group_id)
                .await
                .map(|group| group.external_group_id == external_chat_id)
                .unwrap_or(false);
            if !same_chat {
                return Ok(false);
            }
        }
        if !postback_choice_allowed(&action.kind, postback_action.choice) {
            let text = LineMessage::text(
                "💧 ปุ่มนี้ไม่ตรงกับประเภทคำขอแล้วค่ะ กรุณาใช้การ์ดล่าสุดหรือจัดการใน OpenSUI",
                None,
            );
            self.send_line_messages(
                channel,
                &external_chat_id,
                event.reply_token.as_deref(),
                &[text],
                None,
                action.group_id.as_deref(),
            )
            .await?;
            return Ok(false);
        }
        if !self.line_actor_may_resolve(channel, &action, actor_external_id.as_deref()) {
            let text = LineMessage::text("🙏 ขออภัย ปุ่มอนุมัตินี้สำหรับเจ้าของหรือผู้ที่ได้รับอนุญาตเท่านั้นค่ะ", None);
            self.send_line_messages(
                channel,
                &external_chat_id,
                event.reply_token.as_deref(),
                &[text],
                None,
                action.group_id.as_deref(),
            )
            .await?;
            return Ok(false);
        }
        let Some(actor_external_id) = actor_external_id else {
            return Ok(false);
        };
        let group = match action.group_id.as_deref() {
            Some(group_id) => self.db().get_external_chat_group(group_id).await.ok(),
            None => None,
        };
        let agent = match action.agent_id.as_deref() {
            Some(agent_id) => self.db().get_agent(agent_id).await.ok(),
            None => None,
        };
        match postback_action.choice {
            LinePostbackChoice::SwitchProject | LinePostbackChoice::LoadMoreHistory => {
                if action.status != PendingChannelActionStatus::Pending {
                    let text = LineMessage::text("💧 คำขอนี้ถูกจัดการเรียบร้อยแล้วค่ะ", None);
                    self.send_line_messages(
                        channel,
                        &external_chat_id,
                        event.reply_token.as_deref(),
                        &[text],
                        agent.as_ref(),
                        action.group_id.as_deref(),
                    )
                    .await?;
                    return Ok(false);
                }
                let (Some(group), Some(agent)) = (group, agent) else {
                    return Ok(false);
                };
                let depth = if postback_action.choice == LinePostbackChoice::LoadMoreHistory {
                    50
                } else {
                    10
                };
                let recent = self
                    .list_external_group_messages(&group.id, depth, None)
                    .await
                    .unwrap_or_default();
                let projects = self.db().list_projects_for_agent(&agent.id).await?;
                if postback_action.choice == LinePostbackChoice::SwitchProject {
                    let all_candidate_ids = projects
                        .iter()
                        .map(|project| project.id.clone())
                        .collect::<Vec<_>>();
                    sqlx::query(
                        "UPDATE pending_channel_actions SET candidate_project_ids_json = ? WHERE id = ? AND status = 'PENDING'",
                    )
                    .bind(serde_json::to_string(&all_candidate_ids)?)
                    .bind(&action.id)
                    .execute(self.db().pool())
                    .await?;
                }
                let resolution = resolve_project_confidence(ProjectConfidenceInput {
                    prompt: &action.task_prompt,
                    recent_messages: &recent,
                    projects: &projects,
                    default_project_id: group.default_project_id.as_deref(),
                    multi_project: group.multi_project,
                });
                let candidates = if resolution.candidates.is_empty() {
                    projects
                        .iter()
                        .filter(|project| {
                            action
                                .candidate_project_ids
                                .iter()
                                .any(|id| id == &project.id)
                        })
                        .map(|project| ProjectResolutionCandidate {
                            project_id: project.id.clone(),
                            project_name: project.name.clone(),
                            slug: project.slug.clone(),
                            repo_path: project.repo_path.clone(),
                            score: 0,
                            reason: "assigned project".into(),
                        })
                        .collect()
                } else {
                    resolution.candidates
                };
                let card = self
                    .build_project_picker_card(
                        &action,
                        &agent,
                        &action.task_prompt,
                        candidates,
                        channel,
                    )
                    .await?;
                self.send_line_messages(
                    channel,
                    &external_chat_id,
                    event.reply_token.as_deref(),
                    &[card],
                    Some(&agent),
                    Some(&group.id),
                )
                .await?;
                Ok(false)
            }
            LinePostbackChoice::Approve | LinePostbackChoice::Pick | LinePostbackChoice::Reject => {
                let decision = if postback_action.choice == LinePostbackChoice::Reject {
                    "reject"
                } else {
                    "approve"
                };
                let outcome = self
                    .resolve_channel_action_internal(
                        &postback_action.action_id,
                        decision,
                        postback_action.project_id.as_deref(),
                        &actor_external_id,
                    )
                    .await?;
                Ok(!outcome.already_resolved)
            }
        }
    }

    fn line_actor_may_resolve(
        &self,
        channel: &LineChannelRecord,
        action: &PendingChannelActionRecord,
        actor_external_id: Option<&str>,
    ) -> bool {
        let Some(actor_external_id) = actor_external_id else {
            return false;
        };
        let owner_or_allowed = channel
            .owner_user_ids
            .iter()
            .any(|id| id == actor_external_id)
            || channel
                .allowed_approver_user_ids
                .iter()
                .any(|id| id == actor_external_id);
        owner_or_allowed
            || (channel.approval_actor_policy == ApprovalActorPolicy::RequesterOrAllowed
                && action.requester_external_id == actor_external_id)
    }

    pub async fn resolve_channel_action_operator(
        self: &Arc<Self>,
        action_id: &str,
        decision: &str,
        selected_project_id: Option<&str>,
    ) -> EngineResult<ChannelActionResolutionOutcome> {
        self.resolve_channel_action_internal(
            action_id,
            decision,
            selected_project_id,
            "opensui-owner",
        )
        .await
    }

    /// Unified Needs You -> pending-channel-action resolution path. Both operator surfaces must
    /// enter through this method (or through the action-id wrapper above) so exactly one winner
    /// can consume the durable action and close its linked attention item.
    pub async fn resolve_attention_item_unified(
        self: &Arc<Self>,
        attention_id: &str,
        decision: &str,
        selected_project_id: Option<&str>,
        actor: &str,
    ) -> EngineResult<ChannelActionResolutionOutcome> {
        self.resolve_linked_channel_action_for_attention(
            attention_id,
            decision,
            selected_project_id,
            actor,
        )
        .await
    }

    pub async fn resolve_linked_channel_action_for_attention(
        self: &Arc<Self>,
        attention_id: &str,
        decision: &str,
        selected_project_id: Option<&str>,
        actor: &str,
    ) -> EngineResult<ChannelActionResolutionOutcome> {
        let action = self
            .db()
            .get_pending_channel_action_by_attention_item(attention_id)
            .await?
            .ok_or_else(|| {
                EngineError::InvalidState(format!(
                    "attention item {attention_id} has no linked channel action"
                ))
            })?;
        self.resolve_channel_action_internal(&action.id, decision, selected_project_id, actor)
            .await
    }

    async fn resolve_channel_action_internal(
        self: &Arc<Self>,
        action_id: &str,
        decision: &str,
        selected_project_id: Option<&str>,
        resolved_by: &str,
    ) -> EngineResult<ChannelActionResolutionOutcome> {
        let status = action_status_from_decision(decision)?;
        let existing = self.db().get_pending_channel_action(action_id).await?;
        let pending = existing.status == PendingChannelActionStatus::Pending;

        // Validate all approval dependencies and build the complete durable thread plan BEFORE
        // the single-winner transaction. The transaction itself performs only SQLite writes;
        // the provider turn and LINE notification are kicked exclusively after its commit.
        let mut atomic_selected_project_id = None;
        let mut new_thread = None;
        let mut turn_prompt = None;
        if pending && status == PendingChannelActionStatus::Approved {
            if existing.kind == PICK_PROJECT_ACTION
                && selected_project_id.is_none()
                && existing.candidate_project_ids.len() != 1
            {
                return Err(EngineError::InvalidState(
                    "project picker approval requires an explicit selected_project_id".into(),
                ));
            }
            let project_id = selected_project_id
                .map(str::to_string)
                .or_else(|| existing.candidate_project_ids.first().cloned())
                .ok_or_else(|| {
                    EngineError::InvalidState(
                        "approved channel action has no project candidate".into(),
                    )
                })?;
            if !existing.candidate_project_ids.is_empty()
                && !existing
                    .candidate_project_ids
                    .iter()
                    .any(|candidate| candidate == &project_id)
            {
                return Err(EngineError::PermissionDenied(
                    "selected project is not one of the action's candidates".into(),
                ));
            }
            let Some(agent_id) = existing.agent_id.as_deref() else {
                return Err(EngineError::InvalidState(
                    "approved channel action is missing agent linkage".into(),
                ));
            };
            let agent = self.db().get_agent(agent_id).await?;
            let project = self.db().get_project(&project_id).await?;
            if let Some(repo_path) = project.repo_path.as_deref() {
                if repo_path.trim().is_empty() || !std::path::Path::new(repo_path).is_dir() {
                    return Err(EngineError::InvalidState(
                        "approved channel action project repository path is unavailable".into(),
                    ));
                }
            }
            let channel = match existing.channel_id.as_deref() {
                Some(channel_id) => Some(self.db().get_line_channel(channel_id).await?),
                None => None,
            };
            let group = match existing.group_id.as_deref() {
                Some(group_id) => Some(self.db().get_external_chat_group(group_id).await?),
                None => None,
            };
            if channel.is_some() != group.is_some() {
                return Err(EngineError::InvalidState(
                    "approved channel action has partial LINE linkage".into(),
                ));
            }

            let (thread_input, prompt) = if let (Some(channel), Some(group)) = (channel, group) {
                self.build_line_project_thread_plan(
                    &channel,
                    &group,
                    &agent,
                    &project,
                    &existing.task_prompt,
                    &existing.requester_external_id,
                    Some(&existing.id),
                    existing.quote_token.as_deref(),
                )
                .await?
            } else {
                self.build_standalone_project_thread_plan(
                    &agent,
                    &project,
                    &existing.task_prompt,
                    &existing.requester_external_id,
                    Some(&existing.id),
                )
            };
            atomic_selected_project_id = Some(project_id);
            new_thread = Some(thread_input);
            turn_prompt = Some(prompt);
        }

        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let (resolution, closed) = if pending {
            self.db()
                .resolve_pending_channel_action_in_transaction(
                    &mut tx,
                    action_id,
                    status,
                    atomic_selected_project_id.as_deref(),
                    resolved_by,
                    Utc::now(),
                    new_thread,
                )
                .await?
        } else {
            let (current, item) = self
                .db()
                .reconcile_resolved_channel_action_attention_in_transaction(&mut tx, action_id)
                .await?;
            (
                ResolvePendingChannelActionTxOutcome::AlreadyResolved(Box::new(current)),
                item,
            )
        };
        if let Some(item) = closed {
            self.commit_attention_answer(tx, &item).await?;
        } else {
            tx.commit().await?;
        }
        let (action, thread) = match resolution {
            ResolvePendingChannelActionTxOutcome::Resolved(resolved) => {
                (resolved.action, resolved.thread)
            }
            ResolvePendingChannelActionTxOutcome::AlreadyResolved(current) => {
                return Ok(ChannelActionResolutionOutcome {
                    attention_item_id: current.attention_item_id.clone(),
                    action: *current,
                    already_resolved: true,
                    thread_id: None,
                });
            }
        };

        let thread_id = thread.as_ref().map(|thread| thread.id.clone());
        if let (Some(thread), Some(prompt)) = (thread, turn_prompt) {
            self.spawn_project_bound_turn(&thread.id, prompt);
        }
        self.notify_line_action_resolution(&action, thread_id.as_deref())
            .await;
        Ok(ChannelActionResolutionOutcome {
            attention_item_id: action.attention_item_id.clone(),
            action,
            already_resolved: false,
            thread_id,
        })
    }

    async fn notify_line_action_resolution(
        &self,
        action: &PendingChannelActionRecord,
        thread_id: Option<&str>,
    ) {
        let (Some(channel_id), Some(group_id)) =
            (action.channel_id.as_deref(), action.group_id.as_deref())
        else {
            return;
        };
        let Ok(channel) = self.db().get_line_channel(channel_id).await else {
            return;
        };
        let Ok(group) = self.db().get_external_chat_group(group_id).await else {
            return;
        };
        let agent = match action.agent_id.as_deref() {
            Some(agent_id) => self.db().get_agent(agent_id).await.ok(),
            None => None,
        };
        let feedback = if action.status == PendingChannelActionStatus::Approved {
            match thread_id {
                Some(thread_id) => format!("✅ รับงานแล้วค่ะ น้องหยดน้ำเริ่มทำงานใน thread {thread_id}"),
                None => "✅ อนุมัติเรียบร้อยแล้วค่ะ".to_string(),
            }
        } else {
            "❌ ยกเลิกคำขอเรียบร้อยแล้วค่ะ".to_string()
        };
        let messages = chunk_line_text(&feedback, 4_800)
            .into_iter()
            .map(|chunk| {
                line_text_with_quote(
                    chunk,
                    sender_override_for(&channel, agent.as_ref()),
                    action.quote_token.as_deref(),
                )
            })
            .collect::<Vec<_>>();
        let _ = self
            .send_line_messages(
                &channel,
                &group.external_group_id,
                None,
                &messages,
                agent.as_ref(),
                Some(&group.id),
            )
            .await;
    }

    // ------------------------- MCP support and LINE completion callbacks -------------------------

    pub async fn mcp_project_list(&self, agent_id: &str) -> EngineResult<Vec<ProjectRecord>> {
        Ok(self.db().list_projects_for_agent(agent_id).await?)
    }

    pub async fn line_thread_binding(&self, thread_id: &str) -> EngineResult<Option<Value>> {
        let raw: Option<String> = sqlx::query_scalar(
            "SELECT payload_json FROM orchestration_events WHERE thread_id = ? AND event_type = ? ORDER BY seq DESC LIMIT 1",
        )
        .bind(thread_id)
        .bind(LINE_THREAD_BOUND_EVENT)
        .fetch_optional(self.db().pool())
        .await?;
        raw.map(|payload| Ok(serde_json::from_str(&payload)?))
            .transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn project_request_confirmation_for_thread(
        self: &Arc<Self>,
        thread_id: &str,
        agent_id: &str,
        task_summary: &str,
        reason: &str,
        project_id: Option<&str>,
        candidate_project_ids: Vec<String>,
        group_id: Option<&str>,
    ) -> EngineResult<Value> {
        let agent = self.db().get_agent(agent_id).await?;
        let binding = self.line_thread_binding(thread_id).await?;
        let binding_group = binding
            .as_ref()
            .and_then(|value| value.get("group_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let group_id = group_id.map(str::to_string).or(binding_group);
        let Some(group_id) = group_id else {
            // project_request_confirmation is a control-plane primitive even outside LINE chats.
            // Without a linked chat there is no LINE card to send, but the operator-facing
            // pending action + Needs You item must still be durable and resolvable.
            let assigned_projects = self.db().list_projects_for_agent(agent_id).await?;
            let mut candidates = candidate_project_ids;
            if let Some(project_id) = project_id {
                if !candidates.iter().any(|id| id == project_id) {
                    candidates.insert(0, project_id.to_string());
                }
            }
            if candidates.is_empty() {
                candidates = assigned_projects
                    .iter()
                    .map(|project| project.id.clone())
                    .collect();
            }
            for candidate in &candidates {
                if !assigned_projects
                    .iter()
                    .any(|project| &project.id == candidate)
                {
                    return Err(EngineError::PermissionDenied(
                        "candidate project is not assigned to the calling agent".into(),
                    ));
                }
            }
            if let Some(project_id) = project_id {
                if !assigned_projects
                    .iter()
                    .any(|project| project.id == project_id)
                {
                    return Err(EngineError::PermissionDenied(
                        "requested project is not assigned to the calling agent".into(),
                    ));
                }
            }
            let kind = if project_id.is_some() && candidates.len() == 1 {
                CONFIRM_PROJECT_START_ACTION
            } else {
                PICK_PROJECT_ACTION
            };
            let prompt = format!(
                "{}\n\nConfirmation reason: {}",
                self.redaction().redact_text(task_summary),
                self.redaction().redact_text(reason)
            );
            let mut candidate_names = Vec::new();
            for project_id in &candidates {
                if let Ok(project) = self.db().get_project(project_id).await {
                    candidate_names.push(format!("{} ({})", project.name, project.slug));
                }
            }
            let attention = self
                .db()
                .create_attention_item(
                    &agent.id,
                    Some(thread_id),
                    None,
                    AttentionKind::ArchitectureQuestion,
                    if kind == CONFIRM_PROJECT_START_ACTION {
                        "Confirm project start"
                    } else {
                        "Choose project"
                    },
                    &prompt,
                    &candidate_names,
                )
                .await?;
            let action = self
                .db()
                .create_pending_channel_action(NewPendingChannelAction {
                    platform: LINE_PLATFORM.to_string(),
                    channel_id: None,
                    group_id: None,
                    external_chat_id: None,
                    agent_id: Some(agent.id.clone()),
                    requester_external_id: format!("mcp:{}", agent.id),
                    kind: kind.to_string(),
                    task_prompt: prompt,
                    candidate_project_ids: candidates,
                    attention_item_id: Some(attention.id.clone()),
                    quote_token: None,
                    expires_at: Some(Utc::now() + Duration::hours(24)),
                })
                .await?;
            self.emit_ws(WsServerEvent::AttentionRaised {
                item: attention.clone(),
            });
            self.queue_attention_notifications(&attention).await;
            return Ok(json!({
                "action_id": action.id,
                "attention_item_id": action.attention_item_id,
                "status": action.status.as_str(),
                "group_id": Value::Null,
                "channel_id": Value::Null,
                "line_delivery": "not_linked",
            }));
        };
        if !self
            .db()
            .agent_can_read_external_group(&group_id, agent_id)
            .await?
        {
            return Err(EngineError::PermissionDenied(
                "agent is not authorized to use this external chat group".into(),
            ));
        }
        let group = self.db().get_external_chat_group(&group_id).await?;
        let channel_id = binding
            .as_ref()
            .and_then(|value| value.get("channel_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let channels = self.db().list_line_channels().await?;
        let channel = if let Some(channel_id) = channel_id {
            self.db().get_line_channel(&channel_id).await?
        } else if channels.len() == 1 {
            channels.into_iter().next().expect("len checked")
        } else {
            return Err(EngineError::InvalidState(
                "cannot determine which LINE channel owns this confirmation".into(),
            ));
        };
        let requester = binding
            .as_ref()
            .and_then(|value| value.get("requester_external_id"))
            .and_then(Value::as_str)
            .unwrap_or("line-thread-requester");
        let quote_token = binding
            .as_ref()
            .and_then(|value| value.get("quote_token"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut candidates = candidate_project_ids;
        if let Some(project_id) = project_id {
            if !candidates.iter().any(|id| id == project_id) {
                candidates.insert(0, project_id.to_string());
            }
        }
        let assigned_projects = self.db().list_projects_for_agent(agent_id).await?;
        if candidates.is_empty() {
            candidates = assigned_projects
                .iter()
                .map(|project| project.id.clone())
                .collect();
        }
        for candidate in &candidates {
            if !assigned_projects
                .iter()
                .any(|project| &project.id == candidate)
            {
                return Err(EngineError::PermissionDenied(
                    "candidate project is not assigned to the calling agent".into(),
                ));
            }
        }
        if let Some(project_id) = project_id {
            if !assigned_projects
                .iter()
                .any(|project| project.id == project_id)
            {
                return Err(EngineError::PermissionDenied(
                    "requested project is not assigned to the calling agent".into(),
                ));
            }
        }
        let kind = if project_id.is_some() && candidates.len() == 1 {
            CONFIRM_PROJECT_START_ACTION
        } else {
            PICK_PROJECT_ACTION
        };
        let prompt = format!(
            "{}\n\nConfirmation reason: {}",
            self.redaction().redact_text(task_summary),
            self.redaction().redact_text(reason)
        );
        let action = self
            .create_pending_project_action(
                &channel,
                &group,
                &agent,
                requester,
                kind,
                &prompt,
                candidates.clone(),
                quote_token,
            )
            .await?;
        if kind == CONFIRM_PROJECT_START_ACTION {
            let project_id = project_id
                .or(candidates.first().map(String::as_str))
                .ok_or_else(|| {
                    EngineError::InvalidState("confirmation requires a project".into())
                })?;
            let project = self.db().get_project(project_id).await?;
            let card = build_project_confirm_flex(&LineProjectConfirmFlexInput {
                action_id: action.id.clone(),
                agent_name: agent.name.clone(),
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                repo_path: project
                    .repo_path
                    .clone()
                    .unwrap_or_else(|| "(no repository)".to_string()),
                task_summary: prompt.clone(),
                sender: sender_override_for(&channel, Some(&agent)),
            })
            .map_err(|err| {
                EngineError::InvalidState(format!("cannot build LINE confirm card: {err}"))
            })?;
            self.send_line_messages(
                &channel,
                &group.external_group_id,
                None,
                &[card],
                Some(&agent),
                Some(&group.id),
            )
            .await?;
        } else {
            let mut resolution_candidates = Vec::new();
            for id in candidates {
                if let Some(project) = assigned_projects.iter().find(|project| project.id == id) {
                    resolution_candidates.push(ProjectResolutionCandidate {
                        project_id: project.id.clone(),
                        project_name: project.name.clone(),
                        slug: project.slug.clone(),
                        repo_path: project.repo_path.clone(),
                        score: 0,
                        reason: "agent-supplied candidate".into(),
                    });
                }
            }
            let card = self
                .build_project_picker_card(
                    &action,
                    &agent,
                    &prompt,
                    resolution_candidates,
                    &channel,
                )
                .await?;
            self.send_line_messages(
                &channel,
                &group.external_group_id,
                None,
                &[card],
                Some(&agent),
                Some(&group.id),
            )
            .await?;
        }
        Ok(json!({
            "action_id": action.id,
            "attention_item_id": action.attention_item_id,
            "status": action.status.as_str(),
            "group_id": group.id,
            "channel_id": channel.id,
        }))
    }

    pub fn schedule_line_turn_response(self: &Arc<Self>, thread_id: &str, assistant_text: &str) {
        let engine = Arc::clone(self);
        let thread_id = thread_id.to_string();
        let assistant_text = assistant_text.to_string();
        tokio::spawn(async move {
            if let Err(err) = engine
                .dispatch_line_turn_response(&thread_id, &assistant_text)
                .await
            {
                tracing::warn!(thread_id = %thread_id, error = %err, "LINE turn response dispatch failed");
            }
        });
    }

    async fn dispatch_line_turn_response(
        &self,
        thread_id: &str,
        assistant_text: &str,
    ) -> EngineResult<()> {
        let Some(binding) = self.line_thread_binding(thread_id).await? else {
            return Ok(());
        };
        let channel_id = binding
            .get("channel_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                EngineError::InvalidState("LINE thread binding missing channel_id".into())
            })?;
        let group_id = binding
            .get("group_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                EngineError::InvalidState("LINE thread binding missing group_id".into())
            })?;
        let agent_id = binding
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let channel = self.db().get_line_channel(channel_id).await?;
        if !channel.enabled {
            return Ok(());
        }
        let group = self.db().get_external_chat_group(group_id).await?;
        let agent = self.db().get_agent(agent_id).await.ok();
        let concise = if assistant_text.trim().is_empty() {
            "✅ งานเสร็จแล้วค่ะ".to_string()
        } else {
            format!("💧 {}", assistant_text.trim())
        };
        let safe = self.redaction().redact_text(&concise);
        let quote_token = binding.get("quote_token").and_then(Value::as_str);
        let messages = chunk_line_text(&safe, 4_800)
            .into_iter()
            .map(|chunk| {
                line_text_with_quote(
                    chunk,
                    sender_override_for(&channel, agent.as_ref()),
                    quote_token,
                )
            })
            .collect::<Vec<_>>();
        self.send_line_messages(
            &channel,
            &group.external_group_id,
            None,
            &messages,
            agent.as_ref(),
            Some(&group.id),
        )
        .await
    }
}

fn line_text_with_quote(
    text: impl Into<String>,
    sender: Option<LineSenderOverride>,
    quote_token: Option<&str>,
) -> LineMessage {
    let mut message = LineMessage::text(text, sender);
    if let (
        LineMessage::Text {
            quote_token: slot, ..
        },
        Some(quote),
    ) = (&mut message, quote_token)
    {
        *slot = Some(quote.to_string());
    }
    message
}

fn compact_title(prompt: &str) -> String {
    let compact = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= 70 {
        compact
    } else {
        let mut out: String = compact.chars().take(69).collect();
        out.push('…');
        out
    }
}

#[derive(Default)]
struct LineMessageOutcome {
    stored_message: bool,
    routed: bool,
    action_created: bool,
    thread_started: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use hmac::{Hmac, Mac};
    use opensui_acp::{MockProviderAdapter, ProviderRegistry};
    use opensui_db::Database;
    use opensui_mcp::{ControlPlaneBackend, SessionClaims};
    use opensui_vault::{RedactionRegistry, SecretBroker};
    use sha2::Sha256;

    use crate::orchestrator::EngineMcpBackend;

    struct EngineFixture {
        _tmp: tempfile::TempDir,
        _repo_tmp: tempfile::TempDir,
        db: Database,
        engine: Arc<OrchestratorEngine>,
        repo_path: String,
    }

    async fn engine_fixture() -> EngineFixture {
        let tmp = tempfile::tempdir().unwrap();
        let repo_tmp = tempfile::tempdir().unwrap();
        let repo = repo_tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let db = Database::connect_file(tmp.path().join("engine.db"))
            .await
            .unwrap();
        let providers = ProviderRegistry::new();
        providers.register(Arc::new(MockProviderAdapter::echo("mock")));
        let redaction = RedactionRegistry::new();
        let vault = SecretBroker::new_file_backed(
            tmp.path().join("vault.key"),
            tmp.path().join("vault-secrets.json"),
            redaction.clone(),
        )
        .unwrap();
        let engine = OrchestratorEngine::new_with_security(
            db.clone(),
            providers,
            tmp.path().join("worktrees"),
            redaction,
            None,
            None,
            None,
            Some(vault),
            None,
        );
        engine.set_opensui_data_dir(tmp.path().to_path_buf());
        EngineFixture {
            _tmp: tmp,
            _repo_tmp: repo_tmp,
            db,
            engine,
            repo_path: repo.to_string_lossy().to_string(),
        }
    }

    async fn create_agent(db: &Database, name: &str) -> Agent {
        db.create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "Test Agent".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: format!("/tmp/{name}"),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "high".into(),
            backup_models: vec![],
            delegation_policy: DelegationPolicy::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 16_000,
            auto_compact_threshold_pct: 75,
            target_environment_id: None,
        })
        .await
        .unwrap()
    }

    async fn create_project(db: &Database, name: &str, repo_path: &str) -> ProjectRecord {
        db.create_project(CreateProjectRequest {
            slug: name.into(),
            name: name.into(),
            description: format!("{name} project"),
            repo_path: Some(repo_path.into()),
            default_branch: "main".into(),
            aliases: vec![name.into()],
            tags: vec![],
            default_access_policy: AccessPolicy::AskFirst,
            start_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
        })
        .await
        .unwrap()
    }

    async fn create_line_channel(
        engine: &OrchestratorEngine,
        agent_id: Option<String>,
        channel_secret: &str,
    ) -> LineChannelView {
        engine
            .create_line_channel(CreateLineChannelRequest {
                name: "LINE OA".into(),
                routing_mode: LineRoutingMode::Dedicated,
                agent_id,
                bot_user_id: None,
                bot_display_name: None,
                mention_aliases: vec![],
                owner_user_ids: vec![],
                allowed_approver_user_ids: vec![],
                allowed_group_ids: vec![],
                approval_actor_policy: ApprovalActorPolicy::RequesterOrAllowed,
                default_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
                enabled: true,
                channel_secret: Some(RedactedSecret::new(channel_secret)),
                channel_access_token: None,
            })
            .await
            .unwrap()
    }

    fn sign(secret: &str, body: &[u8]) -> String {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        BASE64.encode(mac.finalize().into_bytes())
    }

    fn project(id: &str, slug: &str, tags: &[&str]) -> ProjectRecord {
        ProjectRecord {
            id: id.into(),
            slug: slug.into(),
            name: format!("Project {slug}"),
            description: "payment billing invoice system".into(),
            repo_path: Some(format!("/repos/{slug}")),
            default_branch: "main".into(),
            aliases: vec![slug.into()],
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            default_access_policy: AccessPolicy::AskFirst,
            start_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
            archived: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn explicit_slug_is_high_confidence_even_in_multi_project_group() {
        let projects = vec![
            project("p1", "billing", &["invoice"]),
            project("p2", "mobile", &["ios"]),
        ];
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: "please fix billing webhook retries",
            recent_messages: &[],
            projects: &projects,
            default_project_id: None,
            multi_project: true,
        });
        assert_eq!(resolution.level, ProjectConfidenceLevel::High);
        assert_eq!(resolution.selected_project_id.as_deref(), Some("p1"));
    }

    #[test]
    fn explicit_project_wins_even_when_group_default_plus_tags_scores_higher() {
        let mut explicit = project("p1", "billing", &[]);
        explicit.tags = vec!["invoice".into()];
        let mut default = project("p2", "ops", &["billing", "invoice"]);
        default.description = "billing invoice payment webhook operations".into();
        let projects = vec![explicit, default];
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: "please fix billing invoice operations in mobile context, but use billing",
            recent_messages: &[],
            projects: &projects,
            default_project_id: Some("p2"),
            multi_project: false,
        });
        assert_eq!(resolution.level, ProjectConfidenceLevel::High);
        assert_eq!(resolution.selected_project_id.as_deref(), Some("p1"));
        assert_eq!(resolution.candidates[0].project_id, "p1");
    }

    #[test]
    fn two_explicit_projects_are_always_ambiguous() {
        let projects = vec![
            project("p1", "billing", &["invoice"]),
            project("p2", "mobile", &["ios"]),
        ];
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: "compare billing with mobile before fixing it",
            recent_messages: &[],
            projects: &projects,
            default_project_id: Some("p1"),
            multi_project: false,
        });
        assert_eq!(resolution.level, ProjectConfidenceLevel::Ambiguous);
        assert_eq!(resolution.selected_project_id, None);
        assert_eq!(resolution.candidates[0].project_id, "p1");
        assert_eq!(resolution.candidates[1].project_id, "p2");
    }

    #[test]
    fn multi_project_group_without_evidence_is_not_guessed() {
        let projects = vec![
            project("p1", "billing", &["invoice"]),
            project("p2", "mobile", &["ios"]),
        ];
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: "please investigate this",
            recent_messages: &[],
            projects: &projects,
            default_project_id: None,
            multi_project: true,
        });
        assert_ne!(resolution.level, ProjectConfidenceLevel::High);
        assert_eq!(resolution.selected_project_id, None);
        assert_eq!(resolution.candidates.len(), 2);
    }

    #[test]
    fn single_assigned_project_is_safe_fallback() {
        let projects = vec![project("p1", "billing", &[])];
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: "please investigate",
            recent_messages: &[],
            projects: &projects,
            default_project_id: None,
            multi_project: true,
        });
        assert_eq!(resolution.level, ProjectConfidenceLevel::High);
        assert_eq!(resolution.selected_project_id.as_deref(), Some("p1"));
    }

    #[test]
    fn dedicated_group_default_project_is_strong() {
        let projects = vec![project("p1", "billing", &[]), project("p2", "mobile", &[])];
        let resolution = resolve_project_confidence(ProjectConfidenceInput {
            prompt: "please investigate",
            recent_messages: &[],
            projects: &projects,
            default_project_id: Some("p1"),
            multi_project: false,
        });
        assert_eq!(resolution.candidates[0].project_id, "p1");
    }

    #[tokio::test]
    async fn group_details_are_projected_and_acl_revocation_fails_history_closed() {
        let fixture = engine_fixture().await;
        let agent = create_agent(&fixture.db, "history-agent").await;
        let group = fixture
            .db
            .upsert_external_chat_group(UpsertExternalChatGroupInput {
                platform: "line".into(),
                external_group_id: "Cdetail".into(),
                chat_type: "group".into(),
                title: Some("Detail".into()),
                default_project_id: None,
                multi_project: true,
                retention_days: 90,
            })
            .await
            .unwrap();
        fixture
            .db
            .set_external_group_agent_access(&group.id, std::slice::from_ref(&agent.id))
            .await
            .unwrap();
        assert!(fixture
            .db
            .insert_external_chat_message_dedup(NewExternalChatMessage {
                group_id: group.id.clone(),
                external_message_id: "m-detail".into(),
                sender_external_id: Some("U1".into()),
                sender_display_name: Some("User One".into()),
                sender_agent_id: None,
                message_type: "text".into(),
                content_text: Some("history body".into()),
                quoted_message_id: None,
                quote_token: None,
                mentions: vec![],
                created_at: Utc::now(),
            })
            .await
            .unwrap());
        let detail = fixture
            .engine
            .get_external_chat_group_with_details(&group.id)
            .await
            .unwrap();
        assert_eq!(detail.allowed_agent_ids, vec![agent.id.clone()]);
        assert_eq!(detail.message_count, 1);

        let mcp = EngineMcpBackend(fixture.engine.clone());
        let claims = SessionClaims {
            thread_id: "thread-test".into(),
            agent_id: agent.id.clone(),
            profile: RuntimeInstructionsProfile::Worker,
            permission_ceiling: AccessPolicy::WorkspaceOnly,
            interaction_mode: InteractionMode::Default,
            pinned_tools: vec![],
        };
        mcp.channel_history_recent(&claims, &group.id, 10, None)
            .await
            .unwrap();
        fixture
            .engine
            .update_external_chat_group(
                &group.id,
                UpdateExternalChatGroupRequest {
                    allowed_agent_ids: Some(vec![]),
                    ..UpdateExternalChatGroupRequest::default()
                },
            )
            .await
            .unwrap();
        assert!(mcp
            .channel_history_recent(&claims, &group.id, 10, None)
            .await
            .is_err());
        assert!(mcp
            .channel_history_search(&claims, &group.id, "history", None, 10)
            .await
            .is_err());
        assert!(mcp
            .channel_history_around(&claims, &group.id, "m-detail", 2, 2)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn failed_secret_rotation_never_publishes_replacement_id() {
        let fixture = engine_fixture().await;
        let channel = create_line_channel(&fixture.engine, None, "rotation-old-secret").await;
        let channel_id = channel.channel.id.clone();
        let before = fixture.engine.cached_line_secret_ids(&channel_id);
        assert!(before.channel_secret_id.is_some());
        assert_eq!(
            fixture
                .engine
                .resolve_line_secret(&channel_id, LINE_SECRET_CHANNEL_SECRET)
                .unwrap()
                .as_deref(),
            Some("rotation-old-secret")
        );

        sqlx::query(
            "CREATE TRIGGER fail_line_channel_update BEFORE UPDATE ON line_channels BEGIN SELECT RAISE(ABORT,'fault injected line channel update'); END",
        )
        .execute(fixture.db.pool())
        .await
        .unwrap();
        let write_tx = fixture
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .unwrap();
        let engine = Arc::clone(&fixture.engine);
        let update_channel_id = channel_id.clone();
        let update_handle = tokio::spawn(async move {
            engine
                .update_line_channel(
                    &update_channel_id,
                    UpdateLineChannelRequest {
                        channel_secret: Some(RedactedSecret::new("rotation-new-secret")),
                        ..UpdateLineChannelRequest::default()
                    },
                )
                .await
        });

        // While SQLite metadata commit is write-blocked, concurrent readers AND empty-cache/
        // restart vault scans must NEVER see an uncommitted replacement handle in the vault index.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let in_flight = fixture.engine.cached_line_secret_ids(&channel_id);
        assert_eq!(in_flight.channel_secret_id, before.channel_secret_id);
        assert_eq!(
            fixture
                .engine
                .load_line_secret_ids_from_vault_index(&channel_id)
                .channel_secret_id,
            before.channel_secret_id,
            "uncommitted replacement secret must not be written to vault before SQLite commit"
        );

        write_tx.rollback().await.unwrap();
        let failed = update_handle.await.unwrap();
        assert!(failed.is_err(), "fault-injected metadata update must fail");
        // Clear the in-memory secret ID cache to simulate an empty-cache / crash-restart scan
        // against the vault index and verify ONLY the original committed secret exists.
        fixture
            .engine
            .line_channel_secret_ids
            .write()
            .unwrap()
            .clear();
        assert_eq!(
            fixture
                .engine
                .load_line_secret_ids_from_vault_index(&channel_id)
                .channel_secret_id,
            before.channel_secret_id
        );
        assert_eq!(
            fixture
                .engine
                .resolve_line_secret(&channel_id, LINE_SECRET_CHANNEL_SECRET)
                .unwrap()
                .as_deref(),
            Some("rotation-old-secret")
        );
        let after_failure = fixture.engine.cached_line_secret_ids(&channel_id);
        assert_eq!(after_failure.channel_secret_id, before.channel_secret_id);

        // Also test a channel starting with NO secret stored (empty cache): a failed rotation
        // must leave ZERO handles in the vault index for that scope.
        let empty_channel = fixture
            .engine
            .create_line_channel(CreateLineChannelRequest {
                name: "empty-secret-channel".into(),
                routing_mode: LineRoutingMode::Dedicated,
                agent_id: None,
                bot_user_id: None,
                bot_display_name: None,
                mention_aliases: Vec::new(),
                owner_user_ids: Vec::new(),
                allowed_approver_user_ids: Vec::new(),
                allowed_group_ids: Vec::new(),
                approval_actor_policy: ApprovalActorPolicy::OwnerAndAllowedOnly,
                default_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
                channel_secret: None,
                channel_access_token: None,
                enabled: true,
            })
            .await
            .unwrap();
        assert!(fixture
            .engine
            .update_line_channel(
                &empty_channel.channel.id,
                UpdateLineChannelRequest {
                    channel_secret: Some(RedactedSecret::new("uncommitted-first-secret")),
                    ..UpdateLineChannelRequest::default()
                },
            )
            .await
            .is_err());
        assert!(fixture
            .engine
            .load_line_secret_ids_from_vault_index(&empty_channel.channel.id)
            .channel_secret_id
            .is_none());
        assert!(fixture
            .engine
            .resolve_line_secret(&empty_channel.channel.id, LINE_SECRET_CHANNEL_SECRET)
            .unwrap()
            .is_none());

        sqlx::query("DROP TRIGGER fail_line_channel_update")
            .execute(fixture.db.pool())
            .await
            .unwrap();
        fixture
            .engine
            .update_line_channel(
                &channel_id,
                UpdateLineChannelRequest {
                    channel_secret: Some(RedactedSecret::new("rotation-new-secret")),
                    ..UpdateLineChannelRequest::default()
                },
            )
            .await
            .unwrap();
        let committed = fixture.engine.cached_line_secret_ids(&channel_id);
        assert_ne!(committed.channel_secret_id, before.channel_secret_id);
        assert_eq!(
            fixture
                .engine
                .resolve_line_secret(&channel_id, LINE_SECRET_CHANNEL_SECRET)
                .unwrap()
                .as_deref(),
            Some("rotation-new-secret")
        );
    }

    #[tokio::test]
    async fn failed_thread_creation_rolls_back_approval_and_unified_attention_path_retries() {
        let fixture = engine_fixture().await;
        let agent = create_agent(&fixture.db, "approval-agent").await;
        let project = create_project(&fixture.db, "approval-project", &fixture.repo_path).await;
        fixture
            .db
            .set_project_agents(
                &project.id,
                &[ProjectAgentAssignmentInput {
                    agent_id: agent.id.clone(),
                    role_in_project: "lead".into(),
                    is_primary: true,
                }],
            )
            .await
            .unwrap();
        let attention = fixture
            .db
            .create_attention_item(
                &agent.id,
                None,
                None,
                AttentionKind::DiffApproval,
                "Approve project start",
                "summary",
                &[],
            )
            .await
            .unwrap();
        let action = fixture
            .db
            .create_pending_channel_action(NewPendingChannelAction {
                platform: "line".into(),
                channel_id: None,
                group_id: None,
                external_chat_id: None,
                agent_id: Some(agent.id.clone()),
                requester_external_id: "Urequester".into(),
                kind: CONFIRM_PROJECT_START_ACTION.into(),
                task_prompt: "start work".into(),
                candidate_project_ids: vec![project.id.clone()],
                attention_item_id: Some(attention.id.clone()),
                quote_token: None,
                expires_at: Some(Utc::now() + Duration::minutes(10)),
            })
            .await
            .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_thread_insert BEFORE INSERT ON threads BEGIN SELECT RAISE(ABORT,'fault injected'); END",
        )
        .execute(fixture.db.pool())
        .await
        .unwrap();
        assert!(fixture
            .engine
            .resolve_channel_action_operator(&action.id, "approve", None)
            .await
            .is_err());
        let reopened = fixture
            .db
            .get_pending_channel_action(&action.id)
            .await
            .unwrap();
        assert_eq!(reopened.status, PendingChannelActionStatus::Pending);
        sqlx::query("DROP TRIGGER fail_thread_insert")
            .execute(fixture.db.pool())
            .await
            .unwrap();
        let outcome = fixture
            .engine
            .resolve_attention_item_unified(&attention.id, "approve", None, "operator")
            .await
            .unwrap();
        assert!(outcome.thread_id.is_some());
        let final_action = fixture
            .db
            .get_pending_channel_action(&action.id)
            .await
            .unwrap();
        assert_eq!(final_action.status, PendingChannelActionStatus::Approved);
        assert!(fixture
            .db
            .get_attention_item(&attention.id)
            .await
            .unwrap()
            .resolved_at
            .is_some());
    }

    #[tokio::test]
    async fn transient_webhook_processing_failure_reopens_dedupe_claim_for_retry() {
        let fixture = engine_fixture().await;
        let channel = create_line_channel(&fixture.engine, None, "retry-secret").await;
        let body = br#"{"destination":"Ubot","events":[{"type":"message","webhookEventId":"evt-transient","timestamp":1770000000000,"source":{"type":"user","userId":"U1"},"replyToken":"reply","message":{"id":"m1","type":"text","text":"hello"}}]}"#;
        sqlx::query(
            "CREATE TRIGGER fail_external_message_insert BEFORE INSERT ON external_chat_messages BEGIN SELECT RAISE(ABORT,'fault injected'); END",
        )
        .execute(fixture.db.pool())
        .await
        .unwrap();
        let first = fixture
            .engine
            .ingest_line_webhook(&channel.channel.id, body, &sign("retry-secret", body))
            .await;
        assert!(matches!(first, Err(LineWebhookError::Internal(_))));
        sqlx::query("DROP TRIGGER fail_external_message_insert")
            .execute(fixture.db.pool())
            .await
            .unwrap();
        let retry = fixture
            .engine
            .ingest_line_webhook(&channel.channel.id, body, &sign("retry-secret", body))
            .await
            .unwrap();
        assert_eq!(retry.accepted_events, 1);
        assert_eq!(retry.stored_messages, 1);
        let duplicate = fixture
            .engine
            .ingest_line_webhook(&channel.channel.id, body, &sign("retry-secret", body))
            .await
            .unwrap();
        assert_eq!(duplicate.duplicate_events, 1);
    }

    #[test]
    fn postback_choice_matrix_is_explicit_per_action_kind() {
        assert!(postback_choice_allowed(
            CONFIRM_PROJECT_START_ACTION,
            LinePostbackChoice::Approve
        ));
        assert!(postback_choice_allowed(
            CONFIRM_PROJECT_START_ACTION,
            LinePostbackChoice::Reject
        ));
        assert!(postback_choice_allowed(
            CONFIRM_PROJECT_START_ACTION,
            LinePostbackChoice::SwitchProject
        ));
        assert!(!postback_choice_allowed(
            CONFIRM_PROJECT_START_ACTION,
            LinePostbackChoice::Pick
        ));
        assert!(postback_choice_allowed(
            PICK_PROJECT_ACTION,
            LinePostbackChoice::Pick
        ));
        assert!(postback_choice_allowed(
            PICK_PROJECT_ACTION,
            LinePostbackChoice::Reject
        ));
        assert!(postback_choice_allowed(
            PICK_PROJECT_ACTION,
            LinePostbackChoice::LoadMoreHistory
        ));
        assert!(!postback_choice_allowed(
            PICK_PROJECT_ACTION,
            LinePostbackChoice::Approve
        ));
        assert!(postback_choice_allowed(
            "attention_approval",
            LinePostbackChoice::Approve
        ));
        assert!(postback_choice_allowed(
            "attention_approval",
            LinePostbackChoice::Reject
        ));
        assert!(!postback_choice_allowed(
            "attention_approval",
            LinePostbackChoice::Pick
        ));
    }

    #[test]
    fn group_patch_request_distinguishes_absent_null_and_value_for_default_project() {
        let absent: UpdateExternalChatGroupRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.default_project_id, None);
        let clear: UpdateExternalChatGroupRequest =
            serde_json::from_str(r#"{"default_project_id":null}"#).unwrap();
        assert_eq!(clear.default_project_id, Some(None));
        let set: UpdateExternalChatGroupRequest =
            serde_json::from_str(r#"{"default_project_id":"proj-1"}"#).unwrap();
        assert_eq!(set.default_project_id, Some(Some("proj-1".into())));
    }

    #[tokio::test]
    async fn atomic_message_and_webhook_compensation_prevents_split_rollback_state() {
        let fixture = engine_fixture().await;
        let agent = create_agent(&fixture.db, "mizu-atomic-comp").await;
        let project = create_project(&fixture.db, "shop-web", &fixture.repo_path).await;
        fixture
            .db
            .set_project_agents(
                &project.id,
                &[ProjectAgentAssignmentInput {
                    agent_id: agent.id.clone(),
                    role_in_project: "lead".into(),
                    is_primary: true,
                }],
            )
            .await
            .unwrap();
        let channel = create_line_channel(
            &fixture.engine,
            Some(agent.id.clone()),
            "atomic-comp-secret",
        )
        .await;
        let body = serde_json::to_vec(&json!({
            "destination": "Ubot",
            "events": [{
                "type": "message",
                "webhookEventId": "evt-atomic-comp-1",
                "timestamp": 1730000000000i64,
                "source": { "type": "user", "userId": "Uowner" },
                "message": { "id": "msg-atomic-comp-1", "type": "text", "text": "fix shop-web login" }
            }]
        }))
        .unwrap();
        let sig = sign("atomic-comp-secret", &body);

        // Fail both action insertion AND message deletion so atomic compensation cannot commit.
        // Neither external_chat_messages nor external_webhook_events may be half-deleted.
        sqlx::query(
            "CREATE TRIGGER fail_action_insert BEFORE INSERT ON pending_channel_actions BEGIN SELECT RAISE(ABORT,'fault injected action'); END",
        )
        .execute(fixture.db.pool())
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_msg_delete BEFORE DELETE ON external_chat_messages BEGIN SELECT RAISE(ABORT,'fault injected message delete'); END",
        )
        .execute(fixture.db.pool())
        .await
        .unwrap();

        let err = fixture
            .engine
            .ingest_line_webhook(&channel.channel.id, &body, &sig)
            .await
            .unwrap_err();
        assert!(matches!(err, LineWebhookError::Internal(_)));

        let msg_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_messages WHERE external_message_id = 'msg-atomic-comp-1'",
        )
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        let claim_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_webhook_events WHERE webhook_event_id = 'evt-atomic-comp-1'",
        )
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        assert_eq!(msg_count, 1, "message stayed when atomic rollback failed");
        assert_eq!(
            claim_count, 1,
            "webhook claim must NOT be deleted when message compensation failed"
        );

        // Now test a second event where message deletion succeeds: BOTH rows roll back
        // atomically and a subsequent retry succeeds exactly once with 1 action & 1 message.
        sqlx::query("DROP TRIGGER fail_msg_delete")
            .execute(fixture.db.pool())
            .await
            .unwrap();
        let body2 = serde_json::to_vec(&json!({
            "destination": "Ubot",
            "events": [{
                "type": "message",
                "webhookEventId": "evt-atomic-comp-2",
                "timestamp": 1730000001000i64,
                "source": { "type": "user", "userId": "Uowner" },
                "message": { "id": "msg-atomic-comp-2", "type": "text", "text": "fix shop-web checkout" }
            }]
        }))
        .unwrap();
        let sig2 = sign("atomic-comp-secret", &body2);
        assert!(matches!(
            fixture
                .engine
                .ingest_line_webhook(&channel.channel.id, &body2, &sig2)
                .await
                .unwrap_err(),
            LineWebhookError::Internal(_)
        ));
        let msg2_after_fail: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_chat_messages WHERE external_message_id = 'msg-atomic-comp-2'",
        )
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        let claim2_after_fail: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_webhook_events WHERE webhook_event_id = 'evt-atomic-comp-2'",
        )
        .fetch_one(fixture.db.pool())
        .await
        .unwrap();
        assert_eq!(msg2_after_fail, 0);
        assert_eq!(claim2_after_fail, 0);

        sqlx::query("DROP TRIGGER fail_action_insert")
            .execute(fixture.db.pool())
            .await
            .unwrap();
        let retry = fixture
            .engine
            .ingest_line_webhook(&channel.channel.id, &body2, &sig2)
            .await
            .unwrap();
        assert_eq!(retry.stored_messages, 1);
        assert_eq!(retry.actions_created, 1);
        // Redelivery after commit is deduplicated cleanly with zero duplicate actions.
        let redelivery = fixture
            .engine
            .ingest_line_webhook(&channel.channel.id, &body2, &sig2)
            .await
            .unwrap();
        assert_eq!(redelivery.duplicate_events, 1);
        assert_eq!(redelivery.actions_created, 0);
        assert_eq!(
            fixture
                .db
                .list_pending_channel_actions(Some(PendingChannelActionStatus::Pending))
                .await
                .unwrap()
                .len(),
            1
        );
    }

    fn create_project_req(slug: &str, repo_path: Option<String>) -> CreateProjectRequest {
        CreateProjectRequest {
            slug: slug.into(),
            name: format!("Project {slug}"),
            description: String::new(),
            repo_path,
            default_branch: "main".into(),
            aliases: vec![],
            tags: vec![],
            default_access_policy: AccessPolicy::AskFirst,
            start_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
        }
    }

    fn update_project_req(repo_path: Option<String>) -> UpdateProjectRequest {
        UpdateProjectRequest {
            slug: None,
            name: None,
            description: None,
            repo_path,
            default_branch: None,
            aliases: None,
            tags: None,
            default_access_policy: None,
            start_confirmation_mode: None,
            archived: None,
        }
    }

    fn coded_engine_error(err: &EngineError) -> &crate::error::CodedEngineError {
        match err {
            EngineError::Coded(coded) => coded,
            other => panic!("expected coded error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn create_project_canonicalizes_symlinked_repo_path_and_accepts_blank_path() {
        let fixture = engine_fixture().await;
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let repo = std::path::PathBuf::from(&fixture.repo_path);
            let alias = repo.parent().unwrap().join("repo-alias");
            symlink(&repo, &alias).unwrap();
            let created = fixture
                .engine
                .create_project(create_project_req(
                    "canonical",
                    Some(alias.to_string_lossy().to_string()),
                ))
                .await
                .unwrap();
            assert_eq!(
                created.repo_path.as_deref(),
                Some(
                    std::fs::canonicalize(&repo)
                        .unwrap()
                        .to_string_lossy()
                        .as_ref()
                )
            );
        }
        #[cfg(not(unix))]
        {
            let created = fixture
                .engine
                .create_project(create_project_req(
                    "canonical",
                    Some(format!("{}\\.", fixture.repo_path)),
                ))
                .await
                .unwrap();
            assert!(created.repo_path.is_some());
        }

        let blank = fixture
            .engine
            .create_project(create_project_req("blank", Some("   ".into())))
            .await
            .unwrap();
        assert_eq!(blank.repo_path, None);
    }

    #[tokio::test]
    async fn update_project_rejects_present_blank_repo_path() {
        let fixture = engine_fixture().await;
        let project = fixture
            .engine
            .create_project(create_project_req("blank-update", None))
            .await
            .unwrap();
        let err = fixture
            .engine
            .update_project(&project.id, update_project_req(Some("   ".into())))
            .await
            .unwrap_err();
        assert_eq!(coded_engine_error(&err).code, "invalid_path");
        assert_eq!(
            fixture
                .engine
                .get_project(&project.id)
                .await
                .unwrap()
                .repo_path,
            None
        );
    }

    #[tokio::test]
    async fn project_repo_path_rejects_invalid_missing_file_root_and_data_dir() {
        let fixture = engine_fixture().await;
        let data_root = fixture._tmp.path().to_path_buf();
        let file_repo = std::path::PathBuf::from(&fixture.repo_path).join("file");
        std::fs::write(&file_repo, "not a directory").unwrap();
        let file_repo_text = file_repo.to_string_lossy().to_string();
        let data_root_text = data_root.to_string_lossy().to_string();
        let filesystem_root = {
            #[cfg(windows)]
            {
                let current = std::env::current_dir().unwrap();
                let mut root = std::path::PathBuf::new();
                for component in current.components() {
                    root.push(component.as_os_str());
                    if matches!(component, std::path::Component::RootDir) {
                        break;
                    }
                }
                assert!(root.is_absolute());
                root
            }
            #[cfg(not(windows))]
            {
                std::path::PathBuf::from("/")
            }
        };
        let missing_project = filesystem_root
            .join("definitely/missing/opensui-project")
            .to_string_lossy()
            .into_owned();
        let filesystem_root_text = filesystem_root.to_string_lossy().into_owned();
        let cases = [
            ("relative/path".to_string(), "invalid_path"),
            (missing_project, "folder_not_found"),
            (file_repo_text.clone(), "not_a_directory"),
            (filesystem_root_text, "protected_path"),
            (data_root_text, "protected_path"),
        ];
        for (index, (path, expected)) in cases.iter().enumerate() {
            let err = fixture
                .engine
                .create_project(create_project_req(
                    &format!("invalid-{index}"),
                    Some((*path).to_string()),
                ))
                .await
                .unwrap_err();
            assert_eq!(coded_engine_error(&err).code, *expected, "{path}");
        }
    }

    #[tokio::test]
    async fn project_path_duplicate_detection_excludes_self_and_allows_archived_reuse() {
        let fixture = engine_fixture().await;
        let first = fixture
            .engine
            .create_project(create_project_req("first", Some(fixture.repo_path.clone())))
            .await
            .unwrap();

        let err = fixture
            .engine
            .create_project(create_project_req(
                "second",
                Some(fixture.repo_path.clone()),
            ))
            .await
            .unwrap_err();
        let coded = coded_engine_error(&err);
        assert_eq!(coded.code, "project_path_taken");
        assert_eq!(coded.project_id.as_deref(), Some(first.id.as_str()));
        assert!(coded.message.contains(&first.name));

        let updated = fixture
            .engine
            .update_project(
                &first.id,
                update_project_req(Some(fixture.repo_path.clone())),
            )
            .await
            .unwrap();
        assert_eq!(updated.repo_path.as_deref(), first.repo_path.as_deref());

        fixture
            .engine
            .update_project(
                &first.id,
                UpdateProjectRequest {
                    archived: Some(true),
                    ..update_project_req(None)
                },
            )
            .await
            .unwrap();
        let reuse = fixture
            .engine
            .create_project(create_project_req(
                "reuse-after-archive",
                Some(fixture.repo_path.clone()),
            ))
            .await
            .unwrap();

        let err = fixture
            .engine
            .update_project(
                &first.id,
                UpdateProjectRequest {
                    archived: Some(false),
                    ..update_project_req(None)
                },
            )
            .await
            .unwrap_err();
        let coded = coded_engine_error(&err);
        assert_eq!(coded.code, "project_path_taken");
        assert_eq!(coded.project_id.as_deref(), Some(reuse.id.as_str()));
        assert!(
            fixture
                .engine
                .get_project(&first.id)
                .await
                .unwrap()
                .archived
        );

        fixture
            .engine
            .update_project(
                &reuse.id,
                UpdateProjectRequest {
                    archived: Some(true),
                    ..update_project_req(None)
                },
            )
            .await
            .unwrap();
        let unarchived = fixture
            .engine
            .update_project(
                &first.id,
                UpdateProjectRequest {
                    archived: Some(false),
                    ..update_project_req(None)
                },
            )
            .await
            .unwrap();
        assert!(!unarchived.archived);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn duplicate_check_compares_uncanonicalizable_legacy_paths_lexically() {
        use std::os::unix::fs::symlink;

        let fixture = engine_fixture().await;
        let repo = std::path::PathBuf::from(&fixture.repo_path);
        let parent = repo.parent().unwrap();
        let dangling = parent.join("dangling-legacy-link");
        symlink(parent.join("missing-target"), &dangling).unwrap();
        let legacy_path = format!(
            "{}/../{}",
            dangling.display(),
            repo.file_name().unwrap().to_string_lossy()
        );
        assert!(std::fs::canonicalize(&legacy_path).is_err());
        let legacy = fixture
            .db
            .create_project(create_project_req("legacy", Some(legacy_path)))
            .await
            .unwrap();

        let err = fixture
            .engine
            .create_project(create_project_req(
                "new-active",
                Some(fixture.repo_path.clone()),
            ))
            .await
            .unwrap_err();
        let coded = coded_engine_error(&err);
        assert_eq!(coded.code, "project_path_taken");
        assert_eq!(coded.project_id.as_deref(), Some(legacy.id.as_str()));
    }

    #[tokio::test]
    async fn project_slug_conflicts_are_coded_for_create_update_and_archived_projects() {
        let fixture = engine_fixture().await;
        let first = fixture
            .engine
            .create_project(create_project_req("shared-slug", None))
            .await
            .unwrap();

        let err = fixture
            .engine
            .create_project(create_project_req("shared-slug", None))
            .await
            .unwrap_err();
        let coded = coded_engine_error(&err);
        assert_eq!(coded.code, "slug_taken");
        assert_eq!(coded.slug.as_deref(), Some("shared-slug"));
        assert_eq!(
            coded.message,
            "Another project already uses the short name “shared-slug”."
        );

        fixture
            .engine
            .update_project(
                &first.id,
                UpdateProjectRequest {
                    archived: Some(true),
                    ..UpdateProjectRequest::default()
                },
            )
            .await
            .unwrap();
        let err = fixture
            .engine
            .create_project(create_project_req("shared-slug", None))
            .await
            .unwrap_err();
        assert_eq!(coded_engine_error(&err).code, "slug_taken");

        let second = fixture
            .engine
            .create_project(create_project_req("other-slug", None))
            .await
            .unwrap();
        let err = fixture
            .engine
            .update_project(
                &second.id,
                UpdateProjectRequest {
                    slug: Some("shared-slug".into()),
                    ..UpdateProjectRequest::default()
                },
            )
            .await
            .unwrap_err();
        let coded = coded_engine_error(&err);
        assert_eq!(coded.code, "slug_taken");
        assert_eq!(coded.slug.as_deref(), Some("shared-slug"));
        assert_eq!(
            fixture.engine.get_project(&second.id).await.unwrap().slug,
            "other-slug"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_project_creation_allows_only_one_symlink_duplicate() {
        use std::os::unix::fs::symlink;

        let fixture = engine_fixture().await;
        let repo = std::path::PathBuf::from(&fixture.repo_path);
        let alias = repo.parent().unwrap().join("concurrent-alias");
        symlink(&repo, &alias).unwrap();
        let engine_a = fixture.engine.clone();
        let engine_b = fixture.engine.clone();
        let path_a = fixture.repo_path.clone();
        let path_b = alias.to_string_lossy().to_string();
        let (result_a, result_b) = tokio::join!(
            async move {
                engine_a
                    .create_project(create_project_req("concurrent-a", Some(path_a)))
                    .await
            },
            async move {
                engine_b
                    .create_project(create_project_req("concurrent-b", Some(path_b)))
                    .await
            }
        );
        let successes = usize::from(result_a.is_ok()) + usize::from(result_b.is_ok());
        assert_eq!(successes, 1, "a={result_a:?} b={result_b:?}");
        for result in [result_a, result_b].into_iter().flatten() {
            assert!(result.repo_path.is_some());
        }
    }

    #[test]
    fn confirmation_mode_strictness_orders_always_above_unsure_and_auto() {
        assert_eq!(
            stricter_confirmation_mode(
                ProjectStartConfirmationMode::AutoStart,
                ProjectStartConfirmationMode::AlwaysConfirm
            ),
            ProjectStartConfirmationMode::AlwaysConfirm
        );
        assert_eq!(
            stricter_confirmation_mode(
                ProjectStartConfirmationMode::ConfirmWhenUnsure,
                ProjectStartConfirmationMode::AutoStart
            ),
            ProjectStartConfirmationMode::ConfirmWhenUnsure
        );
    }
}
