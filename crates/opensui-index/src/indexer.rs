use std::collections::HashMap;
use std::path::Path;

use crate::error::IndexResult;
use crate::graph::{compute_invalidation, rank_symbols, ModuleGraphBuilder};
use crate::recipes::RecipeDetector;
use crate::scanner::RepoScanner;
use crate::store::{IndexRepository, SnapshotPersistInput};
use crate::symbols::SymbolExtractor;
use crate::types::{
    symbol_key, FileInventory, ImportRef, InvalidationReport, ModuleEdge, Recipe, RepoChunk,
    RepoScan, Symbol, SymbolKind,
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
}

/// High-level zero-LLM L0-L2 indexing pipeline. No embeddings, external API keys, or model calls
/// are required: scan files -> extract structural symbols/imports -> resolve graph -> rank ->
/// chunk -> detect recipes -> persist/index invalidation transactionally.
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

    pub fn scan_snapshot(&self, root: impl AsRef<Path>) -> IndexResult<IndexSnapshot> {
        let scan = self.scanner.scan(root)?;
        let mut errors = scan.errors.clone();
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
                    let extracted = self.extractor.extract(&file.path, language, &text);
                    imports.extend(extracted.imports);
                    raw_symbols.extend(extracted.symbols);
                    file_texts.insert(file.path.clone(), text);
                }
                Err(err) => errors.push(format!("{}: read utf-8 error: {err}", file.path)),
            }
        }

        let edges = self.graph_builder.build_edges(&scan.files, &imports);
        let file_paths: Vec<String> = scan.files.iter().map(|file| file.path.clone()).collect();
        let ranked = rank_symbols(&raw_symbols, &file_paths, &edges, false);
        let symbols: Vec<Symbol> = ranked.into_iter().map(|ranked| ranked.symbol).collect();
        let chunks = build_symbol_chunks(&symbols, &file_texts);
        let recipes = self.recipe_detector.detect(&scan.root)?;
        let coverage_json = coverage_json(&scan.files, &symbols, &edges, &recipes);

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

    pub async fn index_repository(
        &self,
        repository: &IndexRepository,
        root: impl AsRef<Path>,
        repo_url: Option<&str>,
    ) -> IndexResult<IndexRunReport> {
        let snapshot = self.scan_snapshot(root)?;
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

        Ok(IndexRunReport {
            repo_index_id: handle.id,
            indexing_version: handle.indexing_version,
            head_sha: snapshot.scan.head_sha,
            file_count: snapshot.scan.files.len(),
            symbol_count: snapshot.symbols.len(),
            edge_count: snapshot.edges.len(),
            chunk_count: snapshot.chunks.len(),
            recipe_count: snapshot.recipes.len(),
            invalidation,
            errors: snapshot.errors,
        })
    }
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
}
