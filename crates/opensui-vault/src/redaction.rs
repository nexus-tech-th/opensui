use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, OnceLock, RwLock};

use base64::Engine;
use regex::Regex;

/// Minimum non-whitespace character count required for any brokered secret so
/// `RedactionRegistry` can guarantee total redaction without false positives.
pub const MIN_SECRET_NON_WS_CHARS: usize = 6;
/// Maximum byte length allowed for a single brokered secret.
pub const MAX_SECRET_BYTES: usize = 16_384;

/// Canonical secret entropy/length check shared across `SecretBroker`, `RedactionRegistry`,
/// `OrchestratorEngine`, and `opensui-server`: counts non-whitespace characters strictly so
/// interior padding like `"ab    cd"` cannot bypass the 6-character minimum.
pub fn has_minimum_secret_entropy(secret: &str) -> bool {
    let trimmed = secret.trim();
    trimmed.len() >= MIN_SECRET_NON_WS_CHARS
        && secret.len() <= MAX_SECRET_BYTES
        && trimmed.chars().filter(|ch| !ch.is_whitespace()).count() >= MIN_SECRET_NON_WS_CHARS
}

/// Centralized redaction registry. Registered secret literals (plus common encodings)
/// and built-in high-confidence credential shapes are always scrubbed before data is
/// persisted, broadcast, logged, or fed back to a model.
#[derive(Debug, Default)]
struct RegistryInner {
    patterns: HashSet<String>,
    version: u64,
    literal_automaton: Option<Arc<LiteralAutomaton>>,
}

#[derive(Debug, Default, Clone)]
pub struct RedactionRegistry {
    inner: Arc<RwLock<RegistryInner>>,
}

impl RedactionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an independent turn-local copy of the currently registered secret literals so
    /// per-turn ephemeral secrets (e.g. session tokens) can be registered without growing
    /// the long-lived daemon registry unboundedly across turns.
    pub fn fork_ephemeral(&self) -> Self {
        let guard = self.inner.read().expect("redaction lock");
        let snapshot = guard.patterns.clone();
        let version = guard.version;
        let literal_automaton = guard.literal_automaton.clone();
        Self {
            inner: Arc::new(RwLock::new(RegistryInner {
                patterns: snapshot,
                version,
                literal_automaton,
            })),
        }
    }

    pub fn register_secret(&self, secret: &str) {
        if !has_minimum_secret_entropy(secret) {
            return;
        }
        let trimmed = secret.trim();
        let mut guard = self.inner.write().expect("redaction lock");
        for candidate in [secret, trimmed] {
            if candidate.len() < 6 {
                continue;
            }
            guard.patterns.insert(candidate.to_string());
            let b64 = base64::engine::general_purpose::STANDARD.encode(candidate.as_bytes());
            if b64.len() >= 8 {
                guard.patterns.insert(b64);
            }
            let url_encoded = url_encode_minimal(candidate);
            if url_encoded != candidate && url_encoded.len() >= 6 {
                guard.patterns.insert(url_encoded);
            }
        }
        guard.version += 1;
        guard.literal_automaton = None;
    }

    fn redaction_spans(&self, input: &str) -> Vec<(usize, usize)> {
        let mut spans: Vec<(usize, usize)> = pem_private_key_spans(input);
        for regex in builtin_regexes() {
            record_test_reference_scan_bytes(input.len());
            for m in regex.find_iter(input) {
                if m.start() < m.end() {
                    spans.push((m.start(), m.end()));
                }
            }
        }
        spans.extend(google_api_key_spans(input));
        spans.extend(transcript_auth_credential_spans(input));
        spans.extend(self.literal_automaton().spans(input));
        spans.sort_unstable();
        spans
    }

    #[cfg(test)]
    fn registered_patterns_snapshot(&self) -> Vec<String> {
        self.inner
            .read()
            .expect("redaction lock")
            .patterns
            .iter()
            .cloned()
            .collect()
    }

    fn literal_automaton(&self) -> Arc<LiteralAutomaton> {
        if let Some(machine) = self
            .inner
            .read()
            .expect("redaction lock")
            .literal_automaton
            .clone()
        {
            return machine;
        }
        let mut guard = self.inner.write().expect("redaction lock");
        if let Some(machine) = &guard.literal_automaton {
            return machine.clone();
        }
        let patterns = guard
            .patterns
            .iter()
            .filter(|pat| !pat.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>();
        let machine = Arc::new(LiteralAutomaton::build(&patterns, guard.version));
        guard.literal_automaton = Some(machine.clone());
        machine
    }

    fn redact_text_atomic(&self, input: &str) -> String {
        // P0 R3f: interval-merged redaction with zero order hazard. Sequential
        // replace-all was unsound: if the built-in `psk=[^\s&]+` regex fired before a
        // registered literal that CONTAINS a psk fragment (`SECRETTOP!psk=abc!`), the
        // regex destroyed the literal's context and the `SECRETTOP!` prefix leaked.
        // Instead, ALL match byte-ranges from registered literals AND built-in regexes
        // are collected against the ORIGINAL input, sorted, merged (overlapping AND
        // adjacent spans unify into one), and each merged span is replaced exactly once.
        let spans = self.redaction_spans(input);
        if spans.is_empty() {
            record_test_output_copy_bytes(input.len());
            return input.to_string();
        }
        let merged = merge_redaction_spans(spans);
        let mut out = String::with_capacity(input.len());
        let mut cursor = 0usize;
        for (start, end) in merged {
            record_test_span_processing_operations(1);
            push_output_counted(&mut out, &input[cursor..start]);
            push_output_counted(&mut out, "[REDACTED_SECRET]");
            cursor = end;
        }
        push_output_counted(&mut out, &input[cursor..]);
        out
    }

    pub fn redact_text(&self, input: &str) -> String {
        self.redact_text_atomic(input)
    }

    pub fn redact_json(&self, value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::String(s) => serde_json::Value::String(self.redact_text(s)),
            serde_json::Value::Array(arr) => {
                serde_json::Value::Array(arr.iter().map(|v| self.redact_json(v)).collect())
            }
            serde_json::Value::Object(map) => {
                let mut out = serde_json::Map::with_capacity(map.len());
                for (k, v) in map {
                    out.insert(self.redact_text(k), self.redact_json(v));
                }
                serde_json::Value::Object(out)
            }
            other => other.clone(),
        }
    }

    /// Returns `true` when `input` matches a registered secret literal, a built-in
    /// credential regex, or an unclosed/short credential shape (PEM header, Basic/Bearer
    /// header) that must never be accepted as raw plaintext input.
    pub fn contains_secret_shape(&self, input: &str) -> bool {
        if self.redact_text(input) != input {
            return true;
        }
        strict_input_secret_regex().is_match(input)
            || !google_api_key_spans(input).is_empty()
            || !strict_intake_auth_credential_spans(input).is_empty()
    }
}

fn strict_input_secret_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|sk-[A-Za-z0-9_-]{16,}|xox[abposrcde](?:\.xox[abposrcde])?-[A-Za-z0-9-]{8,})",
        )
        .expect("strict input secret regex")
    })
}

fn pem_begin_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"-----BEGIN ([A-Z0-9 ]*PRIVATE KEY)-----").expect("pem begin regex")
    })
}

#[derive(Debug, Clone, Copy)]
struct LogicalLine {
    start: usize,
    content_end: usize,
}

/// Shared logical-line splitter: `\n`, `\r\n`, or a lone `\r` terminates a line.
fn logical_lines(input: &str) -> Vec<LogicalLine> {
    let bytes = input.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'\n' {
            lines.push(LogicalLine {
                start,
                content_end: idx,
            });
            idx += 1;
            start = idx;
        } else if bytes[idx] == b'\r' {
            let content_end = idx;
            idx += 1;
            if idx < bytes.len() && bytes[idx] == b'\n' {
                idx += 1;
            }
            lines.push(LogicalLine { start, content_end });
            start = idx;
        } else {
            idx += 1;
        }
    }
    if start < input.len() || lines.is_empty() {
        lines.push(LogicalLine {
            start,
            content_end: input.len(),
        });
    }
    lines
}

/// Byte spans of PEM private-key material using the line-level reference state machine.
/// A private-key BEGIN line starts a block. Only a complete logical line exactly equal
/// to the same-label END marker closes it; a nested private-key BEGIN or end-of-input
/// redacts through the end of input. Non-private-key PEM blocks are ignored.
fn pem_private_key_spans(input: &str) -> Vec<(usize, usize)> {
    record_test_reference_scan_bytes(input.len());
    let mut spans = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for line in logical_lines(input) {
        let content = &input[line.start..line.content_end];
        if let Some((block_start, label)) = open.take() {
            let expected = format!("-----END {label}-----");
            if content == expected {
                spans.push((block_start, line.content_end));
                continue;
            }
            record_test_reference_scan_bytes(content.len());
            if pem_begin_regex().is_match(content) {
                spans.push((block_start, input.len()));
                return spans;
            }
            open = Some((block_start, label));
            continue;
        }
        record_test_reference_scan_bytes(content.len());
        let mut matches = pem_begin_regex().captures_iter(content);
        if let Some(first) = matches.next() {
            let whole = first.get(0).expect("pem begin match");
            let begin_start = line.start + whole.start();
            if matches.next().is_some() {
                spans.push((begin_start, input.len()));
                return spans;
            }
            let label = first.get(1).expect("pem label").as_str().to_string();
            open = Some((begin_start, label));
        }
    }
    if let Some((block_start, _)) = open {
        spans.push((block_start, input.len()));
    }
    spans
}

fn auth_credential_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:bearer|basic)[ \t]+([A-Za-z0-9._~+/=-]{8,})")
            .expect("authorization credential regex")
    })
}

fn strict_intake_auth_credential_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:bearer|basic)\s+([A-Za-z0-9._~+/=-]{8,})")
            .expect("strict intake authorization credential regex")
    })
}

// Authorization credentials intentionally have two policies. INTAKE (playbook run
// inputs, inline IR, and every structured value that would be persisted) is strict:
// `Bearer|Basic` plus a non-placeholder token of at least eight credential-alphabet
// characters is rejected in either letter case, after stripping trailing sentence
// punctuation, with no prose exceptions. TRANSCRIPT/LOG redaction is narrower: header
// or assignment context and whole-line `<scheme> <token>` uses the same non-placeholder
// threshold; elsewhere a token must look machine-generated (digit, mixed case, inner
// `-_.~+/=`, or length >= 24). Known limitation: a purely alphabetic token under 24
// characters embedded in free prose is not redacted in transcripts, but it is still
// rejected at intake.
fn strip_trailing_sentence_punctuation(token: &str) -> &str {
    token.trim_end_matches(|ch| {
        matches!(
            ch,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\'' | '"'
        )
    })
}

fn is_placeholder_credential_token(token: &str) -> bool {
    if token.eq_ignore_ascii_case("token") {
        return true;
    }
    let mut chars = token.chars();
    if let Some(first) = chars.next() {
        if token.len() >= 8 && chars.all(|ch| ch == first) {
            return true;
        }
    }
    let placeholder_bounds = (token.starts_with("${") && token.ends_with('}'))
        || (token.starts_with('<') && token.ends_with('>'))
        || (token.starts_with("{{") && token.ends_with("}}"))
        || (token.starts_with('%') && token.ends_with('%') && token.len() > 2);
    let env_var = token.starts_with('$')
        && token.len() > 1
        && token[1..]
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    placeholder_bounds || env_var
}

fn usable_auth_token(raw_token: &str) -> Option<&str> {
    let token = strip_trailing_sentence_punctuation(raw_token);
    (token.len() >= 8 && !is_placeholder_credential_token(token)).then_some(token)
}

fn strict_intake_auth_credential_spans(input: &str) -> Vec<(usize, usize)> {
    strict_intake_auth_credential_regex()
        .captures_iter(input)
        .filter_map(|captures| {
            let token = captures.get(1)?;
            usable_auth_token(token.as_str())
                .and_then(|_| captures.get(0))
                .map(|m| (m.start(), m.end()))
        })
        .collect()
}

fn has_inner_credential_punctuation(token: &str) -> bool {
    token.char_indices().any(|(idx, ch)| {
        idx > 0
            && idx + ch.len_utf8() < token.len()
            && matches!(ch, '-' | '_' | '.' | '~' | '+' | '/' | '=')
    })
}

fn machine_generated_auth_token(token: &str) -> bool {
    token.len() >= 24
        || token.chars().any(|ch| ch.is_ascii_digit())
        || (token.chars().any(|ch| ch.is_ascii_lowercase())
            && token.chars().any(|ch| ch.is_ascii_uppercase()))
        || has_inner_credential_punctuation(token)
}

fn authorization_assignment_context_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:\[[ \t]*)?["']?authorization["']?(?:[ \t]*\])?[ \t]*(?:=>|:|=)[ \t]*["']?[ \t]*"#)
            .expect("authorization assignment context regex")
    })
}

fn authorization_method_context_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)\([ \t]*["']authorization["'][ \t]*,[ \t]*["']?[ \t]*"#)
            .expect("authorization method context regex")
    })
}

struct TranscriptLine {
    end: usize,
    trim_start: usize,
    trim_end: usize,
    authorization_context_starts: HashSet<usize>,
}

/// Line bounds, trimmed content bounds, and Authorization assignment/method context
/// positions, computed once per input. Context regexes are scanned over each line a
/// single time; credential matches then only check whether they start exactly where a
/// recognized context ended.
fn line_ranges(input: &str) -> Vec<TranscriptLine> {
    record_test_reference_scan_bytes(input.len());
    logical_lines(input)
        .into_iter()
        .map(|logical| {
            let line_start = logical.start;
            let line_end = logical.content_end;
            let line = &input[line_start..line_end];
            let trim_start = line_start + (line.len() - line.trim_start().len());
            let trim_end = line_end - (line.len() - line.trim_end().len());
            let mut authorization_context_starts = HashSet::new();
            if line.to_ascii_lowercase().contains("authorization") {
                for regex in [
                    authorization_assignment_context_regex(),
                    authorization_method_context_regex(),
                ] {
                    record_test_reference_scan_bytes(line.len());
                    for found in regex.find_iter(line) {
                        authorization_context_starts.insert(line_start + found.end());
                    }
                }
            }
            TranscriptLine {
                end: line_end,
                trim_start,
                trim_end,
                authorization_context_starts,
            }
        })
        .collect()
}

fn transcript_auth_credential_spans(input: &str) -> Vec<(usize, usize)> {
    let lines = line_ranges(input);
    record_test_reference_scan_bytes(input.len());
    auth_credential_regex()
        .captures_iter(input)
        .filter_map(|captures| {
            let raw_token = captures.get(1)?;
            let token = usable_auth_token(raw_token.as_str())?;
            let whole = captures.get(0)?;
            let line_index = lines.partition_point(|line| line.end < whole.start());
            let line = lines.get(line_index)?;
            let in_header = line.authorization_context_starts.contains(&whole.start());
            // A trailing punctuation character means the line is prose, not an exact
            // standalone credential line. Exact standalone lines and header/assignment
            // contexts need only the non-placeholder length test; the machine-generated
            // heuristic applies only when the credential shape is embedded in prose.
            let exact_whole_line = raw_token.as_str() == token
                && whole.start() == line.trim_start
                && whole.end() == line.trim_end;
            let redact = in_header
                || exact_whole_line
                || (!in_header && !exact_whole_line && machine_generated_auth_token(token));
            redact.then_some((whole.start(), whole.end()))
        })
        .collect()
}

fn normalize_secret_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut out = String::with_capacity(key.len() + 4);
    let mut prev_underscore = true;
    for (i, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !prev_underscore {
                out.push('_');
                prev_underscore = true;
            }
            continue;
        }
        if ch.is_ascii_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            if (prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_lower))
                && !prev_underscore
            {
                out.push('_');
            }
        }
        out.push(ch.to_ascii_lowercase());
        prev_underscore = false;
    }
    out.trim_matches('_').to_string()
}

pub fn is_sensitive_secret_key(key: &str) -> bool {
    let normalized = normalize_secret_key(key);
    let words: Vec<&str> = normalized
        .split('_')
        .filter(|word| !word.is_empty())
        .collect();
    let compact: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if matches!(
        words.last().copied(),
        Some(
            "secret"
                | "secrets"
                | "token"
                | "password"
                | "passwd"
                | "pwd"
                | "credential"
                | "credentials"
                | "authorization"
                | "cookie"
                | "bearer"
                | "apikey"
        )
    ) {
        return true;
    }
    if words.len() >= 2 {
        let pair = (words[words.len() - 2], words[words.len() - 1]);
        if matches!(
            pair,
            ("api", "key")
                | ("access", "key")
                | ("private", "key")
                | ("secret", "key")
                | ("session", "key")
                | ("client", "secret")
                | ("refresh", "token")
                | ("access", "token")
        ) {
            return true;
        }
    }
    matches!(
        compact.as_str(),
        "apikey"
            | "accesskey"
            | "privatekey"
            | "sessionkey"
            | "clientsecret"
            | "accesstoken"
            | "refreshtoken"
    )
}

pub fn vault_secret_ref_id(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    let id = if let Some(id) = trimmed.strip_prefix("opensui-secret://") {
        id
    } else if trimmed.starts_with("sec_") {
        trimmed
    } else {
        return None;
    };
    (!id.is_empty()
        && id != "sec_"
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    .then_some(id)
}

pub fn is_vault_secret_ref(s: &str) -> bool {
    vault_secret_ref_id(s).is_some()
}

pub fn contains_raw_secret_field(value: &serde_json::Value, redaction: &RedactionRegistry) -> bool {
    match value {
        serde_json::Value::String(s) => redaction.contains_secret_shape(s),
        serde_json::Value::Object(map) => map.iter().any(|(key, val)| {
            let key_shaped = redaction.contains_secret_shape(key);
            let sensitive = is_sensitive_secret_key(key);
            let exempt = val
                .as_str()
                .map(|s| is_vault_secret_ref(s) && !redaction.contains_secret_shape(s))
                .unwrap_or(false);
            key_shaped || (sensitive && !exempt) || contains_raw_secret_field(val, redaction)
        }),
        serde_json::Value::Array(items) => items
            .iter()
            .any(|item| contains_raw_secret_field(item, redaction)),
        _ => false,
    }
}

/// Hard general memory bound for the streaming holdback buffer. Secret material in the
/// wild is at most a few KiB; anything forcing the buffer past 64 KiB is either a
/// pathological non-secret flood (emitted through the benign path) or suspect material
/// (collapsed into a redaction marker) — never a reason to grow memory without bound.
pub(crate) const MAX_PENDING_BYTES: usize = 64 * 1024;

// URL encoding can triple every byte of a maximum-length secret. Retaining that
// many bytes beyond the 64 KiB pending frontier covers every encoded pattern form
// plus the furthest-back PEM checkpoint that can still be classification-relevant.
const MAX_ENCODED_SECRET_BYTES: usize = MAX_SECRET_BYTES * 3;
const INPUT_HISTORY_BYTES: usize = MAX_PENDING_BYTES + MAX_ENCODED_SECRET_BYTES;

#[derive(Debug, Clone)]
struct InputHistory {
    start_pos: usize,
    bytes: VecDeque<u8>,
}

impl InputHistory {
    fn new() -> Self {
        Self {
            start_pos: 0,
            bytes: VecDeque::new(),
        }
    }

    fn push(&mut self, byte: u8) {
        if self.bytes.len() == INPUT_HISTORY_BYTES {
            self.bytes.pop_front();
            self.start_pos += 1;
        }
        self.bytes.push_back(byte);
    }

    // An Aho state is a suffix of the input whose length is at most the longest
    // pattern, so the last `max_pattern_len` bytes determine it exactly.
    fn scan_state_at(&self, machine: &LiteralAutomaton, end_pos: usize) -> Option<usize> {
        if machine.max_pattern_len == 0 {
            return Some(0);
        }
        let needed = machine.max_pattern_len.min(end_pos);
        let start = end_pos - needed;
        let history_end = self.start_pos + self.bytes.len();
        if start < self.start_pos || end_pos > history_end {
            return None;
        }
        let mut state = 0usize;
        for pos in start..end_pos {
            state = machine.scan_byte(state, self.bytes[pos - self.start_pos]);
        }
        Some(state)
    }
}

/// Builtin key-shape prefixes whose presence in an overlarge buffer marks the content
/// as suspect even before the full regex shape completes.
const KEY_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-",
    "eyJ",
    "AKIA",
    "AIza",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxo-",
    "xoxs-",
    "xoxr-",
    "xoxc-",
    "xoxd-",
    "xoxe-",
    "xoxe.",
    "mcp_tok_",
    "psk=",
];

/// Incremental redactor for streamed text. Token deltas can split a secret across
/// chunk boundaries (`sk-ab` then `cdef`), so redacting each chunk independently leaks
/// secret material.
///
/// Streaming reference design: one-shot redaction is an independent whole-input
/// reference implementation over logical lines ending at `\n`, `\r\n`, or a lone `\r`.
/// The streaming redactor is only a line-atomic wrapper around those reference rules.
/// Untriggered text is emitted progressively except for a trailing fragment that could
/// still grow into a word-bounded Bearer/Basic/Authorization trigger, `-----BEGIN`, a
/// built-in credential prefix, or a registered literal (including a multiline literal
/// crossing a line ending). Once any trigger occurs in the current raw logical line,
/// the remainder of that line is held atomically until its ending and the complete raw
/// line is redacted with the reference rules. Classification context comes only from
/// the raw input's line structure, never from redacted output line positions. A held
/// line of any trigger type longer than 64 KiB emits one marker and redacts the rest
/// of that stream through `finish()`; a new stream starts clean. That documented
/// residual over-redacts the remainder of a stream after one very long triggered line
/// but never under-redacts it. PEM is a line-level exact-label state
/// machine: body lines are discarded as they arrive, retaining only the expected END
/// line and the small tail/state needed to recognize END or nested BEGIN lines; a
/// nested private-key BEGIN never releases, and an open or nested block is redacted
/// through end-of-input. `finish()` applies the reference
/// rules to all remaining non-PEM input.
/// Byte-wise NFA recognizer for `-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----`.
/// Matching is chunk independent: completion latches on the final hyphen, while
/// invalid bytes kill only the candidates that needed them; every byte can also
/// start a fresh overlapping candidate.
#[derive(Debug, Default, Clone)]
struct NestedPemBeginMatcher {
    bits: u32,
    completed: bool,
}

impl NestedPemBeginMatcher {
    const PREFIX: &'static [u8] = b"-----BEGIN ";
    const SUFFIX: &'static [u8] = b"PRIVATE KEY-----";
    const MIDDLE_BIT: u32 = 1 << 11;
    const SUFFIX_BASE: u32 = 12;

    fn reset_line(&mut self) {
        self.bits = 0;
    }

    fn feed(&mut self, byte: u8) -> bool {
        if self.completed {
            return true;
        }
        if matches!(byte, b'\n' | b'\r') {
            self.reset_line();
            return false;
        }
        // State zero is always available so overlapping BEGIN candidates can start
        // at every byte, including immediately after another candidate became invalid.
        let active = self.bits | 1;
        let mut next = 0u32;
        for idx in 0..Self::PREFIX.len() {
            if active & (1 << idx) != 0 && byte == Self::PREFIX[idx] {
                if idx + 1 == Self::PREFIX.len() {
                    // Enter the label loop. The suffix start is epsilon-closed so a
                    // zero-length label can match `PRIVATE KEY-----` immediately.
                    next |= Self::MIDDLE_BIT | (1 << Self::SUFFIX_BASE);
                } else {
                    next |= 1 << (idx + 1);
                }
            }
        }
        let label_byte = byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' ';
        if active & Self::MIDDLE_BIT != 0 && label_byte {
            next |= Self::MIDDLE_BIT | (1 << Self::SUFFIX_BASE);
        }
        for idx in 0..Self::SUFFIX.len() {
            let bit = 1 << (Self::SUFFIX_BASE + idx as u32);
            if active & bit != 0 && byte == Self::SUFFIX[idx] {
                if idx + 1 == Self::SUFFIX.len() {
                    self.completed = true;
                } else {
                    next |= 1 << (Self::SUFFIX_BASE + idx as u32 + 1);
                }
            }
        }
        self.bits = next;
        self.completed
    }
}

/// Incremental probe for bytes immediately after a deferred emission boundary.
/// Unlike the normal failure-link scan, these states follow only direct trie edges:
/// they answer whether the bytes since the boundary themselves remain a prefix of a
/// registered literal or trigger. Full matches latch because adjacency is already proven.
#[derive(Debug, Clone)]
struct BoundaryPrefixState {
    context_len: usize,
    emit_len: usize,
    probe_len: usize,
    literal_state: usize,
    literal_dead: bool,
    literal_full: bool,
    trigger_state: usize,
    trigger_dead: bool,
    trigger_full: bool,
}

impl BoundaryPrefixState {
    fn new(context_len: usize, emit_len: usize) -> Self {
        Self {
            context_len,
            emit_len,
            probe_len: 0,
            literal_state: 0,
            literal_dead: false,
            literal_full: false,
            trigger_state: 0,
            trigger_dead: false,
            trigger_full: false,
        }
    }

    fn alive(&self) -> bool {
        self.probe_len == 0
            || self.literal_full
            || self.trigger_full
            || !self.literal_dead
            || !self.trigger_dead
    }
}

