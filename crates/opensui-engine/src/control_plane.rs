use std::path::Path;

use chrono::{DateTime, Datelike, Utc};
use opensui_connect::pairing::normalize_short_code;
use opensui_connect::{
    new_pairing_correlation_id, sas_from_transcript_hash, ConnectPairingCancellationStatus,
    DevicePairingAckV1, NewPairingSessionMetadata, PairingActorOutcome, PairingCommandHeader,
    PairingPostCommitStage, PairingSessionConfig, RegisterPairingActorSession, RevocationRecord,
};
use opensui_forge::{
    ActorIdentity, CheckRun, CoalescePolicy, DeliveryOutcome, DeliveryRecordInput, ForgeRepository,
    Mergeability, PullRequestDetail, PullRequestFile, PullRequestState, ReviewDecision,
    WebhookRequest, WebhookVerifier,
};
use opensui_index::{
    ContextCitation, ContextPackBuilder, ContextPackInput, ContextRole, RepoIndexer, VerifiedRecipe,
};
use opensui_knowledge::{
    estimate_tokens, ConsumerRole, DirectiveRetriever, RetrievalContext, SkillScanner,
};
use opensui_missions::{Mission, MissionItemStatus, MissionKind, MissionStatus, PlaybookIr};
use opensui_notify::{generate_private_ics_feed, IcsEventStatus, IcsRoutineEvent};
use opensui_protocol::{AccessPolicy, OutboxKind, WsServerEvent};
use opensui_quota::{
    AuthKind, BurnRateAnalyzer, PoolStrategy, ProviderAccount, ProviderHealthState, QuotaSnapshot,
    UsageLedgerEntry,
};
use opensui_router::{
    effective_interactive_reserve_percent, PriorityClass, RouteCandidate, RouteRequest,
    SmartModelRouter, TaskRole,
};
use opensui_sandbox::{probe_container_runtime, probe_host_capabilities, ContainerRuntimeKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use ts_rs::TS;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

fn ts(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn parse_ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

/// What the reviewer saw when they submitted a pull-request decision. `Unspecified` is for
/// legacy/API callers that cannot prove which head was rendered; it is recorded unscoped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewHeadExpectation {
    Unspecified,
    Observed(Option<String>),
}

fn normalized_observed_head(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|head| !head.is_empty())
        .map(str::to_string)
}

fn verifiable_reviewed_head(value: Option<String>) -> Option<String> {
    value.filter(|head| !head.eq_ignore_ascii_case("unknown"))
}

fn lower_enum(value: &str) -> String {
    value.to_ascii_lowercase()
}

