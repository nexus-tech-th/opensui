use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use chrono::Utc;
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{IndexError, IndexResult};
use crate::store::{IndexRepository, StoredWikiPage, WikiPageInput, WikiSourceInput};

const WIKI_DIR_REL: &str = ".opensui/wiki";
const INDEX_FILENAME: &str = "index.md";
const LOG_FILENAME: &str = "log.md";
const MAX_PAGE_KEY_LEN: usize = 128;
const MAX_SYNC_FILE_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WikiLayer {
    #[default]
    CodeMap,
    LlmCompiled,
}

impl WikiLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CodeMap => "CODE_MAP",
            Self::LlmCompiled => "LLM_COMPILED",
        }
    }

    pub fn frontmatter_str(self) -> &'static str {
        match self {
            Self::CodeMap => "code_map",
            Self::LlmCompiled => "llm_compiled",
        }
    }

    pub fn parse(raw: &str) -> IndexResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "code_map" | "codemap" => Ok(Self::CodeMap),
            "llm_compiled" | "llmcompiled" => Ok(Self::LlmCompiled),
            _ => Err(IndexError::InvalidInput(
                "invalid wiki layer; expected CODE_MAP or LLM_COMPILED".to_string(),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WikiCategory {
    #[default]
    Architecture,
    Concepts,
    Entities,
    Experiments,
    Custom,
}

impl WikiCategory {
    pub const ALL: &'static [WikiCategory] = &[
        WikiCategory::Architecture,
        WikiCategory::Concepts,
        WikiCategory::Entities,
        WikiCategory::Experiments,
        WikiCategory::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Architecture => "architecture",
            Self::Concepts => "concepts",
            Self::Entities => "entities",
            Self::Experiments => "experiments",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Architecture => "Architecture",
            Self::Concepts => "Concepts",
            Self::Entities => "Entities",
            Self::Experiments => "Experiments",
            Self::Custom => "Custom",
        }
    }

    pub fn parse(raw: &str) -> IndexResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "architecture" => Ok(Self::Architecture),
            "concepts" => Ok(Self::Concepts),
            "entities" => Ok(Self::Entities),
            "experiments" => Ok(Self::Experiments),
            "custom" => Ok(Self::Custom),
            _ => Err(IndexError::InvalidInput(
                "invalid wiki category; expected one of architecture, concepts, entities, experiments, custom"
                    .to_string(),
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WikiPageMetaInput {
    pub wiki_layer: WikiLayer,
    pub category: WikiCategory,
    pub markdown_path: Option<String>,
    pub tags: Vec<String>,
    pub wikilinks: Vec<String>,
    pub updated_by_thread_id: Option<String>,
    pub stale: bool,
}

impl Default for WikiPageMetaInput {
    fn default() -> Self {
        Self {
            wiki_layer: WikiLayer::CodeMap,
            category: WikiCategory::Architecture,
            markdown_path: None,
            tags: Vec::new(),
            wikilinks: Vec::new(),
            updated_by_thread_id: None,
            stale: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmWikiUpsertInput {
    pub page_key: String,
    pub title: String,
    pub category: WikiCategory,
    pub purpose: String,
    pub body_md: String,
    pub tags: Vec<String>,
    pub sources: Vec<WikiSourceInput>,
    pub diagram_mermaid: Option<String>,
    pub updated_by_thread_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiSearchResult {
    pub id: String,
    pub repo_index_id: String,
    pub page_key: String,
    pub title: String,
    pub purpose: String,
    pub wiki_layer: WikiLayer,
    pub category: WikiCategory,
    pub markdown_path: Option<String>,
    pub tags: Vec<String>,
    pub wikilinks: Vec<String>,
    pub stale: bool,
    pub snippet: String,
    pub rank: f64,
    pub generated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WikiLintIssueKind {
    BrokenWikilink,
    OrphanPage,
    StalePage,
    MissingSourceFile,
    DuplicatePageCandidate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WikiLintIssue {
    pub kind: WikiLintIssueKind,
    pub severity: String,
    pub page_key: String,
    pub detail: String,
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiLintReport {
    pub repo_index_id: String,
    pub checked_pages: usize,
    pub llm_page_count: usize,
    pub code_map_page_count: usize,
    pub stale_count: usize,
    pub newly_marked_stale: usize,
    pub issues: Vec<WikiLintIssue>,
    pub generated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiChangeLogEntry {
    pub id: String,
    pub repo_index_id: String,
    pub action: String,
    pub page_key: Option<String>,
    pub summary: String,
    pub source_thread_id: Option<String>,
    pub source_head_sha: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WikiSyncReport {
    pub synced_pages: usize,
    pub skipped_pages: usize,
    pub stale_pages: usize,
}

#[derive(Debug, Clone, Default)]
pub struct StaleRefreshReport {
    pub checked_llm_pages: usize,
    pub stale_llm_pages: usize,
    pub newly_marked_stale: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiCatalog {
    pub repo_index_id: String,
    pub index_md: String,
    pub log_md: String,
    pub category_counts: BTreeMap<String, usize>,
    pub layer_counts: BTreeMap<String, usize>,
    pub stale_count: usize,
    pub recent_log: Vec<WikiChangeLogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WikiFrontmatter {
    page_key: String,
    #[serde(default)]
    title: String,
    #[serde(default = "default_category_string")]
    category: String,
    #[serde(default)]
    purpose: String,
    #[serde(default = "default_layer_string")]
    layer: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    sources: Vec<FrontmatterSource>,
    #[serde(default)]
    source_head_sha: String,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    updated_at: String,
}

fn default_category_string() -> String {
    WikiCategory::Custom.as_str().to_string()
}

fn default_layer_string() -> String {
    WikiLayer::LlmCompiled.frontmatter_str().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum FrontmatterSource {
    Structured(FrontmatterSourceObj),
    Compact(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FrontmatterSourceObj {
    file_path: String,
    #[serde(default)]
    symbol_id: Option<String>,
    #[serde(default = "default_start_line")]
    start_line: usize,
    #[serde(default)]
    end_line: Option<usize>,
    #[serde(default)]
    citation_note: Option<String>,
}

fn default_start_line() -> usize {
    1
}

/// Manages Layer 2 Git-backed Obsidian-compatible Markdown pages under `<repo>/.opensui/wiki/`,
/// zero-LLM stale detection, FTS5 synchronization, provenance logging, and structural linting.
#[derive(Debug, Default, Clone, Copy)]
pub struct LlmWikiManager;

impl LlmWikiManager {
    pub fn new() -> Self {
        Self
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_llm_page(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        head_sha: &str,
        input: LlmWikiUpsertInput,
        redaction: &RedactionRegistry,
    ) -> IndexResult<StoredWikiPage> {
        let canonical_root = canonical_repo_root(repo_root.as_ref())?;
        validate_page_key(&input.page_key)?;
        if redaction.redact_text(&input.page_key) != input.page_key {
            return Err(IndexError::InvalidInput(
                "wiki page_key contains secret-shaped material".to_string(),
            ));
        }

        let title = redaction.redact_text(input.title.trim());
        if title.is_empty() {
            return Err(IndexError::InvalidInput(
                "wiki title must not be empty".to_string(),
            ));
        }
        let purpose = redaction.redact_text(input.purpose.trim());
        if purpose.is_empty() {
            return Err(IndexError::InvalidInput(
                "wiki purpose must not be empty".to_string(),
            ));
        }

        let mut body_md = redaction.redact_text(input.body_md.trim());
        let diagram_mermaid = input
            .diagram_mermaid
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| redaction.redact_text(m));
        if let Some(mermaid) = &diagram_mermaid {
            if !body_md.contains("```mermaid") {
                if !body_md.is_empty() {
                    body_md.push_str("\n\n");
                }
                body_md.push_str("```mermaid\n");
                body_md.push_str(mermaid);
                body_md.push_str("\n```");
            }
        }

        let mut tags = Vec::new();
        for tag in &input.tags {
            let clean = redaction.redact_text(tag.trim());
            if !clean.is_empty() && !tags.contains(&clean) {
                tags.push(clean);
            }
        }

        let mut sources = Vec::with_capacity(input.sources.len());
        for source in input.sources {
            let normalized = validate_relative_repo_path(&source.file_path)?;
            if redaction.redact_text(&normalized) != normalized {
                return Err(IndexError::InvalidInput(
                    "wiki source file_path contains secret-shaped material".to_string(),
                ));
            }
            sources.push(WikiSourceInput {
                file_path: normalized,
                symbol_id: source.symbol_id.map(|s| redaction.redact_text(&s)),
                start_line: source.start_line.max(1),
                end_line: source.end_line.map(|e| e.max(source.start_line.max(1))),
                citation_note: source.citation_note.map(|n| redaction.redact_text(&n)),
            });
        }

        let wikilinks = extract_wikilinks(&body_md);
        let safe_head_sha = redaction.redact_text(head_sha.trim());
        let safe_thread_id = input
            .updated_by_thread_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| redaction.redact_text(s));
        let rel_md_path = format!(
            "{WIKI_DIR_REL}/{}/{}.md",
            input.category.as_str(),
            input.page_key
        );

        let previous_md_path = repository
            .get_wiki_page(repo_index_id, &input.page_key)
            .await
            .ok()
            .and_then(|page| page.summary.markdown_path);

        let now = Utc::now().to_rfc3339();
        let wiki_root = ensure_wiki_root_for_write(&canonical_root)?;
        let category_dir = ensure_category_dir_for_write(&wiki_root, input.category)?;
        let target_file = category_dir.join(format!("{}.md", input.page_key));
        let markdown_file = format_markdown_page(
            &WikiFrontmatter {
                page_key: input.page_key.clone(),
                title: title.clone(),
                category: input.category.as_str().to_string(),
                purpose: purpose.clone(),
                layer: WikiLayer::LlmCompiled.frontmatter_str().to_string(),
                tags: tags.clone(),
                sources: sources
                    .iter()
                    .map(|s| {
                        FrontmatterSource::Structured(FrontmatterSourceObj {
                            file_path: s.file_path.clone(),
                            symbol_id: s.symbol_id.clone(),
                            start_line: s.start_line,
                            end_line: s.end_line,
                            citation_note: s.citation_note.clone(),
                        })
                    })
                    .collect(),
                source_head_sha: safe_head_sha.clone(),
                stale: false,
                updated_at: now.clone(),
            },
            &body_md,
        )?;
        let redacted_file = redaction.redact_text(&markdown_file);
        write_file_atomic(&wiki_root, &target_file, &redacted_file)?;

        let page_input = WikiPageInput {
            page_key: input.page_key.clone(),
            title: title.clone(),
            purpose,
            parent_page_key: None,
            body_md,
            diagram_mermaid,
            generated_by: "llm-compiled".to_string(),
            source_head_sha: safe_head_sha.clone(),
            sources,
        };
        let meta = WikiPageMetaInput {
            wiki_layer: WikiLayer::LlmCompiled,
            category: input.category,
            markdown_path: Some(rel_md_path.clone()),
            tags,
            wikilinks,
            updated_by_thread_id: safe_thread_id.clone(),
            stale: false,
        };

        let page_id = repository
            .upsert_wiki_page_with_meta(repo_index_id, &page_input, &meta)
            .await?;

        if let Some(prev_rel) = previous_md_path.as_deref() {
            if prev_rel != rel_md_path {
                remove_old_wiki_file_if_safe(&canonical_root, &wiki_root, prev_rel);
            }
        }

        let summary = redaction.redact_text(&format!(
            "upserted {} page '{}' ({})",
            input.category.as_str(),
            title,
            input.page_key
        ));
        let log_entry = WikiChangeLogEntry {
            id: format!("wlog_{}", Uuid::new_v4().simple()),
            repo_index_id: repo_index_id.to_string(),
            action: "UPSERT".to_string(),
            page_key: Some(input.page_key.clone()),
            summary,
            source_thread_id: safe_thread_id,
            source_head_sha: Some(safe_head_sha),
            created_at: now,
        };
        repository.append_wiki_change_log(&log_entry).await?;
        append_log_md_atomic(&wiki_root, &log_entry, redaction)?;
        self.regenerate_index_md(repository, repo_index_id, &wiki_root, redaction)
            .await?;

        repository.get_wiki_page_by_id(&page_id).await
    }

    /// Scans `<repo>/.opensui/wiki/<category>/*.md`, validates strict containment against
    /// path traversal and symlink escapes, redacts all content, and upserts `LLM_COMPILED`
    /// pages into SQLite + FTS5 without clobbering Layer 1 `CODE_MAP` pages.
    pub async fn sync_from_disk(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        head_sha: &str,
        redaction: &RedactionRegistry,
    ) -> IndexResult<WikiSyncReport> {
        let canonical_root = canonical_repo_root(repo_root.as_ref())?;
        let Some(wiki_root) = wiki_root_if_exists(&canonical_root)? else {
            return Ok(WikiSyncReport::default());
        };

        let existing_pages = repository.list_wiki_pages_with_sources(repo_index_id).await?;
        let existing_by_key: HashMap<String, StoredWikiPage> = existing_pages
            .into_iter()
            .map(|p| (p.summary.page_key.clone(), p))
            .collect();

        let mut report = WikiSyncReport::default();
        let mut changed_keys = Vec::new();
        let mut seen_keys = HashSet::new();
        for category in WikiCategory::ALL {
            let category_dir = wiki_root.join(category.as_str());
            if !category_dir.exists() && fs::symlink_metadata(&category_dir).is_err() {
                continue;
            }
            let meta = fs::symlink_metadata(&category_dir)?;
            if meta.file_type().is_symlink() {
                return Err(IndexError::InvalidInput(format!(
                    "symlink escape rejected for wiki category directory '{}'",
                    category.as_str()
                )));
            }
            if !meta.file_type().is_dir() {
                continue;
            }
            let canonical_cat = category_dir.canonicalize()?;
            if !canonical_cat.starts_with(&wiki_root) {
                return Err(IndexError::InvalidInput(format!(
                    "wiki category directory escapes wiki root: '{}'",
                    category.as_str()
                )));
            }

            let mut entries = fs::read_dir(&canonical_cat)?
                .collect::<Result<Vec<_>, _>>()?;
            entries.sort_by_key(|e| e.file_name());

            for entry in entries {
                let file_name = entry.file_name();
                let name = file_name.to_string_lossy();
                if name.starts_with(".tmp.") {
                    continue;
                }
                let entry_path = entry.path();
                let entry_meta = fs::symlink_metadata(&entry_path)?;
                if entry_meta.file_type().is_symlink() {
                    return Err(IndexError::InvalidInput(
                        "symlink escape rejected for wiki entry under .opensui/wiki".to_string(),
                    ));
                }
                if !entry_meta.file_type().is_file() || !name.ends_with(".md") {
                    continue;
                }
                let canonical_file = entry_path.canonicalize()?;
                if !canonical_file.starts_with(&wiki_root) {
                    return Err(IndexError::InvalidInput(
                        "wiki file escapes wiki root".to_string(),
                    ));
                }

                let stem = name.trim_end_matches(".md");
                if validate_page_key(stem).is_err() {
                    report.skipped_pages += 1;
                    continue;
                }
                if entry_meta.len() > MAX_SYNC_FILE_BYTES {
                    report.skipped_pages += 1;
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&canonical_file) else {
                    report.skipped_pages += 1;
                    continue;
                };
                let Ok((fm_opt, raw_body)) = parse_frontmatter(&raw) else {
                    report.skipped_pages += 1;
                    continue;
                };
                let (page_key, title, parsed_category, parsed_layer, purpose, tags, sources, source_head_sha, stale) =
                    if let Some(fm) = fm_opt {
                        let key = if fm.page_key.trim().is_empty() {
                            stem.to_string()
                        } else {
                            fm.page_key.trim().to_string()
                        };
                        if validate_page_key(&key).is_err() || key != stem {
                            report.skipped_pages += 1;
                            continue;
                        }
                        let layer = if fm.layer.trim().is_empty() {
                            WikiLayer::LlmCompiled
                        } else {
                            WikiLayer::parse(&fm.layer).unwrap_or(WikiLayer::LlmCompiled)
                        };
                        let cat = if fm.category.trim().is_empty() {
                            *category
                        } else {
                            WikiCategory::parse(&fm.category).unwrap_or(*category)
                        };
                        let title = if fm.title.trim().is_empty() {
                            extract_first_heading(raw_body).unwrap_or_else(|| humanize_key(&key))
                        } else {
                            fm.title.trim().to_string()
                        };
                        let purpose = if fm.purpose.trim().is_empty() {
                            title.clone()
                        } else {
                            fm.purpose.trim().to_string()
                        };
                        let mut parsed_sources = Vec::new();
                        for src in fm.sources {
                            if let Some(parsed) = parse_frontmatter_source(src) {
                                parsed_sources.push(parsed);
                            }
                        }
                        let sha = if fm.source_head_sha.trim().is_empty() {
                            head_sha.to_string()
                        } else {
                            fm.source_head_sha.trim().to_string()
                        };
                        (key, title, cat, layer, purpose, fm.tags, parsed_sources, sha, fm.stale)
                    } else {
                        let key = stem.to_string();
                        let title =
                            extract_first_heading(raw_body).unwrap_or_else(|| humanize_key(&key));
                        (
                            key,
                            title.clone(),
                            *category,
                            WikiLayer::LlmCompiled,
                            title,
                            Vec::new(),
                            Vec::new(),
                            head_sha.to_string(),
                            false,
                        )
                    };

                if parsed_layer == WikiLayer::CodeMap {
                    report.skipped_pages += 1;
                    continue;
                }
                if redaction.redact_text(&page_key) != page_key {
                    report.skipped_pages += 1;
                    continue;
                }
                if !seen_keys.insert(page_key.clone()) {
                    report.skipped_pages += 1;
                    continue;
                }
                if let Some(existing) = existing_by_key.get(&page_key) {
                    if existing.summary.wiki_layer == WikiLayer::CodeMap {
                        report.skipped_pages += 1;
                        continue;
                    }
                }

                let safe_title = redaction.redact_text(&title);
                let safe_purpose = redaction.redact_text(&purpose);
                let safe_body = redaction.redact_text(raw_body.trim());
                let safe_tags: Vec<String> = tags
                    .into_iter()
                    .map(|t| redaction.redact_text(t.trim()))
                    .filter(|t| !t.is_empty())
                    .collect();
                let mut safe_sources = Vec::new();
                for source in sources {
                    if let Ok(rel) = validate_relative_repo_path(&source.file_path) {
                        if redaction.redact_text(&rel) == rel {
                            safe_sources.push(WikiSourceInput {
                                file_path: rel,
                                symbol_id: source.symbol_id.map(|s| redaction.redact_text(&s)),
                                start_line: source.start_line.max(1),
                                end_line: source
                                    .end_line
                                    .map(|e| e.max(source.start_line.max(1))),
                                citation_note: source
                                    .citation_note
                                    .map(|n| redaction.redact_text(&n)),
                            });
                        }
                    }
                }
                let wikilinks = extract_wikilinks(&safe_body);
                let diagram_mermaid = extract_first_mermaid_block(&safe_body);
                let rel_md_path = format!("{WIKI_DIR_REL}/{}/{}", category.as_str(), name);
                let safe_sha = redaction.redact_text(&source_head_sha);

                let unchanged = existing_by_key.get(&page_key).is_some_and(|existing| {
                    existing.summary.wiki_layer == WikiLayer::LlmCompiled
                        && existing.summary.category == parsed_category
                        && existing.summary.title == safe_title
                        && existing.summary.purpose == safe_purpose
                        && existing.body_md == safe_body
                        && existing.summary.tags == safe_tags
                        && existing.summary.markdown_path.as_deref() == Some(rel_md_path.as_str())
                        && existing.summary.source_head_sha == safe_sha
                        && existing.summary.stale == stale
                        && sources_equal(&existing.sources, &safe_sources)
                });
                if unchanged {
                    if stale {
                        report.stale_pages += 1;
                    }
                    continue;
                }

                let page_input = WikiPageInput {
                    page_key: page_key.clone(),
                    title: safe_title,
                    purpose: safe_purpose,
                    parent_page_key: None,
                    body_md: safe_body,
                    diagram_mermaid,
                    generated_by: "llm-compiled".to_string(),
                    source_head_sha: safe_sha,
                    sources: safe_sources,
                };
                let meta_input = WikiPageMetaInput {
                    wiki_layer: WikiLayer::LlmCompiled,
                    category: parsed_category,
                    markdown_path: Some(rel_md_path),
                    tags: safe_tags,
                    wikilinks,
                    updated_by_thread_id: None,
                    stale,
                };
                repository
                    .upsert_wiki_page_with_meta(repo_index_id, &page_input, &meta_input)
                    .await?;
                if stale {
                    report.stale_pages += 1;
                }
                changed_keys.push(page_key);
                report.synced_pages += 1;
            }
        }

        if !changed_keys.is_empty() {
            let log_entry = WikiChangeLogEntry {
                id: format!("wlog_{}", Uuid::new_v4().simple()),
                repo_index_id: repo_index_id.to_string(),
                action: "SYNC".to_string(),
                page_key: None,
                summary: redaction.redact_text(&format!(
                    "synced {} LLM wiki page(s) from disk: {}",
                    changed_keys.len(),
                    changed_keys.join(", ")
                )),
                source_thread_id: None,
                source_head_sha: Some(redaction.redact_text(head_sha)),
                created_at: Utc::now().to_rfc3339(),
            };
            repository.append_wiki_change_log(&log_entry).await?;
            let _ = append_log_md_atomic(&wiki_root, &log_entry, redaction);
        }

        Ok(report)
    }

    /// Zero-LLM stale detection across all `LLM_COMPILED` pages. Checks every cited source
    /// file against current repository presence, path containment, and `git diff` from the
    /// page's recorded `source_head_sha`. Updates SQLite `stale` flags and rewrites disk
    /// frontmatter / `index.md` cleanly when `.opensui/wiki/` exists.
    pub async fn refresh_llm_stale_flags(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        current_head_sha: &str,
        redaction: &RedactionRegistry,
    ) -> IndexResult<StaleRefreshReport> {
        let canonical_root = canonical_repo_root(repo_root.as_ref())?;
        let wiki_root_opt = wiki_root_if_exists(&canonical_root)?;
        let is_git = is_git_repo(&canonical_root);
        let pages = repository.list_wiki_pages_with_sources(repo_index_id).await?;
        let mut diff_cache: HashMap<String, Option<HashSet<String>>> = HashMap::new();
        let mut report = StaleRefreshReport::default();
        let mut to_mark_stale = Vec::new();
        let mut to_mark_fresh = Vec::new();
        let mut disk_updates: Vec<(StoredWikiPage, bool)> = Vec::new();

        for page in pages {
            if page.summary.wiki_layer != WikiLayer::LlmCompiled {
                continue;
            }
            report.checked_llm_pages += 1;
            let is_stale = evaluate_page_staleness(
                &canonical_root,
                is_git,
                current_head_sha,
                &page,
                &mut diff_cache,
            );
            if is_stale {
                report.stale_llm_pages += 1;
            }
            if is_stale && !page.summary.stale {
                report.newly_marked_stale += 1;
                to_mark_stale.push(page.summary.id.clone());
            } else if !is_stale && page.summary.stale {
                to_mark_fresh.push(page.summary.id.clone());
            }
            if let Some(wiki_root) = wiki_root_opt.as_deref() {
                if disk_frontmatter_stale_differs(&canonical_root, wiki_root, &page, is_stale) {
                    disk_updates.push((page, is_stale));
                }
            }
        }

        if !to_mark_stale.is_empty() {
            repository
                .set_wiki_pages_stale_batch(&to_mark_stale, true)
                .await?;
        }
        if !to_mark_fresh.is_empty() {
            repository
                .set_wiki_pages_stale_batch(&to_mark_fresh, false)
                .await?;
        }

        if let Some(wiki_root) = wiki_root_opt {
            for (page, new_stale) in disk_updates {
                let _ = update_disk_frontmatter_stale(
                    &canonical_root,
                    &wiki_root,
                    &page,
                    new_stale,
                    redaction,
                );
            }
            let _ = self
                .regenerate_index_md(repository, repo_index_id, &wiki_root, redaction)
                .await;
        }

        Ok(report)
    }

    pub async fn lint_wiki(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        current_head_sha: &str,
        source_thread_id: Option<&str>,
        redaction: &RedactionRegistry,
    ) -> IndexResult<WikiLintReport> {
        let canonical_root = canonical_repo_root(repo_root.as_ref())?;
        let _ = self
            .sync_from_disk(
                repository,
                repo_index_id,
                &canonical_root,
                current_head_sha,
                redaction,
            )
            .await?;
        let stale_report = self
            .refresh_llm_stale_flags(
                repository,
                repo_index_id,
                &canonical_root,
                current_head_sha,
                redaction,
            )
            .await?;

        let pages = repository.list_wiki_pages_with_sources(repo_index_id).await?;
        let known_keys: HashSet<String> =
            pages.iter().map(|p| p.summary.page_key.clone()).collect();
        let mut inbound_links: HashMap<String, usize> = HashMap::new();
        let mut issues = Vec::new();
        let mut llm_page_count = 0usize;
        let mut code_map_page_count = 0usize;
        let mut stale_count = 0usize;

        for page in &pages {
            match page.summary.wiki_layer {
                WikiLayer::LlmCompiled => llm_page_count += 1,
                WikiLayer::CodeMap => code_map_page_count += 1,
            }
            if page.summary.stale {
                stale_count += 1;
                issues.push(WikiLintIssue {
                    kind: WikiLintIssueKind::StalePage,
                    severity: "warning".to_string(),
                    page_key: page.summary.page_key.clone(),
                    detail: format!(
                        "page '{}' is stale relative to HEAD {}",
                        page.summary.page_key, current_head_sha
                    ),
                    target: None,
                });
            }

            let links = extract_wikilinks(&page.body_md);
            for link in links {
                if let Some(resolved) = resolve_wikilink_target(&link, &known_keys) {
                    if resolved != page.summary.page_key {
                        *inbound_links.entry(resolved.to_string()).or_insert(0) += 1;
                    }
                } else {
                    issues.push(WikiLintIssue {
                        kind: WikiLintIssueKind::BrokenWikilink,
                        severity: "error".to_string(),
                        page_key: page.summary.page_key.clone(),
                        detail: format!("broken wikilink [[{link}]]"),
                        target: Some(link),
                    });
                }
            }

            for source in &page.sources {
                if !is_safe_existing_repo_file(&canonical_root, &source.file_path) {
                    issues.push(WikiLintIssue {
                        kind: WikiLintIssueKind::MissingSourceFile,
                        severity: "error".to_string(),
                        page_key: page.summary.page_key.clone(),
                        detail: format!(
                            "source file '{}' is missing or escapes repository root",
                            source.file_path
                        ),
                        target: Some(source.file_path.clone()),
                    });
                }
            }
        }

        for page in &pages {
            if page.summary.wiki_layer == WikiLayer::LlmCompiled
                && inbound_links
                    .get(&page.summary.page_key)
                    .copied()
                    .unwrap_or(0)
                    == 0
            {
                issues.push(WikiLintIssue {
                    kind: WikiLintIssueKind::OrphanPage,
                    severity: "warning".to_string(),
                    page_key: page.summary.page_key.clone(),
                    detail: format!(
                        "LLM wiki page '{}' has no inbound [[wikilinks]]",
                        page.summary.page_key
                    ),
                    target: None,
                });
            }
        }

        let token_sets: Vec<HashSet<String>> = pages
            .iter()
            .map(|p| similarity_tokens(&format!("{} {}", p.summary.title, p.body_md)))
            .collect();
        let norm_titles: Vec<String> = pages
            .iter()
            .map(|p| normalize_title(&p.summary.title))
            .collect();
        for i in 0..pages.len() {
            for j in (i + 1)..pages.len() {
                let same_title = !norm_titles[i].is_empty() && norm_titles[i] == norm_titles[j];
                let score = jaccard_similarity(&token_sets[i], &token_sets[j]);
                if same_title || score >= 0.85 {
                    let reason = if same_title {
                        "matching normalized title".to_string()
                    } else {
                        format!("token Jaccard similarity {:.2}", score)
                    };
                    issues.push(WikiLintIssue {
                        kind: WikiLintIssueKind::DuplicatePageCandidate,
                        severity: "warning".to_string(),
                        page_key: pages[i].summary.page_key.clone(),
                        detail: format!(
                            "possible duplicate of '{}' ({reason})",
                            pages[j].summary.page_key
                        ),
                        target: Some(pages[j].summary.page_key.clone()),
                    });
                }
            }
        }

        let now = Utc::now().to_rfc3339();
        let summary = redaction.redact_text(&format!(
            "lint checked {} page(s): {} issue(s), {} stale ({} newly marked)",
            pages.len(),
            issues.len(),
            stale_count,
            stale_report.newly_marked_stale
        ));
        let log_entry = WikiChangeLogEntry {
            id: format!("wlog_{}", Uuid::new_v4().simple()),
            repo_index_id: repo_index_id.to_string(),
            action: "LINT".to_string(),
            page_key: None,
            summary,
            source_thread_id: source_thread_id.map(|s| redaction.redact_text(s)),
            source_head_sha: Some(redaction.redact_text(current_head_sha)),
            created_at: now.clone(),
        };
        repository.append_wiki_change_log(&log_entry).await?;
        if let Some(wiki_root) = wiki_root_if_exists(&canonical_root)? {
            let _ = append_log_md_atomic(&wiki_root, &log_entry, redaction);
            let _ = self
                .regenerate_index_md(repository, repo_index_id, &wiki_root, redaction)
                .await;
        }

        Ok(WikiLintReport {
            repo_index_id: repo_index_id.to_string(),
            checked_pages: pages.len(),
            llm_page_count,
            code_map_page_count,
            stale_count,
            newly_marked_stale: stale_report.newly_marked_stale,
            issues,
            generated_at: now,
        })
    }

    pub async fn get_catalog(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        current_head_sha: &str,
        redaction: &RedactionRegistry,
    ) -> IndexResult<WikiCatalog> {
        let canonical_root = canonical_repo_root(repo_root.as_ref())?;
        let _ = self
            .sync_from_disk(
                repository,
                repo_index_id,
                &canonical_root,
                current_head_sha,
                redaction,
            )
            .await?;
        let pages = repository.list_wiki_pages(repo_index_id).await?;
        let mut category_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut layer_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut stale_count = 0usize;
        for page in &pages {
            *category_counts
                .entry(page.category.as_str().to_string())
                .or_insert(0) += 1;
            *layer_counts
                .entry(page.wiki_layer.as_str().to_string())
                .or_insert(0) += 1;
            if page.stale {
                stale_count += 1;
            }
        }
        let recent_log = repository.list_wiki_change_log(repo_index_id, 100).await?;
        let rendered_index = render_index_md(&pages, redaction);
        let (index_md, log_md) = if let Some(wiki_root) = wiki_root_if_exists(&canonical_root)? {
            let disk_index = read_contained_file_if_exists(&wiki_root, INDEX_FILENAME, redaction)?
                .unwrap_or_else(|| rendered_index.clone());
            let disk_log = read_contained_file_if_exists(&wiki_root, LOG_FILENAME, redaction)?
                .unwrap_or_else(|| render_log_md(&recent_log, redaction));
            (disk_index, disk_log)
        } else {
            (rendered_index, render_log_md(&recent_log, redaction))
        };

        Ok(WikiCatalog {
            repo_index_id: repo_index_id.to_string(),
            index_md,
            log_md,
            category_counts,
            layer_counts,
            stale_count,
            recent_log,
        })
    }

    pub async fn read_special_file(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        special: &str,
        redaction: &RedactionRegistry,
    ) -> IndexResult<String> {
        let canonical_root = canonical_repo_root(repo_root.as_ref())?;
        let filename = match special {
            "index" => INDEX_FILENAME,
            "log" => LOG_FILENAME,
            _ => {
                return Err(IndexError::InvalidInput(
                    "invalid wiki special file; expected 'index' or 'log'".to_string(),
                ))
            }
        };
        if let Some(wiki_root) = wiki_root_if_exists(&canonical_root)? {
            if let Some(content) = read_contained_file_if_exists(&wiki_root, filename, redaction)? {
                return Ok(content);
            }
        }
        match special {
            "index" => {
                let pages = repository.list_wiki_pages(repo_index_id).await?;
                Ok(render_index_md(&pages, redaction))
            }
            "log" => {
                let entries = repository.list_wiki_change_log(repo_index_id, 100).await?;
                Ok(render_log_md(&entries, redaction))
            }
            _ => unreachable!(),
        }
    }

    async fn regenerate_index_md(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        wiki_root: &Path,
        redaction: &RedactionRegistry,
    ) -> IndexResult<()> {
        let pages = repository.list_wiki_pages(repo_index_id).await?;
        let content = render_index_md(&pages, redaction);
        write_file_atomic(wiki_root, &wiki_root.join(INDEX_FILENAME), &content)
    }
}

pub fn validate_page_key(key: &str) -> IndexResult<()> {
    if key.is_empty() || key.len() > MAX_PAGE_KEY_LEN {
        return Err(IndexError::InvalidInput(format!(
            "wiki page_key must be 1..={MAX_PAGE_KEY_LEN} chars"
        )));
    }
    if key.contains("..") || key.contains('/') || key.contains('\\') || key.contains('\0') {
        return Err(IndexError::InvalidInput(
            "wiki page_key contains forbidden path characters".to_string(),
        ));
    }
    let mut chars = key.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(IndexError::InvalidInput(
            "wiki page_key must start with a lowercase ASCII letter or digit".to_string(),
        ));
    }
    if !chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_') {
        return Err(IndexError::InvalidInput(
            "wiki page_key may contain only lowercase ASCII letters, digits, '-', and '_'"
                .to_string(),
        ));
    }
    Ok(())
}

pub fn validate_relative_repo_path(raw: &str) -> IndexResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IndexError::InvalidInput(
            "source file_path must not be empty".to_string(),
        ));
    }
    if trimmed.contains('\0') || trimmed.contains('\\') {
        return Err(IndexError::InvalidInput(
            "invalid source file_path: backslashes and null bytes are rejected".to_string(),
        ));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(IndexError::InvalidInput(
            "invalid source file_path: absolute paths are rejected".to_string(),
        ));
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    IndexError::InvalidInput("source file_path is not valid UTF-8".to_string())
                })?;
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(IndexError::InvalidInput(
                    "invalid source file_path: path escape rejected".to_string(),
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(IndexError::InvalidInput(
            "source file_path must name a file".to_string(),
        ));
    }
    Ok(parts.join("/"))
}

/// Deterministic `[[wikilink]]` extractor supporting `[[target]]` and `[[target|label]]`,
/// skipping fenced code blocks and inline code spans.
pub fn extract_wikilinks(markdown: &str) -> Vec<String> {
    let mut links = BTreeSet::new();
    let mut in_fence: Option<char> = None;

    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            if trimmed.starts_with(&fence_ch.to_string().repeat(3)) {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            continue;
        }

        let chars: Vec<char> = line.chars().collect();
        let mut i = 0usize;
        let mut in_inline_code = false;
        while i < chars.len() {
            if chars[i] == '`' {
                in_inline_code = !in_inline_code;
                i += 1;
                continue;
            }
            if !in_inline_code && i + 1 < chars.len() && chars[i] == '[' && chars[i + 1] == '[' {
                let start = i + 2;
                let mut j = start;
                let mut found = None;
                while j + 1 < chars.len() && j - start <= 256 {
                    if chars[j] == ']' && chars[j + 1] == ']' {
                        found = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(end) = found {
                    let inner: String = chars[start..end].iter().collect();
                    let target = inner
                        .split('|')
                        .next()
                        .unwrap_or("")
                        .split('#')
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !target.is_empty() && !target.contains('\n') {
                        links.insert(target.to_string());
                    }
                    i = end + 2;
                    continue;
                }
            }
            i += 1;
        }
    }

    links.into_iter().collect()
}

fn resolve_wikilink_target<'a>(target: &str, known_keys: &'a HashSet<String>) -> Option<&'a str> {
    if let Some(exact) = known_keys.get(target) {
        return Some(exact.as_str());
    }
    if let Some((cat, rest)) = target.split_once('/') {
        if WikiCategory::parse(cat).is_ok() {
            if let Some(exact) = known_keys.get(rest) {
                return Some(exact.as_str());
            }
        }
    }
    None
}

fn canonical_repo_root(repo_root: &Path) -> IndexResult<PathBuf> {
    let canonical = repo_root.canonicalize().map_err(|e| {
        IndexError::InvalidInput(format!("repository root cannot be canonicalized: {e}"))
    })?;
    if !canonical.is_dir() {
        return Err(IndexError::InvalidInput(
            "repository root is not a directory".to_string(),
        ));
    }
    Ok(canonical)
}

fn check_real_dir_if_exists(path: &Path, label: &str) -> IndexResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(IndexError::InvalidInput(format!(
                    "symlink escape rejected for {label}"
                )));
            }
            if !meta.file_type().is_dir() {
                return Err(IndexError::InvalidInput(format!(
                    "{label} exists but is not a directory"
                )));
            }
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(IndexError::Io(err)),
    }
}

fn wiki_root_if_exists(canonical_root: &Path) -> IndexResult<Option<PathBuf>> {
    let opensui_dir = canonical_root.join(".opensui");
    if !check_real_dir_if_exists(&opensui_dir, ".opensui")? {
        return Ok(None);
    }
    let wiki_dir = opensui_dir.join("wiki");
    if !check_real_dir_if_exists(&wiki_dir, ".opensui/wiki")? {
        return Ok(None);
    }
    let canonical_wiki = wiki_dir.canonicalize()?;
    if !canonical_wiki.starts_with(canonical_root) {
        return Err(IndexError::InvalidInput(
            ".opensui/wiki escapes repository root".to_string(),
        ));
    }
    Ok(Some(canonical_wiki))
}

fn ensure_wiki_root_for_write(canonical_root: &Path) -> IndexResult<PathBuf> {
    let opensui_dir = canonical_root.join(".opensui");
    if !check_real_dir_if_exists(&opensui_dir, ".opensui")? {
        fs::create_dir(&opensui_dir)?;
    }
    let wiki_dir = opensui_dir.join("wiki");
    if !check_real_dir_if_exists(&wiki_dir, ".opensui/wiki")? {
        fs::create_dir(&wiki_dir)?;
    }
    let canonical_wiki = wiki_dir.canonicalize()?;
    if !canonical_wiki.starts_with(canonical_root) {
        return Err(IndexError::InvalidInput(
            ".opensui/wiki escapes repository root".to_string(),
        ));
    }
    Ok(canonical_wiki)
}

fn ensure_category_dir_for_write(
    canonical_wiki_root: &Path,
    category: WikiCategory,
) -> IndexResult<PathBuf> {
    let dir = canonical_wiki_root.join(category.as_str());
    if !check_real_dir_if_exists(&dir, category.as_str())? {
        fs::create_dir(&dir)?;
    }
    let canonical = dir.canonicalize()?;
    if !canonical.starts_with(canonical_wiki_root) {
        return Err(IndexError::InvalidInput(
            "wiki category directory escapes wiki root".to_string(),
        ));
    }
    Ok(canonical)
}

fn write_file_atomic(
    canonical_wiki_root: &Path,
    target_path: &Path,
    content: &str,
) -> IndexResult<()> {
    let parent = target_path
        .parent()
        .ok_or_else(|| IndexError::InvalidInput("target wiki path has no parent".to_string()))?;
    let canonical_parent = parent.canonicalize()?;
    if !canonical_parent.starts_with(canonical_wiki_root) {
        return Err(IndexError::InvalidInput(
            "target wiki path escapes wiki root".to_string(),
        ));
    }
    match fs::symlink_metadata(target_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(IndexError::InvalidInput(
                "symlink escape rejected for target wiki file".to_string(),
            ));
        }
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(IndexError::InvalidInput(
                "target wiki path exists and is not a regular file".to_string(),
            ));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(IndexError::Io(err)),
    }

    let tmp_path = canonical_parent.join(format!(".tmp.{}", Uuid::new_v4().simple()));
    let write_res = (|| -> IndexResult<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, target_path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn read_contained_file_if_exists(
    canonical_wiki_root: &Path,
    filename: &str,
    redaction: &RedactionRegistry,
) -> IndexResult<Option<String>> {
    if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
        return Err(IndexError::InvalidInput("invalid wiki filename".to_string()));
    }
    let path = canonical_wiki_root.join(filename);
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(IndexError::InvalidInput(format!(
                    "symlink escape rejected for wiki file '{filename}'"
                )));
            }
            if !meta.file_type().is_file() {
                return Ok(None);
            }
            let canonical = path.canonicalize()?;
            if !canonical.starts_with(canonical_wiki_root) {
                return Err(IndexError::InvalidInput(format!(
                    "wiki file '{filename}' escapes wiki root"
                )));
            }
            let content = fs::read_to_string(&canonical)?;
            Ok(Some(redaction.redact_text(&content)))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(IndexError::Io(err)),
    }
}

fn remove_old_wiki_file_if_safe(
    canonical_root: &Path,
    canonical_wiki_root: &Path,
    rel_path: &str,
) {
    let Ok(clean) = validate_relative_repo_path(rel_path) else {
        return;
    };
    let candidate = canonical_root.join(clean);
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if meta.file_type().is_file() && !meta.file_type().is_symlink() {
            if let Ok(canonical) = candidate.canonicalize() {
                if canonical.starts_with(canonical_wiki_root) {
                    let _ = fs::remove_file(canonical);
                }
            }
        }
    }
}

fn format_markdown_page(fm: &WikiFrontmatter, body_md: &str) -> IndexResult<String> {
    let yaml = serde_yaml::to_string(fm)?;
    let yaml_trimmed = yaml.strip_prefix("---\n").unwrap_or(&yaml);
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(yaml_trimmed);
    if !yaml_trimmed.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("---\n\n");
    out.push_str(body_md.trim());
    out.push('\n');
    Ok(out)
}

fn parse_frontmatter(raw: &str) -> IndexResult<(Option<WikiFrontmatter>, &str)> {
    let normalized_start = if let Some(rest) = raw.strip_prefix("---\n") {
        Some(rest)
    } else {
        raw.strip_prefix("---\r\n")
    };
    let Some(rest) = normalized_start else {
        return Ok((None, raw));
    };
    let closing = rest
        .find("\n---\n")
        .map(|idx| (idx, idx + 5))
        .or_else(|| rest.find("\n---\r\n").map(|idx| (idx, idx + 6)))
        .or_else(|| {
            rest.strip_suffix("\n---")
                .map(|prefix| (prefix.len(), rest.len()))
        });
    let Some((yaml_end, body_start)) = closing else {
        return Ok((None, raw));
    };
    let yaml_slice = &rest[..yaml_end];
    let fm: WikiFrontmatter = serde_yaml::from_str(yaml_slice)
        .map_err(|_| IndexError::InvalidInput("invalid wiki YAML frontmatter".to_string()))?;
    Ok((Some(fm), &rest[body_start..]))
}

fn parse_frontmatter_source(src: FrontmatterSource) -> Option<WikiSourceInput> {
    match src {
        FrontmatterSource::Structured(obj) => Some(WikiSourceInput {
            file_path: obj.file_path,
            symbol_id: obj.symbol_id,
            start_line: obj.start_line.max(1),
            end_line: obj.end_line.map(|e| e.max(obj.start_line.max(1))),
            citation_note: obj.citation_note,
        }),
        FrontmatterSource::Compact(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Some((path, range)) = trimmed.rsplit_once(':') {
                if let Some((s, e)) = range.split_once('-') {
                    if let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) {
                        return Some(WikiSourceInput {
                            file_path: path.to_string(),
                            symbol_id: None,
                            start_line: start.max(1),
                            end_line: Some(end.max(start.max(1))),
                            citation_note: None,
                        });
                    }
                } else if let Ok(start) = range.parse::<usize>() {
                    return Some(WikiSourceInput {
                        file_path: path.to_string(),
                        symbol_id: None,
                        start_line: start.max(1),
                        end_line: None,
                        citation_note: None,
                    });
                }
            }
            Some(WikiSourceInput {
                file_path: trimmed.to_string(),
                symbol_id: None,
                start_line: 1,
                end_line: None,
                citation_note: None,
            })
        }
    }
}

fn extract_first_heading(body: &str) -> Option<String> {
    body.lines()
        .find_map(|line| line.trim().strip_prefix("# ").map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_first_mermaid_block(body: &str) -> Option<String> {
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        if line.trim().starts_with("```mermaid") {
            let mut block = Vec::new();
            for inner in lines.by_ref() {
                if inner.trim().starts_with("```") {
                    break;
                }
                block.push(inner);
            }
            let joined = block.join("\n").trim().to_string();
            if !joined.is_empty() {
                return Some(joined);
            }
        }
    }
    None
}

fn humanize_key(key: &str) -> String {
    key.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn sources_equal(a: &[crate::store::StoredWikiSource], b: &[WikiSourceInput]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(left, right)| {
        left.file_path == right.file_path
            && left.symbol_id == right.symbol_id
            && left.start_line == right.start_line
            && left.end_line == right.end_line
            && left.citation_note == right.citation_note
    })
}

fn render_index_md(
    pages: &[crate::store::WikiPageSummary],
    redaction: &RedactionRegistry,
) -> String {
    let mut out = String::from("# OpenSUI Living Wiki Catalog\n\n");
    let mut grouped: BTreeMap<&str, Vec<&crate::store::WikiPageSummary>> = BTreeMap::new();
    for page in pages {
        grouped
            .entry(page.category.as_str())
            .or_default()
            .push(page);
    }
    if grouped.is_empty() {
        out.push_str("_No wiki pages indexed yet._\n");
        return redaction.redact_text(&out);
    }
    for cat in WikiCategory::ALL {
        let Some(items) = grouped.get(cat.as_str()) else {
            continue;
        };
        out.push_str(&format!("## {}\n\n", cat.label()));
        for item in items {
            let layer_label = match item.wiki_layer {
                WikiLayer::CodeMap => "code_map",
                WikiLayer::LlmCompiled => "llm_compiled",
            };
            let stale_tag = if item.stale { " [stale]" } else { "" };
            let summary = item
                .purpose
                .lines()
                .next()
                .unwrap_or("")
                .trim();
            out.push_str(&format!(
                "- [[{}]] — {} [{}]{}\n",
                item.page_key, summary, layer_label, stale_tag
            ));
        }
        out.push('\n');
    }
    redaction.redact_text(&out)
}

fn sanitize_log_field(raw: &str, redaction: &RedactionRegistry) -> String {
    redaction
        .redact_text(raw)
        .replace(['\r', '\n', '|'], " ")
}

fn format_log_line(entry: &WikiChangeLogEntry, redaction: &RedactionRegistry) -> String {
    let created = sanitize_log_field(&entry.created_at, redaction);
    let action = sanitize_log_field(&entry.action, redaction);
    let page = entry
        .page_key
        .as_deref()
        .map(|s| sanitize_log_field(s, redaction))
        .unwrap_or_else(|| "-".to_string());
    let sha = entry
        .source_head_sha
        .as_deref()
        .map(|s| sanitize_log_field(s, redaction))
        .unwrap_or_else(|| "-".to_string());
    let thread = entry
        .source_thread_id
        .as_deref()
        .map(|s| sanitize_log_field(s, redaction))
        .unwrap_or_else(|| "-".to_string());
    let summary = sanitize_log_field(&entry.summary, redaction);
    format!("- {created} | {action} | {page} | {sha} | {thread} | {summary}\n")
}

fn render_log_md(entries: &[WikiChangeLogEntry], redaction: &RedactionRegistry) -> String {
    let mut out = String::from("# OpenSUI Wiki Change Log\n\n");
    for entry in entries.iter().rev() {
        out.push_str(&format_log_line(entry, redaction));
    }
    redaction.redact_text(&out)
}

fn append_log_md_atomic(
    canonical_wiki_root: &Path,
    entry: &WikiChangeLogEntry,
    redaction: &RedactionRegistry,
) -> IndexResult<()> {
    let existing = read_contained_file_if_exists(canonical_wiki_root, LOG_FILENAME, redaction)?
        .unwrap_or_else(|| "# OpenSUI Wiki Change Log\n\n".to_string());
    let mut updated = existing;
    if !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(&format_log_line(entry, redaction));
    let redacted = redaction.redact_text(&updated);
    write_file_atomic(canonical_wiki_root, &canonical_wiki_root.join(LOG_FILENAME), &redacted)
}

fn is_safe_existing_repo_file(canonical_root: &Path, rel_path: &str) -> bool {
    let Ok(clean) = validate_relative_repo_path(rel_path) else {
        return false;
    };
    let candidate = canonical_root.join(clean);
    let Ok(meta) = fs::symlink_metadata(&candidate) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return false;
    }
    candidate
        .canonicalize()
        .map(|c| c.starts_with(canonical_root))
        .unwrap_or(false)
}

fn is_git_repo(canonical_root: &Path) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(canonical_root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

fn is_safe_git_sha(sha: &str) -> bool {
    sha.len() >= 7 && sha.len() <= 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn git_changed_files_since(canonical_root: &Path, old_sha: &str) -> Option<HashSet<String>> {
    if !is_safe_git_sha(old_sha) {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(canonical_root)
        .args(["-c", "core.quotePath=false", "diff", "--name-only", "-z", old_sha])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut set = HashSet::new();
    for entry in output.stdout.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let path = String::from_utf8_lossy(entry);
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            set.insert(trimmed.replace('\\', "/"));
        }
    }
    Some(set)
}

fn evaluate_page_staleness(
    canonical_root: &Path,
    is_git: bool,
    current_head_sha: &str,
    page: &StoredWikiPage,
    diff_cache: &mut HashMap<String, Option<HashSet<String>>>,
) -> bool {
    if page.sources.is_empty() {
        return page.summary.stale;
    }
    for source in &page.sources {
        if !is_safe_existing_repo_file(canonical_root, &source.file_path) {
            return true;
        }
    }
    let old_sha = page.summary.source_head_sha.trim();
    if is_git && is_safe_git_sha(old_sha) {
        let changed = diff_cache
            .entry(old_sha.to_string())
            .or_insert_with(|| git_changed_files_since(canonical_root, old_sha));
        match changed {
            Some(files) => {
                if page
                    .sources
                    .iter()
                    .any(|source| files.contains(&source.file_path))
                {
                    return true;
                }
                false
            }
            // Git couldn't resolve old_sha (e.g. shallow clone or rewritten history).
            None => true,
        }
    } else if !old_sha.is_empty() && old_sha != current_head_sha {
        true
    } else {
        page.summary.stale
    }
}

fn disk_frontmatter_stale_differs(
    canonical_root: &Path,
    canonical_wiki_root: &Path,
    page: &StoredWikiPage,
    expected_stale: bool,
) -> bool {
    let Some(rel_path) = page.summary.markdown_path.as_deref() else {
        return false;
    };
    let Ok(clean) = validate_relative_repo_path(rel_path) else {
        return false;
    };
    let target = canonical_root.join(clean);
    let Ok(meta) = fs::symlink_metadata(&target) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return false;
    }
    let Ok(canonical_target) = target.canonicalize() else {
        return false;
    };
    if !canonical_target.starts_with(canonical_wiki_root) {
        return false;
    }
    let Ok(raw) = fs::read_to_string(&canonical_target) else {
        return false;
    };
    match parse_frontmatter(&raw) {
        Ok((Some(fm), _)) => fm.stale != expected_stale,
        _ => false,
    }
}

fn update_disk_frontmatter_stale(
    canonical_root: &Path,
    canonical_wiki_root: &Path,
    page: &StoredWikiPage,
    new_stale: bool,
    redaction: &RedactionRegistry,
) -> IndexResult<()> {
    let Some(rel_path) = page.summary.markdown_path.as_deref() else {
        return Ok(());
    };
    let clean = validate_relative_repo_path(rel_path)?;
    let target = canonical_root.join(clean);
    let meta = fs::symlink_metadata(&target)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(IndexError::InvalidInput(
            "symlink escape rejected when updating stale flag".to_string(),
        ));
    }
    let canonical_target = target.canonicalize()?;
    if !canonical_target.starts_with(canonical_wiki_root) {
        return Err(IndexError::InvalidInput(
            "wiki file escapes wiki root".to_string(),
        ));
    }
    let (fm, body_to_keep) = if let Ok(existing_raw) = fs::read_to_string(&canonical_target) {
        if let Ok((Some(mut disk_fm), disk_body)) = parse_frontmatter(&existing_raw) {
            disk_fm.stale = new_stale;
            disk_fm.updated_at = Utc::now().to_rfc3339();
            disk_fm.title = redaction.redact_text(&disk_fm.title);
            disk_fm.purpose = redaction.redact_text(&disk_fm.purpose);
            disk_fm.source_head_sha = redaction.redact_text(&disk_fm.source_head_sha);
            disk_fm.tags = disk_fm
                .tags
                .into_iter()
                .map(|t| redaction.redact_text(&t))
                .collect();
            (disk_fm, redaction.redact_text(disk_body))
        } else {
            (
                WikiFrontmatter {
                    page_key: page.summary.page_key.clone(),
                    title: redaction.redact_text(&page.summary.title),
                    category: page.summary.category.as_str().to_string(),
                    purpose: redaction.redact_text(&page.summary.purpose),
                    layer: page.summary.wiki_layer.frontmatter_str().to_string(),
                    tags: page
                        .summary
                        .tags
                        .iter()
                        .map(|t| redaction.redact_text(t))
                        .collect(),
                    sources: page
                        .sources
                        .iter()
                        .map(|s| {
                            FrontmatterSource::Structured(FrontmatterSourceObj {
                                file_path: redaction.redact_text(&s.file_path),
                                symbol_id: s.symbol_id.as_deref().map(|v| redaction.redact_text(v)),
                                start_line: s.start_line,
                                end_line: s.end_line,
                                citation_note: s
                                    .citation_note
                                    .as_deref()
                                    .map(|v| redaction.redact_text(v)),
                            })
                        })
                        .collect(),
                    source_head_sha: redaction.redact_text(&page.summary.source_head_sha),
                    stale: new_stale,
                    updated_at: Utc::now().to_rfc3339(),
                },
                redaction.redact_text(&page.body_md),
            )
        }
    } else {
        (
            WikiFrontmatter {
                page_key: page.summary.page_key.clone(),
                title: redaction.redact_text(&page.summary.title),
                category: page.summary.category.as_str().to_string(),
                purpose: redaction.redact_text(&page.summary.purpose),
                layer: page.summary.wiki_layer.frontmatter_str().to_string(),
                tags: page
                    .summary
                    .tags
                    .iter()
                    .map(|t| redaction.redact_text(t))
                    .collect(),
                sources: page
                    .sources
                    .iter()
                    .map(|s| {
                        FrontmatterSource::Structured(FrontmatterSourceObj {
                            file_path: redaction.redact_text(&s.file_path),
                            symbol_id: s.symbol_id.as_deref().map(|v| redaction.redact_text(v)),
                            start_line: s.start_line,
                            end_line: s.end_line,
                            citation_note: s
                                .citation_note
                                .as_deref()
                                .map(|v| redaction.redact_text(v)),
                        })
                    })
                    .collect(),
                source_head_sha: redaction.redact_text(&page.summary.source_head_sha),
                stale: new_stale,
                updated_at: Utc::now().to_rfc3339(),
            },
            redaction.redact_text(&page.body_md),
        )
    };
    let rendered = format_markdown_page(&fm, &body_to_keep)?;
    write_file_atomic(
        canonical_wiki_root,
        &canonical_target,
        &redaction.redact_text(&rendered),
    )
}

/// Matches alphanumeric characters plus Unicode combining marks (including Thai vowels and
/// tone marks) so scripts like Thai are not fragmented into single-character tokens.
pub(crate) fn is_token_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch,
            '\u{0300}'..='\u{036F}'
                | '\u{0E31}'
                | '\u{0E34}'..='\u{0E3A}'
                | '\u{0E47}'..='\u{0E4E}'
                | '\u{0EB1}'
                | '\u{0EB4}'..='\u{0EBC}'
                | '\u{0EC8}'..='\u{0ECD}'
                | '\u{1AB0}'..='\u{1AFF}'
                | '\u{1DC0}'..='\u{1DFF}'
                | '\u{20D0}'..='\u{20FF}'
                | '\u{FE20}'..='\u{FE2F}'
        )
}

