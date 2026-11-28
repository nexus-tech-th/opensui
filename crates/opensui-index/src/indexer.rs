use std::collections::HashMap;
use std::path::Path;

use opensui_vault::RedactionRegistry;

use crate::error::IndexResult;
use crate::graph::{compute_invalidation, rank_symbols, ModuleGraphBuilder};
use crate::recipes::RecipeDetector;
use crate::scanner::RepoScanner;
use crate::store::{
    IndexRepository, PersistedIndexSnapshot, SnapshotPersistInput, StoredRepoIndex,
};
use crate::symbols::SymbolExtractor;
use crate::types::{
    symbol_key, FileInventory, ImportRef, InvalidationReport, ModuleEdge, Recipe, RepoChunk,
    RepoFreshness, RepoScan, Symbol, SymbolKind,
};

#[derive(Debug, Clone)]
pub struct IndexSnapshot {
    pub scan: RepoScan,
    pub symbols: Vec<Symbol>,
    pub edges: Vec<ModuleEdge>,
    pub chunks: Vec<RepoChunk>,
    pub recipes: Vec<Recipe>,
    pub coverage_json: serde_json::Value,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct IndexRunReport {
    pub repo_index_id: String,
    pub indexing_version: i64,
    pub head_sha: String,
    pub file_count: usize,
    pub symbol_count: usize,
    pub edge_count: usize,
    pub chunk_count: usize,
    pub recipe_count: usize,
    pub invalidation: InvalidationReport,
    pub errors: Vec<String>,
    /// True when the persisted SQLite snapshot was reused without walking/parsing the tree.
    pub cache_hit: bool,
}

#[derive(Debug, Clone)]
pub struct IndexedRepositorySnapshot {
    pub report: IndexRunReport,
    pub snapshot: IndexSnapshot,
}

/// High-level zero-LLM L0-L2 indexing pipeline. No embeddings, external API keys, or model calls
/// are required: scan files -> redact content -> extract structural symbols/imports -> resolve
/// graph -> rank -> chunk -> detect recipes -> persist/index invalidation transactionally.
///
/// Fresh repositories are not re-walked: a bounded Git status/mtime probe is compared with the
/// persisted readiness metadata first, and cache hits are rehydrated exclusively from SQLite.
#[derive(Debug, Clone)]
pub struct RepoIndexer {
    scanner: RepoScanner,
    extractor: SymbolExtractor,
    graph_builder: ModuleGraphBuilder,
    recipe_detector: RecipeDetector,
}

impl Default for RepoIndexer {
    fn default() -> Self {
        Self::new()
    }
}

impl RepoIndexer {
    pub fn new() -> Self {
        Self {
            scanner: RepoScanner::default(),
            extractor: SymbolExtractor::new(),
            graph_builder: ModuleGraphBuilder::new(),
            recipe_detector: RecipeDetector::new(),
        }
    }

    /// Scan and redact with the registry's built-in credential detectors. Callers that have
    /// vault-registered secrets should use `scan_snapshot_redacted` so those literals are also
    /// removed before extraction, chunking, persistence, or prompt assembly.
    pub fn scan_snapshot(&self, root: impl AsRef<Path>) -> IndexResult<IndexSnapshot> {
        self.scan_snapshot_redacted(root, &RedactionRegistry::new())
    }

