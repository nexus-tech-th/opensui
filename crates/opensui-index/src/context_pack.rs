use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::llm_wiki::{WikiCategory, WikiLayer};
use crate::store::WikiPageSummary;
use crate::types::{ModuleEdge, Recipe, Symbol};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextRole {
    Orchestrator,
    Implementation,
    Review,
    Research,
    Verification,
    Routine,
}

impl ContextRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Implementation => "implementation",
            Self::Review => "review",
            Self::Research => "research",
            Self::Verification => "verification",
            Self::Routine => "routine",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextCitation {
    pub text: String,
    pub path: Option<String>,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub source_kind: String,
}

impl ContextCitation {
    pub fn new(text: impl Into<String>, source_kind: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            path: None,
            start_line: None,
            end_line: None,
            source_kind: source_kind.into(),
        }
    }

    pub fn with_path(
        text: impl Into<String>,
        path: impl Into<String>,
        start_line: usize,
        end_line: usize,
        source_kind: impl Into<String>,
    ) -> Self {
        Self {
            text: text.into(),
            path: Some(path.into()),
            start_line: Some(start_line),
            end_line: Some(end_line),
            source_kind: source_kind.into(),
        }
    }

    pub fn citation_label(&self) -> String {
        match (&self.path, self.start_line) {
            (Some(path), Some(start)) => match self.end_line {
                Some(end) if end != start => format!("{path}:{start}-{end}"),
                _ => format!("{path}:{start}"),
            },
            (Some(path), None) => path.clone(),
            _ => self.source_kind.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedRecipe {
    pub recipe: Recipe,
    pub last_verified_at: Option<String>,
    pub last_exit_code: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ContextPackInput {
    pub mission_title: String,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub repo_name: String,
    pub repo_index_id: Option<String>,
    pub head_sha: String,
    pub index_version: u64,
    pub role: ContextRole,
    pub token_budget: usize,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub forbidden_actions: Vec<String>,
    pub architecture_notes: Vec<ContextCitation>,
    pub target_symbols: Vec<Symbol>,
    pub dependency_edges: Vec<ModuleEdge>,
    pub recipes: Vec<VerifiedRecipe>,
    pub directives_and_memory: Vec<ContextCitation>,
    pub prior_failures: Vec<ContextCitation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetAllocation {
    pub constraints_acceptance: usize,
    pub architecture_wiki: usize,
    pub target_files_symbols: usize,
    pub dependency_map: usize,
    pub recipes: usize,
    pub directives_memory: usize,
    pub prior_failures: usize,
}

impl BudgetAllocation {
    pub fn exact_shares(token_budget: usize) -> Self {
        let constraints_acceptance = token_budget * 15 / 100;
        let architecture_wiki = token_budget * 20 / 100;
        let mut target_files_symbols = token_budget * 35 / 100;
        let dependency_map = token_budget * 10 / 100;
        let recipes = token_budget * 10 / 100;
        let directives_memory = token_budget * 5 / 100;
        let prior_failures = token_budget * 5 / 100;
        let allocated = constraints_acceptance
            + architecture_wiki
            + target_files_symbols
            + dependency_map
            + recipes
            + directives_memory
            + prior_failures;
        // Integer floors can leave a few tokens; target files/symbols always receive remainder.
        target_files_symbols += token_budget.saturating_sub(allocated);
        Self {
            constraints_acceptance,
            architecture_wiki,
            target_files_symbols,
            dependency_map,
            recipes,
            directives_memory,
            prior_failures,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContextPack {
    pub id: String,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub repo_index_id: Option<String>,
    pub role: ContextRole,
    pub token_budget: usize,
    pub rendered_md: String,
    pub included_sources: Vec<String>,
    pub content_hash: String,
    pub allocation: BudgetAllocation,
    pub created_at: String,
}

/// Deterministic immutable Context Pack renderer. The renderer is pure and zero-LLM:
/// same input -> same pack id/markdown/content hash. Critical constraints are never dropped;
/// empty-section budget is reallocated to target files/symbols as required by the SPEC.
#[derive(Debug, Default, Clone, Copy)]
pub struct ContextPackBuilder;

impl ContextPackBuilder {
    pub fn new() -> Self {
        Self
    }

    pub fn build(&self, input: ContextPackInput) -> ContextPack {
        let mut allocation = BudgetAllocation::exact_shares(input.token_budget);
        let mut architecture_budget = allocation.architecture_wiki;
        let mut dependency_budget = allocation.dependency_map;
        let mut recipes_budget = allocation.recipes;
        let mut directives_budget = allocation.directives_memory;
        let mut failures_budget = allocation.prior_failures;

        if input.architecture_notes.is_empty() {
            allocation.target_files_symbols += architecture_budget;
            allocation.architecture_wiki = 0;
            architecture_budget = 0;
        }
        if input.dependency_edges.is_empty() {
            allocation.target_files_symbols += dependency_budget;
            allocation.dependency_map = 0;
            dependency_budget = 0;
        }
        if input.recipes.is_empty() {
            allocation.target_files_symbols += recipes_budget;
            allocation.recipes = 0;
            recipes_budget = 0;
        }
        if input.directives_and_memory.is_empty() {
            allocation.target_files_symbols += directives_budget;
            allocation.directives_memory = 0;
            directives_budget = 0;
        }
        if input.prior_failures.is_empty() {
            allocation.target_files_symbols += failures_budget;
            allocation.prior_failures = 0;
            failures_budget = 0;
        }

        let critical_lines = critical_lines(&input);
        let architecture_lines = citation_lines(&input.architecture_notes);
        let target_lines = target_symbol_lines(&input.target_symbols);
        let dependency_lines = dependency_lines(&input.dependency_edges);
        let (required_recipe_lines, optional_recipe_lines) = partition_recipe_lines(&input.recipes);
        let directive_lines = citation_lines(&input.directives_and_memory);
        let failure_lines = citation_lines(&input.prior_failures);

        // Constraints/acceptance criteria, required verification recipes, and prior failure
        // fingerprints are safety-critical. If their content exceeds the nominal slice, first
        // sacrifice wiki prose budget and then target-file budget rather than dropping them.
        let mut protected_overflow =
            protected_overflow(&critical_lines, allocation.constraints_acceptance)
                + protected_overflow(&required_recipe_lines, recipes_budget)
                + protected_overflow(&failure_lines, failures_budget);
        if protected_overflow > 0 {
            let from_architecture = architecture_budget.min(protected_overflow);
            architecture_budget -= from_architecture;
            allocation.architecture_wiki = allocation
                .architecture_wiki
                .saturating_sub(from_architecture);
            protected_overflow -= from_architecture;

            let from_targets = allocation.target_files_symbols.min(protected_overflow);
            allocation.target_files_symbols -= from_targets;
        }

        let architecture = fit_lines(&architecture_lines, architecture_budget);
        let targets = fit_lines(&target_lines, allocation.target_files_symbols);
        let dependencies = fit_lines(&dependency_lines, dependency_budget);
        let recipes = fit_lines_with_protected(
            &required_recipe_lines,
            &optional_recipe_lines,
            recipes_budget,
        );
        let directives = fit_lines(&directive_lines, directives_budget);
        let failures = fit_lines_with_protected(&failure_lines, &[], failures_budget);

        let pack_id = stable_pack_id(&input);
        let mut rendered = String::new();
        rendered.push_str(&format!("# OpenSUI Context Pack {pack_id}\n"));
        rendered.push_str(&format!("Mission: {}\n", input.mission_title));
        rendered.push_str(&format!(
            "Repo: {} @ {} (index v{}, role: {}, token budget: {})\n\n",
            input.repo_name,
            input.head_sha,
            input.index_version,
            input.role.as_str(),
            input.token_budget
        ));

        push_section(
            &mut rendered,
            "1. Mission Constraints, Acceptance Criteria, and Forbidden Actions",
            &critical_lines.join("\n"),
        );
        push_section(
            &mut rendered,
            "2. Relevant Architecture / Wiki Summary",
            &architecture,
        );
        push_section(&mut rendered, "3. Target Files and Symbols", &targets);
        push_section(&mut rendered, "4. Dependency / Impact Map", &dependencies);
        push_section(
            &mut rendered,
            "5. Build / Test / Environment Recipes",
            &recipes,
        );
        push_section(
            &mut rendered,
            "6. Applicable Directives and Scoped Memory",
            &directives,
        );
        push_section(
            &mut rendered,
            "7. Prior Failure Fingerprints and Evidence",
            &failures,
        );

        let included_sources = collect_included_sources(&input);
        rendered.push_str("## Source Citations\n");
        for source in &included_sources {
            rendered.push_str(&format!("- {source}\n"));
        }

        let content_hash = blake3::hash(rendered.as_bytes()).to_hex().to_string();
        ContextPack {
            id: pack_id,
            mission_id: input.mission_id,
            mission_item_id: input.mission_item_id,
            repo_index_id: input.repo_index_id,
            role: input.role,
            token_budget: input.token_budget,
            rendered_md: rendered,
            included_sources,
            content_hash,
            allocation,
            created_at: Utc::now().to_rfc3339(),
        }
    }
}

fn critical_lines(input: &ContextPackInput) -> Vec<String> {
    let mut lines = Vec::new();
    for constraint in &input.constraints {
        lines.push(format!("- CONSTRAINT: {}", normalize_inline(constraint)));
    }
    for criterion in &input.acceptance_criteria {
        lines.push(format!("- ACCEPTANCE: {}", normalize_inline(criterion)));
    }
    for forbidden in &input.forbidden_actions {
        lines.push(format!("- FORBIDDEN: {}", normalize_inline(forbidden)));
    }
    if lines.is_empty() {
        lines.push("- No mission-specific constraints were provided.".to_string());
    }
    lines
}

fn citation_lines(citations: &[ContextCitation]) -> Vec<String> {
    citations
        .iter()
        .map(|citation| {
            format!(
                "- {} [{}]",
                normalize_inline(&citation.text),
                citation.citation_label()
            )
        })
        .collect()
}

fn target_symbol_lines(symbols: &[Symbol]) -> Vec<String> {
    let mut sorted = symbols.to_vec();
    sorted.sort_by(|a, b| {
        b.importance_score
            .partial_cmp(&a.importance_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.file_path.cmp(&b.file_path))
            .then_with(|| a.start_line.cmp(&b.start_line))
    });
    sorted
        .iter()
        .map(|symbol| {
            format!(
                "- `{}` — {}:{}-{} ({}, importance {:.3})",
                compact_signature(&symbol.signature),
                symbol.file_path,
                symbol.start_line,
                symbol.end_line,
                symbol.symbol_kind.as_str(),
                symbol.importance_score
            )
        })
        .collect()
}

fn dependency_lines(edges: &[ModuleEdge]) -> Vec<String> {
    edges
        .iter()
        .map(|edge| {
            let dst = edge.dst_file_path.as_deref().unwrap_or(&edge.dst_name);
            format!(
                "- `{}` -> `{}` ({}, confidence {:.2})",
                edge.src_file_path, dst, edge.edge_kind, edge.confidence
            )
        })
        .collect()
}

fn recipe_line(verified: &VerifiedRecipe) -> String {
    let verification = match (&verified.last_verified_at, verified.last_exit_code) {
        (Some(at), Some(code)) => format!("verified {at}, exit {code}"),
        (Some(at), None) => format!("verified {at}"),
        _ => "candidate, not yet control-plane verified".to_string(),
    };
    format!(
        "- `{}` — {} ({}, source: {}, confidence {:.2}, {})",
        verified.recipe.command,
        verified.recipe.label,
        verified.recipe.kind.as_str(),
        verified.recipe.source_file,
        verified.recipe.confidence,
        verification
    )
}

fn push_section(rendered: &mut String, title: &str, body: &str) {
    rendered.push_str(&format!("## {title}\n"));
    if body.trim().is_empty() {
        rendered.push_str("- No relevant entries in this section.\n\n");
    } else {
        rendered.push_str(body.trim_end());
        rendered.push_str("\n\n");
    }
}

fn partition_recipe_lines(recipes: &[VerifiedRecipe]) -> (Vec<String>, Vec<String>) {
    let mut required = Vec::new();
    let mut optional = Vec::new();
    for verified in recipes {
        let line = recipe_line(verified);
        if verified.recipe.required {
            required.push(line);
        } else {
            optional.push(line);
        }
    }
    (required, optional)
}

fn line_costs(lines: &[String]) -> usize {
    lines.iter().map(|line| estimate_tokens(line) + 1).sum()
}

fn protected_overflow(lines: &[String], token_budget: usize) -> usize {
    line_costs(lines).saturating_sub(token_budget)
}

fn fit_lines_with_protected(
    protected_lines: &[String],
    optional_lines: &[String],
    token_budget: usize,
) -> String {
    if protected_lines.is_empty() && optional_lines.is_empty() {
        return String::new();
    }
    let mut out = protected_lines.to_vec();
    let optional_budget = token_budget.saturating_sub(line_costs(protected_lines));
    let optional = fit_lines(optional_lines, optional_budget);
    if !optional.trim().is_empty() {
        out.push(optional);
    }
    out.join("\n")
}

fn fit_lines(lines: &[String], token_budget: usize) -> String {
    if lines.is_empty() || token_budget == 0 {
        return String::new();
    }
    let mut used = 0usize;
    let mut out = Vec::new();
    let mut omitted = 0usize;
    for line in lines {
        let cost = estimate_tokens(line) + 1;
        if used + cost <= token_budget {
            out.push(line.clone());
            used += cost;
            continue;
        }

        let remaining = token_budget.saturating_sub(used);
        if remaining >= 24 {
            let truncated = truncate_line_to_token_budget(line, remaining.saturating_sub(1));
            let truncated_cost = estimate_tokens(&truncated) + 1;
            if truncated_cost <= remaining && !truncated.is_empty() {
                out.push(truncated);
                used += truncated_cost;
            }
        }
        omitted += 1;
    }
    if omitted > 0 {
        let marker = format!("- [{omitted} lower-priority entries omitted or truncated; query repo index for expansion]");
        let marker_cost = estimate_tokens(&marker) + 1;
        if used + marker_cost <= token_budget {
            out.push(marker);
        }
    }
    out.join("\n")
}

fn truncate_line_to_token_budget(line: &str, token_budget: usize) -> String {
    let byte_budget = token_budget.saturating_mul(4).saturating_sub(8).max(8);
    if line.len() <= byte_budget {
        return line.to_string();
    }
    let mut end = byte_budget.min(line.len());
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", line[..end].trim_end())
}

fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

fn compact_signature(signature: &str) -> String {
    const MAX: usize = 120;
    let compact = signature.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() <= MAX {
        compact
    } else {
        let mut end = MAX;
        while end > 0 && !compact.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &compact[..end])
    }
}

fn normalize_inline(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_included_sources(input: &ContextPackInput) -> Vec<String> {
    let mut sources = Vec::new();
    for citation in input
        .architecture_notes
        .iter()
        .chain(input.directives_and_memory.iter())
        .chain(input.prior_failures.iter())
    {
        sources.push(citation.citation_label());
    }
    for symbol in &input.target_symbols {
        sources.push(format!(
            "{}:{}-{}",
            symbol.file_path, symbol.start_line, symbol.end_line
        ));
    }
    for edge in &input.dependency_edges {
        sources.push(edge.src_file_path.clone());
        if let Some(dst) = &edge.dst_file_path {
            sources.push(dst.clone());
        }
    }
    for recipe in &input.recipes {
        sources.push(recipe.recipe.source_file.clone());
    }
    sources.sort();
    sources.dedup();
    sources
}

/// Build a single `ContextCitation` for either a Layer 1 `CODE_MAP` or Layer 2 `LLM_COMPILED`
/// wiki page so `ContextPackBuilder` can include it in the `architecture_wiki` budget slice.
pub fn wiki_page_citation(page: &WikiPageSummary) -> ContextCitation {
    let source_kind = match page.wiki_layer {
        WikiLayer::CodeMap => "code_map".to_string(),
        WikiLayer::LlmCompiled => format!("llm_wiki:{}", page.category.as_str()),
    };
    let stale_marker = if page.stale { " (stale)" } else { "" };
    let tags = if page.tags.is_empty() {
        String::new()
    } else {
        format!(" [tags: {}]", page.tags.join(", "))
    };
    let text = format!(
        "[[{}]] {} — {}{}{}",
        page.page_key, page.title, page.purpose, tags, stale_marker
    );
    ContextCitation {
        text,
        path: page
            .markdown_path
            .clone()
            .or_else(|| Some(format!("wiki:{}", page.page_key))),
        start_line: None,
        end_line: None,
        source_kind,
    }
}

/// Select and rank wiki catalog citations for the `architecture_wiki` budget slice of a
/// `ContextPack`, prioritizing query-matching LLM-compiled pages and `experiments/` lessons
/// (usable by Phase 3 RSI loops) while demoting stale pages without dropping them completely.
pub fn wiki_index_citations(
    pages: &[WikiPageSummary],
    query_terms: &[&str],
    max_pages: usize,
) -> Vec<ContextCitation> {
    if max_pages == 0 || pages.is_empty() {
        return Vec::new();
    }
    let lowered_terms: Vec<String> = query_terms
        .iter()
        .map(|term| term.trim().to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();

    let mut scored: Vec<(i32, &WikiPageSummary)> = pages
        .iter()
        .map(|page| {
            let mut score = 0i32;
            if page.wiki_layer == WikiLayer::LlmCompiled {
                score += 20;
            }
            if page.category == WikiCategory::Experiments {
                score += 10;
            }
            if !page.stale {
                score += 5;
            }
            if !lowered_terms.is_empty() {
                let haystack = format!(
                    "{} {} {} {}",
                    page.page_key,
                    page.title,
                    page.purpose,
                    page.tags.join(" ")
                )
                .to_lowercase();
                for term in &lowered_terms {
                    if haystack.contains(term) {
                        score += 30;
                    }
                }
            }
            (score, page)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.page_key.cmp(&b.1.page_key))
    });
    scored
        .into_iter()
        .take(max_pages)
        .map(|(_, page)| wiki_page_citation(page))
        .collect()
}

fn stable_pack_id(input: &ContextPackInput) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(input.mission_title.as_bytes());
    hasher.update(input.repo_name.as_bytes());
    hasher.update(input.head_sha.as_bytes());
    hasher.update(input.role.as_str().as_bytes());
    hasher.update(input.token_budget.to_string().as_bytes());
    for constraint in input
        .constraints
        .iter()
        .chain(input.acceptance_criteria.iter())
        .chain(input.forbidden_actions.iter())
    {
        hasher.update(constraint.as_bytes());
    }
    for symbol in &input.target_symbols {
        hasher.update(symbol.file_path.as_bytes());
        hasher.update(symbol.name.as_bytes());
        hasher.update(symbol.start_line.to_string().as_bytes());
    }
    format!("cp_{}", &hasher.finalize().to_hex().to_string()[..24])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RecipeKind, SymbolKind};

    fn symbol() -> Symbol {
        Symbol {
            file_path: "src/lib.rs".into(),
            symbol_kind: SymbolKind::Function,
            name: "alpha".into(),
            qualified_name: "src::lib::alpha".into(),
            start_line: 3,
            end_line: 8,
            signature: "pub fn alpha()".into(),
            docstring: None,
            exported: true,
            ref_count: 2,
            importance_score: 0.7,
            def_hash: "x".into(),
        }
    }

    fn input() -> ContextPackInput {
        ContextPackInput {
            mission_title: "Fix crash".into(),
            mission_id: Some("m1".into()),
            mission_item_id: Some("mi1".into()),
            repo_name: "example/repo".into(),
            repo_index_id: Some("ri1".into()),
            head_sha: "abc123".into(),
            index_version: 2,
            role: ContextRole::Implementation,
            token_budget: 1000,
            constraints: vec!["Do not edit applied migrations.".into()],
            acceptance_criteria: vec!["Add regression test.".into()],
            forbidden_actions: vec!["Do not force push.".into()],
            architecture_notes: vec![ContextCitation::with_path(
                "Storage sync architecture",
                "docs/wiki.md",
                10,
                20,
                "wiki",
            )],
            target_symbols: vec![symbol()],
            dependency_edges: vec![ModuleEdge {
                edge_kind: "IMPORTS".into(),
                src_file_path: "src/lib.rs".into(),
                dst_file_path: Some("src/util.rs".into()),
                dst_name: "util".into(),
                confidence: 0.9,
                evidence_json: serde_json::json!({}),
            }],
            recipes: vec![VerifiedRecipe {
                recipe: Recipe {
                    kind: RecipeKind::Test,
                    label: "cargo test".into(),
                    command: "cargo test".into(),
                    working_dir: ".".into(),
                    source_file: "Cargo.toml".into(),
                    confidence: 0.9,
                    required: true,
                },
                last_verified_at: Some("2026-11-28".into()),
                last_exit_code: Some(0),
            }],
            directives_and_memory: vec![ContextCitation::new("Additive migrations only", "memory")],
            prior_failures: vec![ContextCitation::new(
                "fp_abc: edited generated file",
                "evidence",
            )],
        }
    }

    #[test]
    fn exact_budget_shares_sum_to_total() {
        let allocation = BudgetAllocation::exact_shares(1000);
        assert_eq!(allocation.constraints_acceptance, 150);
        assert_eq!(allocation.architecture_wiki, 200);
        assert_eq!(allocation.target_files_symbols, 350);
        assert_eq!(allocation.dependency_map, 100);
        assert_eq!(allocation.recipes, 100);
        assert_eq!(allocation.directives_memory, 50);
        assert_eq!(allocation.prior_failures, 50);
    }

    #[test]
    fn required_recipes_and_failure_fingerprints_survive_tiny_budgets() {
        let mut input = input();
        input.token_budget = 120;
        let pack = ContextPackBuilder::new().build(input);
        assert!(pack
            .rendered_md
            .contains("CONSTRAINT: Do not edit applied migrations."));
        assert!(pack.rendered_md.contains("`cargo test`"));
        assert!(pack.rendered_md.contains("fp_abc: edited generated file"));
    }

    #[test]
    fn renders_deterministic_hashed_pack_and_never_drops_constraints() {
        let first = ContextPackBuilder::new().build(input());
        let second = ContextPackBuilder::new().build(input());
        assert_eq!(first.id, second.id);
        assert_eq!(first.rendered_md, second.rendered_md);
        assert_eq!(first.content_hash, second.content_hash);
        assert!(first
            .rendered_md
            .contains("CONSTRAINT: Do not edit applied migrations."));
        assert!(first
            .rendered_md
            .contains("ACCEPTANCE: Add regression test."));
        assert!(first.rendered_md.contains("FORBIDDEN: Do not force push."));
        assert!(first.rendered_md.contains("src/lib.rs:3-8"));
        assert_eq!(first.content_hash.len(), 64);
    }
}
