use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use crate::types::{
    FileInventory, ImportRef, InvalidationReport, ModuleEdge, RankedSymbol, Symbol, SymbolKind,
};

/// L2 module dependency graph: deterministic import resolution, PageRank-like module importance,
/// symbol ranking, and incremental reverse-dependent invalidation.
#[derive(Debug, Default, Clone, Copy)]
pub struct ModuleGraphBuilder;

impl ModuleGraphBuilder {
    pub fn new() -> Self {
        Self
    }

    pub fn build_edges(&self, files: &[FileInventory], imports: &[ImportRef]) -> Vec<ModuleEdge> {
        let file_set: HashSet<&str> = files.iter().map(|file| file.path.as_str()).collect();
        let languages: HashMap<&str, &str> = files
            .iter()
            .filter_map(|file| {
                file.language
                    .as_deref()
                    .map(|language| (file.path.as_str(), language))
            })
            .collect();
        let mut edges = Vec::new();
        let mut seen = HashSet::new();

        for import in imports {
            let language = languages
                .get(import.file_path.as_str())
                .copied()
                .unwrap_or_default();
            let resolution =
                resolve_import(&import.file_path, &import.raw_import, language, &file_set);
            let (dst_file_path, confidence, resolution_kind) = match resolution {
                Some((path, confidence)) => (Some(path), confidence, "resolved"),
                None => (None, 0.35, "unresolved"),
            };
            let key = (
                import.file_path.clone(),
                dst_file_path.clone().unwrap_or_default(),
                import.raw_import.clone(),
            );
            if !seen.insert(key) {
                continue;
            }
            edges.push(ModuleEdge {
                edge_kind: "IMPORTS".to_string(),
                src_file_path: import.file_path.clone(),
                dst_file_path,
                dst_name: import.raw_import.clone(),
                confidence,
                evidence_json: serde_json::json!({
                    "line": import.line,
                    "raw_import": import.raw_import,
                    "resolution": resolution_kind,
                }),
            });
        }
        edges.sort_by(|a, b| {
            (&a.src_file_path, &a.dst_file_path, &a.dst_name).cmp(&(
                &b.src_file_path,
                &b.dst_file_path,
                &b.dst_name,
            ))
        });
        edges
    }
}

fn resolve_import(
    src_file: &str,
    raw_import: &str,
    language: &str,
    file_set: &HashSet<&str>,
) -> Option<(String, f64)> {
    let raw = raw_import.trim().trim_matches('{').trim_matches('}');
    match language {
        "typescript" | "javascript" => resolve_ts_import(src_file, raw, file_set),
        "rust" => resolve_rust_import(src_file, raw, file_set),
        "python" => resolve_python_import(src_file, raw, file_set),
        "go" => resolve_go_import(raw, file_set),
        "kotlin" => resolve_jvm_import(raw, file_set, &["kt", "kts"]),
        _ => suffix_resolution(raw, file_set).map(|path| (path, 0.45)),
    }
}

