use std::collections::{HashMap, HashSet};

use globset::{Glob, GlobSetBuilder};
use opensui_vault::RedactionRegistry;

use crate::directive::{
    estimate_tokens, DirectiveKind, DirectiveScope, ProviderSharePolicy, Sensitivity, TriggerSpec,
};
use crate::error::KnowledgeResult;
use crate::redaction::{redact_and_classify, RedactionStatus};
use crate::store::{DirectiveRecord, KnowledgeRepository};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConsumerRole {
    Orchestrator,
    Worker,
    Reviewer,
    Routine,
}

impl ConsumerRole {
    pub fn token_budget(self) -> usize {
        match self {
            Self::Orchestrator => 4_000,
            Self::Worker => 2_000,
            Self::Reviewer => 1_500,
            Self::Routine => 800,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Worker => "implementation",
            Self::Reviewer => "review",
            Self::Routine => "routine",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RetrievalContext {
    pub repo_id: String,
    pub target_paths: Vec<String>,
    pub mission_kind: Option<String>,
    pub query: String,
    pub explicit_names: Vec<String>,
    pub role: ConsumerRole,
    /// Scope ids visible to the requester. Entries may be raw ids (`org/platform`) or
    /// fully-qualified (`ORGANIZATION:org/platform`). Empty means no org/personal scope expansion.
    pub visible_scope_ids: Vec<String>,
    /// LOCAL_ONLY directives are eligible only when the caller is a local model/backend.
    pub is_local_backend: bool,
}

impl RetrievalContext {
    pub fn for_repo(repo_id: impl Into<String>, role: ConsumerRole) -> Self {
        Self {
            repo_id: repo_id.into(),
            target_paths: Vec::new(),
            mission_kind: None,
            query: String::new(),
            explicit_names: Vec::new(),
            role,
            visible_scope_ids: Vec::new(),
            is_local_backend: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScoreBreakdown {
    pub exact_repo_pin: f64,
    pub path_glob_overlap: f64,
    pub mission_kind_match: f64,
    pub explicit_macro_or_skill_mention: f64,
    pub normalized_bm25: f64,
    pub normalized_vector_similarity: f64,
    pub historical_usefulness: f64,
    pub stale_or_conflicting_penalty: f64,
    pub misleading_feedback_penalty: f64,
}

#[derive(Debug, Clone)]
pub struct RetrievedDirective {
    pub directive_id: String,
    pub name: String,
    pub directive_kind: String,
    pub score: f64,
    pub score_breakdown: ScoreBreakdown,
    pub rendered_excerpt: String,
    pub token_count: usize,
    pub citation: String,
    pub sensitivity: String,
    pub provider_share_policy: String,
}

/// Scoped hybrid retrieval engine. Scope and sensitivity are enforced before scoring so a
/// misleading prompt or hostile Markdown file cannot make a forbidden directive leave its lane.
pub struct DirectiveRetriever {
    repository: KnowledgeRepository,
    redaction: RedactionRegistry,
}

impl DirectiveRetriever {
    pub fn new(repository: KnowledgeRepository, redaction: RedactionRegistry) -> Self {
        Self {
            repository,
            redaction,
        }
    }

    pub async fn retrieve(
        &self,
        context: &RetrievalContext,
    ) -> KnowledgeResult<Vec<RetrievedDirective>> {
        let records = self.repository.list_enabled_directives().await?;
        let fts_query = build_fts_query(&context.query);
        let fts_rows = self
            .repository
            .fts_ranks(&fts_query)
            .await
            .unwrap_or_default();
        let max_magnitude = fts_rows
            .iter()
            .map(|(_, rank)| rank.abs())
            .fold(0.0_f64, f64::max);
        let fts_map: HashMap<String, f64> = fts_rows
            .into_iter()
            .map(|(id, rank)| {
                let normalized = if max_magnitude > 0.0 {
                    rank.abs() / max_magnitude
                } else {
                    0.0
                };
                (id, normalized.clamp(0.0, 1.0))
            })
            .collect();

        let mut candidates = Vec::new();
        for record in records {
            if !hard_scope_allows(&record, context) {
                continue;
            }
            let (score, breakdown) = score_record(
                &record,
                context,
                fts_map.get(&record.id).copied().unwrap_or(0.0),
            );
            if score > 0.0 {
                candidates.push((record, score, breakdown));
            }
        }

        // Dedupe by canonical content hash inside a namespace, keeping the highest-scoring copy.
        let mut deduped: HashMap<(String, String, String), (DirectiveRecord, f64, ScoreBreakdown)> =
            HashMap::new();
        for (record, score, breakdown) in candidates {
            let key = (
                record.scope_kind.clone(),
                record.scope_id.clone(),
                record.content_hash.clone(),
            );
            match deduped.get(&key) {
                Some((_, existing_score, _)) if *existing_score >= score => {}
                _ => {
                    deduped.insert(key, (record, score, breakdown));
                }
            }
        }

        let mut ordered: Vec<_> = deduped.into_values().collect();
        ordered.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.name.cmp(&b.0.name))
        });

        let mut remaining = context.role.token_budget();
        let mut out = Vec::new();
        for (record, score, breakdown) in ordered {
            if remaining < 32 {
                break;
            }
            let retrieval_max = parse_retrieval_max_tokens(&record.frontmatter_json).unwrap_or(600);
            let allowed = remaining.min(retrieval_max);
            let body = if matches!(
                Sensitivity::parse(&record.sensitivity),
                Some(Sensitivity::SecretAdjacent)
            ) {
                let outcome = redact_and_classify(&record.body_md, &self.redaction);
                if outcome.status == RedactionStatus::Blocked {
                    // A secret-shaped value without a registered vault reference cannot be safely
                    // serialized into a prompt. Omit the directive rather than leaking the value.
                    continue;
                }
                outcome.text
            } else {
                self.redaction.redact_text(&record.body_md)
            };
            let excerpt = truncate_to_token_budget(&body, allowed);
            let token_count = estimate_tokens(&excerpt).max(1);
            if token_count > remaining {
                continue;
            }
            remaining -= token_count;
            out.push(RetrievedDirective {
                directive_id: record.id.clone(),
                name: record.name.clone(),
                directive_kind: record.directive_kind.clone(),
                score,
                score_breakdown: breakdown,
                rendered_excerpt: excerpt,
                token_count,
                citation: format!(
                    "{}#v{}:{}",
                    record.path,
                    record.current_version,
                    &record.content_hash[..12.min(record.content_hash.len())]
                ),
                sensitivity: record.sensitivity.clone(),
                provider_share_policy: record.provider_share_policy.clone(),
            });
        }
        Ok(out)
    }
}

fn hard_scope_allows(record: &DirectiveRecord, context: &RetrievalContext) -> bool {
    if !record.enabled {
        return false;
    }

    match ProviderSharePolicy::parse(&record.provider_share_policy) {
        Some(ProviderSharePolicy::NeverInject) => return false,
        Some(ProviderSharePolicy::OrchestratorOnly)
            if context.role != ConsumerRole::Orchestrator =>
        {
            return false;
        }
        Some(ProviderSharePolicy::LocalOnly) if !context.is_local_backend => return false,
        _ => {}
    }

    if matches!(
        Sensitivity::parse(&record.sensitivity),
        Some(Sensitivity::SecretAdjacent)
    ) && context.role != ConsumerRole::Orchestrator
    {
        return false;
    }

    let pinned_repos: Vec<String> =
        serde_json::from_str(&record.pinned_repos_json).unwrap_or_default();
    if !pinned_repos.is_empty() && !pinned_repos.iter().any(|repo| repo == &context.repo_id) {
        return false;
    }

    let visible: HashSet<&str> = context
        .visible_scope_ids
        .iter()
        .map(String::as_str)
        .collect();
    let qualified = format!("{}:{}", record.scope_kind, record.scope_id);
    let scope_visible =
        visible.contains(record.scope_id.as_str()) || visible.contains(qualified.as_str());
    let repo_scope_matches = record.scope_kind == "REPOSITORY"
        && (record.scope_id == context.repo_id
            || record.repo_id.as_deref() == Some(context.repo_id.as_str())
            || pinned_repos.iter().any(|repo| repo == &context.repo_id));
    if !repo_scope_matches && !scope_visible {
        return false;
    }

    let scope = parse_scope(&record.scope_json);
    if !scope.path_globs.is_empty() && !context.target_paths.is_empty() {
        return path_globs_overlap(&scope.path_globs, &context.target_paths);
    }
    true
}

fn score_record(
    record: &DirectiveRecord,
    context: &RetrievalContext,
    bm25: f64,
) -> (f64, ScoreBreakdown) {
    let pinned_repos: Vec<String> =
        serde_json::from_str(&record.pinned_repos_json).unwrap_or_default();
    let scope = parse_scope(&record.scope_json);
    let triggers: TriggerSpec = serde_json::from_str(&record.trigger_json).unwrap_or_default();

    let exact_repo_pin =
        usize::from(pinned_repos.iter().any(|repo| repo == &context.repo_id)) as f64;
    let path_overlap = usize::from(
        !scope.path_globs.is_empty()
            && path_globs_overlap(&scope.path_globs, &context.target_paths),
    ) as f64;
    let mission_match = usize::from(context.mission_kind.as_ref().is_some_and(|kind| {
        triggers
            .mission_kinds
            .iter()
            .any(|candidate| candidate == kind)
    })) as f64;

    let query_lower = context.query.to_lowercase();
    let keyword_hit = triggers
        .keywords
        .iter()
        .any(|keyword| !keyword.is_empty() && query_lower.contains(&keyword.to_lowercase()));
    let explicit = usize::from(
        context
            .explicit_names
            .iter()
            .any(|name| name == &record.name)
            || record.macro_name.as_ref().is_some_and(|macro_name| {
                context.explicit_names.iter().any(|name| name == macro_name)
            })
            || query_lower.contains(&format!("/{}", record.name.to_lowercase()))
            || keyword_hit,
    ) as f64;

    let historical = if record.usage_count > 0 {
        (record.helpful_count as f64 / record.usage_count.max(1) as f64).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let conflict_penalty = if record.conflict_state.starts_with("CONFLICT") {
        1.0
    } else {
        0.0
    };
    let misleading_penalty = if record.usage_count > 0 {
        (record.misleading_count as f64 / record.usage_count as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // RULE directives with AUTO_REQUIRED policy must remain visible whenever hard scope matches,
    // even if the user query does not lexically overlap their prose.
    let standing_rule_floor = if record.directive_kind == DirectiveKind::Rule.as_str()
        && record.invocation_policy == "AUTO_REQUIRED"
    {
        0.25
    } else {
        0.0
    };

    let breakdown = ScoreBreakdown {
        exact_repo_pin,
        path_glob_overlap: path_overlap,
        mission_kind_match: mission_match,
        explicit_macro_or_skill_mention: explicit,
        normalized_bm25: bm25,
        normalized_vector_similarity: 0.0,
        historical_usefulness: historical,
        stale_or_conflicting_penalty: conflict_penalty,
        misleading_feedback_penalty: misleading_penalty,
    };
    let score = 3.0 * exact_repo_pin
        + 2.0 * path_overlap
        + 1.6 * mission_match
        + 1.2 * explicit
        + bm25
        + 0.8 * breakdown.normalized_vector_similarity
        + 0.6 * historical
        + standing_rule_floor
        - 1.5 * conflict_penalty
        - 2.0 * misleading_penalty;
    (score, breakdown)
}

fn parse_scope(scope_json: &str) -> DirectiveScope {
    serde_json::from_str(scope_json).unwrap_or_default()
}

fn parse_retrieval_max_tokens(frontmatter_json: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(frontmatter_json).ok()?;
    value
        .get("opensui")?
        .get("retrieval")?
        .get("max_tokens")?
        .as_u64()
        .map(|v| v as usize)
}

fn path_globs_overlap(globs: &[String], target_paths: &[String]) -> bool {
    if target_paths.is_empty() {
        return false;
    }
    let mut builder = GlobSetBuilder::new();
    let mut valid = 0usize;
    for pattern in globs {
        if let Ok(glob) = Glob::new(pattern) {
            builder.add(glob);
            valid += 1;
        }
    }
    if valid == 0 {
        return false;
    }
    let Ok(set) = builder.build() else {
        return false;
    };
    target_paths.iter().any(|path| set.is_match(path))
}

fn build_fts_query(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|part| part.len() >= 2)
        .take(12)
        .map(|part| format!("\"{}\"", part.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub fn truncate_to_token_budget(text: &str, token_budget: usize) -> String {
    if estimate_tokens(text) <= token_budget {
        return text.trim().to_string();
    }
    // Convert the approximate token cap to bytes while respecting UTF-8 char boundaries.
    let byte_budget = token_budget.saturating_mul(4).saturating_sub(32).max(32);
    let mut end = byte_budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].trim_end().to_string();
    out.push_str("\n[truncated; read full directive by citation]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_overlap_supports_double_star_paths() {
        assert!(path_globs_overlap(
            &["android/**".to_string()],
            &["android/app/build.gradle".to_string()]
        ));
        assert!(!path_globs_overlap(
            &["ios/**".to_string()],
            &["android/app/build.gradle".to_string()]
        ));
    }

    #[test]
    fn role_budgets_are_exact_spec_defaults() {
        assert_eq!(ConsumerRole::Orchestrator.token_budget(), 4000);
        assert_eq!(ConsumerRole::Worker.token_budget(), 2000);
        assert_eq!(ConsumerRole::Reviewer.token_budget(), 1500);
        assert_eq!(ConsumerRole::Routine.token_budget(), 800);
    }
}
