use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use globset::{Glob, GlobSetBuilder};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};

use crate::error::{IndexError, IndexResult};
use crate::indexer::IndexSnapshot;
use crate::llm_wiki::LlmWikiManager;
use crate::store::{IndexRepository, WikiPageInput, WikiSourceInput};
use crate::types::{FileInventory, ModuleEdge, Recipe, Symbol};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiConfig {
    pub version: u32,
    #[serde(default = "default_effort")]
    pub effort: String,
    #[serde(default)]
    pub repo_notes: Vec<String>,
    #[serde(default)]
    pub pages: Vec<WikiPageConfig>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

fn default_effort() -> String {
    "medium".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiPageConfig {
    pub key: String,
    pub title: String,
    pub purpose: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiPagePlan {
    pub page_key: String,
    pub title: String,
    pub purpose: String,
    pub parent_page_key: Option<String>,
    pub paths: Vec<String>,
}

/// Parser/validator for `<repo>/.opensui/wiki.json`, the versioned steering config for L4 living wiki generation.
pub struct WikiSteeringConfig;

impl WikiSteeringConfig {
    pub fn load(repo_root: impl AsRef<Path>) -> IndexResult<Option<WikiConfig>> {
        let path = repo_root.as_ref().join(".opensui/wiki.json");
        if !path.is_file() {
            return Ok(None);
        }
        let config: WikiConfig = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        Self::validate(&config)?;
        Ok(Some(config))
    }

    pub fn load_or_default(repo_root: impl AsRef<Path>) -> IndexResult<WikiConfig> {
        Ok(Self::load(repo_root)?.unwrap_or_else(|| WikiConfig {
            version: 1,
            effort: default_effort(),
            repo_notes: Vec::new(),
            pages: Vec::new(),
            exclude: vec![
                "target/**".to_string(),
                "node_modules/**".to_string(),
                "dist/**".to_string(),
            ],
        }))
    }

    pub fn validate(config: &WikiConfig) -> IndexResult<()> {
        if config.version != 1 {
            return Err(IndexError::InvalidInput(format!(
                "unsupported .opensui/wiki.json version {}",
                config.version
            )));
        }
        let mut keys = HashSet::new();
        for page in &config.pages {
            if page.key.trim().is_empty()
                || page.title.trim().is_empty()
                || page.purpose.trim().is_empty()
            {
                return Err(IndexError::InvalidInput(
                    "wiki pages require non-empty key, title, and purpose".to_string(),
                ));
            }
            if !keys.insert(page.key.clone()) {
                return Err(IndexError::InvalidInput(format!(
                    "duplicate wiki page key {}",
                    page.key
                )));
            }
        }
        for page in &config.pages {
            if let Some(parent) = &page.parent {
                if parent == &page.key {
                    return Err(IndexError::InvalidInput(format!(
                        "wiki page {} cannot be its own parent",
                        page.key
                    )));
                }
                if !keys.contains(parent) {
                    return Err(IndexError::InvalidInput(format!(
                        "wiki page {} references missing parent {parent}",
                        page.key
                    )));
                }
            }
        }

        let parents: std::collections::HashMap<&str, Option<&str>> = config
            .pages
            .iter()
            .map(|page| (page.key.as_str(), page.parent.as_deref()))
            .collect();
        for key in parents.keys() {
            let mut seen = HashSet::new();
            let mut cursor = Some(*key);
            while let Some(current) = cursor {
                if !seen.insert(current) {
                    return Err(IndexError::InvalidInput(format!(
                        "wiki page parent cycle involving {current}"
                    )));
                }
                cursor = parents.get(current).copied().flatten();
            }
        }
        Ok(())
    }
}

/// Plans wiki page clusters. Explicit config pages take precedence; otherwise deterministic
/// directory/package clusters provide a zero-LLM baseline that later LLM writers can fill.
pub struct WikiPlanner;

impl WikiPlanner {
    pub fn plan(
        config: Option<&WikiConfig>,
        files: &[FileInventory],
    ) -> IndexResult<Vec<WikiPagePlan>> {
        if let Some(config) = config {
            if !config.pages.is_empty() {
                return Ok(config
                    .pages
                    .iter()
                    .map(|page| WikiPagePlan {
                        page_key: page.key.clone(),
                        title: page.title.clone(),
                        purpose: page.purpose.clone(),
                        parent_page_key: page.parent.clone(),
                        paths: page.paths.clone(),
                    })
                    .collect());
            }
        }

        let exclude_set = build_globset(config.map(|c| c.exclude.as_slice()).unwrap_or(&[]));
        let mut clusters: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for file in files {
            if file.is_generated || file.is_vendored || file.is_binary {
                continue;
            }
            if file.path.starts_with(".opensui/wiki/") {
                continue;
            }
            if let Some(set) = &exclude_set {
                if set.is_match(&file.path) {
                    continue;
                }
            }
            let cluster = cluster_key(&file.path);
            clusters.entry(cluster).or_default().push(file.path.clone());
        }

        let mut plans = Vec::new();
        plans.push(WikiPagePlan {
            page_key: "architecture-overview".to_string(),
            title: "Architecture Overview".to_string(),
            purpose: "Explain the repository's module boundaries, data flow, and highest-importance symbols for new engineers.".to_string(),
            parent_page_key: None,
            paths: clusters.keys().cloned().collect(),
        });

        for (cluster, mut paths) in clusters {
            if paths.len() < 2 && cluster != "src" {
                continue;
            }
            paths.sort();
            paths.truncate(80);
            let key = format!("module-{}", slugify(&cluster));
            plans.push(WikiPagePlan {
                page_key: key,
                title: humanize_cluster(&cluster),
                purpose: format!("Document responsibilities, public APIs, invariants, and verification recipes for `{cluster}`."),
                parent_page_key: Some("architecture-overview".to_string()),
                paths,
            });
            if plans.len() >= 13 {
                break;
            }
        }
        Ok(plans)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedWikiPage {
    pub page_id: String,
    pub page_key: String,
    pub title: String,
    pub source_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WikiGenerationReport {
    pub page_count: usize,
    pub pages: Vec<GeneratedWikiPage>,
    pub preserved_llm_page_count: usize,
    pub stale_llm_page_count: usize,
}

struct PageEvidence<'a> {
    files: Vec<&'a FileInventory>,
    symbols: Vec<&'a Symbol>,
    edges: Vec<&'a ModuleEdge>,
    recipes: Vec<&'a Recipe>,
}

/// Deterministic zero-LLM living-wiki writer. It never invents architecture prose: every
/// module claim is derived from indexed files, symbols, import edges, recipes, and exact
/// path:line citations already present in the redacted L0-L2 snapshot.
#[derive(Debug, Clone)]
pub struct WikiGenerator {
    max_symbols_per_page: usize,
    max_edges_per_page: usize,
    max_files_per_page: usize,
}

impl Default for WikiGenerator {
    fn default() -> Self {
        Self {
            max_symbols_per_page: 10,
            max_edges_per_page: 14,
            max_files_per_page: 120,
        }
    }
}

impl WikiGenerator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(
        mut self,
        max_symbols_per_page: usize,
        max_edges_per_page: usize,
        max_files_per_page: usize,
    ) -> Self {
        self.max_symbols_per_page = max_symbols_per_page.max(1);
        self.max_edges_per_page = max_edges_per_page.max(1);
        self.max_files_per_page = max_files_per_page.max(1);
        self
    }

    /// Generate and persist all planned Layer 1 `CODE_MAP` wiki pages in parent-first order.
    /// Existing Layer 2 `LLM_COMPILED` pages are preserved untouched, and their `stale` flags
    /// are refreshed zero-LLM against the current repository state.
    pub async fn generate_and_persist(
        &self,
        repository: &IndexRepository,
        repo_index_id: &str,
        repo_root: impl AsRef<Path>,
        snapshot: &IndexSnapshot,
        redaction: &RedactionRegistry,
    ) -> IndexResult<WikiGenerationReport> {
        let repo_root = repo_root.as_ref();
        let manager = LlmWikiManager::new();
        // Sync manual/LLM edits from `.opensui/wiki/` before collecting Layer 2 keys or
        // running zero-LLM stale detection so Layer 1 refreshes never clobber disk edits.
        let _ = manager
            .sync_from_disk(
                repository,
                repo_index_id,
                repo_root,
                &snapshot.scan.head_sha,
                redaction,
            )
            .await?;
        let config = WikiSteeringConfig::load_or_default(repo_root)?;
        let plans = order_plans(WikiPlanner::plan(Some(&config), &snapshot.scan.files)?)?;
        let llm_keys = repository.list_llm_page_keys(repo_index_id).await?;
        let mut pages = Vec::with_capacity(plans.len());
        let mut page_keys = Vec::with_capacity(plans.len());
        let mut preserved_llm_page_count = 0usize;

        for plan in &plans {
            if llm_keys.contains(&plan.page_key) {
                preserved_llm_page_count += 1;
                continue;
            }
            let input = self.render_page(repo_index_id, &config, plan, snapshot, redaction);
            let source_count = input.sources.len();
            let title = input.title.clone();
            let page_id = repository.upsert_wiki_page(repo_index_id, &input).await?;
            page_keys.push(plan.page_key.clone());
            pages.push(GeneratedWikiPage {
                page_id,
                page_key: plan.page_key.clone(),
                title,
                source_count,
            });
        }
        repository
            .clear_wiki_stale_flags(repo_index_id, &page_keys)
            .await?;

        let stale_report = manager
            .refresh_llm_stale_flags(
                repository,
                repo_index_id,
                repo_root,
                &snapshot.scan.head_sha,
                redaction,
            )
            .await?;

        Ok(WikiGenerationReport {
            page_count: pages.len(),
            pages,
            preserved_llm_page_count,
            stale_llm_page_count: stale_report.stale_llm_pages,
        })
    }

    fn render_page(
        &self,
        repo_index_id: &str,
        config: &WikiConfig,
        plan: &WikiPagePlan,
        snapshot: &IndexSnapshot,
        redaction: &RedactionRegistry,
    ) -> WikiPageInput {
        let evidence = self.gather_evidence(plan, snapshot);
        let mermaid = build_mermaid(plan, &evidence, self.max_edges_per_page);
        let sources = build_sources(repo_index_id, &evidence, self.max_symbols_per_page);
        let body = render_markdown(
            config,
            plan,
            snapshot,
            &evidence,
            &mermaid,
            &sources,
            RenderBudget {
                max_symbols: self.max_symbols_per_page,
                max_edges: self.max_edges_per_page,
            },
        );
        WikiPageInput {
            page_key: redaction.redact_text(&plan.page_key),
            title: redaction.redact_text(&plan.title),
            purpose: redaction.redact_text(&plan.purpose),
            parent_page_key: plan
                .parent_page_key
                .as_deref()
                .map(|parent| redaction.redact_text(parent)),
            body_md: redaction.redact_text(&body),
            diagram_mermaid: Some(redaction.redact_text(&mermaid)),
            generated_by: "heuristic-zero-llm".to_string(),
            source_head_sha: snapshot.scan.head_sha.clone(),
            sources: sources
                .into_iter()
                .map(|mut source| {
                    source.file_path = redaction.redact_text(&source.file_path);
                    source.citation_note = source
                        .citation_note
                        .map(|note| redaction.redact_text(&note));
                    source
                })
                .collect(),
        }
    }

    fn gather_evidence<'a>(
        &self,
        plan: &WikiPagePlan,
        snapshot: &'a IndexSnapshot,
    ) -> PageEvidence<'a> {
        let files = resolve_plan_files(plan, &snapshot.scan.files, self.max_files_per_page);
        let file_set: HashSet<&str> = files.iter().map(|file| file.path.as_str()).collect();
        let is_overview = plan.parent_page_key.is_none();

        let mut symbols: Vec<&Symbol> = snapshot
            .symbols
            .iter()
            .filter(|symbol| file_set.contains(symbol.file_path.as_str()))
            .collect();
        symbols.sort_by(|a, b| {
            b.importance_score
                .partial_cmp(&a.importance_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    (&a.file_path, a.start_line, &a.name).cmp(&(
                        &b.file_path,
                        b.start_line,
                        &b.name,
                    ))
                })
        });
        symbols.truncate(self.max_symbols_per_page);

        let mut edges: Vec<&ModuleEdge> = snapshot
            .edges
            .iter()
            .filter(|edge| {
                file_set.contains(edge.src_file_path.as_str())
                    || edge
                        .dst_file_path
                        .as_deref()
                        .map(|path| file_set.contains(path))
                        .unwrap_or(false)
            })
            .collect();
        edges.sort_by(|a, b| {
            (&a.src_file_path, &a.dst_file_path, &a.dst_name).cmp(&(
                &b.src_file_path,
                &b.dst_file_path,
                &b.dst_name,
            ))
        });
        edges.truncate(self.max_edges_per_page);

        let mut recipes: Vec<&Recipe> = snapshot
            .recipes
            .iter()
            .filter(|recipe| is_overview || file_set.contains(recipe.source_file.as_str()))
            .collect();
        recipes.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| (&a.kind.as_str(), &a.label).cmp(&(&b.kind.as_str(), &b.label)))
        });
        recipes.truncate(8);

        PageEvidence {
            files,
            symbols,
            edges,
            recipes,
        }
    }
}

