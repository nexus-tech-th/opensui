use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::error::{QuotaError, QuotaResult};
use crate::probe::{
    FailureClass, FailureClassification, ProviderFailure, ProviderQuotaProbe, ProviderStreamEvent,
    QuotaProbeInput, QuotaProbeOutput, QuotaWindowUpdate,
};
use crate::types::{ProbeEvidence, QuotaSnapshot, QuotaWindow};

use super::util;

/// Claude subscription quota probe. The transport-specific control IPC caller injects
/// the non-secret usage payload through `claude_usage_json`; parsing and stream ingestion
/// live here so no model prompt is ever burned merely to measure quota.
#[derive(Debug, Default)]
pub struct ClaudeQuotaProbe;

fn spend_money_percent(value: &Value) -> Option<f64> {
    let read_money = |key: &str| -> Option<(f64, f64)> {
        let money = value.get(key)?;
        let amount = util::f64_at(money, &["amount_minor", "amountMinor", "amount"])?;
        let exponent = util::f64_at(money, &["exponent"]).unwrap_or(2.0);
        Some((amount, exponent))
    };
    let (used, used_exp) = read_money("used")?;
    let (limit, limit_exp) = read_money("limit")?;
    if used_exp != limit_exp || limit <= 0.0 {
        return None;
    }
    Some((used / limit * 100.0).clamp(0.0, 100.0))
}

impl ClaudeQuotaProbe {
    pub fn new() -> Self {
        Self
    }

