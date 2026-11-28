use chrono::{DateTime, Utc};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};

use crate::error::{NotifyError, NotifyResult};

/// Privacy-safe routine calendar event. Deliberately has no prompt, command, secret,
/// repository diff, token, or provider payload fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IcsRoutineEvent {
    pub uid: String,
    pub summary: String,
    pub description: Option<String>,
    pub starts_at: DateTime<Utc>,
    pub ends_at: Option<DateTime<Utc>>,
    pub rrule: Option<String>,
    pub status: IcsEventStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IcsEventStatus {
    Confirmed,
    Tentative,
    Cancelled,
}

impl IcsEventStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "CONFIRMED",
            Self::Tentative => "TENTATIVE",
            Self::Cancelled => "CANCELLED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IcsFeedWarning {
    pub event_uid: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IcsFeedOutput {
    pub feed: String,
    pub warnings: Vec<IcsFeedWarning>,
}

/// Generate a feed and omit only malformed recurrence rules. A single bad RRULE must
/// never discard the whole calendar; warnings identify the affected event without
/// copying untrusted RRULE text into diagnostics.
pub fn generate_private_ics_feed_with_warnings(
    calendar_name: &str,
    events: &[IcsRoutineEvent],
    redactor: &RedactionRegistry,
) -> NotifyResult<IcsFeedOutput> {
    generate_private_ics_feed_impl(calendar_name, events, redactor)
}

/// Generate a local private RFC 5545 iCalendar feed for routines/missions. Inputs are
/// redacted immediately before output so registered secrets cannot leak into calendar
/// apps, sync logs, reminders, or notifications. Malformed recurrence rules are omitted;
/// use `generate_private_ics_feed_with_warnings` when callers need structured warnings.
pub fn generate_private_ics_feed(
    calendar_name: &str,
    events: &[IcsRoutineEvent],
    redactor: &RedactionRegistry,
) -> NotifyResult<String> {
    Ok(generate_private_ics_feed_impl(calendar_name, events, redactor)?.feed)
}

fn generate_private_ics_feed_impl(
    calendar_name: &str,
    events: &[IcsRoutineEvent],
    redactor: &RedactionRegistry,
) -> NotifyResult<IcsFeedOutput> {
    if calendar_name.trim().is_empty() || calendar_name.len() > 120 {
        return Err(NotifyError::InvalidInput(
            "calendar name must be 1..120 characters".to_string(),
        ));
    }
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "PRODID:-//OpenSUI//Private Routine Feed//EN".to_string(),
        "CALSCALE:GREGORIAN".to_string(),
        "METHOD:PUBLISH".to_string(),
        format!(
            "X-WR-CALNAME:{}",
            ics_escape(&redactor.redact_text(calendar_name))
        ),
    ];
    let now = ics_timestamp(Utc::now());
    let mut warnings = Vec::new();
    for event in events {
        validate_event(event)?;
        lines.push("BEGIN:VEVENT".to_string());
        lines.push(format!(
            "UID:{}",
            ics_escape(&redactor.redact_text(&event.uid))
        ));
        lines.push(format!("DTSTAMP:{now}"));
        lines.push(format!("DTSTART:{}", ics_timestamp(event.starts_at)));
        if let Some(end) = event.ends_at {
            if end <= event.starts_at {
                return Err(NotifyError::InvalidInput(
                    "event end must be after start".to_string(),
                ));
            }
            lines.push(format!("DTEND:{}", ics_timestamp(end)));
        }
        lines.push(format!(
            "SUMMARY:{}",
            ics_escape(&redactor.redact_text(&event.summary))
        ));
        if let Some(description) = &event.description {
            lines.push(format!(
                "DESCRIPTION:{}",
                ics_escape(&redactor.redact_text(description))
            ));
        }
        if let Some(rrule) = &event.rrule {
            if validate_rrule(rrule).is_ok() {
                lines.push(format!("RRULE:{rrule}"));
            } else {
                warnings.push(IcsFeedWarning {
                    event_uid: redactor.redact_text(&event.uid),
                    message: "malformed recurrence rule omitted".to_string(),
                });
            }
        }
        lines.push(format!("STATUS:{}", event.status.as_str()));
        lines.push("TRANSP:TRANSPARENT".to_string());
        lines.push("END:VEVENT".to_string());
    }
    lines.push("END:VCALENDAR".to_string());
    let mut out = String::new();
    for line in lines {
        for folded in fold_ics_line(&line) {
            out.push_str(&folded);
            out.push_str("\r\n");
        }
    }
    Ok(IcsFeedOutput {
        feed: out,
        warnings,
    })
}

fn validate_event(event: &IcsRoutineEvent) -> NotifyResult<()> {
    if event.uid.trim().is_empty()
        || event.uid.len() > 240
        || event.summary.trim().is_empty()
        || event.summary.len() > 240
    {
        return Err(NotifyError::InvalidInput(
            "calendar event uid/summary are invalid".to_string(),
        ));
    }
    Ok(())
}