fn order_plans(plans: Vec<WikiPagePlan>) -> IndexResult<Vec<WikiPagePlan>> {
    let mut by_key = HashMap::new();
    for plan in &plans {
        if by_key.insert(plan.page_key.clone(), plan.clone()).is_some() {
            return Err(IndexError::InvalidInput(format!(
                "duplicate wiki page key {}",
                plan.page_key
            )));
        }
    }

    let mut emitted = HashSet::new();
    let mut out = Vec::with_capacity(plans.len());
    for plan in plans {
        let mut chain = vec![plan.clone()];
        let mut cursor = plan.parent_page_key.clone();
        while let Some(parent_key) = cursor {
            if emitted.contains(&parent_key) {
                break;
            }
            let Some(parent) = by_key.get(&parent_key).cloned() else {
                return Err(IndexError::InvalidInput(format!(
                    "wiki page {} references missing parent {parent_key}",
                    plan.page_key
                )));
            };
            if chain.iter().any(|item| item.page_key == parent.page_key) {
                return Err(IndexError::InvalidInput(format!(
                    "wiki page parent cycle involving {}",
                    parent.page_key
                )));
            }
            cursor = parent.parent_page_key.clone();
            chain.push(parent);
        }
        for item in chain.into_iter().rev() {
            if emitted.insert(item.page_key.clone()) {
                out.push(item);
            }
        }
    }
    Ok(out)
}

