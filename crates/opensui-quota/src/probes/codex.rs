use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::Value;

use crate::error::{QuotaError, QuotaResult};
use crate::probe::{
    FailureClass, FailureClassification, ProviderFailure, ProviderQuotaProbe, ProviderStreamEvent,
    QuotaProbeInput, QuotaProbeOutput, QuotaWindowUpdate,
};
use crate::types::{ProbeEvidence, QuotaSnapshot, QuotaWindow};

use super::util;

/// Codex quota probe and parser for `account/rateLimits/*`, sparse update merges,
/// `x-codex-*` headers, and proxy text fallbacks.
#[derive(Debug, Default)]
pub struct CodexQuotaProbe;

impl CodexQuotaProbe {
    pub fn new() -> Self {
        Self
    }

    pub fn parse_rate_limits_payload(
        payload: &Value,
        account_id: &str,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<QuotaSnapshot> {
        let payload = payload
            .get("rate_limits")
            .or_else(|| payload.get("rateLimits"))
            .or_else(|| payload.get("snapshot"))
            .unwrap_or(payload);
        let mut windows = Vec::new();
        for (key, id, label) in [
            ("primary", "primary", "Primary"),
            ("secondary", "secondary", "Secondary"),
            ("individual", "individual", "Monthly credit limit"),
            ("individualLimit", "individual", "Monthly credit limit"),
        ] {
            if let Some(value) = payload.get(key) {
                if let Some(window) = Self::parse_codex_window(id, label, value) {
                    if !windows.iter().any(|existing: &QuotaWindow| existing.id == window.id) {
                        windows.push(window);
                    }
                }
            }
        }

        // Some hubs emit a direct array of already-normalized windows.
        if let Some(items) = payload.get("windows").and_then(Value::as_array) {
            for item in items {
                let id = util::string_at(item, &["id"]).unwrap_or_else(|| "other".to_string());
                let label = util::string_at(item, &["label"]).unwrap_or_else(|| id.clone());
                if let Some(window) = util::window_from_value(&id, &label, None, item) {
                    windows.push(window);
                }
            }
        }

        if windows.is_empty() {
            return Err(QuotaError::InvalidInput(
                "Codex rate-limit payload contained no recognized windows".to_string(),
            ));
        }

        Ok(QuotaSnapshot {
            provider_account_id: account_id.to_string(),
            checked_at,
            windows,
            reset_credits: None,
            zero_spend_cap: util::bool_at(payload, &["zero_spend_cap", "zeroSpendCap"])
                .unwrap_or(false),
            evidence: ProbeEvidence::NativeExact,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        })
    }

    fn parse_codex_window(id: &str, label: &str, value: &Value) -> Option<QuotaWindow> {
        let duration = util::duration_mins_at(value);
        let mut window = util::window_from_value(id, label, duration, value)?;
        // Do not trust hard-coded labels. Duration reported by the server decides kind.
        window.kind = crate::types::QuotaWindowKind::from_duration_mins(window.window_duration_mins);
        Some(window)
    }

    /// Deep-merge sparse `account/rateLimits/updated` data into the previous payload.
    /// Missing object fields are retained exactly; present scalar fields are replaced.
    pub fn merge_sparse_rate_limits(previous: &Value, sparse_update: &Value) -> Value {
        util::deep_merge_preserving_existing(previous, sparse_update)
    }

    /// Merge sparse updates into an existing canonical snapshot without dropping windows or fields.
    pub fn merge_sparse_snapshot(
        previous: &QuotaSnapshot,
        sparse_update: &Value,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<QuotaSnapshot> {
        let mut updates = Vec::new();
        for key in ["primary", "secondary", "individual_limit", "individualLimit"] {
            if let Some(value) = sparse_update.get(key) {
                let id = if key.starts_with("individual") {
                    "individual_limit"
                } else {
                    key
                };
                let mut update = QuotaWindowUpdate::for_window(id);
                update.used_percent = util::used_percent_at(value);
                update.resets_at = util::datetime_at(
                    value,
                    &["resets_at", "resetsAt", "reset_at", "resetAt", "reset"],
                );
                update.window_duration_mins = util::duration_mins_at(value);
                update.used_amount = util::f64_at(value, &["used_amount", "usedAmount"]);
                update.limit_amount = util::f64_at(value, &["limit_amount", "limitAmount", "limit"]);
                update.label = util::string_at(value, &["label"]);
                update.evidence = Some(ProbeEvidence::StreamedEvent);
                updates.push(update);
            }
        }
        let windows = crate::probe::merge_window_updates(&previous.windows, &updates);
        Ok(QuotaSnapshot {
            provider_account_id: previous.provider_account_id.clone(),
            checked_at,
            windows,
            reset_credits: previous.reset_credits.clone(),
            zero_spend_cap: previous.zero_spend_cap,
            evidence: ProbeEvidence::StreamedEvent,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: previous.raw_hash.clone(),
        })
    }

    /// Parse selected `x-codex-*` headers into sparse updates. Header names are
    /// normalized case-insensitively; unknown headers are ignored.
    pub fn parse_headers(
        headers: &[(String, String)],
        checked_at: DateTime<Utc>,
    ) -> Vec<QuotaWindowUpdate> {
        let mut primary = QuotaWindowUpdate::for_window("primary");
        let mut secondary = QuotaWindowUpdate::for_window("secondary");
        let mut saw_primary = false;
        let mut saw_secondary = false;
        for (name, value) in headers {
            let name = name.to_ascii_lowercase();
            let value = value.trim();
            let (target, suffix, seen) = if let Some(suffix) = name.strip_prefix("x-codex-primary-") {
                (&mut primary, suffix, &mut saw_primary)
            } else if let Some(suffix) = name.strip_prefix("x-codex-secondary-") {
                (&mut secondary, suffix, &mut saw_secondary)
            } else {
                continue;
            };
            *seen = true;
            match suffix {
                "used-percent" | "utilization" => {
                    target.used_percent = value.parse::<f64>().ok().map(|v| v.clamp(0.0, 100.0));
                }
                "remaining-percent" => {
                    target.used_percent = value
                        .parse::<f64>()
                        .ok()
                        .map(|v| (100.0 - v).clamp(0.0, 100.0));
                }
                "reset-at" | "resets-at" => {
                    target.resets_at = util::parse_datetime_str(value);
                }
                "window-duration-mins" | "window-minutes" => {
                    target.window_duration_mins = value.parse::<u32>().ok();
                }
                _ => {}
            }
        }
        let mut updates = Vec::new();
        if saw_primary {
            primary.evidence = Some(ProbeEvidence::StreamedEvent);
            let _ = checked_at;
            updates.push(primary);
        }
        if saw_secondary {
            secondary.evidence = Some(ProbeEvidence::StreamedEvent);
            updates.push(secondary);
        }
        updates
    }

    /// Parse proxy/provider text. Clock times without seconds are rounded up to
    /// the next minute so recovery never resumes early.
    pub fn parse_reset_text(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        Self::parse_reset_text_with_timezone(text, now, Tz::UTC)
    }

    pub fn parse_reset_text_with_timezone(
        text: &str,
        now: DateTime<Utc>,
        timezone: Tz,
    ) -> Option<DateTime<Utc>> {
        Self::parse_try_again_at_in_timezone(text, now, timezone)
            .or_else(|| Self::parse_reset_after(text, now))
    }

    pub fn parse_try_again_at(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        Self::parse_try_again_at_in_timezone(text, now, Tz::UTC)
    }

    /// Parse Codex's local-time forms:
    /// `Try again at 3:37 PM.` and `Try again at Nov 11th, 2026 3:37 PM.`
    /// An optional trailing IANA/common timezone is accepted for hub/proxy variants.
    pub fn parse_try_again_at_in_timezone(
        text: &str,
        now: DateTime<Utc>,
        default_timezone: Tz,
    ) -> Option<DateTime<Utc>> {
        let lower = text.to_ascii_lowercase();
        let marker = lower.find("try again at")?;
        let mut rest = text[marker + "try again at".len()..]
            .trim()
            .trim_end_matches(['.', ',', ';'])
            .to_string();
        if let Some(end) = rest.find('\n') {
            rest.truncate(end);
        }

        if let Ok(exact) = DateTime::parse_from_rfc3339(&rest) {
            return Some(exact.with_timezone(&Utc));
        }

        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() < 2 {
            return None;
        }
        let mut index = 0usize;
        let mut explicit_date = None;
        if let Some(month) = month_number(tokens[0]) {
            if tokens.len() < 5 {
                return None;
            }
            let day = leading_digits(tokens[1]).parse::<u32>().ok()?;
            let year = leading_digits(tokens[2]).parse::<i32>().ok()?;
            explicit_date = NaiveDate::from_ymd_opt(year, month, day);
            index = 3;
        } else if let Ok(date) = NaiveDate::parse_from_str(tokens[0], "%Y-%m-%d") {
            explicit_date = Some(date);
            index = 1;
        }
        if index + 1 >= tokens.len() {
            return None;
        }

        let meridiem = tokens[index + 1].trim_matches(['.', ',', ';']);
        let time_text = format!("{} {}", tokens[index], meridiem);
        let parsed_time = parse_clock_time(&time_text)?;
        let mut tz = default_timezone;
        if index + 2 < tokens.len() {
            if let Some(explicit_tz) = parse_timezone(tokens[index + 2].trim_matches(['.', ',', ';'])) {
                tz = explicit_tz;
            }
        }

        let local_now = now.with_timezone(&tz);
        let date = explicit_date.unwrap_or_else(|| local_now.date_naive());
        let naive = date.and_time(parsed_time);
        let local = match tz.from_local_datetime(&naive) {
            chrono::LocalResult::Single(value) => value,
            // During a DST fall-back repeated hour, choose the later instant so a
            // recovery can never fire before the provider has truly reset.
            chrono::LocalResult::Ambiguous(_, later) => later,
            chrono::LocalResult::None => return None,
        };
        let reset_at = local.with_timezone(&Utc) + Duration::minutes(1);
        // The dateless form is explicitly today in Codex's local timezone. If that
        // instant has already passed, the text is stale and must not trigger resume.
        (reset_at > now).then_some(reset_at)
    }

    pub fn parse_reset_after(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let lower = text.to_ascii_lowercase();
        let marker = lower.find("reset after")?;
        let rest = &lower[marker + "reset after".len()..];
        let mut hours = 0i64;
        let mut minutes = 0i64;
        let mut number = String::new();
        let mut found = false;
        for ch in rest.chars().chain(std::iter::once(' ')) {
            if ch.is_ascii_digit() {
                number.push(ch);
                continue;
            }
            if number.is_empty() {
                continue;
            }
            if ch == 'h' {
                hours = number.parse().ok()?;
                found = true;
                number.clear();
            } else if ch == 'm' {
                minutes = number.parse().ok()?;
                found = true;
                number.clear();
            } else if ch.is_whitespace() {
                // Keep the number: formats often use "2 h 14 m".
            } else {
                number.clear();
            }
        }
        found.then(|| now + Duration::hours(hours) + Duration::minutes(minutes))
    }
}

fn leading_digits(token: &str) -> String {
    token.chars().take_while(|ch| ch.is_ascii_digit()).collect()
}

fn month_number(token: &str) -> Option<u32> {
    match token.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn parse_timezone(token: &str) -> Option<Tz> {
    let token = token.strip_prefix(':').unwrap_or(token);
    match token.to_ascii_uppercase().as_str() {
        "UTC" | "GMT" | "Z" => Some(Tz::UTC),
        "PT" | "PST" | "PDT" => Some(Tz::America__Los_Angeles),
        "MT" | "MST" | "MDT" => Some(Tz::America__Denver),
        "CT" | "CST" | "CDT" => Some(Tz::America__Chicago),
        "ET" | "EST" | "EDT" => Some(Tz::America__New_York),
        "BST" | "UK" => Some(Tz::Europe__London),
        "CET" | "CEST" => Some(Tz::Europe__Paris),
        "ICT" | "THA" => Some(Tz::Asia__Bangkok),
        "JST" => Some(Tz::Asia__Tokyo),
        _ => token.parse::<Tz>().ok(),
    }
}

fn parse_clock_time(text: &str) -> Option<NaiveTime> {
    let normalized = text.trim().to_ascii_uppercase();
    for format in ["%I:%M %p", "%I:%M%p", "%H:%M"] {
        if let Ok(time) = NaiveTime::parse_from_str(&normalized, format) {
            return Some(time);
        }
    }
    None
}

#[async_trait]
impl ProviderQuotaProbe for CodexQuotaProbe {
    fn kind(&self) -> &'static str {
        "codex"
    }

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        let checked_at = Utc::now();
        if let Some(encoded) = input.instance_environment.get("codex_rate_limits_json") {
            let payload: Value = serde_json::from_str(encoded)?;
            return Ok(QuotaProbeOutput::new(Self::parse_rate_limits_payload(
                &payload,
                &input.provider_account.id,
                checked_at,
            )?));
        }
        if let Some(path) = input.instance_environment.get("codex_rate_limits_path") {
            let encoded = tokio::fs::read_to_string(path).await?;
            let payload: Value = serde_json::from_str(&encoded)?;
            return Ok(QuotaProbeOutput::new(Self::parse_rate_limits_payload(
                &payload,
                &input.provider_account.id,
                checked_at,
            )?));
        }
        if let Some(text) = input.instance_environment.get("codex_error_text") {
            let timezone = input
                .instance_environment
                .get("TZ")
                .and_then(|zone| parse_timezone(zone))
                .unwrap_or(Tz::UTC);
            if let Some(reset_at) = Self::parse_reset_text_with_timezone(text, checked_at, timezone) {
                let snapshot = QuotaSnapshot {
                    provider_account_id: input.provider_account.id.clone(),
                    checked_at,
                    windows: vec![QuotaWindow {
                        id: "primary".into(),
                        kind: crate::types::QuotaWindowKind::Other,
                        label: "Inferred reset".into(),
                        used_percent: 100.0,
                        resets_at: Some(reset_at),
                        window_duration_mins: None,
                        model_ids: None,
                        provider_ids: None,
                        unit: crate::types::QuotaUnit::PercentOnly,
                        used_amount: None,
                        limit_amount: None,
                    }],
                    reset_credits: None,
                    zero_spend_cap: false,
                    evidence: ProbeEvidence::InferredFromError,
                    staleness_seconds: 0,
                    unavailable: None,
                    raw_hash: None,
                };
                return Ok(QuotaProbeOutput::new(snapshot));
            }
        }
        Ok(QuotaProbeOutput::new(util::unavailable_snapshot(
            &input.provider_account.id,
            ProbeEvidence::Unavailable,
            "unsupported",
            Some("no Codex rate-limit payload or local snapshot was supplied".to_string()),
            checked_at,
        )))
    }

    fn parse_stream_event(&self, event: &ProviderStreamEvent) -> Option<QuotaWindowUpdate> {
        if !event.event_type.contains("rateLimits") && !event.event_type.contains("rate_limit") {
            return None;
        }
        let payload = &event.payload;
        let key = if payload.get("primary").is_some() {
            "primary"
        } else if payload.get("secondary").is_some() {
            "secondary"
        } else {
            "primary"
        };
        let value = payload.get(key).unwrap_or(payload);
        let mut update = QuotaWindowUpdate::for_window(key);
        update.used_percent = util::used_percent_at(value);
        update.resets_at = util::datetime_at(
            value,
            &["resets_at", "resetsAt", "reset_at", "resetAt", "reset"],
        );
        update.window_duration_mins = util::duration_mins_at(value);
        update.evidence = Some(ProbeEvidence::StreamedEvent);
        update.exhausted = update.used_percent.map(|used| used >= 100.0);
        if update.used_percent.is_some() || update.resets_at.is_some() {
            Some(update)
        } else {
            None
        }
    }

    fn classify_failure(&self, failure: &ProviderFailure) -> FailureClassification {
        let code = failure.code.as_deref().unwrap_or_default();
        let is_limit = code == "usageLimitExceeded"
            || code == "rateLimitExceeded"
            || failure.status_code == Some(429)
            || failure.message.to_ascii_lowercase().contains("try again at");
        if !is_limit {
            return FailureClassification::unknown();
        }
        FailureClassification {
            class: if code == "rateLimitExceeded" {
                FailureClass::RateLimit
            } else {
                FailureClass::UsageLimit
            },
            reset_at: Self::parse_reset_text(&failure.message, failure.occurred_at),
            retry_after_seconds: None,
            confidence: ProbeEvidence::InferredFromError,
            shared_quota_pool_hint: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_merge_preserves_missing_fields_and_uses_latest_exhausted_reset() {
        let previous = serde_json::json!({
            "primary": {"usedPercent": 80, "windowDurationMins": 300, "resetsAt": "2030-01-01T00:00:00Z"},
            "secondary": {"usedPercent": 40, "windowDurationMins": 10080, "resetsAt": "2030-01-08T00:00:00Z"}
        });
        let sparse = serde_json::json!({
            "primary": {"usedPercent": 100}
        });
        let merged = CodexQuotaProbe::merge_sparse_rate_limits(&previous, &sparse);
        assert_eq!(merged["primary"]["windowDurationMins"], 300);
        assert_eq!(merged["primary"]["resetsAt"], "2030-01-01T00:00:00Z");
        assert_eq!(merged["secondary"]["usedPercent"], 40);

        let snapshot = CodexQuotaProbe::parse_rate_limits_payload(&merged, "acct", Utc::now()).unwrap();
        assert_eq!(snapshot.windows.len(), 2);
    }

    #[test]
    fn latest_reset_is_selected_from_all_exhausted_windows() {
        let first = QuotaWindow {
            id: "a".into(),
            kind: crate::types::QuotaWindowKind::Session,
            label: "A".into(),
            used_percent: 100.0,
            resets_at: DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").ok().map(|d| d.with_timezone(&Utc)),
            window_duration_mins: Some(300),
            model_ids: None,
            provider_ids: None,
            unit: crate::types::QuotaUnit::PercentOnly,
            used_amount: None,
            limit_amount: None,
        };
        let mut second = first.clone();
        second.id = "b".into();
        second.resets_at = DateTime::parse_from_rfc3339("2030-01-02T00:00:00Z").ok().map(|d| d.with_timezone(&Utc));
        let reset = crate::types::latest_exhausted_reset_at(&[first, second]).unwrap();
        assert_eq!(reset.to_rfc3339(), "2030-01-02T00:00:00+00:00");
    }

    #[test]
    fn try_again_text_uses_timezone_and_next_minute() {
        let now = DateTime::parse_from_rfc3339("2026-01-05T20:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let reset = CodexQuotaProbe::parse_try_again_at("Try again at 3:30 PM PT", now).unwrap();
        // 3:30 PM Los Angeles is 23:30 UTC in January, plus conservative minute rounding.
        assert_eq!(reset.to_rfc3339(), "2026-01-05T23:31:00+00:00");
        assert!(reset > now);
    }

    #[test]
    fn reset_after_text_projects_from_failure_time() {
        let now = Utc::now();
        let reset = CodexQuotaProbe::parse_reset_after("rate limited; reset after 2h 14m", now).unwrap();
        let delta = (reset - now).num_minutes();
        assert!((133..=135).contains(&delta));
    }

    #[test]
    fn codex_month_date_form_uses_failure_timezone_and_never_returns_stale_time() {
        let now = DateTime::parse_from_rfc3339("2026-11-11T20:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let reset = CodexQuotaProbe::parse_try_again_at_in_timezone(
            "usage limited. Try again at Nov 11th, 2026 3:37 PM.",
            now,
            Tz::America__Los_Angeles,
        )
        .unwrap();
        assert_eq!(reset.to_rfc3339(), "2026-11-11T23:38:00+00:00");

        let stale = CodexQuotaProbe::parse_try_again_at_in_timezone(
            "Try again at 3:37 PM.",
            DateTime::parse_from_rfc3339("2026-11-12T00:00:00Z").unwrap().with_timezone(&Utc),
            Tz::America__Los_Angeles,
        );
        assert!(stale.is_none());
    }

}
