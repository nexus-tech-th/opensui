use std::collections::BTreeMap;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

use crate::types::{
    ProbeEvidence, QuotaSnapshot, QuotaUnavailable, QuotaUnit, QuotaWindow, QuotaWindowKind,
};

pub fn get<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| value.get(*key))
}

/// Look up an environment-style key in probe input without forcing callers to
/// duplicate lowercase internal keys and uppercase process-environment names.
pub fn env_lookup<'a>(
    environment: &'a BTreeMap<String, String>,
    keys: &[&str],
) -> Option<&'a String> {
    keys.iter().find_map(|key| {
        environment
            .get(*key)
            .or_else(|| {
                let lowercase = key.to_ascii_lowercase();
                environment.get(&lowercase)
            })
            .or_else(|| {
                let uppercase = key.to_ascii_uppercase();
                environment.get(&uppercase)
            })
    })
}

/// Resolve a non-secret process environment value, preferring the explicit probe
/// input so tests and daemon workers never depend on global mutable environment state.
pub fn env_value(environment: &BTreeMap<String, String>, keys: &[&str]) -> Option<String> {
    env_lookup(environment, keys)
        .cloned()
        .or_else(|| keys.iter().find_map(|key| std::env::var(key).ok()))
}

pub fn f64_at(value: &Value, keys: &[&str]) -> Option<f64> {
    get(value, keys).and_then(|value| match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim_end_matches('%').parse::<f64>().ok(),
        _ => None,
    })
}

pub fn string_at(value: &Value, keys: &[&str]) -> Option<String> {
    get(value, keys).and_then(|value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

pub fn bool_at(value: &Value, keys: &[&str]) -> Option<bool> {
    get(value, keys).and_then(|value| match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(true),
            "false" | "no" | "0" => Some(false),
            _ => None,
        },
        Value::Number(number) => number.as_i64().map(|value| value != 0),
        _ => None,
    })
}

pub fn parse_datetime_value(value: &Value) -> Option<DateTime<Utc>> {
    match value {
        Value::String(text) => parse_datetime_str(text),
        Value::Number(number) => number.as_i64().and_then(|epoch| {
            let millis = if epoch > 10_000_000_000 {
                epoch
            } else {
                epoch * 1000
            };
            Utc.timestamp_millis_opt(millis).single()
        }),
        _ => None,
    }
}

pub fn parse_datetime_str(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    DateTime::parse_from_rfc3339(trimmed)
        .map(|value| value.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S UTC")
                .ok()
                .map(|value| DateTime::<Utc>::from_naive_utc_and_offset(value, Utc))
        })
        .or_else(|| {
            trimmed.parse::<i64>().ok().and_then(|epoch| {
                let millis = if epoch > 10_000_000_000 {
                    epoch
                } else {
                    epoch * 1000
                };
                Utc.timestamp_millis_opt(millis).single()
            })
        })
}

pub fn datetime_at(value: &Value, keys: &[&str]) -> Option<DateTime<Utc>> {
    get(value, keys).and_then(parse_datetime_value)
}

pub fn used_percent_at(value: &Value) -> Option<f64> {
    // Contract-level `usedPercent` and Claude `get_usage` utilization are already
    // 0..100. Streamed Claude utilization is the exception and is multiplied by
    // the Claude adapter before calling this generic parser.
    if let Some(used) = f64_at(
        value,
        &[
            "used_percent",
            "usedPercent",
            "utilization",
            "percent",
            "used",
        ],
    ) {
        return Some(used.clamp(0.0, 100.0));
    }
    if let Some(remaining) = f64_at(
        value,
        &["remaining_percent", "remainingPercent", "remaining"],
    ) {
        return Some((100.0 - remaining).clamp(0.0, 100.0));
    }
    // Amount-based budgets (especially monthly spend) can be normalized without
    // provider-specific rounding assumptions.
    let used_amount = f64_at(
        value,
        &["used_amount", "usedAmount", "used_credits", "usedCredits"],
    );
    let limit_amount = f64_at(
        value,
        &[
            "limit_amount",
            "limitAmount",
            "monthly_limit",
            "monthlyLimit",
            "limit",
        ],
    );
    match (used_amount, limit_amount) {
        (Some(used), Some(limit)) if limit > 0.0 => Some((used / limit * 100.0).clamp(0.0, 100.0)),
        _ => None,
    }
}