    pub fn parse_usage_payload(
        payload: &Value,
        account_id: &str,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<QuotaSnapshot> {
        let rate_limits = payload
            .get("rate_limits")
            .or_else(|| payload.get("rateLimits"))
            .unwrap_or(payload);
        let payload = rate_limits;
        let mut windows = Vec::new();
        for (key, id, label, duration) in [
            ("five_hour", "five_hour", "Session · five hour", Some(300)),
            ("fiveHour", "five_hour", "Session · five hour", Some(300)),
            ("seven_day", "seven_day", "Weekly", Some(10_080)),
            ("sevenDay", "seven_day", "Weekly", Some(10_080)),
        ] {
            if let Some(value) = payload.get(key) {
                if let Some(window) = util::window_from_value(id, label, duration, value) {
                    if !windows.iter().any(|existing: &QuotaWindow| existing.id == window.id) {
                        windows.push(window);
                    }
                }
            }
        }

        if let Some(model_scoped) = payload
            .get("model_scoped")
            .or_else(|| payload.get("modelScoped"))
        {
            match model_scoped {
                Value::Object(map) => {
                    for (model, value) in map {
                        if let Some(mut window) = util::window_from_value(
                            &format!("seven_day_{}", crate::types::quota_scope_token(model.as_str())),
                            &format!("Weekly · {model}"),
                            Some(10_080),
                            value,
                        ) {
                            window.model_ids = Some(vec![model.clone()]);
                            windows.push(window);
                        }
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        let model = util::string_at(item, &["display_name", "displayName", "model", "model_id", "modelId"])
                            .unwrap_or_else(|| "unknown".to_string());
                        if let Some(mut window) = util::window_from_value(
                            &format!("seven_day_{}", crate::types::quota_scope_token(model.as_str())),
                            &format!("Weekly · {model}"),
                            Some(10_080),
                            item,
                        ) {
                            window.model_ids = Some(vec![model]);
                            windows.push(window);
                        }
                    }
                }
                _ => {}
            }
        }

        for key in ["extra_usage", "extraUsage", "spend"] {
            if let Some(value) = payload.get(key) {
                let mut synthetic = value.clone();
                if synthetic.get("used_percent").is_none() && synthetic.get("usedPercent").is_none() {
                    let amount_percent = match (
                        util::f64_at(value, &["used_credits", "usedCredits"]),
                        util::f64_at(value, &["monthly_limit", "monthlyLimit"]),
                    ) {
                        (Some(used), Some(limit)) if limit > 0.0 => Some(used / limit * 100.0),
                        _ => spend_money_percent(value),
                    };
                    if let Some(percent) = amount_percent {
                        synthetic["used_percent"] = serde_json::json!(percent);
                    }
                }
                if let Some(mut window) =
                    util::window_from_value("monthly_spend", "Monthly spend", None, &synthetic)
                {
                    window.kind = crate::types::QuotaWindowKind::BillingPeriod;
                    window.unit = crate::types::QuotaUnit::Usd;
                    windows.push(window);
                }
            }
        }

        if windows.is_empty() {
            return Err(QuotaError::InvalidInput(
                "Claude usage payload contained no recognized quota windows".to_string(),
            ));
        }

        let zero_spend_cap = util::bool_at(payload, &["zero_spend_cap", "zeroSpendCap"])
            .unwrap_or(false)
            || payload
                .get("spend")
                .and_then(|spend| util::f64_at(spend, &["remaining", "remaining_amount", "remainingAmount"]))
                .is_some_and(|remaining| remaining <= 0.0);

        Ok(QuotaSnapshot {
            provider_account_id: account_id.to_string(),
            checked_at,
            windows,
            reset_credits: None,
            zero_spend_cap,
            evidence: ProbeEvidence::NativeExact,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        })
    }

    fn parse_rate_limit_payload(payload: &Value) -> Option<QuotaWindowUpdate> {
        let nested = payload
            .get("rate_limit_info")
            .or_else(|| payload.get("rateLimitInfo"))
            .or_else(|| payload.get("rate_limit_event"))
            .or_else(|| payload.get("rateLimitEvent"))
            .or_else(|| payload.get("rate_limit"))
            .or_else(|| payload.get("rateLimit"))
            .unwrap_or(payload);

        // Claude stream utilization is a 0..1 ratio, unlike get_usage which is
        // already 0..100. Newer CLIs nest per-window data in unifiedWindows.
        if let Some(unified) = nested
            .get("unified_windows")
            .or_else(|| nested.get("unifiedWindows"))
        {
            let requested = util::string_at(nested, &["rateLimitType", "rate_limit_type", "type"]);
            let candidates: Vec<(&str, &Value)> = if let Some(requested) = requested.as_deref() {
                unified.get(requested).map(|value| (requested, value)).into_iter().collect()
            } else {
                ["five_hour", "seven_day"]
                    .iter()
                    .filter_map(|key| unified.get(*key).map(|value| (*key, value)))
                    .collect()
            };
            if let Some((window_id, window)) = candidates.into_iter().next() {
                let ratio = util::f64_at(window, &["utilization"])?;
                return Some(QuotaWindowUpdate {
                    window_id: window_id.to_string(),
                    label: Some(if window_id == "seven_day" { "Weekly".into() } else { "Session".into() }),
                    used_percent: Some((ratio * 100.0).clamp(0.0, 100.0)),
                    resets_at: util::datetime_at(window, &["resets_at", "resetsAt", "reset_at", "resetAt"]),
                    window_duration_mins: Some(if window_id == "seven_day" { 10_080 } else { 300 }),
                    model_ids: None,
                    provider_ids: None,
                    used_amount: None,
                    limit_amount: None,
                    evidence: Some(ProbeEvidence::StreamedEvent),
                    exhausted: Some(ratio >= 1.0),
                });
            }
        }

        let window_id = util::string_at(nested, &["rateLimitType", "rate_limit_type", "window_id", "windowId", "id"])
            .unwrap_or_else(|| "five_hour".to_string());
        let stream_ratio = util::f64_at(nested, &["utilization"]);
        let used_percent = stream_ratio
            .map(|ratio| (ratio * 100.0).clamp(0.0, 100.0))
            .or_else(|| util::used_percent_at(nested))
            .or_else(|| {
                util::string_at(nested, &["status"]).and_then(|status| {
                    if status.eq_ignore_ascii_case("rejected") {
                        Some(100.0)
                    } else {
                        None
                    }
                })
            })?;
        Some(QuotaWindowUpdate {
            window_id,
            label: util::string_at(nested, &["label"]),
            used_percent: Some(used_percent),
            resets_at: util::datetime_at(
                nested,
                &["resets_at", "resetsAt", "reset_at", "resetAt"],
            ),
            window_duration_mins: util::duration_mins_at(nested),
            model_ids: util::string_list_at(nested, &["model_ids", "modelIds"]),
            provider_ids: None,
            used_amount: util::f64_at(nested, &["used_amount", "usedAmount"]),
            limit_amount: util::f64_at(nested, &["limit_amount", "limitAmount"]),
            evidence: Some(ProbeEvidence::StreamedEvent),
            exhausted: Some(used_percent >= 100.0),
        })
    }

}

#[async_trait]
impl ProviderQuotaProbe for ClaudeQuotaProbe {
    fn kind(&self) -> &'static str {
        "claude"
    }

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        let checked_at = Utc::now();
        if let Some(encoded) = input.instance_environment.get("claude_usage_json") {
            let payload: Value = serde_json::from_str(encoded)?;
            return Ok(QuotaProbeOutput::new(Self::parse_usage_payload(
                &payload,
                &input.provider_account.id,
                checked_at,
            )?));
        }
        if let Some(path) = input.instance_environment.get("claude_usage_path") {
            let encoded = tokio::fs::read_to_string(path).await?;
            let payload: Value = serde_json::from_str(&encoded)?;
            return Ok(QuotaProbeOutput::new(Self::parse_usage_payload(
                &payload,
                &input.provider_account.id,
                checked_at,
            )?));
        }
        Ok(QuotaProbeOutput::new(util::unavailable_snapshot(
            &input.provider_account.id,
            ProbeEvidence::Unavailable,
            "unsupported",
            Some(
                "no local Claude control usage payload was supplied; OpenSUI never burns a model prompt to probe quota"
                    .to_string(),
            ),
            checked_at,
        )))
    }

    fn parse_stream_event(&self, event: &ProviderStreamEvent) -> Option<QuotaWindowUpdate> {
        if !event.event_type.contains("rate_limit")
            && event.payload.get("rate_limit_event").is_none()
            && event.payload.get("rateLimitEvent").is_none()
        {
            return None;
        }
        Self::parse_rate_limit_payload(&event.payload)
    }

    fn classify_failure(&self, failure: &ProviderFailure) -> FailureClassification {
        let message = failure.message.to_ascii_lowercase();
        let is_usage_limit = failure.status_code == Some(429)
            || message.contains("rate limit")
            || message.contains("usage limit")
            || message.contains("quota");
        if !is_usage_limit {
            return FailureClassification::unknown();
        }
        let reset_at = crate::probes::codex::CodexQuotaProbe::parse_reset_text(
            &failure.message,
            failure.occurred_at,
        );
        FailureClassification {
            class: FailureClass::UsageLimit,
            reset_at,
            retry_after_seconds: None,
            confidence: if reset_at.is_some() {
                ProbeEvidence::InferredFromError
            } else {
                ProbeEvidence::StreamedEvent
            },
            shared_quota_pool_hint: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_five_hour_seven_day_and_model_scoped_windows() {
        let now = Utc::now();
        let payload = serde_json::json!({
            "five_hour": {"usedPercent": 100, "resetsAt": "2030-01-01T00:00:00Z"},
            "seven_day": {"usedPercent": 42, "resetsAt": "2030-01-08T00:00:00Z"},
            "model_scoped": {
                "sonnet": {"usedPercent": 25, "resetsAt": "2030-01-08T00:00:00Z"}
            }
        });
        let snapshot = ClaudeQuotaProbe::parse_usage_payload(&payload, "acct", now).unwrap();
        assert!(snapshot
            .windows
            .iter()
            .any(|window| window.id == "five_hour" && window.used_percent == 100.0));
        assert!(snapshot
            .windows
            .iter()
            .any(|window| window.id == "seven_day" && window.used_percent == 42.0));
        assert!(snapshot
            .windows
            .iter()
            .any(|window| window.model_ids.as_deref() == Some(&["sonnet".to_string()])));
    }

    #[test]
    fn parses_streamed_rate_limit_event() {
        let probe = ClaudeQuotaProbe::new();
        let event = ProviderStreamEvent {
            provider: "claude-code".into(),
            event_type: "rate_limit_event".into(),
            payload: serde_json::json!({
                "status": "rejected",
                "window_id": "five_hour",
                "resetAt": "2030-01-01T00:00:00Z"
            }),
            observed_at: Utc::now(),
        };
        let update = probe.parse_stream_event(&event).unwrap();
        assert_eq!(update.used_percent, Some(100.0));
        assert!(update.resets_at.is_some());
    }

    #[test]
    fn get_usage_utilization_is_percent_but_stream_utilization_is_ratio() {
        let now = Utc::now();
        let payload = serde_json::json!({
            "five_hour": {"utilization": 2, "resets_at": "2030-01-01T00:00:00Z"},
            "seven_day": {"utilization": 36, "resets_at": "2030-01-08T00:00:00Z"},
            "model_scoped": [{"display_name":"Sonnet", "utilization": 42, "resets_at":"2030-01-08T00:00:00Z"}]
        });
        let snapshot = ClaudeQuotaProbe::parse_usage_payload(&payload, "acct", now).unwrap();
        assert_eq!(snapshot.windows[0].used_percent, 2.0);
        assert!(snapshot.windows.iter().any(|window| window.label == "Weekly · Sonnet"));

        let probe = ClaudeQuotaProbe::new();
        let event = ProviderStreamEvent {
            provider: "claude-code".into(),
            event_type: "rate_limit_event".into(),
            payload: serde_json::json!({
                "rate_limit_info": {
                    "rateLimitType": "five_hour",
                    "utilization": 0.49,
                    "resetsAt": 1_893_456_000
                }
            }),
            observed_at: now,
        };
        let update = probe.parse_stream_event(&event).unwrap();
        assert_eq!(update.used_percent, Some(49.0));
    }

}