    pub fn scan_snapshot_redacted(
        &self,
        root: impl AsRef<Path>,
        redaction: &RedactionRegistry,
    ) -> IndexResult<IndexSnapshot> {
        let mut scan = self.scanner.scan(root)?;
        let mut errors: Vec<String> = scan
            .errors
            .iter()
            .map(|error| redaction.redact_text(error))
            .collect();

        // A secret literal in a path cannot be faithfully represented after redaction because the
        // redacted path would no longer resolve on disk. Skip such paths entirely and record only
        // a count; never persist or echo the sensitive pathname.
        let before_path_filter = scan.files.len();
        scan.files.retain(|file| {
            redaction.redact_text(&file.path) == file.path
                && file
                    .package_path
                    .as_ref()
                    .map(|path| redaction.redact_text(path) == *path)
                    .unwrap_or(true)
        });
        let skipped_secret_paths = before_path_filter - scan.files.len();
        if skipped_secret_paths > 0 {
            errors.push(format!(
                "skipped {skipped_secret_paths} paths containing secret-shaped material"
            ));
        }

        let mut imports: Vec<ImportRef> = Vec::new();
        let mut raw_symbols = Vec::new();
        let mut file_texts: HashMap<String, String> = HashMap::new();

        for file in scan.files.iter().filter(|file| file.is_indexable_text()) {
            let Some(language) = file.language.as_deref() else {
                continue;
            };
            let absolute = scan.root.join(&file.path);
            match std::fs::read_to_string(&absolute) {
                Ok(text) => {
                    // Pre-persistence redaction boundary: every downstream symbol, import edge,
                    // chunk, FTS row, wiki citation, and context pack derives from this redacted
                    // text rather than the raw file contents.
                    let text = redaction.redact_text(&text);
                    let extracted = self.extractor.extract(&file.path, language, &text);
                    imports.extend(extracted.imports);
                    raw_symbols.extend(extracted.symbols);
                    file_texts.insert(file.path.clone(), text);
                }
                Err(err) => errors.push(redaction.redact_text(&format!(
                    "{}: read utf-8 error: {err}",
                    file.path
                ))),
            }
        }

        let edges = self.graph_builder.build_edges(&scan.files, &imports);
        let file_paths: Vec<String> = scan.files.iter().map(|file| file.path.clone()).collect();
        let ranked = rank_symbols(&raw_symbols, &file_paths, &edges, false);
        let symbols: Vec<Symbol> = ranked.into_iter().map(|ranked| ranked.symbol).collect();
        let chunks = build_symbol_chunks(&symbols, &file_texts);
        let (recipes, skipped_secret_recipes) =
            redact_recipes(self.recipe_detector.detect(&scan.root)?, redaction);
        if skipped_secret_recipes > 0 {
            errors.push(format!(
                "skipped {skipped_secret_recipes} recipes with secret-shaped paths"
            ));
        }
        let mut coverage_json = coverage_json(&scan.files, &symbols, &edges, &recipes);
        coverage_json["freshness"] = serde_json::to_value(&scan.freshness)?;
        coverage_json["pre_persistence_redaction"] = serde_json::Value::Bool(true);

        Ok(IndexSnapshot {
            scan,
            symbols,
            edges,
            chunks,
            recipes,
            coverage_json,
            errors,
        })
    }

    /// Backwards-compatible indexing entrypoint used by existing engine callers. Built-in secret
    /// shapes are still redacted before persistence; callers with vault-registered secrets should
    /// prefer `index_repository_redacted` / `index_repo_redacted`.
    pub async fn index_repository(
        &self,
        repository: &IndexRepository,
        root: impl AsRef<Path>,
        repo_url: Option<&str>,
    ) -> IndexResult<IndexRunReport> {
        self.index_repository_redacted(
            repository,
            root,
            repo_url,
            &RedactionRegistry::new(),
        )
        .await
    }

    pub async fn index_repository_redacted(
        &self,
        repository: &IndexRepository,
        root: impl AsRef<Path>,
        repo_url: Option<&str>,
        redaction: &RedactionRegistry,
    ) -> IndexResult<IndexRunReport> {
        Ok(self
            .ensure_repository_index_redacted(repository, root, repo_url, redaction)
            .await?
            .report)
    }

    /// Requirement-facing alias for redacted indexing. Returns only the run report; use
    /// `ensure_repository_index_redacted` when the caller also needs symbols/chunks/recipes.
    pub async fn index_repo_redacted(
        &self,
        repository: &IndexRepository,
        root: impl AsRef<Path>,
        repo_url: Option<&str>,
        redaction: &RedactionRegistry,
    ) -> IndexResult<IndexRunReport> {
        self.index_repository_redacted(repository, root, repo_url, redaction)
            .await
    }

