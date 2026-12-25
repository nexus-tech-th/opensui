use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use chrono::Utc;
use opensui_db::Database;
use sqlx::Row;

use crate::context_pack::ContextPack;
use crate::error::{IndexError, IndexResult};
use crate::llm_wiki::{
    extract_wikilinks, is_token_char, WikiCategory, WikiChangeLogEntry, WikiLayer,
    WikiPageMetaInput, WikiSearchResult,
};
use crate::types::{
    FileInventory, InvalidationReport, ModuleEdge, Recipe, RecipeKind, RepoChunk, RepoFreshness,
    Symbol, SymbolKind,
};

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

/// SPEC-facing name for the repository index store. Kept as an alias so existing callers
/// using `IndexRepository` remain fully compatible.
pub type IndexStore = IndexRepository;

#[derive(Debug, Clone)]
pub struct RepoIndexHandle {
    pub id: String,
    pub indexing_version: i64,
}

#[derive(Debug, Clone)]
pub struct StoredRepoIndex {
    pub id: String,
    pub repo_url: Option<String>,
    pub local_path: String,
    pub default_branch: String,
    pub indexed_branch: String,
    pub head_sha: String,
    pub status: String,
    pub effort_level: String,
    pub indexing_version: i64,
    pub coverage_json: serde_json::Value,
}

impl StoredRepoIndex {
    pub fn freshness(&self) -> Option<RepoFreshness> {
        self.coverage_json
            .get("freshness")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
    }
}

#[derive(Debug, Clone, Default)]
pub struct IndexSnapshotCounts {
    pub file_count: usize,
    pub symbol_count: usize,
    pub edge_count: usize,
    pub chunk_count: usize,
    pub recipe_count: usize,
}

