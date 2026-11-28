use std::collections::HashMap;

use chrono::Utc;
use opensui_db::Database;
use sqlx::Row;

use crate::context_pack::ContextPack;
use crate::error::{IndexError, IndexResult};
use crate::types::{FileInventory, InvalidationReport, ModuleEdge, Recipe, RepoChunk, Symbol};

#[derive(Debug, Clone)]
pub struct SnapshotPersistInput<'a> {
    pub head_sha: &'a str,
    pub files: &'a [FileInventory],
    pub symbols: &'a [Symbol],
    pub edges: &'a [ModuleEdge],
    pub chunks: &'a [RepoChunk],
    pub recipes: &'a [Recipe],
    pub invalidation: &'a InvalidationReport,
    pub coverage_json: &'a serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct IndexRepository {
    db: Database,
}

#[derive(Debug, Clone)]
pub struct RepoIndexHandle {
    pub id: String,
    pub indexing_version: i64,
}

#[derive(Debug, Clone)]
pub struct WikiSourceInput {
    pub file_path: String,
    pub symbol_id: Option<String>,
    pub start_line: usize,
    pub end_line: Option<usize>,
    pub citation_note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WikiPageInput {
    pub page_key: String,
    pub title: String,
    pub purpose: String,
    pub parent_page_key: Option<String>,
    pub body_md: String,
    pub diagram_mermaid: Option<String>,
    pub generated_by: String,
    pub source_head_sha: String,
    pub sources: Vec<WikiSourceInput>,
}

#[derive(Debug, Clone)]
pub struct StoredContextPack {
    pub id: String,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub repo_index_id: Option<String>,
    pub role: String,
    pub token_budget: i64,
    pub rendered_md: String,
    pub included_sources_json: String,
    pub content_hash: String,
    pub created_at: String,
}

impl IndexRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub async fn upsert_repo_index(
        &self,
        repo_url: Option<&str>,
        local_path: &str,
        default_branch: &str,
        indexed_branch: &str,
        head_sha: &str,
        effort_level: &str,
    ) -> IndexResult<RepoIndexHandle> {
        let now = Utc::now().to_rfc3339();
        if let Some(row) = sqlx::query(
            "SELECT id, indexing_version FROM repo_indexes WHERE local_path = ? AND indexed_branch = ?",
        )
        .bind(local_path)
        .bind(indexed_branch)
        .fetch_optional(self.db.pool())
        .await?
        {
            let id: String = row.try_get("id")?;
            let version: i64 = row.try_get("indexing_version")?;
            let next_version = version + 1;
            sqlx::query(
                r#"
                UPDATE repo_indexes
                SET repo_url = ?, default_branch = ?, head_sha = ?, status = 'SCANNING',
                    effort_level = ?, indexing_version = ?, last_error = NULL,
                    started_at = ?, ready_at = NULL, updated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(repo_url)
            .bind(default_branch)
            .bind(head_sha)
            .bind(effort_level)
            .bind(next_version)
            .bind(&now)
            .bind(&now)
            .bind(&id)
            .execute(self.db.pool())
            .await?;
            return Ok(RepoIndexHandle {
                id,
                indexing_version: next_version,
            });
        }

        let id = format!("ridx_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(
            r#"
            INSERT INTO repo_indexes (
                id, repo_url, local_path, default_branch, indexed_branch, head_sha,
                status, effort_level, indexing_version, started_at, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, 'SCANNING', ?, 1, ?, ?, ?)
            "#,
        )
        .bind(&id)
        .bind(repo_url)
        .bind(local_path)
        .bind(default_branch)
        .bind(indexed_branch)
        .bind(head_sha)
        .bind(effort_level)
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(self.db.pool())
        .await?;
        Ok(RepoIndexHandle {
            id,
            indexing_version: 1,
        })
    }

    pub async fn previous_file_hashes(
        &self,
        repo_index_id: &str,
    ) -> IndexResult<HashMap<String, String>> {
        let rows = sqlx::query("SELECT path, content_hash FROM repo_files WHERE repo_index_id = ?")
            .bind(repo_index_id)
            .fetch_all(self.db.pool())
            .await?;
        let mut out = HashMap::new();
        for row in rows {
            out.insert(
                row.try_get::<String, _>("path")?,
                row.try_get::<String, _>("content_hash")?,
            );
        }
        Ok(out)
    }

    pub async fn previous_import_edges(&self, repo_index_id: &str) -> IndexResult<Vec<ModuleEdge>> {
        let rows = sqlx::query(
            r#"
            SELECT edge_kind, src_file_path, dst_file_path, dst_name, confidence, evidence_json
            FROM repo_edges
            WHERE repo_index_id = ? AND edge_kind = 'IMPORTS'
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut out = Vec::new();
        for row in rows {
            let evidence_json: String = row.try_get("evidence_json")?;
            out.push(ModuleEdge {
                edge_kind: row.try_get("edge_kind")?,
                src_file_path: row.try_get("src_file_path")?,
                dst_file_path: row.try_get("dst_file_path")?,
                dst_name: row.try_get("dst_name")?,
                confidence: row.try_get("confidence")?,
                evidence_json: serde_json::from_str(&evidence_json)
                    .unwrap_or_else(|_| serde_json::json!({})),
            });
        }
        Ok(out)
    }

    /// Persist one coherent L0-L2 snapshot in a single transaction: files, symbols, import edges,
    /// symbol chunks/FTS rows, recipes, affected-file flags, wiki staleness, and READY status.
    pub async fn persist_snapshot(
        &self,
        handle: &RepoIndexHandle,
        input: &SnapshotPersistInput<'_>,
    ) -> IndexResult<()> {
        let head_sha = input.head_sha;
        let files = input.files;
        let symbols = input.symbols;
        let edges = input.edges;
        let chunks = input.chunks;
        let recipes = input.recipes;
        let invalidation = input.invalidation;
        let coverage_json = input.coverage_json;
        let mut tx = self.db.pool().begin().await?;
        let now = Utc::now().to_rfc3339();
        let repo_index_id = &handle.id;

        let existing_recipe_rows = sqlx::query(
            "SELECT id, last_verified_at, last_exit_code FROM repo_recipes WHERE repo_index_id = ?",
        )
        .bind(repo_index_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut existing_recipe_state: HashMap<String, (Option<String>, Option<i64>)> =
            HashMap::new();
        for row in existing_recipe_rows {
            existing_recipe_state.insert(
                row.try_get::<String, _>("id")?,
                (
                    row.try_get::<Option<String>, _>("last_verified_at")?,
                    row.try_get::<Option<i64>, _>("last_exit_code")?,
                ),
            );
        }

        sqlx::query("DELETE FROM repo_edges WHERE repo_index_id = ?")
            .bind(repo_index_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM repo_chunks_fts WHERE chunk_id IN (SELECT id FROM repo_chunks WHERE repo_index_id = ?)")
            .bind(repo_index_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM repo_chunks WHERE repo_index_id = ?")
            .bind(repo_index_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM repo_symbols WHERE repo_index_id = ?")
            .bind(repo_index_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM repo_recipes WHERE repo_index_id = ?")
            .bind(repo_index_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM repo_files WHERE repo_index_id = ?")
            .bind(repo_index_id)
            .execute(&mut *tx)
            .await?;

        let affected: std::collections::HashSet<&str> = invalidation
            .affected_files
            .iter()
            .map(String::as_str)
            .collect();
        for file in files {
            sqlx::query(
                r#"
                INSERT INTO repo_files (
                    repo_index_id, path, language, size_bytes, content_hash, is_generated,
                    is_vendored, affected, package_path, summary, last_seen_sha
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)
                "#,
            )
            .bind(repo_index_id)
            .bind(&file.path)
            .bind(&file.language)
            .bind(file.size_bytes as i64)
            .bind(&file.content_hash)
            .bind(i64::from(file.is_generated))
            .bind(i64::from(file.is_vendored))
            .bind(i64::from(affected.contains(file.path.as_str())))
            .bind(&file.package_path)
            .bind(head_sha)
            .execute(&mut *tx)
            .await?;
        }

        let mut symbol_ids = HashMap::new();
        for symbol in symbols {
            let id = symbol.stable_id(repo_index_id);
            symbol_ids.insert(
                crate::types::symbol_key(&symbol.file_path, &symbol.name, symbol.start_line),
                id.clone(),
            );
            sqlx::query(
                r#"
                INSERT INTO repo_symbols (
                    id, repo_index_id, file_path, symbol_kind, name, qualified_name,
                    start_line, end_line, signature, docstring, exported, ref_count,
                    importance_score, def_hash
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&id)
            .bind(repo_index_id)
            .bind(&symbol.file_path)
            .bind(symbol.symbol_kind.as_str())
            .bind(&symbol.name)
            .bind(&symbol.qualified_name)
            .bind(symbol.start_line as i64)
            .bind(symbol.end_line as i64)
            .bind(&symbol.signature)
            .bind(&symbol.docstring)
            .bind(i64::from(symbol.exported))
            .bind(symbol.ref_count as i64)
            .bind(symbol.importance_score)
            .bind(&symbol.def_hash)
            .execute(&mut *tx)
            .await?;
        }

        for edge in edges {
            let key = format!(
                "{}:{}:{:?}:{}",
                repo_index_id, edge.src_file_path, edge.dst_file_path, edge.dst_name
            );
            let id = format!("edge_{}", blake3::hash(key.as_bytes()).to_hex());
            sqlx::query(
                r#"
                INSERT INTO repo_edges (
                    id, repo_index_id, edge_kind, src_symbol_id, dst_symbol_id,
                    src_file_path, dst_file_path, dst_name, confidence, evidence_json
                ) VALUES (?, ?, ?, NULL, NULL, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&id)
            .bind(repo_index_id)
            .bind(&edge.edge_kind)
            .bind(&edge.src_file_path)
            .bind(&edge.dst_file_path)
            .bind(&edge.dst_name)
            .bind(edge.confidence)
            .bind(serde_json::to_string(&edge.evidence_json)?)
            .execute(&mut *tx)
            .await?;
        }

        for chunk in chunks {
            let key = format!(
                "{}:{}:{}:{}:{}",
                repo_index_id,
                chunk.file_path,
                chunk.start_line,
                chunk.end_line,
                chunk.content_hash
            );
            let id = format!("chk_{}", blake3::hash(key.as_bytes()).to_hex());
            let symbol_id = chunk
                .symbol_key
                .as_ref()
                .and_then(|key| symbol_ids.get(key));
            sqlx::query(
                r#"
                INSERT INTO repo_chunks (
                    id, repo_index_id, file_path, symbol_id, chunk_kind, start_line,
                    end_line, token_count, content_hash, text
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&id)
            .bind(repo_index_id)
            .bind(&chunk.file_path)
            .bind(symbol_id)
            .bind(&chunk.chunk_kind)
            .bind(chunk.start_line as i64)
            .bind(chunk.end_line as i64)
            .bind(chunk.token_count as i64)
            .bind(&chunk.content_hash)
            .bind(&chunk.text)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO repo_chunks_fts (chunk_id, text, symbol_names) VALUES (?, ?, ?)",
            )
            .bind(&id)
            .bind(&chunk.text)
            .bind(&chunk.symbol_names)
            .execute(&mut *tx)
            .await?;
        }

        for recipe in recipes {
            let recipe_id = recipe.stable_id(repo_index_id);
            let (last_verified_at, last_exit_code) = existing_recipe_state
                .get(&recipe_id)
                .cloned()
                .unwrap_or((None, None));
            sqlx::query(
                r#"
                INSERT INTO repo_recipes (
                    id, repo_index_id, kind, label, command, working_dir, source_file,
                    confidence, required, last_verified_at, last_exit_code, evidence_json
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '{}')
                "#,
            )
            .bind(&recipe_id)
            .bind(repo_index_id)
            .bind(recipe.kind.as_str())
            .bind(&recipe.label)
            .bind(&recipe.command)
            .bind(&recipe.working_dir)
            .bind(&recipe.source_file)
            .bind(recipe.confidence)
            .bind(i64::from(recipe.required))
            .bind(last_verified_at)
            .bind(last_exit_code)
            .execute(&mut *tx)
            .await?;
        }

        let invalidated = invalidation.all_invalidated_paths();
        if !invalidated.is_empty() {
            let placeholders = std::iter::repeat_n("?", invalidated.len())
                .collect::<Vec<_>>()
                .join(",");
            let wiki_sql = format!(
                r#"
                UPDATE wiki_pages
                SET stale = 1
                WHERE repo_index_id = ? AND EXISTS (
                    SELECT 1 FROM wiki_page_sources s
                    WHERE s.wiki_page_id = wiki_pages.id AND s.file_path IN ({placeholders})
                )
                "#
            );
            let mut wiki_query = sqlx::query(&wiki_sql).bind(repo_index_id);
            for path in &invalidated {
                wiki_query = wiki_query.bind(path);
            }
            wiki_query.execute(&mut *tx).await?;

            let recipe_sql = format!(
                "UPDATE repo_recipes SET last_verified_at = NULL, last_exit_code = NULL WHERE repo_index_id = ? AND source_file IN ({placeholders})"
            );
            let mut recipe_query = sqlx::query(&recipe_sql).bind(repo_index_id);
            for path in &invalidated {
                recipe_query = recipe_query.bind(path);
            }
            recipe_query.execute(&mut *tx).await?;
        }

        sqlx::query(
            r#"
            UPDATE repo_indexes
            SET status = 'READY', coverage_json = ?, ready_at = ?, updated_at = ?, last_error = NULL
            WHERE id = ?
            "#,
        )
        .bind(serde_json::to_string(coverage_json)?)
        .bind(&now)
        .bind(&now)
        .bind(repo_index_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    pub async fn mark_wiki_stale_for_paths(
        &self,
        repo_index_id: &str,
        paths: &[String],
    ) -> IndexResult<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let placeholders = std::iter::repeat_n("?", paths.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            r#"
            UPDATE wiki_pages
            SET stale = 1
            WHERE repo_index_id = ? AND EXISTS (
                SELECT 1 FROM wiki_page_sources s
                WHERE s.wiki_page_id = wiki_pages.id AND s.file_path IN ({placeholders})
            )
            "#
        );
        let mut query = sqlx::query(&sql).bind(repo_index_id);
        for path in paths {
            query = query.bind(path);
        }
        let result = query.execute(self.db.pool()).await?;
        Ok(result.rows_affected() as usize)
    }

    pub async fn mark_recipes_unverified_for_sources(
        &self,
        repo_index_id: &str,
        paths: &[String],
    ) -> IndexResult<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let placeholders = std::iter::repeat_n("?", paths.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "UPDATE repo_recipes SET last_verified_at = NULL, last_exit_code = NULL WHERE repo_index_id = ? AND source_file IN ({placeholders})"
        );
        let mut query = sqlx::query(&sql).bind(repo_index_id);
        for path in paths {
            query = query.bind(path);
        }
        let result = query.execute(self.db.pool()).await?;
        Ok(result.rows_affected() as usize)
    }

    pub async fn upsert_wiki_page(
        &self,
        repo_index_id: &str,
        input: &WikiPageInput,
    ) -> IndexResult<String> {
        let now = Utc::now().to_rfc3339();
        let parent_page_id = if let Some(parent_key) = &input.parent_page_key {
            sqlx::query_scalar::<_, String>(
                "SELECT id FROM wiki_pages WHERE repo_index_id = ? AND page_key = ?",
            )
            .bind(repo_index_id)
            .bind(parent_key)
            .fetch_optional(self.db.pool())
            .await?
        } else {
            None
        };

        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM wiki_pages WHERE repo_index_id = ? AND page_key = ?",
        )
        .bind(repo_index_id)
        .bind(&input.page_key)
        .fetch_optional(self.db.pool())
        .await?;

        let page_id = if let Some(id) = existing {
            sqlx::query(
                r#"
                UPDATE wiki_pages
                SET title = ?, purpose = ?, parent_page_id = ?, body_md = ?, diagram_mermaid = ?,
                    generated_by = ?, source_head_sha = ?, stale = 0, generated_at = ?
                WHERE id = ?
                "#,
            )
            .bind(&input.title)
            .bind(&input.purpose)
            .bind(&parent_page_id)
            .bind(&input.body_md)
            .bind(&input.diagram_mermaid)
            .bind(&input.generated_by)
            .bind(&input.source_head_sha)
            .bind(&now)
            .bind(&id)
            .execute(self.db.pool())
            .await?;
            sqlx::query("DELETE FROM wiki_page_sources WHERE wiki_page_id = ?")
                .bind(&id)
                .execute(self.db.pool())
                .await?;
            id
        } else {
            let id = format!("wiki_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(
                r#"
                INSERT INTO wiki_pages (
                    id, repo_index_id, page_key, title, purpose, parent_page_id, body_md,
                    diagram_mermaid, generated_by, source_head_sha, stale, generated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)
                "#,
            )
            .bind(&id)
            .bind(repo_index_id)
            .bind(&input.page_key)
            .bind(&input.title)
            .bind(&input.purpose)
            .bind(&parent_page_id)
            .bind(&input.body_md)
            .bind(&input.diagram_mermaid)
            .bind(&input.generated_by)
            .bind(&input.source_head_sha)
            .bind(&now)
            .execute(self.db.pool())
            .await?;
            id
        };

        for source in &input.sources {
            sqlx::query(
                r#"
                INSERT INTO wiki_page_sources (
                    wiki_page_id, file_path, symbol_id, start_line, end_line, citation_note
                ) VALUES (?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&page_id)
            .bind(&source.file_path)
            .bind(&source.symbol_id)
            .bind(source.start_line as i64)
            .bind(source.end_line.map(|v| v as i64))
            .bind(&source.citation_note)
            .execute(self.db.pool())
            .await?;
        }
        Ok(page_id)
    }

    pub async fn insert_context_pack(&self, pack: &ContextPack) -> IndexResult<()> {
        sqlx::query(
            r#"
            INSERT OR IGNORE INTO context_packs (
                id, mission_id, mission_item_id, repo_index_id, role, token_budget,
                rendered_md, included_sources_json, content_hash, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&pack.id)
        .bind(&pack.mission_id)
        .bind(&pack.mission_item_id)
        .bind(&pack.repo_index_id)
        .bind(pack.role.as_str())
        .bind(pack.token_budget as i64)
        .bind(&pack.rendered_md)
        .bind(serde_json::to_string(&pack.included_sources)?)
        .bind(&pack.content_hash)
        .bind(&pack.created_at)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn get_context_pack(&self, id: &str) -> IndexResult<StoredContextPack> {
        let row = sqlx::query(
            r#"
            SELECT id, mission_id, mission_item_id, repo_index_id, role, token_budget,
                   rendered_md, included_sources_json, content_hash, created_at
            FROM context_packs WHERE id = ?
            "#,
        )
        .bind(id)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or_else(|| IndexError::NotFound(format!("context pack {id}")))?;
        Ok(StoredContextPack {
            id: row.try_get("id")?,
            mission_id: row.try_get("mission_id")?,
            mission_item_id: row.try_get("mission_item_id")?,
            repo_index_id: row.try_get("repo_index_id")?,
            role: row.try_get("role")?,
            token_budget: row.try_get("token_budget")?,
            rendered_md: row.try_get("rendered_md")?,
            included_sources_json: row.try_get("included_sources_json")?,
            content_hash: row.try_get("content_hash")?,
            created_at: row.try_get("created_at")?,
        })
    }

    pub async fn list_recipes(
        &self,
        repo_index_id: &str,
    ) -> IndexResult<Vec<(String, String, String, f64, bool)>> {
        let rows = sqlx::query(
            "SELECT kind, label, command, confidence, required FROM repo_recipes WHERE repo_index_id = ? ORDER BY confidence DESC, label ASC",
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut out = Vec::new();
        for row in rows {
            out.push((
                row.try_get("kind")?,
                row.try_get("label")?,
                row.try_get("command")?,
                row.try_get("confidence")?,
                row.try_get::<i64, _>("required")? != 0,
            ));
        }
        Ok(out)
    }
}
