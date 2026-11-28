use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::pricing::TokenUsage;
use crate::probes::util;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptUsageRecord {
    pub dedupe_key: String,
    pub usage: TokenUsage,
    pub provider_reported_cost_usd: Option<f64>,
    pub occurred_at: Option<DateTime<Utc>>,
    pub model: Option<String>,
    pub service_tier: Option<String>,
}

/// Claude assistant content blocks can repeat the same `message.id + requestId`
/// usage object. That pair is the authoritative dedupe key.
pub fn parse_claude_transcript_record(record: &Value) -> Option<TranscriptUsageRecord> {
    if record
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|record_type| record_type != "assistant")
    {
        return None;
    }
    let message = record.get("message").unwrap_or(record);
    let usage = message.get("usage")?;
    let message_id = util::string_at(message, &["id"])
        .or_else(|| util::string_at(record, &["message_id", "messageId"]))?;
    let request_id = util::string_at(record, &["requestId", "request_id"])
        .or_else(|| util::string_at(message, &["requestId", "request_id"]))
        .unwrap_or_else(|| "unknown-request".to_string());
    let input = json_i64(usage, &["input_tokens", "inputTokens"]);
    let cache_read = json_i64(usage, &["cache_read_input_tokens", "cacheReadInputTokens"]);
    let cache_write = json_i64(
        usage,
        &["cache_creation_input_tokens", "cacheCreationInputTokens"],
    );
    let output = json_i64(usage, &["output_tokens", "outputTokens"]);
    let cache_write_1h = usage
        .get("cache_creation")
        .map(|split| {
            json_i64(
                split,
                &["ephemeral_1h_input_tokens", "ephemeral1hInputTokens"],
            )
        })
        .unwrap_or(0);
    let model = util::string_at(message, &["model"]);
    if model.as_deref() == Some("<synthetic>") {
        return None;
    }
    Some(TranscriptUsageRecord {
        dedupe_key: format!("claude:{message_id}:{request_id}"),
        usage: TokenUsage {
            uncached_input_tokens: input.max(0),
            cached_input_tokens: cache_read.max(0),
            cache_creation_tokens: cache_write.max(0),
            cache_creation_1h_tokens: cache_write_1h.max(0),
            output_tokens: output.max(0),
            reasoning_tokens: 0,
        },
        provider_reported_cost_usd: util::f64_at(message, &["costUSD", "cost_usd", "costUsd"])
            .or_else(|| util::f64_at(record, &["costUSD", "cost_usd", "costUsd"])),
        occurred_at: util::datetime_at(record, &["timestamp", "created_at", "createdAt"]),
        model,
        service_tier: None,
    })
}

/// Parse Codex's inclusive token channels. `input_tokens` already contains cached
/// input and cache writes, so uncached input is derived by subtraction.
pub fn parse_codex_token_usage(usage: &Value) -> Option<TokenUsage> {
    let input = json_i64(usage, &["input_tokens", "inputTokens"]);
    let cached = json_i64(usage, &["cached_input_tokens", "cachedInputTokens"]);
    let cache_write = json_i64(
        usage,
        &[
            "cache_write_input_tokens",
            "cacheWriteInputTokens",
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
        ],
    );
    let output = json_i64(usage, &["output_tokens", "outputTokens"]);
    let reasoning = json_i64(
        usage,
        &[
            "reasoning_output_tokens",
            "reasoningOutputTokens",
            "reasoning_tokens",
            "reasoningTokens",
        ],
    )
    .min(output);
    if input == 0 && cached == 0 && cache_write == 0 && output == 0 {
        return None;
    }
    Some(TokenUsage {
        uncached_input_tokens: (input - cached - cache_write).max(0),
        cached_input_tokens: cached.max(0),
        cache_creation_tokens: cache_write.max(0),
        cache_creation_1h_tokens: 0,
        output_tokens: output.max(0),
        reasoning_tokens: reasoning.max(0),
    })
}

