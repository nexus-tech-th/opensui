use chrono::Utc;
use opensui_db::Database;
use sqlx::Row;
use uuid::Uuid;

use crate::directive::DirectiveDocument;
use crate::error::KnowledgeResult;
use crate::memory::MemoryEntry;
use crate::scanner::SkillScanReport;

#[derive(Debug, Clone)]
pub struct DirectiveUsageInput<'a> {
    pub directive_id: &'a str,
    pub thread_id: Option<&'a str>,
    pub mission_id: Option<&'a str>,
    pub mission_item_id: Option<&'a str>,
    pub invocation_kind: &'a str,
    pub relevance_score: Option<f64>,
    pub outcome: Option<&'a str>,
    pub notes: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct LearningEventRecord {
    pub id: String,
    pub kind: String,
    pub payload_json: String,
    pub evidence_refs_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct LearningCandidateInsert<'a> {
    pub learning_event_id: Option<&'a str>,
    pub candidate_kind: &'a str,
    pub scope_kind: &'a str,
    pub scope_id: &'a str,
    pub title: &'a str,
    pub proposed_body_md: &'a str,
    pub rationale: &'a str,
    pub confidence: f64,
    pub risk_level: &'a str,
    pub status: &'a str,
    pub target_directive_id: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct KnowledgeRepository {
    db: Database,
}

impl KnowledgeRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Upsert one parsed canonical Markdown directive and refresh its FTS projection.
    pub async fn upsert_directive(
        &self,
        document: &DirectiveDocument,
        scope_id: &str,
        source_kind: &str,
        repo_id: Option<&str>,
        source_path: &str,
        conflict_state: &str,
    ) -> KnowledgeResult<String> {
        let now = Utc::now().to_rfc3339();
        let scope_kind = document.opensui.scope.level.as_str();
        let existing = sqlx::query(
            "SELECT id, current_version, content_hash FROM directives WHERE scope_kind = ? AND scope_id = ? AND name = ?",
        )
        .bind(scope_kind)
        .bind(scope_id)
        .bind(&document.name)
        .fetch_optional(self.db.pool())
        .await?;

        let trigger_json = serde_json::to_string(&document.opensui.triggers)?;
        let scope_json = serde_json::to_string(&document.opensui.scope)?;
        let pinned_repos_json = serde_json::to_string(&document.opensui.scope.repos)?;
        let frontmatter_json = serde_json::to_string(&document.frontmatter_json)?;

        let (directive_id, version, changed) = if let Some(row) = existing {
            let id: String = row.try_get("id")?;
            let current_version: i64 = row.try_get("current_version")?;
            let old_hash: String = row.try_get("content_hash")?;
            let changed = old_hash != document.content_hash;
            let version = if changed {
                current_version + 1
            } else {
                current_version
            };
            sqlx::query(
                r#"
                UPDATE directives SET
                    directive_kind = ?, scope_json = ?, source_kind = ?, repo_id = ?, path = ?, description = ?,
                    macro = ?, invocation_policy = ?, sensitivity = ?, provider_share_policy = ?,
                    trigger_json = ?, pinned_repos_json = ?, enabled = 1, conflict_state = ?,
                    current_version = ?, content_hash = ?, updated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(document.opensui.directive_kind.as_str())
            .bind(&scope_json)
            .bind(source_kind)
            .bind(repo_id)
            .bind(source_path)
            .bind(&document.description)
            .bind(&document.macro_name)
            .bind(document.opensui.invocation_policy.as_str())
            .bind(document.opensui.sensitivity.as_str())
            .bind(document.opensui.provider_share_policy.as_str())
            .bind(&trigger_json)
            .bind(&pinned_repos_json)
            .bind(conflict_state)
            .bind(version)
            .bind(&document.content_hash)
            .bind(&now)
            .bind(&id)
            .execute(self.db.pool())
            .await?;
            (id, version, changed)
        } else {
            let id = format!("dir_{}", Uuid::new_v4().simple());
            sqlx::query(
                r#"
                INSERT INTO directives (
                    id, directive_kind, scope_kind, scope_id, scope_json, source_kind, repo_id, path,
                    name, description, macro, invocation_policy, sensitivity, provider_share_policy,
                    trigger_json, pinned_repos_json, enabled, conflict_state, current_version,
                    content_hash, created_at, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, 1, ?, ?, ?)
                "#,
            )
            .bind(&id)
            .bind(document.opensui.directive_kind.as_str())
            .bind(scope_kind)
            .bind(scope_id)
            .bind(&scope_json)
            .bind(source_kind)
            .bind(repo_id)
            .bind(source_path)
            .bind(&document.name)
            .bind(&document.description)
            .bind(&document.macro_name)
            .bind(document.opensui.invocation_policy.as_str())
            .bind(document.opensui.sensitivity.as_str())
            .bind(document.opensui.provider_share_policy.as_str())
            .bind(&trigger_json)
            .bind(&pinned_repos_json)
            .bind(conflict_state)
            .bind(&document.content_hash)
            .bind(&now)
            .bind(&now)
            .execute(self.db.pool())
            .await?;
            (id, 1, true)
        };

        if changed {
            sqlx::query(
                r#"
                INSERT INTO directive_versions (
                    id, directive_id, version, body_md, frontmatter_json, change_reason, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(format!("dv_{}", Uuid::new_v4().simple()))
            .bind(&directive_id)
            .bind(version)
            .bind(&document.body_md)
            .bind(&frontmatter_json)
            .bind(if version == 1 {
                "initial scan"
            } else {
                "content hash changed"
            })
            .bind(&now)
            .execute(self.db.pool())
            .await?;
        }

        sqlx::query("DELETE FROM directives_fts WHERE directive_id = ?")
            .bind(&directive_id)
            .execute(self.db.pool())
            .await?;
        sqlx::query(
            "INSERT INTO directives_fts (directive_id, name, description, body) VALUES (?, ?, ?, ?)",
        )
        .bind(&directive_id)
        .bind(&document.name)
        .bind(&document.description)
        .bind(&document.body_md)
        .execute(self.db.pool())
        .await?;

        Ok(directive_id)
    }

    /// Persist canonical directives and explicit conflict records from a ten-root scan.
    /// Duplicates and shadowed variants are never silently merged into the canonical body.
    pub async fn sync_scan_report(
        &self,
        report: &SkillScanReport,
        scope_id: &str,
        repo_id: Option<&str>,
    ) -> KnowledgeResult<Vec<String>> {
        let mut ids = Vec::new();
        for scanned in report.canonical_directives() {
            let state = scanned.state.as_str();
            let id = self
                .upsert_directive(
                    &scanned.document,
                    scope_id,
                    "REPO_FILE",
                    repo_id,
                    &scanned.source_path.to_string_lossy(),
                    state,
                )
                .await?;
            ids.push(id);
        }

        let now = Utc::now().to_rfc3339();
        for conflict in &report.conflicts {
            let canonical_id: Option<String> = sqlx::query_scalar(
                "SELECT id FROM directives WHERE scope_id = ? AND name = ? ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(scope_id)
            .bind(&conflict.name)
            .fetch_optional(self.db.pool())
            .await?;
            let Some(canonical_id) = canonical_id else {
                continue;
            };
            for source in &conflict.conflicting_sources {
                sqlx::query(
                    r#"
                    INSERT INTO directive_conflicts (
                        id, scope_kind, scope_id, name, canonical_directive_id,
                        canonical_source_path, canonical_content_hash,
                        conflicting_source_path, conflicting_content_hash,
                        resolution_policy, status, created_at
                    ) VALUES (?, 'REPOSITORY', ?, ?, ?, ?, ?, ?, ?, ?, 'OPEN', ?)
                    ON CONFLICT(scope_kind, scope_id, name, conflicting_source_path) DO UPDATE SET
                        canonical_directive_id = excluded.canonical_directive_id,
                        canonical_content_hash = excluded.canonical_content_hash,
                        conflicting_content_hash = excluded.conflicting_content_hash,
                        resolution_policy = excluded.resolution_policy
                    "#,
                )
                .bind(format!("dxc_{}", Uuid::new_v4().simple()))
                .bind(scope_id)
                .bind(&conflict.name)
                .bind(&canonical_id)
                .bind(conflict.canonical_source_path.to_string_lossy().to_string())
                .bind(&conflict.canonical_content_hash)
                .bind(source.source_path.to_string_lossy().to_string())
                .bind(&source.content_hash)
                .bind(&conflict.resolution_policy)
                .bind(&now)
                .execute(self.db.pool())
                .await?;
            }
        }
        Ok(ids)
    }

    pub async fn list_enabled_directives(&self) -> KnowledgeResult<Vec<DirectiveRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT
                d.id, d.directive_kind, d.scope_kind, d.scope_id, d.scope_json, d.source_kind,
                d.repo_id, d.path, d.name, d.description, d.macro, d.invocation_policy,
                d.sensitivity, d.provider_share_policy, d.trigger_json, d.pinned_repos_json,
                d.enabled, d.conflict_state, d.current_version, d.content_hash, d.usage_count,
                d.helpful_count, d.misleading_count, d.last_used_at, d.created_at, d.updated_at,
                COALESCE(v.body_md, '') AS body_md,
                COALESCE(v.frontmatter_json, '{}') AS frontmatter_json
            FROM directives d
            LEFT JOIN directive_versions v
              ON v.directive_id = d.id AND v.version = d.current_version
            WHERE d.enabled = 1
            ORDER BY d.updated_at DESC
            "#,
        )
        .fetch_all(self.db.pool())
        .await?;
        rows.into_iter().map(row_to_directive).collect()
    }

    pub async fn fts_ranks(&self, fts_query: &str) -> KnowledgeResult<Vec<(String, f64)>> {
        if fts_query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT directive_id, bm25(directives_fts) AS rank FROM directives_fts WHERE directives_fts MATCH ?",
        )
        .bind(fts_query)
        .fetch_all(self.db.pool())
        .await?;
        let mut out = Vec::new();
        for row in rows {
            out.push((
                row.try_get::<String, _>("directive_id")?,
                row.try_get::<f64, _>("rank")?,
            ));
        }
        Ok(out)
    }

    pub async fn record_directive_usage(
        &self,
        usage: &DirectiveUsageInput<'_>,
    ) -> KnowledgeResult<String> {
        let id = format!("du_{}", Uuid::new_v4().simple());
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO directive_usage (
                id, directive_id, thread_id, mission_id, mission_item_id,
                invocation_kind, relevance_score, outcome, notes, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(usage.directive_id)
        .bind(usage.thread_id)
        .bind(usage.mission_id)
        .bind(usage.mission_item_id)
        .bind(usage.invocation_kind)
        .bind(usage.relevance_score)
        .bind(usage.outcome)
        .bind(usage.notes)
        .bind(&now)
        .execute(self.db.pool())
        .await?;

        let helpful_inc = i64::from(matches!(usage.outcome, Some("USEFUL")));
        let misleading_inc = i64::from(matches!(usage.outcome, Some("MISLEADING")));
        sqlx::query(
            r#"
            UPDATE directives
            SET usage_count = usage_count + 1,
                helpful_count = helpful_count + ?,
                misleading_count = misleading_count + ?,
                last_used_at = ?,
                updated_at = ?
            WHERE id = ?
            "#,
        )
        .bind(helpful_inc)
        .bind(misleading_inc)
        .bind(&now)
        .bind(&now)
        .bind(usage.directive_id)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    /// Retrieve recent failure-shaped learning events. Mission-linked turns receive events for
    /// that mission/item; unscoped turns receive only unscoped events so cross-mission evidence
    /// does not silently leak across repositories.
    pub async fn list_failure_learning_events(
        &self,
        mission_id: Option<&str>,
        mission_item_id: Option<&str>,
        limit: usize,
    ) -> KnowledgeResult<Vec<LearningEventRecord>> {
        let limit = limit.clamp(1, 50) as i64;
        let rows = if mission_id.is_some() || mission_item_id.is_some() {
            sqlx::query(
                r#"
                SELECT id, kind, payload_json, evidence_refs_json, created_at
                FROM learning_events
                WHERE kind IN ('USER_CORRECTION', 'PR_REVIEW_FEEDBACK', 'ROLLBACK', 'HUMAN_TAKEOVER', 'VERIFICATION_RECOVERY')
                  AND ((? IS NOT NULL AND mission_id = ?) OR (? IS NOT NULL AND mission_item_id = ?))
                ORDER BY created_at DESC
                LIMIT ?
                "#,
            )
            .bind(mission_id)
            .bind(mission_id)
            .bind(mission_item_id)
            .bind(mission_item_id)
            .bind(limit)
            .fetch_all(self.db.pool())
            .await?
        } else {
            sqlx::query(
                r#"
                SELECT id, kind, payload_json, evidence_refs_json, created_at
                FROM learning_events
                WHERE kind IN ('USER_CORRECTION', 'PR_REVIEW_FEEDBACK', 'ROLLBACK', 'HUMAN_TAKEOVER', 'VERIFICATION_RECOVERY')
                  AND mission_id IS NULL AND mission_item_id IS NULL
                ORDER BY created_at DESC
                LIMIT ?
                "#,
            )
            .bind(limit)
            .fetch_all(self.db.pool())
            .await?
        };
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(LearningEventRecord {
                id: row.try_get("id")?,
                kind: row.try_get("kind")?,
                payload_json: row.try_get("payload_json")?,
                evidence_refs_json: row.try_get("evidence_refs_json")?,
                created_at: row.try_get("created_at")?,
            });
        }
        Ok(out)
    }

    pub async fn upsert_memory_drive(
        &self,
        owner_kind: &str,
        owner_id: &str,
        repo_path: &str,
        remote_url: Option<&str>,
    ) -> KnowledgeResult<String> {
        let now = Utc::now().to_rfc3339();
        if let Some(id) = sqlx::query_scalar::<_, String>(
            "SELECT id FROM memory_drives WHERE owner_kind = ? AND owner_id = ? AND repo_path = ?",
        )
        .bind(owner_kind)
        .bind(owner_id)
        .bind(repo_path)
        .fetch_optional(self.db.pool())
        .await?
        {
            sqlx::query(
                "UPDATE memory_drives SET remote_url = ?, enabled = 1, updated_at = ? WHERE id = ?",
            )
            .bind(remote_url)
            .bind(&now)
            .bind(&id)
            .execute(self.db.pool())
            .await?;
            return Ok(id);
        }

        let id = format!("mdr_{}", Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO memory_drives (id, owner_kind, owner_id, repo_path, remote_url, enabled, dreaming_enabled, created_at, updated_at)
            VALUES (?, ?, ?, ?, ?, 1, 1, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(owner_kind)
        .bind(owner_id)
        .bind(repo_path)
        .bind(remote_url)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn sync_memory_entries(
        &self,
        drive_id: &str,
        entries: &[MemoryEntry],
    ) -> KnowledgeResult<usize> {
        let now = Utc::now().to_rfc3339();
        let mut synced = 0usize;
        for entry in entries {
            let added_at = entry.added_at.clone().unwrap_or_else(|| now.clone());
            let metadata = serde_json::json!({
                "provenance_source": entry.provenance_source,
                "raw_line": entry.raw_line,
            })
            .to_string();
            let db_entry_id = format!(
                "mem_{}",
                blake3::hash(format!("{}:{}", drive_id, entry.entry_hash).as_bytes()).to_hex()
            );
            sqlx::query(
                r#"
                INSERT INTO memory_entries (
                    id, drive_id, path, line_no, entry_hash, body, source_url, added_at,
                    redaction_status, sensitivity, provider_share_policy, metadata_json
                ) VALUES (?, ?, ?, ?, ?, ?, NULL, ?, 'PASSED', 'INTERNAL', 'APPROVED_PROVIDERS', ?)
                ON CONFLICT(drive_id, entry_hash) DO UPDATE SET
                    path = excluded.path,
                    line_no = excluded.line_no,
                    body = excluded.body,
                    added_at = excluded.added_at,
                    metadata_json = excluded.metadata_json
                "#,
            )
            .bind(&db_entry_id)
            .bind(drive_id)
            .bind(&entry.path)
            .bind(entry.line_no as i64)
            .bind(&entry.entry_hash)
            .bind(&entry.body)
            .bind(&added_at)
            .bind(&metadata)
            .execute(self.db.pool())
            .await?;

            sqlx::query("DELETE FROM memory_entries_fts WHERE memory_entry_id = ?")
                .bind(&db_entry_id)
                .execute(self.db.pool())
                .await?;
            sqlx::query(
                "INSERT INTO memory_entries_fts (memory_entry_id, path, body) VALUES (?, ?, ?)",
            )
            .bind(&db_entry_id)
            .bind(&entry.path)
            .bind(&entry.body)
            .execute(self.db.pool())
            .await?;
            synced += 1;
        }
        Ok(synced)
    }

    pub async fn insert_learning_event(
        &self,
        kind: &str,
        thread_id: Option<&str>,
        mission_id: Option<&str>,
        mission_item_id: Option<&str>,
        payload_json: &str,
        evidence_refs_json: &str,
    ) -> KnowledgeResult<String> {
        let id = format!("le_{}", Uuid::new_v4().simple());
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO learning_events (
                id, kind, thread_id, mission_id, mission_item_id,
                payload_json, evidence_refs_json, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(kind)
        .bind(thread_id)
        .bind(mission_id)
        .bind(mission_item_id)
        .bind(payload_json)
        .bind(evidence_refs_json)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn insert_learning_candidate(
        &self,
        candidate: &LearningCandidateInsert<'_>,
    ) -> KnowledgeResult<String> {
        let id = format!("lc_{}", Uuid::new_v4().simple());
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO learning_candidates (
                id, learning_event_id, candidate_kind, scope_kind, scope_id, title,
                proposed_body_md, rationale, confidence, risk_level, status,
                target_directive_id, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(candidate.learning_event_id)
        .bind(candidate.candidate_kind)
        .bind(candidate.scope_kind)
        .bind(candidate.scope_id)
        .bind(candidate.title)
        .bind(candidate.proposed_body_md)
        .bind(candidate.rationale)
        .bind(candidate.confidence)
        .bind(candidate.risk_level)
        .bind(candidate.status)
        .bind(candidate.target_directive_id)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(id)
    }

    pub async fn mark_learning_candidate_status(
        &self,
        candidate_id: &str,
        status: &str,
        approved_by: Option<&str>,
    ) -> KnowledgeResult<()> {
        let now = Utc::now().to_rfc3339();
        let applied_at = if status == "APPLIED" {
            Some(now.as_str())
        } else {
            None
        };
        sqlx::query(
            "UPDATE learning_candidates SET status = ?, approved_by = ?, applied_at = COALESCE(?, applied_at) WHERE id = ?",
        )
        .bind(status)
        .bind(approved_by)
        .bind(applied_at)
        .bind(candidate_id)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn mark_learning_event_processed(&self, event_id: &str) -> KnowledgeResult<()> {
        sqlx::query("UPDATE learning_events SET processed_at = ? WHERE id = ?")
            .bind(Utc::now().to_rfc3339())
            .bind(event_id)
            .execute(self.db.pool())
            .await?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct DirectiveRecord {
    pub id: String,
    pub directive_kind: String,
    pub scope_kind: String,
    pub scope_id: String,
    pub scope_json: String,
    pub source_kind: String,
    pub repo_id: Option<String>,
    pub path: String,
    pub name: String,
    pub description: String,
    pub macro_name: Option<String>,
    pub invocation_policy: String,
    pub sensitivity: String,
    pub provider_share_policy: String,
    pub trigger_json: String,
    pub pinned_repos_json: String,
    pub enabled: bool,
    pub conflict_state: String,
    pub current_version: i64,
    pub content_hash: String,
    pub usage_count: i64,
    pub helpful_count: i64,
    pub misleading_count: i64,
    pub last_used_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub body_md: String,
    pub frontmatter_json: String,
}

fn row_to_directive(row: sqlx::sqlite::SqliteRow) -> KnowledgeResult<DirectiveRecord> {
    Ok(DirectiveRecord {
        id: row.try_get("id")?,
        directive_kind: row.try_get("directive_kind")?,
        scope_kind: row.try_get("scope_kind")?,
        scope_id: row.try_get("scope_id")?,
        scope_json: row.try_get("scope_json")?,
        source_kind: row.try_get("source_kind")?,
        repo_id: row.try_get("repo_id")?,
        path: row.try_get("path")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        macro_name: row.try_get("macro")?,
        invocation_policy: row.try_get("invocation_policy")?,
        sensitivity: row.try_get("sensitivity")?,
        provider_share_policy: row.try_get("provider_share_policy")?,
        trigger_json: row.try_get("trigger_json")?,
        pinned_repos_json: row.try_get("pinned_repos_json")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
        conflict_state: row.try_get("conflict_state")?,
        current_version: row.try_get("current_version")?,
        content_hash: row.try_get("content_hash")?,
        usage_count: row.try_get("usage_count")?,
        helpful_count: row.try_get("helpful_count")?,
        misleading_count: row.try_get("misleading_count")?,
        last_used_at: row.try_get("last_used_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        body_md: row.try_get("body_md")?,
        frontmatter_json: row.try_get("frontmatter_json")?,
    })
}