#[derive(Debug, Clone)]
pub struct PersistedIndexSnapshot {
    pub repo_index_id: String,
    pub scan_root: PathBuf,
    pub indexed_branch: String,
    pub head_sha: String,
    pub freshness: RepoFreshness,
    pub files: Vec<FileInventory>,
    pub symbols: Vec<Symbol>,
    pub edges: Vec<ModuleEdge>,
    pub chunks: Vec<RepoChunk>,
    pub recipes: Vec<Recipe>,
    pub coverage_json: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct WikiPageSummary {
    pub id: String,
    pub repo_index_id: String,
    pub page_key: String,
    pub title: String,
    pub purpose: String,
    pub parent_page_key: Option<String>,
    pub generated_by: String,
    pub source_head_sha: String,
    pub stale: bool,
    pub generated_at: String,
    pub source_count: usize,
    pub wiki_layer: WikiLayer,
    pub category: WikiCategory,
    pub markdown_path: Option<String>,
    pub tags: Vec<String>,
    pub wikilinks: Vec<String>,
    pub updated_by_thread_id: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StoredWikiSource {
    pub file_path: String,
    pub symbol_id: Option<String>,
    pub start_line: usize,
    pub end_line: Option<usize>,
    pub citation_note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StoredWikiPage {
    pub summary: WikiPageSummary,
    pub body_md: String,
    pub diagram_mermaid: Option<String>,
    pub sources: Vec<StoredWikiSource>,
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

    pub async fn find_repo_index(
        &self,
        local_path: &str,
        indexed_branch: &str,
    ) -> IndexResult<Option<StoredRepoIndex>> {
        let row = sqlx::query(
            r#"
            SELECT id, repo_url, local_path, default_branch, indexed_branch, head_sha,
                   status, effort_level, indexing_version, coverage_json
            FROM repo_indexes
            WHERE local_path = ? AND indexed_branch = ?
            "#,
        )
        .bind(local_path)
        .bind(indexed_branch)
        .fetch_optional(self.db.pool())
        .await?;
        row.map(row_to_stored_repo_index).transpose()
    }

    pub async fn get_repo_index(&self, repo_index_id: &str) -> IndexResult<StoredRepoIndex> {
        let row = sqlx::query(
            r#"
            SELECT id, repo_url, local_path, default_branch, indexed_branch, head_sha,
                   status, effort_level, indexing_version, coverage_json
            FROM repo_indexes
            WHERE id = ?
            "#,
        )
        .bind(repo_index_id)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or_else(|| IndexError::NotFound(format!("repo index {repo_index_id}")))?;
        row_to_stored_repo_index(row)
    }

    pub async fn snapshot_counts(&self, repo_index_id: &str) -> IndexResult<IndexSnapshotCounts> {
        let file_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM repo_files WHERE repo_index_id = ?")
                .bind(repo_index_id)
                .fetch_one(self.db.pool())
                .await?;
        let symbol_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM repo_symbols WHERE repo_index_id = ?")
                .bind(repo_index_id)
                .fetch_one(self.db.pool())
                .await?;
        let edge_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM repo_edges WHERE repo_index_id = ?")
                .bind(repo_index_id)
                .fetch_one(self.db.pool())
                .await?;
        let chunk_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM repo_chunks WHERE repo_index_id = ?")
                .bind(repo_index_id)
                .fetch_one(self.db.pool())
                .await?;
        let recipe_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM repo_recipes WHERE repo_index_id = ?")
                .bind(repo_index_id)
                .fetch_one(self.db.pool())
                .await?;
        Ok(IndexSnapshotCounts {
            file_count: file_count as usize,
            symbol_count: symbol_count as usize,
            edge_count: edge_count as usize,
            chunk_count: chunk_count as usize,
            recipe_count: recipe_count as usize,
        })
    }

    /// Rehydrate the persisted L0-L2 snapshot for cache-hit callers. This method reads only
    /// redacted rows from SQLite; it never scans or opens repository files.
    pub async fn load_persisted_snapshot(
        &self,
        repo_index_id: &str,
    ) -> IndexResult<PersistedIndexSnapshot> {
        let index = self.get_repo_index(repo_index_id).await?;
        let scan_root = PathBuf::from(&index.local_path);

        let file_rows = sqlx::query(
            r#"
            SELECT path, language, size_bytes, content_hash, is_generated, is_vendored,
                   package_path
            FROM repo_files
            WHERE repo_index_id = ?
            ORDER BY path ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut files = Vec::with_capacity(file_rows.len());
        for row in file_rows {
            files.push(FileInventory {
                path: row.try_get("path")?,
                language: row.try_get("language")?,
                size_bytes: row.try_get::<i64, _>("size_bytes")? as u64,
                content_hash: row.try_get("content_hash")?,
                is_generated: row.try_get::<i64, _>("is_generated")? != 0,
                is_vendored: row.try_get::<i64, _>("is_vendored")? != 0,
                is_binary: false,
                package_path: row.try_get("package_path")?,
            });
        }

        let symbol_rows = sqlx::query(
            r#"
            SELECT id, file_path, symbol_kind, name, qualified_name, start_line, end_line,
                   signature, docstring, exported, ref_count, importance_score, def_hash
            FROM repo_symbols
            WHERE repo_index_id = ?
            ORDER BY file_path ASC, start_line ASC, name ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut symbols = Vec::with_capacity(symbol_rows.len());
        let mut symbol_keys: HashMap<String, String> = HashMap::new();
        for row in symbol_rows {
            let id: String = row.try_get("id")?;
            let symbol_kind = SymbolKind::parse(row.try_get::<String, _>("symbol_kind")?.as_str())
                .unwrap_or(SymbolKind::Module);
            let symbol = Symbol {
                file_path: row.try_get("file_path")?,
                symbol_kind,
                name: row.try_get("name")?,
                qualified_name: row
                    .try_get::<Option<String>, _>("qualified_name")?
                    .unwrap_or_default(),
                start_line: row.try_get::<i64, _>("start_line")? as usize,
                end_line: row.try_get::<i64, _>("end_line")? as usize,
                signature: row
                    .try_get::<Option<String>, _>("signature")?
                    .unwrap_or_default(),
                docstring: row.try_get("docstring")?,
                exported: row.try_get::<i64, _>("exported")? != 0,
                ref_count: row.try_get::<i64, _>("ref_count")? as usize,
                importance_score: row.try_get("importance_score")?,
                def_hash: row.try_get("def_hash")?,
            };
            symbol_keys.insert(
                id,
                crate::types::symbol_key(&symbol.file_path, &symbol.name, symbol.start_line),
            );
            symbols.push(symbol);
        }

        let edge_rows = sqlx::query(
            r#"
            SELECT edge_kind, src_file_path, dst_file_path, dst_name, confidence, evidence_json
            FROM repo_edges
            WHERE repo_index_id = ?
            ORDER BY src_file_path ASC, dst_file_path ASC, dst_name ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut edges = Vec::with_capacity(edge_rows.len());
        for row in edge_rows {
            let evidence_json: String = row.try_get("evidence_json")?;
            edges.push(ModuleEdge {
                edge_kind: row.try_get("edge_kind")?,
                src_file_path: row.try_get("src_file_path")?,
                dst_file_path: row.try_get("dst_file_path")?,
                dst_name: row
                    .try_get::<Option<String>, _>("dst_name")?
                    .unwrap_or_default(),
                confidence: row.try_get("confidence")?,
                evidence_json: serde_json::from_str(&evidence_json)
                    .unwrap_or_else(|_| serde_json::json!({})),
            });
        }

        let chunk_rows = sqlx::query(
            r#"
            SELECT file_path, symbol_id, chunk_kind, start_line, end_line, token_count,
                   content_hash, text
            FROM repo_chunks
            WHERE repo_index_id = ?
            ORDER BY file_path ASC, start_line ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut chunks = Vec::with_capacity(chunk_rows.len());
        for row in chunk_rows {
            let file_path: String = row.try_get("file_path")?;
            let symbol_id: Option<String> = row.try_get("symbol_id")?;
            let symbol_key = symbol_id
                .as_ref()
                .and_then(|id| symbol_keys.get(id))
                .cloned();
            let text: String = row.try_get("text")?;
            chunks.push(RepoChunk {
                file_path,
                symbol_key,
                chunk_kind: row.try_get("chunk_kind")?,
                start_line: row.try_get::<i64, _>("start_line")? as usize,
                end_line: row.try_get::<i64, _>("end_line")? as usize,
                token_count: row.try_get::<i64, _>("token_count")? as usize,
                content_hash: row.try_get("content_hash")?,
                text,
                symbol_names: String::new(),
            });
        }

        let recipe_rows = sqlx::query(
            r#"
            SELECT kind, label, command, working_dir, source_file, confidence, required
            FROM repo_recipes
            WHERE repo_index_id = ?
            ORDER BY confidence DESC, label ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut recipes = Vec::with_capacity(recipe_rows.len());
        for row in recipe_rows {
            recipes.push(Recipe {
                kind: RecipeKind::parse(row.try_get::<String, _>("kind")?.as_str())
                    .unwrap_or(RecipeKind::Build),
                label: row.try_get("label")?,
                command: row.try_get("command")?,
                working_dir: row.try_get("working_dir")?,
                source_file: row.try_get("source_file")?,
                confidence: row.try_get("confidence")?,
                required: row.try_get::<i64, _>("required")? != 0,
            });
        }

        let freshness = index.freshness().unwrap_or_else(|| RepoFreshness {
            indexed_branch: index.indexed_branch.clone(),
            head_sha: Some(index.head_sha.clone()),
            tree_signature: String::new(),
            is_git: !index.head_sha.starts_with("nogit_"),
            complete: false,
            signature_entries: 0,
        });
        Ok(PersistedIndexSnapshot {
            repo_index_id: repo_index_id.to_string(),
            scan_root,
            indexed_branch: index.indexed_branch,
            head_sha: index.head_sha,
            freshness,
            files,
            symbols,
            edges,
            chunks,
            recipes,
            coverage_json: index.coverage_json,
        })
    }

    pub async fn list_wiki_pages(&self, repo_index_id: &str) -> IndexResult<Vec<WikiPageSummary>> {
        let rows = sqlx::query(
            r#"
            SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose,
                   parent.page_key AS parent_page_key, p.generated_by, p.source_head_sha,
                   p.stale, p.generated_at,
                   m.wiki_layer, m.category, m.markdown_path, m.tags_json,
                   m.wikilinks_json, m.updated_by_thread_id, m.updated_at,
                   (SELECT COUNT(*) FROM wiki_page_sources s WHERE s.wiki_page_id = p.id) AS source_count
            FROM wiki_pages p
            LEFT JOIN wiki_pages parent ON parent.id = p.parent_page_id
            LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
            WHERE p.repo_index_id = ?
            ORDER BY p.page_key ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        rows.into_iter()
            .map(|row| row_to_wiki_summary(&row))
            .collect()
    }

    pub async fn list_wiki_pages_with_sources(
        &self,
        repo_index_id: &str,
    ) -> IndexResult<Vec<StoredWikiPage>> {
        let rows = sqlx::query(
            r#"
            SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose,
                   parent.page_key AS parent_page_key, p.generated_by, p.source_head_sha,
                   p.stale, p.generated_at, p.body_md, p.diagram_mermaid,
                   m.wiki_layer, m.category, m.markdown_path, m.tags_json,
                   m.wikilinks_json, m.updated_by_thread_id, m.updated_at,
                   (SELECT COUNT(*) FROM wiki_page_sources s WHERE s.wiki_page_id = p.id) AS source_count
            FROM wiki_pages p
            LEFT JOIN wiki_pages parent ON parent.id = p.parent_page_id
            LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
            WHERE p.repo_index_id = ?
            ORDER BY p.page_key ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;

        let source_rows = sqlx::query(
            r#"
            SELECT s.wiki_page_id, s.file_path, s.symbol_id, s.start_line, s.end_line, s.citation_note
            FROM wiki_page_sources s
            JOIN wiki_pages p ON p.id = s.wiki_page_id
            WHERE p.repo_index_id = ?
            ORDER BY s.file_path ASC, s.start_line ASC
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        let mut sources_by_page: HashMap<String, Vec<StoredWikiSource>> = HashMap::new();
        for source in source_rows {
            let page_id: String = source.try_get("wiki_page_id")?;
            sources_by_page
                .entry(page_id)
                .or_default()
                .push(StoredWikiSource {
                    file_path: source.try_get("file_path")?,
                    symbol_id: source.try_get("symbol_id")?,
                    start_line: source.try_get::<i64, _>("start_line")? as usize,
                    end_line: source
                        .try_get::<Option<i64>, _>("end_line")?
                        .map(|line| line as usize),
                    citation_note: source.try_get("citation_note")?,
                });
        }

        let mut pages = Vec::with_capacity(rows.len());
        for row in rows {
            let summary = row_to_wiki_summary(&row)?;
            let body_md: String = row.try_get("body_md")?;
            let diagram_mermaid: Option<String> = row.try_get("diagram_mermaid")?;
            let sources = sources_by_page.remove(&summary.id).unwrap_or_default();
            pages.push(StoredWikiPage {
                summary,
                body_md,
                diagram_mermaid,
                sources,
            });
        }
        Ok(pages)
    }

    pub async fn list_llm_page_keys(&self, repo_index_id: &str) -> IndexResult<HashSet<String>> {
        let rows = sqlx::query_scalar::<_, String>(
            r#"
            SELECT p.page_key
            FROM wiki_pages p
            JOIN wiki_page_meta m ON m.wiki_page_id = p.id
            WHERE p.repo_index_id = ? AND m.wiki_layer = 'LLM_COMPILED'
            "#,
        )
        .bind(repo_index_id)
        .fetch_all(self.db.pool())
        .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn get_wiki_page(
        &self,
        repo_index_id: &str,
        page_key: &str,
    ) -> IndexResult<StoredWikiPage> {
        let row = sqlx::query(
            r#"
            SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose,
                   parent.page_key AS parent_page_key, p.generated_by, p.source_head_sha,
                   p.stale, p.generated_at, p.body_md, p.diagram_mermaid,
                   m.wiki_layer, m.category, m.markdown_path, m.tags_json,
                   m.wikilinks_json, m.updated_by_thread_id, m.updated_at,
                   (SELECT COUNT(*) FROM wiki_page_sources s WHERE s.wiki_page_id = p.id) AS source_count
            FROM wiki_pages p
            LEFT JOIN wiki_pages parent ON parent.id = p.parent_page_id
            LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
            WHERE p.repo_index_id = ? AND p.page_key = ?
            "#,
        )
        .bind(repo_index_id)
        .bind(page_key)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or_else(|| IndexError::NotFound(format!("wiki page {page_key}")))?;
        self.wiki_page_from_row(row).await
    }

    pub async fn get_wiki_page_by_id(&self, wiki_page_id: &str) -> IndexResult<StoredWikiPage> {
        let row = sqlx::query(
            r#"
            SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose,
                   parent.page_key AS parent_page_key, p.generated_by, p.source_head_sha,
                   p.stale, p.generated_at, p.body_md, p.diagram_mermaid,
                   m.wiki_layer, m.category, m.markdown_path, m.tags_json,
                   m.wikilinks_json, m.updated_by_thread_id, m.updated_at,
                   (SELECT COUNT(*) FROM wiki_page_sources s WHERE s.wiki_page_id = p.id) AS source_count
            FROM wiki_pages p
            LEFT JOIN wiki_pages parent ON parent.id = p.parent_page_id
            LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
            WHERE p.id = ?
            "#,
        )
        .bind(wiki_page_id)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or_else(|| IndexError::NotFound(format!("wiki page {wiki_page_id}")))?;
        self.wiki_page_from_row(row).await
    }

    async fn wiki_page_from_row(
        &self,
        row: sqlx::sqlite::SqliteRow,
    ) -> IndexResult<StoredWikiPage> {
        let summary = row_to_wiki_summary(&row)?;
        let body_md: String = row.try_get("body_md")?;
        let diagram_mermaid: Option<String> = row.try_get("diagram_mermaid")?;
        let source_rows = sqlx::query(
            r#"
            SELECT file_path, symbol_id, start_line, end_line, citation_note
            FROM wiki_page_sources
            WHERE wiki_page_id = ?
            ORDER BY file_path ASC, start_line ASC
            "#,
        )
        .bind(&summary.id)
        .fetch_all(self.db.pool())
        .await?;
        let mut sources = Vec::with_capacity(source_rows.len());
        for source in source_rows {
            sources.push(StoredWikiSource {
                file_path: source.try_get("file_path")?,
                symbol_id: source.try_get("symbol_id")?,
                start_line: source.try_get::<i64, _>("start_line")? as usize,
                end_line: source
                    .try_get::<Option<i64>, _>("end_line")?
                    .map(|line| line as usize),
                citation_note: source.try_get("citation_note")?,
            });
        }
        Ok(StoredWikiPage {
            summary,
            body_md,
            diagram_mermaid,
            sources,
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

    /// Clear stale bits only for pages that were regenerated in the current wiki run.
    pub async fn clear_wiki_stale_flags(
        &self,
        repo_index_id: &str,
        page_keys: &[String],
    ) -> IndexResult<usize> {
        if page_keys.is_empty() {
            return Ok(0);
        }
        let placeholders = std::iter::repeat_n("?", page_keys.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "UPDATE wiki_pages SET stale = 0 WHERE repo_index_id = ? AND page_key IN ({placeholders})"
        );
        let mut query = sqlx::query(&sql).bind(repo_index_id);
        for key in page_keys {
            query = query.bind(key);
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

    pub async fn set_wiki_pages_stale_batch(
        &self,
        page_ids: &[String],
        stale: bool,
    ) -> IndexResult<usize> {
        if page_ids.is_empty() {
            return Ok(0);
        }
        let placeholders = std::iter::repeat_n("?", page_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("UPDATE wiki_pages SET stale = ? WHERE id IN ({placeholders})");
        let mut query = sqlx::query(&sql).bind(i64::from(stale));
        for id in page_ids {
            query = query.bind(id);
        }
        let result = query.execute(self.db.pool()).await?;
        Ok(result.rows_affected() as usize)
    }

    pub async fn upsert_wiki_page(
        &self,
        repo_index_id: &str,
        input: &WikiPageInput,
    ) -> IndexResult<String> {
        let meta = WikiPageMetaInput {
            wiki_layer: WikiLayer::CodeMap,
            category: WikiCategory::Architecture,
            markdown_path: None,
            tags: Vec::new(),
            wikilinks: extract_wikilinks(&input.body_md),
            updated_by_thread_id: None,
            stale: false,
        };
        self.upsert_wiki_page_with_meta(repo_index_id, input, &meta)
            .await
    }

    pub async fn upsert_wiki_page_with_meta(
        &self,
        repo_index_id: &str,
        input: &WikiPageInput,
        meta: &WikiPageMetaInput,
    ) -> IndexResult<String> {
        let now = Utc::now().to_rfc3339();
        let mut tx = self.db.pool().begin().await?;

        let parent_page_id = if let Some(parent_key) = &input.parent_page_key {
            sqlx::query_scalar::<_, String>(
                "SELECT id FROM wiki_pages WHERE repo_index_id = ? AND page_key = ?",
            )
            .bind(repo_index_id)
            .bind(parent_key)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };

        let existing = sqlx::query_scalar::<_, String>(
            "SELECT id FROM wiki_pages WHERE repo_index_id = ? AND page_key = ?",
        )
        .bind(repo_index_id)
        .bind(&input.page_key)
        .fetch_optional(&mut *tx)
        .await?;

        let page_id = if let Some(id) = existing {
            sqlx::query(
                r#"
                UPDATE wiki_pages
                SET title = ?, purpose = ?, parent_page_id = ?, body_md = ?, diagram_mermaid = ?,
                    generated_by = ?, source_head_sha = ?, stale = ?, generated_at = ?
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
            .bind(i64::from(meta.stale))
            .bind(&now)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM wiki_page_sources WHERE wiki_page_id = ?")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            id
        } else {
            let id = format!("wiki_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(
                r#"
                INSERT INTO wiki_pages (
                    id, repo_index_id, page_key, title, purpose, parent_page_id, body_md,
                    diagram_mermaid, generated_by, source_head_sha, stale, generated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
            .bind(i64::from(meta.stale))
            .bind(&now)
            .execute(&mut *tx)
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
            .execute(&mut *tx)
            .await?;
        }

        let tags_json = serde_json::to_string(&meta.tags)?;
        let wikilinks_json = serde_json::to_string(&meta.wikilinks)?;
        sqlx::query(
            r#"
            INSERT INTO wiki_page_meta (
                wiki_page_id, wiki_layer, category, markdown_path, tags_json,
                wikilinks_json, updated_by_thread_id, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(wiki_page_id) DO UPDATE SET
                wiki_layer = excluded.wiki_layer,
                category = excluded.category,
                markdown_path = excluded.markdown_path,
                tags_json = excluded.tags_json,
                wikilinks_json = excluded.wikilinks_json,
                updated_by_thread_id = excluded.updated_by_thread_id,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&page_id)
        .bind(meta.wiki_layer.as_str())
        .bind(meta.category.as_str())
        .bind(&meta.markdown_path)
        .bind(&tags_json)
        .bind(&wikilinks_json)
        .bind(&meta.updated_by_thread_id)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM wiki_pages_fts WHERE wiki_page_id = ?")
            .bind(&page_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"
            INSERT INTO wiki_pages_fts (
                wiki_page_id, repo_index_id, page_key, title, category, tags, body_md
            ) VALUES (?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&page_id)
        .bind(repo_index_id)
        .bind(&input.page_key)
        .bind(&input.title)
        .bind(meta.category.as_str())
        .bind(meta.tags.join(" "))
        .bind(&input.body_md)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(page_id)
    }

    pub async fn search_wiki_pages(
        &self,
        repo_index_id: &str,
        query: &str,
        category: Option<WikiCategory>,
        layer: Option<WikiLayer>,
        limit: usize,
    ) -> IndexResult<Vec<WikiSearchResult>> {
        let clamped_limit = limit.clamp(1, 100) as i64;
        let trimmed = query.trim();

        if trimmed.is_empty() {
            let mut sql = String::from(
                r#"
                SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose, p.stale,
                       p.generated_at, p.body_md,
                       m.wiki_layer, m.category, m.markdown_path, m.tags_json, m.wikilinks_json
                FROM wiki_pages p
                LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
                WHERE p.repo_index_id = ?
                "#,
            );
            if category.is_some() {
                sql.push_str(" AND COALESCE(m.category, 'architecture') = ?");
            }
            if layer.is_some() {
                sql.push_str(" AND COALESCE(m.wiki_layer, 'CODE_MAP') = ?");
            }
            sql.push_str(
                " ORDER BY COALESCE(m.updated_at, p.generated_at) DESC, p.page_key ASC LIMIT ?",
            );
            let mut q = sqlx::query(&sql).bind(repo_index_id);
            if let Some(cat) = category {
                q = q.bind(cat.as_str());
            }
            if let Some(l) = layer {
                q = q.bind(l.as_str());
            }
            let rows = q.bind(clamped_limit).fetch_all(self.db.pool()).await?;
            return rows
                .into_iter()
                .map(|row| row_to_wiki_search_result(&row, None, 0.0))
                .collect();
        }

        let Some(fts_query) = sanitized_wiki_fts_query(trimmed) else {
            return Ok(Vec::new());
        };

        let mut sql = String::from(
            r#"
            SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose, p.stale,
                   p.generated_at, p.body_md,
                   m.wiki_layer, m.category, m.markdown_path, m.tags_json, m.wikilinks_json,
                   snippet(wiki_pages_fts, 6, '', '', '…', 20) AS snippet,
                   bm25(wiki_pages_fts) AS rank
            FROM wiki_pages_fts
            JOIN wiki_pages p ON p.id = wiki_pages_fts.wiki_page_id
            LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
            WHERE wiki_pages_fts MATCH ? AND wiki_pages_fts.repo_index_id = ?
            "#,
        );
        if category.is_some() {
            sql.push_str(" AND COALESCE(m.category, 'architecture') = ?");
        }
        if layer.is_some() {
            sql.push_str(" AND COALESCE(m.wiki_layer, 'CODE_MAP') = ?");
        }
        sql.push_str(" ORDER BY rank ASC, p.page_key ASC LIMIT ?");

        let mut q = sqlx::query(&sql).bind(&fts_query).bind(repo_index_id);
        if let Some(cat) = category {
            q = q.bind(cat.as_str());
        }
        if let Some(l) = layer {
            q = q.bind(l.as_str());
        }
        let rows = q.bind(clamped_limit).fetch_all(self.db.pool()).await?;
        if !rows.is_empty() {
            return rows
                .into_iter()
                .map(|row| {
                    let snippet: String = row.try_get("snippet").unwrap_or_default();
                    let rank: f64 = row.try_get("rank").unwrap_or(0.0);
                    row_to_wiki_search_result(&row, Some(snippet), rank)
                })
                .collect();
        }

        // Fallback for non-ASCII substrings (e.g. Thai text written without spaces) where
        // SQLite unicode61 indexes a whole phrase as a single token.
        if !trimmed.is_ascii() {
            let pattern = like_pattern(trimmed);
            let mut fallback_sql = String::from(
                r#"
                SELECT p.id, p.repo_index_id, p.page_key, p.title, p.purpose, p.stale,
                       p.generated_at, p.body_md,
                       m.wiki_layer, m.category, m.markdown_path, m.tags_json, m.wikilinks_json
                FROM wiki_pages p
                LEFT JOIN wiki_page_meta m ON m.wiki_page_id = p.id
                WHERE p.repo_index_id = ?
                  AND (
                      p.page_key LIKE ? ESCAPE '\'
                      OR p.title LIKE ? ESCAPE '\'
                      OR p.purpose LIKE ? ESCAPE '\'
                      OR p.body_md LIKE ? ESCAPE '\'
                      OR COALESCE(m.tags_json, '') LIKE ? ESCAPE '\'
                  )
                "#,
            );
            if category.is_some() {
                fallback_sql.push_str(" AND COALESCE(m.category, 'architecture') = ?");
            }
            if layer.is_some() {
                fallback_sql.push_str(" AND COALESCE(m.wiki_layer, 'CODE_MAP') = ?");
            }
            fallback_sql.push_str(
                " ORDER BY COALESCE(m.updated_at, p.generated_at) DESC, p.page_key ASC LIMIT ?",
            );
            let mut fq = sqlx::query(&fallback_sql)
                .bind(repo_index_id)
                .bind(&pattern)
                .bind(&pattern)
                .bind(&pattern)
                .bind(&pattern)
                .bind(&pattern);
            if let Some(cat) = category {
                fq = fq.bind(cat.as_str());
            }
            if let Some(l) = layer {
                fq = fq.bind(l.as_str());
            }
            let fallback_rows = fq.bind(clamped_limit).fetch_all(self.db.pool()).await?;
            return fallback_rows
                .into_iter()
                .map(|row| row_to_wiki_search_result(&row, None, 0.0))
                .collect();
        }

        Ok(Vec::new())
    }

    pub async fn append_wiki_change_log(&self, entry: &WikiChangeLogEntry) -> IndexResult<()> {
        sqlx::query(
            r#"
            INSERT INTO wiki_change_log (
                id, repo_index_id, action, page_key, summary,
                source_thread_id, source_head_sha, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&entry.id)
        .bind(&entry.repo_index_id)
        .bind(&entry.action)
        .bind(&entry.page_key)
        .bind(&entry.summary)
        .bind(&entry.source_thread_id)
        .bind(&entry.source_head_sha)
        .bind(&entry.created_at)
        .execute(self.db.pool())
        .await?;
        Ok(())
    }

    pub async fn list_wiki_change_log(
        &self,
        repo_index_id: &str,
        limit: usize,
    ) -> IndexResult<Vec<WikiChangeLogEntry>> {
        let rows = sqlx::query(
            r#"
            SELECT id, repo_index_id, action, page_key, summary,
                   source_thread_id, source_head_sha, created_at
            FROM wiki_change_log
            WHERE repo_index_id = ?
            ORDER BY created_at DESC, rowid DESC
            LIMIT ?
            "#,
        )
        .bind(repo_index_id)
        .bind(limit.clamp(1, 500) as i64)
        .fetch_all(self.db.pool())
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(WikiChangeLogEntry {
                id: row.try_get("id")?,
                repo_index_id: row.try_get("repo_index_id")?,
                action: row.try_get("action")?,
                page_key: row.try_get("page_key")?,
                summary: row.try_get("summary")?,
                source_thread_id: row.try_get("source_thread_id")?,
                source_head_sha: row.try_get("source_head_sha")?,
                created_at: row.try_get("created_at")?,
            });
        }
        Ok(out)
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

fn row_to_stored_repo_index(row: sqlx::sqlite::SqliteRow) -> IndexResult<StoredRepoIndex> {
    let coverage_text: String = row.try_get("coverage_json")?;
    Ok(StoredRepoIndex {
        id: row.try_get("id")?,
        repo_url: row.try_get("repo_url")?,
        local_path: row.try_get("local_path")?,
        default_branch: row.try_get("default_branch")?,
        indexed_branch: row.try_get("indexed_branch")?,
        head_sha: row.try_get("head_sha")?,
        status: row.try_get("status")?,
        effort_level: row.try_get("effort_level")?,
        indexing_version: row.try_get("indexing_version")?,
        coverage_json: serde_json::from_str(&coverage_text)
            .unwrap_or_else(|_| serde_json::json!({})),
    })
}

fn row_to_wiki_summary(row: &sqlx::sqlite::SqliteRow) -> IndexResult<WikiPageSummary> {
    let layer_raw: Option<String> = row.try_get("wiki_layer").ok().flatten();
    let category_raw: Option<String> = row.try_get("category").ok().flatten();
    let markdown_path: Option<String> = row.try_get("markdown_path").ok().flatten();
    let tags_json: Option<String> = row.try_get("tags_json").ok().flatten();
    let wikilinks_json: Option<String> = row.try_get("wikilinks_json").ok().flatten();
    let updated_by_thread_id: Option<String> = row.try_get("updated_by_thread_id").ok().flatten();
    let updated_at: Option<String> = row.try_get("updated_at").ok().flatten();

    let wiki_layer = layer_raw
        .as_deref()
        .and_then(|v| WikiLayer::parse(v).ok())
        .unwrap_or(WikiLayer::CodeMap);
    let category = category_raw
        .as_deref()
        .and_then(|v| WikiCategory::parse(v).ok())
        .unwrap_or(WikiCategory::Architecture);
    let tags: Vec<String> = tags_json
        .as_deref()
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    let wikilinks: Vec<String> = wikilinks_json
        .as_deref()
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();

    Ok(WikiPageSummary {
        id: row.try_get("id")?,
        repo_index_id: row.try_get("repo_index_id")?,
        page_key: row.try_get("page_key")?,
        title: row.try_get("title")?,
        purpose: row.try_get("purpose")?,
        parent_page_key: row.try_get("parent_page_key")?,
        generated_by: row.try_get("generated_by")?,
        source_head_sha: row.try_get("source_head_sha")?,
        stale: row.try_get::<i64, _>("stale")? != 0,
        generated_at: row.try_get("generated_at")?,
        source_count: row.try_get::<i64, _>("source_count")?.max(0) as usize,
        wiki_layer,
        category,
        markdown_path,
        tags,
        wikilinks,
        updated_by_thread_id,
        updated_at,
    })
}

fn row_to_wiki_search_result(
    row: &sqlx::sqlite::SqliteRow,
    fts_snippet: Option<String>,
    rank: f64,
) -> IndexResult<WikiSearchResult> {
    let layer_raw: Option<String> = row.try_get("wiki_layer").ok().flatten();
    let category_raw: Option<String> = row.try_get("category").ok().flatten();
    let markdown_path: Option<String> = row.try_get("markdown_path").ok().flatten();
    let tags_json: Option<String> = row.try_get("tags_json").ok().flatten();
    let wikilinks_json: Option<String> = row.try_get("wikilinks_json").ok().flatten();
    let body_md: String = row.try_get("body_md").unwrap_or_default();
    let purpose: String = row.try_get("purpose")?;

    let snippet = fts_snippet
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let preview = body_md
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('#'))
                .unwrap_or(&purpose);
            truncate_chars(preview, 160)
        });

    Ok(WikiSearchResult {
        id: row.try_get("id")?,
        repo_index_id: row.try_get("repo_index_id")?,
        page_key: row.try_get("page_key")?,
        title: row.try_get("title")?,
        purpose,
        wiki_layer: layer_raw
            .as_deref()
            .and_then(|v| WikiLayer::parse(v).ok())
            .unwrap_or(WikiLayer::CodeMap),
        category: category_raw
            .as_deref()
            .and_then(|v| WikiCategory::parse(v).ok())
            .unwrap_or(WikiCategory::Architecture),
        markdown_path,
        tags: tags_json
            .as_deref()
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default(),
        wikilinks: wikilinks_json
            .as_deref()
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default(),
        stale: row.try_get::<i64, _>("stale")? != 0,
        snippet,
        rank,
        generated_at: row.try_get("generated_at")?,
    })
}

fn sanitized_wiki_fts_query(query: &str) -> Option<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if is_token_char(ch) {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        if tokens.len() >= 16 {
            break;
        }
    }
    if !current.is_empty() && tokens.len() < 16 {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return None;
    }
    Some(
        tokens
            .into_iter()
            .map(|token| format!("\"{}\"*", token.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND "),
    )
}

fn like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    format!("{}…", truncated.trim_end())
}