/// Parse a Codex request-ledger token usage record. Real rollout files nest the
/// ledger under `payload`; tests and older adapters may pass the ledger object directly.
pub fn parse_codex_usage_record(record: &Value) -> Option<TranscriptUsageRecord> {
    if record
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|record_type| {
            matches!(record_type, "event_msg" | "turn_context" | "session_meta")
        })
    {
        return None;
    }
    let container = record.get("payload").unwrap_or(record);
    let usage = container
        .get("token_usage_record")
        .or_else(|| container.get("tokenUsageRecord"))
        .or_else(|| container.get("usage"))
        .unwrap_or(container);
    let usage = parse_codex_token_usage(usage)?;
    let response_id = util::string_at(container, &["response_id", "responseId"])
        .or_else(|| util::string_at(record, &["response_id", "responseId"]))
        .or_else(|| util::string_at(record, &["id"]))
        .or_else(|| util::string_at(container, &["id"]))?;
    Some(TranscriptUsageRecord {
        dedupe_key: format!("codex:{response_id}"),
        usage,
        provider_reported_cost_usd: util::f64_at(container, &["cost_usd", "costUsd", "costUSD"])
            .or_else(|| util::f64_at(record, &["cost_usd", "costUsd", "costUSD"])),
        occurred_at: util::datetime_at(record, &["timestamp", "created_at", "createdAt"])
            .or_else(|| util::datetime_at(container, &["timestamp", "created_at", "createdAt"])),
        model: util::string_at(container, &["model"])
            .or_else(|| util::string_at(record, &["model"])),
        service_tier: util::string_at(container, &["service_tier", "serviceTier", "speed"])
            .or_else(|| util::string_at(record, &["service_tier", "serviceTier", "speed"])),
    })
}

/// Delta a cumulative counter pair without ever going negative. If compaction,
/// resume, or fork-copying rewinds a counter, the delta is clamped to zero rather
/// than double-counting copied history. Request/response-level dedupe keys remain
/// the authoritative mechanism for capturing later new usage exactly.
pub fn cumulative_delta(previous: &TokenUsage, current: &TokenUsage) -> TokenUsage {
    TokenUsage {
        uncached_input_tokens: channel_delta(
            previous.uncached_input_tokens,
            current.uncached_input_tokens,
        ),
        cached_input_tokens: channel_delta(
            previous.cached_input_tokens,
            current.cached_input_tokens,
        ),
        cache_creation_tokens: channel_delta(
            previous.cache_creation_tokens,
            current.cache_creation_tokens,
        ),
        cache_creation_1h_tokens: channel_delta(
            previous.cache_creation_1h_tokens,
            current.cache_creation_1h_tokens,
        ),
        output_tokens: channel_delta(previous.output_tokens, current.output_tokens),
        reasoning_tokens: channel_delta(previous.reasoning_tokens, current.reasoning_tokens)
            .min(channel_delta(previous.output_tokens, current.output_tokens)),
    }
}

fn channel_delta(previous: i64, current: i64) -> i64 {
    if current >= previous {
        current - previous
    } else {
        0
    }
}

fn json_i64(value: &Value, keys: &[&str]) -> i64 {
    util::f64_at(value, keys).unwrap_or(0.0).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_duplicate_blocks_share_one_dedupe_key() {
        let record = serde_json::json!({
            "requestId": "req-1",
            "message": {
                "id": "msg-1", "model": "claude-sonnet",
                "usage": {"input_tokens": 10, "cache_read_input_tokens": 5, "cache_creation_input_tokens": 2, "output_tokens": 4}
            }
        });
        let first = parse_claude_transcript_record(&record).unwrap();
        let second = parse_claude_transcript_record(&record).unwrap();
        assert_eq!(first.dedupe_key, second.dedupe_key);
        assert_eq!(first.usage.reasoning_tokens, 0);
    }

    #[test]
    fn codex_uncached_input_subtracts_cache_channels_and_reasoning_is_subset() {
        let record = serde_json::json!({
            "response_id": "resp-1",
            "usage": {"input_tokens": 100, "cached_input_tokens": 40, "cache_write_input_tokens": 20, "output_tokens": 30, "reasoning_output_tokens": 12}
        });
        let parsed = parse_codex_usage_record(&record).unwrap();
        assert_eq!(parsed.usage.uncached_input_tokens, 40);
        assert_eq!(parsed.usage.cached_input_tokens, 40);
        assert_eq!(parsed.usage.cache_creation_tokens, 20);
        assert_eq!(parsed.usage.reasoning_tokens, 12);
    }

    #[test]
    fn compaction_rewind_never_produces_negative_or_duplicate_delta() {
        let previous = TokenUsage {
            uncached_input_tokens: 100,
            cached_input_tokens: 50,
            cache_creation_tokens: 20,
            cache_creation_1h_tokens: 0,
            output_tokens: 80,
            reasoning_tokens: 30,
        };
        let rewound = TokenUsage {
            uncached_input_tokens: 20,
            cached_input_tokens: 10,
            cache_creation_tokens: 5,
            cache_creation_1h_tokens: 0,
            output_tokens: 15,
            reasoning_tokens: 5,
        };
        let delta = cumulative_delta(&previous, &rewound);
        assert_eq!(delta.uncached_input_tokens, 0);
        assert_eq!(delta.output_tokens, 0);
        assert!(delta.reasoning_tokens <= delta.output_tokens);
    }
}