/// A versioned literal-automaton checkpoint captured at the logical line start of
/// an exact private-key BEGIN header.
#[derive(Debug, Clone)]
struct PemBeginCheckpoint {
    end_abs: usize,
    line_start_abs: usize,
    breaks_at_begin: usize,
    literal_state: usize,
    literal_version: u64,
    literal_uncertain: bool,
}

/// A private-key BEGIN line whose left edge is still ambiguous because a registered
/// literal prefix crosses into it. The line remains in `pending` unchanged while the
/// bounded literal candidate resolves; only then is the PEM transition replayed.
#[derive(Debug, Clone)]
struct DeferredPemBegin {
    begin: usize,
    line_end: usize,
    label: String,
    nested_in_same_line: bool,
    begin_abs: usize,
    scan_pos: usize,
    literal_state: usize,
    literal_version: u64,
    literal_uncertain: bool,
}

#[derive(Debug, Clone)]
pub struct StreamingRedactor {
    registry: RedactionRegistry,
    pending: String,
    line_context: String,
    pem_expected_end_line: Option<String>,
    pem_permanent: bool,
    /// Byte-wise recognizers fed before any incomplete PEM body bytes are truncated.
    pem_nested_matcher: NestedPemBeginMatcher,
    pem_nested_complete: bool,
    pem_body_recognizer_open: bool,
    /// Byte offset within the PEM body whose line content exactly matched END.
    /// Offsets are chunk- and CRLF-split-independent because they name the end of
    /// the content bytes, not a line index or a particular line-ending width.
    pem_exact_end_content_end: Option<usize>,
    pem_body_fed_bytes: usize,
    pem_body_consumed_bytes: usize,
    pem_end_pos: usize,
    pem_end_invalid: bool,
    pem_begin_deferral: Option<DeferredPemBegin>,
    /// Whether the current output/input seam is the end of a redaction component.
    /// Adjacent or overlapping spans at that frontier merge into the already emitted
    /// marker instead of producing a second marker.
    output_seam_redacted: bool,
    /// Permanent fail-closed state entered by the 64 KiB triggered-line cap.
    permanent_redaction: bool,
    literal_automaton: Arc<LiteralAutomaton>,
    literal_state: usize,
    literal_state_version: u64,
    literal_state_uncertain: bool,
    literal_state_exact_pos: usize,
    /// Live registered-literal automaton state at the start of the current logical
    /// input line. Unlike a state rebuilt from retained context, this checkpoint has
    /// seen every earlier byte, including PEM body bytes that were later discarded.
    literal_line_start_state: usize,
    literal_line_start_version: u64,
    literal_line_start_uncertain: bool,
    input_history: InputHistory,
    /// Absolute input positions of complete registered-literal occurrences observed
    /// exactly once by the incremental automaton. These let emission safety see
    /// spans crossing a candidate boundary without rescanning the immutable prefix.
    literal_spans: VecDeque<(usize, usize)>,
    input_pos: usize,
    input_break_count: usize,
    input_line_start_pos: usize,
    pending_start_pos: usize,
    trigger_state: usize,
    builtin_prefix_state: usize,
    /// Queue of exact private-key BEGIN header completions and their versioned
    /// live literal-automaton checkpoints at logical line starts.
    pem_begin_matcher: NestedPemBeginMatcher,
    pem_begin_positions: VecDeque<PemBeginCheckpoint>,
    current_line_triggered: bool,
    /// The current raw line contains U+017F or U+212A, whose folded form is narrower
    /// than its UTF-8 form. This is only an ambiguity holdback, not proof of a trigger.
    current_line_casefold_hold: bool,
    trigger_tail: Vec<u8>,
    /// Conservative count of CR/LF bytes currently in `pending`; used only to avoid
    /// rescanning a growing incomplete line on every one-byte push.
    pending_break_bytes: usize,
    /// Last complete-line scan keyed by the number of break bytes. Non-break appends
    /// cannot change the result, so one-byte unresolved-line pushes are O(1).
    line_end_cache: Option<(usize, Option<usize>)>,
    /// Complete triggered lines are immutable once checked; avoid rescanning them
    /// for the 64 KiB cap on every additional byte of the following incomplete line.
    cap_checked_end: Option<usize>,
    boundary_prefix_state: Option<BoundaryPrefixState>,
}

fn simple_casefold_bytes(ch: char) -> ([u8; 4], usize) {
    let mut out = [0u8; 4];
    if ch.is_ascii() {
        out[0] = (ch as u8).to_ascii_lowercase();
        (out, 1)
    } else if ch == '\u{017f}' {
        out[0] = b's';
        (out, 1)
    } else if ch == '\u{212a}' {
        out[0] = b'k';
        (out, 1)
    } else {
        let len = ch.encode_utf8(&mut out).len();
        (out, len)
    }
}

fn simple_casefold_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let (bytes, len) = simple_casefold_bytes(ch);
        out.push_str(std::str::from_utf8(&bytes[..len]).expect("casefolded utf8"));
    }
    out
}

impl StreamingRedactor {
    pub fn new(registry: RedactionRegistry) -> Self {
        let literal_automaton = registry.literal_automaton();
        Self {
            registry,
            pending: String::new(),
            line_context: String::new(),
            pem_expected_end_line: None,
            pem_permanent: false,
            pem_nested_matcher: NestedPemBeginMatcher::default(),
            pem_nested_complete: false,
            pem_body_recognizer_open: false,
            pem_exact_end_content_end: None,
            pem_body_fed_bytes: 0,
            pem_body_consumed_bytes: 0,
            pem_end_pos: 0,
            pem_end_invalid: false,
            pem_begin_deferral: None,
            output_seam_redacted: false,
            permanent_redaction: false,
            literal_state_version: literal_automaton.version,
            literal_state_uncertain: false,
            literal_state_exact_pos: 0,
            literal_line_start_state: 0,
            literal_line_start_version: literal_automaton.version,
            literal_line_start_uncertain: false,
            input_history: InputHistory::new(),
            literal_automaton,
            literal_state: 0,
            literal_spans: VecDeque::new(),
            input_pos: 0,
            input_break_count: 0,
            input_line_start_pos: 0,
            pending_start_pos: 0,
            trigger_state: 0,
            builtin_prefix_state: 0,
            pem_begin_matcher: NestedPemBeginMatcher::default(),
            pem_begin_positions: VecDeque::new(),
            current_line_triggered: false,
            current_line_casefold_hold: false,
            trigger_tail: Vec::new(),
            pending_break_bytes: 0,
            line_end_cache: None,
            cap_checked_end: None,
            boundary_prefix_state: None,
        }
    }

    pub fn push(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        if self.pem_permanent || self.permanent_redaction {
            return String::new();
        }
        self.refresh_literal_automaton();
        self.pending.push_str(chunk);
        self.note_input_bytes(chunk);
        let mut out = String::new();
        loop {
            if self.pem_expected_end_line.is_some() {
                if self.consume_pem_line() {
                    continue;
                }
                self.trim_pem_incomplete_line();
                break;
            }
            if self.pem_begin_deferral.is_some() {
                self.advance_pem_begin_deferral(&mut out, false);
                if self.pem_begin_deferral.is_some() {
                    break;
                }
                continue;
            }
            if self.consume_pem_begin(&mut out) {
                continue;
            }
            self.emit_completed_lines(&mut out);
            if self.cap_triggered_line(&mut out) {
                continue;
            }
            self.emit_untriggered_prefix(&mut out);
            break;
        }
        out
    }

    pub fn finish(&mut self) -> String {
        self.refresh_literal_automaton();
        let mut out = String::new();
        loop {
            if self.pem_begin_deferral.is_some() {
                self.advance_pem_begin_deferral(&mut out, true);
                if self.pem_begin_deferral.is_some() {
                    break;
                }
                continue;
            }
            if self.pem_permanent || self.permanent_redaction {
                self.clear_pending();
                return out;
            }
            if self.pem_expected_end_line.is_some() {
                if self.consume_pem_line() {
                    continue;
                }
                self.clear_pending();
                return out;
            }
            if self.consume_pem_begin(&mut out) {
                continue;
            }
            break;
        }
        if self.literal_state_uncertain && !self.pending.is_empty() {
            self.clear_pending();
            if !self.output_seam_redacted && !out.ends_with("[REDACTED_SECRET]") {
                push_output_counted(&mut out, "[REDACTED_SECRET]");
            }
            self.output_seam_redacted = true;
            return out;
        }
        let end = self.pending.len();
        let safe_end = self.safe_cut(end, end);
        push_output_counted(&mut out, &self.redact_pending_prefix(safe_end, end));
        out
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// First streaming logical-line ending using the shared CRLF/lone-CR/LF rule.
    fn first_stream_line_end(buf: &str) -> Option<(usize, usize)> {
        let bytes = buf.as_bytes();
        for idx in 0..bytes.len() {
            match bytes[idx] {
                b'\n' => return Some((idx, idx + 1)),
                b'\r' => {
                    let end = if idx + 1 < bytes.len() && bytes[idx + 1] == b'\n' {
                        idx + 2
                    } else {
                        idx + 1
                    };
                    return Some((idx, end));
                }
                _ => {}
            }
        }
        None
    }

    fn last_complete_line_end(buf: &str) -> Option<usize> {
        let bytes = buf.as_bytes();
        let mut idx = 0usize;
        let mut last = None;
        while idx < bytes.len() {
            if bytes[idx] == b'\n' {
                idx += 1;
                last = Some(idx);
            } else if bytes[idx] == b'\r' {
                idx += if idx + 1 < bytes.len() && bytes[idx + 1] == b'\n' {
                    2
                } else {
                    1
                };
                last = Some(idx);
            } else {
                idx += 1;
            }
        }
        last
    }

    fn last_complete_line_end_cached(&mut self) -> Option<usize> {
        if let Some((breaks, end)) = self.line_end_cache {
            if breaks == self.pending_break_bytes {
                return end;
            }
        }
        let end = Self::last_complete_line_end(&self.pending);
        self.line_end_cache = Some((self.pending_break_bytes, end));
        end
    }

    fn break_byte_count(buf: &str) -> usize {
        buf.bytes()
            .filter(|byte| matches!(byte, b'\n' | b'\r'))
            .count()
    }

    fn drain_pending(&mut self, len: usize) -> String {
        let drained: String = self.pending.drain(..len).collect();
        self.pending_break_bytes = self
            .pending_break_bytes
            .saturating_sub(Self::break_byte_count(&drained));
        self.pending_start_pos += len;
        while self
            .literal_spans
            .front()
            .is_some_and(|(_, end)| *end <= self.pending_start_pos)
        {
            self.literal_spans.pop_front();
        }
        while self
            .pem_begin_positions
            .front()
            .is_some_and(|checkpoint| checkpoint.end_abs <= self.pending_start_pos)
        {
            self.pem_begin_positions.pop_front();
        }
        self.line_end_cache = None;
        self.cap_checked_end = None;
        self.boundary_prefix_state = None;
        drained
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.pending_break_bytes = 0;
        self.pending_start_pos = self.input_pos;
        self.literal_spans.clear();
        self.pem_begin_positions.clear();
        self.pem_begin_matcher = NestedPemBeginMatcher::default();
        self.pem_begin_deferral = None;
        self.line_end_cache = None;
        self.cap_checked_end = None;
        self.boundary_prefix_state = None;
    }

    fn rebuild_literal_state(
        machine: &LiteralAutomaton,
        history: &InputHistory,
        end_pos: usize,
    ) -> (usize, bool) {
        match history.scan_state_at(machine, end_pos) {
            Some(state) => (state, false),
            None => (0, true),
        }
    }

    fn live_literal_proper_prefix_len(&self) -> usize {
        if self.literal_state_uncertain {
            self.literal_automaton.max_pattern_len
        } else {
            self.literal_automaton.proper_prefix_len(self.literal_state)
        }
    }

    fn refresh_literal_automaton(&mut self) {
        let machine = self.registry.literal_automaton();
        if machine.version == self.literal_automaton.version {
            return;
        }
        self.literal_automaton = machine;
        self.cap_checked_end = None;
        self.boundary_prefix_state = None;
        let machine = self.literal_automaton.clone();
        let version = machine.version;

        let (state, uncertain) =
            Self::rebuild_literal_state(&machine, &self.input_history, self.input_pos);
        self.literal_state = state;
        self.literal_state_version = version;
        self.literal_state_uncertain = uncertain;
        self.literal_state_exact_pos = self.input_pos + machine.max_pattern_len;

        let (line_state, line_uncertain) =
            Self::rebuild_literal_state(&machine, &self.input_history, self.input_line_start_pos);
        self.literal_line_start_state = line_state;
        self.literal_line_start_version = version;
        self.literal_line_start_uncertain = line_uncertain;

        for checkpoint in &mut self.pem_begin_positions {
            let (state, uncertain) = Self::rebuild_literal_state(
                &machine,
                &self.input_history,
                checkpoint.line_start_abs,
            );
            checkpoint.literal_state = state;
            checkpoint.literal_version = version;
            checkpoint.literal_uncertain = uncertain;
        }
        if let Some(deferred) = &mut self.pem_begin_deferral {
            let (state, uncertain) =
                Self::rebuild_literal_state(&machine, &self.input_history, deferred.scan_pos);
            deferred.literal_state = state;
            deferred.literal_version = version;
            deferred.literal_uncertain = uncertain;
        }
    }

    /// Feed newly arrived bytes to the incremental literal/trigger matchers exactly
    /// once. Word-bounded Bearer/Basic/Authorization candidates are validated with a
    /// fixed 32-byte window; all other trigger prefixes use the cached automaton.
    fn note_input_bytes(&mut self, chunk: &str) {
        let literal = self.literal_automaton.clone();
        let triggers = trigger_prefix_automaton();
        let builtin_prefixes = builtin_prefix_detector();
        for ch in chunk.chars() {
            // U+017F and U+212A fold onto ASCII letters. Their folded width differs
            // from their UTF-8 width, so widen the trailing ambiguity holdback without
            // treating an otherwise benign line as a proven secret trigger.
            if matches!(ch, '\u{017f}' | '\u{212a}') {
                self.current_line_casefold_hold = true;
            }
            // Word boundaries are properties of decoded Unicode scalar values, never
            // of individual UTF-8 continuation bytes.
            self.validate_word_trigger_before_char(ch);
            let mut utf8 = [0u8; 4];
            let ch_bytes = ch.encode_utf8(&mut utf8).as_bytes();
            if ch == '='
                && self.trigger_tail.len() >= 3
                && self.trigger_tail[self.trigger_tail.len() - 3..] == *b"psk"
            {
                self.current_line_triggered = true;
            }
            for &byte in ch_bytes {
                let byte_pos = self.input_pos;
                self.input_pos += 1;
                self.input_history.push(byte);
                if self.pem_expected_end_line.is_some() {
                    self.feed_pem_body_byte(byte);
                }
                self.builtin_prefix_state =
                    builtin_prefixes.scan_byte(self.builtin_prefix_state, byte);
                if builtin_prefixes.nodes[self.builtin_prefix_state].output_len > 0 {
                    self.current_line_triggered = true;
                }
                self.literal_state = literal.scan_byte(self.literal_state, byte);
                if self.literal_state_uncertain && self.input_pos >= self.literal_state_exact_pos {
                    self.literal_state_uncertain = false;
                }
                let literal_len = literal.nodes[self.literal_state].output_len;
                if literal_len > 0 {
                    self.literal_spans
                        .push_back((byte_pos + 1 - literal_len, byte_pos + 1));
                    self.current_line_triggered = true;
                }
                if self.pem_begin_matcher.feed(byte) {
                    self.pem_begin_positions.push_back(PemBeginCheckpoint {
                        end_abs: byte_pos + 1,
                        line_start_abs: self.input_line_start_pos,
                        breaks_at_begin: self.input_break_count,
                        literal_state: self.literal_line_start_state,
                        literal_version: self.literal_line_start_version,
                        literal_uncertain: self.literal_line_start_uncertain,
                    });
                    self.pem_begin_matcher = NestedPemBeginMatcher::default();
                }
                if matches!(byte, b'\n' | b'\r') {
                    self.pending_break_bytes += 1;
                    self.input_break_count += 1;
                    self.input_line_start_pos = byte_pos + 1;
                    self.literal_line_start_state = self.literal_state;
                    self.literal_line_start_version = literal.version;
                    self.literal_line_start_uncertain = self.literal_state_uncertain;
                }
            }
            let (folded, folded_len) = if ch.is_ascii() {
                ([(ch as u8).to_ascii_lowercase(), 0, 0, 0], 1)
            } else {
                simple_casefold_bytes(ch)
            };
            for &byte in &folded[..folded_len] {
                self.trigger_state = triggers.scan_byte(self.trigger_state, byte);
            }
            if matches!(ch, '\n' | '\r') {
                self.trigger_tail.clear();
                self.current_line_triggered = false;
                self.current_line_casefold_hold = false;
            } else {
                self.trigger_tail.extend_from_slice(&folded[..folded_len]);
                if self.trigger_tail.len() > 32 {
                    let excess = self.trigger_tail.len() - 32;
                    self.trigger_tail.drain(..excess);
                }
            }
        }
    }

    fn regex_word_char(ch: char) -> bool {
        if ch.is_ascii() {
            return ch.is_ascii_alphanumeric() || ch == '_';
        }
        static WORD: OnceLock<Regex> = OnceLock::new();
        let regex = WORD.get_or_init(|| Regex::new(r"^\w$").expect("unicode word regex"));
        regex.is_match(ch.encode_utf8(&mut [0u8; 4]))
    }

    fn validate_word_trigger_before_char(&mut self, right: char) {
        if Self::regex_word_char(right) {
            return;
        }
        for word in [b"authorization".as_slice(), b"bearer", b"basic"] {
            if self.trigger_tail.len() < word.len() {
                continue;
            }
            let start = self.trigger_tail.len() - word.len();
            if !self.trigger_tail[start..]
                .iter()
                .zip(word.iter())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                continue;
            }
            let left_ok = if start == 0 {
                true
            } else {
                let before = String::from_utf8_lossy(&self.trigger_tail[..start]);
                before
                    .chars()
                    .next_back()
                    .is_none_or(|left| !Self::regex_word_char(left))
            };
            if left_ok {
                self.current_line_triggered = true;
                return;
            }
        }
    }

    /// Linear trigger check used once per completed emission unit. If this returns
    /// false, no built-in, transcript, PEM, or registered-literal span can exist in
    /// that unit, so it can be emitted raw without the span pipeline.
    fn text_has_trigger(&self, text: &str) -> bool {
        record_test_trigger_scan_bytes(text.len());
        if transcript_trigger_regex().is_match(text) || text.contains("-----BEGIN") {
            return true;
        }
        if KEY_PREFIXES.iter().any(|prefix| text.contains(prefix))
            || simple_casefold_text(text).contains("psk=")
        {
            return true;
        }
        self.literal_automaton.has_match(text)
    }

    fn reset_pem_body_recognizer(&mut self) {
        self.pem_nested_matcher = NestedPemBeginMatcher::default();
        self.pem_nested_complete = false;
        self.pem_body_recognizer_open = false;
        self.pem_exact_end_content_end = None;
        self.pem_body_fed_bytes = 0;
        self.pem_body_consumed_bytes = 0;
        self.pem_end_pos = 0;
        self.pem_end_invalid = false;
    }

    fn start_pem_body_recognizer(&mut self) {
        self.reset_pem_body_recognizer();
        self.pem_body_recognizer_open = true;
    }

    /// Feed one byte to the byte-wise nested-BEGIN and exact-END recognizers before
    /// any part of an incomplete body line can be truncated. Recognition closes at
    /// the first CR/LF of an exact END line, so bytes after that line are not treated
    /// as PEM body even when they arrived in the same push.
    fn feed_pem_body_byte(&mut self, byte: u8) {
        if !self.pem_body_recognizer_open || self.pem_expected_end_line.is_none() {
            return;
        }
        if matches!(byte, b'\n' | b'\r') {
            let expected_len = self
                .pem_expected_end_line
                .as_ref()
                .expect("open pem end")
                .len();
            if !self.pem_end_invalid && self.pem_end_pos == expected_len {
                self.pem_exact_end_content_end = Some(self.pem_body_fed_bytes);
                self.pem_body_recognizer_open = false;
            }
            self.pem_body_fed_bytes += 1;
            self.pem_end_pos = 0;
            self.pem_end_invalid = false;
            self.pem_nested_matcher.reset_line();
            return;
        }
        if self.pem_nested_matcher.feed(byte) {
            self.pem_nested_complete = true;
        }
        if !self.pem_end_invalid {
            let matches_expected = {
                let expected = self
                    .pem_expected_end_line
                    .as_ref()
                    .expect("open pem end")
                    .as_bytes();
                self.pem_end_pos < expected.len() && byte == expected[self.pem_end_pos]
            };
            if matches_expected {
                self.pem_end_pos += 1;
            } else {
                self.pem_end_invalid = true;
            }
        }
        self.pem_body_fed_bytes += 1;
    }

    /// Catch up recognizers for bytes that arrived in the same push as the outer
    /// BEGIN line. Those bytes precede the transition to the open-PEM state and
    /// therefore were not visible to `note_input_bytes` as body bytes when pushed.
    fn feed_pending_pem_body_bytes(&mut self) {
        for idx in 0..self.pending.len() {
            if !self.pem_body_recognizer_open {
                break;
            }
            let byte = self.pending.as_bytes()[idx];
            self.feed_pem_body_byte(byte);
        }
    }

    /// Advance the bounded registered-literal candidates that crossed a deferred PEM
    /// BEGIN. The transition is replayed only once no still-incomplete literal prefix
    /// crosses the BEGIN position. At that point the retained bytes contain enough
    /// information to compute the exact merged reference component: every complete
    /// candidate is visible, and every incomplete candidate is impossible.
    fn advance_pem_begin_deferral(&mut self, out: &mut String, end_of_input: bool) {
        let Some(mut deferred) = self.pem_begin_deferral.take() else {
            return;
        };
        let machine = self.literal_automaton.clone();
        if deferred.literal_version != machine.version {
            let (state, uncertain) =
                Self::rebuild_literal_state(&machine, &self.input_history, deferred.scan_pos);
            deferred.literal_state = state;
            deferred.literal_version = machine.version;
            deferred.literal_uncertain = uncertain;
        }
        let mut resolved = end_of_input;
        while !resolved && deferred.scan_pos < self.input_pos {
            let idx = deferred.scan_pos.saturating_sub(self.pending_start_pos);
            if idx >= self.pending.len() {
                break;
            }
            let byte = self.pending.as_bytes()[idx];
            deferred.scan_pos += 1;
            deferred.literal_state = machine.scan_byte(deferred.literal_state, byte);
            let pos = deferred.scan_pos;
            let active_len = if deferred.literal_uncertain {
                machine.max_pattern_len
            } else {
                machine.proper_prefix_len(deferred.literal_state)
            };
            if active_len == 0 || pos - active_len >= deferred.begin_abs {
                resolved = true;
                break;
            }
            if machine.max_pattern_len > 0
                && pos.saturating_sub(deferred.begin_abs) >= machine.max_pattern_len
            {
                resolved = true;
                break;
            }
        }
        if resolved {
            self.resolve_pem_begin_deferral(deferred, out);
        } else {
            self.pem_begin_deferral = Some(deferred);
        }
    }

    /// Replay the delayed PEM BEGIN transition once its left edge is known. Complete
    /// reference spans over the retained bytes decide whether pre-BEGIN text merges
    /// into the marker; a disproven candidate is emitted by the ordinary span pipeline.
    fn resolve_pem_begin_deferral(&mut self, deferred: DeferredPemBegin, out: &mut String) {
        let scan_end = deferred
            .scan_pos
            .saturating_sub(self.pending_start_pos)
            .min(self.pending.len());
        let scan_end = floor_char_boundary(&self.pending, scan_end);
        let context_len = self.line_context.len();
        let combined = format!("{}{}", self.line_context, &self.pending[..scan_end]);
        let spans = merge_redaction_spans(self.streaming_redaction_spans(&combined));
        let begin_combined = context_len + deferred.begin;
        let component_start = spans.iter().find_map(|(start, end)| {
            (*start <= begin_combined && *end >= begin_combined).then_some(*start)
        });
        let safe_begin = if deferred.literal_uncertain {
            0
        } else if let Some(start) = component_start {
            floor_char_boundary(&self.pending, start.saturating_sub(context_len))
        } else {
            self.safe_cut_with_active_literal(deferred.begin, deferred.line_end, false)
        };
        let suppress_marker = self.seam_component_covers(deferred.begin, scan_end);
        let mut emission = self.redact_pending_prefix(safe_begin, scan_end);
        if !suppress_marker && !emission.ends_with("[REDACTED_SECRET]") {
            push_output_counted(&mut emission, "[REDACTED_SECRET]");
        }
        self.drain_pending((deferred.line_end - safe_begin).min(self.pending.len()));
        if deferred.nested_in_same_line {
            self.pem_permanent = true;
            self.clear_pending();
            self.reset_pem_body_recognizer();
        } else {
            self.pem_expected_end_line = Some(format!("-----END {}-----", deferred.label));
            self.start_pem_body_recognizer();
            self.feed_pending_pem_body_bytes();
        }
        self.line_context.clear();
        self.output_seam_redacted = true;
        push_output_counted(out, &emission);
    }

