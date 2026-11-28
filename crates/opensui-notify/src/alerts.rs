use chrono::{DateTime, Utc};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};

use crate::error::{NotifyError, NotifyResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlertKind {
    NeedsYou,
    ApprovalRequired,
    DiffReady,
    Failure,
    Completion,
    PullRequestReady,
}

impl AlertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs-you",
            Self::ApprovalRequired => "approval-required",
            Self::DiffReady => "diff-ready",
            Self::Failure => "failure",
            Self::Completion => "completion",
            Self::PullRequestReady => "pull-request-ready",
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            Self::NeedsYou => "💧",
            Self::ApprovalRequired => "🛡️",
            Self::DiffReady => "🔍",
            Self::Failure => "⚠️",
            Self::Completion => "✅",
            Self::PullRequestReady => "🚀",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub kind: AlertKind,
    pub title: String,
    pub body: String,
    pub deep_link: String,
    pub thread_id: Option<String>,
    pub attention_id: Option<String>,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedAlert {
    pub kind: AlertKind,
    pub text: String,
    pub deep_link: String,
}

/// Escape a path segment for OpenSUI deep links without pulling in another dependency.
pub fn deep_link_escape(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn needs_you_deep_link(attention_id: &str) -> String {
    format!("opensui://needs-you/{}", deep_link_escape(attention_id))
}

pub fn diff_deep_link(thread_id: &str) -> String {
    format!("opensui://diff/{}", deep_link_escape(thread_id))
}

pub fn format_redacted_alert(
    event: &AlertEvent,
    redactor: &RedactionRegistry,
) -> NotifyResult<RedactedAlert> {
    if event.title.trim().is_empty() || event.deep_link.trim().is_empty() {
        return Err(NotifyError::InvalidInput(
            "alert title and deep link are required".to_string(),
        ));
    }
    let title = redactor.redact_text(&event.title);
    let body = redactor.redact_text(&event.body);
    let deep_link = redactor.redact_text(&event.deep_link);
    validate_deep_link(&deep_link)?;
    let mut text = format!("{} {}\n{}", event.kind.emoji(), title, body);
    if !deep_link.is_empty() {
        text.push_str(&format!("\n\nOpen: {deep_link}"));
    }
    // Provider message bodies are bounded. Truncate on a Unicode boundary and reserve
    // the deep-link suffix so operators can still reach the mobile action surface.
    const MAX_ALERT_TEXT_CHARS: usize = 3800;
    if text.chars().count() > MAX_ALERT_TEXT_CHARS {
        let suffix = format!("\n\nOpen: {deep_link}");
        let keep = MAX_ALERT_TEXT_CHARS.saturating_sub(suffix.chars().count() + 1);
        let mut truncated: String = text.chars().take(keep).collect();
        truncated.push('…');
        truncated.push_str(&suffix);
        text = truncated;
    }
    Ok(RedactedAlert {
        kind: event.kind,
        text,
        deep_link,
    })
}

fn validate_deep_link(link: &str) -> NotifyResult<()> {
    if link.starts_with("opensui://") || link.starts_with("https://") {
        Ok(())
    } else {
        Err(NotifyError::InvalidInput(
            "deep link must use opensui:// or https://".to_string(),
        ))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TelegramWebhookPayload {
    pub text: String,
    pub disable_web_page_preview: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscordWebhookPayload {
    pub content: String,
    pub allowed_mentions: DiscordAllowedMentions,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscordAllowedMentions {
    pub parse: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SlackWebhookPayload {
    pub text: String,
}

/// Provider-neutral JSON shape for custom automation endpoints. The event kind is
/// metadata only; title/body/deep-link content has already passed through redaction.
#[derive(Clone, Debug, Serialize)]
pub struct GenericWebhookPayload {
    pub v: u8,
    pub kind: String,
    pub text: String,
    pub deep_link: String,
}

/// Redacting webhook dispatcher for Telegram, Discord, Slack, and custom JSON endpoints.
/// Errors intentionally do not include response
/// bodies because hosted webhook endpoints can echo secrets or provider metadata.
#[derive(Clone, Debug)]
pub struct WebhookDispatcher {
    client: reqwest::Client,
    redactor: RedactionRegistry,
}

impl WebhookDispatcher {
    pub fn new(redactor: RedactionRegistry) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(8))
                .build()
                .expect("notify webhook client"),
            redactor,
        }
    }

    pub fn redactor(&self) -> &RedactionRegistry {
        &self.redactor
    }

    pub async fn send_telegram(&self, webhook_url: &str, event: &AlertEvent) -> NotifyResult<u16> {
        validate_webhook_url(webhook_url)?;
        let alert = format_redacted_alert(event, &self.redactor)?;
        let payload = TelegramWebhookPayload {
            text: alert.text,
            disable_web_page_preview: true,
        };
        self.post_json(webhook_url, &payload).await
    }

    pub async fn send_discord(&self, webhook_url: &str, event: &AlertEvent) -> NotifyResult<u16> {
        validate_webhook_url(webhook_url)?;
        let alert = format_redacted_alert(event, &self.redactor)?;
        let payload = DiscordWebhookPayload {
            content: alert.text,
            allowed_mentions: DiscordAllowedMentions { parse: Vec::new() },
        };
        self.post_json(webhook_url, &payload).await
    }

    pub async fn send_slack(&self, webhook_url: &str, event: &AlertEvent) -> NotifyResult<u16> {
        validate_webhook_url(webhook_url)?;
        let alert = format_redacted_alert(event, &self.redactor)?;
        let payload = SlackWebhookPayload { text: alert.text };
        self.post_json(webhook_url, &payload).await
    }

    /// Send a provider-neutral JSON webhook. Custom endpoints receive the exact same
    /// redacted text as first-party providers; never the raw `AlertEvent` fields.
    pub async fn send_generic(&self, webhook_url: &str, event: &AlertEvent) -> NotifyResult<u16> {
        validate_webhook_url(webhook_url)?;
        let alert = format_redacted_alert(event, &self.redactor)?;
        let payload = GenericWebhookPayload {
            v: 1,
            kind: alert.kind.as_str().to_string(),
            text: alert.text,
            deep_link: alert.deep_link,
        };
        self.post_json(webhook_url, &payload).await
    }

    async fn post_json<T: Serialize>(&self, webhook_url: &str, payload: &T) -> NotifyResult<u16> {
        let response = self
            .client
            .post(webhook_url)
            .json(payload)
            .send()
            .await
            .map_err(|_| NotifyError::WebhookDispatchFailed)?;
        let status = response.status().as_u16();
        if response.status().is_success() {
            Ok(status)
        } else {
            Err(NotifyError::WebhookStatus(status))
        }
    }
}

fn validate_webhook_url(webhook_url: &str) -> NotifyResult<()> {
    let url = reqwest::Url::parse(webhook_url)
        .map_err(|_| NotifyError::InvalidInput("invalid webhook URL".to_string()))?;
    if url.username() != "" || url.password().is_some() {
        return Err(NotifyError::InvalidInput(
            "webhook URL must not embed credentials in userinfo".to_string(),
        ));
    }
    if url.scheme() == "https" {
        return Ok(());
    }
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
    if url.scheme() == "http" && loopback {
        return Ok(());
    }
    Err(NotifyError::InsecureWebhookUrl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::Json;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    fn event(secret: &str) -> AlertEvent {
        AlertEvent {
            kind: AlertKind::NeedsYou,
            title: format!("Approve deploy {secret}"),
            body: format!("Sui needs you for token {secret}"),
            deep_link: needs_you_deep_link("att 1/secret"),
            thread_id: Some("thr-1".to_string()),
            attention_id: Some("att-1".to_string()),
            occurred_at: Utc::now(),
        }
    }

    #[test]
    fn formatter_redacts_secret_and_preserves_mobile_deep_link() {
        let redactor = RedactionRegistry::new();
        let secret = "sk-live-canary-123456";
        redactor.register_secret(secret);
        let formatted = format_redacted_alert(&event(secret), &redactor).unwrap();
        assert!(!formatted.text.contains(secret));
        assert!(formatted.text.contains("[REDACTED_SECRET]"));
        assert!(formatted.deep_link.starts_with("opensui://needs-you/"));
    }

    #[tokio::test]
    async fn telegram_dispatcher_posts_redacted_payload() {
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured);
        let app = axum::Router::new().route(
            "/hook",
            post(move |Json(value): Json<serde_json::Value>| {
                let captured = Arc::clone(&captured_clone);
                async move {
                    *captured.lock().unwrap() = value.to_string();
                    StatusCode::OK
                }
            }),
        );
        use axum::http::StatusCode;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let redactor = RedactionRegistry::new();
        let secret = "sk-live-canary-123456";
        redactor.register_secret(secret);
        let dispatcher = WebhookDispatcher::new(redactor);
        let status = dispatcher
            .send_telegram(&format!("http://{addr}/hook"), &event(secret))
            .await
            .unwrap();
        assert_eq!(status, 200);
        let body = captured.lock().unwrap().clone();
        assert!(body.contains("[REDACTED_SECRET]"));
        assert!(!body.contains(secret));
    }

    #[tokio::test]
    async fn discord_dispatcher_posts_redacted_payload_without_mentions() {
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured);
        let app = axum::Router::new().route(
            "/hook",
            post(move |Json(value): Json<serde_json::Value>| {
                let captured = Arc::clone(&captured_clone);
                async move {
                    *captured.lock().unwrap() = value.to_string();
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let redactor = RedactionRegistry::new();
        let secret = "sk-live-canary-123456";
        redactor.register_secret(secret);
        let dispatcher = WebhookDispatcher::new(redactor);
        let status = dispatcher
            .send_discord(&format!("http://{addr}/hook"), &event(secret))
            .await
            .unwrap();
        assert_eq!(status, 204);
        let body = captured.lock().unwrap().clone();
        assert!(body.contains("[REDACTED_SECRET]"));
        assert!(body.contains("\"parse\":[]"));
        assert!(!body.contains(secret));
    }
    async fn spawn_capture_server() -> (String, Arc<Mutex<String>>) {
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured);
        let app = axum::Router::new().route(
            "/hook",
            post(move |Json(value): Json<serde_json::Value>| {
                let captured = Arc::clone(&captured_clone);
                async move {
                    *captured.lock().unwrap() = value.to_string();
                    axum::http::StatusCode::OK
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/hook"), captured)
    }

    #[tokio::test]
    async fn slack_and_generic_dispatchers_post_only_redacted_payloads() {
        let redactor = RedactionRegistry::new();
        let secret = "sk-live-canary-slack-generic";
        redactor.register_secret(secret);
        let dispatcher = WebhookDispatcher::new(redactor);

        let (slack_url, slack_capture) = spawn_capture_server().await;
        assert_eq!(
            dispatcher
                .send_slack(&slack_url, &event(secret))
                .await
                .unwrap(),
            200
        );
        let slack_body = slack_capture.lock().unwrap().clone();
        assert!(slack_body.contains("[REDACTED_SECRET]"));
        assert!(slack_body.contains("\"text\":"));
        assert!(!slack_body.contains(secret));

        let (generic_url, generic_capture) = spawn_capture_server().await;
        assert_eq!(
            dispatcher
                .send_generic(&generic_url, &event(secret))
                .await
                .unwrap(),
            200
        );
        let generic_body = generic_capture.lock().unwrap().clone();
        assert!(generic_body.contains("[REDACTED_SECRET]"));
        assert!(
            generic_body.contains("\"kind\":\"needs-you\"")
                || generic_body.contains("\"kind\":\"needs_you\"")
        );
        assert!(!generic_body.contains(secret));
    }
}
