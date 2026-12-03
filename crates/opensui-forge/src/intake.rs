use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::types::{sha256_hex, ActorIdentity, ForgeEventFacts};

pub const DEFAULT_APPEND_BOUNDED_BYTES: usize = 64 * 1024;
pub const DEFAULT_CHAIN_LOOP_THRESHOLD: u32 = 5;
pub const DEFAULT_CHAIN_WINDOW_MINUTES: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoalescePolicy {
    LatestWins,
    AppendBounded,
    DropIfRedundant,
}

impl CoalescePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LatestWins => "latest_wins",
            Self::AppendBounded => "append_bounded",
            Self::DropIfRedundant => "drop_if_redundant",
        }
    }

    pub fn from_str_lossy(value: &str) -> Self {
        match value {
            "append_bounded" => Self::AppendBounded,
            "drop_if_redundant" => Self::DropIfRedundant,
            _ => Self::LatestWins,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryOutcome {
    Started,
    Waiting,
    Skipped,
    DeadLettered,
    Coalesced,
}

impl DeliveryOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Waiting => "waiting",
            Self::Skipped => "skipped",
            Self::DeadLettered => "dead_lettered",
            Self::Coalesced => "coalesced",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeSkipReason {
    Signature,
    Replay,
    Filter,
    SelfEcho,
    ChainLoop,
    Offline,
    Refused,
    RateLimited,
    Redundant,
}

impl IntakeSkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signature => "signature",
            Self::Replay => "replay",
            Self::Filter => "filter",
            Self::SelfEcho => "self",
            Self::ChainLoop => "chain",
            Self::Offline => "offline",
            Self::Refused => "refused",
            Self::RateLimited => "rate_limited",
            Self::Redundant => "redundant",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeVerdict {
    Process {
        coalesce_key: Option<String>,
    },
    Coalesce {
        coalesce_key: String,
        merged_payload: serde_json::Value,
    },
    Skip {
        reason: IntakeSkipReason,
        detail: String,
    },
}

impl IntakeVerdict {
    pub fn should_start_work(&self) -> bool {
        matches!(self, Self::Process { .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntakeGuardInput {
    pub facts: ForgeEventFacts,
    pub coalesce_policy: CoalescePolicy,
    pub target_busy: bool,
    pub existing_waiting_payload: Option<serde_json::Value>,
    pub response_object_ids: HashSet<String>,
    pub bot_caused_events_in_window: u32,
    pub chain_loop_threshold: u32,
    pub public_repository: bool,
    pub explicitly_allowed_public_actor: bool,
    pub max_append_bytes: usize,
}

impl IntakeGuardInput {
    pub fn new(facts: ForgeEventFacts) -> Self {
        Self {
            facts,
            coalesce_policy: CoalescePolicy::LatestWins,
            target_busy: false,
            existing_waiting_payload: None,
            response_object_ids: HashSet::new(),
            bot_caused_events_in_window: 0,
            chain_loop_threshold: DEFAULT_CHAIN_LOOP_THRESHOLD,
            public_repository: false,
            explicitly_allowed_public_actor: false,
            max_append_bytes: DEFAULT_APPEND_BOUNDED_BYTES,
        }
    }
}

/// Evaluate the deterministic two-tier loop guard and public-repository write guard.
/// This function is pure; durable replay dedupe is enforced by `repo.rs` in SQLite.
pub fn evaluate_intake_guard(input: &IntakeGuardInput) -> IntakeVerdict {
    if is_self_echo(&input.facts, &input.response_object_ids) {
        return IntakeVerdict::Skip {
            reason: IntakeSkipReason::SelfEcho,
            detail: "event object id was produced by a recorded OpenSUI forge action".into(),
        };
    }

    if let Some(actor) = &input.facts.actor {
        if let Err(detail) = guard_public_repo_write(
            input.public_repository,
            actor,
            input.explicitly_allowed_public_actor,
        ) {
            return IntakeVerdict::Skip {
                reason: IntakeSkipReason::Refused,
                detail,
            };
        }

        if actor.is_bot && input.bot_caused_events_in_window >= input.chain_loop_threshold {
            return IntakeVerdict::Skip {
                reason: IntakeSkipReason::ChainLoop,
                detail: format!(
                    "bot-caused chain threshold {} reached in rolling window",
                    input.chain_loop_threshold
                ),
            };
        }
    }

    let coalesce_key = input
        .facts
        .coalesce_key
        .clone()
        .or_else(|| default_coalesce_key(&input.facts));
    if input.target_busy {
        if let Some(key) = coalesce_key.clone() {
            let existing = input
                .existing_waiting_payload
                .clone()
                .unwrap_or(serde_json::Value::Null);
            match coalesce_payload(
                input.coalesce_policy,
                &existing,
                &input.facts.payload,
                input.max_append_bytes,
            ) {
                PayloadCoalesce::Redundant => {
                    return IntakeVerdict::Skip {
                        reason: IntakeSkipReason::Redundant,
                        detail: "semantic payload is unchanged".into(),
                    };
                }
                PayloadCoalesce::Merged(merged_payload) => {
                    return IntakeVerdict::Coalesce {
                        coalesce_key: key,
                        merged_payload,
                    };
                }
            }
        }
    }

    IntakeVerdict::Process { coalesce_key }
}

pub fn is_self_echo(facts: &ForgeEventFacts, response_object_ids: &HashSet<String>) -> bool {
    if response_object_ids.is_empty() {
        return false;
    }
    facts
        .caused_object_ids
        .iter()
        .any(|id| response_object_ids.contains(id))
}

pub fn default_coalesce_key(facts: &ForgeEventFacts) -> Option<String> {
    let repository = facts.repository.as_ref()?;
    let object_key = facts.object_key.as_ref()?;
    Some(format!(
        "{}:{}:{}:{}",
        facts.provider,
        repository,
        object_kind_str(facts.object_kind),
        object_key
    ))
}

fn object_kind_str(kind: crate::types::ForgeObjectKind) -> &'static str {
    use crate::types::ForgeObjectKind::*;
    match kind {
        Issue => "issue",
        PullRequest => "pull_request",
        Comment => "comment",
        Review => "review",
        ReviewThread => "review_thread",
        CheckRun => "check_run",
        CheckSuite => "check_suite",
        WorkflowRun => "workflow_run",
        Push => "push",
        External => "external",
        Unknown => "unknown",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PayloadCoalesce {
    Merged(serde_json::Value),
    Redundant,
}

pub fn coalesce_payload(
    policy: CoalescePolicy,
    existing: &serde_json::Value,
    incoming: &serde_json::Value,
    max_append_bytes: usize,
) -> PayloadCoalesce {
    if payload_semantic_hash(existing) == payload_semantic_hash(incoming) {
        return PayloadCoalesce::Redundant;
    }

    match policy {
        CoalescePolicy::LatestWins => PayloadCoalesce::Merged(incoming.clone()),
        CoalescePolicy::DropIfRedundant => PayloadCoalesce::Merged(incoming.clone()),
        CoalescePolicy::AppendBounded => {
            let mut items = Vec::new();
            match existing {
                serde_json::Value::Null => {}
                serde_json::Value::Array(array) => items.extend(array.iter().cloned()),
                other => items.push(other.clone()),
            }
            items.push(incoming.clone());

            let mut bounded = serde_json::Value::Array(items);
            while serde_json::to_string(&bounded)
                .map(|s| s.len() > max_append_bytes)
                .unwrap_or(false)
            {
                let serde_json::Value::Array(array) = &mut bounded else {
                    break;
                };
                if array.len() <= 1 {
                    break;
                }
                array.remove(0);
            }
            PayloadCoalesce::Merged(bounded)
        }
    }
}

pub fn payload_semantic_hash(payload: &serde_json::Value) -> String {
    // serde_json::Map preserves deterministic key ordering for hashing purposes in practice;
    // stringify plus SHA-256 is intentionally stable across process restarts.
    let canonical = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
    sha256_hex(canonical.as_bytes())
}

/// Guard autonomous writes in public repositories. Owner/member/collaborator actors are
/// authorized. Explicit allowlisting can include trusted external contributors, but the
/// control plane must make that decision outside the prompt.
pub fn guard_public_repo_write(
    public_repository: bool,
    actor: &ActorIdentity,
    explicitly_allowed: bool,
) -> Result<(), String> {
    if !public_repository || explicitly_allowed || actor.association.has_write_authority() {
        return Ok(());
    }
    Err(format!(
        "actor association {:?} is not authorized to trigger autonomous writes in a public repository",
        actor.association
    ))
}

/// Deterministically parse `/opensui ...` or `@opensui ...` only when it is the first
/// non-whitespace token. The LLM is never used to infer whether external text is a command.
pub fn parse_control_command(body: &str, command_name: &str) -> Option<String> {
    let trimmed = body.trim_start();
    let slash = format!("/{command_name}");
    let mention = format!("@{command_name}");
    for prefix in [slash, mention] {
        if trimmed.len() >= prefix.len()
            && trimmed
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
        {
            let rest = &trimmed[prefix.len()..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some(rest.trim().to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ActorIdentity, AuthorAssociation, ForgeObjectKind};

    fn facts(payload: serde_json::Value) -> ForgeEventFacts {
        ForgeEventFacts {
            provider: "github".into(),
            event_type: "issue_comment".into(),
            delivery_id: "delivery-1".into(),
            action: Some("created".into()),
            host: Some("github.com".into()),
            repository: Some("org/repo".into()),
            object_kind: ForgeObjectKind::Comment,
            object_key: Some("comment-1".into()),
            actor: Some(ActorIdentity {
                login: "contributor".into(),
                is_bot: false,
                association: AuthorAssociation::Contributor,
            }),
            caused_object_ids: vec!["comment-1".into()],
            occurred_at: None,
            semantic_event_key: None,
            coalesce_key: Some("github:org/repo:pull_request:42".into()),
            payload,
        }
    }

    #[test]
    fn self_echo_is_suppressed_by_response_object_id() {
        let mut input = IntakeGuardInput::new(facts(serde_json::json!({"x":1})));
        input.response_object_ids.insert("comment-1".into());
        let verdict = evaluate_intake_guard(&input);
        assert!(matches!(
            verdict,
            IntakeVerdict::Skip {
                reason: IntakeSkipReason::SelfEcho,
                ..
            }
        ));
    }

    #[test]
    fn public_repo_non_member_write_is_refused() {
        let mut input = IntakeGuardInput::new(facts(serde_json::json!({"x":1})));
        input.public_repository = true;
        let verdict = evaluate_intake_guard(&input);
        assert!(matches!(
            verdict,
            IntakeVerdict::Skip {
                reason: IntakeSkipReason::Refused,
                ..
            }
        ));
    }

    #[test]
    fn public_repo_collaborator_is_allowed() {
        let mut f = facts(serde_json::json!({"x":1}));
        f.actor = Some(ActorIdentity {
            login: "teammate".into(),
            is_bot: false,
            association: AuthorAssociation::Collaborator,
        });
        let mut input = IntakeGuardInput::new(f);
        input.public_repository = true;
        assert!(evaluate_intake_guard(&input).should_start_work());
    }

    #[test]
    fn bot_chain_guard_trips_after_threshold() {
        let mut f = facts(serde_json::json!({"x":1}));
        f.actor = Some(ActorIdentity {
            login: "other-bot[bot]".into(),
            is_bot: true,
            association: AuthorAssociation::None,
        });
        f.caused_object_ids.clear();
        let mut input = IntakeGuardInput::new(f);
        input.bot_caused_events_in_window = 5;
        input.chain_loop_threshold = 5;
        assert!(matches!(
            evaluate_intake_guard(&input),
            IntakeVerdict::Skip {
                reason: IntakeSkipReason::ChainLoop,
                ..
            }
        ));
    }

    #[test]
    fn latest_wins_and_append_bounded_coalesce_while_busy() {
        let mut input = IntakeGuardInput::new(facts(serde_json::json!({"state":"new"})));
        input.target_busy = true;
        input.existing_waiting_payload = Some(serde_json::json!({"state":"old"}));
        let verdict = evaluate_intake_guard(&input);
        match verdict {
            IntakeVerdict::Coalesce { merged_payload, .. } => {
                assert_eq!(merged_payload, serde_json::json!({"state":"new"}));
            }
            other => panic!("expected coalesce, got {other:?}"),
        }

        input.coalesce_policy = CoalescePolicy::AppendBounded;
        let verdict = evaluate_intake_guard(&input);
        match verdict {
            IntakeVerdict::Coalesce { merged_payload, .. } => {
                assert_eq!(
                    merged_payload,
                    serde_json::json!([{"state":"old"},{"state":"new"}])
                );
            }
            other => panic!("expected append coalesce, got {other:?}"),
        }
    }

    #[test]
    fn deterministic_control_command_parser() {
        assert_eq!(
            parse_control_command("  /OpenSUI fix this please", "opensui"),
            Some("fix this please".into())
        );
        assert_eq!(
            parse_control_command("@opensui retry", "opensui"),
            Some("retry".into())
        );
        assert_eq!(
            parse_control_command("please /opensui retry", "opensui"),
            None
        );
        assert_eq!(parse_control_command("/opensuix retry", "opensui"), None);
    }
}