fn resolve_plan_files<'a>(
    plan: &WikiPagePlan,
    files: &'a [FileInventory],
    max_files: usize,
) -> Vec<&'a FileInventory> {
    let mut selected: BTreeMap<&str, &FileInventory> = BTreeMap::new();
    for selector in &plan.paths {
        let selector = selector.trim().trim_end_matches('/');
        if selector.is_empty() {
            continue;
        }
        let glob = if selector.contains(['*', '?', '[']) {
            Glob::new(selector).ok().map(|glob| glob.compile_matcher())
        } else {
            None
        };
        for file in files {
            if file.is_generated || file.is_vendored || file.is_binary {
                continue;
            }
            let exact = file.path == selector;
            let prefix = if selector == "root" {
                !file.path.contains('/')
            } else {
                file.path.starts_with(&format!("{selector}/"))
            };
            let glob_match = glob
                .as_ref()
                .map(|glob| glob.is_match(&file.path))
                .unwrap_or(false);
            if exact || prefix || glob_match {
                selected.insert(file.path.as_str(), file);
                if selected.len() >= max_files {
                    return selected.into_values().collect();
                }
            }
        }
    }
    selected.into_values().collect()
}

fn build_sources(
    repo_index_id: &str,
    evidence: &PageEvidence<'_>,
    max_symbols: usize,
) -> Vec<WikiSourceInput> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for symbol in evidence.symbols.iter().take(max_symbols) {
        let key = (symbol.file_path.clone(), symbol.start_line);
        if !seen.insert(key) {
            continue;
        }
        out.push(WikiSourceInput {
            file_path: symbol.file_path.clone(),
            symbol_id: Some(symbol.stable_id(repo_index_id)),
            start_line: symbol.start_line,
            end_line: Some(symbol.end_line.max(symbol.start_line)),
            citation_note: Some(format!(
                "{} `{}` definition",
                symbol.symbol_kind.as_str(),
                symbol.name
            )),
        });
    }

    for file in evidence.files.iter().take(4) {
        let key = (file.path.clone(), 1usize);
        if out.len() >= max_symbols + 2 || !seen.insert(key) {
            continue;
        }
        out.push(WikiSourceInput {
            file_path: file.path.clone(),
            symbol_id: None,
            start_line: 1,
            end_line: None,
            citation_note: Some("indexed file inventory evidence".to_string()),
        });
    }
    out
}