fn redacted_error(
    redaction: &opensui_vault::RedactionRegistry,
    err: impl std::fmt::Display,
) -> EngineError {
    EngineError::InvalidState(redaction.redact_text(&err.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MissionSummaryDto {
    pub id: String,
    pub title: String,
    pub mode: String,
    pub status: String,
    pub progress_pct: u32,
    pub active_items: u32,
    pub completed_items: u32,
    pub blocked_items: u32,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlaybookSummaryDto {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub node_count: usize,
    pub has_verification: bool,
    pub is_valid: bool,
    pub validation_error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QuotaProviderLimitDto {
    pub account_id: String,
    pub provider_id: String,
    pub label: String,
    #[ts(optional)]
    pub account_email: Option<String>,
    pub used_pct: f64,
    pub remaining_pct: f64,
    pub human_reserve_pct: f64,
    pub effective_human_reserve_pct: f64,
    pub burn_rate_pct_per_hour: f64,
    #[ts(optional)]
    pub reset_at: Option<DateTime<Utc>>,
    pub status: String,
    pub active_model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OwnerReviewPostingDto {
    #[ts(type = "number")]
    pub generation: i64,
    pub decision: String,
    #[ts(optional)]
    pub reviewed_head_sha: Option<String>,
    pub status: String,
    #[ts(optional)]
    pub reason: Option<String>,
    #[ts(optional)]
    pub github_review_id: Option<String>,
    #[ts(optional)]
    pub github_review_html_url: Option<String>,
    #[ts(optional)]
    pub posted_event: Option<String>,
    #[ts(type = "number")]
    pub attempt_count: i64,
    #[ts(optional)]
    pub error_detail: Option<String>,
    #[ts(optional)]
    pub first_attempted_at: Option<String>,
    #[ts(optional)]
    pub last_attempted_at: Option<String>,
    #[ts(optional)]
    pub posted_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ForgePrDto {
    pub id: String,
    pub number: u64,
    pub repo: String,
    pub provider: String,
    pub host: String,
    pub title: String,
    pub branch: String,
    pub status: String,
    pub head_sha: Option<String>,
    pub review_decision: Option<String>,
    pub owner_review_decision: Option<String>,
    pub owner_reviewed_head_sha: Option<String>,
    pub owner_reviewed_at: Option<String>,
    pub checks_state: String,
    pub risk_level: String,
    pub estimated_review_seconds: u32,
    /// Newest guide generation stored for this PR's current head (0 when none exists yet);
    /// clients refetch their cached evidence whenever this moves past what they display.
    #[ts(type = "number")]
    pub latest_guide_seq: i64,
    #[ts(optional)]
    pub url: Option<String>,
    /// Latest owner-review posting generation. Null until the owner records a decision
    /// through the posting-aware control-plane path (or for legacy pre-migration rows).
    #[ts(optional)]
    pub owner_review_posting: Option<OwnerReviewPostingDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConnectPairingDto {
    pub session_id: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_generation: Option<u64>,
    pub qr_uri: String,
    pub short_code: String,
    pub sas_fingerprint: String,
    pub sas_verified: bool,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SandboxCapabilitiesDto {
    pub active_tier: String,
    pub bwrap_available: bool,
    #[ts(optional)]
    pub container_runtime: Option<String>,
    pub tiers: Vec<SandboxTierDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SandboxTierDto {
    pub tier: String,
    pub available: bool,
    pub label: String,
}

fn mission_summary(
    mission: &Mission,
    items: &[opensui_missions::MissionItem],
) -> MissionSummaryDto {
    let total = items.len() as u32;
    let completed = items
        .iter()
        .filter(|i| i.status == MissionItemStatus::Done)
        .count() as u32;
    let blocked = items
        .iter()
        .filter(|i| {
            matches!(
                i.status,
                MissionItemStatus::BlockedNeedsHuman | MissionItemStatus::Failed
            )
        })
        .count() as u32;
    let active = items.iter().filter(|i| !i.status.is_terminal()).count() as u32;
    let progress_pct = if total == 0 {
        if mission.status.is_terminal() {
            100
        } else {
            0
        }
    } else {
        ((completed as f64 / total as f64) * 100.0).round() as u32
    };
    MissionSummaryDto {
        id: mission.id.clone(),
        title: mission.name.clone(),
        mode: canonical_mission_kind(mission.kind.as_str()).to_string(),
        status: mission.status.as_str().to_string(),
        progress_pct,
        active_items: active,
        completed_items: completed,
        blocked_items: blocked,
        updated_at: mission.updated_at,
    }
}

fn canonical_mission_kind(value: &str) -> &'static str {
    match value.trim().replace('-', "_").to_ascii_uppercase().as_str() {
        "GREENFIELD" | "GREENFIELD_BUILD" | "AUTONOMOUS_SDLC" => "GREENFIELD_BUILD",
        "PARITY_SYNC" | "CROSS_PLATFORM_PARITY_SYNC" => "PARITY_SYNC",
        "BACKLOG_SWEEP" | "BACKLOG_DRAIN" | "REPO_MAINTENANCE" => "BACKLOG_SWEEP",
        "PR_WATCH" | "ZERO_TOKEN_WATCH" => "PR_WATCH",
        "DEPENDENCY_UPGRADE" => "DEPENDENCY_UPGRADE",
        _ => "CUSTOM",
    }
}

fn parse_mission_kind(input: &str) -> EngineResult<MissionKind> {
    let normalized = input.trim().replace('-', "_").to_ascii_uppercase();
    let canonical = match normalized.as_str() {
        "GREENFIELD" | "GREENFIELD_BUILD" | "AUTONOMOUS_SDLC" => "GREENFIELD_BUILD",
        "PARITY_SYNC" | "CROSS_PLATFORM_PARITY_SYNC" => "PARITY_SYNC",
        "BACKLOG_SWEEP" | "BACKLOG_DRAIN" | "REPO_MAINTENANCE" => "BACKLOG_SWEEP",
        "PR_WATCH" | "ZERO_TOKEN_WATCH" => "PR_WATCH",
        "DEPENDENCY_UPGRADE" => "DEPENDENCY_UPGRADE",
        "CUSTOM" => "CUSTOM",
        // Legacy database spellings remain accepted input, but are projected canonically.
        "CONTINUOUS_MAINTENANCE" | "INCIDENT_TRIAGE" | "COGNITION_MAINTENANCE" => "CUSTOM",
        _ => {
            return Err(EngineError::InvalidState(format!(
                "unknown mission mode '{input}'"
            )))
        }
    };
    MissionKind::parse(canonical).map_err(|e| EngineError::InvalidState(e.to_string()))
}

fn risk_and_review_seconds(additions: u32, deletions: u32, files: u32) -> (&'static str, u32) {
    let lines = additions + deletions;
    let (risk, base) = if files >= 12 || lines >= 800 {
        ("high", 55)
    } else if files >= 4 || lines >= 150 {
        ("medium", 35)
    } else {
        ("low", 20)
    };
    (risk, (base + files.saturating_mul(3)).clamp(20, 90))
}

fn model_quality(model: &str, task_role: TaskRole, require_reasoning: bool) -> f64 {
    let m = model.to_ascii_lowercase();
    let mut score: f64 = 0.68;
    if m.contains("opus") || m.contains("gpt") || m.contains("gemini") {
        score += 0.12;
    }
    if m.contains("codex") || m.contains("sol") || m.contains("code") {
        score += 0.08;
    }
    if require_reasoning
        || matches!(
            task_role,
            TaskRole::Architecture | TaskRole::AdversarialReview
        )
    {
        if m.contains("opus") || m.contains("pro") || m.contains("reason") || m.contains("gpt") {
            score += 0.1;
        } else {
            score -= 0.08;
        }
    }
    score.clamp(0.2, 1.0)
}

fn first_description(markdown: &str) -> String {
    markdown
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty() && !l.starts_with('#') && !l.starts_with("```") && !l.starts_with('-')
        })
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(180)
        .collect()
}

fn redact_json_text(redaction: &opensui_vault::RedactionRegistry, text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => serde_json::to_string(&redaction.redact_json(&value))
            .unwrap_or_else(|_| redaction.redact_text(text)),
        Err(_) => redaction.redact_text(text),
    }
}

fn canonical_repo_root(repo_path: &str) -> EngineResult<std::path::PathBuf> {
    if repo_path.trim().is_empty() || repo_path == "/" {
        return Err(EngineError::PermissionDenied(
            "repo_path must identify a workspace subdirectory".into(),
        ));
    }
    let input = Path::new(repo_path);
    if input
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(EngineError::PermissionDenied(
            "repo_path may not contain parent-directory traversal".into(),
        ));
    }
    let canonical = std::fs::canonicalize(input)
        .map_err(|_| EngineError::PermissionDenied("repo_path cannot be canonicalized".into()))?;
    if canonical.as_os_str() == "/" {
        return Err(EngineError::PermissionDenied(
            "filesystem root is not an allowed repository scope".into(),
        ));
    }
    Ok(canonical)
}

impl OrchestratorEngine {
    // ------------------------------------------------------------------
    // Missions and playbooks
    // ------------------------------------------------------------------

    pub async fn list_mission_summaries(&self) -> EngineResult<Vec<MissionSummaryDto>> {
        let missions = self.mission_repo.list_missions().await?;
        let mut out = Vec::new();
        for mission in missions {
            let items = self.mission_repo.list_mission_items(&mission.id).await?;
            out.push(mission_summary(&mission, &items));
        }
        out.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        Ok(out)
    }

    pub async fn mission_status(&self, mission_id: Option<&str>) -> EngineResult<Value> {
        if let Some(id) = mission_id {
            let mission = self.mission_repo.get_mission(id).await?;
            let items = self.mission_repo.list_mission_items(id).await?;
            let summary = mission_summary(&mission, &items);
            return Ok(json!({
                "mission": summary,
                "items": items.iter().map(|item| json!({
                    "id": item.id,
                    "item_key": item.item_key,
                    "title": item.title,
                    "status": lower_enum(item.status.as_str()),
                    "verification_status": lower_enum(item.verification_status.as_str()),
                    "review_status": lower_enum(item.review_status.as_str()),
                    "target_paths": item.target_paths,
                    "updated_at": item.updated_at,
                })).collect::<Vec<_>>()
            }));
        }
        Ok(json!({ "missions": self.list_mission_summaries().await? }))
    }

    pub async fn create_mission(
        &self,
        title: &str,
        mode: &str,
        repo_path: Option<&str>,
        goal: Option<&str>,
    ) -> EngineResult<MissionSummaryDto> {
        self.create_mission_with_config(title, mode, repo_path, goal, None)
            .await
    }

    pub async fn create_mission_with_config(
        &self,
        title: &str,
        mode: &str,
        repo_path: Option<&str>,
        goal: Option<&str>,
        config: Option<&Value>,
    ) -> EngineResult<MissionSummaryDto> {
        if title.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "mission title cannot be empty".into(),
            ));
        }
        let owner_agent_id: Option<String> = sqlx::query_scalar(
            "SELECT id FROM agents WHERE hidden_at IS NULL ORDER BY created_at ASC LIMIT 1",
        )
        .fetch_optional(self.db().pool())
        .await?;
        let owner_agent_id = match owner_agent_id {
            Some(id) => id,
            None => {
                // The HTTP mission contract is self-contained: on a fresh daemon, provision
                // a conservative local orchestrator identity purely as the durable owner.
                let caps = self.providers().list_capabilities();
                let cap = caps
                    .iter()
                    .find(|c| c.binary_available)
                    .or_else(|| caps.first());
                let workspace = repo_path
                    .map(str::to_string)
                    .or_else(|| {
                        std::env::current_dir()
                            .ok()
                            .map(|p| p.to_string_lossy().to_string())
                    })
                    .unwrap_or_else(|| ".".into());
                self.create_agent(opensui_protocol::CreateAgentRequest {
                    name: "Mizu".into(),
                    role_title: "Mission Orchestrator".into(),
                    execution_role: opensui_protocol::ExecutionRole::Orchestrator,
                    workspace_path: workspace,
                    standing_instructions:
                        "Own mission control-plane state conservatively; ask before risky actions."
                            .into(),
                    droplet_config: opensui_protocol::SuiDropletConfig::default(),
                    primary_provider: cap
                        .map(|c| c.provider_id.clone())
                        .unwrap_or_else(|| "claude-code".into()),
                    primary_provider_instance_id: None,
                    primary_model: cap
                        .and_then(|c| c.models.first())
                        .cloned()
                        .unwrap_or_else(|| "claude-opus-5-5".into()),
                    reasoning_effort: "high".into(),
                    backup_models: vec![],
                    delegation_policy: opensui_protocol::DelegationPolicy::default(),
                    access_policy: AccessPolicy::AskFirst,
                    busy_message_mode: opensui_protocol::BusyMessageMode::Queue,
                    handoff_token_cap: 8_000,
                    auto_compact_threshold_pct: 75,
                })
                .await?
                .id
            }
        };
        let now = Utc::now();
        let mut mission_config = json!({ "created_by": "api" });
        if let Some(config) = config {
            let redacted_config = self.redaction().redact_json(config);
            if let (Some(base), Some(extra)) =
                (mission_config.as_object_mut(), redacted_config.as_object())
            {
                for (key, value) in extra {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
        let mission = Mission {
            id: opensui_missions::new_id("mis"),
            kind: parse_mission_kind(mode)?,
            name: title.trim().to_string(),
            goal_prompt: self.redaction().redact_text(goal.unwrap_or(title)),
            owner_agent_id: owner_agent_id.clone(),
            orchestrator_thread_id: None,
            status: MissionStatus::Active,
            config: mission_config.clone(),
            policy: json!({ "interactive_reserve_percent": 20.0 }),
            target_repos: repo_path.into_iter().map(str::to_string).collect(),
            confidence_score: None,
            confidence_level: None,
            current_plan_version: 0,
            last_progress_at: Some(now),
            next_wake_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        };
        // A mission is a living control-plane object, not a database-only projection.
        // Give it a dedicated durable orchestrator thread before the first scheduler tick.
        let orchestrator_thread = self
            .create_root_thread(
                &owner_agent_id,
                &format!("Mission orchestrator: {}", mission.name),
                repo_path,
            )
            .await?;
        let mut mission = mission;
        mission.orchestrator_thread_id = Some(orchestrator_thread.id.clone());
        self.mission_repo.insert_mission(&mission).await?;
        self.initialize_mission_plan(
            &mission,
            Some(&orchestrator_thread.id),
            Some(&mission_config),
        )
        .await?;
        self.mission_repo
            .record_mission_event(
                &mission.id,
                None,
                "mission.created",
                json!({"title": mission.name, "orchestrator_thread_id": orchestrator_thread.id}),
                "system",
                now,
            )
            .await?;
        let items = self.mission_repo.list_mission_items(&mission.id).await?;
        Ok(mission_summary(&mission, &items))
    }

    pub async fn get_mission_summary(&self, mission_id: &str) -> EngineResult<MissionSummaryDto> {
        let mission = self.mission_repo.get_mission(mission_id).await?;
        let items = self.mission_repo.list_mission_items(mission_id).await?;
        Ok(mission_summary(&mission, &items))
    }

    pub async fn set_mission_paused(
        &self,
        mission_id: &str,
        paused: bool,
    ) -> EngineResult<MissionSummaryDto> {
        let mut mission = self.mission_repo.get_mission(mission_id).await?;
        let next = if paused {
            MissionStatus::Paused
        } else {
            MissionStatus::Active
        };
        let now = Utc::now();
        mission.transition_to(next, now)?;
        self.mission_repo
            .update_mission_status(mission_id, next, now)
            .await?;
        self.mission_repo
            .record_mission_event(
                mission_id,
                None,
                if paused {
                    "mission.paused"
                } else {
                    "mission.resumed"
                },
                json!({"status": next.as_str()}),
                "user",
                now,
            )
            .await?;
        self.get_mission_summary(mission_id).await
    }

    pub async fn list_playbooks(&self) -> EngineResult<Vec<PlaybookSummaryDto>> {
        let rows = sqlx::query(
            "SELECT id, slug, title, description, markdown, node_count, is_valid, updated_at FROM playbook_templates ORDER BY updated_at DESC",
        )
        .fetch_all(self.db().pool())
        .await?;
        rows.into_iter()
            .map(|row| {
                let markdown: String = row.get("markdown");
                let parsed = PlaybookIr::from_markdown(&markdown).ok();
                let validation_error = if parsed.is_none() {
                    PlaybookIr::from_markdown(&markdown)
                        .err()
                        .map(|error| self.redaction().redact_text(&error.to_string()))
                } else {
                    None
                };
                let is_valid = validation_error.is_none();
                let has_verification = parsed.as_ref().is_some_and(|ir| {
                    ir.nodes.values().any(|node| {
                        matches!(
                            node.kind,
                            opensui_missions::PlaybookNodeKind::ClosedLoopVerify(_)
                        )
                    })
                });
                Ok(PlaybookSummaryDto {
                    id: row.get("id"),
                    slug: row.get("slug"),
                    title: row.get("title"),
                    description: row.get("description"),
                    node_count: row.get::<i64, _>("node_count") as usize,
                    has_verification,
                    is_valid,
                    validation_error,
                    updated_at: parse_ts(&row.get::<String, _>("updated_at")),
                })
            })
            .collect()
    }

    pub async fn create_playbook(
        &self,
        slug: &str,
        title: &str,
        markdown: &str,
    ) -> EngineResult<PlaybookSummaryDto> {
        if slug.trim().is_empty() || title.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "playbook slug/title cannot be empty".into(),
            ));
        }
        let safe_markdown = self.redaction().redact_text(markdown);
        let parsed_result = PlaybookIr::from_markdown(&safe_markdown);
        let validation_error = parsed_result
            .as_ref()
            .err()
            .map(|error| self.redaction().redact_text(&error.to_string()));
        let parsed = parsed_result.ok();
        let is_valid = validation_error.is_none();
        let _ir_value = if let Some(ir) = &parsed {
            serde_json::to_value(ir)?
        } else {
            json!({ "format": "markdown", "title": title, "markdown": safe_markdown })
        };
        let now = Utc::now();
        let id = opensui_missions::new_id("pbt");
        let description = first_description(&safe_markdown);
        let node_count = parsed.as_ref().map(|ir| ir.nodes.len()).unwrap_or(0) as i64;
        let has_verification = parsed.as_ref().is_some_and(|ir| {
            ir.nodes.values().any(|node| {
                matches!(
                    node.kind,
                    opensui_missions::PlaybookNodeKind::ClosedLoopVerify(_)
                )
            })
        });
        let row = sqlx::query(
            r#"INSERT INTO playbook_templates (
                id, slug, title, description, markdown, node_count, is_valid, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(slug) DO UPDATE SET
              title = excluded.title,
              description = excluded.description,
              markdown = excluded.markdown,
              node_count = excluded.node_count,
              is_valid = excluded.is_valid,
              updated_at = excluded.updated_at
            RETURNING id, slug, title, description, node_count, is_valid, updated_at"#,
        )
        .bind(&id)
        .bind(slug)
        .bind(title)
        .bind(&description)
        .bind(&safe_markdown)
        .bind(node_count)
        .bind(is_valid as i64)
        .bind(ts(now))
        .bind(ts(now))
        .fetch_one(self.db().pool())
        .await?;
        Ok(PlaybookSummaryDto {
            id: row.get("id"),
            slug: row.get("slug"),
            title: row.get("title"),
            description: row.get("description"),
            node_count: row.get::<i64, _>("node_count") as usize,
            has_verification,
            is_valid: row.get::<i64, _>("is_valid") != 0,
            validation_error: if row.get::<i64, _>("is_valid") != 0 {
                None
            } else {
                validation_error.clone()
            },
            updated_at: parse_ts(&row.get::<String, _>("updated_at")),
        })
    }

    // ------------------------------------------------------------------
    // Quota, exact cost ledger, and smart routing
    // ------------------------------------------------------------------

    pub async fn quota_limits(&self) -> EngineResult<Value> {
        let accounts = self.quota_repo.list_provider_accounts(None, false).await?;
        let analyzer = BurnRateAnalyzer::default();
        let policy = opensui_quota::BudgetPolicy::default();
        let mut providers = Vec::new();
        for account in accounts {
            let latest = self.quota_repo.latest_snapshot(&account.id).await?;
            let history = self.quota_repo.snapshot_history(&account.id, 24).await?;
            let snapshots: Vec<QuotaSnapshot> = history.into_iter().map(|s| s.snapshot).collect();
            let worst = latest.as_ref().and_then(|s| s.snapshot.worst_window());
            let used = worst
                .map(|w| w.used_percent)
                .unwrap_or(0.0)
                .clamp(0.0, 100.0);
            let burn_per_hour = worst
                .and_then(|w| analyzer.analyze(&w.id, &snapshots, Utc::now()))
                .map(|p| p.burn_rate_percent_per_minute * 60.0)
                .unwrap_or(0.0);
            let account_reserve = account.interactive_reserve_percent.clamp(0.0, 95.0);
            let reserve = effective_interactive_reserve_percent(&policy, &account);
            let status = if latest.is_none() {
                "unknown"
            } else if used >= 100.0 {
                "exhausted"
            } else if used >= 100.0 - reserve {
                "reserve_only"
            } else if used >= 85.0 {
                "throttled"
            } else if used >= 70.0 {
                "warning"
            } else {
                "ok"
            };
            let caps = self.providers().list_capabilities();
            let active_model = worst
                .and_then(|w| w.model_ids.as_ref().and_then(|ids| ids.first()).cloned())
                .or_else(|| {
                    caps.iter()
                        .find(|c| c.provider_id == account.provider)
                        .and_then(|c| c.models.first())
                        .cloned()
                })
                .unwrap_or_else(|| account.provider.clone());
            providers.push(QuotaProviderLimitDto {
                account_id: account.id.clone(),
                provider_id: account.provider.clone(),
                label: account
                    .label
                    .clone()
                    .unwrap_or_else(|| account.provider.clone()),
                account_email: account.email.clone(),
                used_pct: used,
                remaining_pct: (100.0 - used).max(0.0),
                human_reserve_pct: account_reserve,
                effective_human_reserve_pct: reserve,
                burn_rate_pct_per_hour: burn_per_hour,
                reset_at: worst.and_then(|w| w.resets_at),
                status: status.to_string(),
                active_model,
            });
        }
        Ok(json!({
            "providers": self.vault().redaction().redact_json(&serde_json::to_value(providers)?),
            "global_human_reserve_pct": 20.0
        }))
    }

    pub async fn ingest_quota_snapshot(&self, body: Value) -> EngineResult<Value> {
        let snapshot_value = body
            .get("snapshot")
            .cloned()
            .unwrap_or_else(|| body.clone());
        let mut snapshot: QuotaSnapshot = serde_json::from_value(snapshot_value)
            .map_err(|e| EngineError::InvalidState(format!("invalid quota snapshot: {e}")))?;
        if snapshot.provider_account_id.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "quota snapshot requires provider_account_id".into(),
            ));
        }
        let exists = self
            .quota_repo
            .get_provider_account(&snapshot.provider_account_id)
            .await
            .is_ok();
        if !exists {
            let provider = body
                .get("provider")
                .and_then(Value::as_str)
                .or_else(|| {
                    body.get("account")
                        .and_then(|a| a.get("provider"))
                        .and_then(Value::as_str)
                })
                .or_else(|| snapshot.provider_account_id.split(':').next())
                .unwrap_or("unknown")
                .to_string();
            let now = Utc::now();
            let account = ProviderAccount {
                id: snapshot.provider_account_id.clone(),
                provider,
                environment_id: "local".into(),
                label: body
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                email: body
                    .get("account_email")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                workspace_id: None,
                plan: None,
                auth_kind: AuthKind::SubscriptionOAuth,
                credential_ref: None,
                credential_fingerprint: Some(format!(
                    "fp:{}",
                    blake3::hash(snapshot.provider_account_id.as_bytes()).to_hex()
                )),
                pool_strategy: PoolStrategy::LeastLoaded,
                interactive_reserve_percent: 20.0,
                enabled: true,
                health_state: ProviderHealthState::Unknown,
                health_message: None,
                last_probe_at: None,
                created_at: now,
                updated_at: now,
            };
            self.quota_repo.upsert_provider_account(&account).await?;
        }
        snapshot.raw_hash = Some(
            blake3::hash(serde_json::to_string(&snapshot)?.as_bytes())
                .to_hex()
                .to_string(),
        );
        let id = self.quota_repo.record_snapshot(&snapshot).await?;
        Ok(
            json!({ "snapshot_id": id, "provider_account_id": snapshot.provider_account_id, "accepted": true }),
        )
    }

    pub async fn ingest_usage_ledger_entry(
        &self,
        mut entry: UsageLedgerEntry,
    ) -> EngineResult<bool> {
        entry.metadata = self.vault().redaction().redact_json(&entry.metadata);
        Ok(self.quota_repo.insert_usage_ledger_entry(&entry).await?)
    }

    pub async fn quota_costs(&self) -> EngineResult<Value> {
        let now = Utc::now();
        let today = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .to_rfc3339();
        let month = now
            .date_naive()
            .with_day(1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .to_rfc3339();
        let total_today: Option<f64> =
            sqlx::query_scalar("SELECT SUM(cost_usd) FROM usage_ledger WHERE occurred_at >= ?")
                .bind(&today)
                .fetch_one(self.db().pool())
                .await?;
        let total_month: Option<f64> =
            sqlx::query_scalar("SELECT SUM(cost_usd) FROM usage_ledger WHERE occurred_at >= ?")
                .bind(&month)
                .fetch_one(self.db().pool())
                .await?;
        let rows = sqlx::query(
            "SELECT provider, SUM(uncached_input_tokens) input_tokens, SUM(output_tokens) output_tokens, SUM(cached_input_tokens) cached_tokens, SUM(cost_usd) cost_usd FROM usage_ledger WHERE occurred_at >= ? GROUP BY provider ORDER BY cost_usd DESC",
        ).bind(&month).fetch_all(self.db().pool()).await?;
        let by_provider = rows
            .into_iter()
            .map(|r| {
                json!({
                    "provider_id": r.get::<String,_>("provider"),
                    "input_tokens": r.get::<Option<i64>,_>("input_tokens").unwrap_or(0),
                    "output_tokens": r.get::<Option<i64>,_>("output_tokens").unwrap_or(0),
                    "cached_tokens": r.get::<Option<i64>,_>("cached_tokens").unwrap_or(0),
                    "cost_usd": r.get::<Option<f64>,_>("cost_usd").unwrap_or(0.0),
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "total_usd_today": total_today.unwrap_or(0.0),
            "total_usd_month": total_month.unwrap_or(0.0),
            "by_provider": by_provider,
        }))
    }

    pub async fn route_task(&self, body: &Value) -> EngineResult<Value> {
        let task_kind = body
            .get("task_kind")
            .and_then(Value::as_str)
            .unwrap_or("implementation");
        let task_role = match task_kind {
            "research" => TaskRole::Research,
            "repair" | "self_healing" => TaskRole::Repair,
            "review" | "adversarial_review" => TaskRole::AdversarialReview,
            "verification" | "verification_analysis" => TaskRole::VerificationAnalysis,
            "routine" | "routine_sweep" => TaskRole::RoutineSweep,
            "architecture" => TaskRole::Architecture,
            "bulk" | "bulk_parity_batch" => TaskRole::BulkParityBatch,
            _ => TaskRole::Implementation,
        };
        let priority = if matches!(
            task_role,
            TaskRole::RoutineSweep | TaskRole::BulkParityBatch
        ) {
            PriorityClass::BackgroundRoutine
        } else if task_kind.contains("interactive") || task_kind.contains("user") {
            PriorityClass::InteractiveUser
        } else {
            PriorityClass::MissionNormal
        };
        let require_reasoning = body
            .get("require_reasoning")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let prompt_tokens = body
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(2_000)
            .clamp(1, 2_000_000);
        let pricing = opensui_quota::PricingEngine::default();
        let mut accounts = self.quota_repo.list_provider_accounts(None, true).await?;
        let capabilities = self.providers().list_capabilities();
        // Routing remains useful on a fresh installation before the first quota probe:
        // synthesize non-persisted, zero-cost account projections for installed provider
        // adapters. Real probe-backed accounts always supersede this fallback.
        if accounts.is_empty() {
            let now = Utc::now();
            for cap in capabilities.iter().filter(|c| c.binary_available) {
                let account = ProviderAccount {
                    id: format!("unprobed:{}", cap.provider_id),
                    provider: cap.provider_id.clone(),
                    environment_id: self.environment_id.clone(),
                    label: Some(cap.display_name.clone()),
                    email: None,
                    workspace_id: None,
                    plan: None,
                    auth_kind: AuthKind::LocalServer,
                    credential_ref: None,
                    credential_fingerprint: Some(format!(
                        "fp:{}",
                        blake3::hash(format!("unprobed:{}", cap.provider_id).as_bytes()).to_hex()
                    )),
                    pool_strategy: PoolStrategy::LeastLoaded,
                    interactive_reserve_percent: 20.0,
                    enabled: true,
                    health_state: ProviderHealthState::Unknown,
                    health_message: None,
                    last_probe_at: None,
                    created_at: now,
                    updated_at: now,
                };
                // Preview routing is read-only: unprobed projections are never persisted.
                accounts.push(account);
            }
        }
        let mut candidates = Vec::new();
        for account in accounts {
            let snapshot = self
                .quota_repo
                .latest_snapshot(&account.id)
                .await?
                .map(|s| s.snapshot);
            let models = capabilities
                .iter()
                .find(|c| c.provider_id == account.provider)
                .map(|c| c.models.clone())
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| vec![account.provider.clone()]);
            let installed = capabilities
                .iter()
                .find(|c| c.provider_id == account.provider)
                .map(|c| c.binary_available)
                .unwrap_or(true);
            for model in models {
                candidates.push(RouteCandidate {
                    provider: account.provider.clone(),
                    account: account.clone(),
                    model: model.clone(),
                    quality_fit: model_quality(&model, task_role, require_reasoning),
                    expected_cost_usd: pricing
                        .price_tokens(
                            &model,
                            opensui_quota::TokenUsage {
                                uncached_input_tokens: prompt_tokens as i64,
                                output_tokens: (prompt_tokens / 4).max(1) as i64,
                                reasoning_tokens: if require_reasoning {
                                    (prompt_tokens / 10) as i64
                                } else {
                                    0
                                },
                                ..opensui_quota::TokenUsage::default()
                            },
                        )
                        .map(|cost| cost.total_cost_usd),
                    latency_ms: Some(1_000),
                    cache_affinity: 0.5,
                    reliability: if matches!(account.health_state, ProviderHealthState::Ok) {
                        0.95
                    } else {
                        0.7
                    },
                    quota: snapshot.clone(),
                    installed,
                    authenticated: true,
                    permission_allowed: true,
                    supports_required_capabilities: true,
                    known_failure_cooldown: false,
                    manual_retry_allowed: false,
                    shared_quota_group: Some(format!("{}:shared", account.id)),
                });
            }
        }
        let request = RouteRequest {
            priority_class: priority,
            task_role,
            ..RouteRequest::default()
        };
        let policy = opensui_quota::BudgetPolicy::default();
        let decision = self
            .router_repo
            .route_and_persist(&SmartModelRouter::default(), &request, &candidates, &policy)
            .await
            .map_err(|e| redacted_error(self.redaction(), e))?;
        let chosen = candidates.iter().find(|c| {
            c.provider == decision.chosen_provider
                && c.account.id == decision.chosen_provider_account_id
                && c.model == decision.chosen_model
        });
        let used = chosen
            .and_then(|c| c.quota.as_ref())
            .and_then(|q| q.worst_window())
            .map(|w| w.used_percent)
            .unwrap_or(0.0);
        let reserve = chosen
            .map(|c| effective_interactive_reserve_percent(&policy, &c.account))
            .unwrap_or(policy.interactive_reserve_percent);
        let reserve_headroom = (100.0 - used).min(reserve).max(0.0);
        Ok(json!({
            "provider_id": decision.chosen_provider,
            "model_id": decision.chosen_model,
            "reason": decision.explanation.summary,
            "fallback_chain": decision.backup_chain.iter().map(|b| format!("{}/{}", b.provider, b.model)).collect::<Vec<_>>(),
            "reserved_human_headroom_pct": reserve_headroom,
        }))
    }

    pub async fn quota_status_with_route(&self, task_kind: Option<&str>) -> EngineResult<Value> {
        let limits = self.quota_limits().await?;
        let route = self
            .route_task(&json!({ "task_kind": task_kind.unwrap_or("implementation") }))
            .await
            .ok();
        Ok(json!({ "quota": limits, "recommended_route": route }))
    }

    // ------------------------------------------------------------------
    // Knowledge directives and immutable repository context packs
    // ------------------------------------------------------------------

    pub async fn list_knowledge_directives(&self) -> EngineResult<Value> {
        let records = self.knowledge_repo.list_enabled_directives().await?;
        let out = records.into_iter().map(|r| json!({
            "id": r.id,
            "name": r.name,
            "scope": format!("{}/{}", r.scope_kind.to_ascii_lowercase(), r.scope_id),
            "path": r.path,
            "token_estimate": estimate_tokens(&r.body_md),
            "status": if r.conflict_state == "NONE" { "active".to_string() } else { r.conflict_state.to_ascii_lowercase() },
        })).collect::<Vec<_>>();
        Ok(Value::Array(out))
    }

    pub async fn scan_knowledge_directives(&self, repo_path: &str) -> EngineResult<Value> {
        let canonical_root = canonical_repo_root(repo_path)?;
        let mut report = SkillScanner::new().scan(&canonical_root)?;
        // Redact before persistence while retaining the original content hash used for
        // canonical/duplicate/conflict identity. The hash is metadata; repo prose and
        // frontmatter stored in SQLite must never contain registered secret material.
        for scanned in &mut report.directives {
            let doc = &mut scanned.document;
            doc.name = self.redaction().redact_text(&doc.name);
            doc.description = self.redaction().redact_text(&doc.description);
            doc.argument_hint = doc
                .argument_hint
                .as_deref()
                .map(|v| self.redaction().redact_text(v));
            doc.allowed_tools
                .iter_mut()
                .for_each(|v| *v = self.redaction().redact_text(v));
            doc.vendor_triggers
                .iter_mut()
                .for_each(|v| *v = self.redaction().redact_text(v));
            doc.macro_name = doc
                .macro_name
                .as_deref()
                .map(|v| self.redaction().redact_text(v));
            doc.body_md = self.redaction().redact_text(&doc.body_md);
            doc.frontmatter_json = self.redaction().redact_json(&doc.frontmatter_json);
            if let Ok(spec) = serde_json::to_value(&doc.opensui) {
                if let Ok(redacted_spec) =
                    serde_json::from_value(self.redaction().redact_json(&spec))
                {
                    doc.opensui = redacted_spec;
                }
            }
        }
        let scanned = report.directives.len() + report.errors.len();
        let count = self
            .knowledge_repo
            .sync_scan_report(&report, repo_path, Some(repo_path))
            .await?
            .len();
        self.redact_sqlite_text_columns("directive_versions", &["body_md", "frontmatter_json"])
            .await?;
        self.redact_sqlite_text_columns(
            "directives",
            &[
                "description",
                "scope_json",
                "trigger_json",
                "pinned_repos_json",
            ],
        )
        .await?;
        Ok(json!({ "scanned": scanned, "directives": count, "conflicts": report.conflicts.len() }))
    }

    pub async fn search_directives(
        &self,
        args: &Value,
        profile: opensui_protocol::RuntimeInstructionsProfile,
    ) -> EngineResult<Value> {
        let query = args.get("query").and_then(Value::as_str).unwrap_or("");
        if query.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "directive search query cannot be empty".into(),
            ));
        }
        let repo_id = args
            .get("repo_id")
            .or_else(|| args.get("repo_path"))
            .and_then(Value::as_str)
            .unwrap_or("local");
        let role = match profile {
            opensui_protocol::RuntimeInstructionsProfile::Orchestrator => {
                ConsumerRole::Orchestrator
            }
            opensui_protocol::RuntimeInstructionsProfile::Routine => ConsumerRole::Routine,
            opensui_protocol::RuntimeInstructionsProfile::Worker => ConsumerRole::Worker,
        };
        let mut ctx = RetrievalContext::for_repo(repo_id, role);
        ctx.query = query.to_string();
        ctx.target_paths = args
            .get("target_paths")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        ctx.visible_scope_ids = vec![repo_id.to_string(), "global".into(), "personal".into()];
        let retriever =
            DirectiveRetriever::new(self.knowledge_repo.clone(), self.redaction().clone());
        let hits = retriever.retrieve(&ctx).await?;
        Ok(json!({ "directives": hits.iter().map(|h| json!({
            "id": h.directive_id,
            "name": h.name,
            "kind": h.directive_kind,
            "score": h.score,
            "token_count": h.token_count,
            "citation": h.citation,
            "excerpt": h.rendered_excerpt,
        })).collect::<Vec<_>>() }))
    }

    pub async fn build_context_pack(
        &self,
        repo_path: &str,
        query: &str,
        token_budget: Option<usize>,
    ) -> EngineResult<Value> {
        if query.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "context pack query cannot be empty".into(),
            ));
        }
        let canonical_root = canonical_repo_root(repo_path)?;
        let root = canonical_root.as_path();
        if !root.is_dir() {
            return Err(EngineError::InvalidState(format!(
                "repo_path '{}' is not a directory",
                repo_path
            )));
        }
        let indexer = RepoIndexer::new();
        let report = indexer
            .index_repository(&self.index_repo, root, None)
            .await?;
        self.redact_indexed_repository_content().await?;
        let snapshot = indexer.scan_snapshot(root)?;
        let budget = token_budget.unwrap_or(8_000).clamp(1_000, 64_000);
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| s.len() >= 2)
            .collect();
        let mut scored: Vec<(f64, opensui_index::Symbol)> = snapshot
            .symbols
            .iter()
            .filter_map(|sym| {
                let hay = format!("{} {} {}", sym.name, sym.qualified_name, sym.file_path)
                    .to_ascii_lowercase();
                let matches = terms.iter().filter(|t| hay.contains(t.as_str())).count() as f64;
                (matches > 0.0).then(|| {
                    (
                        matches + sym.importance_score + if sym.exported { 0.2 } else { 0.0 },
                        sym.clone(),
                    )
                })
            })
            .collect();
        if scored.is_empty() {
            scored = snapshot
                .symbols
                .iter()
                .take(8)
                .map(|s| (s.importance_score, s.clone()))
                .collect();
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let target_symbols: Vec<_> = scored.iter().take(10).map(|(_, s)| s.clone()).collect();
        let recipes = snapshot
            .recipes
            .iter()
            .take(8)
            .map(|recipe| VerifiedRecipe {
                recipe: recipe.clone(),
                last_verified_at: None,
                last_exit_code: None,
            })
            .collect();
        let mut retrieval = RetrievalContext::for_repo(repo_path, ConsumerRole::Worker);
        retrieval.query = query.to_string();
        retrieval.target_paths = target_symbols
            .iter()
            .take(4)
            .map(|s| s.file_path.clone())
            .collect();
        retrieval.visible_scope_ids =
            vec![repo_path.to_string(), "global".into(), "personal".into()];
        let directive_hits =
            DirectiveRetriever::new(self.knowledge_repo.clone(), self.redaction().clone())
                .retrieve(&retrieval)
                .await
                .unwrap_or_default();
        let directives_and_memory = directive_hits
            .iter()
            .take(6)
            .map(|hit| ContextCitation {
                text: format!("{}\n{}", hit.name, hit.rendered_excerpt),
                path: Some(hit.citation.clone()),
                start_line: None,
                end_line: None,
                source_kind: format!("directive:{}", hit.directive_kind),
            })
            .collect::<Vec<_>>();
        let mut pack = ContextPackBuilder::new().build(ContextPackInput {
            mission_title: query.to_string(),
            mission_id: None,
            mission_item_id: None,
            repo_name: root
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(repo_path)
                .to_string(),
            repo_index_id: Some(report.repo_index_id.clone()),
            head_sha: report.head_sha.clone(),
            index_version: report.indexing_version.max(0) as u64,
            role: ContextRole::Implementation,
            token_budget: budget,
            constraints: vec![self.redaction().redact_text(query)],
            acceptance_criteria: Vec::new(),
            forbidden_actions: vec!["Do not expose secrets or credentials".into()],
            architecture_notes: Vec::<ContextCitation>::new(),
            target_symbols,
            dependency_edges: snapshot.edges.iter().take(12).cloned().collect(),
            recipes,
            directives_and_memory,
            prior_failures: Vec::new(),
        });
        pack.rendered_md = self.redaction().redact_text(&pack.rendered_md);
        pack.included_sources
            .iter_mut()
            .for_each(|source| *source = self.redaction().redact_text(source));
        pack.content_hash = blake3::hash(pack.rendered_md.as_bytes())
            .to_hex()
            .to_string();
        self.index_repo.insert_context_pack(&pack).await?;
        let rendered = pack.rendered_md.clone();
        let citations = scored
            .iter()
            .take(10)
            .map(|(score, s)| {
                json!({
                    "path": s.file_path,
                    "symbol": s.name,
                    "score": score,
                })
            })
            .collect::<Vec<_>>();
        let output = json!({
            "total_tokens": estimate_tokens(&rendered),
            "citations": citations,
            "summary_markdown": rendered,
        });
        Ok(self.redaction().redact_json(&output))
    }

    // ------------------------------------------------------------------
    // Forge pull requests, mobile review guides, and signed webhook intake
    // ------------------------------------------------------------------

    pub async fn list_forge_prs(&self) -> EngineResult<Vec<ForgePrDto>> {
        let rows = sqlx::query(
            r#"SELECT pull_requests.*,
                COALESCE((SELECT MAX(g.generation_seq) FROM pr_review_guides g WHERE g.pull_request_id = pull_requests.id AND g.head_sha = pull_requests.head_sha AND g.status IN ('ready','degraded')), 0) AS latest_guide_seq,
                posting.generation AS posting_generation,
                posting.decision AS posting_decision,
                posting.reviewed_head_sha AS posting_reviewed_head_sha,
                posting.status AS posting_status,
                posting.reason AS posting_reason,
                posting.github_review_id AS posting_github_review_id,
                posting.github_review_html_url AS posting_github_review_html_url,
                posting.posted_event AS posting_posted_event,
                posting.attempt_count AS posting_attempt_count,
                posting.error_detail AS posting_error_detail,
                posting.first_attempted_at AS posting_first_attempted_at,
                posting.last_attempted_at AS posting_last_attempted_at,
                posting.posted_at AS posting_posted_at,
                posting.created_at AS posting_created_at,
                posting.updated_at AS posting_updated_at
             FROM pull_requests
             LEFT JOIN pull_request_review_postings posting ON posting.pull_request_id = pull_requests.id
             ORDER BY pull_requests.updated_at DESC"#,
        )
            .fetch_all(self.db().pool())
            .await?;
        rows.iter().map(|r| self.pr_row_to_dto(r)).collect()
    }

    pub async fn get_forge_pr(&self, pr_id: &str) -> EngineResult<Option<ForgePrDto>> {
        let row = sqlx::query(
            r#"SELECT pull_requests.*,
                COALESCE((SELECT MAX(g.generation_seq) FROM pr_review_guides g WHERE g.pull_request_id = pull_requests.id AND g.head_sha = pull_requests.head_sha AND g.status IN ('ready','degraded')), 0) AS latest_guide_seq,
                posting.generation AS posting_generation,
                posting.decision AS posting_decision,
                posting.reviewed_head_sha AS posting_reviewed_head_sha,
                posting.status AS posting_status,
                posting.reason AS posting_reason,
                posting.github_review_id AS posting_github_review_id,
                posting.github_review_html_url AS posting_github_review_html_url,
                posting.posted_event AS posting_posted_event,
                posting.attempt_count AS posting_attempt_count,
                posting.error_detail AS posting_error_detail,
                posting.first_attempted_at AS posting_first_attempted_at,
                posting.last_attempted_at AS posting_last_attempted_at,
                posting.posted_at AS posting_posted_at,
                posting.created_at AS posting_created_at,
                posting.updated_at AS posting_updated_at
             FROM pull_requests
             LEFT JOIN pull_request_review_postings posting ON posting.pull_request_id = pull_requests.id
             WHERE pull_requests.id = ?"#,
        )
        .bind(pr_id)
        .fetch_optional(self.db().pool())
        .await?;
        row.as_ref().map(|r| self.pr_row_to_dto(r)).transpose()
    }

    pub(crate) async fn broadcast_forge_pr_update(&self, pr_id: &str) {
        match self.get_forge_pr(pr_id).await {
            Ok(Some(pr)) => {
                if let Ok(value) = serde_json::to_value(pr) {
                    self.emit_ws(WsServerEvent::ForgePrUpdated { pr: value });
                }
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(
                pr_id,
                error = %self.redaction().redact_text(&err.to_string()),
                "failed to project pull-request update for websocket broadcast"
            ),
        }
    }

    fn owner_review_posting_from_row(r: &sqlx::sqlite::SqliteRow) -> Option<OwnerReviewPostingDto> {
        let generation = r
            .try_get::<Option<i64>, _>("posting_generation")
            .ok()
            .flatten()?;
        Some(OwnerReviewPostingDto {
            generation,
            decision: r.get("posting_decision"),
            reviewed_head_sha: r.get("posting_reviewed_head_sha"),
            status: r.get("posting_status"),
            reason: r.get("posting_reason"),
            github_review_id: r.get("posting_github_review_id"),
            github_review_html_url: r.get("posting_github_review_html_url"),
            posted_event: r.get("posting_posted_event"),
            attempt_count: r.get("posting_attempt_count"),
            error_detail: r.get("posting_error_detail"),
            first_attempted_at: r.get("posting_first_attempted_at"),
            last_attempted_at: r.get("posting_last_attempted_at"),
            posted_at: r.get("posting_posted_at"),
            created_at: r.get("posting_created_at"),
            updated_at: r.get("posting_updated_at"),
        })
    }

    fn pr_row_to_dto(&self, r: &sqlx::sqlite::SqliteRow) -> EngineResult<ForgePrDto> {
        let additions = r.get::<Option<i64>, _>("additions").unwrap_or(0).max(0) as u32;
        let deletions = r.get::<Option<i64>, _>("deletions").unwrap_or(0).max(0) as u32;
        let files = r.get::<Option<i64>, _>("changed_files").unwrap_or(0).max(0) as u32;
        let (risk, secs) = risk_and_review_seconds(additions, deletions, files);
        let state: String = r.get("state");
        let draft = r.get::<i64, _>("is_draft") != 0;
        let checks = r
            .get::<Option<String>, _>("checks_state")
            .unwrap_or_else(|| "unknown".into());
        Ok(ForgePrDto {
            id: r.get("id"),
            number: r.get::<i64, _>("number") as u64,
            repo: r.get("repository"),
            provider: r.get("provider"),
            host: r.get("host"),
            title: self.redaction().redact_text(&r.get::<String, _>("title")),
            branch: r.get("head_branch"),
            status: if draft {
                "draft".into()
            } else {
                state.to_ascii_lowercase()
            },
            head_sha: r.get::<Option<String>, _>("head_sha"),
            review_decision: r.get::<Option<String>, _>("review_decision"),
            owner_review_decision: r.get::<Option<String>, _>("owner_review_decision"),
            owner_reviewed_head_sha: r.get::<Option<String>, _>("owner_reviewed_head_sha"),
            owner_reviewed_at: r.get::<Option<String>, _>("owner_reviewed_at"),
            checks_state: checks.to_ascii_lowercase(),
            risk_level: risk.into(),
            estimated_review_seconds: secs,
            latest_guide_seq: r.try_get::<i64, _>("latest_guide_seq").unwrap_or(0),
            url: Some(r.get("url")),
            owner_review_posting: Self::owner_review_posting_from_row(r),
        })
    }

    pub async fn track_forge_pr(&self, body: &Value) -> EngineResult<ForgePrDto> {
        let repo = body
            .get("repo")
            .or_else(|| body.get("repository"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::InvalidState("forge PR requires repo/repository".into()))?;
        let number = body
            .get("number")
            .and_then(Value::as_u64)
            .ok_or_else(|| EngineError::InvalidState("forge PR requires integer number".into()))?;
        let title = self.redaction().redact_text(
            body.get("title")
                .and_then(Value::as_str)
                .unwrap_or("Tracked pull request"),
        );
        let branch = body
            .get("branch")
            .or_else(|| body.get("head_branch"))
            .and_then(Value::as_str)
            .unwrap_or("opensui/work")
            .to_string();
        let files: Vec<PullRequestFile> = body
            .get("files")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| {
                        v.as_str()
                            .map(|path| PullRequestFile {
                                path: path.into(),
                                additions: 0,
                                deletions: 0,
                                status: Some("modified".into()),
                            })
                            .or_else(|| {
                                v.get("path")
                                    .and_then(Value::as_str)
                                    .map(|path| PullRequestFile {
                                        path: path.into(),
                                        additions: v
                                            .get("additions")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0)
                                            as u32,
                                        deletions: v
                                            .get("deletions")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0)
                                            as u32,
                                        status: v
                                            .get("status")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                    })
                            })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let state = match body
            .get("status")
            .or_else(|| body.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("open")
        {
            "closed" => PullRequestState::Closed,
            "merged" => PullRequestState::Merged,
            _ => PullRequestState::Open,
        };
        let unified_diff = body
            .get("unified_diff")
            .and_then(Value::as_str)
            .map(|diff| {
                let redacted = self.redaction().redact_text(diff);
                redacted.chars().take(64_000).collect::<String>()
            });
        let now = Utc::now();
        let detail = PullRequestDetail {
            provider: body
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("github")
                .into(),
            host: body
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("github.com")
                .into(),
            repository: repo.into(),
            number,
            url: body
                .get("url")
                .or_else(|| body.get("html_url"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("https://github.com/{repo}/pull/{number}")),
            title,
            body: self
                .redaction()
                .redact_text(body.get("body").and_then(Value::as_str).unwrap_or("")),
            author: body
                .get("author")
                .and_then(Value::as_str)
                .map(ActorIdentity::new),
            head_branch: branch,
            base_branch: body
                .get("base_branch")
                .and_then(Value::as_str)
                .unwrap_or("main")
                .into(),
            head_sha: body
                .get("head_sha")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .into(),
            state,
            is_draft: body
                .get("is_draft")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mergeability: Mergeability::Unknown,
            rebase_required: None,
            review_decision: ReviewDecision::Unknown,
            checks: Vec::<CheckRun>::new(),
            labels: Vec::new(),
            reviewers: Vec::new(),
            additions: body
                .get("additions")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .or_else(|| Some(files.iter().map(|f| f.additions).sum()))
                .unwrap_or(0),
            deletions: body
                .get("deletions")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .or_else(|| Some(files.iter().map(|f| f.deletions).sum()))
                .unwrap_or(0),
            changed_files: body
                .get("changed_files")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(files.len() as u32),
            files,
            updated_at: now,
            merged_at: None,
            closed_at: None,
            merge_commit_sha: None,
            merge_queue_removal_id: None,
            raw: self
                .redaction()
                .redact_json(&json!({"unified_diff": unified_diff})),
        };
        let repo_store = ForgeRepository::new(self.db());
        let pr_id = repo_store.upsert_pull_request(&detail).await?;
        if let Some(thread_id) = body.get("thread_id").and_then(Value::as_str) {
            if self.db().get_thread(thread_id).await.is_ok() {
                let initial = opensui_forge::PrWatchState {
                    baseline_head_sha: Some(detail.head_sha.clone()),
                    head_sha: Some(detail.head_sha.clone()),
                    ..Default::default()
                };
                repo_store
                    .upsert_watch(
                        thread_id,
                        &pr_id,
                        opensui_forge::WatchUntil::Checks,
                        &initial,
                    )
                    .await?;
            }
        }
        repo_store
            .mark_review_guides_stale_for_new_head(&pr_id, &detail.head_sha)
            .await?;
        self.generate_and_store_review_guide(&pr_id, &detail)
            .await?;
        self.get_forge_pr(&pr_id)
            .await?
            .ok_or_else(|| EngineError::InvalidState(format!("pull request {pr_id} not found")))
    }

    async fn generate_and_store_review_guide(
        &self,
        pr_id: &str,
        detail: &PullRequestDetail,
    ) -> EngineResult<String> {
        let unified_diff = detail
            .raw
            .get("unified_diff")
            .and_then(Value::as_str)
            .map(str::to_string);
        // P1-14: `ready` is reserved for guides grounded in real parsed diff evidence
        // with complete coverage; everything else degrades honestly.
        let has_diff_evidence = opensui_forge::has_parsed_diff_evidence(unified_diff.as_deref());
        // Reserve the generation sequence before any generation work so the ordering reflects
        // when generation started, never when the transaction happened to commit.
        let generation_seq = ForgeRepository::new(self.db())
            .reserve_guide_generation_seq(pr_id)
            .await?;
        let generated =
            opensui_forge::ReviewGuideEngine::with_redaction(self.redaction().clone()).generate(
                opensui_forge::ReviewGuideInput::from_detail(detail, unified_diff),
            )?;
        Ok(ForgeRepository::new(self.db())
            .insert_review_guide_with_status(
                pr_id,
                generation_seq,
                &generated.guide,
                generated.coverage_complete,
                has_diff_evidence,
            )
            .await?)
    }

    pub async fn read_pr_guide(&self, pr_id: &str) -> EngineResult<Value> {
        let row = sqlx::query(
            "SELECT g.* FROM pr_review_guides g JOIN pull_requests p ON p.id = g.pull_request_id WHERE g.pull_request_id = ? AND g.head_sha = p.head_sha AND g.status IN ('ready','degraded') ORDER BY g.generation_seq DESC LIMIT 1",
        ).bind(pr_id).fetch_optional(self.db().pool()).await?
        .ok_or_else(|| EngineError::InvalidState(format!("review guide not found for PR {pr_id}")))?;
        let decision: Value = serde_json::from_str(&row.get::<String, _>("decision_summary_json"))?;
        let stops: Value = serde_json::from_str(&row.get::<String, _>("stops_json"))?;
        let heat: Value = serde_json::from_str(&row.get::<String, _>("risk_heatmap_json"))?;
        let architecture_flow: Value =
            serde_json::from_str(&row.get::<String, _>("architecture_flow_json"))
                .unwrap_or_else(|_| json!([]));
        let verification_proof: Value =
            serde_json::from_str(&row.get::<String, _>("verification_proof_json"))
                .unwrap_or_else(|_| json!({}));
        let mechanical_groups: Value =
            serde_json::from_str(&row.get::<String, _>("mechanical_groups_json"))
                .unwrap_or_else(|_| json!([]));
        let coverage: Value = serde_json::from_str(&row.get::<String, _>("coverage_json"))
            .unwrap_or_else(|_| json!({}));
        let head_sha: String = row.get("head_sha");
        let guide_version: i64 = row.get("guide_version");
        let generated_at: Option<String> = row.try_get("generated_at").ok().flatten();
        let unified_diff = sqlx::query_scalar::<_, String>(
            "SELECT snapshot_json FROM pull_requests WHERE id = ? LIMIT 1",
        )
        .bind(pr_id)
        .fetch_optional(self.db().pool())
        .await?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|snapshot| {
            snapshot
                .get("raw")
                .and_then(|r| r.get("unified_diff"))
                .and_then(Value::as_str)
                .or_else(|| snapshot.get("unified_diff").and_then(Value::as_str))
                .filter(|diff| !diff.trim().is_empty())
                .map(str::to_string)
        });
        let risk = heat
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.get("risk"))
            .and_then(Value::as_str)
            .unwrap_or("low");
        let steps = stops.as_array().cloned().unwrap_or_default().into_iter().enumerate().map(|(ix,stop)| json!({
            "order": ix + 1,
            "title": stop.get("title").and_then(Value::as_str).unwrap_or("Review step"),
            "file_path": stop.get("files").and_then(Value::as_array).and_then(|f| f.first()).and_then(|f| f.get("path")).and_then(Value::as_str).unwrap_or(""),
            "explanation": stop.get("summary").and_then(Value::as_str).unwrap_or(""),
            "risk_note": stop.get("attention").and_then(|a| a.get("note")).and_then(Value::as_str),
        })).collect::<Vec<_>>();
        let status = row.get::<String, _>("status");
        let coverage_complete = row.get::<i64, _>("coverage_complete") != 0;
        // P1-14: evidence state is explicit — reviewers must see whether this guide is
        // grounded in real parsed diff evidence or degraded.
        let evidence_state = if status == "ready" && coverage_complete {
            "diff_grounded"
        } else {
            "insufficient_diff_evidence"
        };
        let mut out = json!({
            "pr_id": pr_id,
            "guide_id": row.get::<String, _>("id"),
            "head_sha": head_sha,
            "guide_version": guide_version,
            "generation_seq": row.get::<i64, _>("generation_seq"),
            "generated_at": generated_at,
            "summary": decision.get("one_liner").and_then(Value::as_str).unwrap_or("Review this pull request"),
            "risk_level": risk,
            "estimated_review_seconds": decision.get("estimated_review_seconds").and_then(Value::as_u64).unwrap_or(60),
            "decision_summary": decision,
            "risk_heatmap": heat,
            "architecture_flow": architecture_flow,
            "verification_proof": verification_proof,
            "stops": stops,
            "mechanical_groups": mechanical_groups,
            "coverage": coverage,
            "walkthrough_steps": steps,
            "status": status,
            "coverage_complete": coverage_complete,
            "evidence_state": evidence_state,
        });
        if let Some(diff) = unified_diff {
            if let Some(map) = out.as_object_mut() {
                map.insert("unified_diff".to_string(), Value::String(diff));
            }
        }
        Ok(self.redaction().redact_json(&out))
    }

    pub fn webhook_secret_scope() -> opensui_vault::SecretScope {
        opensui_vault::SecretScope {
            thread_id: "system".into(),
            agent_id: "system".into(),
            label: "forge-webhook-signing".into(),
        }
    }

    pub async fn store_webhook_signing_secret(&self, secret: &str) -> EngineResult<String> {
        let scope = Self::webhook_secret_scope();
        let sref = self
            .store_secret_recoverable(scope, secret, chrono::Duration::days(30), false)
            .await?;
        serde_json::to_string(&sref).map_err(EngineError::Json)
    }

    pub async fn create_forge_webhook_trigger(
        &self,
        name: &str,
        signing_secret_ref: String,
    ) -> EngineResult<String> {
        let input = opensui_forge::WebhookTriggerInput {
            agent_id: None,
            mission_id: None,
            name: name.into(),
            source_kind: "github".into(),
            signing_secret_ref,
            signing_scheme: "hmac-sha256-v1".into(),
            endpoint_token_hash: blake3::hash(format!("{name}:endpoint").as_bytes())
                .to_hex()
                .to_string(),
            repo_scope: vec![],
            filter_rules: json!({}),
            coalesce_policy: CoalescePolicy::LatestWins,
        };
        Ok(ForgeRepository::new(self.db())
            .create_webhook_trigger(&input)
            .await?)
    }

    pub async fn ingest_forge_webhook(
        &self,
        trigger_id: &str,
        delivery_id: &str,
        signature: Option<&str>,
        timestamp: Option<&str>,
        body: &[u8],
        github_event: Option<&str>,
    ) -> EngineResult<Value> {
        let row = sqlx::query("SELECT signing_secret_ref, signing_scheme, source_kind FROM webhook_triggers WHERE id = ? AND enabled = 1")
            .bind(trigger_id).fetch_optional(self.db().pool()).await?
            .ok_or_else(|| EngineError::InvalidState("webhook trigger not found".into()))?;
        let secret_ref_json: String = row.get("signing_secret_ref");
        let sref: opensui_vault::SecretRef =
            serde_json::from_str(&secret_ref_json).map_err(|_| {
                EngineError::InvalidState(
                    "webhook signing secret reference is not resolvable".into(),
                )
            })?;
        let secret = self
            .vault()
            .resolve_secret(&sref, &Self::webhook_secret_scope())
            .map_err(|e| {
                EngineError::InvalidState(format!("webhook signing secret unavailable: {e}"))
            })?;
        // Real GitHub webhooks carry X-Hub-Signature-256/X-GitHub-Delivery/X-GitHub-Event
        // but no timestamp header. Timestamps are still validated whenever present.
        let verifier = WebhookVerifier::github(secret)?.allow_missing_timestamp();
        let verified = verifier
            .verify(
                &WebhookRequest::new(delivery_id, signature, timestamp, body),
                Utc::now(),
            )
            .map_err(|e| redacted_error(self.redaction(), e))?;
        let payload: Value =
            serde_json::from_slice(body).unwrap_or_else(|_| json!({"raw":"unparseable"}));
        let payload = self.redaction().redact_json(&payload);
        // P2-7: the X-GitHub-Event header is the semantic event type; the payload
        // `action` is a subtype/metadata field, not the event identity.
        let event_type = github_event
            .map(str::to_string)
            .or_else(|| {
                payload
                    .get("action")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "webhook".to_string());
        let repository = payload
            .get("repository")
            .and_then(|r| r.get("full_name"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let input = DeliveryRecordInput {
            trigger_id: trigger_id.into(),
            delivery_id: delivery_id.into(),
            semantic_event_key: Some(verified.payload_sha256.clone()),
            event_type,
            provider: Some(row.get::<String, _>("source_kind")),
            repository,
            object_kind: payload.get("pull_request").map(|_| "pull_request".into()),
            object_key: payload
                .get("number")
                .and_then(Value::as_u64)
                .map(|n| n.to_string()),
            actor_login: payload
                .get("sender")
                .and_then(|s| s.get("login"))
                .and_then(Value::as_str)
                .map(str::to_string),
            actor_is_bot: payload
                .get("sender")
                .and_then(|s| s.get("type"))
                .and_then(Value::as_str)
                .map(|t| t == "Bot"),
            caused_by_opensui: false,
            caused_object_ids: vec![],
            payload,
            payload_sha256: verified.payload_sha256.clone(),
            received_at: Utc::now(),
            outcome: DeliveryOutcome::Started,
            skip_reason: None,
            coalesce_key: None,
            run_thread_id: None,
            error: None,
        };
        let outcome = ForgeRepository::new(self.db())
            .record_delivery(&input)
            .await?;
        Ok(json!({
            "verified": true,
            "delivery_id": delivery_id,
            "payload_sha256": verified.payload_sha256,
            "outcome": format!("{:?}", outcome).to_ascii_lowercase(),
        }))
    }

    /// Legacy-compatible review entrypoint. Callers that predate posting control keep the
    /// secure product default: posting is requested, while a missing verified head or an
    /// unsupported forge still records the decision honestly and never performs I/O here.
    pub async fn review_forge_pr(
        &self,
        pr_id: &str,
        decision: &str,
        comment: Option<&str>,
        expected_head: ReviewHeadExpectation,
        expected_guide_seq: Option<i64>,
        expected_guide_id: Option<&str>,
    ) -> EngineResult<Value> {
        self.review_forge_pr_with_posting(
            pr_id,
            decision,
            comment,
            true,
            expected_head,
            expected_guide_seq,
            expected_guide_id,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn review_forge_pr_with_posting(
        &self,
        pr_id: &str,
        decision: &str,
        comment: Option<&str>,
        post_to_forge: bool,
        expected_head: ReviewHeadExpectation,
        expected_guide_seq: Option<i64>,
        expected_guide_id: Option<&str>,
    ) -> EngineResult<Value> {
        if !matches!(decision, "approve" | "request_changes") {
            return Err(EngineError::InvalidState(
                "review decision must be approve or request_changes".into(),
            ));
        }
        // Guide evidence is all-or-nothing: pull-request ids are deterministic across daemon
        // databases, so a bare generation sequence can coincide with content the owner never
        // saw. Exactly one half of the pair — or an empty row id — is rejected before any write.
        match (expected_guide_seq, expected_guide_id) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(EngineError::ForgePrReviewEvidenceConflict {
                    reason: "guide_evidence_incomplete",
                });
            }
            (_, Some(id)) if id.trim().is_empty() => {
                return Err(EngineError::ForgePrReviewEvidenceConflict {
                    reason: "guide_evidence_incomplete",
                });
            }
            _ => {}
        }
        let safe_comment = comment.map(|c| self.redaction().redact_text(c));
        let review_state = if decision == "approve" {
            "approved"
        } else {
            "changes_requested"
        };
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let result: EngineResult<(Option<String>, String)> = async {
            let row = sqlx::query(
                "SELECT head_sha, provider, host FROM pull_requests WHERE id = ?",
            )
            .bind(pr_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(row) = row else {
                return Err(EngineError::InvalidState(format!(
                    "pull request {pr_id} not found"
                )));
            };
            let stored_head = row.get::<Option<String>, _>("head_sha");
            let provider = row.get::<String, _>("provider");
            let current_head = normalized_observed_head(stored_head.as_deref());
            if let (Some(seq), Some(guide_id)) = (expected_guide_seq, expected_guide_id) {
                // ONE same-row predicate binds the decision to the exact evidence the owner
                // rendered: the row identity, its pull request, its generation, and the stored
                // current head must all agree in a single row of THIS database. Separate lookups
                // could be satisfied by different rows, and a bare triple can coincide across
                // databases because pull-request ids are deterministic. SQL NULL comparison
                // makes a headless current world reject automatically. A mismatch writes
                // nothing; the follow-up lookup only classifies the honest reason.
                let bound = sqlx::query(
                    "SELECT 1 AS one FROM pr_review_guides WHERE id = ? AND pull_request_id = ? AND generation_seq = ? AND head_sha = ?",
                )
                .bind(guide_id)
                .bind(pr_id)
                .bind(seq)
                .bind(current_head.as_deref())
                .fetch_optional(&mut *tx)
                .await?;
                if bound.is_none() {
                    let id_exists = sqlx::query(
                        "SELECT 1 AS one FROM pr_review_guides WHERE id = ? AND pull_request_id = ?",
                    )
                    .bind(guide_id)
                    .bind(pr_id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some();
                    return Err(EngineError::ForgePrReviewEvidenceConflict {
                        reason: if id_exists {
                            "guide_generation_mismatch"
                        } else {
                            "guide_id_mismatch"
                        },
                    });
                }
            }
            let owner_reviewed_head = match &expected_head {
                ReviewHeadExpectation::Unspecified => None,
                ReviewHeadExpectation::Observed(expected) => {
                    let expected_head = normalized_observed_head(expected.as_deref());
                    if expected_head != current_head {
                        return Err(EngineError::ForgePrHeadConflict {
                            expected_head_sha: expected_head,
                            current_head_sha: current_head,
                        });
                    }
                    verifiable_reviewed_head(current_head.clone())
                }
            };
            let head_sha = owner_reviewed_head.clone();
            let reviewed_at = Utc::now().to_rfc3339();
            sqlx::query(
                "UPDATE pull_requests SET owner_review_decision = ?, owner_reviewed_head_sha = ?, owner_reviewed_at = ?, updated_at = ? WHERE id = ?",
            )
            .bind(review_state)
            .bind(head_sha.as_deref())
            .bind(&reviewed_at)
            .bind(&reviewed_at)
            .bind(pr_id)
            .execute(&mut *tx)
            .await?;

            let host = row.get::<String, _>("host");
            let supported_forge = crate::forge_review_posting::is_github_dot_com_posting_target(
                &provider, &host,
            );
            let (posting_status, posting_reason): (&'static str, Option<&'static str>) =
                if !post_to_forge {
                    ("local_only", None)
                } else if !supported_forge {
                    ("not_posted", Some("unsupported_forge"))
                } else if head_sha.is_none() {
                    ("not_posted", Some("no_reviewed_head"))
                } else {
                    ("pending", None)
                };
            let body = safe_comment.clone().unwrap_or_default();
            let initial_dispatch_seq = i64::from(posting_status == "pending");
            let generation_row = sqlx::query(
                r#"INSERT INTO pull_request_review_postings (
                    pull_request_id, generation, dispatch_seq, decision, reviewed_head_sha, body, status, reason,
                    github_review_id, github_review_html_url, posted_event, attempt_count, error_detail,
                    next_attempt_at, first_attempted_at, last_attempted_at, posted_at, created_at, updated_at
                ) VALUES (?, 1, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL, 0, NULL, NULL, NULL, NULL, NULL, ?, ?)
                ON CONFLICT(pull_request_id) DO UPDATE SET
                    generation = pull_request_review_postings.generation + 1,
                    dispatch_seq = pull_request_review_postings.dispatch_seq
                        + CASE WHEN excluded.status = 'pending' THEN 1 ELSE 0 END,
                    decision = excluded.decision,
                    reviewed_head_sha = excluded.reviewed_head_sha,
                    body = excluded.body,
                    status = excluded.status,
                    reason = excluded.reason,
                    github_review_id = NULL,
                    github_review_html_url = NULL,
                    posted_event = NULL,
                    attempt_count = 0,
                    error_detail = NULL,
                    next_attempt_at = NULL,
                    first_attempted_at = NULL,
                    last_attempted_at = NULL,
                    posted_at = NULL,
                    updated_at = excluded.updated_at
                RETURNING generation, dispatch_seq"#,
            )
            .bind(pr_id)
            .bind(initial_dispatch_seq)
            .bind(decision)
            .bind(head_sha.as_deref())
            .bind(&body)
            .bind(posting_status)
            .bind(posting_reason)
            .bind(&reviewed_at)
            .bind(&reviewed_at)
            .fetch_one(&mut *tx)
            .await?;
            let generation = generation_row.get::<i64, _>("generation");
            let dispatch_seq = generation_row.get::<i64, _>("dispatch_seq");

            if posting_status == "pending" {
                self.db()
                    .enqueue_outbox_idempotent_in_transaction(
                        &mut tx,
                        OutboxKind::ForgeSubmitReview,
                        json!({"pr_id": pr_id, "generation": generation, "dispatch_seq": dispatch_seq}),
                        None,
                        &format!("forge-submit-review:{pr_id}:{generation}:{dispatch_seq}"),
                    )
                    .await?;
            }

            if posting_status != "pending" {
                self.audit()
                    .record_in_transaction(
                        &mut tx,
                        "system",
                        "opensui",
                        "forge.pr.review_post",
                        Some("pull_request"),
                        Some(pr_id),
                        None,
                        None,
                        json!({
                            "outcome": posting_status,
                            "generation": generation,
                            "decision": decision,
                            "reviewed_head_sha": head_sha.as_deref(),
                            "status": posting_status,
                            "reason": posting_reason,
                            "posted_event": null,
                            "github_review_id": null,
                            "github_review_html_url": null,
                            "error_detail": null,
                        }),
                    )
                    .await?;
            }

            self.audit()
                .record_in_transaction(
                    &mut tx,
                    "user",
                    "owner",
                    "forge.pr.review",
                    Some("pull_request"),
                    Some(pr_id),
                    None,
                    None,
                    json!({
                        "decision": decision,
                        "comment": safe_comment,
                        "head_sha": head_sha.as_deref(),
                        "post_to_forge": post_to_forge,
                        "posting_generation": generation,
                        "posting_status": posting_status,
                        "posting_reason": posting_reason,
                    }),
                )
                .await?;
            Ok((head_sha, reviewed_at))
        }
        .await;
        let (head_sha, reviewed_at) = match result {
            Ok(value) => {
                tx.commit().await?;
                value
            }
            Err(err) => {
                drop(tx);
                return Err(err);
            }
        };
        self.broadcast_forge_pr_update(pr_id).await;
        let posting = self
            .get_forge_pr(pr_id)
            .await?
            .and_then(|pr| pr.owner_review_posting);
        Ok(json!({
            "pr_id": pr_id,
            "decision": decision,
            "status": review_state,
            "owner_review_decision": review_state,
            "owner_reviewed_head_sha": head_sha,
            "owner_reviewed_at": reviewed_at,
            "post_to_forge": post_to_forge,
            "posting": posting,
        }))
    }

    /// Owner-initiated retry/post-later for the newest review generation. `dispatch_seq`
    /// exists only to guarantee a fresh, runnable idempotency key for every owner retry;
    /// it is not an execution fence. Duplicate rows for the same generation are equivalent
    /// work serialized by the per-PR mutex and fenced by generation plus posting status.
    pub async fn queue_forge_pr_review_post(
        &self,
        pr_id: &str,
        expected_generation: i64,
    ) -> EngineResult<Value> {
        let mut tx = self.db().pool().begin_with("BEGIN IMMEDIATE").await?;
        let result: EngineResult<()> = async {
            let row = sqlx::query(
                r#"SELECT pr.provider, pr.host, posting.generation, posting.status, posting.reason,
                          posting.reviewed_head_sha
                   FROM pull_requests pr
                   LEFT JOIN pull_request_review_postings posting ON posting.pull_request_id = pr.id
                   WHERE pr.id = ?"#,
            )
            .bind(pr_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(row) = row else {
                return Err(EngineError::NotFound(format!("pull request {pr_id}")));
            };
            let provider = row.get::<String, _>("provider");
            let host = row.get::<String, _>("host");
            let generation = row.get::<Option<i64>, _>("generation");
            let status = row.get::<Option<String>, _>("status");
            let posting_reason = row.get::<Option<String>, _>("reason");
            let reviewed_head = row.get::<Option<String>, _>("reviewed_head_sha");
            let Some(generation) = generation else {
                return Err(EngineError::ForgePrReviewPostConflict {
                    reason: "no_review_decision",
                    generation: None,
                    status: None,
                    posting_reason: None,
                });
            };
            if generation != expected_generation {
                return Err(EngineError::ForgePrReviewPostConflict {
                    reason: "stale_generation",
                    generation: Some(generation),
                    status,
                    posting_reason,
                });
            }
            let status = status.unwrap_or_else(|| "not_posted".into());
            let head_missing = verifiable_reviewed_head(reviewed_head).is_none();
            let forge_supported =
                crate::forge_review_posting::is_github_dot_com_posting_target(&provider, &host);
            if !matches!(status.as_str(), "failed" | "local_only")
                || head_missing
                || !forge_supported
            {
                return Err(EngineError::ForgePrReviewPostConflict {
                    reason: "not_postable",
                    generation: Some(generation),
                    status: Some(status),
                    posting_reason: if !forge_supported {
                        Some("unsupported_forge".into())
                    } else if head_missing {
                        Some("no_reviewed_head".into())
                    } else {
                        posting_reason
                    },
                });
            }

            let now = Utc::now().to_rfc3339();
            let dispatch_seq: i64 = sqlx::query_scalar(
                r#"UPDATE pull_request_review_postings
                   SET status = 'pending', reason = NULL, error_detail = NULL,
                       github_review_id = NULL, github_review_html_url = NULL, posted_event = NULL,
                       attempt_count = 0, next_attempt_at = NULL, first_attempted_at = NULL,
                       last_attempted_at = NULL, posted_at = NULL,
                       dispatch_seq = dispatch_seq + 1, updated_at = ?
                   WHERE pull_request_id = ? AND generation = ?
                   RETURNING dispatch_seq"#,
            )
            .bind(&now)
            .bind(pr_id)
            .bind(generation)
            .fetch_one(&mut *tx)
            .await?;

            let key = format!("forge-submit-review:{pr_id}:{generation}:{dispatch_seq}");
            let payload =
                json!({"pr_id": pr_id, "generation": generation, "dispatch_seq": dispatch_seq});
            self.db()
                .enqueue_outbox_idempotent_in_transaction(
                    &mut tx,
                    OutboxKind::ForgeSubmitReview,
                    payload,
                    None,
                    &key,
                )
                .await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => tx.commit().await?,
            Err(err) => {
                drop(tx);
                return Err(err);
            }
        }
        self.broadcast_forge_pr_update(pr_id).await;
        let pr = self
            .get_forge_pr(pr_id)
            .await?
            .ok_or_else(|| EngineError::InvalidState(format!("pull request {pr_id} not found")))?;
        Ok(json!({
            "pr_id": pr_id,
            "posting": pr.owner_review_posting,
        }))
    }

    // ------------------------------------------------------------------
    // Sandbox, Connect pairing/devices, OAuth tunnel, and private ICS feed
    // ------------------------------------------------------------------

    pub async fn sandbox_capabilities(&self) -> EngineResult<SandboxCapabilitiesDto> {
        let probes = probe_host_capabilities().await;
        let (podman, docker) = tokio::join!(
            probe_container_runtime(ContainerRuntimeKind::Podman),
            probe_container_runtime(ContainerRuntimeKind::Docker)
        );
        let runtime = if podman.daemon_available {
            Some("podman")
        } else if docker.daemon_available {
            Some("docker")
        } else {
            None
        };
        let active_tier = if runtime.is_some() {
            "tier2"
        } else if probes.bwrap.available {
            "tier1"
        } else {
            "tier0"
        };
        Ok(SandboxCapabilitiesDto {
            active_tier: active_tier.into(),
            bwrap_available: probes.bwrap.available,
            container_runtime: runtime.map(str::to_string),
            tiers: vec![
                SandboxTierDto {
                    tier: "tier0".into(),
                    available: true,
                    label: "Tier 0 · trusted local process".into(),
                },
                SandboxTierDto {
                    tier: "tier1".into(),
                    available: probes.bwrap.available,
                    label: "Tier 1 · Linux bubblewrap OS sandbox".into(),
                },
                SandboxTierDto {
                    tier: "tier2".into(),
                    available: runtime.is_some(),
                    label: "Tier 2 · rootless container".into(),
                },
            ],
        })
    }

    pub async fn start_connect_pairing(
        &self,
        device_name: Option<&str>,
        relay_url: Option<&str>,
    ) -> EngineResult<ConnectPairingDto> {
        let fingerprint = self.connect_identity.noise_fingerprint(true);
        let mut cfg = PairingSessionConfig::new(self.environment_id.clone(), fingerprint.clone());
        cfg.relay_url = relay_url.map(str::to_string);
        cfg.scopes = vec!["task-delegate".into(), "read-only".into()];
        let scopes_json = cfg.scopes.clone();
        let offer = self.pairing_engine.create_session(cfg)?;
        let normalized = normalize_short_code(&offer.short_code)?;
        let code_hash = blake3::hash(normalized.as_bytes()).to_hex().to_string();
        // Persist only hashes/metadata. The in-memory pairing engine owns the raw PSK for
        // this short-lived offer; SQLite receives an opaque non-secret reference only.
        let psk_ref = format!(
            "memory://pairing-psk/{}",
            blake3::hash(offer.session_id.as_bytes()).to_hex()
        );
        let mut routes_vec = Vec::new();
        if let Some(relay) = relay_url {
            routes_vec.push(json!({"kind":"relay-ws","base_url":relay,"priority":100}));
        }
        routes_vec
            .push(json!({"kind":"localhost","base_url":"http://127.0.0.1:4310","priority":0,"device_name":device_name}));
        let routes = json!(routes_vec);
        self.connect_repo
            .insert_pairing_session_metadata_with_id(
                &offer.session_id,
                NewPairingSessionMetadata {
                    environment_id: self.environment_id.clone(),
                    code_hash: Some(code_hash),
                    lookup_key_hash: Some(offer.lookup_key_hash.clone()),
                    psk_secret_ref: psk_ref,
                    routes,
                    scopes: scopes_json,
                    requires_approval: true,
                    expires_at: offer.expires_at,
                },
                offer.session_generation,
            )
            .await?;
        let _ = self
            .pairing_actors
            .register_session(
                &offer.session_id,
                PairingCommandHeader::new(
                    offer.session_generation,
                    new_pairing_correlation_id("pair-start"),
                ),
                RegisterPairingActorSession {
                    expires_at: offer.expires_at,
                    session_generation: offer.session_generation,
                },
            )
            .await?;
        // Pairing-time verification fingerprint. Noise's true transcript SAS exists only
        // after the ephemeral XX handshake, so this pre-handoff fingerprint is additionally
        // bound to the one-time PSK; it must never be treated as a durable device identity.
        let mut sas_hasher = blake3::Hasher::new();
        sas_hasher.update(b"opensui-pair-verification-v1");
        sas_hasher.update(offer.session_id.as_bytes());
        sas_hasher.update(fingerprint.as_bytes());
        sas_hasher.update(offer.psk.as_bytes());
        let sas_material = sas_hasher.finalize();
        let mut hash32 = [0u8; 32];
        hash32.copy_from_slice(sas_material.as_bytes());
        Ok(ConnectPairingDto {
            session_id: offer.session_id,
            session_generation: Some(offer.session_generation),
            qr_uri: offer.qr_uri,
            short_code: offer.short_code,
            sas_fingerprint: sas_from_transcript_hash(&hash32),
            sas_verified: false,
            expires_at: offer.expires_at,
        })
    }

    pub async fn complete_connect_pairing(&self, body: &Value) -> EngineResult<Value> {
        let session_id = body.get("session_id").and_then(Value::as_str).unwrap_or("");
        let short_code = body.get("short_code").and_then(Value::as_str).unwrap_or("");
        if session_id.is_empty() || short_code.is_empty() {
            return Err(EngineError::InvalidState(
                "pair completion requires session_id and short_code".into(),
            ));
        }
        let found = self.pairing_engine.begin_code_attempt(short_code)?;
        if found != session_id {
            return Err(EngineError::PermissionDenied(
                "pairing short code does not match session".into(),
            ));
        }
        // P1-9: caller-asserted `remote_noise` payloads (self-computed transcript hashes
        // and self-derived SAS strings) prove NOTHING about a real Noise_XXpsk3 handshake.
        // The only admissible HTTP enrollment is an explicit operator local-TOFU flow that
        // is never labelled noise-verified. Daemon-verified Noise enrollment happens only
        // inside the relay/transport Noise path where the daemon itself computes and binds
        // the transcript hash.
        if body.get("remote_noise").is_some() {
            return Err(EngineError::PermissionDenied(
                "self-asserted remote_noise enrollment is rejected: use explicit mode=local_tofu or a daemon-verified Noise handshake".into(),
            ));
        }
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("");
        if mode != "local_tofu" {
            return Err(EngineError::InvalidState(
                "pair completion requires explicit mode=local_tofu or a daemon-verified Noise handshake".into(),
            ));
        }
        let remote = body.get("local_tofu").ok_or_else(|| {
            EngineError::InvalidState(
                "local_tofu enrollment requires a local_tofu device evidence object".into(),
            )
        })?;
        let device_value = remote
            .get("device")
            .cloned()
            .ok_or_else(|| EngineError::InvalidState("local_tofu.device is required".into()))?;
        let device: opensui_connect::DeviceIdentityV1 = serde_json::from_value(device_value)?;
        // P1-9 R3b: local TOFU enrollment carries NO transcript/SAS material whatsoever.
        // Provenance is persisted as `local-tofu` — never `remote-noise-xxpsk3` — so a
        // TOFU-paired device can never impersonate a Noise-verified one downstream.
        let input = opensui_connect::LocalTofuEnrollmentInput {
            pairing_session_id: session_id.to_string(),
            environment_id: remote
                .get("environment_id")
                .and_then(Value::as_str)
                .unwrap_or(&self.environment_id)
                .to_string(),
            device,
            requested_scopes: remote
                .get("requested_scopes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| vec!["read-only".into()]),
            parent_scopes: vec![
                "full-access".into(),
                "task-delegate".into(),
                "read-only".into(),
                "approval-required".into(),
            ],
            device_expires_at: None,
        };
        let outcome = self
            .pairing_actors
            .commit_local_tofu(
                session_id,
                PairingCommandHeader::current(new_pairing_correlation_id("local-tofu")),
                self.connect_identity.clone(),
                input,
            )
            .await?;
        let res = match outcome {
            PairingActorOutcome::Applied(res) => res,
            PairingActorOutcome::StaleGeneration { .. }
            | PairingActorOutcome::StaleCorrelation { .. }
            | PairingActorOutcome::AlreadyCommitted { .. }
            | PairingActorOutcome::AlreadyTerminal { .. } => {
                return Err(EngineError::Conflict(
                    "pairing session is no longer eligible for local enrollment".into(),
                ));
            }
        };
        let sas = res.enrollment.sas.clone();
        Ok(json!({
            "device": res.device,
            "device_id": res.device.id,
            "name": res.device.label,
            "access_level": "operator_tofu",
            "verification_state": "operator_tofu",
            "sas_fingerprint": sas,
            "verified": true,
            "session_generation": res.session_generation,
            "post_commit_stage": PairingPostCommitStage::EnrollmentCommitted.as_str(),
            "enrollment_committed": true,
            "device_acknowledged": false,
            "ready": false,
        }))
    }

    /// Resolve a `DEVICE_PAIRING` attention item through the per-session pairing actor so approvals
    /// and rejections are strictly serialized with cancellations, retries, and enrollment commits.
    pub async fn resolve_device_pairing_attention(
        &self,
        attention_id: &str,
        redacted_payload: Value,
    ) -> EngineResult<(
        opensui_protocol::AttentionItem,
        Vec<opensui_protocol::AttentionItem>,
    )> {
        let existing = self.db().get_attention_item(attention_id).await?;
        let session_id = existing
            .context
            .as_ref()
            .and_then(|c| c.get("pairing_session_id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                EngineError::InvalidState("pairing attention item lacks pairing_session_id".into())
            })?;
        let expected_generation = existing
            .context
            .as_ref()
            .and_then(|c| c.get("session_generation"))
            .and_then(Value::as_u64);
        let header = match expected_generation {
            Some(gen) => PairingCommandHeader::new(gen, new_pairing_correlation_id("resolve-att")),
            None => PairingCommandHeader::current(new_pairing_correlation_id("resolve-att")),
        };
        match self
            .pairing_actors
            .resolve_attention(&session_id, header, attention_id, redacted_payload, true)
            .await?
        {
            PairingActorOutcome::Applied((item, siblings, _)) => {
                self.refresh_pairing_agents(std::iter::once(&item).chain(&siblings)).await?;
                Ok((item, siblings))
            }
            PairingActorOutcome::StaleGeneration {
                expected_generation,
                current_generation,
            } => Err(EngineError::Conflict(format!(
                "stale generation {expected_generation}; current pairing generation is {current_generation}"
            ))),
            PairingActorOutcome::StaleCorrelation { .. }
            | PairingActorOutcome::AlreadyCommitted { .. }
            | PairingActorOutcome::AlreadyTerminal { .. } => Err(EngineError::Conflict(
                "this pairing session already ended".into(),
            )),
        }
    }

    /// Strictly verify a cryptographic Ed25519 `DevicePairingAckV1` payload and promote the
    /// session from `enrollment_committed` to `device_acknowledged`.
    pub async fn acknowledge_connect_pairing_json(
        &self,
        session_id: &str,
        body: &Value,
    ) -> EngineResult<Value> {
        let ack: DevicePairingAckV1 = serde_json::from_value(body.clone()).map_err(|err| {
            EngineError::InvalidState(format!(
                "device pairing acknowledgement failed: invalid payload ({err})"
            ))
        })?;
        if ack.pairing_session_id != session_id {
            return Err(EngineError::InvalidState(
                "device pairing acknowledgement failed: path session_id mismatch".into(),
            ));
        }
        self.acknowledge_connect_pairing(session_id, ack).await
    }

    /// Strictly verify a cryptographic Ed25519 `DevicePairingAckV1` payload and promote the
    /// session from `enrollment_committed` to `device_acknowledged`.
    pub async fn acknowledge_connect_pairing(
        &self,
        session_id: &str,
        ack: DevicePairingAckV1,
    ) -> EngineResult<Value> {
        if session_id.trim().is_empty() || session_id.len() > 128 {
            return Err(EngineError::InvalidState(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let outcome = self
            .pairing_actors
            .acknowledge_device(
                session_id,
                PairingCommandHeader::new(
                    ack.enrollment_generation,
                    new_pairing_correlation_id("http-ack"),
                ),
                ack,
            )
            .await?;
        let ack_res = match outcome {
            PairingActorOutcome::Applied(res) => res,
            PairingActorOutcome::StaleGeneration {
                expected_generation,
                current_generation,
            } => {
                return Err(EngineError::Conflict(format!(
                    "stale generation {expected_generation}; current pairing generation is {current_generation}"
                )));
            }
            PairingActorOutcome::StaleCorrelation { .. }
            | PairingActorOutcome::AlreadyCommitted { .. }
            | PairingActorOutcome::AlreadyTerminal { .. } => {
                return Err(EngineError::Conflict(
                    "pairing session cannot accept device acknowledgement".into(),
                ));
            }
        };
        Ok(json!({
            "session_id": ack_res.pairing_session_id,
            "session_generation": ack_res.session_generation,
            "device_id": ack_res.device_id,
            "post_commit_stage": ack_res.post_commit_stage.as_str(),
            "enrollment_committed": true,
            "device_acknowledged": ack_res.post_commit_stage.is_acknowledged_or_ready(),
            "ready": ack_res.post_commit_stage == PairingPostCommitStage::Ready,
            "acknowledged_at": ack_res.acknowledged_at.to_rfc3339(),
            "ready_at": ack_res.ready_at.map(|dt| dt.to_rfc3339()),
            "idempotent_replay": ack_res.idempotent_replay,
        }))
    }

    /// Advance a pairing session's generation epoch (e.g. on user retry) through the
    /// per-session pairing actor, atomically superseding open prior-generation approvals.
    pub async fn advance_connect_pairing_generation(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
        correlation_id: Option<&str>,
    ) -> EngineResult<u64> {
        if session_id.trim().is_empty() || session_id.len() > 128 {
            return Err(EngineError::InvalidState(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let corr = correlation_id
            .map(str::to_string)
            .unwrap_or_else(|| new_pairing_correlation_id("advance-gen"));
        let header = PairingCommandHeader {
            session_generation: expected_generation,
            correlation_id: corr,
        };
        match self.pairing_actors.advance_generation(session_id, header).await? {
            PairingActorOutcome::Applied(gen) => Ok(gen),
            PairingActorOutcome::StaleGeneration {
                expected_generation,
                current_generation,
            } => Err(EngineError::Conflict(format!(
                "stale generation {expected_generation}; current pairing generation is {current_generation}"
            ))),
            PairingActorOutcome::StaleCorrelation { .. } => Err(EngineError::Conflict(
                "stale pairing generation advance correlation".into(),
            )),
            PairingActorOutcome::AlreadyCommitted { .. }
            | PairingActorOutcome::AlreadyTerminal { .. } => Err(EngineError::Conflict(
                "pairing session already ended and cannot advance generation".into(),
            )),
        }
    }

    /// Durably cancel a live pairing offer. Serialization through the per-session pairing actor
    /// guarantees stale-generation cancellations after retry/commit are deterministic no-ops, and
    /// committed enrollment is preserved honestly instead of being hidden or undone.
    pub async fn cancel_connect_pairing(&self, session_id: &str) -> EngineResult<Value> {
        self.cancel_connect_pairing_for_generation(session_id, None, None)
            .await
    }

    pub async fn cancel_connect_pairing_for_generation(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
        correlation_id: Option<&str>,
    ) -> EngineResult<Value> {
        if session_id.trim().is_empty() || session_id.len() > 128 {
            return Err(EngineError::InvalidState(
                "pairing session id must be 1..128 characters".into(),
            ));
        }
        let corr = correlation_id
            .map(str::to_string)
            .unwrap_or_else(|| new_pairing_correlation_id("cancel"));
        // Hold the ordering lock across the durable terminal write as well as the websocket
        // emissions. A scan's final recheck + raise uses the same lock, so cancellation cannot
        // commit in the narrow gap between that recheck and AttentionRaised.
        let _ordering = self.pairing_attention_broadcast_lock.lock().await;
        #[cfg(test)]
        let outcome = if let Some(hook) = self.pairing_cancel_test_hook(session_id) {
            match self
                .pairing_engine
                .cancel_session_for_generation(session_id, expected_generation)
            {
                Ok(_) | Err(opensui_connect::ConnectError::PairingNotFound) => {}
                Err(err) => return Err(EngineError::Connect(err)),
            }
            hook.after_memory_enter.wait().await;
            hook.after_memory_resume.wait().await;
            let outcome = self
                .connect_repo
                .cancel_pairing_session_for_generation(session_id, expected_generation, &corr)
                .await?;
            for item in &outcome.attention_items {
                self.broadcast_ws(opensui_protocol::WsServerEvent::AttentionResolved {
                    attention_id: item.id.clone(),
                    item: Some(item.clone()),
                });
            }
            outcome
        } else {
            let header = PairingCommandHeader {
                session_generation: expected_generation,
                correlation_id: corr.clone(),
            };
            self.pairing_actors
                .cancel_session(session_id, header)
                .await?
        };
        #[cfg(not(test))]
        let outcome = {
            let header = PairingCommandHeader {
                session_generation: expected_generation,
                correlation_id: corr.clone(),
            };
            self.pairing_actors
                .cancel_session(session_id, header)
                .await?
        };
        drop(_ordering);
        self.refresh_pairing_agents(&outcome.attention_items)
            .await?;
        let already_cancelled = !outcome.stale_generation
            && outcome.status == ConnectPairingCancellationStatus::AlreadyCancelled;
        let cancelled = !outcome.stale_generation
            && matches!(
                outcome.status,
                ConnectPairingCancellationStatus::Cancelled
                    | ConnectPairingCancellationStatus::AlreadyCancelled
            );
        let message = match outcome.status {
            ConnectPairingCancellationStatus::Cancelled => "pairing session cancelled",
            ConnectPairingCancellationStatus::AlreadyCancelled => {
                "pairing session was already cancelled"
            }
            ConnectPairingCancellationStatus::StaleGeneration => {
                "stale generation cancellation ignored"
            }
            ConnectPairingCancellationStatus::Expired => "pairing session already expired",
            ConnectPairingCancellationStatus::Rejected => "pairing was already rejected",
            ConnectPairingCancellationStatus::Failed => "pairing already failed",
            ConnectPairingCancellationStatus::Disconnected => {
                "the phone disconnected before pairing finished"
            }
            ConnectPairingCancellationStatus::EnrollmentCommitted => {
                "device enrollment already committed; revoke the device instead"
            }
        };
        Ok(json!({
            "session_id": session_id,
            "session_generation": outcome.session_generation,
            "stale_generation": outcome.stale_generation,
            "cancelled": cancelled,
            "already_cancelled": already_cancelled,
            "status": outcome.status.as_str(),
            "enrollment_committed": outcome.enrollment_committed,
            "post_commit_stage": outcome.post_commit_stage.map(|s| s.as_str()),
            "device_acknowledged": outcome.post_commit_stage.is_some_and(PairingPostCommitStage::is_acknowledged_or_ready),
            "ready": outcome.post_commit_stage == Some(PairingPostCommitStage::Ready),
            "committed_at": outcome.committed_at.map(|dt| dt.to_rfc3339()),
            "acknowledged_at": outcome.acknowledged_at.map(|dt| dt.to_rfc3339()),
            "ready_at": outcome.ready_at.map(|dt| dt.to_rfc3339()),
            "preexisting_terminal": outcome.preexisting_terminal,
            "device_id": outcome.device_id,
            "cancelled_at": outcome.cancelled_at.map(|dt| dt.to_rfc3339()),
            "resolved_attention_ids": outcome.attention_items.iter().map(|item| item.id.clone()).collect::<Vec<_>>(),
            "message": message,
        }))
    }

    /// Secret-free terminal recovery and post-commit progression outcome for `/pairing/{id}/outcome`.
    /// Combines durable pairing stage/generation state with causal attention metadata without ever
    /// exposing SAS strings, transcript hashes, PSKs, short codes, or raw attention payloads.
    pub async fn connect_pairing_outcome(&self, session_id: &str) -> EngineResult<Value> {
        let durable = self
            .connect_repo
            .pairing_outcome_snapshot(session_id)
            .await?;
        let item = self
            .db()
            .get_device_pairing_terminal_outcome(session_id)
            .await?;
        let context = item.as_ref().and_then(|it| it.context.as_ref());
        let payload = item.as_ref().and_then(|it| it.resolution_payload.as_ref());
        let sibling = payload
            .and_then(|p| p.get("sibling"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let attn_id = item.as_ref().map(|it| it.id.clone());
        let attn_created_at = item.as_ref().map(|it| it.created_at.to_rfc3339());
        let attn_expires_at = context
            .and_then(|c| c.get("expires_at"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let attn_device_id = context
            .and_then(|c| c.get("device_id"))
            .and_then(Value::as_str)
            .map(str::to_string);

        if let Some(snap) = durable {
            return Ok(json!({
                "session_id": session_id,
                "session_generation": snap.session_generation,
                "status": snap.status,
                "reason": snap.reason,
                "cause": snap.cause,
                "sibling": sibling,
                "device_id": snap.device_id.or(attn_device_id),
                "attention_id": attn_id,
                "created_at": attn_created_at,
                "resolved_at": snap.resolved_at.map(|dt| dt.to_rfc3339()),
                "expires_at": attn_expires_at,
                "post_commit_stage": snap.post_commit_stage.map(|s| s.as_str()),
                "enrollment_committed": snap.enrolled,
                "device_acknowledged": snap.device_acknowledged,
                "ready": snap.ready,
                "committed_at": snap.committed_at.map(|dt| dt.to_rfc3339()),
                "acknowledged_at": snap.acknowledged_at.map(|dt| dt.to_rfc3339()),
                "ready_at": snap.ready_at.map(|dt| dt.to_rfc3339()),
            }));
        }

        let current_gen = self
            .connect_repo
            .load_pairing_session_generation(session_id)
            .await?
            .unwrap_or(1);
        Ok(json!({
            "session_id": session_id,
            "session_generation": current_gen,
            "status": "pending",
            "reason": null,
            "cause": null,
            "sibling": false,
            "device_id": attn_device_id,
            "attention_id": attn_id,
            "created_at": attn_created_at,
            "resolved_at": null,
            "expires_at": attn_expires_at,
            "post_commit_stage": null,
            "enrollment_committed": false,
            "device_acknowledged": false,
            "ready": false,
            "committed_at": null,
            "acknowledged_at": null,
            "ready_at": null,
        }))
    }

    /// Secret-free terminal recovery for a pairing session that has no attention row. This is
    /// especially important before a phone scans (cancellation/expiry) and for local TOFU,
    /// which intentionally has no Noise approval item.
    pub async fn connect_pairing_session_recovery(
        &self,
        session_id: &str,
    ) -> EngineResult<Option<Value>> {
        let Some(snap) = self
            .connect_repo
            .pairing_outcome_snapshot(session_id)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(json!({
            "session_id": session_id,
            "session_generation": snap.session_generation,
            "status": snap.status,
            "reason": snap.reason,
            "cause": snap.cause,
            "sibling": false,
            "device_id": snap.device_id,
            "attention_id": null,
            "created_at": null,
            "resolved_at": snap.resolved_at.map(|dt| dt.to_rfc3339()),
            "expires_at": null,
            "post_commit_stage": snap.post_commit_stage.map(|s| s.as_str()),
            "enrollment_committed": snap.enrolled,
            "device_acknowledged": snap.device_acknowledged,
            "ready": snap.ready,
            "committed_at": snap.committed_at.map(|dt| dt.to_rfc3339()),
            "acknowledged_at": snap.acknowledged_at.map(|dt| dt.to_rfc3339()),
            "ready_at": snap.ready_at.map(|dt| dt.to_rfc3339()),
        })))
    }

    pub async fn list_connect_devices(&self) -> EngineResult<Value> {
        let rows = sqlx::query("SELECT * FROM connect_devices ORDER BY created_at ASC")
            .fetch_all(self.db().pool())
            .await?;
        let out = rows.into_iter().map(|r| {
            let scopes: Vec<String> = serde_json::from_str(&r.get::<String,_>("scopes_json")).unwrap_or_default();
            let access = if scopes.iter().any(|s| s == "full-access") { "full-access" }
                else if scopes.iter().any(|s| s == "task-delegate") { "task-delegate" }
                else if scopes.iter().any(|s| s == "approval-required") { "approval-required" } else { "read-only" };
            let pairing_generation = r
                .try_get::<Option<i64>, _>("pairing_generation")
                .ok()
                .flatten()
                .map(|g| g.max(1) as u64);
            let pairing_stage = r
                .try_get::<Option<String>, _>("pairing_stage")
                .ok()
                .flatten();
            let acknowledged_at = r
                .try_get::<Option<String>, _>("acknowledged_at")
                .ok()
                .flatten();
            let ready_at = r
                .try_get::<Option<String>, _>("ready_at")
                .ok()
                .flatten();
            json!({
                "device_id": r.get::<String,_>("id"),
                "name": r.get::<String,_>("label"),
                "platform": r.get::<String,_>("platform"),
                "access_level": access,
                "fingerprint": r.get::<String,_>("key_fingerprint"),
                "last_seen_at": r.get::<Option<String>,_>("last_seen_at"),
                "trust_state": r.get::<String,_>("trust_state"),
                "paired_via": r.get::<String,_>("paired_via"),
                "enrolled_at": r.get::<Option<String>,_>("enrolled_at"),
                "pairing_session_id": r.get::<Option<String>,_>("pairing_session_id"),
                "pairing_generation": pairing_generation,
                "pairing_stage": pairing_stage,
                "acknowledged_at": acknowledged_at,
                "ready_at": ready_at,
                "revoked": r.get::<Option<String>,_>("revoked_at").is_some() || r.get::<String,_>("trust_state") == "revoked",
            })
        }).collect::<Vec<_>>();
        Ok(Value::Array(out))
    }

    pub async fn revoke_connect_device(&self, device_id: &str) -> EngineResult<Value> {
        let device = self.connect_repo.device_by_id(device_id).await?;
        let revocation = RevocationRecord::issue(
            &self.connect_identity,
            device.environment_id.clone(),
            Some(device.id.clone()),
            Some(device.key_fingerprint.clone()),
            "revoked through OpenSUI control plane",
        )?;
        self.connect_repo.revoke_device(&revocation).await?;
        Ok(json!({ "device_id": device_id, "revoked": true }))
    }

    pub async fn oauth_tunnel_start(&self, body: &Value) -> EngineResult<Value> {
        let provider = body
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("provider");
        let port = body
            .get("callback_port")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u16;
        let url = body
            .get("authorization_url")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                EngineError::InvalidState("oauth tunnel requires authorization_url".into())
            })?;
        let public = self.oauth_tunnels.register_session(provider, port, url)?;
        serde_json::to_value(public).map_err(EngineError::Json)
    }

    pub async fn oauth_tunnel_callback(&self, body: &Value) -> EngineResult<Value> {
        let session_id = body
            .get("session_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                EngineError::InvalidState("oauth callback requires session_id".into())
            })?;
        let callback_url = body
            .get("callback_url")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                EngineError::InvalidState("oauth callback requires callback_url".into())
            })?;
        let public = self
            .oauth_tunnels
            .submit_callback(session_id, callback_url)?;
        let replay = if body.get("replay").and_then(Value::as_bool).unwrap_or(false) {
            Some(self.oauth_tunnels.replay_callback(session_id).await?)
        } else {
            None
        };
        Ok(json!({
            "session": public,
            "replay": replay.map(|r| json!({"status": r.status, "success": r.success})),
        }))
    }

    /// Create or rotate an opaque private ICS feed token for an agent. The agent id itself
    /// is intentionally never accepted as feed authority.
    pub async fn mint_ics_feed_token(&self, agent_id: &str) -> EngineResult<String> {
        use rand::RngCore;
        self.db().get_agent(agent_id).await?;
        let mut bytes = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token = format!(
            "ics_{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        sqlx::query("INSERT INTO ics_feed_tokens (token, agent_id, created_at) VALUES (?, ?, ?)")
            .bind(&token)
            .bind(agent_id)
            .bind(ts(Utc::now()))
            .execute(self.db().pool())
            .await?;
        Ok(token)
    }

    pub async fn routine_ics_feed(&self, token: &str) -> EngineResult<String> {
        let token = token.strip_suffix(".ics").unwrap_or(token);
        let valid = self.db().validate_ics_feed_token(token).await?;
        let Some(valid_token) = valid else {
            return Err(EngineError::PermissionDenied(
                "private ICS feed token is invalid or revoked".into(),
            ));
        };
        let agent_id = valid_token.agent_id;
        let rows = sqlx::query(
            "SELECT * FROM routines WHERE enabled = 1 AND agent_id = ? ORDER BY created_at ASC",
        )
        .bind(agent_id)
        .fetch_all(self.db().pool())
        .await?;
        let mut events = Vec::new();
        for row in rows {
            let cfg: Value = serde_json::from_str(&row.get::<String, _>("trigger_config_json"))
                .unwrap_or_else(|_| json!({}));
            let start = cfg
                .get("next_run_at")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);
            let minutes = cfg
                .get("duration_minutes")
                .and_then(Value::as_i64)
                .unwrap_or(30)
                .clamp(1, 24 * 60);
            events.push(IcsRoutineEvent {
                uid: format!("{}@opensui.local", row.get::<String, _>("id")),
                summary: row.get::<String, _>("name"),
                description: Some("OpenSUI private routine reminder".into()),
                starts_at: start,
                ends_at: Some(start + chrono::Duration::minutes(minutes)),
                rrule: cfg.get("rrule").and_then(Value::as_str).map(str::to_string),
                status: IcsEventStatus::Confirmed,
            });
        }
        Ok(generate_private_ics_feed(
            "OpenSUI Routines",
            &events,
            self.redaction(),
        )?)
    }

    /// Redact registered secret material from text columns that Wave 1 indexing
    /// legitimately fills from repository contents. `RedactionRegistry` performs the
    /// replacement without ever exposing the registered plaintext to this layer.
    async fn redact_sqlite_text_columns(&self, table: &str, columns: &[&str]) -> EngineResult<()> {
        let select_cols = columns
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let rows = sqlx::query(&format!("SELECT rowid, {select_cols} FROM \"{table}\""))
            .fetch_all(self.db().pool())
            .await?;
        for row in rows {
            let rowid: i64 = row.get("rowid");
            for col in columns {
                let value: Option<String> = row.try_get(*col).ok().flatten();
                if let Some(value) = value {
                    let redacted = redact_json_text(self.redaction(), &value);
                    if redacted != value {
                        sqlx::query(&format!(
                            "UPDATE \"{table}\" SET \"{col}\" = ? WHERE rowid = ?"
                        ))
                        .bind(redacted)
                        .bind(rowid)
                        .execute(self.db().pool())
                        .await?;
                    }
                }
            }
        }
        Ok(())
    }

    async fn redact_indexed_repository_content(&self) -> EngineResult<()> {
        for (table, columns) in [
            ("repo_files", vec!["path", "package_path", "summary"]),
            (
                "repo_symbols",
                vec![
                    "file_path",
                    "name",
                    "qualified_name",
                    "signature",
                    "docstring",
                ],
            ),
            (
                "repo_edges",
                vec![
                    "src_file_path",
                    "dst_file_path",
                    "dst_name",
                    "evidence_json",
                ],
            ),
            ("repo_chunks", vec!["file_path", "text"]),
            ("repo_chunks_fts", vec!["text", "symbol_names"]),
            (
                "repo_recipes",
                vec![
                    "label",
                    "command",
                    "working_dir",
                    "source_file",
                    "evidence_json",
                ],
            ),
            (
                "wiki_pages",
                vec!["title", "purpose", "body_md", "diagram_mermaid"],
            ),
            ("wiki_page_sources", vec!["file_path", "citation_note"]),
            (
                "context_packs",
                vec!["rendered_md", "included_sources_json"],
            ),
        ] {
            self.redact_sqlite_text_columns(table, &columns).await?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // MCP-facing wrappers (JSON in, redacted JSON out)
    // ------------------------------------------------------------------

    pub async fn mcp_mission_status(&self, args: Value) -> EngineResult<Value> {
        self.mission_status(args.get("mission_id").and_then(Value::as_str))
            .await
    }

    pub async fn mcp_context_pack_get(
        &self,
        args: Value,
        ceiling: AccessPolicy,
        caller_thread_id: &str,
    ) -> EngineResult<Value> {
        let repo_path = args
            .get("repo_path")
            .and_then(Value::as_str)
            .or_else(|| args.get("path").and_then(Value::as_str))
            .ok_or_else(|| {
                EngineError::InvalidState("context_pack_get requires repo_path".into())
            })?;
        let thread = self.db().get_thread(caller_thread_id).await?;
        let agent = self.db().get_agent(&thread.agent_id).await?;
        let allowed_raw = thread
            .repo_path
            .clone()
            .or(thread.worktree_path.clone())
            .unwrap_or(agent.workspace_path.clone());
        let allowed = std::fs::canonicalize(&allowed_raw).map_err(|_| {
            EngineError::PermissionDenied("caller workspace cannot be canonicalized".into())
        })?;
        let requested = canonical_repo_root(repo_path)?;
        // Component-wise Path containment only: string prefixes confuse `/repo` with
        // `/repo-other`, and lexical paths cannot detect symlink escapes.
        if !requested.starts_with(&allowed) {
            return Err(EngineError::PermissionDenied(
                "context pack path escapes the caller thread workspace".into(),
            ));
        }
        let repo_path = requested.to_string_lossy().to_string();
        let _ceiling = ceiling;
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("relevant architecture");
        let budget = args
            .get("token_budget")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        self.build_context_pack(&repo_path, query, budget).await
    }

    pub async fn mcp_directive_search(
        &self,
        args: Value,
        profile: opensui_protocol::RuntimeInstructionsProfile,
    ) -> EngineResult<Value> {
        self.search_directives(&args, profile).await
    }

    pub async fn mcp_quota_status(&self, args: Value) -> EngineResult<Value> {
        self.quota_status_with_route(args.get("task_kind").and_then(Value::as_str))
            .await
    }

    pub async fn mcp_forge_pr_status(&self, args: Value) -> EngineResult<Value> {
        if let Some(id) = args.get("pr_id").and_then(Value::as_str) {
            let pr = self
                .get_forge_pr(id)
                .await?
                .ok_or_else(|| EngineError::InvalidState(format!("pull request {id} not found")))?;
            return serde_json::to_value(pr).map_err(EngineError::Json);
        }
        serde_json::to_value(self.list_forge_prs().await?).map_err(EngineError::Json)
    }

    pub async fn mcp_forge_read_pr_guide(&self, args: Value) -> EngineResult<Value> {
        let id = args.get("pr_id").and_then(Value::as_str).ok_or_else(|| {
            EngineError::InvalidState("forge_read_pr_guide requires pr_id".into())
        })?;
        self.read_pr_guide(id).await
    }

    pub async fn mcp_sandbox_capabilities(&self) -> EngineResult<Value> {
        serde_json::to_value(self.sandbox_capabilities().await?).map_err(EngineError::Json)
    }
}