fn normalize_title(title: &str) -> String {
    title
        .chars()
        .map(|ch| {
            if is_token_char(ch) {
                ch.to_lowercase().next().unwrap_or(ch)
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn similarity_tokens(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut current = String::new();
    for ch in text.chars() {
        if is_token_char(ch) {
            for lc in ch.to_lowercase() {
                current.push(lc);
            }
        } else if !current.is_empty() {
            let tok = std::mem::take(&mut current);
            if tok.chars().count() >= 2 || !tok.is_ascii() {
                out.insert(tok);
            }
        }
    }
    if !current.is_empty() && (current.chars().count() >= 2 || !current.is_ascii()) {
        out.insert(current);
    }
    out
}

fn jaccard_similarity(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_wikilinks_skipping_code_blocks_and_inline_code() {
        let md = r#"
See [[auth-flow]] and [[concepts/vault-boundary|Vault Boundary]] plus [[quota-model#reserve|Reserve]].
Inline `[[ignored-inline]]` should not match.
```markdown
[[ignored-fenced]]
```
~~~text
[[ignored-tilde]]
~~~
Duplicate [[auth-flow]] should dedupe.
"#;
        assert_eq!(
            extract_wikilinks(md),
            vec!["auth-flow", "concepts/vault-boundary", "quota-model"]
        );
    }

    #[test]
    fn rejects_path_traversal_page_keys_and_sources() {
        for bad_key in [
            "",
            "..",
            "../evil",
            "a/b",
            "a\\b",
            "a\0b",
            ".hidden",
            "UpperCase",
            "has space",
        ] {
            assert!(
                validate_page_key(bad_key).is_err(),
                "expected key '{bad_key}' to be rejected"
            );
        }
        assert!(validate_page_key("valid-page_1").is_ok());

        for bad_path in [
            "",
            "../secret",
            "src/../../etc/passwd",
            "/etc/passwd",
            "src\\main.rs",
            "src/a\0b.rs",
        ] {
            assert!(
                validate_relative_repo_path(bad_path).is_err(),
                "expected path '{bad_path}' to be rejected"
            );
        }
        assert_eq!(
            validate_relative_repo_path("./src/lib.rs").unwrap(),
            "src/lib.rs"
        );
    }

    #[test]
    fn frontmatter_roundtrip_preserves_thai_and_sources() {
        let fm = WikiFrontmatter {
            page_key: "thai-arch".into(),
            title: "สถาปัตยกรรมระบบ".into(),
            category: "architecture".into(),
            purpose: "อธิบายโครงสร้าง SQLite และ Git".into(),
            layer: "llm_compiled".into(),
            tags: vec!["thai".into(), "wiki".into()],
            sources: vec![FrontmatterSource::Compact("src/lib.rs:1-20".into())],
            source_head_sha: "abc1234".into(),
            stale: false,
            updated_at: "2026-12-23T09:30:00Z".into(),
        };
        let rendered = format_markdown_page(&fm, "ดูรายละเอียดใน [[auth-flow]]").unwrap();
        let (parsed, body) = parse_frontmatter(&rendered).unwrap();
        let parsed = parsed.expect("frontmatter parsed");
        assert_eq!(parsed.page_key, "thai-arch");
        assert_eq!(parsed.title, "สถาปัตยกรรมระบบ");
        assert_eq!(body.trim(), "ดูรายละเอียดใน [[auth-flow]]");
    }
}