fn validate_rrule(rrule: &str) -> NotifyResult<()> {
    if rrule.len() > 240
        || !rrule
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '=' | ';' | ',' | '-' | ':'))
        || !rrule.contains("FREQ=")
    {
        return Err(NotifyError::InvalidInput(
            "invalid or unsafe calendar recurrence rule".to_string(),
        ));
    }
    Ok(())
}

fn ics_timestamp(dt: DateTime<Utc>) -> String {
    dt.format("%Y%m%dT%H%M%SZ").to_string()
}

fn ics_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' | '\r' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

/// Fold content lines to at most 75 octets as required by RFC 5545, preserving UTF-8
/// character boundaries. Continuation lines start with one space, which counts toward
/// the 75-octet limit.
fn fold_ics_line(line: &str) -> Vec<String> {
    if line.len() <= 75 {
        return vec![line.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut first = true;
    for ch in line.chars() {
        let limit = if first { 75 } else { 74 };
        if current.len() + ch.len_utf8() > limit {
            if first {
                lines.push(current.clone());
            } else {
                lines.push(format!(" {current}"));
            }
            current.clear();
            first = false;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        if first {
            lines.push(current);
        } else {
            lines.push(format!(" {current}"));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_rfc5545_crlf_feed_with_escaped_private_fields() {
        let redactor = RedactionRegistry::new();
        let event = IcsRoutineEvent {
            uid: "routine-1@opensui.local".to_string(),
            summary: "Nightly repo check; no prompt".to_string(),
            description: Some("Line one\nLine two, escaped".to_string()),
            starts_at: DateTime::parse_from_rfc3339("2026-11-28T08:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            ends_at: Some(
                DateTime::parse_from_rfc3339("2026-11-28T08:30:00Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
            rrule: Some("FREQ=DAILY;INTERVAL=1".to_string()),
            status: IcsEventStatus::Confirmed,
        };
        let feed = generate_private_ics_feed("Sui Routines", &[event], &redactor).unwrap();
        assert!(feed.starts_with("BEGIN:VCALENDAR\r\n"));
        assert!(feed.contains("VERSION:2.0\r\n"));
        assert!(feed.contains("DTSTART:20261128T080000Z\r\n"));
        assert!(feed.contains("SUMMARY:Nightly repo check\\; no prompt\r\n"));
        assert!(feed.contains("DESCRIPTION:Line one\\nLine two\\, escaped\r\n"));
        assert!(feed.ends_with("END:VCALENDAR\r\n"));
        assert!(feed.lines().all(|line| line.len() <= 75));
    }

    #[test]
    fn registered_secret_is_redacted_before_calendar_output() {
        let redactor = RedactionRegistry::new();
        let secret = "sk-live-canary-123456";
        redactor.register_secret(secret);
        let event = IcsRoutineEvent {
            uid: "routine-2@opensui.local".to_string(),
            summary: format!("Routine with {secret}"),
            description: None,
            starts_at: Utc::now(),
            ends_at: None,
            rrule: None,
            status: IcsEventStatus::Tentative,
        };
        let feed = generate_private_ics_feed("Private", &[event], &redactor).unwrap();
        assert!(!feed.contains(secret));
        assert!(feed.contains("[REDACTED_SECRET]"));
    }

    #[test]
    fn folding_never_exceeds_75_octets() {
        let long = "あ".repeat(60);
        let folded = fold_ics_line(&long);
        assert!(folded.len() > 1);
        assert!(folded.iter().all(|line| line.len() <= 75));
        assert!(folded.iter().skip(1).all(|line| line.starts_with(' ')));
    }
    #[test]
    fn one_malformed_rrule_is_omitted_with_warning_without_losing_feed() {
        let redactor = RedactionRegistry::new();
        let bad = IcsRoutineEvent {
            uid: "bad@opensui.local".to_string(),
            summary: "Bad recurrence".to_string(),
            description: None,
            starts_at: Utc::now(),
            ends_at: None,
            rrule: Some("FREQ=DAILY;DTSTART=bad<script>".to_string()),
            status: IcsEventStatus::Confirmed,
        };
        let good = IcsRoutineEvent {
            uid: "good@opensui.local".to_string(),
            summary: "Good recurrence".to_string(),
            description: None,
            starts_at: Utc::now(),
            ends_at: None,
            rrule: Some("FREQ=WEEKLY;INTERVAL=1".to_string()),
            status: IcsEventStatus::Confirmed,
        };
        let output =
            generate_private_ics_feed_with_warnings("Private", &[bad, good], &redactor).unwrap();
        assert_eq!(output.warnings.len(), 1);
        assert_eq!(output.warnings[0].event_uid, "bad@opensui.local");
        assert!(output.feed.contains("SUMMARY:Bad recurrence"));
        assert!(output.feed.contains("SUMMARY:Good recurrence"));
        assert!(output.feed.contains("RRULE:FREQ=WEEKLY;INTERVAL=1"));
        assert!(!output.feed.contains("bad<script>"));
        assert!(!output.feed.contains("DTSTART=bad"));
    }
}