pub fn duration_mins_at(value: &Value) -> Option<u32> {
    f64_at(
        value,
        &[
            "window_duration_mins",
            "windowDurationMins",
            "window_minutes",
            "windowMinutes",
            "duration_mins",
            "durationMins",
        ],
    )
    .map(|value| value.round().max(0.0) as u32)
}

pub fn string_list_at(value: &Value, keys: &[&str]) -> Option<Vec<String>> {
    get(value, keys).and_then(|value| match value {
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
        ),
        Value::String(item) => Some(vec![item.clone()]),
        _ => None,
    })
}

pub fn window_from_value(
    id: &str,
    label: &str,
    fallback_duration_mins: Option<u32>,
    value: &Value,
) -> Option<QuotaWindow> {
    let (object, inline_percent) = match value {
        Value::Object(_) => (value.clone(), None),
        Value::Number(number) => (serde_json::json!({}), number.as_f64()),
        Value::String(text) => (
            serde_json::json!({}),
            text.trim_end_matches('%').parse::<f64>().ok(),
        ),
        _ => return None,
    };
    let used_percent = inline_percent.or_else(|| used_percent_at(&object))?;
    let duration = duration_mins_at(&object).or(fallback_duration_mins);
    let used_amount = f64_at(&object, &["used_amount", "usedAmount"]);
    let limit_amount = f64_at(&object, &["limit_amount", "limitAmount", "limit"]);
    let unit = match string_at(&object, &["unit"]).as_deref() {
        Some("requests") => QuotaUnit::Requests,
        Some("tokens") => QuotaUnit::Tokens,
        Some("credits") => QuotaUnit::Credits,
        Some("usd") => QuotaUnit::Usd,
        Some("gpu_seconds") | Some("gpuSeconds") => QuotaUnit::GpuSeconds,
        _ => QuotaUnit::PercentOnly,
    };
    Some(QuotaWindow {
        id: string_at(&object, &["id"]).unwrap_or_else(|| id.to_string()),
        kind: QuotaWindowKind::from_duration_mins(duration),
        label: string_at(&object, &["label"]).unwrap_or_else(|| label.to_string()),
        used_percent,
        resets_at: datetime_at(
            &object,
            &["resets_at", "resetsAt", "reset_at", "resetAt", "reset"],
        ),
        window_duration_mins: duration,
        model_ids: string_list_at(&object, &["model_ids", "modelIds", "models"]),
        provider_ids: string_list_at(&object, &["provider_ids", "providerIds"]),
        unit,
        used_amount,
        limit_amount,
    })
}

pub fn unavailable_snapshot(
    account_id: &str,
    evidence: ProbeEvidence,
    reason: &str,
    message: Option<String>,
    checked_at: DateTime<Utc>,
) -> QuotaSnapshot {
    QuotaSnapshot {
        provider_account_id: account_id.to_string(),
        checked_at,
        windows: Vec::new(),
        reset_credits: None,
        zero_spend_cap: false,
        evidence,
        staleness_seconds: 0,
        unavailable: Some(QuotaUnavailable {
            reason: reason.to_string(),
            message,
        }),
        raw_hash: None,
    }
}

pub fn deep_merge_preserving_existing(previous: &Value, sparse: &Value) -> Value {
    match (previous, sparse) {
        (Value::Object(old), Value::Object(new)) => {
            let mut merged = old.clone();
            for (key, value) in new {
                let next = match merged.get(key) {
                    Some(existing) => deep_merge_preserving_existing(existing, value),
                    None => value.clone(),
                };
                merged.insert(key.clone(), next);
            }
            Value::Object(merged)
        }
        // Scalar and array fields present in a sparse update are authoritative replacements;
        // absent object fields above are retained.
        (_, new) => new.clone(),
    }
}
