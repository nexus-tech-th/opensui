use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use opensui_db::repos::WebhookReplacement;
use opensui_index::{
    LlmWikiManager, LlmWikiUpsertInput, RepoIndexer, WikiCategory, WikiGenerator, WikiLayer,
    WikiPageSummary, WikiSourceInput,
};
use opensui_notify::{AlertEvent, AlertKind, WebhookDispatcher};
use opensui_protocol::{AttentionItem, AttentionKind, NotificationWebhook};
use opensui_quota::{
    ClaudeQuotaProbe, CodexQuotaProbe, LocalGpuProbe, OpenCodeQuotaProbe, ProbeReason,
    ProbeRegistry, QuotaCollector,
};
use serde_json::{json, Value};
use sqlx::Row;

use crate::error::{EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;
use crate::vault_recovery::{new_recovery_ticket_id, MAX_VAULT_RECOVERY_TICKETS};

pub fn default_probe_registry() -> ProbeRegistry {
    let mut registry = ProbeRegistry::new();
    registry.register("claude-code", Arc::new(ClaudeQuotaProbe::new()));
    registry.register("codex", Arc::new(CodexQuotaProbe::new()));
    registry.register("opencode", Arc::new(OpenCodeQuotaProbe::new()));
    registry.register("local-gpu", Arc::new(LocalGpuProbe::default()));
    registry
}

fn decode_notification_key(material: &str) -> Option<[u8; 32]> {
    use base64::Engine;
    let trimmed = material.trim();
    let decoded = if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = Vec::with_capacity(32);
        for pair in trimmed.as_bytes().chunks_exact(2) {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
        }
        Some(out)
    } else {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(trimmed)
            .or_else(|_| base64::engine::general_purpose::STANDARD.decode(trimmed))
            .ok()
    };
    let bytes = decoded.unwrap_or_else(|| trimmed.as_bytes().to_vec());
    if bytes.len() != 32 {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Some(key)
}

impl OrchestratorEngine {
    /// Resolve configured webhook URLs once inside the vault scope, then dispatch network
    /// notification work outside the caller's state-transition path. The queued payload is
    /// already redacted and contains no webhook URL or secret material.
    pub async fn queue_attention_notifications(&self, item: &AttentionItem) {
        let engine_item = item.clone();

        // Privacy-preserving mobile push fanout. Plaintext exists only transiently here;
        // PushNotificationCoordinator seals it into the durable push outbox using the
        // per-device notification key resolved from the vault.
        let device_rows = sqlx::query(
            "SELECT id, environment_id FROM connect_devices WHERE trust_state = 'trusted' AND revoked_at IS NULL ORDER BY created_at ASC",
        )
        .fetch_all(self.db().pool())
        .await
        .unwrap_or_default();
        let mut push_targets = Vec::new();
        let key_scope = opensui_vault::SecretScope {
            thread_id: "system".into(),
            agent_id: "system".into(),
            label: "push-notification-key".into(),
        };
        for row in device_rows {
            let connect_device_id: String = row.get("id");
            let environment_id: String = row.get("environment_id");
            let devices = self
                .connect_repo
                .active_push_devices_for_connect_device(&connect_device_id)
                .await
                .unwrap_or_default();
            for push_device in devices {
                let Ok(secret_ref) = serde_json::from_str::<opensui_vault::SecretRef>(
                    &push_device.notification_key_ref,
                ) else {
                    continue;
                };
                let Ok(material) = self.vault().resolve_secret(&secret_ref, &key_scope) else {
                    continue;
                };
                if let Some(notification_key) = decode_notification_key(&material) {
                    push_targets.push((
                        opensui_connect::PushNotificationTarget {
                            push_device_id: push_device.id,
                            connect_device_id: connect_device_id.clone(),
                            notification_key,
                        },
                        environment_id.clone(),
                    ));
                }
            }
        }
        if !push_targets.is_empty() {
            let mut coordinator = self.push_notifications.lock().await;
            let kind = match engine_item.kind {
                AttentionKind::CommandApproval
                | AttentionKind::DiffApproval
                | AttentionKind::DevicePairing
                | AttentionKind::PlaybookGate => {
                    opensui_connect::NotificationKind::ApprovalRequired
                }
                AttentionKind::SecretRequest | AttentionKind::ArchitectureQuestion => {
                    opensui_connect::NotificationKind::NeedsYou
                }
                AttentionKind::BuildBlocker => opensui_connect::NotificationKind::Failure,
            };
            for (target, environment_id) in push_targets {
                let payload = opensui_connect::SealedNotificationPayload {
                    v: 1,
                    environment_id,
                    device_id: target.connect_device_id.clone(),
                    thread_id: engine_item.thread_id.clone(),
                    attention_id: Some(engine_item.id.clone()),
                    kind,
                    title: self.redaction().redact_text(&engine_item.title),
                    body: self.redaction().redact_text(&engine_item.summary),
                    deep_link: opensui_notify::needs_you_deep_link(&engine_item.id),
                    created_at: Utc::now(),
                };
                let _ = coordinator
                    .enqueue_notification(&target, payload, true, 3_600)
                    .await;
            }
        }

        let hooks = self
            .db()
            .list_enabled_notification_webhooks()
            .await
            .unwrap_or_default();
        if hooks.is_empty() {
            return;
        }
        let mut targets = Vec::new();
        for hook in hooks {
            let scope = notification_webhook_scope(&hook.label);
            match serde_json::from_str::<opensui_vault::SecretRef>(&hook.url_secret_ref) {
                Ok(secret_ref) => match self.vault().resolve_secret(&secret_ref, &scope) {
                    Ok(url) => targets.push((hook.id, hook.kind, url)),
                    Err(err) => {
                        tracing::warn!(
                            webhook_id = %hook.id,
                            error = %self.redaction().redact_text(&err.to_string()),
                            "failed to resolve notification webhook secret"
                        );
                    }
                },
                Err(err) => {
                    tracing::warn!(
                        webhook_id = %hook.id,
                        error = %self.redaction().redact_text(&err.to_string()),
                        "invalid notification webhook secret_ref payload"
                    );
                }
            }
        }
        if targets.is_empty() {
            return;
        }
        let redaction = self.redaction().clone();
        tokio::spawn(async move {
            let dispatcher = WebhookDispatcher::new(redaction);
            let event = AlertEvent {
                kind: AlertKind::NeedsYou,
                title: engine_item.title.clone(),
                body: engine_item.summary.clone(),
                deep_link: opensui_notify::needs_you_deep_link(&engine_item.id),
                thread_id: engine_item.thread_id.clone(),
                attention_id: Some(engine_item.id.clone()),
                occurred_at: Utc::now(),
            };
            for (_id, kind, url) in targets {
                let _ = match kind.as_str() {
                    "telegram" => dispatcher.send_telegram(&url, &event).await,
                    "discord" => dispatcher.send_discord(&url, &event).await,
                    "slack" => dispatcher.send_slack(&url, &event).await,
                    _ => dispatcher.send_generic(&url, &event).await,
                };
            }
        });
    }

    /// Cross-device attention answers suppress and cancel still-unsent push rows.
    pub async fn attention_answered_elsewhere(&self, attention_id: &str) {
        let mut coordinator = self.push_notifications.lock().await;
        let _ = coordinator
            .answer_attention_elsewhere(attention_id, Utc::now())
            .await;
    }

    pub async fn regenerate_pr_guide(&self, pr_id: &str) -> EngineResult<Value> {
        let row = sqlx::query("SELECT snapshot_json FROM pull_requests WHERE id = ?")
            .bind(pr_id)
            .fetch_optional(self.db().pool())
            .await?
            .ok_or_else(|| EngineError::InvalidState("pull request not found".into()))?;
        let snapshot: String = sqlx::Row::get(&row, "snapshot_json");
        let detail: opensui_forge::PullRequestDetail =
            serde_json::from_str(&snapshot).map_err(|_| {
                EngineError::InvalidState("pull request snapshot is unavailable".into())
            })?;
        let unified_diff = detail
            .raw
            .get("unified_diff")
            .and_then(Value::as_str)
            .map(str::to_string);
        // P1-14 R3b: manual regeneration uses the exact same evidence contract as the
        // automatic path — `ready` requires real parsed diff entries with hunks plus
        // complete coverage; anything else persists as `degraded`.
        let has_diff_evidence = opensui_forge::has_parsed_diff_evidence(unified_diff.as_deref());
        // Reserve the generation sequence before generation work begins: a regeneration that
        // started earlier always carries the lower sequence even when it commits later.
        let repo = opensui_forge::ForgeRepository::new(self.db());
        let generation_seq = repo.reserve_guide_generation_seq(pr_id).await?;
        let generated =
            opensui_forge::ReviewGuideEngine::with_redaction(self.redaction().clone()).generate(
                opensui_forge::ReviewGuideInput::from_detail(&detail, unified_diff),
            )?;
        let guide_id = repo
            .insert_review_guide_with_status(
                pr_id,
                generation_seq,
                &generated.guide,
                generated.coverage_complete,
                has_diff_evidence,
            )
            .await?;
        Ok(json!({
            "guide_id": guide_id,
            "generation_seq": generation_seq,
            "risk_level": generated.risk_level.as_str(),
            "coverage_complete": generated.coverage_complete,
            "has_diff_evidence": has_diff_evidence,
        }))
    }

    pub async fn probe_quota_now(&self) -> EngineResult<Value> {
        let collector = QuotaCollector::new(default_probe_registry(), self.db().clone());
        let outcomes = collector
            .collect_discovered_accounts(ProbeReason::Manual, false)
            .await?;
        let payload = json!({
            "probed_at": Utc::now(),
            "accounts": outcomes.iter().map(|outcome| json!({
                "account_id": outcome.account.id,
                "provider": outcome.account.provider,
                "ok": outcome.error.is_none(),
                "error": outcome.error.as_deref().map(|e| self.redaction().redact_text(e)),
            })).collect::<Vec<_>>()
        });
        self.broadcast_ws(opensui_protocol::WsServerEvent::QuotaUpdated {
            quota: payload.clone(),
        });
        Ok(payload)
    }

    /// Trigger a deterministic zero-LLM repository index scan and return the structured
    /// index summary. Used by the CLI-compatible `POST /api/index/scan` route.
    pub async fn scan_repo_index(&self, repo_path: &str) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let indexer = RepoIndexer::new();
        let indexed = indexer
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        Ok(json!({
            "repo_index_id": indexed.report.repo_index_id,
            "head_sha": indexed.report.head_sha,
            "file_count": indexed.report.file_count,
            "symbol_count": indexed.report.symbol_count,
            "edge_count": indexed.report.edge_count,
            "chunk_count": indexed.report.chunk_count,
            "recipe_count": indexed.report.recipe_count,
            "cache_hit": indexed.report.cache_hit,
        }))
    }

    pub async fn regenerate_wiki(&self, repo_path: &str) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let indexer = RepoIndexer::new();
        let indexed = indexer
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let report = WikiGenerator::new()
            .generate_and_persist(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.snapshot,
                self.redaction(),
            )
            .await?;
        Ok(json!({
            "repo_index_id": indexed.report.repo_index_id,
            "page_count": report.page_count,
            "preserved_llm_page_count": report.preserved_llm_page_count,
            "stale_llm_page_count": report.stale_llm_page_count,
            "pages": report.pages.iter().map(|p| json!({
                "id": p.page_id,
                "page_key": p.page_key,
                "title": p.title,
                "source_count": p.source_count,
            })).collect::<Vec<_>>(),
        }))
    }

    pub async fn list_wiki(&self, repo_path: &str) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let _ = LlmWikiManager::new()
            .sync_from_disk(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                self.redaction(),
            )
            .await?;
        let pages = self
            .index_repo
            .list_wiki_pages(&indexed.report.repo_index_id)
            .await?;
        Ok(json!({
            "repo_index_id": indexed.report.repo_index_id,
            "pages": pages.iter().map(wiki_summary_json).collect::<Vec<_>>(),
        }))
    }

    pub async fn get_wiki_page(&self, page_id: &str) -> EngineResult<Value> {
        let page = self.index_repo.get_wiki_page_by_id(page_id).await?;
        Ok(stored_wiki_page_json(&page))
    }

    pub async fn read_wiki_for_repo(
        &self,
        repo_path: &str,
        page_key: Option<&str>,
        page_id: Option<&str>,
        special: Option<&str>,
    ) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let manager = LlmWikiManager::new();
        let _ = manager
            .sync_from_disk(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                self.redaction(),
            )
            .await?;
        if let Some(kind) = special {
            let content = manager
                .read_special_file(
                    &self.index_repo,
                    &indexed.report.repo_index_id,
                    &root,
                    kind,
                    self.redaction(),
                )
                .await?;
            return Ok(json!({
                "repo_index_id": indexed.report.repo_index_id,
                "special": kind,
                "markdown": content,
            }));
        }
        if let Some(id) = page_id {
            let page = self.index_repo.get_wiki_page_by_id(id).await?;
            if page.summary.repo_index_id != indexed.report.repo_index_id {
                return Err(EngineError::Index(opensui_index::IndexError::NotFound(
                    format!("wiki page {id}"),
                )));
            }
            return Ok(stored_wiki_page_json(&page));
        }
        let key = page_key.ok_or_else(|| {
            EngineError::InvalidState("page_key, page_id, or special is required".into())
        })?;
        let page = self
            .index_repo
            .get_wiki_page(&indexed.report.repo_index_id, key)
            .await?;
        Ok(stored_wiki_page_json(&page))
    }

    pub async fn search_wiki(
        &self,
        repo_path: &str,
        query: &str,
        category: Option<&str>,
        layer: Option<&str>,
        limit: usize,
    ) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let parsed_category = category
            .filter(|c| !c.trim().is_empty())
            .map(WikiCategory::parse)
            .transpose()?;
        let parsed_layer = layer
            .filter(|l| !l.trim().is_empty())
            .map(WikiLayer::parse)
            .transpose()?;
        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let _ = LlmWikiManager::new()
            .sync_from_disk(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                self.redaction(),
            )
            .await?;
        let results = self
            .index_repo
            .search_wiki_pages(
                &indexed.report.repo_index_id,
                query,
                parsed_category,
                parsed_layer,
                limit,
            )
            .await?;
        Ok(json!({
            "repo_index_id": indexed.report.repo_index_id,
            "query": query,
            "results": results,
        }))
    }

    pub async fn upsert_llm_wiki_page(
        &self,
        repo_path: &str,
        body: &Value,
        updated_by_thread_id: Option<&str>,
    ) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let page_key = required(body, "page_key")?.to_string();
        let title = required(body, "title")?.to_string();
        let category = WikiCategory::parse(required(body, "category")?)?;
        let purpose = required(body, "purpose")?.to_string();
        let body_md = body
            .get("body_md")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::InvalidState("body_md is required".into()))?
            .to_string();
        let diagram_mermaid = body
            .get("diagram_mermaid")
            .and_then(Value::as_str)
            .map(str::to_string);
        let tags: Vec<String> = match body.get("tags") {
            None | Some(Value::Null) => Vec::new(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| {
                EngineError::InvalidState("tags must be an array of strings".into())
            })?,
        };
        let sources = parse_wiki_sources_arg(body.get("sources"))?;

        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let page = LlmWikiManager::new()
            .upsert_llm_page(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                LlmWikiUpsertInput {
                    page_key,
                    title,
                    category,
                    purpose,
                    body_md,
                    tags,
                    sources,
                    diagram_mermaid,
                    updated_by_thread_id: updated_by_thread_id.map(str::to_string),
                },
                self.redaction(),
            )
            .await?;
        Ok(stored_wiki_page_json(&page))
    }

    pub async fn lint_wiki(
        &self,
        repo_path: &str,
        source_thread_id: Option<&str>,
    ) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let report = LlmWikiManager::new()
            .lint_wiki(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                source_thread_id,
                self.redaction(),
            )
            .await?;
        Ok(serde_json::to_value(report)?)
    }

    pub async fn get_wiki_catalog(&self, repo_path: &str) -> EngineResult<Value> {
        let root = canonical_existing_dir(repo_path)?;
        let indexed = RepoIndexer::new()
            .ensure_repository_index_redacted(&self.index_repo, &root, None, self.redaction())
            .await?;
        let catalog = LlmWikiManager::new()
            .get_catalog(
                &self.index_repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                self.redaction(),
            )
            .await?;
        Ok(serde_json::to_value(catalog)?)
    }

    pub async fn mint_ics_token(&self, body: &Value) -> EngineResult<Value> {
        let agent_id = body
            .get("agent_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                body.get("agentId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let agent_id = if let Some(agent_id) = agent_id {
            agent_id
        } else {
            sqlx::query_scalar::<_, String>(
                "SELECT id FROM agents WHERE hidden_at IS NULL ORDER BY created_at ASC LIMIT 1",
            )
            .fetch_optional(self.db().pool())
            .await?
            .ok_or_else(|| EngineError::InvalidState("agent_id is required".into()))?
        };
        let expires_at = body
            .get("expires_at")
            .and_then(Value::as_str)
            .map(|raw| {
                chrono::DateTime::parse_from_rfc3339(raw)
                    .map(|dt| dt.with_timezone(&Utc))
                    .map_err(|_| EngineError::InvalidState("expires_at must be RFC3339".into()))
            })
            .transpose()?;
        let token = self
            .db()
            .mint_ics_feed_token(
                &agent_id,
                body.get("label").and_then(Value::as_str),
                expires_at,
            )
            .await?;
        let fingerprint = ics_token_fingerprint(&token.token);
        Ok(json!({
            "id": fingerprint,
            "token": token.token,
            "agent_id": token.agent_id,
            "label": token.label,
            "expires_at": token.expires_at,
            "created_at": token.created_at,
            "feed_path": format!("/routines/{}.ics", token.token),
        }))
    }

    pub async fn revoke_ics_token(&self, token_or_id: &str) -> EngineResult<Value> {
        let mut revoked = self.db().revoke_ics_feed_token(token_or_id).await?;
        if !revoked {
            // Also accept the stable 16-hex blake3 listing fingerprint (`id`) returned by
            // `GET /api/routines/tokens`, so operators can revoke tokens listed after creation
            // without the server ever re-exposing raw `ics_` bearer strings.
            let tokens = self.db().list_ics_feed_tokens().await?;
            for entry in tokens {
                if entry.revoked_at.is_none() && ics_token_fingerprint(&entry.token) == token_or_id
                {
                    revoked = self.db().revoke_ics_feed_token(&entry.token).await?;
                    break;
                }
            }
        }
        if !revoked {
            return Err(EngineError::InvalidState("ICS feed token not found".into()));
        }
        Ok(json!({"revoked": true}))
    }

    pub async fn upsert_notification_webhook(&self, body: &Value) -> EngineResult<Value> {
        let kind = required(body, "kind")?;
        if !matches!(kind, "telegram" | "discord" | "slack" | "generic") {
            return Err(EngineError::InvalidState(
                "webhook kind must be telegram, discord, slack, or generic".into(),
            ));
        }
        let label = required(body, "label")?;
        let url = required(body, "url")?;
        if !(url.starts_with("https://")
            || url.starts_with("http://127.0.0.1")
            || url.starts_with("http://localhost"))
        {
            return Err(EngineError::InvalidState(
                "webhook url must be HTTPS or loopback test HTTP".into(),
            ));
        }
        let id = body
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("nwh_{}", uuid::Uuid::new_v4().simple()));
        let guard = self.vault_recovery_lock.lock().await;
        let store = self
            .stage_secret_for_publication(
                &guard,
                notification_webhook_scope(label),
                url,
                chrono::Duration::days(365),
                false,
            )
            .await?;
        let reference = serde_json::to_string(&store.reference)?;
        let replacement = WebhookReplacement {
            kind,
            label,
            url_secret_ref: &reference,
            enabled: body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            store_ticket_id: &store.ticket_id,
        };
        let (row, cleanup_pending) = self
            .publish_webhook_binding(&guard, &id, Some(replacement))
            .await?;
        let mut receipt = serde_json::to_value(row.ok_or_else(|| {
            EngineError::InvalidState("missing published notification webhook".into())
        })?)?;
        if cleanup_pending {
            receipt["credential_cleanup_pending"] = json!(true);
        }
        Ok(receipt)
    }

    pub async fn list_notification_webhooks(&self) -> EngineResult<Value> {
        let rows = self.db().list_enabled_notification_webhooks().await?;
        Ok(json!({"webhooks": rows}))
    }

    pub async fn delete_notification_webhook(&self, id: &str) -> EngineResult<Value> {
        let guard = self.vault_recovery_lock.lock().await;
        let (deleted, cleanup_pending) = self.publish_webhook_binding(&guard, id, None).await?;
        if deleted.is_none() {
            return Err(EngineError::InvalidState(
                "notification webhook not found".into(),
            ));
        }
        let mut receipt = json!({"deleted": true});
        if cleanup_pending {
            receipt["credential_cleanup_pending"] = json!(true);
        }
        Ok(receipt)
    }

    async fn publish_webhook_binding(
        &self,
        guard: &tokio::sync::MutexGuard<'_, ()>,
        id: &str,
        replacement: Option<WebhookReplacement<'_>>,
    ) -> EngineResult<(Option<NotificationWebhook>, bool)> {
        let new_ticket_id = replacement.as_ref().map(|binding| binding.store_ticket_id);
        let retired_id = new_recovery_ticket_id();
        let result = self
            .db()
            .publish_notification_webhook(
                id,
                replacement,
                &retired_id,
                MAX_VAULT_RECOVERY_TICKETS,
                |previous| {
                    let invalid_binding = || {
                        opensui_db::DbError::InvalidInput(
                            "invalid webhook credential binding".into(),
                        )
                    };
                    let reference = serde_json::from_str(&previous.url_secret_ref)
                        .map_err(|_| invalid_binding())?;
                    let handle = self
                        .vault()
                        .recovery_handle_for_reference(
                            &reference,
                            &notification_webhook_scope(&previous.label),
                        )
                        .map_err(|_| invalid_binding())?;
                    Ok(handle.as_str().to_owned())
                },
            )
            .await;
        if result.is_err() {
            if let Some(ticket_id) = new_ticket_id {
                let _ = self.reconcile_armed_vault_ticket(guard, ticket_id).await;
            }
        }
        let cleanup_pending = self
            .reconcile_armed_vault_ticket(guard, &retired_id)
            .await
            .is_err();
        Ok((result?, cleanup_pending))
    }

    /// Dispatch one redacted attention alert through configured generic webhooks. Provider-specific
    /// webhook formats are selected by `kind`; failures are returned as data instead of leaking
    /// webhook URLs or secrets into errors.
    pub async fn dispatch_attention_notification(
        &self,
        item: &AttentionItem,
    ) -> EngineResult<Value> {
        let hooks = self.db().list_enabled_notification_webhooks().await?;
        let dispatcher = WebhookDispatcher::new(self.redaction().clone());
        let event = AlertEvent {
            kind: AlertKind::NeedsYou,
            title: item.title.clone(),
            body: item.summary.clone(),
            attention_id: Some(item.id.clone()),
            thread_id: item.thread_id.clone(),
            deep_link: opensui_notify::needs_you_deep_link(&item.id),
            occurred_at: Utc::now(),
        };
        let mut results = Vec::new();
        for hook in hooks {
            let scope = notification_webhook_scope(&hook.label);
            let outcome = async {
                let secret_ref: opensui_vault::SecretRef =
                    serde_json::from_str(&hook.url_secret_ref)?;
                let url = self.vault().resolve_secret(&secret_ref, &scope)?;
                let status = match hook.kind.as_str() {
                    "telegram" => dispatcher.send_telegram(&url, &event).await?,
                    "discord" => dispatcher.send_discord(&url, &event).await?,
                    "slack" => dispatcher.send_slack(&url, &event).await?,
                    _ => dispatcher.send_generic(&url, &event).await?,
                };
                Ok::<u16, EngineError>(status)
            }
            .await;
            results.push(match outcome {
                Ok(status) => json!({"id": hook.id, "kind": hook.kind, "status": status, "ok": true}),
                Err(err) => json!({"id": hook.id, "kind": hook.kind, "ok": false, "error": self.redaction().redact_text(&err.to_string())}),
            });
        }
        let payload = json!({"attention_id": item.id, "results": results});
        self.broadcast_ws(opensui_protocol::WsServerEvent::NotificationDispatched {
            notification: payload.clone(),
        });
        Ok(payload)
    }
}