    fn consume_pem_line(&mut self) -> bool {
        let Some((content_end, end)) = Self::first_stream_line_end(&self.pending) else {
            return false;
        };
        let content = self.pending[..content_end].to_string();
        let content_end_offset = self.pem_body_consumed_bytes + content_end;
        let exact_end = self.pem_exact_end_content_end == Some(content_end_offset);
        // The regex is only a same-line fallback for state constructed before this
        // byte-wise recognizer existed; the recognizer itself has already seen every
        // byte in order, including bytes later truncated from the bounded tail.
        let nested = self.pem_nested_complete || pem_begin_regex().is_match(&content);
        let consumed = if exact_end && !nested {
            content_end
        } else {
            end
        };
        self.drain_pending(consumed);
        self.pem_body_consumed_bytes += consumed;
        if nested {
            self.pem_permanent = true;
            self.pem_expected_end_line = None;
            self.clear_pending();
            self.reset_pem_body_recognizer();
        } else if exact_end {
            self.pem_expected_end_line = None;
            self.reset_pem_body_recognizer();
            // The END line content is the immediate pre-seam context for classifying
            // post-END bytes. Its line ending remains in `pending` for the ordinary
            // type-agnostic span pipeline.
            self.line_context = content;
        }
        true
    }

    /// Keep only a small recognition tail for an incomplete PEM body line. Nested
    /// BEGIN and exact END recognition are byte-wise and persistent, so truncating
    /// this tail cannot erase or retroactively invalidate an already complete header.
    fn trim_pem_incomplete_line(&mut self) {
        const PEM_RECOGNITION_TAIL: usize = 512;
        if self.pem_nested_complete {
            self.pem_permanent = true;
            self.pem_expected_end_line = None;
            self.clear_pending();
            self.reset_pem_body_recognizer();
            return;
        }
        if self.pending.len() > PEM_RECOGNITION_TAIL {
            let drain =
                floor_char_boundary(&self.pending, self.pending.len() - PEM_RECOGNITION_TAIL);
            self.drain_pending(drain);
            self.pem_body_consumed_bytes += drain;
        }
    }

    /// Whether a reference component connected to the redacted output seam also
    /// reaches `position` in `pending` when scanning through `scan_end`.
    fn seam_component_covers(&self, position: usize, scan_end: usize) -> bool {
        if !self.output_seam_redacted {
            return false;
        }
        let scan_end = floor_char_boundary(&self.pending, scan_end.min(self.pending.len()));
        let context_len = self.line_context.len();
        let combined = format!("{}{}", self.line_context, &self.pending[..scan_end]);
        let spans = merge_redaction_spans(self.streaming_redaction_spans(&combined));
        let position = context_len + position;
        spans.iter().any(|(start, end)| {
            *start <= context_len && *end >= context_len && *start <= position && *end >= position
        })
    }

    fn consume_pem_begin(&mut self, out: &mut String) -> bool {
        // Exact private-key BEGIN completions are queued when their final hyphen
        // arrives. Non-private headers never arm this path, and immutable backlog is
        // never rescanned while the header is still incomplete.
        let Some(checkpoint) = self.pem_begin_positions.front().cloned() else {
            return false;
        };
        if self.input_break_count == checkpoint.breaks_at_begin {
            return false;
        }
        if checkpoint.end_abs < self.pending_start_pos {
            self.pem_begin_positions.pop_front();
            return false;
        }
        let header_end = checkpoint.end_abs - self.pending_start_pos;
        // Text before the BEGIN may already have been emitted progressively. In that
        // case the logical line start is behind `pending`; the unemitted held part
        // starts at pending byte zero and `line_context` carries the emitted prefix.
        let line_start = checkpoint
            .line_start_abs
            .saturating_sub(self.pending_start_pos);
        if header_end > self.pending.len() || line_start > header_end {
            self.pem_begin_positions.pop_front();
            return false;
        }
        let Some((content_end_rel, line_end_rel)) =
            Self::first_stream_line_end(&self.pending[header_end..])
        else {
            return false;
        };
        let content_end = header_end + content_end_rel;
        let line_end = header_end + line_end_rel;
        let content = &self.pending[line_start..content_end];
        let mut selected = None;
        for captures in pem_begin_regex().captures_iter(content) {
            let whole = captures.get(0).expect("pem begin match");
            if self.pending_start_pos + line_start + whole.end() == checkpoint.end_abs {
                selected = Some((
                    line_start + whole.start(),
                    line_start + whole.end(),
                    captures.get(1).expect("pem label").as_str().to_string(),
                ));
                break;
            }
        }
        let Some((begin, after_begin, label)) = selected else {
            // Defensive consistency fallback: a queued position that cannot be tied
            // back to its exact regex match is stale and must not cause rescans.
            self.pem_begin_positions.pop_front();
            return false;
        };
        self.pem_begin_positions.pop_front();
        if line_end - line_start > MAX_PENDING_BYTES {
            self.activate_permanent_cap(line_start, out);
            return true;
        }
        let nested_in_same_line = pem_begin_regex().is_match(&self.pending[after_begin..line_end]);
        // Continue the exact live checkpoint through the bytes of this logical line.
        // When part of that line was emitted before the BEGIN trigger was visible,
        // `line_context` is the missing emitted prefix. Replaying it after the live
        // checkpoint is not a reconstruction from partial context: the checkpoint has
        // already seen every byte before the line start. The bounded context is also
        // large enough to flush any unavailable middle bytes for the maximum-length
        // registered pattern.
        let (mut initial_literal_state, mut initial_literal_uncertain) =
            if checkpoint.literal_version == self.literal_automaton.version {
                (checkpoint.literal_state, checkpoint.literal_uncertain)
            } else {
                Self::rebuild_literal_state(
                    &self.literal_automaton,
                    &self.input_history,
                    checkpoint.line_start_abs,
                )
            };
        let mut scanned_line_bytes = 0usize;
        if checkpoint.line_start_abs >= self.pending_start_pos {
            for &byte in &self.pending.as_bytes()[line_start..line_end] {
                initial_literal_state = self
                    .literal_automaton
                    .scan_byte(initial_literal_state, byte);
                scanned_line_bytes += 1;
            }
            if initial_literal_uncertain
                && scanned_line_bytes >= self.literal_automaton.max_pattern_len
            {
                initial_literal_uncertain = false;
            }
        } else {
            for &byte in self.line_context.as_bytes() {
                initial_literal_state = self
                    .literal_automaton
                    .scan_byte(initial_literal_state, byte);
                scanned_line_bytes += 1;
            }
            for &byte in &self.pending.as_bytes()[..line_end] {
                initial_literal_state = self
                    .literal_automaton
                    .scan_byte(initial_literal_state, byte);
                scanned_line_bytes += 1;
            }
            if initial_literal_uncertain
                && scanned_line_bytes >= self.literal_automaton.max_pattern_len
            {
                initial_literal_uncertain = false;
            }
        }
        let scan_absolute_end = self.line_context.len() + line_end;
        let begin_combined = self.line_context.len() + begin;
        let active_literal_len = if initial_literal_uncertain {
            self.literal_automaton.max_pattern_len
        } else {
            self.literal_automaton
                .proper_prefix_len(initial_literal_state)
        };
        let active_literal_start = scan_absolute_end.saturating_sub(active_literal_len);
        let complete_literal_len = if initial_literal_uncertain {
            0
        } else {
            self.literal_automaton.nodes[initial_literal_state].output_len
        };
        let complete_literal_start = scan_absolute_end.saturating_sub(complete_literal_len);
        let complete_crossing = complete_literal_len > 0 && complete_literal_start < begin_combined;
        let unresolved_crossing = initial_literal_uncertain
            || (!complete_crossing
                && active_literal_len > 0
                && active_literal_start < begin_combined
                && (self.output_seam_redacted || active_literal_start >= self.line_context.len()));
        if unresolved_crossing {
            self.pem_begin_deferral = Some(DeferredPemBegin {
                begin,
                line_end,
                label,
                nested_in_same_line,
                begin_abs: self.pending_start_pos + begin,
                scan_pos: self.pending_start_pos + line_end,
                literal_state: initial_literal_state,
                literal_version: self.literal_automaton.version,
                literal_uncertain: initial_literal_uncertain,
            });
            return true;
        }
        let safe_begin = self.safe_cut(begin, line_end);
        let suppress_marker = self.seam_component_covers(begin, line_end);
        let mut emission = self.redact_pending_prefix(safe_begin, line_end);
        if !suppress_marker && !emission.ends_with("[REDACTED_SECRET]") {
            push_output_counted(&mut emission, "[REDACTED_SECRET]");
        }
        // `redact_pending_prefix(begin)` has already removed the prefix, so the
        // BEGIN-relative line length is now measured from pending byte zero.
        self.drain_pending((line_end - safe_begin).min(self.pending.len()));
        if nested_in_same_line {
            self.pem_permanent = true;
            self.clear_pending();
            self.reset_pem_body_recognizer();
        } else {
            self.pem_expected_end_line = Some(format!("-----END {label}-----"));
            self.start_pem_body_recognizer();
            self.feed_pending_pem_body_bytes();
        }
        self.line_context.clear();
        self.output_seam_redacted = true;
        push_output_counted(out, &emission);
        true
    }

    /// Move a proposed pending cut left until no reference span or active registered
    /// literal prefix crosses it. `scan_end` must cover the logical context needed to
    /// recognize those spans (the current line, or the complete PEM BEGIN header).
    fn safe_cut(&self, proposed: usize, scan_end: usize) -> usize {
        self.safe_cut_with_active_literal(proposed, scan_end, true)
    }

    /// Move a proposed pending cut left until no reference span — and optionally the
    /// active registered-literal prefix — crosses it. Complete spans are merged with
    /// reference replacement semantics first, so overlapping chains are one component
    /// rather than quadratic nested movement of the cut.
    fn safe_cut_with_active_literal(
        &self,
        proposed: usize,
        scan_end: usize,
        include_active_literal: bool,
    ) -> usize {
        let scan_end = floor_char_boundary(&self.pending, scan_end.min(self.pending.len()));
        let mut cut = self.line_context.len() + proposed.min(scan_end);
        let context_len = self.line_context.len();
        let combined = format!("{}{}", self.line_context, &self.pending[..scan_end]);
        let spans = merge_redaction_spans(self.streaming_redaction_spans(&combined));
        let mut literal_state = 0usize;
        for &byte in combined.as_bytes() {
            literal_state = self.literal_automaton.scan_byte(literal_state, byte);
        }
        let active_literal_len = if include_active_literal {
            self.literal_automaton.proper_prefix_len(literal_state)
        } else {
            0
        };
        let scan_absolute_end = context_len + scan_end;
        loop {
            let mut replacement = None;
            for &(start, end) in &spans {
                record_test_span_processing_operations(1);
                if start < cut && end > cut {
                    replacement = Some(replacement.map_or(start, |old: usize| old.min(start)));
                }
            }
            if active_literal_len > 0 {
                let start = scan_absolute_end.saturating_sub(active_literal_len);
                if start < cut && cut < scan_absolute_end {
                    replacement = Some(replacement.map_or(start, |old: usize| old.min(start)));
                }
            }
            let Some(next) = replacement else {
                break;
            };
            if next >= cut {
                break;
            }
            cut = next;
        }
        floor_char_boundary(&self.pending, cut.saturating_sub(context_len))
    }

    /// Move an emission point before any complete registered-literal occurrence that
    /// crosses it. Iterating handles overlapping/adjacent multiline literals without
    /// rescanning text: occurrences were recorded when their final byte arrived.
    fn clip_literal_spans_crossing(&self, mut emit_len: usize) -> usize {
        loop {
            let boundary = self.pending_start_pos + emit_len;
            let crossing = self
                .literal_spans
                .iter()
                .filter(|(start, end)| *start < boundary && *end > boundary)
                .map(|(start, _)| *start)
                .min();
            let Some(start) = crossing else {
                return emit_len;
            };
            let relative = start.saturating_sub(self.pending_start_pos).min(emit_len);
            if relative >= emit_len {
                return emit_len;
            }
            emit_len = relative;
        }
    }

    /// Whether an incrementally observed complete registered literal intersects a
    /// pending byte range. This covers literals whose left edge was swallowed inside
    /// a PEM body before they completed past the END seam.
    fn recorded_literal_intersects_pending(&self, start: usize, end: usize) -> bool {
        let range_start = self.pending_start_pos + start;
        let range_end = self.pending_start_pos + end;
        self.literal_spans
            .iter()
            .any(|(span_start, span_end)| *span_start < range_end && *span_end > range_start)
    }

    /// Conservative trigger classification for pending text in its logical context.
    /// Context is essential at a PEM END seam: a registered literal can begin in the
    /// retained END line and complete entirely inside `pending`.
    fn contextual_text_has_trigger(&self, text: &str) -> bool {
        if self.line_context.is_empty() {
            self.text_has_trigger(text)
        } else {
            self.text_has_trigger(&format!("{}{}", self.line_context, text))
        }
    }

    /// Emit complete logical lines as reference-redacted units, retaining only the
    /// bounded suffix that is an active proper prefix of a registered literal.
    fn emit_completed_lines(&mut self, out: &mut String) {
        if self.pending_break_bytes == 0 || self.current_line_triggered {
            return;
        }
        let Some(end) = self.last_complete_line_end_cached() else {
            return;
        };
        if self.cap_checked_end != Some(end) {
            if let Some(line_start) = self.overlong_triggered_complete_line(end) {
                self.activate_permanent_cap(line_start, out);
                return;
            }
            self.cap_checked_end = Some(end);
        }
        let tail_len = self.pending.len() - end;
        let active_literal_prefix = self.live_literal_proper_prefix_len();
        let boundary_hold = active_literal_prefix.saturating_sub(tail_len).min(end);
        let mut emit_len = end;
        if boundary_hold > 0 {
            let hold_start = end - boundary_hold;
            let line_start = logical_line_start(&self.pending[..hold_start]);
            let line_end = Self::first_stream_line_end(&self.pending[line_start..])
                .map(|(_, line_end)| line_start + line_end)
                .unwrap_or(end);
            // A triggered line remains atomic. An untriggered line cannot contain a
            // span, so everything before the bounded literal-prefix suffix is final.
            emit_len = if self.contextual_text_has_trigger(&self.pending[line_start..line_end])
                || self.recorded_literal_intersects_pending(line_start, line_end)
            {
                line_start
            } else {
                hold_start
            };
        }
        emit_len = floor_char_boundary(&self.pending, emit_len);
        emit_len = self.clip_literal_spans_crossing(emit_len);
        if emit_len == 0 {
            return;
        }
        let probe_valid = self.boundary_prefix_state.as_ref().is_some_and(|probe| {
            probe.context_len == self.line_context.len() && probe.emit_len == emit_len
        });
        let triggered = probe_valid
            || self.contextual_text_has_trigger(&self.pending[..emit_len])
            || self.recorded_literal_intersects_pending(0, emit_len);
        if triggered && self.boundary_decision(emit_len) {
            return;
        }
        let emission = if triggered {
            self.redact_pending_prefix(emit_len, end)
        } else {
            self.emit_pending_raw(emit_len)
        };
        push_output_counted(out, &emission);
    }

    fn feed_boundary_prefix_state_bytes(
        probe: &mut BoundaryPrefixState,
        literal: &LiteralAutomaton,
        trigger: &LiteralAutomaton,
        bytes: &[u8],
    ) {
        record_test_boundary_probe_bytes(bytes.len());
        const WORD_TRIGGER_MASK: u64 = 0b111;
        for &byte in bytes {
            if !probe.literal_dead && !probe.literal_full {
                if let Some(next) = literal.direct_child(probe.literal_state, byte) {
                    probe.literal_state = next;
                    if literal.nodes[next].terminal_len > 0 {
                        probe.literal_full = true;
                    }
                } else {
                    probe.literal_dead = true;
                }
            }
            probe.probe_len += 1;
        }

        // Trigger patterns are ASCII, but their right boundaries are Unicode scalar
        // values. New scan slices begin and end on UTF-8 boundaries because every
        // push is a valid &str; classify one decoded char rather than continuation bytes.
        let Ok(text) = std::str::from_utf8(bytes) else {
            probe.trigger_dead = true;
            return;
        };
        for ch in text.chars() {
            if probe.trigger_dead || probe.trigger_full {
                break;
            }
            let current_terminal = trigger.nodes[probe.trigger_state].terminal_len;
            let current_is_word = current_terminal > 0
                && trigger.nodes[probe.trigger_state].output_mask & WORD_TRIGGER_MASK != 0;
            if current_is_word {
                if Self::regex_word_char(ch) {
                    probe.trigger_dead = true;
                } else {
                    probe.trigger_full = true;
                }
                continue;
            }
            let (folded, folded_len) = simple_casefold_bytes(ch);
            for &byte in &folded[..folded_len] {
                if probe.trigger_dead || probe.trigger_full {
                    break;
                }
                if let Some(next) = trigger.direct_child(probe.trigger_state, byte) {
                    probe.trigger_state = next;
                    let terminal = trigger.nodes[next].terminal_len;
                    let is_word =
                        terminal > 0 && trigger.nodes[next].output_mask & WORD_TRIGGER_MASK != 0;
                    if terminal > 0 && !is_word {
                        probe.trigger_full = true;
                    }
                } else {
                    probe.trigger_dead = true;
                }
            }
        }
    }

    fn cached_boundary_prefix_state_alive(&mut self, context_len: usize, emit_len: usize) -> bool {
        let valid = self
            .boundary_prefix_state
            .as_ref()
            .is_some_and(|probe| probe.context_len == context_len && probe.emit_len == emit_len);
        if !valid {
            return false;
        }
        let available = self.pending.len().saturating_sub(emit_len);
        let already = self
            .boundary_prefix_state
            .as_ref()
            .expect("valid boundary probe")
            .probe_len;
        if available > already {
            let start = emit_len + already;
            let new_bytes = self.pending.as_bytes()[start..].to_vec();
            let literal = self.literal_automaton.clone();
            let trigger = trigger_prefix_automaton();
            let probe = self
                .boundary_prefix_state
                .as_mut()
                .expect("valid boundary probe");
            Self::feed_boundary_prefix_state_bytes(probe, &literal, trigger, &new_bytes);
        }
        self.boundary_prefix_state
            .as_ref()
            .expect("valid boundary probe")
            .alive()
    }

    /// Decide whether a triggered emission unit whose span reaches its exact end must
    /// stay held. The immutable prefix is scanned once; while it is held, only newly
    /// arrived post-boundary bytes advance the direct-prefix probe. If complete benign
    /// backlog lines precede the line containing the boundary span, `peel_len` emits
    /// that backlog separately instead of rescanning it for every probe byte.
    fn boundary_decision(&mut self, emit_len: usize) -> bool {
        let context_len = self.line_context.len();
        let prefix_end = floor_char_boundary(&self.pending, emit_len.min(self.pending.len()));
        let boundary = context_len + prefix_end;
        if self
            .boundary_prefix_state
            .as_ref()
            .is_some_and(|probe| probe.context_len == context_len && probe.emit_len == prefix_end)
        {
            return self.cached_boundary_prefix_state_alive(context_len, prefix_end);
        }

        let combined = format!("{}{}", self.line_context, &self.pending[..prefix_end]);
        let spans = self.streaming_redaction_spans(&combined);
        if Self::boundary_component_start(&spans, boundary).is_none() {
            return false;
        }

        let mut probe = BoundaryPrefixState::new(context_len, prefix_end);
        let literal = self.literal_automaton.clone();
        let trigger = trigger_prefix_automaton();
        let after = &self.pending.as_bytes()[prefix_end..];
        Self::feed_boundary_prefix_state_bytes(&mut probe, &literal, trigger, after);
        if probe.alive() {
            self.boundary_prefix_state = Some(probe);
            true
        } else {
            false
        }
    }

    /// Start of the merged span component ending exactly at `boundary`, treating
    /// overlapping and adjacent spans as one replacement unit.
    fn boundary_component_start(spans: &[(usize, usize)], boundary: usize) -> Option<usize> {
        let mut open: Option<(usize, usize)> = None;
        let mut found = None;
        for &(start, end) in spans {
            if start > boundary {
                break;
            }
            if let Some((open_start, open_end)) = open {
                if start <= open_end {
                    open = Some((open_start, open_end.max(end)));
                } else {
                    if open_end == boundary {
                        found = Some(open_start);
                    }
                    open = Some((start, end));
                }
            } else {
                open = Some((start, end));
            }
        }
        if let Some((open_start, open_end)) = open {
            if open_end == boundary {
                found = Some(open_start);
            }
        }
        found
    }

    fn overlong_triggered_complete_line(&self, complete_end: usize) -> Option<usize> {
        for line in logical_lines(&self.pending[..complete_end]) {
            if line.content_end.saturating_sub(line.start) > MAX_PENDING_BYTES
                && self.text_has_cap_trigger(&self.pending[line.start..line.content_end])
            {
                return Some(line.start);
            }
        }
        None
    }

    fn text_has_cap_trigger(&self, text: &str) -> bool {
        if self.text_has_trigger(text) {
            return true;
        }
        if proper_prefix_suffix_len(text.as_bytes(), b"-----BEGIN") > 0 {
            return true;
        }
        let mut state = 0usize;
        for &byte in text.as_bytes() {
            state = self.literal_automaton.scan_byte(state, byte);
        }
        self.literal_automaton.proper_prefix_len(state) > 0
    }

    fn activate_permanent_cap(&mut self, line_start: usize, out: &mut String) {
        let safe_start = self.safe_cut(line_start, self.pending.len());
        let mut emission = if safe_start > 0 {
            self.redact_pending_prefix(safe_start, self.pending.len())
        } else {
            String::new()
        };
        self.clear_pending();
        self.permanent_redaction = true;
        push_output_counted(&mut emission, "[REDACTED_SECRET]");
        self.output_seam_redacted = true;
        self.line_context.clear();
        push_output_counted(out, &emission);
    }

    fn cap_triggered_line(&mut self, out: &mut String) -> bool {
        if self.pending.len() <= MAX_PENDING_BYTES {
            return false;
        }
        let line_start = logical_line_start(&self.pending);
        let current = &self.pending[line_start..];
        if current.len() <= MAX_PENDING_BYTES {
            return false;
        }
        // The cap applies to full triggers and to unresolved trigger/literal prefixes.
        // Incremental state is authoritative on the hot path; immediately before the
        // permanent transition, revalidate the held text with the same Unicode-aware
        // reference trigger semantics used by whole-input redaction.
        let registered_candidate = self.live_literal_proper_prefix_len() > 0;
        let pem_candidate = proper_prefix_suffix_len(current.as_bytes(), b"-----BEGIN") > 0;
        if !self.current_line_triggered
            && !registered_candidate
            && !pem_candidate
            && !self.text_has_trigger(current)
        {
            return false;
        }
        if self.current_line_triggered && !self.text_has_cap_trigger(current) {
            return false;
        }
        self.activate_permanent_cap(line_start, out);
        true
    }

    fn emit_untriggered_prefix(&mut self, out: &mut String) {
        if self.pending.is_empty() || self.pending_break_bytes > 0 || self.current_line_triggered {
            return;
        }
        let hold = self.ambiguity_holdback_len();
        let end = floor_char_boundary(&self.pending, self.pending.len().saturating_sub(hold));
        let end = self.clip_literal_spans_crossing(end);
        if end > 0 {
            let emission = self.emit_pending_raw(end);
            push_output_counted(out, &emission);
        }
    }

    fn emit_pending_raw(&mut self, emit_len: usize) -> String {
        let emit_len = floor_char_boundary(&self.pending, emit_len.min(self.pending.len()));
        if emit_len == 0 {
            return String::new();
        }
        let prefix = self.drain_pending(emit_len);
        self.output_seam_redacted = false;
        self.note_line_emission(&prefix);
        prefix
    }

    fn ambiguity_holdback_len(&self) -> usize {
        let literal_hold = self.live_literal_proper_prefix_len();
        let trigger_machine = trigger_prefix_automaton();
        let mut trigger_hold = trigger_machine
            .proper_prefix_len(self.trigger_state)
            .max(trigger_machine.nodes[self.trigger_state].output_len);
        if self.current_line_casefold_hold {
            // U+017F is two UTF-8 bytes and U+212A is three, while both fold to one
            // ASCII byte. Widen only the small trigger-word holdback so a benign
            // case-folded line can still stream progressively without splitting a
            // folded `basic`/`psk=` candidate at its raw byte boundary.
            trigger_hold = trigger_hold.saturating_mul(3);
        }
        literal_hold.max(trigger_hold).min(self.pending.len())
    }

    /// Reference spans over the logical context plus complete registered-literal
    /// occurrences observed incrementally. The latter are translated into the logical
    /// coordinate system so a literal that started inside an already swallowed PEM
    /// block can still extend the component crossing the current pending frontier.
    fn streaming_redaction_spans(&self, combined: &str) -> Vec<(usize, usize)> {
        let mut spans = self.registry.redaction_spans(combined);
        let context_len = self.line_context.len();
        let boundary = self.pending_start_pos;
        for &(start, end) in &self.literal_spans {
            record_test_span_processing_operations(1);
            if end <= boundary {
                continue;
            }
            let mapped_end = context_len + (end - boundary);
            let mapped_start = if start >= boundary {
                context_len + (start - boundary)
            } else {
                context_len.saturating_sub(boundary - start)
            };
            spans.push((mapped_start.min(mapped_end), mapped_end));
        }
        spans.sort_unstable();
        spans
    }