fn resolve_ts_import(src_file: &str, raw: &str, file_set: &HashSet<&str>) -> Option<(String, f64)> {
    if raw.starts_with('.') {
        let base = Path::new(src_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let joined = normalize_path(base.join(raw));
        let candidates = ts_candidates(&joined);
        for candidate in candidates {
            if file_set.contains(candidate.as_str()) {
                return Some((candidate, 0.95));
            }
        }
        return None;
    }
    if let Some(stripped) = raw.strip_prefix("@/") {
        let joined = normalize_path(PathBuf::from("src").join(stripped));
        for candidate in ts_candidates(&joined) {
            if file_set.contains(candidate.as_str()) {
                return Some((candidate, 0.85));
            }
        }
    }
    suffix_resolution(raw, file_set).map(|path| (path, 0.5))
}

fn ts_candidates(path: &Path) -> Vec<String> {
    let path_string = path.to_string_lossy().replace('\\', "/");
    let has_extension = matches!(
        Path::new(&path_string)
            .extension()
            .and_then(|ext| ext.to_str()),
        Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs")
    );
    if has_extension {
        return vec![path_string];
    }
    vec![
        format!("{path_string}.ts"),
        format!("{path_string}.tsx"),
        format!("{path_string}.js"),
        format!("{path_string}.jsx"),
        format!("{path_string}/index.ts"),
        format!("{path_string}/index.tsx"),
        format!("{path_string}/index.js"),
        format!("{path_string}/index.jsx"),
    ]
}

fn resolve_rust_import(
    src_file: &str,
    raw: &str,
    file_set: &HashSet<&str>,
) -> Option<(String, f64)> {
    let cleaned = raw.split(" as ").next().unwrap_or(raw).trim();
    let mut confidence: f64 = 0.85;
    let module_path = if let Some(rest) = cleaned.strip_prefix("crate::") {
        format!("src/{}", rest.replace("::", "/"))
    } else if let Some(rest) = cleaned.strip_prefix("self::") {
        let base = Path::new(src_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        normalize_string_path(base.join(rest.replace("::", "/")))
    } else if let Some(rest) = cleaned.strip_prefix("super::") {
        let base = Path::new(src_file)
            .parent()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new(""));
        normalize_string_path(base.join(rest.replace("::", "/")))
    } else if cleaned.starts_with("std::")
        || cleaned.starts_with("core::")
        || cleaned.starts_with("alloc::")
    {
        return None;
    } else {
        confidence = 0.55;
        cleaned.replace("::", "/")
    };

    let mut module_parts: Vec<&str> = module_path
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let mut depth = 0usize;
    while !module_parts.is_empty() {
        let candidate_base = module_parts.join("/");
        let depth_confidence = if depth == 0 {
            confidence
        } else {
            (confidence - 0.15).max(0.55)
        };
        for candidate in rust_candidates(&candidate_base) {
            if file_set.contains(candidate.as_str()) {
                return Some((candidate, depth_confidence));
            }
        }
        module_parts.pop();
        depth += 1;
    }
    suffix_resolution(cleaned, file_set).map(|path| (path, 0.55))
}

fn rust_candidates(module_path: &str) -> Vec<String> {
    vec![
        format!("{module_path}.rs"),
        format!("{module_path}/mod.rs"),
        format!("crates/{module_path}.rs"),
        format!("crates/{module_path}/mod.rs"),
    ]
}

fn resolve_python_import(
    src_file: &str,
    raw: &str,
    file_set: &HashSet<&str>,
) -> Option<(String, f64)> {
    let module_path = raw.replace('.', "/");
    let mut candidates = vec![
        format!("{module_path}.py"),
        format!("{module_path}/__init__.py"),
        format!("src/{module_path}.py"),
        format!("src/{module_path}/__init__.py"),
    ];
    if raw.starts_with('.') {
        let base = Path::new(src_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let relative = normalize_string_path(base.join(module_path.trim_start_matches('/')));
        candidates.insert(0, format!("{relative}.py"));
        candidates.insert(1, format!("{relative}/__init__.py"));
    }
    candidates
        .into_iter()
        .find(|candidate| file_set.contains(candidate.as_str()))
        .map(|path| (path, 0.9))
        .or_else(|| suffix_resolution(raw, file_set).map(|path| (path, 0.5)))
}

fn resolve_go_import(raw: &str, file_set: &HashSet<&str>) -> Option<(String, f64)> {
    let parts: Vec<&str> = raw.split('/').collect();
    for skip in 0..parts.len().saturating_sub(1) {
        let suffix = parts[skip..].join("/");
        for candidate in [format!("{suffix}.go"), format!("{suffix}/mod.go")] {
            if file_set.contains(candidate.as_str()) {
                return Some((candidate, 0.85));
            }
        }
    }
    suffix_resolution(raw, file_set).map(|path| (path, 0.45))
}

fn resolve_jvm_import(
    raw: &str,
    file_set: &HashSet<&str>,
    extensions: &[&str],
) -> Option<(String, f64)> {
    let path = raw.replace('.', "/");
    for ext in extensions {
        for candidate in [
            format!("{path}.{ext}"),
            format!("src/main/kotlin/{path}.{ext}"),
        ] {
            if file_set.contains(candidate.as_str()) {
                return Some((candidate, 0.85));
            }
        }
    }
    suffix_resolution(raw, file_set).map(|path| (path, 0.5))
}

fn suffix_resolution(raw: &str, file_set: &HashSet<&str>) -> Option<String> {
    let final_segment = raw.split([':', '.', '/']).rfind(|part| !part.is_empty())?;
    let mut matches: Vec<String> = file_set
        .iter()
        .filter(|path| {
            let stem = Path::new(path)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default();
            stem == final_segment
        })
        .map(|path| (*path).to_string())
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn normalize_path(path: PathBuf) -> PathBuf {
    PathBuf::from(normalize_string_path(path))
}

fn normalize_string_path(path: PathBuf) -> String {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(part) => parts.push(part.to_string_lossy().to_string()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

/// Iterative PageRank-like module importance. Import edges flow rank toward depended-on files.
pub fn module_pagerank(
    file_paths: &[String],
    edges: &[ModuleEdge],
    iterations: usize,
    damping: f64,
) -> HashMap<String, f64> {
    if file_paths.is_empty() {
        return HashMap::new();
    }
    let n = file_paths.len() as f64;
    let mut rank: HashMap<String, f64> = file_paths
        .iter()
        .map(|path| (path.clone(), 1.0 / n))
        .collect();
    let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in edges {
        if let Some(dst) = edge.dst_file_path.as_deref() {
            outgoing
                .entry(edge.src_file_path.as_str())
                .or_default()
                .push(dst);
        }
    }

    for _ in 0..iterations.max(1) {
        let mut next: HashMap<String, f64> = file_paths
            .iter()
            .map(|path| (path.clone(), (1.0 - damping) / n))
            .collect();
        let mut dangling = 0.0;
        for file in file_paths {
            let current = rank.get(file).copied().unwrap_or(0.0);
            if let Some(targets) = outgoing.get(file.as_str()) {
                let share = current / targets.len().max(1) as f64;
                for target in targets {
                    if let Some(slot) = next.get_mut(*target) {
                        *slot += damping * share;
                    }
                }
            } else {
                dangling += current;
            }
        }
        for value in next.values_mut() {
            *value += damping * dangling / n;
        }
        rank = next;
    }
    rank
}

/// Deterministic zero-LLM symbol importance heuristic from SPEC v3.0.
pub fn rank_symbols(
    symbols: &[Symbol],
    file_paths: &[String],
    edges: &[ModuleEdge],
    task_is_test_work: bool,
) -> Vec<RankedSymbol> {
    let pagerank = module_pagerank(file_paths, edges, 20, 0.85);
    let max_pr = pagerank
        .values()
        .copied()
        .fold(0.0_f64, f64::max)
        .max(f64::EPSILON);
    let mut inbound_counts: HashMap<&str, usize> = HashMap::new();
    for edge in edges {
        if let Some(dst) = edge.dst_file_path.as_deref() {
            *inbound_counts.entry(dst).or_default() += 1;
        }
    }
    let max_inbound = inbound_counts.values().copied().max().unwrap_or(0).max(1) as f64;

    let mut ranked = symbols
        .iter()
        .cloned()
        .map(|mut symbol| {
            let inbound = inbound_counts
                .get(symbol.file_path.as_str())
                .copied()
                .unwrap_or(0);
            let normalized_inbound = inbound as f64 / max_inbound;
            let normalized_pr = pagerank.get(&symbol.file_path).copied().unwrap_or(0.0) / max_pr;
            let exported = if symbol.exported { 1.0 } else { 0.0 };
            let entrypoint_or_testedness = if is_entrypoint_path(&symbol.file_path)
                || symbol.symbol_kind == SymbolKind::Test
            {
                1.0
            } else {
                0.25
            };
            let recency_neutral = 0.5;
            let documentation = symbol
                .docstring
                .as_ref()
                .map(|doc| (doc.len() as f64 / 200.0).min(1.0))
                .unwrap_or(0.0);
            let generated_penalty = if symbol.file_path.contains("/generated/")
                || symbol.file_path.contains("/vendor/")
            {
                1.0
            } else {
                0.0
            };
            let test_penalty = if !task_is_test_work
                && (symbol.symbol_kind == SymbolKind::Test
                    || symbol.file_path.contains("/tests/")
                    || symbol.file_path.ends_with("_test.go"))
            {
                0.5
            } else {
                0.0
            };
            let importance = 0.30 * normalized_inbound
                + 0.25 * normalized_pr
                + 0.20 * exported
                + 0.10 * entrypoint_or_testedness
                + 0.10 * recency_neutral
                + 0.05 * documentation
                - 0.8 * generated_penalty
                - 0.4 * test_penalty;
            symbol.ref_count = inbound;
            symbol.importance_score = importance;
            RankedSymbol {
                symbol,
                importance,
                inbound_reference_count: inbound,
            }
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| {
        b.importance
            .partial_cmp(&a.importance)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
            .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
    });
    ranked
}

fn is_entrypoint_path(path: &str) -> bool {
    path.ends_with("src/main.rs")
        || path.ends_with("src/lib.rs")
        || path.ends_with("index.ts")
        || path.ends_with("index.js")
        || path.ends_with("main.go")
        || path.ends_with("__main__.py")
}

/// Incremental invalidation: hash changes invalidate the file itself, while all transitive
/// reverse dependents are marked affected for context planning even when their bytes did not change.
pub fn compute_invalidation(
    previous_hashes: &HashMap<String, String>,
    current_files: &[FileInventory],
    current_edges: &[ModuleEdge],
) -> InvalidationReport {
    let current_hashes: HashMap<String, String> = current_files
        .iter()
        .map(|file| (file.path.clone(), file.content_hash.clone()))
        .collect();
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut removed = Vec::new();

    for (path, hash) in &current_hashes {
        match previous_hashes.get(path) {
            None => added.push(path.clone()),
            Some(old) if old != hash => changed.push(path.clone()),
            _ => {}
        }
    }
    for path in previous_hashes.keys() {
        if !current_hashes.contains_key(path) {
            removed.push(path.clone());
        }
    }

    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in current_edges {
        if let Some(dst) = edge.dst_file_path.as_deref() {
            reverse
                .entry(dst)
                .or_default()
                .push(edge.src_file_path.as_str());
        }
    }

    let mut affected = HashSet::new();
    let mut queue = VecDeque::new();
    for path in added.iter().chain(changed.iter()).chain(removed.iter()) {
        queue.push_back(path.as_str());
    }
    while let Some(path) = queue.pop_front() {
        if let Some(dependents) = reverse.get(path) {
            for dependent in dependents {
                if affected.insert((*dependent).to_string()) {
                    queue.push_back(*dependent);
                }
            }
        }
    }
    for directly_changed in added.iter().chain(changed.iter()).chain(removed.iter()) {
        affected.remove(directly_changed);
    }

    let mut report = InvalidationReport {
        added_files: added,
        changed_files: changed,
        removed_files: removed,
        affected_files: affected.into_iter().collect(),
    };
    report.added_files.sort();
    report.changed_files.sort();
    report.removed_files.sort();
    report.affected_files.sort();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SymbolKind;

    fn file(path: &str, hash: &str) -> FileInventory {
        FileInventory {
            path: path.to_string(),
            language: Some("rust".to_string()),
            size_bytes: 1,
            content_hash: hash.to_string(),
            is_generated: false,
            is_vendored: false,
            is_binary: false,
            package_path: None,
        }
    }

    #[test]
    fn resolves_rust_imports_and_ranks_reverse_dependencies() {
        let files = vec![file("src/lib.rs", "a"), file("src/util.rs", "b")];
        let imports = vec![ImportRef {
            file_path: "src/lib.rs".to_string(),
            raw_import: "crate::util::helper".to_string(),
            line: 1,
        }];
        let edges = ModuleGraphBuilder::new().build_edges(&files, &imports);
        assert_eq!(edges[0].dst_file_path.as_deref(), Some("src/util.rs"));
        let ranks = module_pagerank(
            &files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(),
            &edges,
            10,
            0.85,
        );
        assert!(ranks["src/util.rs"] > ranks["src/lib.rs"]);
    }

    #[test]
    fn invalidates_reverse_dependents_transitively() {
        let files = vec![
            file("src/a.rs", "new"),
            file("src/b.rs", "b"),
            file("src/c.rs", "c"),
        ];
        let previous = HashMap::from([
            ("src/a.rs".to_string(), "old".to_string()),
            ("src/b.rs".to_string(), "b".to_string()),
            ("src/c.rs".to_string(), "c".to_string()),
        ]);
        let edges = vec![
            ModuleEdge {
                edge_kind: "IMPORTS".into(),
                src_file_path: "src/b.rs".into(),
                dst_file_path: Some("src/a.rs".into()),
                dst_name: "a".into(),
                confidence: 1.0,
                evidence_json: serde_json::json!({}),
            },
            ModuleEdge {
                edge_kind: "IMPORTS".into(),
                src_file_path: "src/c.rs".into(),
                dst_file_path: Some("src/b.rs".into()),
                dst_name: "b".into(),
                confidence: 1.0,
                evidence_json: serde_json::json!({}),
            },
        ];
        let report = compute_invalidation(&previous, &files, &edges);
        assert_eq!(report.changed_files, vec!["src/a.rs"]);
        assert_eq!(report.affected_files, vec!["src/b.rs", "src/c.rs"]);
    }

    #[test]
    fn exported_symbols_receive_positive_importance() {
        let symbol = Symbol {
            file_path: "src/lib.rs".into(),
            symbol_kind: SymbolKind::Function,
            name: "public_api".into(),
            qualified_name: "src::lib::public_api".into(),
            start_line: 1,
            end_line: 3,
            signature: "pub fn public_api()".into(),
            docstring: Some("Useful documentation".into()),
            exported: true,
            ref_count: 0,
            importance_score: 0.0,
            def_hash: "x".into(),
        };
        let ranked = rank_symbols(&[symbol], &["src/lib.rs".to_string()], &[], false);
        assert!(ranked[0].importance > 0.3);
    }
}