fn notification_webhook_scope(label: &str) -> opensui_vault::SecretScope {
    opensui_vault::SecretScope {
        thread_id: "system".into(),
        agent_id: "system".into(),
        label: format!("notification-webhook:{label}"),
    }
}

fn required<'a>(body: &'a Value, key: &str) -> EngineResult<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| EngineError::InvalidState(format!("{key} is required")))
}

fn canonical_existing_dir(repo_path: &str) -> EngineResult<PathBuf> {
    let path = PathBuf::from(repo_path)
        .canonicalize()
        .map_err(|e| EngineError::InvalidState(format!("repo_path is invalid: {e}")))?;
    if !path.is_dir() {
        return Err(EngineError::InvalidState(
            "repo_path is not a directory".into(),
        ));
    }
    Ok(path)
}

fn wiki_summary_json(p: &WikiPageSummary) -> Value {
    json!({
        "id": p.id,
        "repo_index_id": p.repo_index_id,
        "page_key": p.page_key,
        "title": p.title,
        "purpose": p.purpose,
        "parent_page_key": p.parent_page_key,
        "generated_by": p.generated_by,
        "source_head_sha": p.source_head_sha,
        "stale": p.stale,
        "generated_at": p.generated_at,
        "source_count": p.source_count,
        "wiki_layer": p.wiki_layer.as_str(),
        "category": p.category.as_str(),
        "markdown_path": p.markdown_path,
        "tags": p.tags,
        "wikilinks": p.wikilinks,
        "updated_by_thread_id": p.updated_by_thread_id,
        "updated_at": p.updated_at,
    })
}