    /// Redact a pending prefix while classifying boundary-sensitive shapes against
    /// already-arrived lookahead through `scan_len`. Lookahead is never emitted; spans
    /// crossing into emitted context fail closed rather than clipping.
    fn redact_pending_prefix(&mut self, emit_len: usize, scan_len: usize) -> String {
        let emit_len = floor_char_boundary(&self.pending, emit_len.min(self.pending.len()));
        if emit_len == 0 {
            return String::new();
        }
        let scan_len = floor_char_boundary(
            &self.pending,
            scan_len.min(self.pending.len()).max(emit_len),
        );
        let prefix = self.pending[..emit_len].to_string();
        let context_len = self.line_context.len();
        let combined = format!("{}{}", self.line_context, &self.pending[..scan_len]);
        let absolute_end = context_len + emit_len;
        let merged = merge_redaction_spans(self.streaming_redaction_spans(&combined));
        let seam_component = if self.output_seam_redacted {
            record_test_span_processing_operations(merged.len());
            merged
                .iter()
                .position(|(start, end)| *start <= context_len && *end >= context_len)
        } else {
            None
        };
        record_test_span_processing_operations(merged.len());
        let intersects_context = merged.iter().enumerate().any(|(idx, (start, end))| {
            Some(idx) != seam_component && *start < context_len && *end > context_len
        });
        record_test_span_processing_operations(merged.len());
        let ends_redacted = intersects_context
            || merged
                .iter()
                .any(|(start, end)| *start < absolute_end && *end >= absolute_end);
        self.drain_pending(emit_len);
        self.output_seam_redacted = ends_redacted;
        if intersects_context {
            self.note_line_emission(&prefix);
            record_test_output_copy_bytes("[REDACTED_SECRET]".len());
            return "[REDACTED_SECRET]".to_string();
        }
        let mut out = String::with_capacity(prefix.len());
        let mut cursor = 0usize;
        for (idx, (start, end)) in merged.iter().enumerate() {
            record_test_span_processing_operations(1);
            if *end <= context_len || *start >= absolute_end {
                continue;
            }
            let clipped_start = start.max(&context_len) - context_len;
            let clipped_end = end.min(&absolute_end) - context_len;
            if clipped_start >= clipped_end {
                continue;
            }
            push_output_counted(&mut out, &prefix[cursor..clipped_start]);
            if Some(idx) != seam_component {
                push_output_counted(&mut out, "[REDACTED_SECRET]");
            }
            cursor = clipped_end;
        }
        push_output_counted(&mut out, &prefix[cursor..]);
        self.note_line_emission(&prefix);
        out
    }

    fn note_line_emission(&mut self, emitted: &str) {
        let last_break = emitted
            .bytes()
            .rposition(|byte| matches!(byte, b'\n' | b'\r'));
        if let Some(idx) = last_break {
            self.line_context.clear();
            if idx + 1 < emitted.len() {
                self.line_context.push_str(&emitted[idx + 1..]);
            }
        } else {
            self.line_context.push_str(emitted);
        }
        // Encoded registered forms can exceed the raw secret byte limit, so the
        // classification context follows the automaton's actual maximum pattern length.
        let line_context_bytes = self.literal_automaton.max_pattern_len.max(8 * 1024);
        // Reallocate the bounded tail only after the buffer has doubled. This keeps
        // long progressive lines amortized-linear instead of copying the bounded tail per byte.
        if self.line_context.len() > line_context_bytes * 2 {
            self.line_context = utf8_safe_tail(&self.line_context, line_context_bytes);
        }
    }
}

/// ASCII trigger prefixes used only for progressive-emission ambiguity holdback.
const STREAM_TRIGGER_PREFIXES: &[&str] = &[
    "bearer",
    "basic",
    "authorization",
    "-----BEGIN",
    "eyJ",
    "sk-ant-",
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "AKIA",
    "AIza",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxo-",
    "xoxs-",
    "xoxr-",
    "xoxc-",
    "xoxd-",
    "xoxe-",
    "xoxe.",
    "mcp_tok_",
    "psk=",
];

fn builtin_prefix_detector() -> &'static LiteralAutomaton {
    static MACHINE: OnceLock<LiteralAutomaton> = OnceLock::new();
    MACHINE.get_or_init(|| {
        let mut patterns = KEY_PREFIXES.to_vec();
        patterns.push("-----BEGIN");
        LiteralAutomaton::build(&patterns, 0)
    })
}

fn trigger_prefix_automaton() -> &'static LiteralAutomaton {
    static MACHINE: OnceLock<LiteralAutomaton> = OnceLock::new();
    MACHINE.get_or_init(|| {
        let patterns = STREAM_TRIGGER_PREFIXES
            .iter()
            .map(|pattern| pattern.to_ascii_lowercase())
            .collect::<Vec<_>>();
        let refs = patterns.iter().map(String::as_str).collect::<Vec<_>>();
        LiteralAutomaton::build(&refs, 0)
    })
}

fn transcript_trigger_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:bearer|basic|authorization)\b").expect("transcript trigger regex")
    })
}

fn logical_line_start(s: &str) -> usize {
    let nl = s.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let cr = s.rfind('\r').map(|idx| idx + 1).unwrap_or(0);
    nl.max(cr)
}

/// The last at-most-`max` bytes of `s`, floored UP to a UTF-8 char boundary so the
/// result is always valid UTF-8. Used exclusively for the bounded PEM end-detection
/// tail — never for emission.
fn utf8_safe_tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

/// Length of the longest suffix of `buf` that is a proper prefix of `pat`. Byte-exact,
/// so it works uniformly for punctuation, whitespace, and multibyte Unicode secrets.
fn proper_prefix_suffix_len(buf: &[u8], pat: &[u8]) -> usize {
    if pat.len() < 2 {
        return 0;
    }
    // KMP automaton state after scanning `buf`: the longest suffix that is also a
    // prefix of `pat`. This keeps multiline/URL-encoded literal tracking linear even
    // for registered secrets tens of KiB long.
    let mut prefix = vec![0usize; pat.len()];
    let mut matched = 0usize;
    for idx in 1..pat.len() {
        while matched > 0 && pat[idx] != pat[matched] {
            matched = prefix[matched - 1];
        }
        if pat[idx] == pat[matched] {
            matched += 1;
        }
        prefix[idx] = matched;
    }
    let mut state = 0usize;
    for &byte in buf {
        while state > 0 && byte != pat[state] {
            state = prefix[state - 1];
        }
        if byte == pat[state] {
            state += 1;
            if state == pat.len() {
                state = prefix[state - 1];
            }
        }
    }
    state.min(pat.len() - 1)
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod redaction_work {
    use std::cell::Cell;

    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    pub(super) struct RedactionWorkSnapshot {
        pub(super) automaton_steps: usize,
        pub(super) reference_scan_bytes: usize,
        pub(super) trigger_scan_bytes: usize,
        pub(super) boundary_probe_bytes: usize,
        pub(super) merge_span_entries: usize,
        pub(super) merge_operations: usize,
        pub(super) span_processing_operations: usize,
        pub(super) output_copy_bytes: usize,
    }

    impl RedactionWorkSnapshot {
        pub(super) fn total(self) -> usize {
            self.automaton_steps
                + self.reference_scan_bytes
                + self.trigger_scan_bytes
                + self.boundary_probe_bytes
                + self.merge_span_entries
                + self.merge_operations
                + self.span_processing_operations
                + self.output_copy_bytes
        }

        pub(super) fn since(self, before: Self) -> Self {
            Self {
                automaton_steps: self.automaton_steps - before.automaton_steps,
                reference_scan_bytes: self.reference_scan_bytes - before.reference_scan_bytes,
                trigger_scan_bytes: self.trigger_scan_bytes - before.trigger_scan_bytes,
                boundary_probe_bytes: self.boundary_probe_bytes - before.boundary_probe_bytes,
                merge_span_entries: self.merge_span_entries - before.merge_span_entries,
                merge_operations: self.merge_operations - before.merge_operations,
                span_processing_operations: self.span_processing_operations
                    - before.span_processing_operations,
                output_copy_bytes: self.output_copy_bytes - before.output_copy_bytes,
            }
        }
    }

    thread_local! {
        static WORK: Cell<RedactionWorkSnapshot> = Cell::new(RedactionWorkSnapshot::default());
    }

    pub(super) fn reset() {
        WORK.with(|work| work.set(RedactionWorkSnapshot::default()));
    }

    pub(super) fn snapshot() -> RedactionWorkSnapshot {
        WORK.with(Cell::get)
    }

    fn add_work(update: impl Fn(&mut RedactionWorkSnapshot)) {
        WORK.with(|work| {
            let mut current = work.get();
            update(&mut current);
            work.set(current);
        });
    }

    pub(super) fn add_automaton_steps(count: usize) {
        add_work(|work| work.automaton_steps += count);
    }

    pub(super) fn add_reference_scan_bytes(count: usize) {
        add_work(|work| work.reference_scan_bytes += count);
    }

    pub(super) fn add_trigger_scan_bytes(count: usize) {
        add_work(|work| work.trigger_scan_bytes += count);
    }

    pub(super) fn add_boundary_probe_bytes(count: usize) {
        add_work(|work| work.boundary_probe_bytes += count);
    }

    pub(super) fn add_merge_span_entries(count: usize) {
        add_work(|work| work.merge_span_entries += count);
    }

    pub(super) fn add_merge_operations(count: usize) {
        add_work(|work| work.merge_operations += count);
    }

    pub(super) fn add_span_processing_operations(count: usize) {
        add_work(|work| work.span_processing_operations += count);
    }

    pub(super) fn add_output_copy_bytes(count: usize) {
        add_work(|work| work.output_copy_bytes += count);
    }
}

#[inline(always)]
fn record_test_automaton_steps(_count: usize) {
    #[cfg(test)]
    redaction_work::add_automaton_steps(_count);
}

#[inline(always)]
fn record_test_reference_scan_bytes(_count: usize) {
    #[cfg(test)]
    redaction_work::add_reference_scan_bytes(_count);
}

#[inline(always)]
fn record_test_trigger_scan_bytes(_count: usize) {
    #[cfg(test)]
    redaction_work::add_trigger_scan_bytes(_count);
}

#[inline(always)]
fn record_test_boundary_probe_bytes(_count: usize) {
    #[cfg(test)]
    redaction_work::add_boundary_probe_bytes(_count);
}

#[inline(always)]
fn record_test_merge_span_entries(_count: usize) {
    #[cfg(test)]
    redaction_work::add_merge_span_entries(_count);
}

#[inline(always)]
fn record_test_merge_operations(_count: usize) {
    #[cfg(test)]
    redaction_work::add_merge_operations(_count);
}

#[inline(always)]
fn record_test_span_processing_operations(_count: usize) {
    #[cfg(test)]
    redaction_work::add_span_processing_operations(_count);
}

#[inline(always)]
fn record_test_output_copy_bytes(_count: usize) {
    #[cfg(test)]
    redaction_work::add_output_copy_bytes(_count);
}

fn push_output_counted(out: &mut String, text: &str) {
    record_test_output_copy_bytes(text.len());
    out.push_str(text);
}

/// Merge redaction spans using reference replacement semantics: overlapping and
/// adjacent byte ranges are a single component replaced by one marker.
fn merge_redaction_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    record_test_merge_span_entries(spans.len());
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        record_test_merge_operations(1);
        if let Some(last) = merged.last_mut() {
            record_test_merge_operations(1);
            if start <= last.1 {
                record_test_merge_operations(1);
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

#[derive(Debug, Default, Clone)]
struct LiteralAhoNode {
    next: Vec<(u8, usize)>,
    fail: usize,
    /// Longest registered pattern ending exactly at, or through a failure suffix of,
    /// this automaton state.
    output_len: usize,
    /// Exact pattern length ending at this node before failure-output propagation.
    terminal_len: usize,
    /// Pattern identities ending here, used by the small static trigger automaton.
    output_mask: u64,
    /// Length of the string represented by this trie node.
    depth: usize,
    /// Longest suffix represented here that is a PROPER prefix of some pattern.
    proper_prefix_len: usize,
}

/// Immutable multi-pattern automaton. It is built once per registry pattern version
/// and shared by one-shot redaction and every streaming redactor using that registry.
#[derive(Debug, Clone)]
struct LiteralAutomaton {
    nodes: Vec<LiteralAhoNode>,
    max_pattern_len: usize,
    version: u64,
}

impl LiteralAutomaton {
    fn build(patterns: &[&str], version: u64) -> Self {
        let mut nodes = vec![LiteralAhoNode::default()];
        let mut max_pattern_len = 0usize;
        for (pattern_index, pattern) in patterns.iter().enumerate() {
            let bytes = pattern.as_bytes();
            if bytes.is_empty() {
                continue;
            }
            max_pattern_len = max_pattern_len.max(bytes.len());
            let mut state = 0usize;
            for &byte in bytes {
                let next = if let Some((_, existing)) =
                    nodes[state].next.iter().find(|(edge, _)| *edge == byte)
                {
                    *existing
                } else {
                    let depth = nodes[state].depth + 1;
                    nodes.push(LiteralAhoNode {
                        depth,
                        ..LiteralAhoNode::default()
                    });
                    let created = nodes.len() - 1;
                    nodes[state].next.push((byte, created));
                    created
                };
                state = next;
            }
            nodes[state].terminal_len = nodes[state].terminal_len.max(bytes.len());
            nodes[state].output_len = nodes[state].output_len.max(bytes.len());
            if pattern_index < 64 {
                nodes[state].output_mask |= 1u64 << pattern_index;
            }
        }

        let root_children = nodes[0]
            .next
            .iter()
            .map(|(_, state)| *state)
            .collect::<Vec<_>>();
        for &child in &root_children {
            let self_proper = if nodes[child].terminal_len == 0 || !nodes[child].next.is_empty() {
                nodes[child].depth
            } else {
                0
            };
            nodes[child].proper_prefix_len = self_proper;
        }
        let mut queue = VecDeque::from(root_children);
        while let Some(state) = queue.pop_front() {
            let edges = nodes[state]
                .next
                .iter()
                .map(|(byte, next)| (*byte, *next))
                .collect::<Vec<_>>();
            for (byte, next) in edges {
                let mut fail = nodes[state].fail;
                let resolved = loop {
                    if let Some((_, target)) =
                        nodes[fail].next.iter().find(|(edge, _)| *edge == byte)
                    {
                        if *target != next {
                            break *target;
                        }
                    }
                    if fail == 0 {
                        break 0;
                    }
                    fail = nodes[fail].fail;
                };
                nodes[next].fail = resolved;
                nodes[next].output_len = nodes[next].output_len.max(nodes[resolved].output_len);
                let self_proper = if nodes[next].terminal_len == 0 || !nodes[next].next.is_empty() {
                    nodes[next].depth
                } else {
                    0
                };
                nodes[next].proper_prefix_len = self_proper.max(nodes[resolved].proper_prefix_len);
                queue.push_back(next);
            }
        }
        Self {
            nodes,
            max_pattern_len,
            version,
        }
    }

    fn scan_byte(&self, mut state: usize, byte: u8) -> usize {
        let mut steps = 1usize;
        while state != 0 && !self.nodes[state].next.iter().any(|(edge, _)| *edge == byte) {
            state = self.nodes[state].fail;
            steps += 1;
        }
        record_test_automaton_steps(steps);
        self.nodes[state]
            .next
            .iter()
            .find(|(edge, _)| *edge == byte)
            .map(|(_, next)| *next)
            .unwrap_or(0)
    }

    fn direct_child(&self, state: usize, byte: u8) -> Option<usize> {
        record_test_automaton_steps(1);
        self.nodes[state]
            .next
            .iter()
            .find(|(edge, _)| *edge == byte)
            .map(|(_, next)| *next)
    }

    fn spans(&self, input: &str) -> Vec<(usize, usize)> {
        if self.max_pattern_len == 0 {
            return Vec::new();
        }
        let mut spans = Vec::new();
        let mut state = 0usize;
        for (pos, &byte) in input.as_bytes().iter().enumerate() {
            state = self.scan_byte(state, byte);
            let len = self.nodes[state].output_len;
            if len > 0 {
                spans.push((pos + 1 - len, pos + 1));
            }
        }
        spans
    }

    fn has_match(&self, input: &str) -> bool {
        let mut state = 0usize;
        for &byte in input.as_bytes() {
            state = self.scan_byte(state, byte);
            if self.nodes[state].output_len > 0 {
                return true;
            }
        }
        false
    }

    fn proper_prefix_len(&self, state: usize) -> usize {
        self.nodes
            .get(state)
            .map(|node| node.proper_prefix_len)
            .unwrap_or(0)
    }
}

/// Registered-literal spans in one multi-pattern pass. This standalone form is kept
/// as an independently testable oracle implementation; production registries cache
/// the automaton by pattern version.
#[cfg(test)]
fn longest_registered_literal_spans(input: &str, patterns: &[&str]) -> Vec<(usize, usize)> {
    LiteralAutomaton::build(patterns, 0).spans(input)
}

fn is_google_api_key_charset(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn google_api_key_candidate_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"AIza[0-9A-Za-z_-]{35}").expect("google api key candidate regex")
    })
}

/// Exact Google API key spans with credential-charset boundaries. Rust's `\b` is
/// Unicode-word based and treats `-` as a boundary even though `-` is valid key
/// material, so candidates are post-validated bytewise instead. Bytes outside the
/// ASCII credential charset (including non-ASCII letters) are safe boundaries.
fn google_api_key_spans(input: &str) -> Vec<(usize, usize)> {
    let bytes = input.as_bytes();
    record_test_reference_scan_bytes(input.len());
    google_api_key_candidate_regex()
        .find_iter(input)
        .filter_map(|found| {
            let start = found.start();
            let end = found.end();
            let left_continues = start > 0 && is_google_api_key_charset(bytes[start - 1]);
            let right_continues = end < bytes.len() && is_google_api_key_charset(bytes[end]);
            (!left_continues && !right_continues).then_some((start, end))
        })
        .collect()
}

fn builtin_regexes() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        [
            // JWTs (header payloads conventionally begin eyJ).
            r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b",
            // Anthropic/OpenAI keys.
            r"\bsk-ant-[A-Za-z0-9_-]{12,}\b",
            r"\bsk-[A-Za-z0-9_-]{16,}\b",
            // GitHub token families.
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9_]{16,}\b",
            r"\bgithub_pat_[A-Za-z0-9_]{16,}\b",
            // AWS access key ids.
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bxox[abposrcde](?:\.xox[abposrcde])?-[A-Za-z0-9-]{8,}\b",
            // Explicit bearer credentials, OpenSUI per-turn MCP tokens, and pairing psk parameters.
            r"\bmcp_tok_[0-9a-f]{32}\b",
            r"(?i)\bpsk=[^\s&]+",
        ]
        .iter()
        .map(|pat| Regex::new(pat).expect("built-in redaction regex"))
        .collect()
    })
}

