use opensui_vault::RedactionRegistry;

use crate::directive::estimate_tokens;
use crate::error::KnowledgeResult;
use crate::memory::{MemoryDrive, MemoryEntry};
use crate::retrieval::truncate_to_token_budget;
use crate::retrieval::{ConsumerRole, DirectiveRetriever, RetrievalContext, RetrievedDirective};
use crate::store::{DirectiveUsageInput, KnowledgeRepository, LearningEventRecord};

const RENDER_OVERHEAD_RESERVE_TOKENS: usize = 96;
const MAX_MEMORY_SCAN_ENTRIES: usize = 2_000;

#[derive(Debug, Clone)]
pub struct CognitionTurnInput {
    pub retrieval: RetrievalContext,
    /// Optional lower cap. The role's SPEC budget is always a hard ceiling even when this is higher.
    pub token_budget: Option<usize>,
    /// Hard constraints supplied by the mission/role. They are reserved before all cognition.
    pub constraints: Vec<String>,
    pub thread_id: Option<String>,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub memory_entry_limit: usize,
    pub failure_learning_limit: usize,
    pub record_usage: bool,
}

impl CognitionTurnInput {
    pub fn new(retrieval: RetrievalContext) -> Self {
        Self {
            retrieval,
            token_budget: None,
            constraints: Vec::new(),
            thread_id: None,
            mission_id: None,
            mission_item_id: None,
            memory_entry_limit: 6,
            failure_learning_limit: 4,
            record_usage: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectedMemory {
    pub entry_id: String,
    pub path: String,
    pub line_no: usize,
    pub body: String,
    pub token_count: usize,
    pub citation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectedFailureLearning {
    pub event_id: String,
    pub kind: String,
    pub summary: String,
    pub token_count: usize,
    pub citation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CognitionOmission {
    pub kind: String,
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct CognitionTurnBundle {
    pub role: ConsumerRole,
    pub hard_token_budget: usize,
    pub total_tokens: usize,
    pub rendered_markdown: String,
    pub constraints: Vec<String>,
    pub directives: Vec<RetrievedDirective>,
    pub memory_entries: Vec<InjectedMemory>,
    pub failure_learnings: Vec<InjectedFailureLearning>,
    pub omissions: Vec<CognitionOmission>,
    pub truncated_directive_ids: Vec<String>,
    pub constraints_truncated: bool,
}

/// Turn-time cognition injector for Wave 4B. It combines scoped SKILL.md retrieval,
/// relevant Git-backed memory bullets, and prior failure learnings while enforcing the role's
/// hard token ceiling. Constraints are reserved first; optional memory/failure context is dropped
/// before directive rules are truncated.
pub struct CognitionTurnInjector {
    repository: KnowledgeRepository,
    retriever: DirectiveRetriever,
    memory_drive: Option<MemoryDrive>,
    redaction: RedactionRegistry,
}

impl CognitionTurnInjector {
    pub fn new(
        repository: KnowledgeRepository,
        memory_drive: Option<MemoryDrive>,
        redaction: RedactionRegistry,
    ) -> Self {
        let retriever = DirectiveRetriever::new(repository.clone(), redaction.clone());
        Self {
            repository,
            retriever,
            memory_drive,
            redaction,
        }
    }

    pub async fn build(&self, input: CognitionTurnInput) -> KnowledgeResult<CognitionTurnBundle> {
        let role = input.retrieval.role;
        let hard_budget = input
            .token_budget
            .unwrap_or_else(|| role.token_budget())
            .min(role.token_budget())
            .max(32);
        let usable_budget = hard_budget
            .saturating_sub(RENDER_OVERHEAD_RESERVE_TOKENS)
            .max(16);

        let mut constraints_truncated = false;
        let mut remaining = usable_budget;
        let mut constraints = Vec::new();
        for constraint in &input.constraints {
            let clean = self.redaction.redact_text(constraint).trim().to_string();
            if clean.is_empty() {
                continue;
            }
            let cost = estimate_tokens(&clean) + 2;
            if cost <= remaining {
                remaining -= cost;
                constraints.push(clean);
            } else {
                let allowed = remaining.saturating_sub(2);
                if allowed >= 12 {
                    let truncated = truncate_to_token_budget(&clean, allowed);
                    constraints.push(truncated);
                }
                constraints_truncated = true;
                remaining = 0;
                break;
            }
        }

        let mut directives = Vec::new();
        let mut omissions = Vec::new();
        let mut truncated_directive_ids = Vec::new();
        for hit in self.retriever.retrieve(&input.retrieval).await? {
            let cost = hit.token_count + 8;
            if cost <= remaining {
                remaining -= cost;
                directives.push(hit);
                continue;
            }
            // Optional context has not been allocated yet. Use what remains for a rule/directive
            // excerpt rather than sacrificing hard constraints or exceeding the role ceiling.
            let allowed = remaining.saturating_sub(12);
            if allowed >= 32 {
                let mut truncated = hit;
                truncated.rendered_excerpt =
                    truncate_to_token_budget(&truncated.rendered_excerpt, allowed);
                truncated.token_count = estimate_tokens(&truncated.rendered_excerpt).max(1);
                remaining = remaining.saturating_sub(truncated.token_count + 8);
                truncated_directive_ids.push(truncated.directive_id.clone());
                directives.push(truncated);
            } else {
                omissions.push(CognitionOmission {
                    kind: "directive".to_string(),
                    name: hit.name,
                    reason:
                        "hard token budget exhausted by constraints and higher-priority directives"
                            .to_string(),
                });
            }
        }

        let failure_candidates = self
            .repository
            .list_failure_learning_events(
                input.mission_id.as_deref(),
                input.mission_item_id.as_deref(),
                input.failure_learning_limit.max(1),
            )
            .await?;
        let mut failure_learnings = Vec::new();
        for event in failure_candidates {
            let Some(item) = self.failure_item(&event) else {
                continue;
            };
            let cost = item.token_count + 6;
            if cost <= remaining && failure_learnings.len() < input.failure_learning_limit {
                remaining -= cost;
                failure_learnings.push(item);
            } else {
                omissions.push(CognitionOmission {
                    kind: "prior_failure".to_string(),
                    name: event.kind,
                    reason: "optional context dropped before truncating directives".to_string(),
                });
            }
        }

        let memory_candidates = self.relevant_memory_entries(&input)?;
        let mut memory_entries = Vec::new();
        for item in memory_candidates {
            let cost = item.token_count + 6;
            if cost <= remaining && memory_entries.len() < input.memory_entry_limit {
                remaining -= cost;
                memory_entries.push(item);
            } else {
                omissions.push(CognitionOmission {
                    kind: "memory".to_string(),
                    name: item.citation,
                    reason: "optional context dropped before truncating directives".to_string(),
                });
            }
        }

        // Final enforcement accounts for actual Markdown headers/citations rather than relying only
        // on per-item estimates. Optional sections are removed first, exactly as specified.
        let mut rendered = String::new();
        let mut total_tokens = 0usize;
        for _ in 0..32 {
            rendered = render_bundle(
                role,
                hard_budget,
                &constraints,
                &directives,
                &memory_entries,
                &failure_learnings,
            );
            total_tokens = estimate_tokens(&rendered);
            if total_tokens <= hard_budget {
                break;
            }
            if let Some(item) = memory_entries.pop() {
                omissions.push(CognitionOmission {
                    kind: "memory".to_string(),
                    name: item.citation,
                    reason: "dropped during final hard-budget enforcement".to_string(),
                });
                continue;
            }
            if let Some(item) = failure_learnings.pop() {
                omissions.push(CognitionOmission {
                    kind: "prior_failure".to_string(),
                    name: item.event_id,
                    reason: "dropped during final hard-budget enforcement".to_string(),
                });
                continue;
            }
            if let Some(last) = directives.last_mut() {
                if last.token_count > 40 {
                    let smaller = (last.token_count / 2).max(24);
                    last.rendered_excerpt =
                        truncate_to_token_budget(&last.rendered_excerpt, smaller);
                    last.token_count = estimate_tokens(&last.rendered_excerpt).max(1);
                    if !truncated_directive_ids.contains(&last.directive_id) {
                        truncated_directive_ids.push(last.directive_id.clone());
                    }
                    continue;
                }
                let removed = directives.pop().expect("last directive exists");
                omissions.push(CognitionOmission {
                    kind: "directive".to_string(),
                    name: removed.name,
                    reason: "removed only after all optional context was dropped".to_string(),
                });
                continue;
            }
            if !constraints.is_empty() {
                constraints_truncated = true;
                let compact_budget = (hard_budget / 3).clamp(12, 160);
                constraints = constraints
                    .iter()
                    .map(|constraint| truncate_to_token_budget(constraint, compact_budget))
                    .collect();
                continue;
            }
            break;
        }

        if input.record_usage {
            for directive in &directives {
                self.repository
                    .record_directive_usage(&DirectiveUsageInput {
                        directive_id: &directive.directive_id,
                        thread_id: input.thread_id.as_deref(),
                        mission_id: input.mission_id.as_deref(),
                        mission_item_id: input.mission_item_id.as_deref(),
                        invocation_kind: "AUTO_RETRIEVAL",
                        relevance_score: Some(directive.score),
                        outcome: None,
                        notes: Some("cognition turn bundle injection"),
                    })
                    .await?;
            }
        }

        Ok(CognitionTurnBundle {
            role,
            hard_token_budget: hard_budget,
            total_tokens,
            rendered_markdown: rendered,
            constraints,
            directives,
            memory_entries,
            failure_learnings,
            omissions,
            truncated_directive_ids,
            constraints_truncated,
        })
    }

    fn failure_item(&self, event: &LearningEventRecord) -> Option<InjectedFailureLearning> {
        let summary = summarize_learning_payload(&event.payload_json);
        if summary.is_empty() {
            return None;
        }
        let summary = self.redaction.redact_text(&summary);
        let evidence: Vec<String> =
            serde_json::from_str(&event.evidence_refs_json).unwrap_or_default();
        let citation = evidence
            .first()
            .map(|evidence| self.redaction.redact_text(evidence))
            .unwrap_or_else(|| event.id.clone());
        let token_count = estimate_tokens(&summary).max(1);
        Some(InjectedFailureLearning {
            event_id: event.id.clone(),
            kind: event.kind.clone(),
            summary,
            token_count,
            citation,
        })
    }

    fn relevant_memory_entries(
        &self,
        input: &CognitionTurnInput,
    ) -> KnowledgeResult<Vec<InjectedMemory>> {
        let Some(drive) = &self.memory_drive else {
            return Ok(Vec::new());
        };
        let entries = drive.load_entries()?;
        let terms = input
            .retrieval
            .query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|part| part.len() >= 2)
            .map(|part| part.to_ascii_lowercase())
            .take(12)
            .collect::<Vec<_>>();
        let repo_key = normalize_scope_key(&input.retrieval.repo_id);
        let mut scored = Vec::new();
        for entry in entries.into_iter().take(MAX_MEMORY_SCAN_ENTRIES) {
            let haystack = format!("{} {}", entry.path, entry.body).to_ascii_lowercase();
            let term_score = terms
                .iter()
                .filter(|term| haystack.contains(term.as_str()))
                .count() as f64;
            let path_key = normalize_scope_key(&entry.path);
            let repo_score = if !repo_key.is_empty() && path_key.contains(&repo_key) {
                1.5
            } else {
                0.0
            };
            let score = term_score + repo_score;
            if score <= 0.0 {
                continue;
            }
            scored.push((score, entry));
        }
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| (&a.1.path, a.1.line_no).cmp(&(&b.1.path, b.1.line_no)))
        });
        Ok(scored
            .into_iter()
            .take(input.memory_entry_limit.max(1) * 3)
            .map(|(_, entry)| self.memory_item(entry))
            .collect())
    }

    fn memory_item(&self, entry: MemoryEntry) -> InjectedMemory {
        let body = self.redaction.redact_text(&entry.body);
        let citation = format!("{}:{}", entry.path, entry.line_no);
        InjectedMemory {
            entry_id: entry.id,
            path: entry.path,
            line_no: entry.line_no,
            token_count: estimate_tokens(&body).max(1),
            body,
            citation,
        }
    }
}

fn render_bundle(
    role: ConsumerRole,
    hard_budget: usize,
    constraints: &[String],
    directives: &[RetrievedDirective],
    memory_entries: &[InjectedMemory],
    failure_learnings: &[InjectedFailureLearning],
) -> String {
    let mut out = String::new();
    out.push_str("# OpenSUI Cognition Turn Bundle\n");
    out.push_str(&format!(
        "role: {} | hard budget: {} tokens\n\n",
        role.as_str(),
        hard_budget
    ));
    out.push_str("## 1. Reserved constraints\n");
    if constraints.is_empty() {
        out.push_str("- none supplied\n");
    } else {
        for constraint in constraints {
            out.push_str(&format!("- {}\n", constraint));
        }
    }
    out.push_str("\n## 2. Scoped SKILL.md directives\n");
    if directives.is_empty() {
        out.push_str("- none selected\n");
    } else {
        for directive in directives {
            out.push_str(&format!(
                "### {} ({}, score {:.2}, `{}`)\n{}\n",
                directive.name,
                directive.directive_kind,
                directive.score,
                directive.citation,
                directive.rendered_excerpt
            ));
        }
    }
    out.push_str("\n## 3. Prior failure learnings\n");
    if failure_learnings.is_empty() {
        out.push_str("- none selected\n");
    } else {
        for failure in failure_learnings {
            out.push_str(&format!(
                "- **{}** {} (`{}`)\n",
                failure.kind, failure.summary, failure.citation
            ));
        }
    }
    out.push_str("\n## 4. Relevant memory bullets\n");
    if memory_entries.is_empty() {
        out.push_str("- none selected\n");
    } else {
        for memory in memory_entries {
            out.push_str(&format!("- {} (`{}`)\n", memory.body, memory.citation));
        }
    }
    out
}

fn summarize_learning_payload(payload_json: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_json) else {
        return String::new();
    };
    for key in [
        "correction",
        "lesson",
        "failure",
        "root_cause",
        "error",
        "summary",
        "feedback",
    ] {
        if let Some(text) = value.get(key).and_then(serde_json::Value::as_str) {
            return text.trim().chars().take(700).collect();
        }
    }
    match &value {
        serde_json::Value::String(text) => text.trim().chars().take(700).collect(),
        serde_json::Value::Object(map) => map
            .values()
            .filter_map(serde_json::Value::as_str)
            .find(|text| !text.trim().is_empty())
            .map(|text| text.trim().chars().take(700).collect())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn normalize_scope_key(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}