struct RenderBudget {
    max_symbols: usize,
    max_edges: usize,
}

fn render_markdown(
    config: &WikiConfig,
    plan: &WikiPagePlan,
    snapshot: &IndexSnapshot,
    evidence: &PageEvidence<'_>,
    mermaid: &str,
    sources: &[WikiSourceInput],
    budget: RenderBudget,
) -> String {
    let mut body = String::new();
    body.push_str(&format!("# {}\n\n", plan.title));
    body.push_str(&format!("> {}\n\n", plan.purpose));
    body.push_str(&format!(
        "Generated deterministically from redacted index data at `{}`. No LLM inference or ungrounded repository prose was used.\n\n",
        snapshot.scan.head_sha
    ));

    body.push_str("## Grounded orientation\n\n");
    let languages: BTreeMap<String, usize> = evidence
        .files
        .iter()
        .filter_map(|file| file.language.clone().map(|language| (language, 1usize)))
        .fold(BTreeMap::new(), |mut acc, (language, count)| {
            *acc.entry(language).or_insert(0) += count;
            acc
        });
    let language_text = if languages.is_empty() {
        "no classified languages".to_string()
    } else {
        languages
            .iter()
            .map(|(language, count)| format!("{language}: {count}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let exported_count = evidence
        .symbols
        .iter()
        .filter(|symbol| symbol.exported)
        .count();
    body.push_str(&format!(
        "- Indexed scope: {} files ({}).\n",
        evidence.files.len(),
        language_text
    ));
    body.push_str(&format!(
        "- Symbol evidence: {} shown ({} exported) from the highest-importance indexed symbols.\n",
        evidence.symbols.len().min(budget.max_symbols),
        exported_count
    ));
    body.push_str(&format!(
        "- Dependency evidence: {} import/config edges shown; verification evidence: {} recipes.\n",
        evidence.edges.len().min(budget.max_edges),
        evidence.recipes.len()
    ));
    for note in &config.repo_notes {
        body.push_str(&format!("- Repository note: {}\n", md_escape(note)));
    }
    body.push('\n');

    body.push_str("## Architecture flow\n\n```mermaid\n");
    body.push_str(mermaid);
    body.push_str("\n```\n\n");

    body.push_str("## Key symbols and exact citations\n\n");
    if evidence.symbols.is_empty() {
        body.push_str("No indexable symbols were found inside this page's file scope.\n\n");
    } else {
        body.push_str("| Symbol | Kind | Evidence | Exact citation |\n");
        body.push_str("| --- | --- | --- | --- |\n");
        for symbol in &evidence.symbols {
            let mut facts = Vec::new();
            if symbol.exported {
                facts.push("exported API".to_string());
            }
            facts.push(format!("{} inbound refs", symbol.ref_count));
            facts.push(format!("importance {:.2}", symbol.importance_score));
            body.push_str(&format!(
                "| `{}` | {} | {} | `{}` |\n",
                md_escape(&symbol.name),
                symbol.symbol_kind.as_str(),
                md_escape(&facts.join(", ")),
                line_citation(&symbol.file_path, symbol.start_line, Some(symbol.end_line))
            ));
        }
        body.push('\n');
    }

    body.push_str("## Dependency evidence\n\n");
    if evidence.edges.is_empty() {
        body.push_str("No resolved dependency edges were found inside this page scope.\n\n");
    } else {
        for edge in &evidence.edges {
            let destination = edge
                .dst_file_path
                .as_deref()
                .unwrap_or(edge.dst_name.as_str());
            body.push_str(&format!(
                "- `{}` {} `{}` (confidence {:.2}).\n",
                edge.src_file_path,
                edge.edge_kind.to_ascii_lowercase(),
                destination,
                edge.confidence
            ));
        }
        body.push('\n');
    }

    body.push_str("## Verification recipes\n\n");
    if evidence.recipes.is_empty() {
        body.push_str("No build/test recipe was detected for this exact page scope. Use the repository overview page for global recipes.\n\n");
    } else {
        for recipe in &evidence.recipes {
            body.push_str(&format!(
                "- **{}** `{}` from `{}` — detected in `{}`{}.\n",
                recipe.kind.as_str(),
                recipe.command,
                recipe.working_dir,
                recipe.source_file,
                if recipe.required { " (required)" } else { "" }
            ));
        }
        body.push('\n');
    }

    body.push_str("## Source citation index\n\n");
    if sources.is_empty() {
        body.push_str("No exact source citations were available for this page.\n");
    } else {
        for source in sources {
            body.push_str(&format!(
                "- `{}` — {}\n",
                line_citation(&source.file_path, source.start_line, source.end_line),
                source
                    .citation_note
                    .as_deref()
                    .unwrap_or("indexed source evidence")
            ));
        }
    }
    body
}

fn build_mermaid(plan: &WikiPagePlan, evidence: &PageEvidence<'_>, max_edges: usize) -> String {
    let overview = plan.parent_page_key.is_none();
    let mut lines = vec!["flowchart TD".to_string()];
    let mut node_ids: BTreeMap<String, String> = BTreeMap::new();
    let mut edge_count = 0usize;

    for edge in &evidence.edges {
        if edge_count >= max_edges {
            break;
        }
        let src = mermaid_scope_label(&edge.src_file_path, overview);
        let dst = edge
            .dst_file_path
            .as_deref()
            .map(|path| mermaid_scope_label(path, overview))
            .unwrap_or_else(|| edge.dst_name.clone());
        if src == dst {
            continue;
        }
        let src_id = mermaid_node_id(&mut node_ids, &src);
        let dst_id = mermaid_node_id(&mut node_ids, &dst);
        lines.push(format!(
            "  {src_id} -->|{}| {dst_id}",
            mermaid_escape(&edge.edge_kind.to_ascii_lowercase())
        ));
        edge_count += 1;
    }

    if edge_count == 0 {
        let page_id = mermaid_node_id(&mut node_ids, &plan.title);
        for file in evidence.files.iter().take(6) {
            let file_id = mermaid_node_id(&mut node_ids, &file.path);
            lines.push(format!("  {page_id} --> {file_id}"));
        }
    }

    let mut definitions: BTreeMap<String, String> = BTreeMap::new();
    for (label, id) in &node_ids {
        definitions.insert(id.clone(), format!("  {id}[\"{}\"]", mermaid_escape(label)));
    }
    let mut out = vec![lines[0].clone()];
    out.extend(definitions.into_values());
    out.extend(lines.into_iter().skip(1));
    if node_ids.is_empty() {
        out.push("  empty[\"No indexed files in scope\"]".to_string());
    }
    out.join("\n")
}

fn mermaid_scope_label(path: &str, overview: bool) -> String {
    if overview {
        cluster_key(path)
    } else {
        path.to_string()
    }
}

fn mermaid_node_id(node_ids: &mut BTreeMap<String, String>, label: &str) -> String {
    if let Some(id) = node_ids.get(label) {
        return id.clone();
    }
    let id = format!("n{}", node_ids.len());
    node_ids.insert(label.to_string(), id.clone());
    id
}

fn mermaid_escape(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '"' | '[' | ']' | '{' | '}' | '|' | ';' | '\n' | '\r' => ' ',
            other => other,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn line_citation(path: &str, start_line: usize, end_line: Option<usize>) -> String {
    match end_line {
        Some(end) if end > start_line => format!("{path}:{start_line}-{end}"),
        _ => format!("{path}:{start_line}"),
    }
}

fn md_escape(value: &str) -> String {
    value.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn build_globset(patterns: &[String]) -> Option<globset::GlobSet> {
    let mut builder = GlobSetBuilder::new();
    let mut valid = 0usize;
    for pattern in patterns {
        if let Ok(glob) = Glob::new(pattern) {
            builder.add(glob);
            valid += 1;
        }
    }
    if valid == 0 {
        None
    } else {
        builder.build().ok()
    }
}

fn cluster_key(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.first() == Some(&"crates") && parts.len() >= 2 {
        format!("crates/{}", parts[1])
    } else if parts.first() == Some(&"apps") && parts.len() >= 2 {
        format!("apps/{}", parts[1])
    } else if parts.first() == Some(&"src") {
        "src".to_string()
    } else if parts.len() >= 2 {
        parts[0].to_string()
    } else {
        "root".to_string()
    }
}

fn slugify(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .replace("--", "-")
}

fn humanize_cluster(value: &str) -> String {
    value
        .split(['/', '-', '_'])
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loads_and_validates_explicit_wiki_steering_config() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".opensui")).unwrap();
        fs::write(
            temp.path().join(".opensui/wiki.json"),
            r#"{
              "version": 1,
              "effort": "medium",
              "repo_notes": ["Rust control plane"],
              "pages": [{
                "key": "architecture-overview",
                "title": "Architecture Overview",
                "purpose": "Explain planes",
                "parent": null,
                "paths": ["crates/**"]
              }],
              "exclude": ["target/**"]
            }"#,
        )
        .unwrap();
        let config = WikiSteeringConfig::load(temp.path()).unwrap().unwrap();
        assert_eq!(config.pages.len(), 1);
        let plans = WikiPlanner::plan(Some(&config), &[]).unwrap();
        assert_eq!(plans[0].page_key, "architecture-overview");
    }

    #[test]
    fn auto_clusters_crate_modules_without_llm() {
        let files = vec![
            FileInventory {
                path: "crates/opensui-db/src/lib.rs".into(),
                language: Some("rust".into()),
                size_bytes: 1,
                content_hash: "a".into(),
                is_generated: false,
                is_vendored: false,
                is_binary: false,
                package_path: None,
            },
            FileInventory {
                path: "crates/opensui-db/src/pool.rs".into(),
                language: Some("rust".into()),
                size_bytes: 1,
                content_hash: "b".into(),
                is_generated: false,
                is_vendored: false,
                is_binary: false,
                package_path: None,
            },
        ];
        let plans = WikiPlanner::plan(None, &files).unwrap();
        assert!(plans
            .iter()
            .any(|p| p.page_key == "module-crates-opensui-db"));
    }
}