fn url_encode_minimal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_raw_and_encoded_canary_secrets() {
        let reg = RedactionRegistry::new();
        let canary = "sk-live-canary-99887766/xyz+abc";
        reg.register_secret(canary);
        let b64 = base64::engine::general_purpose::STANDARD.encode(canary.as_bytes());
        let sample = format!("raw={canary} b64={b64}");
        let redacted = reg.redact_text(&sample);
        assert!(!redacted.contains(canary));
        assert!(!redacted.contains(&b64));
    }

    #[test]
    fn built_in_secret_shapes_are_active_by_default() {
        let reg = RedactionRegistry::new();
        let google_suffix = "_-12345678ABCDEFGHIJKLMNOPQRSTUVWXY";
        assert_eq!(google_suffix.len(), 35);
        let google_key = format!("AIza{google_suffix}");
        let anthropic_key = concat!("sk-ant-", "api03-abcdef1234567890");
        let github_key = concat!("ghp_", "12345678901234567890");
        let aws_key = concat!("AKIA", "ABCDEFGHIJKLMNOP");
        let text = format!("{anthropic_key} {github_key} {aws_key} {google_key} Bearer abcdef1234567890 psk=deadbeef eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature");
        let redacted = reg.redact_text(&text);
        assert!(!redacted.contains(anthropic_key));
        assert!(!redacted.contains(github_key));
        assert!(!redacted.contains(aws_key));
        assert!(!redacted.contains(&google_key));
        assert!(!redacted.contains("abcdef1234567890"));
        assert!(!redacted.contains("deadbeef"));
        assert!(!redacted.contains("eyJhbGci"));
    }

    #[test]
    fn google_api_keys_have_exact_shape_boundaries_and_stream_atomically() {
        let reg = RedactionRegistry::new();
        let suffix = "_-12345678ABCDEFGHIJKLMNOPQRSTUVWXY";
        assert_eq!(suffix.len(), 35);
        let key = format!("AIza{suffix}");
        for input in [
            format!("prefix {key} suffix "),
            format!("?key={key}&x=1"),
            format!("{{\"google_api_key\":\"{key}\"}}"),
            format!("é{key}"),
            format!("{key}é"),
        ] {
            let expected = reg.redact_text(&input);
            assert!(!expected.contains(&key), "{input:?} was not redacted");
            assert!(expected.contains("[REDACTED_SECRET]"), "{input:?}");
            assert!(reg.contains_secret_shape(&input), "{input:?}");
            for chunk in [1usize, 2, 7, usize::MAX] {
                assert_eq!(
                    streamed_char_output(&reg, &input, chunk),
                    expected,
                    "streaming differed at chunk size {chunk} for {input:?}"
                );
            }
        }

        for invalid in [
            format!("AIza{}", &suffix[..34]),
            format!("{key}Z"),
            format!("{}!", &key[..key.len() - 1]),
            format!("-{key}"),
            format!("{key}-"),
            format!("_{key}"),
            format!("{key}_"),
            format!("aiza{suffix}"),
        ] {
            assert_eq!(reg.redact_text(&invalid), invalid);
            assert!(!reg.contains_secret_shape(&invalid));
            for chunk in [1usize, usize::MAX] {
                assert_eq!(
                    streamed_char_output(&reg, &invalid, chunk),
                    invalid,
                    "invalid key shape was over-redacted at chunk size {chunk}: {invalid:?}"
                );
            }
        }

        let pem_continuation = format!("Z\n{key}-----BEGIN PRIVATE KEY-----\n");
        let expected = reg.redact_text(&pem_continuation);
        assert!(
            expected.starts_with(&format!("Z\n{key}")),
            "one-shot redaction incorrectly treated the PEM-adjacent overlong run as a key: {expected:?}"
        );
        for chunk in [1usize, 2, 3, 7, 31, 1024, usize::MAX] {
            assert_eq!(
                streamed_char_output(&reg, &pem_continuation, chunk),
                expected,
                "streaming truncated-prefix boundary validation differed at chunk size {chunk}"
            );
        }
    }

    fn streamed_output(reg: &RedactionRegistry, input: &str, chunk_size: usize) -> String {
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut out = String::new();
        let bytes = input.as_bytes();
        for slice in bytes.chunks(chunk_size) {
            out.push_str(&redactor.push(std::str::from_utf8(slice).unwrap()));
        }
        out.push_str(&redactor.finish());
        out
    }

    fn streamed_char_output(reg: &RedactionRegistry, input: &str, chunk_size: usize) -> String {
        let chars = input.chars().collect::<Vec<_>>();
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut out = String::new();
        if chunk_size == usize::MAX {
            out.push_str(&redactor.push(input));
        } else {
            for slice in chars.chunks(chunk_size.max(1)) {
                out.push_str(&redactor.push(&slice.iter().collect::<String>()));
            }
        }
        out.push_str(&redactor.finish());
        out
    }

    #[test]
    fn streaming_redactor_never_leaks_registered_secret_split_across_deltas() {
        for chunk_size in [1usize, 2, 3, 5] {
            let reg = RedactionRegistry::new();
            let secret = "sk-live-canary-99887766xyz";
            reg.register_secret(secret);
            let input = format!("prefix text {secret} suffix text ");
            let out = streamed_output(&reg, &input, chunk_size);
            assert!(
                !out.contains(secret),
                "chunk size {chunk_size} leaked secret: {out}"
            );
            assert!(
                out.contains("[REDACTED_SECRET]"),
                "chunk size {chunk_size}: {out}"
            );
            assert!(out.contains("prefix text"), "{out}");
            assert!(out.contains("suffix text"), "{out}");
        }
    }

    #[test]
    fn streaming_redactor_never_leaks_builtin_key_split_one_char_at_a_time() {
        let reg = RedactionRegistry::new();
        let key = "sk-ant-api03-abcdef1234567890";
        let input = format!("the key is {key} done ");
        let out = streamed_output(&reg, &input, 1);
        assert!(!out.contains(key), "leaked builtin key: {out}");
        assert!(
            !out.contains("abcdef1234567890"),
            "partial key material leaked: {out}"
        );
        assert!(out.contains("[REDACTED_SECRET]"), "{out}");
    }

    #[test]
    fn streaming_redactor_holds_partial_then_emits_safe_prefix() {
        let reg = RedactionRegistry::new();
        reg.register_secret("mysecretvalue");
        let mut redactor = StreamingRedactor::new(reg);
        // "mys" is a proper prefix of the registered secret: nothing may be emitted
        // because the next chunk could complete the secret.
        let emitted = redactor.push("tell mys");
        assert!(
            !emitted.contains("mys"),
            "partial secret prefix emitted: {emitted}"
        );
        assert!(redactor.pending_len() >= 3);
        let mut out = emitted;
        out.push_str(&redactor.push("ecretvalue and more "));
        out.push_str(&redactor.finish());
        assert!(!out.contains("mysecretvalue"));
        assert!(out.contains("[REDACTED_SECRET]"), "{out}");
    }

    #[test]
    fn streaming_redactor_emits_non_secret_text_promptly() {
        let reg = RedactionRegistry::new();
        reg.register_secret("mysecretvalue");
        let mut redactor = StreamingRedactor::new(reg);
        // Words broken by whitespace cannot still be part of an alphabet-only secret,
        // and they are not a prefix of the registered secret, so they flush quickly.
        let emitted = redactor.push("hello world, this is plain prose. ");
        assert!(emitted.contains("hello world"), "{emitted}");
    }

    #[test]
    fn streaming_redactor_finish_flushes_remaining_holdback() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let mut out = redactor.push("trailingtoken");
        assert_eq!(
            out, "trailingtoken",
            "untriggered text must stream progressively"
        );
        out.push_str(&redactor.finish());
        assert_eq!(out, "trailingtoken");
    }

    /// P0 R3h: an unclosed PEM hitting the 64 KiB cap must enter the swallowing state —
    /// continuation base64 lines (and any canary) are discarded until the COMPLETE end
    /// marker arrives, even when the marker itself is split across chunk boundaries.
    #[test]
    fn pem_cap_swallows_continuation_until_split_end_marker() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let canary = "SECONDBODYCANARY1234567890";
        let mut all = String::new();
        let push = |r: &mut StreamingRedactor, c: &str, all: &mut String| {
            let out = r.push(c);
            assert!(
                !out.contains(canary),
                "canary leaked in chunk emission: {out:?}"
            );
            assert!(
                r.pending_len() <= MAX_PENDING_BYTES,
                "pending overgrew bound: {}",
                r.pending_len()
            );
            all.push_str(&out);
        };

        push(&mut redactor, "-----BEGIN PRIVATE KEY-----\n", &mut all);
        // >70 KiB of base64 body lines: the cap fires mid-body.
        let line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVoxMjM0NTY3ODkwYWJjZGVm\n";
        let mut streamed = 0usize;
        while streamed < 70 * 1024 {
            push(&mut redactor, line, &mut all);
            streamed += line.len();
        }
        // Canary line arrives AFTER the cap: must be swallowed, never emitted.
        push(&mut redactor, &format!("{canary}\n"), &mut all);
        // The closing marker split across two pushes must still release the state.
        push(&mut redactor, "-----END ", &mut all);
        push(&mut redactor, "PRIVATE KEY-----\n", &mut all);
        push(&mut redactor, "after_pem_ok\n", &mut all);
        all.push_str(&redactor.finish());

        assert!(
            !all.contains(canary),
            "canary survived in reassembled stream: {:?}",
            &all[..all.len().min(300)]
        );
        assert!(
            !all.contains("QUJDREVGR0h"),
            "base64 body lines leaked: {:?}",
            &all[..all.len().min(300)]
        );
        assert!(
            all.contains("after_pem_ok\n"),
            "post-PEM content must flow after the marker: {all:?}"
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "truncated PEM must emit exactly a redaction marker: {all:?}"
        );
    }

    /// P0 R3h: a PEM that never closes must leak nothing at finish() — the detection
    /// tail is context-only and is never emitted.
    #[test]
    fn pem_cap_unclosed_until_finish_leaks_zero_bytes() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let canary = "SECONDBODYCANARY1234567890";
        let mut all = String::new();
        all.push_str(&redactor.push("-----BEGIN PRIVATE KEY-----\n"));
        let line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVoxMjM0NTY3ODkwYWJjZGVm\n";
        let mut streamed = 0usize;
        while streamed < 70 * 1024 {
            all.push_str(&redactor.push(line));
            streamed += line.len();
        }
        all.push_str(&redactor.push(&format!("{canary}\n")));
        all.push_str(&redactor.push("moretailwithoutendmarker123456789"));
        all.push_str(&redactor.finish());
        assert!(!all.contains(canary), "canary leaked: {all:?}");
        assert!(
            !all.contains("moretailwithoutendmarker"),
            "unclosed tail leaked at finish: {all:?}"
        );
        assert!(!all.contains("QUJDREVGR0h"), "base64 body leaked: {all:?}");
        assert_eq!(
            all, "[REDACTED_SECRET]",
            "unterminated PEM stream must be exactly one marker: {all:?}"
        );
    }

    /// P0 R3g repro 1: `Bearer` + 100k spaces + token in ONE chunk overflows mid-token.
    /// The suspect drain must consume ALL raw bytes, emit exactly one marker, and the
    /// swallowing state machine must eat any continuation — zero raw token chars leak.
    #[test]
    fn overflow_single_chunk_spaced_bearer_token_never_leaks_tail() {
        let token = "abcdef1234567890";
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let chunk = format!("Bearer{}{}", " ".repeat(100_000), token);
        let mut all = redactor.push(&chunk);
        assert!(
            redactor.pending_len() <= MAX_PENDING_BYTES,
            "pending overgrew bound: {}",
            redactor.pending_len()
        );
        all.push_str(&redactor.push(" "));
        all.push_str(&redactor.finish());
        assert!(!all.contains(token), "raw token chars leaked: {all:?}");
        // No tail fragment of the token may survive either.
        for frag in ["abcdef", "1234567890", "cdef1234"] {
            assert!(!all.contains(frag), "token fragment {frag} leaked: {all:?}");
        }
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "suspect overflow must emit a redaction marker: {all:?}"
        );
    }

    /// P0 R3g repro 2: `Bearer ` + 100k token chars overflows mid-token, and the NEXT
    /// chunk is continuation material. The swallowing state machine must discard the
    /// continuation until whitespace — zero raw x/y bytes leak.
    #[test]
    fn overflow_token_continuation_is_swallowed_until_whitespace() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let chunk = format!("Bearer {}", "x".repeat(100_000));
        let mut all = redactor.push(&chunk);
        assert!(redactor.pending_len() <= MAX_PENDING_BYTES);
        all.push_str(&redactor.push("yyyy "));
        all.push_str(&redactor.finish());
        assert!(
            !all.contains("xxxx") && !all.contains("yyyy"),
            "raw token continuation leaked: {:?}",
            &all[..all.len().min(200)]
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "suspect overflow must emit a redaction marker"
        );
        // Triggered lines are atomic: the marker is the whole output until a line ending.
        assert_eq!(all, "[REDACTED_SECRET]", "unexpected stream shape: {all:?}");
    }

    /// P1 R3g: the post-drain memory bound is unconditional — even when a small benign
    /// prefix emits normally, the giant held-back tail must drain in the same push.
    #[test]
    fn post_drain_memory_bound_applies_even_after_normal_emission() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let out = redactor.push(&format!("safe {}", "a".repeat(100_000)));
        assert!(
            out.starts_with("safe "),
            "benign prefix must emit normally: {:?}",
            &out[..out.len().min(40)]
        );
        assert!(
            redactor.pending_len() <= MAX_PENDING_BYTES,
            "pending exceeds hard bound after emission: {}",
            redactor.pending_len()
        );
    }

    /// P0 R3f probe 1: `psk=[^\s&]+` accepts punctuation, so the trailing holdback must
    /// be non-whitespace — not a fixed alphabet. `psk=abc!` + `def` + ` ` must hold the
    /// punctuation-bearing fragment intact until the whitespace terminator arrives.
    #[test]
    fn streaming_redactor_psk_punctuation_never_prematurely_redacts_or_leaks() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let mut all = String::new();
        for chunk in ["psk=abc!", "def", " "] {
            let out = redactor.push(chunk);
            assert!(
                !out.contains("abc!") && !out.contains("def"),
                "raw psk fragment emitted for chunk {chunk:?}: {out:?}"
            );
            all.push_str(&out);
        }
        all.push_str(&redactor.finish());
        assert!(
            !all.contains("abc!") && !all.contains("psk="),
            "reassembled stream leaks psk material: {all:?}"
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "complete psk credential was not redacted: {all:?}"
        );
    }

    /// Transcript Bearer/Basic rules deliberately accept horizontal whitespace only.
    /// Vertical tab and NBSP do not form transcript credentials or cross logical lines.
    #[test]
    fn streaming_redactor_unicode_whitespace_is_not_horizontal_auth_whitespace() {
        let token = "abcdef1234567890";
        for introducer in ["Bearer\u{000b}", "Bearer\u{00a0}"] {
            let reg = RedactionRegistry::new();
            let input = format!("{introducer}{token} ");
            assert_eq!(reg.redact_text(&input), input);
        }
    }

    /// P0 R3f probe 3: interval-merged redaction. The registered secret CONTAINS a psk
    /// fragment; regex-first ordering would destroy the literal's context and leak
    /// `SECRETTOP!`. Both one-shot redact_text and the streaming path must merge the
    /// overlapping spans into a single redaction with zero leak.
    #[test]
    fn interval_merged_redaction_eliminates_order_hazard() {
        let reg = RedactionRegistry::new();
        reg.register_secret("SECRETTOP!psk=abc!");
        let text = "SECRETTOP!psk=abc!defghi ";
        let redacted = reg.redact_text(text);
        assert!(
            !redacted.contains("SECRETTOP"),
            "order hazard leaked the registered prefix: {redacted:?}"
        );
        assert!(
            !redacted.contains("defghi"),
            "psk tail leaked in one-shot redaction: {redacted:?}"
        );
        assert!(
            redacted.starts_with("[REDACTED_SECRET]"),
            "merged span must redact as one unit: {redacted:?}"
        );

        let mut redactor = StreamingRedactor::new(reg);
        let mut all = String::new();
        for chunk in ["SECRETTOP!psk=abc!defghi", " "] {
            let out = redactor.push(chunk);
            assert!(
                !out.contains("SECRETTOP"),
                "streaming leaked registered prefix: {out:?}"
            );
            all.push_str(&out);
        }
        all.push_str(&redactor.finish());
        assert!(
            !all.contains("SECRETTOP") && !all.contains("defghi"),
            "streaming reassembly leaks: {all:?}"
        );
        assert!(all.contains("[REDACTED_SECRET]"), "{all:?}");
    }

    /// P0 R3f probe 4: hard 64 KiB memory bound. A 1 MiB benign alphabetic flood must be
    /// emitted during push — never buffered whole — and endless post-Bearer whitespace
    /// compresses to a sentinel while the eventual token still redacts whole.
    #[test]
    fn streaming_redactor_pending_is_hard_bounded_without_leaking() {
        // Benign flood: emitted through the benign path, buffer stays bounded.
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg.clone());
        let flood = "a".repeat(1024 * 1024);
        let out = redactor.push(&flood);
        assert!(
            !out.is_empty(),
            "benign flood was buffered instead of emitted"
        );
        assert!(
            redactor.pending_len() <= MAX_PENDING_BYTES,
            "pending exceeds hard bound: {}",
            redactor.pending_len()
        );
        let mut all = out;
        all.push_str(&redactor.finish());
        assert_eq!(all, flood, "benign flood content must pass through exactly");

        // Endless post-Bearer whitespace: compresses to sentinel, token still redacts.
        let token = "abcdef1234567890";
        let mut redactor = StreamingRedactor::new(reg);
        let mut all = String::new();
        all.push_str(&redactor.push("Bearer"));
        all.push_str(&redactor.push(&" ".repeat(100_000)));
        assert!(
            redactor.pending_len() <= MAX_PENDING_BYTES,
            "whitespace flood overgrew pending: {}",
            redactor.pending_len()
        );
        all.push_str(&redactor.push(token));
        all.push_str(&redactor.push(" "));
        all.push_str(&redactor.finish());
        assert!(
            !all.contains(token),
            "token leaked across compressed whitespace: {all:?}"
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "post-sentinel token was not redacted: {all:?}"
        );
    }

    /// P0 R3e Bug A: redact-on-emit must never prematurely redact an incomplete token.
    /// `Bearer  abcdef123456` already satisfies the greedy `{12,}` regex before `7890`
    /// arrives — the old redact-in-place design burned the introducer context and leaked
    /// the `7890` remainder raw. The emit stream must be exactly `[REDACTED_SECRET] `,
    /// never `[REDACTED_SECRET]7890 `.
    #[test]
    fn streaming_redactor_never_prematurely_redacts_incomplete_trailing_token() {
        let token = "abcdef1234567890";
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let mut all = String::new();
        for chunk in ["Bearer  ", "abcdef123456", "7890", " "] {
            let out = redactor.push(chunk);
            assert!(
                !out.contains(token)
                    && !(chunk != " "
                        && !out.is_empty()
                        && token.contains(chunk)
                        && out.contains(chunk)),
                "raw token material emitted for chunk {chunk:?}: {out:?}"
            );
            all.push_str(&out);
        }
        all.push_str(&redactor.finish());
        assert!(
            !all.contains(token),
            "reassembled stream leaks token: {all:?}"
        );
        assert!(
            !all.contains("7890"),
            "premature redaction leaked the token remainder: {all:?}"
        );
        assert_eq!(
            all, "[REDACTED_SECRET] ",
            "complete bearer token must redact to exactly one marker, got: {all:?}"
        );
    }

    /// P0 R3e Bug B: unbounded whitespace between introducer and token. 65 spaces defeat
    /// the old 64-byte whitespace scan cap, emitting `Bearer` + spaces before the token
    /// arrived. The scan must cover ALL contiguous trailing whitespace.
    #[test]
    fn streaming_redactor_unbounded_whitespace_introducer_never_leaks() {
        let token = "abcdef1234567890";
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let mut all = String::new();
        let spaces = " ".repeat(65);
        for chunk in ["Bearer", spaces.as_str(), token, " "] {
            let out = redactor.push(chunk);
            assert!(!out.contains(token), "raw token emitted for chunk: {out:?}");
            all.push_str(&out);
            if !all.contains("[REDACTED_SECRET]") {
                assert!(
                    !all.contains("Bearer"),
                    "introducer emitted ahead of token across 65 spaces: {all:?}"
                );
            }
        }
        all.push_str(&redactor.finish());
        assert!(
            !all.contains(token),
            "reassembled stream leaks token: {all:?}"
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "65-space bearer token was not redacted: {all:?}"
        );
    }

    /// P0 R3d: `Bearer\s+` matches MULTIPLE whitespace characters, so the exact sequence
    /// push("Bearer ") -> push(" ") -> push("abcdef1234567890") -> push(" ") must leak
    /// ZERO raw token characters — and neither the introducer nor its whitespace may be
    /// emitted ahead of the token. Also covers tab-padded `"Bearer\t  "`.
    #[test]
    fn streaming_redactor_multi_whitespace_bearer_never_leaks_token() {
        let token = "abcdef1234567890";
        for chunks in [
            vec!["Bearer ", " ", token, " "],
            vec!["Bearer\t  ", token, " "],
            vec!["Bearer ", " ", "abcdef", "1234567890", " "],
        ] {
            let reg = RedactionRegistry::new();
            let mut redactor = StreamingRedactor::new(reg);
            let mut all = String::new();
            for chunk in &chunks {
                let emitted = redactor.push(chunk);
                assert!(
                    !emitted.contains(token),
                    "raw token leaked in chunk {chunk:?}: {emitted:?}"
                );
                // Before the full token has arrived, no part of the introducer context
                // may escape either — it is what the regex keys on.
                all.push_str(&emitted);
                if !all.contains(token) && !all.contains("[REDACTED_SECRET]") {
                    assert!(
                        !all.contains("Bearer") && !all.contains("bearer"),
                        "introducer emitted ahead of token for chunks {chunks:?}: {all:?}"
                    );
                }
            }
            all.push_str(&redactor.finish());
            assert!(
                !all.contains(token),
                "reassembled stream leaks raw token for chunks {chunks:?}: {all:?}"
            );
            assert!(
                all.contains("[REDACTED_SECRET]"),
                "multi-whitespace bearer token not redacted for chunks {chunks:?}: {all:?}"
            );
        }
    }

    /// P0-1 R3c: an exact trailing credential introducer must be held back whole, so the
    /// exact sequence push("Bearer ") -> push("abcdef1234567890") -> push(" ") leaks ZERO
    /// raw characters of the token. Before the fix, "B" (or the whole introducer) was
    /// emitted first, stripping the regex context so the token escaped raw.
    #[test]
    fn streaming_redactor_exact_trailing_bearer_introducer_never_leaks_token() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let token = "abcdef1234567890";

        let e1 = redactor.push("Bearer ");
        assert!(
            !token.chars().any(|c| e1.contains(c)) || e1.is_empty() || !e1.contains(token),
            "first push leaked token material: {e1:?}"
        );
        assert!(
            !e1.contains("Bearer"),
            "introducer must be held back whole, not emitted ahead of its token: {e1:?}"
        );
        let e2 = redactor.push(token);
        let e3 = redactor.push(" ");
        let e4 = redactor.finish();
        let mut all = String::new();
        for chunk in [&e1, &e2, &e3, &e4] {
            assert!(
                !chunk.contains(token),
                "raw token characters leaked in emitted chunk: {chunk:?}"
            );
            all.push_str(chunk);
        }
        assert!(
            !all.contains(token),
            "reassembled stream contains raw token: {all:?}"
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "bearer token was not redacted at all: {all:?}"
        );
    }

    #[test]
    fn streaming_redactor_exact_trailing_basic_introducer_never_leaks_token() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let token = "QZWFJRLPXVMC";

        let first = redactor.push("Basic ");
        assert!(
            !first.contains("Basic"),
            "basic introducer escaped ahead of its token: {first:?}"
        );
        let mut all = String::new();
        for chunk in [
            first,
            redactor.push(token),
            redactor.push(" "),
            redactor.finish(),
        ] {
            assert!(
                !chunk.contains(token),
                "uppercase basic token leaked in emitted chunk: {chunk:?}"
            );
            all.push_str(&chunk);
        }
        assert!(
            !all.contains(token),
            "reassembled stream leaks token: {all:?}"
        );
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "split basic credential was not redacted: {all:?}"
        );
    }

    /// P0-1 R3c: `<introducer><partial token>` split mid-token must keep the introducer
    /// inside the holdback window too, so completion redacts instead of leaking.
    #[test]
    fn streaming_redactor_introducer_plus_partial_token_holds_both() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg);
        let token = "abcdef1234567890";
        let mut all = String::new();
        // Split inside the token: "Bearer abcdef123" then "4567890 ".
        all.push_str(&redactor.push("Bearer abcdef123"));
        assert!(
            !all.contains("Bearer"),
            "introducer emitted ahead of partial token: {all:?}"
        );
        all.push_str(&redactor.push("4567890"));
        all.push_str(&redactor.push(" "));
        all.push_str(&redactor.finish());
        assert!(!all.contains(token), "raw token leaked: {all:?}");
        assert!(
            all.contains("[REDACTED_SECRET]"),
            "split bearer token was not redacted: {all:?}"
        );
    }

    /// P0-1 R3b: punctuation-bearing secrets must never leak — single push, and split at
    /// the punctuation boundary itself.
    #[test]
    fn streaming_redactor_never_leaks_punctuation_secret_split_at_boundary() {
        let reg = RedactionRegistry::new();
        let secret = "abc!def";
        reg.register_secret(secret);

        // Single push.
        let out = streamed_output(&reg, &format!("token is {secret} ok"), 1024);
        assert!(!out.contains(secret), "single push leaked: {out}");
        assert!(out.contains("[REDACTED_SECRET]"));

        // Split exactly at the punctuation boundary — the historical leak shape.
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut out = String::new();
        for chunk in ["token is abc!", "def ok"] {
            out.push_str(&redactor.push(chunk));
        }
        out.push_str(&redactor.finish());
        assert!(!out.contains("abc!"), "first half leaked: {out}");
        assert!(!out.contains(secret), "whole secret leaked: {out}");

        // One byte at a time.
        let out = streamed_output(&reg, &format!("x{secret}y"), 1);
        assert!(!out.contains(secret), "1-byte streaming leaked: {out}");
    }

    /// P0-1 R3b: Unicode/Thai secrets ending in ASCII bytes must never leak.
    #[test]
    fn streaming_redactor_never_leaks_unicode_secret() {
        let reg = RedactionRegistry::new();
        let secret = "รหัส!abc123";
        reg.register_secret(secret);
        for size in [1, 2, 3, 5, 64] {
            // Chunk by characters (not bytes) — streaming deltas never split a UTF-8
            // scalar, but they absolutely split multi-byte characters across deltas.
            let input = format!("key={secret}!");
            let mut redactor = StreamingRedactor::new(reg.clone());
            let mut out = String::new();
            let chars: Vec<char> = input.chars().collect();
            for piece in chars.chunks(size) {
                let chunk: String = piece.iter().collect();
                let emitted = redactor.push(&chunk);
                assert!(
                    !emitted.contains(secret),
                    "mid-stream unicode leak: {emitted}"
                );
                out.push_str(&emitted);
            }
            out.push_str(&redactor.finish());
            assert!(
                !out.contains(secret),
                "unicode secret leaked at chunk {size}: {out}"
            );
            assert!(
                out.contains("[REDACTED_SECRET]"),
                "redaction marker missing at chunk {size}: {out}"
            );
        }
    }

    #[test]
    fn pem_below_cap_unterminated_and_mismatched_end_fail_closed_one_shot() {
        let reg = RedactionRegistry::new();
        for pem in [
            "-----BEGIN PRIVATE KEY-----
SECRETKEYMATERIAL123456
",
            "-----BEGIN PRIVATE KEY-----
SECRETKEYMATERIAL123456
-----END BOGUS-----
",
            "-----BEGIN PRIVATE KEY-----
SECRETKEYMATERIAL123456
-----END RSA PRIVATE KEY-----
",
        ] {
            let redacted = reg.redact_text(pem);
            assert!(
                !redacted.contains("SECRETKEYMATERIAL123456"),
                "malformed PEM body survived one-shot redaction: {redacted:?}"
            );
            assert!(
                redacted.contains("[REDACTED_SECRET]"),
                "malformed PEM was not redacted one-shot: {redacted:?}"
            );
        }
    }

    #[test]
    fn pem_below_cap_unterminated_and_mismatched_end_fail_closed_streaming() {
        for pem in [
            "-----BEGIN PRIVATE KEY-----
SECRETKEYMATERIAL123456
",
            "-----BEGIN PRIVATE KEY-----
SECRETKEYMATERIAL123456
-----END BOGUS-----
",
            "-----BEGIN PRIVATE KEY-----
SECRETKEYMATERIAL123456
-----END RSA PRIVATE KEY-----
",
        ] {
            let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
            let mut all = String::new();
            for line in pem.split_inclusive('\n') {
                let out = redactor.push(line);
                assert!(
                    !out.contains("SECRETKEYMATERIAL123456"),
                    "PEM body emitted mid-stream: {out:?}"
                );
                all.push_str(&out);
            }
            all.push_str(&redactor.finish());
            assert!(
                !all.contains("SECRETKEYMATERIAL123456"),
                "reassembled stream leaks malformed PEM body: {all:?}"
            );
            assert!(
                all.contains("[REDACTED_SECRET]"),
                "malformed PEM stream missing redaction marker: {all:?}"
            );
        }
    }

    /// P0-1 R3b: a PEM private key streamed line by line must never emit a single raw
    /// byte of the key material — neither the header fragments, nor base64 body lines,
    /// nor the END marker — in any chunk or finish().
    #[test]
    fn streaming_redactor_never_leaks_multiline_pem_line_by_line() {
        let pem = "-----BEGIN PRIVATE KEY-----\nMIIBvQIBADANBgkqhkiG9w0BAQEFAASC+Ab0\nmorebase64materialhere1234567890==\n-----END PRIVATE KEY-----\n";
        let body_lines: Vec<&str> = pem.split('\n').collect();
        for chunking in ["line", "byte"] {
            let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
            let mut emitted: Vec<String> = Vec::new();
            if chunking == "line" {
                for line in &body_lines {
                    let chunk = format!("{line}\n");
                    let out = redactor.push(&chunk);
                    assert!(
                        !out.contains("MIIB") && !out.contains("PRIVATE KEY"),
                        "raw PEM material emitted mid-stream: {out:?}"
                    );
                    emitted.push(out);
                }
            } else {
                for b in pem.as_bytes() {
                    let arr = [*b];
                    let chunk = std::str::from_utf8(&arr).unwrap().to_string();
                    let out = redactor.push(&chunk);
                    assert!(
                        !out.contains("MIIB") && !out.contains("PRIVATE KEY"),
                        "raw PEM material emitted byte-wise: {out:?}"
                    );
                    emitted.push(out);
                }
            }
            let fin = redactor.finish();
            assert!(
                !fin.contains("MIIB") && !fin.contains("PRIVATE KEY"),
                "raw PEM material in finish(): {fin:?}"
            );
            emitted.push(fin);
            let assembled: String = emitted.concat();
            assert!(
                !assembled.contains("MIIBvQIBADANBgkqhkiG9w0BAQEFAASC+Ab0"),
                "reassembled stream leaks the key body"
            );
            assert!(
                assembled.contains("[REDACTED_SECRET]"),
                "complete PEM must be redacted, got: {assembled:?}"
            );
        }
    }

    #[test]
    fn capped_pem_ignores_bogus_end_marker_and_handles_long_private_key_label() {
        let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
        let mut out = String::new();
        let long_prefix = "A".repeat(140);
        let long_label = format!("{long_prefix} PRIVATE KEY");
        out.push_str(&redactor.push(&format!("-----BEGIN {long_label}-----\n")));
        let line = "MIIBvQIBADANBgkqhkiG9w0BAQEFAASC+Ab0MIIBvQIBADANBgkqhkiG9w0BAQEF\n";
        for _ in 0..1200 {
            out.push_str(&redactor.push(line));
        }
        // Bogus non-PRIVATE-KEY END marker must NOT release swallowing_pem.
        out.push_str(&redactor.push("-----END BOGUS-----\n"));
        out.push_str(&redactor.push("REMAINING_SECRET_CANARY_987654321\n"));
        // The matching long PRIVATE KEY closing marker split across chunks MUST release cleanly.
        out.push_str(&redactor.push(&format!("-----END {long_prefix}")));
        out.push_str(&redactor.push(" PRIVATE KEY-----\nafter_long_pem_ok\n"));
        out.push_str(&redactor.finish());

        assert!(
            !out.contains("REMAINING_SECRET_CANARY_987654321"),
            "bogus END marker leaked remaining PEM body: {out:?}"
        );
        assert!(
            out.contains("after_long_pem_ok\n"),
            "long valid PRIVATE KEY END marker failed to resume cleanly: {out:?}"
        );
    }

    #[test]
    fn capped_pem_mismatched_private_key_end_does_not_release_swallowing() {
        let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
        let mut out = String::new();
        out.push_str(&redactor.push("-----BEGIN PRIVATE KEY-----\n"));
        let line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVoxMjM0NTY3ODkwYWJjZGVm\n";
        for _ in 0..1200 {
            out.push_str(&redactor.push(line));
        }
        out.push_str(&redactor.push("-----END RSA PRIVATE KEY-----\n"));
        out.push_str(&redactor.push("POST_MISMATCH_SECRET_CANARY1234567890\n"));
        out.push_str(&redactor.push("-----END PRIVATE KEY-----\nafter_exact_match\n"));
        out.push_str(&redactor.finish());
        assert!(
            !out.contains("POST_MISMATCH_SECRET_CANARY1234567890"),
            "mismatched END released the capped PEM block: {out:?}"
        );
        assert!(
            out.contains("after_exact_match\n"),
            "exact matching END must release subsequent text: {out:?}"
        );
    }

    #[test]
    fn non_private_key_pem_blocks_are_not_held_open() {
        for pem in [
            "-----BEGIN CERTIFICATE-----\ncertificate-text\n-----END CERTIFICATE-----\n",
            "-----BEGIN PUBLIC KEY-----\npublic-key-text\n-----END PUBLIC KEY-----\n",
        ] {
            let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
            let mut streamed = String::new();
            for chunk in pem.as_bytes().chunks(7) {
                streamed.push_str(&redactor.push(std::str::from_utf8(chunk).unwrap()));
            }
            assert_eq!(
                streamed, pem,
                "non-private-key block must stream without waiting for finish"
            );
            assert_eq!(redactor.finish(), "");
        }
    }

    #[test]
    fn pem_overflow_after_held_prefix_requires_exact_end_marker() {
        let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
        let mut out = String::new();
        out.push_str(&redactor.push(&"x".repeat(1024)));
        out.push_str(&redactor.push("-----BEGIN PRIVATE KEY-----\n"));
        let body_line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVoxMjM0NTY3ODkwYWJjZGVm\n";
        let mut body_len = 0;
        while body_len < 66 * 1024 {
            out.push_str(&redactor.push(body_line));
            body_len += body_line.len();
        }
        out.push_str(&redactor.push("POST_OVERFLOW_SECRET_CANARY1234567890\n"));
        out.push_str(&redactor.push("-----END PRIVATE KEY-----\nafter_overflow_exact_end\n"));
        out.push_str(&redactor.finish());
        assert!(
            !out.contains("POST_OVERFLOW_SECRET_CANARY1234567890"),
            "overflow PEM swallow released the canary: {out:?}"
        );
        assert!(
            !out.contains("QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVoxMjM0NTY3ODkwYWJjZGVm"),
            "overflow PEM swallow released raw body lines"
        );
        assert!(
            out.contains("after_overflow_exact_end\n"),
            "exact END marker must release subsequent text: {out:?}"
        );
    }

    #[test]
    fn credential_line_cap_never_preempts_unclosed_pem() {
        let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
        let mut out = String::new();
        out.push_str(&redactor.push("-----BEGIN PRIVATE KEY-----\n"));
        let body = format!("basic{}", "A".repeat(9_000));
        out.push_str(&redactor.push(&body));
        out.push_str(&redactor.push("\nAFTER_PEM_SECRET_CANARY1234567890\n"));
        out.push_str(&redactor.finish());
        assert!(
            !out.contains("AFTER_PEM_SECRET_CANARY1234567890"),
            "credential line cap released subsequent PEM material: {out:?}"
        );
        assert!(out.contains("[REDACTED_SECRET]"));
    }

    #[test]
    fn word_bounded_triggers_progress_lines_and_line_cap_preserve_text() {
        let reg = RedactionRegistry::new();
        let prose = format!("Basically this is ordinary prose {} ", "x".repeat(300));
        let mut redactor = StreamingRedactor::new(reg.clone());
        let first = redactor.push(&prose);
        assert!(
            !first.is_empty(),
            "Basically prose must emit progressively before newline"
        );
        let mut streamed = first;
        streamed.push_str(&redactor.push("\n"));
        streamed.push_str(&redactor.finish());
        assert_eq!(streamed, format!("{prose}\n"));

        let mut progress_input = String::new();
        for pct in 0..40 {
            progress_input.push_str(&format!("basic progress {pct:03}%\r"));
        }
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut progress_out = String::new();
        for chunk in progress_input.as_bytes().chunks(64) {
            progress_out.push_str(&redactor.push(std::str::from_utf8(chunk).unwrap()));
        }
        assert_eq!(
            progress_out, progress_input,
            "lone carriage returns must flush every progress line before finish"
        );
        assert!(redactor.finish().is_empty());

        for chunk in [1usize, 7, usize::MAX] {
            for target_len in [8192usize, 8193, 8260] {
                let fixed = "{\"note\":\"authorization approved\",\"pad\":\"";
                let suffix = "\"}";
                let pad = target_len - fixed.len() - suffix.len();
                let line = format!("{fixed}{}{suffix}", "x".repeat(pad));
                assert_eq!(line.len(), target_len);
                let out = streamed_output(&reg, &line, chunk);
                assert_eq!(
                    out, line,
                    "line length {target_len} at chunk {chunk} destroyed ordinary JSON"
                );
            }
        }
    }

    #[test]
    fn capped_nested_private_key_begin_never_releases_stream() {
        for (nested_label, nested_before_cap) in [
            ("PRIVATE KEY", true),
            ("PRIVATE KEY", false),
            ("RSA PRIVATE KEY", true),
            ("RSA PRIVATE KEY", false),
        ] {
            let reg = RedactionRegistry::new();
            let mut redactor = StreamingRedactor::new(reg);
            let mut out = String::new();
            out.push_str(&redactor.push("-----BEGIN PRIVATE KEY-----\r\n"));
            let nested = format!("-----BEGIN {nested_label}-----");
            if nested_before_cap {
                let split = nested.len() / 2;
                out.push_str(&redactor.push(&nested[..split]));
                out.push_str(&redactor.push(&nested[split..]));
                out.push_str(&redactor.push("\r\n"));
            }
            let line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVoxMjM0NTY3ODkwYWJjZGVm\r\n";
            let mut streamed = 0usize;
            while streamed < 70 * 1024 {
                out.push_str(&redactor.push(line));
                streamed += line.len();
            }
            if !nested_before_cap {
                let split = nested.len() / 2;
                out.push_str(&redactor.push(&nested[..split]));
                out.push_str(&redactor.push(&nested[split..]));
                out.push_str(&redactor.push("\r\n"));
            }
            out.push_str(&redactor.push("-----END PRIVATE KEY-----\r\n"));
            out.push_str(&redactor.push("AFTER_NESTED_CANARY1234567890\r\n"));
            out.push_str(&redactor.finish());
            assert_eq!(
                out, "[REDACTED_SECRET]",
                "nested {nested_label} before_cap={nested_before_cap} released the stream: {out:?}"
            );
        }
    }

    #[test]
    fn pem_incomplete_body_retention_is_bounded_and_long_nested_begin_fails_closed() {
        let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
        let mut out = redactor.push("-----BEGIN PRIVATE KEY-----\n");
        let nested = format!("-----BEGIN {} PRIVATE KEY-----\n", "A".repeat(600));
        for chunk in nested.as_bytes().chunks(97) {
            out.push_str(&redactor.push(std::str::from_utf8(chunk).unwrap()));
            assert!(
                redactor.pending_len() <= 512,
                "PEM recognition retained more than its bounded tail: {}",
                redactor.pending_len()
            );
        }
        out.push_str(&redactor.push("AFTER_NESTED_CANARY1234567890\n"));
        out.push_str(&redactor.finish());
        assert_eq!(out, "[REDACTED_SECRET]");
        assert!(!out.contains("AFTER_NESTED_CANARY1234567890"));
    }

    #[test]
    fn benign_overflow_retains_long_url_encoded_registered_literal_prefix() {
        let reg = RedactionRegistry::new();
        let secret = "+".repeat(16_384);
        reg.register_secret(&secret);
        let encoded = url_encode_minimal(&secret);
        assert!(encoded.len() > 32 * 1024);
        let prefix_len = 48_000;
        let first = format!("{}{}", "x".repeat(20_000), &encoded[..prefix_len]);
        let mut redactor = StreamingRedactor::new(reg);
        let mut out = redactor.push(&first);
        assert!(
            !out.contains("%2B"),
            "benign overflow emitted a proper prefix of the encoded literal: {:?}",
            &out[..out.len().min(200)]
        );
        out.push_str(&redactor.push(&encoded[prefix_len..]));
        out.push_str(&redactor.push(" "));
        out.push_str(&redactor.finish());
        assert!(
            !out.contains("%2B"),
            "encoded registered literal leaked after overflow: {out:?}"
        );
        assert!(out.contains("[REDACTED_SECRET]"), "{out:?}");
    }

    fn streamed_with_split(
        reg: &RedactionRegistry,
        input: &str,
        first: usize,
        second: usize,
    ) -> String {
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut out = redactor.push(&input[..first]);
        out.push_str(&redactor.push(&input[first..first + second]));
        out.push_str(&redactor.push(&input[first + second..]));
        out.push_str(&redactor.finish());
        out
    }

    #[test]
    fn reviewer_repros_have_exact_independent_golden_outputs() {
        let reg = RedactionRegistry::new();
        let cases = [
            ("basic password\n", "[REDACTED_SECRET]\n"),
            ("basic password\r\n", "[REDACTED_SECRET]\r\n"),
            ("basic Authorization\nsuffix", "[REDACTED_SECRET]\nsuffix"),
            ("Bearer authorization\n", "[REDACTED_SECRET]\n"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                reg.redact_text(input),
                expected,
                "reference mismatch for {input:?}"
            );
            assert_eq!(
                streamed_output(&reg, input, 1),
                expected,
                "1-byte streaming mismatch for {input:?}"
            );
            assert_eq!(
                streamed_output(&reg, input, usize::MAX),
                expected,
                "whole streaming mismatch for {input:?}"
            );
        }
    }

    #[test]
    fn pem_embedded_end_and_uncapped_nested_have_exact_golden_outputs() {
        let reg = RedactionRegistry::new();
        let embedded = "-----BEGIN PRIVATE KEY-----\nabc-----END PRIVATE KEY-----\nbody\n-----END PRIVATE KEY-----\nafter\n";
        assert_eq!(reg.redact_text(embedded), "[REDACTED_SECRET]\nafter\n");
        assert_eq!(
            streamed_output(&reg, embedded, 1),
            "[REDACTED_SECRET]\nafter\n"
        );
        let nested = "-----BEGIN PRIVATE KEY-----\nabc\n-----BEGIN RSA PRIVATE KEY-----\nxyz\n-----END RSA PRIVATE KEY-----\nafter\n";
        assert_eq!(reg.redact_text(nested), "[REDACTED_SECRET]");
        assert_eq!(streamed_output(&reg, nested, 1), "[REDACTED_SECRET]");
    }

    #[test]
    fn multiline_literal_endings_and_boundaries_have_exact_golden_outputs() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abcxyz\n");
        assert_eq!(reg.redact_text("abcxyz\n"), "[REDACTED_SECRET]");
        assert_eq!(streamed_output(&reg, "abcxyz\n", 1), "[REDACTED_SECRET]");
        let adjacent = "abcxyz\nBearer qzwfjrlpxvmc";
        assert_eq!(reg.redact_text(adjacent), "[REDACTED_SECRET]");
        assert_eq!(streamed_output(&reg, adjacent, 1), "[REDACTED_SECRET]");
    }

    #[test]
    fn overlong_builtin_trigger_line_has_exact_fail_closed_output() {
        let reg = RedactionRegistry::new();
        let input = format!(
            "sk-{}\nAuthorization: Bearer abcdef123456\n",
            "A".repeat(66_000)
        );
        assert_eq!(
            reg.redact_text(&input),
            "[REDACTED_SECRET]\nAuthorization: [REDACTED_SECRET]\n"
        );
        for chunk in [1usize, 1024, 8192, usize::MAX] {
            assert_eq!(streamed_output(&reg, &input, chunk), "[REDACTED_SECRET]");
        }
    }

    #[test]
    fn all_one_and_two_byte_splits_match_reference_for_short_reviewer_cases() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abcxyz\n");
        let pem = "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\ntail";
        let cases = [
            "basic password\nsuffix",
            "basic Authorization\nsuffix",
            "Bearer authorization\n",
            "Authorization: Bearer qzwfjrlpxvmc suffix",
            "abcxyz\nBearer qzwfjrlpxvmc",
            pem,
        ];
        for input in cases {
            let expected = reg.redact_text(input);
            for first in 0..input.len() {
                for second in 1..=(input.len() - first) {
                    assert_eq!(
                        streamed_with_split(&reg, input, first, second),
                        expected,
                        "split ({first},{second}) mismatch for {input:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn linear_literal_automaton_matches_naive_overlapping_union_oracle() {
        fn merged(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
            spans.sort_unstable();
            let mut out: Vec<(usize, usize)> = Vec::new();
            for (start, end) in spans {
                if let Some(last) = out.last_mut() {
                    if start <= last.1 {
                        last.1 = last.1.max(end);
                        continue;
                    }
                }
                out.push((start, end));
            }
            out
        }
        let alphabet = *b"abc";
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..200u64 {
            let patterns = (0..4)
                .map(|_| {
                    let len = 2 + (random() as usize % 5);
                    (0..len)
                        .map(|_| alphabet[random() as usize % alphabet.len()] as char)
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            let input = (0..32)
                .map(|_| alphabet[random() as usize % alphabet.len()] as char)
                .collect::<String>();
            let pattern_refs = patterns.iter().map(String::as_str).collect::<Vec<_>>();
            let actual = merged(longest_registered_literal_spans(&input, &pattern_refs));
            let mut naive = Vec::new();
            for pattern in &patterns {
                for start in 0..=input.len().saturating_sub(pattern.len()) {
                    if input[start..].starts_with(pattern) {
                        naive.push((start, start + pattern.len()));
                    }
                }
            }
            assert_eq!(
                actual,
                merged(naive),
                "automaton union mismatch in case {case}: input={input:?} patterns={patterns:?}"
            );
        }
    }

    #[test]
    fn overlapping_registered_literals_preserve_the_exact_union_in_one_pass() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abcdef");
        reg.register_secret("cdefab");
        assert_eq!(reg.redact_text("abcdefab"), "[REDACTED_SECRET]");
        assert_eq!(reg.redact_text("zzabcdefab"), "zz[REDACTED_SECRET]");
    }

    #[test]
    fn literal_automaton_proper_prefix_state_matches_naive_oracle() {
        let alphabet = *b"abc";
        let mut seed = 0x8421_7249_31ab_cdefu64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _case in 0..200u64 {
            let patterns = (0..4)
                .map(|_| {
                    let len = 2 + (random() as usize % 6);
                    (0..len)
                        .map(|_| alphabet[random() as usize % alphabet.len()] as char)
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            let input = (0..40)
                .map(|_| alphabet[random() as usize % alphabet.len()] as char)
                .collect::<String>();
            let refs = patterns.iter().map(String::as_str).collect::<Vec<_>>();
            let machine = LiteralAutomaton::build(&refs, 0);
            let mut state = 0usize;
            for &byte in input.as_bytes() {
                state = machine.scan_byte(state, byte);
            }
            let expected = patterns
                .iter()
                .map(|pattern| proper_prefix_suffix_len(input.as_bytes(), pattern.as_bytes()))
                .max()
                .unwrap_or(0);
            assert_eq!(
                machine.proper_prefix_len(state),
                expected,
                "proper-prefix state mismatch for patterns {patterns:?}, input {input:?}"
            );
        }
    }

    #[test]
    fn overlapping_multiline_literals_scan_100k_in_one_pass() {
        let reg = RedactionRegistry::new();
        reg.register_secret("alpha\nbeta");
        reg.register_secret("beta\ngamma");
        let unit = "alpha\nbeta\ngamma\n";
        let input = unit.repeat((100 * 1024 / unit.len()) + 1);
        assert!(input.len() >= 100 * 1024);
        redaction_work::reset();
        let redacted = reg.redact_text(&input);
        let work = redaction_work::snapshot();
        assert!(
            !redacted.contains("alpha\nbeta"),
            "first overlapping literal survived"
        );
        assert!(
            !redacted.contains("beta\ngamma"),
            "second overlapping literal survived"
        );
        assert!(redacted.contains("[REDACTED_SECRET]"));
        assert!(
            work.reference_scan_bytes >= input.len()
                && work.reference_scan_bytes <= input.len() * 20,
            "reference redaction scan passes were not linear: {work:?} for {} bytes",
            input.len()
        );
        assert!(
            work.automaton_steps <= input.len() * 2,
            "automaton work was not linear in the input length: {work:?} for {} bytes",
            input.len()
        );
    }

    fn random_chunked_output(reg: &RedactionRegistry, input: &str, seed: u64) -> String {
        let mut state = seed.max(1);
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let boundaries: Vec<usize> = input
            .char_indices()
            .map(|(idx, _)| idx)
            .chain(std::iter::once(input.len()))
            .collect();
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut out = String::new();
        let mut pos = 0usize;
        while pos + 1 < boundaries.len() {
            let step = 1 + (random() as usize % 13);
            let next = (pos + step).min(boundaries.len() - 1);
            out.push_str(&redactor.push(&input[boundaries[pos]..boundaries[next]]));
            pos = next;
        }
        out.push_str(&redactor.finish());
        out
    }

    #[test]
    fn randomized_chunking_matches_one_shot_for_vectors_and_mixed_lines() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!(
            "../../../docs/testing/playbook-secret-guard-vectors.json"
        ))
        .expect("shared secret guard vectors must parse");
        let reg = RedactionRegistry::new();
        reg.register_secret("multiline\nregistered-secret-value");
        for polarity in ["positive", "negative"] {
            for value in vectors["transcript_redaction"][polarity]
                .as_array()
                .expect("transcript vectors")
            {
                let input = value.as_str().unwrap();
                let expected = reg.redact_text(input);
                for seed in 1..=200u64 {
                    assert_eq!(
                        random_chunked_output(&reg, input, seed),
                        expected,
                        "random chunking seed {seed} mismatch for {input:?}"
                    );
                }
            }
        }
        let pem = "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\ntail";
        let multiline_literal = "prefix multiline\nregistered-secret-value suffix";
        let cases = [
            "basic password\nsuffix",
            "basic Authorization\nsuffix",
            "Bearer abcdefgh\rnote: tail",
            "Authorization: \rBearer qzwfjrlpxvmc suffix",
            "note: Bearer qzwfjrlpxvmc\rAuthorization: Bearer abcdef1234\rplain",
            pem,
            "pre-----BEGIN PRIVATE KEY-----\nbody\n-----END PRIVATE KEY-----\npost",
            "-----BEGIN PRIVATE KEY-----\na\n-----END PRIVATE KEY-----\nmiddle\n-----BEGIN RSA PRIVATE KEY-----\nb\n-----END RSA PRIVATE KEY-----\nend",
            "-----BEGIN PRIVATE KEY-----\r\nabc\r\n-----END PRIVATE KEY-----\r\ntail",
            "-----BEGIN CERTIFICATE-----\nnot secret\n-----END CERTIFICATE-----\n",
            multiline_literal,
        ];
        for input in cases {
            let expected = reg.redact_text(input);
            for seed in 1..=200u64 {
                assert_eq!(
                    random_chunked_output(&reg, input, seed + 10_000),
                    expected,
                    "random chunking seed {seed} mismatch for {input:?}"
                );
            }
        }
    }

    #[test]
    fn reviewer_cap_repros_are_permanently_fail_closed_at_all_chunk_sizes() {
        let pem_input = format!(
            "-----BEGIN {}PRIVATE KEY-----\nPEM_BODY_CANARY1234567890\nmore body\n",
            "A".repeat(70_000)
        );
        for chunk in [1usize, 1024, 8192, usize::MAX] {
            let reg = RedactionRegistry::new();
            let streamed = streamed_output(&reg, &pem_input, chunk);
            assert_eq!(streamed, "[REDACTED_SECRET]", "PEM chunk {chunk}");
            assert!(!streamed.contains("PEM_BODY_CANARY1234567890"));
        }

        let reg = RedactionRegistry::new();
        reg.register_secret("alpha\nTAILSECRET123456");
        let input = format!(
            "Bearer {}alpha\nTAILSECRET123456\nafter\n",
            "x".repeat(70_000)
        );
        for chunk in [1usize, 1024, 8192, usize::MAX] {
            let streamed = streamed_output(&reg, &input, chunk);
            assert_eq!(streamed, "[REDACTED_SECRET]", "literal chunk {chunk}");
            assert!(!streamed.contains("TAILSECRET123456"));
            assert!(!streamed.contains("after"));
        }
    }

    fn nested_pem_input(nested_line: String) -> String {
        format!(
            "-----BEGIN OUTER PRIVATE KEY-----\nbody\n{nested_line}\n-----END OUTER PRIVATE KEY-----\nAFTER_OUTER_SECRET_CANARY1234567890\n"
        )
    }

    #[test]
    fn nested_pem_begin_recognition_is_chunk_independent_at_all_reviewer_chunk_sizes() {
        let label = "A".repeat(600);
        let cases = [
            (
                "trailing junk after completion",
                nested_pem_input(format!("-----BEGIN {label} PRIVATE KEY-----x")),
            ),
            (
                "invalid candidate before valid candidate",
                nested_pem_input(format!("-----BEGIN x-----BEGIN {label} PRIVATE KEY-----")),
            ),
        ];
        for (name, input) in cases {
            let reg = RedactionRegistry::new();
            let expected = reg.redact_text(&input);
            for chunk in [1usize, 2, 3, 7, 31, 97, 1024, usize::MAX] {
                let streamed = streamed_output(&reg, &input, chunk);
                assert_eq!(streamed, expected, "{name} chunk {chunk}");
                assert!(
                    !streamed.contains("AFTER_OUTER_SECRET_CANARY1234567890"),
                    "{name} chunk {chunk} released post-END canary"
                );
            }
        }
    }

    #[test]
    fn nested_pem_begin_random_chunkings_match_reference() {
        let label = "A".repeat(600);
        let inputs = [
            nested_pem_input(format!("-----BEGIN {label} PRIVATE KEY-----x")),
            nested_pem_input(format!("-----BEGIN x-----BEGIN {label} PRIVATE KEY-----")),
            nested_pem_input("-----BEGIN PRIVATE KEY-----".to_string()),
            nested_pem_input(format!("junk prefix -----BEGIN {label} PRIVATE KEY-----")),
            nested_pem_input(format!(
                "-----BEGIN x-----BEGIN y-----BEGIN {label} PRIVATE KEY-----zz"
            )),
            nested_pem_input(format!("-----BEGIN {label} PRIVATE KEY-----x")).replace('\n', "\r\n"),
        ];
        let reg = RedactionRegistry::new();
        for input in inputs {
            let expected = reg.redact_text(&input);
            for seed in 1..=100u64 {
                let streamed = random_chunked_output(&reg, &input, seed + 30_000);
                assert_eq!(streamed, expected, "nested PEM seed {seed}");
                assert!(
                    !streamed.contains("AFTER_OUTER_SECRET_CANARY1234567890"),
                    "nested PEM seed {seed} released post-END canary"
                );
            }
        }
    }

    #[test]
    fn sequential_pem_blocks_match_reference_at_every_byte_split() {
        let input = "-----BEGIN A PRIVATE KEY-----\nx\n-----END A PRIVATE KEY-----\n-----BEGIN B PRIVATE KEY-----\nz\n-----END B PRIVATE KEY-----\ntail\n";
        let reg = RedactionRegistry::new();
        let expected = reg.redact_text(input);
        for split in 0..=input.len() {
            let mut redactor = StreamingRedactor::new(reg.clone());
            let mut out = redactor.push(&input[..split]);
            out.push_str(&redactor.push(&input[split..]));
            out.push_str(&redactor.finish());
            assert_eq!(out, expected, "sequential PEM split {split}");
        }
    }

    #[test]
    fn overlapping_multiline_literals_do_not_emit_prefixes_before_overlap_completes() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abcde\nX");
        reg.register_secret("X\nbbbbb");
        let input = "abcde\nX\nbbbbb\ntail\n";
        let expected = reg.redact_text(input);
        assert_eq!(expected, "[REDACTED_SECRET]\ntail\n");
        for chunk in [1usize, 2, 3, usize::MAX] {
            assert_eq!(
                streamed_output(&reg, input, chunk),
                expected,
                "overlap chunk {chunk}"
            );
        }
    }

    #[test]
    fn nonword_trigger_candidate_without_boundary_is_progressive_and_linear() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abcxyz\n");
        let x_len = 100_000usize;
        let input = format!("abcxyz\nbearer{}", "x".repeat(x_len));
        let expected = reg.redact_text(&input);
        let mut redactor = StreamingRedactor::new(reg);
        let mut out = String::new();
        let mut emitted_before_finish = 0usize;
        let measure_start = input.len() - x_len;
        let midpoint = measure_start + x_len / 2;
        let mut first_half_work = None;
        for (pos, byte) in input.as_bytes().iter().enumerate() {
            if pos == measure_start {
                redaction_work::reset();
            }
            let piece = redactor.push(std::str::from_utf8(&[*byte]).expect("ascii"));
            emitted_before_finish += piece.len();
            out.push_str(&piece);
            if pos + 1 == midpoint {
                first_half_work = Some(redaction_work::snapshot());
            }
        }
        let total_work = redaction_work::snapshot();
        let first_half_work = first_half_work.expect("measurement midpoint");
        let second_half_work = total_work.since(first_half_work);
        out.push_str(&redactor.finish());
        assert_eq!(out, expected);
        assert!(
            emitted_before_finish > 90_000,
            "bearerxxxx was held instead of emitted progressively: {emitted_before_finish}"
        );
        assert!(first_half_work.total() > 0);
        assert!(
            second_half_work.total() * 2 <= first_half_work.total() * 3,
            "per-byte work grew along the input: first {first_half_work:?}, second {second_half_work:?}"
        );
    }

    #[test]
    fn unicode_trigger_boundaries_match_reference_without_cap() {
        fn streamed_chars(reg: &RedactionRegistry, input: &str, chunk_chars: usize) -> String {
            let chars = input.chars().collect::<Vec<_>>();
            let mut redactor = StreamingRedactor::new(reg.clone());
            let mut out = String::new();
            if chunk_chars == usize::MAX {
                out.push_str(&redactor.push(input));
            } else {
                for chunk in chars.chunks(chunk_chars) {
                    let piece = chunk.iter().collect::<String>();
                    out.push_str(&redactor.push(&piece));
                }
            }
            out.push_str(&redactor.finish());
            out
        }

        for word in ["beareré", "ébearer"] {
            let input = format!("{word} {}\npost\n", "x".repeat(66_000));
            let reg = RedactionRegistry::new();
            let expected = reg.redact_text(&input);
            assert!(!expected.contains("[REDACTED_SECRET]"), "{word} reference");
            for chunk in [1usize, 2, 7, 1000, 1024, usize::MAX] {
                let actual = streamed_chars(&reg, &input, chunk);
                assert_eq!(actual, expected, "{word} char chunk {chunk}");
                assert!(
                    !actual.contains("[REDACTED_SECRET]"),
                    "{word} char chunk {chunk} entered the permanent cap"
                );
            }
        }
    }

    #[test]
    fn nonprivate_pem_begin_does_not_make_backlog_boundary_scans_quadratic() {
        for (backlog_bytes, bearer_bytes) in [(20_000usize, 2_000usize), (64_000, 16_000)] {
            let reg = RedactionRegistry::new();
            let mut prefix = String::new();
            while prefix.len() < backlog_bytes {
                prefix.push_str("safe backlog line\n");
            }
            prefix.push_str("Bearer abcdef123456");
            let input = format!("{}{}", prefix, "x".repeat(bearer_bytes));
            let expected = reg.redact_text(&format!(
                "-----BEGIN CERTIFICATE-----\nnot a private key\n{input}"
            ));
            let mut redactor = StreamingRedactor::new(reg);
            let mut out = redactor.push("-----BEGIN CERTIFICATE-----\nnot a private key\n");
            out.push_str(&redactor.push(&prefix));
            let suffix = &input.as_bytes()[prefix.len()..];
            let midpoint = suffix.len() / 2;
            let mut first_half_work = None;
            redaction_work::reset();
            for (idx, byte) in suffix.iter().enumerate() {
                out.push_str(&redactor.push(std::str::from_utf8(&[*byte]).expect("ascii")));
                if idx + 1 == midpoint {
                    first_half_work = Some(redaction_work::snapshot());
                }
            }
            let total_work = redaction_work::snapshot();
            let first_half_work = first_half_work.expect("measurement midpoint");
            let second_half_work = total_work.since(first_half_work);
            out.push_str(&redactor.finish());
            assert_eq!(out, expected, "backlog {backlog_bytes}");
            assert!(first_half_work.total() > 0);
            assert!(
                second_half_work.total() * 2 <= first_half_work.total() * 3,
                "backlog {backlog_bytes} per-byte work grew: first {first_half_work:?}, second {second_half_work:?}"
            );
        }
    }

    #[test]
    fn trigger_boundary_probe_uses_pattern_identity_not_length() {
        let reg = RedactionRegistry::new();
        let redactor = StreamingRedactor::new(reg);
        let literal = redactor.literal_automaton.clone();
        let trigger = trigger_prefix_automaton();

        let mut xox_probe = BoundaryPrefixState::new(0, 0);
        StreamingRedactor::feed_boundary_prefix_state_bytes(
            &mut xox_probe,
            &literal,
            trigger,
            b"xoxa-",
        );
        assert!(
            xox_probe.trigger_full,
            "five-byte xoxa- prefix was mistaken for a word trigger by length"
        );

        let mut bearer_probe = BoundaryPrefixState::new(0, 0);
        StreamingRedactor::feed_boundary_prefix_state_bytes(
            &mut bearer_probe,
            &literal,
            trigger,
            b"bearer",
        );
        assert!(
            !bearer_probe.trigger_full && !bearer_probe.trigger_dead,
            "word-bounded bearer must wait for its right boundary"
        );
        StreamingRedactor::feed_boundary_prefix_state_bytes(
            &mut bearer_probe,
            &literal,
            trigger,
            b" ",
        );
        assert!(bearer_probe.trigger_full);
    }

    #[test]
    fn unicode_casefolded_triggers_match_reference_at_reviewer_chunks() {
        for input in [
            "baſic abcdef1234\n",
            "note psK=abc123def456 tail\n",
            "note pſk=abc123def456 tail\n",
        ] {
            let reg = RedactionRegistry::new();
            let expected = reg.redact_text(input);
            for chunk in [1usize, 2, 7, usize::MAX] {
                let actual = if chunk == usize::MAX {
                    streamed_output(&reg, input, input.len())
                } else {
                    let chars = input.chars().collect::<Vec<_>>();
                    let mut redactor = StreamingRedactor::new(reg.clone());
                    let mut out = String::new();
                    for piece in chars.chunks(chunk) {
                        out.push_str(&redactor.push(&piece.iter().collect::<String>()));
                    }
                    out.push_str(&redactor.finish());
                    out
                };
                assert_eq!(actual, expected, "{input:?} chunk {chunk}");
            }
        }
    }

    #[test]
    fn pem_begin_uses_safe_cut_for_spans_crossing_into_header() {
        for (secret, input) in [
            (
                "xx-----BEGIN A PRIVATE KEY-----\nSECRETBODY",
                "xx-----BEGIN A PRIVATE KEY-----\nSECRETBODY\n-----END A PRIVATE KEY-----\ntail\n",
            ),
            (
                "abc-----BEGIN RSA PRIVATE KEY-----\nBODYSECRET",
                "abc-----BEGIN RSA PRIVATE KEY-----\nBODYSECRET\nmore\n",
            ),
        ] {
            let reg = RedactionRegistry::new();
            reg.register_secret(secret);
            let expected = reg.redact_text(input);
            for chunk in [1usize, 2, 7, usize::MAX] {
                assert_eq!(
                    streamed_output(&reg, input, chunk),
                    expected,
                    "chunk {chunk}"
                );
            }
        }
        let reg = RedactionRegistry::new();
        let input =
            "xoxb-abc-----BEGIN A PRIVATE KEY-----\nbody\n-----END A PRIVATE KEY-----\ntail\n";
        let expected = reg.redact_text(input);
        for chunk in [1usize, 2, 7, usize::MAX] {
            assert_eq!(
                streamed_output(&reg, input, chunk),
                expected,
                "builtin chunk {chunk}"
            );
        }
    }

    #[test]
    fn line_terminated_builtin_families_match_reference_at_all_reviewer_chunks() {
        let cases = [
            "eyJabcdef1234aaa.bbb.ccc\n",
            "sk-ant-abcdefghijklmnop\n",
            "sk-abcdefghijklmnop\n",
            "ghp_1234567890123456\n",
            "gho_1234567890123456\n",
            "ghu_1234567890123456\n",
            "ghs_1234567890123456\n",
            "ghr_1234567890123456\n",
            "github_pat_1234567890abcdef\n",
            "AKIAABCDEFGHIJKLMNOP\n",
            "xoxa-abcdefgh1234\n",
            "xoxb-abcdefgh1234\n",
            "xoxp-abcdefgh1234\n",
            "xoxo-abcdefgh1234\n",
            "xoxs-abcdefgh1234\n",
            "xoxr-abcdefgh1234\n",
            "xoxc-abcdefgh1234\n",
            "xoxd-abcdefgh1234\n",
            "xoxe-abcdefgh1234\n",
            "xoxe.xoxp-abcdefgh1234\n",
            "mcp_tok_0123456789abcdef0123456789abcdef\n",
            "psk=abc123def456\n",
            "Bearer abcdef123456\n",
            "Basic abcdef123456\n",
        ];
        for input in cases {
            let reg = RedactionRegistry::new();
            let expected = reg.redact_text(input);
            assert!(
                expected.contains("[REDACTED_SECRET]"),
                "test vector is not a live built-in credential: {input:?}"
            );
            for chunk in [1usize, 2, 7, usize::MAX] {
                assert_eq!(
                    streamed_output(&reg, input, chunk),
                    expected,
                    "built-in family {input:?} chunk {chunk}"
                );
            }
        }
    }

    #[test]
    fn pem_exact_end_preserves_registered_literals_crossing_out_of_block() {
        for (secret, input) in [
            (
                "-----END A PRIVATE KEY-----\nTAIL123456",
                "-----BEGIN A PRIVATE KEY-----\nbody\n-----END A PRIVATE KEY-----\nTAIL123456\ntail\n",
            ),
            (
                "-----END A PRIVATE KEY-----\r\nTAIL123456",
                "-----BEGIN A PRIVATE KEY-----\r\nbody\r\n-----END A PRIVATE KEY-----\r\nTAIL123456\r\ntail\r\n",
            ),
            (
                "\nTAIL123456",
                "-----BEGIN A PRIVATE KEY-----\rbody\r-----END A PRIVATE KEY-----\r\nTAIL123456\ntail\n",
            ),
        ] {
            let reg = RedactionRegistry::new();
            reg.register_secret(secret);
            let expected = reg.redact_text(input);
            for chunk in [1usize, 2, 7, usize::MAX] {
                let actual = streamed_output(&reg, input, chunk);
                assert_eq!(actual, expected, "PEM END crossing chunk {chunk}");
                assert!(
                    !actual.contains("TAIL123456"),
                    "PEM END crossing leaked tail at chunk {chunk}: {actual:?}"
                );
            }
        }
    }

    #[test]
    fn pem_begin_defers_only_until_crossing_literal_candidate_resolves() {
        let reg = RedactionRegistry::new();
        reg.register_secret("xx-----BEGIN A PRIVATE KEY-----\nSECRETBODY");
        let input = "=xx-----BEGIN A PRIVATE KEY-----\n\r\n\r\nsafe";
        let expected = "=xx[REDACTED_SECRET]";
        assert_eq!(reg.redact_text(input), expected);
        for chunk in [1usize, 2, 7, usize::MAX] {
            assert_eq!(
                streamed_output(&reg, input, chunk),
                expected,
                "diverged literal prefix was swallowed at chunk {chunk}"
            );
        }

        // A longer unresolved candidate must not hide the exact left edge when a
        // shorter suffix completes instead: only the completing `abc...` literal
        // merges into the PEM marker; the leading `xx` remains visible.
        let header = "-----BEGIN A PRIVATE KEY-----";
        let reg = RedactionRegistry::new();
        reg.register_secret(&format!("xxabc{header}\nLONGSECRET"));
        reg.register_secret(&format!("abc{header}\nS"));
        let input = format!("xxabc{header}\nS\n-----END A PRIVATE KEY-----\ntail\n");
        let expected = reg.redact_text(&input);
        assert_eq!(expected, "xx[REDACTED_SECRET]\ntail\n");
        for chunk in [1usize, 2, 7, usize::MAX] {
            assert_eq!(
                streamed_output(&reg, &input, chunk),
                expected,
                "shorter completing suffix used the wrong left edge at chunk {chunk}"
            );
        }
    }

    #[test]
    fn pem_end_seam_merges_type_agnostic_components_at_all_chunkings() {
        fn streamed_random(reg: &RedactionRegistry, input: &str, seed: u64) -> String {
            let mut redactor = StreamingRedactor::new(reg.clone());
            let mut out = String::new();
            let mut pos = 0usize;
            let mut state = seed.max(1);
            while pos < input.len() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let step = 1 + (state as usize % 9);
                let end = (pos + step).min(input.len());
                out.push_str(&redactor.push(&input[pos..end]));
                pos = end;
            }
            out.push_str(&redactor.finish());
            out
        }

        let begin_a = "-----BEGIN A PRIVATE KEY-----";
        let end_a = "-----END A PRIVATE KEY-----";
        let begin_b = "-----BEGIN B PRIVATE KEY-----";
        let end_b = "-----END B PRIVATE KEY-----";
        let mut cases = Vec::new();
        for eol in ["\n", "\r\n"] {
            for (token, take) in [
                ("sk-abcdefghijklmnop", 6usize),
                ("ghp_1234567890123456", 8),
                ("AKIAABCDEFGHIJKLMNOP", 8),
                ("eyJabcdef1234aaa.bbb.ccc", 10),
                ("Bearer abcdef1234", 8),
                ("Basic abcdef1234", 8),
            ] {
                cases.push((
                    format!("{end_a}{eol}{}", &token[..take]),
                    format!("{begin_a}{eol}body{eol}{end_a}{eol}{token}{eol}tail{eol}"),
                ));
            }
            cases.push((
                format!("body{eol}{end_a}{eol}TAIL123456"),
                format!("{begin_a}{eol}body{eol}{end_a}{eol}TAIL123456{eol}tail{eol}"),
            ));
            for secret in [
                format!("{eol}-----BEGIN B PRIVATE"),
                format!("{end_a}{eol}-----BEGIN B PRIVATE"),
            ] {
                cases.push((
                    secret,
                    format!("{begin_a}{eol}body{eol}{end_a}{eol}{begin_b}{eol}c2VjcmV0LW1hdGVyaWFs{eol}{end_b}{eol}tail{eol}"),
                ));
            }
        }

        for (secret, input) in cases {
            let reg = RedactionRegistry::new();
            reg.register_secret(&secret);
            let expected = reg.redact_text(&input);
            for chunk in [1usize, 2, 7, usize::MAX] {
                assert_eq!(
                    streamed_output(&reg, &input, chunk),
                    expected,
                    "PEM END seam case {secret:?} chunk {chunk}"
                );
            }
            for seed in [3u64, 17, 91] {
                assert_eq!(
                    streamed_random(&reg, &input, seed),
                    expected,
                    "PEM END seam case {secret:?} random seed {seed}"
                );
            }
        }
    }

    #[test]
    fn pem_begin_uses_live_literal_checkpoint_across_discarded_body() {
        fn streamed_random(reg: &RedactionRegistry, input: &str, seed: u64) -> String {
            let mut redactor = StreamingRedactor::new(reg.clone());
            let mut out = String::new();
            let mut pos = 0usize;
            let mut state = seed.max(1);
            while pos < input.len() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let end = (pos + 1 + (state as usize % 9)).min(input.len());
                out.push_str(&redactor.push(&input[pos..end]));
                pos = end;
            }
            out.push_str(&redactor.finish());
            out
        }

        let ba = "-----BEGIN A PRIVATE KEY-----";
        let ea = "-----END A PRIVATE KEY-----";
        let bb = "-----BEGIN B PRIVATE KEY-----";
        let eb = "-----END B PRIVATE KEY-----";
        for eol in ["\n", "\r\n", "\r"] {
            let input = format!(
                "{ba}{eol}insideBODY{eol}{ea}{eol}plainpost123{eol}{bb}{eol}secondBODY{eol}{eb}{eol}tail{eol}"
            );
            for secret in [
                format!("insideBODY{eol}{ea}{eol}plainpost123{eol}{bb}{eol}secondBODY"),
                format!(
                    "insideBODY{eol}{ea}{eol}plainpost123{eol}{bb}{eol}secondBODY{eol}{eb}{eol}TAILAFTEREND"
                ),
            ] {
                let reg = RedactionRegistry::new();
                reg.register_secret(&secret);
                let expected = reg.redact_text(&input);
                for chunk in [1usize, 2, 7, usize::MAX] {
                    assert_eq!(
                        streamed_output(&reg, &input, chunk),
                        expected,
                        "discarded-body left edge eol {eol:?} chunk {chunk}"
                    );
                }
                for seed in [5u64, 29, 83] {
                    assert_eq!(
                        streamed_random(&reg, &input, seed),
                        expected,
                        "discarded-body left edge eol {eol:?} random seed {seed}"
                    );
                }
            }

            let reg = RedactionRegistry::new();
            reg.register_secret(&format!(
                "insideBODY{eol}{ea}{eol}plainpost123{eol}{bb}{eol}secondBODYZZ"
            ));
            let expected = reg.redact_text(&input);
            assert!(expected.contains("plainpost123"));
            for chunk in [1usize, 2, 7, usize::MAX] {
                assert_eq!(
                    streamed_output(&reg, &input, chunk),
                    expected,
                    "divergent discarded-body candidate eol {eol:?} chunk {chunk}"
                );
            }
        }
    }

    #[test]
    fn registry_mutation_clears_pem_checkpoint_uncertainty_in_emitted_prefix() {
        let begin = "-----BEGIN PRIVATE KEY-----";
        let end = "-----END PRIVATE KEY-----";
        let prefix_len = INPUT_HISTORY_BYTES + 8 * 1024;
        let input = format!("\n{}{begin}\nbody\n{end}\nafter\n", "x".repeat(prefix_len));
        let begin_pos = input.find(begin).expect("begin position");
        let mutation_pos = begin_pos - 2 * 1024;
        assert!(mutation_pos > INPUT_HISTORY_BYTES + 1);

        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg.clone());
        let mut out = redactor.push(&input[..mutation_pos]);
        reg.register_secret("UNRELATED-MUTATION-LITERAL-999");
        let mut pos = mutation_pos;
        while pos < input.len() {
            let next = (pos + 1024).min(input.len());
            out.push_str(&redactor.push(&input[pos..next]));
            pos = next;
        }
        out.push_str(&redactor.finish());

        let reference_reg = RedactionRegistry::new();
        reference_reg.register_secret("UNRELATED-MUTATION-LITERAL-999");
        assert_eq!(out, reference_reg.redact_text(&input));
        assert_eq!(
            out,
            format!("\n{}[REDACTED_SECRET]\nafter\n", "x".repeat(prefix_len))
        );
    }

    #[test]
    fn registry_mutation_preserves_inflight_literal_across_discarded_pem_body() {
        fn stream_with_mutation(
            reg: &RedactionRegistry,
            input: &str,
            mutation_pos: usize,
            chunk_size: usize,
        ) -> String {
            let mut redactor = StreamingRedactor::new(reg.clone());
            let split = mutation_pos.min(input.len());
            let mut out = redactor.push(&input[..split]);
            reg.register_secret("UNRELATED-REGISTRY-MUTATION-SECRET-999");
            let mut pos = split;
            while pos < input.len() {
                let end = pos.saturating_add(chunk_size).min(input.len());
                out.push_str(&redactor.push(&input[pos..end]));
                pos = end;
            }
            out.push_str(&redactor.finish());
            out
        }

        fn stream_random_with_mutation(
            reg: &RedactionRegistry,
            input: &str,
            mutation_pos: usize,
            seed: u64,
        ) -> String {
            let mut redactor = StreamingRedactor::new(reg.clone());
            let split = mutation_pos.min(input.len());
            let mut out = redactor.push(&input[..split]);
            reg.register_secret("UNRELATED-REGISTRY-MUTATION-SECRET-999");
            let mut pos = split;
            let mut state = seed.max(1);
            while pos < input.len() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let end = (pos + 1 + (state as usize % 9)).min(input.len());
                out.push_str(&redactor.push(&input[pos..end]));
                pos = end;
            }
            out.push_str(&redactor.finish());
            out
        }

        let ba = "-----BEGIN A PRIVATE KEY-----";
        let ea = "-----END A PRIVATE KEY-----";
        let bb = "-----BEGIN B PRIVATE KEY-----";
        let eb = "-----END B PRIVATE KEY-----";
        let unrelated = "UNRELATED-REGISTRY-MUTATION-SECRET-999";
        for eol in ["\n", "\r\n", "\r"] {
            let input = format!(
                "{ba}{eol}insideBODY{eol}{ea}{eol}plainpost123{eol}{bb}{eol}secondBODY{eol}{eb}{eol}TAILAFTEREND{eol}tail{eol}"
            );
            let secret = format!(
                "insideBODY{eol}{ea}{eol}plainpost123{eol}{bb}{eol}secondBODY{eol}{eb}{eol}TAILAFTEREND"
            );
            let reference_reg = RedactionRegistry::new();
            reference_reg.register_secret(&secret);
            reference_reg.register_secret(unrelated);
            let expected = reference_reg.redact_text(&input);
            assert_eq!(expected, format!("[REDACTED_SECRET]{eol}tail{eol}"));

            let begin_pos = input.find(bb).expect("second begin");
            let begin_end = begin_pos + bb.len();
            for (label, mutation_pos) in [
                (
                    "open-first-body",
                    input.find("insideBODY").expect("body") + 2,
                ),
                ("before-begin-line", begin_pos),
                ("mid-begin", begin_pos + 5),
                ("after-header-before-eol", begin_end),
                ("after-begin-eol", begin_end + eol.len()),
            ] {
                for (mode, actual) in [
                    (
                        "two-push",
                        stream_with_mutation(
                            &{
                                let reg = RedactionRegistry::new();
                                reg.register_secret(&secret);
                                reg
                            },
                            &input,
                            mutation_pos,
                            usize::MAX,
                        ),
                    ),
                    (
                        "one-byte",
                        stream_with_mutation(
                            &{
                                let reg = RedactionRegistry::new();
                                reg.register_secret(&secret);
                                reg
                            },
                            &input,
                            mutation_pos,
                            1,
                        ),
                    ),
                    (
                        "seven-byte",
                        stream_with_mutation(
                            &{
                                let reg = RedactionRegistry::new();
                                reg.register_secret(&secret);
                                reg
                            },
                            &input,
                            mutation_pos,
                            7,
                        ),
                    ),
                ] {
                    assert_eq!(
                        actual, expected,
                        "registry mutation {label}/{mode} eol {eol:?}"
                    );
                }
                for seed in [11u64, 47] {
                    let reg = RedactionRegistry::new();
                    reg.register_secret(&secret);
                    let actual = stream_random_with_mutation(&reg, &input, mutation_pos, seed);
                    assert_eq!(
                        actual, expected,
                        "registry mutation {label}/random-{seed} eol {eol:?}"
                    );
                }
            }

            let control_input = format!("{input}post{eol}{unrelated}{eol}");
            let control_reference = reference_reg.redact_text(&control_input);
            assert!(!control_reference.contains(unrelated));
            let reg = RedactionRegistry::new();
            reg.register_secret(&secret);
            let actual = stream_with_mutation(&reg, &control_input, begin_pos, 1);
            assert_eq!(
                actual, control_reference,
                "secret registered by the mutation was not redacted eol {eol:?}"
            );
        }
    }

    #[test]
    fn finish_drains_resolved_deferred_pem_before_redacting_tail() {
        let begin = "-----BEGIN A PRIVATE KEY-----";
        let end = "-----END A PRIVATE KEY-----";
        for suffix in ["tailPARTIAL", "\ntailPARTIAL"] {
            let secret = format!("xx{begin}\nbody\n{end}\n{suffix}SECRET");
            let input = format!("xx{begin}\nbody\n{end}\n{suffix}");
            let reg = RedactionRegistry::new();
            reg.register_secret(&secret);
            let expected = reg.redact_text(&input);
            for chunk in [1usize, 2, 7, usize::MAX] {
                assert_eq!(
                    streamed_output(&reg, &input, chunk),
                    expected,
                    "deferred PEM EOF suffix {suffix:?} chunk {chunk}"
                );
            }
        }
    }

    #[test]
    fn benign_casefold_lines_stream_progressively_with_bounded_pending() {
        for marker in ['\u{017f}', '\u{212a}'] {
            let input = format!("{marker}{}", "x".repeat(200_000));
            let reg = RedactionRegistry::new();
            let expected = reg.redact_text(&input);
            let mut redactor = StreamingRedactor::new(reg);
            let mut emitted = String::new();
            let mut max_pending = 0usize;
            for chunk in input.as_bytes().chunks(8_192) {
                emitted.push_str(
                    &redactor
                        .push(std::str::from_utf8(chunk).expect("casefold probe chunks are utf8")),
                );
                max_pending = max_pending.max(redactor.pending_len());
            }
            assert!(
                emitted.len() > 150_000,
                "benign case-fold line was held until finish: {} bytes",
                emitted.len()
            );
            assert!(
                max_pending <= MAX_PENDING_BYTES,
                "benign case-fold line pending grew to {max_pending}"
            );
            emitted.push_str(&redactor.finish());
            assert_eq!(emitted, expected);
        }

        for input in [
            "abcdef\nba\u{17f}ic abcdef1234\n",
            "abcdef\nps\u{212a}=abc123def456\n",
        ] {
            let reg = RedactionRegistry::new();
            reg.register_secret("abcdef\n");
            let expected = reg.redact_text(input);
            for chunk in [usize::MAX, 1, 2, 7] {
                assert_eq!(
                    streamed_char_output(&reg, input, chunk),
                    expected,
                    "case-fold boundary trigger {input:?} chunk {chunk}"
                );
            }
        }
    }

    #[test]
    fn pem_begin_safe_cut_merges_overlapping_literal_chains_linearly() {
        fn make(chain: usize, len: usize) -> (RedactionRegistry, String) {
            let step = len - 1;
            let filler_len = (chain - 1) * step + 1;
            let mut filler = String::new();
            let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
            let mut state = 0x1234_5678u64;
            while filler.len() < filler_len {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                filler.push(alphabet[(state as usize) % alphabet.len()] as char);
            }
            let header = "-----BEGIN A PRIVATE KEY-----";
            let composite = format!("{filler}{header}");
            let reg = RedactionRegistry::new();
            for idx in 0..chain {
                let start = idx * step;
                let end = (start + len).min(composite.len());
                if end - start == len {
                    reg.register_secret(&composite[start..end]);
                }
            }
            (
                reg,
                format!("{composite}\nbody\n-----END A PRIVATE KEY-----\ntail\n"),
            )
        }

        fn measure(chain: usize, len: usize) -> (redaction_work::RedactionWorkSnapshot, usize) {
            let (reg, input) = make(chain, len);
            let expected = reg.redact_text(&input);
            let mut redactor = StreamingRedactor::new(reg.clone());
            redaction_work::reset();
            let mut out = redactor.push(&input);
            out.push_str(&redactor.finish());
            assert_eq!(out, expected);
            (redaction_work::snapshot(), input.len())
        }

        let (small_work, small_len) = measure(5_000, 6);
        let (large_work, large_len) = measure(10_000, 6);
        assert!(small_work.total() > 0);
        assert!(
            small_work.span_processing_operations <= 5_000 * 4
                && large_work.span_processing_operations <= 10_000 * 4,
            "safe_cut span scans were not linear in overlapping-span count: small={small_work:?} large={large_work:?}"
        );
        let size_ratio = large_len as f64 / small_len as f64;
        let work_ratio = large_work.total() as f64 / small_work.total() as f64;
        assert!(
            work_ratio <= size_ratio * 1.3,
            "overlapping-span safe_cut work scaled {work_ratio:.2}x while input scaled {size_ratio:.2}x"
        );
    }

    #[test]
    fn permanent_cap_safe_cut_never_emits_crossing_multiline_literal_prefix() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abc\nTAILSECRET123456");
        let input = format!(
            "abc\nTAILSECRET123456 Bearer {}\nafter\n",
            "abc1234567890def".repeat(4_200)
        );
        for chunk in [1usize, 2, 7, usize::MAX] {
            let out = streamed_output(&reg, &input, chunk);
            assert!(
                !out.starts_with("abc"),
                "chunk {chunk} leaked crossing literal prefix"
            );
            assert!(
                out.starts_with("[REDACTED_SECRET]"),
                "chunk {chunk}: {out:?}"
            );
        }
    }

    #[test]
    fn differential_random_literals_pem_and_triggers_match_reference() {
        fn random(seed: &mut u64) -> u64 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        }
        let alphabet = *b"abcxyz\n";
        for case in 0..24u64 {
            let mut seed = 0xabc0_0000 + case * 977;
            let reg = RedactionRegistry::new();
            let mut literals = Vec::new();
            for _ in 0..3 {
                let len = 6 + (random(&mut seed) as usize % 8);
                let lit = (0..len)
                    .map(|_| alphabet[random(&mut seed) as usize % alphabet.len()] as char)
                    .collect::<String>();
                if lit.trim().chars().filter(|ch| !ch.is_whitespace()).count() >= 6 {
                    reg.register_secret(&lit);
                    literals.push(lit);
                }
            }
            let mut input = String::new();
            for piece in 0..8 {
                if piece % 2 == 1 && !literals.is_empty() {
                    input.push_str(&literals[random(&mut seed) as usize % literals.len()]);
                } else {
                    for _ in 0..(3 + random(&mut seed) as usize % 12) {
                        input.push(
                            alphabet[random(&mut seed) as usize % (alphabet.len() - 1)] as char,
                        );
                    }
                }
                input.push('\n');
            }
            let expected = reg.redact_text(&input);
            for chunk_seed in 1..=200u64 {
                assert_eq!(
                    random_chunked_output(&reg, &input, chunk_seed + case * 10_000),
                    expected,
                    "random literal case {case} chunk seed {chunk_seed}"
                );
            }
        }

        let pem_cases = [
            "-----BEGIN A PRIVATE KEY-----\nx\n-----END A PRIVATE KEY-----\n-----BEGIN B PRIVATE KEY-----\nz\n-----END B PRIVATE KEY-----\ntail\n",
            "-----BEGIN A PRIVATE KEY-----\r\nx\r\n-----END A PRIVATE KEY-----\r\ntail\n",
            "-----BEGIN A PRIVATE KEY-----\n-----BEGIN B PRIVATE KEY-----\nnever released\n",
            "-----BEGIN A PRIVATE KEY-----\nunterminated body\n",
        ];
        let reg = RedactionRegistry::new();
        for (case, input) in pem_cases.iter().enumerate() {
            let expected = reg.redact_text(input);
            for seed in 1..=200u64 {
                assert_eq!(
                    random_chunked_output(&reg, input, seed + 40_000 + case as u64),
                    expected,
                    "PEM case {case} seed {seed}"
                );
            }
        }

        let google_suffix = "_-12345678ABCDEFGHIJKLMNOPQRSTUVWXY";
        assert_eq!(google_suffix.len(), 35);
        let pem_boundary_case = format!("Z\nAIza{google_suffix}-----BEGIN PRIVATE KEY-----\n");
        let expected = reg.redact_text(&pem_boundary_case);
        for seed in 1..=200u64 {
            assert_eq!(
                random_chunked_output(&reg, &pem_boundary_case, seed + 45_000),
                expected,
                "PEM-adjacent Google boundary case seed {seed}"
            );
        }

        let trigger_cases = [
            "prefix Bearer abcdef123456\n",
            "prefix bearerxxxx-not-a-trigger\n",
            "Authorization: Bearer abcdef123456\n",
            "key=abcdef1234567890\n",
            "basic dGVzdGR1bW15\n",
        ];
        for (case, input) in trigger_cases.iter().enumerate() {
            let expected = reg.redact_text(input);
            for seed in 1..=200u64 {
                assert_eq!(
                    random_chunked_output(&reg, input, seed + 50_000 + case as u64),
                    expected,
                    "trigger case {case} seed {seed}"
                );
            }
        }
    }

    #[test]
    fn repeated_multiline_literal_prefix_holdback_is_bounded_and_progressive() {
        let reg = RedactionRegistry::new();
        reg.register_secret("abcdef\nabcdefX");
        let max_pattern = reg
            .registered_patterns_snapshot()
            .iter()
            .map(String::len)
            .max()
            .expect("registered literal");
        let unit = "abcdef\n";
        let iterations = 2_000usize;
        let mut redactor = StreamingRedactor::new(reg);
        let mut emitted = String::new();
        let mut nonempty = 0usize;
        let mut max_pending = 0usize;
        for _ in 0..iterations {
            let out = redactor.push(unit);
            nonempty += usize::from(!out.is_empty());
            emitted.push_str(&out);
            max_pending = max_pending.max(redactor.pending_len());
        }
        assert!(
            emitted.len() > unit.len() * iterations / 2,
            "periodic input made no progressive output before finish"
        );
        assert!(nonempty > iterations / 2);
        assert!(
            max_pending <= max_pattern + unit.len() + 1,
            "pending {max_pending} exceeded pattern+line bound {}",
            max_pattern + unit.len() + 1
        );
        let finish = redactor.finish();
        assert_eq!(format!("{emitted}{finish}"), unit.repeat(iterations));
    }

    #[test]
    fn boundary_hold_probe_bytes_are_incremental_and_near_linear() {
        fn measure(backlog_lines: usize, q_bytes: usize) -> (usize, usize) {
            let reg = RedactionRegistry::new();
            reg.register_secret("abcxyz\n");
            reg.register_secret(&format!("{}Z", "q".repeat(5_000)));
            let prefix = format!("{}abcxyz\n", "safe backlog line\n".repeat(backlog_lines));
            let suffix = "q".repeat(q_bytes);
            let expected = reg.redact_text(&format!("{prefix}{suffix}"));
            let mut redactor = StreamingRedactor::new(reg.clone());
            let mut out = redactor.push(&prefix);
            redaction_work::reset();
            for byte in suffix.as_bytes() {
                out.push_str(&redactor.push(std::str::from_utf8(&[*byte]).expect("ascii")));
            }
            out.push_str(&redactor.finish());
            assert_eq!(out, expected);
            (
                redaction_work::snapshot().total(),
                prefix.len() + suffix.len(),
            )
        }

        let (small_work, small_len) = measure(500, 1_024);
        let (large_work, large_len) = measure(1_000, 2_048);
        assert!(small_work > 0);
        let size_ratio = large_len as f64 / small_len as f64;
        let work_ratio = large_work as f64 / small_work as f64;
        assert!(
            work_ratio <= size_ratio * 1.3,
            "boundary probe work scaled {work_ratio:.2}x while input scaled {size_ratio:.2}x"
        );
    }

    #[test]
    fn one_byte_triggered_and_untriggered_lines_complete_in_linear_time() {
        fn measure(input: &str) -> (redaction_work::RedactionWorkSnapshot, String) {
            let reg = RedactionRegistry::new();
            let mut redactor = StreamingRedactor::new(reg);
            let mut out = String::new();
            redaction_work::reset();
            for byte in input.as_bytes() {
                out.push_str(&redactor.push(std::str::from_utf8(&[*byte]).expect("ascii")));
            }
            out.push_str(&redactor.finish());
            (redaction_work::snapshot(), out)
        }

        for (label, input, expect_identity) in [
            ("untriggered", "x".repeat(64 * 1024), true),
            ("bearer", format!("Bearer {}", "x".repeat(64 * 1024)), false),
        ] {
            let (work, out) = measure(&input);
            if expect_identity {
                assert_eq!(out, input);
            } else {
                assert_eq!(out, "[REDACTED_SECRET]");
            }
            assert!(
                work.total() <= input.len() * 32,
                "{label} one-byte streaming work was not linear: {work:?} for {} bytes",
                input.len()
            );
        }
    }

    /// Human-only wall-clock comparison for the scenarios covered deterministically by
    /// the work-counter tests above. Test builds include counter instrumentation, so
    /// these numbers are qualitative rather than production benchmark results.
    #[test]
    #[ignore = "human timing bench; run serially with cargo test -p opensui-vault redaction_timing_bench_human_opt_in -- --ignored --test-threads=1 --nocapture"]
    fn redaction_timing_bench_human_opt_in() {
        let reg = RedactionRegistry::new();
        reg.register_secret("alpha\nbeta");
        reg.register_secret("beta\ngamma");
        let unit = "alpha\nbeta\ngamma\n";
        let overlapping = unit.repeat((100 * 1024 / unit.len()) + 1);
        let started = std::time::Instant::now();
        let redacted = reg.redact_text(&overlapping);
        assert!(redacted.contains("[REDACTED_SECRET]"));
        eprintln!("overlapping 100KiB one-shot: {:?}", started.elapsed());

        for (label, input) in [
            ("untriggered", "x".repeat(64 * 1024)),
            ("bearer", format!("Bearer {}", "x".repeat(64 * 1024))),
        ] {
            let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
            let started = std::time::Instant::now();
            let mut out = String::new();
            for byte in input.as_bytes() {
                out.push_str(&redactor.push(std::str::from_utf8(&[*byte]).expect("ascii")));
            }
            out.push_str(&redactor.finish());
            assert!(!out.is_empty());
            eprintln!("{label} 64KiB one-byte stream: {:?}", started.elapsed());
        }

        let dense = "Bearer abcdef1234 ".repeat(20_000);
        let redaction = RedactionRegistry::new();
        let started = std::time::Instant::now();
        let redacted = redaction.redact_text(&dense);
        assert!(!redacted.contains("abcdef1234"));
        eprintln!("dense transcript one-shot: {:?}", started.elapsed());
    }

    #[test]
    fn triggered_lines_emit_at_line_end_and_cap_fails_closed() {
        let reg = RedactionRegistry::new();
        let mut redactor = StreamingRedactor::new(reg.clone());
        assert_eq!(redactor.push("Bearer ordinary documentation words"), "");
        let emitted = redactor.push("\nnext");
        assert!(
            emitted.starts_with("Bearer ordinary documentation words\n"),
            "triggered ordinary line must emit at its line ending: {emitted:?}"
        );

        let long = format!("Bearer {}", "x".repeat(66_000));
        let mut redactor = StreamingRedactor::new(reg);
        let mut out = redactor.push(&long);
        out.push_str(&redactor.finish());
        assert_eq!(out, "[REDACTED_SECRET]");
        assert!(!out.contains("xxxx"));

        let mut redactor = StreamingRedactor::new(RedactionRegistry::new());
        let mut out = redactor.push(&long);
        out.push_str(&redactor.push("\nsuffix"));
        out.push_str(&redactor.finish());
        assert_eq!(out, "[REDACTED_SECRET]");
    }

    #[test]
    fn streaming_matches_one_shot_for_every_transcript_vector() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!(
            "../../../docs/testing/playbook-secret-guard-vectors.json"
        ))
        .expect("shared secret guard vectors must parse");
        let redaction = RedactionRegistry::new();
        for polarity in ["positive", "negative"] {
            for value in vectors["transcript_redaction"][polarity]
                .as_array()
                .expect("transcript vector array")
            {
                let value = value.as_str().unwrap();
                let expected = redaction.redact_text(value);
                for chunk_size in [1usize, 2, 3, 7, 16, usize::MAX] {
                    let mut streaming = StreamingRedactor::new(RedactionRegistry::new());
                    let mut assembled = String::new();
                    if chunk_size == usize::MAX {
                        assembled.push_str(&streaming.push(value));
                    } else {
                        let chars: Vec<char> = value.chars().collect();
                        for chunk in chars.chunks(chunk_size) {
                            let chunk: String = chunk.iter().collect();
                            assembled.push_str(&streaming.push(&chunk));
                        }
                    }
                    assembled.push_str(&streaming.finish());
                    assert_eq!(
                        assembled, expected,
                        "{polarity} vector differs from one-shot at chunk size {chunk_size}: {value:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn dense_transcript_credentials_redaction_work_is_linear() {
        let input = "Bearer abcdef1234 ".repeat(20_000);
        let redaction = RedactionRegistry::new();
        redaction_work::reset();
        let redacted = redaction.redact_text(&input);
        let work = redaction_work::snapshot();
        assert!(!redacted.contains("abcdef1234"));
        assert!(
            work.reference_scan_bytes >= input.len()
                && work.reference_scan_bytes <= input.len() * 20,
            "dense transcript reference scans were not linear: {work:?}"
        );
        assert_eq!(
            work.merge_span_entries, 20_000,
            "dense transcript unexpectedly changed span discovery: {work:?}"
        );
        assert!(
            work.merge_operations <= work.merge_span_entries * 3,
            "dense transcript merge loop was not linear in span count: {work:?}"
        );
        assert!(
            work.span_processing_operations <= work.merge_span_entries * 4,
            "dense transcript span processing was not linear in span count: {work:?}"
        );
        assert!(
            work.output_copy_bytes <= input.len() * 2,
            "dense transcript output copying was not linear in input bytes: {work:?}"
        );
        assert!(
            work.total() <= input.len() * 24,
            "dense transcript total redaction work was not linear: {work:?}"
        );
    }

    #[test]
    fn dense_transcript_credentials_streaming_work_is_linear() {
        let input = "Bearer abcdef1234\n".repeat(5_000);
        let redaction = RedactionRegistry::new();
        let mut streaming = StreamingRedactor::new(redaction);
        let mut out = String::new();
        redaction_work::reset();
        for byte in input.as_bytes() {
            out.push_str(&streaming.push(std::str::from_utf8(&[*byte]).expect("ascii")));
        }
        out.push_str(&streaming.finish());
        let work = redaction_work::snapshot();
        assert!(!out.contains("abcdef1234"));
        assert_eq!(
            work.merge_span_entries, 5_000,
            "streaming dense transcript unexpectedly changed span discovery: {work:?}"
        );
        assert!(
            work.merge_operations <= work.merge_span_entries * 3,
            "streaming dense transcript merge loop was not linear in span count: {work:?}"
        );
        assert!(
            work.span_processing_operations <= work.merge_span_entries * 8,
            "streaming dense transcript span processing was not linear in span count: {work:?}"
        );
        assert!(
            work.output_copy_bytes <= input.len() * 4,
            "streaming dense transcript output copying was not linear in input bytes: {work:?}"
        );
        assert!(
            work.reference_scan_bytes <= input.len() * 32
                && work.total() <= input.len() * 48,
            "streaming dense transcript total work was not linear: {work:?} for {} bytes",
            input.len()
        );
    }

    #[test]
    fn shared_playbook_secret_guard_vectors_match() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!(
            "../../../docs/testing/playbook-secret-guard-vectors.json"
        ))
        .expect("shared secret guard vectors must parse");
        let redaction = RedactionRegistry::new();

        for key in vectors["sensitive_keys"]["positive"]
            .as_array()
            .expect("positive sensitive keys")
        {
            let key = key.as_str().unwrap();
            assert!(is_sensitive_secret_key(key), "expected sensitive key {key}");
        }
        for key in vectors["sensitive_keys"]["negative"]
            .as_array()
            .expect("negative sensitive keys")
        {
            let key = key.as_str().unwrap();
            assert!(!is_sensitive_secret_key(key), "expected benign key {key}");
        }
        for value in vectors["secret_values"]["positive"]
            .as_array()
            .expect("positive secret values")
        {
            let value = value.as_str().unwrap();
            assert!(
                redaction.contains_secret_shape(value),
                "expected secret-shaped value {value}"
            );
        }
        for value in vectors["secret_values"]["negative"]
            .as_array()
            .expect("negative secret values")
        {
            let value = value.as_str().unwrap();
            assert!(
                !redaction.contains_secret_shape(value),
                "expected benign value {value}"
            );
        }
        for value in vectors["authorization_intake"]["positive"]
            .as_array()
            .expect("positive authorization intake values")
        {
            let value = value.as_str().unwrap();
            assert!(
                redaction.contains_secret_shape(value),
                "strict intake must reject {value}"
            );
        }
        for value in vectors["authorization_intake"]["negative"]
            .as_array()
            .expect("negative authorization intake values")
        {
            let value = value.as_str().unwrap();
            assert!(
                !redaction.contains_secret_shape(value),
                "strict intake must allow placeholder/benign value {value}"
            );
        }
        for value in vectors["transcript_redaction"]["positive"]
            .as_array()
            .expect("positive transcript redaction values")
        {
            let value = value.as_str().unwrap();
            let token = auth_credential_regex()
                .captures(value)
                .and_then(|captures| captures.get(1))
                .map(|found| strip_trailing_sentence_punctuation(found.as_str()).to_string())
                .expect("positive transcript vectors must contain a Bearer/Basic token");
            for input in [
                value.to_string(),
                format!("{value}\n"),
                format!("{value}\nsuffix"),
            ] {
                let redacted = redaction.redact_text(&input);
                assert!(
                    redacted.contains("[REDACTED_SECRET]"),
                    "transcript policy must emit a marker for {input:?}: {redacted:?}"
                );
                assert!(
                    !redacted.contains(&token),
                    "credential bytes survived transcript redaction for {input:?}: {redacted:?}"
                );
            }
        }
        for value in vectors["transcript_redaction"]["negative"]
            .as_array()
            .expect("negative transcript redaction values")
        {
            let value = value.as_str().unwrap();
            assert_eq!(
                redaction.redact_text(value),
                value,
                "transcript policy must leave prose/placeholders unchanged: {value}"
            );
        }
        for reference in vectors["vault_references"]["valid"]
            .as_array()
            .expect("valid vault references")
        {
            let reference = reference.as_str().unwrap();
            assert!(
                is_vault_secret_ref(reference),
                "expected vault ref {reference}"
            );
        }
        for reference in vectors["vault_references"]["invalid"]
            .as_array()
            .expect("invalid vault references")
        {
            let reference = reference.as_str().unwrap();
            assert!(
                !is_vault_secret_ref(reference),
                "expected invalid vault ref {reference}"
            );
        }
    }

    #[test]
    fn raw_secret_field_guard_matches_nested_keys_shapes_and_vault_refs() {
        let redaction = RedactionRegistry::new();
        let google_suffix = "_-12345678ABCDEFGHIJKLMNOPQRSTUVWXY";
        assert_eq!(google_suffix.len(), 35);
        let google_key = format!("AIza{google_suffix}");
        for bad in [
            serde_json::json!({"nested": {"deploy": {"clientSecret": "plain"}}}),
            serde_json::json!({"deploy_api_key": "plain"}),
            serde_json::json!({"AWS_ACCESS_KEY": "plain"}),
            serde_json::json!({"x-session-key": "plain"}),
            serde_json::json!({"rotationCredentials": "plain"}),
            serde_json::json!({"authorization": "plain"}),
            serde_json::json!({"outer": [{"passwd": "plain"}]}),
            serde_json::json!({"pem": "-----BEGIN PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----"}),
            serde_json::json!({"note": "\x78oxb-123456789012-123456789012-abcdefghijklmn"}),
            serde_json::json!({"note": "xoxc-123456789012-abcdefghijklmn"}),
            serde_json::json!({"note": "xoxd-123456789012-abcdefghijklmn"}),
            serde_json::json!({"note": "xoxe-123456789012-abcdefghijklmn"}),
            serde_json::json!({"note": "xoxe.xoxp-123456789012-abcdefghijklmn"}),
            serde_json::json!({"\x78oxb-123456789012-123456789012-abcdefghijklmn": "ordinary"}),
            serde_json::json!({"note": google_key}),
            serde_json::json!({"note": "Bearer authentication"}),
            serde_json::json!({"ordinary": "Basic configuration"}),
        ] {
            assert!(
                contains_raw_secret_field(&bad, &redaction),
                "expected guard to reject {bad}"
            );
        }

        for ok in [
            serde_json::json!({"accessToken": "opensui-secret://sec_deploy_1"}),
            serde_json::json!({"privateKey": "sec_ssh_key_01"}),
            serde_json::json!({"nested": {"branch": "main", "retries": 2}}),
            serde_json::json!({"token_budget": 5000, "max_tokens": 8000}),
            serde_json::json!({"secretary_name": "Ada", "keyboard_layout": "us"}),
            serde_json::json!({"password_hint": "favorite trail"}),
        ] {
            assert!(
                !contains_raw_secret_field(&ok, &redaction),
                "expected guard to allow {ok}"
            );
        }

        assert_ne!(
            redaction.redact_text("\x78oxb-123456789012-123456789012-abcdefghijklmn"),
            "\x78oxb-123456789012-123456789012-abcdefghijklmn"
        );
    }
}
