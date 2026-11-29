//! Team Projects + LINE OA external-channel control-plane wiring.
//!
//! This module keeps durable control-plane state in SQLite, secret material exclusively in
//! opensui-vault, and project routing deterministic/fail-closed. LINE webhook ingestion never
//! waits for an LLM turn; approved work is spawned asynchronously after the durable thread is bound.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use opensui_db::{NewExternalChatMessage, NewPendingChannelAction, UpsertExternalChatGroupInput};
use opensui_notify::line::{
    build_project_confirm_flex, build_project_picker_flex, chunk_line_text, verify_line_signature,
    AgentAliasBinding, LineAccessToken, LineMessage, LineMessagingClient, LinePostbackAction,
    LinePostbackChoice, LineProjectCandidate, LineProjectConfirmFlexInput,
    LineProjectPickerFlexInput, LineRouteContext, LineRouteDecision, LineSenderOverride,
    LineSourceType, LineWebhookBody, LineWebhookEvent, LineWebhookEventType,
    LINE_API_DEFAULT_BASE_URL,
};
use opensui_protocol::*;
use opensui_vault::SecretScope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};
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
    pub default_project_id: Option<String>,
    pub multi_project: Option<bool>,
    pub retention_days: Option<u32>,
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

    scored.sort_by(|(a_ix, a, a_score, _), (b_ix, b, b_score, _)| {
        b_score
            .cmp(a_score)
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

fn parse_db_dt(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn parse_opt_db_dt(raw: Option<String>) -> Option<DateTime<Utc>> {
    raw.as_deref().and_then(|value| {
        DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    })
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

impl OrchestratorEngine {
    // ------------------------- Projects -------------------------

    pub async fn create_project(&self, req: CreateProjectRequest) -> EngineResult<ProjectRecord> {
        let project = self.db().create_project(req).await?;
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
        Ok(self.db().update_project(project_id, req).await?)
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

    async fn store_line_secret(
        &self,
        channel_id: &str,
        key: &str,
        plaintext: &str,
    ) -> EngineResult<()> {
        let scope = line_channel_scope(channel_id, key);
        let secret_ref = self
            .vault()
            .store_secret(
                scope,
                plaintext,
                Duration::days(LINE_SECRET_TTL_DAYS),
                false,
            )
            .map_err(EngineError::Vault)?;
        let old_id = self.cached_line_secret_ids(channel_id);
        self.update_line_secret_id(channel_id, key, Some(secret_ref.id.clone()));
        let replaced = match key {
            LINE_SECRET_CHANNEL_SECRET => old_id.channel_secret_id,
            LINE_SECRET_ACCESS_TOKEN => old_id.access_token_id,
            _ => None,
        };
        if let Some(old) = replaced.filter(|old| old != &secret_ref.id) {
            let _ = self.vault().drop_secret(&old);
        }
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
        if let Some(secret) = channel_secret.as_ref() {
            self.store_line_secret(
                channel_id,
                LINE_SECRET_CHANNEL_SECRET,
                secret.expose_secret(),
            )
            .await?;
        }
        if let Some(token) = access_token.as_ref() {
            self.store_line_secret(channel_id, LINE_SECRET_ACCESS_TOKEN, token.expose_secret())
                .await?;
        }
        let channel = self.db().update_line_channel(channel_id, req).await?;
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
        let rows = sqlx::query(
            "SELECT * FROM external_chat_groups ORDER BY last_message_at DESC NULLS LAST, updated_at DESC",
        )
        .fetch_all(self.db().pool())
        .await?;
        rows.into_iter().map(row_to_external_group).collect()
    }

    pub async fn update_external_chat_group(
        &self,
        group_id: &str,
        req: UpdateExternalChatGroupRequest,
    ) -> EngineResult<ExternalChatGroupRecord> {
        let current = self.db().get_external_chat_group(group_id).await?;
        let title = req.title.or(current.title);
        let default_project_id = req.default_project_id.or(current.default_project_id);
        if let Some(project_id) = default_project_id.as_deref() {
            self.db().get_project(project_id).await?;
        }
        let multi_project = req.multi_project.unwrap_or(current.multi_project);
        let retention_days = req.retention_days.unwrap_or(current.retention_days);
        sqlx::query(
            "UPDATE external_chat_groups SET title = ?, default_project_id = ?, multi_project = ?, retention_days = ?, updated_at = ? WHERE id = ?",
        )
        .bind(title)
        .bind(default_project_id)
        .bind(if multi_project { 1i64 } else { 0i64 })
        .bind(retention_days as i64)
        .bind(Utc::now().to_rfc3339())
        .bind(group_id)
        .execute(self.db().pool())
        .await?;
        Ok(self.db().get_external_chat_group(group_id).await?)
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
    ) -> EngineResult<LineWebhookIngestSummary> {
        let channel = self
            .db()
            .get_line_channel(channel_id)
            .await
            .map_err(|_| EngineError::PermissionDenied("unknown LINE channel".to_string()))?;
        if !channel.enabled {
            return Err(EngineError::PermissionDenied(
                "LINE channel is disabled".to_string(),
            ));
        }
        let Some(secret) = self.resolve_line_secret(channel_id, LINE_SECRET_CHANNEL_SECRET)? else {
            return Err(EngineError::PermissionDenied(
                "LINE channel signing secret is unavailable".to_string(),
            ));
        };
        if !verify_line_signature(&secret, raw_body, signature) {
            return Err(EngineError::PermissionDenied(
                "invalid LINE webhook signature".to_string(),
            ));
        }
        let body: LineWebhookBody = serde_json::from_slice(raw_body)?;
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
                .await?;
            if !first {
                summary.duplicate_events += 1;
                continue;
            }
            summary.accepted_events += 1;
            match event.event_type {
                LineWebhookEventType::Message => {
                    let outcome = self.process_line_message_event(&channel, &event).await?;
                    summary.stored_messages += usize::from(outcome.stored_message);
                    summary.routed_messages += usize::from(outcome.routed);
                    summary.actions_created += usize::from(outcome.action_created);
                    summary.threads_started += usize::from(outcome.thread_started);
                    if !outcome.routed && !outcome.action_created && !outcome.thread_started {
                        summary.ignored_events += 1;
                    }
                }
                LineWebhookEventType::Postback => {
                    let resolved = self.process_line_postback_event(&channel, &event).await?;
                    summary.postbacks_resolved += usize::from(resolved);
                }
                LineWebhookEventType::Join | LineWebhookEventType::Follow => {
                    if let Some((external_id, chat_type)) = line_external_chat_id(&event) {
                        if self.line_group_allowed(&channel, &external_id, chat_type) {
                            let existed = self
                                .db()
                                .get_external_chat_group_by_external_id(LINE_PLATFORM, &external_id)
                                .await?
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
                                .await?;
                            if !existed {
                                self.grant_channel_agents_group_access(&channel, &group.id)
                                    .await?;
                            }
                        }
                    }
                    summary.ignored_events += 1;
                }
                _ => summary.ignored_events += 1,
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
    ) -> EngineResult<LineMessageOutcome> {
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
            .await?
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
            .await?;
        if !existed {
            self.grant_channel_agents_group_access(channel, &group.id)
                .await?;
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
            .await?;
        outcome.stored_message = inserted;
        if !inserted {
            // LINE redelivers webhooks and large deployments may connect more than one OA channel
            // to overlapping chats. Message identity is the execution fence: a duplicate delivery
            // may update bookkeeping above, but it must never route a second agent turn/action.
            return Ok(outcome);
        }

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
                    self.send_line_messages(
                        channel,
                        &external_chat_id,
                        event.reply_token.as_deref(),
                        &[text],
                        None,
                        Some(&group.id),
                    )
                    .await?;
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
                let action = self
                    .create_pending_project_action(
                        channel,
                        &group,
                        &agent,
                        sender_external_id.as_deref().unwrap_or("unknown-line-user"),
                        CONFIRM_PROJECT_START_ACTION,
                        &cleaned_prompt,
                        vec![project_id.clone()],
                        message.quote_token.clone(),
                    )
                    .await?;
                outcome.action_created = true;
                let project = self.db().get_project(&project_id).await?;
                let card = build_project_confirm_flex(&LineProjectConfirmFlexInput {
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
                })
                .map_err(|err| {
                    EngineError::InvalidState(format!("cannot build LINE confirm card: {err}"))
                })?;
                self.send_line_messages(
                    channel,
                    &external_chat_id,
                    event.reply_token.as_deref(),
                    &[card],
                    Some(&agent),
                    Some(&group.id),
                )
                .await?;
            }
            (ProjectConfidenceLevel::High, _, Some(project_id)) => {
                self.start_project_bound_thread(
                    channel,
                    &group,
                    &agent,
                    &project_id,
                    &cleaned_prompt,
                    sender_external_id.as_deref().unwrap_or("unknown-line-user"),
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
                    let _action = self
                        .create_pending_project_action(
                            channel,
                            &group,
                            &agent,
                            sender_external_id.as_deref().unwrap_or("unknown-line-user"),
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
                    self.send_line_messages(
                        channel,
                        &external_chat_id,
                        event.reply_token.as_deref(),
                        &[text],
                        Some(&agent),
                        Some(&group.id),
                    )
                    .await?;
                    return Ok(outcome);
                }
                let action = self
                    .create_pending_project_action(
                        channel,
                        &group,
                        &agent,
                        sender_external_id.as_deref().unwrap_or("unknown-line-user"),
                        PICK_PROJECT_ACTION,
                        &cleaned_prompt,
                        candidate_ids,
                        message.quote_token.clone(),
                    )
                    .await?;
                outcome.action_created = true;
                let card = self
                    .build_project_picker_card(
                        &action,
                        &agent,
                        &cleaned_prompt,
                        resolution.candidates,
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
        let attention = self
            .db()
            .create_attention_item(
                &agent.id,
                None,
                None,
                AttentionKind::ArchitectureQuestion,
                title,
                &summary,
                &candidate_names,
            )
            .await?;
        let action = self
            .db()
            .create_pending_channel_action(NewPendingChannelAction {
                platform: LINE_PLATFORM.to_string(),
                channel_id: Some(channel.id.clone()),
                group_id: Some(group.id.clone()),
                external_chat_id: Some(group.external_group_id.clone()),
                agent_id: Some(agent.id.clone()),
                requester_external_id: requester_external_id.to_string(),
                kind: kind.to_string(),
                task_prompt: safe_prompt,
                candidate_project_ids,
                attention_item_id: Some(attention.id.clone()),
                quote_token,
                expires_at: Some(Utc::now() + Duration::hours(24)),
            })
            .await?;
        self.emit_ws(WsServerEvent::AttentionRaised {
            item: attention.clone(),
        });
        self.queue_attention_notifications(&attention).await;
        Ok(action)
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
        let repo_path = project.repo_path.as_deref();
        let title = format!("LINE: {}", compact_title(task_prompt));
        let thread = self
            .create_root_thread(&agent.id, &title, repo_path)
            .await?;
        sqlx::query("UPDATE threads SET project_id = ? WHERE id = ?")
            .bind(project_id)
            .bind(&thread.id)
            .execute(self.db().pool())
            .await?;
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
        self.db()
            .append_event(
                Some(&thread.id),
                LINE_THREAD_BOUND_EVENT,
                json!({
                    "channel_id": channel.id,
                    "group_id": group.id,
                    "external_chat_id": group.external_group_id,
                    "agent_id": agent.id,
                    "project_id": project_id,
                    "requester_external_id": requester_external_id,
                    "action_id": action_id,
                    "quote_token": quote_token,
                }),
            )
            .await?;
        let engine = Arc::clone(self);
        let thread_id = thread.id.clone();
        tokio::spawn(async move {
            if let Err(err) = engine
                .execute_turn(&thread_id, &prompt, CreatedBy::System, false)
                .await
            {
                tracing::warn!(thread_id = %thread_id, error = %err, "LINE-originated agent turn failed");
            }
        });
        Ok(thread)
    }

    async fn start_standalone_project_thread(
        self: &Arc<Self>,
        agent: &Agent,
        project_id: &str,
        task_prompt: &str,
        requester_external_id: &str,
        action_id: Option<&str>,
    ) -> EngineResult<Thread> {
        let project = self.db().get_project(project_id).await?;
        let title = format!("Project: {}", compact_title(task_prompt));
        let thread = self
            .create_root_thread(&agent.id, &title, project.repo_path.as_deref())
            .await?;
        sqlx::query("UPDATE threads SET project_id = ? WHERE id = ?")
            .bind(project_id)
            .bind(&thread.id)
            .execute(self.db().pool())
            .await?;
        self.db()
            .append_event(
                Some(&thread.id),
                "project.confirmation_bound",
                json!({
                    "agent_id": agent.id,
                    "project_id": project_id,
                    "requester_external_id": requester_external_id,
                    "action_id": action_id,
                }),
            )
            .await?;
        let prompt = format!(
            "[OpenSUI project control plane]\nProject '{}' ({}) is confirmed for this work. Repository: {}. Work only in this project/repository unless the human explicitly redirects you.\n\nConfirmed task:\n{}",
            project.name,
            project.slug,
            project.repo_path.clone().unwrap_or_else(|| "(not configured)".into()),
            self.redaction().redact_text(task_prompt),
        );
        let engine = Arc::clone(self);
        let thread_id = thread.id.clone();
        tokio::spawn(async move {
            if let Err(err) = engine
                .execute_turn(&thread_id, &prompt, CreatedBy::System, false)
                .await
            {
                tracing::warn!(thread_id = %thread_id, error = %err, "project-confirmed agent turn failed");
            }
        });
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
            .and_then(|source| source.user_id.clone())
            .unwrap_or_else(|| "unknown-line-user".to_string());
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
        if !self.line_actor_may_resolve(channel, &action, &actor_external_id) {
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
        actor_external_id: &str,
    ) -> bool {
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

    async fn resolve_channel_action_internal(
        self: &Arc<Self>,
        action_id: &str,
        decision: &str,
        selected_project_id: Option<&str>,
        resolved_by: &str,
    ) -> EngineResult<ChannelActionResolutionOutcome> {
        let status = action_status_from_decision(decision)?;
        let existing = self.db().get_pending_channel_action(action_id).await?;
        if existing.status != PendingChannelActionStatus::Pending {
            return Ok(ChannelActionResolutionOutcome {
                attention_item_id: existing.attention_item_id.clone(),
                action: existing,
                already_resolved: true,
                thread_id: None,
            });
        }

        // Validate all approval dependencies BEFORE the single-winner atomic mutation. An invalid
        // project selection or malformed action must fail closed without consuming the pending row.
        let mut approval_plan = None;
        let mut atomic_selected_project_id = None;
        if status == PendingChannelActionStatus::Approved {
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
            self.db().get_project(&project_id).await?;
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
            atomic_selected_project_id = Some(project_id.clone());
            approval_plan = Some((channel, group, agent, project_id));
        }

        let resolved = self
            .db()
            .resolve_pending_channel_action_atomic(
                action_id,
                status,
                atomic_selected_project_id.as_deref(),
                resolved_by,
                Utc::now(),
            )
            .await?;
        let Some(action) = resolved else {
            let current = self.db().get_pending_channel_action(action_id).await?;
            return Ok(ChannelActionResolutionOutcome {
                attention_item_id: current.attention_item_id.clone(),
                action: current,
                already_resolved: true,
                thread_id: None,
            });
        };

        let mut thread_id = None;
        if let Some((channel, group, agent, project_id)) = approval_plan {
            let thread = if let (Some(channel), Some(group)) = (channel, group) {
                self.start_project_bound_thread(
                    &channel,
                    &group,
                    &agent,
                    &project_id,
                    &action.task_prompt,
                    &action.requester_external_id,
                    Some(&action.id),
                    action.quote_token.as_deref(),
                )
                .await?
            } else {
                self.start_standalone_project_thread(
                    &agent,
                    &project_id,
                    &action.task_prompt,
                    &action.requester_external_id,
                    Some(&action.id),
                )
                .await?
            };
            thread_id = Some(thread.id);
        }

        if let Some(attention_id) = action.attention_item_id.as_deref() {
            let _ = self
                .db()
                .resolve_attention_item(
                    attention_id,
                    json!({
                        "source": "line_channel_action",
                        "action_id": action.id,
                        "status": action.status.as_str(),
                        "selected_project_id": action.selected_project_id,
                        "thread_id": thread_id,
                        "resolved_by": resolved_by,
                    }),
                )
                .await;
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

fn row_to_external_group(row: sqlx::sqlite::SqliteRow) -> EngineResult<ExternalChatGroupRecord> {
    Ok(ExternalChatGroupRecord {
        id: row.try_get("id")?,
        platform: row.try_get("platform")?,
        external_group_id: row.try_get("external_group_id")?,
        chat_type: row.try_get("chat_type")?,
        title: row.try_get("title")?,
        default_project_id: row.try_get("default_project_id")?,
        multi_project: row.try_get::<i64, _>("multi_project")? != 0,
        retention_days: u32::try_from(row.try_get::<i64, _>("retention_days")?).unwrap_or(0),
        last_message_at: parse_opt_db_dt(row.try_get("last_message_at")?),
        created_at: parse_db_dt(&row.try_get::<String, _>("created_at")?),
        updated_at: parse_db_dt(&row.try_get::<String, _>("updated_at")?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