fn stored_wiki_page_json(page: &opensui_index::StoredWikiPage) -> Value {
    let mut val = wiki_summary_json(&page.summary);
    let markdown = match page.diagram_mermaid.as_deref() {
        Some(mermaid) if !mermaid.trim().is_empty() && !page.body_md.contains("```mermaid") => {
            format!("{}\n\n```mermaid\n{}\n```\n", page.body_md, mermaid)
        }
        _ => page.body_md.clone(),
    };
    if let Some(obj) = val.as_object_mut() {
        obj.insert("source_count".into(), json!(page.sources.len()));
        obj.insert("body_md".into(), json!(page.body_md));
        obj.insert("markdown".into(), json!(markdown));
        obj.insert("diagram_mermaid".into(), json!(page.diagram_mermaid));
        obj.insert(
            "sources".into(),
            json!(page
                .sources
                .iter()
                .map(|source| json!({
                    "file_path": source.file_path,
                    "symbol_id": source.symbol_id,
                    "start_line": source.start_line,
                    "end_line": source.end_line,
                    "citation_note": source.citation_note,
                }))
                .collect::<Vec<_>>()),
        );
    }
    val
}

fn parse_wiki_sources_arg(raw: Option<&Value>) -> EngineResult<Vec<WikiSourceInput>> {
    let Some(value) = raw else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value
        .as_array()
        .ok_or_else(|| EngineError::InvalidState("sources must be an array".into()))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Some(text) = item.as_str() {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (file_path, start_line, end_line) =
                if let Some((path, range)) = trimmed.rsplit_once(':') {
                    if let Some((s, e)) = range.split_once('-') {
                        if let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) {
                            (path.to_string(), start.max(1), Some(end.max(start.max(1))))
                        } else {
                            (trimmed.to_string(), 1, None)
                        }
                    } else if let Ok(start) = range.parse::<usize>() {
                        (path.to_string(), start.max(1), None)
                    } else {
                        (trimmed.to_string(), 1, None)
                    }
                } else {
                    (trimmed.to_string(), 1, None)
                };
            out.push(WikiSourceInput {
                file_path,
                symbol_id: None,
                start_line,
                end_line,
                citation_note: None,
            });
            continue;
        }
        let obj = item.as_object().ok_or_else(|| {
            EngineError::InvalidState("each wiki source must be a string or object".into())
        })?;
        let file_path = obj
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| EngineError::InvalidState("wiki source file_path is required".into()))?
            .to_string();
        let start_line = obj
            .get("start_line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let end_line = obj
            .get("end_line")
            .and_then(Value::as_u64)
            .map(|e| (e as usize).max(start_line));
        let symbol_id = obj
            .get("symbol_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let citation_note = obj
            .get("citation_note")
            .and_then(Value::as_str)
            .map(str::to_string);
        out.push(WikiSourceInput {
            file_path,
            symbol_id,
            start_line,
            end_line,
            citation_note,
        });
    }
    Ok(out)
}

/// Stable 16-hex blake3 fingerprint used as the public `id` for ICS feed tokens so listings
/// and revocation never need to echo raw `ics_` credentials after initial minting.
pub fn ics_token_fingerprint(raw_token: &str) -> String {
    blake3::hash(raw_token.as_bytes()).to_hex().as_str()[..16].to_string()
}
