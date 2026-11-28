use opensui_protocol::{RuntimeInstructionsProfile, ThreadMessage, WorkStep};
use opensui_vault::RedactionRegistry;

const MIN_TOKEN_CAP: usize = 1_024;
const MAX_TOKEN_CAP: usize = 65_536;
const DEFAULT_TOKEN_CAP: usize = 16_000;

/// Deterministic, budgeted Portable Handoff builder (modeled on T3 Code `ContextHandoffServiceV2`).
/// Preserves the original goal, recent turns verbatim, and structured `work_steps`
/// while dropping bloated raw tool outputs and redacting all registered secrets.
#[derive(Debug, Clone)]
pub struct ContextHandoffService {
    token_cap: usize,
    redaction: RedactionRegistry,
}

#[derive(Debug, Clone)]
pub struct PortableHandoffBundle {
    pub rendered_context: String,
    pub estimated_tokens: usize,
    pub included_messages: usize,
    pub omitted_messages: usize,
    pub included_work_steps: usize,
}

impl ContextHandoffService {
    pub fn new(token_cap: usize, redaction: RedactionRegistry) -> Self {
        let clamped = token_cap.clamp(MIN_TOKEN_CAP, MAX_TOKEN_CAP);
        Self {
            token_cap: clamped,
            redaction,
        }
    }

    pub fn from_env(redaction: RedactionRegistry) -> Self {
        let cap = std::env::var("OPENSUI_CONTEXT_HANDOFF_TOKEN_CAP")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_TOKEN_CAP);
        Self::new(cap, redaction)
    }

    pub fn token_cap(&self) -> usize {
        self.token_cap
    }

    pub fn build_handoff(
        &self,
        thread_title: &str,
        profile: RuntimeInstructionsProfile,
        messages: &[ThreadMessage],
        work_steps: &[WorkStep],
    ) -> PortableHandoffBundle {
        // Approximate 1 token ≈ 4 UTF-8 chars conservatively.
        let char_budget = self.token_cap * 4;
        let mut out = String::new();
        let safe_title = self.redaction.redact_text(thread_title);
        out.push_str(&format!(
            "# OpenSUI Portable Context Handoff\nThread: {safe_title} | Profile: {}\n\n",
            profile.as_str()
        ));

        // 1. Always preserve the original user request / goal if present.
        let mut first_user_idx: Option<usize> = None;
        for (idx, m) in messages.iter().enumerate() {
            if m.role == opensui_protocol::MessageRole::User {
                first_user_idx = Some(idx);
                let safe = self.redaction.redact_text(&m.content);
                let goal_block = format!(
                    "## Original Goal (seq #{})\n{}\n\n",
                    m.seq,
                    truncate_chars(&safe, char_budget / 5)
                );
                out.push_str(&goal_block);
                break;
            }
        }

        // 2. Reserve up to 25% budget for structured work steps (files edited, verify results, subagent summaries).
        let work_steps_budget = char_budget / 4;
        let mut work_section = String::new();
        let mut included_work_steps = 0usize;
        for step in work_steps.iter().rev().take(60) {
            let safe = self.redaction.redact_text(&step.summary);
            let line = format!("- [{}] (seq #{}) {}\n", step.kind.as_str(), step.seq, safe);
            if work_section.len() + line.len() > work_steps_budget {
                break;
            }
            work_section = format!("{line}{work_section}");
            included_work_steps += 1;
        }
        if !work_section.is_empty() {
            out.push_str("## Recent Work Steps & Verification Ledger\n");
            out.push_str(&work_section);
            out.push('\n');
        }

        // 3. Fill remaining budget with recent turns verbatim (newest -> oldest, then restored in order).
        let remaining_budget = char_budget.saturating_sub(out.len() + 256);
        let mut selected_indices = Vec::new();
        let mut used = 0usize;
        for (idx, m) in messages.iter().enumerate().rev() {
            if Some(idx) == first_user_idx {
                continue;
            }
            let safe = self.redaction.redact_text(&m.content);
            let formatted = format!(
                "[seq #{} | {} | by={}]\n{}\n\n",
                m.seq,
                m.role.as_str(),
                m.created_by.as_str(),
                safe
            );
            if used + formatted.len() > remaining_budget && !selected_indices.is_empty() {
                break;
            }
            used += formatted.len();
            selected_indices.push((idx, formatted));
        }
        selected_indices.reverse();

        let included_messages = selected_indices.len() + usize::from(first_user_idx.is_some());
        let omitted_messages = messages.len().saturating_sub(included_messages);

        if omitted_messages > 0 {
            out.push_str(&format!(
                "[... {omitted_messages} earlier turns omitted for token budget; call `thread_read` if full detail is needed ...]\n\n"
            ));
        }
        if !selected_indices.is_empty() {
            out.push_str("## Recent Conversation History (Verbatim)\n");
            for (_, formatted) in selected_indices {
                out.push_str(&formatted);
            }
        }

        let estimated_tokens = out.len().div_ceil(4);
        PortableHandoffBundle {
            rendered_context: out,
            estimated_tokens,
            included_messages,
            omitted_messages,
            included_work_steps,
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("... [truncated]");
    out
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use opensui_protocol::{CreatedBy, MessageRole, WorkStepKind};

    use super::*;

    #[test]
    fn preserves_goal_recent_turns_work_steps_and_redacts_secrets() {
        let reg = RedactionRegistry::new();
        reg.register_secret("secret-canary-handoff-42");
        let svc = ContextHandoffService::new(1024, reg);

        let mut msgs = vec![ThreadMessage {
            id: "m0".into(),
            thread_id: "t1".into(),
            seq: 1,
            session_epoch: 1,
            role: MessageRole::User,
            created_by: CreatedBy::User,
            content: "Port iOS Auth to Android Kotlin".into(),
            metadata: serde_json::json!({}),
            created_at: Utc::now(),
        }];
        for i in 2..=30 {
            msgs.push(ThreadMessage {
                id: format!("m{i}"),
                thread_id: "t1".into(),
                seq: i,
                session_epoch: 1,
                role: MessageRole::Assistant,
                created_by: CreatedBy::Agent,
                content: format!(
                    "Turn #{i}: detail={} secret=secret-canary-handoff-42",
                    "x".repeat(250)
                ),
                metadata: serde_json::json!({}),
                created_at: Utc::now(),
            });
        }
        let steps = vec![WorkStep {
            id: "w1".into(),
            thread_id: "t1".into(),
            seq: 1,
            kind: WorkStepKind::VerifyResult,
            summary: "cargo test passed (12/12)".into(),
            details: serde_json::json!({}),
            created_at: Utc::now(),
        }];

        let bundle = svc.build_handoff(
            "Android Port",
            RuntimeInstructionsProfile::Orchestrator,
            &msgs,
            &steps,
        );
        assert!(bundle
            .rendered_context
            .contains("Port iOS Auth to Android Kotlin"));
        assert!(bundle.rendered_context.contains("cargo test passed"));
        assert!(bundle.rendered_context.contains("Turn #30"));
        assert!(bundle.omitted_messages > 0);
        assert!(!bundle.rendered_context.contains("secret-canary-handoff-42"));
        assert!(bundle.estimated_tokens <= 1200);
    }
}
