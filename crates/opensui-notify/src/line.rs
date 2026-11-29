//! Production-hardened LINE Messaging API primitives for OpenSUI multi-agent channels.
//!
//! The module is intentionally pure and transport-safe: webhook verification is fail-closed,
//! routing is deterministic, postbacks are opaque references to server-side pending actions,
//! and bearer tokens are never exposed in errors or debug output.

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use thiserror::Error;
use zeroize::Zeroizing;

pub const LINE_API_DEFAULT_BASE_URL: &str = "https://api.line.me";
pub const LINE_POSTBACK_DATA_MAX_BYTES: usize = 300;
pub const LINE_TEXT_MESSAGE_MAX_CHARS: usize = 5_000;
pub const LINE_SAFE_TEXT_CHUNK_CHARS: usize = 4_800;
pub const LINE_MAX_MESSAGES_PER_BATCH: usize = 5;

/// Verify the raw LINE webhook body using the `x-line-signature` header.
///
/// Verification is fail-closed: an empty secret, malformed base64 signature, empty
/// signature, or MAC mismatch returns `false`. The body must be the exact raw request
/// bytes; deserialization or re-serialization before verification invalidates the MAC.
pub fn verify_line_signature(
    channel_secret: &str,
    raw_body: &[u8],
    signature_header: &str,
) -> bool {
    if channel_secret.trim().is_empty() || signature_header.is_empty() {
        return false;
    }
    let Ok(expected_mac) = BASE64_STANDARD.decode(signature_header.as_bytes()) else {
        return false;
    };
    let Ok(mut mac) = <Hmac<Sha256> as Mac>::new_from_slice(channel_secret.as_bytes()) else {
        return false;
    };
    mac.update(raw_body);
    mac.verify_slice(&expected_mac).is_ok()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineWebhookBody {
    #[serde(default)]
    pub destination: Option<String>,
    #[serde(default)]
    pub events: Vec<LineWebhookEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineWebhookEventType {
    Message,
    Postback,
    Join,
    Leave,
    Follow,
    Unfollow,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineSourceType {
    User,
    Group,
    Room,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineWebhookEvent {
    #[serde(rename = "type", default = "default_unknown_event_type")]
    pub event_type: LineWebhookEventType,
    #[serde(rename = "webhookEventId", default)]
    pub webhook_event_id: String,
    #[serde(rename = "deliveryContext", default)]
    pub delivery_context: LineDeliveryContext,
    #[serde(default)]
    pub timestamp: u64,
    #[serde(rename = "replyToken", default)]
    pub reply_token: Option<String>,
    #[serde(default)]
    pub source: Option<LineEventSource>,
    #[serde(default)]
    pub message: Option<LineEventMessage>,
    #[serde(default)]
    pub postback: Option<LinePostbackEventPayload>,
}

fn default_unknown_event_type() -> LineWebhookEventType {
    LineWebhookEventType::Unknown
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineDeliveryContext {
    #[serde(rename = "isRedelivery", default)]
    pub is_redelivery: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineEventSource {
    #[serde(rename = "type", default = "default_unknown_source_type")]
    pub source_type: LineSourceType,
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
    #[serde(rename = "groupId", default)]
    pub group_id: Option<String>,
    #[serde(rename = "roomId", default)]
    pub room_id: Option<String>,
}

fn default_unknown_source_type() -> LineSourceType {
    LineSourceType::Unknown
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineEventMessage {
    pub id: String,
    #[serde(rename = "type")]
    pub message_type: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(rename = "quotedMessageId", default)]
    pub quoted_message_id: Option<String>,
    #[serde(rename = "quoteToken", default)]
    pub quote_token: Option<String>,
    #[serde(default)]
    pub mention: Option<LineMention>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineMention {
    #[serde(default)]
    pub mentionees: Vec<LineMentionee>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineMentionee {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub length: usize,
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
    #[serde(rename = "type", default)]
    pub mentionee_type: Option<String>,
    #[serde(rename = "isSelf", default)]
    pub is_self: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinePostbackEventPayload {
    pub data: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineRoutingMode {
    Dedicated,
    GroupHub,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentAliasBinding {
    pub agent_id: String,
    pub display_name: String,
    pub aliases: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineRouteDecision {
    /// Ordinary chatter. It may be recorded in channel history, but must never wake an LLM.
    Ignore,
    RouteToAgent {
        agent_id: String,
        cleaned_prompt: String,
        matched_by: String,
    },
    NeedsAgentSelection {
        candidates: Vec<String>,
        cleaned_prompt: String,
    },
}

/// Inputs required for deterministic LINE routing. `quoted_sender_agent_id` is resolved by
/// the control plane from local message history because LINE supplies only `quotedMessageId`.
#[derive(Clone, Copy, Debug)]
pub struct LineRouteContext<'a> {
    pub mode: LineRoutingMode,
    pub event: &'a LineWebhookEvent,
    pub agent_aliases: &'a [AgentAliasBinding],
    pub bot_user_id: Option<&'a str>,
    pub dedicated_agent_id: Option<&'a str>,
    pub default_agent_id: Option<&'a str>,
    pub quoted_sender_agent_id: Option<&'a str>,
}

pub fn resolve_line_message_route(context: LineRouteContext<'_>) -> LineRouteDecision {
    let Some(message) = context.event.message.as_ref() else {
        return LineRouteDecision::Ignore;
    };
    if context.event.event_type != LineWebhookEventType::Message || message.message_type != "text" {
        return LineRouteDecision::Ignore;
    }
    let Some(text) = message.text.as_deref() else {
        return LineRouteDecision::Ignore;
    };
    if text.trim().is_empty() {
        return LineRouteDecision::Ignore;
    }
    let Some(source) = context.event.source.as_ref() else {
        return LineRouteDecision::Ignore;
    };

    match source.source_type {
        LineSourceType::User => resolve_dm_route(&context, message, text),
        LineSourceType::Group | LineSourceType::Room => {
            resolve_group_or_room_route(&context, message, text)
        }
        LineSourceType::Unknown => LineRouteDecision::Ignore,
    }
}

fn resolve_dm_route(
    context: &LineRouteContext<'_>,
    message: &LineEventMessage,
    text: &str,
) -> LineRouteDecision {
    match context.mode {
        LineRoutingMode::Dedicated => {
            let Some(agent_id) = resolve_dedicated_agent(context) else {
                return needs_selection_or_ignore(context, text, Vec::new());
            };
            let ranges = leading_context_ranges(text, message, context.bot_user_id, None);
            LineRouteDecision::RouteToAgent {
                agent_id,
                cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                matched_by: "direct_dedicated".to_string(),
            }
        }
        LineRoutingMode::GroupHub => {
            if let Some(alias_match) = find_alias_match(text, context.agent_aliases) {
                let ranges = leading_context_ranges(
                    text,
                    message,
                    context.bot_user_id,
                    Some((alias_match.start, alias_match.end)),
                );
                return LineRouteDecision::RouteToAgent {
                    agent_id: alias_match.agent_id.to_string(),
                    cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                    matched_by: "alias".to_string(),
                };
            }
            if let Some(agent_id) = known_quoted_agent(context) {
                let ranges = leading_context_ranges(text, message, context.bot_user_id, None);
                return LineRouteDecision::RouteToAgent {
                    agent_id,
                    cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                    matched_by: "quote".to_string(),
                };
            }
            if let Some(agent_id) = context
                .default_agent_id
                .filter(|id| is_known_agent(context.agent_aliases, id))
            {
                let ranges = leading_context_ranges(text, message, context.bot_user_id, None);
                return LineRouteDecision::RouteToAgent {
                    agent_id: agent_id.to_string(),
                    cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                    matched_by: "default_agent".to_string(),
                };
            }
            needs_selection_or_ignore(context, text, Vec::new())
        }
    }
}

fn resolve_group_or_room_route(
    context: &LineRouteContext<'_>,
    message: &LineEventMessage,
    text: &str,
) -> LineRouteDecision {
    let bot_mentioned = is_bot_mentioned(message, context.bot_user_id);
    let alias_match = find_alias_match(text, context.agent_aliases);

    match context.mode {
        LineRoutingMode::Dedicated => {
            let Some(bound_agent) = resolve_dedicated_agent(context) else {
                return LineRouteDecision::Ignore;
            };
            let matching_alias = alias_match.filter(|m| m.agent_id == bound_agent);
            let quote_matches = context.quoted_sender_agent_id == Some(bound_agent.as_str());
            if !(bot_mentioned || matching_alias.is_some() || quote_matches) {
                return LineRouteDecision::Ignore;
            }
            let matched_by = if matching_alias.is_some() {
                "alias"
            } else if quote_matches {
                "quote"
            } else {
                "bot_mention"
            };
            let ranges = leading_context_ranges(
                text,
                message,
                context.bot_user_id,
                matching_alias.map(|m| (m.start, m.end)),
            );
            LineRouteDecision::RouteToAgent {
                agent_id: bound_agent,
                cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                matched_by: matched_by.to_string(),
            }
        }
        LineRoutingMode::GroupHub => {
            if let Some(alias_match) = alias_match {
                let ranges = leading_context_ranges(
                    text,
                    message,
                    context.bot_user_id,
                    Some((alias_match.start, alias_match.end)),
                );
                return LineRouteDecision::RouteToAgent {
                    agent_id: alias_match.agent_id.to_string(),
                    cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                    matched_by: "alias".to_string(),
                };
            }
            if let Some(agent_id) = known_quoted_agent(context) {
                let ranges = leading_context_ranges(text, message, context.bot_user_id, None);
                return LineRouteDecision::RouteToAgent {
                    agent_id,
                    cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
                    matched_by: "quote".to_string(),
                };
            }
            if !bot_mentioned {
                return LineRouteDecision::Ignore;
            }
            let ranges = leading_context_ranges(text, message, context.bot_user_id, None);
            let cleaned_prompt = strip_leading_routing_tokens(text, &ranges);
            if context.agent_aliases.len() == 1 {
                return LineRouteDecision::RouteToAgent {
                    agent_id: context.agent_aliases[0].agent_id.clone(),
                    cleaned_prompt,
                    matched_by: "bot_mention".to_string(),
                };
            }
            if context.agent_aliases.is_empty() {
                return LineRouteDecision::Ignore;
            }
            LineRouteDecision::NeedsAgentSelection {
                candidates: candidate_agent_ids(context.agent_aliases),
                cleaned_prompt,
            }
        }
    }
}

fn resolve_dedicated_agent(context: &LineRouteContext<'_>) -> Option<String> {
    if let Some(agent_id) = context
        .dedicated_agent_id
        .filter(|id| !id.trim().is_empty())
    {
        return Some(agent_id.to_string());
    }
    resolve_default_or_single_agent(context)
}

fn resolve_default_or_single_agent(context: &LineRouteContext<'_>) -> Option<String> {
    if let Some(default_agent_id) = context
        .default_agent_id
        .filter(|id| is_known_agent(context.agent_aliases, id))
    {
        return Some(default_agent_id.to_string());
    }
    if context.agent_aliases.len() == 1 {
        return Some(context.agent_aliases[0].agent_id.clone());
    }
    None
}

fn known_quoted_agent(context: &LineRouteContext<'_>) -> Option<String> {
    let quoted = context.quoted_sender_agent_id?;
    is_known_agent(context.agent_aliases, quoted).then(|| quoted.to_string())
}

fn is_known_agent(bindings: &[AgentAliasBinding], agent_id: &str) -> bool {
    bindings.iter().any(|binding| binding.agent_id == agent_id)
}

fn candidate_agent_ids(bindings: &[AgentAliasBinding]) -> Vec<String> {
    let mut out = Vec::new();
    for binding in bindings {
        if !out.iter().any(|existing| existing == &binding.agent_id) {
            out.push(binding.agent_id.clone());
        }
    }
    out
}

fn needs_selection_or_ignore(
    context: &LineRouteContext<'_>,
    text: &str,
    ranges: Vec<(usize, usize)>,
) -> LineRouteDecision {
    if context.agent_aliases.is_empty() {
        LineRouteDecision::Ignore
    } else {
        LineRouteDecision::NeedsAgentSelection {
            candidates: candidate_agent_ids(context.agent_aliases),
            cleaned_prompt: strip_leading_routing_tokens(text, &ranges),
        }
    }
}

fn is_bot_mentioned(message: &LineEventMessage, bot_user_id: Option<&str>) -> bool {
    message
        .mention
        .as_ref()
        .map(|mention| {
            mention.mentionees.iter().any(|mentionee| {
                mentionee.is_self == Some(true)
                    || (bot_user_id.is_some() && mentionee.user_id.as_deref() == bot_user_id)
            })
        })
        .unwrap_or(false)
}

fn leading_context_ranges(
    text: &str,
    message: &LineEventMessage,
    bot_user_id: Option<&str>,
    alias_range: Option<(usize, usize)>,
) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if let Some(mention) = message.mention.as_ref() {
        for mentionee in &mention.mentionees {
            let is_bot = mentionee.is_self == Some(true)
                || (bot_user_id.is_some() && mentionee.user_id.as_deref() == bot_user_id);
            if !is_bot {
                continue;
            }
            if let Some(range) = utf16_span_to_byte_range(text, mentionee.index, mentionee.length) {
                ranges.push(range);
            }
        }
    }
    if let Some(range) = alias_range {
        ranges.push(range);
    }
    merge_ranges(ranges)
}

fn merge_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.retain(|(start, end)| start < end);
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// Convert LINE's UTF-16 mention offsets into Rust byte offsets without splitting Unicode.
fn utf16_span_to_byte_range(text: &str, index: usize, length: usize) -> Option<(usize, usize)> {
    let start = utf16_offset_to_byte_offset(text, index)?;
    let end_units = index.checked_add(length)?;
    let end = utf16_offset_to_byte_offset(text, end_units)?;
    (start <= end).then_some((start, end))
}

fn utf16_offset_to_byte_offset(text: &str, target_units: usize) -> Option<usize> {
    if target_units == 0 {
        return Some(0);
    }
    let mut units = 0usize;
    for (byte_index, ch) in text.char_indices() {
        if units == target_units {
            return Some(byte_index);
        }
        units += ch.len_utf16();
        if units == target_units {
            return Some(byte_index + ch.len_utf8());
        }
        if units > target_units {
            return None;
        }
    }
    (units == target_units).then_some(text.len())
}

fn strip_leading_routing_tokens(text: &str, ranges: &[(usize, usize)]) -> String {
    if ranges.is_empty() {
        return text.trim().to_string();
    }
    let ranges = merge_ranges(ranges.to_vec());
    let mut cursor = 0usize;
    loop {
        let mut non_ws = cursor;
        while let Some(ch) = text.get(non_ws..).and_then(|s| s.chars().next()) {
            if !ch.is_whitespace() {
                break;
            }
            non_ws += ch.len_utf8();
        }
        let Some((_, end)) = ranges
            .iter()
            .find(|(start, end)| *start == non_ws && *end <= text.len())
        else {
            break;
        };
        cursor = *end;
    }
    text.get(cursor..).unwrap_or_default().trim().to_string()
}

#[derive(Clone, Copy, Debug)]
struct AliasMatch<'a> {
    agent_id: &'a str,
    start: usize,
    end: usize,
    alias_chars: usize,
}

fn find_alias_match<'a>(text: &str, bindings: &'a [AgentAliasBinding]) -> Option<AliasMatch<'a>> {
    let mut best: Option<AliasMatch<'a>> = None;
    for binding in bindings {
        for raw_alias in &binding.aliases {
            let alias = normalize_alias(raw_alias);
            if alias.is_empty() {
                continue;
            }
            let alias_chars = alias.chars().count();
            for (at_index, _) in text.char_indices().filter(|(_, ch)| *ch == '@') {
                if !valid_alias_start(text, at_index) {
                    continue;
                }
                let alias_start = at_index + '@'.len_utf8();
                let Some(end) = match_alias_at(text, alias_start, alias) else {
                    continue;
                };
                if !valid_alias_end(text, end) {
                    continue;
                }
                let candidate = AliasMatch {
                    agent_id: &binding.agent_id,
                    start: at_index,
                    end,
                    alias_chars,
                };
                let replace = best
                    .map(|current| {
                        candidate.alias_chars > current.alias_chars
                            || (candidate.alias_chars == current.alias_chars
                                && candidate.start < current.start)
                    })
                    .unwrap_or(true);
                if replace {
                    best = Some(candidate);
                }
            }
        }
    }
    best
}

fn normalize_alias(alias: &str) -> &str {
    alias
        .trim()
        .strip_prefix('@')
        .unwrap_or(alias.trim())
        .trim()
}

fn valid_alias_start(text: &str, at_index: usize) -> bool {
    text[..at_index]
        .chars()
        .next_back()
        .map(|ch| !is_word_like_unicode(ch))
        .unwrap_or(true)
}

fn valid_alias_end(text: &str, end: usize) -> bool {
    text[end..]
        .chars()
        .next()
        .map(|ch| !is_alias_continuation(ch))
        .unwrap_or(true)
}

fn match_alias_at(text: &str, start: usize, alias: &str) -> Option<usize> {
    let mut consumed = 0usize;
    let mut text_chars = text.get(start..)?.chars();
    for expected in alias.chars() {
        let actual = text_chars.next()?;
        if !actual.eq_ignore_ascii_case(&expected) {
            return None;
        }
        consumed += actual.len_utf8();
    }
    Some(start + consumed)
}

fn is_word_like_unicode(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || is_combining_or_variation_mark(ch)
}

fn is_alias_continuation(ch: char) -> bool {
    is_word_like_unicode(ch) || matches!(ch, '-' | '.')
}

fn is_combining_or_variation_mark(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x20D0..=0x20F0
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinePostbackChoice {
    Approve,
    Reject,
    Pick,
    SwitchProject,
    LoadMoreHistory,
}

impl LinePostbackChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::Pick => "pick",
            Self::SwitchProject => "switch_project",
            Self::LoadMoreHistory => "load_more_history",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "approve" => Some(Self::Approve),
            "reject" => Some(Self::Reject),
            "pick" => Some(Self::Pick),
            "switch_project" => Some(Self::SwitchProject),
            "load_more_history" => Some(Self::LoadMoreHistory),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinePostbackAction {
    pub action_id: String,
    pub choice: LinePostbackChoice,
    pub project_id: Option<String>,
}

impl LinePostbackAction {
    pub fn new(
        action_id: impl Into<String>,
        choice: LinePostbackChoice,
        project_id: Option<String>,
    ) -> Result<Self, LinePostbackError> {
        let action = Self {
            action_id: action_id.into(),
            choice,
            project_id,
        };
        action.validate()?;
        Ok(action)
    }

    pub fn encode(&self) -> Result<String, LinePostbackError> {
        self.validate()?;
        let mut encoded = format!("opensui:v1:{}:{}", self.action_id, self.choice.as_str());
        if let Some(project_id) = self.project_id.as_deref() {
            encoded.push(':');
            encoded.push_str(project_id);
        }
        if encoded.len() > LINE_POSTBACK_DATA_MAX_BYTES {
            return Err(LinePostbackError::TooLong);
        }
        Ok(encoded)
    }

    pub fn decode(data: &str) -> Result<Self, LinePostbackError> {
        if data.len() > LINE_POSTBACK_DATA_MAX_BYTES {
            return Err(LinePostbackError::TooLong);
        }
        if data.is_empty() || data.bytes().any(|byte| byte < 0x20 || byte == 0x7F) {
            return Err(LinePostbackError::InvalidCharacters);
        }
        let parts: Vec<&str> = data.split(':').collect();
        if parts.len() != 4 && parts.len() != 5 {
            return Err(LinePostbackError::InvalidFormat);
        }
        if parts[0] != "opensui" || parts[1] != "v1" {
            return Err(LinePostbackError::InvalidPrefix);
        }
        validate_opaque_part(parts[2]).map_err(|_| LinePostbackError::InvalidActionId)?;
        let choice = LinePostbackChoice::parse(parts[3]).ok_or(LinePostbackError::InvalidChoice)?;
        let project_id = if parts.len() == 5 {
            validate_opaque_part(parts[4]).map_err(|_| LinePostbackError::InvalidProjectId)?;
            Some(parts[4].to_string())
        } else {
            None
        };
        if choice == LinePostbackChoice::Pick && project_id.is_none() {
            return Err(LinePostbackError::MissingProjectId);
        }
        Self::new(parts[2], choice, project_id)
    }

    fn validate(&self) -> Result<(), LinePostbackError> {
        validate_opaque_part(&self.action_id).map_err(|_| LinePostbackError::InvalidActionId)?;
        if let Some(project_id) = self.project_id.as_deref() {
            validate_opaque_part(project_id).map_err(|_| LinePostbackError::InvalidProjectId)?;
        }
        if self.choice == LinePostbackChoice::Pick && self.project_id.is_none() {
            return Err(LinePostbackError::MissingProjectId);
        }
        Ok(())
    }
}

fn validate_opaque_part(value: &str) -> Result<(), ()> {
    if value.is_empty() || value.len() > 128 {
        return Err(());
    }
    if value
        .bytes()
        .any(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
    {
        return Err(());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum LinePostbackError {
    #[error("postback data exceeds LINE's 300-byte limit")]
    TooLong,
    #[error("postback data contains forbidden characters")]
    InvalidCharacters,
    #[error("postback data does not match opensui:v1:<action_id>:<choice>[:project_id]")]
    InvalidFormat,
    #[error("postback prefix is not opensui:v1")]
    InvalidPrefix,
    #[error("postback action id is empty, too long, or contains forbidden characters")]
    InvalidActionId,
    #[error("postback choice is not recognized")]
    InvalidChoice,
    #[error("postback project id is empty, too long, or contains forbidden characters")]
    InvalidProjectId,
    #[error("postback choice pick requires a project id")]
    MissingProjectId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSenderOverride {
    pub name: String,
    #[serde(rename = "iconUrl", skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

impl LineSenderOverride {
    /// Build a sender override using LINE's constraints. Invalid icon URLs are omitted;
    /// an empty or fully forbidden display name produces no sender override at all.
    pub fn new(name: &str, icon_url: Option<&str>) -> Option<Self> {
        let name = sanitize_sender_name(name)?;
        let icon_url = icon_url.and_then(sanitize_sender_icon_url);
        Some(Self { name, icon_url })
    }
}

fn sanitize_sender_name(name: &str) -> Option<String> {
    let without_line = strip_ascii_case_insensitive_token(name, "line");
    let collapsed = without_line
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let truncated: String = collapsed.chars().take(20).collect();
    let final_name = truncated.trim().to_string();
    (!final_name.is_empty()).then_some(final_name)
}

fn strip_ascii_case_insensitive_token(input: &str, token: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let bytes = input.as_bytes();
    let token_bytes = token.as_bytes();
    while cursor + token_bytes.len() <= bytes.len() {
        if bytes[cursor..cursor + token_bytes.len()].eq_ignore_ascii_case(token_bytes) {
            cursor += token_bytes.len();
        } else {
            let ch = input[cursor..]
                .chars()
                .next()
                .expect("cursor is a char boundary");
            output.push(ch);
            cursor += ch.len_utf8();
        }
    }
    output.push_str(&input[cursor..]);
    output
}

fn sanitize_sender_icon_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.len() > 2_000 {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    (url.scheme() == "https").then(|| trimmed.to_string())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum LineMessage {
    #[serde(rename = "text")]
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        sender: Option<LineSenderOverride>,
        #[serde(rename = "quoteToken", skip_serializing_if = "Option::is_none")]
        quote_token: Option<String>,
        #[serde(rename = "quickReply", skip_serializing_if = "Option::is_none")]
        quick_reply: Option<LineQuickReply>,
    },
    #[serde(rename = "flex")]
    Flex {
        #[serde(rename = "altText")]
        alt_text: String,
        contents: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        sender: Option<LineSenderOverride>,
        #[serde(rename = "quickReply", skip_serializing_if = "Option::is_none")]
        quick_reply: Option<LineQuickReply>,
    },
}

impl LineMessage {
    pub fn text(text: impl Into<String>, sender: Option<LineSenderOverride>) -> Self {
        Self::Text {
            text: text.into(),
            sender,
            quote_token: None,
            quick_reply: None,
        }
    }

    pub fn flex(
        alt_text: impl Into<String>,
        contents: Value,
        sender: Option<LineSenderOverride>,
        quick_reply: Option<LineQuickReply>,
    ) -> Self {
        Self::Flex {
            alt_text: alt_text.into(),
            contents,
            sender,
            quick_reply,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LineQuickReply {
    pub items: Vec<LineQuickReplyItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineQuickReplyItem {
    #[serde(rename = "type")]
    pub item_type: String,
    pub action: LineQuickReplyAction,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum LineQuickReplyAction {
    #[serde(rename = "postback")]
    Postback { label: String, data: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum LineFlexBuildError {
    #[error("invalid postback action: {0}")]
    Postback(#[from] LinePostbackError),
    #[error("invalid LINE Flex card input: {0}")]
    InvalidInput(&'static str),
}

#[derive(Clone, Debug)]
pub struct LineProjectConfirmFlexInput {
    pub action_id: String,
    pub agent_name: String,
    pub project_id: String,
    pub project_name: String,
    pub repo_path: String,
    pub task_summary: String,
    pub sender: Option<LineSenderOverride>,
}

#[derive(Clone, Debug)]
pub struct LineProjectCandidate {
    pub project_id: String,
    pub name: String,
    pub repo_path: String,
    pub confidence_percent: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct LineProjectPickerFlexInput {
    pub action_id: String,
    pub agent_name: String,
    pub task_summary: String,
    pub candidates: Vec<LineProjectCandidate>,
    pub sender: Option<LineSenderOverride>,
}

#[derive(Clone, Debug)]
pub struct LineAttentionApprovalFlexInput {
    pub action_id: String,
    pub title: String,
    pub summary: String,
    pub agent_name: Option<String>,
    pub project_name: Option<String>,
    pub sender: Option<LineSenderOverride>,
}

#[derive(Clone, Debug)]
pub struct LineSecretHandoffFlexInput {
    pub vault_url: String,
    pub reason: String,
    pub sender: Option<LineSenderOverride>,
}

pub fn build_project_confirm_flex(
    input: &LineProjectConfirmFlexInput,
) -> Result<LineMessage, LineFlexBuildError> {
    require_non_empty(&input.action_id, "action_id")?;
    require_non_empty(&input.agent_name, "agent_name")?;
    require_non_empty(&input.project_id, "project_id")?;
    require_non_empty(&input.project_name, "project_name")?;

    let project_id = Some(input.project_id.clone());
    let approve = postback_data(
        &input.action_id,
        LinePostbackChoice::Approve,
        project_id.clone(),
    )?;
    let switch = postback_data(
        &input.action_id,
        LinePostbackChoice::SwitchProject,
        project_id.clone(),
    )?;
    let reject = postback_data(&input.action_id, LinePostbackChoice::Reject, project_id)?;

    let body = vec![
        flex_text("💧 OpenSUI Project Match", "sm", "bold", "#1B76D1"),
        flex_text(
            &format!(
                "{} เจอโปรเจกต์ที่น่าจะตรงกับงานนี้",
                display_text(&input.agent_name, 80)
            ),
            "lg",
            "bold",
            "#16324F",
        ),
        flex_text(
            &format!("📁 โปรเจกต์: {}", display_text(&input.project_name, 120)),
            "md",
            "bold",
            "#0F3554",
        ),
        flex_text(
            &format!("🗂 Repo: {}", display_text(&input.repo_path, 180)),
            "xs",
            "regular",
            "#5B708B",
        ),
        flex_text(
            &format!("🧾 งาน: {}", display_text(&input.task_summary, 700)),
            "sm",
            "regular",
            "#26374A",
        ),
    ];
    let footer = vec![
        postback_button("✅ ยืนยัน เริ่มงานเลย", &approve, "primary"),
        postback_button("🔁 เปลี่ยนโปรเจค", &switch, "secondary"),
        postback_button("❌ ยกเลิก", &reject, "secondary"),
    ];
    Ok(LineMessage::flex(
        "OpenSUI ต้องการยืนยันโปรเจกต์",
        flex_bubble(body, footer),
        input.sender.clone(),
        None,
    ))
}

pub fn build_project_picker_flex(
    input: &LineProjectPickerFlexInput,
) -> Result<LineMessage, LineFlexBuildError> {
    require_non_empty(&input.action_id, "action_id")?;
    require_non_empty(&input.agent_name, "agent_name")?;
    if input.candidates.is_empty() {
        return Err(LineFlexBuildError::InvalidInput(
            "candidates must not be empty",
        ));
    }

    let mut footer = Vec::new();
    for candidate in input.candidates.iter().take(4) {
        validate_candidate(candidate)?;
        let data = postback_data(
            &input.action_id,
            LinePostbackChoice::Pick,
            Some(candidate.project_id.clone()),
        )?;
        footer.push(postback_button(
            &flex_button_label(&format!("📁 {}", display_text(&candidate.name, 90)), 40),
            &data,
            "primary",
        ));
    }
    let load_more = postback_data(&input.action_id, LinePostbackChoice::LoadMoreHistory, None)?;
    let reject = postback_data(&input.action_id, LinePostbackChoice::Reject, None)?;
    footer.push(postback_button(
        "💬 ดึงแชทย้อนหลังเพิ่ม",
        &load_more,
        "secondary",
    ));
    footer.push(postback_button("❌ ยกเลิก", &reject, "secondary"));

    let quick_reply = build_project_overflow_quick_reply(&input.action_id, &input.candidates)?;
    let body = vec![
        flex_text("🧭 เลือกโปรเจกต์ให้น้องหยดน้ำ", "lg", "bold", "#16324F"),
        flex_text(
            &format!(
                "{} ยังไม่มั่นใจว่างานนี้เป็นของโปรเจกต์ไหน",
                display_text(&input.agent_name, 80)
            ),
            "sm",
            "regular",
            "#52677F",
        ),
        flex_text(
            &format!("🧾 งาน: {}", display_text(&input.task_summary, 500)),
            "xs",
            "regular",
            "#5B708B",
        ),
    ];
    Ok(LineMessage::flex(
        "เลือกโปรเจกต์สำหรับงาน OpenSUI",
        flex_bubble(body, footer),
        input.sender.clone(),
        quick_reply,
    ))
}

pub fn build_attention_approval_flex(
    input: &LineAttentionApprovalFlexInput,
) -> Result<LineMessage, LineFlexBuildError> {
    require_non_empty(&input.action_id, "action_id")?;
    require_non_empty(&input.title, "title")?;
    require_non_empty(&input.summary, "summary")?;

    let approve = postback_data(&input.action_id, LinePostbackChoice::Approve, None)?;
    let reject = postback_data(&input.action_id, LinePostbackChoice::Reject, None)?;
    let mut body = vec![
        flex_text("🛡️ OpenSUI Needs You", "sm", "bold", "#B3541E"),
        flex_text(&display_text(&input.title, 160), "lg", "bold", "#16324F"),
        flex_text(
            &display_text(&input.summary, 700),
            "sm",
            "regular",
            "#26374A",
        ),
    ];
    if let Some(agent_name) = input
        .agent_name
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        body.push(flex_text(
            &format!("🤖 Agent: {}", display_text(agent_name, 100)),
            "xs",
            "regular",
            "#5B708B",
        ));
    }
    if let Some(project_name) = input
        .project_name
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        body.push(flex_text(
            &format!("📁 โปรเจกต์: {}", display_text(project_name, 100)),
            "xs",
            "regular",
            "#5B708B",
        ));
    }
    let footer = vec![
        postback_button("✅ อนุมัติ", &approve, "primary"),
        postback_button("❌ ปฏิเสธ", &reject, "secondary"),
    ];
    Ok(LineMessage::flex(
        "OpenSUI ต้องการการอนุมัติ",
        flex_bubble(body, footer),
        input.sender.clone(),
        None,
    ))
}

pub fn build_secret_handoff_flex(
    input: &LineSecretHandoffFlexInput,
) -> Result<LineMessage, LineFlexBuildError> {
    let vault_url = input.vault_url.trim();
    let parsed = reqwest::Url::parse(vault_url)
        .map_err(|_| LineFlexBuildError::InvalidInput("vault_url must be a valid HTTPS URL"))?;
    if parsed.scheme() != "https" || vault_url.len() > 1_000 {
        return Err(LineFlexBuildError::InvalidInput(
            "vault_url must be an HTTPS URL of at most 1000 characters",
        ));
    }
    let body = vec![
        flex_text("🔐 ส่ง Secret อย่างปลอดภัยเท่านั้น", "lg", "bold", "#16324F"),
        flex_text(
            "ห้ามวาง token, password, private key หรือ secret ใด ๆ ในแชต LINE เด็ดขาด ข้อความในกลุ่มอาจถูกบันทึกหรือมองเห็นโดยคนอื่น",
            "sm",
            "regular",
            "#7A271A",
        ),
        flex_text(
            &format!("เหตุผล: {}", display_text(&input.reason, 400)),
            "xs",
            "regular",
            "#5B708B",
        ),
        flex_text(
            "ใช้ OpenSUI Private Vault Card ด้านล่างเพื่อส่งเข้า Vault โดยตรง ระบบจะเก็บเฉพาะ audit ที่ถูก redact แล้ว",
            "sm",
            "regular",
            "#26374A",
        ),
    ];
    let footer = vec![json!({
        "type": "button",
        "style": "primary",
        "height": "sm",
        "action": {
            "type": "uri",
            "label": "🔐 เปิด Private Vault Card",
            "uri": vault_url,
        }
    })];
    Ok(LineMessage::flex(
        "ส่ง Secret ผ่าน OpenSUI Private Vault เท่านั้น",
        flex_bubble(body, footer),
        input.sender.clone(),
        None,
    ))
}

fn postback_data(
    action_id: &str,
    choice: LinePostbackChoice,
    project_id: Option<String>,
) -> Result<String, LineFlexBuildError> {
    Ok(LinePostbackAction::new(action_id, choice, project_id)?.encode()?)
}

fn validate_candidate(candidate: &LineProjectCandidate) -> Result<(), LineFlexBuildError> {
    require_non_empty(&candidate.project_id, "candidate project_id")?;
    require_non_empty(&candidate.name, "candidate name")?;
    validate_opaque_part(&candidate.project_id)
        .map_err(|_| LineFlexBuildError::InvalidInput("candidate project_id is not opaque-safe"))?;
    Ok(())
}

fn require_non_empty(value: &str, field: &'static str) -> Result<(), LineFlexBuildError> {
    if value.trim().is_empty() {
        Err(LineFlexBuildError::InvalidInput(field))
    } else {
        Ok(())
    }
}

fn build_project_overflow_quick_reply(
    action_id: &str,
    candidates: &[LineProjectCandidate],
) -> Result<Option<LineQuickReply>, LineFlexBuildError> {
    if candidates.len() <= 4 {
        return Ok(None);
    }
    let mut items = Vec::new();
    for candidate in candidates.iter().skip(4).take(13) {
        validate_candidate(candidate)?;
        let data = postback_data(
            action_id,
            LinePostbackChoice::Pick,
            Some(candidate.project_id.clone()),
        )?;
        items.push(LineQuickReplyItem {
            item_type: "action".to_string(),
            action: LineQuickReplyAction::Postback {
                label: truncate_chars(&format!("📁 {}", display_text(&candidate.name, 80)), 20),
                data,
            },
        });
    }
    Ok((!items.is_empty()).then_some(LineQuickReply { items }))
}

fn flex_bubble(body_contents: Vec<Value>, footer_contents: Vec<Value>) -> Value {
    json!({
        "type": "bubble",
        "body": {
            "type": "box",
            "layout": "vertical",
            "spacing": "sm",
            "contents": body_contents,
        },
        "footer": {
            "type": "box",
            "layout": "vertical",
            "spacing": "sm",
            "contents": footer_contents,
        }
    })
}

fn flex_text(text: &str, size: &str, weight: &str, color: &str) -> Value {
    json!({
        "type": "text",
        "text": text,
        "size": size,
        "weight": weight,
        "color": color,
        "wrap": true,
    })
}

fn postback_button(label: &str, data: &str, style: &str) -> Value {
    json!({
        "type": "button",
        "style": style,
        "height": "sm",
        "action": {
            "type": "postback",
            "label": flex_button_label(label, 40),
            "data": data,
        }
    })
}

fn flex_button_label(label: &str, max_chars: usize) -> String {
    truncate_chars(label, max_chars)
}

fn display_text(input: &str, max_chars: usize) -> String {
    let sanitized: String = input
        .chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    truncate_chars(sanitized.trim(), max_chars)
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Split text into LINE-safe UTF-8 chunks. `max_chars` is capped at 4,800 and interpreted
/// conservatively as UTF-16 code units because that is how LINE counts message length.
///
/// LINE accepts at most five messages per reply/push batch. If the input requires more
/// than five chunks, the fifth chunk is visibly truncated with `…` instead of silently
/// dropping the remainder. Longer-lossless output should be sent as multiple batches.
pub fn chunk_line_text(text: &str, max_chars: usize) -> Vec<String> {
    let max_units = max_chars.min(LINE_SAFE_TEXT_CHUNK_CHARS);
    if text.is_empty() || max_units == 0 {
        return Vec::new();
    }
    let spans = cluster_spans(text, max_units);
    let mut chunks = Vec::new();
    let mut current_start = 0usize;
    let mut current_end = 0usize;
    let mut current_units = 0usize;
    for (start, end, units) in spans {
        if current_units > 0 && current_units + units > max_units {
            chunks.push(text[current_start..current_end].to_string());
            current_start = start;
            current_units = 0;
        }
        current_end = end;
        current_units += units;
    }
    if current_end > current_start {
        chunks.push(text[current_start..current_end].to_string());
    }
    if chunks.len() <= LINE_MAX_MESSAGES_PER_BATCH {
        return chunks;
    }
    let mut limited: Vec<String> = chunks
        .iter()
        .take(LINE_MAX_MESSAGES_PER_BATCH - 1)
        .cloned()
        .collect();
    let remainder = chunks
        .iter()
        .skip(LINE_MAX_MESSAGES_PER_BATCH - 1)
        .cloned()
        .collect::<Vec<_>>()
        .join("");
    limited.push(truncate_text_with_ellipsis(&remainder, max_units));
    limited
}

fn truncate_text_with_ellipsis(text: &str, max_units: usize) -> String {
    if utf16_len(text) <= max_units {
        return text.to_string();
    }
    if max_units == 0 {
        return String::new();
    }
    let target_units = max_units.saturating_sub(1);
    let mut used = 0usize;
    let mut last_end = 0usize;
    for (_, end, units) in cluster_spans(text, target_units.max(1)) {
        if used + units > target_units {
            break;
        }
        used += units;
        last_end = end;
    }
    let mut out = text[..last_end].to_string();
    out.push('…');
    out
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Return extended-grapheme-like spans. This is deliberately conservative for Thai:
/// combining vowels, tone marks, variation selectors, emoji modifiers, and ZWJ sequences
/// stay with their base character whenever the chunk budget permits it.
fn cluster_spans(text: &str, max_units: usize) -> Vec<(usize, usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut spans = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let (start, first) = chars[index];
        let mut end = start + first.len_utf8();
        let mut units = first.len_utf16();
        index += 1;

        if is_regional_indicator(first)
            && index < chars.len()
            && is_regional_indicator(chars[index].1)
            && units + chars[index].1.len_utf16() <= max_units
        {
            units += chars[index].1.len_utf16();
            end = chars[index].0 + chars[index].1.len_utf8();
            index += 1;
        }

        while index < chars.len() {
            let (next_index, next_ch) = chars[index];
            let next_units = next_ch.len_utf16();
            if is_cluster_extension(next_ch) && units + next_units <= max_units {
                units += next_units;
                end = next_index + next_ch.len_utf8();
                index += 1;
                continue;
            }
            if next_ch == '\u{200D}' {
                let zwj_end = zwj_sequence_end(&chars, index, units, max_units);
                if zwj_end.end_index > index {
                    units = zwj_end.units;
                    end = zwj_end.end_byte;
                    index = zwj_end.end_index;
                    continue;
                }
            }
            break;
        }
        spans.push((start, end, units));
    }
    spans
}

struct ZwjEnd {
    end_index: usize,
    end_byte: usize,
    units: usize,
}

fn zwj_sequence_end(
    chars: &[(usize, char)],
    zwj_index: usize,
    base_units: usize,
    max_units: usize,
) -> ZwjEnd {
    let fallback = ZwjEnd {
        end_index: zwj_index,
        end_byte: chars[zwj_index].0,
        units: base_units,
    };
    let Some((_, zwj_char)) = chars.get(zwj_index).copied() else {
        return fallback;
    };
    let Some((next_byte, next_char)) = chars.get(zwj_index + 1).copied() else {
        return fallback;
    };
    let mut units = base_units + zwj_char.len_utf16() + next_char.len_utf16();
    if units > max_units {
        return fallback;
    }
    let mut end_index = zwj_index + 2;
    let mut end_byte = next_byte + next_char.len_utf8();
    while let Some((byte, ch)) = chars.get(end_index).copied() {
        if !is_cluster_extension(ch) || units + ch.len_utf16() > max_units {
            break;
        }
        units += ch.len_utf16();
        end_index += 1;
        end_byte = byte + ch.len_utf8();
    }
    ZwjEnd {
        end_index,
        end_byte,
        units,
    }
}

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch as u32, 0x1F1E6..=0x1F1FF)
}

fn is_cluster_extension(ch: char) -> bool {
    is_combining_or_variation_mark(ch) || matches!(ch as u32, 0x1F3FB..=0x1F3FF | 0x20E3)
}

pub struct LineAccessToken {
    secret: Zeroizing<String>,
}

impl std::fmt::Debug for LineAccessToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LineAccessToken([redacted])")
    }
}

impl LineAccessToken {
    pub fn new(secret: impl Into<String>) -> Result<Self, LineClientError> {
        let secret = secret.into();
        if secret.trim().is_empty()
            || secret.len() > 4_096
            || !secret
                .bytes()
                .all(|byte| byte.is_ascii() && !byte.is_ascii_control() && byte != b' ')
        {
            return Err(LineClientError::InvalidInput(
                "access token must be non-empty printable ASCII without whitespace",
            ));
        }
        Ok(Self {
            secret: Zeroizing::new(secret),
        })
    }

    fn as_str(&self) -> &str {
        &self.secret
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum LineClientError {
    #[error("invalid LINE API base URL")]
    InvalidBaseUrl,
    #[error("LINE API base URL must use HTTPS except loopback test endpoints")]
    InsecureBaseUrl,
    #[error("invalid LINE client input: {0}")]
    InvalidInput(&'static str),
    #[error("LINE API request failed")]
    RequestFailed,
    #[error("LINE API returned non-success status {0}")]
    Status(u16),
    #[error("LINE API returned a malformed success response")]
    MalformedResponse,
}

#[derive(Clone, Debug)]
pub struct LineMessagingClient {
    base_url: reqwest::Url,
    client: reqwest::Client,
}

impl LineMessagingClient {
    pub fn new(api_base_url: &str) -> Result<Self, LineClientError> {
        let mut base_url =
            reqwest::Url::parse(api_base_url).map_err(|_| LineClientError::InvalidBaseUrl)?;
        if base_url.username() != ""
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err(LineClientError::InvalidBaseUrl);
        }
        let is_https = base_url.scheme() == "https";
        let is_loopback_http = base_url.scheme() == "http"
            && matches!(base_url.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
        if !is_https && !is_loopback_http {
            return Err(LineClientError::InsecureBaseUrl);
        }
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .map_err(|_| LineClientError::RequestFailed)?;
        Ok(Self { base_url, client })
    }

    pub async fn reply_messages(
        &self,
        access_token: &LineAccessToken,
        reply_token: &str,
        messages: &[LineMessage],
    ) -> Result<LineSendResponse, LineClientError> {
        validate_reply_token(reply_token)?;
        validate_message_batch(messages)?;
        let body = json!({
            "replyToken": reply_token,
            "messages": messages,
        });
        self.post_json::<_, LineSendResponseWire>("v2/bot/message/reply", access_token, &body)
            .await
            .map(|wire| wire.into_send_response())
    }

    pub async fn push_messages(
        &self,
        access_token: &LineAccessToken,
        to: &str,
        messages: &[LineMessage],
    ) -> Result<LineSendResponse, LineClientError> {
        validate_line_id_like(to, "recipient id")?;
        validate_message_batch(messages)?;
        let body = json!({
            "to": to,
            "messages": messages,
        });
        self.post_json::<_, LineSendResponseWire>("v2/bot/message/push", access_token, &body)
            .await
            .map(|wire| wire.into_send_response())
    }

    pub async fn start_loading_animation(
        &self,
        access_token: &LineAccessToken,
        chat_id: &str,
        loading_seconds: u32,
    ) -> Result<u16, LineClientError> {
        validate_line_id_like(chat_id, "chat id")?;
        let body = json!({
            "chatId": chat_id,
            "loadingSeconds": clamp_loading_seconds(loading_seconds),
        });
        let response = self
            .post_empty("v2/bot/chat/loading/start", access_token, &body)
            .await?;
        Ok(response)
    }

    pub async fn get_group_member_profile(
        &self,
        access_token: &LineAccessToken,
        group_id: &str,
        user_id: &str,
    ) -> Result<LineUserProfile, LineClientError> {
        validate_line_id_like(group_id, "group id")?;
        validate_line_id_like(user_id, "user id")?;
        self.get_json(
            &format!("v2/bot/group/{group_id}/member/{user_id}"),
            access_token,
        )
        .await
    }

    pub async fn get_user_profile(
        &self,
        access_token: &LineAccessToken,
        user_id: &str,
    ) -> Result<LineUserProfile, LineClientError> {
        validate_line_id_like(user_id, "user id")?;
        self.get_json(&format!("v2/bot/profile/{user_id}"), access_token)
            .await
    }

    async fn post_json<T, R>(
        &self,
        path: &str,
        access_token: &LineAccessToken,
        body: &T,
    ) -> Result<R, LineClientError>
    where
        T: Serialize + ?Sized,
        R: for<'de> Deserialize<'de>,
    {
        let response = self
            .request(reqwest::Method::POST, path, access_token)?
            .json(body)
            .send()
            .await
            .map_err(|_| LineClientError::RequestFailed)?;
        if !response.status().is_success() {
            return Err(LineClientError::Status(response.status().as_u16()));
        }
        response
            .json::<R>()
            .await
            .map_err(|_| LineClientError::MalformedResponse)
    }

    async fn post_empty<T>(
        &self,
        path: &str,
        access_token: &LineAccessToken,
        body: &T,
    ) -> Result<u16, LineClientError>
    where
        T: Serialize + ?Sized,
    {
        let response = self
            .request(reqwest::Method::POST, path, access_token)?
            .json(body)
            .send()
            .await
            .map_err(|_| LineClientError::RequestFailed)?;
        let status = response.status().as_u16();
        if response.status().is_success() {
            Ok(status)
        } else {
            Err(LineClientError::Status(status))
        }
    }

    async fn get_json<R>(
        &self,
        path: &str,
        access_token: &LineAccessToken,
    ) -> Result<R, LineClientError>
    where
        R: for<'de> Deserialize<'de>,
    {
        let response = self
            .request(reqwest::Method::GET, path, access_token)?
            .send()
            .await
            .map_err(|_| LineClientError::RequestFailed)?;
        if !response.status().is_success() {
            return Err(LineClientError::Status(response.status().as_u16()));
        }
        response
            .json::<R>()
            .await
            .map_err(|_| LineClientError::MalformedResponse)
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        access_token: &LineAccessToken,
    ) -> Result<reqwest::RequestBuilder, LineClientError> {
        let url = self
            .base_url
            .join(path)
            .map_err(|_| LineClientError::InvalidBaseUrl)?;
        Ok(self
            .client
            .request(method, url)
            .bearer_auth(access_token.as_str()))
    }
}

impl Default for LineMessagingClient {
    fn default() -> Self {
        Self::new(LINE_API_DEFAULT_BASE_URL).expect("default LINE API base URL is valid HTTPS")
    }
}

fn clamp_loading_seconds(seconds: u32) -> u32 {
    let clamped = seconds.clamp(5, 60);
    clamped.div_ceil(5) * 5
}

fn validate_line_id_like(value: &str, field: &'static str) -> Result<(), LineClientError> {
    if value.is_empty()
        || value.len() > 128
        || !value.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(LineClientError::InvalidInput(field));
    }
    Ok(())
}

fn validate_reply_token(value: &str) -> Result<(), LineClientError> {
    if value.is_empty()
        || value.len() > 512
        || !value
            .bytes()
            .all(|byte| byte.is_ascii() && !byte.is_ascii_control() && !byte.is_ascii_whitespace())
    {
        return Err(LineClientError::InvalidInput("reply token"));
    }
    Ok(())
}

fn validate_message_batch(messages: &[LineMessage]) -> Result<(), LineClientError> {
    if messages.is_empty() || messages.len() > LINE_MAX_MESSAGES_PER_BATCH {
        return Err(LineClientError::InvalidInput(
            "LINE batches require 1 to 5 messages",
        ));
    }
    for message in messages {
        match message {
            LineMessage::Text {
                text, quick_reply, ..
            } => {
                if text.is_empty() || utf16_len(text) > LINE_TEXT_MESSAGE_MAX_CHARS {
                    return Err(LineClientError::InvalidInput(
                        "text message must be 1 to 5000 UTF-16 characters",
                    ));
                }
                validate_quick_reply(quick_reply)?;
            }
            LineMessage::Flex {
                alt_text,
                contents,
                quick_reply,
                ..
            } => {
                if alt_text.trim().is_empty() || utf16_len(alt_text) > 400 {
                    return Err(LineClientError::InvalidInput(
                        "flex alt text must be 1 to 400 UTF-16 characters",
                    ));
                }
                if contents.get("type").and_then(Value::as_str) != Some("bubble") {
                    return Err(LineClientError::InvalidInput(
                        "only LINE Flex bubble containers are accepted",
                    ));
                }
                validate_quick_reply(quick_reply)?;
            }
        }
    }
    Ok(())
}

fn validate_quick_reply(quick_reply: &Option<LineQuickReply>) -> Result<(), LineClientError> {
    if let Some(quick_reply) = quick_reply {
        if quick_reply.items.len() > 13 {
            return Err(LineClientError::InvalidInput(
                "LINE quick reply supports at most 13 items",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineSendResponse {
    pub sent_messages: Vec<LineSentMessage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineSentMessage {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "quoteToken", default)]
    pub quote_token: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct LineSendResponseWire {
    #[serde(rename = "sentMessages", default)]
    sent_messages: Vec<LineSentMessage>,
}

impl LineSendResponseWire {
    fn into_send_response(self) -> LineSendResponse {
        LineSendResponse {
            sent_messages: self.sent_messages,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineUserProfile {
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "userId")]
    pub user_id: String,
    #[serde(rename = "pictureUrl", default)]
    pub picture_url: Option<String>,
    #[serde(rename = "statusMessage", default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::Json;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    fn binding(agent_id: &str, aliases: &[&str]) -> AgentAliasBinding {
        AgentAliasBinding {
            agent_id: agent_id.to_string(),
            display_name: agent_id.to_string(),
            aliases: aliases.iter().map(|alias| alias.to_string()).collect(),
        }
    }

    fn two_agent_bindings() -> Vec<AgentAliasBinding> {
        vec![
            binding("agent-dev", &["dev", "เดวิน"]),
            binding("agent-ops", &["ops", "ออปส์"]),
        ]
    }

    fn text_event(source_type: LineSourceType, text: &str) -> LineWebhookEvent {
        let source = match source_type {
            LineSourceType::User => LineEventSource {
                source_type,
                user_id: Some("Uuser1".to_string()),
                group_id: None,
                room_id: None,
            },
            LineSourceType::Group => LineEventSource {
                source_type,
                user_id: Some("Uuser1".to_string()),
                group_id: Some("Cgroup1".to_string()),
                room_id: None,
            },
            LineSourceType::Room => LineEventSource {
                source_type,
                user_id: Some("Uuser1".to_string()),
                group_id: None,
                room_id: Some("Rroom1".to_string()),
            },
            LineSourceType::Unknown => LineEventSource {
                source_type,
                user_id: None,
                group_id: None,
                room_id: None,
            },
        };
        LineWebhookEvent {
            event_type: LineWebhookEventType::Message,
            webhook_event_id: "01TEST".to_string(),
            delivery_context: LineDeliveryContext {
                is_redelivery: false,
            },
            timestamp: 1_762_000_000_000,
            reply_token: Some("replytoken1".to_string()),
            source: Some(source),
            message: Some(LineEventMessage {
                id: "msg1".to_string(),
                message_type: "text".to_string(),
                text: Some(text.to_string()),
                quoted_message_id: None,
                quote_token: Some("quote-token".to_string()),
                mention: None,
            }),
            postback: None,
        }
    }

    fn add_self_mention(event: &mut LineWebhookEvent, length: usize) {
        event.message.as_mut().unwrap().mention = Some(LineMention {
            mentionees: vec![LineMentionee {
                index: 0,
                length,
                user_id: Some("Ubot1".to_string()),
                mentionee_type: Some("user".to_string()),
                is_self: Some(true),
            }],
        });
    }

    fn route_context<'a>(
        mode: LineRoutingMode,
        event: &'a LineWebhookEvent,
        bindings: &'a [AgentAliasBinding],
        quoted_sender_agent_id: Option<&'a str>,
    ) -> LineRouteContext<'a> {
        LineRouteContext {
            mode,
            event,
            agent_aliases: bindings,
            bot_user_id: Some("Ubot1"),
            dedicated_agent_id: Some("agent-dev"),
            default_agent_id: None,
            quoted_sender_agent_id,
        }
    }

    #[test]
    fn line_signature_verification_accepts_official_example() {
        let body = br#"{"destination":"U8e742f61d673b39c7fff3cecb7536ef0","events":[]}"#;
        assert!(verify_line_signature(
            "8c570fa6dd201bb328f1c1eac23a96d8",
            body,
            "GhRKmvmHys4Pi8DxkF4+EayaH0OqtJtaZxgTD9fMDLs="
        ));
    }

    #[test]
    fn line_signature_verification_fail_closed_cases() {
        let body = br#"{"destination":"U8e742f61d673b39c7fff3cecb7536ef0","events":[]}"#;
        let secret = "8c570fa6dd201bb328f1c1eac23a96d8";
        let signature = "GhRKmvmHys4Pi8DxkF4+EayaH0OqtJtaZxgTD9fMDLs=";
        assert!(!verify_line_signature(secret, b"{}", signature));
        assert!(!verify_line_signature("wrong-secret", body, signature));
        assert!(!verify_line_signature(secret, body, "not valid base64!!!"));
        assert!(!verify_line_signature(secret, body, ""));
        assert!(!verify_line_signature("", body, signature));
        assert!(!verify_line_signature("   ", body, signature));
    }

    #[test]
    fn webhook_parser_reads_message_mention_quote_and_postback_fields() {
        let body: LineWebhookBody = serde_json::from_str(
            r##"{
              "destination":"UbotDestination",
              "events":[{
                "replyToken":"reply-token",
                "type":"message",
                "timestamp":1462629479859,
                "source":{"type":"group","groupId":"Cgroup","userId":"Uuser"},
                "webhookEventId":"01FZ74A0TDDPYRVKNK77XKC3ZR",
                "deliveryContext":{"isRedelivery":false},
                "message":{
                  "id":"444573844083572737",
                  "type":"text",
                  "quoteToken":"q3Plxr4AgKd",
                  "quotedMessageId":"123456789",
                  "text":"@All @example Good Morning!!",
                  "mention":{"mentionees":[
                    {"index":0,"length":4,"type":"all"},
                    {"index":5,"length":8,"userId":"U49585cd0d5","type":"user","isSelf":false}
                  ]}
                }
              },{
                "replyToken":"postback-reply",
                "type":"postback",
                "timestamp":1462629479860,
                "source":{"type":"user","userId":"Uuser"},
                "webhookEventId":"01FZ74A0TDDPYRVKNK77XKC3ZS",
                "deliveryContext":{"isRedelivery":true},
                "postback":{"data":"opensui:v1:act1:approve","params":{"date":"2026-11-29"}}
              }]
            }"##,
        )
        .unwrap();
        assert_eq!(body.destination.as_deref(), Some("UbotDestination"));
        assert_eq!(body.events.len(), 2);
        let message = body.events[0].message.as_ref().unwrap();
        assert_eq!(message.quote_token.as_deref(), Some("q3Plxr4AgKd"));
        assert_eq!(message.quoted_message_id.as_deref(), Some("123456789"));
        assert_eq!(message.mention.as_ref().unwrap().mentionees.len(), 2);
        assert_eq!(
            body.events[0].source.as_ref().unwrap().source_type,
            LineSourceType::Group
        );
        let postback_event = &body.events[1];
        assert_eq!(postback_event.event_type, LineWebhookEventType::Postback);
        assert!(postback_event.delivery_context.is_redelivery);
        assert_eq!(
            postback_event.postback.as_ref().unwrap().data,
            "opensui:v1:act1:approve"
        );
        assert!(postback_event.postback.as_ref().unwrap().params.is_some());
    }

    #[test]
    fn group_chatter_without_mention_alias_or_quote_never_routes() {
        let bindings = two_agent_bindings();
        let event = text_event(LineSourceType::Group, "สวัสดีทีม วันนี้เป็นไงบ้าง");
        for mode in [LineRoutingMode::Dedicated, LineRoutingMode::GroupHub] {
            assert_eq!(
                resolve_line_message_route(route_context(mode, &event, &bindings, None)),
                LineRouteDecision::Ignore
            );
        }
    }

    #[test]
    fn dedicated_group_routes_only_real_bot_mention_and_strips_utf16_mention() {
        let bindings = two_agent_bindings();
        let mut event = text_event(LineSourceType::Group, "@Bot ช่วยรีวิวหน่อย");
        add_self_mention(&mut event, 4);
        let decision = resolve_line_message_route(route_context(
            LineRoutingMode::Dedicated,
            &event,
            &bindings,
            None,
        ));
        assert_eq!(
            decision,
            LineRouteDecision::RouteToAgent {
                agent_id: "agent-dev".to_string(),
                cleaned_prompt: "ช่วยรีวิวหน่อย".to_string(),
                matched_by: "bot_mention".to_string(),
            }
        );
    }

    #[test]
    fn dedicated_group_ignores_mention_of_someone_else() {
        let bindings = two_agent_bindings();
        let mut event = text_event(LineSourceType::Group, "@Friend ช่วยรีวิวหน่อย");
        event.message.as_mut().unwrap().mention = Some(LineMention {
            mentionees: vec![LineMentionee {
                index: 0,
                length: 7,
                user_id: Some("Ufriend".to_string()),
                mentionee_type: Some("user".to_string()),
                is_self: Some(false),
            }],
        });
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::Dedicated,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::Ignore
        );
    }

    #[test]
    fn aliases_match_ascii_case_insensitively_but_not_inside_longer_tokens() {
        let bindings = two_agent_bindings();
        let event = text_event(LineSourceType::Group, "@DeV ทำต่อ");
        assert!(matches!(
            resolve_line_message_route(route_context(
                LineRoutingMode::Dedicated,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent { ref agent_id, ref matched_by, .. }
                if agent_id == "agent-dev" && matched_by == "alias"
        ));

        for text in ["@dev-team ทำต่อ", "@เดวินเพิ่มเติม ทำต่อ", "mailme@dev ทำต่อ"]
        {
            let event = text_event(LineSourceType::Group, text);
            assert_eq!(
                resolve_line_message_route(route_context(
                    LineRoutingMode::GroupHub,
                    &event,
                    &bindings,
                    None,
                )),
                LineRouteDecision::Ignore,
                "unexpected partial alias match in {text}"
            );
        }
    }

    #[test]
    fn quoted_sender_routes_dedicated_and_grouphub_only_to_known_agents() {
        let bindings = two_agent_bindings();
        let event = text_event(LineSourceType::Room, "ทำต่อจากข้อความนี้");
        for mode in [LineRoutingMode::Dedicated, LineRoutingMode::GroupHub] {
            let decision = resolve_line_message_route(route_context(
                mode,
                &event,
                &bindings,
                Some("agent-dev"),
            ));
            assert!(matches!(
                decision,
                LineRouteDecision::RouteToAgent { ref agent_id, ref matched_by, .. }
                    if agent_id == "agent-dev" && matched_by == "quote"
            ));
        }
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                Some("unknown-agent"),
            )),
            LineRouteDecision::Ignore
        );
    }

    #[test]
    fn grouphub_thai_alias_routes_and_cleans_prompt_without_unicode_damage() {
        let bindings = two_agent_bindings();
        let event = text_event(LineSourceType::Group, "@เดวิน ช่วยทำอีกครั้ง");
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent {
                agent_id: "agent-dev".to_string(),
                cleaned_prompt: "ช่วยทำอีกครั้ง".to_string(),
                matched_by: "alias".to_string(),
            }
        );
    }

    #[test]
    fn grouphub_combined_bot_mention_and_alias_are_both_stripped() {
        let bindings = two_agent_bindings();
        let mut event = text_event(LineSourceType::Group, "@Bot @dev ช่วยทำ");
        add_self_mention(&mut event, 4);
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent {
                agent_id: "agent-dev".to_string(),
                cleaned_prompt: "ช่วยทำ".to_string(),
                matched_by: "alias".to_string(),
            }
        );
    }

    #[test]
    fn grouphub_self_mention_needs_selection_for_multiple_agents() {
        let bindings = two_agent_bindings();
        let mut event = text_event(LineSourceType::Group, "@Bot ช่วยหน่อย");
        add_self_mention(&mut event, 4);
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::NeedsAgentSelection {
                candidates: vec!["agent-dev".to_string(), "agent-ops".to_string()],
                cleaned_prompt: "ช่วยหน่อย".to_string(),
            }
        );
    }

    #[test]
    fn grouphub_self_mention_routes_single_agent_hub() {
        let bindings = vec![binding("agent-dev", &["dev"])];
        let mut event = text_event(LineSourceType::Group, "@Bot ช่วยหน่อย");
        add_self_mention(&mut event, 4);
        assert!(matches!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent { ref agent_id, .. } if agent_id == "agent-dev"
        ));
    }

    #[test]
    fn dm_dedicated_routes_directly_and_grouphub_uses_alias_quote_then_default() {
        let bindings = two_agent_bindings();
        let ordinary = text_event(LineSourceType::User, "ทำงานต่อ");
        assert!(matches!(
            resolve_line_message_route(route_context(
                LineRoutingMode::Dedicated,
                &ordinary,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent { ref agent_id, ref matched_by, .. }
                if agent_id == "agent-dev" && matched_by == "direct_dedicated"
        ));

        let mut default_context =
            route_context(LineRoutingMode::GroupHub, &ordinary, &bindings, None);
        default_context.default_agent_id = Some("agent-ops");
        assert!(matches!(
            resolve_line_message_route(default_context),
            LineRouteDecision::RouteToAgent { ref agent_id, ref matched_by, .. }
                if agent_id == "agent-ops" && matched_by == "default_agent"
        ));

        let alias_event = text_event(LineSourceType::User, "@ops งานเร่งด่วน");
        assert!(matches!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &alias_event,
                &bindings,
                Some("agent-dev"),
            )),
            LineRouteDecision::RouteToAgent { ref agent_id, ref matched_by, .. }
                if agent_id == "agent-ops" && matched_by == "alias"
        ));
    }

    #[test]
    fn grouphub_dm_without_default_agent_needs_selection_even_with_one_binding() {
        let bindings = vec![binding("agent-dev", &["dev"])];
        let event = text_event(LineSourceType::User, "ทำงานต่อ");
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::NeedsAgentSelection {
                candidates: vec!["agent-dev".to_string()],
                cleaned_prompt: "ทำงานต่อ".to_string(),
            }
        );
    }

    #[test]
    fn postback_codec_round_trips_and_enforces_line_limit() {
        let action = LinePostbackAction::new(
            "act-01_ABC.xyz",
            LinePostbackChoice::Approve,
            Some("proj-01".to_string()),
        )
        .unwrap();
        let encoded = action.encode().unwrap();
        assert_eq!(encoded, "opensui:v1:act-01_ABC.xyz:approve:proj-01");
        assert_eq!(LinePostbackAction::decode(&encoded).unwrap(), action);
        assert!(encoded.len() <= LINE_POSTBACK_DATA_MAX_BYTES);

        let picker = LinePostbackAction::decode("opensui:v1:act1:pick:proj1").unwrap();
        assert_eq!(picker.choice, LinePostbackChoice::Pick);
        assert_eq!(picker.project_id.as_deref(), Some("proj1"));
    }

    #[test]
    fn postback_codec_rejects_malformed_control_unicode_and_oversized_data() {
        for malformed in [
            "",
            "opensui:v2:act:approve",
            "opensui:v1::approve",
            "opensui:v1:act:unknown",
            "opensui:v1:act:pick",
            "opensui:v1:act:approve:proj:extra",
            "opensui:v1:act:approve:โปรเจกต์",
        ] {
            assert!(
                LinePostbackAction::decode(malformed).is_err(),
                "malformed postback accepted: {malformed:?}"
            );
        }
        assert!(LinePostbackAction::decode("opensui:v1:act:approve\n").is_err());
        let oversized = format!("opensui:v1:{}:approve", "a".repeat(400));
        assert_eq!(
            LinePostbackAction::decode(&oversized),
            Err(LinePostbackError::TooLong)
        );
    }

    #[test]
    fn sender_override_strips_line_token_truncates_and_omits_invalid_icon() {
        let sender = LineSenderOverride::new(
            "  OpenLINE Agent lIne  ",
            Some("http://insecure.example/icon.png"),
        )
        .unwrap();
        assert!(!sender.name.to_ascii_lowercase().contains("line"));
        assert!(sender.name.chars().count() <= 20);
        assert_eq!(sender.icon_url, None);

        let secure =
            LineSenderOverride::new("Sui Devin", Some("https://cdn.example.com/icon.png")).unwrap();
        assert_eq!(secure.name, "Sui Devin");
        assert_eq!(
            secure.icon_url.as_deref(),
            Some("https://cdn.example.com/icon.png")
        );
        assert!(LineSenderOverride::new("LINE", None).is_none());
    }

    fn confirm_input() -> LineProjectConfirmFlexInput {
        LineProjectConfirmFlexInput {
            action_id: "act-confirm".to_string(),
            agent_name: "Devin".to_string(),
            project_id: "proj-main".to_string(),
            project_name: "OpenSUI".to_string(),
            repo_path: "nexus-tech-th/opensui".to_string(),
            task_summary: "Implement LINE multi-agent adapter".to_string(),
            sender: None,
        }
    }

    #[test]
    fn project_confirm_flex_has_bubble_and_expected_postback_buttons() {
        let message = build_project_confirm_flex(&confirm_input()).unwrap();
        let LineMessage::Flex { contents, .. } = message else {
            panic!("confirm builder must produce a flex message")
        };
        assert_eq!(contents["type"], "bubble");
        let buttons = contents["footer"]["contents"].as_array().unwrap();
        assert_eq!(buttons.len(), 3);
        assert_eq!(
            buttons[0]["action"]["label"].as_str().unwrap(),
            "✅ ยืนยัน เริ่มงานเลย"
        );
        assert_eq!(
            buttons[1]["action"]["label"].as_str().unwrap(),
            "🔁 เปลี่ยนโปรเจค"
        );
        assert_eq!(buttons[2]["action"]["label"].as_str().unwrap(), "❌ ยกเลิก");
        for button in buttons {
            let data = button["action"]["data"].as_str().unwrap();
            assert!(data.starts_with("opensui:v1:act-confirm:"));
            assert!(data.len() <= LINE_POSTBACK_DATA_MAX_BYTES);
            assert!(LinePostbackAction::decode(data).is_ok());
        }
    }

    #[test]
    fn project_picker_limits_inline_candidates_and_uses_quick_reply_overflow() {
        let candidates = (1..=6)
            .map(|index| LineProjectCandidate {
                project_id: format!("proj{index}"),
                name: format!("Project {index}"),
                repo_path: format!("org/repo{index}"),
                confidence_percent: Some(90 - index as u8),
            })
            .collect();
        let input = LineProjectPickerFlexInput {
            action_id: "act-pick".to_string(),
            agent_name: "Devin".to_string(),
            task_summary: "Ambiguous task".to_string(),
            candidates,
            sender: None,
        };
        let message = build_project_picker_flex(&input).unwrap();
        let LineMessage::Flex {
            contents,
            quick_reply,
            ..
        } = message
        else {
            panic!("picker builder must produce a flex message")
        };
        let buttons = contents["footer"]["contents"].as_array().unwrap();
        assert_eq!(buttons.len(), 6);
        assert_eq!(
            buttons[4]["action"]["label"].as_str().unwrap(),
            "💬 ดึงแชทย้อนหลังเพิ่ม"
        );
        let quick_reply = quick_reply.expect("overflow quick reply");
        assert_eq!(quick_reply.items.len(), 2);
        for item in quick_reply.items {
            let LineQuickReplyAction::Postback { label, data } = item.action;
            assert!(label.chars().count() <= 20);
            assert!(LinePostbackAction::decode(&data).is_ok());
        }
    }

    #[test]
    fn attention_and_secret_cards_encode_fail_closed_actions_and_safe_secret_guidance() {
        let attention = build_attention_approval_flex(&LineAttentionApprovalFlexInput {
            action_id: "att-1".to_string(),
            title: "Approve production migration".to_string(),
            summary: "Devin requests permission to run migration".to_string(),
            agent_name: Some("Devin".to_string()),
            project_name: Some("OpenSUI".to_string()),
            sender: None,
        })
        .unwrap();
        let LineMessage::Flex { contents, .. } = attention else {
            panic!("attention builder must produce flex")
        };
        let buttons = contents["footer"]["contents"].as_array().unwrap();
        assert_eq!(buttons[0]["action"]["label"], "✅ อนุมัติ");
        assert_eq!(buttons[1]["action"]["label"], "❌ ปฏิเสธ");

        let secret = build_secret_handoff_flex(&LineSecretHandoffFlexInput {
            vault_url: "https://opensui.example.com/vault/cards/card-1".to_string(),
            reason: "GitHub token required".to_string(),
            sender: None,
        })
        .unwrap();
        let LineMessage::Flex { contents, .. } = secret else {
            panic!("secret handoff builder must produce flex")
        };
        assert_eq!(contents["footer"]["contents"][0]["action"]["type"], "uri");
        let serialized = contents.to_string();
        assert!(serialized.contains("ห้ามวาง token"));
        assert!(serialized.contains("Private Vault"));

        assert!(build_secret_handoff_flex(&LineSecretHandoffFlexInput {
            vault_url: "http://insecure.example.com/vault".to_string(),
            reason: "x".to_string(),
            sender: None,
        })
        .is_err());
    }

    #[test]
    fn chunking_is_utf8_thai_cluster_safe_and_batch_limited() {
        let chunks = chunk_line_text("abก้", 3);
        assert_eq!(chunks, vec!["ab".to_string(), "ก้".to_string()]);
        assert!(chunks.iter().all(|chunk| utf16_len(chunk) <= 3));

        let long_ascii = "a".repeat(30);
        let chunks = chunk_line_text(&long_ascii, 5);
        assert_eq!(chunks.len(), LINE_MAX_MESSAGES_PER_BATCH);
        assert!(chunks.iter().all(|chunk| utf16_len(chunk) <= 5));
        assert!(chunks[4].ends_with('…'));

        let emoji = "👨‍👩‍👧‍👦".repeat(10);
        for chunk in chunk_line_text(&emoji, 8) {
            assert!(std::str::from_utf8(chunk.as_bytes()).is_ok());
        }
    }

    #[derive(Clone)]
    struct MockLineState {
        captured: Arc<Mutex<Vec<CapturedLineRequest>>>,
    }

    #[derive(Clone, Debug)]
    struct CapturedLineRequest {
        path: String,
        authorization: Option<String>,
        body: Value,
    }

    fn capture_request(state: &MockLineState, path: &str, headers: &HeaderMap, body: Value) {
        state.captured.lock().unwrap().push(CapturedLineRequest {
            path: path.to_string(),
            authorization: headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string),
            body,
        });
    }

    async fn mock_reply(
        State(state): State<MockLineState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        capture_request(&state, "/v2/bot/message/reply", &headers, body);
        (
            StatusCode::OK,
            Json(json!({"sentMessages":[{"id":"m-reply","quoteToken":"qt-reply"}]})),
        )
    }

    async fn mock_push(
        State(state): State<MockLineState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        capture_request(&state, "/v2/bot/message/push", &headers, body);
        (
            StatusCode::OK,
            Json(json!({"sentMessages":[{"id":"m-push","quoteToken":"qt-push"}]})),
        )
    }

    async fn mock_loading(
        State(state): State<MockLineState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        capture_request(&state, "/v2/bot/chat/loading/start", &headers, body);
        (StatusCode::ACCEPTED, Json(json!({})))
    }

    async fn mock_user_profile(
        State(state): State<MockLineState>,
        Path(user_id): Path<String>,
        headers: HeaderMap,
    ) -> Json<Value> {
        capture_request(
            &state,
            &format!("/v2/bot/profile/{user_id}"),
            &headers,
            Value::Null,
        );
        Json(json!({
            "displayName":"OpenSUI User",
            "userId":user_id,
            "pictureUrl":"https://cdn.example.com/user.png",
            "statusMessage":"working",
            "language":"th"
        }))
    }

    async fn mock_group_profile(
        State(state): State<MockLineState>,
        Path((group_id, user_id)): Path<(String, String)>,
        headers: HeaderMap,
    ) -> Json<Value> {
        capture_request(
            &state,
            &format!("/v2/bot/group/{group_id}/member/{user_id}"),
            &headers,
            Value::Null,
        );
        Json(json!({
            "displayName":"Group Member",
            "userId":user_id,
            "pictureUrl":"https://cdn.example.com/member.png"
        }))
    }

    async fn spawn_line_mock() -> (String, Arc<Mutex<Vec<CapturedLineRequest>>>) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let state = MockLineState {
            captured: Arc::clone(&captured),
        };
        let app = axum::Router::new()
            .route("/v2/bot/message/reply", post(mock_reply))
            .route("/v2/bot/message/push", post(mock_push))
            .route("/v2/bot/chat/loading/start", post(mock_loading))
            .route("/v2/bot/profile/{user_id}", get(mock_user_profile))
            .route(
                "/v2/bot/group/{group_id}/member/{user_id}",
                get(mock_group_profile),
            )
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), captured)
    }

    #[tokio::test]
    async fn line_client_posts_reply_push_loading_and_reads_profiles_on_loopback() {
        let (base_url, captured) = spawn_line_mock().await;
        let client = LineMessagingClient::new(&base_url).unwrap();
        let token = LineAccessToken::new("testtoken123").unwrap();
        let message = LineMessage::text("สวัสดี", None);

        let reply = client
            .reply_messages(&token, "replytoken1", std::slice::from_ref(&message))
            .await
            .unwrap();
        assert_eq!(
            reply.sent_messages[0].quote_token.as_deref(),
            Some("qt-reply")
        );
        let push = client
            .push_messages(&token, "Uuser1", &[message])
            .await
            .unwrap();
        assert_eq!(push.sent_messages[0].id.as_deref(), Some("m-push"));
        assert_eq!(
            client
                .start_loading_animation(&token, "Uuser1", 7)
                .await
                .unwrap(),
            202
        );
        let profile = client.get_user_profile(&token, "Uuser1").await.unwrap();
        assert_eq!(profile.display_name, "OpenSUI User");
        let member = client
            .get_group_member_profile(&token, "Cgroup1", "Uuser1")
            .await
            .unwrap();
        assert_eq!(member.display_name, "Group Member");

        let captured = captured.lock().unwrap().clone();
        assert_eq!(captured.len(), 5);
        assert!(captured
            .iter()
            .all(|request| request.authorization.as_deref() == Some("Bearer testtoken123")));
        assert_eq!(captured[0].path, "/v2/bot/message/reply");
        assert_eq!(captured[0].body["replyToken"], "replytoken1");
        assert_eq!(captured[1].path, "/v2/bot/message/push");
        assert_eq!(captured[1].body["to"], "Uuser1");
        assert_eq!(captured[2].path, "/v2/bot/chat/loading/start");
        assert_eq!(captured[2].body["loadingSeconds"], 10);
        assert_eq!(captured[3].path, "/v2/bot/profile/Uuser1");
        assert_eq!(captured[4].path, "/v2/bot/group/Cgroup1/member/Uuser1");
    }

    async fn spawn_leaky_error_mock() -> String {
        async fn leaky_error(headers: HeaderMap) -> (StatusCode, Json<Value>) {
            let auth = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_string();
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"message":format!("bad token echoed: {auth}")})),
            )
        }
        let app = axum::Router::new().route("/v2/bot/message/reply", post(leaky_error));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn line_client_http_errors_never_leak_bearer_token() {
        let base_url = spawn_leaky_error_mock().await;
        let client = LineMessagingClient::new(&base_url).unwrap();
        let secret_token = "linebearersecret123";
        let token = LineAccessToken::new(secret_token).unwrap();
        assert!(!format!("{token:?}").contains(secret_token));
        assert!(!format!("{client:?}").contains(secret_token));

        let error = client
            .reply_messages(&token, "replytoken1", &[LineMessage::text("hello", None)])
            .await
            .unwrap_err();
        assert_eq!(error, LineClientError::Status(401));
        assert!(!format!("{error}").contains(secret_token));
        assert!(!format!("{error:?}").contains(secret_token));
    }

    #[test]
    fn webhook_parser_accepts_required_lifecycle_event_types() {
        for (raw, expected) in [
            ("message", LineWebhookEventType::Message),
            ("postback", LineWebhookEventType::Postback),
            ("join", LineWebhookEventType::Join),
            ("leave", LineWebhookEventType::Leave),
            ("follow", LineWebhookEventType::Follow),
            ("unfollow", LineWebhookEventType::Unfollow),
        ] {
            let body: LineWebhookBody = serde_json::from_str(&format!(
                r#"{{"destination":"Ubot","events":[{{"type":"{raw}","webhookEventId":"id","deliveryContext":{{"isRedelivery":false}},"timestamp":1,"source":{{"type":"user","userId":"Uuser1"}}}}]}}"#
            ))
            .unwrap();
            assert_eq!(body.events[0].event_type, expected);
        }
    }

    #[test]
    fn utf16_mention_offsets_strip_emoji_and_match_bot_user_id_without_is_self() {
        let bindings = two_agent_bindings();
        let mut event = text_event(LineSourceType::Group, "@B😀t งาน");
        event.message.as_mut().unwrap().mention = Some(LineMention {
            mentionees: vec![LineMentionee {
                index: 0,
                length: 5,
                user_id: Some("Ubot1".to_string()),
                mentionee_type: Some("user".to_string()),
                is_self: None,
            }],
        });
        assert_eq!(
            resolve_line_message_route(route_context(
                LineRoutingMode::Dedicated,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent {
                agent_id: "agent-dev".to_string(),
                cleaned_prompt: "งาน".to_string(),
                matched_by: "bot_mention".to_string(),
            }
        );
    }

    #[test]
    fn longest_clean_alias_wins_when_aliases_overlap_at_a_boundary() {
        let bindings = vec![
            binding("agent-short", &["dev"]),
            binding("agent-long", &["dev!"]),
        ];
        let event = text_event(LineSourceType::Group, "@dev! deploy");
        assert!(matches!(
            resolve_line_message_route(route_context(
                LineRoutingMode::GroupHub,
                &event,
                &bindings,
                None,
            )),
            LineRouteDecision::RouteToAgent { ref agent_id, ref cleaned_prompt, .. }
                if agent_id == "agent-long" && cleaned_prompt == "deploy"
        ));
    }

    #[test]
    fn quick_reply_serializes_to_line_postback_action_shape() {
        let quick_reply = LineQuickReply {
            items: vec![LineQuickReplyItem {
                item_type: "action".to_string(),
                action: LineQuickReplyAction::Postback {
                    label: "📁 Project".to_string(),
                    data: "opensui:v1:act:pick:proj".to_string(),
                },
            }],
        };
        let value = serde_json::to_value(&quick_reply).unwrap();
        assert_eq!(value["items"][0]["type"], "action");
        assert_eq!(value["items"][0]["action"]["type"], "postback");
        assert_eq!(value["items"][0]["action"]["label"], "📁 Project");
    }

    #[test]
    fn chunking_caps_maximum_at_conservative_line_safe_length() {
        let chunks = chunk_line_text(&"a".repeat(9_700), 9_999);
        assert_eq!(chunks.len(), 3);
        assert_eq!(utf16_len(&chunks[0]), LINE_SAFE_TEXT_CHUNK_CHARS);
        assert_eq!(utf16_len(&chunks[1]), LINE_SAFE_TEXT_CHUNK_CHARS);
        assert_eq!(utf16_len(&chunks[2]), 100);
    }

    #[test]
    fn line_client_rejects_non_https_except_loopback() {
        assert_eq!(
            LineMessagingClient::new("http://api.line.me").unwrap_err(),
            LineClientError::InsecureBaseUrl
        );
        assert!(LineMessagingClient::new("https://api.line.me").is_ok());
        assert!(LineMessagingClient::new("http://127.0.0.1:9999").is_ok());
        assert!(LineMessagingClient::new("http://localhost:9999").is_ok());
        assert!(LineMessagingClient::new("https://user:pass@example.com").is_err());
        assert!(LineMessagingClient::new("https://api.line.me?debug=1").is_err());
        assert!(LineMessagingClient::new("https://api.line.me#fragment").is_err());
    }

    #[test]
    fn line_client_input_validation_enforces_five_message_batch() {
        let client = LineMessagingClient::new("http://127.0.0.1:9999").unwrap();
        let token = LineAccessToken::new("testtoken123").unwrap();
        let messages = vec![LineMessage::text("x", None); 6];
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime
            .block_on(client.push_messages(&token, "Uuser1", &messages))
            .unwrap_err();
        assert!(matches!(error, LineClientError::InvalidInput(_)));
    }
}