    /// Ensure a fresh redacted index exists and return the snapshot the caller should consume.
    /// Fresh cache hits are loaded from SQLite and never re-walk or re-read repository files.
    pub async fn ensure_repository_index_redacted(
        &self,
        repository: &IndexRepository,
        root: impl AsRef<Path>,
        repo_url: Option<&str>,
        redaction: &RedactionRegistry,
    ) -> IndexResult<IndexedRepositorySnapshot> {
        let root = root.as_ref().canonicalize()?;
        let probe = self.scanner.freshness_probe(&root)?;
        let local_path = root.to_string_lossy().to_string();

        if probe.complete {
            if let Some(stored) = repository
                .find_repo_index(&local_path, &probe.indexed_branch)
                .await?
            {
                if stored.status == "READY" && freshness_matches(&probe, &stored) {
                    let counts = repository.snapshot_counts(&stored.id).await?;
                    let persisted = repository.load_persisted_snapshot(&stored.id).await?;
                    let snapshot = snapshot_from_persisted(persisted);
                    let report = IndexRunReport {
                        repo_index_id: stored.id,
                        indexing_version: stored.indexing_version,
                        head_sha: stored.head_sha,
                        file_count: counts.file_count,
                        symbol_count: counts.symbol_count,
                        edge_count: counts.edge_count,
                        chunk_count: counts.chunk_count,
                        recipe_count: counts.recipe_count,
                        invalidation: InvalidationReport::default(),
                        errors: Vec::new(),
                        cache_hit: true,
                    };
                    return Ok(IndexedRepositorySnapshot { report, snapshot });
                }
            }
        }

        let snapshot = self.scan_snapshot_redacted(&root, redaction)?;
        let local_path = snapshot.scan.root.to_string_lossy().to_string();
        let handle = repository
            .upsert_repo_index(
                repo_url,
                &local_path,
                &snapshot.scan.indexed_branch,
                &snapshot.scan.indexed_branch,
                &snapshot.scan.head_sha,
                "LOW",
            )
            .await?;
        let previous_hashes = repository.previous_file_hashes(&handle.id).await?;
        let previous_edges = repository.previous_import_edges(&handle.id).await?;
        // A removed dependency no longer appears as a resolved destination in the current graph.
        // Union the immediately previous resolved edges so reverse dependents are still invalidated.
        let mut invalidation_edges = snapshot.edges.clone();
        for edge in previous_edges {
            let duplicate = invalidation_edges.iter().any(|current| {
                current.src_file_path == edge.src_file_path
                    && current.dst_file_path == edge.dst_file_path
                    && current.dst_name == edge.dst_name
            });
            if !duplicate {
                invalidation_edges.push(edge);
            }
        }
        let invalidation =
            compute_invalidation(&previous_hashes, &snapshot.scan.files, &invalidation_edges);
        repository
            .persist_snapshot(
                &handle,
                &SnapshotPersistInput {
                    head_sha: &snapshot.scan.head_sha,
                    files: &snapshot.scan.files,
                    symbols: &snapshot.symbols,
                    edges: &snapshot.edges,
                    chunks: &snapshot.chunks,
                    recipes: &snapshot.recipes,
                    invalidation: &invalidation,
                    coverage_json: &snapshot.coverage_json,
                },
            )
            .await?;

        let report = IndexRunReport {
            repo_index_id: handle.id,
            indexing_version: handle.indexing_version,
            head_sha: snapshot.scan.head_sha.clone(),
            file_count: snapshot.scan.files.len(),
            symbol_count: snapshot.symbols.len(),
            edge_count: snapshot.edges.len(),
            chunk_count: snapshot.chunks.len(),
            recipe_count: snapshot.recipes.len(),
            invalidation,
            errors: snapshot.errors.clone(),
            cache_hit: false,
        };
        Ok(IndexedRepositorySnapshot { report, snapshot })
    }
}

fn freshness_matches(probe: &RepoFreshness, stored: &StoredRepoIndex) -> bool {
    let Some(persisted) = stored.freshness() else {
        return false;
    };
    if !probe.complete || !persisted.complete {
        return false;
    }
    if probe.is_git != persisted.is_git || probe.tree_signature != persisted.tree_signature {
        return false;
    }
    match (&probe.head_sha, &persisted.head_sha) {
        (Some(probe_head), Some(persisted_head)) => probe_head == persisted_head,
        (None, None) => true,
        _ => false,
    }
}

fn snapshot_from_persisted(persisted: PersistedIndexSnapshot) -> IndexSnapshot {
    let scan = RepoScan {
        root: persisted.scan_root,
        indexed_branch: persisted.indexed_branch,
        head_sha: persisted.head_sha,
        freshness: persisted.freshness,
        files: persisted.files,
        errors: Vec::new(),
    };
    IndexSnapshot {
        scan,
        symbols: persisted.symbols,
        edges: persisted.edges,
        chunks: persisted.chunks,
        recipes: persisted.recipes,
        coverage_json: persisted.coverage_json,
        errors: Vec::new(),
    }
}

fn redact_recipes(
    recipes: Vec<Recipe>,
    redaction: &RedactionRegistry,
) -> (Vec<Recipe>, usize) {
    let mut skipped = 0usize;
    let mut out = Vec::with_capacity(recipes.len());
    for mut recipe in recipes {
        if redaction.redact_text(&recipe.source_file) != recipe.source_file
            || redaction.redact_text(&recipe.working_dir) != recipe.working_dir
        {
            skipped += 1;
            continue;
        }
        recipe.label = redaction.redact_text(&recipe.label);
        recipe.command = redaction.redact_text(&recipe.command);
        out.push(recipe);
    }
    (out, skipped)
}

fn build_symbol_chunks(symbols: &[Symbol], file_texts: &HashMap<String, String>) -> Vec<RepoChunk> {
    let mut chunks = Vec::new();
    for symbol in symbols {
        let Some(text) = file_texts.get(&symbol.file_path) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        if symbol.start_line == 0 || symbol.start_line > lines.len() {
            continue;
        }
        let start = symbol.start_line;
        let end = symbol.end_line.min(lines.len()).min(start + 79).max(start);
        let body = lines[(start - 1)..end].join("\n");
        let content_hash = blake3::hash(body.as_bytes()).to_hex().to_string();
        chunks.push(RepoChunk {
            file_path: symbol.file_path.clone(),
            symbol_key: Some(symbol_key(
                &symbol.file_path,
                &symbol.name,
                symbol.start_line,
            )),
            chunk_kind: if symbol.symbol_kind == SymbolKind::Test {
                "TEST"
            } else {
                "SYMBOL"
            }
            .to_string(),
            start_line: start,
            end_line: end,
            token_count: body.len().div_ceil(4),
            content_hash,
            text: body,
            symbol_names: format!("{} {}", symbol.name, symbol.qualified_name),
        });
    }
    chunks.sort_by(|a, b| (&a.file_path, a.start_line).cmp(&(&b.file_path, b.start_line)));
    chunks
}

fn coverage_json(
    files: &[FileInventory],
    symbols: &[Symbol],
    edges: &[ModuleEdge],
    recipes: &[Recipe],
) -> serde_json::Value {
    let mut languages: HashMap<String, usize> = HashMap::new();
    for file in files {
        if let Some(language) = &file.language {
            *languages.entry(language.clone()).or_insert(0) += 1;
        }
    }
    serde_json::json!({
        "file_count": files.len(),
        "symbol_count": symbols.len(),
        "edge_count": edges.len(),
        "recipe_count": recipes.len(),
        "languages": languages,
        "generated_files": files.iter().filter(|file| file.is_generated).count(),
        "vendored_files": files.iter().filter(|file| file.is_vendored).count(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn builds_zero_llm_snapshot_with_symbols_edges_chunks_and_recipes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
        fs::write(root.join("src/util.rs"), "pub fn helper() {\n}\n").unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "use crate::util;\npub fn entry() {\n helper();\n}\n",
        )
        .unwrap();
        let snapshot = RepoIndexer::new().scan_snapshot(root).unwrap();
        assert!(snapshot.symbols.iter().any(|s| s.name == "helper"));
        assert!(snapshot
            .edges
            .iter()
            .any(|e| e.dst_file_path.as_deref() == Some("src/util.rs")));
        assert!(!snapshot.chunks.is_empty());
        assert!(snapshot
            .recipes
            .iter()
            .any(|r| r.command.contains("cargo test")));
        assert!(snapshot.coverage_json["symbol_count"].as_u64().unwrap() >= 2);
    }

    #[test]
    fn redacts_registered_secret_text_before_symbols_and_chunks_are_built() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn helper() {\n    let token = \"canary-secret-value\";\n}\n",
        )
        .unwrap();
        let redaction = RedactionRegistry::new();
        redaction.register_secret("canary-secret-value");

        let snapshot = RepoIndexer::new()
            .scan_snapshot_redacted(root, &redaction)
            .unwrap();
        assert!(snapshot
            .chunks
            .iter()
            .all(|chunk| !chunk.text.contains("canary-secret-value")));
        assert!(snapshot
            .chunks
            .iter()
            .any(|chunk| chunk.text.contains("[REDACTED_SECRET]")));
    }
}
